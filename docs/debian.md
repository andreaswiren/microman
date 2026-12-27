# The Debian system

Debian 13 (trixie) with LXQt, KDE Plasma or COSMIC, made on your PC by `image/build.py` and the
scripts in `image/debian`, from Debian's own packages. Every VM starts from this image and keeps its own changes.

## Two desktops

| | LXQt | KDE Plasma 6.3 |
|---|---|---|
| Packages | `image/debian/packages.txt` | The same, with `plasma.txt` in place of the LXQt part |
| To download | About 840 MB | About 1 GB |
| Files and terminal | PCManFM-Qt, QTerminal | Dolphin, Konsole |
| Session | X11, Openbox | X11, KWin |

Plasma's settings for a VM are in `image/debian/plasma`: dark, no screen lock, no wallet, no
file indexing, and the desktop follows the size of its window. What this page says about the look
and the start menu is about LXQt.

COSMIC (`cosmic.txt`, Wayland) comes from System76, because Debian does not package it. Debian's
apt refuses the SHA-1 signature on System76's key, so `compact-control install-cosmic` checks the
signed package list against a pinned key and each package against that list. It installs only the
packages it knows by name. One small library comes from Ubuntu, with a pinned checksum.

## The other systems

| | Made by | From |
|---|---|---|
| Ubuntu 26.04, GNOME | `image/debian/build.sh`, `ubuntu.txt`, `image/ubuntu` | archive.ubuntu.com |
| CachyOS, KDE Plasma or COSMIC | `image/arch/build.sh`, `cachyos.txt` | CachyOS and Arch |
| Omarchy, Hyprland | `image/arch/build.sh`, `omarchy.txt` | pkgs.omarchy.org and its copy of Arch |

Omarchy's own setup runs as its installer runs it. Its boot loader and snapshots are left out: the
VM starts with GRUB from LVM, and Microman keeps the snapshots.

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
  Its folders are on the left. To swap the sides, right-click the start button
  and open its settings.
- **Look:** LXQt's dark theme in Microman's colours, with round corners. The
  theme `microman` is made by `/usr/local/sbin/compact-look`, for the panel, the
  menus and the window frames. picom draws the round corners and shadows of
  windows, with `/etc/xdg/compact/picom.conf`, when the VM has graphics
  acceleration. Choose another theme under **Settings** at any time.
- The Windows key opens the start menu, and LXQt's own monitor tool no longer
  jumps to the largest screen size when the window changes.

## Optional apps

Chosen per VM. "Signed" means that the VM checks a signature against a
fingerprint stored in Microman before it installs anything.

| App | From | Check | Opened in a VM |
|---|---|---|---|
| Claude Desktop | Anthropic's package source | Signed | Yes |
| ChatGPT | OpenAI's package source | Signed | Yes |
| Codex CLI | GitHub | Checksum only | Yes |
| GitHub Copilot CLI | GitHub | Checksum only | Not signed in |
| Gitea CLI (`gt`) | gitea.com | Checksum only | Yes |
| NetBird | NetBird's package source | Signed | Yes |
| Antigravity | Google's package source | Signed | Yes |
| Antigravity CLI (`agy`) | Google | Checksum only | Yes |
| FortiClient 8.0 | Fortinet's package source | Signed | Yes |
| Remmina, KeePassXC | Debian | Signed | Yes |
| SolidCraft | GitHub | Checksum only | Yes |
| PDFCraft, ArtCraft launcher | GitHub | Signed | Yes |
| Flectar Mail (beta) | GitHub | Checksum only | Yes |
| Node.js 26 with npm | NodeSource | Signed | Yes |
| Rust with cargo | Debian, then rust-lang.org | Debian part signed | Yes |
| Round corners (picom) | Debian | Signed | Yes |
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
- Everything at once: **Update** on the VM's page, or `sudo compact-update` in the VM.
- A package source may only supply its own app. If a package adds a source of
  its own, that source is removed.
- Node.js stays on version 26, and Rust and npm packages update when you run
  `rustup update` and `npm update`.

## Building it

Microman makes it by itself the first time you choose Debian 13. It starts a small Alpine
VM, which installs Debian on a new disk.

## Tests

| Test | What it checks |
|---|---|
| `tests/image.py` | Tools, shell, tmux, start menu, shutdown rights, services |
| `tests/apps.py` | Installs apps, opens them, checks for updates, removes them |
| `tests/isolation-guest.sh` | Tries to reach the local network from inside, with the VM's own firewall off |
| `tests/vm_*.py`, `tests/window.py` | Network rules, files and the life of a VM |
