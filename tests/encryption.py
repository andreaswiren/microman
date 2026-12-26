"""A real Debian VM on an encrypted disk, next to the same VM without.

    python tests/encryption.py ENGINE IMAGE MICROMAN

MICROMAN is built with "cargo build --profile driven --features driver".
"""
import glob, os, shutil, subprocess, sys, tempfile, threading, time
from vm import VM

MARK = "plain-to-see-" + "x" * 40
SPEED = """cd ~; sync; echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null
s() { local a=$(date +%s%N); eval "$2" >/dev/null 2>&1; echo $1 $(( ($(date +%s%N)-a)/1000000 )) ms; }
s write 'dd if=/dev/urandom of=big bs=1M count=512 conv=fsync'
echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null
s read 'dd if=big of=/dev/null bs=1M'
s small 'for i in $(seq 300); do dd if=/dev/zero of=f$i bs=4k count=1 conv=fsync; done'
echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null
s files 'tar cf /dev/null /usr/lib/python3 /usr/share/icons /usr/bin'"""


def check(name, ok, more=""):
    print("PASS" if ok else "FAIL", name, more, flush=True)
    if not ok:
        os._exit(1)


class Encrypted(VM):
    """The engine is started by Microman, which hands it the disk."""
    def __init__(self, root, base, app, disk, key):
        super().__init__(root, base=base, cpus=4, memory=3072, begin=False)
        i = next(i for i, a in enumerate(self.command) if a.startswith("if=none,id=d0"))
        self.command[i - 1:i + 3] = ["-blockdev", "{disk}", "-device", "virtio-blk-pci,drive=d0"]
        self.command = [app, "--test-disk", disk, *self.command]
        self.key = key
        self.start()

    def popen(self):
        p = subprocess.Popen(self.command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=open(self.tmp + "/engine.log", "w"), creationflags=0x08000000)
        p.stdin.write(self.key.encode() + b"\n"), p.stdin.close()
        return p

    def unplug(self):
        """Ends the engine at once, as a crash would."""
        self.q.write('{"execute":"quit"}\n'), self.q.flush()
        self.p.wait(20)


def found(path, mark):
    mark, rest = mark.encode(), b""
    with open(path, "rb") as f:
        while part := f.read(1 << 24):
            if mark in rest + part:
                return True
            rest = part[-100:]
    return False


def main(root, base, app):
    tool = glob.glob(root + "/runtime/*/bin/qemu-img.exe")[0]
    folder = tempfile.mkdtemp(prefix="microman-enc-")
    key, out = os.urandom(32).hex(), {}
    disk = folder + "/disk.qcow2"

    def convert(what, key=key):
        r = subprocess.run([app, "--test-disk", disk, what, tool], input=key + "\n", text=True, capture_output=True)
        return r.stderr.strip()

    def plain():
        vm = VM(root, base=base, cpus=4, memory=3072, begin=False)
        # As careful with forced writes as the encrypted one.
        vm.command = [a.replace("cache=unsafe", "cache=writeback") for a in vm.command]
        vm.start()
        with vm:
            out["plain"] = vm.sh(SPEED, 200)

    try:
        subprocess.run([tool, "create", "-q", "-f", "qcow2", "-F", "qcow2", "-b", os.path.abspath(base), disk], check=True)
        check("an existing disk is encrypted", convert("encrypt") == "" and open(disk, "rb").read(16) == b"Encrypted disk 1")
        vm = Encrypted(root, base, app, disk, key)
        try:
            vm.__enter__()
            check("Debian starts from it", "vda" in vm.sh("lsblk"))
            vm.sh(f"for i in $(seq 2000); do echo {MARK}; done > mark; sudo sync; sync")
            second = subprocess.run([app, "--test-disk", disk, "cmd", "/c", "exit"], input=key + "\n", text=True, capture_output=True)
            check("nobody else can open it meanwhile", second.returncode != 0, second.stderr.strip()[:90])
            sum1 = vm.sh("dd if=/dev/urandom of=data bs=1M count=200 status=none; sync; sha256sum data")
            out["encrypted"] = vm.sh(SPEED, 200)
            vm.unplug()
            check("nothing readable is in the file", not found(disk, MARK) and not found(disk, "python3"))
            vm.start(), vm.__enter__()
            check("after the plug was pulled, all is there", vm.sh("sha256sum data") == sum1 and vm.sh("sort -u mark") == MARK)
            before = used(disk)
            vm.sh("rm big data; sync; sudo fstrim /", 60)
            check("deleted files give their space back", used(disk) < before - 300 * 2**20, f"{before >> 20} -> {used(disk) >> 20} MiB")
            errors = vm.sh("sudo dmesg | grep -iE 'i/o error|ext4-fs error|btrfs.*error' | head")
            check("the VM saw no disk errors", errors == "", errors)
            vm.unplug()
        finally:
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(vm.p.pid)], capture_output=True)
            shutil.rmtree(vm.tmp, ignore_errors=True)
        check("another key does not open it", "another key" in convert("decrypt", os.urandom(32).hex()))
        check("it can be decrypted again", convert("decrypt") == "" and found(disk, MARK))
        r = subprocess.run([tool, "check", disk], capture_output=True, text=True)
        check("and is a sound disk", "No errors" in r.stdout, (r.stdout + r.stderr).strip()[:200])
        plain()
        for a, b in zip(out["plain"].splitlines(), out["encrypted"].splitlines()):
            print(f"     {a:18} encrypted: {b}")
    finally:
        shutil.rmtree(folder, ignore_errors=True)


def used(path):
    import ctypes
    high = ctypes.c_ulong()
    ctypes.windll.kernel32.GetCompressedFileSizeW.restype = ctypes.c_ulong
    return ctypes.windll.kernel32.GetCompressedFileSizeW(path, ctypes.byref(high)) + (high.value << 32)


if __name__ == "__main__":
    main(*sys.argv[1:3], os.path.abspath(sys.argv[3]))
