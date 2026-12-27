"""Builds a release into dist/ (a trial into build/trial/).

    python build.py [--engine FOLDER] [--sources ENGINE_SOURCES.zip] [--to FOLDER] [--trial]

Needs Rust and Windows, and the VM engine made as engine/README.md says (FOLDER
has bin/; build/engine-src/stage if nothing is given). It writes

    <id>.exe                 the program with the engine in it, for running as it is
    <id>.msi                 the same as an installer, with starting at sign-in as a choice
    sbom.cdx.json            every part, as CycloneDX
    cra-report.md            the report for the EU's Cyber Resilience Act
    THIRD-PARTY-NOTICES.txt  the licences
    SHA256SUMS.txt

It stops when a part has a known vulnerability that nobody examined
(engine/vulnerabilities.json).
"""
import argparse, hashlib, json, os, shutil, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT / "pack"))
import msi, pack, sbom


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("--engine", default=ROOT / "build/engine-src/stage", type=Path)
    a.add_argument("--sources", type=Path, help="what engine/sources.py made, to go with the release")
    a.add_argument("--to", type=Path, help="another folder than dist/, when the program there is running")
    a.add_argument("--trial", action="store_true", help="goes on when ready-made files are not the stated ones. Not for release")
    a = a.parse_args()
    folder = Path(os.environ.get("MICROMAN_BRAND", ROOT / "app/brand"))
    id = json.loads((folder / "brand.json").read_text(encoding="utf-8"))["id"]
    dist, about = a.to or ROOT / ("build/trial" if a.trial else "dist"), ROOT / "build/release-meta"

    print("== parts and known vulnerabilities")
    shutil.rmtree(about, ignore_errors=True)
    sbom.main(a.engine, about, a.trial)

    print("== program", flush=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "build/app-target"))
    # The folders of this PC are nobody's business: error messages name them.
    cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    hide = [f"--remap-path-prefix={Path.home()}=home", f"--remap-path-prefix={ROOT}=microman", f"--remap-path-prefix={cargo}=cargo"]
    subprocess.run(["cargo", "build", "--release", "--locked"], cwd=ROOT / "app", check=True, env={**os.environ, "CARGO_TARGET_DIR": str(target), "RUST_MIN_STACK": "134217728", "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(hide)})

    print("== exe and installer", flush=True)
    dist.mkdir(exist_ok=True)
    engine = ROOT / "build/release-engine"
    shutil.rmtree(engine, ignore_errors=True)
    shutil.copytree(a.engine / "bin", engine / "bin")
    shutil.copy(about / "THIRD-PARTY-NOTICES.txt", engine / "bin/LICENSES")
    exe = dist / f"{id}.exe"
    pack.main(str(target / "release/microman.exe"), str(engine), str(exe))
    msi.main(exe, dist / f"{id}.msi", folder / "brand.json")

    told = [f.name for f in [target / "release/microman.exe", *(engine / "bin").rglob("*")] if f.is_file() and any(str(Path.home()).replace("\\", way).encode() in f.read_bytes() for way in ("\\", "/"))]
    if told and not a.trial:
        sys.exit(f"The folder of the person who built it is named in {', '.join(told)}. Not for release.")

    files = [exe, dist / f"{id}.msi"]
    for f in sorted(about.iterdir()):
        files.append(Path(shutil.copy(f, dist)))
    if a.sources:
        files.append(Path(shutil.copy(a.sources, dist / f"{id}-engine-sources.zip")))
    sums = []
    for f in files:
        with open(f, "rb") as opened:
            sums.append(f"{hashlib.file_digest(opened, 'sha256').hexdigest()}  {f.name}\n")
    (dist / "SHA256SUMS.txt").write_text("".join(sums), newline="\n")
    print("".join(sums), end="")


if __name__ == "__main__":
    main()
