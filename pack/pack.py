"""Puts Microman and its VM engine into one exe:

    python pack/pack.py MICROMAN.exe ENGINE_FOLDER OUT.exe

ENGINE_FOLDER has bin/. The exe is an ordinary program with a zip file at its
end; Windows ignores the zip, and Microman unpacks it the first time it starts
(app/src/store.rs). The systems for VMs are not in it: Microman makes those on
the user's PC.
"""
import hashlib, json, os, shutil, sys, zipfile


def main(exe, engine, out):
    names = sorted(os.path.relpath(os.path.join(d, n), engine).replace("\\", "/") for d, _, files in os.walk(engine) for n in files)
    assert "bin/qemu-system-x86_64.exe" in names, "no engine there"
    assert not any(n.endswith(".qcow2") for n in names), "a system does not belong in it"
    files = {n: hashlib.sha256(open(f"{engine}/{n}", "rb").read()).hexdigest() for n in names}
    system = {"engine": hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()[:12], "files": files}
    part = out + ".part"
    shutil.copyfile(exe, part)
    with zipfile.ZipFile(part, "a", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        z.writestr("system.json", json.dumps(system, indent=1))
        for n in names:
            z.write(f"{engine}/{n}", "engine/" + n)
    os.replace(part, out)
    print(f"{out}: {os.path.getsize(out) / 1e6:.0f} MB, engine {system['engine']}")


if __name__ == "__main__":
    main(*sys.argv[1:])
