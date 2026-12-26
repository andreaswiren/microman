"""Masters and clones with real VMs: python clones.py EXE DATA_ROOT

Makes a VM, freezes its disk as a master, starts two clones at once, freezes one
clone again (a chain three deep), and checks that nothing leaks between them.
Its VMs and layers are removed afterwards.
"""
import glob, hashlib, json, os, shutil, stat, subprocess, sys, time

exe, root = sys.argv[1], sys.argv[2]
img = glob.glob(root + "/runtime/*/bin/qemu-img.exe")[0]
env = dict(os.environ, COMPACT_QUIET="1")
layers = root + "/layers-test"
made, running = [], {}

def run(*a, t=30):
    r = subprocess.run(a, capture_output=True, text=True, timeout=t, env=env)
    if r.returncode:
        raise SystemExit(f"{a[1:]}: {r.stdout}{r.stderr}")
    return r.stdout.strip()
def ctl(*a): return run(exe, "--root", root, *a)
def disk(vm): return f"{root}/vms/{vm}/disk.qcow2"
def new(name):
    vm = ctl("--create", name); made.append(vm); return vm
def start(vm):
    t = time.time()
    running[vm] = subprocess.Popen([exe, "--root", root, "--run-headless", vm], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    while time.time() - t < 40:
        time.sleep(.5)
        r = subprocess.run([exe, "--root", root, "--status", vm], capture_output=True, text=True, env=env)
        if '"ready":true' in r.stdout: return round(time.time() - t, 1)
    raise SystemExit(vm + " did not start")
def stop(vm):
    ctl("--shutdown", vm); running.pop(vm).wait(40)
def sh(vm, cmd): return ctl("--root-exec", vm, cmd)
def overlay(back, path):
    rel = os.path.relpath(back, os.path.dirname(path)).replace("\\", "/")
    run(img, "create", "-q", "-f", "qcow2", "-F", "qcow2", "-o", "lazy_refcounts=on", "-b", rel, path)
def freeze(vm, name):
    os.makedirs(layers, exist_ok=True)
    layer = f"{layers}/{name}.qcow2"
    t = time.time()
    # The base was named relative to the VM's folder; the layer is one level up.
    back = json.loads(run(img, "info", "--output=json", disk(vm)))["backing-filename"]
    os.rename(disk(vm), layer)
    target = os.path.normpath(f"{root}/vms/{vm}/{back}")
    run(img, "rebase", "-u", "-f", "qcow2", "-F", "qcow2", "-b", os.path.relpath(target, layers).replace("\\", "/"), layer)
    os.chmod(layer, stat.S_IREAD)
    overlay(layer, disk(vm))
    return layer, round(time.time() - t, 2)
def sha(p):
    with open(p, "rb") as f: return hashlib.file_digest(f, "sha256").hexdigest()
def check(what, ok):
    print("PASS" if ok else "FAIL", what); global bad; bad = bad or not ok
bad = False
try:
    m = new("Clonetest master"); print("start", start(m))
    sh(m, "echo master > /etc/clonetest; sync")
    ident = "cat /etc/machine-id /etc/ssh/ssh_host_*_key.pub 2>/dev/null; hostname"
    who = sh(m, ident); stop(m)
    layer, t = freeze(m, "m1"); before = sha(layer); print("freeze took", t, "s, layer", os.path.getsize(layer) >> 20, "MiB")
    a, b = new("Clonetest A"), new("Clonetest B")
    t = time.time()
    for c in (a, b): os.remove(disk(c)); overlay(layer, disk(c))
    print("two clones took", round(time.time() - t, 2), "s,", os.path.getsize(disk(a)) >> 10, "KiB each")
    print("start", start(a), start(b))
    check("clones have the master's data", sh(a, "cat /etc/clonetest") == sh(b, "cat /etc/clonetest") == "master")
    print("NOTE clones share the master's identity:", sh(a, ident) == who == sh(b, ident), "|", who.replace("\n", " ")[:90])
    sh(a, "echo A > /etc/clonetest; echo A > /etc/only-a; sync"); sh(b, "echo B > /etc/clonetest; sync")
    check("changes stay in each clone", (sh(a, "cat /etc/clonetest"), sh(b, "cat /etc/clonetest; ls /etc/only-a 2>/dev/null || true")) == ("A", "B"))
    stop(a); stop(b)
    second, _ = freeze(a, "a1")
    print("start", start(a), start(m))
    check("a clone frozen again starts, three layers deep", sh(a, "cat /etc/clonetest") == "A")
    check("the master VM works on, without clone data", sh(m, "cat /etc/clonetest; ls /etc/only-a 2>/dev/null || true") == "master")
    sh(a, "echo later > /etc/clonetest; sync"); stop(a); stop(m)
    os.remove(disk(a)); overlay(second, disk(a)); start(a)
    check("going back to a snapshot", sh(a, "cat /etc/clonetest") == "A"); stop(a)
    check("the master layer never changed", sha(layer) == before)
    for vm in (m, a, b): check("disk check " + vm, "No errors" in run(img, "check", disk(vm)))
    print("clone sizes MiB", [os.path.getsize(disk(v)) >> 20 for v in (m, a, b)])
except BaseException:
    for vm in running:
        for f in glob.glob(f"{root}/vms/{vm}/logs/*"):
            print("==", f); print(open(f, "rb").read()[-3000:].decode("latin1"))
    raise
finally:
    for vm, p in list(running.items()):
        subprocess.run([exe, "--root", root, "--qmp", vm, "quit"], capture_output=True, env=env)
        try: p.wait(15)
        except subprocess.TimeoutExpired: p.kill()
    for vm in made: shutil.rmtree(f"{root}/vms/{vm}", ignore_errors=True)
    for f in glob.glob(layers + "/*"): os.chmod(f, stat.S_IWRITE); os.remove(f)
    if os.path.isdir(layers): os.rmdir(layers)
sys.exit(bad)
