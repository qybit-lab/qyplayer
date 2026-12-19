//! OHAudio pull backend. The audio-service callback is the sole queue consumer.
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr::{NonNull, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::*};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use qy_core::{DeviceFormat, SampleEncoding, SourceFormat};
use qy_pcm_format::{queue::Watermark, ring::FrameConsumer};
use qy_player::backend::{Backend, PendingStream, RunningStream};
use qy_player::render::{
    ApiError, ApiOp, ErrorCode, MAX_UNDERRUN_RECORDS, PriorityRecord, RenderControl, RenderEnd,
    RenderReport,
};
use qy_player::report::{AppliedParams, AttemptRecord, Negotiation, OpenFailure, Submission};

use crate::{decoder::Problem, format::candidates, player::Shared};

unsafe extern "C" {
    fn qy_oh_open(
        rate: i32,
        channels: i32,
        sample: i32,
        cookie: *mut c_void,
        renderer: *mut *mut c_void,
        rate_read: *mut i32,
        channels_read: *mut i32,
        sample_read: *mut i32,
        stream_id: *mut u32,
    ) -> i32;
    fn qy_oh_disable_effects(renderer: *mut c_void) -> u32;
    fn qy_oh_effect_mode(renderer: *mut c_void) -> u32;
    fn qy_oh_start(renderer: *mut c_void) -> i32;
    fn qy_oh_pause(renderer: *mut c_void) -> i32;
    fn qy_oh_position(renderer: *mut c_void) -> i64;
    fn qy_oh_presented(renderer: *mut c_void, rate: i32, not_before_ns: i64) -> i64;
    fn qy_oh_now_ns() -> i64;
    fn qy_oh_underflows(renderer: *mut c_void) -> i64;
    fn qy_oh_direct_supported(rate: i32, channels: i32, sample: i32) -> i32;
    fn qy_oh_offload_supported(rate: i32, channels: i32, sample: i32) -> i32;
    fn qy_oh_latency_ms(renderer: *mut c_void) -> i32;
    fn qy_oh_tail_wait_ms(renderer: *mut c_void, rate: i32) -> i32;
    fn qy_oh_close(renderer: *mut c_void) -> i32;
}

#[derive(Clone, Copy)]
pub(crate) struct Readback {
    pub rate: u32,
    pub channels: u32,
    pub sample: u32,
    pub stream_id: u32,
    pub stream_effect: u32,
    /// Whether the system can play this format to the current device without
    /// its mixer (OHAudio direct playback): 2 yes, 1 no, 0 unknown.
    pub direct: u32,
    /// Whether the system has a low-power (offload) path for this format and
    /// device, used at its discretion (typically with the screen off): same codes.
    pub offload: u32,
}

pub(crate) struct Output(pub Arc<Shared>);

#[derive(Clone, Debug)]
pub(crate) struct Attempt {
    format: DeviceFormat,
    result: i32,
}

impl AttemptRecord for Attempt {
    fn requested(&self) -> DeviceFormat {
        self.format
    }
    fn describe(&self) -> String {
        format!("OHAudio {}", self.result)
    }
    fn applied(&self) -> Option<AppliedParams> {
        (self.result == 0).then_some(AppliedParams {
            format: Some(self.format),
            buffer_frames: None,
            period_frames: None,
            note: Some("OHAudio renderer stream parameters only"),
        })
    }
}

pub(crate) struct Pending {
    renderer: Option<NonNull<c_void>>,
    callback: Box<Callback>,
    negotiation: Negotiation<Attempt>,
    format: DeviceFormat,
    shared: Arc<Shared>,
    /// Largest plausible backlog in frames: a second plus the route latency.
    /// Offload and wireless routes can hold more than a second.
    backlog_cap: u64,
}

// The renderer handle is moved from its builder to one owning worker thread.
unsafe impl Send for Pending {}

