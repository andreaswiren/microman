## Ready-made systems

Click **+** next to VMs, choose **Ready-made**, and pick one under **System**. The first time, {app} makes it on this PC from its maker's own packages. After that, new VMs with it are ready at once.

- **Debian 13** changes little and suits work. Its desktops are LXQt (small and quick), KDE Plasma and COSMIC.
- **Ubuntu 26.04** has Ubuntu's own GNOME desktop. Firefox and Chromium are snap packages, so the first start takes some minutes longer.
- **CachyOS** always has the newest programs. Its desktops are KDE Plasma and COSMIC. It updates when you choose **Update**.
- **Omarchy** is Arch Linux with the Hyprland desktop, set up by its makers. It is used mostly from the keyboard: the Windows key and Space opens its menu, the Windows key and K shows all shortcuts.

CachyOS and Omarchy have fewer apps in the list, because not every maker has a package for them. Ubuntu lacks Proton, Waydroid and Darling here.

Omarchy starts without its own snapshots and boot menu. The snapshots of {app} do that job. If you set a password that is asked for, update Omarchy from its own menu in the VM.

## Windows Server

**Windows Server 2025** and **2022** install themselves, from Microsoft's evaluation. It is the Standard edition with a desktop, in English.

1. Pick it under **System**. Read Microsoft's terms, and click **Accept and download** if you agree. The file is 5 to 6 GB. Download the drivers too.
2. Under **Login and address**, set the password of Administrator.
3. Create the VM and start it. Windows, the drivers and the guest agent are installed without questions, and the VM starts again a few times.

- It works for 180 days, and must reach the internet within the first 10.
- The password is kept encrypted by Windows until the installation starts. While it runs, the password is also in the folder `answers` of the VM. Both are removed when it is done.
- It takes some 10 to 20 minutes. Then sign in as Administrator. The keyboard button in the title bar sends **Ctrl+Alt+Del**.
- There is no 3D in it. The programs are drawn by the processor.
