"""Makes a system as Microman does on the user's PC, but without Microman:

  python image/build.py alpine|debian ENGINE_FOLDER ALPINE.iso OUT.qcow2 [SERVER]

ENGINE_FOLDER has bin/. The ISO file is Alpine's own "virt" one.
"""
import io, os, shutil, subprocess, sys, tarfile, time
here = os.path.dirname(os.path.abspath(__file__))
SERVER = {"alpine": "https://dl-cdn.alpinelinux.org/alpine", "debian": "https://deb.debian.org/debian"}
TOOLS = {"alpine": "grub grub-bios", "debian": "debootstrap debian-archive-keyring wget"}
GB = {"alpine": 16, "debian": 64}


def text(path):
    data = open(path, "rb").read()
    try:
        data.decode()
    except UnicodeDecodeError:
        return data
    return data.replace(b"\r\n", b"\n")


def overlay(to):
    """What Alpine's installation system gets on top (app/build.rs does the same)."""
    with tarfile.open(to, "w:gz") as t:
        def add(name, data=b"", mode=0o644, link=None):
            i = tarfile.TarInfo(name)
            i.mode, i.size = mode, len(data)
            if link:
                i.type, i.linkname = tarfile.SYMTYPE, link
            t.addfile(i, io.BytesIO(data))
        add("etc/.default_boot_services")
        add("etc/runlevels/default/local", link="/etc/init.d/local")
        for top, under in (("live", ""), ("alpine", "usr/share/microman/alpine/"), ("debian", "usr/share/microman/debian/"), ("wayland", "usr/share/microman/wayland/"), ("cosmic", "usr/share/microman/cosmic/"), ("ubuntu", "usr/share/microman/ubuntu/"), ("files", "usr/share/microman/files/")):
            for folder, _, files in sorted(os.walk(f"{here}/{top}")):
                for f in sorted(files):
                    path = os.path.join(folder, f)
                    if "__pycache__" not in path:
                        name = under + os.path.relpath(path, f"{here}/{top}").replace("\\", "/")
                        add(name, text(path), 0o755)


def main(what, engine, iso, out, server=None):
    work = out + ".work"
    shutil.rmtree(work, ignore_errors=True), os.makedirs(work + "/job")
    overlay(work + "/job/microman.apkovl.tar.gz")
    with open(work + "/job/job", "w", newline="\n") as f:
        f.write(f"WHAT={what}\nTOOLS='{TOOLS[what]}'\nSERVER='{SERVER['alpine']}'\nMIRROR='{server or SERVER['debian']}'\nADDRESS=10.77.77.2/24\nGATEWAY=10.77.77.1\nADDRESS6=fd77:77:77::2/64\nGATEWAY6=fd77:77:77::1\n")
    exe, disks = os.path.abspath(engine) + "/bin/qemu-{}.exe", []
    for name, gb in (("new", GB[what]), ("space", 24)):
        subprocess.run([exe.format("img"), "create", "-q", "-f", "qcow2", f"{work}/{name}.qcow2", f"{gb}G"], check=True)
        disks += ["-drive", f"if=none,id={name},file={work}/{name}.qcow2,format=qcow2,cache=unsafe,discard=unmap,detect-zeroes=unmap", "-device", f"virtio-blk-pci,drive={name}"]
    start = time.time()
    job = os.path.abspath(work + "/job").replace("\\", "/")
    p = subprocess.run([os.path.abspath(exe.format("system-x86_64")), "-nodefaults", "-display", "none", "-machine", "q35,accel=whpx,vmport=off", "-cpu", "host", "-smp", "8", "-m", "4096", *disks,
                        "-blockdev", '{"driver":"raw","node-name":"job","read-only":true,"file":{"driver":"vvfat","dir":"%s","read-only":true}}' % job, "-device", "virtio-blk-pci,drive=job",
                        "-drive", f"if=none,id=cd,media=cdrom,file={iso},format=raw,readonly=on", "-device", "ide-cd,drive=cd,bootindex=0", "-no-reboot",
                        "-netdev", "user,id=n,net=10.77.77.0/24,host=10.77.77.1,dns=10.77.77.3,ipv6-net=fd77:77:77::/64,ipv6-host=fd77:77:77::1", "-device", "virtio-net-pci,netdev=n,romfile=", "-serial", f"file:{work}/console.log"],
                       timeout=int(os.environ.get("MOST", 1500)), creationflags=0x08000000)
    text = open(work + "/console.log", encoding="utf8", errors="replace").read()
    good = "== done" in text
    print("\n".join(l for l in text.splitlines() if l.startswith("== ")) if good else text[-4000:])
    if not good:
        raise SystemExit("failed")
    built = time.time()
    subprocess.run([exe.format("img"), "convert", "-O", "qcow2", "-c", "-o", "compression_type=zstd,cluster_size=65536", "-W", "-m", "8", work + "/new.qcow2", out], check=True)
    shutil.rmtree(work)
    print(f"{out}: {os.path.getsize(out) / 1e6:.1f} MB, made in {built - start:.0f} s, compressed in {time.time() - built:.0f} s")


if __name__ == "__main__":
    main(*sys.argv[1:])
