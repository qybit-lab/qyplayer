use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, mpsc};
use std::time::Duration;

use qy_codec_auto::profile::DESKTOP;
use qy_player::{
    Command, CommandSender, HostResources, PlayControl, Status, TrackSource, command_channel,
    play_with,
};

use crate::{
    decoder::{DecodedTracks, FormatsDecoder, TrackFacts},
    ffi,
    order::{Mode, Order},
    output::Output,
    visual::Visual,
};

#[derive(Clone, Copy)]
struct Request {
    generation: u32,
    count: u32,
    track: u32,
    frame: u64,
    paused: bool,
}

/// (generation, track index) and, once resolved, the result.
type Prefetched = ((u32, u32), Option<io::Result<File>>);

/// The next track's descriptor, requested from ArkTS while the current track
/// plays, so that a busy UI thread cannot delay or fail a track boundary.
#[derive(Default)]
struct Prefetch {
    slot: Mutex<Option<Prefetched>>,
    ready: Condvar,
}

impl Prefetch {
    fn start(self: &Arc<Self>, key: (u32, u32)) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = Some((key, None));
        }
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("qy-prefetch".into())
            .spawn(move || {
                let result = ffi::open_track(key.0, key.1);
                if let Ok(mut slot) = this.slot.lock()
                    && matches!(&*slot, Some((k, None)) if *k == key)
                {
                    *slot = Some((key, Some(result)));
                }
                this.ready.notify_all();
            });
        if spawned.is_err()
            && let Ok(mut slot) = self.slot.lock()
        {
            *slot = None;
        }
    }

    /// The prefetched file for `key`, waiting for a request still in flight.
    fn take(&self, key: (u32, u32)) -> Option<File> {
        let slot = self.slot.lock().ok()?;
        let (mut slot, _) = self
            .ready
            .wait_timeout_while(
                slot,
                Duration::from_secs(5),
                |s| matches!(s, Some((k, None)) if *k == key),
            )
            .ok()?;
        match slot.take() {
            Some((k, Some(Ok(file)))) if k == key => Some(file),
            _ => None,
        }
    }
}

struct Source {
    request: Request,
    order: Order,
    decoding: Arc<DecodedTracks>,
    prefetch: Arc<Prefetch>,
}

impl TrackSource for Source {
    type Reader = File;

    fn count(&self) -> u32 {
        if self.order.mode == Mode::Single {
            1
        } else {
            self.request.count
        }
    }

    fn open(&mut self, track: u32) -> io::Result<File> {
        let index = self.order.index(track, self.request.track);
        self.decoding.current.store(index, Relaxed);
        let generation = self.request.generation;
        let file = match self.prefetch.take((generation, index)) {
            Some(file) => file,
            None => ffi::open_track(generation, index).inspect_err(|_| {
                self.decoding.report(crate::decoder::Problem::Unreadable, 0);
            })?,
        };
        if track + 1 < self.count() {
            let next = self.order.index(track + 1, self.request.track);
            self.prefetch.start((generation, next));
        }
        let facts = TrackFacts::inspect(&file);
        if let Ok(mut all) = self.decoding.facts.lock() {
            all.insert(index, facts);
        }
        Ok(file)
    }
}

/// Where the previous track ended when the stream went straight on to the next.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tail {
    pub track: u32,
    pub end: u64,
    pub source: Option<qy_pcm_format::SourceFormat>,
}

/// A position the UI was given: which track and seek it belongs to, in frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shown {
    pub generation: u32,
    pub track: u32,
    pub seeks: u32,
    pub frames: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Parked {
    pub millis: u32,
    pub rate: u32,
}

