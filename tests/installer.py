"""Installs, updates and removes the MSI on this PC, under another name.

    python tests/installer.py TEST_BRAND.exe BRAND.json

TEST_BRAND.exe is a build with a brand of its own (MICROMAN_BRAND, see
app/brand/README.md), so that an installed Microman is never touched. All that
is installed is removed again.
"""
import ctypes, json, os, shutil, struct, subprocess, sys, tempfile, time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "pack"))
import msi

exe, brand = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
about = json.loads(brand.read_text(encoding="utf-8"))
name, id = about["name"], about["id"]
assert id != json.loads((ROOT / "app/brand/brand.json").read_text(encoding="utf-8"))["id"], "that is the real one"
local, menu = Path(os.environ["LOCALAPPDATA"]), Path(os.environ["APPDATA"]) / "Microsoft/Windows/Start Menu/Programs"
home = local / "Programs" / name
program, link = home / f"{id}.exe", menu / f"{name}.lnk"
work = Path(tempfile.mkdtemp(prefix="mm-installer-"))
bad = 0


def check(what, ok, more=""):
    global bad
    bad += not ok
    print("PASS" if ok else "FAIL", what, "" if ok else more, flush=True)


def outside(command):
    """Runs a command that is a child of Windows, not of this program, whose
    registry may be a copy of its own."""
    out = work / "out.txt"
    out.unlink(missing_ok=True)
    script = work / "do.ps1"
    script.write_text(f"$ErrorActionPreference='Stop'; try {{ {command} | Out-File -Encoding utf8 '{out}.part' }} catch {{ \"ERROR $_\" | Out-File -Encoding utf8 '{out}.part' }}; Move-Item '{out}.part' '{out}'", encoding="utf-8-sig")
    line = f'powershell -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{script}"'
    subprocess.run(["powershell", "-NoProfile", "-Command", f"$s = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{{ShowWindow=[uint16]0}}; Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{CommandLine='{line}'; ProcessStartupInformation=[CimInstance]$s}} | Out-Null"], check=True)
    for _ in range(200):
        if out.exists():
            return out.read_text(encoding="utf-8-sig").strip()
        time.sleep(.1)
    raise TimeoutError(command)


RUN = r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
startup = lambda: outside(f"(Get-ItemProperty '{RUN}').'{id}'")
installed = lambda: outside(f"'HKCU:', 'HKLM:' | ForEach-Object {{ Get-ItemProperty ($_ + '\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*') }} | Where-Object DisplayName -eq '{name}' | ForEach-Object {{ $_.DisplayVersion + ' ' + $_.PSChildName }}").split("\n")


def version(number):
    """The same program with another version number."""
    b = bytearray(exe.read_bytes())
    at = b.index(struct.pack("<I", 0xFEEF04BD))
    a, m, p = number
    struct.pack_into("<IIII", b, at + 8, a << 16 | m, p << 16, a << 16 | m, p << 16)
    out = work / f"{a}.{m}.{p}.exe"
    out.write_bytes(b)
    return out


def package(number):
    out = work / "{}.{}.{}.msi".format(*number)
    msi.main(version(number), out, brand)
    return out


def windows(*arguments):
    log = work / "msi.log"
    code = subprocess.run(["msiexec", *map(str, arguments), "/qn", "/norestart", "/l*v", str(log)]).returncode
    return code


one, two = package((0, 1, 1)), package((0, 1, 2))
expected = f'"{program}" --tray'
try:
    check("it installs without an administrator", windows("/i", one, "AUTOSTART=1") == 0 and program.read_bytes() == (work / "0.1.1.exe").read_bytes())
    check("it is in the Start menu", link.exists())
    check("it is in Installed apps", [i.split(' ')[0] for i in installed()] == ["0.1.1"], installed())
    check("it starts at sign-in, as the program itself would write it", startup() == expected, startup())

    check("a newer one goes over it", windows("/i", two) == 0 and program.read_bytes() == (work / "0.1.2.exe").read_bytes())
    check("only the newer one is left", [i.split(' ')[0] for i in installed()] == ["0.1.2"], installed())
    check("it still starts at sign-in", startup() == expected, startup())
    check("an older one is refused", windows("/i", one) != 0 and program.read_bytes() == (work / "0.1.2.exe").read_bytes())

    # The program updated itself, to a version the installer does not know of.
    outside(f"Rename-Item '{program}' '{id}.old'; Copy-Item '{version((0, 1, 9))}' '{program}'")
    three = package((0, 1, 9))
    check("the installer of the version it updated itself to works", windows("/i", three) == 0 and program.exists() and program.read_bytes() == (work / "0.1.9.exe").read_bytes())
    check("a repair keeps starting at sign-in", windows("/fa", three) == 0 and startup() == expected, startup())
    outside(f"Copy-Item '{program}' '{home}\\{id}.old'")
    check("it is removed", windows("/x", three) == 0 and not home.exists() and not link.exists() and installed() == [""], [home.exists() and os.listdir(home), link.exists(), installed()])
    check("and starts no more", startup() == "", startup())

    check("it installs without starting at sign-in", windows("/i", one) == 0 and program.exists() and startup() == "", startup())
    outside(f"Set-ItemProperty '{RUN}' '{id}' '{expected}'")  # as the switch in its settings does
    check("an entry that the program made goes too", windows("/x", one) == 0 and startup() == "", startup())
    windows("/i", one)
    other = '"C:\\Other place\\x.exe" --tray'
    outside(f"Set-ItemProperty '{RUN}' '{id}' '{other}'")
    check("that of another copy stays", windows("/x", one) == 0 and startup() == other, startup())
finally:
    for entry in installed():
        if entry:
            subprocess.run(["msiexec", "/x", entry.split()[1], "/qn", "/norestart"])
    outside(f"Remove-ItemProperty '{RUN}' '{id}' -ErrorAction SilentlyContinue")
    print("left behind:", [str(p) for p in (home, link) if p.exists()] + [i for i in installed() if i])
    if not bad:
        shutil.rmtree(work)
sys.exit(bad > 0)
