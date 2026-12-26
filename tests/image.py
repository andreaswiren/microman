"""Tools, shell, tmux and start menu of a system image:
python tests/image.py DATA_ROOT IMAGE.qcow2 SHOTS_FOLDER"""
import sys, time
from vm import VM
root, image, shots = sys.argv[1:4]
bad = False


def check(what, ok, value=""):
    global bad
    bad |= not ok
    print("PASS" if ok else "FAIL", what, str(value)[-400:], flush=True)


with VM(root, base=image) as vm:
    missing = vm.sh("for c in dig wget curl ping tracepath mtr ip eza duf gping ncdu tea-cli gh tmux zsh git jq python3 pip3 code claude firefox-esr chromium google-chrome-stable libreoffice; do command -v $c >/dev/null || echo $c; done")
    check("all tools are there", not missing, missing)
    check("GitHub CLI is from GitHub", "cli.github.com" in vm.sh("apt-cache policy gh; sudo apt-get update >/dev/null 2>&1; apt-cache policy gh"))
    check("zsh is the shell", vm.sh("getent passwd lxqt").endswith("/bin/zsh"))
    out = vm.sh("cd /etc; TERM=xterm-256color script -qc \"zsh -ic 'alias ls; ls /etc | head -3'\" /dev/null | cat -v")
    check("ls is eza with icons", "eza --icons=always --group-directories-first" in out and "M-n" in out, out)
    check("the symbol font is found", "Symbols Nerd Font" in vm.sh("fc-list ':charset=f07b' family"))
    check("python with venv", vm.sh("python3 -m venv /tmp/v && /tmp/v/bin/pip --version").startswith("pip"))
    vm.sh("tmux new -d -s t -x 160 -y 40; sleep 4")
    check("tmux settings", vm.sh("tmux show -gv history-limit; tmux show -gv mouse; tmux show -gv base-index").split() == ["10000", "on", "1"])
    bar = vm.sh("tmux show -gv status-style; tmux show -gv status-right")
    check("tmux plugins: theme and CPU display", "bg=black" in bar and "tmux-cpu/scripts/cpu_percentage.sh" in bar, bar)
    vm.sh("tmux kill-server")
    for _ in range(20):
        if vm.sh("pgrep -x lxqt-panel"):
            break
        time.sleep(1.5)
    time.sleep(8)
    can = vm.sh("for m in CanPowerOff CanReboot; do busctl call org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager $m; done")
    check("shutdown and restart from the menu", can.count('"yes"') == 2, can)
    bad_units = vm.sh("systemctl --failed --no-legend --plain | grep -v home-lxqt-Shared")
    check("no failed services", not bad_units, bad_units)
    vm.shot = lambda name: vm.qmp("screendump", filename=f"{shots}/{name}.ppm")
    vm.shot("desktop")
    vm.click(18, 780); time.sleep(2.5); vm.shot("menu")
    vm.click(340, 550); time.sleep(1.5); vm.shot("settings")
    vm.keys("esc"); time.sleep(1)
    # With the environment of the desktop, as if started from the menu.
    run = lambda c: vm.sh(f"xargs -0 -a /proc/$(pgrep -x lxqt-panel)/environ sh -c 'exec env \"$@\" setsid -f {c}' sh >/tmp/run.log 2>&1")
    run("qterminal -e tmux"); time.sleep(5)
    for k in ("l", "s", "ret"):
        vm.keys(k)
    time.sleep(2); vm.shot("tmux")
    vm.sh("pkill qterminal; tmux kill-server")
    run("lxqt-config"); run("pcmanfm-qt --desktop-pref=bg"); time.sleep(5); vm.shot("background")
sys.exit(bad)
