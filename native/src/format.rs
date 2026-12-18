//! OHAudio uses signed packed little-endian PCM, or IEEE F32LE.
use qy_core::{ChannelLayout, DeviceFormat, Endian, SampleEncoding, SourceFormat};
use qy_pcm_format::Placement;

pub(crate) fn candidates(source: SourceFormat) -> impl Iterator<Item = DeviceFormat> {
    let rate = source.sample_rate();
    let channels = source.channels();
    let layout = ChannelLayout::default_for(channels).filter(|_| channels <= 2);
    [16, 24, 32].into_iter().filter_map(move |bits| {
        let layout = layout?;
        match source.encoding() {
            SampleEncoding::Int if source.bits() <= bits => DeviceFormat::with_layout(
                rate,
                layout,
                bits,
                bits,
                Endian::Little,
                Placement::MsbAligned,
            )
            .ok(),
            SampleEncoding::Float32 if bits == 32 => {
                DeviceFormat::float_layout(rate, layout, SampleEncoding::Float32, Endian::Little)
                    .ok()
            }
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qy_pcm_format::pack::{Pcm, pack};

    #[test]
    fn preserves_signed_stereo_24bit_at_all_hires_rates() {
        for rate in [48_000, 96_000, 192_000] {
            let source = SourceFormat::new(rate, 2, 24).unwrap();
            let formats: Vec<_> = candidates(source).collect();
            assert_eq!(formats.len(), 2);
            assert!(formats.iter().all(|f| f.sample_rate() == rate));
            let pcm = Pcm::exact(&[0x12_3456, -0x80_0000], source).unwrap();
            let mut packed = [0; 8];
            pack(&pcm, &formats[0], &mut packed[..6]).unwrap();
            assert_eq!(packed[..6], [0x56, 0x34, 0x12, 0, 0, 0x80]);
            pack(&pcm, &formats[1], &mut packed).unwrap();
            assert_eq!(packed, [0, 0x56, 0x34, 0x12, 0, 0, 0, 0x80]);
        }
    }

    #[test]
    fn every_integer_sample_survives_all_lossless_containers() {
        for bits in [16u8, 24] {
            let source = SourceFormat::new(44_100, 2, bits).unwrap();
            let formats: Vec<_> = candidates(source).collect();
            let widths: Vec<_> = formats.iter().map(|f| f.container_bits()).collect();
            assert_eq!(
                widths,
                if bits == 16 {
                    vec![16, 24, 32]
                } else {
                    vec![24, 32]
                }
            );

            // Exhaust the signed domain in stereo chunks, including both endpoints.
            let limit = 1i32 << (bits - 1);
            let mut packed = vec![0; 8192 * 4];
            for base in (-limit..limit).step_by(8192) {
                let samples: Vec<_> = (base..base + 8192).collect();
                let pcm = Pcm::exact(&samples, source).unwrap();
                for format in &formats {
                    let width = usize::from(format.container_bits() / 8);
                    let buffer = &mut packed[..samples.len() * width];
                    assert_eq!(pack(&pcm, format, buffer).unwrap(), samples.len() / 2);
                    // Independently sign-extend the callback representation.
                    let scale = 1i64 << (format.container_bits() - bits);
                    for (&x, bytes) in samples.iter().zip(buffer.chunks_exact(width)) {
                        let sign = if bytes[width - 1] & 128 == 0 {
                            0i64
                        } else {
                            -1
                        };
                        let word = bytes
                            .iter()
                            .rev()
                            .fold(sign, |n, &b| n * 256 + i64::from(b));
                        assert_eq!(word, i64::from(x) * scale, "{bits}-bit {x} to {format:?}");
                    }
                }
            }
        }
    }
}
