"""A system that Microman knows nothing about, from an ISO file.

    python tests/vm_iso.py make            builds a small bootable ISO file in a Debian VM
    python tests/vm_iso.py fast | plain    installs and runs it, with virtio or ordinary hardware
    python tests/vm_iso.py secure          the same with UEFI, Secure Boot and a TPM, as for Windows 11
    python tests/vm_iso.py signed          Secure Boot refuses a changed system

The system says what it finds on its serial port, which is in logs/console.log.
"""
import base64, glob, re, sys, time
import runner
from runner import *

ISO = ROOT + "/build/toy.iso"
INIT = r"""#!/bin/busybox sh
/bin/busybox --install -s /bin; export PATH=/bin:/sbin:/usr/bin:/usr/sbin
mkdir -p /proc /sys /dev /run /tmp /var/lib/dhcpcd /var/run /mnt; mount -t proc p /proc; mount -t sysfs s /sys; mount -t devtmpfs d /dev; ln -sf /proc/self/fd /dev/fd
exec >/dev/ttyS0 2>&1
echo 1 > /proc/sys/kernel/printk
say() { echo "TOY $*"; }
for m in virtio_pci virtio_blk virtio_net virtio_console ahci sd_mod sr_mod e1000e isofs af_packet ipv6 virtio_gpu bochs 9pnet_virtio 9p hid_generic usbhid xhci_pci psmouse atkbd vfat acpi_cpufreq button evdev tpm_crb tpm_tis efivarfs; do modprobe $m 2>/dev/null; done
sleep 3
disk=$(ls /sys/block | grep -E '^(vda|sda)$' | while read d; do [ "$(cat /sys/block/$d/size)" -gt 2048 ] && echo $d; done | head -1)
say disk $disk $(cat /sys/block/$disk/size)
say card $(basename $(readlink /sys/class/net/e*/device/driver))
say screens $(ls /sys/class/drm 2>/dev/null | grep -c card)
say inputs $(grep -c '^N:' /proc/bus/input/devices)
if [ -d /sys/firmware/efi ]; then
  mount -t efivarfs e /sys/firmware/efi/efivars; say firmware UEFI; v=8be4df61-93ca-11d2-aa0d-00e098032b8c; f=/sys/firmware/efi/efivars
  last() { tail -c 1 $f/$1-$v | od -An -tu1; }; say secure $(last SecureBoot) of $(last SetupMode); say lockdown $(cat /sys/kernel/security/lockdown 2>/dev/null)
else say firmware BIOS; fi
# Four bytes in the TPM, written the first time.
tpm() { printf "$1" >&3; dd bs=4096 count=1 <&3 2>/dev/null | od -An -v -tx1 | tr -d ' \n'; }
if [ -c /dev/tpm0 ]; then
  say tpm $(cat /sys/class/tpm/tpm0/tpm_version_major); say pcr7 $(cat /sys/class/tpm/tpm0/pcr-sha256/7)
  exec 3<>/dev/tpm0; o='\100\0\0\1'; p='\1\200\0\1'; a='\0\0\0\11\100\0\0\11\0\0\0\0\0'
  get="\200\2\0\0\0\43\0\0\1\116$o$p$a\0\4\0\0"; was=$(tpm "$get")
  tpm "\200\2\0\0\0\55\0\0\1\52$o$a\0\0\0\16$p\0\13\0\2\0\2\0\0\0\4" >/dev/null
  tpm "\200\2\0\0\0\47\0\0\1\67$o$p$a\0\4kept\0\0" >/dev/null
  say kept $(echo $was | grep -q 6b657074 && echo before) $(tpm "$get" | grep -q 6b657074 && echo now); exec 3>&-
fi
say memory $(awk '/MemTotal/{print int($2/1024)}' /proc/meminfo)
if [ "$(cat /sys/block/sr0/size)" -gt 8 ] && ! dd if=/dev/$disk bs=1 skip=32769 count=5 2>/dev/null | grep -q CD001; then
  dd if=/dev/sr0 of=/dev/$disk bs=1M 2>/dev/null; sync; say installed
else say runs from the disk; fi
i=$(ls /sys/class/net | grep -v lo | head -1); ip link set lo up; ip link set $i up
dhcpcd -q -w -t 25 $i 2>/dev/null
for n in $(seq 30); do ip -4 -o addr show $i | grep -q inet && ip -6 -o addr show $i scope global | grep -v tentative | grep -q inet6 && break; sleep 1; done; say waited $n; sleep 1
dns=$( (dhcpcd -4 -U $i; dhcpcd -6 -U $i) 2>/dev/null | tr -d "'" | awk -F= '/name_servers=/{print $2}')
[ -s /etc/resolv.conf ] || for n in $dns; do echo nameserver $n >> /etc/resolv.conf; done
say ip $(ip -4 -o addr show $i | awk '{print $4}'); say ip6 $(ip -6 -o addr show $i scope global | awk '{print $4}')
say route $(ip route | awk '/default/{print $3}'); say route6 $(ip -6 route | awk '/default/{print $3}')
say names $dns
ask() { curl $2 -sS -m 9 -o /dev/null -w '%{http_code} tcp=%{time_connect} tls=%{time_appconnect}' $3 2>&1; }
for n in 1 2 3 4 5 6 7 8 9 10; do
  for f in 4 6; do (say web$f$n $(ask web$f$n -$f https://example.com/)) & done
  [ $n -gt 3 ] || (say old$n $(ask old$n "--resolve www.debian.org:443:[2001:67c:2564:a119::77]" https://www.debian.org/)) &
  wait
done
say local $(curl -4 -s -m 4 -o /dev/null -w '%{http_code}' http://192.168.1.1/ 2>&1)
mkdir -p /mnt/s; mount -t 9p -o trans=virtio,version=9p2000.L clxqtshare /mnt/s 2>/dev/null && say share $(cat /mnt/s/hello)
qemu-ga -d -p $(ls /dev/virtio-ports/org.qemu.guest_agent.0 2>/dev/null || ls /dev/vport* | head -1) -f /run/ga.pid
say ready
n=0; while :; do
  for d in sr0 sr1; do c=empty; dd if=/dev/$d of=/dev/null bs=2048 count=1 2>/dev/null && c=full; [ $c != "$(cat /tmp/$d 2>/dev/null)" ] && { echo $c > /tmp/$d; say dvd $d $c; }; done; sleep 1
done
"""
MAKE = r"""set -e; export DEBIAN_FRONTEND=noninteractive
apt-get update -qq; apt-get install -y -qq --no-install-recommends xorriso shim-signed grub-efi-amd64-signed grub-efi-amd64-bin grub-pc-bin grub-common mtools busybox-static dhcpcd-base qemu-guest-agent curl ca-certificates >/dev/null
r=/tmp/root; k=$(ls /lib/modules | sort -V | tail -1); rm -rf $r /tmp/iso; mkdir -p $r/bin $r/etc $r/lib/modules /tmp/iso/boot/grub
cp /bin/busybox $r/bin/; cp /tmp/init $r/init; chmod 755 $r/init
put() { for f in "$@"; do mkdir -p $r$(dirname $f); cp -L $f $r$f; done; }
for b in /usr/sbin/dhcpcd /usr/sbin/qemu-ga /usr/bin/curl; do put $b; put $(ldd $b | grep -o '/[^ ]*'); done
put $(ls /lib/x86_64-linux-gnu/libnss_files.so.2 /lib/x86_64-linux-gnu/libnss_dns.so.2) /etc/ssl/certs/ca-certificates.crt
cp -r /usr/lib/dhcpcd $r/usr/lib/; cp /etc/dhcpcd.conf $r/etc/; mkdir -p $r/usr/sbin
printf '#!/bin/busybox sh\nexec /bin/busybox poweroff -f\n' > $r/bin/shutdown; chmod 755 $r/bin/shutdown; mkdir -p $r/sbin; ln -s /bin/shutdown $r/sbin/shutdown
echo 'root:x:0:0::/:/bin/sh
dhcpcd:x:100:100::/var/lib/dhcpcd:/bin/sh' > $r/etc/passwd; echo 'root:x:0:
dhcpcd:x:100:' > $r/etc/group; echo 'hosts: files dns' > $r/etc/nsswitch.conf; printf 'PRETTY_NAME="Toy Linux 1"\nID=toy\nVERSION_ID=1\n' > $r/etc/os-release
for m in virtio_pci virtio_blk virtio_net virtio_console ahci sd_mod sr_mod e1000e isofs af_packet virtio_gpu bochs 9pnet_virtio 9p usbhid hid_generic xhci_pci psmouse button evdev tpm_crb tpm_tis efivarfs; do
  modprobe -S $k --show-depends $m 2>/dev/null | awk '/^insmod/{print $2}'; done | sort -u | while read f; do mkdir -p $r$(dirname $f); cp $f $r$f; done
cp /lib/modules/$k/modules.order /lib/modules/$k/modules.builtin* $r/lib/modules/$k/ 2>/dev/null || true; find $r/lib/modules -name '*.xz' -exec xz -d {} +; depmod -b $r $k
(cd $r; find . | cpio -o -H newc --quiet | gzip -1) > /tmp/iso/boot/initrd; cp /boot/vmlinuz-$k /tmp/iso/boot/vmlinuz
echo 'set timeout=0
menuentry toy { linux /boot/vmlinuz console=ttyS0 quiet
initrd /boot/initrd }' > /tmp/iso/boot/grub/grub.cfg
mkdir -p /tmp/iso/.disk; echo toy > /tmp/iso/.disk/info; dd if=/dev/zero of=/tmp/efi.img bs=1M count=6 2>/dev/null
mformat -i /tmp/efi.img ::; mmd -i /tmp/efi.img ::/EFI ::/EFI/BOOT; mcopy -i /tmp/efi.img /usr/lib/shim/shimx64.efi.signed ::/EFI/BOOT/BOOTX64.EFI
mcopy -i /tmp/efi.img /usr/lib/grub/x86_64-efi-signed/gcdx64.efi.signed ::/EFI/BOOT/grubx64.efi
grub-mkrescue -d /usr/lib/grub/i386-pc -o /tmp/toy.iso /tmp/iso -append_partition 2 0xef /tmp/efi.img -eltorito-alt-boot -e --interval:appended_partition_2:all:: -no-emul-boot >/tmp/mk.log 2>&1 || tail -5 /tmp/mk.log; ls -l /tmp/toy.iso; chmod 644 /tmp/toy.iso
"""


