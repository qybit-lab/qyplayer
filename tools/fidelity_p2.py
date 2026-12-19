"""Exercise the real Rust -> audio.c -> callback boundary on the build host."""

import os
from pathlib import Path
import subprocess
import tempfile
import wave

import numpy as np

ROOT = Path(__file__).resolve().parents[1]
CPP = ROOT / "entry/src/main/cpp"
MOCK = ROOT / "tools/ohaudio"
FORMATS = {"1": "S16", "2": "S24", "3": "S32", "4": "F32"}
GROUPS = {"P2-01": 12, "P2-02": 46, "P2-03": 10}
# Expected effect readbacks for each device event, independent of stream opens.
ROUTES = {
    "reroute": ("default",),
    "reroute-failed": ("unknown", "none"),
    "reroute-unknown": ("unknown", "none"),
    "reroute-paused": ("default",),
}


def build(work):
    # Use the exact same struct as the Node-API consumer. No ArkTS or device
    # libraries are required to link this separate, native host executable.
    module = (CPP / "module.cpp").read_text(encoding="utf-8")
    start = module.index("struct QySnapshot {")
    end = module.index("};", start) + 2
    (work / "snapshot.h").write_text(module[start:end] + "\n", encoding="utf-8")
    flags = ["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-I", work, "-I", CPP, MOCK / "contract.c"]
    sdk = os.environ.get("DEVECO_SDK_HOME")
    if sdk:
        native = Path(sdk) / "default/openharmony/native"
        subprocess.run([native / "llvm/bin/clang", "--target=aarch64-linux-ohos",
                        "--sysroot=" + str(native / "sysroot"), "-fsyntax-only", *flags], check=True)
        print("P2 service signatures checked against DevEco headers", flush=True)
    # The standard Rust test binary defines its own qy_oh_* symbols. Build a
    # normal host release instead, so every qy_oh_* call goes through audio.c.
    subprocess.run(["cargo", "rustc", "--manifest-path", ROOT / "native/Cargo.toml",
                    "--locked", "--release", "--features", "ohos", "--lib",
                    "--crate-type", "staticlib", "--target-dir", work], cwd=ROOT, check=True)
    subprocess.run(["cc", *flags, "-I", MOCK / "include", work / "release/libqy_harmony.a",
                    "-pthread", "-ldl", "-lm", "-o", work / "probe"], check=True)


def fixture(work, rate, bits, binary, ffmpeg, capture):
    n = np.arange(8191, dtype="<i4")
    pcm = np.column_stack((n * 7919 - 1, 123 - n * 3571)).astype("<i4")
    width = min(bits, 24) // 8
    raw = pcm.view("u1").reshape(-1, 4)[:, :width].tobytes()
    path = work / "input"
    with wave.open(str(path), "wb") as wav:
        wav.setparams((2, width, rate, 0, "NONE", "PCM"))
        wav.writeframes(raw)
    if bits == 32:
        mp3 = work / "probe.mp3"
        ffmpeg("-i", path, "-c:a", "libmp3lame", "-b:a", "320k", mp3)
        mp3.replace(path)
        decoded, _ = capture(binary, work, rate, bits, 4)
        return {"4": decoded}
    # Independently left-align into every lossless container.
    return {str(size - 1): (pcm << (8 * (size-width))).astype("<i4").view("u1")
            .reshape(-1, 4)[:, :size].tobytes() for size in range(width, 5)}


