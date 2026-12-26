if [[ -z $DISPLAY && $TTY == /dev/tty1 ]]; then
  exec startx >~/.xsession.log 2>&1
fi
