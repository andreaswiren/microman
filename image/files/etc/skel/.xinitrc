#!/bin/sh
for f in /etc/X11/xinit/xinitrc.d/*; do [ -x "$f" ] && . "$f"; done
dbus-update-activation-environment --systemd DISPLAY XAUTHORITY
xset s off -dpms
exec startlxqt
