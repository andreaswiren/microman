//! The network policy, in one place. A VM on a Limited network may only talk
//! to addresses that are
//!   - public, IPv4 or IPv6,
//!   - reached through this PC's default route (the gateway), and
//!   - for IPv6, not in the network that this PC's own addresses are from.
//! Everything else is refused here, outside the VM, so nothing that runs in
//! the VM, root included, can change it.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Result, bail};
use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetBestRoute2, GetUnicastIpAddressTable, MIB_IPFORWARD_ROW2};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_INET};

/// Never reachable, whatever the routing table says.
const BLOCKED: [([u8; 4], u8); 15] = [
    ([0, 0, 0, 0], 8),       // this network
    ([10, 0, 0, 0], 8),      // RFC1918
    ([100, 64, 0, 0], 10),   // carrier NAT, Tailscale, NetBird
    ([127, 0, 0, 0], 8),     // this PC
    ([169, 254, 0, 0], 16),  // link-local, cloud metadata
    ([172, 16, 0, 0], 12),   // RFC1918 (also WSL and Docker)
    ([192, 0, 0, 0], 24),    // protocol assignments
    ([192, 0, 2, 0], 24),    // documentation
    ([192, 88, 99, 0], 24),  // 6to4 relays
    ([192, 168, 0, 0], 16),  // RFC1918
    ([198, 18, 0, 0], 15),   // benchmarking
    ([198, 51, 100, 0], 24), // documentation
    ([203, 0, 113, 0], 24),  // documentation
    ([224, 0, 0, 0], 4),     // multicast
    ([240, 0, 0, 0], 4),     // reserved, broadcast
];

/// Only 2000::/3 is the public internet, and these parts of it are not:
const BLOCKED6: [(Ipv6Addr, u8); 4] = [
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23),      // protocol assignments, Teredo
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32),  // documentation
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),      // 6to4, which hides IPv4 addresses
    (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),      // documentation
];

/// What Windows would do with a packet.
#[derive(Clone, Copy, Debug)]
pub struct Route {
    /// Length of the matching route's prefix.
    pub prefix: u8,
    /// The interface it leaves through.
    pub interface: u32,
    pub loopback: bool,
    /// In the same /48 as an address of this PC. Home and company networks get
    /// up to that much, and their routers pass traffic between its parts.
    pub near: bool,
}

pub type Lookup = fn(IpAddr) -> Result<Route>;

pub fn is_local(ip: IpAddr) -> bool {
    let four = |ip: Ipv4Addr| BLOCKED.iter().any(|(net, len)| (u32::from(ip) ^ u32::from_be_bytes(*net)) >> (32 - len) == 0);
    let six = |ip: Ipv6Addr| !is_global(ip) || BLOCKED6.iter().any(|(net, len)| same(ip, *net, *len));
    match ip {
        IpAddr::V4(ip) => four(ip),
        IpAddr::V6(ip) => six(ip),
    }
}

fn is_global(ip: Ipv6Addr) -> bool {
    ip.octets()[0] >> 5 == 1
}

fn same(a: Ipv6Addr, b: Ipv6Addr, len: u8) -> bool {
    (u128::from(a) ^ u128::from(b)) >> (128 - len) == 0
}

/// The interface the connection must use, or why it is refused.
pub fn check(ip: IpAddr, lookup: Lookup) -> Result<u32> {
    if is_local(ip) {
        bail!("Local network");
    }
    let Ok(route) = lookup(ip) else { bail!("No route") };
    // Some networks use public addresses inside, and VPNs add routes to
    // company networks. Both show up as routes more specific than the default.
    // /1 is allowed because full-tunnel VPNs split the default route in two.
    // For IPv6 they add 2000::/3 or its halves.
    let widest = if ip.is_ipv6() { 4 } else { 1 };
    if route.loopback || route.prefix > widest {
        bail!("Not reached through the default gateway");
    }
    if route.near {
        bail!("Your own IPv6 network");
    }
    Ok(route.interface)
}

/// This PC's own public IPv6 addresses.
fn own() -> Result<Vec<Ipv6Addr>> {
    let mut table = std::ptr::null_mut();
    // SAFETY: Windows makes the table, with NumEntries rows after each other;
    // they are IPv6 because only those were asked for.
    unsafe {
        let failed = GetUnicastIpAddressTable(AF_INET6, &mut table);
        if failed != 0 {
            bail!("this PC's addresses cannot be read ({failed})");
        }
        let rows = std::slice::from_raw_parts((&raw const (*table).Table).cast::<windows_sys::Win32::NetworkManagement::IpHelper::MIB_UNICASTIPADDRESS_ROW>(), (*table).NumEntries as usize);
        let all = rows.iter().map(|r| Ipv6Addr::from(r.Address.Ipv6.sin6_addr.u.Byte)).filter(|ip| is_global(*ip)).collect();
        FreeMibTable(table.cast());
        Ok(all)
    }
}

