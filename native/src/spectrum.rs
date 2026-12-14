//! Band energies for the pulse animation, computed in Rust so that the player
//! does not depend on an optional system DSP library: a missing analysis
//! library must never stop the audio. Display only; runs off the audio path.
use crate::visual::WINDOW;
use std::f64::consts::PI;
use std::sync::OnceLock;

/// exp(-2πik/N) for k < N/2.
fn twiddles() -> &'static [(f64, f64); WINDOW / 2] {
    static TABLE: OnceLock<[(f64, f64); WINDOW / 2]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [(0.0, 0.0); WINDOW / 2];
        for (k, w) in table.iter_mut().enumerate() {
            let angle = -2.0 * PI * k as f64 / WINDOW as f64;
            *w = (angle.cos(), angle.sin());
        }
        table
    })
}

/// In-place iterative radix-2 FFT of `WINDOW` complex values.
fn fft(re: &mut [f64; WINDOW], im: &mut [f64; WINDOW]) {
    let bits = WINDOW.trailing_zeros();
    for i in 0..WINDOW {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let table = twiddles();
    let mut size = 2;
    while size <= WINDOW {
        let step = WINDOW / size;
        for start in (0..WINDOW).step_by(size) {
            for k in 0..size / 2 {
                let (wr, wi) = table[k * step];
                let (a, b) = (start + k, start + k + size / 2);
                let tr = re[b] * wr - im[b] * wi;
                let ti = re[b] * wi + im[b] * wr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        size *= 2;
    }
}

/// Low (< 280 Hz), mid (< 2.2 kHz) and high band levels plus the RMS level,
/// each in 0..=1 for drawing. Non-finite samples count as silence.
pub(crate) fn analyze(samples: &[f32; WINDOW], rate: u32) -> [f64; 4] {
    if rate == 0 {
        return [0.0; 4];
    }
    let (mut re, mut im) = ([0.0; WINDOW], [0.0; WINDOW]);
    let mut squares = 0.0;
    for (i, (&s, out)) in samples.iter().zip(re.iter_mut()).enumerate() {
        let point = if s.is_finite() { f64::from(s) } else { 0.0 };
        squares += point * point;
        let hann = 0.5 - 0.5 * (2.0 * PI * i as f64 / (WINDOW - 1) as f64).cos();
        *out = point * hann;
    }
    fft(&mut re, &mut im);
    let mut bands = [0.0; 4];
    for i in 1..WINDOW / 2 {
        let frequency = i as f64 * f64::from(rate) / WINDOW as f64;
        let band = if frequency < 280.0 {
            0
        } else if frequency < 2200.0 {
            1
        } else {
            2
        };
        bands[band] += re[i] * re[i] + im[i] * im[i];
    }
    for band in &mut bands[..3] {
        *band = (band.sqrt() * 7.0 / WINDOW as f64).min(1.0);
    }
    bands[3] = ((squares / WINDOW as f64).sqrt() * 2.5).min(1.0);
    bands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_matches_a_direct_dft() {
        let input: Vec<f64> = (0..WINDOW)
            .map(|i| (i as f64 * 0.37).sin() + 0.25 * (i as f64 * 1.9).cos())
            .collect();
        let (mut re, mut im) = ([0.0; WINDOW], [0.0; WINDOW]);
        re.copy_from_slice(&input);
        fft(&mut re, &mut im);
        for k in [0, 1, 7, 100, 255, 256, 400, 511] {
            let (mut dr, mut di) = (0.0, 0.0);
            for (n, x) in input.iter().enumerate() {
                let a = -2.0 * PI * (k * n) as f64 / WINDOW as f64;
                dr += x * a.cos();
                di += x * a.sin();
            }
            assert!(
                (re[k] - dr).abs() < 1e-9 && (im[k] - di).abs() < 1e-9,
                "bin {k}"
            );
        }
    }

    #[test]
    fn a_tone_lands_in_its_band_and_silence_is_zero() {
        let tone = |hz: f64| -> [f32; WINDOW] {
            std::array::from_fn(|i| (0.5 * (2.0 * PI * hz * i as f64 / 24_000.0).sin()) as f32)
        };
        for (hz, band) in [(120.0, 0), (1000.0, 1), (6000.0, 2)] {
            let b = analyze(&tone(hz), 24_000);
            let loudest = (0..3).max_by(|&x, &y| b[x].total_cmp(&b[y])).unwrap();
            assert_eq!(loudest, band, "{hz} Hz -> {b:?}");
            assert!(b[3] > 0.5 && b.iter().all(|v| (0.0..=1.0).contains(v)));
        }
        assert_eq!(analyze(&[0.0; WINDOW], 24_000), [0.0; 4]);
        assert_eq!(analyze(&[f32::NAN; WINDOW], 24_000), [0.0; 4]);
        assert_eq!(analyze(&tone(1000.0), 0), [0.0; 4]);
    }
}
