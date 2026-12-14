//! Informational file headers. Do not infer a file's declared precision from the output stream.
use super::mp3;
use std::{fs::File, os::unix::fs::FileExt};

// A FLAC STREAMINFO digest describes the complete uncompressed source, not
// the system mixer or DAC. No digest is stored in the UI or diagnostics.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
#[repr(u32)]
pub(crate) enum Integrity {
    #[default]
    NotApplicable,
    Missing,
    Checking,
    Match,
    Mismatch,
    Partial,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct TrackFacts {
    pub bytes: u64,
    pub frames: u64,
    pub rate: u32,
    pub bits: u32,
    pub channels: u32,
    pub reference: Option<[u8; 16]>,
    pub integrity: Integrity,
    /// MP3 only: samples the LAME end declares beyond the last decodable one.
    pub tail_shortfall: u64,
    /// MP3 only: the Xing frame count was complete and data followed it.
    pub trailing_data: bool,
}

impl TrackFacts {
    pub fn inspect(file: &File) -> Self {
        // Positional reads on the producer, never on the renderer or shared fd cursor.
        let mut header = [0; 4096];
        let len = file.read_at(&mut header, 0).unwrap_or_default();
        let mut data = &header[..len];
        if data.len() >= 10 && data.starts_with(b"ID3") && data[6..10].iter().all(|b| *b < 128) {
            let skip = 10
                + data[6..10]
                    .iter()
                    .fold(0u64, |n, &b| n * 128 + u64::from(b));
            let len = file.read_at(&mut header, skip).unwrap_or_default();
            data = &header[..len];
        }
        Self {
            bytes: file.metadata().map_or(0, |m| m.len()),
            ..Self::parse(data).unwrap_or_default()
        }
    }

    pub(super) fn parse(data: &[u8]) -> Option<Self> {
        let flac = data.starts_with(b"fLaC") && data.get(4)? & 0x7f == 0;
        let (rate, bits, channels) = if flac {
            let packed = u32::from_be_bytes(data.get(18..22)?.try_into().ok()?);
            (
                packed >> 12,
                ((packed >> 4) & 31) + 1,
                ((packed >> 9) & 7) + 1,
            )
        } else if matches!(data.get(..4)?, b"RIFF" | b"RF64") && data.get(8..12)? == b"WAVE" {
            let mut chunks = data.get(12..)?;
            loop {
                let len = u32::from_le_bytes(chunks.get(4..8)?.try_into().ok()?) as usize;
                if chunks.starts_with(b"fmt ") && len >= 16 {
                    let fmt = chunks.get(8..8 + len)?;
                    let word = |at| u32::from(u16::from_le_bytes([fmt[at], fmt[at + 1]]));
                    let bits = if word(0) == 0xfffe && len >= 40 && word(18) != 0 {
                        word(18)
                    } else {
                        word(14)
                    };
                    break (
                        u32::from_le_bytes(fmt[4..8].try_into().ok()?),
                        bits,
                        word(2),
                    );
                }
                chunks = chunks.get(8 + len + len % 2..)?;
            }
        } else {
            let (rate, channels) = mp3::declared(data)?;
            (rate, 0, u32::from(channels))
        };
        let reference = if flac && data.get(5..8)? == [0, 0, 34] {
            data.get(26..42)
                .and_then(|s| <[u8; 16]>::try_from(s).ok())
                .filter(|md5| *md5 != [0; 16])
        } else {
            None
        };
        let integrity = match (flac, reference) {
            (false, _) => Integrity::NotApplicable,
            (true, None) => Integrity::Missing,
            (true, Some(_)) => Integrity::Checking,
        };
        Some(Self {
            rate,
            bits,
            channels,
            reference,
            integrity,
            ..Self::default()
        })
    }
}
