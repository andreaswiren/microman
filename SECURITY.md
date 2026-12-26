# Security

## Report a hole

Please do not write details in a public issue.

1. Open the [Security page](https://github.com/andreaswiren/microman/security) and choose
   **Report a vulnerability**.
2. If that button is not there, open an issue that only says that you have a report. You
   then get a private way to send it.

Say which version you use (**Settings**, **Copy version info**), what happens, and how to
make it happen.

## Which versions get fixes

Only the newest release. Microman looks for new ones every 6 hours and can install them
by itself.

## What counts

Most important is anything that lets a VM do what it should not:

- reach the local network or the PC, or get past an allow-list
- run or change something on the PC, or read files outside its shared folder
- read another VM

Also: opening a protected VM or the credential store without its passkey, PIN or recovery
key, and making Microman install a false update.

The systems and apps inside a VM come from their own makers. Report holes in them there.

## What is known

The limits that we know of are in the help under **Encryption** and **Networks**, and in
the `cra-report.md` of each release.
