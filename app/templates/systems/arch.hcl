system "arch" {
  name    = "Arch Linux"
  about   = "Rolling release. Always the newest versions."
  family  = "pacman"
  updates = "Rolling, applied when you choose"

  source {
    kind     = "image"
    url      = "https://geo.mirror.pkgbuild.com/images/latest/Arch-Linux-x86_64-basic.qcow2"
    download = 484
    verify   = "signature"
  }

  desktop "plasma" {
    name     = "KDE Plasma"
    packages = ["plasma-meta", "konsole", "dolphin"]
  }

  desktop "gnome" {
    name     = "GNOME"
    packages = ["gnome"]
  }

  desktop "cosmic" {
    name     = "COSMIC"
    packages = ["cosmic"]
  }
}

system "cachyos" {
  name    = "CachyOS"
  about   = "Arch with speed-tuned packages and its own kernel."
  family  = "pacman"
  updates = "Rolling, applied when you choose"

  source {
    kind     = "iso"
    url      = "https://mirror.cachyos.org/ISO/desktop/261123/cachyos-desktop-linux-261123.iso"
    download = 3081
    verify   = "signature"
  }

  desktop "plasma" {
    name     = "KDE Plasma"
    packages = ["cachyos-kde-settings", "plasma-meta"]
  }
}

system "omarchy" {
  name    = "Omarchy 4.6"
  about   = "Arch with a ready-made keyboard-driven desktop."
  family  = "pacman"
  updates = "Through Omarchy's own updater"

  source {
    kind     = "iso"
    url      = "https://iso.omarchy.org/omarchy-4.6.2-x86.iso"
    download = 6129
    verify   = "to be confirmed"
  }

  desktop "hyprland" {
    name = "Omarchy"
  }
}
