# The Debian system

Debian 13 (trixie) with LXQt, made by `image/build-image.sh`. Every VM starts
from this image and keeps its own changes.

## In every VM

| | |
|---|---|
| Browsers | Firefox ESR, Chromium, Google Chrome |
| Office | LibreOffice, with English and Swedish |
| Development | VS Code, Claude Code, GitHub CLI, git, Python 3 with pip and venv |
| Network tools | dig, wget, curl, ping, tracepath, mtr, ip |
| Terminal tools | eza, duf, gping, ncdu, tea-cli, ripgrep, jq, tmux, zsh |

- **Python:** Debian blocks `pip install` outside a virtual environment. Use
  `python3 -m venv NAME`.
- **zsh** is the shell, with suggestions and coloured commands. `ls` is
  `eza --icons=always --group-directories-first`, set in `~/.zshrc`.
- **tmux** uses your profile. Its plugins are already installed. One line was
  added: without `@nord_tmux_show_status_content "0"` the Nord theme replaces
  your status bar, and CPU and memory disappear. Plugins are not updated
  automatically. Press Ctrl+B, then U, to update them.
- **Start menu:** search, favourites, categories, and one Settings list with
  wallpaper, look, screen, keyboard and sound. It is defined in
  `/etc/xdg/menus/compact-applications.menu`.
- **From the next image build** (tested in a running VM, not in version 1.1.0):
  the Windows key opens the start menu, and LXQt's own monitor tool no longer
  jumps to the largest screen size when the window changes.

## Optional apps

Chosen per VM. "Signed" means that the VM checks a signature against a
fingerprint stored in Microman before it installs anything.

| App | From | Check | Opened in a VM |
|---|---|---|---|
| Claude Desktop | Anthropic's package source | Signed | Yes |
| ChatGPT | OpenAI's package source | Signed | Yes |
| Codex CLI | GitHub | Checksum only | Yes |
| Antigravity | Google's package source | Signed | Yes |
| Antigravity CLI (`agy`) | Google | Checksum only | Yes |
| FortiClient 8.0 | Fortinet's package source | Signed | Yes |
| Remmina, KeePassXC | Debian | Signed | Yes |
| SolidCraft | GitHub | Checksum only | Yes |
| PDFCraft, ArtCraft launcher | GitHub | Signed | Yes |
| Flectar Mail (beta) | GitHub | Checksum only | Yes |
| Node.js 26 with npm | NodeSource | Signed | Yes |
| Rust with cargo | Debian, then rust-lang.org | Debian part signed | Yes |
| 1Password, PowerShell | The vendor's package source | Signed | Yes |

The list also has FortiClient 7.4, openfortivpn, OpenVPN, WireGuard, FileZilla,
Ansible, Wireshark, Nmap and Thunderbird. They were not opened in this round.

**Checksum only** protects against a damaged download. It does not protect if
the project's GitHub account or server is taken over, because the checksum comes
from the same place. For a sensitive PAW, leave those four apps out.

No account was signed in to in any app, and no VPN connection was made.

**Passwords saved by apps:** the VM has no password store (keyring). Some apps
may ask you to sign in again or keep sign-ins without extra encryption.

## Updates

- Debian and all package sources: 6 minutes after start, then every 6 hours.
- Apps from GitHub, and Antigravity CLI: 9 minutes after start, then every 6 hours.
- Everything at once: **Update** in the manager, or `sudo compact-update` in the VM.
- A package source may only supply its own app. If a package adds a source of
  its own, that source is removed.
- Node.js stays on version 26, and Rust and npm packages update when you run
  `rustup update` and `npm update`.

## Building it

With Docker Desktop, everything at once:

    ./build.ps1

Without Docker, in a throwaway VM that needs a data folder with an earlier image:

    python image/build-in-vm.py DATA_ROOT build/base.qcow2
    python launcher/build-in-vm.py DATA_ROOT build

The second way took 5 minutes here and can be kept off this PC's faulty
processor cores. The Docker way has not been run since it was changed.

## Tests

| Test | What it checks |
|---|---|
| `tests/image.py` | Tools, shell, tmux, start menu, shutdown rights, services |
| `tests/apps.py` | Installs apps, opens them, checks for updates, removes them |
| `tests/isolation-guest.sh` | Tries to reach the local network from inside, with the VM's own firewall off |
| `launcher` tests | Network rules, files and the life of a VM |
