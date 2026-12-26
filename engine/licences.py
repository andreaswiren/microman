"""Puts the licences of the engine's parts next to it, and checks that every
file of the engine belongs to a part in components.json.

    python engine/licences.py SOURCE_FOLDER ENGINE_BIN_FOLDER
"""
import fnmatch, json, os, shutil, struct, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent


def parts():
    return json.loads((HERE / "components.json").read_text(encoding="utf-8"))


def owners(bin):
    """Which part each file belongs to. A file without one stops the build."""
    files = sorted(p.relative_to(bin).as_posix() for p in Path(bin).rglob("*") if p.is_file())
    found, lost, unused = {}, [], []
    for file in files:
        if file.startswith("LICENSES/"):
            continue
        owner = [p["name"] for p in parts() if any(fnmatch.fnmatch(file, f) for f in p["files"])]
        if len(owner) != 1:
            lost.append(f"{file} ({', '.join(owner) or 'nobody'})")
        else:
            found[file] = owner[0]
    for p in parts():
        unused += [f"{p['name']}: {f}" for f in p["files"] if not any(fnmatch.fnmatch(x, f) for x in found)]
    if lost or unused:
        sys.exit("engine/components.json does not match the engine.\nFiles without one owner: " + ", ".join(lost) + "\nParts without files: " + ", ".join(unused))
    return found


def movable(file):
    """Whether Windows may load it at a random address, which makes holes much
    harder to use: it says so, and has the list of places to correct."""
    b = Path(file).read_bytes()
    pe = struct.unpack_from("<I", b, 60)[0]
    flags, kind = struct.unpack_from("<H", b, pe + 22)[0], struct.unpack_from("<H", b, pe + 24 + 70)[0]
    corrections = struct.unpack_from("<I", b, pe + 24 + 112 + 5 * 8 + 4)[0]
    return kind & 0x140 == 0x140 and corrections > 0 and not flags & 1


def main(source, bin):
    source, bin = Path(source), Path(bin)
    shutil.rmtree(bin / "LICENSES", ignore_errors=True)
    for part in parts():
        for text in part["texts"]:
            kind, _, rest = text.partition(":")
            file = {"msys": source / "msys/msys64/ucrt64/share/licenses" / rest, "repo": HERE.parent / rest}.get(kind, source / text)
            to = bin / "LICENSES" / part["name"]
            to.mkdir(parents=True, exist_ok=True)
            shutil.copy(file, to / file.name)
    fixed = [f for f in owners(bin) if f.endswith((".exe", ".dll")) and not movable(bin / f)]
    if fixed:
        sys.exit("Always at the same address in memory, so not safe to ship: " + ", ".join(fixed))
    print(len(owners(bin)), "files,", len(parts()), "parts")


if __name__ == "__main__":
    main(*sys.argv[1:])
