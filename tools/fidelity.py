"""Mandatory host-side PCM checks for the current QyPlayer source tree."""

import csv
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile
import urllib.request

# The Rust host fixtures use Unix file descriptors. Run them inside WSL
# when DevEco itself is running on Windows, before importing NumPy.
if __name__ == "__main__" and os.name == "nt":
    root = Path(__file__).resolve().parents[1]
    subprocess.run(["wsl.exe", "--cd", root, "--exec", "python3", "tools/fidelity.py"], check=True)
    raise SystemExit(0)

import numpy as np

import fidelity_p1 as p1
import fidelity_p2 as p2

ROOT = Path(__file__).resolve().parents[1]
REPORT = ROOT / "build/fidelity"
CACHE = ROOT / "build/fidelity-inputs"
RATES = (44100, 48000, 96000, 192000)
TONES = [20, 31, 40, 50, 63, 80, 100, 125, 160, 200, 250, 1000, 12000]
BANDS = [(20, 80), (80, 160), (160, 250)]
P0 = (
    "pause_resume_and_seek_exact_pcm",
    "cpu_load_and_stalled_reads_exact_pcm",
    "mixed_rate_sequence_exact_pcm",
)
P3_TESTS = (
    "output::tests::p3::callback_matches_reference_fifo",
    "ffi::transitions::p3::ordered_command_pairs_match_model",
    "ffi::transitions::p3::playback_modes_match_boundary_model",
)
# Exact workload, including accepted PCM frames. Reject a shortened trace
# even if its remaining assertions all pass.
P3_CASES = {
    ("P3-02", "S16"): (16384, 1199100),
    ("P3-02", "S24"): (16384, 806684),
    ("P3-02", "S32"): (16384, 596546),
    ("P3-03", "commands"): (506, 46899),
    ("P3-03", "sequence"): (2, 144274),
    ("P3-03", "single"): (3, 192975),
    ("P3-03", "shuffle"): (5, 289249),
}
CAPTURE = "ffi::transitions::capture_fidelity_pcm"
# Download only for testing. See docs/fidelity.md for source and attribution.
RECORDINGS = {
    "piano.ogg": (
        "https://librosa.org/data/audio/442789__lena-orsa__happy-music-pistachio-ice-cream-ragtime.hq.ogg",
        "1cc83b775e640a8dd409da9e29f5b5e0124bc5ec9bb4fda975919d31d1d893b8",
    ),
    "bass.ogg": (
        "https://librosa.org/data/audio/admiralbob77_-_Choice_-_Drum-bass.hq.ogg",
        "57b4d95473b92a8441c1d3ab20f836a3e0cbf501bf3afe1ce7a5d0d98d7d4576",
    ),
}


def require(ok, detail):
    if not ok:
        raise ValueError(detail)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def recordings():
    CACHE.mkdir(parents=True, exist_ok=True)
    for name, (url, expected) in RECORDINGS.items():
        path = CACHE / name
        if path.exists():
            data = path.read_bytes()
        else:
            with urllib.request.urlopen(url, timeout=30) as response:
                data = response.read(4 * 1024 * 1024)
        digest = sha(data)
        require(digest == expected, f"SHA-256 mismatch for {path} ({url}): "
                f"got {digest} ({len(data)} bytes), expected {expected}")
        if not path.exists():
            path.write_bytes(data)


def model_reports(output):
    lines = output.splitlines()
    for test in P3_TESTS:
        require(lines.count(f"test {test} ... ok") == 1, f"Missing successful P3 test: {test}")
    results = {}
    for line in lines:
        if line.startswith("P3-"):
            group, scenario, steps, frames = line.split()
            key = group, scenario
            require(key not in results, f"Duplicate P3 case: {key}")
            results[key] = int(steps), int(frames)
    require(results == P3_CASES, f"Incomplete or changed P3 matrix: {results}")
    return [dict(group=group, scenario=name, steps=results[group, name][0],
                 pcm_frames=results[group, name][1], status="passed") for group, name in P3_CASES]


