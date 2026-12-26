"""One VM with 12 processors, 12 GB and two network adapters, and where the
numbers for the performance graphs come from: python hardware.py DATA_ROOT

Nothing is written to the image (snapshot=on).
"""
import ctypes, glob, json, os, shutil, socket, subprocess, sys, tempfile, time
from ctypes import wintypes
root = sys.argv[1]
qemu = glob.glob(root + "/runtime/*/bin/qemu-system-x86_64.exe")[0]
base = glob.glob(root + "/images/base-*.qcow2")[0]
def port():
    with socket.socket() as s: s.bind(("127.0.0.1", 0)); return s.getsockname()[1]
ser, qmp = port(), port()
nic = lambda i: ["-netdev", f"hubport,id=n{i},hubid={i}", "-device", f"virtio-net-pci,netdev=n{i},romfile=,mac=52:54:00:4d:4d:0{i}"]
a = [qemu, "-nodefaults", "-no-user-config", "-display", "none", "-machine", "q35,accel=whpx,vmport=off", "-cpu", "host", "-smp", "12", "-m", "12288",
     "-vga", "none", "-device", "virtio-gpu-pci", "-object", "iothread,id=io0", "-drive", f"if=none,id=d0,file={base},format=qcow2,snapshot=on",
     "-device", "virtio-blk-pci,drive=d0,iothread=io0", *nic(1), *nic(2),
     "-serial", f"tcp:127.0.0.1:{ser},server=on,wait=on", "-qmp", f"tcp:127.0.0.1:{qmp},server=on,wait=off"]
# QEMU leaves its temporary disk behind on Windows, so it gets its own folder.
tmp = tempfile.mkdtemp(prefix="microman-vm-")
p = subprocess.Popen(a, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, creationflags=0x08000000, env={**os.environ, "TEMP": tmp, "TMP": tmp})
def cpu_seconds():
    t = [wintypes.FILETIME() for _ in range(4)]
    assert ctypes.windll.kernel32.GetProcessTimes(ctypes.c_void_p(int(p._handle)), *map(ctypes.byref, t))
    return sum((x.dwHighDateTime << 32 | x.dwLowDateTime) / 1e7 for x in t[2:])
bad = False
def check(what, ok, value=""):
    global bad; bad |= not ok; print("PASS" if ok else "FAIL", what, value)
try:
    time.sleep(1); s = socket.create_connection(("127.0.0.1", ser), 10); s.settimeout(.5); buf = b""
    def until(mark, t=40):
        global buf; end = time.time() + t
        while mark not in buf:
            if time.time() > end: raise SystemExit(f"no {mark}: {buf[-600:]}")
            try: buf += s.recv(65536)
            except socket.timeout: pass
        out, _, buf = buf.partition(mark); return out.decode("latin1")
    until(b":~$ "); n = 0
    def sh(c):
        global n; n += 1
        s.sendall(f"echo S''T{n}; {c}; echo E''N{n}\n".encode()); until(f"ST{n}\r\n".encode()); return until(f"EN{n}\r\n".encode()).strip()
    q = socket.create_connection(("127.0.0.1", qmp), 5); f = q.makefile("rw"); f.readline()
    def ask(c, **k):
        f.write(json.dumps({"execute": c, "arguments": k} if k else {"execute": c}) + "\n"); f.flush()
        while True:
            r = json.loads(f.readline())
            if "return" in r or "error" in r: return r.get("return", r)
    ask("qmp_capabilities")
    check("12 processors", sh("nproc") == "12"); mem = int(sh("awk '/MemTotal/{print $2}' /proc/meminfo")) >> 10
    check("12 GB memory", 11000 < mem < 12289, f"{mem} MiB")
    links = sh("cat /sys/class/net/*/address; ls /sys/class/net").split(); check("two network adapters", sum(x.startswith("52:54:00:4d:4d") for x in links) == 2, links)
    rd = lambda: next(d["stats"] for d in ask("query-blockstats") if d.get("qdev") or d.get("device"))
    b0, c0, t0 = rd(), cpu_seconds(), time.time()
    sh("dd if=/dev/urandom of=$HOME/x bs=1M count=200 conv=fsync 2>/dev/null; timeout 3 sh -c 'while :; do :; done'")
    b1, c1, t1 = rd(), cpu_seconds(), time.time()
    check("processor use, from Windows", c1 - c0 > 2, f"{(c1 - c0) / (t1 - t0) * 100 / 12:.0f} % of 12")
    check("disk activity, from the engine", (b1["wr_bytes"] - b0["wr_bytes"]) >> 20 >= 200, f"{(b1['wr_bytes'] - b0['wr_bytes']) >> 20} MiB written")
    free = sh("awk '/MemAvailable/{print $2}' /proc/meminfo; df -B1 --output=used,size / | tail -1").split(); check("memory and disk in use, from inside the VM", len(free) == 3, free)
    # Traffic per adapter comes from Microman's own network code, not the engine.
finally:
    p.kill(); p.wait(); shutil.rmtree(tmp)
sys.exit(bad)
