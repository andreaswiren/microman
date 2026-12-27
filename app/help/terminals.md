## Open a terminal

Click the button at the lower left of the window to fold in the terminals below the page. **PowerShell** beside the tabs opens one on this PC. **+** opens:

- **PowerShell** on this PC.
- **Linux terminal**, a small Alpine VM without a desktop. It is set up the first time, from a download of about 80 MB.
- a terminal in a VM that is running.
- an SSH connection.

When the Linux for terminals is not installed, the overview offers it at each start. **Don't ask again** hides that.

**Dock the terminals**, at the right of the tabs, moves them to the bottom, the top, the left or the right side. Drag their edge to change the size.

### The serial console of a VM

A VM without a desktop, such as a server, can be used through its serial console. Click the console button in the VM's title bar in **Workspace**, or **Open** under **Serial console** on its page **Hardware**. You can type in it. The switch there shows the console instead of the screen every time.

Debian and Alpine VMs made by {app} have a login on it. In other systems, turn it on yourself: in most Linux systems with `sudo systemctl enable --now serial-getty@ttyS0`.

### Split, resize and move out

The buttons at the right of the tabs work on the terminal that you used last.

- **Split right** (Ctrl+Shift+D) and **Split down** (Ctrl+Shift+E) open another terminal of the same kind. The arrow next to them opens another kind. A tab holds up to 8. Drag the line between two to change their size.
- Ctrl+Shift and an arrow key goes to the next or previous terminal. Ctrl+Shift+W closes one.
- **Move to own window** takes the whole tab out. **Put back**, or closing that window, puts it back. What runs in it goes on.

### Letters and colours

Ctrl and + or -, or Ctrl and the mouse wheel, changes the size of the letters. Ctrl+0 goes back to the usual size.

The palette button chooses the colours, such as Dracula, VS Code Dark or plain black. They do not depend on {app}'s own theme. **Settings** shows all of them.

Programs in a VM or on a server cannot read or change this PC's clipboard. Terminals in a protected VM close when it is locked.

## SSH connections

Click **+** next to SSH and type the address. Then choose a credential for it, or let it ask each time.

- The first time, {app} shows the server's key. Compare it with what the server's owner gave you before you type yes.
- If the key changes later, the connection is refused. If you know that the server was set up again, click **Forget its key**.
- To log in with a key, make one in the credential, click **Copy public key**, and add it to `~/.ssh/authorized_keys` on the server.

### Files of the server

The folder button above the terminal, or at the top of the connection's page, unfolds the files of the server, over SFTP. **Upload** and **Download** copy files and folders. You can also edit text files, and move, rename and delete. The panel uses a connection of its own with the same login.

The panel works for a terminal in a VM too.

SSH and PowerShell run on this PC, not in a VM, so they can reach your local network.

## Credentials

**Credentials** keeps user names, passwords and SSH keys in an encrypted store. It is opened with a passkey or PIN.

- If you have OneDrive, Google Drive or a similar folder, you can keep the store there and use it on several PCs. Only the encrypted store is uploaded.
- A PIN works on one PC only. On another PC, open the store with a passkey that follows you, or the recovery key.
- Keep the recovery key. Without it, a lost PIN or passkey means that the credentials are lost.
- A copied password is cleared from the clipboard after 30 seconds, and is not given to VMs.
- Your notes are in the same store. See **Notes**.
- Names and addresses of SSH connections and remote desktops are in {app}'s settings, which are not encrypted.
