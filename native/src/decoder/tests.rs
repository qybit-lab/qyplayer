use super::*;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn fixture_path(extension: &str) -> PathBuf {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "qybit-harmony-{}-{}.{extension}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ))
}

fn encode(samples: &[i32], rate: u32, bits: u8, codec: &str, extension: &str) -> Vec<u8> {
    let path = fixture_path(extension);
    let mut ffmpeg = Command::new("ffmpeg");
    ffmpeg
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "s32le",
            "-ar",
        ])
        .arg(rate.to_string())
        .args(["-ac", "2", "-i", "pipe:0", "-c:a", codec]);
    if codec == "flac" && bits == 16 {
        ffmpeg.args(["-sample_fmt", "s16"]);
    }
    let mut child = ffmpeg
        .arg(&path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("test requires ffmpeg");
    let mut pipe = child.stdin.take().unwrap();
    for sample in samples {
        pipe.write_all(&sample.to_le_bytes()).unwrap();
    }
    drop(pipe);
    assert!(child.wait().unwrap().success());
    let file = fs::read(&path).unwrap();
    fs::remove_file(path).unwrap();
    file
}

pub(crate) fn decode(
    decoder: &mut FormatsDecoder,
    input: &[u8],
    step: usize,
) -> (SourceFormat, Vec<i32>) {
    decoder.reset();
    let mut read = 0;
    let mut start = 0;
    let mut pcm = Vec::new();
    loop {
        let progress = decoder
            .decode(&input[start..read], read == input.len())
            .unwrap();
        start += progress.consumed;
        if let Some(jump) = decoder.take_jump() {
            start = jump as usize;
            read = start;
        }
        match progress.status {
            Status::NeedInput => read = (read + step).min(input.len()),
            Status::Frames(frames) => {
                pcm.extend_from_slice(decoder.pcm());
                decoder.release(frames);
            }
            Status::End => return (decoder.format().unwrap(), pcm),
            Status::NeedOutput => panic!("test always releases all output"),
        }
    }
}

#[test]
fn app_decodes_wav_and_flac_bit_exact_including_high_resolution_and_tail() {
    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    let tracks = Arc::new(DecodedTracks::default());
    decoder.attach(Arc::new(Visual::default()), tracks.clone());
    for (rate, bits, codec, extension) in [
        (44_100, 16, "flac", "flac"),
        (48_000, 24, "flac", "flac"),
        (96_000, 24, "flac", "flac"),
        (192_000, 24, "flac", "flac"),
        (96_000, 24, "pcm_s24le", "wav"),
    ] {
        let source: Vec<i32> = (0..10_006_i32)
            .map(|n| (n * 71).rem_euclid(65536) - 32768)
            .map(|n| if bits == 24 { n * 251 + 1 } else { n })
            .collect();
        let left_aligned: Vec<i32> = source.iter().map(|s| s << (32 - bits)).collect();
        let compressed = encode(&left_aligned, rate, bits, codec, extension);
        let header = TrackFacts::parse(&compressed).unwrap();
        tracks.facts.lock().unwrap().insert(0, header);
        let (format, output) = decode(&mut decoder, &compressed, 127);
        assert_eq!(
            (header.rate, header.bits, header.channels),
            (rate, u32::from(bits), 2)
        );
        assert_eq!(format.sample_rate(), rate);
        assert_eq!(format.bits(), bits);
        assert_eq!(format.channels(), 2);
        assert_eq!(decoder.declared_frames(), Some(5003));
        assert_eq!(output, source, "{rate} Hz / {bits} bit {extension}");
        #[cfg(feature = "ohos")]
        crate::output::tests::check_lossless_write(format, &output, &left_aligned);
    }
}

