"""Copying both ways, on an encrypted VM. The clipboard is a private one."""
import subprocess, sys, time
import runner
from runner import *

private_desktop()
u, k, sh = ctypes.WinDLL("user32", use_last_error=True), ctypes.WinDLL("kernel32"), ctypes.WinDLL("shell32")
for f in (u.GetClipboardData, u.SetClipboardData, k.GlobalAlloc, k.GlobalLock):
    f.restype = ctypes.c_void_p
k.GlobalLock.argtypes = k.GlobalUnlock.argtypes = k.GlobalSize.argtypes = [ctypes.c_void_p]
k.GlobalSize.restype = ctypes.c_size_t
u.SetClipboardData.argtypes = [ctypes.c_uint, ctypes.c_void_p]
sh.DragQueryFileW.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_wchar_p, ctypes.c_uint]
u.CreateWindowExW.restype = ctypes.c_void_p
window = u.CreateWindowExW(0, "STATIC", None, 0, 0, 0, 0, 0, ctypes.c_void_p(-3), None, None, None)


def opened(f):
    for _ in range(50):
        if u.OpenClipboard(ctypes.c_void_p(window)):
            try:
                return f()
            finally:
                u.CloseClipboard()
        why = ctypes.get_last_error()
        time.sleep(0.05)
    # Windows gives it to nobody while the PC is locked: error 5.
    raise RuntimeError("no clipboard, because this PC is locked" if why == 5 else f"no clipboard: error {why}")


def put(**formats):
    def f():
        u.EmptyClipboard()
        for name, data in formats.items():
            number = {"text": 13, "dib": 8, "files": 15}.get(name) or u.RegisterClipboardFormatW(name.replace("_", " "))
            h = k.GlobalAlloc(2, len(data))
            ctypes.memmove(k.GlobalLock(h), data, len(data)), k.GlobalUnlock(h)
            u.SetClipboardData(number, h)
    opened(f)


def get(number):
    def f():
        h = u.GetClipboardData(number)
        if not h:
            return b""
        if number == 15:
            name = ctypes.create_unicode_buffer(1000)
            return [sh.DragQueryFileW(h, i, name, 1000) and name.value for i in range(sh.DragQueryFileW(h, 0xFFFFFFFF, None, 0))]
        data = ctypes.string_at(k.GlobalLock(h), k.GlobalSize(h))
        k.GlobalUnlock(h)
        return data
    return opened(f)


text = lambda t: put(text=(t + "\0").encode("utf-16-le"))
windows_text = lambda: bytes(get(13)).decode("utf-16-le").split("\0")[0]
wayland = bool(OTHER)
paste = "wl-paste -n" if wayland else "xclip -selection clipboard -o"
tool = "wl-copy" if wayland else "xclip"
copy = lambda what, kind="UTF8_STRING": f"{what} | wl-copy{'' if kind == 'UTF8_STRING' else ' -t ' + kind} >/dev/null 2>&1" if wayland else f"{what} | (setsid xclip -selection clipboard -t {kind} -i >/dev/null 2>&1)"


def until(what, f, most=15):
    end, got = time.time() + most, None
    while time.time() < end:
        got = f()
        if got[0]:
            return check(what, True, got[1])
        time.sleep(0.2)
    return check(what, False, got[1])