def native_tests():
    # Ask Cargo for the binary, including when CARGO_TARGET_DIR is overridden.
    build = subprocess.check_output([
        "cargo", "test", "--locked", "--release", "--features", "ohos", "--lib",
        "--manifest-path", ROOT / "native/Cargo.toml", "--no-run", "--message-format=json-render-diagnostics",
    ], cwd=ROOT, text=True)
    binary, = (row["executable"] for row in map(json.loads, build.splitlines())
               if row.get("executable") and row["target"]["name"] == "qy_harmony")
    # Fail closed if a required case is removed, filtered out or marked ignored.
    run = subprocess.run([binary, "--format", "pretty", "--color", "never", "--show-output"],
                         stdout=subprocess.PIPE, text=True, timeout=180)
    print(run.stdout, end="", flush=True)
    run.check_returncode()
    passed = set(run.stdout.splitlines())
    for test in P0:
        require(f"test ffi::transitions::p0::{test} ... ok" in passed,
                f"Missing successful P0 test: {test}")
    return binary, model_reports(run.stdout)


def ffmpeg(*args, data=None):
    return subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", *args],
                          input=data, stdout=subprocess.PIPE, check=True, timeout=60).stdout


def signal(rate, bits):
    t = np.arange(rate) / rate
    tones = sum(np.sin(2 * np.pi * f * t + i * 0.71) for i, f in enumerate(TONES))
    channel = np.rint(tones * (2 ** (bits - 1) / 16)).astype("<i4")
    # Odd-length edges, extrema, one LSB and distinct left/right impulses.
    edge = np.zeros((2053, 2), dtype="<i4")
    edge[0] = [2**(bits-1) - 1, -(2**(bits-1))]
    edge[1] = [1, -1]
    edge[3, 0] = 1 << (bits-2)
    edge[1021, 1] = -(1 << (bits-2))
    edge[-1] = [17, -33]
    data = np.vstack((edge, np.column_stack((channel, channel)),
                      np.column_stack((channel, -channel)), edge[::-1]))
    return (data << (32 - bits)).astype("<i4").tobytes()


def fixtures(work):
    for rate in RATES:
        for bits in (16, 24):
            raw = signal(rate, bits)
            for ext in ("flac", "wav"):
                path = work / ("signal." + ext)
                codec = (["flac", "-sample_fmt", "s16" if bits == 16 else "s32"]
                         if ext == "flac" else [f"pcm_s{bits}le"])
                ffmpeg("-f", "s32le", "-ac", "2", "-ar", str(rate), "-i", "pipe:0",
                       "-c:a", *codec, path, data=raw)
                yield "signal-" + ext, path, rate, bits, raw

    # Prepare the 48 kHz fixture before defining its reference PCM.
    piano = work / "piano.wav"
    ffmpeg("-i", CACHE / "piano.ogg", "-af", "aresample=48000,atrim=end_sample=302712",
           "-c:a", "pcm_s16le", piano)
    original = ffmpeg("-i", piano, "-f", "s32le", "-")
    yield "piano-wav", piano, 48000, 16, original
    ffmpeg("-i", piano, "-c:a", "flac", work / "piano.flac")
    yield "piano-flac", work / "piano.flac", 48000, 16, original
    ffmpeg("-i", CACHE / "bass.ogg", "-c:a", "flac", "-sample_fmt", "s32", work / "bass.flac")
    yield "bass-flac", work / "bass.flac", 44100, 24, None
    for name, rate in (("piano", 48000), ("bass", 44100)):
        for bitrate in ("128k", "320k"):
            path = work / "test.mp3"
            ffmpeg("-i", work / (name + ".flac"), "-c:a", "libmp3lame", "-b:a", bitrate, path)
            yield f"{name}-mp3-{bitrate}", path, rate, 32, None