pub fn windows_route(ip: IpAddr) -> Result<Route> {
    let mut to = SOCKADDR_INET::default();
    let (mut row, mut source) = (MIB_IPFORWARD_ROW2::default(), SOCKADDR_INET::default());
    // SAFETY: the address is one form of the union; the outputs outlive the call.
    let failed = unsafe {
        match ip {
            IpAddr::V4(ip) => {
                to.Ipv4.sin_family = AF_INET;
                to.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip.octets());
            }
            IpAddr::V6(ip) => {
                to.Ipv6.sin6_family = AF_INET6;
                to.Ipv6.sin6_addr.u.Byte = ip.octets();
            }
        }
        GetBestRoute2(std::ptr::null(), 0, std::ptr::null(), &to, 0, &mut row, &mut source)
    };
    if failed != 0 {
        bail!("no route ({failed})");
    }
    let near = match ip {
        IpAddr::V4(_) => false,
        IpAddr::V6(ip) => own()?.iter().any(|own| same(ip, *own, 48)),
    };
    Ok(Route { near, prefix: row.DestinationPrefix.PrefixLength, interface: row.InterfaceIndex, loopback: row.Loopback })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gateway(_: IpAddr) -> Result<Route> {
        Ok(Route { prefix: 0, interface: 7, loopback: false, near: false })
    }

    #[test]
    fn local_ranges_are_refused_whatever_the_route() {
        for ip in [
            "0.0.0.0", "10.0.0.1", "10.77.77.1", "10.255.255.255", "100.64.0.1", "100.127.255.255", "127.0.0.1", "169.254.169.254",
            "172.16.0.1", "172.31.255.255", "192.168.0.1", "192.168.255.255", "192.0.0.1", "198.18.0.1", "224.0.0.251", "239.1.1.1",
            "240.0.0.1", "255.255.255.255",
            "::", "::1", "fe80::1", "fc00::1", "fd77:77:77::1", "fdff::1", "ff02::1", "ff02::fb", "::ffff:192.168.1.1", "::ffff:1.1.1.1",
            "64:ff9b::a00:1", "2001::1", "2001:db8::1", "2002:c0a8:101::1", "3fff::1", "4000::1", "1fff::1", "fec0::1",
        ] {
            assert!(check(ip.parse().unwrap(), gateway).is_err(), "{ip}");
        }
    }

    #[test]
    fn public_addresses_go_through_the_gateway_only() {
        for ip in ["1.1.1.1", "9.9.9.9", "172.15.0.1", "172.32.0.1", "192.167.1.1", "100.63.0.1", "100.128.0.1", "223.255.255.255", "2606:4700:4700::1111", "2a00:1450::1", "2001:4860:4860::8888", "3ffe::1"] {
            assert_eq!(check(ip.parse().unwrap(), gateway).unwrap(), 7, "{ip}");
        }
        let ip = "8.8.8.8".parse().unwrap();
        assert!(check(ip, |_| Ok(Route { prefix: 24, interface: 7, loopback: false, near: false })).is_err(), "on the local network, or a VPN");
        assert!(check(ip, |_| Ok(Route { prefix: 0, interface: 1, loopback: true, near: false })).is_err());
        assert!(check(ip, |_| bail!("none")).is_err());
        assert!(check(ip, |_| Ok(Route { prefix: 1, interface: 3, loopback: false, near: false })).is_ok(), "a full-tunnel VPN");
        let six = "2a00:1450::1".parse().unwrap();
        assert!(check(six, |_| Ok(Route { prefix: 3, interface: 3, loopback: false, near: false })).is_ok(), "a full-tunnel VPN");
        assert!(check(six, |_| Ok(Route { prefix: 64, interface: 7, loopback: false, near: false })).is_err(), "on the local network");
        assert!(check(six, |_| Ok(Route { prefix: 0, interface: 7, loopback: false, near: true })).is_err(), "behind the same router");
    }

    #[test]
    fn windows_knows_its_own_address() {
        assert!(windows_route(Ipv4Addr::LOCALHOST.into()).unwrap().loopback);
        assert!(windows_route(Ipv6Addr::LOCALHOST.into()).is_ok_and(|r| r.loopback));
        // Neither its own addresses nor other parts of its network are let through.
        for ip in own().unwrap() {
            let sibling = Ipv6Addr::from(u128::from(ip) ^ 0xff << 64);
            for ip in [ip, sibling] {
                assert!(check(ip.into(), windows_route).is_err());
            }
        }
    }
}
