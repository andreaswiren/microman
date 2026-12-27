# What an app entry does: add its package source, install its packages, then
# run the setup commands inside the VM. Options are the parameters you can set.

app "chrome" {
  name     = "Google Chrome"
  icon     = "googlechrome"
  source   = "Google's apt repository"
  packages = ["google-chrome-stable"]
}

app "vscode" {
  name     = "VS Code"
  icon     = "visualstudiocode"
  source   = "Microsoft's apt repository"
  packages = ["code"]

  option "extensions" {
    label   = "Extensions to install"
    default = []
  }

  setup {
    as  = "user"
    run = [for e in option.extensions : ["code", "--install-extension", e]]
  }
}

app "claude-code" {
  name     = "Claude Code"
  icon     = "claude"
  source   = "Anthropic's apt repository"
  packages = ["claude-code"]
}

app "claude-desktop" {
  name     = "Claude Desktop"
  icon     = "claude"
  source   = "Anthropic's apt repository"
  packages = ["claude-desktop"]
}

app "chatgpt" {
  name     = "ChatGPT"
  icon     = "openai"
  source   = "OpenAI's apt repository"
  packages = ["chatgpt"]
}

app "codex" {
  name     = "Codex CLI"
  icon     = "openai"
  source   = "GitHub release, openai/codex"
  packages = ["codex"]
}

app "antigravity" {
  name     = "Google Antigravity"
  icon     = "rocket"
  source   = "Google's apt repository"
  packages = ["antigravity-app"]
}

app "forticlient" {
  name     = "FortiClient"
  icon     = "fortinet"
  source   = "Fortinet's apt repository"
  packages = ["forticlient"]

  option "server" {
    label   = "VPN server"
    default = ""
  }

  option "port" {
    label   = "VPN port"
    default = "443"
  }

  # Shows the idea. The exact FortiClient command still has to be tested.
  setup {
    run = option.server == "" ? [] : [["forticlient", "vpn", "edit", "work", "--server", "${option.server}:${option.port}"]]
  }
}

app "remmina" {
  name     = "Remmina"
  icon     = "screen-share"
  source   = "Debian"
  packages = ["remmina", "remmina-plugin-rdp", "remmina-plugin-vnc"]
}

app "solidcraft" {
  name     = "SolidCraft"
  icon     = "box"
  source   = "GitHub release, tangency-labs/solidcraft"
  packages = ["solidcraft"]
}

app "blender" {
  name     = "Blender"
  icon     = "shapes"
  source   = "Debian"
  packages = ["blender"]
}

app "sculta" {
  name     = "Sculta"
  icon     = "box"
  source   = "GitHub release, wrong-nebula/sculta"
  packages = ["sculta"]
}

app "bambu-studio" {
  name     = "Bambu Studio"
  icon     = "layers"
  source   = "GitHub release, bambulab/BambuStudio"
  packages = []
}

app "godot" {
  name     = "Godot"
  icon     = "gamepad-2"
  source   = "GitHub release, godotengine/godot"
  packages = []
}

app "unity" {
  name     = "Unity Hub"
  icon     = "boxes"
  source   = "Unity's apt repository"
  packages = ["unityhub"]
}

app "windows-proton" {
  name     = "Windows apps and games (Proton)"
  icon     = "app-window"
  source   = "GitHub releases of umu-launcher and GE-Proton"
  packages = []
}

app "windows-apps" {
  name     = "Windows apps (Wine)"
  icon     = "app-window"
  source   = "Debian (Wine)"
  packages = ["wine", "wine64", "libnotify-bin"]
}

app "android-apps" {
  name     = "Android apps (Waydroid)"
  icon     = "smartphone"
  source   = "Debian backports, Android from waydro.id"
  packages = ["waydroid", "weston", "libnotify-bin"]
}

app "macos-tools" {
  name     = "macOS command-line tools (Darling)"
  icon     = "terminal"
  source   = "GitHub release, darlinghq/darling"
  packages = ["darling-core", "darling-system", "darling-cli-gui-common", "darling-cli-python2-common", "darling-cli"]
}

app "pdfcraft" {
  name     = "PDFCraft"
  icon     = "file-text"
  source   = "GitHub release, storytold/pdfcraft"
  packages = ["pdfcraft"]
}

app "artcraft" {
  name     = "ArtCraft launcher"
  icon     = "palette"
  source   = "GitHub release, storytold/craft-launcher"
  packages = ["artcraft-launcher"]
}

