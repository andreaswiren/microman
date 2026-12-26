"""Makes the Windows installer from the packed exe:

    python pack/msi.py PACKED.exe OUT.msi

It installs for the signed-in user only, so it needs no administrator:
%LocalAppData%\\Programs\\<name>, a Start menu entry, an entry in Installed
apps, and, if chosen, starting when the user signs in. Installing a newer one
replaces the older one. Silent:

    msiexec /i microman.msi /qn AUTOSTART=1

Needs nothing but Windows, whose own msi.dll makes the file.
"""
import ctypes, hashlib, json, os, shutil, struct, subprocess, sys, tempfile, uuid
from ctypes import byref, c_uint, c_void_p, c_wchar_p
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUN = r"Software\Microsoft\Windows\CurrentVersion\Run"
VISIBLE, ENABLED = 1, 2
X64 = 256


def ok(code, what):
    if code:
        sys.exit(f"{what}: Windows Installer error {code}")


class Database:
    def __init__(self, file, folder):
        self.dll, self.folder, self.h = ctypes.WinDLL("msi"), Path(folder), c_uint()
        file.unlink(missing_ok=True)
        ok(self.dll.MsiOpenDatabaseW(c_wchar_p(str(file)), c_void_p(3), byref(self.h)), "create")
        (self.folder / "codepage.idt").write_bytes(b"\r\n\r\n65001\t_ForceCodepage\r\n")
        self.load("codepage.idt")

    def load(self, name):
        ok(self.dll.MsiDatabaseImportW(self.h, c_wchar_p(str(self.folder)), c_wchar_p(name)), name)

    def table(self, name, columns, keys, rows):
        """Columns as "Name:type", with the types of an .idt file: s72 is text,
        i2 a number, capital letters may be empty, v is a file."""
        clean = lambda v: "" if v is None else str(v).replace("\r\n", "\n").replace("\t", "\x10").replace("\n", "\x11\x19")
        names, types = zip(*(c.split(":") for c in columns.split()))
        lines = ["\t".join(names), "\t".join(types), "\t".join(["65001", name, *names[:keys]])]
        assert all(len(r) == len(names) for r in rows), name
        lines += ["\t".join(map(clean, r)) for r in rows]
        (self.folder / f"{name}.idt").write_bytes("".join(l + "\r\n" for l in lines).encode())
        self.load(f"{name}.idt")

    def file(self, table, name):
        """Where the import looks for the content of a file column."""
        (self.folder / table).mkdir(exist_ok=True)
        return self.folder / table / name

    def stream(self, name, file):
        view, record = c_uint(), self.dll.MsiCreateRecord(2)
        ok(self.dll.MsiDatabaseOpenViewW(self.h, c_wchar_p("INSERT INTO `_Streams` (`Name`, `Data`) VALUES (?, ?)"), byref(view)), "streams")
        ok(self.dll.MsiRecordSetStringW(record, 1, c_wchar_p(name)), "name")
        ok(self.dll.MsiRecordSetStreamW(record, 2, c_wchar_p(str(file))), "stream")
        ok(self.dll.MsiViewExecute(view, record), "store")
        for h in (view, record):
            self.dll.MsiCloseHandle(h)

    def about(self, values):
        info = c_uint()
        ok(self.dll.MsiGetSummaryInformationW(self.h, None, len(values), byref(info)), "summary")
        for id, value in values.items():
            number = isinstance(value, int)
            kind = (2 if id == 1 else 3) if number else 30
            ok(self.dll.MsiSummaryInfoSetPropertyW(info, id, kind, value if number else 0, None, None if number else c_wchar_p(value)), f"summary {id}")
        ok(self.dll.MsiSummaryInfoPersist(info), "summary")
        self.dll.MsiCloseHandle(info)

    def close(self):
        ok(self.dll.MsiDatabaseCommit(self.h), "save")
        self.dll.MsiCloseHandle(self.h)


