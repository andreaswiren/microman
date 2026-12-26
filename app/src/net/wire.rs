//! Packets for the VM, and what is read from its own.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const MTU: usize = 1500;
pub const ICMP: u8 = 1;
pub const TCP: u8 = 6;
pub const UDP: u8 = 17;
pub const ICMP6: u8 = 58;
const FRAGMENT: u8 = 44;

pub fn sum(parts: &[&[u8]]) -> u16 {
    // Every part but the last has an even length.
    let mut sum = 0u32;
    for part in parts {
        for two in part.chunks(2) {
            sum += u32::from(two[0]) << 8 | u32::from(*two.get(1).unwrap_or(&0));
        }
    }
    while sum > 0xffff {
        sum = (sum >> 16) + (sum & 0xffff);
    }
    !(sum as u16)
}

/// An IPv4 or IPv6 packet whose lengths, and header checksum if any, are right.
#[derive(Clone, Copy)]
pub struct Packet<'a> {
    all: &'a [u8],
    head: usize,
    from: IpAddr,
    to: IpAddr,
}

impl<'a> Packet<'a> {
    pub fn read(all: &'a [u8]) -> Option<Self> {
        let four = |at: usize| IpAddr::from(<[u8; 4]>::try_from(&all[at..at + 4]).unwrap());
        let six = |at: usize| IpAddr::from(<[u8; 16]>::try_from(&all[at..at + 16]).unwrap());
        match all.first()? >> 4 {
            4 if all.len() >= 20 => {
                let head = usize::from(all[0] & 15) * 4;
                let len = usize::from(u16::from_be_bytes([all[2], all[3]]));
                if head < 20 || len < head || len > all.len() || sum(&[&all[..head]]) != 0 {
                    return None;
                }
                Some(Packet { all: &all[..len], head, from: four(12), to: four(16) })
            }
            6 if all.len() >= 40 => {
                let len = 40 + usize::from(u16::from_be_bytes([all[4], all[5]]));
                (len <= all.len()).then(|| Packet { all: &all[..len], head: 40, from: six(8), to: six(24) })
            }
            _ => None,
        }
    }
    pub fn is_v6(&self) -> bool {
        self.to.is_ipv6()
    }
    pub fn bytes(&self) -> &'a [u8] {
        self.all
    }
    pub fn body(&self) -> &'a [u8] {
        &self.all[self.head..]
    }
    /// For IPv6 the first header after the fixed one. Extra headers are not
    /// followed, so a packet that has them is not carried.
    pub fn protocol(&self) -> u8 {
        self.all[if self.is_v6() { 6 } else { 9 }]
    }
    pub fn is_icmp(&self) -> bool {
        self.protocol() == icmp_for(self.to)
    }
    pub fn ttl(&self) -> u8 {
        self.all[if self.is_v6() { 7 } else { 8 }]
    }
    pub fn tos(&self) -> u8 {
        if self.is_v6() { self.all[0] << 4 | self.all[1] >> 4 } else { self.all[1] }
    }
    pub fn whole_only(&self) -> bool {
        self.is_v6() || self.all[6] & 0x40 != 0
    }
    pub fn is_part(&self) -> bool {
        if self.is_v6() { self.protocol() == FRAGMENT } else { u16::from_be_bytes([self.all[6], self.all[7]]) & 0x3fff != 0 }
    }
    pub fn from(&self) -> IpAddr {
        self.from
    }
    pub fn to(&self) -> IpAddr {
        self.to
    }
    /// What an ICMP error quotes: the header and 8 bytes, or for IPv6 all that fits.
    pub fn quote(&self) -> &'a [u8] {
        &self.all[..self.all.len().min(if self.is_v6() { 1232 } else { self.head + 8 })]
    }
    pub fn ports(&self) -> Option<(u16, u16)> {
        let b = self.body();
        (b.len() >= 8).then(|| (u16::from_be_bytes([b[0], b[1]]), u16::from_be_bytes([b[2], b[3]])))
    }
}

pub fn icmp_for(ip: IpAddr) -> u8 {
    if ip.is_ipv6() { ICMP6 } else { ICMP }
}

/// `body` from one address to another of the same kind, in as many pieces as it needs.
pub fn ip(protocol: u8, from: IpAddr, to: IpAddr, id: u16, body: &[u8]) -> Vec<Vec<u8>> {
    match (from, to) {
        (IpAddr::V4(from), IpAddr::V4(to)) => ip4(protocol, from, to, id, body),
        (IpAddr::V6(from), IpAddr::V6(to)) => ip6(protocol, from, to, id, body),
        _ => vec![],
    }
}

