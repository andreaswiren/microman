//! What a VM's traffic adds up to, and what in it looks suspicious.
//!
//! Counted here, outside the VM. Contents are never looked at, only
//! addresses, ports, names and sizes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::policy;

/// More different destinations in a day are counted together.
const MOST: usize = 3000;
const OTHERS: &str = "Other destinations";
const WINDOW: Duration = Duration::from_secs(60);
/// The same alert comes back at most this often.
const QUIET: Duration = Duration::from_secs(600);
const LARGE: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Count {
    pub down: u64,
    pub up: u64,
    pub connections: u64,
    pub blocked: u64,
}

impl Count {
    pub fn add(&mut self, o: &Count) {
        self.down += o.down;
        self.up += o.up;
        self.connections += o.connections;
        self.blocked += o.blocked;
    }
    pub fn bytes(&self) -> u64 {
        self.down + self.up
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Noted {
    pub time: i64,
    pub target: String,
    pub detail: String,
    pub blocked: bool,
}

/// One VM's day. The file is stats-DATE.json in its logs folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Day {
    pub date: String,
    pub hours: BTreeMap<u8, Count>,
    /// By name, or by address where no name is known.
    pub targets: BTreeMap<String, Count>,
    pub alerts: Vec<Noted>,
}

impl Day {
    pub fn load(folder: &Path, date: &str) -> Self {
        let read = || serde_json::from_slice(&std::fs::read(file(folder, date)).ok()?).ok();
        Day { date: date.to_owned(), ..read().unwrap_or_default() }
    }

    pub fn total(&self) -> Count {
        self.hours.values().fold(Count::default(), |mut sum, c| {
            sum.add(c);
            sum
        })
    }
}

fn file(folder: &Path, date: &str) -> PathBuf {
    folder.join(format!("stats-{date}.json"))
}

/// Counts for the VM that runs, and writes it down now and then.
#[derive(Default)]
pub struct Book {
    folder: PathBuf,
    day: Mutex<(Day, bool)>,
}

impl Book {
    pub fn new(folder: PathBuf) -> Self {
        let date = chrono::Local::now().format("%F").to_string();
        Book { day: Mutex::new((Day::load(&folder, &date), false)), folder }
    }

    pub fn add(&self, target: &str, count: Count) {
        let now = chrono::Local::now();
        let date = now.format("%F").to_string();
        let mut day = self.day.lock().unwrap();
        if day.0.date != date {
            self.write(&day.0);
            day.0 = Day { date, ..Day::default() };
        }
        let known = day.0.targets.len() < MOST || day.0.targets.contains_key(target);
        day.0.hours.entry(chrono::Timelike::hour(&now) as u8).or_default().add(&count);
        day.0.targets.entry(if known { target } else { OTHERS }.to_owned()).or_default().add(&count);
        day.1 = true;
    }

    pub fn alert(&self, noted: Noted) {
        let mut day = self.day.lock().unwrap();
        if day.0.alerts.len() < 500 {
            day.0.alerts.push(noted);
            day.1 = true;
        }
    }

    /// Bytes sent to this destination today.
    pub fn sent(&self, target: &str) -> u64 {
        self.day.lock().unwrap().0.targets.get(target).map_or(0, |c| c.up)
    }

    /// If something changed.
    pub fn save(&self) {
        let mut day = self.day.lock().unwrap();
        if std::mem::take(&mut day.1) {
            self.write(&day.0);
        }
    }

    fn write(&self, day: &Day) {
        if self.folder.as_os_str().is_empty() || day.date.is_empty() {
            return;
        }
        let (to, new) = (file(&self.folder, &day.date), self.folder.join("stats.new"));
        let _ = std::fs::write(&new, serde_json::to_vec(day).unwrap_or_default()).and_then(|()| std::fs::rename(new, to));
    }
}

/// An alert: what it is about, and why.
pub type Alert = (String, String);

/// Remembers the last minute, to notice patterns.
#[derive(Default)]
pub struct Watch {
    tries: VecDeque<(Instant, IpAddr, u16)>,
    names: VecDeque<(Instant, String)>,
    told: HashMap<String, Instant>,
    large: HashMap<String, u64>,
}

fn unusual(port: u16) -> Option<&'static str> {
    Some(match port {
        23 | 2323 => "Telnet, which malware uses to take over devices",
        25 => "Sends mail directly, as spam programs do",
        135 | 139 | 445 => "Windows file sharing over the internet",
        6667 | 6697 => "IRC, which some malware takes orders from",
        3333 | 4444 | 5555 | 14444 => "A port that coin miners and remote control tools use",
        _ => return None,
    })
}

impl Watch {
    fn tell(&mut self, now: Instant, kind: &str, target: String, why: String) -> Option<Alert> {
        let key = format!("{kind} {target}");
        if self.told.get(&key).is_some_and(|t| now - *t < QUIET) {
            return None;
        }
        self.told.retain(|_, t| now - *t < QUIET);
        self.told.insert(key, now);
        Some((target, why))
    }