app "flectar" {
  name     = "Flectar Mail"
  icon     = "mail"
  source   = "GitHub release, flectar/mail"
  packages = ["flectar-mail"]
}

app "nodejs" {
  name     = "Node.js with npm"
  icon     = "nodedotjs"
  source   = "NodeSource's apt repository"
  packages = ["nodejs"]

  option "global" {
    label   = "npm packages to install globally"
    default = []
  }

  setup {
    run = [for p in option.global : ["npm", "install", "--global", p]]
  }
}

app "rust" {
  name     = "Rust with cargo"
  icon     = "rust"
  source   = "Debian, then rust-lang.org through rustup"
  packages = ["rustup", "build-essential"]

  option "toolchain" {
    label   = "Toolchain"
    default = "stable"
  }

  setup {
    as  = "user"
    run = [["rustup", "default", option.toolchain]]
  }
}

app "firefox" {
  name     = "Firefox ESR"
  icon     = "firefoxbrowser"
  source   = "Debian"
  packages = ["firefox-esr", "firefox-esr-l10n-sv-se"]
}

app "chromium" {
  name     = "Chromium"
  icon     = "globe"
  source   = "Debian"
  packages = ["chromium", "chromium-common", "chromium-sandbox"]
}

app "libreoffice" {
  name     = "LibreOffice"
  icon     = "libreoffice"
  source   = "Debian"
  packages = ["libreoffice-writer", "libreoffice-calc", "libreoffice-impress", "libreoffice-draw", "libreoffice-math", "libreoffice-qt6", "libreoffice-l10n-sv"]
}

app "gh" {
  name     = "GitHub CLI"
  icon     = "github"
  source   = "GitHub's apt repository"
  packages = ["gh"]
}

app "copilot-cli" {
  name     = "GitHub Copilot CLI"
  icon     = "githubcopilot"
  source   = "GitHub release, github/copilot-cli"
  packages = []
}

app "gitea-cli" {
  name     = "Gitea CLI"
  icon     = "gitea"
  source   = "Gitea release, gitea/cli"
  packages = ["gitea-cli"]
}

app "netbird" {
  name     = "NetBird"
  icon     = "waypoints"
  source   = "NetBird's apt repository"
  packages = ["netbird", "netbird-ui"]
}

app "forticlient-7-4" {
  name     = "FortiClient 7.4"
  icon     = "fortinet"
  source   = "The maker's apt repository, repo.fortinet.com"
  packages = ["forticlient"]
}

app "openfortivpn" {
  name     = "openfortivpn"
  icon     = "shield"
  source   = "Debian"
  packages = ["openfortivpn"]
}

app "openvpn" {
  name     = "OpenVPN"
  icon     = "openvpn"
  source   = "Debian"
  packages = ["openvpn"]
}

app "wireguard" {
  name     = "WireGuard"
  icon     = "wireguard"
  source   = "Debian"
  packages = ["wireguard-tools"]
}

app "filezilla" {
  name     = "FileZilla"
  icon     = "filezilla"
  source   = "Debian"
  packages = ["filezilla"]
}

app "keepassxc" {
  name     = "KeePassXC"
  icon     = "keepassxc"
  source   = "Debian"
  packages = ["keepassxc-full"]
}

app "1password" {
  name     = "1Password"
  icon     = "1password"
  source   = "The maker's apt repository, downloads.1password.com"
  packages = ["1password"]
}

app "powershell" {
  name     = "PowerShell"
  icon     = "powershell"
  source   = "The maker's apt repository, packages.microsoft.com"
  packages = ["powershell"]
}

app "ansible" {
  name     = "Ansible"
  icon     = "ansible"
  source   = "Debian"
  packages = ["ansible"]
}

app "wireshark" {
  name     = "Wireshark"
  icon     = "wireshark"
  source   = "Debian"
  packages = ["wireshark"]
}

app "nmap" {
  name     = "Nmap"
  icon     = "radar"
  source   = "Debian"
  packages = ["nmap"]
}

app "antigravity-cli" {
  name     = "Antigravity CLI"
  icon     = "square-terminal"
  source   = "The maker's release list, antigravity-cli-auto-updater-974169037036.us-central1.run.app"
  packages = ["antigravity-cli"]
}

app "thunderbird" {
  name     = "Thunderbird"
  icon     = "thunderbird"
  source   = "Debian"
  packages = ["thunderbird"]
}

app "picom" {
  name     = "Round corners"
  icon     = "layout-dashboard"
  source   = "Debian"
  packages = ["picom"]
}