#[test]
fn mp3_with_id3_and_lame_padding_is_stereo_lossy_and_has_exact_duration() {
    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    let frames = 5003;
    let rate = 44_100;
    let source: Vec<i32> = (0..frames)
        .flat_map(|i| {
            let angle = i as f64 / f64::from(rate) * 660.0 * std::f64::consts::TAU;
            let sample = (angle.sin() * 1_000_000_000.0) as i32;
            [sample, -sample]
        })
        .collect();
    let compressed = encode(&source, rate, 32, "libmp3lame", "mp3");
    assert!(compressed.starts_with(b"ID3"));
    let (format, output) = decode(&mut decoder, &compressed, 17);
    assert!(format.is_lossy());
    assert_eq!(format.channels(), 2);
    assert_eq!(format.sample_rate(), 44_100);
    assert_eq!(decoder.declared_frames(), Some(frames as u64));
    assert_eq!(output.len(), frames * 2);
    let center = 2000;
    let signal = f32::from_bits(output[center] as u32);
    let other = f32::from_bits(output[center + 1] as u32);
    assert!(signal.abs() > 0.05 && (signal + other).abs() < 0.02);
}

#[test]
fn header_probe_skips_id3_and_preserves_cursor() {
    use std::io::{Seek, SeekFrom};
    let audio = encode(&[0; 10006], 44100, 32, "libmp3lame", "mp3");
    let path = fixture_path("mp3");
    fs::write(&path, audio).unwrap();
    let mut file = fs::File::open(&path).unwrap();
    file.seek(SeekFrom::Start(13)).unwrap();
    let facts = TrackFacts::inspect(&file);
    assert_eq!(file.stream_position().unwrap(), 13);
    assert_eq!((facts.rate, facts.bits, facts.channels), (44100, 0, 2));
    assert!(facts.bytes > 0);
    fs::remove_file(path).unwrap();
}

#[test]
fn pulse_survives_decode_ahead_and_late_cover_activation() {
    // 3,072,000 bytes of queued 16-bit stereo can lead playback by over 17 s.
    // 0.2 lost the beginning of the song even with visual analysis enabled.
    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    let tap = Arc::new(Visual::default());
    decoder.attach(tap.clone(), Arc::new(DecodedTracks::default()));
    let mut window = [0.0; WINDOW];
    let frames = 768000;
    let signal: Vec<i32> = (0..frames)
        .flat_map(|i| {
            let value = ((i as f64 * 0.041).sin() * 900000000.0) as i32;
            [value, value]
        })
        .collect();
    let wav = encode(&signal, 44100, 16, "pcm_s16le", "wav");
    tap.set_enabled(true);
    decode(&mut decoder, &wav, 8192);
    assert_ne!(tap.read(0, 4410, &mut window), 0, "first 100ms evicted");
    assert!(window.iter().any(|v| v.abs() > 0.1));
    tap.set_enabled(false);
    decode(&mut decoder, &wav, 8192);
    tap.set_enabled(true);
    assert_ne!(
        tap.read(0, 8820, &mut window),
        0,
        "cover opened after prefill"
    );
}

#[test]
fn pulse_preserves_opposite_polarity_stereo() {
    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    let tap = Arc::new(Visual::default());
    decoder.attach(tap.clone(), Arc::new(DecodedTracks::default()));
    tap.set_enabled(true);
    let signal: Vec<i32> = (0..24000)
        .flat_map(|i| {
            let value = ((i as f64 * 0.13).sin() * 970000000.0) as i32;
            [value, -value]
        })
        .collect();
    let flac = encode(&signal, 96000, 24, "flac", "flac");
    decode(&mut decoder, &flac, 8192);
    let mut window = [0.0; WINDOW];
    assert_ne!(tap.read(0, 19200, &mut window), 0);
    assert!(
        window.iter().any(|v| v.abs() > 0.1),
        "antiphase audio disappeared"
    );
}

