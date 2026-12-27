"""The window with real VMs: making, starting, changing, copying, backing up.

    python tests/window.py [PART] [--shots FOLDER]

Drives Microman without the user's keyboard, mouse or clipboard. Each part has
its own data folder and at most one VM running at a time.
"""
import hashlib
import zipfile, glob, os, re, shutil, subprocess, sys, threading, time
import runner
from PIL import Image
from runner import *
from screens import App

SHOTS = ROOT + "/build/shots"


GROUPS = {"Apps": "Settings", "Templates": "Settings", "ISO files": "Settings", "Activity": "Networks", "Program access": "Networks"}


class Window(App):
    def __init__(self, data=None, shots="window", settings=None, **more):
        self.own = data is None
        data = data or tempfile.mkdtemp(prefix="mm-")
        os.makedirs(f"{SHOTS}/{shots}", exist_ok=True)
        settings = {"image_folder": os.path.abspath(test_system()), "main_folder": data, "vm_folder": data + "/VMs", "backup_folder": data + "/Backups", "template_folder": data + "/Templates", **(settings or {})}
        super().__init__(APP, [], f"{SHOTS}/{shots}", data=data, settings=settings, **more)

    def has(self, text):
        self.p.stdin.write(f'find label:"{text}"\n'), self.p.stdin.flush()
        while not (line := self.p.stdout.readline()).startswith("{"):
            assert line, "Microman stopped"
        return bool(json.loads(line).get("ok")) and "label" in line

    def click(self, *labels, wait=400):
        for l in labels:
            if l.startswith("Go to ") and (group := GROUPS.get(l[6:])):
                self.do(f'click label:"Go to {group}"', "wait 400")
            self.do(f'click label:"{l}"', f"wait {wait}")

    def sure(self, yes, wait=900):
        """Types the code that is asked for before something is removed."""
        self.do('type "4821"', "wait 200", f'click label:"Confirm {yes}"', f"wait {wait}")

    def terminal(self):
        """The last lines in the terminal that shows."""
        try:
            return open(self.data + "/terminal.txt", encoding="utf8").read()
        except OSError:
            return ""

    def inside_of(self, name):
        until(lambda: os.path.exists(self.folder(name) + "/vm.json"), 30)

    def row(self, n):
        """The nth VM in the list on the left."""
        self.do(f"click 70 {254 + 38 * n}", "wait 400")

    def folder(self, name):
        return f"{self.data}/VMs/{name}"

    def saved(self, name):
        with open(self.folder(name) + "/vm.json", encoding="utf8") as f:
            return json.load(f)

    def disk(self, name):
        return self.folder(name) + "/disk.qcow2"

    def inside(self, name):
        """Another connection to the VM's process, to look into the VM."""
        return Inside(self, name)

    def close(self):
        self.p.kill(), self.p.wait()
        # Its VMs go on without the window.
        find = "Get-CimInstance Win32_Process -Filter \"Name='microman.exe'\" | Where-Object { $_.CommandLine -like '*--run-vm*%s*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }"
        if self.own:
            subprocess.run(["powershell", "-NoProfile", "-Command", find % os.path.basename(self.data)])


class Inside(Runner):
    def __init__(self, window, name):
        self.data, self.folder, self.own = window.data, window.folder(name), False
        end = time.time() + 20
        # With several VMs: the one that nobody asked for by another name.
        known = window.__dict__.setdefault("known", {})
        while not (found := [f for f in glob.glob(self.data + "/run/*/vm.sock") if known.get(f, name) == name]):
            assert time.time() < end, "the VM's process did not start " + self.log("vm")
            time.sleep(.1)
        known[found[0]] = name
        self.status, self.over, self.answers, self.n = {}, None, {}, 0
        time.sleep(.3)
        self.pipe = Pipe(found[0], self.hear)
        self.pipe.send({"op": "watch"})

    def until(self, state, most=60):
        end = time.time() + most
        while self.status.get("state") != state or self.status.get("task"):
            if time.time() > end or self.over:
                raise RuntimeError(f"not {state}: {self.status} {self.over} {self.log('vm')} {self.log('apps')}")
            time.sleep(.05)
        # Its name and apps are set right after it says that it runs.
        while state == "running" and (json.load(open(self.folder + "/vm.json", encoding="utf8"))["first"] or self.status.get("task")):
            assert time.time() < end, f"not set up: {self.status} {self.log('vm')} {self.log('apps')}"
            time.sleep(.2)
        return self


def until(f, most=20):
    end = time.time() + most
    while time.time() < end:
        if f():
            return True
        time.sleep(.2)
    return False


def backing(disk):
    out = subprocess.run([test_system() + "/engine-test/bin/qemu-img.exe", "info", "-U", "--output=json", disk], capture_output=True, text=True).stdout
    info = json.loads(out)
    return info.get("backing-filename", "").replace("\\", "/"), info["virtual-size"] >> 30


def life():
    """Makes a VM with the mouse, uses it, and does what can be done to it."""
    w = Window(shots="life")
    try:
        check("the first page offers to make a VM", w.has("New VM"))
        w.do('click label:"New VM" nth=1', "wait 600")
        w.shot("new"), w.click("System")
        w.do('click label:"Optional, such as PAW contoso"', 'type "PAW test"', "wait 300")
        w.click("Create VM", wait=1500)
        check("a VM is made", until(lambda: os.path.exists(w.folder("PAW test") + "/vm.json")) and backing(w.disk("PAW test"))[0].endswith("debian-13-test.qcow2"))
        w.click("Start", wait=300)
        vm = w.inside("PAW test")
        vm.until("running", 150)
        w.do("wait 3500")
        w.shot("running")
        check("it runs, with a name and an identity of its own", vm.run("cat /etc/hostname") == "paw-test", vm.run("cat /etc/machine-id"))
        check("the first start is done", w.saved("PAW test")["first"] == [] and "chrome" in w.saved("PAW test")["synced"])
        w.click("Performance"), w.do("wait 6000")
        w.shot("performance")
        check("the graphs have numbers", vm.status["stats"]["memory"] > .3 and vm.status["stats"]["disk_used"] > 3, vm.status["stats"])
        w.click("Hardware")
        w.shot("hardware-running")
        w.click("Copying and sharing"), w.shot("sharing")
        w.click("Summary"), w.click("Go to Workspace", wait=3000)
        w.shot("workspace")
        w.click("Go to Overview", wait=800)
        w.shot("overview")
        before = w.has("Fill the page with PAW test")
        w.do("click 390 230", "wait 1500"), w.shot("large")
        colours = len(Image.open(f"{SHOTS}/life/large.png").convert("RGB").crop((400, 200, 1200, 980)).getcolors(1 << 24))
        check("the desktop is drawn", colours > 100, colours)
        check("a click on the picture opens it large", not before and w.has("Fill the page with PAW test"))
        vm.run("echo first > ~/note; sync")
        w.row(0), w.click("Shut down")
        check("it shuts down", until(lambda: not glob.glob(w.data + "/run/*/vm.sock"), 40))
        w.do("wait 800")
        w.click("Snapshot", wait=1500)
        kept = glob.glob(w.folder("PAW test") + "/snapshots/*.qcow2")
        check("a snapshot is taken", len(kept) == 1 and backing(w.disk("PAW test"))[0].startswith("snapshots/"), kept)
        w.click("Hardware", "One processor more", "Memory in MB"), w.do('click label:"Memory amount"', "key ctrl-a", 'type "3333"', "key enter", "wait 800")
        w.click("Disk in MB"), w.do('click label:"Disk amount"', "key ctrl-a", 'type "131172"', "key enter", "wait 1500")
        w.shot("hardware")
        check("processors and disk are changed", w.saved("PAW test")["vm"]["cpus"] == 5 and w.saved("PAW test")["vm"]["memory"] == 3333 and until(lambda: w.saved("PAW test")["vm"]["disk"] == "131172 MB") and backing(w.disk("PAW test"))[1] == 128)
        w.click("Start", wait=300)
        vm = w.inside("PAW test").until("running")
        # 100 MB more than 128 GB, less the 1 MB before the partition.
        have = [int(n) for n in vm.run("nproc; lsblk -dbno SIZE /dev/vda /dev/vda1; free -m | awk '/Mem/{print $2}'; sudo dumpe2fs -h /dev/vda1 2>/dev/null | awk '/^Block count/{print $3}'").split()]
        check("the VM has them, to the MB", have[0] == 5 and have[1] == 131172 << 20 and have[2] == 131171 << 20 and 3000 < have[3] <= 3333 and have[4] * 4096 == 131171 << 20, have)
        vm.run("echo second > ~/note; sync"), vm.ask("shutdown")
        until(lambda: not glob.glob(w.data + "/run/*/vm.sock"), 40), w.do("wait 800")
        w.click("Summary")
        w.shot("snapshots")
        w.click(f"Go back to Today {os.path.basename(kept[0])[11:13]}:{os.path.basename(kept[0])[13:15]}", wait=800), w.shot("go-back")
        w.sure("Go back", 2500)
        w.click("Start", wait=300)
        vm = w.inside("PAW test").until("running")
        check("going back brings the old files back", vm.run("cat ~/note") == "first", vm.run("cat ~/note"))
        w.do("wait 500"), w.click("Apps"), w.shot("apps")
        vm.ask("shutdown")
        until(lambda: not glob.glob(w.data + "/run/*/vm.sock"), 40)
    finally:
        w.close()
    return w


def sizes():
    """Exact amounts of memory and disk. No VM runs."""
    w = Window(shots="sizes")
    typed = lambda label, text, *more: w.do(f'click label:"{label}"', "key ctrl-a", f'type "{text}"', "wait 200", *more)
    vm = lambda: w.saved("Debian 13")["vm"]
    size = lambda: json.loads(subprocess.run([test_system() + "/engine-test/bin/qemu-img.exe", "info", "--output=json", w.disk("Debian 13")], capture_output=True, text=True).stdout)["virtual-size"]
    made = lambda: os.path.exists(w.folder("Debian 13") + "/vm.json")
    try:
        w.do('click label:"New VM" nth=0', "wait 800"), w.click("Size and network")
        for field, text, unit, why in (("Memory amount", "500", "MB", "too little memory"), ("Memory amount", "9", "TB", "more memory than the PC has"), ("Memory amount", "a lot", "GB", "no number")):
            w.click(f"Memory in {unit}"), typed(field, text), w.shot(why.replace(" ", "-")), w.click("Create VM", wait=700)
            check(f"{why} is refused", not made())
        w.click("Memory in MB"), typed("Memory amount", "3333")
        for text, unit in (("10", "GB"), ("3", "TB")):
            w.click(f"Disk in {unit}"), typed("Disk amount", text), w.click("Create VM", wait=700)
            check(f"a disk of {text} {unit} is refused", not made())
        w.click("Disk in MB"), typed("Disk amount", "70001"), w.shot("new")
        w.click("Create VM"), until(made, 20), w.do("wait 1500")
        check("a new VM has exactly these", (vm()["memory"], vm()["disk"], size()) == (3333, "70001 MB", 70001 << 20), (vm()["memory"], vm()["disk"], size() / (1 << 20)))
        w.click("Hardware", wait=700), w.shot("before")
        w.click("Disk in TB"), typed("Disk amount", "1.5")
        check("typing alone does not grow a disk", vm()["disk"] == "70001 MB")
        w.shot("typed"), w.click("Save disk", wait=2500)
        check("Save does", vm()["disk"] == 1536 and size() == 1536 << 30, (vm()["disk"], size()))
        w.click("Disk in GB"), typed("Disk amount", "100", "key enter", "wait 1000"), w.shot("smaller")
        check("it cannot be made smaller", vm()["disk"] == 1536 and size() == 1536 << 30)
        w.click("Memory in GB"), typed("Memory amount", "2,5", "key enter", "wait 1000"), w.shot("saved")
        check("Enter saves memory", vm()["memory"] == 2560, vm()["memory"])
        w.click("Copying and sharing", wait=700), w.shot("3d-off")
        flags = lambda: tuple(w.saved("Debian 13").get(k) for k in ("vulkan", "plain_graphics"))
        before = flags()
        w.click("3D for programs such as Blender", wait=500), w.shot("3d-on")
        on = flags()
        w.click("Draw without the graphics card", wait=500), w.click("3D for programs such as Blender", wait=500)
        check("3D is off until it is turned on, and needs the graphics card", (before, on, flags()) == ((False, False), (True, False), (True, False)), (before, on, flags()))
        w.click("Summary", wait=600), w.shot("summary")
    finally:
        w.close(), clear(w.data)


