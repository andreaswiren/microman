"""IPv6 and several network adapters in a real VM: `one` or `several`.
The PC itself needs IPv6 internet."""
import glob, json, socket, sys, time
import runner
from runner import *

CODE = "curl -s -o /dev/null -m 10 -w '%{http_code}' "


def one():
    own = sorted({a[4][0] for a in socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET6) if a[4][0][0] in "23"})
    with Runner(APP, test_system(), name="Six") as vm:
        # The addresses are handed out a moment after the VM first answers.
        vm.run("for i in $(seq 60); do ip -6 route show default | grep -q . && break; sleep .5; done; sleep 1", 40)
        text = vm.run("ip -br addr show nat0; ip -6 route; cat /etc/resolv.conf")
        check("both addresses", "10.77.77.2/24" in text and "fd77:77:77::2/64" in text and "fe80" not in text, text)
        check("IPv6 internet", vm.run(CODE + "-6 https://ipv6.google.com/") == "200" and vm.run(CODE + "-6 https://deb.debian.org/") == "200")
        check("IPv4 internet", vm.run(CODE + "-4 https://deb.debian.org/") == "200")
        check("by address", vm.run(CODE + "-k 'https://[2606:4700:4700::1111]/'") not in ("000", ""))
        out = vm.run("ping -6 -c2 -W3 2606:4700:4700::1111; ping -6 -c1 -W2 fd77:77:77::1; ping -4 -c1 -W2 10.77.77.1; ping -6 -s 3000 -M dont -c1 -W2 2606:4700:4700::1111 | tail -2")
        check("ping, also to the gateway", out.count(" 0% packet loss") >= 3, out[-900:])
        out = vm.run("timeout 40 tracepath -6 -n -m 12 2606:4700:4700::1111")
        check("trace", "reached" in out, out[-600:])
        check("no router of your own network in it", not any(o[:14] in out for o in own), own)
        check("DNS over both", vm.run("dig +short @fd77:77:77::1 deb.debian.org AAAA; dig +short @10.77.77.1 one.one.one.one AAAA; dig +short @2620:fe::fe one.one.one.one AAAA").count("2606:4700:4700::1111") == 2)
        check("DNS over TCP", vm.run("dig +tcp +short @fd77:77:77::1 one.one.one.one AAAA").count("2606:4700:4700") >= 1)
        speed = float(vm.run("curl -6 -s -m 8 -o /dev/null -w '%{speed_download}' 'https://speed.cloudflare.com/__down?bytes=90000000'") or 0) / 1e6
        check("download", speed > 1, f"{speed:.0f} MB/s")
        out = vm.run("for i in $(seq 20); do curl -6 -s -m 20 https://deb.debian.org/debian/dists/trixie/Release | sha256sum & done | sort -u | wc -l; wait")
        check("20 downloads at once are the same", out == "1", out)
        out = vm.run("apt-get -o Acquire::ForceIPv6=true update 2>&1 | tail -3", root=True, timeout=90)
        check("updates over IPv6", vm.code == 0 and "Err" not in out and "Failed" not in out, out)
        vm.run("nft flush ruleset", root=True)
        out = vm.run("; ".join(f"timeout 3 bash -c '</dev/tcp/{ip}/{port}' 2>/dev/null && echo LEAK {ip} {port}" for ip in own for port in (135, 445)))
        check("this PC's own addresses are out of reach", own and "LEAK" not in out, own)
        vm.run("systemctl restart nftables", root=True)
        check("the VM's own firewall is back", vm.code == 0 and vm.run(CODE + "-6 https://deb.debian.org/") == "200")

        saved = vm.saved()
        saved["vm"]["allow"] = ["ipv6.google.com:443", "[2620:fe::/48]:443"]
        vm.write(saved), vm.ask("reload")
        got = [vm.run(CODE + u) for u in ("-6 https://ipv6.google.com/", "-6 https://deb.debian.org/", "-6 -k 'https://[2606:4700:4700::1111]/'", "-6 -k 'https://[2620:fe::fe]/'")]
        check("allow-list", got[0] == "200" and got[1:3] == ["000"] * 2 and got[3] != "000", got)
        log = [json.loads(l) for f in glob.glob(vm.folder + "/logs/traffic-*.jsonl") for l in open(f, encoding="utf8")]
        check("log", any(e["detail"].startswith("AAAA 2") for e in log) and any(e["target"] == "ipv6.google.com:443" and not e["blocked"] for e in log)
              and any(e["target"].startswith("[2606:4700:4700::1111]") or "2606:4700:4700::1111" in e["detail"] for e in log if e["blocked"]))
        vm.stop()


def several():
    addresses = [{}, {"ip": "10.0.5.20/24", "ip6": "fd12:3456::20/64", "gateway6": "fd12:3456::9"}]
    vm = Runner(APP, test_system(), vm={"networks": ["limited"] * 3, "addresses": addresses})
    with vm:
        time.sleep(3)
        show = lambda: vm.run("for n in nat0 nat1 nat2; do ip -br addr show $n 2>&1; done")
        right = lambda t: all(a in l for l, a in zip(t.splitlines(), ("fd77:77:77::2/64", "10.0.5.20/24 fd12:3456::20/64", "fd77:77:75::2/64"))) and len(t.splitlines()) == 3
        text = show()
        check("each has its own addresses", right(text), text + str(vm.status.get("error")))
        reach = lambda how, site="https://deb.debian.org/": vm.run(CODE + how + " " + site)
        got = {how: reach(how) for how in ("-4", "-6", "-4 --interface nat1", "-6 --interface nat2", "--interface 10.0.5.20", "--interface fd12:3456::20", "--interface fd77:77:75::2")}
        check("each reaches the internet, by name or address", set(got.values()) == {"200"}, got)
        vm.run("(curl -s -m 5 --interface fd12:3456::20 -o /dev/null 'https://speed.cloudflare.com/__down?bytes=90000000' &) ; sleep 1")
        most = [0, 0, 0]
        for _ in range(25):
            most = [max(m, n[0]) for m, n in zip(most, vm.status["stats"]["net"])]
            time.sleep(0.2)
        check("traffic is counted per adapter", most[1] > 1 > max(most[0], most[2]), most)
        given = vm.saved()["given"]["network"]
        vm.stop()
        vm.start()
        time.sleep(3)
        text = show()
        check("the same after a restart", right(text) and vm.saved()["given"]["network"] == given, text)
        vm.stop()
        saved = vm.saved()
        saved["vm"]["networks"], saved["vm"]["addresses"] = ["limited"] * 2, addresses[1:]
        vm.write(saved), vm.start()
        time.sleep(3)
        text = show()
        check("after one was removed", "10.0.5.20/24" in text.splitlines()[0] and "fd77:77:76::2" in text.splitlines()[1] and reach("-6") == "200", text)
        vm.stop()
        saved = vm.saved()
        saved["vm"]["networks"], saved["vm"]["addresses"] = [], []
        vm.write(saved), vm.start()
        check("without any", vm.run("ls /sys/class/net").split() == ["lo"])
        vm.stop()


private_desktop()
{"one": one, "several": several}[sys.argv[1]]()
sys.exit(runner.bad)
