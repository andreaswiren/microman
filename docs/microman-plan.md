# Microman: build plan

Microman makes and runs separate VMs on a Windows PC: PAW machines, work
desktops and test systems. Every system, network, app and VM is described by a
readable template.

The program is in `app/` (Rust and GPUI Kit). It makes, runs, copies and backs up
real Debian VMs. State on 27 December 2026:

| Works, tested with real VMs or files | Can be prepared, but does nothing yet |
|---|---|
| Ready-made systems: Debian 13 (LXQt, KDE Plasma, COSMIC), CachyOS (KDE Plasma, COSMIC), Ubuntu 26.04, Omarchy | Bazzite, GNOME on Debian, answer files for ISO files of your own |
| Hardware of a VM and its live screens | |
| Windows Server 2025 and 2022 that install themselves: written, not tried with Microsoft's files | |
| USB devices through usbipd-win, optional (with made-up devices: disk, mouse, microphone; no real one tried yet) | |
| Own ISO files with a guided setup, boot order and DVD (with a small test system; no real installer tried yet) | |
| Limited network over IPv4 and IPv6, with allow-lists, traffic log, statistics, alerts | NAT, bridged and private networks, VLAN, DHCP |
| Up to 8 network adapters, each with its own IPv4 and IPv6 address | |
| User name, password, login screen, cloud-init | |
| Masters, clones, snapshots, backup and restore | |
| Encryption with a PIN, recovery key or passkey (a passkey made of software) | |
| Copy and paste, shared folder, files of a VM, files of the PC | |
| Terminals: PowerShell, VMs, a small Linux VM, SSH; side by side, in their own window, 14 colour themes | |
| Encrypted credential store, also in a cloud folder | |
| Encrypted notes with pictures and files, per VM and in folders | |
| Access for programs (MCP): screen, mouse, keyboard, commands, files, with limits | |
| Remote desktops (RDP) with passkeys passed through (against a test server; no real Windows server tried yet) | |
| Updating itself from a release page (against a test server) | |
| Apps and templates, also your own | |
| UEFI, Secure Boot and TPM 2.0 (with a small test system) | |
| Files of SSH servers and remote desktops: SFTP; Windows file sharing not tried yet | |
| An installer (MSI), a parts list and a check for known vulnerabilities in every build | |

Each VM has a process of its own (`Microman.exe --run-vm FOLDER`), so it goes on
when the window is closed.

## How it is put together

| Part | Choice | Why |
|---|---|---|
| Main app | Rust with GPUI Kit 1.1 | As asked. It compiles and runs on this PC, with Rust 1.100.1. |
| VM engine | QEMU with WINQ-EMU's changes, one process per VM | Already tested here with a GPU-accelerated Debian desktop. |
| Network and sharing core | Rust, in the VM's own process | It replaced the older Go core. Isolation was tested again from inside a VM. |
| Templates | HCL, the syntax Terraform uses, read by Microman itself | Familiar, and nothing else to install. It is not Terraform: Terraform modules and providers do not work in it. |

The exe holds the program and the VM engine, about 90 MB, and no system. Alpine is
downloaded and Debian is made on the PC when first used.

## The program window

- **Overview**: a card per VM with its latest screenshot, address, processors
  and memory. Select up to six and open them side by side. Screenshots come
  from the VM engine every few seconds, not from inside the VM.
- **Workspace**: the screens as tiles with title bars. Tiles can be resized,
  swapped by dragging, zoomed, made to fill the page, or popped out into their
  own window. Keyboard and mouse go only to the tile you clicked.
- **First-run setup**: asks for the folders, then the look, keyboard and network.
- **Themes**: 12 themes, each with a dark and a light version, plus a custom one
  where you choose the background and accent. The default is dark gray with
  light green. A test checks that text is readable in every theme, and poor
  custom choices are corrected. The look is inspired by Arke. Its licence is
  AGPL-3.0, so none of its code is used.

**Live screens inside the window work.** They were tested with real Debian VMs,
as tiles, as previews in the overview and in windows of their own:

![Two running VMs in Microman](screenshots/live-tiles.png)

