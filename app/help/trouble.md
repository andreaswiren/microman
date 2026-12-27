## A VM does not start

- Check that the drive has free space.
- Check that Windows Hypervisor Platform is on: search for **Turn Windows features on or off** in the Start menu, tick it and restart the PC.
- Check that virtualization is turned on: Task Manager, **Performance**, **CPU**.
- Shut down other VMs if memory is low.

## A website or server cannot be reached

Open **Networks**, **Activity** and choose **Blocked**. With the Limited network, addresses on your local network are always blocked.

## The mouse does not work in ReactOS or an old Windows

Shut the VM down and start it again. {app} then gives it a mouse and network card that older systems know.

## An app will not install

Update the VM first, then try again.

## Report a problem

Open **Settings** and click **Copy version info**. Include it in the report.
