## Two kinds of templates

- A **master template** is a finished VM that others are cloned from. See **Backups and clones**.
- A **template file** is a text that describes VMs with their apps, networks and commands.

**Settings**, **Templates** lists both. Click one to see what it is, what uses it and what it would change.

## Describe VMs in a file

Start with an example, click **New template**, or right-click a VM and choose **Save as template file**. **Edit** opens the text. Check **What will change** before you click **Apply**.

```
vm "paw" {
  name    = "PAW contoso"
  system  = system.debian-13
  desktop = "lxqt"
  network = network.limited
  apps    = ["forticlient", "chrome"]
}
```

- Applying it creates the VMs, installs the apps, then runs the setup commands.
- Start the file with a `#` comment that says what it is for. The list shows it.
- Use `for_each` to make one VM per name in a list.
- Use `clone_of = "PAW master"` instead of `system` and `desktop` to clone a master template.
- Use `cpus`, `memory` and `disk` to set the hardware, such as `memory = "3500 MB"` and `disk = "1.5 TB"`. Without a unit, memory is in MB and disk in GB.
- Use `folder = "D:/VMs"` to keep a VM somewhere else.
- Applying a template never deletes a VM.

To set an app's options for one VM, use an `options` block:

```
options "forticlient" {
  server = "vpn.example.com"
}
```

Files are kept in the templates folder from **Settings**. Do not write passwords in them. Only import templates from people you trust: they can install software and run commands in the VM.
