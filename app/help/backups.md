## Snapshot, clone or backup?

- **Snapshot:** a point you can return to. Quick to make, but stored with the VM. If the VM or drive is lost, so are its snapshots.
- **Clone:** another VM that starts as a copy of this one. It stores only what it changes.
- **Backup:** a compressed zip file with the whole VM. You can keep it on another drive and restore it on another PC.

## Make a master template and clone it

1. Set up a VM the way you want it and install updates. Do not sign in to anything: clones would get the same sign-ins.
2. Shut it down, right-click it and choose **Make master template**. It is now in **Settings** under **Templates**.
3. Click **New clone** for each VM you want.

- Clones do not affect each other or the master.
- A master template cannot start, change or be deleted while clones use it.
- To update a master, click **New version**. Change the new VM, then make it a master template. Existing clones stay on the old one.
- Each clone installs its own updates.
- **Detach** makes a clone independent. It then takes more space.
- If a clone is on another drive than its master, both drives must be connected.

You can also clone an ordinary VM. {app} takes a snapshot of it and builds the clone on that.

## Go back to a snapshot

Shut down the VM, open its page and click **Go back** next to the snapshot. Everything changed since then is lost.

## Back up a VM

Right-click the VM and choose **Back up**. Choose the folder and a schedule in **Settings**.

## Restore

Open the VM and click **Restore** next to the backup. It comes back as a new VM, so the current one is not changed.

A backup of a clone includes what it uses from its master, so it can be restored on its own.

A backup holds everything on the VM, including saved passwords and files. The backup of a protected VM is encrypted, and the passkeys, PIN and recovery key from that day open it. On another PC the PIN does not work, so keep the recovery key. A backup holds the VM's virtual TPM, with the keys in it. A clone gets a new TPM: if Windows in it uses BitLocker, it asks for the BitLocker recovery key once.

Other backups are **not encrypted**: keep them somewhere only you can open.
