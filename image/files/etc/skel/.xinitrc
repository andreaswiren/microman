#!/bin/sh
for f in /etc/X11/xinit/xinitrc.d/*; do [ -x "$f" ] && . "$f"; done
dbus-update-activation-environment --systemd DISPLAY XAUTHORITY
# The user's own programs may always open windows, also after the computer got
# another name.
xhost +si:localuser:"$(id -un)"
xset s off -dpms
command -v startlxqt >/dev/null && exec startlxqt
exec startplasma-x11