key = os.urandom(32).hex()
with Runner(APP, test_system(), name="Clip", key=key) as vm:
    check("an encrypted VM starts", vm.run("id -un") == "lxqt", f"graphics card: {vm.status['gpu']}")
    head = open(vm.folder + "/disk.qcow2", "rb").read(4)
    check("its disk is encrypted", head != b"QFI\xfb")
    log = open(vm.folder + "/logs/vm.log").read() + open(vm.folder + "/logs/engine.log").read()
    check("the key is not in a log", key not in log)
    for _ in range(100):
        if vm.run("pgrep -f compact-agent; which {tool}".format(tool=tool)) and tool in vm.run(f"which {tool}"):
            break
        time.sleep(0.2)
    has = tool in vm.run(f"which {tool}")
    if not has:
        vm.run("apt-get update -q && apt-get install -yq xclip", root=True, timeout=120)
    check(f"{tool} for the test", tool in vm.run(f"which {tool}"))
    until("the desktop answers", lambda: (vm.run(copy("echo -n nothing") + "; sleep 0.3; " + paste) == "nothing", ""), 60) if wayland else vm.run(copy("echo -n nothing"))

    text("secret for Windows only")
    time.sleep(1.5)
    check("Windows' clipboard stays out while the VM is not used", "secret" not in vm.run(paste))
    vm.run(copy("echo -n sneaky"))
    time.sleep(1)
    check("a VM that is not used cannot copy to Windows", windows_text() == "secret for Windows only")

    vm.pipe.send({"op": "focus", "on": True})
    text("Hej från Windows åäö €\r\nline two 😀")
    until("text to the VM", lambda: ((t := vm.run(paste)) == "Hej från Windows åäö €\nline two 😀", t))
    vm.run(copy("printf 'Svar från Linux ÅÄÖ\\nrad två'"))
    until("text to Windows", lambda: ((t := windows_text()) == "Svar från Linux ÅÄÖ\r\nrad två", t))
    put(text="password\0".encode("utf-16-le"), ExcludeClipboardContentFromMonitorProcessing=b"\0")
    time.sleep(1.5)
    check("a password manager's entry stays in Windows", "password" not in vm.run(paste))

    w, h = 64, 40
    import struct
    pixels = b"".join(bytes([x * 4, y * 6, 200, 0]) for y in reversed(range(h)) for x in range(w))
    put(dib=struct.pack("<IiiHHIIiiII", 40, w, h, 1, 32, 0, len(pixels), 0, 0, 0, 0) + pixels)
    look = paste + """ -t image/png | python3 -c 'import sys;from PyQt6.QtGui import QImage;i=QImage.fromData(sys.stdin.buffer.read());print(i.width(),i.height(),hex(i.pixel(10,5)) if i.width() else 0)'"""
    until("image to the VM", lambda: ((t := vm.run(look)) == f"{w} {h} 0xffc81e28", t))
    vm.run("python3 -c 'from PyQt6.QtGui import QImage;i=QImage(30,20,QImage.Format.Format_RGB32);i.fill(0xff102030);i.save(\"/tmp/i.png\")'; " + copy("cat /tmp/i.png", "image/png"))
    until("image to Windows", lambda: ((d := bytes(get(8)))[4:12] == struct.pack("<ii", 30, 20) and d[40:43] == b"\x30\x20\x10", len(d)))

    top = vm.data + "/Mapp åäö"
    os.makedirs(top + "/under/empty")
    open(top + "/under/a.bin", "wb").write(big := os.urandom(30_000_000))
    open(vm.data + "/lös fil.txt", "w", encoding="utf8").write("hej")
    names = [os.path.normpath(top), os.path.normpath(vm.data + "/lös fil.txt")]
    put(files=struct.pack("<IiiII", 20, 0, 0, 0, 1) + ("\0".join(names) + "\0\0").encode("utf-16-le"))
    import hashlib, urllib.parse
    until("files and folders to the VM", lambda: ((t := vm.run(f"cd ~/.cache/compact-clipboard/in-*/ 2>/dev/null && find . | sort && sha256sum 'Mapp åäö/under/a.bin'")).count("\n") == 6 and hashlib.sha256(big).hexdigest() in t and paste, t[-150:]), 25)
    until("  and can be pasted there", lambda: ("file://" in (t := vm.run(paste + " -t text/uri-list")), t[:90]))
    vm.run("mkdir -p ~/ut/djup; echo 1 > ~/ut/djup/ett.txt; echo 2 > ~/två.txt; ln -sf /etc/passwd ~/ut/link; " + copy("printf 'file:///home/lxqt/ut\\r\\nfile:///home/lxqt/tv%%C3%%A5.txt\\r\\n'", "text/uri-list"))
    until("files and folders to Windows", lambda: (isinstance(f := get(15), list) and [os.path.basename(x) for x in f] == ["ut", "två.txt"] and open(f[0] + "/djup/ett.txt").read() == "1\n" and not os.path.lexists(f[0] + "/link"), f))
    f = get(15)
    check("they are marked as coming from outside", isinstance(f, list) and f and "ZoneId=3" in open(f[1] + ":Zone.Identifier").read())
    vm.pipe.send({"op": "focus", "on": False}), time.sleep(3.3)
    vm.run(copy("echo -n late"))
    time.sleep(1)
    check("nothing comes after the VM was left", windows_text() != "late")

    check("sound", "virtio" in vm.run("cat /proc/asound/cards").lower(), vm.run("speaker-test -t sine -l 1 -p 50000 >/dev/null 2>&1; echo $?"))
    vm.stop()
    wrong = Runner(APP, vm.system, data=vm.data, name="Clip")
    wrong.key = os.urandom(32).hex()
    try:
        wrong.start()
        check("a wrong key does not start it", False)
    except RuntimeError as e:
        check("a wrong key does not start it", True, str(e)[:120])
    print(vm.log("vm"))
sys.exit(runner.bad)