struct Callback {
    data: UnsafeCell<Option<AudioData>>,
    frame_bytes: usize,
    interrupt: AtomicI32,
    error: AtomicI32,
    /// The output device went away. Feed nothing until the pause is applied,
    /// so that music does not continue on the phone speaker.
    device_lost: AtomicBool,
    route_changed: AtomicBool,
    last_media_frame: AtomicU64,
    packets: AtomicU64,
    queued: AtomicU64,
    /// Fewest frames left in the queue after a full write, outside EOF: the
    /// headroom the producer kept. Shortages are counted as underruns instead.
    queue_low: AtomicU64,
}

// data is installed before start, owned by the serial OHAudio writer until
// release returns, then consumed by the worker. Other callbacks use atomics.
unsafe impl Sync for Callback {}

struct AudioData {
    consumer: FrameConsumer,
    ctl: Arc<RenderControl>,
}

fn sample_enum(format: DeviceFormat) -> i32 {
    if format.encoding() == SampleEncoding::Float32 {
        return 4;
    }
    match format.container_bits() {
        16 => 1,
        24 => 2,
        _ => 3,
    }
}

fn support_code(answer: i32) -> u32 {
    match answer {
        1 => 2,
        0 => 1,
        _ => 0,
    }
}

/// Prefer a lossless format that reports direct support. The system chooses
/// the actual route. Packing in a wider container only adds padding.
fn by_preference(source: SourceFormat) -> Vec<(DeviceFormat, u32)> {
    let mut formats: Vec<_> = candidates(source)
        .map(|format| {
            let direct = support_code(unsafe {
                qy_oh_direct_supported(
                    format.sample_rate() as i32,
                    i32::from(format.channels()),
                    sample_enum(format),
                )
            });
            (format, direct)
        })
        .collect();
    if let Some(index) = formats.iter().position(|&(_, direct)| direct == 2) {
        let preferred = formats.remove(index);
        formats.insert(0, preferred);
    }
    formats
}

fn backlog_limit(renderer: *mut c_void, rate: u32) -> u64 {
    let latency = unsafe { qy_oh_latency_ms(renderer) };
    let rate = u64::from(rate);
    rate + u64::try_from(latency).map_or(0, |ms| ms.min(10_000) * rate / 1000)
}

impl Backend for Output {
    type Attempt = Attempt;
    type Pending = Pending;

