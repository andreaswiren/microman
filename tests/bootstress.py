"""Boot throwaway copies of the system image many times and count kernel faults.

  python bootstress.py DATA_ROOT SECONDS name[=qemu options] ...

Nothing is written to the image (snapshot=on). Options: cpu, machine, smp, mem,
io, full, overlay, net, sockets, settle, cores, written as name=key:value;key:value.
"""
import glob, os, re, subprocess, sys, tempfile, threading, time
root, secs = sys.argv[1], float(sys.argv[2])
qemu = glob.glob(root + "/runtime/*/bin/qemu-system-x86_64.exe")[0]
base = glob.glob(root + "/images/base-*.qcow2")[0]
bad = re.compile(rb"BUG: |Oops|panic|general protection|double fault|segfault|traps:|Bad page|corrupt", re.I)
stop = time.time() + secs
def one(name, o, tmp, n):
    log = os.path.join(tmp, f"{name}-{n}.log")
    io = o.get("io", "thread")
    drive = f"if=none,id=d0,file={base},format=qcow2,snapshot=on"
    if o.get("overlay"):  # a real disk file with the launcher's options
        d = os.path.join(tmp, f"{name}.qcow2")
        if os.path.exists(d): os.remove(d)
        subprocess.run([qemu.replace("system-x86_64", "img").replace("qemu-img.exe", "qemu-img.exe"), "create", "-q", "-f", "qcow2", "-F", "qcow2", "-o", "lazy_refcounts=on", "-b", base, d], check=True)
        drive = f"if=none,id=d0,file={d},format=qcow2,cache=writeback,aio=threads,discard=unmap,detect-zeroes=unmap,werror=stop"
    a = [qemu, "-nodefaults", "-no-user-config", "-no-reboot", "-display", "none", "-machine", o.get("machine", "q35,accel=whpx,vmport=off"),
         "-cpu", o.get("cpu", "host"), "-smp", o.get("smp", "4"), "-m", o.get("mem", "2048"), "-vga", "none", "-device", "virtio-gpu-pci",
         "-drive", drive, "-serial", "file:" + log]
    if not o.get("norng"): a += ["-device", "virtio-rng-pci"]
    if o.get("nogpu"): i = a.index("virtio-gpu-pci"); del a[i - 1:i + 1]
    if o.get("prealloc"): a.append("-mem-prealloc")
    a += ["-object", "iothread,id=io0", "-device", "virtio-blk-pci,drive=d0,iothread=io0"] if io == "thread" else ["-device", "virtio-blk-pci,drive=d0"]
    if o.get("full"):  # every device the launcher adds
        share = os.path.join(tmp, "share"); os.makedirs(share, exist_ok=True)
        a += ["-boot", "strict=on", "-device", "virtio-keyboard-pci", "-device", "virtio-tablet-pci", "-device", "virtio-serial-pci",
              "-chardev", "null,id=c1", "-device", "virtserialport,chardev=c1,name=dev.compactlxqt.bridge",
              "-chardev", "null,id=c2", "-device", "virtserialport,chardev=c2,name=dev.compactlxqt.control",
              "-virtfs", f"local,id=s0,path={share},mount_tag=clxqtshare,security_model=none",
              "-global", "ICH9-LPC.disable_s3=1", "-global", "ICH9-LPC.disable_s4=1"]
    if o.get("net"):  # the launcher's network card, with nobody at the other end
        a += ["-netdev", f"stream,id=n0,server=on,addr.type=unix,addr.path={tmp}/{name}-{n}.sock".replace("\\", "/"), "-device", "virtio-net-pci,netdev=n0,romfile=,mac=52:54:00:4d:4d:02"]
    if o.get("sockets"):  # serial through a socket with a log, as the launcher does
        i = a.index("-serial"); a[i:i + 2] = ["-chardev", f"socket,id=ser,path={tmp}/{name}-{n}-s.sock,server=on,wait=off,logfile={log}".replace("\\", "/"), "-serial", "chardev:ser"]
    p = subprocess.Popen(a, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=0x08000000, cwd=os.path.dirname(qemu))
    if o.get("cores"):  # hex mask of the host's logical processors
        import ctypes; k = ctypes.windll.kernel32
        assert k.SetProcessAffinityMask(ctypes.c_void_p(int(p._handle)), ctypes.c_size_t(int(o["cores"], 16)))
    end, state, settled = time.time() + 25, "timeout", 0
    try:
        while time.time() < end:
            time.sleep(.3)
            t = open(log, "rb").read() if os.path.exists(log) else b""
            m = bad.search(t)
            if m: time.sleep(.5); state = "FAULT"; break
            if b"FAILED" in t.replace(b"Failed to mount", b"") and b"Shared" not in t: state = "FAULT"; break
            if b"login:" in t or b"automatic login" in t or b"\x1b[!p" in t:
                # swap and most drivers start just after this
                settled = settled or time.time() + float(o.get("settle", "4"))
                if time.time() > settled: state = "ok"; break
            if p.poll() is not None: state = "exit"; break
    finally: p.kill(); p.wait()
    return state, log
def lane(spec, tmp, out):
    name, _, rest = spec.partition("=")
    o = dict(x.split(":", 1) for x in rest.split(";") if x)
    n = 0
    while time.time() < stop - 8:
        s, log = one(name, o, tmp, n); n += 1; out.append((s, log))
tmp = tempfile.mkdtemp(prefix="bootstress-")
res = {s: [] for s in sys.argv[3:]}
ts = [threading.Thread(target=lane, args=(s, tmp, res[s])) for s in res]
[t.start() for t in ts]; [t.join() for t in ts]
for s, r in res.items():
    c = {k: sum(x == k for x, _ in r) for k in ("ok", "FAULT", "timeout", "exit")}
    print(f"{s[:60]:62}", c)
    for st, log in r:
        if st != "ok":
            t = open(log, "rb").read() if os.path.exists(log) else b""
            l = [x.decode("latin1").strip()[:130] for x in t.splitlines() if bad.search(x) or b"RIP:" in x or b"FAILED" in x][:3]
            print("    ", st, os.path.basename(log), l)
