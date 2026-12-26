"""Builds the launcher inside a throwaway VM instead of Docker:
python launcher/build-in-vm.py DATA_ROOT OUT_FOLDER [VERSION]"""
import io, os, re, sys, tarfile
here = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(here, "..", "tests"))
from vm import VM
root, out = sys.argv[1], os.path.abspath(sys.argv[2])
version = sys.argv[3] if len(sys.argv) > 3 else "dev"
want = re.search(r"^go (\S+)", open(here + "/go.mod").read(), re.M).group(1)
src, res = os.path.join(out, "launcher-src.tar"), os.path.join(out, "launcher-out.tar")
with tarfile.open(src, "w") as t:
    t.add(here, "src", filter=lambda t: None if "__pycache__" in t.name else t)
os.truncate(src, (os.path.getsize(src) + 511) // 512 * 512)
with open(res, "wb") as f:
    f.truncate(256 << 20)
with VM(root, disks=[(src, "raw"), (res, "raw")], cpus=10) as vm:
    for cmd in ("sudo apt-get update && sudo apt-get install -y --no-install-recommends golang-go",
                "sudo tar -C / --no-same-owner -xf /dev/vdb; sudo mkdir -p /out /go; sudo chmod -R a+rwX /src /out /go",
                f"GOTOOLCHAIN=go{want} GOPATH=/go VERSION={version} sh /src/build.sh",
                "cd /out && sudo tar -cf /dev/vdc * && sync"):
        text, rc = vm.sh(cmd + " 2>&1", 900, check=True)
        if rc:
            raise SystemExit(f"failed: {cmd}\n{text[-3000:]}")
    vm.qmp("quit"); vm.p.wait(60)
with tarfile.open(res) as t:
    t.extractall(out, filter="data")
    print({m.name: m.size >> 10 for m in t})
os.remove(src); os.remove(res)
