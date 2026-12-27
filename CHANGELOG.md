# Changes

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
