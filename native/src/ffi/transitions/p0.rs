//! Release checks. This module only exists in the non-OHOS test harness.
use super::*;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::thread;
use std::time::Instant;

// Independent little-endian reference. Two odd multipliers give a unique stereo
// pair per frame at 24 bits. At 16 bits the right channel also encodes the epoch.
pub(super) fn track(index: u32, rate: u32, bits: u32, seconds: u32, flac: bool) -> Vec<u8> {
    let width = (bits / 8) as usize;
    let frames = rate * seconds + 137;
    let mut pcm = Vec::with_capacity(frames as usize * width * 2);
    for n in 0..frames {
        let left = n.wrapping_mul(7919).wrapping_add(index * 11);
        let right = n.wrapping_mul(3571) ^ (n >> 16) ^ (0x5a23 + index);
        pcm.extend_from_slice(&left.to_le_bytes()[..width]);
        pcm.extend_from_slice(&right.to_le_bytes()[..width]);
    }
    let mut child = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            &format!("s{bits}le"),
            "-ar",
            &rate.to_string(),
            "-ac",
            "2",
            "-i",
            "pipe:0",
            "-c:a",
        ])
        .arg(if flac {
            "flac".to_owned()
        } else {
            format!("pcm_s{bits}le")
        })
        .args(["-f", if flac { "flac" } else { "wav" }])
        .arg(test_path(index))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&pcm).unwrap();
    assert!(child.wait().unwrap().success());
    pcm
}

fn exact(actual: &[u8], expected: &[u8], stride: usize) {
    assert_eq!(actual.len(), expected.len(), "callback length in bytes");
    if let Some(i) = actual.iter().zip(expected).position(|(a, b)| a != b) {
        panic!(
            "PCM mismatch at frame {}, byte {}: got {}, expected {}",
            i / stride,
            i % stride,
            actual[i],
            expected[i]
        );
    }
}

// Keep the mock device between requests while a command takes effect. Otherwise
// a callback issued before the seek is processed could count toward the new leg.
fn wait_device(running: bool, streams: usize) {
    let begin = Instant::now();
    loop {
        let d = DRIVER.lock().unwrap();
        if d.running == running && d.streams.len() == streams {
            return;
        }
        drop(d);
        assert!(
            begin.elapsed() < Duration::from_secs(4),
            "device transition {streams}"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn finish() {
    let end = pump_until(8000, |s| s.running == 0);
    assert_eq!((end.skipped, end.underruns), (0, 0.0));
    assert!(Player::global().shared.lock().error.is_empty());
}

#[test]
fn pause_resume_and_seek_exact_pcm() {
    let _fixture = Fixture::start();
    let pcm = track(0, 96_000, 24, 5, true);
    qy_play(90, 1, 0);
    pump_until(4000, |s| s.playing == 1 && position() >= 38_400);
    let pause_at = position();
    qy_command(0, 0);
    wait_device(false, 1);
    let paused = Instant::now();
    pump_until(2000, |s| {
        assert_eq!((s.playing, position()), (0, pause_at));
        assert!(!DRIVER.lock().unwrap().running);
        paused.elapsed() >= Duration::from_millis(60)
    });
    qy_command(1, 0);
    wait_device(true, 1);
    pump_until(4000, |_| position() >= pause_at + 38_400);
    let prefix = position() as usize * 6;

    qy_command(4, 3217);
    wait_device(true, 2);
    pump_until(4000, |s| s.playing == 1 && position() >= 28_800);
    let middle = position() as usize * 6;
    qy_command(0, 0);
    wait_device(false, 2);
    qy_command(4, 713);
    assert_eq!(snapshot().playing, 0);
    qy_command(1, 0);
    wait_device(true, 3);
    finish();

    let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
    assert_eq!(streams.len(), 3);
    assert!(streams.iter().all(|s| s.0 == 96_000));
    exact(&streams[0].1, &pcm[..prefix], 6);
    let forward = 3217 * 96 * 6;
    exact(&streams[1].1, &pcm[forward..forward + middle], 6);
    exact(&streams[2].1, &pcm[713 * 96 * 6..], 6);
}

#[test]
fn mixed_rate_sequence_exact_pcm() {
    let _fixture = Fixture::start();
    let specs = [
        (44_100, 16),
        (48_000, 24),
        (96_000, 24),
        (192_000, 24),
        (44_100, 16),
    ];
    let expected: Vec<_> = specs
        .iter()
        .enumerate()
        .map(|(i, &(rate, bits))| track(i as u32, rate, bits, 1, i != 1))
        .collect();
    qy_play(91, specs.len() as u32, 0);
    for (i, (rate, bits)) in specs.into_iter().enumerate() {
        let s = pump_until(4000, |s| {
            s.playing == 1 && s.track == i as u32 && s.read_rate != 0
        });
        assert_eq!(
            (s.file_rate, s.source_rate, s.output_rate, s.read_rate),
            (rate, rate, rate, rate)
        );
        assert_eq!(
            (s.source_bits, s.output_bits, s.read_channels),
            (bits, bits, 2)
        );
        assert_eq!(s.read_sample, if bits == 16 { 1 } else { 2 });
    }
    finish();
    let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
    assert_eq!(streams.len(), specs.len());
    for (i, (rate, bits)) in specs.into_iter().enumerate() {
        assert_eq!(streams[i].0, rate as i32);
        exact(&streams[i].1, &expected[i], 2 * (bits as usize / 8));
    }
}

fn position() -> i64 {
    DRIVER.lock().unwrap().position
}

const RATE: u32 = 192_000;

#[derive(Default)]
struct SlowSource(Arc<AtomicUsize>);

struct SlowFile {
    file: File,
    stalls: Arc<AtomicUsize>,
}

impl qy_player::TrackSource for SlowSource {
    type Reader = SlowFile;
    fn count(&self) -> u32 {
        1
    }
    fn open(&mut self, track: u32) -> io::Result<SlowFile> {
        Ok(SlowFile {
            file: File::open(test_path(track))?,
            stalls: self.0.clone(),
        })
    }
}

impl Seek for SlowFile {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.file.seek(from)
    }
}

impl Read for SlowFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Hold the actual read-ahead thread at ~1.5, 2.5, 3.5 seconds of WAV.
        // Measure the stall in audio frames so busy CI machines see the same
        // demand. The consumer must keep advancing with no data coming in.
        let n = self.stalls.load(Relaxed);
        let bytes_per_second = 6 * u64::from(RATE);
        let threshold = bytes_per_second * (3 + 2 * n as u64) / 2;
        if n < 3 && self.file.stream_position()? >= threshold {
            let target = position().max(1) + i64::from(RATE) / 4;
            let start = Instant::now();
            while position() < target {
                if start.elapsed() > Duration::from_secs(4) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                thread::sleep(Duration::from_millis(1));
            }
            self.stalls.fetch_add(1, Relaxed);
        }
        self.file.read(buf)
    }
}

