## Make your first VM

1. Click **+** next to VMs.
2. Pick a system or a master, then a name, folder, network and the apps you want.
3. Click **Create VM**, then **Start**.

The first time you choose Debian 13, {app} makes it on this PC from Debian's own packages. It needs the internet, about 80 MB of Alpine Linux as a tool, and some minutes. After that, new Debian VMs are ready at once. Ubuntu, CachyOS, Omarchy and Windows Server are there too: see **Ready-made systems**. Install any other system yourself: see **Install from an ISO file**.

While a system is made, **Show output** shows what happens, with the step, the percentage and the time left. A VM that starts shows its console until its desktop is there.

The VM's name is not the user name in it. Two VMs cannot have the same name. To change one, shut the VM down and click the pencil next to its name.

Right-click a VM to start it, back it up, change its network, clone it or delete it.

## Find and arrange things

Type in **Search** at the top left to find VMs, connections, settings and pages. Enter opens the first one. Credentials are found while their store is unlocked.

The folder button next to **Folders** makes a folder on the left side. Drag VMs, connections and other folders into it, or right-click one and choose **Move to folder**. Drag it onto the lists below to take it out. Right-click a folder to rename or remove it: what is in it is kept.

## Remove something

{app} asks before it removes or destroys anything, and shows a code of four digits that you type to confirm. The code is new every time.

## See what a VM is doing

The bar at the bottom of the window shows the processors, memory and disk of this whole PC.

Open a VM and choose **Performance** for graphs of its processors, memory, disk and each network adapter. Point at a graph to read a value. Pick the last minute, 10 minutes or hour.

## Give a VM more power

1. Choose **Hardware** on the VM's page.
2. Pick the number of processors. Type the exact memory and disk size, choose MB, GB or TB, and press Enter or **Save**.

- A ready-made Linux gets it while it runs. Only less memory waits for its next start. VMs you installed from an ISO file must be shut down for that.
- Memory is added to a running VM in steps of 128 MB. The rest comes at its next start.
- Leave some memory for Windows. {app} warns you when the running VMs take too much.
- 1 GB is 1024 MB. You can type decimals, such as 1.5 TB.
- A Debian VM needs at least 2 GB of memory and a 64 GB disk.
- A disk can be made larger, not smaller.
- Remove its network adapter to keep a VM off every network.

## Shut down, reboot or switch off

The buttons are on the VM's page, in its title bar in **Workspace** and in its right-click menu.

- **Shut down** and **Reboot** ask the system in the VM, through the guest agent. Without an agent {app} presses the VM's power button, which not every system answers.
- **Reset** and **Power off** work at once, also when the VM hangs. What is not saved in it is lost, so {app} asks first.

## Add a hard drive

Open **Hardware**, type a size next to **Another hard drive** and click **Add**. The VM may be running.

- A Debian VM formats it by itself and opens it at `/mnt/drive-2`, and so on. In other systems you format it yourself.
- The pencil makes a drive larger.
- Backups hold the added drives, and protecting the VM encrypts them. **Snapshots and clones do not hold them.**
- The cross removes a drive with everything on it. While a program in the VM uses the drive, it stays.
- Up to 8 drives. A VM with the virtual hardware for older systems takes fewer, and only while it is shut down.

## Use a USB device in a VM

Windows only lets go of a USB device for a signed driver. That comes with **usbipd-win**, a free program of its own. {app} needs it only for this.

1. Plug the device into the PC. Under **Hardware** on the VM's page, click **Add** next to **Add a USB device**.
2. Click **Install** next to **usbipd-win**, if it is there, and answer Yes to Windows' question.
3. Pick the device and click **Connect**, or **Add** if the VM is off. The first time, Windows asks once more.
4. Eject it in the VM before you click **Disconnect** or pull it out.

- The USB button in the title bar of a running VM opens the same list.
- Each device stays in the VM's list. **Reconnect after VM restart** connects it again when the VM has restarted or was started again. **Reconnect after PC restart** connects it at the VM's first start after the PC has restarted or you have signed in again.
- **Settings**, **Hardware** lists which VM has which device, and what else is plugged in.
- If a VM got its first device while it ran, shut it down and start it before you connect the device.
- A device without a serial number is only known again in the same USB port.
- While it is connected, Windows cannot use it. Do not connect the keyboard or mouse you work with.
- Its driver is signed by Microsoft and works with Secure Boot. Some anti-cheat programs may still object. Remove usbipd-win in Windows' settings if one does.
- usbipd-win opens a port to the PCs near you. {app} closes it when it installs the program. If you installed it yourself, turn off the firewall rule **usbipd**.
- The virtual hardware has to be **Fast (virtio)**. Up to 6 devices.
- Disks, mice and microphones have been tried with made-up devices, not real ones yet.

## Make a disk larger

Type the new size next to **Disk** under **Hardware** and click **Save**. The VM may be running.

- A ready-made Linux uses the new space at once, or at its next start.
- In other systems you enlarge the partition yourself, in Windows with **Disk Management**.

## Where things are kept

{app} asks for its folders the first time it starts. Change them later in **Settings**, or click **Run again** there.

- **One main folder** holds everything. **Separate folders** lets you put VMs, system images, templates and backups on different drives.
- Any VM can have its own folder. Choose it when you make the VM, or move the VM from its page.
- VMs need a drive in this PC formatted as NTFS. Avoid OneDrive folders.
- A new folder in Settings is used for new VMs. Existing VMs stay where they are.

## Use several VMs at once

- **Overview** shows every VM, as cards or as a table. The two buttons at the top right switch. The table shows the processors, memory, disk, network and USB devices of each VM.
- Select VMs to start, shut down, reboot, reset or power off all of them at once. The box at the top of the table selects all. Reset and Power off lose what is not saved, so {app} asks first.
- Click a picture to open it large, or select up to six running VMs and click **Open side by side**.
- **Workspace** shows their screens in one window. Drag the line between two screens to resize them. Drag a title bar to move a screen.
- Drag a VM or a remote desktop from the left side into **Workspace**. A marker shows where it lands: at an edge of a screen it goes beside, above or below it, and in the middle it takes its place. A VM that is off is started. **Show in the workspace** in its right-click menu does the same without dragging.
- Click the arrow button in a title bar to move the screen to its own window. **Put back** returns it.
- Hiding a screen or closing its window does not shut down the VM.