def copies():
    """Masters, clones, backups, moving and deleting."""
    data = tempfile.mkdtemp(prefix="mm-")
    with Runner(APP, test_system(), data=data, name="Base", vm={"memory": 4096}, first=[]) as vm:
        vm.run("echo from master > ~/note; sync"), vm.stop()
    w = Window(data=data, shots="copies")
    try:
        w.row(0)
        w.do("click 70 254 right", "wait 500"), w.shot("menu")
        w.click("Make master template", wait=700)
        check("a VM becomes a master", w.saved("Base")["vm"]["master"])
        w.click("Go to Templates"), w.shot("masters")
        check("it is under Templates, not among the VMs", w.has("Master Base") and not w.has("Go to Base"))
        w.click("New clone of Base"), w.click("Create VM", wait=1500)
        check("a clone is made", until(lambda: os.path.exists(w.folder("Base clone") + "/vm.json")) and backing(w.disk("Base clone"))[0] == "../Base/disk.qcow2", backing(w.disk("Base clone")))
        w.click("Start", wait=300)
        vm = w.inside("Base clone").until("running")
        first = vm.run("cat ~/note; cat /etc/hostname").split("\n")
        check("it has the master's files and a name of its own", first == ["from master", "base-clone"], first)
        vm.run("echo mine >> ~/note; sync"), vm.ask("shutdown")
        until(lambda: not glob.glob(w.data + "/run/*/vm.sock"), 40), w.do("wait 800")
        w.click("Go to Templates"), w.shot("masters-with-clone")
        check("Templates shows its clone", not w.has("Clone Base clone") and (w.click("Master Base", wait=500), w.shot("master"), w.has("Clone Base clone"))[2])
        w.click("Clone Base clone"), w.shot("clone")
        w.click("Detach", wait=500)
        check("it is detached", until(lambda: w.saved("Base clone")["vm"]["clone_of"] == "", 60) and "debian-13-test" in backing(w.disk("Base clone"))[0], backing(w.disk("Base clone")))
        w.do("wait 500"), w.click("Back up", wait=700), w.shot("backing-up")
        check("a backup is made", until(lambda: glob.glob(w.data + "/Backups/*.zip"), 90), glob.glob(w.data + "/Backups/*"))
        w.do("wait 1000"), w.shot("backed-up")
        w.click("Restore", wait=500)
        check("and restored as a new VM", until(lambda: os.path.exists(w.folder("Base clone restored") + "/vm.json"), 60))
        w.do("wait 1500"), w.click("Start", wait=300)
        vm = w.inside("Base clone restored").until("running")
        check("with its files", vm.run("cat ~/note") == "from master\nmine")
        vm.ask("shutdown")
        until(lambda: not glob.glob(w.data + "/run/*/vm.sock"), 40), w.do("wait 800")
        w.do("click 70 292 right", "wait 500"), w.click("Delete VM", wait=800), w.shot("delete")
        w.click("Confirm Delete VM")
        check("nothing is deleted without the code", os.path.exists(w.folder("PAW test")) or bool(os.listdir(w.data + "/VMs")))
        w.sure("Delete VM", 1500)
        check("a VM is deleted", not os.path.exists(w.folder("Base clone restored")) and os.path.exists(w.disk("Base clone")))
        w.shot("end")
    finally:
        w.close(), clear(data)


# Writes four bytes into the TPM and reads them back, with the bytes TPM commands are made of.
CHIP = r"""python3 - <<'X'
import struct
o, p, a = b'\x40\0\0\x01', b'\x01\x80\0\x01', b'\0\0\0\x09\x40\0\0\x09\0\0\0\0\0'
def ask(code, rest):
    with open('/dev/tpm0', 'r+b', buffering=0) as f:
        f.write(struct.pack('>HII', 0x8002, 10 + len(rest), code) + rest); return f.read(4096)
if WRITE:
    ask(0x12a, o + a + b'\0\0\0\x0e' + p + b'\0\x0b\0\x02\0\x02\0\0\0\x04'); ask(0x137, o + p + a + b'\0\x04kept\0\0')
print('kept' if b'kept' in ask(0x14e, o + p + a + b'\0\x04\0\0') else 'nothing')
X"""


def tpm():
    """What a VM's TPM remembers, in snapshots, clones and backups, encrypted."""
    data = tempfile.mkdtemp(prefix="mm-")
    with Runner(APP, test_system(), data=data, name="Chip", vm={"tpm": True}, first=[]) as vm:
        got = vm.run(CHIP.replace("WRITE", "True"), root=True)
        check("the ready-made Debian can use a TPM", got == "kept" and vm.run("cat /sys/class/tpm/tpm0/tpm_version_major") == "2", got)
        vm.stop()
    head = lambda f: open(f, "rb").read(16)
    chip = lambda name: w.folder(name) + "/tpm.bin"
    w = Window(data=data, shots="tpm")
    try:
        check("it is kept in the VM's folder, not encrypted yet", head(chip("Chip")) == b"TPM 2.0 plain 1\n")
        w.row(0), w.do("click 70 254 right", "wait 500"), w.click("Take snapshot", wait=1500)
        kept = glob.glob(w.folder("Chip") + "/snapshots/*.tpm")
        check("a snapshot has the TPM too", len(kept) == 1 and open(kept[0], "rb").read() == open(chip("Chip"), "rb").read(), kept)
        w.click("Hardware", wait=500), w.shot("hardware"), w.click("Summary", wait=500)
        w.click("Protect with a PIN", wait=700), w.do('type "2468"', 'click label:"The same again"', 'type "2468"', "key enter", "wait 1500")
        w.click("Save to a file", "I have kept it")
        check("protecting the VM encrypts them", until(lambda: all(head(f) == b"TPM 2.0 locked 1" for f in (chip("Chip"), *kept)), 60))
        until(lambda: not w.has("Encrypting or decrypting"), 60), w.do("wait 800"), w.shot("protected")
        w.click("Back up", wait=700)
        check("a backup is made", until(lambda: glob.glob(w.data + "/Backups/*.zip"), 90))
        w.do("wait 1000")
        with zipfile.ZipFile(glob.glob(w.data + "/Backups/*.zip")[0]) as z:
            check("with the TPM, encrypted", z.read("tpm.bin")[:16] == b"TPM 2.0 locked 1", z.namelist())
        os.remove(chip("Chip"))
        w.click("Go back to " + "Today {}:{}".format(*re.match(r"\S+ (\d\d)(\d\d)", os.path.basename(kept[0])).groups()), wait=800), w.sure("Go back", 2500)
        check("going back brings the TPM back", until(lambda: os.path.exists(chip("Chip")) and head(chip("Chip")) == b"TPM 2.0 locked 1"))
        w.click("Restore", wait=500)
        check("it is restored with the VM", until(lambda: os.path.exists(chip("Chip restored")), 60))
        w.do("wait 1500"), w.shot("restored"), w.click("Unlock Chip restored", wait=700), w.do('type "2468"', "key enter", "wait 3000")
        w.click("Start", wait=700), w.shot("start")
        vm = w.inside("Chip restored").until("running", 90)
        got = vm.run(CHIP.replace("WRITE", "False"), root=True)
        check("and still knows what was in it", got == "kept", got)
        vm.ask("shutdown")
    finally:
        w.close(), clear(data)


def background():
    """An encrypted VM goes on without the window, which finds it again."""
    data = tempfile.mkdtemp(prefix="mm-")
    os.makedirs(data + "/VMs")
    w = Window(data=data, shots="background")
    try:
        w.do('click label:"New VM" nth=1', "wait 600", 'click label:"System"', "wait 400", 'click label:"Optional, such as PAW contoso"', 'type "Safe"', "wait 300")
        w.click("Create VM", wait=2000)
        w.click("Protect with a PIN", wait=700), w.do('type "2468"', 'click label:"The same again"', 'type "2468"', "key enter", "wait 1500")
        w.click("Save to a file", "I have kept it")
        head = lambda: open(w.disk("Safe"), "rb").read(16)
        check("its disk is encrypted", until(lambda: head() == b"Encrypted disk 1"))
        until(lambda: not w.has("Encrypting or decrypting"))
        w.do("wait 800"), w.click("Start", wait=300)
        vm = w.inside("Safe").until("running", 150)
        vm.run("echo kept > ~/note")
        w.do("wait 1500"), w.shot("encrypted-running")
    finally:
        w.close()
    check("the VM goes on without the window", vm.run("cat ~/note") == "kept")
    w = Window(data=data, shots="background")
    try:
        w.do("wait 1000"), w.shot("found-again")
        check("the window finds it, locked", w.has("Unlock Safe"))
        w.click("Unlock Safe", wait=700), w.do('type "2468"', "key enter", "wait 4000")
        w.shot("unlocked")
        check("the PIN opens it while it runs", not w.has("Unlock Safe") and w.has("Open Safe"))
        w.row(0), w.shot("page")
        w.do("click 70 254 right", "wait 500"), w.click("Turn off at once", wait=700), w.shot("turn-off")
        w.sure("Turn off", 1500)
        check("it can be turned off at once", until(lambda: not glob.glob(w.data + "/run/*/vm.sock"), 20))
        w.do("wait 1000"), w.click("Start", wait=300)
        vm = w.inside("Safe").until("running")
        check("and starts again, encrypted", vm.run("id -un") == "lxqt" and head() == b"Encrypted disk 1")
        vm.ask("shutdown")
        until(lambda: not glob.glob(w.data + "/run/*/vm.sock"), 40)
        log = open(w.folder("Safe") + "/logs/vm.log").read()
        check("nothing went wrong on the way", "error" not in log.lower() and "unexpected" not in log, log[-300:])
    finally:
        w.close(), clear(data)