fn ip4(protocol: u8, from: Ipv4Addr, to: Ipv4Addr, id: u16, body: &[u8]) -> Vec<Vec<u8>> {
    let most = (MTU - 20) / 8 * 8;
    let pieces = body.chunks(most).count().max(1);
    let mut out = Vec::with_capacity(pieces);
    for n in 0..pieces {
        let piece = &body[n * most..body.len().min((n + 1) * most)];
        let mut p = Vec::with_capacity(20 + piece.len());
        let more = if n + 1 < pieces { 0x2000 } else { 0 };
        p.extend([0x45, 0]);
        p.extend((20 + piece.len() as u16).to_be_bytes());
        p.extend(id.to_be_bytes());
        p.extend((more | (n * most / 8) as u16).to_be_bytes());
        p.extend([64, protocol, 0, 0]);
        p.extend(from.octets());
        p.extend(to.octets());
        let check = sum(&[&p]);
        p[10..12].copy_from_slice(&check.to_be_bytes());
        p.extend(piece);
        out.push(p);
    }
    out
}

fn ip6(protocol: u8, from: Ipv6Addr, to: Ipv6Addr, id: u16, body: &[u8]) -> Vec<Vec<u8>> {
    let head = |len: usize, next: u8| {
        let mut p = Vec::with_capacity(40 + len);
        p.extend([0x60, 0, 0, 0]);
        p.extend((len as u16).to_be_bytes());
        p.extend([next, 64]);
        p.extend(from.octets());
        p.extend(to.octets());
        p
    };
    if body.len() <= MTU - 40 {
        return vec![[&head(body.len(), protocol)[..], body].concat()];
    }
    let most = (MTU - 48) / 8 * 8;
    let pieces = body.len().div_ceil(most);
    let one = |(n, piece): (usize, &[u8])| {
        let mut p = head(8 + piece.len(), FRAGMENT);
        p.extend([protocol, 0]);
        p.extend(((n * most) as u16 | u16::from(n + 1 < pieces)).to_be_bytes());
        p.extend(u32::from(id).to_be_bytes());
        p.extend(piece);
        p
    };
    body.chunks(most).enumerate().map(one).collect()
}

/// What the checksums cover besides the message itself.
pub fn pseudo(protocol: u8, from: IpAddr, to: IpAddr, len: usize) -> Vec<u8> {
    match (from, to) {
        (IpAddr::V4(from), IpAddr::V4(to)) => [&from.octets()[..], &to.octets(), &[0, protocol], &(len as u16).to_be_bytes()].concat(),
        (IpAddr::V6(from), IpAddr::V6(to)) => [&from.octets()[..], &to.octets(), &(len as u32).to_be_bytes(), &[0, 0, 0, protocol]].concat(),
        _ => vec![],
    }
}

pub fn udp(from: (IpAddr, u16), to: (IpAddr, u16), data: &[u8]) -> Vec<u8> {
    let len = 8 + data.len();
    let mut p = Vec::with_capacity(len);
    p.extend(from.1.to_be_bytes());
    p.extend(to.1.to_be_bytes());
    p.extend((len as u16).to_be_bytes());
    p.extend([0, 0]);
    p.extend(data);
    let check = match sum(&[&pseudo(UDP, from.0, to.0, len), &p]) {
        0 => 0xffff,
        c => c,
    };
    p[6..8].copy_from_slice(&check.to_be_bytes());
    p
}

/// "No" to the start of a connection.
pub fn reset(syn: &Packet) -> Option<Vec<u8>> {
    let b = syn.body();
    let (from, to) = syn.ports()?;
    let next = u32::from_be_bytes(b.get(4..8)?.try_into().ok()?).wrapping_add(1);
    let mut p = Vec::with_capacity(20);
    p.extend(to.to_be_bytes());
    p.extend(from.to_be_bytes());
    p.extend([0; 4]);
    p.extend(next.to_be_bytes());
    p.extend([0x50, 0x14, 0, 0, 0, 0, 0, 0]); // RST and ACK
    let check = sum(&[&pseudo(TCP, syn.to(), syn.from(), 20), &p]);
    p[16..18].copy_from_slice(&check.to_be_bytes());
    Some(p)
}

/// An ICMP message between two addresses, with its checksum filled in.
pub fn icmp(mut message: Vec<u8>, from: IpAddr, to: IpAddr) -> Vec<u8> {
    message[2..4].fill(0);
    let check = match from.is_ipv6() {
        true => sum(&[&pseudo(ICMP6, from, to, message.len()), &message]),
        false => sum(&[&message]),
    };
    message[2..4].copy_from_slice(&check.to_be_bytes());
    message
}

/// Why a packet did not arrive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trouble {
    /// It went through as many routers as it may.
    Expired,
    NoNetwork,
    NoHost,
    Refused,
    NoPort,
}

