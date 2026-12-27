## Connect to a remote desktop

1. Click **+** next to RDP, type the address and save.
2. Choose a credential for it, or let it ask each time.
3. Click **Connect**. The desktop opens in **Workspace**, beside your VMs. It can be moved to its own window.

The first time, {app} shows the server's certificate. Compare it with what the server's owner gave you. If it changes later, the connection is refused. Windows makes a new one about twice a year: check it, then click **Forget its certificate**.

Click the picture to use mouse and keyboard. Ctrl+Alt lets go. The keyboard button in the title bar sends keys such as Ctrl+Alt+Del.

## Use passkeys in the session

Turn on **Use this PC's passkeys there** and connect again. When a site in the session asks for a passkey, {app} asks you first and shows the site's name. Then Windows asks for the passkey.

- Say yes only if you started the sign-in yourself. Another program on the server could ask too.
- **Refuse all from this connection** stops the questions until you connect again.
- Some Windows servers send a request that cannot be answered from here. The site then says that it did not work.

## If it does not connect

- **NLA is required:** turn on Network Level Authentication on the server. Allow servers without it only if you are sure of the certificate.
- **An account in Protected Users** cannot sign in, because Kerberos is missing.
- **GNOME:** turn on **Newer graphics**.

## Its files

The folder button in its title bar, or at the top of its page, shows files of the same computer, for upload and download. This needs an SSH server or Windows file sharing there: see **Files**.

Sound, printers and several monitors are not passed on. RDP runs on this PC, not in a VM, so it can reach your local network.
