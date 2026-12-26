# A PAW for each customer, all built the same way.

variable "customers" {
  default = ["contoso", "fabrikam"]
}

vm "paw" {
  for_each = var.customers
  name     = "PAW ${each.value}"
  system   = system.debian-13
  desktop  = "lxqt"
  network  = network.limited
  apps     = [app.forticlient, app.chrome, app.vscode]

  cpus      = 4
  memory    = 8192
  disk      = 64
  keyboard  = ["se", "us"]
  clipboard = "both"

  # The only places this VM may reach. Everything else is blocked and logged.
  firewall {
    allow = [
      "vpn.${each.value}.example:443",
      "deb.debian.org", "security.debian.org",
      "dl.google.com", "packages.microsoft.com", "repo.fortinet.com",
    ]
  }

  # Install parameters for one app in this VM.
  options "forticlient" {
    server = "vpn.${each.value}.example"
  }

  options "vscode" {
    extensions = ["anthropic.claude-code", "rust-lang.rust-analyzer"]
  }

  # Runs once, as root, after everything is installed.
  bootstrap {
    run = [["timedatectl", "set-timezone", "Europe/Stockholm"]]
  }
}
