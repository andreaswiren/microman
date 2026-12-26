network "limited" {
  name      = "Limited"
  mode      = "limited"
  about     = "Internet only. This PC and your local network are unreachable, over IPv4 and IPv6."
  ipv4      = "10.77.77.0/24"
  ipv6      = "fd77:77:77::/64"
  dns_proxy = true
  log       = true
}

network "nat" {
  name      = "NAT"
  mode      = "nat"
  about     = "Internet and your local network, through this PC's address."
  ipv4      = "10.77.78.0/24"
  ipv6      = "fd77:77:78::/64"
  dns_proxy = true
  log       = true
}

network "bridged" {
  name  = "Bridged"
  mode  = "bridged"
  about = "The VM is its own machine on your local network, with an address from your router."
}

network "lab" {
  name      = "Lab"
  mode      = "private"
  about     = "VMs on this network reach each other. Internet access is off."
  ipv4      = "10.20.0.0/24"
  ipv6      = "fd20::/64"
  dns_proxy = true
  log       = true
  internet  = false

  dhcp {
    range4 = "10.20.0.100-10.20.0.199"
    range6 = "fd20::100-fd20::1ff"
    lease  = "12h"
    domain = "lab.internal"

    reserve "files" {
      ipv4 = "10.20.0.10"
      ipv6 = "fd20::10"
    }
  }
}
