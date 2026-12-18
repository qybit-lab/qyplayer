"""Prepare a DevEco project with only the native binaries of a verified debug HAP."""
import json
import subprocess
import sys
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
HAP = ROOT / "entry/build/default/outputs/default/entry-default-unsigned.hap"
LIBS = {"libs/arm64-v8a/libqy.so", "libs/arm64-v8a/libc++_shared.so"}
FILES = (
    ".gitignore", "LICENSE", "NOTICE", "hvigor/hvigor-config.json5",
    "hvigorfile.ts", "oh-package.json5", "entry/hvigorfile.ts", "entry/oh-package.json5",
    "entry/oh-package-lock.json5", "entry/src/main/module.json5",
    "entry/src/main/cpp/types/libqy/index.d.ts", "entry/src/main/cpp/types/libqy/oh-package.json5",
)


def verify(hap):
    if hap.testzip() or not hap.read("ets/modules.abc") or not hap.read("resources.index"):
        raise ValueError("Invalid HAP contents")
    manifest = json.loads(hap.read("module.json"))
    app, entry = manifest["app"], manifest["module"]
    source = json.loads((ROOT / "AppScope/app.json5").read_text(encoding="utf-8"))["app"]
    if any(app.get(field) != source[field] for field in ("bundleName", "versionName", "versionCode")):
        raise ValueError("Bundle or version differs from AppScope. Rebuild the HAP before packaging.")
    if not (app["debug"] and
            app["compileSdkType"] == "HarmonyOS" and app["compileSdkVersion"].startswith("26.0.1.") and
            app["targetAPIVersion"] == 260001026 and app["minAPIVersion"] == 260000026 and
            entry["deviceTypes"] == ["phone"] and entry["mainElement"] == "EntryAbility"):
        raise ValueError("Unexpected bundle, build mode, SDK or device target")
    if {n for n in hap.namelist() if n.endswith(".so")} != LIBS:
        raise ValueError("Unexpected ABI or native libraries")
    for name in LIBS:
        data = hap.read(name)
        # ELF64 little-endian, ET_DYN and EM_AARCH64.
        if data[:6] != b"\x7fELF\x02\x01" or data[16:20] != b"\x03\x00\xb7\x00":
            raise ValueError(f"Wrong ELF header in {name}")


def package(target):
    profile = json.loads((ROOT / "build-profile.json5").read_text(encoding="utf-8"))
    # Never include local signing material in a project ZIP.
    profile["app"].pop("signingConfigs", None)
    for product in profile["app"]["products"]:
        product.pop("signingConfig", None)
    module = {"apiType": "stageMode", "targets": [{"name": "default"}]}
    with ZipFile(HAP) as hap:
        verify(hap)
        # Never ship a project based on a previous checkout's test report.
        subprocess.run([sys.executable, ROOT / "tools/fidelity.py"], cwd=ROOT, check=True)
        with ZipFile(target, "w", compression=ZIP_DEFLATED) as out:
            # Extracting into a folder named after the archive must yield the project root.
            out.writestr("build-profile.json5", json.dumps(profile, indent=2) + "\n")
            out.writestr("entry/build-profile.json5", json.dumps(module, indent=2) + "\n")
            out.write(ROOT / "docs/phone.md", "README.md")
            out.write(ROOT / "docs/acceptance.md", "acceptance.md")
            for name in sorted(LIBS):
                out.writestr("entry/" + name, hap.read(name))
            for name in FILES:
                out.write(ROOT / name, name)
            for folder in ("AppScope", "entry/src/main/ets", "entry/src/main/resources"):
                for path in sorted((ROOT / folder).rglob("*")):
                    if path.is_file() and not path.is_symlink() and (path.suffix in
                            {".ets", ".json5", ".json", ".png", ".svg"} or path.name in FILES):
                        out.write(path, path.relative_to(ROOT).as_posix())


if __name__ == "__main__":
    if len(sys.argv) != 2 or Path(sys.argv[1]).suffix != ".zip":
        sys.exit("Usage: python3 tools/phone_project.py <project.zip>")
    package(Path(sys.argv[1]))
