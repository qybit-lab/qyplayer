//! Thin C ABI owned by the application process.
use std::ffi::{c_char, c_int};
use std::fs::File;
use std::io;
use std::os::fd::FromRawFd;
use std::sync::atomic::Ordering::Relaxed;

use crate::player::Player;
use crate::visual::WINDOW;

unsafe extern "C" {
    fn qy_status_changed();
    fn qy_resolve_fd(generation: u32, track: u32) -> c_int;
}

pub fn changed() {
    // Only the non-real-time player worker signals discrete transitions.
    unsafe {
        qy_status_changed();
    }
}

pub fn open_track(generation: u32, track: u32) -> io::Result<File> {
    // The resolver returns a new close-on-exec descriptor, or -1 on failure.
    let fd = unsafe { qy_resolve_fd(generation, track) };
    if fd < 0 {
        return Err(io::Error::other("无法读取已授权的音乐文件"));
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[repr(C)]
#[derive(Default)]
struct Snapshot {
    generation: u32,
    track: u32,
    loaded: u32,
    running: u32,
    playing: u32,
    play_intent: u32,
    focus_lost: u32,
    mode: u32,
    estimated_drains: u32,
    skipped: u32,
    source_rate: u32,
    source_bits: u32,
    source_channels: u32,
    source_float: u32,
    lossy: u32,
    output_rate: u32,
    output_bits: u32,
    output_float: u32,
    file_rate: u32,
    file_bits: u32,
    file_channels: u32,
    read_rate: u32,
    read_channels: u32,
    read_sample: u32,
    stream_id: u32,
    stream_effect: u32,
    direct: u32,
    notice_seq: u32,
    notice_track: u32,
    notice_kind: u32,
    notice_value: u32,
    offload: u32,
    file_bytes: f64,
    position_ms: f64,
    duration_ms: f64,
    underruns: f64,
    queued: f64,
    mp3_shortfall: f64,
    mp3_trailing: f64,
    system_underruns: f64,
    /// Least queued audio since the last play request in ms, -1 if not measured.
    queue_low_ms: f64,
}

// `QySnapshot` in module.cpp mirrors this layout field by field, and the
// visual window is `QY_SPECTRUM_WINDOW` there. Both sides assert the same
// numbers, so a field added on one side only fails to compile.
const _: () = assert!(std::mem::size_of::<Snapshot>() == 200);
const _: () = assert!(std::mem::offset_of!(Snapshot, file_bytes) == 128);
const _: () = assert!(WINDOW == 512);

#[unsafe(no_mangle)]
extern "C" fn qy_play(generation: u32, count: u32, track: u32) {
    Player::global().play(generation, count, track);
}

#[unsafe(no_mangle)]
extern "C" fn qy_restore(generation: u32, count: u32, track: u32, millis: u32, rate: u32) {
    Player::global().restore(generation, count, track, millis, rate);
}

#[unsafe(no_mangle)]
extern "C" fn qy_command(kind: u32, value: u32) {
    let player = Player::global();
    match kind {
        0 => player.set_paused(true),
        1 => player.set_paused(false),
        2 => player.skip(-1),
        3 => player.skip(1),
        4 => player.seek(value),
        5 => match value {
            0 => player.set_mode(crate::order::Mode::Sequence),
            1 => player.set_mode(crate::order::Mode::Single),
            3 => player.set_mode(crate::order::Mode::Shuffle),
            _ => {}
        },
        6 => player.stop(),
        7 => player.shared.visual.set_enabled(value != 0),
        _ => {}
    }
}

#[unsafe(no_mangle)]
extern "C" fn qy_snapshot(
    out: &mut Snapshot,
    error: &mut [c_char; 768],
    diagnostic: &mut [c_char; 768],
) {
    let player = Player::global();
    let mut state = player.shared.lock();
    let heard = state
        .status
        .map(|status| heard(&player.shared, &mut state, status));
    *out = Snapshot {
        generation: state.generation,
        track: heard.map_or(state.track, |h| h.track),
        loaded: state.loaded.into(),
        running: state.running.into(),
        playing: (state.running
            && state.play_intent
            && state
                .status
                .is_some_and(|s| s.active && !s.paused && s.device.is_some()))
        .into(),
        play_intent: state.play_intent.into(),
        focus_lost: player.shared.focus_lost.load(Relaxed).into(),
        mode: state.order.mode as u32,
        estimated_drains: player.shared.estimated_drains.load(Relaxed) as u32,
        skipped: state.status.map_or(0, |s| s.skipped_tracks),
        system_underruns: player.shared.system_underflows.load(Relaxed) as f64,
        queue_low_ms: player.shared.queue_low_ms().map_or(-1.0, |ms| ms as f64),
        queued: if state.status.is_some_and(|s| s.device.is_some()) {
            player.shared.queued.load(Relaxed) as f64
        } else {
            0.0
        },
        ..Default::default()
    };
    if let (Some(status), Some(heard)) = (state.status, heard) {
        out.underruns = status.underrun_events as f64;
        if let Some(source) = heard.source {
            out.source_rate = source.sample_rate();
            out.source_bits = source.bits().into();
            out.source_channels = source.channels().into();
            out.source_float = source.encoding().float_bits().is_some().into();
            out.lossy = source.is_lossy().into();
            let frames_to_ms = 1000.0 / f64::from(source.sample_rate());
            out.position_ms = heard.frames as f64 * frames_to_ms;
            if let Ok(facts) = player.shared.decoding.facts.lock()
                && let Some(file) = facts.get(&heard.track)
            {
                out.file_rate = file.rate;
                out.file_bits = file.bits;
                out.file_channels = file.channels;
                out.file_bytes = file.bytes as f64;
                out.duration_ms = file.frames as f64 * frames_to_ms;
                out.mp3_shortfall = file.tail_shortfall as f64;
                out.mp3_trailing = f64::from(u8::from(file.trailing_data));
            }
        }
        if let Some(output) = status.device {
            out.output_rate = output.sample_rate();
            if let Ok(applied) = player.shared.readback.lock()
                && let Some(device) = *applied
                && device.rate == out.output_rate
                && device.channels == u32::from(output.channels())
            {
                out.read_rate = device.rate;
                out.read_channels = device.channels;
                out.read_sample = device.sample;
                out.stream_id = device.stream_id;
                out.stream_effect = device.stream_effect;
                out.direct = device.direct;
                out.offload = device.offload;
            }
            out.output_bits = output.container_bits().into();
            out.output_float = output.encoding().float_bits().is_some().into();
        }
    }
    if state.status.is_none()
        && let Some(parked) = state.parked
    {
        out.position_ms = f64::from(parked.millis);
    }
    if let Ok(notice) = player.shared.decoding.notice.lock() {
        out.notice_seq = notice.seq;
        out.notice_track = notice.track;
        out.notice_kind = notice.kind;
        out.notice_value = notice.value;
    }
    copy_text(error, &state.error);
    copy_text(diagnostic, &state.diagnostic);
}

/// What is being heard: the track, its format and its position, after
/// subtracting the frames still in system buffers. When the stream went straight
/// on to the next track and those buffers still hold the previous track's tail,
/// this is the previous track. Title, progress, lyrics and the pulse all use it.
#[derive(Clone, Copy)]
struct Heard {
    track: u32,
    source: Option<qy_pcm_format::SourceFormat>,
    frames: u64,
}

fn heard(
    shared: &crate::player::Shared,
    state: &mut crate::player::State,
    status: qy_player::Status,
) -> Heard {
    let heard = estimate(shared, state, status);
    // The estimate can step back when a new timestamp corrects an extrapolation
    // (low-power routes stamp rarely). Within one track and seek, hold the
    // shown position until the audio catches up instead of moving backwards;
    // a larger step (more than two seconds) is a real jump and is shown.
    let key = crate::player::Shown {
        generation: state.generation,
        track: heard.track,
        seeks: status.user_seeks,
        frames: heard.frames,
    };
    let limit = heard.source.map_or(0, |f| 2 * u64::from(f.sample_rate()));
    if let Some(last) = state.shown
        && last
            == (crate::player::Shown {
                frames: last.frames,
                ..key
            })
        && heard.frames < last.frames
        && last.frames - heard.frames <= limit
    {
        return Heard {
            frames: last.frames,
            ..heard
        };
    }
    state.shown = Some(key);
    heard
}

fn estimate(
    shared: &crate::player::Shared,
    state: &crate::player::State,
    status: qy_player::Status,
) -> Heard {
    let current = |frames| Heard {
        track: state.track,
        source: status.source,
        frames,
    };
    if status.device.is_none() {
        return current(status.position_frames);
    }
    let backlog = shared.backlog.load(Relaxed);
    match state.tail {
        Some(tail) if status.position_frames < backlog => Heard {
            track: tail.track,
            source: tail.source,
            frames: tail.end.saturating_sub(backlog - status.position_frames),
        },
        _ => current(status.position_frames.saturating_sub(backlog)),
    }
}

fn copy_text(out: &mut [c_char; 768], text: &str) {
    let mut end = text.len().min(out.len() - 1);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    for (dest, byte) in out.iter_mut().zip(text.bytes().take(end)) {
        *dest = byte as c_char;
    }
    out[end] = 0;
}

/// Band levels for the pulse animation (called from an ArkTS TaskPool worker).
#[unsafe(no_mangle)]
extern "C" fn qy_analyze(samples: &[f32; WINDOW], rate: u32, out: &mut [f64; 4]) {
    *out = crate::spectrum::analyze(samples, rate);
}

#[unsafe(no_mangle)]
extern "C" fn qy_visual(out: &mut [f32; WINDOW]) -> u32 {
    let player = Player::global();
    let mut state = player.shared.lock();
    match state.status {
        Some(status)
            if player.shared.visual.enabled()
                && state.play_intent
                && status.active
                && !status.paused =>
        {
            let heard = heard(&player.shared, &mut state, status);
            player.shared.visual.read(heard.track, heard.frames, out)
        }
        _ => 0,
    }
}

#[cfg(all(test, not(target_env = "ohos")))]
mod transitions;
