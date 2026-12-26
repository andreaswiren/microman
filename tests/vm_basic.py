"""A VM's life in Microman's own process: start, work, restart, shut down."""
import os, sys, time
import runner
from runner import *

private_desktop()
t = time.time()
vm = Runner(APP, test_system())
with vm:
    check("ready", True, f"after {time.time() - t:.1f} s, graphics card: {vm.status['gpu']}")
    check("commands", vm.run("id -un") == "lxqt" and vm.run("id -u", root=True) == "0")
    time.sleep(2)
    agent = vm.run("sha256sum </usr/local/bin/compact-agent")
    import hashlib
    ours = hashlib.sha256(open(ROOT + "/image/files/usr/local/bin/compact-agent", "rb").read().replace(b"\r\n", b"\n")).hexdigest()
    check("our programs in the VM are current", agent.startswith(ours))
    # The desktop starts it some seconds after the VM is ready.
    agents = lambda: vm.run("pgrep -u lxqt -fc 'python3 /usr/local/bin/compact-agent'")
    for _ in range(40):
        if agents() != "0":
            break
        time.sleep(.5)
    time.sleep(3)
    check("one agent runs", agents() == "1", vm.run("pgrep -af compact-agent"))
    try:
        Runner(APP, vm.system, data=vm.data).start()
        check("a second start is refused", False)
    except RuntimeError as e:
        check("a second start is refused", "running" in str(e), e)
    vm.run("dd if=/dev/zero of=/tmp/x bs=1M count=300 conv=fsync; timeout 3 sh -c 'while :; do :; done'")
    s = vm.status["stats"]
    check("numbers", s["cpu"] > 3 and s["memory"] > 0.2 and s["disk_used"] > 2, s)
    vm.run("echo kept > ~/kept; sync")
    vm.ask("exec", cmd="systemctl reboot", root=True)
    vm.until("starting"), vm.until("running")
    check("starts again by itself", vm.run("cat ~/kept; uptime -s") != "")
    # The window goes away and comes back; the VM does not care.
    vm.pipe.close(), time.sleep(1), vm.connect(), vm.until("running")
    check("goes on without a window", vm.run("cat ~/kept") == "kept")
    t = time.time()
    vm.stop()
    check("shuts down", vm.p.returncode == 0 and not os.path.exists(vm.data + "/run/" + "".join(os.listdir(vm.data + "/run")) + "/vm.sock"), f"{time.time() - t:.1f} s")
    print(vm.log("vm"))
sys.exit(runner.bad)
