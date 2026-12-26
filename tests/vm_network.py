"""Isolation as root inside the VM, with the VM's own firewall removed. Then
real traffic, the allow-list, the traffic log and the shared folder."""
import base64, glob, json, re, socket, subprocess, sys, time
import runner
from runner import *

private_desktop()
# Places of this PC and its network that Windows itself does reach now.
own = {a[4][0] for a in socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET)}
routers = set(re.findall(r"0\.0\.0\.0\s+0\.0\.0\.0\s+(\d+\.\d+\.\d+\.\d+)", subprocess.run(["route", "print", "-4"], capture_output=True, text=True).stdout))
own |= {a[4][0] for a in socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET6) if not a[4][0].startswith("fe80")}
reach = []
for ip, port in [(ip, p) for ip in own for p in (445, 135)] + [(ip, p) for ip in routers for p in (80, 443, 53)]:
    with socket.socket(socket.AF_INET6 if ":" in ip else socket.AF_INET) as s:
        s.settimeout(0.7)
        if s.connect_ex((ip, port)) == 0:
            reach.append(f"{ip}:{port}")
with Runner(APP, test_system(), name="Net", share={"on": False}) as vm:
    check("there is something local to protect", len(reach) >= 2, f"{len(reach)} open local ports that Windows reaches")
    # Until its network is set up. That also loads the firewall that the script removes.
    end = time.time() + 30
    while not vm.saved().get("given", {}).get("network") and time.time() < end:
        time.sleep(0.3)
    check("its network is set up", vm.saved()["given"]["network"] != "")
    script = base64.b64encode(open(ROOT + "/tests/isolation-guest.sh", "rb").read().replace(b"\r\n", b"\n")).decode()
    text = vm.run(f"echo {script} | base64 -d > /tmp/i.sh; bash /tmp/i.sh {' '.join(reach)}", root=True, timeout=150)
    print(text)
    check("also this PC's own IPv6 addresses", any(t.count(":") > 1 for t in reach), reach)
    check("isolated", text.count("RESULT: isolated") == 1 and "LEAK" not in text and vm.code == 0)
    check("the web works", text.count("\n200 ") + text.count("\n30") >= 2)

    big = ["-m", "8", "-w", "%{speed_download}", "https://speed.cloudflare.com/__down?bytes=90000000"]
    host = float(subprocess.run(["curl", "-s", "-o", "NUL"] + big, capture_output=True, text=True).stdout or 0) / 1e6
    speed = float(vm.run("curl -s -o /dev/null " + " ".join(f"'{b}'" for b in big)) or 0) / 1e6
    check("download", speed > 1, f"{speed:.0f} MB/s in the VM, {host:.0f} MB/s in Windows")
    out = vm.run("dd if=/dev/urandom of=/tmp/a bs=1M count=20 2>/dev/null; for i in $(seq 30); do curl -s -m 20 https://deb.debian.org/debian/dists/trixie/Release | sha256sum & done | sort -u | wc -l; wait")
    check("30 downloads at once are the same", out == "1", out)
    check("large answers over DNS", vm.run("dig +short +tcp debian.org A | wc -l; dig +short debian.org TXT | wc -l").split()[0] != "0")

    saved = vm.saved()
    saved["vm"]["allow"] = ["deb.debian.org:443", "9.9.9.9:443"]
    vm.write(saved), vm.ask("reload")
    ok = lambda u: vm.run(f"curl -s -o /dev/null -m 6 -w '%{{http_code}}' {u}")
    got = [ok(u) for u in ("https://deb.debian.org/", "http://deb.debian.org/", "https://www.google.com/", "https://1.1.1.1/", "https://9.9.9.9/")]
    check("allow-list", got[0] == "200" and got[1:4] == ["000"] * 3 and got[4] != "000", got)
    pings = vm.run("ping -c1 -W2 1.1.1.1 | tail -3; ping -c1 -W3 9.9.9.9 | tail -3")
    check("pings follow the list", pings.count(" 0% packet loss") == 1 and pings.count(" 100% packet loss") == 1, pings)
    saved = vm.saved()
    saved["vm"]["allow"] = None
    vm.write(saved), vm.ask("reload")
    check("without the list again", ok("https://www.google.com/") == "200")

    log = [json.loads(l) for f in glob.glob(vm.folder + "/logs/traffic-*.jsonl") for l in open(f, encoding="utf8")]
    has = lambda **w: any(all(w[k] in str(e[k]) for k in w) for e in log)
    check("log", has(kind="DNS", target="deb.debian.org") and has(kind="TCP", target="deb.debian.org:443", blocked="False")
          and has(target="169.254.169.254", blocked="True") and has(detail="allow-list", blocked="True"), f"{len(log)} lines")
    print(*log[-6:], sep="\n")

    # Statistics and alerts, from what a real VM does.
    vm.run("for p in $(seq 1000 1020); do (timeout 0.3 bash -c \"</dev/tcp/1.1.1.1/$p\" 2>/dev/null &); done; for i in 1 2 3 4 5 6 7; do (timeout 0.3 bash -c \"</dev/tcp/192.168.77.$i/445\" 2>/dev/null &); done; sleep 7")
    day = json.load(open(glob.glob(vm.folder + "/logs/stats-*.json")[0], encoding="utf8"))
    print(json.dumps(day)[:1500])
    alerts = json.dumps(day["alerts"])
    check("a port scan gives an alert", "1.1.1.1" in alerts and "scan" in alerts.lower(), alerts[:700])
    check("so does looking for local devices", "local" in alerts.lower() or "devices" in alerts.lower())
    down = sum(h["down"] for h in (day["hours"].values() if isinstance(day["hours"], dict) else day["hours"]))
    check("the downloads are counted", down > 20e6, f"{down / 1e6:.0f} MB")
    vm.stop()

    # A shared folder, one that may be written and then only read.
    share = os.path.normpath(ROOT + "/build/Shared å")
    for read_only in (False, True):
        saved = vm.saved()
        saved["share"] = {"on": True, "folder": share, "read_only": read_only}
        vm.write(saved), vm.start()
        if not read_only:
            open(share + "/från Windows.txt", "w").write("hej")
            check("shared folder", vm.run("cat ~/Shared/från*; echo svar > ~/Shared/svar.txt; cat ~/Shared/svar.txt") == "hejsvar" and open(share + "/svar.txt").read() == "svar\n")
        else:
            check("read-only shared folder", vm.run("cat ~/Shared/svar.txt; (echo x > ~/Shared/nej.txt) 2>/dev/null; echo $?") == "svar\n1" and not os.path.exists(share + "/nej.txt"))
        vm.stop()
    for f in os.listdir(share):
        os.remove(share + "/" + f)
    os.rmdir(share)
sys.exit(runner.bad)
