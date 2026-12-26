system "debian-13" {
  name    = "Debian 13"
  about   = "Stable base for work and PAW machines."
  family  = "apt"
  updates = "Daily from Debian, with security fixes"

  source {
    kind = "bundled"
  }

  desktop "lxqt" {
    name     = "LXQt"
    packages = ["lxqt-core", "pcmanfm-qt", "qt6-svg-plugins"]
  }

  desktop "plasma" {
    name     = "KDE Plasma"
    version  = "6.3"
    download = 1580
    packages = ["task-kde-desktop"]
  }

  desktop "gnome" {
    name     = "GNOME"
    version  = "48"
    download = 966
    packages = ["task-gnome-desktop"]
  }

  desktop "cosmic" {
    name     = "COSMIC"
    version  = "1.12"
    status   = "experimental"
    packages = ["cosmic-session", "libdisplay-info1"]

    repo {
      url   = "http://apt.pop-os.org/release"
      suite = "noble"
      key   = "63C46DF0140D738961429F4E204DD8AEC33A7AFF"
    }
  }
}
