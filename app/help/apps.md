## Find an app

**Settings**, **Apps** lists everything a VM can have. Click an app to see where it comes from, its signing key, its options, and the commands that install and set it up.

Tick apps when you make a VM, or later on the VM's page under **Apps**.

- Search by name, package or what it is for. **Up**, **Down** and **Enter** choose without the mouse.
- **Chosen** and **Changes** show only those. Each app in the list says **To install** or **To remove**. Click it again to undo that. Nothing happens before **Apply**.
- The information button shows where an app comes from and what to know before you add it.

## 3D programs

Blender, Bambu Studio and SolidCraft draw in 3D. When you choose one, a switch for 3D shows below the list of apps. It is also on the VM's page under **Copying and sharing**. Turn it on, then start the VM again. They then use your PC's graphics card. Without it the processor draws, which is much slower.

For other programs, write `3d` in front: `3d freecad`. `3d` alone says what it would use now.

The VM then reaches much more of the graphics driver, so a hole in the driver could let something out of the VM. Leave it off in a PAW and in VMs where you open things you do not trust. It has been tested on one NVIDIA card. If the VM stops or its picture is wrong, turn it off again.

## Windows programs

Add one of these to a Debian VM. Then open **Windows programs** in the VM's menu, under **System Tools**, and click **Open a file**. You can also double-click an .exe, .msi, .bat or .lnk file.

Programs you install get their own place in the menu. **Remove programs** takes them away again.

- **Windows apps and games (Proton)** runs the most. It is Wine with faster and more complete Direct3D, made for games. It fetches about 850 MB. Turn on 3D with the switch below the list of apps, or games are slow.
- **Windows apps (Wine)** is smaller and comes from Debian.

With both, Proton is used. `windows-app --wine setup.exe` uses Wine instead, from a terminal. Each has its own C: drive.

Drivers, games with anti-cheat and many programs that check their licence do not work. For those, make a real Windows VM from an ISO file.

For Proton, the VM's Vulkan driver comes from Debian backports, which has a newer one. It goes back when you remove the app. The C: drive stays, in `~/.local/share/windows-apps`.

## Android apps

Add **Android apps (Waydroid)** and give the VM at least 4 GB of memory. Open **Android** in the menu, or double-click an .apk file to install it. Android's apps also show in the VM's own menu.

- Closing the window turns Android off.
- There is no Google Play. Apps made only for ARM phones do not work.
- Android reaches the internet over IPv4 only, and not your own network.
- Copy and paste does not reach into Android.
- When you remove the app, its files stay in `~/.local/share/waydroid`. Delete that folder if you do not want them.

## macOS programs

**macOS command-line tools (Darling)** runs macOS programs without windows. Open a terminal in the VM and run `mac-app` for a macOS shell, or `mac-app FILE` for a program, a script or a .pkg.

It is experimental. Mac apps with windows do not work in Darling yet.

## Add an app

1. Click **New app** and give it a name.
2. Write the Debian packages it consists of.
3. If they are not in Debian, fill in the package source, the address of its key and the key's fingerprint. Get the fingerprint from the app's own website.
4. Add commands if it needs any, and click **Save**.

- **Install commands** run as root, after the packages are installed.
- **Setup commands** run once as your user in the VM.
- An app without packages is installed by its commands alone. {app} does not know how to update or remove it.

## Options

An option is a value that you can set for each VM. Write one a line:

```
server: VPN server = vpn.example.com
extensions[]: Extensions = a, b
```

In a command, `{server}` becomes the value. Do not put quotes around it. With `[]` the command runs once for each value.

## Change an app

Click **Edit**. This also works for the apps that come with {app}. **Undo my changes** brings back the original. Changes count for VMs that get the app from now on.
