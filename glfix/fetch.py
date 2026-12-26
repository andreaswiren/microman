"""Makes the files that the engine needs for fast, safe live screens: ANGLE from
MSYS2, and the two small libraries that stand in front of ANGLE and pixman.

    python glfix/fetch.py WORK_FOLDER OUT_FOLDER ENGINE_BIN_FOLDER

Copy OUT_FOLDER over the engine's bin folder afterwards.
"""
import hashlib, os, shutil, struct, subprocess, sys, urllib.request
from pathlib import Path

MIRROR = "https://mirror.msys2.org/mingw/ucrt64/mingw-w64-ucrt-x86_64-"
PACKAGES = {  # SHA-256 as published on packages.msys2.org
    "angleproject-2.1.r25748.890b5d8f-6": "3c184061a3a3ef6478055e11eb786e20c40e62c1c239a1d65bf1399b7e2e7113",
    "libstdc%2B%2B-16.2.0-8": "6da2ca3989e0f9c35ba9e7caad102a4d616d579985c68dd0f03169c950a524af",
    "zlib-1.4-3": "6fdf77245cf360cb487e5494178092fc6108fdc6271f8c058af84cf679be9356",
}
FILES = ["libEGL.dll", "libGLESv2.dll", "libstdc++-6.dll", "zlib1.dll"]


def exports(file):
    """The names a 64-bit DLL offers."""
    b = Path(file).read_bytes()
    pe = struct.unpack_from("<I", b, 60)[0]
    count, opt = struct.unpack_from("<H", b, pe + 6)[0], struct.unpack_from("<H", b, pe + 20)[0]
    parts = [struct.unpack_from("<4I", b, pe + 24 + opt + i * 40 + 8) for i in range(count)]
    at = lambda rva: next(rva - v + raw for size, v, rawsize, raw in parts if v <= rva < v + max(size, rawsize))
    table = at(struct.unpack_from("<I", b, pe + 24 + 112)[0])
    names, ptr = struct.unpack_from("<I", b, table + 24)[0], struct.unpack_from("<I", b, table + 32)[0]
    text = lambda o: b[o : b.index(b"\0", o)].decode()
    return [text(at(struct.unpack_from("<I", b, at(ptr) + 4 * i)[0])) for i in range(names)]


def build(crate, target, name, variable, library, out):
    """Builds a library that offers everything `library` does."""
    names = target.parent / f"{name}.exports.txt"
    names.write_text("\n".join(exports(library)))
    subprocess.run(["cargo", "build", "--release", "--quiet", "--target-dir", str(target)], cwd=crate, check=True, env={**os.environ, variable: str(names),
        # Microsoft's linker refuses the forwarded names.
        "RUSTFLAGS": "-Clinker=rust-lld -Ctarget-feature=+crt-static"})
    shutil.copy(target / "release" / name, out)
    if set(exports(out)) != set(exports(library)):
        sys.exit(f"{out} does not offer the same functions as {library}")


def main(work, out, engine):
    work, out, engine = Path(work).resolve(), Path(out).resolve(), Path(engine).resolve()
    shutil.rmtree(work / "files", ignore_errors=True)
    (work / "files").mkdir(parents=True)
    out.mkdir(parents=True, exist_ok=True)
    for name, want in PACKAGES.items():
        file = work / (name + ".tar.zst")
        if not file.exists():
            urllib.request.urlretrieve(f"{MIRROR}{name}-any.pkg.tar.zst", file)
        got = hashlib.sha256(file.read_bytes()).hexdigest()
        if got != want:
            sys.exit(f"{file} has the wrong checksum: {got}")
        subprocess.run([os.environ["SystemRoot"] + r"\System32\tar.exe", "-xf", str(file), "-C", str(work / "files")], check=True)
    bin = work / "files" / "ucrt64" / "bin"
    for f in FILES:
        shutil.copy(bin / f, out / ("libGLESv2_angle.dll" if f == "libGLESv2.dll" else f))
    for licence in (work / "files" / "ucrt64" / "share" / "licenses").iterdir():
        shutil.copytree(licence, out / "LICENSES" / licence.name, dirs_exist_ok=True)
    here = Path(__file__).resolve().parent
    build(here, work / "target", "libGLESv2.dll", "ANGLE_EXPORTS", bin / "libGLESv2.dll", out / "libGLESv2.dll")
    # The engine's own copy has the other name if this has been done before.
    pixman = engine / "pixman_real.dll"
    shutil.copy(pixman if pixman.exists() else engine / "libpixman-1-0.dll", out / "pixman_real.dll")
    build(here / "pixman", work / "target", "pixman_1_0.dll", "PIXMAN_EXPORTS", out / "pixman_real.dll", out / "libpixman-1-0.dll")


if __name__ == "__main__":
    main(*sys.argv[1:])
