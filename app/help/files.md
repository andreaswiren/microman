## Files in a VM

Click the folder button in the VM's title bar in **Workspace**, or at the top of its page, to unfold its files. The VM must be running and unlocked. You can open and edit text files, and copy, move, rename and delete.

- You work as the desktop user in the VM, not as root.
- Deleted files go to the VM's trash.
- **Upload** and **Download** copy files and folders between this PC and the VM. The shared folder and copy and paste work too.

## Files of SSH servers and remote desktops

The same button is there for SSH connections and remote desktops.

- **SSH** uses SFTP, with the login of the connection.
- **Remote desktops** cannot list files by themselves. {app} reaches the same computer in another way. It uses SSH (SFTP) if that computer has an SSH server. **Use Windows file sharing instead** is for shares on a Windows computer. Windows file sharing has not been tried against a real server yet.
- Deleting on a server is for good: there is no trash.

## Files of this PC

**Files** shows the folders that {app} uses: VMs, system images, templates, backups and shared folders.

- VM folders and system images can be looked at and copied, but not changed. Changing them could destroy a VM.
- Deleted files go to the Recycle Bin.
