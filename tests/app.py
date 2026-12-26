"""The tray, starting with Windows, passkeys, PINs and updates, in the real app.

    python tests/app.py MICROMAN SHOTS

MICROMAN is built with "cargo build --profile driven --features driver". Such a
build has a software passkey and may take updates from this PC. Windows' own
passkey dialog, the click on the tray icon and GitHub itself are not covered.
"""
import ctypes, hashlib, http.server, json, os, shutil, subprocess, sys, tempfile, threading, time, winreg
from ctypes import wintypes
from screens import App as Bare, check
from runner import test_system

user32 = ctypes.windll.user32
user32.FindWindowW.restype = wintypes.HWND
VM = "PAW contoso"
RUN = r"Software\Microsoft\Windows\CurrentVersion\Run"


def windows(pid):
    """The app's windows with a title bar, and whether each is visible."""
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def look(h, _):
        owner, name = wintypes.DWORD(), ctypes.create_unicode_buffer(200)
        user32.GetWindowThreadProcessId(h, ctypes.byref(owner))
        user32.GetWindowTextW(h, name, 200)
        if owner.value == pid and name.value.endswith("Microman"):
            found.append((h, bool(user32.IsWindowVisible(h)), name.value))
        return True

    user32.EnumWindows(look, 0)
    return found


def visible(app):
    return [v for _, v, name in windows(app.p.pid) if name == "Microman"] == [True]


def main_window(app):
    return next(h for h, _, name in windows(app.p.pid) if name == "Microman")


def until(what, seconds=15):
    end = time.time() + seconds
    while time.time() < end:
        if what():
            return True
        time.sleep(.1)
    return False


def has(app, text):
    """Whether something with this name is on the screen."""
    app.p.stdin.write(f'find label:"{text}"\n'), app.p.stdin.flush()
    while not (line := app.p.stdout.readline()).startswith("{"):
        assert line, "Microman stopped"
    r = json.loads(line)
    return bool(r.get("ok")) and "label" in line


def App(exe, vms, shots, settings=None, data=None, **more):
    """Microman with two VMs that were never started. Their disks are no real ones."""
    data = data or tempfile.mkdtemp(prefix="mm-")
    for vm in (VM, "CAD"):
        if not os.path.exists(f"{data}/VMs/{vm}"):
            os.makedirs(f"{data}/VMs/{vm}")
            open(f"{data}/VMs/{vm}/disk.qcow2", "wb").write(DISK)
            json.dump({"synced": [], "vm": {"name": vm, "cpus": 2, "memory": 2048}}, open(f"{data}/VMs/{vm}/vm.json", "w"))
    settings = {"image_folder": os.path.abspath(test_system()), "main_folder": data, "backup_folder": data + "/Backups", "template_folder": data + "/Templates", **(settings or {})}
    return Bare(exe, vms, shots, settings=settings, data=data, **more)


DISK = bytearray(os.urandom(1 << 20) * 60)
DISK[:32] = b"QFI\xfb" + bytes([0, 0, 0, 3]) + bytes(12) + bytes([0, 0, 0, 16]) + bytes(8)


def place(app, name):
    if group := {"Apps": "Settings", "Templates": "Settings", "ISO files": "Settings", "Activity": "Networks", "Program access": "Networks"}.get(name):
        app.do(f'click label:"Go to {group}"', "wait 400")
    app.do(f'click label:"Go to {name}"', "wait 500")


def vault(app, vm=VM):
    return f"{app.data}/VMs/{vm}/vault.json"


def kept(app):
    """Takes the recovery key from the dialog that shows it."""
    app.do('click label:"Save to a file"', "wait 200", 'click label:"I have kept it"', "wait 400")
    return next(line.split()[1] for line in open(app.data + "/recovery.txt") if line.startswith("Key:"))


def again(exe, app):
    return subprocess.run([exe], env={**os.environ, "MICROMAN_DATA": app.data}, timeout=20).returncode