def files():
    """The panel with a VM's files, and the browser of the data folders."""
    data = tempfile.mkdtemp(prefix="mm-")
    share = ROOT + "/build/Shared files"
    os.makedirs(share, exist_ok=True)
    pc, chosen = tempfile.mkdtemp(prefix="mm-pc-"), data + "/chosen"
    os.makedirs(pc + "/Från Windows/Tom"), os.makedirs(pc + "/down"), open(pc + "/Från Windows/stor.bin", "wb").write(os.urandom(5 << 20))
    choose = lambda path: open(chosen, "w", encoding="utf8").write(path.replace("/", "\\"))
    with Runner(APP, test_system(), data=data, name="Box", vm={"memory": 4096}, share={"on": True, "folder": share.replace("/", "\\")}, first=[]) as vm:
        vm.run("mkdir -p ~/Papers/Old && printf 'one\\ntwo\\n' > ~/Papers/list.txt && head -c 5000 /dev/urandom > ~/Papers/data.bin; seq 60000 > ~/Papers/long.txt; sync"), vm.stop()
    w = Window(data=data, shots="files", MICROMAN_TEST_CHOOSE=chosen)
    try:
        w.row(0), w.click("Show the files")
        check("a VM that is off has no files to show", not w.has("File Home"))
        w.click("Start", wait=300)
        vm = w.inside("Box").until("running")
        until(lambda: w.has("File Papers"))
        check("the panel shows the home folder", w.has("File Papers"))
        w.click("File Papers", wait=900), w.shot("panel")
        check("and what is in a folder", w.has("File list.txt") and w.has("File Old"))
        menu = lambda file, *then: (w.do(f'click label:"File {file}" right', "wait 400"), [w.click(t, wait=700) for t in then])
        menu("list.txt", "Edit"), w.shot("editor")
        w.do("click 700 400", "key ctrl-end", 'type "three å"', "wait 300"), w.click("Save", wait=1200)
        check("a text file is edited", vm.run("cat ~/Papers/list.txt") == "one\ntwo\nthree å", vm.run("cat ~/Papers/list.txt"))
        vm.run("echo other > ~/Papers/list.txt")
        w.do('type " more"', "wait 300"), w.click("Save", wait=1200), w.shot("changed")
        check("a change by somebody else is noticed", w.has("Save mine instead") and vm.run("cat ~/Papers/list.txt") == "other")
        w.click("Close file"), w.shot("give-up"), w.click("Close without saving")
        menu("long.txt", "Edit"), w.do("click 700 400", "key ctrl-end", 'type "end"', "wait 300"), w.click("Save", wait=2500)
        check("a long file is saved whole", vm.run("tail -2 ~/Papers/long.txt; echo; wc -l < ~/Papers/long.txt").split() == ["60000", "end", "60000"], vm.run("tail -2 ~/Papers/long.txt; echo; wc -l < ~/Papers/long.txt"))
        w.click("Close file")
        menu("data.bin", "Edit"), w.shot("binary")
        check("a file that is not text is not opened", not w.has("Save"))
        menu("list.txt", "Copy"), menu("Old", "Paste"), w.do("wait 800")
        menu("data.bin", "Cut"), menu("Old", "Paste"), w.do("wait 800")
        found = vm.run("cd ~/Papers; find . -type f | sort").split()
        check("files are copied and moved", found == ["./Old/data.bin", "./Old/list.txt", "./list.txt", "./long.txt"], found)
        menu("long.txt", "Rename"), w.do("key ctrl-a", 'type "Ny lång.txt"', "key enter", "wait 1200")
        menu("Papers", "New folder"), w.do('type "Made here"', "key enter", "wait 1200"), w.shot("after")
        check("renamed, and a folder made", vm.run("cd ~/Papers; ls") == "Made here\nNy lång.txt\nOld\nlist.txt", vm.run("cd ~/Papers; ls"))
        menu("Ny lång.txt", "Delete"), w.shot("delete"), w.sure("Delete", 1500)
        check("deleted files go to the VM's trash", vm.run("ls ~/.local/share/Trash/files; ls ~/Papers | wc -l").split("\n") == ["Ny lång.txt", "3"], vm.run("ls ~/.local/share/Trash/files"))
        choose(pc + "/Från Windows"), menu("Papers", "Upload a folder here")
        same = lambda: vm.run("cd ~/Papers/Från* 2>/dev/null && sha256sum stor.bin | cut -c1-64; ls -d Tom")
        want = hashlib.sha256(open(pc + "/Från Windows/stor.bin", "rb").read()).hexdigest() + "\nTom"
        check("a folder is uploaded to the VM", until(lambda: same() == want, 20), same()), w.shot("uploaded")
        choose(pc + "/down"), menu("Papers", "Download")
        got = pc + "/down/Papers"
        check("and a folder is downloaded from it", until(lambda: os.path.exists(got + "/list.txt") and not glob.glob(got + "/**/.microman*", recursive=True), 20) and os.path.exists(got + "/Old/data.bin"), os.listdir(pc + "/down"))
        w.do("wait 700"), w.shot("downloaded")
        check("with the same content", open(got + "/Från Windows/stor.bin", "rb").read() == open(pc + "/Från Windows/stor.bin", "rb").read())
        vm.run("echo from linux > ~/Shared/hello.txt")
        w.click("Go to Files", wait=800), w.click("File Shared with Box", wait=900), w.shot("browser")
        check("the browser shows the shared folder", w.has("File hello.txt"))
        menu("hello.txt", "Edit"), w.do("click 700 400", "key ctrl-a", 'type "from windows"', "wait 300"), w.click("Save", wait=900), w.click("Close file", wait=500)
        check("a file there is edited", vm.run("cat ~/Shared/hello.txt") == "from windows", vm.run("cat ~/Shared/hello.txt"))
        w.click("File Box", wait=900), w.do('click label:"File vm.json" right', "wait 400"), w.shot("fixed")
        w.do("key escape")
        check("the VM's own files are shown", w.has("File vm.json") and w.has("File disk.qcow2"))
        vm.ask("shutdown")
        until(lambda: not glob.glob(w.data + "/run/*/vm.sock"), 40)
        w.row(0), w.do("wait 1200"), w.shot("off")
        check("nothing of it is shown after it was shut down", not w.has("File Papers"))
    finally:
        w.close(), clear(data), shutil.rmtree(share), shutil.rmtree(pc)


def clear(data):
    for f in glob.glob(data + "/VMs/**/*.qcow2", recursive=True):
        os.chmod(f, 0o600)
    shutil.rmtree(data, ignore_errors=True)


def nets():
    """Many networks: the list, the search, and making one with a VLAN. No VM runs."""
    own = [{"id": f"kund-{n}", "name": f"Kund {n:02}", "mode": "bridged" if n % 2 else "private", "vlan": 100 + n if n % 2 else 0,
            "card": "", "ipv4": "" if n % 2 else f"10.77.{20 + n}.0/24"} for n in range(1, 41)]
    w = Window(shots="nets", settings={"networks": own})
    try:
        w.click("Go to Networks", "Networks"), w.shot("list")
        check("all networks are listed", w.has("Network Limited"))
        search = 'click label:"Search name, VLAN ID, address or VM"'
        w.do(search, 'type "vlan 117"', "wait 400"), w.shot("search")
        check("a VLAN ID is found", w.has("Network Kund 17") and not w.has("Network Kund 16") and not w.has("Network Limited"))
        w.do("key ctrl-a", 'type "10.77.36"', "wait 400")
        check("an address is found", w.has("Network Kund 16") and not w.has("Network Kund 17"))
        w.do("key ctrl-a", "key backspace"), w.click("Sort by VLAN", "Sort by VLAN"), w.shot("sorted")
        w.do("click 700 215"), w.shot("highest")
        w.click("New network"), w.do('click label:"Such as Customers"', 'type "Servrar"', 'click label:"None"', 'type "4095"', "wait 300"), w.shot("bad-vlan")
        w.click("Save network")
        w.do("key ctrl-a", 'type "200"', "wait 300"), w.shot("form"), w.click("Save network", wait=700), w.shot("made")
        saved = json.load(open(w.data + "/settings.json", encoding="utf8"))["networks"]
        check("a network with a VLAN is made on the card with a cable", len(saved) == 41 and saved[-1]["vlan"] == 200 and saved[-1]["card"], saved[-1])
        w.do('click label:"New VM" nth=0', "wait 600"), w.click("Size and network", "Change adapter 1"), w.do(search, 'type "limited"', "wait 400"), w.shot("adapter")
        check("an adapter chooses from the same list", w.has("Network Limited"))
        w.click("Go to Apps", wait=600), w.shot("apps")
    finally:
        w.close(), clear(w.data)


def shells():
    """The terminals: PowerShell, a VM and the small Linux VM."""
    data = tempfile.mkdtemp(prefix="mm-")
    with Runner(APP, test_system(), data=data, name="Box", vm={"memory": 4096}, first=[]) as vm:
        vm.stop()
    w = Window(data=data, shots="shells")
    w.own = True
    says = lambda text, most=20: until(lambda: text in w.terminal(), most)
    enter = lambda text: w.do(f'type "{text}"', "key enter")
    try:
        w.click("Show the terminals"), w.shot("empty")
        w.click("Open PowerShell")
        check("PowerShell starts", says("PS C:"), w.terminal())
        enter("echo ('år'+'-'+(6*7))")
        check("it runs commands", says("år-42"), w.terminal())
        enter("1..30000 | % { $_ }; 'do'+'ne'")
        check("much text at once", says("done", 60), w.terminal()[-80:])
        w.shot("powershell")
        w.row(0), w.click("Start", wait=300)
        box = w.inside("Box").until("running")
        w.click("New terminal", wait=600), w.shot("menu"), w.do('key down', "key down", "key down", "key enter")
        check("a VM's terminal opens", says("lxqt@", 20) or says("~", 5), w.terminal())
        enter("echo $((6*7))-$USER-$(tty)-$(stty size | tr ' ' x)")
        check("it is a real terminal of the user", says("42-lxqt-/dev/pts/"), w.terminal())
        w.do("wait 300"), w.shot("vm")
        enter("less /etc/services"), w.do("wait 1200"), w.shot("less"), w.do("key q")
        enter("sleep 100"), w.do("wait 500", "key ctrl-c", "wait 300"), enter("echo back-$((40+4))")
        check("Ctrl+C stops a program", says("back-44"), w.terminal())
        before = box.run("ls /dev/pts | wc -l")
        enter("yes | head -c 30000000; echo all-$((50+5))")
        check("a flood is shown to its end", says("all-55", 60), w.terminal()[-80:])
        w.click("Close terminal Box", wait=1500)
        check("closing the tab ends the shell", int(box.run("ls /dev/pts | wc -l")) == int(before) - 1, before)
    finally:
        w.close(), clear(data)


def split():
    """Terminals side by side, their letters and colours, and a window of their own."""
    w = Window(shots="split")
    says = lambda text, most=20: until(lambda: text in w.terminal(), most)
    enter = lambda text: w.do(f'type "{text}"', "key enter")
    wins = lambda: w.do("windows")["windows"]
    kept = lambda key: json.load(open(w.data + "/settings.json", encoding="utf8")).get(key)
    try:
        w.click("Show the terminals", "Open PowerShell"), says("PS C:")
        enter("$n = 'first'; 'is-' + $n"), says("is-first")
        w.click("Split right (Ctrl+Shift+D)", wait=1500)
        check("a second terminal beside it", until(lambda: "is-first" not in w.terminal() and "PS C:" in w.terminal()))
        enter("$n = 'second'; 'is-' + $n"), says("is-second")
        w.do("key ctrl-shift-e", "wait 1500"), enter("$n = 'third'; 'is-' + $n")
        check("a third below, by keyboard", says("is-third")), w.shot("three")
        w.do("key ctrl-shift-right", "wait 300"), enter("'now-' + $n")
        check("the keyboard goes around", says("now-first"), w.terminal())
        w.do("key ctrl-+", "wait 200", "key ctrl-+", "wait 400")
        check("larger letters", w.has("Letters 15") and kept("terminal_size") == 15, kept("terminal_size"))
        w.do("key ctrl-0", "wait 300")
        check("the usual size again", w.has("Letters 13"))
        enter("Write-Host -ForegroundColor Red red; Write-Host -ForegroundColor Green green; Write-Host -ForegroundColor Cyan cyan")
        w.click("Go to Settings", wait=500), w.shot("settings"), w.do("scroll 850 300 0 -430", "wait 300")
        for name in ("Black", "Dracula", "VS Code Dark"):
            w.click(f"Terminal colours {name}", wait=500), w.shot("colours-" + name.replace(" ", "-"))
        check("the colours are kept", kept("terminal_theme") == "VS Code Dark", kept("terminal_theme"))
        home = wins()[0]["id"]
        w.click("Move to own window", wait=1800)
        check("it has a window of its own", len(wins()) == 2, wins())
        own = [x["id"] for x in wins() if x["id"] != home][0]
        w.do(f"target {own}", "wait 300"), w.shot("own-window")
        enter("'out-' + $n")
        check("what ran in it goes on there", says("out-first"), w.terminal())
        w.do("key ctrl-shift-w", "wait 700"), enter("'left-' + $n")
        check("closing one leaves the others", says("left-second") or says("left-third", 2), w.terminal())
        w.do('click label:"Put back"', f"target {home}", "wait 900")
        enter("'back-' + $n")
        check("and back in the panel", len(wins()) == 1 and (says("back-second") or says("back-third", 2)), w.terminal()), w.shot("back")
        w.do("key ctrl-shift-w", "wait 500", "key ctrl-shift-w", "wait 500")
        check("closing the last closes the tab", w.has("Open PowerShell"))
    finally:
        w.close(), clear(w.data)


