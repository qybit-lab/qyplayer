"""Host-only endurance, peak and stereo measurements for the release gate."""

import csv
import math
import subprocess

import numpy as np


def require(ok, detail):
    if not ok:
        raise ValueError(f"P1: {detail}")


def check_resources(rows):
    require(len(rows) == 60, "missing endurance rounds")
    for index, row in enumerate(rows, 1):
        require(row["round"] == index and row["frames"] == 5_760_000 and row["underruns"] == 0,
                f"incomplete or interrupted playback in round {index}")
        require(row["rss_kib"] > 0 and row["open_fds"] > 0, "invalid process counters")
    rss = np.array([r["rss_kib"] for r in rows])
    fds = np.array([r["open_fds"] for r in rows])
    # Exclude initial allocator warm-up. Bound sustained growth and large spikes.
    baseline = np.median(rss[5:15])
    growth = np.median(rss[-10:]) - baseline
    require(growth <= 4096 and max(rss[5:]) - baseline <= 16384,
            f"RSS growth {growth} KiB, maximum {max(rss)} KiB")
    require(max(fds[5:]) <= min(fds[5:15]) + 1, f"open descriptor growth: {fds}")


def endurance(binary, work):
    path = work / "endurance.csv"
    path.unlink(missing_ok=True)
    test = "ffi::transitions::p1::high_resolution_endurance"
    subprocess.run([binary, "--ignored", "--exact", test], cwd=work, check=True, timeout=240)
    with path.open(newline="", encoding="utf-8") as f:
        rows = [{k: int(v) for k, v in row.items()} for row in csv.DictReader(f)]
    check_resources(rows)
    print(f'P1: 60 min FLAC in {rows[-1]["elapsed_ms"]} ms, '
          f'peak sampled RSS {max(r["rss_kib"] for r in rows)} KiB, '
          f'max open descriptors {max(r["open_fds"] for r in rows)}', flush=True)
    return rows


def true_peak(x):
    # Eight phases including the original samples. Zero extension at both ends.
    # This FIR is only used for measurement, never to render playback audio.
    peak = np.max(np.abs(x))
    for phase in range(1, 8):
        kernel = np.sinc(np.arange(-48, 49) + phase / 8) * np.kaiser(97, 10)
        y = np.convolve(x, kernel / kernel.sum(), mode="same")
        peak = max(peak, np.max(np.abs(y)))
    return peak


def peak_metrics(x, bits):
    require(np.isfinite(x).all(), "non-finite peak signal")
    ceiling = 1.0 if bits == 32 else 1 - 2.0**(1-bits)
    return dict(sample_peak=float(np.max(np.abs(x))), true_peak_dbtp=20 * math.log10(true_peak(x)),
                at_rail=int(np.count_nonzero((x == -1) | (x == ceiling))),
                over_fs=int(np.count_nonzero((x < -1) | (x > ceiling))))


