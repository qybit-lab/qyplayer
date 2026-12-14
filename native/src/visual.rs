//! Time-indexed PCM side buffer. The producer may be tens of seconds ahead
//! of OHAudio. Store sparse raw samples even before the cover opens. No
//! mixing or spectral analysis runs here while the display is inactive.
use crate::decoder::sample_as_float;
use qy_core::SourceFormat;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub(crate) const WINDOW: usize = 512;
pub(crate) type Stereo = [[i32; 2]; WINDOW];
// 1024 x 50 ms covers 51.2 s vs 17.4 s maximum 16/44.1 stereo
// read-ahead with the 3,072,000 byte playback buffer. About 4 MiB, fixed.
const LIMIT: usize = 1024;
struct Window {
    track: u32,
    end: u64,
    rate: u32,
    format: SourceFormat,
    samples: Stereo,
}

pub(crate) struct Visual {
    enabled: AtomicBool,
    windows: Mutex<VecDeque<Window>>,
}

impl Default for Visual {
    fn default() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            windows: Mutex::new(VecDeque::with_capacity(LIMIT)),
        }
    }
}

impl Visual {
    pub fn enabled(&self) -> bool {
        self.enabled.load(Relaxed)
    }

    pub fn set_enabled(&self, enabled: bool) {
        // Pausing or closing the cover must not discard *future* queued PCM.
        self.enabled.store(enabled, Relaxed);
    }

    pub fn clear(&self) {
        if let Ok(mut windows) = self.windows.lock() {
            windows.clear();
        }
    }

    pub fn push(&self, track: u32, end: u64, rate: u32, format: SourceFormat, samples: Stereo) {
        if let Ok(mut windows) = self.windows.try_lock() {
            if windows.len() >= LIMIT {
                windows.pop_front();
            }
            windows.push_back(Window {
                track,
                end,
                rate,
                format,
                samples,
            });
        }
    }

    pub fn read(&self, track: u32, position: u64, dst: &mut [f32; WINDOW]) -> u32 {
        if !self.enabled() {
            return 0;
        }
        let win = {
            let Ok(mut windows) = self.windows.try_lock() else {
                return 0;
            };
            let Some(index) = windows.iter().position(|win| {
                win.track == track
                    && win.end <= position
                    && position - win.end < u64::from(win.format.sample_rate() / 4)
            }) else {
                return 0;
            };
            // Consume the closest window, never replay a backlog on resume.
            let mut count = index;
            while let Some(next) = windows.get(count + 1) {
                if next.track != track || next.end > position {
                    break;
                }
                count += 1;
            }
            windows.drain(..count);
            windows.pop_front().unwrap()
        };
        // Select one coherent channel for this analysis window instead of
        // summing L+R (which cancels anti-phase stereo and attenuates pans).
        let mut power = [0.0; 2];
        for frame in &win.samples {
            for i in 0..2 {
                let s = sample_as_float(frame[i], win.format);
                power[i] += s * s;
            }
        }
        let channel = usize::from(power[1] > power[0]);
        for (out, frame) in dst.iter_mut().zip(win.samples) {
            *out = sample_as_float(frame[channel], win.format);
        }
        win.rate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hires_window_uses_source_clock_and_never_repeats_or_crosses_tracks() {
        let tap = Visual::default();
        tap.set_enabled(true);
        let mut out = [0.0; WINDOW];
        tap.push(
            7,
            12000,
            24000,
            SourceFormat::new(192000, 2, 16).unwrap(),
            [[8192, 0]; WINDOW],
        );
        tap.push(
            8,
            4000,
            24000,
            SourceFormat::new(96000, 2, 16).unwrap(),
            [[0, 16384]; WINDOW],
        );
        assert_eq!(tap.read(7, 11000, &mut out), 0);
        assert_eq!(tap.read(7, 31200, &mut out), 24000);
        assert_eq!(out[0], 0.25);
        assert_eq!(tap.read(7, 31200, &mut out), 0);
        tap.set_enabled(false);
        assert_eq!(tap.read(8, 4100, &mut out), 0);
        tap.set_enabled(true);
        assert_eq!(tap.read(8, 4100, &mut out), 24000);
        assert_eq!(out[0], 0.50);
    }
}