def places():
    """Folders on the left side, dragging into them, removing them, and the search."""
    remote = lambda id, name, kind, host: {"id": id, "name": name, "kind": kind, "host": host, "port": 22, "user": "anna"}
    w = Window(shots="places", settings={"connections": [remote("1", "Web server", "ssh", "web.example.com"), remote("2", "Office PC", "rdp", "office.example.com"), remote("3", "Mail server", "ssh", "mail.example.com")]})
    kept = lambda: json.load(open(w.data + "/settings.json", encoding="utf8"))
    ids = lambda: {f["name"]: f["id"] for f in kept()["folders"]}
    try:
        for name in ("Contoso", "Fabrikam"):
            w.click("Add folder", wait=600), w.do(f'type "{name}"', "wait 200"), w.click("Save folder", wait=500)
        check("folders are made", sorted(ids()) == ["Contoso", "Fabrikam"], ids())
        drag = lambda a, b: w.do(f'drag label:"{a}" label:"{b}" steps=8 duration=300', "wait 500")
        drag("Go to Web server", "Folder Contoso"), drag("Go to Office PC", "Folder Contoso"), w.shot("dragged")
        check("dragged into a folder", kept()["placed"] == {"remote:1": ids()["Contoso"], "remote:2": ids()["Contoso"]}, kept()["placed"])
        drag("Folder Fabrikam", "Folder Contoso"), drag("Go to Mail server", "Folder Fabrikam"), w.shot("nested")
        inside = {f["name"]: f["parent"] for f in kept()["folders"]}
        check("a folder in a folder", inside == {"Contoso": "", "Fabrikam": ids()["Contoso"]}, inside)
        drag("Folder Contoso", "Folder Fabrikam")
        check("but not in itself", {f["name"]: f["parent"] for f in kept()["folders"]} == inside)
        drag("Go to Web server", "New SSH connection")
        check("dragged out again", "remote:1" not in kept()["placed"], kept()["placed"])
        w.do('click label:"Folder Fabrikam" right', "wait 500"), w.shot("menu"), w.click("Rename folder", wait=600)
        w.do("key ctrl-a", 'type "Northwind"', "wait 200", "key enter", "wait 500")
        check("renamed", "Northwind" in ids(), ids())
        w.click("Folder Contoso")
        check("folded in", not w.has("Go to Office PC") and w.has("Go to Web server"))
        search = lambda text: w.do('click label:"Search everything"', "key ctrl-a", f'type "{text}"', "wait 400")
        search("office"), w.shot("search")
        check("a remote desktop is found, also in a closed folder", w.has("Found Office PC"))
        search("contoso")
        check("and by the folder's name", w.has("Found Office PC") and w.has("Found Mail server") and not w.has("Found Web server"))
        search("backups kept"), w.shot("search-setting"), w.do("key enter", "wait 700"), w.shot("setting")
        check("a setting is found, and shown", w.has("Restore defaults") and not w.has("Found Backups kept per VM"))
        search("zzz"), w.do("key ctrl-a", "key backspace", "wait 300")
        w.click("Folder Contoso"), w.do('click label:"Folder Contoso" right', "wait 500"), w.click("Remove folder", wait=600)
        w.click("Confirm Remove folder")
        check("not removed without the code", "Contoso" in ids())
        w.do('type "4820"', "wait 200"), w.shot("remove"), w.click("Confirm Remove folder")
        check("nor with a wrong one", "Contoso" in ids())
        w.do("key ctrl-a"), w.sure("Remove folder"), w.shot("removed")
        now = kept()
        check("removed, and what was in it is kept", list(ids()) == ["Northwind"] and len(now["connections"]) == 3 and now["folders"][0]["parent"] == "" and now["placed"] == {"remote:3": ids()["Northwind"]}, now["placed"])
        check("all still there", all(w.has(f"Go to {n}") for n in ("Web server", "Office PC", "Mail server")))
    finally:
        w.close(), clear(w.data)


def full():
    """Fullscreen: in and out with the button, the shortcut and the tab at the top."""
    w = Window(shots="full")
    windows = lambda: w.do("windows")["windows"]
    screen = lambda: vm.run("DISPLAY=:0 xrandr | grep -oP 'current \\K[0-9]+ x [0-9]+'")
    try:
        w.do('click label:"New VM" nth=1', "wait 600"), w.click("Create VM", wait=1500)
        name = os.listdir(w.data + "/VMs")[0]
        w.click("Start", wait=300)
        vm = w.inside(name).until("running")
        w.click(f"Go to {name}", wait=1500)
        main, before = windows()[0]["id"], screen()
        w.click("Fullscreen", wait=2500)
        check("a window of its own", len(windows()) == 2, windows())
        w.do(f"target {windows()[-1]['id']}", "wait 300"), w.shot("open")
        check("the tab shows at first", w.has("Leave fullscreen"))
        w.do("move 700 500", "wait 400"), w.shot("folded")
        check("and folds", w.has("Fullscreen tab") and not w.has("Leave fullscreen"))
        check("the VM gets the size of the whole display", until(lambda: screen() != before), (before, screen()))
        w.do(f"move {windows()[-1]['width'] / 2:.0f} 4", "wait 500"), w.shot("tab")
        check("it unfolds under the pointer", w.has("Leave fullscreen") and w.has("Ctrl+Alt+Del"))
        w.click("Leave fullscreen", wait=1200), w.do(f"target {main}", "wait 500"), w.shot("back")
        check("back in the window", len(windows()) == 1 and w.has("Fullscreen"), windows())
        w.do("key ctrl-alt-enter", "wait 1500")
        check("the shortcut goes in", len(windows()) == 2)
        w.do(f"target {windows()[-1]['id']}", "key ctrl-alt-enter", "wait 1200", f"target {main}")
        check("and out", len(windows()) == 1)
        w.click("Go to Workspace", f"Pop out {name}", wait=1500), w.do(f"target {windows()[-1]['id']}", "wait 300")
        w.click("Fullscreen", wait=1200), w.shot("own")
        check("a window of its own goes too", w.has("Leave fullscreen"))
        w.do("key ctrl-alt-enter", "wait 1000"), w.shot("own-back")
        check("and stays a window", len(windows()) == 2 and w.has("Put back"))
        vm.ask("shutdown"), until(lambda: not glob.glob(w.data + "/run/*/vm.sock"), 40)
    finally:
        w.close(), clear(w.data)


def linux():
    """The small Linux VM for terminals."""
    w = Window(shots="linux")
    says = lambda text, most=20: until(lambda: text in w.terminal(), most)
    try:
        w.click("Show the terminals", "Open Linux"), w.do("wait 2000"), w.shot("making")
        began = time.time()
        check("the small Linux VM is made and opens", says("lxqt@", 150), f"{time.time() - began:.0f} s {w.terminal()}")
        w.do("wait 500"), w.shot("open")
        w.do("""type "free -m | awk '/Mem/{print $3}'; pgrep -c Xorg; echo end" """.strip(), "key enter")
        check("without a desktop", says("| 0 | end"), w.terminal())
        print(open(glob.glob(w.folder("Linux terminal") + "/logs/apps.log")[0], encoding="utf8").read()[-600:])
        w.click("Go to Overview"), w.shot("overview")
    finally:
        w.close(), clear(w.data)


def first():
    """A PC with nothing but the engine: opening a Linux terminal gets Alpine
    from its own server and makes the terminal system."""
    data = tempfile.mkdtemp(prefix="mm-")
    images = data + "/Systems"
    os.makedirs(images)
    subprocess.run(["cmd", "/c", "mklink", "/J", os.path.normpath(images + "/engine-test"), os.path.normpath(runner.ENGINE)], check=True, stdout=subprocess.DEVNULL)
    with open(images + "/system.json", "w") as f:
        json.dump({"engine": "test"}, f)
    w = Window(data=data, shots="first", settings={"image_folder": os.path.normpath(images), "iso_folder": os.path.normpath(data + "/ISO files")})
    name = "Linux terminal"
    try:
        start = time.time()
        w.click("Show the terminals", "Open Linux", wait=1500), w.shot("getting")
        assert until(lambda: os.path.exists(data + "/ISO files"), 15), "it does not start"
        made = until(lambda: os.path.exists(images + "/images.json") and "alpine" in open(images + "/images.json").read(), 150)
        check("it gets Alpine and makes its system", made, f"{time.time() - start:.0f} s, {os.listdir(images)}")
        if not made:
            w.shot("failed")
            return
        until(lambda: os.path.exists(w.folder(name) + "/vm.json"), 30)
        vm = w.inside(name)
        vm.until("running", 60)
        check("a terminal is there", until(lambda: "%" in w.terminal() or "$" in w.terminal(), 30), f"{time.time() - start:.0f} s: {w.terminal()[-200:]!r}")
        w.shot("terminal")
        check("it is Alpine, under its own name", vm.run("cat /etc/hostname; cat /etc/alpine-release").startswith("linux-terminal"), vm.run("cat /etc/alpine-release"))
        until(lambda: w.saved(name)["given"]["network"], 20)
        web = "curl -s -o /dev/null -m 10 -w '%{http_code}' "
        check("IPv4 and IPv6 reach the internet", vm.run(web + "-4 https://dl-cdn.alpinelinux.org/alpine/") == "200" and vm.run(web + "-6 https://deb.debian.org/") == "200", vm.run("ip -br a"))
        check("the local network is out of reach", vm.run("curl -s -m 4 http://192.168.1.1/; echo $?").splitlines()[-1] != "0")
        size = os.path.getsize(glob.glob(images + "/alpine-*.qcow2")[0]) / 1e6
        check("nothing is left of making it", not os.path.exists(images + "/making-alpine") and size < 200, f"{size:.0f} MB")
        vm.ask("update"), time.sleep(1)
        check("it updates", until(lambda: not vm.status.get("task") and w.saved(name)["updated"], 60), vm.status)
        check("nothing went wrong", not vm.status.get("error"), vm.status.get("error"))
        vm.ask("shutdown"), until(lambda: not glob.glob(data + "/run/*/vm.sock"), 40)
        w.click("Go to Settings"), w.do("scroll 700 500 0 -2600", "wait 500"), w.shot("settings")
    finally:
        w.close()
        subprocess.run(["powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process -Filter \"Name='microman.exe'\" | Where-Object { $_.CommandLine -like '*--run-vm*" + os.path.basename(data) + "*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }"])
        time.sleep(1)
        os.rmdir(images + "/engine-test")
        clear(data)


def ssh():
    """The credential store and SSH connections, with a server of our own."""
    port, online = 20000 + os.getpid() % 20000, tempfile.mkdtemp(prefix="mm-online-")
    pc, home = tempfile.mkdtemp(prefix="mm-pc-"), tempfile.mkdtemp(prefix="mm-home-")
    os.makedirs(home + "/Documents"), open(home + "/Documents/notes.txt", "w").write("from the server"), open(pc + "/up.txt", "w").write("from the PC"), os.makedirs(pc + "/down")
    choose = lambda path: open(pc + "/chosen", "w", encoding="utf8").write(path.replace("/", "\\"))
    w = Window(shots="ssh", MICROMAN_TEST_ONLINE=online, MICROMAN_TEST_CHOOSE=pc + "/chosen")
    server = subprocess.Popen([APP, "--test-ssh-server", str(port)], stdin=subprocess.PIPE, env={**os.environ, "MICROMAN_TEST_SFTP": home})
    menu = lambda file, *then: (w.do(f'click label:"File {file}" right', "wait 400"), [w.click(t, wait=900) for t in then])
    says = lambda text, most=20: until(lambda: text in w.terminal(), most)
    enter = lambda text: w.do(f'type "{text}"', "key enter", "wait 300")
    field = lambda label, text: w.do(f'click label:"{label}"', "key ctrl-a", f'type "{text}"', "wait 100")
    store = online + "/Microman credentials"
    try:
        w.click("Go to Credentials", wait=600), w.shot("places")
        check("it asks whether to use the online folder", w.has("Use this: OneDrive") and w.has("Use this: This PC only") and not os.listdir(online))
        w.click("Use this: OneDrive", "Use a PIN", wait=700), w.do('type "2468"', 'click label:"The same again"', 'type "2468"', "key enter", "wait 1800"), w.shot("recovery")
        w.click("I have kept it", wait=600)
        check("the store is made there", os.path.exists(store + "/vault.json") or os.listdir(store), os.listdir(store))
        w.click("New credential", wait=600)
        field("Name", "Server admin"), field("User name", "anna"), field("Password", "Sommar-2026"), w.click("Make a new key", wait=500), w.shot("credential")
        w.click("Save credential", wait=600), w.shot("credentials")
        text = b"".join(open(store + "/" + f, "rb").read() for f in os.listdir(store))
        check("nothing in the files can be read", b"anna" not in text and b"Sommar" not in text and b"ssh-ed25519" not in text and len(os.listdir(store)) == 2, os.listdir(store))
        w.click("New SSH connection", wait=600)
        field("Address", f"127.0.0.1:{port}"), field("Name", "Test server"), w.shot("new-connection"), w.click("Save connection", wait=600)
        w.click("Connect", wait=500)
        check("an unknown server's key is shown", says("Type yes to trust it"), w.terminal())
        w.shot("trust"), enter("yes")
        check("then it asks for a user", says("User name:"), w.terminal())
        enter("anna")
        check("and for a password, which is not shown", says("Password for anna:"), w.terminal())
        enter("wrong")
        check("a wrong password is refused", says("did not accept"), w.terminal())
        enter("Sommar-2026")
        check("the right one opens a shell", says("Welcome anna"), w.terminal())
        enter("hej")
        check("both directions work", says("you said hej"), w.terminal())
        w.shot("connected")
        saved = lambda: json.load(open(w.data + "/settings.json", encoding="utf8"))["connections"][0]
        check("the server's key is kept", saved()["host_key"].startswith("ssh-"), saved())
        check("no secret is in the settings", "Sommar" not in open(w.data + "/settings.json", encoding="utf8").read())
        w.click("Show the files", wait=1200), w.shot("files")
        check("the server's files show beside the terminal, without another login", w.has("File Documents"))
        w.click("File Documents", wait=900)
        choose(pc + "/up.txt"), menu("Documents", "Upload files here"), choose(pc + "/down"), menu("Documents", "Download"), w.shot("moved")
        check("up and down over SSH", open(home + "/Documents/up.txt").read() == "from the PC" and open(pc + "/down/Documents/notes.txt").read() == "from the server", os.listdir(pc + "/down"))
        menu("notes.txt", "Edit"), w.do("click 700 200", "key ctrl-a", 'type "changed here"', "wait 300"), w.click("Save", wait=900), w.shot("edited"), w.click("Close file", wait=500)
        check("a file there is edited", open(home + "/Documents/notes.txt").read() == "changed here")
        w.click("Close terminal Test server", wait=1500), w.shot("no-terminal")
        check("without the terminal its files are gone", not w.has("File Documents") and w.has("Show files"))
        w.do("scroll 700 330 0 -900", "wait 300"), w.click("Choose a credential", wait=500), w.shot("choose"), w.do("key down", "key down", "key enter", "wait 500"), w.shot("chosen")
        w.click("Show files", wait=1500), w.shot("quiet")
        check("files need no terminal", w.has("File Documents") and not w.has("Close terminal Test server"))
        w.click("Connect", wait=800)
        check("the stored login needs no questions", says("Welcome anna"), w.terminal())
        w.do("key ctrl-shift-l"), w.click("Go to Credentials", "Lock now", wait=500), w.shot("locked")
        check("a locked store hides the files", not w.has("File Documents"))
        check("a locked store hides its terminals", w.has("Unlock the credential store") and not w.has("Terminal tab nothing"))
        server.kill(), server.wait()
        server2 = subprocess.Popen([APP, "--test-ssh-server", str(port)], stdin=subprocess.PIPE)
        try:
            w.do('click label:"Close terminal Test server"', "wait 300"), w.click("Go to Test server", wait=400), w.click("Connect", wait=800), w.shot("unlock")
            w.do('type "2468"', "key enter", "wait 1500")
            check("another key than before is refused", until(lambda: w.has("Ended: 127.0.0.1 has another key than before"), 10), w.terminal())
            w.shot("refused")
        finally:
            server2.kill()
    finally:
        server.kill(), w.close(), clear(w.data), clear(online), shutil.rmtree(pc), shutil.rmtree(home)


