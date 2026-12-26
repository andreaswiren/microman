Set these on the **New VM** page, or later on the VM's page under **Login and setup**.

## User name and password

A new VM has the user `lxqt`, no password, and a desktop that opens by itself.

- **User name.** You can change it at any time. Files and settings stay. If the VM is running, its desktop closes and starts again, so save your work first.
- **Password.** Type it twice, or choose a credential from the store. {app} hands it to the VM and then forgets it. Until the VM has it, Windows keeps it encrypted for your account on this PC.
- **Ask for the password.** The VM then shows a login screen when it starts, and `sudo` asks too.

This password keeps people out of the desktop. It does not encrypt anything, and {app} itself can still change the VM. To encrypt the disk, protect the VM with a passkey or PIN.

If you go back to a snapshot from before you changed the password, the VM has the old password again. Set it again.

## Addresses

A VM finds its addresses by itself. To choose them, type private addresses with the size of their network. A VM with several adapters has a set for each: pick the adapter first.

| | Such as | Allowed |
|---|---|---|
| IPv4 | `10.0.5.20/24` | Private addresses, /8 to /30 |
| IPv6 | `fd12:3456:789a::20/64` | Addresses that start with `fc` or `fd`, /48 to /126 |

- The gateway is the first address of the network if you leave it empty.
- Two adapters of one VM need different networks.
- Each adapter has a network of its own, so two VMs can have the same address and cannot reach each other.
- If an address is also used in a company network that you reach over a VPN in the VM, choose another one.

DNS servers have to be on the internet, over IPv4 or IPv6. {app} asks them for the VM, so the log and the allow-list go on working.

New addresses count from the next start.

## cloud-init

cloud-init sets up a Linux system from a text. {app} installs it in the VM the first time you use it.

```
#cloud-config
packages: [htop]
write_files:
  - path: /etc/motd
    content: Contoso admin VM
runcmd:
  - systemctl disable bluetooth
```

- It runs once, after the apps were installed, and again when you change the text or click **Run again**.
- A clone runs it once more, as a new VM.
- A mistake in the text is shown on the VM's page, and nothing is run.
- The text can also be a script that starts with `#!`.
- Network settings in it are not used. Set the address on the page.
- The text is kept unencrypted on this PC and in templates, so do not put passwords in it.

## In a template

```
vm "admin" {
  system  = system.debian-13
  desktop = "lxqt"

  login {
    user         = "anna"
    ask_password = true
  }

  address {
    ip  = "10.0.5.20/24"
    ip6 = "fd12:3456:789a::20/64"
  }

  dns    = ["9.9.9.9"]
  search = "corp.example.com"

  cloud_init = <<-EOT
    #cloud-config
    packages: [htop]
  EOT
}
```

Write one `address` block for each network adapter, in the same order. An empty block means automatic.

A template never holds a password. Set it on the VM's page after the VM was made. Until then the VM does not ask for one.