def tray(exe, shots):
    app = App(exe, [], shots)
    try:
        check("the window shows at a normal start", visible(app))
        name = [n for n in names() if n.startswith("microman-")]
        user32.ShowWindow(main_window(app), 6)  # as the minimise button does
        check("minimising goes to the tray", until(lambda: not visible(app)) and app.p.poll() is None)
        check("a second start ends, and shows the first", again(exe, app) == 0 and until(lambda: visible(app)), name)
        user32.PostMessageW(main_window(app), 0x10, 0, 0)  # WM_CLOSE
        check("closing goes to the tray", until(lambda: not visible(app)) and app.p.poll() is None)
        again(exe, app)
        until(lambda: visible(app))
        app.do("wait 200"), place(app, "Settings")
        app.shot("settings")
    finally:
        app.p.kill()

    app = App(exe, [], shots, args=["--tray"])
    try:
        check("started by Windows, nothing opens", app.p.poll() is None and not visible(app))
        again(exe, app)
        check("and it can be opened after that", until(lambda: visible(app)))
        app.do("wait 500")
        app.shot("from-tray")
    finally:
        app.p.kill()

    app = App(exe, [], shots, settings={"tray": False})
    user32.PostMessageW(main_window(app), 0x10, 0, 0)
    check("without the tray, closing ends it", until(lambda: app.p.poll() is not None))
    app.p.kill()


def names():
    """What starts with Windows, for this user."""
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN) as key:
        return [winreg.EnumValue(key, i)[0] for i in range(winreg.QueryInfoKey(key)[1])]


def startup(exe, shots):
    before = names()
    app = App(exe, [], shots)
    try:
        place(app, "Settings"), app.do('click label:"Start with Windows"', "wait 300")
        new = [n for n in names() if n not in before]
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN) as key:
            value = winreg.QueryValueEx(key, new[0])[0] if new else ""
        check("the switch adds the app", value.endswith('.exe" --tray') and os.path.basename(exe) in value, value)
        app.do('click label:"Start with Windows"', "wait 300")
        check("and removes it again", names() == before)
    finally:
        app.p.kill()
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN, 0, winreg.KEY_SET_VALUE) as key:
            for n in names():
                if n not in before and n.startswith("microman-"):
                    winreg.DeleteValue(key, n)


def passkeys(exe, shots):
    answer = tempfile.mktemp()
    say = lambda what: open(answer, "w").write(what)
    say("yes")
    app = App(exe, [], shots, MICROMAN_TEST_PASSKEY=answer)
    try:
        place(app, VM), app.do('click label:"Protect with a passkey"', "wait 800")
        app.shot("recovery")
        code = kept(app)
        app.shot("protected")
        saved = open(vault(app)).read()
        check("a passkey is made for one VM", not os.path.exists(vault(app, "CAD")) and len(json.loads(saved)["passkeys"]) == 1)
        check("the recovery key is shown once and not stored", len(code) == 39 and code not in saved and not has(app, "Save to a file"))
        app.do('click label:"Lock now"', "wait 500")
        app.shot("locked")
        locked = lambda: has(app, f"Unlock {VM}") and not has(app, "Snapshot")
        check("a locked VM shows nothing but Unlock", locked())
        say("no"), app.do(f'click label:"Unlock {VM}"', "wait 600")
        check("cancelling leaves it locked", locked())
        say("broken"), app.do(f'click label:"Unlock {VM}"', "wait 600")
        check("so does an error", locked())
        place(app, "Overview")
        app.shot("overview-locked")
        check("the overview hides it", has(app, f"Unlock {VM}") and not has(app, f"Start {VM}") and has(app, "Start CAD"))
        say("yes"), app.do(f'click label:"Unlock {VM}"', "wait 600")
        check("the passkey opens it", not has(app, f"Unlock {VM}"))
        user32.ShowWindow(main_window(app), 6)
        until(lambda: not visible(app))
        again(exe, app)
        until(lambda: visible(app)), app.do("wait 400")
        check("going to the tray locks it", has(app, f"Unlock {VM}"))
        say("yes"), app.do(f'click label:"Unlock {VM}"', "wait 600")
        # What Windows sends when it locks: WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK.
        hidden = next(h for h in all_of(app.p.pid) if class_of(h).startswith("microman-"))
        user32.PostMessageW(hidden, 0x2B1, 7, 0), app.do("wait 400")
        check("locking Windows locks it", has(app, f"Unlock {VM}"))
        app.do(f'click label:"Unlock {VM}"', "wait 600"), place(app, VM)
        app.do('click label:"Remove protection"', "wait 700", 'type "4821"', "wait 200", 'click label:"Confirm Remove protection"', "wait 700")
        check("the passkey can be removed", until(lambda: not os.path.exists(vault(app))) and has(app, "Protect with a passkey"))
    finally:
        app.p.kill()


