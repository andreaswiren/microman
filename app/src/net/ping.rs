//! Ping and traceroute for the VM. Windows lets ordinary users send echo
//! requests, so each request from the VM becomes one such call, after the same
//! policy check as every connection. tracepath and traceroute send UDP with a
//! small TTL instead; the path is then probed with an echo request of that TTL
//! and the answer is translated back.
//!
//! Routers with a local address, normally the first hop, are not shown.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    ICMP_ECHO_REPLY, ICMPV6_ECHO_REPLY_LH, IP_OPTION_INFORMATION, Icmp6CreateFile, Icmp6SendEcho2, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho2Ex,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET6, SOCKADDR_IN6};

use super::policy::{self, Lookup};
use super::wire::{Packet, Trouble, UDP, icmp, icmp_error};

/// Waits for the answer: who sent it, and an IP_STATUS code.
fn echo(to: IpAddr, ttl: u8, tos: u8, whole: bool, data: &[u8]) -> Option<(IpAddr, u32)> {
    let options = IP_OPTION_INFORMATION { Ttl: ttl, Tos: tos, Flags: if whole { 2 } else { 0 }, OptionsSize: 0, OptionsData: std::ptr::null_mut() };
    // Room for the answer, its data and an ICMP error, aligned as Windows wants.
    let mut answer = vec![0u64; ((size_of::<ICMP_ECHO_REPLY>() + size_of::<ICMPV6_ECHO_REPLY_LH>()) * 2 + data.len() + 64) / 8 + 1];
    let (room, size) = (answer.as_mut_ptr().cast(), (answer.len() * 8) as u32);
    let none = std::ptr::null_mut();
    // SAFETY: every buffer is passed with its real size and outlives the call,
    // which waits because no event is given.
    unsafe {
        let handle = if to.is_ipv6() { Icmp6CreateFile() } else { IcmpCreateFile() };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let (bytes, len) = (data.as_ptr().cast(), data.len() as u16);
        let n = match to {
            IpAddr::V4(to) => IcmpSendEcho2Ex(handle, none, None, std::ptr::null(), 0, u32::from_ne_bytes(to.octets()), bytes, len, &options, room, size, 4000),
            IpAddr::V6(to) => {
                let any = SOCKADDR_IN6 { sin6_family: AF_INET6, ..Default::default() };
                let mut there = any;
                there.sin6_addr.u.Byte = to.octets();
                Icmp6SendEcho2(handle, none, None, std::ptr::null(), &any, &there, bytes, len, &options, room, size, 4000)
            }
        };
        IcmpCloseHandle(handle);
        if n == 0 {
            return None;
        }
        Some(match to {
            IpAddr::V4(_) => {
                let reply = &*answer.as_ptr().cast::<ICMP_ECHO_REPLY>();
                (Ipv4Addr::from(reply.Address.to_ne_bytes()).into(), reply.Status)
            }
            IpAddr::V6(_) => {
                let reply = &*answer.as_ptr().cast::<ICMPV6_ECHO_REPLY_LH>();
                // In network order, like the address on the wire.
                let words = reply.Address.sin6_addr;
                (Ipv6Addr::from(words.map(u16::from_be)).into(), reply.Status)
            }
        })
    }
}

/// Whether this is a ping, or a packet of tracepath or traceroute.
pub fn is_probe(p: &Packet) -> bool {
    p.is_icmp() || p.protocol() == UDP && p.ttl() <= 32 && p.ports().is_some_and(|(_, to)| to >= 33434)
}

/// The answer for the VM: who it is from, and the ICMP message. Takes seconds.
pub fn answer(packet: &[u8], lookup: Lookup) -> Option<(IpAddr, Vec<u8>)> {
    let p = Packet::read(packet)?;
    let (to, ping, body) = (p.to(), p.is_icmp(), p.body());
    if p.ttl() < 2 || ping && !is_ping(&p) {
        return None;
    }
    let (from, status) = echo(to, p.ttl() - 1, p.tos(), p.whole_only(), &body[8..])?;
    if status == 0 && from == to {
        // Nobody listens there: how a trace knows that it has arrived.
        return Some((to, if ping { pong(&p) } else { icmp_error(Trouble::NoPort, to, &p) }));
    }
    policy::check(from, lookup).ok()?;
    let trouble = match status {
        11013 => Trouble::Expired,
        11002 => Trouble::NoNetwork,
        11003 => Trouble::NoHost,
        _ => return None,
    };
    Some((from, icmp_error(trouble, from, &p)))
}

pub fn is_ping(p: &Packet) -> bool {
    p.is_icmp() && p.body().len() >= 8 && p.body()[..2] == [if p.is_v6() { 128 } else { 8 }, 0] && !p.is_part()
}

/// The answer to a ping.
pub fn pong(p: &Packet) -> Vec<u8> {
    let mut m = p.body().to_vec();
    m[0] = if p.is_v6() { 129 } else { 0 };
    icmp(m, p.to(), p.from())
}