#[test]
fn cpu_load_and_stalled_reads_exact_pcm() {
    use crate::{decoder::FormatsDecoder, output::Output, player::Shared};
    use qy_codec_auto::profile::DESKTOP;
    use qy_player::{HostResources, play_source};

    let _fixture = Fixture::start();
    let pcm = track(0, RATE, 24, 4, false);
    // One sustained CPU worker, bounded even if the test unwinds.
    let (stop, until) = std::sync::mpsc::channel::<()>();
    let load = thread::spawn(move || {
        let mut cycles = 0u64;
        while matches!(until.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
            for _ in 0..4096 {
                cycles = std::hint::black_box(cycles.wrapping_add(1));
            }
        }
        cycles
    });
    let playback = thread::spawn(|| {
        let mut source = SlowSource::default();
        let shared = Arc::new(Shared::default());
        let (mut decoder, window) = FormatsDecoder::new().unwrap();
        decoder.attach(shared.visual.clone(), shared.decoding.clone());
        let mut resources = HostResources::with_decoder(decoder, window, DESKTOP).unwrap();
        let report = play_source(&mut Output(shared), &mut resources, &mut source);
        (report, source.0.load(Relaxed))
    });
    let mut bytes = [0u8; 65536];
    let start = Instant::now();
    let mut pulls = 0;
    while !playback.is_finished() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "stalled playback"
        );
        let (frames, delay) = [(509, 2), (1301, 8), (769, 3), (493, 3)][pulls % 4];
        {
            let mut d = DRIVER.lock().unwrap();
            if d.running {
                d.pull(&mut bytes, frames);
                pulls += 1;
            }
        }
        thread::sleep(Duration::from_millis(delay));
    }
    drop(stop);
    assert!(load.join().unwrap() > 0);
    let (report, stalls) = playback.join().unwrap();
    assert_eq!(stalls, 3);
    assert!(report.finished && !report.device_error && report.fault.is_none());
    assert!(report.skipped.is_empty() && report.open_failures.is_empty());
    assert_eq!((report.underrun_events(), report.protocol_errors), (0, 0));
    let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].0, RATE as i32);
    exact(&streams[0].1, &pcm, 6);
}
