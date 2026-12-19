//! P3-03. The oracle sees commands and the source samples, never player internals.
use super::*;
use crate::output::{qy_oh_device_change, tests::interrupt};
use std::time::Instant;

const RATES: [u32; 3] = [48_000, 96_000, 192_000];
const BITS: [u32; 3] = [16, 24, 24];

#[derive(Debug, Clone, Copy)]
enum Event {
    Pause,
    Resume,
    Next,
    Previous,
    Seek(u32),
    FocusLost,
    FocusBack,
    Unplug,
    Route,
    Stop,
    Restore,
}
use Event::*;

#[derive(Debug)]
struct Model {
    generation: u32,
    track: usize,
    frame: usize,
    running: bool,
    intent: bool,
    lost: bool,
    attached: bool,
    default_effect: bool,
    starts: usize,
}

impl Model {
    fn playing(&self) -> bool {
        self.running && self.intent && !self.lost
    }

    fn apply(&mut self, event: Event) {
        match event {
            Pause | Unplug => self.intent = false,
            Resume => {
                self.intent = true;
                self.lost = false;
            }
            FocusLost => self.lost = true,
            FocusBack => self.lost = false,
            Route => self.default_effect = !self.default_effect,
            Next | Previous => {
                self.track = (self.track + if matches!(event, Next) { 1 } else { 2 }) % 3;
                self.frame = 0;
                self.attached = false;
            }
            Seek(ms) => {
                self.frame = (ms * (RATES[self.track] / 1000)) as usize;
                self.attached = false;
            }
            Stop => {
                self.running = false;
                self.attached = false;
                self.intent = false;
            }
            Restore => {
                self.generation += 1;
                self.running = true;
                self.track = 1;
                self.frame = 96 * 213;
            }
        }
        if self.playing() && !self.attached {
            self.attached = true;
            self.default_effect = false;
            self.starts += 1;
        }
    }