#[test]
fn a_damaged_flac_frame_is_reported_while_playing() {
    // Each FLAC frame carries CRC-8 (header) and CRC-16 (frame); the decoder
    // checks both, so damage is found as it is played, not only at the end.
    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    let source: Vec<i32> = (0..40_000_i32)
        .map(|n| ((n * 37).rem_euclid(65536) - 32768) << 16)
        .collect();
    let mut encoded = encode(&source, 44_100, 16, "flac", "flac");
    assert_eq!(try_decode(&mut decoder, &encoded), Ok(20_000));
    let middle = encoded.len() / 2;
    encoded[middle] ^= 0x10;
    let tracks = Arc::new(DecodedTracks::default());
    tracks.current.store(7, Relaxed);
    decoder.attach(Arc::new(Visual::default()), tracks.clone());
    assert!(try_decode(&mut decoder, &encoded).is_err());
    // It is reported as a damaged file for track 7, for the UI prompt.
    let notice = *tracks.notice.lock().unwrap();
    assert_eq!((notice.seq, notice.track), (1, 7));
    assert_eq!(notice.kind, super::Problem::Damaged as u32);
}

fn sine_mp3(frames: usize) -> Vec<u8> {
    let source: Vec<i32> = (0..frames)
        .flat_map(|i| {
            let sample = ((i as f64 * 0.05).sin() * 1_000_000_000.0) as i32;
            [sample, sample / 2]
        })
        .collect();
    encode(&source, 44_100, 32, "libmp3lame", "mp3")
}

fn try_decode(decoder: &mut FormatsDecoder, input: &[u8]) -> Result<usize, DecodeError> {
    decoder.reset();
    let (mut start, mut frames) = (0, 0);
    loop {
        let p = decoder.decode(&input[start..], true)?;
        start += p.consumed;
        if let Some(jump) = decoder.take_jump() {
            start = jump as usize;
        }
        match p.status {
            Status::Frames(f) => {
                frames += f;
                decoder.release(f);
            }
            Status::End => return Ok(frames),
            _ => {}
        }
    }
}

#[test]
fn mp3_trailing_tags_end_the_track_without_an_error() {
    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    let frames = 44_100;
    let clean = sine_mp3(frames);
    let mut lyrics3 = b"LYRICSBEGININD0000210".to_vec();
    lyrics3.extend_from_slice(b"000027LYRICS200");
    let mut ape = b"APETAGEX".to_vec();
    ape.extend_from_slice(&[0xff; 24]); // Footer bytes that look like sync.
    let mut id3v1 = b"TAG".to_vec();
    id3v1.resize(128, 0xff);
    for trailer in [ape.clone(), id3v1.clone(), [lyrics3, ape, id3v1].concat()] {
        let file = [clean.as_slice(), &trailer].concat();
        for step in [17, 4096, file.len()] {
            let (_, pcm) = decode(&mut decoder, &file, step);
            assert_eq!(pcm.len(), frames * 2);
            assert!(decoder.mp3.trailing_data());
        }
    }
}

#[test]
fn mp3_damage_inside_the_stream_is_an_error_not_masked() {
    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    let clean = sine_mp3(44_100);
    let middle = clean.len() / 2;
    let damaged = [&clean[..middle], &[0x00, 0x12, 0x34][..], &clean[middle..]].concat();
    assert_eq!(
        try_decode(&mut decoder, &damaged),
        Err(DecodeError::Malformed)
    );
    // The same decoder plays the next, intact track.
    assert_eq!(try_decode(&mut decoder, &clean), Ok(44_100));
}

#[test]
fn non_mp3_data_is_still_rejected() {
    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    let mut noise = vec![0_u8; 200_000];
    let mut x = 1_u32;
    for byte in &mut noise {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        *byte = (x >> 24) as u8;
    }
    assert!(try_decode(&mut decoder, &noise).is_err());
}