| Tested | Result |
|---|---|
| Two accelerated VMs animating at once | 60 pictures/s each, which is as fast as the window draws; under 1 ms of work per picture at 640 x 928 |
| One VM without graphics acceleration | 60 pictures/s |
| Screen size | The VM follows its tile or window, at least 640 x 400 |
| Mouse, dragging, wheel | Arrive in the chosen VM only |
| Swedish keys (`åäöÅÄÖ @€{\|<>`) | Arrive exactly, sent by key position |
| Windows key, Windows+Space | Opens the start menu, switches Swedish/US |
| A VM that is stopped hard and started again | The others go on, and its screen comes back |

How it works: the engine shares its picture through memory, or as a Direct3D
texture with acceleration, and takes keys and mouse over a private socket.
Nothing listens on the network. `tests/screens.py` repeats these tests.

**The engine needs extra files for this**, made by `glfix/fetch.py`:

- ANGLE (graphics translation, BSD licence). The engine does not bring it. On
  this PC it silently used a copy that belongs to Meta's VR software.
- Two small libraries of ours that step around three faults, all found by
  testing: a wait that made accelerated screens crawl (0 to 3 pictures/s, now
  over 100), a leftover error that turned the VM's screen black for good after
  a size change, and a lock that could freeze it for good.

These faults should be reported to the engine's makers. When they are fixed
there, our two libraries can go.

**Not tested, or limited:**

- Two accelerated VMs failed twice in five early test runs. After later fixes they
  passed four times in a row, at 108 to 119 pictures/s. What went wrong before was
  never found.
- The real keyboard with Microman in front, including Alt+Tab and Ctrl+Alt to
  let go. The PC was locked, so keys were sent by the test instead.
- Sound, and copy and paste between Windows and a VM. The automatic test needs a
  clipboard of its own, and Windows refuses it one on this PC.
- With acceleration, the VM's text console (Ctrl+Alt+F2) stays empty. The engine
  refuses it. Without acceleration it shows.
- With acceleration, Chromium in the VM draws without the graphics card, because
  it does not accept this kind of driver. It still reached 60 pictures/s here.

## Running in the background

- **Start with Windows** adds Microman to the user's own start-up list, so no
  administrator is needed. It starts in the tray.
- **Tray**: closing or minimising the window hides it. The icon's menu opens it,
  locks all VMs or quits. A second start shows the one that runs.

![Settings](screenshots/settings-background.png)

`tests/app.py` tests these, the passkey lock and updates in the real program.

### Encryption, passkeys and PINs

Protecting a VM locks it in Microman and encrypts its disk. Three things open it:

| | Where the secret is | Works on another PC |
|---|---|---|
| Passkey | In Windows Hello, a security key or a phone. It gives a secret of its own only after it checked who is there (WebAuthn's PRF extension). | A security key or phone, yes |
| PIN, 4 to 8 digits | Half in the PIN (PBKDF2, a million rounds), half in the PC's security chip (TPM), which counts wrong PINs too | No |
| Recovery key, 160 random bits | On your paper. Shown once, never stored. | Yes |

Each of them unwraps the same random key of the VM (AES-256-GCM). The wrapped
copies are in `vault.json` next to the disk. A damaged or missing `vault.json`
leaves the VM locked. It is also in each encrypted backup.

![The lock part of a VM page](screenshots/encrypted.png)

![The recovery key](screenshots/recovery-key.png)

**The disk.** The engine was built without encryption, so Microman does it. It
hands the disk to the engine through a private socket (NBD), and only the engine
process it started may connect. The file is encrypted by Windows' own AES-256-XTS,
with another key for each file. Snapshots, clones and backups are encrypted as well,
and a backup is never written unencrypted on the way. Protecting an existing VM
encrypts a copy, reads it back, and only then replaces the old file.

Measured with Debian on this PC, one run each:

| | Not encrypted | Encrypted |
|---|---|---|
| Write 512 MB | 1.4 s | 1.1 s |
| Read 512 MB | 0.15 s | 0.24 s |
| 300 small forced writes, two runs | 0.7 to 0.8 s | 0.9 and 2.2 s |
| Read many system files | 0.64 s | 0.62 s |
| Back up a 2.5 GB system | 15 s | 17 s |

The Windows file cache helps both, so these are not the drive's own speeds.

**Tested:** the cipher against the official test vector; Debian on an encrypted
disk, a pulled plug, no readable text in the file, space given back; clones,
snapshots, detaching, backup and restore; an interrupted encryption that goes on;
the PIN with the real security chip. `tests/encryption.py` and `tests/app.py`
repeat these.

**Not tested:** a real passkey. The tests use one made of software.

**Is a VM encrypted?** The overview and the VM's page say **Encrypted**, **Partly
encrypted** or **Not encrypted**. This is read from the disk file and its snapshots
themselves, not from the settings.

**What it does not do:**

- A running VM's key is in memory until the VM is shut down, also while it is
  locked in Microman. Software in the same Windows account could read it.
- XTS hides the content but does not notice when someone changes the file. The file
  shows which parts are in use.
- Names, settings, cloud-init text, logs and the shared folder are not encrypted, nor is what a clone
  shares with an unprotected master.
- A disk that was unencrypted before can leave traces on the drive. BitLocker helps.
- The PIN's strength depends on the chip. On this PC it forgets one wrong PIN every
  two hours and refuses all after 32.

![A locked VM next to open ones](screenshots/passkey-locked.png)

While a VM is locked, Microman hides its screen, facts, graphs, traffic and
allow-list. It takes no keys or mouse for it, and it cannot be copied, backed up
or changed, also not by a template. Its name and size stay visible, and it goes on
running.

It locks when the window goes to the tray (VMs in their own windows stay open),
when Windows locks, after 15 minutes without use of the PC, and at each start.

### Updates of Microman

It asks GitHub for the newest release at start and every 6 hours, and offers it or,
if chosen, installs it by itself while the window is in the tray. The download must
match the SHA-256 that GitHub states. The running exe is swapped and restarted; if
that fails, the old one stays.

A release needs a tag like `v1.2.3` and a file named `<id>.exe`. Two things to know:

- **The installer** puts the same exe in place, so an installed Microman updates itself the
  same way. Windows' list of installed apps then keeps showing the installer's version.
- **Whoever controls the GitHub account controls the update.** The checksum comes
  from the same place as the file. Before the first release, releases should be
  signed with a key that is not kept on GitHub.

Updating while VMs run must not stop them. That belongs to the step where Microman
starts VMs itself.

### Branding

Name, icon, logo, publisher, first theme and release address are in one folder,
[app/brand](../app/brand/README.md). Point `MICROMAN_BRAND` to another folder to
build another brand. Tested with a made-up brand. The Debian system is not branded.

## Systems and desktops

A desktop is installed once on top of a system, then kept as a shared layer.
A second VM with the same choice starts from that layer.

| System | Desktops | Source | Checked |
|---|---|---|---|
| Debian 13 | LXQt, KDE Plasma 6.3, GNOME 48, COSMIC 1.12 | Made on the PC | LXQt runs. The full Plasma (1.6 GB) and GNOME (1.0 GB) downloads resolve. COSMIC installs, but has not been started. |
| Fedora 45 | GNOME 51, KDE Plasma 6.8, COSMIC 1.12 | Official cloud image | Versions and image exist |
| Ubuntu 26.04 LTS | Ubuntu GNOME | Made on the PC from Ubuntu's own packages | Being tested |
| Arch Linux | Plasma, GNOME, COSMIC | Official VM image, 484 MB | Image and signature exist |
| CachyOS | Plasma | Official ISO, 3.0 GB | ISO, checksum and signature exist |
| Omarchy 4.6 | Omarchy | Official ISO, 6.0 GB | ISO exists; how to verify it is still open |
| Zorin OS 18.2 Core | Zorin | Official mirror, 3.9 GB | ISO exists, SHA-256 published |
| ReactOS 0.4.16 | ReactOS | GitHub, 189 MB, 32-bit | File exists, SHA-256 published |

**Newest Plasma or GNOME.** Debian 13 stays on Plasma 6.3 and GNOME 48, and its
backports had neither when checked. KDE neon is built for Ubuntu 24.04, so
mixing it into Debian is risky. Fedora 45 or Arch is the way to the newest version.

**COSMIC on Debian.** Debian does not package it. It installs from System76's
repository plus one small library from Ubuntu 24.04 (`libdisplay-info1`). It is
marked experimental, because neither source is built for Debian 13.

**Systems that come as an ISO.** Cloud images can be set up without questions.
CachyOS, Omarchy, Zorin and ReactOS have ordinary installers. The first version
opens the installer for you to click through once, then saves the result as a
layer. Two shortcuts to test: Omarchy from the 1.9 GB system file published by
Try Omarchy, and CachyOS as the Arch image plus CachyOS's own repositories.

**Your own ISO.** Any ISO can be put in a VM's virtual DVD drive. Each VM has
a choice of BIOS or UEFI, and a boot order. Both were tested with this engine and
a small test DVD. The engine comes without UEFI firmware, so Microman must
include Debian's `ovmf` package.

**Answer files** install a system without questions: `kickstart` for Fedora,
`preseed` for Debian, `autoinstall` for Ubuntu, and `cloud-init` for cloud
images. Microman puts the file on a second DVD. This is not tested yet. Debian's
and Ubuntu's installers also need a start option to use it without asking.

**ReactOS.** The clipboard, shared folder, app installs, automatic updates and
GPU acceleration are made for Linux and will not work there. It is also alpha
software, so do not use it as a PAW.

## Hardware and performance

Each VM has a **Hardware** tab: processors, memory, disk and up to 8 network
adapters. Network adapters only change while the VM is shut down. The rest while it runs:

| What | How | Where |
|---|---|---|
| More processors | `device_add` of the engine's own processor type; the engine tells Windows the most there may be (`qemu-11.2.0.patch`) | Ready-made systems |
| Fewer processors | Linux stops using them. They are gone at the next start | Ready-made systems |
| More memory | `pc-dimm` modules, up to 32 times, in steps of 128 MB | Ready-made systems |
| Less memory | At the next start | All |
| A larger disk | `block_resize`, then the partition, the LVM volume and the file system in the VM | All; the inside in ready-made systems |
| Drives added and removed | Eight empty PCI Express slots at the end of the bus | All with fast virtual hardware |

Debian has its system on LVM (`system-root`), so it can later grow over several drives.
Alpine, and Debian systems made before, have an ordinary partition, which grows the same way.

The **Performance** tab shows the last minute, 10 minutes or hour.

| Graph | Where the number comes from | Works for every system |
|---|---|---|
| Processors | Windows, for the VM's process | Yes |
| Disk activity | The VM engine | Yes |
| Network, per adapter | Microman's network core. A bridged adapter needs another source. | Yes |
| Memory and disk space in use | A small helper inside the VM | Linux only at first |

Tested with a real Debian VM: three adapters with addresses of their own, traffic
counted for each, the same names after a restart, and one adapter or all removed.
Not tested: more than three adapters at once.

A VM on two networks can pass data between them. Microman warns about it,
because it can defeat the purpose of a PAW.

## Networks

| | Limited (default) | NAT | Bridged | Private |
|---|---|---|---|---|
| Internet | Yes | Yes | Yes | Your choice |
| This PC and local network | Blocked | Reachable | Reachable | Blocked |
| Other VMs | Blocked | Blocked | Through the local network | Same network only |
| Addresses | Microman | Microman | Your router | Your DHCP scope |
| DNS proxy and log | Yes | Yes | No | Yes |
| Administrator needed | No | No | Once, for a driver | No |

- **The rules sit outside the VM**, so nothing in the VM can change them, even as root.
- **IPv6 in Limited.** Devices at home often have public IPv6 addresses, so
  blocking the local ranges is not enough. Microman lets through only 2000::/3
  without its special parts, and refuses the /48 that each of the PC's own
  addresses is in, and every network Windows does not reach through its default
  gateway. Your router's own address at the provider can be outside that /48. It
  is then reachable, as it is from the rest of the internet.
- **Bridged.** This needs a packet driver. The free Npcap licence does not
  normally allow bundling it, so you would install it yourself, or we use
  another driver. Wi-Fi adapters often refuse bridging; wired Ethernet is the
  target. A bridged VM bypasses Limited's protection and the traffic log.
- **DHCP scopes** cover IPv4 and IPv6: range, lease time, domain, and fixed addresses.
- **Traffic log.** Time, VM, DNS name and answer, destination, amount of data,
  and whether it was allowed. A VM that uses encrypted DNS (DNS over HTTPS)
  shows the connection but not the name. The log stays on this PC, with a time
  limit and an off switch.

### Addresses

Every adapter ends in Microman's network core over a private socket of its own. The
allow-list, log and alerts are one for all adapters of a VM.

| Adapter | IPv4 | IPv6 |
|---|---|---|
| First | 10.77.77.2/24 | fd77:77:77::2/64 |
| Second | 10.77.76.2/24 | fd77:77:76::2/64 |
| Eighth | 10.77.70.2/24 | fd77:77:70::2/64 |

![Addresses for each adapter](screenshots/addresses.png)

These are the usual ones; you can choose others. The core makes each connection from
the PC, over the same kind of IP, after checking it. The VM's addresses are never seen
on the local network. Any other sender address is ignored.

Tested from inside VMs, as root and with the VM's own firewall off: web, DNS, updates,
ping, trace and 41 MB/s over IPv6; the PC's own IPv6 addresses, link-local, multicast,
mapped and 6to4 addresses blocked. `tests/vm_ipv6.py`, `tests/vm_network.py` and
`tests/isolation-guest.sh` repeat this. The blocking of other networks behind the same
router is tested on the rule itself, not against a real second network.

### Statistics and alerts

Counted outside the VM, per hour and per destination, in `logs/stats-DATE.json`
in the VM's folder. Contents are never looked at.

| Alert | Given when, within a minute |
|---|---|
| Port scan | 15 ports on one address |
| Address scan | One port, other than web, DNS and time, on 12 addresses |
| Looking for devices | 5 local addresses |
| DNS tunnel | 50 names with more than 30 characters below one domain |
| Large upload | More than 1 GB to one destination in a day, and each time it doubles |
| Unusual port | Telnet, direct mail, file sharing, IRC, coin mining |

The same alert comes at most every 10 minutes. These are simple rules: a slow scan is
not noticed, and a harmless program can set one off.

### VLAN

A bridged network can have a VLAN ID. Microman asks the network card's driver whether
it supports that. The port on the switch must allow it too, which cannot be checked.

### Allow-lists

An allow-list limits one VM to chosen names, addresses and ranges, with optional
ports. Everything else is blocked and logged, and a blocked name can be allowed
from the list with one click.

- A list only narrows its network. It cannot open local addresses in Limited.
- **Names**: the DNS proxy answers only for listed names, and a connection must go
  to an address that such a name gave. Many sites share addresses, so another site
  on the same address can be reached. Checking the name in the start of a TLS
  connection would close that gap and is not built yet.
- **Whole sites only.** The page address in HTTPS is encrypted. Seeing it would
  mean breaking the encryption, which a PAW should not do.
- An allowed site can still pass data on. Allowing `github.com` allows everyone's
  content there.
- Bridged VMs cannot have a list, because their traffic does not pass Microman.
- Updates need their servers on the list.

### Ping

Ping and `tracepath` work over IPv4 and IPv6 and follow the same rules, tested from a
VM. Routers with a local address are not shown.

## Templates

```hcl
vm "paw" {
  for_each = ["contoso", "fabrikam"]
  name     = "PAW ${each.value}"
  system   = system.debian-13
  desktop  = "lxqt"
  network  = network.limited
  apps     = [app.forticlient, app.chrome]

  options "forticlient" {
    server = "vpn.${each.value}.example"
  }

  firewall {
    allow = ["vpn.${each.value}.example:443", "deb.debian.org", "security.debian.org"]
  }

  bootstrap {
    run = [["timedatectl", "set-timezone", "Europe/Stockholm"]]
  }
}
```

What happens when a VM is made:

1. The system is ready-made, set up from an image, or installed from an ISO.
2. The desktop is installed, or taken from a shared layer.
3. Each app is installed from its source, then its own setup commands run with
   the options you gave. The **Apps** page shows the exact commands.
4. The VM's `bootstrap` commands run once, as root.

Commands in templates are lists of words, not text for a shell. Apps made in the
window have ordinary command lines where `{name}` is the value of an option; the
value is quoted. In both, an option value cannot add a command of its own.


- `system`, `network`, `app`, `variable` and `vm` blocks. Files a user adds use
  the same format as the built-in ones, so a new distro is a new file.
- Apply always shows what will change first. A template never deletes a VM.
- Misspelled settings and unknown names are errors, not ignored.
- A download must use https and say how it is verified. A package repository
  needs its full key fingerprint.
- An app's `setup` commands run inside the VM only. An imported template can
  still install harmful software in that VM, so its commands and repositories
  are listed before the first apply.
- Passwords do not belong in templates. A `secret` type that asks at apply time
  is planned.

The FortiClient setup command in the example shows the idea; it has not been
tested against FortiClient. Package names for Arch and CachyOS are also unverified.

## Masters, clones and snapshots

A disk file holds only what differs from the file below it. A clone therefore
starts almost empty and grows with its own changes.

```
system image  <-  PAW master (locked)  <-  PAW contoso
                                       <-  PAW fabrikam
```

- **Master:** a shut-down VM whose disk is locked. Everything built on a disk
  breaks if that disk changes, so a master cannot run, change or be deleted
  while clones use it.
- **New version:** a clone of the master that becomes a master itself. Existing
  clones stay on the old version; moving them over would discard their changes.
- **Snapshot:** the disk so far is locked, and the VM goes on in a new file.
- **Clone of an ordinary VM:** takes a snapshot and builds on that.
- **Detach:** copies in the master's part. The shared system image stays shared.
- **Allow-lists** follow from the master, so a clone is never more open by accident.

Tested with real Debian VMs:

| Check | Result |
|---|---|
| Locking a master | 0.06 s |
| Making two clones | 0.05 s, 193 KiB each |
| Two clones running at once see the master's files, not each other's | Passed |
| Clone of a clone starts | Passed |
| Going back to a snapshot | Passed |
| The master's disk is unchanged afterwards | Passed |

**A new identity for each clone.** At its first start a VM gets its own computer
name and machine ID. Saved sign-ins cannot be found reliably,
so the help says to make the master before signing in.

## Terminals, SSH and credentials

- What a VM or server prints can neither read nor set the PC's clipboard, and
  control characters are removed from what is pasted.
- PowerShell and SSH run on the PC, outside the isolation of the VMs.
- An SSH server's key is shown and must be accepted. Another key later is refused.
- **Credential store:** one file, encrypted with AES-256-GCM. Its random key is
  wrapped by a passkey, a PIN or the recovery key, like that of a VM. Only the
  encrypted file is put in a cloud folder. The PIN works on one PC only.
- The list of connections (names, addresses, user names, server keys) is in
  `settings.json`, not encrypted.

`tests/window.py ssh` tests the store and SSH with a server of its own.

The store also holds the **notes**: one encrypted file per note, picture and
document. Their number, sizes, times and file endings are visible from outside.

## Remote desktops (RDP)

`rdp/` is a library of our own on top of IronRDP (MIT or Apache 2.0). It has no
Windows-only parts except passkeys, and is written for Linux too; there it has only
been type-checked. The app itself runs on Windows only.

- The server's certificate is shown and must be accepted before the user name and
  password are sent. Another one later is refused.
- NLA is required unless a connection allows less. Sign-in is NTLM; there is no
  Kerberos, so accounts in *Protected Users* cannot sign in.
- Text can be copied both ways. Sound, files, printers, several monitors and
  gateways are missing.
- **Passkeys** (WebAuthn, MS-RDPEWA) are off by default. Microman asks first and names
  the site, then Windows asks. Servers that send only the hash of the request are
  refused, because Windows' public functions need all of it.

`cargo test` in `rdp/` and `tests/window.py rdp` test it with a server of their own.

## Access for programs (MCP)

A small HTTP server on 127.0.0.1, off by default. It follows the MCP specification of
2026-07-28 and the three before it. `microman.exe --mcp` is a bridge for programs that
only speak over standard input.

- A credential is random and only its SHA-256 is kept. It names its VMs, rights, end
  and whether the user is asked. Every rule is checked at each call.
- Requests with an Origin, or for another host name, are refused, so web pages cannot
  use it.
- A question that comes up is not answered by a key pressed at the same moment.
- Anything that runs as the user can read the user's files anyway. This limits
  programs that keep to their credential, not harmful software on the PC.

`tests/window.py programs` tests it with a real VM. No finished MCP client has been tried.

## ISO files

Sources are data ([isos.json](../app/templates/isos.json)) and can be changed in the app.
A `*` in an address stands for the version, and the server's own file list gives the
newest one. The ready-made systems in `app/templates/systems` still have fixed
addresses; they are not offered yet and will use the same sources.

## TPM, UEFI and Windows 11

Built and tested with a small test system. A real Windows 11 or Windows Server has not
been installed yet.

- **The engine** is QEMU 11.2.0 with WINQ-EMU's and our changes. `engine/` builds it.
- **The TPM** (2.0, from libtpms, which builds on the TCG's code) is a small program of its
  own, `microman-tpm.exe`, one for each running VM.
- **Its state** is in the VM's folder, encrypted with the VM's key if the VM is protected.
  Snapshots and backups include it. A clone gets a new TPM, so BitLocker then asks for its
  recovery key.
- **UEFI with Secure Boot** is edk2, built by `tpm/build-uefi.py`. QEMU's `uefi-vars` device
  keeps the settings, because the usual way needs a processor mode that is missing here.

## Folders

VMs, system images, templates and backups each have a folder, all inside one
main folder unless you choose otherwise. Any VM can have its own, also in a
template (`folder = "D:/VMs"`).

- Before a folder is accepted, Microman checks that it is on a drive in this PC,
  formatted as NTFS and outside Windows' own folders. It warns about OneDrive,
  removable drives and little free space. Backups may be on a server.
- Files on the same drive refer to each other by relative paths, so a whole main
  folder can be moved. Across drives the full path is stored.

## Backups

A backup is one compressed zip with the whole disk, including the shared base,
the VM's settings and checksums. Restoring makes a new VM.

Tested on a real 2.4 GB Debian VM: 36 seconds to make, and the restored disk was
identical. The VM must be shut down first. Backing up a running VM is planned
and untested. Backups of unprotected VMs are not encrypted, so keep them somewhere safe.

## Login and cloud-init

- **User name and password** are set by a small service in the VM. A new password is
  kept with Windows' own protection only until the VM has it.
- **Asking for the password** installs a login screen. It encrypts nothing.
- **cloud-init** is installed when it is first used, runs after the apps, and runs once
  for each text. Its network settings are not used.

`tests/vm_login.py` tests these in real VMs.

## Order of work

1. **The Debian system: done.** Apps, tools, Python, tmux, and the LXQt menu and
   settings. See [debian.md](debian.md).
2. **Live screens inside the window: done.** **Microman runs
   Debian VMs** with Limited networking, clones, hardware settings, graphs, backups
   and settings: **done**.
3. **Networks**: IPv6, several adapters, DNS proxy, traffic log and allow-lists are
   **done** for Limited. NAT, private networks and DHCP remain. Every mode gets the isolation test before it can be chosen.
4. **Debian desktops**: Plasma, GNOME, COSMIC, as shared layers.
5. **Fedora, Ubuntu and Arch** from cloud images, with templates applying for real.
6. **Your own ISO: done**, with UEFI and TPM. Answer files remain, then **CachyOS, Omarchy, Zorin and
   ReactOS** from their installers.
7. **Bridged mode**, last because it needs the driver decision.
8. **A Linux version**, with deb and rpm packages. Starting VMs, live screens, passkeys,
   the PIN and the tray use Windows and each need a Linux counterpart.

## Risks to know about

- **Updates are not signed yet.** See [Updates of Microman](#updates-of-microman).
- **Disk space.** Each extra system or desktop takes several GB. The folders can be put on
  another drive.
- **Live screens** depend on our fixes around the engine. Every new engine
  version must pass `tests/screens.py` before it is used.
- **Other desktops and the GPU.** Only LXQt has been tried with this engine's
  graphics. GNOME, Plasma and COSMIC demand more of it.
- **This PC's processor.** VMs crash on two of its fast cores and not on the
  others, and Windows itself has crashed. Test results from this PC are only
  trusted when the VMs ran on the other cores.
- **More systems, more upkeep.** Download addresses change with each release.
  Templates need their own update channel.