impl Parked {
    fn frame(self) -> u64 {
        u64::from(self.millis) * u64::from(self.rate) / 1000
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub generation: u32,
    pub track: u32,
    pub count: u32,
    pub status: Option<Status>,
    /// The previous track while its tail is still in system buffers, see
    /// `ffi::heard`.
    pub tail: Option<Tail>,
    /// A restored queue waiting for the user to resume, see `Player::restore`.
    pub parked: Option<Parked>,
    /// The last position shown, see `ffi::heard`.
    pub shown: Option<Shown>,
    pub error: String,
    pub running: bool,
    pub order: Order,
    pub loaded: bool,
    pub play_intent: bool,
    pub diagnostic: String,
    commands: Option<CommandSender>,
    current: Option<Request>,
    pending: Option<Request>,
}

#[cfg(test)]
impl State {
    pub fn has_worker(&self) -> bool {
        self.commands.is_some()
    }
}

#[derive(Default)]
pub(crate) struct Shared {
    state: Mutex<State>,
    pub queued: AtomicU64,
    /// Underflows the audio service reported, over all streams of this process.
    pub system_underflows: AtomicU64,
    /// Frames handed to OHAudio but not yet heard, see `Pending::measure_backlog`.
    pub backlog: AtomicU64,
    pub estimated_drains: AtomicU64,
    /// Least queued audio seen since the last play request, in ms plus one;
    /// 0 before any measurement. See `Callback::queue_low`.
    queue_low: AtomicU64,
    pub visual: Arc<Visual>,
    pub decoding: Arc<DecodedTracks>,
    pub focus_lost: AtomicBool,
    pub readback: Mutex<Option<crate::output::Readback>>,
}

impl Shared {
    pub fn note_queue_low(&self, ms: u64) {
        // Preserve the zero sentinel and support the declared Rust 1.88 minimum.
        let value = ms.saturating_add(1);
        if self
            .queue_low
            .compare_exchange(0, value, Relaxed, Relaxed)
            .is_err()
        {
            self.queue_low.fetch_min(value, Relaxed);
        }
    }

    /// Least queued audio in ms since the last play request, if measured.
    pub fn queue_low_ms(&self) -> Option<u64> {
        self.queue_low.load(Relaxed).checked_sub(1)
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn on_interrupt(&self, stop: bool) {
        self.focus_lost.store(true, Release);
        let mut state = self.lock();
        if stop {
            state.play_intent = false;
        }
        if let Some(commands) = &state.commands {
            let _ = commands.send(Command::Pause);
        }
    }

    /// The output device was disconnected: pause as if the user had paused,
    /// without marking audio focus as lost.
    pub fn on_device_lost(&self) {
        let mut state = self.lock();
        state.play_intent = false;
        if let Some(commands) = &state.commands {
            let _ = commands.send(Command::Pause);
        }
    }

    pub fn on_resume_hint(&self) {
        self.focus_lost.store(false, Release);
        let state = self.lock();
        if state.play_intent
            && let Some(commands) = &state.commands
        {
            let _ = commands.send(Command::Resume);
        }
    }
}

pub(crate) struct Player {
    pub shared: Arc<Shared>,
    wake: mpsc::SyncSender<()>,
}

impl Player {
    pub fn global() -> &'static Self {
        static PLAYER: OnceLock<Player> = OnceLock::new();
        PLAYER.get_or_init(|| {
            let shared = Arc::new(Shared::default());
            let (wake, rx) = mpsc::sync_channel(1);
            let worker = shared.clone();
            std::thread::spawn(move || run(worker, rx));
            Self { shared, wake }
        })
    }

    pub fn play(&self, generation: u32, count: u32, track: u32) {
        self.play_at(generation, count, track, None);
    }

    /// Put a queue back as it was when the app last ran: paused at `millis`
    /// of a source at `rate` Hz. Nothing is opened until the user resumes.
    pub fn restore(&self, generation: u32, count: u32, track: u32, millis: u32, rate: u32) {
        self.play_at(generation, count, track, Some(Parked { millis, rate }));
    }

    fn play_at(&self, generation: u32, count: u32, track: u32, parked: Option<Parked>) {
        if track >= count {
            return;
        }
        self.shared.focus_lost.store(false, Release);
        self.shared.visual.clear();
        self.shared.queue_low.store(0, Relaxed);
        let mut state = self.shared.lock();
        state.generation = generation;
        state.count = count;
        let mode = state.order.mode;
        state.order.reset(mode, count, track);
        state.play_intent = parked.is_none();
        self.schedule(
            &mut state,
            Request {
                generation,
                count,
                track,
                frame: parked.map_or(0, Parked::frame),
                paused: parked.is_some(),
            },
        );
        state.parked = parked;
    }

    pub fn skip(&self, delta: i32) {
        let mut state = self.shared.lock();
        if state.count == 0 {
            return;
        }
        let (track, count) = (state.track, state.count);
        let target = state.order.step(track, count, delta);
        self.shared.visual.clear();
        // Manual replacement has a new identity immediately. Delayed status from the
        // old worker is ignored until it has handed off the stream. Automatic
        // album transitions still use the core's continuous stream.
        let request = Request {
            generation: state.generation,
            count: state.count,
            track: target,
            frame: 0,
            paused: (state.running && !state.play_intent) || self.shared.focus_lost.load(Acquire),
        };
        if !state.running {
            state.play_intent = true;
        }
        self.schedule(&mut state, request);
    }

