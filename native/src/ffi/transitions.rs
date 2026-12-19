//! Host-only integration test. Run the real scheduler, file probe and decoder
//! while a test driver pulls real PCM from the renderer callback.
use super::*;
use std::ffi::c_void;
use std::os::fd::IntoRawFd;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

mod p0;
mod p1;
mod p3;

static SERIAL: Mutex<()> = Mutex::new(());
#[derive(Default)]
struct Driver {
    cookie: usize,
    running: bool,
    stride: usize,
    rate: i32,
    position: i64,
    stale_clock: bool,
    /// Frames the simulated system holds before they are heard.
    lag: i64,
    /// Pull audio at about the real rate instead of ten times faster.
    realtime: bool,
    /// What the simulated audio service reports as its own underflows.
    system_underflows: i64,
    /// Only this OHAudio sample format reports direct playback (0: all).
    direct_only: i32,
    no_offload: bool,
    default_effect: bool,
    /// What the route reports as its latency.
    latency_ms: i32,
    streams: Vec<(i32, Vec<u8>)>,
}
static DRIVER: std::sync::LazyLock<Mutex<Driver>> = std::sync::LazyLock::new(Mutex::default);

struct Fixture(std::sync::MutexGuard<'static, ()>);
impl Fixture {
    fn start() -> Self {
        let guard = Self(SERIAL.lock().unwrap_or_else(|e| e.into_inner()));
        *DRIVER.lock().unwrap() = Driver::default();
        HISTORY.lock().unwrap().clear();
        qy_command(5, 0);
        guard
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = &self.0;
        qy_command(6, 0);
        for _ in 0..200 {
            if !Player::global().shared.lock().has_worker() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        for track in 0..5 {
            let _ = std::fs::remove_file(test_path(track));
        }
    }
}

// Simulate the OHAudio service. Close takes the same guard, so the callback
// context cannot be freed while a test is issuing a request.
fn pump_until(limit_ms: u64, mut condition: impl FnMut(&Snapshot) -> bool) -> Snapshot {
    let begin = std::time::Instant::now();
    let mut bytes = [0_u8; 65536];
    loop {
        let s = snapshot();
        if condition(&s) {
            return s;
        }
        assert!(
            begin.elapsed().as_millis() < u128::from(limit_ms),
            "stalled on track {}, rate {}, running {}, position {}ms, {}",
            s.track,
            s.output_rate,
            s.running,
            s.position_ms,
            Player::global().shared.lock().error
        );
        {
            let mut d = DRIVER.lock().unwrap();
            if d.running {
                let per_pull = if d.realtime { 250 } else { 25 };
                let frames = d.rate as usize / per_pull;
                d.pull(&mut bytes, frames);
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

impl Driver {
    fn pull(&mut self, bytes: &mut [u8], frames: usize) {
        let size = frames * self.stride;
        assert!(size <= bytes.len());
        let got = crate::output::qy_oh_write(
            self.cookie as *const c_void,
            bytes.as_mut_ptr(),
            size as i32,
        ) as usize;
        assert!(got <= size && got.is_multiple_of(self.stride));
        self.position += (got / self.stride) as i64;
        self.streams
            .last_mut()
            .unwrap()
            .1
            .extend_from_slice(&bytes[..got]);
    }
}

static HISTORY: Mutex<Vec<Snapshot>> = Mutex::new(Vec::new());
static NOTICE: Condvar = Condvar::new();

fn snapshot() -> Snapshot {
    let mut s = Snapshot::default();
    qy_snapshot(&mut s, &mut [0; 768], &mut [0; 768]);
    s
}

#[unsafe(export_name = "qy_status_changed")]
extern "C" fn signal() {
    let s = snapshot();
    HISTORY.lock().unwrap().push(s);
    NOTICE.notify_one();
}

static RESOLVED: Mutex<Vec<(u32, Option<String>)>> = Mutex::new(Vec::new());

#[unsafe(export_name = "qy_resolve_fd")]
extern "C" fn resolve(_generation: u32, track: u32) -> i32 {
    let thread = std::thread::current().name().map(str::to_owned);
    RESOLVED.lock().unwrap().push((track, thread));
    File::open(test_path(track)).map_or(-1, IntoRawFd::into_raw_fd)
}

#[unsafe(export_name = "qy_oh_open")]
extern "C" fn open(
    rate: i32,
    channels: i32,
    sample: i32,
    cookie: *mut c_void,
    handle: *mut *mut c_void,
    actual: *mut i32,
    count: *mut i32,
    encoding: *mut i32,
    stream_id: *mut u32,
) -> i32 {
    let mut d = DRIVER.lock().unwrap();
    d.cookie = cookie as usize;
    d.default_effect = false; // Each mock stream starts with EFFECT_NONE.
    d.running = false;
    d.stride = channels as usize * [1, 2, 3, 4, 4][sample as usize];
    d.rate = rate;
    d.position = 0;
    unsafe {
        *handle = std::ptr::dangling_mut::<u8>().cast();
        *actual = rate;
        *count = channels;
        *encoding = sample;
        *stream_id = rate as u32 + 10;
    }
    0
}

#[unsafe(export_name = "qy_oh_disable_effects")]
extern "C" fn effects(_: *mut c_void) -> u32 {
    1
}

#[unsafe(export_name = "qy_oh_effect_mode")]
extern "C" fn effect_mode(_: *mut c_void) -> u32 {
    if DRIVER.lock().unwrap().default_effect {
        2
    } else {
        1
    }
}

#[unsafe(export_name = "qy_oh_start")]
extern "C" fn start(_: *mut c_void) -> i32 {
    let mut d = DRIVER.lock().unwrap();
    let rate = d.rate;
    if d.position == 0 {
        d.streams.push((rate, Vec::new()));
    }
    d.running = true;
    0
}
#[unsafe(export_name = "qy_oh_pause")]
extern "C" fn pause(_: *mut c_void) -> i32 {
    DRIVER.lock().unwrap().running = false;
    0
}
#[unsafe(export_name = "qy_oh_close")]
extern "C" fn close(_: *mut c_void) -> i32 {
    DRIVER.lock().unwrap().running = false;
    0
}
#[unsafe(export_name = "qy_oh_tail_wait_ms")]
extern "C" fn tail_wait(_: *mut c_void, _: i32) -> i32 {
    400
}
#[unsafe(export_name = "qy_oh_presented")]
extern "C" fn presented(_: *mut c_void, _: i32, _: i64) -> i64 {
    let d = DRIVER.lock().unwrap();
    if d.stale_clock {
        -1
    } else {
        (d.position - d.lag).max(0)
    }
}
#[unsafe(export_name = "qy_oh_now_ns")]
extern "C" fn now_ns() -> i64 {
    0
}
#[unsafe(export_name = "qy_oh_underflows")]
extern "C" fn underflows(_: *mut c_void) -> i64 {
    DRIVER.lock().unwrap().system_underflows
}
#[unsafe(export_name = "qy_oh_direct_supported")]
extern "C" fn direct_supported(_: i32, _: i32, sample: i32) -> i32 {
    let only = DRIVER.lock().unwrap().direct_only;
    i32::from(only == 0 || only == sample)
}
#[unsafe(export_name = "qy_oh_offload_supported")]
extern "C" fn offload_supported(_: i32, _: i32, _: i32) -> i32 {
    i32::from(!DRIVER.lock().unwrap().no_offload)
}
#[unsafe(export_name = "qy_oh_latency_ms")]
extern "C" fn latency(_: *mut c_void) -> i32 {
    DRIVER.lock().unwrap().latency_ms
}
#[unsafe(export_name = "qy_oh_position")]
extern "C" fn position(_: *mut c_void) -> i64 {
    let d = DRIVER.lock().unwrap();
    if d.stale_clock { -1 } else { d.position }
}

fn test_path(track: u32) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("qybit-events-{}-{track}.wav", std::process::id()))
}

fn wav(track: u32, rate: u32, bits: u16) {
    wav_seconds(track, rate, bits, 1);
}

fn wav_seconds(track: u32, rate: u32, bits: u16, seconds: u32) {
    let stride = 2 * bits / 8;
    let bytes = seconds * rate * u32::from(stride);
    let mut file = b"RIFF".to_vec();
    file.extend((bytes + 36).to_le_bytes());
    file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    file.extend(rate.to_le_bytes());
    file.extend(bytes.to_le_bytes());
    file.extend(stride.to_le_bytes());
    file.extend(bits.to_le_bytes());
    file.extend(b"data");
    file.extend(bytes.to_le_bytes());
    file.resize(file.len() + bytes as usize, 0x21 + track as u8);
    std::fs::write(test_path(track), file).unwrap();
}

fn expect_event(track: u32, rate: u32, bits: u32) {
    let (mut snapshots, timeout) = NOTICE
        .wait_timeout_while(HISTORY.lock().unwrap(), Duration::from_secs(3), |log| {
            !log.iter()
                .any(|s| s.track == track && s.output_rate == rate && s.source_rate == rate)
        })
        .unwrap();
    assert!(
        !timeout.timed_out(),
        "missing notification for track {track}"
    );
    let current = snapshots
        .iter()
        .rev()
        .find(|s| s.track == track && s.output_rate == rate)
        .unwrap();
    assert_eq!(
        (current.file_rate, current.source_rate, current.read_rate),
        (rate, rate, rate)
    );
    assert_eq!(
        (current.file_bits, current.source_bits, current.output_bits),
        (bits, bits, bits)
    );
    assert_eq!(current.read_channels, 2);
    assert_eq!(current.stream_id, rate + 10);
    assert_eq!(current.stream_effect, 1);
    assert_eq!(current.direct, 2);
    snapshots.clear();
}

#[test]
fn manual_skip_invalidates_old_stream_and_emits_new_format_without_polling() {
    let _fixture = Fixture::start();
    wav(0, 44_100, 16);
    wav(1, 96_000, 24);
    qy_play(1, 2, 0);
    expect_event(0, 44_100, 16);
    qy_command(3, 0);
    let now = snapshot();
    assert_eq!(now.track, 1);
    assert_ne!(now.output_rate, 44_100);
    expect_event(1, 96_000, 24);
    qy_command(2, 0);
    assert_eq!(snapshot().track, 0);
    expect_event(0, 44_100, 16);
    qy_command(6, 0);
    for i in 0..2 {
        std::fs::remove_file(test_path(i)).unwrap();
    }
}

#[test]
fn automatic_boundary_preserves_each_byte_and_reopens_for_rate_change() {
    let _fixture = Fixture::start();
    wav(0, 44_100, 16);
    wav(1, 44_100, 16);
    wav(2, 96_000, 24);
    qy_play(7, 3, 0);
    pump_until(2000, |s| s.track == 1 && s.playing > 0);
    pump_until(2000, |s| s.track == 2 && s.output_rate == 96000);
    pump_until(2000, |s| s.running == 0);
    let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
    assert_eq!(streams.len(), 2);
    let raw = |i| std::fs::read(test_path(i)).unwrap()[44..].to_vec();
    assert!(streams[0].1 == [raw(0), raw(1)].concat());
    assert!(streams[1].1 == raw(2));
}

#[test]
fn missing_next_file_does_not_block_the_following_song() {
    let _fixture = Fixture::start();
    wav(0, 44_100, 16);
    wav(2, 44_100, 16);
    qy_play(8, 3, 0);
    let before = snapshot().notice_seq;
    let valid = pump_until(1500, |s| s.track == 2 && s.playing > 0);
    assert_eq!(valid.skipped, 1);
    // The listener is told which track was skipped and why.
    assert_ne!(valid.notice_seq, before);
    assert_eq!((valid.notice_track, valid.notice_kind), (1, 1));
}

#[test]
fn stale_timestamp_after_last_valid_write_does_not_kill_the_queue() {
    let _fixture = Fixture::start();
    let before = snapshot().estimated_drains;
    DRIVER.lock().unwrap().stale_clock = true;
    wav(0, 44_100, 16);
    wav(1, 96_000, 24);
    qy_play(9, 2, 0);
    pump_until(1800, |s| {
        s.track == 1 && s.output_rate == 96000 && s.playing > 0
    });
    assert_eq!(snapshot().estimated_drains, before + 1);
    assert_eq!(DRIVER.lock().unwrap().streams[0].1.len(), 44100 * 4);
}

#[test]
fn shuffled_round_keeps_the_selected_song_and_follows_the_actual_audio() {
    let _fixture = Fixture::start();
    for i in 0..3 {
        wav(i, 44_100, 16);
    }
    qy_command(5, 3);
    qy_play(10, 3, 1);
    let first = pump_until(1800, |s| s.playing > 0);
    assert_eq!((first.track, first.mode), (1, 3));
    let second = pump_until(1800, |s| s.playing > 0 && s.track != 1);
    let last = pump_until(1800, |s| {
        s.playing > 0 && s.track != 1 && s.track != second.track
    });
    let next = pump_until(1800, |s| s.playing > 0 && s.track != last.track);
    let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
    let expected = [1, second.track, last.track].map(|track| 0x21 + track as u8);
    let indices: Vec<_> = streams[0].1.chunks(4 * 44100).map(|c| c[0]).collect();
    assert_eq!(indices, expected);
    qy_command(2, 0);
    assert_eq!(snapshot().track, last.track);
    qy_command(3, 0);
    assert_eq!(snapshot().track, next.track);
}

#[test]
fn repeat_reopens_same_track_then_manual_skip_changes_it() {
    let _fixture = Fixture::start();
    wav(0, 44100, 16);
    wav(1, 48000, 16);
    qy_command(5, 1);
    qy_play(11, 2, 1);
    let second = pump_until(1800, |s| {
        s.playing > 0 && DRIVER.lock().unwrap().streams.len() == 2
    });
    assert_eq!(
        (second.track, second.mode, second.output_rate),
        (1, 1, 48000)
    );
    qy_command(3, 0);
    pump_until(1000, |s| s.track == 0 && s.output_rate == 44100);
}

#[test]
fn flac_mp3_flac_auto_advance_reopens_for_encoding_and_rate() {
    let _fixture = Fixture::start();
    for (index, rate, bits, codec, format) in [
        (0, 44100, 16, "flac", "flac"),
        (1, 44100, 16, "libmp3lame", "mp3"),
        (2, 96000, 24, "flac", "flac"),
    ] {
        wav(index, rate, bits);
        let input = test_path(index);
        let target = input.with_extension(format);
        assert!(
            std::process::Command::new("ffmpeg")
                .args(["-nostdin", "-y", "-v", "error", "-i"])
                .arg(&input)
                .args(["-codec:a", codec])
                .arg(&target)
                .status()
                .unwrap()
                .success()
        );
        std::fs::rename(target, input).unwrap();
    }
    qy_play(12, 3, 0);
    pump_until(1800, |s| {
        s.playing > 0 && s.track == 0 && s.output_bits == 16
    });
    pump_until(1800, |s| {
        s.playing > 0 && s.track == 1 && s.lossy == 1 && s.output_float == 1
    });
    pump_until(1800, |s| {
        s.playing > 0 && s.track == 2 && s.source_rate == 96000 && s.read_rate == 96000
    });
    let end = pump_until(1800, |s| s.running == 0);
    assert_eq!((end.skipped, end.underruns), (0, 0.0));
    let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
    assert_eq!(streams.len(), 3);
    assert_eq!(streams[0].1.len(), 44100 * 4);
    assert_eq!(streams[1].1.len(), 44100 * 8);
    assert_eq!(streams[2].1.len(), 96000 * 6);
    assert!(streams[0].1.iter().all(|&b| b == 0x21));
    assert!(streams[2].1.iter().all(|&b| b == 0x23));
}

#[test]
fn switching_mode_while_paused_preserves_the_selected_song_and_its_position() {
    let _fixture = Fixture::start();
    wav(0, 44100, 16);
    wav(1, 44100, 16);
    qy_play(17, 2, 0);
    pump_until(900, |s| s.playing > 0);
    qy_command(4, 350);
    pump_until(1000, |s| s.position_ms >= 340.0 && s.playing > 0);
    qy_command(0, 0);
    pump_until(600, |s| s.playing == 0);
    qy_command(5, 1);
    let paused = pump_until(900, |s| {
        s.mode == 1 && s.track == 0 && s.position_ms >= 340.0 && s.output_rate == 0
    });
    assert_eq!(paused.playing, 0);
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(snapshot().running, 1);
    assert!(!DRIVER.lock().unwrap().running);
    qy_command(4, 650);
    assert!((snapshot().position_ms - 650.).abs() < 1.);
    qy_command(1, 0);
    pump_until(900, |s| s.playing > 0 && s.position_ms >= 640.0);
}

#[test]
fn seeking_inside_flac_continues_from_the_target() {
    let _fixture = Fixture::start();
    wav(0, 44100, 16);
    let input = test_path(0);
    let target = input.with_extension("flac");
    assert!(
        std::process::Command::new("ffmpeg")
            .args(["-nostdin", "-y", "-v", "error", "-i"])
            .arg(&input)
            .args(["-codec:a", "flac"])
            .arg(&target)
            .status()
            .unwrap()
            .success()
    );
    std::fs::rename(target, input).unwrap();
    qy_play(18, 1, 0);
    pump_until(1500, |s| s.playing > 0);
    qy_command(4, 500);
    pump_until(1500, |s| s.playing > 0 && s.position_ms >= 495.);
    let end = pump_until(1400, |s| s.running == 0);
    assert_eq!((end.skipped, end.underruns), (0, 0.0));
}

#[test]
fn unplugged_output_pauses_until_the_user_resumes() {
    let _fixture = Fixture::start();
    wav(0, 44100, 16);
    qy_play(19, 1, 0);
    pump_until(900, |s| s.playing > 0);
    let cookie = DRIVER.lock().unwrap().cookie as *const c_void;
    // A new device appearing does not pause; losing the current one does.
    crate::output::qy_oh_device_change(cookie, 1);
    crate::output::qy_oh_device_change(cookie, 2);
    // Nothing more reaches the (now different) device after the event.
    let at = DRIVER.lock().unwrap().position;
    let paused = pump_until(600, |s| s.playing == 0);
    assert_eq!(DRIVER.lock().unwrap().position, at);
    assert_eq!(
        (paused.play_intent, paused.focus_lost, paused.running),
        (0, 0, 1)
    );
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(DRIVER.lock().unwrap().position, at);
    assert!(!DRIVER.lock().unwrap().running);
    qy_command(1, 0);
    pump_until(900, |_| DRIVER.lock().unwrap().position > at + 4410);
}

#[test]
fn ui_clock_subtracts_audio_still_in_system_buffers() {
    let _fixture = Fixture::start();
    wav(0, 44100, 16);
    {
        let mut d = DRIVER.lock().unwrap();
        d.lag = 11_025;
        d.realtime = true;
    }
    qy_play(20, 1, 0);
    let heard = pump_until(900, |s| s.playing > 0 && s.position_ms > 300.0);
    let consumed = Player::global()
        .shared
        .lock()
        .status
        .unwrap()
        .position_frames;
    // Allow for status throttling between the two reads.
    let behind = consumed as f64 / 44.1 - heard.position_ms;
    assert!((200.0..=300.0).contains(&behind), "{behind} ms");
    // Without a usable timestamp the last estimate stays.
    DRIVER.lock().unwrap().stale_clock = true;
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(Player::global().shared.backlog.load(Relaxed), 11_025);
}

#[test]
fn following_tracks_are_opened_ahead_by_the_prefetch_thread() {
    let _fixture = Fixture::start();
    for track in 0..3 {
        wav(track, 44100, 16);
    }
    RESOLVED.lock().unwrap().clear();
    qy_play(21, 3, 0);
    pump_until(3000, |s| s.running == 0);
    let resolved = std::mem::take(&mut *RESOLVED.lock().unwrap());
    let tracks: Vec<_> = resolved.iter().map(|(t, _)| *t).collect();
    // Each track is resolved once; the later ones ahead of time.
    assert_eq!(tracks, [0, 1, 2]);
    assert_ne!(resolved[0].1.as_deref(), Some("qy-prefetch"));
    assert!(
        resolved[1..]
            .iter()
            .all(|(_, t)| t.as_deref() == Some("qy-prefetch"))
    );
}

#[test]
fn system_underflows_reach_the_snapshot() {
    let _fixture = Fixture::start();
    wav(0, 44100, 16);
    {
        let mut d = DRIVER.lock().unwrap();
        d.realtime = true;
        d.system_underflows = 4;
    }
    let base = snapshot().system_underruns;
    qy_play(22, 1, 0);
    // The count is polled about twice a second.
    pump_until(1500, |s| s.playing > 0 && s.system_underruns >= base + 4.0);
}

#[test]
fn title_follows_the_audio_still_in_system_buffers() {
    let _fixture = Fixture::start();
    wav(0, 44100, 16);
    wav(1, 44100, 16);
    {
        let mut d = DRIVER.lock().unwrap();
        d.lag = 11_025;
        d.realtime = true;
    }
    qy_play(23, 2, 0);
    pump_until(3000, |_| Player::global().shared.lock().track == 1);
    // The stream went on, but the last quarter second of track 0 is still queued.
    let tail = snapshot();
    assert_eq!(Player::global().shared.lock().tail.unwrap().end, 44_100);
    assert_eq!(tail.track, 0);
    assert_eq!(tail.source_rate, 44100);
    assert!(
        (700.0..=1000.0).contains(&tail.position_ms),
        "{} ms",
        tail.position_ms
    );
    let next = pump_until(1000, |s| s.track == 1);
    assert!(next.position_ms < 300.0, "{} ms", next.position_ms);
    // A user skip is heard at once: no tail is shown.
    qy_command(2, 0);
    assert_eq!(snapshot().track, 0);
}

#[test]
fn a_lossless_container_the_system_plays_directly_is_preferred() {
    let _fixture = Fixture::start();
    wav(0, 44100, 16);
    // Only S32LE reports direct playback: the 16-bit file goes out padded.
    DRIVER.lock().unwrap().direct_only = 3;
    qy_play(24, 1, 0);
    let playing = pump_until(1500, |s| s.playing > 0);
    assert_eq!((playing.output_bits, playing.direct), (32, 2));
    pump_until(3000, |s| s.running == 0);
    let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
    let raw = std::fs::read(test_path(0)).unwrap()[44..].to_vec();
    let padded: Vec<u8> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .flat_map(|s| [0, 0, s[0], s[1]])
        .collect();
    assert_eq!(streams.len(), 1);
    assert!(streams[0].1 == padded);
}

#[test]
fn backlog_beyond_a_second_is_kept_when_the_route_reports_that_latency() {
    let _fixture = Fixture::start();
    // A short fixture can reach EOF before the first pull in release builds.
    // Exceed the queue capacity so the low-water mark has eligible pulls.
    wav_seconds(0, 44100, 16, 30);
    {
        let mut d = DRIVER.lock().unwrap();
        d.lag = 66_150;
        d.latency_ms = 2000;
        d.realtime = true;
    }
    qy_play(25, 1, 0);
    let heard = pump_until(3000, |s| s.playing > 0 && s.position_ms > 200.0);
    assert_eq!(Player::global().shared.backlog.load(Relaxed), 66_150);
    assert_eq!(heard.offload, 2);
    assert!(heard.queue_low_ms >= 0.0);
}

#[test]
fn a_restored_queue_waits_paused_and_resumes_at_the_saved_frame() {
    let _fixture = Fixture::start();
    wav(0, 44100, 16);
    wav(1, 44100, 16);
    qy_restore(26, 2, 1, 500, 44100);
    std::thread::sleep(Duration::from_millis(50));
    let parked = snapshot();
    assert_eq!(
        (parked.track, parked.playing, parked.play_intent),
        (1, 0, 0)
    );
    assert_eq!(parked.position_ms, 500.0);
    assert!(DRIVER.lock().unwrap().streams.is_empty());
    // Moving the slider before resuming moves the start.
    qy_command(4, 600);
    assert_eq!(snapshot().position_ms, 600.0);
    qy_command(1, 0);
    pump_until(3000, |s| s.running == 0);
    let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
    let raw = std::fs::read(test_path(1)).unwrap()[44..].to_vec();
    assert_eq!(streams.len(), 1);
    assert!(streams[0].1 == raw[26_460 * 4..]);
}

#[test]
fn the_shown_position_never_steps_back_when_the_estimate_is_corrected() {
    let _fixture = Fixture::start();
    wav_seconds(0, 44100, 16, 3);
    DRIVER.lock().unwrap().realtime = true;
    qy_play(27, 1, 0);
    let before = pump_until(2000, |s| s.playing > 0 && s.position_ms > 500.0);
    // A fresh timestamp says a quarter second more is still buffered.
    DRIVER.lock().unwrap().lag = 11_025;
    let mut last = before.position_ms;
    let after = pump_until(2000, |s| {
        assert!(s.position_ms >= last, "{} after {last}", s.position_ms);
        last = last.max(s.position_ms);
        s.position_ms > before.position_ms + 400.0
    });
    assert!(after.position_ms > before.position_ms);
}

#[test]
fn device_change_refreshes_support_without_reopening_the_stream() {
    let _fixture = Fixture::start();
    wav_seconds(0, 44100, 16, 5);
    qy_play(31, 1, 0);
    let first = pump_until(1500, |s| s.playing > 0);
    assert_eq!(
        (first.direct, first.offload, first.stream_effect),
        (2, 2, 1)
    );
    {
        let mut d = DRIVER.lock().unwrap();
        d.direct_only = 3;
        d.no_offload = true;
        d.default_effect = true;
        crate::output::qy_oh_device_change(d.cookie as *const c_void, 1);
    }
    let switched = pump_until(1000, |s| s.direct == 1 && s.offload == 1);
    assert_eq!(switched.stream_effect, 2);
    assert_eq!(switched.stream_id, first.stream_id);
    assert_eq!(switched.output_bits, 16);
    assert_eq!(switched.playing, 1);

    // Two routes can have identical capabilities but different effect modes.
    {
        let mut d = DRIVER.lock().unwrap();
        d.default_effect = false;
        crate::output::qy_oh_device_change(d.cookie as *const c_void, 1);
    }
    let restored = pump_until(1000, |s| s.stream_effect == 1);
    assert_eq!((restored.direct, restored.offload), (1, 1));
    assert_eq!(restored.stream_id, first.stream_id);
    assert_eq!(DRIVER.lock().unwrap().streams.len(), 1);
}

// External fixture driver: invoked once per case by tools/fidelity.py. Each
// fresh process isolates the global player, track history and error counters.
#[test]
#[ignore = "needs the input and output paths supplied by tools/fidelity.py"]
fn capture_fidelity_pcm() {
    use crate::decoder::{FormatsDecoder, tests::decode};
    use std::{env, fs};

    let _fixture = Fixture::start();
    let input = fs::read("input").unwrap();
    let rate = env::var("QY_RATE").unwrap().parse::<u32>().unwrap();
    let bits = env::var("QY_BITS").unwrap().parse::<u8>().unwrap();
    let sample = env::var("QY_FORMAT").unwrap().parse::<u32>().unwrap();
    let width = [0, 16, 24, 32, 32][sample as usize];

    let (mut decoder, _) = FormatsDecoder::new().unwrap();
    let (source, words) = decode(&mut decoder, &input, 1009);
    assert_eq!(
        (source.sample_rate(), source.bits(), source.channels()),
        (rate, bits, 2)
    );
    assert_eq!(source.is_lossy(), sample == 4);
    let decoded: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    fs::write("decoded", decoded).unwrap();

    fs::write(test_path(0), input).unwrap();
    DRIVER.lock().unwrap().direct_only = sample as i32;
    qy_command(7, 1); // Exercise the visualization tap during playback.
    qy_play(82, 1, 0);
    let active = pump_until(5000, |s| s.read_rate > 0 && s.playing > 0);
    assert_eq!(
        (active.source_rate, active.output_rate, active.read_rate),
        (rate, rate, rate)
    );
    assert_eq!((active.read_channels, active.read_sample), (2, sample));
    assert_eq!(active.source_bits, u32::from(bits));
    assert_eq!(
        (active.output_bits, active.output_float),
        (width, u32::from(sample == 4))
    );
    let done = pump_until(30000, |s| s.running == 0);
    assert_eq!((done.skipped, done.notice_seq), (0, 0));
    let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].0 as u32, rate);
    fs::write("rendered", &streams[0].1).unwrap();
}
