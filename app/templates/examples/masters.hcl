# Prepare one VM, make it a master, then clone it for each customer.
# A clone stores only what it changes, so it is small and ready at once.

variable "customers" {
  default = ["fabrikam", "northwind"]
}

vm "paw" {
  for_each = var.customers
  name     = "PAW ${each.value}"
  clone_of = "PAW master" # System, desktop and apps come from the master.
  network  = network.limited

  # Extra apps for these clones only.
  apps = [app.vscode]

  # Another place than the usual VM folder. Remove the # to use it.
  # folder = "D:/PAW VMs"
}
