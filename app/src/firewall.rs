//! Allow-lists: the addresses a VM may reach. Everything else is blocked.
//!
//! An entry is a name, an address or a range, with optional ports:
//! `github.com`, `*.debian.org:443`, `203.0.113.0/24:22,8000-8100/tcp`,
//! `[2001:db8::/32]:443`. A list only narrows what the network allows. It
//! never opens a network that is closed.

use std::fmt;
use std::net::IpAddr;

use anyhow::{Result, anyhow, bail};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Clone, Debug, PartialEq)]
enum Host {
    /// `true` means the names below it, not the name itself.
    Name(String, bool),
    Range(IpAddr, u8),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Rule {
    host: Host,
    /// Empty means all.
    ports: Vec<(u16, u16)>,
    protocol: Option<Protocol>,
}

/// Where a connection goes: its address, and the name when known.
pub struct Target<'a> {
    pub name: Option<&'a str>,
    pub ip: IpAddr,
    pub port: u16,
    pub protocol: Protocol,
}

fn bits(ip: IpAddr) -> (u128, u8) {
    match ip {
        IpAddr::V4(ip) => (u32::from(ip) as u128, 32),
        IpAddr::V6(ip) => (u128::from(ip), 128),
    }
}

fn mask(ip: IpAddr, len: u8) -> u128 {
    let (value, width) = bits(ip);
    value.checked_shr((width - len) as u32).unwrap_or(0)
}

fn name(text: &str) -> Result<Host> {
    let below = text.starts_with("*.");
    let name = text.trim_start_matches("*.").trim_end_matches('.').to_ascii_lowercase();
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    let numbers = name.chars().all(|c| c.is_ascii_digit() || c == '.');
    if numbers || name.len() > 253 || !name.contains('.') || !name.split('.').all(label) {
        bail!("\"{text}\" is not a name or an address. Try example.com or 203.0.113.7");
    }
    Ok(Host::Name(name, below))
}

fn host(text: &str) -> Result<Host> {
    let (address, len) = match text.split_once('/') {
        Some((a, len)) => (a, Some(len)),
        None => (text, None),
    };
    let Ok(ip) = address.parse::<IpAddr>() else {
        if len.is_some() {
            bail!("\"{text}\": only the site can be allowed, not a page on it");
        }
        return name(text);
    };
    let (_, width) = bits(ip);
    let len = match len {
        None => width,
        Some(len) => len.parse().ok().filter(|n| *n <= width).ok_or_else(|| anyhow!("\"{text}\" is not a valid range"))?,
    };
    Ok(Host::Range(ip, len))
}

