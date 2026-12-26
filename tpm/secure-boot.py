"""Makes app/src/secureboot.json, what a VM with Secure Boot starts out with:

    python tpm/secure-boot.py EDK2_AUTHDATA.c OUT.json

Microsoft's certificates of 2011 come from edk2, those of 2023 and the list of
revoked programs from this PC's own Windows. The owner's key (PK) is made here
and its private half is never written down, so nobody can sign with it.
"""
import hashlib, json, os, re, struct, subprocess, sys, tempfile

WINDOWS = os.path.join(os.environ["SystemRoot"], "System32", "SecureBootUpdates")
X509, SHA256 = bytes.fromhex("a159c0a5e494a74a87b5ab155c2bf072"), bytes.fromhex("2616c4c14c509240aca941f936934328")
MICROSOFT, OURS = bytes.fromhex("bd9afa775903324dbd6028f4e78f784b"), hashlib.sha256(b"Microman").digest()[:16]
GLOBAL, SECURITY, ENABLE = "8be4df61-93ca-11d2-aa0d-00e098032b8c", "d719b2cb-3d3a-4596-a3bc-dad00e67656f", "f0a30bc7-af08-4556-99c4-001009c93a44"
# SHA-1 as Microsoft publishes them.
WANTED = {
    "31590bfd89c9d74ed087dfac66334b3931254b30": "KEK", "459ab6fb5e284d272d5e3e6abc8ed663829d632b": "KEK",
    "580a6f4cc4e4b669b9ebdc1b2b3e087b80d0678d": "db", "46def63b5ce61cf8ba0de2e6639c1019d0ed14f3": "db",
    "45a0fa32604773c82433c3b7d59e7466b3ac0c67": "db", "b5eeb4a6706048073f0ed296e7f580a790b59eaa": "db",
}


def lists(b):
    at = 0
    while at + 28 <= len(b):
        kind, (whole, head, one) = b[at:at + 16], struct.unpack_from("<3I", b, at + 16)
        if kind not in (X509, SHA256) or whole < 28 or at + whole > len(b):
            return
        yield kind, b[at + 28 + head:at + whole], one
        at += whole


def windows(name):
    b = open(os.path.join(WINDOWS, name), "rb").read()
    return b[16 + struct.unpack_from("<I", b, 16)[0]:]


def signatures(certificate, owner):
    return X509 + struct.pack("<3I", 28 + 16 + len(certificate), 0, 16 + len(certificate)) + owner + certificate


found = {}
def offer(c):
    found[hashlib.sha1(c).hexdigest()] = c


text = re.sub(r"//.*|/\*.*?\*/", "", open(sys.argv[1]).read())
for body in re.findall(r"\{([0-9a-fA-Fx,\s]{2000,})\}", text):
    offer(bytes(int(x, 16) for x in re.findall(r"0x[0-9a-fA-F]+", body)))
for name in ("DBUpdate1P2023.bin", "DBUpdate3P2023.bin"):
    for kind, data, _ in lists(windows(name)):
        offer(data[16:])
whole = open(os.path.join(WINDOWS, "KEKUpdateCombined.bin"), "rb").read()
at = whole.find(X509)
while at >= 0:
    for kind, data, _ in lists(whole[at:at + 8192]):
        if kind == X509:
            offer(data[16:])
        break
    at = whole.find(X509, at + 1)
for h, c in found.items():
    names = [c[m.end():m.end() + m.group(1)[0]].decode() for m in re.finditer(rb"\x06\x03\x55\x04\x03[\x0c\x13](.)", c, re.S)]
    print(h, WANTED.get(h, "not used"), names[-1:])
missing = [h for h in WANTED if h not in found]
if missing:
    sys.exit(f"not found: {missing}")

with tempfile.TemporaryDirectory() as d:
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-days", "36500", "-subj", "/CN=Microman VM owner", "-keyout", os.devnull, "-outform", "DER", "-out", d + "/pk.der"], check=True, stderr=subprocess.DEVNULL, env={**os.environ, "MSYS_NO_PATHCONV": "1"})
    owner = open(d + "/pk.der", "rb").read()

time = struct.pack("<H6BIhBB", 2024, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0).hex()
revoked = b"".join(kind + struct.pack("<3I", 28 + len(d), 0, one) + d for kind, d, one in lists(windows("dbxupdate.bin")))
of = lambda which: b"".join(signatures(found[h], MICROSOFT) for h, w in WANTED.items() if w == which)
print("revoked:", sum(len(d) // one for _, d, one in lists(revoked)))
variable = lambda guid, name, data: {"guid": guid, "name": name, "attr": 0x27, "data": data.hex(), "time": time}
out = {"version": 2, "variables": [
    variable(GLOBAL, "PK", signatures(owner, OURS)), variable(GLOBAL, "KEK", of("KEK")),
    variable(SECURITY, "db", of("db")), variable(SECURITY, "dbx", revoked)]}
with open(sys.argv[2], "w", newline="\n") as f:
    json.dump(out, f, indent=1)
print(os.path.getsize(sys.argv[2]), "bytes")
