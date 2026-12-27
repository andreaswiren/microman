"""Three USB devices that do not exist, offered as usbipd-win offers real ones.

1-1 a small disk, 1-2 a microphone that hears a steady tone, 1-3 a mouse that
moves when told. Together they use every kind of transfer USB has.
"""
import json, math, socket, struct, threading, time

IN, OUT = 1, 0


def descriptor(kind, *parts):
    data = b"".join(parts)
    return bytes([len(data) + 2, kind]) + data


def text(s):
    return descriptor(3, s.encode("utf-16-le"))


class Device:
    name, vendor, product, kind = "", 0x1234, 1, (0, 0, 0)
    speed, packet = 3, 64

    def __init__(self):
        self.calls, self.alt = [], {}

    def device(self):
        return descriptor(1, struct.pack("<HBBBBHHHBBBB", 0x200, *self.kind, self.packet, self.vendor, self.product, 0x100, 1, 2, 3, 1))

    def config(self):
        body = self.interfaces()
        count = len({body[i + 2] for i in self.starts(body, 4)})
        return descriptor(2, struct.pack("<HBBBBB", 9 + len(body), count, 1, 0, 0x80, 50)) + body

    @staticmethod
    def starts(body, kind):
        at = 0
        while at < len(body):
            if body[at + 1] == kind:
                yield at
            at += body[at]

    def control(self, setup, data):
        """What it answers, or None if it does not know."""
        kind, request, value, index, length = struct.unpack("<BBHHH", setup)
        self.calls.append((kind, request, value, index))
        if (kind, request) == (0x80, 6):
            which, n = value >> 8, value & 255
            strings = [descriptor(3, struct.pack("<H", 0x409)), text("Microman tests"), text(self.name), text("0123456789AB")]
            answer = {1: self.device, 2: self.config}.get(which, lambda: strings[n] if which == 3 and n < 4 else None)()
            return answer and answer[:length]
        if (kind, request) in ((0x00, 9), (0x02, 1), (0x00, 3), (0x00, 1), (0x00, 0x30), (0x00, 0x31)):
            return b""
        if (kind, request) == (0x01, 11):
            self.alt[index] = value
            return b""
        if kind & 0x80 and request == 0:
            return b"\0\0"
        return self.special(kind, request, value, index, length, data)

    def special(self, *_):
        return None


class Disk(Device):
    name, product = "Test disk", 1

    def __init__(self, size=16 << 20):
        super().__init__()
        self.data, self.answers, self.want, self.status = bytearray(size), [], None, None

    def interfaces(self):
        ends = lambda *n: b"".join(descriptor(5, struct.pack("<BBHB", e, 2, 512, 0)) for e in n)
        # The second one is the faster way that needs streams.
        return descriptor(4, bytes([0, 0, 2, 8, 6, 0x50, 0])) + ends(0x81, 0x02) + descriptor(4, bytes([0, 1, 4, 8, 6, 0x62, 0])) + ends(0x81, 0x02, 0x83, 0x04)

    def special(self, kind, request, *_):
        return {(0xA1, 0xFE): b"\0", (0x21, 0xFF): b""}.get((kind, request))

    def bulk(self, end, direction, data, length):
        if direction == OUT:
            if self.want:
                at, left, tag = self.want
                self.data[at:at + len(data)] = data
                self.want = (at + len(data), left - len(data), tag) if left > len(data) else None
                if not self.want:
                    self.answers.append(struct.pack("<4sIIB", b"USBS", tag, 0, 0))
                return len(data)
            sign, tag, size, flags, _, n = struct.unpack("<4sIIBBB", data[:15])
            assert sign == b"USBC", data
            self.command(tag, size, data[15:15 + n])
            return len(data)
        return self.answers.pop(0)[:length] if self.answers else None

    def command(self, tag, size, c):
        blocks, bad = len(self.data) // 512, 0
        if c[0] == 0x12:
            answer = bytes([0, 0x80, 5, 2, 31, 0, 0, 0]) + b"Microman" + b"Test disk       " + b"1.0 "
        elif c[0] == 0x25:
            answer = struct.pack(">II", blocks - 1, 512)
        elif c[0] in (0x28, 0x2A):
            at, n = struct.unpack(">I", c[2:6])[0] * 512, struct.unpack(">H", c[7:9])[0] * 512
            if c[0] == 0x2A:
                self.want = (at, n, tag)
                return
            answer = bytes(self.data[at:at + n])
        elif c[0] == 0x03:
            answer = bytes([0x70, 0, 5, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0x20, 0, 0, 0, 0, 0])
        elif c[0] == 0x1A:
            answer = bytes([3, 0, 0, 0])
        else:
            answer, bad = b"", 0 if c[0] in (0x00, 0x1E, 0x35, 0x1B) else 1
        if size:
            self.answers.append(answer[:size])
        self.answers.append(struct.pack("<4sIIB", b"USBS", tag, size - min(size, len(answer)), bad))