/// Decode until the first PCM (when the core may seek), seek to `target`, and
/// collect everything from there on.
fn decode_from(decoder: &mut FormatsDecoder, input: &[u8], target: u64, step: usize) -> Vec<i32> {
    decoder.reset();
    let (mut read, mut start) = (0, 0);
    let mut seeked = false;
    let mut pcm = Vec::new();
    loop {
        let progress = decoder
            .decode(&input[start..read], read == input.len())
            .unwrap();
        start += progress.consumed;
        if let Some(jump) = decoder.take_jump().or_else(|| decoder.seek_request()) {
            start = jump as usize;
            read = start;
            continue;
        }
        match progress.status {
            Status::NeedInput => read = (read + step).min(input.len()),
            Status::Frames(frames) if !seeked => {
                seeked = true;
                let offset = decoder.seek(target).unwrap() as usize;
                assert!(offset < input.len());
                start = offset;
                read = offset;
                let _ = frames;
            }
            Status::Frames(frames) => {
                pcm.extend_from_slice(decoder.pcm());
                decoder.release(frames);
            }
            Status::End => return pcm,
            Status::NeedOutput => panic!("test always releases all output"),
        }
    }
}

#[test]
fn mp3_seek_matches_a_decode_from_the_start_sample_for_sample() {
    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    // Low bitrate VBR stresses the bit reservoir; also 48 kHz and MPEG-2.
    for (rate, extra) in [
        (44_100, vec!["-q:a", "9"]),
        (48_000, vec![]),
        (22_050, vec!["-b:a", "32k"]),
    ] {
        let frames = rate as usize * 3;
        let source: Vec<i32> = (0..frames)
            .flat_map(|i| {
                let t = i as f64 / f64::from(rate);
                let s = ((t * 440.0 * std::f64::consts::TAU).sin() * (t * 3.0).cos() * 1e9) as i32;
                [s, (s as f64 * 0.7) as i32]
            })
            .collect();
        let path = fixture_path("mp3");
        let mut ffmpeg = Command::new("ffmpeg");
        ffmpeg
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "s32le",
                "-ar",
            ])
            .arg(rate.to_string())
            .args(["-ac", "2", "-i", "pipe:0", "-c:a", "libmp3lame"])
            .args(&extra)
            .arg(&path)
            .stdin(Stdio::piped());
        let mut child = ffmpeg.spawn().unwrap();
        let mut pipe = child.stdin.take().unwrap();
        for sample in &source {
            pipe.write_all(&sample.to_le_bytes()).unwrap();
        }
        drop(pipe);
        assert!(child.wait().unwrap().success());
        let file = fs::read(&path).unwrap();
        fs::remove_file(path).unwrap();

        let (_, full) = decode(&mut decoder, &file, file.len());
        assert_eq!(full.len(), frames * 2);
        let total = frames as u64;
        for target in [
            0,
            1,
            575,
            576,
            1151,
            1152,
            1153,
            20_000,
            total / 2 + 7,
            total - 1,
        ] {
            for step in [97, 8192] {
                let tail = decode_from(&mut decoder, &file, target, step);
                assert!(
                    tail == full[target as usize * 2..],
                    "{rate} Hz, seek to {target}, step {step}"
                );
            }
        }
    }
}

#[test]
fn one_decoder_plays_mp3s_with_different_rates_and_channels_in_turn() {
    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    let stereo_44 = sine_mp3(10_000);
    let stereo_48 = encode(&[0; 2 * 9_600], 48_000, 32, "libmp3lame", "mp3");
    let path = fixture_path("mp3");
    assert!(
        Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=f=440:d=0.5"
            ])
            .args(["-ac", "1", "-c:a", "libmp3lame"])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let mono_44 = fs::read(&path).unwrap();
    fs::remove_file(path).unwrap();
    for (file, rate, channels, frames) in [
        (&stereo_44, 44_100, 2, 10_000),
        (&stereo_48, 48_000, 2, 9_600),
        (&mono_44, 44_100, 1, 22_050),
        (&stereo_44, 44_100, 2, 10_000),
    ] {
        let (format, pcm) = decode(&mut decoder, file, 4096);
        assert_eq!((format.sample_rate(), format.channels()), (rate, channels));
        assert_eq!(pcm.len(), frames * usize::from(channels));
    }
}
