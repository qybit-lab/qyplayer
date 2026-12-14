//! MP3 through `qy-codec-mp3` (QyBit Lite): integer Layer III decoding
//! verified against selected ISO conformance vectors, exact seeking, and f32
//! output so that reconstructions beyond full scale reach OHAudio unclipped.
use qy_codec_mp3::{Buffers, FrameDecoder, Mp3Decoder, Output, header::Header};

/// The decoder's workspace is allocated once per process (the player keeps a
/// single decoder and reuses it for every track).
fn leak<T: Default + Clone>(n: usize) -> &'static mut [T] {
    Box::leak(vec![T::default(); n].into_boxed_slice())
}

pub(super) fn new(window: usize) -> Result<Mp3Decoder, String> {
    let audio = FrameDecoder::new(Buffers {
        pcm: leak(2304),
        quant: leak(1152),
        spectrum: leak(1152),
        overlap: leak(1152),
        hybrid: leak(1152),
        work: leak(576),
        polyphase: leak(2048),
        reservoir: leak(2048),
        scalefactors: leak(128),
        intensity_limits: leak(64),
    })
    .map_err(|e| format!("MP3 解码器初始化失败 {e:?}"))?
    .with_output(Output::Float32);
    Mp3Decoder::new(audio, window).map_err(|e| format!("MP3 解码器初始化失败 {e:?}"))
}

/// Sample rate and channel count from a frame header (file information only).
pub(super) fn declared(data: &[u8]) -> Option<(u32, u16)> {
    let h = Header::parse(data).ok()?;
    Some((h.rate, u16::try_from(h.channels).ok()?))
}
