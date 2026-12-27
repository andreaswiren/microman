if [[ -z $WAYLAND_DISPLAY && $TTY == /dev/tty1 ]]; then
  exec compact-session >~/.session.log 2>&1
fi
