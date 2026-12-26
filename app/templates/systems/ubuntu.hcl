system "ubuntu-26-10" {
  name    = "Ubuntu 26.10"
  about   = "Latest Ubuntu with its own GNOME desktop."
  family  = "apt"
  updates = "Daily from Ubuntu"

  source {
    kind     = "image"
    url      = "https://cloud-images.ubuntu.com/stonking/current/stonking-server-cloudimg-amd64.img"
    download = 820
    verify   = "signed checksum file"
  }

  desktop "gnome" {
    name     = "Ubuntu GNOME"
    packages = ["ubuntu-desktop"]
  }
}