    pub fn set_mode(&self, mode: Mode) {
        let mut state = self.shared.lock();
        if state.order.mode == mode {
            return;
        }
        let (track, count) = (state.track, state.count);
        state.order.reset(mode, count, track);
        if state.running
            && let Some(mut request) = state.pending.or(state.current)
        {
            request.track = state.track;
            request.frame = state
                .status
                .map_or(request.frame, |status| status.position_frames);
            request.paused = !state.play_intent || self.shared.focus_lost.load(Acquire);
            self.shared.visual.clear();
            self.schedule(&mut state, request);
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let mut state = self.shared.lock();
        state.play_intent = !paused;
        if !paused {
            self.shared.focus_lost.store(false, Release);
        }
        if let Some(request) = &mut state.pending {
            request.paused = paused;
            if !paused {
                let _ = self.wake.try_send(());
            }
            return;
        }
        if let Some(commands) = &state.commands {
            let _ = commands.send(if paused {
                Command::Pause
            } else {
                Command::Resume
            });
        } else if !paused && state.count != 0 {
            let request = Request {
                generation: state.generation,
                count: state.count,
                track: state.track,
                frame: 0,
                paused: false,
            };
            self.schedule(&mut state, request);
        }
    }

    pub fn seek(&self, millis: u32) {
        let mut state = self.shared.lock();
        if state.status.is_none()
            && let Some(parked) = &mut state.parked
        {
            // Restored and not resumed yet: move the parked start.
            parked.millis = millis;
            let frame = parked.frame();
            if let Some(request) = &mut state.pending {
                request.frame = frame;
            }
            return;
        }
        let Some(rate) = state.status.and_then(|s| s.source).map(|f| f.sample_rate()) else {
            return;
        };
        let frame = u64::from(millis) * u64::from(rate) / 1000;
        self.shared.visual.clear();
        if state.running && (!state.play_intent || self.shared.focus_lost.load(Acquire)) {
            let request = Request {
                generation: state.generation,
                count: state.count,
                track: state.track,
                frame,
                paused: true,
            };
            self.schedule(&mut state, request);
        } else if let Some(commands) = &state.commands {
            let _ = commands.send(Command::Seek(frame));
        }
    }

    pub fn stop(&self) {
        let mut state = self.shared.lock();
        state.play_intent = false;
        state.pending = None;
        state.running = false;
        state.status = None;
        state.tail = None;
        state.parked = None;
        self.shared.visual.clear();
        if let Some(commands) = &state.commands {
            let _ = commands.send(Command::Stop);
        }
    }

    fn schedule(&self, state: &mut State, request: Request) {
        if let Some(commands) = &state.commands {
            let _ = commands.send(Command::Stop);
        }
        state.pending = Some(request);
        state.tail = None;
        // A mode change while still parked keeps the restored position.
        if !(request.paused && request.track == state.track && request.frame > 0) {
            state.parked = None;
        }
        state.diagnostic.clear();
        if request.paused && state.track == request.track {
            if let Some(s) = &mut state.status {
                s.paused = true;
                s.device = None;
                s.position_frames = request.frame;
            }
        } else {
            state.status = None;
        }
        state.track = request.track;
        state.running = true;
        state.error.clear();
        let _ = self.wake.try_send(());
    }
}

fn resources(
    shared: &Shared,
    decoding: Arc<DecodedTracks>,
) -> Result<HostResources<FormatsDecoder>, String> {
    let (mut decoder, window) = FormatsDecoder::new()?;
    decoder.attach(shared.visual.clone(), decoding);
    HostResources::with_decoder(decoder, window, DESKTOP)
        .map_err(|err| format!("Rust 播放资源初始化失败 {err:?}"))
}

fn run(shared: Arc<Shared>, rx: mpsc::Receiver<()>) {
    let decoding = shared.decoding.clone();
    let resources = resources(&shared, decoding.clone());
    let mut state = shared.lock();
    let mut resources = match resources {
        Ok(res) => {
            state.loaded = true;
            res
        }
        Err(err) => {
            state.error = err;
            return;
        }
    };
    drop(state);

    let mut generation = 0;
    while rx.recv().is_ok() {
        loop {
            let mut state = shared.lock();
            // A short, paused file may reach EOF before the backend starts.
            // Keep the request parked instead of starting a drain on a paused stream.
            if state.pending.is_some_and(|r| r.paused) {
                break;
            }
            let Some(request) = state.pending.take() else {
                break;
            };
            let order = state.order.clone();
            if request.generation != generation {
                generation = request.generation;
                if let Ok(mut frames) = decoding.facts.lock() {
                    frames.clear();
                }
            }
            shared.visual.clear();
            state.current = Some(request);
            let (sender, receiver) = command_channel();
            let resume = sender.clone();
            state.commands = Some(sender);
            drop(state);

            let mut source = Source {
                request,
                order: order.clone(),
                decoding: decoding.clone(),
                prefetch: Arc::default(),
            };
            let first = order.slot(request.track);
            // On a mode change reposition before the first decode, so the
            // start of the song never reaches the audio callback a second time.
            if request.frame > 0 {
                let _ = resume.send(Command::Seek(request.frame));
            }
            resources
                .engine
                .set_error_policy(if order.mode == Mode::Single {
                    qy_core::engine::ErrorPolicy::Stop
                } else {
                    qy_core::engine::ErrorPolicy::Skip
                });
            let mut backend = Output(shared.clone());
            let report = play_with(
                &mut backend,
                &mut resources,
                &mut source,
                PlayControl {
                    on_line: &mut |_| {},
                    stop: None,
                    commands: Some(&receiver),
                    first,
                    on_status: Some(&mut |status| {
                        let mut state = shared.lock();
                        if state.pending.is_none() && state.running {
                            let changed = state.status.is_none_or(|old| {
                                old.track != status.track
                                    || old.source != status.source
                                    || old.device != status.device
                                    || old.paused != status.paused
                                    || old.active != status.active
                                    || old.skipped_tracks != status.skipped_tracks
                                    || old.user_seeks != status.user_seeks
                            });
                            state.tail = match state.status {
                                // Same stream, next track: the old tail is still queued.
                                Some(old)
                                    if old.track != status.track
                                        && old.device.is_some()
                                        && old.device == status.device
                                        && old.user_seeks == status.user_seeks =>
                                {
                                    // Status snapshots are throttled. Use the observed PCM
                                    // boundary, not the last UI tick before the transition.
                                    let end = decoding
                                        .facts
                                        .lock()
                                        .ok()
                                        .and_then(|facts| facts.get(&state.track)?.decoded_end)
                                        .unwrap_or(old.position_frames);
                                    Some(Tail {
                                        track: state.track,
                                        end,
                                        source: old.source,
                                    })
                                }
                                Some(old)
                                    if old.track == status.track
                                        && old.device == status.device
                                        && old.user_seeks == status.user_seeks =>
                                {
                                    state.tail
                                }
                                _ => None,
                            };
                            state.status = Some(*status);
                            state.parked = None;
                            if status.track < request.count {
                                state.track = order.index(status.track, request.track);
                            }
                            drop(state);
                            if changed {
                                ffi::changed();
                            }
                        }
                    }),
                },
            );
            let mut state = shared.lock();
            state.diagnostic = format!(
                "OHAudio · 跳过 {} · 欠载 {} · 输出错误 {} · 协议错误 {}",
                report.skipped.len(),
                report.underrun_events(),
                report.device_error,
                report.protocol_errors
            );
            state.commands = None;
            state.current = None;
            if state.pending.is_some() {
                continue;
            }
            let has_audio = report
                .streams
                .iter()
                .any(|stream| stream.render.is_some_and(|render| render.valid_frames > 0));
            if order.mode != Mode::Sequence
                && report.finished
                && has_audio
                && state.running
                && state.play_intent
                && !report.device_error
                && report.fault.is_none()
            {
                let last = state.track;
                let track = if order.mode == Mode::Single {
                    request.track
                } else {
                    state.order.next_round(last, request.count)
                };
                state.track = track;
                state.status = None;
                state.tail = None;
                state.pending = Some(Request {
                    track,
                    frame: 0,
                    paused: false,
                    ..request
                });
                drop(state);
                ffi::changed();
                continue;
            }
            if (report.device_error || report.fault.is_some()) && state.error.is_empty() {
                state.error = report.fault.as_ref().map_or_else(
                    || "OHAudio 输出失败".into(),
                    |(_, fault)| qy_player::report::fault_text(fault),
                );
            }
            if report.finished && !has_audio && state.error.is_empty() {
                state.error = "所选曲目没有可播放的 PCM 帧".into();
            }
            state.running = false;
            state.play_intent = false;
            drop(state);
            ffi::changed();
            break;
        }
    }
}
