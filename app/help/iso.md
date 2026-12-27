## Install a system from an ISO file

1. Open **Settings**, **ISO files**, find the system and click **Download**. Or put your own file in the ISO folder from **Settings**, **General**.
2. Click **+** next to VMs and choose **Install from an ISO file**.
3. Follow the steps: system, size and network, login and address, check and create.
4. Start the VM and follow the system's own installer on its screen.
5. Open **After install** on the VM's page. It tells what that system still needs, such as the guest agent and drivers, and which commands to run.

## UEFI, Secure Boot and TPM

The page **Hardware** has them. Windows 11 needs all three, and the guided setup turns them on for it. The virtual TPM belongs to the VM. It is part of its snapshots and backups, and encrypted when the VM is protected.

## What is not tested yet

{app} checks its own part, with UEFI, Secure Boot and the TPM, with a small test system and with Windows Server 2025 and 2022. **Windows 11** has not been installed for real yet. Other systems may lack drivers for the disk or network during installation.

Systems that need the PC's video decoder do not get it.

## Addresses of ISO files

The addresses are not fixed. Click the pencil on a source to change it, or **Add a source** for your own.

- Put `*` where the version is, such as `https://example.com/*/system-*-amd64.iso`. {app} then finds the newest release and leaves out test releases.
- Give the name of the checksum file if there is one. A download that does not match is deleted.
- {app} looks for new releases once a day, for the ISO files that are on this PC. Turn it off in **Settings**.

## DVD and boot order

The page **Hardware** of such a VM chooses the ISO file in its DVD drive and what it starts from first. The eject button on the VM's page and in its title bar in **Workspace** takes the DVD out while the VM runs.

## Apps in a Windows VM

On **After install**, pick apps such as Godot, Unity Hub or Blender and click **Install**. A window opens in the VM, where Windows' own **winget** installs them and asks about their terms.

- The VM needs the guest agent, and you must be signed in to Windows in it.
- Without the agent, open Terminal in the VM and click **Type it in the VM**.
- Windows 11 and Windows Server 2025 have winget. Windows Server 2022 does not.
- **Gitea CLI** is not in winget. {app} runs its maker's own script for it.
- Unity Hub installs the Unity Engine, after you sign in to Unity in it.
