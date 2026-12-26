"""The single exe on a PC that never had Microman: it unpacks its engine, makes a
VM and starts it. Then the same VM with the exe that is given to people. Debian
itself is not in the exe, so the one of the build folder is put beside it.

    MICROMAN_APP=packed-test-build.exe python tests/package.py RELEASE.exe
"""
import window
from window import *

release = os.path.abspath(sys.argv[1])
data = tempfile.mkdtemp(prefix="mm-")
images = os.path.normpath(data + "/Systems")
os.makedirs(images), os.link(test_system() + "/debian-13-test.qcow2", images + "/debian-13-test.qcow2")
with open(images + "/images.json", "w") as f:
    json.dump({"debian-13": {"file": "debian-13-test.qcow2", "made": "2026-12-23"}}, f)
w = Window(data=data, shots="package", settings={"image_folder": images})
vm = None
try:
    start = time.time()
    check("it unpacks itself", until(lambda: os.path.exists(images + "/system.json"), 120), f"{time.time() - start:.0f} s, {os.listdir(images)}")
    w.do("wait 1500"), w.shot("unpacked")
    w.do('click label:"New VM" nth=1', "wait 600"), w.click("Create VM", wait=1500)
    until(lambda: glob.glob(data + "/VMs/*/vm.json"), 30)
    name = os.listdir(data + "/VMs")[0]
    w.click("Start", wait=300)
    vm = w.inside(name)
    vm.until("running", 150)
    until(lambda: vm.saved()["given"]["network"], 30), time.sleep(2)
    web = "curl -s -o /dev/null -m 10 -w '%{http_code}' "
    check("a VM runs from it", vm.run(web + "-4 https://deb.debian.org/") == "200" and vm.run(web + "-6 https://deb.debian.org/") == "200", vm.run("cat /etc/hostname"))
    w.do("wait 3000"), w.shot("running")
    check("nothing went wrong", not vm.status.get("error"), vm.status.get("error"))
    vm.ask("shutdown"), until(lambda: not glob.glob(data + "/run/*/vm.sock"), 60)
finally:
    w.close()
    subprocess.run(["powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process -Filter \"Name like 'Microman%'\" | Where-Object { $_.CommandLine -like '*--run-vm*" + os.path.basename(data) + "*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }"])

# The released program has no test clipboard, so the VM may not share it at all.
again = Runner(release, images, data=data, name=name)
saved = again.saved()
saved.update(to_vm=False, from_vm=False)
again.write(saved)
with again:
    time.sleep(2)
    check("the released exe runs it", again.run(web + "-6 https://deb.debian.org/") == "200" and again.run("uname -m") == "x86_64", again.status.get("error"))
    again.stop()
time.sleep(1), clear(data)
sys.exit(runner.bad)
