system "fedora-45" {
  name    = "Fedora 45"
  about   = "New desktop versions soon after release."
  family  = "dnf"
  updates = "Daily from Fedora"

  source {
    kind   = "image"
    url    = "https://dl.fedoraproject.org/pub/fedora/linux/releases/45/Cloud/x86_64/images/Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2"
    verify = "signed checksum file"
  }

  desktop "gnome" {
    name     = "GNOME"
    version  = "51"
    packages = ["@gnome-desktop"]
  }

  desktop "plasma" {
    name     = "KDE Plasma"
    version  = "6.8"
    packages = ["@kde-desktop"]
  }

  desktop "cosmic" {
    name     = "COSMIC"
    version  = "1.12"
    packages = ["@cosmic-desktop"]
  }
}