class Microphone(Device):
    """48000 samples of 16 bits a second, one channel."""
    name, product, speed = "Test microphone", 2, 2

    def __init__(self):
        super().__init__()
        self.at = 0

    def interfaces(self):
        cs = lambda *b: descriptor(0x24, bytes(b))
        control = cs(1, 0, 1, 30, 0, 1, 1) + cs(2, 1, 1, 2, 0, 1, 0, 0, 0, 0) + cs(3, 2, 1, 1, 0, 1, 0)
        assert len(control) == 30
        rate = (48000).to_bytes(3, "little")
        return (descriptor(4, bytes([0, 0, 0, 1, 1, 0, 0])) + control
                + descriptor(4, bytes([1, 0, 0, 1, 2, 0, 0])) + descriptor(4, bytes([1, 1, 1, 1, 2, 0, 0]))
                + cs(1, 2, 1, 1, 0) + cs(2, 1, 1, 2, 16, 1, *rate)
                + descriptor(5, struct.pack("<BBHBBB", 0x81, 5, 96, 1, 0, 0)) + descriptor(0x25, bytes([1, 0, 0, 0, 0])))

    def stream(self, lengths):
        """One piece for each millisecond."""
        pieces = []
        for n in lengths:
            samples = [int(12000 * math.sin(2 * math.pi * 1000 * (self.at + i) / 48000)) for i in range(48)]
            self.at += 48
            pieces.append(struct.pack("<48h", *samples)[:n])
        time.sleep(len(lengths) / 1000 * 0.9)
        return pieces


class Mouse(Device):
    name, product, speed = "Test mouse", 3, 2
    REPORT = bytes.fromhex("05010902a1010901a1000509190129031500250195037501810295017505810305010930093109381581257f750895038106c0c0")

    def __init__(self):
        super().__init__()
        self.moves = []

    def interfaces(self):
        return descriptor(4, bytes([0, 0, 1, 3, 1, 2, 0])) + descriptor(0x21, struct.pack("<HBBBH", 0x111, 0, 1, 0x22, len(self.REPORT))) + descriptor(5, struct.pack("<BBHB", 0x81, 3, 4, 10))

    def control(self, setup, data):
        if setup[:4] == bytes([0x81, 6, 0, 0x22]):
            return self.REPORT[:struct.unpack("<H", setup[6:])[0]]
        return super().control(setup, data)

    def special(self, kind, request, *_):
        return b"" if kind == 0x21 else None

    def interrupt(self):
        return self.moves.pop(0) if self.moves else None


