"""The login, the address and cloud-init of a real VM."""
import base64, ctypes, sys, time
from ctypes import wintypes
import runner
from runner import *

PANEL = {"plasma": "plasmashell", "cosmic": "cosmic-panel", "gnome": "gnome-shell", "hyprland": "Hyprland"}[OTHER["desktop"]] if OTHER else "lxqt-panel"
# What asks for the password. Ubuntu and Omarchy have one of their own, which always runs.
GREETER = {"gnome": "gdm3", "hyprland": "greetd"}.get(OTHER.get("desktop"), "lightdm")


def protect(text):
    class Blob(ctypes.Structure):
        _fields_ = [("n", wintypes.DWORD), ("p", ctypes.c_void_p)]
    data, out = ctypes.create_string_buffer(text.encode(), len(text.encode())), Blob()
    assert ctypes.windll.crypt32.CryptProtectData(ctypes.byref(Blob(len(data), ctypes.addressof(data))), None, None, None, None, 1, ctypes.byref(out))
    return base64.b64encode(ctypes.string_at(out.p, out.n)).decode()


CLOUD = """#cloud-config
packages: [tree]
write_files:
  - path: /etc/made-by-cloud-init
    content: hello
runcmd:
  - [sh, -c, "getent passwd 1000 | cut -d: -f1 > /etc/user-then; echo x >> /etc/ran"]
"""


def settled(vm, most=400):
    """Waits until everything was given to the VM."""
    end = time.time() + most
    while time.time() < end:
        s = vm.saved()
        want, given = s["vm"], s.get("given", {})
        if vm.status.get("error"):
            return False
        if not s["secret"] and all(given[k] == want[k] for k in ("user", "ask", "cloud_init")) and not given["unsure"] and not vm.status.get("task"):
            return True
        time.sleep(1)
    return False


def change(vm, **changes):
    s = vm.saved()
    more = {k: changes.pop(k) for k in ("secret", "given") if k in changes}
    s["vm"].update(changes)
    s.update(more)
    vm.write(s)
    try:
        vm.ask("reload", timeout=400)
    except RuntimeError:
        pass  # It is in the status too.


def first():
    """Everything set before the first start."""
    secret = "Vinter 2026 $x"
    address = [{"ip": "10.0.5.20/24"}]
    vm = Runner(APP, test_system(), vm={"user": "anna", "ask": True, "addresses": address, "dns": ["9.9.9.9"], "search": "corp.example", "cloud_init": CLOUD}, secret=protect(secret))
    with vm:
        check("all is given", settled(vm), vm.status.get("error") or vm.saved().get("given"))
        check("name and home", vm.run("id -un; echo ~; readlink /home/lxqt").split() == ["anna", "/home/anna", "anna"])
        check("the password is not kept", vm.saved()["secret"] == "" and secret not in open(vm.folder + "/logs/vm.log", encoding="utf8", errors="replace").read())
        vm.run("sudo -n true")
        check("sudo asks", vm.code != 0)
        took = vm.run(f"echo '{secret}' | sudo -k -S -p '' id -u")
        check("sudo takes the password", took.split()[-1:] == ["0"], took)  # The first time it may give advice too.
        vm.run("echo wrong | sudo -k -S -p '' id -u")
        check("and not another", vm.code != 0)
        check("its address", "10.0.5.20/24" in vm.run("ip -4 -o addr show nat0") and "via 10.0.5.1" in vm.run("ip route"), vm.run("cat /etc/resolv.conf"))
        check("reaches the internet", vm.run("curl -sS -o /dev/null -w '%{http_code}' https://deb.debian.org/") == "200")
        vm.run("curl -sS -m 5 http://192.168.1.1/ || curl -sS -m 5 http://10.0.0.1/")
        check("does not reach local networks", vm.code != 0)
        made = vm.run("cat /etc/made-by-cloud-init; echo; cat /etc/ran /etc/user-then; command -v tree")
        check("cloud-init", made.split() == ["hello", "x", "anna", made.split()[-1]] and made.endswith("bin/tree"), (made, vm.saved()["given"]["problems"]))
        vm.ask("exec", cmd="systemctl reboot", root=True)
        vm.until("starting"), vm.until("running")
        time.sleep(6)
        check("asks at the start", vm.run("systemctl is-active " + GREETER) == "active" and vm.run(f"pgrep -u 1000 -c {PANEL}") == "0")
        check("runs cloud-init once", vm.run("cat /etc/ran") == "x")
        s = vm.saved()
        s["given"].update(unsure=True, user="", ask=False)
        change(vm, given=s["given"])
        check("after going back to a snapshot, the login is set again and cloud-init is not run twice", settled(vm) and vm.run("cat /etc/ran; id -un").split() == ["x", "anna"], vm.status.get("error"))
        check("keeps its address", "10.0.5.20" in vm.run("ip -4 -o addr show nat0"))
        vm.stop()


def later():
    """Changes while it runs."""
    vm = Runner(APP, test_system(), vm={"cloud_init": ""})
    with vm:
        time.sleep(3)
        vm.run("echo mine > ~/kept")
        change(vm, user="anna", ask=True)
        check("no password, no asking", "set a password first" in vm.status.get("error", "") and vm.run("id -un") == "lxqt", vm.status.get("error"))
        change(vm, user="anna", ask=False, secret=protect("Vår 2026"))
        check("a new password", settled(vm) and vm.saved()["given"]["password"])
        change(vm, user="bob", ask=False)
        check("a new name, while it runs", settled(vm) and vm.run("id -un; cat ~/kept /home/lxqt/kept").split() == ["bob", "mine", "mine"], vm.status.get("error"))
        end = time.time() + 40
        while vm.run(f"pgrep -u bob -c {PANEL}") == "0" and time.time() < end:
            time.sleep(1)
        check("the desktop opens by itself", vm.run(f"pgrep -u bob -c {PANEL}") != "0" and (GREETER != "lightdm" or vm.run("systemctl is-active lightdm") != "active"), vm.run("ps -u 1000 -o args | head -20; systemctl status greetd gdm3 --no-pager 2>&1 | tail -25"))
        check("sudo does not ask", vm.run("sudo -n id -u") == "0")
        end = time.time() + 30
        while vm.run("pgrep -u bob -fc 'python3 /usr/local/bin/compact-agent'") != "1" and time.time() < end:
            time.sleep(1)
        check("the clipboard agent runs", vm.run("pgrep -u bob -fc 'python3 /usr/local/bin/compact-agent'") == "1", vm.run("tail -5 ~/.session.log"))
        change(vm, cloud_init="#cloud-config\npackages: 7\n")
        settled(vm, 60)
        check("wrong user-data is said", "cloud-init does not accept" in vm.status.get("error", ""), (vm.status.get("error"), vm.log("apps")[-1500:] if OTHER else ""))
        change(vm, cloud_init="", user="root")
        settled(vm, 30)
        check("a name in use is refused", "already uses" in vm.status.get("error", "") and vm.run("id -un") == "bob", vm.status.get("error"))
        vm.stop()


private_desktop()
{"first": first, "later": later}[sys.argv[1]]()
sys.exit(runner.bad)
