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
  about   = "Always the newest programs, tuned for speed."
  family  = "pacman"
  updates = "Rolling, applied when you choose"

  source {
    kind = "bundled"
  }

  desktop "plasma" {
    name     = "KDE Plasma"
    packages = ["cachyos-kde-settings", "plasma-meta"]
  }

  desktop "cosmic" {
    name     = "COSMIC"
    packages = ["cosmic-session"]
  }
}

system "omarchy" {
  name    = "Omarchy"
  about   = "Arch with a ready-made keyboard-driven desktop."
  family  = "pacman"
  updates = "Through Omarchy's own updater"

  source {
    kind = "bundled"
  }

  desktop "hyprland" {
    name = "Hyprland"
  }
}