def scenarios():
    # group, case, Hz, input bits (32 = MP3 decoded to F32), direct formats,
    # accepted formats, exact expected attempt order, chosen format, effect.
    for name in ("id-unavailable", "pause", "error"):
        yield "P2-01", name, 96000, 24, "2", "23", "2", "2", 1
    yield "P2-01", "create-failed", 96000, 24, "2", "23", "", "", 0
    for name in ("setter-failed", "rate-failed", "channels-failed", "format-failed",
                 "rate-mismatch", "channels-mismatch", "format-mismatch"):
        yield "P2-01", name, 96000, 24, "2", "23", "23", "", 0
    yield "P2-01", "rate-retry", 96000, 24, "2", "23", "23", "3", 1

    for rate in (44100, 48000, 96000, 192000):
        for name, bits, direct, accepted, order, chosen in (
            ("native16", 16, "", "123", "1", "1"),
            ("direct24", 16, "23", "123", "2", "2"),
            ("direct32", 16, "3", "123", "3", "3"),
            ("direct-rejected", 16, "3", "12", "31", "1"),
            ("wide-only", 16, "", "3", "123", "3"),
            ("native24", 24, "23", "23", "2", "2"),
            ("padded24", 24, "3", "23", "3", "3"),
            ("fallback32", 24, "", "3", "23", "3"),
            ("no-truncation", 24, "1", "1", "23", ""),
            ("no-output", 16, "", "", "123", ""),
            ("manager-unavailable", 24, "3", "23", "2", "2"),
        ):
            yield "P2-02", name, rate, bits, direct, accepted, order, chosen, int(bool(chosen))
    yield "P2-02", "float", 44100, 32, "4", "4", "4", "4", 1
    yield "P2-02", "float-rejected", 44100, 32, "3", "123", "4", "", 0

    for name, effect in (("none", 1), ("set-denied", 2), ("already-none", 1),
                         ("kept-default", 2), ("get-failed", 0), ("unknown-mode", 0)):
        yield "P2-03", name, 96000, 24, "2", "23", "2", "2", effect
    for name in ROUTES:
        order = "22" if name == "reroute" else "2"
        yield "P2-03", name, 96000, 24, "2", "23", order, "2", 1


def run_cases(work, binary, ffmpeg, capture):
    rows = []
    last = None
    for group, name, rate, bits, direct, accepted, order, chosen, effect in scenarios():
        if last != (rate, bits):
            outputs = fixture(work, rate, bits, binary, ffmpeg, capture)
            last = rate, bits
        total = len(outputs["4"]) // 8 if bits == 32 else 8191
        calls = 2 if name == "reroute" else int(bool(chosen))
        route = ROUTES.get(name, ())
        reads = calls + len(route)
        frames = total * calls
        expected = outputs[chosen] * calls if chosen else b""
        if name == "error":
            frames = 17
            expected = expected[:17*6]
        proc = subprocess.run([work / "probe", name, str(rate), direct, accepted, order,
                               chosen or "0", str(effect), str(total)],
                              cwd=work, capture_output=True, timeout=10)
        tag = f"PASS {name} {order} {calls} {reads} {frames}"
        if proc.returncode or proc.stderr.decode().strip() != tag or proc.stdout != expected:
            raise ValueError(f"{group} {name} {rate} Hz: {proc.stderr!r}, "
                             f"PCM {len(proc.stdout)} vs {len(expected)} bytes, expected {tag}")
        rows.append(dict(group=group, scenario=name, rate_hz=rate, source=bits if bits != 32 else "MP3",
                         attempts=" ".join(FORMATS[x] for x in order), output=FORMATS.get(chosen, "rejected"),
                         frames=frames, effect_requests=calls, effect_reads=reads,
                         effect_at_open=["unknown", "none", "default"][effect]
                         if chosen else "n/a", route_effect=" -> ".join(route),
                         effect_after_reopen="default" if name == "reroute" else "",
                         status="passed"))
    for group, count in GROUPS.items():
        cases = {(r["scenario"], r["rate_hz"]) for r in rows if r["group"] == group}
        if len(cases) != count:
            raise ValueError(f"Incomplete {group}: {len(cases)} of {count}")
    print(f"Passed {len(rows)} P2 OHAudio cases", flush=True)
    return rows


def run(binary, ffmpeg, capture):
    with tempfile.TemporaryDirectory(prefix="qy-audio-contract-") as directory:
        work = Path(directory)
        build(work)
        return run_cases(work, binary, ffmpeg, capture)
