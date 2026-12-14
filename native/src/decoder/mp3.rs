//! Push adapter for the pure Rust MPEG Layer III decoder. The qybit core
//! handles seeking by decoding from the start, preserving the bit reservoir.
use qy_core::{
    ChannelLayout, DecodeError, Decoder, Progress, SampleEncoding, SeekError, SourceFormat, Status,
};
use symphonia_bundle_mp3::MpaDecoder;
use symphonia_core::audio::{AudioBufferRef, Signal};
use symphonia_core::codecs::{CODEC_TYPE_MP3, CodecParameters, Decoder as _, DecoderOptions};
use symphonia_core::formats::Packet;

struct Header {
    bytes: usize,
    rate: u32,
    channels: u16,
    frames: u64,
    xing: usize,
}

impl Header {
    fn read(input: &[u8]) -> Option<Self> {
        let word = u32::from_be_bytes(input.get(..4)?.try_into().ok()?);
        let version = (word >> 19) & 3;
        if word >> 21 != 0x7ff || (word >> 17) & 3 != 1 || version == 1 {
            return None;
        }
        let mpeg1 = version == 3;
        let index = ((word >> 12) & 15) as usize;
        let rates = if mpeg1 {
            [
                0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
            ]
        } else {
            [
                0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
            ]
        };
        let bitrate = rates[index];
        let rate = *[44100, 48000, 32000].get(((word >> 10) & 3) as usize)?
            / if mpeg1 {
                1
            } else if version == 2 {
                2
            } else {
                4
            };
        let bytes = if mpeg1 { 144_000 } else { 72_000 } * bitrate / rate + ((word >> 9) & 1);
        let channels = if (word >> 6) & 3 == 3 { 1 } else { 2 };
        // Xing/Info headers use the side-information offset without the CRC.
        let xing = 4 + match (mpeg1, channels) {
            (true, 2) => 32,
            (true, _) | (false, 2) => 17,
            _ => 9,
        };
        (bitrate != 0 && bytes as usize > xing).then_some(Self {
            bytes: bytes as usize,
            rate,
            channels,
            frames: if mpeg1 { 1152 } else { 576 },
            xing,
        })
    }

    fn gapless(&self, data: &[u8]) -> Option<(u64, Option<u64>)> {
        if !matches!(data.get(self.xing..self.xing + 4)?, b"Xing" | b"Info") {
            return None;
        }
        let read = |at| {
            data.get(at..at + 4)
                .and_then(|b| b.try_into().ok())
                .map(u32::from_be_bytes)
        };
        let mut at = self.xing + 4;
        let flags = read(at)?;
        at += 4;
        let frames = if flags & 1 != 0 {
            let total = read(at).map(|n| u64::from(n) * self.frames);
            at += 4;
            total
        } else {
            None
        };
        at += (if flags & 2 != 0 { 4 } else { 0 })
            + (if flags & 4 != 0 { 100 } else { 0 })
            + (if flags & 8 != 0 { 4 } else { 0 });
        if let Some(b"LAME" | b"Lavc" | b"Lavf") = data.get(at..at + 4)
            && let Some(&[a, b, c]) = data.get(at + 21..at + 24)
        {
            let delay = ((u64::from(a) << 4) | (u64::from(b) >> 4)) + 529;
            let padding = (((u64::from(b) & 15) << 8) | u64::from(c)).saturating_sub(529);
            return Some((
                delay,
                frames
                    .and_then(|n| n.checked_sub(padding))
                    .filter(|&end| end > delay),
            ));
        }
        Some((0, frames))
    }
}

// Frames decoded and discarded before a seek target. The bit reservoir reaches
// back at most 511 bytes (MPEG-1) and the filter bank and overlap-add carry one
// granule of state, so this covers even the smallest frames with a margin; the
// output after the preroll equals a decode from the start (tested).
const SEEK_PREROLL_FRAMES: u64 = 16;

// Non-audio bytes tolerated before the first frame, e.g. padding after an
// ID3v2 tag whose declared size is too small. Beyond this the file is not MP3.
const START_SEARCH: u64 = 64 * 1024;

