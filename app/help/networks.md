## Choose a network

Each network adapter of a VM is on one of these. Shut down the VM to change it under **Hardware**. A VM can have up to 8 adapters.

- **Limited:** internet only. The VM cannot reach this PC or your local network. Use this for PAW machines.
- **NAT:** internet and your local network, through this PC's address.
- **Bridged:** the VM is its own machine on your local network. Needs a network driver, installed once by an administrator.
- **Private:** VMs that can reach each other. You choose the addresses and whether they have internet.

The **Map** shows what each VM can and cannot reach.

## Addresses

Each adapter has a cable of its own, with an IPv4 and an IPv6 address. {app} chooses them, or you do: open **Hardware** and click **Addresses** next to the adapter.

- VMs use private addresses, and {app} makes their connections from this PC. So a VM needs no address from your router, for IPv4 or IPv6.
- Sites that have both are normally reached over IPv4. IPv6 is used for the rest, or when a program asks for it.
- If this PC has no IPv6 internet, neither do the VMs.
- What a program sends from the address of an adapter leaves through that adapter. Everything else uses the first one.

**Your own IPv6 network is blocked on Limited.** Devices at home often have public IPv6 addresses. {app} refuses all addresses that share their first 48 bits with this PC's, and all that Windows does not reach through its default gateway.

## Allow-lists

An allow-list limits a VM to the sites and addresses you choose. Everything else is blocked and logged. Open **Networks**, then **Allow-lists**, or right-click a VM and choose **Settings of the VM**.

| Entry | Allows |
|---|---|
| `github.com` | That site, all ports |
| `*.debian.org:443` | All sites below debian.org, on port 443 |
| `203.0.113.0/24:22` | An address range, on port 22 |
| `[2001:db8::/32]:443` | An IPv6 range, on port 443 |

- A list never opens more than the network allows. On **Limited**, local addresses stay blocked.
- You can allow a whole site, but not one page on it. The page address is encrypted.
- Add the update servers, or the VM cannot be updated.
- Allow-lists do not work for bridged VMs.

- A list covers all adapters of a VM. It does not work if one of them is bridged.
- A site that shares its address with an allowed site can also be reached.

## Make a network

Open **Networks**, choose the **Networks** tab, and click **New network**. Search the list by name, VLAN ID, address or VM. Click a column to sort by it.

A bridged network can have a VLAN ID. {app} checks whether the driver of the network card supports it. Wi-Fi cannot carry VLANs. The port on your switch must also allow the VLAN, which {app} cannot check.

Only **Limited** carries traffic in this version. Other networks can be prepared.

## See what VMs do on the network

**Networks**, **Activity** counts the traffic of each VM.

- **Statistics** shows which VM uses most, where the traffic goes, and what is blocked most.
- **Alerts** lists suspicious things: port and address scans, attempts to look around in your local network, unusual ports, large uploads and possible DNS tunnels. They are hints, not proof.
- **Log** lists DNS lookups and connections. Search it, or show only what was blocked.

Contents are never looked at. If a program in the VM uses encrypted DNS, you see its connection but not the name it looked up. VMs take no connections from outside, so nobody else can scan them.