def make():
    share = tempfile.mkdtemp(prefix="share-", dir=ROOT + "/build")
    with Runner(APP, test_system(), share={"on": True, "folder": share, "read_only": False}, first=[]) as vm:
        import base64
        for name, text in (("init", INIT), ("make", MAKE)):
            vm.run(f"echo {base64.b64encode(text.encode()).decode()} | base64 -d > /tmp/{name}")
        print(vm.run("bash /tmp/make 2>&1 | tail -15", root=True, timeout=400))
        where = vm.run("findmnt -n -t 9p -o TARGET || true").split("\n")[0] or "/mnt/toy"
        print(vm.run(f"mkdir -p {where}; mountpoint -q {where} || mount -t 9p -o trans=virtio,version=9p2000.L clxqtshare {where}; cp /tmp/toy.iso {where}/ && sync && ls -l {where}", root=True))
        shutil.move(share + "/toy.iso", ISO)
        vm.stop()
    shutil.rmtree(share, ignore_errors=True)
    check("an ISO file is made", os.path.getsize(ISO) > 5 << 20, os.path.getsize(ISO) >> 20)


def said(vm, since=0):
    text = open(vm.folder + "/logs/console.log", "rb").read()[since:].decode(errors="replace")
    return {l.split()[1]: " ".join(l.split()[2:]) for l in re.findall(r"TOY [^\r\n]*", text) if len(l.split()) > 1}


