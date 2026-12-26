"""Installs optional apps the way Microman does, starts them and takes pictures:
python tests/apps.py DATA_ROOT IMAGE.qcow2 SHOTS_FOLDER id[=SECONDS | =!command] ..."""
import json, os, sys, time
from vm import VM
root, image, shots = sys.argv[1:4]
want = dict((a.split("=", 1) + [""])[:2] for a in sys.argv[4:])
here = os.path.dirname(os.path.abspath(__file__))
catalog = {p["id"]: p for p in json.load(open(here + "/../launcher/assets/catalog.json", encoding="utf-8"))}
HELPER = '''
import importlib.util, importlib.machinery, json, sys
loader = importlib.machinery.SourceFileLoader("cc", "/usr/local/sbin/compact-control")
cc = importlib.util.module_from_spec(importlib.util.spec_from_loader("cc", loader)); loader.exec_module(cc)
t = cc.Terminal(); t.msg = json.load(open("/tmp/msg.json")); print(getattr(t, "op_" + sys.argv[1])())
'''
bad = False
with VM(root, base=image, cpus=6, memory=8192) as vm:
    vm.put("/tmp/helper.py", HELPER.encode())
    if os.environ.get("CONTROL"):  # test a newer installer than the image has
        vm.put("/usr/local/sbin/compact-control", open(here + "/../image/files/usr/local/sbin/compact-control", "rb").read(), "755")
    for i, command in want.items():
        vm.put("/tmp/msg.json", json.dumps({"want": [catalog[i]], "drop": []}).encode())
        t = time.time()
        out, rc = vm.sh("sudo python3 /tmp/helper.py sync 2>&1", 600, check=True)
        lines = [l for l in out.splitlines() if "verified" in l or "removed the" in l or "is installed" in l or l.startswith("!!")]
        print("PASS" if not rc else "FAIL", i, f"{time.time() - t:.0f} s", lines if not rc else out[-1500:], flush=True)
        bad |= bool(rc)
        if rc or not command:
            continue
        if command.startswith("!"):
            out, rc = vm.sh(f"timeout 40 bash -lc '{command[1:]}' 2>&1", 60, check=True)
            print("PASS" if not rc else "FAIL", " ", command[1:], out[-200:], flush=True)
            bad |= bool(rc)
        else:
            vm.sh(f"DISPLAY=:0 XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus setsid -f gio launch $(dpkg -L {catalog[i]['packages'][0]} | grep '/usr/share/applications/.*desktop$' | grep -vi 'remmina-file' | head -1) >/tmp/run.log 2>&1 || true")
            time.sleep(int(command))
            wins = vm.sh("DISPLAY=:0 xprop -root _NET_CLIENT_LIST | grep -o 0x[0-9a-f]* | while read w; do DISPLAY=:0 xprop -id $w WM_CLASS | grep -qE 'lxqt-panel|pcmanfm-qt' && continue; DISPLAY=:0 xprop -id $w WM_CLASS WM_NAME | tr '\\n' ' '; done")
            vm.qmp("screendump", filename=f"{shots}/{i}.ppm")
            print("PASS" if wins else "FAIL", "  window:", wins or vm.sh("tail -5 /tmp/run.log"), flush=True)
            bad |= not wins
            vm.sh("for w in $(DISPLAY=:0 xprop -root _NET_CLIENT_LIST | grep -o 0x[0-9a-f]*); do DISPLAY=:0 xkill -id $w; done >/dev/null 2>&1")
    out, rc = vm.sh("sudo /usr/local/sbin/compact-control update-apps", 120, check=True)
    print("PASS" if not rc else "FAIL", "update check", out[-600:])
    ids = [p["packages"][0] if p["packages"] else p["id"] for p in map(catalog.get, want)]
    names = [catalog[i] for i in want]
    vm.put("/tmp/msg.json", json.dumps({"want": [], "drop": names}).encode())
    out, rc = vm.sh("sudo python3 /tmp/helper.py sync 2>&1", 300, check=True)
    left = vm.sh("ls /etc/apt/sources.list.d | grep pkg-; ls /opt/compact-apps 2>/dev/null; cat /var/lib/compact-lxqt/apps.json /var/lib/compact-lxqt/packages.json 2>/dev/null | sed 's/{}//g'; "
                 f"for p in {' '.join(ids)}; do dpkg-query -W -f '${{db:Status-Status}} $p\n' $p 2>/dev/null | grep ^installed; done; find /usr/local/bin -xtype l")
    rc = rc or left
    print("PASS" if not rc else "FAIL", "removed again", left or out[-300:])
    bad |= bool(rc)
sys.exit(bad)
