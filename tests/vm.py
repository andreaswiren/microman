"""A throwaway VM for builds and tests, driven over its serial console.

  with VM(root, disks=[...]) as vm: print(vm.sh("uname -a"))

The system disk is never written: changes go to a temporary file that is
deleted afterwards. Networking is QEMU's own user
network on the guest's fixed address, so it does NOT test Microman's filter.
"""
import base64, glob, json, os, shutil, socket, subprocess, tempfile, time, zlib


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class VM:
    def __init__(self, root, base=None, disks=(), cpus=8, memory=8192, log=None,
                 display="none", gpu="virtio-gpu-pci,xres=1280,yres=800", extra=(), begin=True):
        qemu = glob.glob(root + "/runtime/*/bin/qemu-system-x86_64.exe")[0]
        base = base or glob.glob(root + "/images/base-*.qcow2")[0]
        ser, qmp = port(), port()
        # Our own overlay: QEMU's snapshot=on leaves its file behind on Windows.
        self.tmp = tempfile.mkdtemp(prefix="microman-vm-")
        over = self.tmp + "/overlay.qcow2"
        subprocess.run([qemu.replace("system-x86_64", "img"), "create", "-q", "-f", "qcow2", "-F", "qcow2", "-b", os.path.abspath(base), over], check=True)
        a = [qemu, "-nodefaults", "-no-user-config", "-display", display, "-machine", "q35,accel=whpx,vmport=off", "-cpu", "host",
             "-smp", str(cpus), "-m", str(memory), "-vga", "none", "-device", gpu,
             "-device", "virtio-tablet-pci", "-device", "virtio-keyboard-pci",
             # The desktop's helper runs only when it has its channel; here nobody listens.
             "-device", "virtio-serial-pci", "-chardev", "null,id=bridge", "-device", "virtserialport,chardev=bridge,name=dev.compactlxqt.bridge",
             "-drive", f"if=none,id=d0,file={over},format=qcow2,cache=unsafe,discard=unmap", "-device", "virtio-blk-pci,drive=d0",
             "-netdev", "user,id=n0,net=10.77.77.0/24,host=10.77.77.1,dns=10.77.77.3", "-device", "virtio-net-pci,netdev=n0,romfile="]
        for i, (file, fmt) in enumerate(disks, 1):
            a += ["-drive", f"if=none,id=d{i},file={file},format={fmt},cache=unsafe,discard=unmap,detect-zeroes=unmap", "-device", f"virtio-blk-pci,drive=d{i}"]
        a += extra
        a += ["-serial", f"tcp:127.0.0.1:{ser},server=on,wait=on", "-qmp", f"tcp:127.0.0.1:{qmp},server=on,wait=off"]
        # A second control channel, for the program that shows the screen.
        self.screen = self.tmp + "/screen.sock"
        a += ["-qmp", "unix:" + self.screen.replace("\\", "/") + ",server=on,wait=off"]
        self.log, self.n, self.command, self.ports = log, 0, a, (ser, qmp)
        if begin:
            self.start()

    def popen(self):
        return subprocess.Popen(self.command, stdout=subprocess.DEVNULL, stderr=open(self.tmp + "/engine.log", "w"), creationflags=0x08000000)

    def start(self):
        self.buf = b""
        self.p = self.popen()
        time.sleep(1)
        self.s = socket.create_connection(("127.0.0.1", self.ports[0]), 10)
        self.s.settimeout(0.5)
        self.q = socket.create_connection(("127.0.0.1", self.ports[1]), 5).makefile("rw")
        self.q.readline()
        self.qmp("qmp_capabilities")

    def __enter__(self):
        self.until(b":~$ ", 90)
        self.s.sendall(b"exec bash --norc\nPS1=; PS2=; unset HISTFILE\n")
        # DNS goes to QEMU's resolver instead of Microman's.
        self.sh("stty -echo cols 200; echo nameserver 10.77.77.3 | sudo tee /etc/resolv.conf; sudo nft insert rule inet compact output ip daddr 10.77.77.3 accept")
        return self

    def restart(self):
        """Pulls the plug and starts again."""
        self.p.kill()
        self.p.wait()
        self.start()
        self.__enter__()

    def __exit__(self, *_):
        self.p.kill()
        self.p.wait()
        shutil.rmtree(self.tmp)

    def until(self, mark, timeout):
        end = time.time() + timeout
        while mark not in self.buf:
            if time.time() > end or self.p.poll() is not None:
                raise SystemExit(f"no {mark} from the VM (exit {self.p.poll()}): {self.buf[-1500:].decode('latin1')}")
            try:
                part = self.s.recv(65536)
                self.buf += part
                if self.log:
                    self.log.write(part)
                    self.log.flush()
            except socket.timeout:
                pass
        out, _, self.buf = self.buf.partition(mark)
        return out.decode("utf-8", "replace")

    def sh(self, cmd, timeout=60, check=False):
        """Runs a command and returns its output, or (output, code) with check."""
        self.n += 1
        n, code = self.n, base64.b64encode(cmd.encode()).decode()
        # In pieces: a terminal line holds at most 4096 characters.
        for i in range(0, len(code), 3000):
            self.s.sendall(f"C{'+' if i else ''}={code[i:i + 3000]}\n".encode())
        self.s.sendall(f'echo S""T{n}; bash -c "$(echo $C | base64 -d)" </dev/null; echo E""N{n}:$?:\n'.encode())
        self.until(f"ST{n}\r\n".encode(), 20)
        out = self.until(f"EN{n}:".encode(), timeout).replace("\r\n", "\n").strip()
        rc = int(self.until(b":", 10))
        return (out, rc) if check else out

    def put(self, path, data, mode="644"):
        code = base64.b64encode(zlib.compress(data)).decode()
        self.sh("rm -f /tmp/put")
        for i in range(0, len(code), 2500):
            self.sh(f"printf %s {code[i:i + 2500]} >> /tmp/put")
        self.sh(f"python3 -c 'import base64,zlib,sys;sys.stdout.buffer.write(zlib.decompress(base64.b64decode(open(\"/tmp/put\").read())))' > /tmp/put2; sudo install -D -m {mode} /tmp/put2 {path}")

    def qmp(self, cmd, **args):
        self.q.write(json.dumps({"execute": cmd, "arguments": args}) + "\n")
        self.q.flush()
        while True:
            r = json.loads(self.q.readline())
            if "return" in r or "error" in r:
                return r.get("return", r)

    def shot(self, file):
        self.qmp("screendump", filename=file, format="png")

    def click(self, x, y, button="left", w=1280, h=800):
        ev = lambda **d: self.qmp("input-send-event", events=[d])
        for axis, v, most in (("x", x, w), ("y", y, h)):
            ev(type="abs", data={"axis": axis, "value": int(v * 32767 / most)})
        time.sleep(0.15)
        if button:
            for down in (True, False):
                ev(type="btn", data={"button": button, "down": down})
                time.sleep(0.08)

    def keys(self, *names):
        """Keys pressed together, by QEMU name: keys("ctrl", "c")."""
        self.qmp("send-key", keys=[{"type": "qcode", "data": k} for k in names])
        time.sleep(0.1)
