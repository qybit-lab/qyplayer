//! Push adapter for the pure Rust MPEG Layer III decoder. The qybit core
//! handles seeking by decoding from the start, preserving the bit reservoir.
use qy_core::{
    ChannelLayout, DecodeError, Decoder, Progress, SampleEncoding, SourceFormat, Status,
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

pub(super) struct Mp3 {
    decoder: MpaDecoder,
    format: Option<SourceFormat>,
    source_frames: u64,
    trim_start: u64,
    trim_end_frame: Option<u64>,
    pcm: [i32; 2304],
    begin: usize,
    end: usize,
}

impl Mp3 {
    pub fn new() -> Result<Self, String> {
        let mut params = CodecParameters::new();
        params.for_codec(CODEC_TYPE_MP3);
        let decoder =
            MpaDecoder::try_new(&params, &DecoderOptions::default()).map_err(|e| e.to_string())?;
        Ok(Self {
            decoder,
            format: None,
            source_frames: 0,
            trim_start: 0,
            trim_end_frame: None,
            pcm: [0; 2304],
            begin: 0,
            end: 0,
        })
    }

    pub fn declared_frames(&self) -> Option<u64> {
        self.trim_end_frame
            .map(|end| end.saturating_sub(self.trim_start))
    }
}

impl Decoder for Mp3 {
    fn reset(&mut self) {
        self.decoder.reset();
        self.format = None;
        self.source_frames = 0;
        self.trim_start = 0;
        self.trim_end_frame = None;
        self.begin = 0;
        self.end = 0;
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
        let mut consumed = 0;
        if self.begin < self.end {
            return Ok(Progress {
                consumed,
                status: Status::NeedOutput,
            });
        }
        loop {
            let bytes = &input[consumed..];
            let status = if bytes.is_empty() && eof {
                if self.format.is_none()
                    || self
                        .trim_end_frame
                        .is_some_and(|end| self.source_frames < end)
                {
                    return Err(DecodeError::Truncated);
                }
                Status::End
            } else if bytes.starts_with(b"TAG") && self.format.is_some() && bytes.len() >= 128 {
                consumed += 128;
                continue;
            } else if self.format.is_some()
                && bytes.len() < 128
                && b"TAG".starts_with(&bytes[..bytes.len().min(3)])
                && !eof
            {
                Status::NeedInput
            } else if bytes.len() < 4 {
                if eof {
                    return Err(DecodeError::Truncated);
                }
                Status::NeedInput
            } else {
                let header = Header::read(bytes).ok_or(DecodeError::Unsupported)?;
                let Some(data) = bytes.get(..header.bytes) else {
                    if eof {
                        return Err(DecodeError::Truncated);
                    }
                    return Ok(Progress {
                        consumed,
                        status: Status::NeedInput,
                    });
                };
                let layout =
                    ChannelLayout::default_for(header.channels).ok_or(DecodeError::Unsupported)?;
                let format = SourceFormat::float(header.rate, layout, SampleEncoding::Float32)
                    .map_err(|_| DecodeError::Unsupported)?
                    .lossy();
                let first = self.format.is_none();
                if self.format.is_some_and(|f| f != format) {
                    return Err(DecodeError::Unsupported);
                }
                self.format = Some(format);
                if first && let Some((start, end)) = header.gapless(data) {
                    self.trim_start = start;
                    self.trim_end_frame = end;
                    consumed += header.bytes;
                    continue;
                }

                let packet = Packet::new_from_slice(0, self.source_frames, header.frames, data);
                let audio = self
                    .decoder
                    .decode(&packet)
                    .map_err(|_| DecodeError::Malformed)?;
                let AudioBufferRef::F32(audio) = audio else {
                    return Err(DecodeError::Unsupported);
                };
                let channels = usize::from(header.channels);
                let start = self
                    .trim_start
                    .saturating_sub(self.source_frames)
                    .min(audio.frames() as u64) as usize;
                let end = self
                    .trim_end_frame
                    .map_or(audio.frames() as u64, |end| {
                        end.saturating_sub(self.source_frames)
                    })
                    .min(audio.frames() as u64) as usize;
                self.source_frames += audio.frames() as u64;
                consumed += header.bytes;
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
                Status::Frames(frames)
            };
            return Ok(Progress { consumed, status });
        }
    }
}

pub(super) fn declared(data: &[u8]) -> Option<(u32, u16)> {
    Header::read(data).map(|h| (h.rate, h.channels))
}