def hear(vm, word, since=0, most=70):
    end = time.time() + most
    while word not in said(vm, since):
        if time.time() > end or vm.p.poll() is not None:
            print("the console:", said(vm, since), vm.status, vm.over, vm.log("console")[-600:], vm.log("vm")[-600:], vm.log("engine")[-600:])
            raise RuntimeError(f"it never said {word}")
        time.sleep(.2)
    return said(vm, since)


def run(fast, secure=False):
    share = tempfile.mkdtemp(prefix="share-", dir=ROOT + "/build")
    open(share + "/hello", "w").write("from Windows")
    data, name = tempfile.mkdtemp(prefix="mm-"), "Toy"
    folder = f"{data}/VMs/{name}"
    os.makedirs(folder)
    subprocess.run([test_system() + "/engine-test/bin/qemu-img.exe", "create", "-q", "-f", "qcow2", folder + "/disk.qcow2", "1100M"], check=True)
    vm = {"name": name, "cpus": 2, "memory": 512, "system": "iso", "desktop": "installer", "os": "apt", "virtio": fast, "dvd": ISO, "disk": "1100 MB",
          "addresses": [{"ip": "10.0.9.7/24", "gateway": "", "ip6": "fd12::7/64", "gateway6": ""}], "networks": ["limited"],
          "uefi": secure, "secure_boot": secure, "tpm": secure}
    with open(folder + "/vm.json", "w") as f:
        json.dump({"synced": [], "first": [], "vm": vm, "share": {"on": True, "folder": share, "read_only": False}}, f)
    v = Runner(APP, test_system(), data=data, name=name)
    log = lambda: os.path.getsize(folder + "/logs/console.log")
    try:
        v.start()
        got = first = hear(v, "ready")
        print("   ", got)
        check("the installer starts from the DVD, with an empty disk", "installed" in got)
        check("it finds its disk, screen, keyboard and mouse", got["disk"].split() == ["vda" if fast else "sda", str(1100 << 11)] and int(got["screens"]) >= 1 and int(got["inputs"]) >= 2)
        check("and the right network card", got["card"] == ("virtio_net" if fast else "e1000e"))
        if secure:
            check("it started with UEFI and Secure Boot", got["firmware"] == "UEFI" and got["secure"] == "1 of 0", (got.get("secure"), got.get("lockdown")))
            check("it has a new TPM 2.0 that measured the start", got.get("tpm") == "2" and got["kept"] == "now" and int(got["pcr7"], 16) > 0, (got.get("tpm"), got.get("kept"), got.get("pcr7")))
        else:
            check("it started with BIOS and has no TPM", got["firmware"] == "BIOS" and "tpm" not in got)
        check("DHCP gives the chosen addresses", got["ip"].startswith("10.0.9.7/") and "fd12::7/" in got["ip6"], (got["ip"], got["ip6"]))
        web = [got[f"web{f}{n}"] for n in range(1, 11) for f in (4, 6)]
        print("    a busy server:", [got.get(f"old{n}", "")[:60] for n in range(1, 11)])
        print("    broken off:", [l for f in os.listdir(folder + "/logs") if f.startswith("traffic-") for l in open(folder + "/logs/" + f, encoding="utf8") if "Broken" in l])
        check("the internet is reached over IPv4 and IPv6, every time", all(w.startswith("200") for w in web), [w for w in web if not w.startswith("200")] or web[:2])
        check("the local network is not", got["local"] == "000", got["local"])
        if fast:
            check("the shared folder can be mounted", got.get("share") == "from Windows", got.get("share"))
        end = time.time() + 25
        while not v.status.get("agent") and time.time() < end:
            time.sleep(.3)
        check("the guest agent is found", v.status.get("agent") == "Toy Linux 1", v.status)
        # Commands through the guest agent.
        v.run("id -u; echo åäö; exit 7")
        check("a command runs through the agent, with its exit code", v.run("echo åäö; echo wrong >&2; exit 7") == "åäö\nwrong" and v.code == 7, v.code)
        check("much output arrives whole", len(v.run("head -c 3000000 /dev/zero | tr '\\0' x")) == 3000000)
        began = time.time()
        v.ask("exec", cmd="sleep 60", seconds=2)
        check("a command that takes too long is stopped", time.time() - began < 6 and v.run("ps | grep -c '[s]leep 60'") == "0", time.time() - began)
        # A stand-in for Windows, which keeps what it was asked to run.
        v.run("printf '#!/bin/sh\\nwhile [ $# -gt 1 ]; do shift; done; echo $1 > /tmp/asked; exit $(cat /tmp/code)\\n' > /bin/powershell.exe; chmod 755 /bin/powershell.exe; echo 0 > /tmp/code")
        was = v.saved()
        v.write({**was, "vm": {**was["vm"], "os": "windows"}})
        v.ask("install", ids=["GodotEngine.GodotEngine", "Unity.UnityHub"])
        try:
            v.ask("install", ids=["x & calc"]), check("only names of apps are installed", False)
        except RuntimeError as e:
            check("only names of apps are installed", "not names" in str(e), e)
        v.write(was)
        asked = base64.b64decode(v.run("cat /tmp/asked; echo 1 > /tmp/code")).decode("utf-16-le")
        check("Windows is asked to install the apps", "winget install --exact GodotEngine.GodotEngine Unity.UnityHub'" in asked and "LogonType Interactive" in asked, asked)
        v.write({**was, "vm": {**was["vm"], "os": "windows"}})
        try:
            v.ask("install", ids=["Unity.UnityHub"]), check("a failure is told", False)
        except RuntimeError as e:
            check("a failure is told", "Not installed" in str(e), e)
        v.write(was)
        # Other DVDs while it runs.
        s, at = v.saved(), log()
        s["vm"]["dvd"], s["vm"]["dvd2"] = "", ISO
        v.write(s), v.ask("reload")
        end = time.time() + 20
        dvds = lambda: re.findall(r"TOY dvd (sr\d) (\w+)", open(folder + "/logs/console.log", "rb").read()[at:].decode(errors="replace"))
        while len(dvds()) < 2 and time.time() < end:
            time.sleep(.3)
        last = dict(dvds())
        check("DVDs are exchanged while it runs", last == {"sr0": "empty", "sr1": "full"}, dvds())
        began = time.time()
        v.ask("shutdown"), v.p.wait(40)
        check("the agent shuts it down", v.p.returncode == 0, round(time.time() - began, 1))
        s["vm"]["dvd2"] = ""
        v.write(s)
        at = log() if os.path.exists(folder + "/logs/console.log") else 0
        v.start()
        time.sleep(1)
        at = 0 if log() < at else at
        got = hear(v, "ready", at)
        check("then it starts from its disk", got.get("runs") == "from the disk", got)
        if secure:
            check("the TPM kept what was in it, and measures the same", got["kept"] == "before now" and got["pcr7"] == first["pcr7"], got["kept"])
        v.stop()
        s["vm"]["dvd"] = share + "/gone.iso"
        v.write(s)
        try:
            v.start(), check("a missing ISO file is named", False)
        except RuntimeError as e:
            check("a missing ISO file is named", "gone.iso" in str(e), str(e)[:300])
    finally:
        if v.p.poll() is None:
            v.p.kill(), v.p.wait()
        time.sleep(.3), shutil.rmtree(share, ignore_errors=True), shutil.rmtree(data, ignore_errors=True)


