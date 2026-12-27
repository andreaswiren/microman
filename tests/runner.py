"""Starts VMs the way the window does: through `Microman --run-vm`.

    with Runner(app, system) as vm: vm.run("uname -a")

`system` is a folder like the one for system images (see app/src/store.rs);
test_system() makes one from a loose engine and image.
"""
import ctypes, json, os, queue, shutil, socket, subprocess, sys, tempfile, threading, time
from ctypes import wintypes

sys.stdout.reconfigure(encoding="utf8")
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


# Another engine to try, a folder with bin in it.
ENGINE = os.environ.get("MICROMAN_ENGINE", ROOT + "/build/live-engine/runtime/x")


# Another ready-made system than Debian: MICROMAN_IMAGE is its image, MICROMAN_SYSTEM such as cachyos/plasma.
OTHER = dict(zip(("system", "desktop"), os.environ.get("MICROMAN_SYSTEM", "").split("/"))) if os.environ.get("MICROMAN_IMAGE") else {}


def test_system(folder=None):
    """The loose engine and image of the build folder, without copying them."""
    other = os.environ.get("MICROMAN_IMAGE")
    folder = folder or ROOT + (f"/build/system-{OTHER['system']}" if other else "/build/system-new" if "MICROMAN_ENGINE" in os.environ else "/build/system")
    os.makedirs(folder, exist_ok=True)
    image, engine = folder + "/debian-13-test.qcow2", folder + "/engine-test"
    wanted = other or ROOT + "/build/base.qcow2"
    if os.path.exists(image) and other and not os.path.samefile(image, wanted):
        os.chmod(image, 0o666)
        os.remove(image)  # Only this name of an image that was made again since.
        os.chmod(wanted, 0o444)
    if not os.path.exists(image):
        os.link(wanted, image)
    if os.path.lexists(engine) and not (os.path.exists(engine) and os.path.samefile(engine, ENGINE)):
        os.rmdir(engine)  # Only the link, to another engine.
    if not os.path.exists(engine):
        subprocess.run(["cmd", "/c", "mklink", "/J", os.path.normpath(engine), os.path.normpath(ENGINE)], check=True, stdout=subprocess.DEVNULL)
    with open(folder + "/system.json", "w") as f:
        json.dump({"engine": "test", "image": "test", "image_sha256": ""}, f)
    return folder


def private_desktop():
    """Gives this program and all it starts a clipboard of their own."""
    u = ctypes.WinDLL("user32", use_last_error=True)
    for f in (u.CreateWindowStationW, u.CreateDesktopW, u.GetProcessWindowStation):
        f.restype = wintypes.HANDLE
    station = u.CreateWindowStationW(None, 0, 0x37F, None)
    assert station and u.SetProcessWindowStation(wintypes.HANDLE(station)), ctypes.get_last_error()
    desktop = u.CreateDesktopW("Default", None, None, 0, 0x1FF, None)
    assert desktop and u.SetThreadDesktop(wintypes.HANDLE(desktop)), ctypes.get_last_error()
    name = ctypes.create_unicode_buffer(200)
    assert u.GetUserObjectInformationW(wintypes.HANDLE(u.GetProcessWindowStation()), 2, name, 400, None)
    assert name.value and name.value.lower() != "winsta0", "this is the user's clipboard"
    # A started program does not get ours by itself. Microman opens it by name.
    os.environ["MICROMAN_TEST_STATION"] = name.value