    /// Every new connection, let through or not.
    pub fn connection(&mut self, now: Instant, ip: IpAddr, port: u16, refused: bool) -> Option<Alert> {
        while self.tries.front().is_some_and(|t| now - t.0 > WINDOW) || self.tries.len() > 20_000 {
            self.tries.pop_front();
        }
        self.tries.push_back((now, ip, port));
        let ports: BTreeSet<u16> = self.tries.iter().filter(|t| t.1 == ip).map(|t| t.2).collect();
        if ports.len() >= 15 {
            return self.tell(now, "scan", ip.to_string(), format!("Port scan: tried {} different ports in a minute", ports.len()));
        }
        if policy::is_local(ip) {
            let near: HashSet<_> = self.tries.iter().filter(|t| policy::is_local(t.1)).map(|t| t.1).collect();
            if near.len() >= 5 {
                return self.tell(now, "local", "Local network".into(), format!("Looks for devices: tried {} local addresses in a minute", near.len()));
            }
            return None;
        }
        // Browsers and updates reach many addresses on these.
        if !matches!(port, 53 | 80 | 123 | 443 | 853) {
            let many: HashSet<_> = self.tries.iter().filter(|t| t.2 == port).map(|t| t.1).collect();
            if many.len() >= 12 {
                return self.tell(now, "sweep", format!("Port {port}"), format!("Address scan: tried this port on {} addresses in a minute", many.len()));
            }
        }
        unusual(port).filter(|_| !refused).and_then(|why| self.tell(now, "port", std::net::SocketAddr::new(ip, port).to_string(), why.into()))
    }

    /// Every name that is asked for.
    pub fn name(&mut self, now: Instant, name: &str) -> Option<Alert> {
        while self.names.front().is_some_and(|t| now - t.0 > WINDOW) || self.names.len() > 5000 {
            self.names.pop_front();
        }
        // Data can leave as long made-up names below one domain.
        let labels: Vec<_> = name.trim_end_matches('.').split('.').collect();
        let (below, domain) = labels.split_at(labels.len().saturating_sub(2));
        if below.iter().map(|l| l.len()).sum::<usize>() < 30 {
            return None;
        }
        let domain = domain.join(".");
        self.names.push_back((now, name.to_owned()));
        let end = format!(".{domain}");
        let many: HashSet<_> = self.names.iter().filter(|n| n.1.trim_end_matches('.').ends_with(&end)).map(|n| &n.1).collect();
        let many = many.len();
        (many >= 50).then(|| self.tell(now, "tunnel", domain, format!("Possible DNS tunnel: {many} long names in a minute"))).flatten()
    }

    /// After every upload. Again each time it has doubled.
    pub fn upload(&mut self, target: &str, sent: u64) -> Option<Alert> {
        let next = self.large.get(target).copied().unwrap_or(LARGE);
        if sent < next {
            return None;
        }
        self.large.insert(target.to_owned(), (next * 2).max(sent.next_power_of_two()));
        Some((target.to_owned(), format!("Large upload: {:.1} GB sent today", sent as f64 / 1e9)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn scans_are_told_apart_from_normal_use() {
        let (t, mut w) = (Instant::now(), Watch::default());
        let public = IpAddr::from([9, 9, 9, 9]);
        // A browser: many addresses, two ports.
        for i in 0..200 {
            assert!(w.connection(at(t, i / 10), IpAddr::from([8, 8, 0, i as u8]), if i % 2 == 0 { 443 } else { 80 }, false).is_none());
        }
        let found: Vec<_> = (1..=30).filter_map(|p| w.connection(at(t, 25), public, 1000 + p, false)).collect();
        assert!(found.len() == 1 && found[0].1.starts_with("Port scan"), "{found:?}");
        // The same slowly is not one.
        let mut w = Watch::default();
        assert!((1..=30).all(|p| w.connection(at(t, p * 10), public, 1000 + p as u16, false).is_none()));
        // It is told again later.
        let again: Vec<_> = (1..=20).filter_map(|p| w.connection(at(t, 2000), public, 3000 + p, false)).collect();
        assert_eq!(again.len(), 1);

        let local: Vec<_> = (1..=9).filter_map(|i| w.connection(at(t, 3000), IpAddr::from([192, 168, 1, i]), 80, true)).collect();
        assert!(local.len() == 1 && local[0].0 == "Local network");
        assert!(w.connection(at(t, 4000), IpAddr::from([192, 168, 1, 1]), 445, true).is_none(), "one blocked try is in the log already");
        let sweep: Vec<_> = (1..=15).filter_map(|i| w.connection(at(t, 5000), IpAddr::from([9, 9, 1, i]), 22, false)).collect();
        assert!(sweep.len() == 1 && sweep[0].0 == "Port 22");
        assert!(w.connection(at(t, 6000), public, 23, false).unwrap().1.contains("Telnet"));
    }

    #[test]
    fn tunnels_and_large_uploads() {
        let (t, mut w) = (Instant::now(), Watch::default());
        let normal = (0..200).filter_map(|i| w.name(t, &format!("img{i}.cdn.example.com"))).count();
        let tunnel = (0..200).filter_map(|i| w.name(t, &format!("{i:040x}.t.evil.example"))).collect::<Vec<_>>();
        assert!(normal == 0 && tunnel.len() == 1 && tunnel[0].0 == "evil.example", "{tunnel:?}");
        assert!(w.upload("a", LARGE - 1).is_none() && w.upload("a", LARGE).is_some() && w.upload("a", LARGE + 5).is_none());
        assert!(w.upload("a", 2 * LARGE + 5).is_some() && w.upload("a", 3 * LARGE).is_none());
    }

    #[test]
    fn a_day_goes_on_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("stats-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for _ in 0..2 {
            let book = Book::new(dir.clone());
            book.add("example.com", Count { down: 100, up: 7, connections: 1, blocked: 0 });
            book.add("10.0.0.1", Count { blocked: 1, ..Count::default() });
            book.save();
        }
        let day = Day::load(&dir, &chrono::Local::now().format("%F").to_string());
        assert_eq!(day.total(), Count { down: 200, up: 14, connections: 2, blocked: 2 });
        assert_eq!(day.targets["example.com"].bytes(), 214);
        assert_eq!(Day::load(&dir, "2000-01-01").total(), Count::default());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
