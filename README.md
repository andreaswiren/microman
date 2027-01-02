# Microman

Separate computers inside one Windows PC. Microman makes, runs and protects small
virtual machines: one for work, one for admin tasks (a PAW), one to try things in.
A VM reaches the internet, but not your local network or your PC.

![Two VMs side by side in the workspace](docs/screenshots/readme-workspace.png)

## Install

You need Windows 11 (64-bit) with **Windows Hypervisor Platform** turned on: search
for "Turn Windows features on or off" in the Start menu, tick it, and restart.

Get one of these from the [latest release](https://github.com/andreaswiren/microman/releases/latest):

| File | For |
| --- | --- |
| `microman.msi` | Installing it. Choose there whether it starts when you sign in. Needs no administrator |
| `microman.exe` | Running it without installing. The same program |

Windows warns that the publisher is unknown, because the files are not signed yet.
`SHA256SUMS.txt` in the release lets you check the download.

For many PCs, without questions:

```powershell
msiexec /i microman.msi /qn AUTOSTART=1
```

No system comes with it. At the first start Microman offers to download Alpine Linux
(about 80 MB) and to make Debian from Debian's own packages on your PC.

## What it does

![A running VM with its settings](docs/screenshots/readme-vm.png)

- **Ready-made systems**, made on your PC from their makers' own packages: Debian 13 with LXQt, KDE
  Plasma or COSMIC, Ubuntu 26.04 with GNOME, CachyOS with KDE Plasma or COSMIC, and Omarchy. With browsers,
  LibreOffice, VS Code and Claude Code, and more apps to choose from.
- **Windows Server 2025 and 2022**, which install themselves from Microsoft's evaluation.
- **Changes while a VM runs**: more processors and memory, larger disks, drives in and out.
- **USB devices** of the PC can be added to a VM one by one, and reconnect after a restart if you want. It needs the separate program usbipd-win.
- **Overview** as cards or a table of what each VM uses, with start, shut down, reboot, reset and power off for several VMs at once.
- **Your own systems** from ISO files, with a guided setup, UEFI, Secure Boot and a
  virtual TPM 2.0.
- **Isolation:** the network of a VM blocks private and local addresses over IPv4 and
  IPv6. An allow-list can limit it to a few sites. You see what it connected to and what
  was blocked.
- **Encryption** of a VM's disk, snapshots and TPM with a passkey, Windows Hello or a PIN.
- **Masters and clones, snapshots, backups.** A clone stores only what differs.
- **Folders and search** on the left side for VMs and connections, with drag and drop.
- **A code to type** before anything is removed or destroyed.
- **Copy and paste, a shared folder and a file panel** between Windows and a VM. Swedish
  and US keyboards.
- **Terminals**, side by side: PowerShell, Linux, your VMs and SSH.
- **SSH and remote desktops (RDP)** with a file panel for upload and download, and an
  encrypted store for passwords, keys and notes.
- **Access for programs (MCP)**, off by default, with limits for each program.
- **Templates** for systems, networks, apps and VMs.
- **Fullscreen** with Ctrl+Alt+Enter, and 3D on the graphics card for Blender, Godot and others.
- **Windows programs and games** in the Debian VMs with Proton or Wine, **Android apps** with
  Waydroid, and macOS command-line programs with Darling.
- **App installs** in Windows VMs with winget.

![Windows Server 2025, which installed itself](docs/screenshots/readme-windows.png)

![The table of what each VM uses](docs/screenshots/readme-table.png)

![Files of a server next to its terminal](docs/screenshots/readme-ssh.png)

![What the VMs connected to](docs/screenshots/readme-activity.png)

## Good to know

- **Windows only.** Linux is possible later and would bring deb and rpm packages.
  macOS is further away.
- **New.** Version 0.2 has been tested on one PC. Keep backups of what matters.
- **Not tried yet:** installing real Windows 11 from an ISO file, a real USB device, remote
  desktops on a real Windows server, and files over Windows file sharing.
- Only the Limited network works. NAT, bridged and private networks can be prepared, but
  do nothing yet.
- Video in a VM is decoded by the processor. The PC's decoder was left out because a VM
  would reach more of the PC through it.
- 3D for programs such as Blender uses the PC's graphics card through Vulkan. It is off
  until you turn it on for a VM, because it makes the wall around that VM thinner. Tested
  on one NVIDIA card.
- A VM is a strong wall, not a perfect one. Do not run software you know to be hostile.

## Security

Every build looks up all parts in a public vulnerability database and stops if one has a
known hole that was not examined. Every release has the full list of parts
(`sbom.cdx.json`), a report for the EU's Cyber Resilience Act (`cra-report.md`) and the
licences. Found a hole? See [SECURITY.md](SECURITY.md).

## Build it

You need Rust and Python 3.12.

1. Make the VM engine: [engine/README.md](engine/README.md).
2. `python build.py` writes the exe, the installer and the reports to `dist/`.

| Folder | Holds |
| --- | --- |
| `app/` | The program (Rust, GPUI Kit), its help, templates and [brand](app/brand/README.md) |
| `rdp/` | Remote desktops |
| `engine/`, `glfix/`, `tpm/` | The VM engine: QEMU with changes, graphics, TPM and firmware |
| `image/` | How the ready-made systems are made ([docs/debian.md](docs/debian.md)) |
| `pack/` | The exe, the installer and the reports |
| `tests/` | Tests that use the real window and real VMs |
| `docs/` | [How it is put together](docs/microman-plan.md) |

## Licences

Microman's own code has no licence yet, so all rights are reserved for now. The VM engine
is QEMU, under the GNU General Public License version 2. Its source goes with every
release as `microman-engine-sources.zip`. `THIRD-PARTY-NOTICES.txt` names everything else.

Thanks to [try-omarchy-windows](https://github.com/omacom/try-omarchy-windows) and
[WINQ-EMU](https://github.com/cmspam/winq-emu-qemu), whose work on graphics for QEMU on
Windows made this possible.
