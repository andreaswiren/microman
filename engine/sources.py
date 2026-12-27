"""Collects the source code of the engine's parts for a release, as the licences
of QEMU and its libraries ask for.

    python engine/sources.py SOURCE_FOLDER DOWNLOAD_FOLDER OUT.zip [--no-download]

What is changed goes in as it was built. The rest comes from the addresses in
components.json: MSYS2's packages with the source and how it was built.
"""
import json, re, subprocess, sys, urllib.request, zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
# Parts whose licence does not ask for the source, and that are not changed.
FREE = {"angle", "zlib-in-angle", "edk2", "openssl-in-firmware", "openssl", "libtre", "libsystre", "brotli", "libepoxy", "libffi", "libwinpthread", "p11-kit", "pcre2", "pixman", "zlib", "zstd", "leancrypto", "dtc"}
SEABIOS = "https://gitlab.com/qemu-project/seabios/-/archive/{0}/seabios-{0}.tar.gz"


def main(source, folder, out, *more):
    source, folder = Path(source), Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    parts = json.loads((HERE / "components.json").read_text(encoding="utf-8"))
    files, listed = [], []
    for p in parts:
        if p.get("own"):
            continue
        name = f"{p['name']}-{p['version']}"
        if p["name"] in ("qemu", "virglrenderer"):
            file = folder / f"{name}-changed.tar.gz"
            subprocess.run(["git", "-C", str(source / p["name"]), "archive", "--format=tar.gz", f"--prefix={name}/", "-o", str(file.resolve()), "HEAD"], check=True)
            files.append(file)
        elif p["name"] in FREE:
            listed.append(f"{name} ({p['licence']}): {p['source']}")
            continue
        else:
            commit = re.search(r"seabios@(\w+)", p["source"])
            url = SEABIOS.format(commit[1]) if commit else p["source"]
            if not url.endswith((".tar.zst", ".tar.gz")):
                listed.append(f"{name} ({p['licence']}): {url}, changed by {p.get('changed', 'nobody')}")
                continue
            file = folder / url.rsplit("/", 1)[1]
            if not file.exists():
                if "--no-download" in more:
                    print("missing", url)
                    continue
                part = file.with_suffix(".part")
                urllib.request.urlretrieve(url, part)
                part.rename(file)
            files.append(file)
    text = "The source code of the VM engine's parts. How it is built: engine/README.md.\n\nIn this file:\n" + "".join(f"  {f.name}\n" for f in files) + "\nTheir licences do not ask for the source. It is at:\n" + "".join(f"  {l}\n" for l in listed)
    with zipfile.ZipFile(out, "w", zipfile.ZIP_STORED) as z:
        z.writestr("README.txt", text)
        for f in files:
            z.write(f, f.name)
        for f in sorted([*HERE.rglob("*"), *(HERE.parent / "tpm").rglob("*"), *(HERE.parent / "glfix").rglob("*")]):
            if f.is_file() and "__pycache__" not in f.parts and "target" not in f.parts:
                z.write(f, "build/" + f.relative_to(HERE.parent).as_posix())
    print(f"{out}: {Path(out).stat().st_size / 1e6:.0f} MB, {len(files)} parts")


if __name__ == "__main__":
    main(*sys.argv[1:])
