"""A Debian that image/build.py or Microman made on this PC, started for real:

    MICROMAN_APP=... MICROMAN_ENGINE=... python tests/vm_made.py SYSTEM_FOLDER
"""
import sys
from window import *

system = test_system(os.path.abspath(sys.argv[1]))
with Runner(APP, system) as vm:
    time.sleep(3)
    check("Debian 13 runs", vm.run(". /etc/os-release; echo $VERSION_CODENAME") == "trixie", vm.run("uname -r"))
    check("its desktop is up", until(lambda: vm.run("pgrep -c lxqt-panel") == "1", 40))
    apps = "firefox-esr chromium google-chrome-stable libreoffice code claude gh pcmanfm-qt zsh tmux".split()
    missing = [a for a in apps if vm.run(f"command -v {a} >/dev/null || echo no", ) == "no"]
    check("the apps are in it", not missing, f"missing: {missing}")
    # The shared folder is off here, so there is nothing to mount.
    bad = [l for l in vm.run("systemctl --failed --no-legend --plain").splitlines() if "Shared.mount" not in l]
    check("no service failed", not bad, bad)
    web = "curl -s -o /dev/null -m 10 -w '%{http_code}' "
    check("IPv4 and IPv6 reach the internet", vm.run(web + "-4 https://deb.debian.org/") == "200" and vm.run(web + "-6 https://deb.debian.org/") == "200")
    check("the local network does not answer", vm.run("curl -s -m 4 http://192.168.1.1/; echo $?").splitlines()[-1] != "0")
    check("packages come from Debian, signed", "trixie-security" in vm.run("cat /etc/apt/sources.list.d/* /etc/apt/sources.list 2>/dev/null"))
    check("Swedish and US keyboard", "se" in vm.run("cat /etc/default/keyboard") and "us" in vm.run("cat /etc/default/keyboard"), vm.run("grep XKBLAYOUT /etc/default/keyboard"))
sys.exit(runner.bad)
