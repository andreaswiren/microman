"""Makes the files that the engine needs for fast, safe live screens: ANGLE, and
the two small libraries that stand in front of ANGLE and pixman.

    python glfix/fetch.py WORK_FOLDER OUT_FOLDER ENGINE_BIN_FOLDER MSYS2_FOLDER

Copy OUT_FOLDER over the engine's bin folder afterwards. ANGLE is built from
Google's source by angle/build.py, which says how to move to a newer one.
"""
import os, shutil, struct, subprocess, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "angle"))
import build as angle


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


def main(work, out, engine, msys):
    work, out, engine = Path(work).resolve(), Path(out).resolve(), Path(engine).resolve()
    angle.main(work, work / "files", msys)
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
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
