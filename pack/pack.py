"""Puts Microman, its VM engine and the Debian image into one exe:

    python pack/pack.py MICROMAN.exe ENGINE_FOLDER IMAGE.qcow2 OUT.exe

ENGINE_FOLDER has bin/, with the files of glfix/fetch.py in it. The exe is an
ordinary program with a zip file at its end; Windows ignores the zip, and
Microman unpacks it the first time it starts (app/src/store.rs).
"""
import hashlib, json, os, shutil, sys, time, zipfile

LIMIT = 4 << 30  # Windows does not start larger programs.


def sha(path):
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def main(exe, engine, image, out):
    names = sorted(os.path.relpath(os.path.join(d, n), engine).replace("\\", "/") for d, _, files in os.walk(engine) for n in files)
    assert "bin/qemu-system-x86_64.exe" in names, "no engine there"
    files = {n: sha(f"{engine}/{n}") for n in names}
    image_sum = sha(image)
    system = {
        "engine": hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()[:12],
        "image": image_sum[:12],
        "image_sha256": image_sum,
        "built": time.strftime("%Y-%m-%d", time.gmtime(os.path.getmtime(image))),
        "files": files,
    }
    part = out + ".part"
    shutil.copyfile(exe, part)
    # Only stored: Microman has no use for unpacking code, and the image is compressed.
    with zipfile.ZipFile(part, "a", allowZip64=True) as z:
        z.writestr("system.json", json.dumps(system, indent=1))
        for n in names:
            z.write(f"{engine}/{n}", "engine/" + n)
        z.write(image, "image.qcow2")
    size = os.path.getsize(part)
    assert size < LIMIT, f"{size} bytes is too large for Windows"
    os.replace(part, out)
    print(f"{out}: {size / 1e9:.2f} GB, engine {system['engine']}, image {system['image']}")


if __name__ == "__main__":
    main(*sys.argv[1:])
