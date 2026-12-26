system "alpine" {
  name    = "Alpine Linux"
  about   = "Tiny system for terminals."
  family  = "apk"
  updates = "Daily from Alpine"

  source {
    kind = "bundled"
  }

  desktop "none" {
    name = "Text only"
  }
}
