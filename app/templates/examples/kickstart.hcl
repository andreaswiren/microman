# Unattended install from a standard ISO with an answer file. The file is
# given to the installer on a second virtual DVD.

vm "fedora-server" {
  name     = "Fedora server"
  system   = system.iso
  desktop  = "installer"
  network  = network.limited
  firmware = "uefi"
  dvd      = "D:/iso/Fedora-Server-dvd-x86_64-45.iso"
  boot     = ["disk", "dvd"]

  cpus   = 2
  memory = "4 GB"
  disk   = "64 GB"

  answer_file "kickstart" {
    text = <<-KS
      lang en_US.UTF-8
      keyboard --xlayouts=se,us
      timezone Europe/Stockholm
      network --bootproto=dhcp
      rootpw --lock
      user --name=admin --groups=wheel
      clearpart --all --initlabel
      autopart
      %packages
      @^server-product-environment
      %end
      reboot
    KS
  }
}