impl TryFrom<String> for Rule {
    type Error = anyhow::Error;
    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<Rule> for String {
    fn from(rule: Rule) -> String {
        rule.to_string()
    }
}

impl std::str::FromStr for Rule {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let text = text.trim();
        // A pasted link: keep the site and its port.
        let (text, scheme_port) = match text.split_once("://") {
            Some((scheme, rest)) => {
                let port = match scheme.to_ascii_lowercase().as_str() {
                    "https" => 443,
                    "http" => 80,
                    other => bail!("{other}:// links are not supported"),
                };
                let (site, page) = rest.split_once('/').unwrap_or((rest, ""));
                if !page.is_empty() {
                    bail!("Only the whole site can be allowed, not one page. Use {site}");
                }
                (site, Some(port))
            }
            None => (text, None),
        };
        // An IPv6 address has colons of its own, so with ports it needs brackets.
        let (address, ports) = if let Some(rest) = text.strip_prefix('[') {
            let (address, rest) = rest.split_once(']').ok_or_else(|| anyhow!("a ] is missing"))?;
            match rest.strip_prefix(':') {
                Some(ports) => (address, Some(ports)),
                None if rest.is_empty() => (address, None),
                None => bail!("\"{rest}\" after ] is not a port"),
            }
        } else if text.matches(':').count() > 1 {
            (text, None)
        } else {
            text.split_once(':').map_or((text, None), |(a, p)| (a, Some(p)))
        };
        let host = host(address)?;
        let (mut ranges, mut protocol) = (vec![], None);
        if let Some(ports) = ports {
            let (list, kind) = ports.split_once('/').map_or((ports, None), |(l, k)| (l, Some(k)));
            protocol = match kind {
                None => None,
                Some("tcp") => Some(Protocol::Tcp),
                Some("udp") => Some(Protocol::Udp),
                Some(k) => bail!("\"{k}\" must be tcp or udp"),
            };
            for part in list.split(',') {
                let (a, b) = part.split_once('-').unwrap_or((part, part));
                match (a.trim().parse::<u16>(), b.trim().parse::<u16>()) {
                    (Ok(a), Ok(b)) if 0 < a && a <= b => ranges.push((a, b)),
                    _ => bail!("\"{part}\" is not a port"),
                }
            }
        } else if let Some(port) = scheme_port {
            ranges.push((port, port));
        }
        Ok(Rule { host, ports: ranges, protocol })
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let host = match &self.host {
            Host::Name(name, below) => format!("{}{name}", if *below { "*." } else { "" }),
            Host::Range(ip, len) if *len == bits(*ip).1 => ip.to_string(),
            Host::Range(ip, len) => format!("{ip}/{len}"),
        };
        if self.ports.is_empty() {
            return f.write_str(&host);
        }
        let v6 = matches!(self.host, Host::Range(IpAddr::V6(_), _));
        let port = |(a, b): &(u16, u16)| if a == b { a.to_string() } else { format!("{a}-{b}") };
        let ports: Vec<_> = self.ports.iter().map(port).collect();
        write!(f, "{}:{}", if v6 { format!("[{host}]") } else { host }, ports.join(","))?;
        match self.protocol {
            Some(Protocol::Tcp) => f.write_str("/tcp"),
            Some(Protocol::Udp) => f.write_str("/udp"),
            None => Ok(()),
        }
    }
}

impl Rule {
    /// Whether the VM may look the name up.
    pub fn covers_name(&self, asked: &str) -> bool {
        let asked = asked.trim_end_matches('.').to_ascii_lowercase();
        match &self.host {
            Host::Name(name, false) => asked == *name,
            Host::Name(name, true) => asked.strip_suffix(name.as_str()).is_some_and(|rest| rest.ends_with('.')),
            Host::Range(..) => false,
        }
    }

    /// The same whatever the port, for a ping.
    pub fn covers_host(&self, name: Option<&str>, ip: IpAddr) -> bool {
        match &self.host {
            Host::Range(net, len) => net.is_ipv4() == ip.is_ipv4() && mask(*net, *len) == mask(ip, *len),
            Host::Name(..) => name.is_some_and(|n| self.covers_name(n)),
        }
    }

    pub fn covers(&self, to: &Target) -> bool {
        let host = match &self.host {
            Host::Range(net, len) => net.is_ipv4() == to.ip.is_ipv4() && mask(*net, *len) == mask(to.ip, *len),
            Host::Name(..) => to.name.is_some_and(|n| self.covers_name(n)),
        };
        host && (self.ports.is_empty() || self.ports.iter().any(|(a, b)| (*a..=*b).contains(&to.port)))
            && self.protocol.is_none_or(|p| p == to.protocol)
    }

    /// Addresses that are not on the internet.
    pub fn is_local(&self) -> bool {
        match self.host {
            Host::Range(ip, _) => local(ip),
            Host::Name(ref n, _) => [".local", ".lan", ".internal", ".home.arpa"].iter().any(|end| n.ends_with(end)),
        }
    }
}

fn local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            ip.is_private() || ip.is_loopback() || ip.is_link_local() || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => local(IpAddr::V4(v4)),
            None => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        },
    }
}

