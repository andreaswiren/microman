"""USB devices in a real VM, from a service that offers three made-up ones.

    python tests/vm_usb.py            a ready-made system
"""
import time
from usb_devices import Server
import runner
from runner import *

server = Server()
os.environ["MICROMAN_TEST_USB_PORT"] = str(server.port)


def until(f, seconds=15):
    end = time.time() + seconds
    while time.time() < end:
        if f():
            return True
        time.sleep(0.3)
    return False


def main():
    vm = Runner(APP, test_system(), vm={"usb": True})
    with vm:
        time.sleep(2)
        # ---- a disk: control and bulk
        vm.ask("usb", bus="1-1", name="Test disk")
        disk = lambda: vm.run("ls /dev/disk/by-id/ | grep -c 'usb-Microman_Test_disk.*0:0$'") == "1"
        check("the disk is there", until(disk), vm.run("lsusb; sudo dmesg | tail -20", ) if not disk() else "")
        check("it is in the list", vm.status.get("usb") == ["1-1"], vm.status.get("usb"))
        d = "$(readlink -f /dev/disk/by-id/usb-Microman_Test_disk*0:0)"
        out = vm.run(f"sudo mkfs.ext4 -q -F {d} && sudo mount {d} /mnt && head -c 9000000 /dev/urandom | sudo tee /mnt/a >/dev/null && sha256sum < /mnt/a && sudo umount /mnt && sudo sh -c 'echo 3 > /proc/sys/vm/drop_caches' && sudo mount -o ro {d} /mnt && sha256sum < /mnt/a; sudo umount /mnt")
        sums = out.split()
        check("files on it come back as they were", len(sums) == 4 and sums[0] == sums[2], out)
        check("the way that needs streams is not used", "Driver=usb-storage" in vm.run("lsusb -t") or "usb-storage" in vm.run("readlink /sys/bus/usb/devices/*/driver"), vm.run("lsusb -t"))
        # ---- a mouse: interrupt
        vm.ask("usb", bus="1-3", name="Test mouse")
        check("the mouse is there", until(lambda: "Test mouse" in vm.run("cat /proc/bus/input/devices")))
        event = vm.run("grep -A5 'Test mouse' /proc/bus/input/devices | grep -o 'event[0-9]*' | head -1")
        vm.run(f"sudo sh -c 'timeout 4 cat /dev/input/{event} | od -An -v -tx1 > /tmp/moves' >/dev/null 2>&1 & sleep 1; echo")
        server.devices["1-3"].moves += [bytes([0, 5, 0, 0]), bytes([0, 0, 7, 0])]
        time.sleep(4)
        moves = vm.run("cat /tmp/moves")
        check("it moves", "02 00 00 00 05 00 00 00" in " ".join(moves.split()) and "02 00 01 00 07 00 00 00" in " ".join(moves.split()), moves)
        # ---- a microphone: a steady stream
        vm.ask("usb", bus="1-2", name="Test microphone")
        there = until(lambda: "Test microphone" in vm.run("cat /proc/asound/cards"))
        check("the microphone is there", there, vm.run("cat /proc/asound/cards; sudo dmesg | tail -8"))
        card = vm.run("grep 'Test microphone' /proc/asound/cards | head -1 | awk '{print $1}'")
        heard = vm.run(f"""sudo python3 - <<'P'
import ctypes, struct, time
a = ctypes.CDLL('libasound.so.2'); p = ctypes.c_void_p()
r = a.snd_pcm_open(ctypes.byref(p), b'hw:{card},0', 1, 0)
r = r or a.snd_pcm_set_params(p, 2, 3, 1, 48000, 0, 200000) or a.snd_pcm_start(p)
b = ctypes.create_string_buffer(9600); data = b''; lost = 0; t = time.time()
for i in range(40):
    n = a.snd_pcm_readi(p, b, ctypes.c_ulong(4800)) if not r else -1
    if n < 0: lost += 1; a.snd_pcm_prepare(p); a.snd_pcm_start(p)
    else: data += b.raw[:n * 2]
s = struct.unpack('<%dh' % (len(data) // 2), data)[4800:]
up = sum(1 for x, y in zip(s, s[1:]) if x < 0 <= y)
print(r, lost, len(s), round(up / max(len(s), 1) * 48000), max(s or [0]), sum(1 for i in range(len(s) - 8) if not any(s[i:i + 8])), round(time.time() - t, 1))
P""")
        got = heard.split()[-7:]
        check("it hears the tone", len(got) == 7 and got[:2] == ["0", "0"] and 960 < int(got[3]) < 1040 and int(got[4]) > 11000 and int(got[5]) < 2000, heard)
        # ---- out again
        try:
            vm.ask("usb", bus="1-2")
            check("not twice", False)
        except RuntimeError as e:
            check("not twice", "already" in str(e), e)
        vm.ask("usb-away", bus="1-1")
        check("the disk goes", until(lambda: not disk()) and until(lambda: "1-1" not in server.taken))
        server.pull("1-3")
        check("a device that is unplugged goes", until(lambda: "Test mouse" not in vm.run("cat /proc/bus/input/devices")) and until(lambda: vm.status.get("usb") == ["1-2"]), vm.status.get("usb"))
        vm.ask("usb", bus="1-1", name="Test disk")
        check("and in once more", until(disk) and vm.run(f"sudo mount -o ro {d} /mnt && sha256sum < /mnt/a; sudo umount /mnt").split()[0] == sums[0])
        try:
            vm.ask("usb", bus="9-9")
            check("one that is not there is said", False)
        except RuntimeError as e:
            check("one that is not there is said", "not plugged in" in str(e), e)
        vm.stop()
    check("Windows gets them back when the VM stops", until(lambda: not server.taken), server.taken)


if __name__ == "__main__":
    main()
    sys.exit(runner.bad)