enum Resync {
    /// A confirmed frame starts this many bytes ahead.
    At(usize),
    /// Discard this many bytes, then retry with more input.
    Wait(usize),
}

pub(super) struct Mp3 {
    decoder: MpaDecoder,
    format: Option<SourceFormat>,
    source_frames: u64,
    trim_start: u64,
    trim_end_frame: Option<u64>,
    pcm: [i32; 2304],
    begin: usize,
    end: usize,
    /// Non-frame bytes since the last accepted frame. Counted as skipped only
    /// once another frame follows; anything left at the end is a trailing tag.
    pending_junk: u64,
    skipped_bytes: u64,
    bad_frames: u32,
    /// Bytes consumed since reset, relative to the start of this stream.
    position: u64,
    /// Byte position of the first audio frame (after any Xing/Info frame).
    audio_start: u64,
    /// After a seek: frames before this source frame are only parsed, not
    /// decoded; frames before `discard_to` are decoded but not output.
    scan_to: u64,
    discard_to: u64,
    /// Repairs are counted once: not again when a seek re-reads earlier frames.
    counted_to: u64,
}

fn new_decoder() -> Result<MpaDecoder, String> {
    let mut params = CodecParameters::new();
    params.for_codec(CODEC_TYPE_MP3);
    MpaDecoder::try_new(&params, &DecoderOptions::default()).map_err(|e| e.to_string())
}

impl Mp3 {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            decoder: new_decoder()?,
            format: None,
            source_frames: 0,
            trim_start: 0,
            trim_end_frame: None,
            pcm: [0; 2304],
            begin: 0,
            end: 0,
            pending_junk: 0,
            skipped_bytes: 0,
            bad_frames: 0,
            position: 0,
            audio_start: 0,
            scan_to: 0,
            discard_to: 0,
            counted_to: 0,
        })
    }

    pub fn declared_frames(&self) -> Option<u64> {
        self.trim_end_frame
            .map(|end| end.saturating_sub(self.trim_start))
    }

    /// Bytes between frames that were skipped to regain frame sync.
    pub fn skipped_bytes(&self) -> u64 {
        self.skipped_bytes
    }

    /// Frames with a valid header that the decoder rejected and dropped.
    pub fn bad_frames(&self) -> u32 {
        self.bad_frames
    }

    fn matches(&self, header: &Header, reference: Option<(u32, u16)>) -> bool {
        let reference = reference.or(self.format.map(|f| (f.sample_rate(), f.channels())));
        reference.is_none_or(|(rate, channels)| header.rate == rate && header.channels == channels)
    }

    /// Whether `confirm` further consistent headers follow the one at the
    /// start of `bytes`; `None` if more input is needed to tell.
    fn chain(&self, mut bytes: &[u8], confirm: usize, eof: bool) -> Option<bool> {
        let mut reference = None;
        for n in 0..=confirm {
            if n > 0 && bytes.is_empty() && eof {
                // The candidate chain ends exactly at the end of the file.
                return Some(true);
            }
            if bytes.len() < 4 {
                return if eof { Some(false) } else { None };
            }
            let Some(header) = Header::read(bytes).filter(|h| self.matches(h, reference)) else {
                return Some(false);
            };
            reference = Some((header.rate, header.channels));
            let Some(rest) = bytes.get(header.bytes..) else {
                return if eof { Some(false) } else { None };
            };
            bytes = rest;
        }
        Some(true)
    }

    /// Mid-stream one following header confirms a candidate. Before the first
    /// frame, require two so that arbitrary data is not taken as MP3.
    fn confirm(&self) -> usize {
        if self.format.is_some() { 1 } else { 2 }
    }

    /// Find the next frame start after a byte that is not a usable header.
    fn resync(&self, bytes: &[u8], eof: bool) -> Resync {
        for at in 1..bytes.len() {
            if bytes[at] != 0xff {
                continue;
            }
            match self.chain(&bytes[at..], self.confirm(), eof) {
                Some(true) => return Resync::At(at),
                Some(false) => {}
                None => return Resync::Wait(at),
            }
        }
        // Keep a possible partial header for the next call.
        Resync::Wait(if eof {
            bytes.len()
        } else {
            bytes.len().saturating_sub(3)
        })
    }
}

