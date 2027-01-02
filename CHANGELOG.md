# Changes

## 0.2.0 (2027-01-02)

- More ready-made systems: **CachyOS** with KDE Plasma or COSMIC, **Ubuntu 26.04** with GNOME, and
  **Omarchy**. Debian 13 can have the **COSMIC** desktop too.
- **Windows Server 2025 and 2022** can install themselves from Microsoft's evaluation, with the
  drivers and the guest agent. Both were tried with Microsoft's files.
- ISO files you put in the folder for ISO files yourself are found.
- A VM made from an ISO file shows the name of what is installed in it, once the guest agent runs.
- Windows VMs with the fast hardware have a picture, sound and the right time.
- **USB devices** of the PC can be added to a VM one by one, under **Hardware** or with the USB button in
  its title bar. For each you choose whether it connects again after a restart of the VM and of the PC.
  It needs usbipd-win, which Microman offers to install. Not tried with a real device yet.
- **Settings**, **Hardware** lists which VM has which USB device.
- **Overview** can be a table with what each VM uses. Several VMs can be started, shut down, rebooted,
  reset or powered off at once.
- The shared folder said "Key has been revoked" for some files. That is fixed.
- A VM without a shared folder no longer lists that as a failed service.

### Security

- zbus 6.12.0, which the window uses to talk to a VM's screen, has the fixes for RUSTSEC-2026-0740
  and RUSTSEC-2026-0752.

## 0.1.1 (2026-12-27)

- Debian with **KDE Plasma** as a second ready-made desktop. Choose it under **System** in New VM.
- New apps: NetBird, Gitea CLI (`gt`) and GitHub Copilot CLI, for Linux and Windows VMs.
- What you pick shows in the list of apps itself, as **To install** or **To remove**. The row of
  names below the list is gone.
- Making a system shows the step, the percentage, the time left and all output.
- A VM that starts shows its console, and a VM without a desktop can be used through it.
- Drag VMs and remote desktops from the left side into the workspace. A marker shows where they
  land: beside, above, below or instead of another one.
- Buttons for Reboot, Reset and Power off, and one to eject the DVD.
- More hard drives for a VM. Backups and encryption include them.
- A running Debian or Alpine VM can be given more or fewer processors, and more memory.
- Disks can be made larger, and drives added and removed, while the VM runs. The ready-made systems
  use the new space by themselves. New Debian systems are on LVM.
- VMs can be renamed. The name of a new VM shows at every step, apart from the user name in it.
- A status bar with the processors, memory and disk of the PC, and the button for the terminals.
- Offers to install the Linux for terminals at each start, until you hide it.
- The recovery key can be copied, and its file is named after the app, the date and the time.
- Edit buttons on a VM's page lead to its hardware, and the lists on it line up.
- The left side shows a small picture of each desktop before its name.
- The files of a VM or a server open with a folder button in its title bar. The strip along the
  right side is gone.
- The terminals can be docked at the bottom, top, left or right, and PowerShell has its own button.
- PowerShell for Linux and Windows VMs is now the latest version, not the long-term one.
- The Debian desktop has a softer look with round corners, and window frames that fit it. VMs you
  already have get it at their next start. For round corners on windows there, add the app
  **Round corners**.
- Debian's start menu has its folders on the left. The logo, settings and power buttons below them
  are gone. **Leave** and **Settings** are in the list of folders.
- "Make anew" is now called **Rebuild**.

### Fixed

- Video in a large window or in fullscreen was jerky: at 5120 x 2160, 14 of 30 pictures a second were
  dropped, and now none to two. Chromium in a VM drew with the processor, because the VM's graphics
  offered too old an OpenGL. They now have OpenGL ES 3.0. The window also takes the VM's picture
  straight from the graphics card.
- ReactOS had no mouse and no network.
- The button that removes a ready-made system had no icon.
- Shut down did nothing in the Linux VM for terminals.
- The buttons at the top left did nothing when clicked.
- "Access denied" when the Linux for terminals was installed while Debian was being made.
- Changes to our own programs in a VM could be too large to send, so nothing was set up in it.

### Security

- zbus 6.9.0, which the window uses to talk to a VM's screen, has the fix for RUSTSEC-2026-0724.
- More hard drives sit on a SCSI controller and not in PCIe slots, because QEMU has no fix yet for
  CVE-2026-148665, which needs such a slot. A test makes sure that a VM only gets hardware whose
  known holes were examined.

## 0.1.0 (2026-12-27)

The first release.

- Makes, runs, clones, protects and backs up VMs on Windows 11.
- Alpine and Debian are downloaded and made on your PC, so the program is small.
- An installer (MSI) that needs no administrator, with starting at sign-in as a choice.
- Systems from ISO files, with UEFI, Secure Boot and a virtual TPM 2.0. Backups hold the TPM.
- A short menu: apps, templates and ISO files are under Settings, and activity and program
  access under Networks.
- Folders on the left side for VMs and connections, with drag and drop, and a search box.
- A code to type before anything is removed or destroyed.
- Files of VMs, SSH servers and remote desktops in a side panel, with upload and download.
- Fullscreen with Ctrl+Alt+Enter, and a small tab at the top to leave it.
- 3D on the PC's graphics card for programs such as Blender, as a choice for each VM.
- Commands and app installs in Windows VMs through the QEMU guest agent, with winget. Not
  tried in a real Windows VM yet.
- New apps: Blender, Sculta, Bambu Studio, Godot, Unity Hub, and Windows apps, which opens Windows programs
  with a double-click, with Proton or with Wine. What you install gets its place in the menu.
- A switch for 3D right where you choose an app that needs it.
- Android apps in a window, with Waydroid, and macOS command-line programs, with Darling.
- Choosing apps for a VM works with hundreds of them: search, categories, what is chosen, what
  changes, and details beside the list. Windows VMs have the same list.
- Says what to do when Windows Hypervisor Platform is turned off.

### Security

- ANGLE, which a VM's graphics go through, is built from Google's source at the revision that
  Chrome 156 uses, with only the part that is needed.
- The VM engine is QEMU 11.2.0 with current graphics libraries, including fixes that no
  release of virglrenderer has yet (CVE-2026-130505, CVE-2026-130506).
- Video decoding is left out of the engine, and Vulkan is off unless you turn on 3D for a VM.
  VMs could reach the PC's graphics driver through them.
- Every release lists all its parts, and a build stops at a known hole nobody examined.

### Fixed since the test versions

- A new VM's desktop could stay black at its first start, because the VM got its name while
  the desktop was starting.
- The VM could keep the size of a tile after it was opened in its own window.
- IPv6 in a Debian VM did not work for the first two to three seconds after a start.