/// `None` is a VM without an allow-list: the network alone decides.
#[cfg(test)]
pub fn allowed(list: Option<&[Rule]>, to: &Target) -> bool {
    list.is_none_or(|rules| rules.iter().any(|r| r.covers(to)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(s: &str) -> Rule {
        s.parse().unwrap_or_else(|e| panic!("{s}: {e}"))
    }
    fn to<'a>(name: Option<&'a str>, ip: &str, port: u16, protocol: Protocol) -> Target<'a> {
        Target { name, ip: ip.parse().unwrap(), port, protocol }
    }

    #[test]
    fn entries_are_read_and_written_back() {
        for (given, shown) in [
            ("GitHub.com", "github.com"),
            ("*.debian.org:443", "*.debian.org:443"),
            ("https://github.com/", "github.com:443"),
            ("http://a.example:8080", "a.example:8080"),
            ("203.0.113.7", "203.0.113.7"),
            ("203.0.113.0/24:22,8000-8100/tcp", "203.0.113.0/24:22,8000-8100/tcp"),
            ("2001:db8::1", "2001:db8::1"),
            ("[2001:db8::/32]:443/udp", "[2001:db8::/32]:443/udp"),
        ] {
            assert_eq!(rule(given).to_string(), shown);
            assert_eq!(rule(shown), rule(given));
        }
    }

    #[test]
    fn mistakes_are_refused() {
        for s in [
            "", "localhost", "*", "*.", "a..b", "300.1.1.1", "1.2.3", "10.0.0.0/33", "::/129", "a.com:0", "a.com:70000",
            "a.com:9-1", "a.com:443/icmp", "https://github.com/a/b", "github.com/a", "ftp://a.com", "[::1", "a b.com", "a.com:",
        ] {
            assert!(s.parse::<Rule>().is_err(), "{s} was accepted");
        }
    }

    #[test]
    fn only_listed_places_are_reached() {
        use Protocol::*;
        let list = [rule("*.debian.org:443/tcp"), rule("github.com"), rule("203.0.113.0/24:22"), rule("2001:db8::/32")];
        let ok = |t: Target| allowed(Some(&list), &t);
        assert!(ok(to(Some("deb.debian.org"), "151.101.86.132", 443, Tcp)));
        assert!(!ok(to(Some("deb.debian.org"), "151.101.86.132", 443, Udp)));
        assert!(!ok(to(Some("deb.debian.org"), "151.101.86.132", 80, Tcp)));
        assert!(!ok(to(Some("debian.org"), "151.101.86.132", 443, Tcp)));
        assert!(!ok(to(Some("evildebian.org"), "151.101.86.132", 443, Tcp)));
        assert!(!ok(to(Some("github.com.evil.example"), "9.9.9.9", 443, Tcp)));
        // The same address without the name is not enough.
        assert!(!ok(to(None, "151.101.86.132", 443, Tcp)));
        assert!(ok(to(None, "203.0.113.200", 22, Tcp)) && !ok(to(None, "203.0.114.1", 22, Tcp)));
        assert!(ok(to(None, "2001:db8:1::5", 5000, Udp)) && !ok(to(None, "2001:db9::1", 443, Tcp)));
        assert!(!allowed(Some(&[]), &to(None, "1.1.1.1", 443, Tcp)));
        assert!(allowed(None, &to(None, "1.1.1.1", 443, Tcp)));
    }

    #[test]
    fn whole_ranges_and_local_addresses() {
        assert!(rule("0.0.0.0/0").covers(&to(None, "255.1.2.3", 1, Protocol::Tcp)));
        assert!(!rule("0.0.0.0/0").covers(&to(None, "2001:db8::1", 1, Protocol::Tcp)));
        for s in ["192.168.1.1", "10.0.0.0/8", "fe80::1", "fd00::/8", "::ffff:192.168.1.1", "printer.local"] {
            assert!(rule(s).is_local(), "{s}");
        }
        assert!(!rule("8.8.8.8").is_local() && !rule("github.com").is_local());
    }
}
