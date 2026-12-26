system "zorin-18" {
  name    = "Zorin OS 18"
  about   = "Ubuntu-based and familiar to Windows users."
  family  = "apt"
  updates = "Daily from Zorin and Ubuntu"

  source {
    kind     = "iso"
    url      = "https://ftp.lysator.liu.se/pub/zorinos/isos/18/Zorin-OS-18.2-Core-64-bit.iso"
    download = 4032
    verify   = "sha256:af074bb908490b31a9ccb0ae728b77a0928c8b53b35d0a527e772c94b01bbeac"
  }

  desktop "zorin" {
    name = "Zorin Desktop"
  }
}

system "reactos" {
  name    = "ReactOS 0.4.16"
  about   = "Runs some Windows programs. No sharing or app installs."
  family  = "none"
  updates = "None. Replace the VM with a newer release."

  source {
    kind     = "iso"
    url      = "https://github.com/reactos/reactos/releases/download/0.4.16-release/ReactOS-0.4.16-i386.zip"
    download = 189
    verify   = "sha256:e5851510cf5b79ef51a76b8155dd5ef7faca1155f44d0a1d41c35b77ece4ce2a"
  }

  desktop "reactos" {
    name   = "ReactOS"
    status = "experimental"
  }
}

system "iso" {
  name    = "Your own ISO"
  about   = "Starts any installer from a virtual DVD, like a normal PC."
  family  = "none"
  updates = "Handled by the system you install"

  source {
    kind = "dvd"
  }

  desktop "installer" {
    name = "Chosen in the installer"
  }
}
