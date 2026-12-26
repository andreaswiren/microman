"""Boot existing test VMs through the real launcher, over and over.

  python launchstress.py EXE DATA_ROOT SECONDS fresh|keep VM...

'fresh' gives the VM an empty disk before every boot: ONLY for throwaway VMs.
"""
import glob, json, os, re, subprocess, sys, threading, time
exe, root, secs, mode, vms = sys.argv[1], sys.argv[2], float(sys.argv[3]), sys.argv[4], sys.argv[5:]
img = glob.glob(root + "/runtime/*/bin/qemu-img.exe")[0]
bad = re.compile(rb"BUG: |Oops|panic|general protection|double fault|segfault|Bad page|corrupt", re.I)
env = dict(os.environ, COMPACT_QUIET="1"); stop = time.time() + secs
def ctl(*a, t=25): return subprocess.run([exe, "--root", root, *a], capture_output=True, timeout=t, env=env).stdout
def lane(vm, out):
    d = f"{root}/vms/{vm}"; log = d + "/logs/serial.log"
    while time.time() < stop - 12:
        if mode == "fresh":
            v = json.load(open(d + "/vm.json", encoding="utf-8")); os.remove(d + "/disk.qcow2")
            subprocess.run([img, "create", "-q", "-f", "qcow2", "-F", "qcow2", "-o", "lazy_refcounts=on", "-b", f"../../images/base-{v['base']}.qcow2", d + "/disk.qcow2", "64G"], check=True)
        if os.path.exists(log): os.remove(log)
        p = subprocess.Popen([exe, "--root", root, "--run-headless", vm], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        end, res = time.time() + 25, "timeout"
        while time.time() < end:
            time.sleep(.3); t = open(log, "rb").read() if os.path.exists(log) else b""
            if bad.search(t): time.sleep(.5); res = "FAULT"; break
            if b'"ready":true' in ctl("--status", vm):
                time.sleep(2); k = ctl("--root-exec", vm, "journalctl -b -k --no-pager | grep -E 'BUG: |Oops|RIP:|general prot|segfault'")
                res = "FAULT" if k.strip() else "ok"; t = k; break
        out.append((res, [l.decode("latin1").strip()[-120:] for l in t.splitlines() if bad.search(l) or b"RIP: 0010" in l][:3] if res != "ok" else ""))
        if res == "ok": ctl("--shutdown", vm)
        else: ctl("--qmp", vm, "quit")
        try: p.wait(20)
        except subprocess.TimeoutExpired: p.kill(); p.wait()
res = {v: [] for v in vms}; ts = [threading.Thread(target=lane, args=(v, res[v])) for v in vms]
[t.start() for t in ts]; [t.join() for t in ts]
for v, r in res.items():
    print(v, {k: sum(x == k for x, _ in r) for k in ("ok", "FAULT", "timeout")}, [l for s, l in r if s != "ok"])