class Server:
    """Speaks as the service of usbipd-win does."""

    def __init__(self):
        self.devices = {"1-1": Disk(), "1-2": Microphone(), "1-3": Mouse()}
        self.taken, self.lines, self.unlinked = set(), {}, 0
        self.door = socket.create_server(("127.0.0.1", 0))
        self.port = self.door.getsockname()[1]
        threading.Thread(target=self.listen, daemon=True).start()

    def listing(self, shared=True):
        return json.dumps({"Devices": [{
            "BusId": bus, "ClientIPAddress": "127.0.0.1" if bus in self.taken else None, "Description": d.name,
            "InstanceId": f"USB\\VID_{d.vendor:04X}&PID_{d.product:04X}\\1", "IsForced": False, "PersistedGuid": "x" if shared else None, "StubInstanceId": None,
        } for bus, d in self.devices.items()]})

    def pull(self, bus):
        """As if somebody took it out of the PC."""
        self.lines[bus].shutdown(socket.SHUT_RDWR)

    def listen(self):
        while True:
            line, _ = self.door.accept()
            threading.Thread(target=self.serve, args=(line,), daemon=True).start()

    def serve(self, line):
        def take(n):
            data = b""
            while len(data) < n:
                part = line.recv(n - len(data))
                if not part:
                    raise ConnectionError
                data += part
            return data
        bus = None
        try:
            line.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            version, code, status, name = struct.unpack(">HHI32s", take(40))
            assert (version, code, status) == (0x111, 0x8003, 0)
            name = name.rstrip(b"\0").decode()
            wrong = 4 if name not in self.devices else 2 if name in self.taken else 0
            line.sendall(struct.pack(">HHI", 0x111, 3, wrong))
            if wrong:
                return
            bus, d = name, self.devices[name]
            self.taken.add(bus)
            self.lines[bus] = line
            line.sendall(struct.pack(">256s32sIIIHHHBBBBBB", b"path", bus.encode(), 1, 1, d.speed, d.vendor, d.product, 0x100, *d.kind, 0, 1, 1))
            self.urbs(line, take, d)
        except (ConnectionError, OSError):
            pass
        finally:
            self.taken.discard(bus)
            line.close()

    def urbs(self, line, take, d):
        lock, waiting, streams = threading.Lock(), {}, []
        over = threading.Event()

        def answer(seq, status, data=b"", actual=None, packets=0, entries=b""):
            with lock:
                line.sendall(struct.pack(">IIIIIiiiii8x", 3, seq, 0, 0, 0, status, len(data) if actual is None else actual, 0, packets, 0) + data + entries)

        def later():
            # Transfers that wait until the device has something to say.
            while not over.wait(0.002):
                for seq, (what, length) in list(waiting.items()):
                    data = what(length)
                    if data is not None and waiting.pop(seq, None):
                        try:
                            answer(seq, 0, data[:length])
                        except OSError:
                            return

        def streaming():
            while not over.is_set():
                if not streams:
                    over.wait(0.002)
                    continue
                seq, lengths = streams.pop(0)
                pieces, entries, at = d.stream(lengths), b"", 0
                for p, n in zip(pieces, lengths):
                    entries += struct.pack(">IIIi", at, n, len(p), 0)
                    at += n
                try:
                    answer(seq, 0, b"".join(pieces), packets=len(pieces), entries=entries)
                except OSError:
                    return
        for f in (later, streaming):
            threading.Thread(target=f, daemon=True).start()
        try:
            while True:
                head = take(48)
                command, seq, _, direction, end = struct.unpack(">5I", head[:20])
                if command == 2:
                    other = struct.unpack(">I", head[20:24])[0]
                    self.unlinked += 1
                    won = waiting.pop(other, None)
                    with lock:
                        line.sendall(struct.pack(">IIIIIi24x", 4, seq, 0, 0, 0, -104 if won else 0))
                    continue
                assert command == 1, head
                _, length, _, packets, _ = struct.unpack(">5i", head[20:40])
                data = take(length) if direction == OUT else b""
                if end == 0:
                    back = d.control(head[40:], data)
                    answer(seq, 0 if back is not None else -32, back or b"" if direction == IN else b"", None if direction == IN else length)
                elif packets > 0:
                    entries = [struct.unpack(">IIII", take(16)) for _ in range(packets)]
                    assert packets <= 8 and sum(e[1] for e in entries) == length and direction == IN
                    streams.append((seq, [e[1] for e in entries]))
                elif isinstance(d, Mouse):
                    waiting[seq] = (lambda n: d.interrupt(), length)
                elif direction == OUT:
                    answer(seq, 0, actual=d.bulk(end, OUT, data, length))
                else:
                    waiting[seq] = (lambda n, d=d, end=end: d.bulk(end, IN, b"", n), length)
        finally:
            over.set()
