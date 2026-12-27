system "ubuntu-26-04" {
  name    = "Ubuntu 26.04"
  about   = "Ubuntu LTS with its own GNOME desktop."
  family  = "apt"
  updates = "Daily from Ubuntu"

  source {
    kind = "bundled"
  }

  desktop "gnome" {
    name     = "Ubuntu GNOME"
    packages = ["ubuntu-desktop"]
  }
}