def signed():
    """Secure Boot refuses what was changed."""
    data = tempfile.mkdtemp(prefix="mm-")
    folder, bad, whole = data + "/VMs/Toy", data + "/changed.iso", open(ISO, "rb").read()
    os.makedirs(folder)
    at = whole.index(b"UEFI SHIM")
    open(bad, "wb").write(whole[:at] + b"X" + whole[at + 1:])
    vm = {"name": "Toy", "cpus": 2, "memory": 512, "system": "iso", "desktop": "installer", "os": "apt", "virtio": True, "networks": ["limited"], "uefi": True}
    try:
        # The same VM, so its firmware keeps the keys when Secure Boot is turned off.
        for iso, on in ((ISO, True), (bad, True), (bad, False)):
            for f in glob.glob(folder + "/disk.qcow2") + glob.glob(folder + "/logs/console.log"):
                os.remove(f)
            subprocess.run([test_system() + "/engine-test/bin/qemu-img.exe", "create", "-q", "-f", "qcow2", folder + "/disk.qcow2", "1100M"], check=True)
            with open(folder + "/vm.json", "w") as f:
                json.dump({"synced": [], "first": [], "vm": {**vm, "dvd": iso, "secure_boot": on}}, f)
            with Runner(APP, test_system(), data=data, name="Toy") as v:
                end = time.time() + 30
                text = lambda: open(folder + "/logs/console.log", "rb").read() if os.path.exists(folder + "/logs/console.log") else b""
                while not (refused := b"Access Denied" in text()) and "secure" not in said(v) and time.time() < end:
                    time.sleep(.2)
                got = said(v).get("secure")
                v.stop("kill")
                if iso == ISO:
                    check("a signed system starts with Secure Boot", got == "1 of 0" and not refused, (got, refused))
                elif on:
                    check("a changed one is refused", refused and got is None, (got, refused))
                else:
                    check("and starts without Secure Boot", got == "0 of 0" and not refused, (got, refused))
    finally:
        shutil.rmtree(data, ignore_errors=True)


if __name__ == "__main__":
    if sys.argv[1] == "signed":
        signed(), sys.exit(runner.bad)
    make() if sys.argv[1] == "make" else run(sys.argv[1] == "fast", sys.argv[1] == "secure")
    sys.exit(runner.bad)
