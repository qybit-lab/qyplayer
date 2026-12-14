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
use facts::Integrity;
pub(crate) use facts::TrackFacts;
use md5::{Digest, Md5};
mod mp3;

#[derive(Default, PartialEq)]
enum Codec {
    #[default]
    Unknown,
    Builtin,
    Mp3,
}

#[derive(Default)]
pub(crate) struct DecodedTracks {
    pub current: AtomicU32,
    pub facts: Mutex<HashMap<u32, TrackFacts>>,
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
    digest: Option<Md5>,
    partial: bool,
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
                digest: None,
                partial: false,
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

    fn record_mp3_repairs(&self) {
        if let Some(tracks) = &self.tracks
            && let Ok(mut all) = tracks.facts.lock()
            && let Some(facts) = all.get_mut(&tracks.current.load(Relaxed))
        {
            facts.tail_shortfall = self.mp3.tail_shortfall();
            facts.trailing_data = self.mp3.trailing_data();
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
            if facts.reference.is_some() && self.codec == Codec::Builtin {
                if self.partial || self.frame != 0 {
                    facts.integrity = Integrity::Partial;
                } else {
                    self.digest = Some(Md5::default());
                }
            }
            self.published_duration = true;
        }
        // Hash only the exact prefix released by the producer. A short push
        // leaves the suffix in decoder.pcm() for the next queue refill.
        if let Some(hash) = &mut self.digest {
            let width = usize::from(format.bits().div_ceil(8));
            let words = frames * format.words_per_frame();
            let mut scratch = [0u8; 1024];
            for chunk in self.builtin.pcm()[..words].chunks(256) {
                for (sample, out) in chunk.iter().zip(scratch.chunks_exact_mut(width)) {
                    out.copy_from_slice(&sample.to_le_bytes()[..width]);
                }
                hash.update(&scratch[..chunk.len() * width]);
            }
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
        self.digest = None;
        self.partial = false;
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
        let progress = self.selected_mut().decode(input, eof)?;
        if progress.status == Status::End && self.codec == Codec::Mp3 {
            self.record_mp3_repairs();
        }
        if progress.status == Status::End
            && let Some(digest) = self.digest.take()
            && let Some(tracks) = &self.tracks
            && let Ok(mut all) = tracks.facts.lock()
            && let Some(facts) = all.get_mut(&tracks.current.load(Relaxed))
        {
            facts.integrity = if self.partial {
                Integrity::Partial
            } else if Some(<[u8; 16]>::from(digest.finalize())) == facts.reference {
                Integrity::Match
            } else {
                Integrity::Mismatch
            };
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
        self.partial |= frame > 0;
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
mod tests;
