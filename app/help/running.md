## Protect a VM with a passkey or PIN

Protecting a VM locks it in {app} and encrypts its disk. Only your passkey, PIN or recovery key opens it.

1. Shut the VM down and open its page.
2. Click **Protect with a passkey** and follow the Windows dialog. It asks twice: once to make the passkey and once to try it. You can use Windows Hello, a security key or a phone. Older ones cannot open an encrypted disk, and {app} tells you so.
3. Keep the **recovery key** that is shown: on paper, on a USB stick or in a password manager. It is shown only once. **Copy** puts it on the clipboard for 30 seconds, and it is not kept in the clipboard's history.

**If you lose your passkey, your PIN and the recovery key, nobody can get the VM back.**

You can also choose **Protect with a PIN**: 4 to 8 digits. A PIN works only on this PC, because it is tied to the PC's security chip. After three wrong PINs in a row you have to wait 30 seconds, then longer each time, up to an hour. A passkey is safer, because nobody can guess it or watch you type it.

A VM can have several passkeys and a PIN. **New recovery key** replaces the old key, for example if somebody has seen it. **Remove protection** decrypts the disk again.

Every VM on the overview says **Encrypted**, **Partly encrypted** or **Not encrypted**. {app} looks at the disk files themselves for this. The VM's page has the details under **Protection**.

A protected VM is locked again when:

- the {app} window goes to the tray. VMs in windows of their own stay open until you close those windows.
- Windows locks.
- nobody has used the PC for a while. Set the time in **Settings**.
- {app} restarts, or you choose **Lock** in the VM's menu or **Lock all VMs** in the tray.

Clones and backups of a protected VM are encrypted too, and the same passkeys, PIN and recovery key open them. A new passkey or PIN counts only for the VM you add it to, so an old backup still opens with the old ones.

### What it does not protect

- **A running VM.** Its key is in the PC's memory until you shut the VM down, also while it is locked in {app}. Harmful software in your Windows account could read it.
- **What is outside the disk:** the VM's name and settings with its cloud-init text, its logs with the addresses it visited, and the shared folder.
- **What a clone shares with a master that is not protected.** Detach the clone, or protect the master before you clone it.
- **Old copies.** When you protect a VM that already has data, the unencrypted file is deleted, but parts of it can remain on the drive. Protect a new VM before you put secrets in it, and use BitLocker.

## Tray

Closing or minimising the window hides it in the tray, by the clock. Click the icon to open it again. Right-click it and choose **Quit** to end {app}. If you do not see the icon, click the arrow by the clock and drag it out.

Turn this off in **Settings** under **Keep running in the tray**.

## Start with Windows

Turn on **Start with Windows** in **Settings**. {app} then starts in the tray when you sign in.

If the switch is replaced by "Turned off in Windows", turn it on in Windows Settings under **Apps**, **Startup**.

## New versions of {app}

Give the release page in **Settings**, as `owner/name` of a GitHub repository. {app} looks there when it starts and every 6 hours. Whoever controls that page decides what is installed, so use only one you trust.

- **Ask me** shows a button at the lower left. Nothing is downloaded before you agree.
- **Install automatically** updates while the window is in the tray, and no VM has a window of its own.
- **Off** looks only when you click **Check now**.

If you used the installer, Windows' list of installed apps keeps showing the version that the installer put there.

## Remove {app}

Quit it in the tray, then remove it in Windows Settings under **Apps**. Your VMs and settings stay. To delete them too, delete the folders that **Settings** names, before you remove {app}.

A download that does not match its checksum is thrown away, and the current version stays.
