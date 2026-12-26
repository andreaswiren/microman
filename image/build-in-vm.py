"""Builds the system image inside a throwaway VM instead of Docker:

  python image/build-in-vm.py DATA_ROOT OUT.qcow2

DATA_ROOT is a data folder with QEMU and an earlier system image, which the
builder VM starts from and never changes.
"""
import glob, os, re, subprocess, sys, tarfile, time
here = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(here, "..", "tests"))
from vm import VM

root, out = sys.argv[1], os.path.abspath(sys.argv[2])
work = os.path.dirname(out)
img = glob.glob(root + "/runtime/*/bin/qemu-img.exe")[0]
src, disk = os.path.join(work, "src.tar"), os.path.join(work, "new.qcow2")


def clean(t):
    if "__pycache__" in t.name:
        return None
    t.uid = t.gid = 0
    t.uname = t.gname = "root"
    return t


with tarfile.open(src, "w") as t:
    t.add(here, "src/image", filter=clean)
os.truncate(src, (os.path.getsize(src) + 511) // 512 * 512)
subprocess.run([img, "create", "-q", "-f", "qcow2", "-o", "cluster_size=65536,lazy_refcounts=on", disk, "64G"], check=True)
start = time.time()
with open(os.path.join(work, "build.log"), "wb") as log, VM(root, disks=[(disk, "qcow2"), (src, "raw")], cpus=12, memory=12288, log=log) as vm:
    def step(cmd, timeout):
        text, rc = vm.sh(cmd, timeout, check=True)
        if rc:
            raise SystemExit(f"failed ({rc}): {cmd}\n{text[-3000:]}")
        return text
    step("sudo apt-get update && sudo apt-get install -y --no-install-recommends mmdebstrap debian-archive-keyring zstd parted grub-pc-bin", 300)
    step("sudo tar -C / -xf /dev/vdc; sudo mkdir -p /work /out; test -f /src/image/build-image.sh", 60)
    text = step("sudo unshare -m env DISK=/dev/vdb bash /src/image/build-image.sh 2>&1", 2400)
    print("\n".join(l for l in text.splitlines() if re.match(r"==|\S+/\S+ [0-9a-f]{40}$|/dev/", l)))
    manifest = step("cat /out/packages.manifest.txt", 60)
    step("sync", 60)
    vm.qmp("quit")
    vm.p.wait(60)
with open(os.path.join(work, "packages.manifest.txt"), "w", newline="\n") as f:
    f.write(manifest + "\n")
subprocess.run([img, "check", "-q", disk], check=True)
subprocess.run([img, "convert", "-O", "qcow2", "-c", "-o", "compression_type=zstd,cluster_size=65536", "-W", "-m", "16", disk, out], check=True)
os.remove(disk)
os.remove(src)
print(f"{out}: {os.path.getsize(out) >> 20} MB in {(time.time() - start) / 60:.0f} min")
