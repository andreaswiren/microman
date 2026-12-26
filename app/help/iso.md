## Install a system from an ISO file

1. Open **ISO files**, find the system and click **Download**. Or put your own file in the ISO folder from **Settings**.
2. Click **+** next to VMs and choose **Install from an ISO file**.
3. Follow the steps: system, size and network, login and address, check and create.
4. Start the VM and follow the system's own installer on its screen.
5. Open **After install** on the VM's page. It tells what that system still needs, such as the guest agent and drivers, and which commands to run.

## What does not work yet

The engine starts systems with an ordinary BIOS only. **Windows 11**, and other systems that need UEFI, Secure Boot or a TPM, do not start yet.

{app} checks its own part with a small test system. Real systems have not all been tried: some may lack drivers for the disk or network during installation.

## Addresses of ISO files

The addresses are not fixed. Click the pencil on a source to change it, or **Add a source** for your own.

- Put `*` where the version is, such as `https://example.com/*/system-*-amd64.iso`. {app} then finds the newest release and leaves out test releases.
- Give the name of the checksum file if there is one. A download that does not match is deleted.
- {app} looks for new releases once a day, for the ISO files that are on this PC. Turn it off in **Settings**.

## DVD and boot order

The page **Hardware** of such a VM chooses the ISO file in its DVD drive and what it starts from first. You can take the DVD out while the VM runs.