def pins(exe, shots):
    app = App(exe, [], shots)
    saved = lambda: json.load(open(vault(app)))["pin"]
    enter = lambda text: app.do(f'type "{text}"', "key enter", "wait 1500")
    unlock = f'click label:"Unlock {VM}"'
    try:
        place(app, VM), app.do('click label:"Protect with a PIN"', "wait 600")
        enter("123")
        check("three digits are refused", has(app, "Save PIN") and not os.path.exists(vault(app)))
        app.do('click label:"4 to 8 digits"', "key ctrl-a", 'type "12345678"', 'click label:"The same again"', 'type "12345679"', "key enter", "wait 600")
        app.shot("pin-differs")
        check("two different PINs are refused", has(app, "Save PIN") and not os.path.exists(vault(app)))
        app.do('click label:"The same again"', "key ctrl-a", 'type "123456789"', "key enter", "wait 1500")
        kept(app)
        app.shot("pin-set")
        text = open(vault(app)).read()
        check("a PIN of eight digits is set, and a ninth is not taken", saved() and "12345678" not in text and not has(app, "Save PIN"))
        check("the page says that the disk is encrypted", has(app, "Encrypted") and not has(app, "Not encrypted"))
        app.do('click label:"Lock now"', "wait 400", unlock, "wait 600")
        enter("12345678")
        check("the PIN opens the VM", not has(app, f"Unlock {VM}") and has(app, "Snapshot") and saved()["wrong"] == 0)
        app.do('click label:"Lock now"', "wait 400", unlock, "wait 600")
        for wrong in ("1111", "2222", "3333"):
            enter(wrong)
        app.shot("pin-wrong")
        check("three wrong ones are counted", saved()["wrong"] == 3 and has(app, "Continue"))
        enter("12345678")
        check("then even the right one has to wait", has(app, "Continue") and saved()["wrong"] == 3)
        data = app.data
    finally:
        app.p.kill(), app.p.wait()
    app = App(exe, [], shots, data=data)
    try:
        place(app, VM), app.do(unlock, "wait 600")
        enter("12345678")
        check("also after a restart", has(app, "Continue"))
        until(lambda: time.time() > saved()["again"] + 1, 40)
        enter("12345678")
        check("after the wait it opens", not has(app, "Continue") and has(app, "Snapshot"))
        app.do('click label:"Change PIN"', "wait 600")
        check("a change asks for the old PIN first", has(app, "Continue") and not has(app, "Save PIN"))
        enter("12345678")
        check("and then for the new one", has(app, "Save PIN"))
    finally:
        app.p.kill()


def disks(exe, shots):
    """The files are no real disks, but what the app does with them is real."""
    image = DISK
    app = App(exe, [], shots)
    enter = lambda text: app.do(f'type "{text}"', "key enter", "wait 1500")
    disk = app.data + "/VMs/CAD/disk.qcow2"
    encrypted = lambda: open(disk, "rb").read(16) == b"Encrypted disk 1"
    try:
        place(app, "CAD"), app.do('click label:"Protect with a PIN"', "wait 600", 'type "2468"', 'click label:"The same again"')
        enter("2468")
        code = kept(app)
        check("the disk is encrypted", until(encrypted) and image[1000:1100] not in open(disk, "rb").read())
        until(lambda: has(app, "Lock now"))
        app.shot("encrypted")
        app.do('click label:"New recovery key"', "wait 600"), enter("2468")
        check("a new recovery key replaces the old one", kept(app) != code)
        old, code = code, next(line.split()[1] for line in open(app.data + "/recovery.txt") if line.startswith("Key:"))
        data = app.data
    finally:
        app.p.kill(), app.p.wait()

    app = App(exe, [], shots, data=data)
    try:
        place(app, "CAD"), app.do('click label:"Use recovery key for CAD"', "wait 600")
        app.shot("recovery-asked")
        enter(old)
        check("the old one does not open it", has(app, "Unlock CAD"))
        app.do('click label:"Recovery key"', "key ctrl-a"), enter(code.lower().replace("-", " "))
        check("the new one does, after a restart", not has(app, "Unlock CAD") and has(app, "Lock now"))
        app.do('click label:"Remove protection"', "wait 700", 'type "4821"', "wait 200", 'click label:"Confirm Remove protection"', "wait 700"), enter("2468")
        check("removing the protection decrypts the disk", until(lambda: not encrypted()) and open(disk, "rb").read() == image)
        check("and only then deletes its keys", until(lambda: not os.path.exists(vault(app, "CAD"))) and os.path.exists(disk))
    finally:
        app.p.kill(), app.p.wait()

    open(vault(app, "CAD"), "w").write("{")
    app = App(exe, [], shots, data=data)
    try:
        place(app, "CAD")
        app.shot("damaged")
        check("with damaged keys it stays locked", not has(app, "Snapshot") and not has(app, "Unlock CAD"))
    finally:
        app.p.kill()


