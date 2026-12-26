## Let a program use a VM

Programs such as AI assistants can see and use your VMs through **MCP**. This is off until you turn it on.

1. Open **Networks**, **Program access** and turn on **Access for programs**.
2. Click **New credential**. Choose the VMs, what the program may do, and for how long.
3. Copy the credential. It is shown only once.
4. Give it to the program with the address on the page. A program that can only start other programs uses `microman.exe --mcp` with the credential in the environment variable `MICROMAN_CREDENTIAL`.

Make one credential for each program. You can pause or delete one without touching the others.

## What limits a program

- It sees only the VMs in its credential. Others look as if they do not exist.
- **Ask me first** stops it before it runs a command, changes a file, or starts or shuts down a VM, until you click **Allow once**. Mouse and keyboard are not asked about.
- It cannot use a locked VM, or the mouse and keyboard while you are using that VM.
- It cannot change {app}'s settings, notes or credentials, and does not reach remote desktops.
- Only programs on this PC can connect, and web pages cannot.

## Before you allow much

- **Run commands** gives full control of the VM, because its user can become administrator. In a VM installed from an ISO file they go through the guest agent and always run as administrator. In Windows they are PowerShell.
- What a VM shows can mislead an AI assistant into doing something else. Use a VM without secrets.
- The page lists what programs asked for. The log has commands and file names, but only the length of typed text.