/// The message from `from` to the packet's sender.
pub fn icmp_error(trouble: Trouble, from: IpAddr, about: &Packet) -> Vec<u8> {
    let (kind, code) = match (trouble, about.is_v6()) {
        (Trouble::Expired, false) => (11, 0),
        (Trouble::NoNetwork, false) => (3, 0),
        (Trouble::NoHost, false) => (3, 1),
        (Trouble::Refused, false) => (3, 13),
        (Trouble::NoPort, false) => (3, 3),
        (Trouble::Expired, true) => (3, 0),
        (Trouble::NoNetwork, true) => (1, 0),
        (Trouble::NoHost, true) => (1, 3),
        (Trouble::Refused, true) => (1, 1),
        (Trouble::NoPort, true) => (1, 4),
    };
    icmp([&[kind, code, 0, 0, 0, 0, 0, 0], about.quote()].concat(), from, about.from())
}

/// Answers "who has the gateway's address".
pub fn arp_reply(frame: &[u8], gateway: Ipv4Addr, mac: [u8; 6]) -> Option<Vec<u8>> {
    if frame.len() < 42 || frame[20..22] != [0, 1] || frame[38..42] != gateway.octets() {
        return None;
    }
    let mut r = vec![0; 60];
    r[..6].copy_from_slice(&frame[6..12]);
    r[6..12].copy_from_slice(&mac);
    r[12..20].copy_from_slice(&frame[12..20]);
    r[21] = 2;
    r[22..28].copy_from_slice(&mac);
    r[28..32].copy_from_slice(&gateway.octets());
    r[32..42].copy_from_slice(&frame[22..32]);
    Some(r)
}

/// The same question and answer over IPv6, as a packet.
pub fn neighbour_reply(p: &Packet, gateway: Ipv6Addr, mac: [u8; 6]) -> Option<Vec<u8>> {
    let b = p.body();
    let asks = p.is_v6() && p.is_icmp() && p.ttl() == 255 && b.len() >= 24 && b[0] == 135 && b[8..24] == gateway.octets();
    if !asks || p.from().is_unspecified() {
        return None;
    }
    let mut m = vec![136, 0, 0, 0, 0xe0, 0, 0, 0]; // from a router, asked for, replaces what was known
    m.extend(gateway.octets());
    m.extend([2, 1]);
    m.extend(mac);
    let mut r = ip(ICMP6, gateway.into(), p.from(), 0, &icmp(m, gateway.into(), p.from())).remove(0);
    r[7] = 255;
    Some(r)
}

// ---- DNS, only read to say what was looked up

/// The name asked for, its kind, and the addresses in the answer.
pub fn dns(message: &[u8]) -> Option<(String, u16, Vec<IpAddr>)> {
    let two = |at: usize| Some(u16::from_be_bytes([*message.get(at)?, *message.get(at + 1)?]));
    let mut at = 12;
    let mut name = String::new();
    if two(4)? != 1 {
        return None;
    }
    loop {
        let len = usize::from(*message.get(at)?);
        at += 1;
        match len {
            0 => break,
            64.. => return None,
            _ => {
                let label = message.get(at..at + len)?;
                if !name.is_empty() {
                    name.push('.');
                }
                name.extend(label.iter().map(|&b| if b.is_ascii_graphic() { b.to_ascii_lowercase() as char } else { '?' }));
                at += len;
            }
        }
    }
    let kind = two(at)?;
    at += 4;
    let mut found = vec![];
    for _ in 0..two(6)?.min(64) {
        loop {
            match *message.get(at)? {
                0 => break at += 1,
                192.. => break at += 2,
                n => at += 1 + usize::from(n),
            }
        }
        let len = usize::from(two(at + 8)?);
        let value = message.get(at + 10..at + 10 + len)?;
        match two(at)? {
            1 => found.extend(<[u8; 4]>::try_from(value).ok().map(IpAddr::from)),
            28 => found.extend(<[u8; 16]>::try_from(value).ok().map(IpAddr::from)),
            _ => {}
        }
        at += 10 + len;
    }
    Some((name, kind, found))
}