def all_of(pid):
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def look(h, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(h, ctypes.byref(owner))
        if owner.value == pid:
            found.append(h)
        return True

    user32.EnumWindows(look, 0)
    return found


def class_of(h):
    name = ctypes.create_unicode_buffer(200)
    user32.GetClassNameW(h, name, 200)
    return name.value


def updates(exe, shots):
    folder = tempfile.mkdtemp()
    mine = shutil.copy(exe, folder + "/microman.exe")
    old = open(exe, "rb").read()
    new = old + b"new version"
    release = {}

    class Web(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            body = json.dumps(release).encode() if self.path == "/latest" else new
            self.send_response(200), self.send_header("Content-Length", str(len(body))), self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Web)
    threading.Thread(target=web.serve_forever, daemon=True).start()
    at = f"http://127.0.0.1:{web.server_port}"

    def offer(digest):
        release.update(tag_name="v9.1.0", body="Faster start.", assets=[{"name": "microman.exe", "size": len(new), "digest": "sha256:" + digest, "browser_download_url": at + "/exe"}])

    now = lambda: open(mine, "rb").read()
    offer("0" * 64)
    app = App(mine, [], shots, MICROMAN_TEST_RELEASES=at + "/latest")
    try:
        check("a new version is offered", until(lambda: has(app, "Update to 9.1.0")))
        app.do('click label:"Update to 9.1.0"', "wait 500")
        app.shot("update")
        app.do('click label:"Update and restart"', "wait 2500")
        check("a download that does not match is refused", app.p.poll() is None and now() == old and not os.path.exists(folder + "/microman.new"))
        place(app, "Settings")
        app.shot("update-refused")
    finally:
        app.p.kill()

    offer(hashlib.sha256(new).hexdigest())
    app = App(mine, [], shots, settings={"updates": "automatic"}, args=["--tray"], MICROMAN_TEST_RELEASES=at + "/latest")
    try:
        check("in the tray it updates itself and restarts", until(lambda: app.p.poll() is not None, 30) and now() == new)
        release.update(tag_name="v0.0.1")
        check("the old version is cleaned up by the new one", until(lambda: not os.path.exists(folder + "/microman.old")))
        found = subprocess.run(["powershell", "-NoProfile", "-c", f"(Get-Process microman -ErrorAction SilentlyContinue | Where-Object Path -eq '{os.path.abspath(mine)}').Id"], capture_output=True, text=True).stdout.split()
        check("the new one runs, in the tray", len(found) == 1 and not any(v for _, v, _ in windows(int(found[0]))), found)
    finally:
        app.p.kill()
        subprocess.run(["powershell", "-NoProfile", "-c", f"Get-Process microman -ErrorAction SilentlyContinue | Where-Object Path -eq '{os.path.abspath(mine)}' | Stop-Process"])
        web.shutdown()
        time.sleep(1)
        shutil.rmtree(folder, ignore_errors=True)


PARTS = {"tray": tray, "startup": startup, "passkeys": passkeys, "pins": pins, "disks": disks, "updates": updates}

if __name__ == "__main__":
    exe, shots, *part = sys.argv[1:]
    exe = os.path.abspath(exe)
    if part:
        os.makedirs(shots, exist_ok=True)
        PARTS[part[0]](exe, shots)
    else:  # Each in a process of its own.
        run = [subprocess.Popen([sys.executable, __file__, exe, f"{shots}/{p}", p]) for p in PARTS]
        sys.exit(max(p.wait() for p in run))
