## Find an app

**Settings**, **Apps** lists everything a VM can have. Click an app to see where it comes from, its signing key, its options, and the commands that install and set it up.

Tick apps when you make a VM, or later on the VM's page under **Apps**.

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