impl Decoder for Mp3 {
    fn reset(&mut self) {
        // MpaDecoder::reset keeps the sample rate and channel count of the
        // previous track and then rejects every frame of a track that differs.
        // A new track gets a new decoder (on the decoder thread, not in the
        // audio callback).
        match new_decoder() {
            Ok(decoder) => self.decoder = decoder,
            Err(_) => self.decoder.reset(),
        }
        self.format = None;
        self.source_frames = 0;
        self.trim_start = 0;
        self.trim_end_frame = None;
        self.begin = 0;
        self.end = 0;
        self.pending_junk = 0;
        self.skipped_bytes = 0;
        self.bad_frames = 0;
        self.position = 0;
        self.audio_start = 0;
        self.scan_to = 0;
        self.discard_to = 0;
        self.counted_to = 0;
    }

    fn format(&self) -> Option<SourceFormat> {
        self.format
    }
    fn pcm(&self) -> &[i32] {
        &self.pcm[self.begin..self.end]
    }
    fn release(&mut self, frames: usize) {
        let channels = self.format.map_or(0, |f| usize::from(f.channels()));
        self.begin = self
            .begin
            .saturating_add(frames.saturating_mul(channels))
            .min(self.end);
    }

    fn decode(&mut self, input: &[u8], eof: bool) -> Result<Progress, DecodeError> {
        let progress = self.decode_frames(input, eof)?;
        self.position += progress.consumed as u64;
        Ok(progress)
    }

    /// Exact seek: return to the first audio frame, parse headers only up to
    /// a few frames before the target, decode those to rebuild the decoder
    /// state, and output from the target frame on.
    fn seek(&mut self, frame: u64) -> Result<u64, SeekError> {
        let Some(format) = self.format else {
            return Err(SeekError::Unsupported);
        };
        let per_frame = if format.sample_rate() >= 32_000 {
            1152
        } else {
            576
        };
        let target = self.trim_start.saturating_add(frame);
        self.decoder.reset();
        self.source_frames = 0;
        self.begin = 0;
        self.end = 0;
        self.pending_junk = 0;
        self.position = self.audio_start;
        self.discard_to = target;
        self.scan_to = (target / per_frame).saturating_sub(SEEK_PREROLL_FRAMES) * per_frame;
        Ok(self.audio_start)
    }
}