def peak_cases(binary, work, ffmpeg, capture):
    # Left: samples at +/-0.8 with a known Fs/4 inter-sample maximum.
    # Right: both rails, adjacent codes and a hot square wave for MP3 overshoot.
    t = np.arange(48000)
    window = np.minimum(1, np.minimum(t, 47999-t) / 2048)
    window = 0.5 - 0.5 * np.cos(np.pi * window)
    left = 0.8 * np.where(t % 4 < 2, 1, -1) * window
    right = np.where(t % 48 < 24, 0.99, -0.99) * window
    rows = []
    for codec, bits, code in [("flac", 16, 1), ("flac", 24, 2), ("mp3", 32, 4)]:
        depth = min(bits, 24)
        scale = 1 << (depth - 1)
        samples = np.rint(np.column_stack((left, right)) * scale).astype("<i4")
        samples[200:208, 1] = [-scale, -scale+1, -1, 0, 1, scale-2, scale-1, scale-1]
        source = (samples << (32-depth)).astype("<i4").tobytes()
        path = work / ("peak." + codec)
        options = (["libmp3lame", "-b:a", "320k"] if codec == "mp3"
                   else ["flac", "-sample_fmt", "s16" if bits == 16 else "s32"])
        ffmpeg("-f", "s32le", "-ar", "48000", "-ac", "2", "-i", "pipe:0",
               "-c:a", *options, path, data=source)
        (work / "input").write_bytes(path.read_bytes())
        decoded, raw = capture(binary, work, 48000, bits, code)
        if codec == "flac":
            packed = np.frombuffer(source, "u1").reshape(-1, 4)[:, 4-bits//8:]
            require(raw == packed.tobytes() and decoded == samples.tobytes(),
                    f"{bits}-bit rail, polarity or low-bit mismatch")
            reference = samples / scale
            # Reconstruct from actual packed callback bytes.
            padded = np.zeros((samples.size, 4), dtype="u1")
            padded[:, 4-bits//8:] = np.frombuffer(raw, "u1").reshape(-1, bits//8)
            output = padded.view("<i4").reshape(-1, 2) / 2**31
        else:
            ref = ffmpeg("-i", path, "-f", "f32le", "-")
            require(raw == decoded and len(raw) == len(ref), "MP3 overload changed in callback")
            reference, output = (np.frombuffer(data, "<f4").astype(float).reshape(-1, 2)
                                 for data in (ref, raw))
            require(np.max(abs(reference-output)) < 0.001, "MP3 overload differs from FFmpeg")
        for i, channel in enumerate("LR"):
            src = peak_metrics(reference[:, i], bits)
            out = peak_metrics(output[:, i], bits)
            if codec == "flac":
                require(src == out, "lossless peak mismatch")
                if i == 0:
                    expected = 20 * math.log10(0.8 * math.sqrt(2))
                    require(out["sample_peak"] < 1 and abs(out["true_peak_dbtp"]-expected) < 0.01,
                            "inter-sample peak calibration failed")
                else:
                    require(out["at_rail"] == 3 and out["over_fs"] == 0, "incorrect rail count")
            else:
                require(abs(out["true_peak_dbtp"]-src["true_peak_dbtp"]) < 0.01,
                        "MP3 true peak changed")
                if i == 1:
                    require(min(src["sample_peak"], out["sample_peak"]) > 1.01,
                            "missing MP3 overload or unexpected clipping")
            rows.append(dict(codec=codec, bits=bits, channel=channel, **out,
                             ref_true_peak_dbtp=src["true_peak_dbtp"], ref_over_fs=src["over_fs"]))
    require(len(rows) == 6, "incomplete peak cases")
    return rows


def stereo_metrics(samples, rate):
    # Sum energy, including cross power, over complete 1 s Hann windows.
    # Do not average per-window correlations: quiet windows would dominate.
    blocks = samples[:len(samples)//rate*rate].reshape(-1, rate, 2)
    spectra = np.fft.rfft(blocks * np.hanning(rate)[None, :, None], axis=1)
    total = np.sum(abs(spectra[:, 20:20000])**2)
    require(total > 0 and np.isfinite(total), "empty or non-finite music")
    for lo, hi in [(20, 80), (80, 160), (160, 250), (20, 250)]:
        left, right = spectra[:, lo:hi, 0], spectra[:, lo:hi, 1]
        l, r = np.sum(abs(left)**2), np.sum(abs(right)**2)
        require(l > 0 and r > 0, f"empty stereo band {lo}-{hi}")
        correlation = np.sum((left * right.conj()).real) / math.sqrt(l*r)
        # Power of (L+R)/2 relative to the stereo mean. Floor silence at -120 dB.
        ratio = np.sum(abs(left+right)**2) / (2 * (l+r))
        yield dict(lo_hz=lo, hi_hz=hi, share_pct=100*(l+r)/total,
                   correlation=correlation, mono_delta_db=10*math.log10(max(1e-12, ratio)))


def check_stereo_meter():
    t = np.arange(48000) / 48000
    x = sum(np.sin(2*np.pi*f*t) for f in (50, 100, 200))
    for factor, correlation, db in [(1, 1, 0), (-1, -1, -120), (0.5, 1, 10*math.log10(0.9))]:
        for band in stereo_metrics(np.column_stack((x, x*factor)), 48000):
            require(abs(band["correlation"] - correlation) < 1e-9
                    and abs(band["mono_delta_db"] - db) < 1e-8, "mono calibration failed")


def music_metrics(name, rate, reference, output):
    mp3 = "-mp3-" in name

    def measure(data):
        samples = np.frombuffer(data, "<f4" if mp3 else "<i4").astype(float).reshape(-1, 2)
        return stereo_metrics(samples, rate)

    for ref, out in zip(measure(reference), measure(output), strict=True):
        error = abs(out["correlation"]-ref["correlation"])
        fold = abs(out["mono_delta_db"]-ref["mono_delta_db"])
        share = abs(10*math.log10(out["share_pct"]/ref["share_pct"]))
        require(ref == out or (mp3 and error < 0.001 and max(fold, share) < 0.01),
                f'{name} stereo or bass change at {ref["lo_hz"]} Hz: {error}, {fold}, {share}')
        yield dict(fixture=name, rate_hz=rate, **out, ref_share_pct=ref["share_pct"],
                   ref_correlation=ref["correlation"], ref_mono_delta_db=ref["mono_delta_db"])


def check_music_matrix(rows):
    names = {"piano-flac", "bass-flac", "piano-mp3-128k", "piano-mp3-320k",
             "bass-mp3-128k", "bass-mp3-320k"}
    expected = {(name, lo, hi) for name in names
                for lo, hi in [(20, 80), (80, 160), (160, 250), (20, 250)]}
    actual = {(r["fixture"], r["lo_hz"], r["hi_hz"]) for r in rows}
    require(actual == expected and len(rows) == len(expected), "incomplete music matrix")
