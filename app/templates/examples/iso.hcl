# An ordinary install you click through yourself. The empty disk comes first
# in the boot order, so the DVD starts the first time and the installed system
# after that.

vm "test" {
  name     = "Test machine"
  system   = system.iso
  desktop  = "installer"
  network  = network.nat
  firmware = "bios"
  dvd      = "D:/iso/debian-13-amd64-netinst.iso"
  boot     = ["disk", "dvd"]

  cpus   = 2
  memory = "4 GB"
  disk   = "64 GB"
}
