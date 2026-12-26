//! Gives a VM its addresses over the cable, as a router does: DHCP for IPv4,
//! router advertisements and DHCPv6 for IPv6. For systems that were installed
//! from an ISO file, which Microman cannot set up from the inside.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::wire::{self, ICMP6, Packet, UDP};
use crate::template::Home;

/// Our address on the cable. Routers have to announce themselves with such a one.
pub const LINK: Ipv6Addr = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
const ALL_NODES: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);
const LEASE: u32 = 24 * 60 * 60;

/// Type and value of each option of a DHCP message.
fn options4(mut b: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = vec![];
    while let [kind, rest @ ..] = b {
        match (*kind, rest) {
            (0, _) => b = rest,
            (255, _) => break,
            (kind, [len, rest @ ..]) if rest.len() >= usize::from(*len) => {
                let (value, more) = rest.split_at(usize::from(*len));
                out.push((kind, value));
                b = more;
            }
            _ => break,
        }
    }
    out
}

/// The answer to a DHCP message from the VM.
pub fn four(message: &[u8], home: &Home, search: &str) -> Option<Vec<u8>> {
    if message.len() < 240 || message[0] != 1 || message[236..240] != [99, 130, 83, 99] {
        return None;
    }
    let asked = options4(&message[240..]);
    let find = |kind| asked.iter().find(|o| o.0 == kind).map(|o| o.1);
    let us = home.gateway.octets();
    if find(54).is_some_and(|server| server != us) {
        return None; // meant for another server
    }
    let wants = find(50).or_else(|| Some(&message[12..16])).filter(|ip| **ip != [0; 4]);
    let answer = match find(53)? {
        [1] => 2,
        [3] if wants.is_some_and(|ip| ip != home.ip.octets()) => 6,
        [3] | [8] => 5,
        _ => return None,
    };
    let mut m = vec![2, 1, 6, 0];
    m.extend(&message[4..8]);
    m.extend([0, 0, 0x80, 0]); // sent to everybody, as the VM has no address yet
    m.extend(&message[12..16]);
    m.extend(if answer == 6 || find(53) == Some(&[8]) { [0; 4] } else { home.ip.octets() });
    m.extend(us);
    m.extend([0; 4]);
    m.extend(&message[28..44]);
    m.resize(236, 0);
    m.extend([99, 130, 83, 99, 53, 1, answer, 54, 4]);
    m.extend(us);
    if answer != 6 {
        let mask = u32::MAX << (32 - u32::from(home.prefix));
        for (kind, value) in [(1, mask.to_be_bytes()), (3, us), (6, us), (51, LEASE.to_be_bytes())] {
            m.extend([kind, 4]);
            m.extend(value);
        }
        if !search.is_empty() && search.len() < 200 {
            m.extend([15, search.len() as u8]);
            m.extend(search.as_bytes());
        }
    }
    m.push(255);
    m.resize(m.len().max(300), 0);
    Some(m)
}

/// Says that we are the router, and that addresses come from DHCPv6.
pub fn advertisement(home: &Home, mac: [u8; 6]) -> Vec<u8> {
    let mut m = vec![134, 0, 0, 0, 64, 0xc0]; // managed addresses and other settings
    m.extend(9000u16.to_be_bytes());
    m.extend([0; 8]);
    m.extend([1, 1]);
    m.extend(mac);
    // On this cable, but not to be used for making up an address.
    m.extend([3, 4, home.prefix6, 0x80]);
    m.extend([0xff; 8]);
    m.extend([0; 4]);
    m.extend((u128::from(home.ip6) & (u128::MAX << (128 - u32::from(home.prefix6)))).to_be_bytes());
    m.extend([25, 3, 0, 0, 0, 0, 0x23, 0x28]);
    m.extend(home.gateway6.octets());
    let mut p = wire::ip(ICMP6, LINK.into(), ALL_NODES.into(), 0, &wire::icmp(m, LINK.into(), ALL_NODES.into())).remove(0);
    p[7] = 255;
    p
}

fn option6(out: &mut Vec<u8>, kind: u16, value: &[u8]) {
    out.extend(kind.to_be_bytes());
    out.extend((value.len() as u16).to_be_bytes());
    out.extend(value);
}

/// The answer to a DHCPv6 message from the VM.
pub fn six(message: &[u8], home: &Home, mac: [u8; 6], search: &str) -> Option<Vec<u8>> {
    let [kind, rest @ ..] = message else { return None };
    let (number, mut b) = rest.split_at_checked(3)?;
    let mut asked: Vec<(u16, &[u8])> = vec![];
    while b.len() >= 4 {
        let (kind, len) = (u16::from_be_bytes([b[0], b[1]]), usize::from(u16::from_be_bytes([b[2], b[3]])));
        asked.push((kind, b.get(4..4 + len)?));
        b = &b[4 + len..];
    }
    let find = |kind| asked.iter().find(|o| o.0 == kind).map(|o| o.1);
    let me = [&[0u8, 3, 0, 1][..], &mac].concat();
    if find(2).is_some_and(|server| server != me) {
        return None;
    }
    // Solicit, then request, confirm, renew, rebind, release, decline, information.
    let answer = match kind {
        1 => 2,
        3 | 4 | 5 | 6 | 8 | 9 | 11 => 7,
        _ => return None,
    };
    let mut m = vec![answer];
    m.extend(number);
    if let Some(client) = find(1) {
        option6(&mut m, 1, client);
    }
    option6(&mut m, 2, &me);
    if let Some(ia) = find(3).filter(|ia| ia.len() >= 12 && matches!(kind, 1 | 3 | 5 | 6)) {
        let mut address = home.ip6.octets().to_vec();
        address.extend(LEASE.to_be_bytes());
        address.extend(LEASE.to_be_bytes());
        let mut given = ia[..4].to_vec();
        given.extend((LEASE / 2).to_be_bytes());
        given.extend((LEASE / 5 * 4).to_be_bytes());
        option6(&mut given, 5, &address);
        option6(&mut m, 3, &given);
    }
    if matches!(kind, 4 | 8 | 9) {
        option6(&mut m, 13, &[0, 0]);
    }
    option6(&mut m, 23, &home.gateway6.octets());
    let labels: Vec<_> = search.split('.').collect();
    if !search.is_empty() && labels.iter().all(|l| (1..64).contains(&l.len())) {
        let mut name = vec![];
        for l in labels {
            name.push(l.len() as u8);
            name.extend(l.as_bytes());
        }
        name.push(0);
        option6(&mut m, 24, &name);
    }
    Some(m)
}

