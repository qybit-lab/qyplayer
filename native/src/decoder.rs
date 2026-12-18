use crate::visual::{Stereo, Visual, WINDOW};
use qy_codec_auto::AutoDecoder;
use qy_core::engine::{CapabilityError, DecoderDemand, Repair, Resources};
use qy_core::{
    DecodeError, Decoder, Identify, Progress, SampleEncoding, SeekError, SourceFormat, Status,
};
use qy_player::{Builtin, Diagnostics, Formats};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
};

mod facts;
pub(crate) use facts::TrackFacts;
mod mp3;

#[derive(Default, PartialEq)]
enum Codec {
    #[default]
    Unknown,
    Builtin,
    Mp3,
}

/// Why a track could not be played, in terms a listener can act on. The UI
/// turns each new notice into a short prompt (like foobar2000's playback
/// error popup); technical details stay in the diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum Problem {
    /// The authorized file could not be opened.
    Unreadable = 1,
    /// Not a supported format.
    Unsupported = 2,
    /// Invalid data inside the file.
    Damaged = 3,
    /// The file ends before its audio does.
    Incomplete = 4,
    /// Beyond what this player's buffers support.
    TooLarge = 5,
    /// The output refused the sample rate (`value`) at full precision.
    DeviceRate = 6,
    /// The output refused this channel count or sample type.
    DeviceFormat = 7,
    /// The output failed while playing.
    OutputFailed = 8,
}

/// The newest problem; `seq` increases with each one.
#[derive(Clone, Copy, Default)]
pub(crate) struct Notice {
    pub seq: u32,
    pub track: u32,
    pub kind: u32,
    pub value: u32,
}

#[derive(Default)]
pub(crate) struct DecodedTracks {
    pub current: AtomicU32,
    pub facts: Mutex<HashMap<u32, TrackFacts>>,
    pub notice: Mutex<Notice>,
}

impl DecodedTracks {
    /// Record a problem with the track that is being opened or decoded.
    pub fn report(&self, problem: Problem, value: u32) {
        let track = self.current.load(Relaxed);
        if let Ok(mut notice) = self.notice.lock() {
            *notice = Notice {
                seq: notice.seq.wrapping_add(1),
                track,
                kind: problem as u32,
                value,
            };
        }
    }
}

pub(crate) struct FormatsDecoder {
    builtin: AutoDecoder,
    mp3: qy_codec_mp3::Mp3Decoder,
    codec: Codec,
    tag_offset: u64,
    tag_jump: Option<u64>,
    visual: Option<Arc<Visual>>,
    tracks: Option<Arc<DecodedTracks>>,
    published_duration: bool,
    visual_pcm: Stereo,
    visual_fill: usize,
    frame: u64,
    next_window: u64,
}

impl FormatsDecoder {
    pub fn new() -> Result<(Self, usize), String> {
        let (builtin, window) = Builtin.decoder()?;
        Ok((
            Self {
                builtin,
                mp3: mp3::new(window)?,
                codec: Codec::Unknown,
                tag_offset: 0,
                tag_jump: None,
                visual: None,
                tracks: None,
                published_duration: false,
                visual_pcm: [[0; 2]; WINDOW],
                visual_fill: 0,
                frame: 0,
                next_window: 0,
            },
            window,
        ))
    }

    pub fn attach(&mut self, visual: Arc<Visual>, tracks: Arc<DecodedTracks>) {
        self.visual = Some(visual);
        self.tracks = Some(tracks);
    }

    fn selected(&self) -> &dyn Decoder {
        match self.codec {
            Codec::Mp3 => &self.mp3,
            _ => &self.builtin,
        }
    }

    fn selected_mut(&mut self) -> &mut dyn Decoder {
        match self.codec {
            Codec::Mp3 => &mut self.mp3,
            _ => &mut self.builtin,
        }
    }

    fn record_end(&self) {
        if let Some(tracks) = &self.tracks
            && let Ok(mut all) = tracks.facts.lock()
            && let Some(facts) = all.get_mut(&tracks.current.load(Relaxed))
        {
            facts.decoded_end = Some(self.frame);
            if self.codec == Codec::Mp3 {
                facts.tail_shortfall = self.mp3.tail_shortfall();
                facts.trailing_data = self.mp3.trailing_data();
            }
        }
    }

    pub fn declared_frames(&self) -> Option<u64> {
        match self.codec {
            Codec::Unknown => None,
            Codec::Builtin => self.builtin.declared_frames(),
            Codec::Mp3 => self.mp3.declared_frames(),
        }
    }