def file_version(exe):
    dll = ctypes.WinDLL("version")
    size = dll.GetFileVersionInfoSizeW(c_wchar_p(str(exe)), None)
    data, at, length = ctypes.create_string_buffer(size), c_void_p(), c_uint()
    assert size and dll.GetFileVersionInfoW(c_wchar_p(str(exe)), 0, size, data) and dll.VerQueryValueW(data, c_wchar_p("\\"), byref(at), byref(length)), "the exe states no version"
    high, low = struct.unpack_from("<II", ctypes.string_at(at, length.value), 8)
    return f"{high >> 16}.{high & 0xffff}.{low >> 16}.{low & 0xffff}"


def icon(exe, least=0):
    """The exe's own icon, as a file. Without the sizes below `least`."""
    k = ctypes.WinDLL("kernel32")
    for f in ("LoadLibraryExW", "FindResourceW", "LoadResource", "LockResource"):
        getattr(k, f).restype = c_void_p
    module = c_void_p(k.LoadLibraryExW(c_wchar_p(str(exe)), None, 2))

    def resource(kind, number):
        found = c_void_p(k.FindResourceW(module, c_void_p(number), c_void_p(kind)))
        assert found, "the exe has no icon"
        return ctypes.string_at(c_void_p(k.LockResource(c_void_p(k.LoadResource(module, found)))), k.SizeofResource(module, found))

    group = resource(14, 1)
    entries = [group[i : i + 14] for i in range(6, len(group) - 13, 14)]
    entries = [e for e in entries if (e[0] or 256) >= least]
    head, body, at = group[:4] + struct.pack("<H", len(entries)), b"", 6 + 16 * len(entries)
    for entry in entries:
        picture = resource(3, struct.unpack_from("<H", entry, 12)[0])
        head += entry[:12] + struct.pack("<I", at + len(body))
        body += picture
    k.FreeLibrary(module)
    return head + body


def cabinet(exe, folder):
    work = folder / "cab"
    work.mkdir()
    (work / "files.ddf").write_text("\n".join([
        ".OPTION EXPLICIT", ".Set CabinetNameTemplate=product.cab", f'.Set DiskDirectory1="{work}"', ".Set Cabinet=on", ".Set Compress=on", ".Set CompressionType=LZX", ".Set CompressionMemory=21",
        ".Set MaxDiskSize=0", f'.Set InfFileName="{work}\\setup.inf"', f'.Set RptFileName="{work}\\setup.rpt"', f'"{exe}" "Program"', ""]), encoding="mbcs")
    subprocess.run(["makecab.exe", "/V0", "/F", str(work / "files.ddf")], check=True, stdout=subprocess.DEVNULL, cwd=work)
    return work / "product.cab"