impl Mp3 {
    fn decode_frames(&mut self, input: &[u8], eof: bool) -> Result<Progress, DecodeError> {
        let mut consumed = 0;
        if self.begin < self.end {
            return Ok(Progress {
                consumed,
                status: Status::NeedOutput,
            });
        }
        loop {
            let bytes = &input[consumed..];
            if self
                .trim_end_frame
                .is_some_and(|end| self.source_frames >= end)
            {
                // Past the end declared by the Xing/LAME header: only tags
                // (ID3v1, APEv2, Lyrics3) or padding remain.
                return Ok(Progress {
                    consumed: input.len(),
                    status: if eof { Status::End } else { Status::NeedInput },
                });
            }
            if bytes.is_empty() && eof {
                if self.format.is_none() {
                    return Err(DecodeError::Unsupported);
                }
                if self
                    .trim_end_frame
                    .is_some_and(|end| self.source_frames < end)
                {
                    return Err(DecodeError::Truncated);
                }
                return Ok(Progress {
                    consumed,
                    status: Status::End,
                });
            }
            let mut header = Header::read(bytes).filter(|h| self.matches(h, None));
            if header.is_some() && self.pending_junk > 0 {
                // Sync was lost: confirm this candidate as well, even when an
                // earlier call stopped right before it to wait for input.
                match self.chain(bytes, self.confirm(), eof) {
                    Some(true) => {}
                    Some(false) => header = None,
                    None => {
                        return Ok(Progress {
                            consumed,
                            status: Status::NeedInput,
                        });
                    }
                }
            }
            let Some(header) = header else {
                let (skip, wait) = match self.resync(bytes, eof) {
                    Resync::At(skip) => (skip, false),
                    Resync::Wait(skip) => (skip, !eof),
                };
                self.pending_junk += skip as u64;
                if self.format.is_none() && self.pending_junk > START_SEARCH {
                    return Err(DecodeError::Unsupported);
                }
                consumed += skip;
                if wait {
                    return Ok(Progress {
                        consumed,
                        status: Status::NeedInput,
                    });
                }
                continue;
            };
            let Some(data) = bytes.get(..header.bytes) else {
                if eof {
                    // A cut-off last frame. The end check above reports a
                    // file that is shorter than its Xing/LAME header says.
                    consumed = input.len();
                    continue;
                }
                return Ok(Progress {
                    consumed,
                    status: Status::NeedInput,
                });
            };
            let junk = std::mem::take(&mut self.pending_junk);
            if self.source_frames >= self.counted_to {
                self.skipped_bytes += junk;
                self.counted_to = self.source_frames;
            }
            let layout =
                ChannelLayout::default_for(header.channels).ok_or(DecodeError::Unsupported)?;
            let format = SourceFormat::float(header.rate, layout, SampleEncoding::Float32)
                .map_err(|_| DecodeError::Unsupported)?
                .lossy();
            let first = self.format.is_none();
            self.format = Some(format);
            if first {
                self.audio_start = self.position + consumed as u64;
                if let Some((start, end)) = header.gapless(data) {
                    self.trim_start = start;
                    self.trim_end_frame = end;
                    consumed += header.bytes;
                    self.audio_start += header.bytes as u64;
                    continue;
                }
            }
            if self.source_frames + header.frames <= self.scan_to {
                // Seeking: far before the target, only follow the headers.
                consumed += header.bytes;
                self.source_frames += header.frames;
                continue;
            }

            let packet = Packet::new_from_slice(0, self.source_frames, header.frames, data);
            consumed += header.bytes;
            let audio = match self.decoder.decode(&packet) {
                Ok(audio) => audio,
                Err(_) => {
                    // Typically the first frames after a resync, whose bit
                    // reservoir lies in the lost data. Drop the frame but keep
                    // the timeline used for the gapless trim. Seek preroll
                    // frames may lack their reservoir by design.
                    if self.source_frames >= self.discard_to.max(self.counted_to) {
                        self.bad_frames += 1;
                    }
                    self.source_frames += header.frames;
                    continue;
                }
            };
            let AudioBufferRef::F32(audio) = audio else {
                return Err(DecodeError::Unsupported);
            };
            let channels = usize::from(header.channels);
            let start = self
                .trim_start
                .max(self.discard_to)
                .saturating_sub(self.source_frames)
                .min(audio.frames() as u64) as usize;
            let end = self
                .trim_end_frame
                .map_or(audio.frames() as u64, |end| {
                    end.saturating_sub(self.source_frames)
                })
                .min(audio.frames() as u64) as usize;
            self.source_frames += audio.frames() as u64;
            let frames = end.saturating_sub(start);
            if frames == 0 {
                continue;
            }
            if frames > self.pcm.len() / channels {
                return Err(DecodeError::Malformed);
            }
            for (frame, output) in (start..end).zip(self.pcm.chunks_exact_mut(channels)) {
                for (ch, sample) in output.iter_mut().enumerate() {
                    *sample = audio.chan(ch)[frame].to_bits() as i32;
                }
            }
            self.begin = 0;
            self.end = frames * channels;
            return Ok(Progress {
                consumed,
                status: Status::Frames(frames),
            });
        }
    }
}

pub(super) fn declared(data: &[u8]) -> Option<(u32, u16)> {
    Header::read(data).map(|h| (h.rate, h.channels))
}

#[cfg(test)]
pub(super) fn frame_len(data: &[u8]) -> Option<usize> {
    Header::read(data).map(|h| h.bytes)
}
