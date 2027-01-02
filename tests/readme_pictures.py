"""Takes the pictures of README.md: python tests/readme_pictures.py MICROMAN

Run it on a desktop of its own, or a window manager may change the size. It uses
two real VMs and a small SSH server, and shows nothing of this PC.
"""
import sys
import window
from window import *

private_desktop()
w = Window(shots="readme")
picture = lambda name: w.shot(name)
vms = []
try:
    for name in ("PAW contoso", "Development"):
        w.do('click label:"New VM" nth=0', "wait 700"), w.click("System")
        w.do('click label:"Name of the new VM"', f'type "{name}"', "wait 300"), w.click("Create VM", wait=2000)
        until(lambda: os.path.exists(w.folder(name) + "/vm.json"))
        w.click("Start", wait=500)
        vms.append(w.inside(name).until("running", 150))
    until(lambda: all(w.saved(n)["first"] == [] for n in ("PAW contoso", "Development")), 60), time.sleep(4)
    show = "DISPLAY=:0 SHELL=/usr/bin/zsh setsid -f "
    for vm, what in ((vms[0], "pcmanfm-qt /etc/xdg"), (vms[1], "qterminal -e 'zsh -ic \"duf -hide special; exec zsh\"'")):
        vm.run("for u in https://www.debian.org https://github.com https://pypi.org https://www.python.org; do curl -s -m 5 -o /dev/null $u; done")
        vm.run(show + what + " >/dev/null 2>&1"), time.sleep(5)
    for name, vm in (("Customers", "PAW contoso"), ("Projects", "Development")):
        w.click("Add folder", wait=600), w.do(f'type "{name}"', "wait 200", "key enter", "wait 500")
        w.do(f'drag label:"Go to {vm}" label:"Folder {name}" steps=8 duration=300', "wait 500")
    w.click("Go to Overview", wait=900), picture("overview")
    w.click("Show as a table", wait=2500), picture("table"), w.click("Show as cards", wait=600)
    w.click("Go to Workspace", wait=4000), picture("workspace")
    w.click("Go to Overview", wait=800), w.click("Go to Development", wait=800), picture("vm")
    w.click("Go to Activity", wait=2500), picture("activity")
finally:
    w.end(), clear(w.data)
