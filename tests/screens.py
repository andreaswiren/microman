"""Live screens inside Microman: starts VMs, opens Microman, and drives it.

    python tests/screens.py DATA_ROOT IMAGE MICROMAN SHOTS [gpu|plain]

DATA_ROOT needs a runtime with the files from glfix/fetch.py. MICROMAN is built
with "cargo build --profile driven --features driver". Without the last word
both parts run at once. Nothing takes over the user's keyboard or mouse.
"""
import json, os, subprocess, sys, tempfile, threading, time
from PIL import Image
from vm import VM

NAMES = ["PAW contoso", "Development"]
GPU = "virtio-vga-gl,blob=on,venus=on,hostmem=2G"


def full_size(pid, wide, high):
    """Windows makes a window no larger than the screen. The tests need the same size on every PC."""
    import ctypes
    from ctypes import wintypes as w
    u = ctypes.WinDLL("user32", use_last_error=True)
    u.SetThreadDpiAwarenessContext.restype, u.SetThreadDpiAwarenessContext.argtypes = ctypes.c_void_p, [ctypes.c_void_p]
    before = u.SetThreadDpiAwarenessContext(-4)
    seen, kind = [], ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)

    def look(window, _):
        owner, box = w.DWORD(), w.RECT()
        u.GetWindowThreadProcessId(w.HWND(window), ctypes.byref(owner))
        if owner.value == pid and u.IsWindowVisible(w.HWND(window)):
            u.GetClientRect(w.HWND(window), ctypes.byref(box))
            seen.append((box.right, box.bottom, window))
        return True

    u.EnumWindows(kind(look), 0)
    if seen and (big := max(seen))[1] < high:
        frame = w.RECT()
        u.GetWindowRect(w.HWND(big[2]), ctypes.byref(frame))
        more = frame.right - frame.left - big[0], frame.bottom - frame.top - big[1]
        # Not moved, not in front, and without asking the window for its limits.
        u.SetWindowPos(w.HWND(big[2]), None, 0, 0, wide + more[0], high + more[1], 0x0002 | 0x0004 | 0x0010 | 0x0400)
        time.sleep(0.5)
    u.SetThreadDpiAwarenessContext(before)