    fn check(&self, event: Event, pair: (usize, usize)) {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let s = snapshot();
            let (active, starts) = {
                let d = DRIVER.lock().unwrap();
                (d.running, d.streams.len())
            };
            let matches = s.generation == self.generation
                && s.track == self.track as u32
                && s.mode == 0
                && s.running == self.running as u32
                && s.play_intent == self.intent as u32
                && s.focus_lost == self.lost as u32
                && s.playing == self.playing() as u32
                && active == self.playing()
                && starts == self.starts
                && if self.attached {
                    s.stream_effect == 1 + self.default_effect as u32
                        && s.read_rate == RATES[self.track]
                        && s.output_bits == BITS[self.track]
                } else {
                    s.read_rate == 0 && !Player::global().shared.lock().has_worker()
                };
            if matches {
                assert_eq!((s.skipped, s.underruns), (0, 0.0));
                if matches!(event, Restore) {
                    assert_eq!(s.position_ms, 213.0);
                }
                return;
            }
            assert!(
                Instant::now() < deadline,
                "pair={pair:?} {event:?} expected={self:?}, got track={} running={} intent={} lost={} playing={} device={active} starts={starts} rate={} effect={}",
                s.track,
                s.running,
                s.play_intent,
                s.focus_lost,
                s.playing,
                s.read_rate,
                s.stream_effect
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn send(event: Event, generation: u32, default_effect: bool) {
    match event {
        Pause => qy_command(0, 0),
        Resume => qy_command(1, 0),
        Previous => qy_command(2, 0),
        Next => qy_command(3, 0),
        Seek(ms) => qy_command(4, ms),
        Stop => qy_command(6, 0),
        Restore => qy_restore(generation, 3, 1, 213, 96_000),
        Route | Unplug | FocusLost | FocusBack => {
            // Close takes this lock too. Never keep a cookie beyond this guard.
            let mut d = DRIVER.lock().unwrap();
            let cookie = d.cookie as *const c_void;
            match event {
                Route => {
                    d.default_effect = default_effect;
                    qy_oh_device_change(cookie, 1);
                }
                Unplug => qy_oh_device_change(cookie, 2),
                // SAFETY: this path starts with an active stream, under the driver lock.
                FocusLost | FocusBack => unsafe {
                    interrupt(cookie, if matches!(event, FocusLost) { 2 } else { 1 });
                },
                _ => unreachable!(),
            }
        }
    }
}

// Only pull the requested prefix, never advance the clock while waiting for
// a command. An independent slice of the original stereo WAV/FLAC is the oracle.
fn pull(track: usize, pcm: &[u8], first: usize, frames: usize) {
    let deadline = Instant::now() + Duration::from_secs(4);
    let stride = BITS[track] as usize / 4;
    let mut buf = [0u8; 8192 * 6];
    loop {
        let mut d = DRIVER.lock().unwrap();
        // SAFETY: the driver lock excludes close and other writers.
        if d.running
            && unsafe { crate::output::tests::available_frames(d.cookie as *const c_void) }
                >= frames
        {
            assert_eq!((d.rate, d.stride), (RATES[track] as i32, stride));
            d.pull(&mut buf, frames);
            let bytes = &mut d.streams.last_mut().unwrap().1;
            let expected = &pcm[first * stride..(first + frames) * stride];
            let ok = bytes == expected;
            let got = bytes.len();
            bytes.clear();
            drop(d);
            assert!(
                ok,
                "wrong PCM track={track} first={first} frames={frames} got={got} bytes"
            );
            return;
        }
        drop(d);
        assert!(
            Instant::now() < deadline,
            "starved track={track} first={first}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn ordered_command_pairs_match_model() {
    let _fixture = Fixture::start();
    let pcm: Vec<_> = (0..3)
        .map(|i| p0::track(i as u32, RATES[i], BITS[i], 1, i == 1))
        .collect();
    let mut model = Model {
        generation: 301,
        track: 0,
        frame: 0,
        running: true,
        intent: true,
        lost: false,
        attached: true,
        default_effect: false,
        starts: 1,
    };
    qy_play(301, 3, 0);
    model.check(Resume, (0, 0));
    pull(0, &pcm[0], 0, 193);
    model.frame += 193;
    // Every path returns to playing. Chain all ordered pairs without resetting
    // the real scheduler, so the next operation must honor the previous cursor.
    let paths: &[&[Event]] = &[
        &[Pause, Resume],
        &[Seek(539)],
        &[Pause, Seek(137), Resume],
        &[Previous],
        &[Next],
        &[Pause, Next, Resume],
        &[FocusLost, FocusBack],
        &[FocusLost, Pause, FocusBack, Resume],
        &[Unplug, Resume],
        &[Route],
        &[Stop, Restore, Resume],
    ];
    let mut events = 0;
    let mut unplugs = 0usize;
    let mut pulls = 1;
    for (i, a) in paths.iter().enumerate() {
        for (j, b) in paths.iter().enumerate() {
            for path in [a, b] {
                for &event in *path {
                    if matches!(event, Unplug) {
                        if unplugs.is_multiple_of(2) {
                            crate::output::tests::request_early_pause();
                        }
                        unplugs += 1;
                    }
                    model.apply(event);
                    send(event, model.generation, model.default_effect);
                    model.check(event, (i, j));
                    events += 1;
                }
                assert!(model.playing());
                pull(model.track, &pcm[model.track], model.frame, 193);
                model.frame += 193;
                pulls += 1;
            }
        }
    }
    assert_eq!((unplugs, pulls), (22, 243));
    println!("P3-03 commands {events} {}", pulls * 193);
}

#[test]
fn playback_modes_match_boundary_model() {
    let _fixture = Fixture::start();
    let pcm = [
        p0::track(0, RATES[0], 16, 1, false),
        p0::track(1, RATES[1], 24, 1, true),
    ];
    // With two tracks, shuffle has exactly one legal successor across rounds.
    for (mode, expected, label) in [
        (0, &[0usize, 1][..], "sequence"),
        (1, &[1, 1, 1][..], "single"),
        (3, &[0, 1, 0, 1, 0][..], "shuffle"),
    ] {
        qy_command(5, mode);
        qy_play(500 + mode, 2, expected[0] as u32);
        let mut frames = 0;
        for (index, &track) in expected.iter().enumerate() {
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                let s = snapshot();
                let d = DRIVER.lock().unwrap();
                if d.running
                    && d.streams.len() == index + 1
                    && s.playing == 1
                    && s.read_rate == RATES[track]
                    && s.track == track as u32
                {
                    assert_eq!((s.mode, s.skipped, s.underruns), (mode, 0, 0.0));
                    break;
                }
                drop(d);
                assert!(Instant::now() < deadline, "{label} transition {index}");
                std::thread::sleep(Duration::from_millis(2));
            }
            let end = RATES[track] as usize + 137;
            let count = if index + 1 == expected.len() && mode != 0 {
                701
            } else {
                end
            };
            for first in (0..count).step_by(8192) {
                pull(track, &pcm[track], first, (count - first).min(8192));
            }
            frames += count;
        }
        if mode != 0 {
            qy_command(6, 0);
        }
        let deadline = Instant::now() + Duration::from_secs(4);
        while snapshot().running != 0 || Player::global().shared.lock().has_worker() {
            assert!(Instant::now() < deadline, "{label} did not stop");
            std::thread::sleep(Duration::from_millis(2));
        }
        let s = snapshot();
        assert_eq!(
            (s.play_intent, s.playing, s.skipped, s.underruns),
            (0, 0, 0, 0.0)
        );
        assert!(Player::global().shared.lock().error.is_empty());
        let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
        assert_eq!(streams.len(), expected.len());
        println!("P3-03 {label} {} {frames}", expected.len());
    }
}