def capture(binary, work, rate, bits, code):
    # Never reuse a previous test's files if a filter matches zero Rust tests.
    decoded, rendered = work / "decoded", work / "rendered"
    decoded.unlink(missing_ok=True)
    rendered.unlink(missing_ok=True)
    env = dict(os.environ, QY_RATE=str(rate), QY_BITS=str(bits), QY_FORMAT=str(code))
    run = subprocess.run([binary, "--ignored", "--exact", CAPTURE], cwd=work, env=env,
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=45)
    require(run.returncode == 0 and decoded.exists() and rendered.exists(), run.stdout)
    return decoded.read_bytes(), rendered.read_bytes()


def compare_bytes(actual, expected, boundary):
    require(len(actual) == len(expected), f"{boundary}: {len(actual)} vs {len(expected)} bytes")
    if actual != expected:
        index = next(i for i, (a, b) in enumerate(zip(actual, expected)) if a != b)
        raise ValueError(f"{boundary}: first differing frame {index // 8}, channel {index // 4 % 2}")


def check_sensitivity(data):
    # Faults live only in copies of a test signal. Exercise the same comparator
    # as the real measurement, including the one-LSB case at 24 bits.
    source = np.frombuffer(data, "<i4").reshape(-1, 2)
    lsb = source.copy()
    lsb[1, 1] += 256
    for name, changed in [("one LSB", lsb), ("half gain", source // 2),
                          ("channels swapped", source[:, ::-1]), ("lost frame", source[1:])]:
        try:
            compare_bytes(changed.tobytes(), data, name)
        except ValueError:
            continue
        raise ValueError(f"undetected fault: {name}")


def measure_tones(rate, reference, output):
    check_sensitivity(output)

    def spectrum(data):
        samples = np.frombuffer(data, "<i4").reshape(-1, 2)
        windows = samples[2053:-2053].reshape(2, rate, 2).astype(float)
        return np.fft.rfft(windows, axis=1)[:, TONES, :]

    a, b = spectrum(reference), spectrum(output)
    require(np.min(abs(a)) > 1e6 and np.array_equal(a[0,:,0], a[0,:,1])
            and np.array_equal(a[1,:,0], -a[1,:,1]), "invalid stereo reference")
    gain = 20 * np.log10(abs(b) / abs(a))
    phase = np.angle(b * np.conj(a), deg=True)
    require(np.array_equal(a, b), "non-zero complex spectral residual")
    for k, freq in enumerate(TONES):
        yield dict(rate_hz=rate, tone_hz=freq, max_abs_gain_error_db=np.max(abs(gain[:,k,:])),
                   max_abs_phase_error_deg=np.max(abs(phase[:,k,:])))


def measure_mp3(name, rate, reference, output, bands):
    def energy(signal):
        # Accumulate power over complete one-second Hann windows.
        blocks = signal[:len(signal)//rate*rate].reshape(-1, rate, 2)
        spectrum = np.fft.rfft(blocks * np.hanning(rate)[None,:,None], axis=1)
        return np.sum(abs(spectrum)**2, axis=0)

    a, b = (np.frombuffer(data, "<f4").astype(float).reshape(-1, 2)
            for data in (reference, output))
    require(np.isfinite(b).all(), "non-finite MP3 output")
    delta = 10 * math.log10(np.sum(b*b) / np.sum(a*a))
    error = np.sum((b-a)**2)
    residual = 10 * math.log10(error / np.sum(a*a)) if error else -math.inf
    require(abs(delta) < 0.01 and residual < -75,
            f"MP3 level change {delta} dB, relative residual {residual} dB")
    x, y = energy(a), energy(b)
    for i, channel in enumerate(("L", "R")):
        for lo, hi in BANDS:
            change = 10 * math.log10(y[lo:hi,i].sum() / x[lo:hi,i].sum())
            require(abs(change) < 0.01, f"MP3 {channel} {lo}–{hi} Hz changed {change} dB")
            bands.append(dict(fixture=name, channel=channel, band_lo_hz=lo, band_hi_hz=hi,
                              level_delta_db=change, peak_float=np.max(abs(b[:,i]))))
    return delta, residual


def verify_case(binary, work, case, tones, bands, music):
    name, path, rate, bits, known = case
    mp3 = path.suffix == ".mp3"
    encoded = path.read_bytes()
    (work / "input").write_bytes(encoded)
    ref = ffmpeg("-i", path, "-f", "f32le" if mp3 else "s32le", "-")
    require(ref and len(ref) % 8 == 0, "expected complete stereo frames")
    if known is not None:
        compare_bytes(ref, known, "reference vs original")
    for code in ([4] if mp3 else [1, 2, 3] if bits == 16 else [2, 3]):
        width = [0, 2, 3, 4, 4][code]
        fmt = "F32" if mp3 else f"S{width*8}"
        print(f"{name} {rate} Hz {bits} -> {fmt}", flush=True)
        dec, raw = capture(binary, work, rate, bits, code)
        require(len(raw) == len(ref)//4*width, "wrong number of callback frames")
        if mp3:
            out = raw
            compare_bytes(out, dec, "float callback vs decoder")
            delta, residual = measure_mp3(name, rate, ref, out, bands)
        else:
            # Normalize by left alignment only. No trimming, gain fitting or time alignment.
            dec = (np.frombuffer(dec, "<i4") << (32-bits)).astype("<i4").tobytes()
            compare_bytes(dec, ref, "integer decoder vs FFmpeg")
            padded = np.zeros((len(ref)//4, 4), dtype="u1")
            padded[:, 4-width:] = np.frombuffer(raw, "u1").reshape(-1, width)
            out = padded.tobytes()
            compare_bytes(out, dec, "integer callback vs decoder")
            if name == "signal-flac" and bits == 24 and width == 4:
                tones.extend(measure_tones(rate, ref, out))
            delta, residual = 0, -math.inf
        if mp3 or (name in ("piano-flac", "bass-flac") and width*8 == bits):
            music.extend(p1.music_metrics(name, rate, ref, out))
        yield dict(fixture=name, rate_hz=rate, source_bits=bits, output=fmt, frames=len(ref)//8,
                   source_sha256=sha(encoded), reference_sha256=sha(ref), decoder_sha256=sha(dec),
                   callback_sha256=sha(out), raw_callback_sha256=sha(raw),
                   rms_change_db=delta, residual_db=residual)


def main():
    REPORT.mkdir(parents=True, exist_ok=True)
    files = ("results.csv", "frequencies.csv", "mp3-bass.csv", "p0.csv",
             "endurance.csv", "peaks.csv", "stereo-bass.csv", "ohaudio.csv", "p3.csv")
    for name in files:
        (REPORT / name).unlink(missing_ok=True)
    recordings()
    binary, models = native_tests()
    contracts = p2.run(binary, ffmpeg, capture)
    require(len(contracts) == 68, "incomplete P2 OHAudio report")
    results, tones, bands, music = [], [], [], []
    with tempfile.TemporaryDirectory(prefix="qy-fidelity-") as directory:
        work = Path(directory)
        endurance = p1.endurance(binary, work)
        peaks = p1.peak_cases(binary, work, ffmpeg, capture)
        p1.check_stereo_meter()
        for case in fixtures(work):
            results.extend(verify_case(binary, work, case, tones, bands, music))
    p1.check_music_matrix(music)
    counts = (len(results), len(tones), len(bands))
    require(counts == (52, 52, 24), f"incomplete test matrix: {counts}")
    p0 = [dict(test=name, status="passed") for name in P0]
    require((len(endurance), len(peaks), len(music)) == (60, 6, 24), "incomplete P1 reports")
    reports = (results, tones, bands, p0, endurance, peaks, music, contracts, models)
    for name, rows in zip(files, reports, strict=True):
        with (REPORT / name).open("w", newline="", encoding="utf-8") as f:
            writer = csv.DictWriter(f, fieldnames=list(rows[0]))
            writer.writeheader()
            writer.writerows(rows)
    print(f"Passed 3 P0, 3 P1, 3 P2, 2 P3, 48 lossless, 4 MP3, 52 tone and 24 MP3 band checks. Reports: {REPORT}")


if __name__ == "__main__":
    main()