/// The answer "I will not look that up".
pub fn dns_refused(question: &[u8]) -> Vec<u8> {
    let mut a = question.to_vec();
    a[2] |= 0x80;
    a[3] = 0x85;
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: IpAddr = IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1));
    const B: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 77, 77, 2));

    #[test]
    fn packets_are_whole_and_right() {
        let body = udp((A, 53), (B, 4000), b"odd");
        assert_eq!(sum(&[&pseudo(UDP, A, B, body.len()), &body]), 0);
        let one = ip(UDP, A, B, 1, &body);
        let p = Packet::read(&one[0]).unwrap();
        assert_eq!((p.from(), p.to(), p.ports(), p.is_part(), p.body()), (A, B, Some((53, 4000)), false, &body[..]));

        let large: Vec<u8> = (0..4000).map(|n| n as u8).collect();
        let parts = ip(UDP, A, B, 9, &large);
        assert!(parts.len() == 3 && parts.iter().all(|p| p.len() <= MTU && Packet::read(p).unwrap().is_part()));
        assert_eq!(parts.iter().flat_map(|p| p[20..].to_vec()).collect::<Vec<_>>(), large);

        let mut bad = one[0].clone();
        bad[15] ^= 1;
        assert!(Packet::read(&bad).is_none() && Packet::read(&one[0][..25]).is_none() && Packet::read(&[]).is_none());
    }

    #[test]
    fn dns_is_read_and_nonsense_is_not() {
        let mut m = vec![0, 1, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0];
        m.extend(b"\x03Deb\x06debian\x03org\0\0\x01\0\x01");
        m.extend(b"\xc0\x0c\0\x01\0\x01\0\0\0\x3c\0\x04\x97\x65\x56\x84");
        assert_eq!(dns(&m), Some(("deb.debian.org".into(), 1, vec![IpAddr::from([151, 101, 86, 132])])));
        for end in 0..m.len() {
            assert!(dns(&m[..end]).is_none(), "{end}");
        }
    }

    #[test]
    fn ipv6_packets() {
        let (a, b): (IpAddr, IpAddr) = ("2620:fe::fe".parse().unwrap(), "fd77:77:77::2".parse().unwrap());
        let body = udp((a, 53), (b, 4000), b"odd");
        assert_eq!(sum(&[&pseudo(UDP, a, b, body.len()), &body]), 0);
        let one = ip(UDP, a, b, 1, &body);
        let p = Packet::read(&one[0]).unwrap();
        assert_eq!((p.from(), p.to(), p.ports(), p.is_part(), p.ttl(), p.body()), (a, b, Some((53, 4000)), false, 64, &body[..]));
        assert!((0..one[0].len()).all(|n| Packet::read(&one[0][..n]).is_none()));

        let large: Vec<u8> = (0..4000).map(|n| n as u8).collect();
        let parts = ip(UDP, a, b, 9, &large);
        assert!(parts.len() == 3 && parts.iter().all(|p| p.len() <= MTU && Packet::read(p).unwrap().is_part()));
        assert_eq!(parts.iter().flat_map(|p| p[48..].to_vec()).collect::<Vec<_>>(), large);
        assert_eq!(parts.iter().map(|p| u16::from_be_bytes([p[42], p[43]])).collect::<Vec<_>>(), [1, 1448 | 1, 2896]);
        assert!(ip(UDP, A, b, 1, &body).is_empty(), "two kinds");
        let error = icmp_error(Trouble::NoPort, b, &p);
        assert_eq!((error[0], error[1], sum(&[&pseudo(ICMP6, b, a, error.len()), &error])), (1, 4, 0));
    }

    #[test]
    fn the_gateway_is_found_over_ipv6() {
        let gateway: Ipv6Addr = "fd77:77:77::1".parse().unwrap();
        let vm: IpAddr = "fd77:77:77::2".parse().unwrap();
        let ask = |target: Ipv6Addr, from: IpAddr, hops: u8| {
            let mut m = vec![135, 0, 0, 0, 0, 0, 0, 0];
            m.extend(target.octets());
            let mut p = ip(ICMP6, from, "ff02::1:ff00:1".parse().unwrap(), 0, &m).remove(0);
            p[7] = hops;
            neighbour_reply(&Packet::read(&p).unwrap(), gateway, [1, 2, 3, 4, 5, 6])
        };
        let r = ask(gateway, vm, 255).unwrap();
        let p = Packet::read(&r).unwrap();
        assert_eq!((p.from(), p.to(), p.ttl(), p.body()[0], &p.body()[26..]), (gateway.into(), vm, 255, 136, &[1, 2, 3, 4, 5, 6][..]));
        assert_eq!(sum(&[&pseudo(ICMP6, p.from(), p.to(), p.body().len()), p.body()]), 0);
        // About somebody else, for its own address, and from further away.
        assert!(ask("fd77:77:77::9".parse().unwrap(), vm, 255).is_none());
        assert!(ask(gateway, "::".parse().unwrap(), 255).is_none());
        assert!(ask(gateway, vm, 64).is_none());
    }

    #[test]
    fn ipv6_answers_over_dns() {
        let mut m = vec![0, 1, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0];
        m.extend(b"\x03one\x04test\0\0\x1c\0\x01");
        m.extend(b"\xc0\x0c\0\x1c\0\x01\0\0\0\x3c\0\x10");
        m.extend("2606:4700::1111".parse::<Ipv6Addr>().unwrap().octets());
        assert_eq!(dns(&m), Some(("one.test".into(), 28, vec!["2606:4700::1111".parse().unwrap()])));
        assert!((0..m.len()).all(|n| dns(&m[..n]).is_none()));
    }
}
