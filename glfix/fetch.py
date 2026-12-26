"""Makes the files that the engine needs for fast, safe live screens: ANGLE, and
the two small libraries that stand in front of ANGLE and pixman.

    python glfix/fetch.py WORK_FOLDER OUT_FOLDER ENGINE_BIN_FOLDER

Copy OUT_FOLDER over the engine's bin folder afterwards.

ANGLE is what a VM's graphics go through, so it must be a current one: holes in
it are found every month. Google gives it out only inside Chrome. Electron's
releases have the same files, and follow Chrome's fixes within days. For a new
one, change VERSION, CHROMIUM (in the release's notes) and SHA256.
"""
import hashlib, os, shutil, struct, subprocess, sys, urllib.request, zipfile
from pathlib import Path

VERSION, CHROMIUM = "45.8.2", "156.0.8078.159"
SHA256 = "995589212d0daceb6e37e828dcc565765c343aba9bf2b7acbc4f912c8b1be3b3"  # as GitHub states it
URL = f"https://github.com/electron/electron/releases/download/v{VERSION}/electron-v{VERSION}-win32-x64.zip"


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
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    file = work / URL.rsplit("/", 1)[1]
    if not file.exists():
        urllib.request.urlretrieve(URL, file)
    with open(file, "rb") as f:
        got = hashlib.file_digest(f, "sha256").hexdigest()
    if got != SHA256:
        sys.exit(f"{file} has the wrong checksum: {got}")
    with zipfile.ZipFile(file) as z:
        for name in ("libEGL.dll", "libGLESv2.dll"):
            (work / "files" / name).write_bytes(z.read(name))
    put(work, work / "files", out, engine)


def put(work, angle, out, engine):
    shutil.copy(angle / "libEGL.dll", out)
    shutil.copy(angle / "libGLESv2.dll", out / "libGLESv2_angle.dll")
    here = Path(__file__).resolve().parent
    build(here, work / "target", "libGLESv2.dll", "ANGLE_EXPORTS", angle / "libGLESv2.dll", out / "libGLESv2.dll")
    # The engine's own copy has the other name if this has been done before.
    pixman = engine / "pixman_real.dll"
    shutil.copy(pixman if pixman.exists() else engine / "libpixman-1-0.dll", out / "pixman_real.dll")
    build(here / "pixman", work / "target", "pixman_1_0.dll", "PIXMAN_EXPORTS", out / "pixman_real.dll", out / "libpixman-1-0.dll")


if __name__ == "__main__":
    main(*sys.argv[1:])