def main(exe, out, brand=None):
    exe, out = Path(exe).resolve(), Path(out).resolve()
    brand = json.loads(Path(brand or ROOT / "app/brand/brand.json").read_text(encoding="utf-8"))
    name, id, maker = brand["name"], brand["id"], brand["publisher"] or brand["name"]
    home = f"https://github.com/{brand['releases']}" if brand["releases"] else None
    version = file_version(exe)
    short = version.rsplit(".", 1)[0]
    # The same for every version of this brand. It is how a newer one finds the older.
    family = uuid.uuid5(uuid.NAMESPACE_URL, f"microman-installer:{id}")
    guid = lambda what: "{" + str(uuid.uuid5(family, what)).upper() + "}"
    content = hashlib.sha256(exe.read_bytes()).hexdigest()
    program = f"{id}.exe"
    long = lambda n: n if len(n.split(".")[0]) <= 8 and " " not in n and n.count(".") < 2 and len(n.partition(".")[2]) <= 3 else f"{''.join(c for c in n.split('.')[0] if c.isalnum())[:6] or 'APP'}~1{'.' + n.rpartition('.')[2][:3] if '.' in n else ''}|{n}"

    with tempfile.TemporaryDirectory(prefix="mm-msi-") as folder:
        folder = Path(folder)
        part = folder / "out.msi"
        db = Database(part, folder)
        db.table("Property", "Property:s72 Value:l0", 1, [(k, v) for k, v in {
            "ProductName": name, "ProductVersion": short, "ProductCode": guid(content), "UpgradeCode": guid("family"), "Manufacturer": maker, "ProductLanguage": 1033,
            "SecureCustomProperties": "AUTOSTART;NEWERFOUND;OLDERFOUND", "ARPPRODUCTICON": "app.ico", "ARPNOMODIFY": 1, "ARPURLINFOABOUT": home, "ARPHELPLINK": home and home + "/issues",
            # The program replaces itself when it updates, so what is there may be
            # newer than what the installer put there. Always write our files.
            "REINSTALLMODE": "amus",
            # Its place is FilesInUse below, which says what to do.
            "MSIRESTARTMANAGERCONTROL": "Disable",
            "ErrorDialog": "ErrorDlg", "DefaultUIFont": "Body", "LAUNCH": 1,
        }.items() if v is not None])

        # ---- what is installed
        db.table("Directory", "Directory:s72 Directory_Parent:S72 DefaultDir:l255", 1, [
            ("TARGETDIR", None, "SourceDir"), ("LocalAppDataFolder", "TARGETDIR", "."), ("ProgramsFolder", "LocalAppDataFolder", "Programs"),
            ("INSTALLDIR", "ProgramsFolder", long(name)), ("ProgramMenuFolder", "TARGETDIR", ".")])
        db.table("Component", "Component:s72 ComponentId:S38 Directory_:s72 Attributes:i2 Condition:S255 KeyPath:S72", 1, [
            ("Program", guid("program"), "INSTALLDIR", X64, None, "Program"),
            ("Menu", guid("menu"), "INSTALLDIR", X64 | 4, None, "MenuKey"),
            ("Startup", guid("startup"), "INSTALLDIR", X64 | 4, "AUTOSTART", "StartupKey")])
        db.table("File", "File:s72 Component_:s72 FileName:l255 FileSize:i4 Version:S72 Language:S20 Attributes:I2 Sequence:i4", 1, [
            ("Program", "Program", long(program), exe.stat().st_size, version, "1033", 512, 1)])
        db.table("Media", "DiskId:i2 LastSequence:i4 DiskPrompt:L64 Cabinet:S255 VolumeLabel:S32 Source:S72", 1, [(1, 1, None, "#product.cab", None, None)])
        db.table("Feature", "Feature:s38 Feature_Parent:S38 Title:L64 Description:L255 Display:I2 Level:i2 Directory_:S72 Attributes:i2", 1, [("Main", None, name, None, 1, 1, "INSTALLDIR", 0)])
        db.table("FeatureComponents", "Feature_:s38 Component_:s72", 2, [("Main", c) for c in ("Program", "Menu", "Startup")])
        db.table("Registry", "Registry:s72 Root:i2 Key:l255 Name:L255 Value:L0 Component_:s72", 1, [
            ("MenuKey", 1, rf"Software\{id}", "installed", "#1", "Menu"),
            # Exactly what the program itself writes (app/src/tray.rs).
            ("StartupKey", 1, RUN, id, f'"[INSTALLDIR]{program}" --tray', "Startup")])
        # Without the tick there is none afterwards, whoever made the one before.
        db.table("RemoveRegistry", "RemoveRegistry:s72 Root:i2 Key:l255 Name:L255 Component_:s72", 1, [("StartupOff", 1, RUN, id, "Program")])
        db.table("Shortcut", "Shortcut:s72 Directory_:s72 Name:l128 Component_:s72 Target:s72 Arguments:S255 Description:L255 Hotkey:I2 Icon_:S72 IconIndex:I2 ShowCmd:I2 WkDir:S72", 1, [
            ("MenuEntry", "ProgramMenuFolder", long(name), "Menu", "[#Program]", None, "Virtual machines and separate work computers", None, None, None, None, "INSTALLDIR")])
        db.table("RemoveFile", "FileKey:s72 Component_:s72 FileName:L255 DirProperty:s72 InstallMode:i2", 1, [
            # What the program's own update leaves behind.
            ("Old", "Program", long(f"{id}.old"), "INSTALLDIR", 2), ("New", "Program", long(f"{id}.new"), "INSTALLDIR", 2), ("Folder", "Program", None, "INSTALLDIR", 2)])
        db.file("Icon", "app.ibd").write_bytes(icon(exe))
        db.table("Icon", "Name:s72 Data:v0", 1, [("app.ico", "app.ibd")])
        # The installer takes the first size, whichever it needs.
        db.file("Binary", "app.ibd").write_bytes(icon(exe, 48))
        db.table("Binary", "Name:s72 Data:v0", 1, [("app", "app.ibd")])

        # ---- finding what is there
        db.table("Upgrade", "UpgradeCode:s38 VersionMin:S20 VersionMax:S20 Language:S255 Attributes:i4 Remove:S255 ActionProperty:s72", 5, [
            (guid("family"), "0.0.0", short, None, 256 | 512, None, "OLDERFOUND"), (guid("family"), short, None, None, 2, None, "NEWERFOUND")])
        db.table("AppSearch", "Property:s72 Signature_:s72", 2, [("AUTOSTART", "Startup")])
        db.table("RegLocator", "Signature_:s72 Root:i2 Key:s255 Name:S255 Type:I2", 1, [("Startup", 1, RUN, id, 2 | 16)])
        # Empty, but Windows Installer wants to look in it.
        db.table("Signature", "Signature:s72 FileName:s255 MinVersion:S20 MaxVersion:S20 MinSize:I4 MaxSize:I4 MinDate:I4 MaxDate:I4 Languages:S255", 1, [])
        db.table("LaunchCondition", "Condition:s255 Description:l255", 1, [("Installed OR (VersionNT64 AND WindowsBuild >= 9600)", f"{name} needs 64-bit Windows 11.")])
        db.table("CustomAction", "Action:s72 Type:i2 Source:S72 Target:S255", 1, [
            ("Newer", 19, None, f"A newer version of {name} is already installed."),
            # Its failing must not keep the user from uninstalling.
            ("ForgetStartup", 18 | 64, "Program", "--forget-startup"),
            ("Launch", 18 | 64 | 128, "Program", None)])

        # ---- the order
        start = [("AppSearch", None, 50), ("LaunchConditions", None, 100), ("FindRelatedProducts", None, 200), ("Newer", "NEWERFOUND AND NOT Installed", 210),
                 ("CostInitialize", None, 800), ("FileCost", None, 900), ("CostFinalize", None, 1000), ("MigrateFeatureStates", None, 1200)]
        order = "Action:s72 Condition:S255 Sequence:I2"
        db.table("InstallUISequence", order, 1, start + [
            ("FatalDlg", None, -3), ("CancelledDlg", None, -2), ("DoneDlg", None, -1),
            ("WelcomeDlg", "NOT Installed", 1230), ("MaintenanceDlg", "Installed AND NOT REMOVE AND NOT REINSTALL", 1240), ("ProgressDlg", None, 1280), ("ExecuteAction", None, 1300)])
        db.table("InstallExecuteSequence", order, 1, start + [
            ("InstallValidate", None, 1400), ("InstallInitialize", None, 1500), ("RemoveExistingProducts", None, 1510),
            ("ForgetStartup", 'REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE', 1520),
            ("ProcessComponents", None, 1600), ("UnpublishFeatures", None, 1800), ("RemoveRegistryValues", "NOT REINSTALL", 2600), ("RemoveShortcuts", None, 3200), ("RemoveFiles", None, 3500), ("RemoveFolders", None, 3600),
            ("CreateFolders", None, 3700), ("InstallFiles", None, 4000), ("CreateShortcuts", None, 4500), ("WriteRegistryValues", None, 5000),
            ("RegisterUser", None, 6000), ("RegisterProduct", None, 6100), ("PublishFeatures", None, 6300), ("PublishProduct", None, 6400), ("InstallFinalize", None, 6600)])
        db.table("AdminExecuteSequence", order, 1, [("CostInitialize", None, 800), ("FileCost", None, 900), ("CostFinalize", None, 1000), ("InstallValidate", None, 1400), ("InstallInitialize", None, 1500), ("InstallAdminPackage", None, 3900), ("InstallFiles", None, 4000), ("InstallFinalize", None, 6600)])
        db.table("AdminUISequence", order, 1, [("CostInitialize", None, 800), ("FileCost", None, 900), ("CostFinalize", None, 1000), ("ExecuteAction", None, 1300)])

        # ---- the windows
        dialogs, controls, events, conditions = [], [], [], []

        def dialog(key, title, text, buttons, more=(), kind=3, wide=330, high=190):
            """Buttons as (name, text, [(event, argument, condition)]), from the left.
            The first is what Enter does, the last is what Escape does."""
            named = [f"B{n}" if len(b) == 3 else b[3] for n, b in enumerate(buttons)]
            first = named[0] if named else "Text"
            dialogs.append((key, 50, 50, wide, high, kind, name, first, first, named[-1] if named else None))
            all = [("Icon", "Icon", 15, 15, 36, 36, VISIBLE | ENABLED | 0x100000 | 0x600000, None, "app"),
                   ("Title", "Text", 62, 15, wide - 75, 20, VISIBLE | ENABLED | 0x20000, None, "{\\Big}" + title),
                   ("Text", "Text", 62, 40, wide - 75, 58, VISIBLE | ENABLED | 0x20000, None, text)]
            all += [(k, t, 62, y, wide - 75, h, a, p, s) for k, t, y, h, a, p, s in more]
            all += [("Line", "Line", 0, high - 34, wide, 0, VISIBLE, None, None)]
            at = wide - 10
            chain = [k for k, t, *_ in all if t in ("CheckBox", "ListBox")] + named
            for key2, (caption, _, acts, *_) in reversed(list(zip(named, buttons))):
                width = max(62, 7 * len(caption))
                at -= width
                all.append((key2, "PushButton", at, high - 26, width, 18, VISIBLE | ENABLED, None, caption))
                at -= 6
                events.extend((key, key2, event, argument, condition, n) for n, (event, argument, condition) in enumerate(acts, 1))
            for k, t, x, y, w, h, a, p, s in all:
                after = chain[(chain.index(k) + 1) % len(chain)] if k in chain and len(chain) > 1 else None
                controls.append((key, k, t, x, y, w, h, a, p, s, after, None))

        end = lambda how: [("EndDialog", how, "1")]
        cancel = ("Cancel", "", [("SpawnDialog", "CancelDlg", "1")])
        dialog("WelcomeDlg", f"Install {name} {short}", f"{name} runs separate virtual computers on this PC. It is installed for you only, and needs no administrator.\n\nVMs and settings that you already have stay as they are.",
               [("&Install", "", end("Return")), cancel], [("Startup", "CheckBox", 108, 14, VISIBLE | ENABLED, "AUTOSTART", f"&Start {name} when I sign in to Windows")])
        dialog("MaintenanceDlg", f"{name} {short} is installed", "Repair puts the program back as it was. Remove takes it away. Your VMs and settings stay in both cases.",
               [("Re&pair", "", [("ReinstallMode", "amus", "1"), ("Reinstall", "ALL", "1"), *end("Return")]), ("&Remove", "", [("Remove", "ALL", "1"), *end("Return")]), cancel])
        dialog("ProgressDlg", "One moment", "", [cancel], [("Action", "Text", 60, 14, VISIBLE | ENABLED | 0x20000, None, None), ("Bar", "ProgressBar", 80, 8, VISIBLE | 0x10000, None, None)], kind=1)
        dialog("DoneDlg", "Done", f"You find {name} in the Start menu.", [("&Finish", "", [("DoAction", "Launch", "LAUNCH AND NOT Installed"), *end("Return")])],
               [("Launch", "CheckBox", 108, 14, VISIBLE | ENABLED, "LAUNCH", f"&Open {name} now")])
        dialog("CancelledDlg", "Cancelled", "Nothing on this PC was changed.", [("&Close", "", end("Exit"))])
        dialog("FatalDlg", "It did not work", "Nothing on this PC was changed. Start it again to try once more.", [("&Close", "", end("Exit"))])
        dialog("CancelDlg", "Stop now?", "What was done so far is undone.", [("&No", "", end("Return")), ("&Yes", "", end("Exit"))], wide=280, high=130)
        dialog("FilesInUse", f"Close {name} first", f"Shut down the VMs, then right-click the {name} icon next to the clock and choose Quit. Then choose Try again.",
               [("&Try again", "", end("Retry")), ("&Go on anyway", "", end("Ignore")), ("Cancel", "", end("Exit"))], [("List", "ListBox", 90, 50, VISIBLE | ENABLED | 4, "FileInUseProcess", None)], wide=360)
        # Windows picks the buttons it needs, by these names.
        dialog("ErrorDlg", "A problem", "", [(text, "", end("Error" + kind), "Error" + key) for text, kind, key in (("OK", "Ok", "O"), ("Retry", "Retry", "R"), ("Ignore", "Ignore", "I"), ("Yes", "Yes", "Y"), ("No", "No", "N"), ("Abort", "Abort", "A"), ("Cancel", "Cancel", "C"))], [("ErrorText", "Text", 40, 100, VISIBLE | ENABLED | 0x20000, None, None)], kind=3 | 0x10000, wide=520)
        controls = [c for c in controls if (c[0], c[1]) not in {("ErrorDlg", "Text"), ("ProgressDlg", "Text")}]
        conditions += [("DoneDlg", "Launch", "Hide", "Installed"), ("DoneDlg", "Text", "Hide", 'REMOVE="ALL"')]
        db.table("Dialog", "Dialog:s72 HCentering:i2 VCentering:i2 Width:i2 Height:i2 Attributes:I4 Title:L128 Control_First:s50 Control_Default:S50 Control_Cancel:S50", 1, dialogs)
        db.table("Control", "Dialog_:s72 Control:s50 Type:s20 X:i2 Y:i2 Width:i2 Height:i2 Attributes:I4 Property:S72 Text:L0 Control_Next:S50 Help:L50", 2, controls)
        db.table("ControlEvent", "Dialog_:s72 Control_:s50 Event:s50 Argument:s255 Condition:S255 Ordering:I2", 5, events)
        db.table("ControlCondition", "Dialog_:s72 Control_:s50 Action:s50 Condition:s255", 4, conditions)
        db.table("EventMapping", "Dialog_:s72 Control_:s50 Event:s50 Attribute:s50", 3, [("ProgressDlg", "Bar", "SetProgress", "Progress"), ("ProgressDlg", "Action", "ActionText", "Text")])
        db.table("CheckBox", "Property:s72 Value:S64", 1, [("AUTOSTART", 1), ("LAUNCH", 1)])
        db.table("ListBox", "Property:s72 Order:i2 Value:s64 Text:L64", 2, [])
        db.table("TextStyle", "TextStyle:s72 FaceName:s32 Size:i2 Color:I4 StyleBits:I2", 1, [("Body", "Segoe UI", 9, None, 0), ("Big", "Segoe UI", 13, None, 0)])

        db.stream("product.cab", cabinet(exe, folder))
        # 500: Windows Installer 5. 10: compressed, and needs no administrator.
        db.about({1: 65001, 2: "Installation Database", 3: f"{name} {short}", 4: maker, 5: "Installer", 6: f"Installs {name} for the signed-in user", 7: "x64;1033", 9: "{" + str(uuid.uuid4()).upper() + "}", 14: 500, 15: 10, 18: "pack/msi.py", 19: 2})
        db.close()
        shutil.move(part, out)
    print(f"{out}: {out.stat().st_size / 1e6:.0f} MB, version {short}")


if __name__ == "__main__":
    main(*sys.argv[1:])