class App:
    def __init__(self, exe, vms, shots, size="1500x900", settings=None, args=(), data=None, **more):
        self.data, self.shots = data or tempfile.mkdtemp(), os.path.abspath(shots)
        with open(self.data + "/settings.json", "w") as f:
            json.dump({"set_up": True, "vm_folder": self.data + "/VMs", **(settings or {})}, f)
        env = {**os.environ, "MICROMAN_DATA": self.data, "MICROMAN_TEST_CHIP": "1", "MICROMAN_TEST_CODE": "4821", "MICROMAN_TEST_RECOVERY": self.data + "/recovery.txt", "GPUI_KIT_DRIVER": "stdin", "GPUI_KIT_DRIVER_SIZE": size,
               **more}
        self.p = subprocess.Popen([exe, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(self.shots + "/microman.log", "w"), text=True, env=env, encoding="utf-8")
        time.sleep(3)
        full_size(self.p.pid, *map(int, size.split("x")))

    def do(self, *commands, tries=12):
        for i, c in enumerate(commands):
            limit = threading.Timer(20, self.p.kill)
            limit.start()
            self.p.stdin.write(c + "\n")
            self.p.stdin.flush()
            while not (line := self.p.stdout.readline()).startswith("{"):
                if not line:
                    raise SystemExit(f"Microman stopped at: {c}")
            limit.cancel()
            r = json.loads(line)
            if any(w in r.get("error", "") for w in ("is not visible", "is outside the window")) and tries:
                # Below the edge of a small window, or above it.
                self.do(f"scroll 850 450 0 {5000 if tries == 6 else -250}", "wait 200")
                return self.do(*commands[i:], tries=tries - 1)
            if not r.get("ok"):
                print("   driver:", c, line.strip()[:300])
        return r

    def shot(self, name):
        self.do(f"screenshot {self.shots}/{name}.png".replace("\\", "/"))


POINTER = """python3 -c "
import ctypes as C
X=C.CDLL('libX11.so.6'); X.XOpenDisplay.restype=C.c_void_p; X.XDefaultRootWindow.restype=C.c_ulong
d=C.c_void_p(X.XOpenDisplay(b':0')); v=[C.c_int() for _ in range(8)]
X.XQueryPointer(d,C.c_ulong(X.XDefaultRootWindow(d)),*[C.byref(C.c_ulong()) if i<2 else C.byref(v[i]) for i in range(7)]); print(v[2].value,v[3].value,v[6].value)" """
SIZE = "DISPLAY=:0 xrandr | grep -oE 'current [0-9]+ x [0-9]+'"


def ready(vm):
    vm.sh("for i in $(seq 60); do pgrep lxqt-panel >/dev/null && break; sleep .5; done; sleep 3")


def check(name, ok, detail=""):
    print("PASS" if ok else "FAIL", name, detail, flush=True)
    return ok


ANIMATION = """cat > /tmp/a.html <<'X'
<body style='margin:0'><canvas id=c width=2600 height=1600></canvas><script>let n=0,x=c.getContext('2d');(function f(){n++;x.fillStyle='hsl('+n%360+',80%,60%)';x.fillRect(0,0,2600,1600);x.fillStyle='#000';x.font='90px sans-serif';x.fillText(n,(n*7)%500,300);requestAnimationFrame(f)})()</script>
X
(DISPLAY=:0 chromium --no-first-run --start-fullscreen file:///tmp/a.html >/tmp/chr.log 2>&1 &); sleep 7"""


def rates(app, seconds=6):
    log = app.shots + "/microman.log"
    start = os.path.getsize(log)
    time.sleep(seconds)
    with open(log) as f:
        f.seek(start)
        return f.read().strip().splitlines()


def inside(box, image):
    """The PC's window manager may have made the window smaller."""
    return box[0], box[1], min(box[2], image.width - 20), min(box[3], image.height - 70)


def lit(app, name, box=None):
    """Takes a screenshot; how many percent of it (or of a part) is not black."""
    app.shot(name)
    with Image.open(f"{app.shots}/{name}.png") as i:
        small = i.convert("L").crop(inside(box or (0, 40, i.width, i.height), i)).resize((60, 60))
    return sum(v > 8 for v in small.tobytes()) * 100 // 3600


def one_colour(app, name, box):
    app.shot(name)
    with Image.open(f"{app.shots}/{name}.png") as i:
        colours = i.convert("RGB").crop(inside(box, i)).getcolors(1 << 20)
    # The rest is "Development is locked" and its buttons.
    return max(n for n, _ in colours) > .93 * sum(n for n, _ in colours)


def newest(vm):
    """Brings the VM up to date with the files in image/, which may be newer."""
    top = os.path.join(os.path.dirname(__file__), "..", "image", "files")
    for f in ("/usr/local/bin/compact-agent", "/usr/local/bin/lxqt-config-monitor"):
        with open(top + f, "rb") as file:
            vm.put(f, file.read(), "755")
    vm.sh("sudo pkill -x lxqt-session; sleep 1; sudo systemctl restart getty@tty1; sleep 3")
    ready(vm)


def listen(vm):
    """Writes what the VM's mouse sends (type, code, value) to /tmp/events."""
    vm.put("/tmp/listen.py", b"""import re, struct
text = open("/proc/bus/input/devices").read()
part = next(p for p in text.split("\\n\\n") if "Virtio Tablet" in p)
f = open("/dev/input/" + re.search(r"event\\d+", part)[0], "rb")
while True:
    print(*struct.unpack("llHHi", f.read(24))[2:], flush=True)
""")
    vm.sh("(sudo timeout 15 python3 /tmp/listen.py >/tmp/events 2>&1 &); sleep 1")


def engine(vm):
    """What the engine complained about, without what it says at every start."""
    with open(vm.tmp + "/engine.log") as f:
        return [l.strip() for l in f if not any(w in l for w in ("waiting for connection", "interrupt vector 0", "create eventfd", "ctrl 0x103"))]


def size_of(vm):
    return tuple(int(n) for n in vm.sh(SIZE).split() if n.isdigit())


def main(root, image, exe, shots):
    vms = {}

    def boot(name):
        vms[name] = VM(root, image, cpus=4, memory=4096, display="dbus,p2p=on,gl=on", gpu=GPU + ",xres=1280,yres=800")
        vms[name].__enter__()
        ready(vms[name]), newest(vms[name])

    starts = [threading.Thread(target=boot, args=(n,)) for n in NAMES]
    [s.start() for s in starts]
    [s.join() for s in starts]
    try:
        a, b = (vms[n] for n in NAMES)
        app = App(exe, [(n, vms[n]) for n in NAMES], shots)
        time.sleep(1)
        check("the overview shows the VMs", lit(app, "overview") > 50)
        app.do("click 70 129", "wait 600", 'click label:"Hide Omarchy"', "wait 2500")
        sizes = [size_of(v) for v in (a, b)]
        check("each VM takes the size of its tile", all(w == 640 and h < 1000 for w, h in sizes), sizes)
        app.do("move 400 300", "click 400 300", "wait 300", "move 300 400", "wait 300")
        first, other = a.sh(POINTER), b.sh(POINTER)
        app.do("move 420 420", "wait 300")
        second = a.sh(POINTER)
        check("the mouse moves in the chosen VM only", first != second and b.sh(POINTER) == other, f"{first} -> {second}")
        app.shot("tiles")
        listen(a)
        app.do("drag 300 420 420 470", "wait 200", "scroll 400 420 0 -120", "wait 500")
        got = a.sh("sleep 1; cat /tmp/events")
        check("a drag holds the button while it moves", "1 272 1" in got and "1 272 0" in got and "3 0 " in got.split("1 272 1")[-1].split("1 272 0")[0])
        check("the wheel turns", "2 8 " in got, [l for l in got.split("\n") if l.startswith("2 ")][:3])
        app.do('click label:"Send keys to PAW contoso"', "wait 400", 'click label:"Send Ctrl+Alt+F2"', "wait 1000")
        check("keys from the menu arrive", a.sh("cat /sys/class/tty/tty0/active") == "tty2")
        [v.sh(ANIMATION) for v in (a, b)]
        two = rates(app)
        fps = [int(l.split(": ")[1].split()[0]) for l in two if "pictures/s" in l]
        check("two VMs run smoothly at once", fps and min(fps) >= 50, two[-2:])
        app.do('click label:"Fill the page with Development"', "wait 4000")
        check("one VM fills the page", lit(app, "full", (240, 170, 900, 640)) > 95, size_of(b))
        app.do('click label:"Fill the page with Development"', "wait 500")
        main_window, seen = app.do("windows")["windows"][0]["id"], []
        for n in range(4):
            app.do('click label:"Pop out Development"', "wait 2000")
            app.do(f"target {app.do('windows')['windows'][-1]['id']}", "wait 200")
            seen.append(lit(app, "own-window"))
            app.do('click label:"Put back"', f"target {main_window}", "wait 700")
        check("its own window shows the VM, four times", min(seen) > 80, seen)
        b.p.kill()
        app.do("wait 1500")
        app.shot("stopped")
        check("Microman goes on when a VM is stopped hard", app.p.poll() is None and a.sh("echo yes") == "yes")
        check("the engine had nothing to complain about", not engine(a) and not engine(b), engine(a) + engine(b))
        app.do("quit")
    finally:
        [v.__exit__() for v in vms.values()]


def plain(root, image, exe, shots):
    with VM(root, image, cpus=4, memory=4096, display="dbus,p2p=on") as v:
        ready(v), newest(v)
        with open(shots + "/passkey", "w") as f:
            f.write("yes")
        app = App(exe, [("Development", v)], shots, MICROMAN_TEST_PASSKEY=os.path.abspath(shots) + "/passkey")
        app.do("click 70 129", "wait 600", 'click label:"Hide Omarchy"', 'click label:"Hide PAW contoso"', "wait 2500")
        part = (240, 170, 900, 640)
        check("without graphics acceleration: a picture", lit(app, "plain", part) > 80, size_of(v))
        v.sh(ANIMATION)
        shown = rates(app)
        check("without graphics acceleration: smooth", shown and int(shown[-1].split(": ")[1].split()[0]) >= 25, shown[-1:])
        app.do("click 70 243", "wait 500", 'click label:"Protect with a passkey"', "wait 700", 'click label:"I have kept it"', "wait 400", "click 70 129", "wait 700", "click 600 400", "wait 300")
        app.do("click 70 243", "wait 500", 'click label:"Lock now"', "wait 300", "click 70 129", "wait 700")
        v.sh("pkill chromium; sleep 1")
        before = v.sh(POINTER)
        app.do("move 500 300", "click 500 300", "move 700 350", "click 700 350", "wait 500")
        check("a locked VM shows nothing, gets nothing, and runs on", one_colour(app, "plain-locked", part) and v.sh(POINTER) == before, before)
        app.do('click label:"Unlock Development"', "wait 1500")
        check("the passkey brings its screen back", lit(app, "plain-unlocked", part) > 80)
        v.p.kill()
        app.do("wait 2500")
        app.shot("plain-stopped")
        v.restart(), ready(v)
        app.do("wait 1500")
        check("the screen comes back when the VM starts again", lit(app, "plain-again", part) > 80, size_of(v))
        app.do("quit")


if __name__ == "__main__":
    *args, part = sys.argv[1:] if sys.argv[-1] in ("gpu", "plain") else sys.argv[1:] + [""]
    os.makedirs(args[-1], exist_ok=True)
    if part:
        {"gpu": main, "plain": plain}[part](*args)
    else:  # Each in a process and a folder of its own.
        run = [subprocess.Popen([sys.executable, __file__, *args[:-1], f"{args[-1]}/{p}", p]) for p in ("gpu", "plain")]
        sys.exit(max(p.wait() for p in run))