def update():
    """A new version from a release page of our own: a damaged one, then a good one that replaces the program."""
    import hashlib, http.server
    global APP
    box, was = tempfile.mkdtemp(prefix="mm-update-"), APP
    APP = box + "/microman.exe"
    shutil.copy(was, APP)
    old = open(APP, "rb").read()
    new, page = old + b"a newer version", {"sum": "0" * 64, "tag": "v0.0.1"}

    class Page(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            at = f"http://127.0.0.1:{self.server.server_port}/new.exe"
            answer = {"tag_name": page["tag"], "body": "What is new: everything.", "assets": [{"name": "microman.exe", "size": len(new), "digest": "sha256:" + page["sum"], "browser_download_url": at}]}
            data = new if self.path == "/new.exe" else json.dumps(answer).encode()
            self.send_response(200), self.send_header("Content-Length", str(len(data))), self.end_headers(), self.wfile.write(data)

        def log_message(self, *a):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    find = "Get-CimInstance Win32_Process -Filter \"Name='microman.exe'\" | Where-Object { $_.ExecutablePath -like '*%s*' } | ForEach-Object { " % os.path.basename(box)
    ask = lambda what: subprocess.run(["powershell", "-NoProfile", "-Command", find + what + " }"], capture_output=True, text=True).stdout.split()
    w = Window(shots="update", MICROMAN_TEST_RELEASES=f"http://127.0.0.1:{server.server_port}/latest")
    try:
        w.do("wait 6500"), w.click("Go to Settings")
        check("the same version is not offered", not w.has("Update to 9.0.0"))
        page["tag"] = "v9.0.0"
        w.click("Check now")  # Only scrolls to it.
        w.click("Check now", wait=1500), w.shot("offered")
        check("a newer one is offered", w.has("Update to 9.0.0"))
        w.click("Update to 9.0.0", wait=700), w.shot("question"), w.click("Update and restart", wait=3000), w.shot("damaged")
        check("a damaged download changes nothing", w.p.poll() is None and open(APP, "rb").read() == old and os.listdir(box) == ["microman.exe"], os.listdir(box))
        page["sum"] = hashlib.sha256(new).hexdigest()
        w.click("Check now", wait=1500), w.click("Update to 9.0.0", wait=700)
        w.p.stdin.write('click label:"Update and restart"\n'), w.p.stdin.flush()
        check("the old one ends", until(lambda: w.p.poll() is not None, 25))
        check("the new one is in its place", open(APP, "rb").read() == new)
        check("and runs", until(lambda: len(ask("$_.ProcessId")) == 1, 15), ask("$_.ProcessId"))
        check("nothing is left over", until(lambda: os.listdir(box) == ["microman.exe"], 10), os.listdir(box))
    finally:
        server.shutdown(), ask("Stop-Process -Id $_.ProcessId -Force"), w.close(), time.sleep(.5), clear(w.data), clear(box)
        APP = was


def rdp():
    """Remote desktops, with the test server of the library: certificate, login, tile, input, passkey question, end."""
    exe = max(glob.glob(ROOT + "/build/rdp-target/debug/deps/passkeys-*.exe"), key=os.path.getmtime)
    server = subprocess.Popen([exe, "by_hand", "--ignored", "--nocapture"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf8")
    lines = []
    threading.Thread(target=lambda: lines.extend(iter(server.stdout.readline, "")), daemon=True).start()
    heard = lambda text, most=10: until(lambda: any(text in l for l in lines), most)
    assert heard("port "), lines
    port, fingerprint = next(l for l in lines if l.startswith("port ")).split()[1:]
    w = Window(shots="rdp")
    home, ssh_port = tempfile.mkdtemp(prefix="mm-home-"), 40000 + os.getpid() % 20000
    os.makedirs(home + "/Desktop files")
    files = subprocess.Popen([APP, "--test-ssh-server", str(ssh_port)], stdin=subprocess.PIPE, env={**os.environ, "MICROMAN_TEST_SFTP": home})
    saved = lambda: json.load(open(w.data + "/settings.json", encoding="utf8"))["connections"][0]
    field = lambda label, text: w.do(f'click label:"{label}"', "key ctrl-a", f'type "{text}"', "wait 100")
    def log_in(password):
        w.click("Connect", wait=500), field("User name", "test-user"), field("Password", password)
    try:
        w.click("New remote desktop", wait=500), field("Address", f"127.0.0.1:{port}"), field("Name", "Office PC"), w.shot("form"), w.click("Save connection", wait=500), w.shot("page")
        check("it is kept as a remote desktop", saved()["kind"] == "rdp" and saved()["port"] == int(port) and not saved()["passkeys"], saved())
        log_in("wrong"), w.shot("login"), w.click("Log in", wait=1500), w.shot("trust")
        check("the certificate is asked about first", w.has("Trust and connect") and not saved()["host_key"])
        w.do("key enter", "wait 300")
        check("a key does not trust it by accident", w.has("Trust and connect") and not saved()["host_key"])
        w.click("Cancel", wait=1500), w.click("Go to Office PC"), w.shot("refused")
        check("a no ends it", w.has("Connect") and not saved()["host_key"])
        log_in("wrong"), w.click("Log in", wait=1500), w.click("Trust and connect", wait=2500), w.click("Go to Office PC"), w.shot("wrong")
        check("the certificate is kept, and a wrong password ends it", saved()["host_key"] == fingerprint and w.has("Connect") and not w.has("Disconnect"))
        log_in("made-up-Pässword"), w.click("Log in", wait=2500), w.shot("connected")
        check("the right one shows the desktop on the workspace", w.has("Fill the page with Office PC") and w.has("Pop out Office PC"))
        check("no secret is in the settings", "made-up" not in open(w.data + "/settings.json", encoding="utf8").read())
        w.click("Show the files", wait=600), w.shot("files-offer")
        check("the files of a remote desktop can be asked for", w.has("Show files") and w.has("Use Windows file sharing instead"))
        w.click("Show files", wait=500), until(lambda: w.has("Other login or port"), 25), w.shot("files-failed")
        w.click("Other login or port", wait=500), field("User name for files", "anna"), field("Password for files", "Sommar-2026"), field("SSH port", str(ssh_port)), w.shot("files-login"), w.click("Show files", wait=1500), w.shot("files-key")
        check("the SSH key is asked about first", w.has("Trust and connect") and not w.has("File Desktop files"))
        w.click("Trust and connect", wait=1800), w.shot("files")
        check("its files show beside the desktop", w.has("File Desktop files") and saved()["files_key"].startswith("ssh-"))
        w.click("Hide the files", wait=500)
        w.do("click 700 400", "wait 500", "click 700 400", "wait 500")
        check("the mouse arrives, but not the first click", heard("button: Left, pressed: true", 5) and sum("pressed: true" in l for l in lines) == 1, lines[-6:])
        w.click("Send keys to Office PC", wait=500), w.do('click label:"Send Ctrl+Alt+Del"', "wait 500")
        check("keys arrive", heard("Pressed { code: 29", 5) and heard("Pressed { code: 83", 5), lines[-8:])
        server.stdin.write("passkey\n"), server.stdin.flush(), w.do("wait 2500"), w.shot("passkey-off")
        check("a passkey is not even offered unless switched on", not w.has("Continue") and not heard("answer 0x0", 1))
        w.click("Go to Office PC", "Use this PC's passkeys there", "Disconnect", wait=700)
        w.click("Show the files", wait=500)
        check("it can be ended, and its files go with it", w.has("Connect") and not w.has("Disconnect") and not w.has("File Desktop files")), w.click("Hide the files", wait=300)
        log_in("made-up-Pässword"), w.click("Log in", wait=2500)
        server.stdin.write("passkey\n"), server.stdin.flush()
        check("a passkey is asked about", until(lambda: w.has("Refuse all from this connection"), 10)), w.do("wait 700"), w.shot("passkey")
        w.click("Refuse all from this connection", wait=500)
        check("a no reaches the server", heard("answer 0x", 5), lines[-4:])
        n = len([l for l in lines if l.startswith("answer")])
        server.stdin.write("passkey\n"), server.stdin.flush()
        check("and the next is refused without a question", until(lambda: len([l for l in lines if l.startswith("answer")]) > n, 10) and not w.has("Continue"))
        w.click("Go to Workspace", "Pop out Office PC", wait=1500), w.shot("popped")
        check("it has a window of its own", w.has("Office PC: own window"))
        server.stdin.write("end\n"), server.stdin.flush()
        check("when the server ends it, the tile goes", until(lambda: not w.has("Office PC: own window"), 10)), w.click("Go to Office PC"), w.shot("ended")
    finally:
        server.kill(), files.kill(), w.close(), clear(w.data), shutil.rmtree(home)
        print("   the server:", "".join(lines)[-1500:])


def notes():
    """Notes: writing with the keyboard and the buttons, pasting, folders, and the encrypted files."""
    from PIL import Image, ImageDraw
    online, box = tempfile.mkdtemp(prefix="mm-online-"), tempfile.mkdtemp(prefix="mm-paste-")
    w = Window(shots="notes", MICROMAN_TEST_ONLINE=online, MICROMAN_TEST_PASTE=box + "/paste", MICROMAN_TEST_NOTE=box + "/note")
    store = online + "/Microman credentials"
    text = lambda: open(box + "/note", encoding="utf8").read().replace("\n", " ")
    said = lambda what: until(lambda: text().startswith(what), 3) or print("   it says:", text()[:300])
    picture = Image.new("RGB", (640, 260), (40, 90, 160))
    ImageDraw.Draw(picture).rectangle((60, 60, 300, 200), fill=(240, 200, 60)), picture.save(box + "/shot.png")
    open(box + "/Plan 2026.txt", "w").write("the secret plan")
    paste = lambda what: (open(box + "/paste", "w", encoding="utf8").write(what), w.do("key ctrl-v", "wait 900"))
    files = lambda: [f for f in (os.listdir(store + "/notes") if os.path.isdir(store + "/notes") else [])]
    try:
        w.click("Go to Notes", wait=600), w.shot("no-store")
        w.click("Make the store", "Use this: OneDrive", "Use a PIN", wait=700), w.do('type "2468"', 'click label:"The same again"', 'type "2468"', "key enter", "wait 1800"), w.click("I have kept it", "Go to Notes", wait=600), w.shot("empty")
        w.click("New folder"), w.do('type "Work/Servers"', "key enter", "wait 400")
        check("folders are made", w.has("Folder Work") and w.has("Folder Servers"))
        w.click("New note in Servers", wait=600), w.do('type "Installing the PAW"', "wait 200", "click 900 400", "wait 200")
        w.do('type "# Steps"', "key enter", 'type "First "', "key ctrl-b", 'type "back up"', "key ctrl-b", 'type " all."', "key enter", "wait 200")
        check("signs and keys become what they mean", said("# Steps  First **back up** all."))
        w.do('type "- one"', "key enter", 'type "two"', "key enter", "key tab", 'type "deeper"', "key enter", "key enter", "key enter", 'type "[] check this"', "key enter", "key enter", "wait 200"), w.shot("lists")
        check("lists work with Enter and Tab", said("# Steps  First **back up** all.  - one - two     - deeper - [ ] check this"))
        w.click("Done: check this")
        check("a task can be ticked", said("# Steps  First **back up** all.  - one - two     - deeper - [x] check this"))
        w.do("key ctrl-end")
        w.do('type "```"', "key enter", 'type "echo * hi"', "key enter", "key enter", "wait 200")
        paste("picture " + box + "/shot.png"), paste("files " + box + "/Plan 2026.txt")
        w.do("key ctrl-end", 'type "The end åäö"', "wait 300"), paste("text  and https://example.com")
        w.do("wait 700"), w.shot("written")
        check("a picture and a document are in it", w.has("Save a copy of Plan 2026.txt") and "![Screenshot " in text() and len(files()) == 4, files())
        w.do("key ctrl-z", "key ctrl-z", "wait 200"), w.do("key ctrl-y", "key ctrl-y", "wait 200")
        w.do("key ctrl-home", "key shift-end", "wait 200"), w.shot("selected"), w.click("Italic")
        check("the buttons change what is chosen", said("# *Steps*"))
        w.do("key right", "key backspace", "key backspace", 'type "p"', "key ctrl-z", "key ctrl-z", "key ctrl-z", "key ctrl-z", "wait 200")
        check("undo goes back step by step", said("# Steps  First"))
        w.do("click 900 330", "wait 200", "key up", "key down", "key home", 'type "X"', "wait 300"), w.shot("clicked")
        w.click("Undo", wait=1500)
        w.click("New note", wait=400), w.do('type "Shopping"', "wait 1400"), w.shot("two")
        check("both are in the list", w.has("Note Shopping") and w.has("Note Installing the PAW"))
        w.do('click label:"Search notes"', 'type "deeper"', "wait 300")
        check("the search looks into the text", w.has("Note Installing the PAW") and not w.has("Note Shopping"))
        w.do("key ctrl-a", "key backspace", "wait 200")
        data = b"".join(open(store + "/notes/" + f, "rb").read() for f in files())
        names = " ".join(files())
        check("nothing in the files can be read", not any(s in data for s in (b"PAW", b"Steps", b"secret plan", b"PNG", b"Work")) and "Plan" not in names, files())
        w.click("Lock notes", wait=600), w.shot("locked")
        check("they lock with the store", not w.has("Note Shopping") and w.has("Unlock the credential store"))
        w.click("Unlock the credential store", wait=600), w.do('type "2468"', "key enter", "wait 1800"), w.click("Note Installing the PAW", wait=1200), w.shot("again")
        check("and are all there afterwards", said("# Steps  First **back up** all.  - one - two     - deeper - [x] check this") and "![Screenshot " in text())
        w.click("Delete note", wait=700), w.sure("Delete note")
        check("a note goes with its files", len(files()) == 2, files())
        w.shot("deleted")
    finally:
        w.close(), clear(w.data), clear(online), clear(box)


def programs():
    """MCP: a credential made with the mouse, a real VM used with it, and what it may not do."""
    import base64, io, threading, urllib.request, urllib.error
    from PIL import Image
    box = tempfile.mkdtemp(prefix="mm-pass-")
    port = 21000 + os.getpid() % 20000
    w = Window(shots="programs", MICROMAN_TEST_PASS=box + "/pass", settings={"mcp_port": port})
    def send(method, params={}, token=None):
        m = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}
        q = urllib.request.Request(f"http://127.0.0.1:{port}/mcp", json.dumps(m).encode(), {"Authorization": "Bearer " + (token or key), "Content-Type": "application/json"})
        try:
            return json.load(urllib.request.urlopen(q, timeout=100))["result"]
        except urllib.error.HTTPError as e:
            return {"code": e.code}
    def tool(name, **a):
        r = send("tools/call", {"name": name, "arguments": {"vm": "Robot", **a} if name != "list_vms" else a})
        return r if "code" in r else (not r["isError"], r["content"][0].get("text") or r["content"][0])
    def answered(button, name, **a):
        """The same, while the user is asked."""
        got = []
        t = threading.Thread(target=lambda: got.append(tool(name, **a)))
        t.start()
        asked = until(lambda: w.has(button), 10)
        w.do("key enter", "key space", "wait 300")
        early = bool(got)
        w.shot("asked-" + name), w.do("wait 500"), w.click(button, wait=300), t.join(60)
        check("a key does not answer by accident", not early, got)
        return asked and bool(got) and got[0]
    try:
        w.do('click label:"New VM" nth=1', "wait 600"), w.click("System"), w.do('click label:"Optional, such as PAW contoso"', 'type "Robot"', "wait 300"), w.click("Create VM", wait=1500)
        until(lambda: os.path.exists(w.folder("Robot") + "/vm.json"))
        w.click("Go to Program access", wait=500), w.shot("off")
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{port}/mcp", timeout=3)
            listens = True
        except urllib.error.HTTPError:
            listens = True
        except OSError:
            listens = False
        check("nothing listens until it is switched on", not listens)
        w.click("Access for programs", "New credential", wait=600), w.do('type "Test robot"', "wait 200"), w.click("Robot", "Mouse and keyboard", "Run commands", "Read files", "Change files", "Start and shut down", "1 hour", wait=150), w.shot("form")
        w.click("Make credential", wait=700), w.shot("fresh")
        key = open(box + "/pass").read()
        saved = open(w.data + "/settings.json", encoding="utf8").read()
        check("the credential itself is not kept", key.startswith("mm_") and len(key) > 40 and key not in saved)
        w.click("I have kept it")
        check("another credential is refused", send("ping", token=key[:-1] + "!") == {"code": 401} and send("ping") == {})
        check("it lists only its VM", json.loads(tool("list_vms")[1])[0]["name"] == "Robot", tool("list_vms"))
        check("other VMs are not told of", tool("screenshot", vm="Secret") == (False, "The credential does not include a VM named Secret"))
        no = answered("Refuse", "start_vm")
        check("the user can say no", no == (False, "The user said no") and not glob.glob(w.data + "/run/*/vm.sock"), no)
        yes = answered("Allow once", "start_vm")
        check("and yes", yes == (True, "Done"), yes)
        until(lambda: json.loads(tool("list_vms")[1])[0]["files"], 150), w.do("wait 4000")
        ok, picture = tool("screenshot")
        image = Image.open(io.BytesIO(base64.b64decode(picture["data"])))
        image.save(SHOTS + "/programs/seen.png")
        check("a program sees the desktop", ok and image.width >= 640 and len(image.convert("L").getcolors(256) or range(999)) > 20, image.size)
        # The rest without questions.
        w.click("Edit Test robot", "Ask me first", "Save", wait=500)
        check("commands run", tool("run_command", command="echo \"$((6*7))\" 'å'; id -un; exit 3") == (True, "42 å\nlxqt\n\n[exit code 3]"), tool("run_command", command="echo \"$((6*7))\" 'å'; id -un; exit 3"))
        slow = time.time()
        check("a long one is stopped", "stopped" in tool("run_command", command="sleep 30", seconds=1)[1] and time.time() - slow < 10)
        check("files are written and read", tool("write_file", path="/home/lxqt/a b.txt", text="hej å\n") == (True, "Done") and tool("read_file", path="/home/lxqt/a b.txt") == (True, "hej å\n"), tool("list_files", path="/home/lxqt"))
        check("nothing is replaced by accident", not tool("write_file", path="/home/lxqt/a b.txt", text="x")[0] and tool("write_file", path="/home/lxqt/a b.txt", text="x", overwrite=True)[0])
        tool("run_command", command="DISPLAY=:0 setsid -f qterminal >/tmp/qt.log 2>&1"), time.sleep(6)
        tool("move_mouse", x=640, y=400)
        full = lambda name: open(SHOTS + f"/programs/{name}.png", "wb").write(base64.b64decode(tool("screenshot")[1]["data"]))
        print("   ", tool("run_command", command="cat /tmp/qt.log; pgrep -a qterminal")), full("terminal")
        hard = "a@b.c ~/{x}[y] \\ | <> \"q\" é ü ñ åäö ÅÄÖ $5 €"
        tool("type_text", text="cat > /tmp/typed <<'E'\n" + hard + "\nE\n"), time.sleep(3)
        got = tool("read_file", path="/tmp/typed")
        check("typing works, also odd letters", got == (True, hard + "\n"), got), full("after")
        open(SHOTS + "/programs/typed.png", "wb").write(base64.b64decode(tool("screenshot", region=[0, 0, 640, 400])[1]["data"]))
        tool("press_keys", keys=["ctrl", "d"])
        check("places outside the screen are refused", tool("click", x=5000, y=5) == (False, "This place is not on the screen"))
        w.click("Go to Program access", wait=500), w.shot("log")
        text = open(glob.glob(w.data + "/logs/programs-*.jsonl")[0], encoding="utf8").read()
        check("the log has it all, but not what was typed", "Secret" in text and "sleep 30" in text and "The user said no" in text and "letters" in text and "ñ" not in text)
        bridge = subprocess.run([APP, "--mcp"], input=json.dumps({"jsonrpc": "2.0", "id": 5, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}}) + "\n" + json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n", capture_output=True, text=True, timeout=20, env={**os.environ, "MICROMAN_DATA": w.data, "MICROMAN_CREDENTIAL": key})
        check("programs that only start programs can use it", json.loads(bridge.stdout)["result"]["protocolVersion"] == "2025-11-25", (bridge.stdout, bridge.stderr))
        w.click("Edit Test robot", "Run commands", "Save", wait=500)
        check("a right that is taken away is gone at once", not tool("run_command", command="id")[0] and "run_command" not in str(send("tools/list")))
        check("it shuts the VM down", tool("shut_down_vm")[0] and until(lambda: not glob.glob(w.data + "/run/*/vm.sock"), 40))
        w.click("Use Test robot")
        check("a paused one opens nothing", send("ping") == {"code": 401})
        w.click("Use Test robot", "Delete Test robot"), w.sure("Delete credential")
        check("nor does a deleted one", send("ping") == {"code": 401})
    finally:
        w.close(), clear(w.data), clear(box)


def apps():
    """The Apps page: finding, looking at, adding and changing apps."""
    w = Window(shots="apps")
    field = lambda label, text: w.do(f'click label:"{label}"', "key ctrl-a", f'type "{text}"', "wait 100")
    own = lambda: json.load(open(w.data + "/settings.json", encoding="utf8"))["apps"]
    try:
        w.click("Go to Apps", wait=600), w.shot("list")
        w.do('click label:"Search apps, packages or sources"', 'type "vpn"', "wait 300"), w.shot("search")
        check("the list is searched", w.has("App OpenVPN") and not w.has("App LibreOffice"))
        w.do("key ctrl-a", "key backspace", "wait 200"), w.click("Category Browsers"), w.shot("category")
        check("a category shows its apps", w.has("App Firefox ESR") and not w.has("App LibreOffice"))
        w.click("Category All apps"), w.do('click label:"Search apps, packages or sources"', 'type "google chr"', "wait 300"), w.click("App Google Chrome"), w.shot("chrome")
        w.click("Edit app"), field("Setup commands", "google-chrome --version"), w.shot("edit"), w.click("Save app", wait=700), w.shot("changed")
        check("a change is kept", [(a["id"], a["setup"]) for a in own()] == [("chrome", "google-chrome --version")], own())
        w.click("Undo my changes to the app", wait=600), w.sure("Undo changes")
        check("and can be undone", own() == [])
        w.click("All apps", "New app")
        field("Name", "Zed editor"), field("Packages", "Zed!"), w.do("wait 200"), w.shot("wrong")
        w.click("Save app")
        check("a wrong package name is not saved", own() == [])
        field("Packages", "zed"), field("Setup commands", "zed --theme {theme}"), field("Options", "theme: Theme = dark blue"), w.shot("new"), w.click("Save app", wait=700), w.shot("own")
        check("an app of ones own is there", own() and own()[0]["id"] == "zed-editor", own())
        w.click("New VM", "Apps", wait=700), w.do('click label:"Search apps, packages or sources"', 'type "zed"', "wait 300"), w.shot("new-vm")
        check("and can be chosen for a VM", w.has("App Zed editor"))
    finally:
        w.close(), clear(w.data)


def activity():
    """The Activity page, with numbers written for it."""
    import datetime, random
    random.seed(4)
    data, now = tempfile.mkdtemp(prefix="mm-"), datetime.datetime.now()
    names = {"PAW contoso": 9, "PAW fabrikam": 4, "Development": 25}
    for name, much in names.items():
        logs = f"{data}/VMs/{name}/logs"
        os.makedirs(logs)
        open(f"{data}/VMs/{name}/disk.qcow2", "wb").close()
        json.dump({"vm": {"name": name}}, open(f"{data}/VMs/{name}/vm.json", "w"))
        for back in range(7):
            day = (now - datetime.timedelta(days=back)).strftime("%F")
            hours, targets = {}, {}
            for h in range(24 if back else now.hour + 1):
                for t, share in [("github.com", 5), ("deb.debian.org", 3), ("login.microsoftonline.com", 1), ("192.168.1.1", 0)]:
                    d = random.random() * share * much * 1e6 * (1 if 7 < h < 18 else .1)
                    c = {"down": int(d), "up": int(d * random.random() / 4), "connections": 1 + int(share * 3), "blocked": int(share == 0 and random.random() > .7)}
                    if share == 0: c["connections"] = 0
                    for to in (hours.setdefault(str(h), {}), targets.setdefault(t, {})):
                        for k, v in c.items(): to[k] = to.get(k, 0) + v
            alerts = [{"time": int(now.timestamp()) - 600, "target": "192.168.1.1", "detail": "Port scan: tried 15 different ports in a minute", "blocked": True}] if name == "Development" and not back else []
            json.dump({"date": day, "hours": hours, "targets": targets, "alerts": alerts}, open(f"{logs}/stats-{day}.json", "w"))
        with open(f"{logs}/traffic-{now:%F}.jsonl", "w") as f:
            for i in range(20):
                f.write(json.dumps({"time": int(now.timestamp()) - i * 40, "kind": "TCP", "target": "github.com:443", "detail": "140.82.121.4", "blocked": False}) + "\n")
            f.write(json.dumps({"time": int(now.timestamp()) - 600, "kind": "Alert", "target": "192.168.1.1", "detail": "Port scan: tried 15 different ports in a minute", "blocked": True}) + "\n")
    w = Window(data=data, shots="activity")
    try:
        w.click("Go to Activity", wait=1500), w.shot("today"), w.click("7 days", wait=900), w.shot("week")
        w.click("Alerts", wait=400), w.shot("alerts"), w.click("Show in log", wait=600), w.shot("found"), w.click("Log"), w.do("key ctrl-a"), w.shot("log")
        check("the page shows", w.has("Export log"))
    finally:
        w.close(), clear(data)


def templates():
    """The Templates page: examples, files of ones own and mistakes."""
    w = Window(shots="templates")
    folder = w.data + "/Templates"
    try:
        w.click("Go to Templates", wait=600), w.shot("list")
        w.click("Example PAW per customer", wait=500), w.shot("example")
        w.click("Edit template", wait=500), w.shot("editor")
        w.do('click label:"Template name"', "key ctrl-a", 'type "Customers"', "wait 200"), w.click("Save template", wait=800)
        check("an example is saved as a file", os.path.exists(folder + "/Customers.hcl") and "contoso" in open(folder + "/Customers.hcl", encoding="utf8").read(), os.path.isdir(folder) and os.listdir(folder))
        w.click("All templates", wait=600), w.shot("own")
        check("which is in the list, beside the example", w.has("Template Customers") and w.has("Example PAW per customer"))
        open(folder + "/Wrong.hcl", "w").write("vm {")
        w.click("Go to Overview", "Go to Templates", wait=600), w.click("Template Wrong", wait=500), w.shot("mistake")
        w.click("Delete template", wait=700), w.sure("Delete template", 1200)
        check("a file is deleted", os.listdir(folder) == ["Customers.hcl"], os.listdir(folder))
        w.click("New template", wait=500), w.click("All templates", wait=500), w.shot("unsaved")
        check("one that is not saved stays in the list", w.has("Template New template"))
        w.do('click label:"Search templates"', 'type "customers"', "wait 300"), w.shot("search")
        check("the list is searched", w.has("Template Customers") and not w.has("Example Answer file"))
    finally:
        w.close(), clear(w.data)


def login():
    """The login, address and cloud-init fields of a new VM and of one that is there."""
    w = Window(shots="login")
    typed = lambda label, text: w.do(f'click label:"{label}"', "key ctrl-a", f'type "{text}"', "wait 200")
    try:
        w.do('click label:"New VM" nth=0', "wait 800"), w.click("Login and address"), typed("User name in the VM", "Anna"), w.shot("wrong")
        w.click("Create VM", wait=600)
        check("a wrong name is not taken", not os.path.exists(w.data + "/VMs/Debian 13/vm.json") and w.has("User name in the VM"))
        typed("User name in the VM", "anna"), typed("Password in the VM", "Test 123"), typed("Password in the VM again", "Test 123")
        w.click("Ask for the password"), typed("IPv4 address", "10.0.5.20/24"), typed("IPv6 address", "2001:db8::1/64"), w.shot("public")
        w.click("Create VM", wait=600)
        check("a public address is not taken", w.has("IPv6 address"))
        typed("IPv6 address", "fd12::20/64"), w.click("Size and network", "Add adapter", "Add adapter", "Login and address", "Adapter 3")
        typed("IPv4 address", "10.0.5.30/24"), w.shot("same")
        w.click("Create VM", wait=600)
        check("nor the same network twice", w.has("IPv6 address"))
        typed("IPv4 address", "10.0.7.30/24"), w.click("Size and network", "Remove adapter 2"), w.shot("new")
        w.click("Create VM", wait=800)
        name = [n for n in os.listdir(w.data + "/VMs")][0]
        w.inside_of(name), time.sleep(3)
        s = w.saved(name)
        check("a new VM has them", (s["vm"]["user"], s["vm"]["ask"], [(a["ip"], a["ip6"]) for a in s["vm"]["addresses"]], len(s["vm"]["networks"])) == ("anna", True, [("10.0.5.20/24", "fd12::20/64"), ("10.0.7.30/24", "")], 2), s["vm"])
        check("the password is protected", len(s["secret"]) > 100 and "Test 123" not in json.dumps(s))
        check("the summary says that it is not encrypted", w.has("Not encrypted")), w.shot("summary")
        w.click("Go to Overview", wait=500), w.shot("overview")
        check("so does the overview", w.has("Not encrypted"))
        w.click(f"Go to {name}", "Login and setup", wait=700), w.shot("tab")
        w.click("Hardware", wait=500), w.shot("hardware"), w.click("Addresses of adapter 2", wait=500), w.shot("second")
        typed("IPv6 address", "fd13::30/64"), w.click("Adapter 1", wait=300), w.click("Save", wait=800)
        got = [(a["ip"], a["ip6"]) for a in w.saved(name)["vm"]["addresses"]]
        check("an adapter's addresses can be changed", got == [("10.0.5.20/24", "fd12::20/64"), ("10.0.7.30/24", "fd13::30/64")], got)
        before = s["secret"]
        w.click("Go to Overview", f"Go to {name}", "Login and setup", wait=700)  # to the top again
        typed("User name in the VM", "bob"), typed("cloud-init user-data", "#cloud-config"), w.shot("changed"), w.click("Save", wait=800)
        s = w.saved(name)
        check("changes are kept", (s["vm"]["user"], s["vm"]["cloud_init"], s["secret"]) == ("bob", "#cloud-config\n", before), s["vm"])
        w.shot("saved")
    finally:
        w.close(), clear(w.data)


class Mirror:
    """A web server with releases, as Debian's and GitHub's look from here."""
    def __init__(self):
        import http.server
        self.files, self.slow, self.asked = {}, 0, []
        mirror = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                path = self.path.lstrip("/")
                mirror.asked.append(path)
                body = mirror.files.get(path)
                if body is None and (path == "" or path.endswith("/")):
                    names = {f[len(path):].split("/")[0] + ("/" if "/" in f[len(path):] else "") for f in mirror.files if f.startswith(path)}
                    body = "".join(f'<a href="{n}">{n}</a>' for n in names).encode() if names else None
                self.send_response(200 if body is not None else 404)
                self.send_header("Content-Length", str(len(body or b""))), self.end_headers()
                for at in range(0, len(body or b""), 1 << 18):
                    time.sleep(mirror.slow)
                    try:
                        self.wfile.write(body[at:at + (1 << 18)])
                    except OSError:
                        return

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def release(self, version, body, right=True):
        import hashlib
        name = f"{version}/toy-{version}-amd64.iso"
        self.files[name] = body
        self.files[f"{version}/SHA256SUMS"] = f"{hashlib.sha256(body if right else b'x').hexdigest()}  toy-{version}-amd64.iso\n".encode()


def isos():
    """ISO files: sources that can be changed, new releases, downloads, and the guided page. No VM runs."""
    os.environ["MICROMAN_TEST_WEB"] = "1"
    m = Mirror()
    m.release("9.1", b"nine" * 100), m.release("10.2", b"ten!" * (1 << 20))
    m.files["11.0-beta1/toy-11.0-beta1-amd64.iso"] = b"no"
    toy = {"id": "toy", "name": "Toy Linux", "about": "For tests", "os": "apt", "address": f"{m.url}/*/toy-*-amd64.iso", "checksum": "SHA256SUMS", "page": "https://example.com", "virtio": True}
    w = Window(shots="isos", settings={"isos": [toy]})
    folder = w.data + "/ISO files"
    typed = lambda label, text: w.do(f'click label:"{label}"', "key ctrl-a", f'type "{text}"', "wait 200")
    own = lambda: {s["id"]: s for s in json.load(open(w.data + "/settings.json", encoding="utf8"))["isos"]}
    here = lambda: sorted(os.listdir(folder)) if os.path.isdir(folder) else []
    try:
        w.click("Go to ISO files", wait=700), w.shot("list")
        check("nothing is downloaded by itself", not m.asked and here() == [])
        m.slow = .15
        w.click("Download Toy Linux", wait=1200), w.shot("downloading")
        w.click("Stop Toy Linux", wait=1500)
        check("a download can be stopped, and leaves nothing", here() == [], here())
        m.slow = 0
        m.release("10.2", b"ten!" * (1 << 20), right=False)
        w.click("Download Toy Linux", wait=2000), w.shot("wrong-checksum")
        check("a file that does not match its checksum is not kept", here() == [], here())
        m.release("10.2", b"ten!" * (1 << 20))
        w.do("wait 6500")  # The notice lies over the button.
        w.click("Download Toy Linux")
        check("the highest release is downloaded, not the beta", until(lambda: here() == ["toy-10.2-amd64.iso"], 10), here())
        w.do("wait 700"), w.shot("downloaded")
        check("it can be installed", w.has("New VM from Toy Linux"))
        m.release("10.10", b"new." * 500)
        w.click("Check for new releases", wait=2500), w.shot("new-release")
        check("a new release is offered", w.has("Download Toy Linux"))
        w.click("Download Toy Linux")
        check("and downloaded", until(lambda: "toy-10.10-amd64.iso" in here(), 10), here())
        w.do("wait 500"), w.click("Change Debian", wait=500), w.shot("edit")
        typed("ISO address", "ftp://example.com/x.iso"), w.shot("wrong"), w.click("Save ISO source")
        check("a wrong address is not taken", "debian" not in own())
        typed("ISO address", "https://127.0.0.1:1/debian-*.iso"), w.click("Save ISO source", wait=1500), w.shot("changed")
        check("an address can be changed", own()["debian"]["address"] == "https://127.0.0.1:1/debian-*.iso")
        w.click("Change Debian", "Restore the original", wait=500), w.sure("Restore source")
        check("and the original restored", "debian" not in own())
        w.click("Add a source"), typed("Source name", "My system"), typed("ISO address", "https://127.0.0.1:1/my-*.iso"), w.click("Windows", "Save ISO source", wait=700)
        check("own sources can be added", own()["my-system"]["os"] == "windows", own())
        # The guided page.
        w.click("New VM", wait=700), w.shot("step-1"), w.click("Install from an ISO file", wait=600), w.shot("step-2")
        w.click("Create VM", wait=600)
        check("without an ISO file there is no VM", not os.path.isdir(w.data + "/VMs") or not os.listdir(w.data + "/VMs"))
        w.click("Install Toy Linux", "Next"), w.shot("step-3")
        w.click("Memory in MB"), typed("Memory amount", "512"), w.click("Disk in GB"), typed("Disk amount", "2")
        w.click("Next"), w.shot("step-4"), typed("IPv4 address", "10.0.9.7/24")
        w.click("Next"), w.shot("step-5"), w.click("Create it", wait=1500)
        name = "Toy Linux"
        w.inside_of(name), w.do("wait 800"), w.shot("after-install")
        vm = w.saved(name)["vm"]
        got = (vm["system"], vm["os"], vm["virtio"], vm["memory"], vm["disk"], os.path.basename(vm["dvd"].replace("\\", "/")), vm["addresses"][0]["ip"])
        check("the VM is as chosen", got == ("iso", "apt", True, 512, 2, "toy-10.10-amd64.iso", "10.0.9.7/24"), got)
        check("the guide shows", w.has("QEMU guest agent") or w.has("Copy the commands"))
        check("winget is only for Windows", not w.has("Unity Hub"))
        w.click("Take out the DVD", wait=600)
        check("the DVD can be taken out", w.saved(name)["vm"]["dvd"] == "")
        w.click("Hardware", wait=600), w.shot("hardware"), w.click("Works with anything", "DVD", wait=600)
        check("boot order and hardware can be changed", (w.saved(name)["vm"]["boot"], w.saved(name)["vm"]["virtio"]) == (["dvd", "disk"], False), w.saved(name)["vm"])
        chosen = lambda: tuple(w.saved(name)["vm"].get(k) for k in ("uefi", "secure_boot", "tpm"))
        w.click("Secure Boot", wait=400)
        check("Secure Boot needs UEFI", chosen() == (False, False, False), chosen())
        w.click("UEFI", "Secure Boot", "TPM 2.0", wait=600), w.shot("firmware")
        check("UEFI, Secure Boot and a TPM can be chosen", chosen() == (True, True, True), chosen())
        w.click("BIOS", wait=400)
        check("BIOS turns Secure Boot off", chosen() == (False, False, True), chosen())
        w.click("Summary", wait=500), w.shot("summary")
        w.click("Go to Settings", wait=600), w.shot("settings")
        w.click("New VM", wait=700), w.click("Install from an ISO file", wait=600), w.click("Install Windows 11", wait=500), w.shot("windows-2"), w.click("Size and network", wait=600), w.shot("windows-3")
    finally:
        w.close(), m.server.shutdown(), clear(w.data)


def chooser():
    """Choosing apps for a VM, with hundreds of them."""
    data = tempfile.mkdtemp(prefix="mm-")
    os.makedirs(data + "/VMs/Many")
    subprocess.run([test_system() + "/engine-test/bin/qemu-img.exe", "create", "-q", "-f", "qcow2", data + "/VMs/Many/disk.qcow2", "1G"], check=True)
    vm = {"name": "Many", "cpus": 2, "memory": 2048, "disk": 20, "apps": ["firefox", "libreoffice", "forticlient"], "networks": ["Limited"]}
    json.dump({"synced": ["firefox", "libreoffice", "forticlient"], "first": [], "vm": vm}, open(data + "/VMs/Many/vm.json", "w"))
    kinds = ["Games", "Science", "Music", "Development", "Office"]
    more = [{"id": f"tool-{n}", "name": f"Tool {n:03}", "about": f"Something for {kinds[n % 5].lower()}", "category": kinds[n % 5], "icon": "package", "packages": [f"tool{n}"]} for n in range(400)]
    w = Window(data=data, shots="chooser", settings={"apps": more})
    apps = lambda: w.saved("Many")["vm"]["apps"]
    search = lambda text: w.do('click label:"Search apps, packages or sources"', "key ctrl-a", f'type "{text}"', "wait 300")
    try:
        w.row(0), w.click("Apps", wait=700), w.shot("list")
        check("hundreds of apps, of which only those on the screen are made", w.has("App 1Password") and not w.has("App Tool 300"))
        search("tool 30"), w.shot("search")
        check("the search finds one far down", w.has("App Tool 300") and not w.has("App 1Password"))
        w.do("key down", "key down", "key enter", "wait 300"), w.shot("keys")
        check("the arrow keys and Enter choose", w.has("Undo Tool 301") or w.has("Undo Tool 302"))
        search("office"), w.shot("office")
        w.click("App LibreOffice"), search("fortic"), w.click("App FortiClient 7.4", "About FortiClient 7.4"), w.shot("about")
        check("two that exclude each other are swapped", w.has("Undo FortiClient") and w.has("Undo FortiClient 7.4"))
        check("the details show beside the list", w.has("Close the details"))
        w.click("Close the details"), w.do('click label:"Search apps, packages or sources"', "key ctrl-a", "key backspace", "wait 300")
        w.click("Category Science"), w.shot("category")
        check("a category shows its apps", w.has("App Tool 001") and not w.has("App Tool 002"))
        w.click("Category All apps", "Changes 4"), w.shot("changes")
        check("the changes can be listed", w.has("App LibreOffice") and w.has("App FortiClient 7.4") and not w.has("App 1Password"))
        check("no 3D switch without an app that needs it", not w.has("3D for the chosen apps"))
        w.click("All", wait=300), search("proton"), w.click("App Windows apps and games (Proton)", wait=300), w.shot("proton")
        check("choosing Proton shows the 3D switch", w.has("3D for the chosen apps") and not w.saved("Many").get("vulkan"))
        w.click("3D for the chosen apps", wait=500), w.shot("3d")
        check("it turns on 3D for the VM", w.saved("Many")["vulkan"] is True)
        w.click("App Windows apps and games (Proton)", wait=300)
        w.do('click label:"Search apps, packages or sources"', "key ctrl-a", "key backspace", "wait 300"), w.click("Changes 4")
        w.click("Undo LibreOffice"), check("one of them can be undone", not w.has("App LibreOffice"))
        w.click("Apply", wait=700), w.shot("applied")
        now = apps()
        check("Apply keeps the choice", "libreoffice" in now and "forticlient-7-4" in now and "forticlient" not in now and len(now) == 4, now)
        w.click("All", wait=300)
        for _ in range(10): w.do("scroll 800 700 0 -900", "wait 30")
        w.shot("scrolled")
        check("the list scrolls to its later apps", not w.has("App 1Password"))
    finally:
        w.close(), clear(data)


def windows():
    """Apps for a Windows VM, on its page and on those of the apps."""
    data = tempfile.mkdtemp(prefix="mm-")
    os.makedirs(data + "/VMs/Win")
    subprocess.run([test_system() + "/engine-test/bin/qemu-img.exe", "create", "-q", "-f", "qcow2", data + "/VMs/Win/disk.qcow2", "1G"], check=True)
    vm = {"name": "Win", "system": "iso", "os": "windows", "cpus": 2, "memory": 512, "disk": 1, "uefi": True, "networks": ["Limited"]}
    json.dump({"synced": [], "first": [], "vm": vm}, open(data + "/VMs/Win/vm.json", "w"))
    w = Window(data=data, shots="windows")
    try:
        w.row(0), w.click("After install", wait=700), w.shot("page")
        check("apps can be picked", w.has("App Godot") and w.has("App GitHub CLI") and not w.has("App ArtCraft launcher"))
        w.click("App Godot", "App GitHub CLI", wait=500), w.do("scroll 800 300 0 -900", "wait 400"), w.shot("picked")
        check("the command shows", w.has("winget install --exact GodotEngine.GodotEngine GitHub.cli") or w.has("Copy the winget command"))
        w.click("Install the apps in the VM", "Type it in the VM", wait=500)
        check("a VM that is off is not started", not os.path.exists(data + "/VMs/Win/logs/vm.log"))
        w.do("scroll 800 300 0 -900", "wait 300"), w.click("Undo Godot", "Undo GitHub CLI", wait=500)
        check("and it goes with the last app", not w.has("Copy the winget command"))
        w.click("Go to Apps", wait=600), w.do('click label:"Search apps, packages or sources"', 'type "godot"', "wait 400"), w.click("App Godot", wait=600), w.shot("app")
    finally:
        w.close(), clear(data)


def two():
    """Two VMs with the graphics card at once, both drawing all the time."""
    from screens import ANIMATION, rates, lit
    data = tempfile.mkdtemp(prefix="mm-")
    vms = {n: Runner(APP, test_system(), data=data, name=n, vm={"memory": 4096}, first=[]) for n in ("One", "Two")}
    [v.start(wait=False) for v in vms.values()], [v.until("running") for v in vms.values()]
    w = None
    try:
        a, b = vms["One"], vms["Two"]
        for v in (a, b):  # "running" comes before the desktop is there.
            v.run("for i in $(seq 80); do pgrep lxqt-panel >/dev/null && break; sleep .5; done; sleep 3")
            v.run(ANIMATION)
        drawing = [v.run("pgrep -fc '[a]\\.html'") for v in (a, b)]
        check("both VMs run the animation", all(int(d or 0) > 0 for d in drawing), drawing)
        w = Window(data=data, shots="two")
        w.click("Go to Workspace", wait=3000), w.shot("tiles")
        shown = rates(w)
        print("   ", shown[-4:])
        fps = [int(l.split(": ")[1].split()[0]) for l in shown if "pictures/s" in l]
        # Each screen reports every 2 seconds, so two give about 6 lines in 6 seconds.
        check("two VMs draw smoothly at once", len(fps) >= 5 and min(fps) >= 40, fps)
        seen, at_once = [], []
        home = w.do("windows")["windows"][0]["id"]
        for n in range(4):
            w.do('click label:"Pop out Two"', "wait 1500"), w.do(f"target {w.do('windows')['windows'][-1]['id']}", "wait 200")
            first, began = lit(w, f"own-{n}"), time.time()
            # The VM's picture is there at once, and fills the window when the desktop has changed its size.
            until(lambda: lit(w, f"own-{n}") > 80, 5)
            seen.append(lit(w, f"own-{n}")), at_once.append(first), print("    filled after", round(1.5 + time.time() - began, 1))
            w.do('click label:"Put back"', f"target {home}", "wait 700")
        check("its own window shows the VM, four times", min(at_once) > 40 and min(seen) > 80, (at_once, seen))
        w.do('click label:"Fill the page with Two"', "wait 1500"), w.shot("full"), w.do('click label:"Fill the page with Two"', "wait 1500")
        late = [l for l in rates(w, 6) if "pictures/s" in l]
        check("both still draw", len(late) >= 5 and lit(w, "end") > 80, late)
        for v in (a, b):
            log = open(v.folder + "/logs/engine.log", encoding="utf8", errors="replace").read()
            bad = [l for l in log.splitlines() if "ctrl 0x103" not in l and any(x in l for x in ("unblock", "Illegal", "0x12", "0x20", "0x10c", "error", "ERROR"))]
            check("the engine had nothing to complain about", not bad, (len(bad), bad[:6]))
    finally:
        w and w.close()
        [v.stop() for v in vms.values()], clear(data)


PARTS = {"chooser": chooser, "windows": windows, "update": update, "rdp": rdp, "programs": programs, "notes": notes, "isos": isos, "sizes": sizes, "two": two, "login": login, "templates": templates, "apps": apps, "activity": activity, "life": lambda: clear(life().data), "copies": copies, "tpm": tpm, "background": background, "files": files, "nets": nets, "shells": shells, "linux": linux, "first": first, "split": split, "ssh": ssh, "places": places, "full": full}

if __name__ == "__main__":
    PARTS[sys.argv[1]]()
    sys.exit(runner.bad)