    fn record_pcm(&mut self, frames: usize) {
        let Some(format) = self.format() else { return };
        let Some(tracks) = &self.tracks else { return };
        let track = tracks.current.load(Relaxed);
        if !self.published_duration
            && let Ok(mut all) = tracks.facts.lock()
        {
            let facts = all.entry(track).or_default();
            facts.frames = self.declared_frames().unwrap_or(0);
            self.published_duration = true;
        }
        let Some(visual) = &self.visual else { return };
        let rate = format.sample_rate();
        let stride = u64::from((rate / 24_000).max(1));
        let mut position = self.next_window.max(self.frame);
        let end = self.frame.saturating_add(frames as u64);
        if position >= end {
            return;
        }
        let frame_words = format.words_per_frame();
        if frame_words == 0 || frame_words > 2 {
            return;
        }
        let mut snapshot = self.visual_pcm;
        let mut fill = self.visual_fill;
        let pcm = self.pcm();
        while position < end {
            let at = (position - self.frame) as usize * frame_words;
            let Some(frame) = pcm.get(at..at + frame_words) else {
                break;
            };
            snapshot[fill] = [frame[0], frame[frame_words - 1]];
            fill += 1;
            position += stride;
            if fill == WINDOW {
                visual.push(
                    track,
                    position.min(end),
                    rate / stride as u32,
                    format,
                    snapshot,
                );
                fill = 0;
                let spacing = u64::from(rate / 20);
                position += spacing.saturating_sub(WINDOW as u64 * stride);
            }
        }
        self.next_window = position;
        self.visual_fill = fill;
        if fill != 0 {
            self.visual_pcm = snapshot;
        }
    }
}

impl Decoder for FormatsDecoder {
    fn reset(&mut self) {
        self.builtin.reset();
        self.mp3.reset();
        self.tag_offset = 0;
        self.tag_jump = None;
        self.published_duration = false;
        self.visual_fill = 0;
        self.frame = 0;
        self.next_window = 0;
        self.codec = Codec::Unknown;
    }

    fn decode(&mut self, input: &[u8], eof: bool) -> Result<Progress, DecodeError> {
        if self.codec == Codec::Unknown {
            self.codec = match self.builtin.identify(input, eof).1 {
                Identify::Skip { bytes } => {
                    self.tag_offset = self
                        .tag_offset
                        .checked_add(bytes)
                        .ok_or(DecodeError::Malformed)?;
                    self.tag_jump = Some(self.tag_offset);
                    return Ok(Progress {
                        consumed: 0,
                        status: Status::NeedInput,
                    });
                }
                Identify::NeedMore {
                    container: false, ..
                } => {
                    return Ok(Progress {
                        consumed: 0,
                        status: Status::NeedInput,
                    });
                }
                Identify::Foreign => {
                    if input.len() < 4 && !eof {
                        return Ok(Progress {
                            consumed: 0,
                            status: Status::NeedInput,
                        });
                    }
                    Codec::Mp3
                }
                _ => Codec::Builtin,
            };
        }
        let progress = match self.selected_mut().decode(input, eof) {
            Ok(progress) => progress,
            Err(error) => {
                if let Some(tracks) = &self.tracks {
                    tracks.report(
                        match error {
                            DecodeError::Unsupported => Problem::Unsupported,
                            DecodeError::Malformed => Problem::Damaged,
                            DecodeError::Truncated => Problem::Incomplete,
                            DecodeError::CapacityExceeded => Problem::TooLarge,
                        },
                        0,
                    );
                }
                return Err(error);
            }
        };
        if progress.status == Status::End {
            self.record_end();
        }
        Ok(progress)
    }

    fn format(&self) -> Option<SourceFormat> {
        self.selected().format()
    }
    fn pcm(&self) -> &[i32] {
        self.selected().pcm()
    }
    fn release(&mut self, frames: usize) {
        self.record_pcm(frames);
        self.frame = self.frame.saturating_add(frames as u64);
        self.selected_mut().release(frames);
    }
    fn seek(&mut self, frame: u64) -> Result<u64, SeekError> {
        let offset = self.selected_mut().seek(frame)?;
        self.visual_fill = 0;
        self.frame = frame;
        self.next_window = frame;
        self.tag_offset
            .checked_add(offset)
            .ok_or(SeekError::Unsupported)
    }
    fn seek_request(&mut self) -> Option<u64> {
        let offset = self.selected_mut().seek_request()?;
        self.tag_offset.checked_add(offset)
    }
    fn take_jump(&mut self) -> Option<u64> {
        if self.codec == Codec::Unknown {
            return self.tag_jump.take();
        }
        let offset = self.selected_mut().take_jump()?;
        self.tag_offset.checked_add(offset)
    }
}

impl Resources for FormatsDecoder {
    fn capacity_rejection(&self) -> Option<CapabilityError> {
        match self.codec {
            Codec::Mp3 => self.mp3.capacity_rejection(),
            _ => self.builtin.capacity_rejection(),
        }
    }
    fn demand(&self) -> Option<DecoderDemand> {
        match self.codec {
            Codec::Mp3 => self.mp3.demand(),
            _ => self.builtin.demand(),
        }
    }
    fn repair_count(&self) -> usize {
        self.builtin.repair_count()
    }
    fn repair(&self, index: usize) -> Option<Repair> {
        self.builtin.repair(index)
    }
}

impl Diagnostics for FormatsDecoder {
    fn skipped_tag_bytes(&self) -> u64 {
        self.tag_offset
    }
}

pub(crate) fn sample_as_float(word: i32, format: SourceFormat) -> f32 {
    let sample = match format.encoding() {
        SampleEncoding::Float32 => f32::from_bits(word as u32),
        SampleEncoding::Int => word as f32 / (1_u32 << (format.bits() - 1)) as f32,
        _ => 0.0,
    };
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
pub(crate) mod tests;