    fn open(&mut self, source: &SourceFormat) -> Result<Pending, OpenFailure<Attempt>> {
        let mut negotiation = Negotiation::new(*source);
        for (format, direct) in by_preference(*source) {
            let callback = Box::new(Callback {
                data: UnsafeCell::new(None),
                frame_bytes: usize::from(format.block_align()),
                interrupt: AtomicI32::new(0),
                error: AtomicI32::new(0),
                device_lost: AtomicBool::new(false),
                route_changed: AtomicBool::new(false),

                last_media_frame: AtomicU64::new(0),
                packets: AtomicU64::new(0),
                queued: AtomicU64::new(0),
                queue_low: AtomicU64::new(u64::MAX),
            });
            let mut renderer = null_mut();
            let (mut rate, mut channels, mut sample) = (0, 0, -1);
            let mut stream_id = 0;
            let requested_rate = format.sample_rate() as i32;
            let requested_channels = i32::from(format.channels());
            let requested_sample = sample_enum(format);
            // The callback context points to its stable allocation until release.
            let mut result = unsafe {
                qy_oh_open(
                    requested_rate,
                    requested_channels,
                    requested_sample,
                    (&*callback as *const Callback).cast_mut().cast(),
                    &mut renderer,
                    &mut rate,
                    &mut channels,
                    &mut sample,
                    &mut stream_id,
                )
            };
            if result == 0
                && (rate != requested_rate
                    || channels != requested_channels
                    || sample != requested_sample)
            {
                result = -100;
            }
            negotiation.attempts.push(Attempt { format, result });
            if let Some(renderer) = NonNull::new(renderer) {
                if result == 0 {
                    // Stream effect mode is independent of system mixing and device DSP.
                    let stream_effect = unsafe { qy_oh_disable_effects(renderer.as_ptr()) };
                    let offload = support_code(unsafe {
                        qy_oh_offload_supported(
                            requested_rate,
                            requested_channels,
                            requested_sample,
                        )
                    });
                    let backlog_cap = backlog_limit(renderer.as_ptr(), format.sample_rate());
                    // Keep the successful OHAudio getter values separate from the request.
                    if let Ok(mut current) = self.0.readback.lock() {
                        *current = Some(Readback {
                            rate: rate as u32,
                            channels: channels as u32,
                            sample: sample as u32,
                            stream_id,
                            stream_effect,
                            direct,
                            offload,
                        });
                    }
                    self.0.backlog.store(0, Relaxed);
                    negotiation.chosen = Some(negotiation.attempts.len() - 1);
                    return Ok(Pending {
                        renderer: Some(renderer),
                        callback,
                        negotiation,
                        format,
                        shared: self.0.clone(),
                        backlog_cap,
                    });
                }
                if unsafe { qy_oh_close(renderer.as_ptr()) } != 0 {
                    // On failed release the system may still hold the callback pointer.
                    Box::leak(callback);
                }
            }
        }
        let message = if negotiation.attempts.is_empty() {
            "OHAudio 不支持此声道布局或 PCM 编码".into()
        } else {
            format!(
                "OHAudio 无法按原采样率 {} Hz 和原精度打开音频流（{}）",
                source.sample_rate(),
                negotiation
                    .attempts
                    .iter()
                    .map(Attempt::describe)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        self.0.decoding.report(
            if negotiation.attempts.is_empty() {
                Problem::DeviceFormat
            } else {
                Problem::DeviceRate
            },
            source.sample_rate(),
        );
        self.0.lock().error = message.clone();
        Err(OpenFailure {
            negotiation,
            message,
        })
    }
}

impl PendingStream for Pending {
    type Attempt = Attempt;
    type Running = Running;

    fn format(&self) -> DeviceFormat {
        self.format
    }
    fn negotiation(&self) -> &Negotiation<Attempt> {
        &self.negotiation
    }
    fn submission(&self) -> Submission {
        Submission::ShortWrite {
            buffer_frames: None,
        }
    }
    fn start(mut self, consumer: FrameConsumer, ctl: Arc<RenderControl>) -> Running {
        *self.callback.data.get_mut() = Some(AudioData {
            consumer,
            ctl: ctl.clone(),
        });
        let worker = thread::spawn(move || self.run(ctl));
        Running(worker)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(renderer) = self.renderer.take()
            && unsafe { qy_oh_close(renderer.as_ptr()) } != 0
        {
            self.retain_failed_callback();
        }
    }
}

pub(crate) struct Running(JoinHandle<(Option<FrameConsumer>, RenderReport)>);

impl RunningStream for Running {
    fn is_finished(&self) -> bool {
        self.0.is_finished()
    }
    fn join(self) -> (Option<FrameConsumer>, Option<RenderReport>) {
        self.0
            .join()
            .map_or((None, None), |(consumer, report)| (consumer, Some(report)))
    }
}

impl Pending {
    fn run(mut self, ctl: Arc<RenderControl>) -> (Option<FrameConsumer>, RenderReport) {
        let Some(renderer) = self.renderer.take() else {
            unreachable!("unopened OHAudio stream");
        };
        let renderer = renderer.as_ptr();
        let mut end = self.render(&ctl, renderer);
        if matches!(end, RenderEnd::Error(_)) {
            self.shared.decoding.report(Problem::OutputFailed, 0);
        }
        let close = unsafe { qy_oh_close(renderer) };
        let consumer = if close == 0 {
            self.callback
                .data
                .get_mut()
                .take()
                .map(|data| data.consumer)
        } else {
            end = api_error(ApiOp::Stop, close);
            None
        };
        let stats = RenderReport {
            priority: PriorityRecord {
                label: "OHAudio",
                registered: Ok(()),
                reverted: None,
            },
            end,
            packets: self.callback.packets.load(Acquire),
            valid_frames: ctl.valid_frames.load(Acquire),
            tail_fill_frames: 0,
            drain_frames: 0,
            paused_frames: 0,
            underrun_frames: ctl.underrun_frames.load(Acquire),
            underrun_events: ctl.underrun_events.load(Acquire),
            underruns: [None; MAX_UNDERRUN_RECORDS],
            watermark: Watermark::new(0, 0),
        };
        if close != 0 {
            self.retain_failed_callback();
        }
        self.shared.queued.store(0, Release);
        self.shared.backlog.store(0, Relaxed);
        ctl.ended.store(true, Release);
        if let Some(producer) = &ctl.producer {
            producer.unpark();
        }
        (consumer, stats)
    }

    fn retain_failed_callback(&mut self) {
        self.shared.lock().error = "OHAudio 释放失败".into();
        // Preserve the context if the system did not relinquish its callback.
        let old = std::mem::replace(
            &mut self.callback,
            Box::new(Callback {
                data: UnsafeCell::new(None),
                frame_bytes: 0,
                interrupt: AtomicI32::new(0),
                error: AtomicI32::new(0),
                device_lost: AtomicBool::new(false),
                route_changed: AtomicBool::new(false),

                last_media_frame: AtomicU64::new(0),
                packets: AtomicU64::new(0),
                queued: AtomicU64::new(0),
                queue_low: AtomicU64::new(u64::MAX),
            }),
        );
        Box::leak(old);
    }

    /// Frames handed to OHAudio that have not been heard yet: system buffers,
    /// device and Bluetooth latency. The UI clock subtracts them. Implausible
    /// values (beyond `backlog_cap`, e.g. right after a route change resets the
    /// position) keep the previous estimate.
    fn measure_backlog(&self, renderer: *mut c_void, started_ns: i64) {
        let rate = self.format.sample_rate();
        let presented = unsafe { qy_oh_presented(renderer, rate as i32, started_ns) };
        let written = self.callback.last_media_frame.load(Acquire);
        if let Ok(presented) = u64::try_from(presented) {
            let backlog = written.saturating_sub(presented);
            if backlog <= self.backlog_cap {
                self.shared.backlog.store(backlog, Relaxed);
            }
        }
    }

    // Query on the renderer worker only. A route change can keep the same
    // stream id. Keep its PCM contract until the next normal stream open.
    fn refresh_route(&mut self, renderer: *mut c_void) {
        let rate = self.format.sample_rate();
        let channels = i32::from(self.format.channels());
        let sample = sample_enum(self.format);
        let direct = support_code(unsafe { qy_oh_direct_supported(rate as i32, channels, sample) });
        let offload =
            support_code(unsafe { qy_oh_offload_supported(rate as i32, channels, sample) });
        // Do not reapply EFFECT_NONE. A failed read clears the previous route's value.
        let stream_effect = unsafe { qy_oh_effect_mode(renderer) };
        self.backlog_cap = backlog_limit(renderer, rate);
        if let Ok(mut current) = self.shared.readback.lock()
            && let Some(info) = current.as_mut()
        {
            info.direct = direct;
            info.offload = offload;
            info.stream_effect = stream_effect;
        }
    }

    fn render(&mut self, ctl: &RenderControl, renderer: *mut c_void) -> RenderEnd {
        let mut playing = false;
        let mut drain = None;
        let mut device_handled = false;
        // System underflows of earlier streams, plus this stream's count.
        let underflow_base = self.shared.system_underflows.load(Relaxed);
        let mut polls = 0u32;
        // When the stream last started; timestamps taken before it are stale.
        let mut started_ns = i64::MAX;

        loop {
            if ctl.stop.load(Acquire) {
                return RenderEnd::Stopped;
            }
            let error = self.callback.error.load(Acquire);
            if error != 0 {
                return api_error(ApiOp::Write, error);
            }
            match self.callback.interrupt.swap(0, AcqRel) {
                1 => self.shared.on_resume_hint(),
                2 => self.shared.on_interrupt(false),
                3 => self.shared.on_interrupt(true),
                _ => {}
            }
            let lost = self.callback.device_lost.load(Acquire);
            if lost && !device_handled && !ctl.pause.load(Acquire) {
                self.shared.on_device_lost();
                #[cfg(all(test, not(target_env = "ohos")))]
                tests::sync_unplug_pause(ctl);
                device_handled = true;
            }
            // Pause can be acknowledged while on_device_lost is returning.
            // Use one observation for both the write gate and renderer state:
            // an immediate resume may otherwise hide the pause from the next poll.
            let paused = ctl.pause.load(Acquire);
            if lost && paused {
                self.callback.device_lost.store(false, Release);
                device_handled = false;
            }
            let want_play = !paused && !self.shared.focus_lost.load(Acquire);
            if want_play != playing {
                let result = unsafe {
                    if want_play {
                        qy_oh_start(renderer)
                    } else {
                        qy_oh_pause(renderer)
                    }
                };
                if result != 0 {
                    return api_error(if want_play { ApiOp::Start } else { ApiOp::Wait }, result);
                }
                playing = want_play;
                if playing {
                    started_ns = unsafe { qy_oh_now_ns() };
                }
                drain = None;
            }
            if self.callback.route_changed.swap(false, AcqRel) {
                self.refresh_route(renderer);
            }
            self.shared
                .queued
                .store(self.callback.queued.load(Relaxed), Relaxed);
            if playing {
                self.measure_backlog(renderer, started_ns);
            }
            let low = self.callback.queue_low.load(Relaxed);
            if low != u64::MAX {
                self.shared
                    .note_queue_low(low * 1000 / u64::from(self.format.sample_rate()));
            }
            polls = polls.wrapping_add(1);
            if polls.is_multiple_of(20) {
                // About twice a second; the count is a diagnostic, not a timing input.
                if let Ok(count) = u64::try_from(unsafe { qy_oh_underflows(renderer) }) {
                    self.shared
                        .system_underflows
                        .store(underflow_base + count, Relaxed);
                }
            }
            if playing
                && ctl.eof.load(Acquire)
                && ctl.valid_frames.load(Acquire) >= ctl.pushed_frames.load(Acquire)
            {
                let now = Instant::now();
                let last = self.callback.last_media_frame.load(Acquire);
                let position = unsafe { qy_oh_position(renderer) };
                if last == 0 || (position >= 0 && position as u64 >= last) {
                    return RenderEnd::Drained;
                }
                // OHAudio may reset its presentation counter on rerouting or
                // stop advancing it after a short write. Only start a grace
                // period *after* EOF and every valid frame left the queue.
                let until = drain.get_or_insert_with(|| {
                    let ms =
                        unsafe { qy_oh_tail_wait_ms(renderer, self.format.sample_rate() as i32) };
                    now + Duration::from_millis(ms.clamp(400, 4000) as u64)
                });
                if now >= *until {
                    self.shared.estimated_drains.fetch_add(1, Relaxed);
                    return RenderEnd::Drained;
                }
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

fn api_error(op: ApiOp, code: i32) -> RenderEnd {
    RenderEnd::Error(ApiError {
        op,
        code: ErrorCode::Errno(code),
    })
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn qy_oh_write(cookie: *const c_void, buffer: *mut u8, bytes: i32) -> i32 {
    if buffer.is_null() || bytes <= 0 {
        return 0;
    }
    // OHAudio lends a writable buffer and invokes this data callback serially.
    let callback = unsafe { &*cookie.cast::<Callback>() };
    let Some(data) = (unsafe { &mut *callback.data.get() }).as_mut() else {
        return 0;
    };
    let ctl = &data.ctl;
    if ctl.stop.load(Acquire)
        || ctl.pause.load(Acquire)
        || callback.device_lost.load(Acquire)
        || matches!(callback.interrupt.load(Acquire), 2 | 3)
    {
        return 0;
    }
    let out = unsafe { std::slice::from_raw_parts_mut(buffer, bytes as usize) };
    let frame_bytes = callback.frame_bytes;
    let full = out.len() / frame_bytes;
    let len = full * frame_bytes;
    if full == 0 {
        return 0;
    }
    let eof = ctl.eof.load(Acquire);
    match data.consumer.pop_frames(&mut out[..len]) {
        Ok(got) => {
            let queued = data.consumer.available_frames();
            callback.queued.store(queued as u64, Relaxed);
            ctl.space_freed(queued);
            if !eof && got == full {
                callback.queue_low.fetch_min(queued as u64, Relaxed);
            }
            // Advanced callbacks accept short writes. Never report synthesized
            // silence as valid media, even on shortage or a racing EOF.
            if !eof && got < full {
                ctl.underrun_events.fetch_add(1, Relaxed);
                ctl.underrun_frames.fetch_add((full - got) as u64, Relaxed);
            }
            if got != 0 {
                callback.packets.fetch_add(1, Relaxed);
                callback.last_media_frame.fetch_add(got as u64, Release);
                ctl.valid_frames.fetch_add(got as u64, Release);
            }
            (got * frame_bytes) as i32
        }
        Err(_) => {
            callback.error.store(-101, Release);
            0
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn qy_oh_interrupt(cookie: *const c_void, hint: i32) {
    // OHAudio keeps this context alive through the last event callback.
    let callback = unsafe { &*cookie.cast::<Callback>() };
    if matches!(hint, 1..=3) {
        callback.interrupt.store(hint, Release);
    }
}

#[unsafe(no_mangle)]
extern "C" fn qy_oh_error(cookie: *const c_void, error: i32) {
    let callback = unsafe { &*cookie.cast::<Callback>() };
    callback
        .error
        .store(if error == 0 { -102 } else { error }, Release);
}

/// `OH_AudioStream_DeviceChangeReason::REASON_OLD_DEVICE_UNAVAILABLE`.
const OLD_DEVICE_UNAVAILABLE: i32 = 2;

#[unsafe(no_mangle)]
pub(crate) extern "C" fn qy_oh_device_change(cookie: *const c_void, reason: i32) {
    // OHAudio keeps this context alive through the last event callback.
    let callback = unsafe { &*cookie.cast::<Callback>() };
    if reason == OLD_DEVICE_UNAVAILABLE {
        callback.device_lost.store(true, Release);
    }
    callback.route_changed.store(true, Release);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use qy_pcm_format::pack::Pcm;
    use qy_pcm_format::ring::{FrameProducer, frame_ring, reconfigure_for};

    #[cfg(not(target_env = "ohos"))]
    mod p3;

    #[cfg(not(target_env = "ohos"))]
    pub(crate) use p3::{interrupt, request_early_pause, sync_unplug_pause};

    /// # Safety
    /// The host driver must hold the live renderer's serial callback lock.
    #[cfg(not(target_env = "ohos"))]
    pub(crate) unsafe fn available_frames(cookie: *const c_void) -> usize {
        let callback = unsafe { &*cookie.cast::<Callback>() };
        let data = unsafe { &*callback.data.get() };
        data.as_ref().unwrap().consumer.available_frames()
    }

    fn setup(format: &DeviceFormat) -> (FrameProducer, Callback, Arc<RenderControl>) {
        let (mut producer, mut consumer) = frame_ring(4096);
        reconfigure_for(&mut producer, &mut consumer, format, 1, 1).unwrap();
        let ctl = Arc::new(RenderControl::default());
        let callback = Callback {
            data: UnsafeCell::new(Some(AudioData {
                consumer,
                ctl: ctl.clone(),
            })),
            frame_bytes: usize::from(format.block_align()),
            interrupt: AtomicI32::new(0),
            error: AtomicI32::new(0),
            device_lost: AtomicBool::new(false),
            route_changed: AtomicBool::new(false),

            last_media_frame: AtomicU64::new(0),
            packets: AtomicU64::new(0),
            queued: AtomicU64::new(0),
            queue_low: AtomicU64::new(u64::MAX),
        };
        (producer, callback, ctl)
    }

    // Compare the actual write callback's bytes with the original interleaved
    // S32LE fixture, truncating only the known zero padding in the reference.
    pub(crate) fn check_lossless_write(src: SourceFormat, decoded: &[i32], reference: &[i32]) {
        let outputs: Vec<_> = candidates(src).collect();
        assert_eq!(outputs.len(), if src.bits() == 16 { 3 } else { 2 });
        for format in outputs {
            assert_eq!(format.sample_rate(), src.sample_rate());
            assert!(format.container_bits() >= src.bits());
            let (mut producer, callback, ctl) = setup(&format);
            let cookie = (&callback as *const Callback).cast();
            let stride = callback.frame_bytes;
            let width = stride / 2;
            let mut scratch = [0; 4096];
            let mut buffer = vec![0; 137 * stride];
            let mut written = 0;
            let mut queued = 0;
            // Non-multiple block sizes force wraparound and a short final write.
            loop {
                if queued < decoded.len() {
                    let pcm = Pcm::exact(&decoded[queued..], src).unwrap();
                    queued += 2 * producer.pack_push(&pcm, &format, &mut scratch).unwrap();
                }
                ctl.eof.store(queued == decoded.len(), Release);
                let got = qy_oh_write(cookie, buffer.as_mut_ptr(), buffer.len() as i32) as usize;
                if got == 0 {
                    break;
                }
                assert_eq!(got % stride, 0);
                for sample in buffer[..got].chunks_exact(width) {
                    let expected = reference[written].to_le_bytes();
                    assert_eq!(
                        sample,
                        &expected[4 - width..],
                        "{format:?} sample {written}"
                    );
                    written += 1;
                }
            }
            assert_eq!(written, reference.len());
            assert_eq!(ctl.underrun_events.load(Acquire), 0);
            assert_eq!(ctl.valid_frames.load(Acquire), (written / 2) as u64);
        }
    }

    #[test]
    fn only_complete_pulls_before_eof_measure_queue_headroom() {
        let src = SourceFormat::new(44_100, 2, 16).unwrap();
        let (mut producer, callback, ctl) = setup(&candidates(src).next().unwrap());
        let cookie = (&callback as *const Callback).cast();
        let mut buffer = [0u8; 8];
        let mut pull = || qy_oh_write(cookie, buffer.as_mut_ptr(), 8);
        producer.push_frames(&[0; 4]).unwrap();
        assert_eq!(pull(), 4);
        assert_eq!(callback.queue_low.load(Relaxed), u64::MAX);

        producer.push_frames(&[0; 24]).unwrap();
        assert_eq!(pull(), 8);
        assert_eq!(callback.queue_low.load(Relaxed), 4);
        assert_eq!(pull(), 8);
        assert_eq!(callback.queue_low.load(Relaxed), 2);
        ctl.eof.store(true, Release);
        assert_eq!(pull(), 8);
        assert_eq!(callback.queue_low.load(Relaxed), 2);
    }

    #[test]
    fn write_callback_counts_missing_audio_and_submits_the_eof_tail_once() {
        let src = SourceFormat::new(48_000, 2, 24).unwrap();
        let (mut producer, callback, ctl) = setup(&candidates(src).next().unwrap());
        let cookie = (&callback as *const Callback).cast();
        let mut buffer = [99_u8; 12];

        producer.push_frames(&[3; 6]).unwrap();
        ctl.pause.store(true, Release);
        assert_eq!(qy_oh_write(cookie, buffer.as_mut_ptr(), 12), 0);
        ctl.pause.store(false, Release);
        assert_eq!(qy_oh_write(cookie, buffer.as_mut_ptr(), 12), 6);
        assert_eq!(buffer, [3, 3, 3, 3, 3, 3, 99, 99, 99, 99, 99, 99]);
        assert_eq!(ctl.underrun_events.load(Acquire), 1);
        assert_eq!(ctl.underrun_frames.load(Acquire), 1);

        producer.push_frames(&[7; 6]).unwrap();
        ctl.eof.store(true, Release);
        assert_eq!(qy_oh_write(cookie, buffer.as_mut_ptr(), 12), 6);
        assert_eq!(&buffer[..6], &[7; 6]);
        assert_eq!(qy_oh_write(cookie, buffer.as_mut_ptr(), 12), 0);
        assert_eq!(ctl.valid_frames.load(Acquire), 2);
        assert_eq!(ctl.underrun_events.load(Acquire), 1);
        assert_eq!(callback.last_media_frame.load(Acquire), 2);
    }
}