/// Packets that answer this one. None: it is something else.
pub fn answer(p: &Packet, home: &Home, mac: [u8; 6], search: &str) -> Option<Vec<Vec<u8>>> {
    if p.is_v6() && p.is_icmp() {
        return (p.ttl() == 255 && p.body().first() == Some(&133)).then(|| vec![advertisement(home, mac)]);
    }
    if p.protocol() != UDP || p.is_part() || p.body().len() < 8 {
        return None;
    }
    let data = &p.body()[8..];
    match (p.ports()?, p.is_v6()) {
        ((68, 67), false) => {
            let from: IpAddr = home.gateway.into();
            let to: IpAddr = Ipv4Addr::BROADCAST.into();
            Some(four(data, home, search).map(|m| wire::ip(UDP, from, to, 0, &wire::udp((from, 67), (to, 68), &m))).unwrap_or_default())
        }
        ((546, 547), true) => {
            let from: IpAddr = LINK.into();
            Some(six(data, home, mac, search).map(|m| wire::ip(UDP, from, p.from(), 0, &wire::udp((from, 547), (p.from(), 546), &m))).unwrap_or_default())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{LINK, advertisement, four, options4, six};
    use crate::template::Home;

    const MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];

    fn ask(kind: u8, more: &[u8]) -> Vec<u8> {
        let mut m = vec![1, 1, 6, 0, 9, 8, 7, 6];
        m.resize(236, 0);
        m[28..34].copy_from_slice(&[0x52, 0x54, 0, 1, 2, 3]);
        m.extend([99, 130, 83, 99, 53, 1, kind]);
        m.extend(more);
        m.push(255);
        m
    }

    #[test]
    fn the_vm_gets_its_own_ipv4_address() {
        let home = Home::usual(1);
        let offer = four(&ask(1, &[]), &home, "corp.example.com").unwrap();
        assert_eq!((offer[0], &offer[4..8], &offer[16..20]), (2, &[9, 8, 7, 6][..], &home.ip.octets()[..]));
        assert_eq!(&offer[28..34], &[0x52, 0x54, 0, 1, 2, 3]);
        let options = options4(&offer[240..]);
        for wanted in [(53, &[2][..]), (1, &[255, 255, 255, 0]), (3, &home.gateway.octets()), (6, &home.gateway.octets()), (15, b"corp.example.com")] {
            assert!(options.contains(&wanted), "{wanted:?}");
        }
        let kind = |m: Option<Vec<u8>>| options4(&m.unwrap()[240..])[0].1[0];
        let [a, b, c, d] = home.ip.octets();
        assert_eq!(kind(four(&ask(3, &[50, 4, a, b, c, d]), &home, "")), 5);
        // From another network it was on before.
        assert_eq!(kind(four(&ask(3, &[50, 4, 192, 168, 1, 7]), &home, "")), 6);
        assert!(four(&ask(3, &[54, 4, 1, 2, 3, 4]), &home, "").is_none());
        for bad in [&[][..], &[1; 100], &ask(1, &[])[..240], &ask(9, &[])] {
            assert!(four(bad, &home, "").is_none());
        }
        // An option that claims to be longer than the message.
        assert!(four(&[ask(1, &[])[..243].to_vec(), vec![50, 200, 1]].concat(), &home, "").is_some());
    }

    #[test]
    fn and_its_own_ipv6_address() {
        let home = Home::usual(0);
        let mut m = vec![1, 1, 2, 3];
        m.extend([0, 1, 0, 3, 7, 7, 7, 0, 3, 0, 12, 0, 0, 0, 5]);
        m.extend([0; 8]);
        let r = six(&m, &home, MAC, "a.b").unwrap();
        assert_eq!(r[..4], [2, 1, 2, 3]);
        let has = |r: &[u8], part: &[u8]| r.windows(part.len()).any(|w| w == part);
        assert!(has(&r, &[0, 1, 0, 3, 7, 7, 7]) && has(&r, &home.ip6.octets()) && has(&r, &[1, b'a', 1, b'b', 0]));
        m[0] = 3;
        assert_eq!(six(&m, &home, MAC, "").unwrap()[0], 7);
        m.extend([0, 2, 0, 2, 9, 9]); // for another server
        assert!(six(&m, &home, MAC, "").is_none());
        for cut in 0..m.len() {
            six(&m[..cut], &home, MAC, "");
        }
        let a = advertisement(&home, MAC);
        assert_eq!((a[7], a[40], a[45]), (255, 134, 0xc0));
        assert_eq!(a[8..24], LINK.octets());
    }
}