class Runner:
    def __init__(self, app, system, data=None, name="Test VM", key=None, **saved):
        self.app, self.system, self.key = app, system, key
        self.own = data is None
        self.data = data or tempfile.mkdtemp(prefix="mm-")
        self.folder = f"{self.data}/VMs/{name}"
        if not os.path.exists(self.folder):
            os.makedirs(self.folder)
            tool = system + "/engine-test/bin/qemu-img.exe"
            subprocess.run([tool, "create", "-q", "-f", "qcow2", "-F", "qcow2", "-b", os.path.abspath(system + "/debian-13-test.qcow2"), self.folder + "/disk.qcow2", "64G"], check=True)
            vm = {"name": name, "cpus": 4, "memory": 3072, **OTHER, **saved.pop("vm", {})}
            self.write({"synced": sorted(vm.get("apps", [])), "vm": vm, **saved})
        if key:
            subprocess.run([app, "--test-disk", self.folder + "/disk.qcow2", "encrypt", "x"], input=key + "\n", text=True, check=True)

    def write(self, saved):
        with open(self.folder + "/vm.json", "w") as f:
            json.dump(saved, f)

    def saved(self):
        with open(self.folder + "/vm.json", encoding="utf8") as f:
            return json.load(f)

    def start(self, wait=True):
        env = {**os.environ, "MICROMAN_DATA": self.data}
        others = set(os.listdir(self.data + "/run")) if os.path.isdir(self.data + "/run") else set()
        self.p = subprocess.Popen([self.app, "--run-vm", self.folder], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env, creationflags=0x08000000)
        self.p.stdin.write(json.dumps({"key": self.key, "images": os.path.abspath(self.system)}) + "\n")
        self.p.stdin.close()
        said = json.loads(self.p.stdout.readline())
        if "error" in said:
            raise RuntimeError(said["error"])
        self.connect(others)
        if wait:
            self.until("running")
        return self

    def connect(self, others=()):
        run = [r for r in os.listdir(self.data + "/run") if r not in others]
        self.status, self.over, self.answers, self.n = {}, None, {}, 0
        self.pipe = Pipe(f"{self.data}/run/{run[0]}/vm.sock", self.hear)
        self.pipe.send({"op": "watch"})

    def hear(self, m):
        if "status" in m:
            self.status = m["status"]
        elif "over" in m:
            self.over = m
        elif "id" in m:
            self.answers.setdefault(m["id"], queue.Queue()).put(m)

    def until(self, state, most=60):
        end = time.time() + most
        while self.status.get("state") != state:
            if self.p.poll() is not None or time.time() > end:
                raise RuntimeError(f"not {state}: {self.status} {self.over} {self.log('vm')}")
            time.sleep(0.05)

    def ask(self, op, timeout=60, **more):
        self.n += 1
        got = self.answers.setdefault(self.n, queue.Queue())
        self.pipe.send({"id": self.n, "op": op, **more})
        text = ""
        while True:
            m = got.get(timeout=timeout)
            text += m.get("out", "")
            if "error" in m:
                raise RuntimeError(m["error"])
            if "ok" in m:
                return m["ok"], text

    def run(self, cmd, root=False, timeout=60):
        code, text = self.ask("exec", cmd=cmd, root=root, timeout=timeout)
        self.code = code
        return text.strip()

    def log(self, name):
        try:
            with open(f"{self.folder}/logs/{name}.log", encoding="utf8", errors="replace") as f:
                return f.read()[-2000:]
        except OSError:
            return ""

    def stop(self, how="shutdown", most=60):
        self.ask(how)
        self.p.wait(most)

    def __enter__(self):
        return self.start()

    def __exit__(self, *_):
        if self.p.poll() is None:
            self.p.kill()
            self.p.wait()
        time.sleep(0.3)
        if self.own:
            shutil.rmtree(self.data, ignore_errors=True)


class Pipe:
    """A unix socket, which Python on Windows does not have."""
    ws = ctypes.WinDLL("ws2_32")

    def __init__(self, path, hear):
        socket.gethostname()  # makes Python start Winsock
        self.ws.socket.restype = ctypes.c_size_t
        self.s = ctypes.c_size_t(self.ws.socket(1, 1, 0))
        address = (1).to_bytes(2, "little") + os.path.normpath(path).encode().ljust(108, b"\0")
        assert self.ws.connect(self.s, address, len(address)) == 0, (path, self.ws.WSAGetLastError())
        threading.Thread(target=self.listen, args=(hear,), daemon=True).start()

    def send(self, m):
        data = (json.dumps(m) + "\n").encode()
        while data:
            n = self.ws.send(self.s, data, len(data), 0)
            assert n > 0, "the connection is closed"
            data = data[n:]

    def listen(self, hear):
        buf, rest = ctypes.create_string_buffer(1 << 16), b""
        while (n := self.ws.recv(self.s, buf, len(buf), 0)) > 0:
            *lines, rest = (rest + buf.raw[:n]).split(b"\n")
            for line in lines:
                hear(json.loads(line))

    def close(self):
        self.ws.closesocket(self.s)


bad = False


def check(what, ok, more=""):
    global bad
    bad |= not ok
    print("PASS" if ok else "FAIL", what, more, flush=True)
    return ok


APP = os.environ.get("MICROMAN_APP", ROOT + "/build/app-target/driven/microman.exe")
