//! Makes the ready-made systems on this PC, from what their own projects
//! publish. A hidden VM starts Alpine's official ISO file, and that installs
//! the system on an empty disk (image/live). So nothing of Alpine, Debian
//! or CachyOS comes with this program.

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};

use crate::disk::Tool;
use crate::release::Progress;
use crate::runner::Start;
use crate::store::{self, Image, Saved, System};
use crate::template::{ISO, Vm};

/// A system that can be made here.
pub struct Kind {
    pub id: &'static str,
    pub name: &'static str,
    /// Its name in a VM's settings.
    pub system: &'static str,
    pub desktop: &'static str,
    pub icon: &'static str,
    /// The size of its disk.
    pub gb: u64,
    /// Free space that making it needs for a while.
    pub room: u64,
    pub server: &'static str,
    tools: &'static str,
    memory: u64,
    /// How many seconds its steps took on the maker's PC.
    usual: &'static [f32],
}

pub const ALPINE: &str = "alpine";
pub const DEBIAN: &str = "debian-13";
pub const CACHYOS: &str = "cachyos";
pub const OMARCHY: &str = "omarchy";
pub const UBUNTU: &str = "ubuntu-26-04";

/// Whether a ready-made system has Arch's package manager.
pub fn pacman(system: &str) -> bool {
    matches!(system, CACHYOS | OMARCHY)
}

pub const KINDS: [Kind; 8] = [
    Kind { id: DEBIAN, system: DEBIAN, desktop: "lxqt", name: "Debian 13 with LXQt", icon: "monitor", gb: store::IMAGE_GB, room: 16, server: "https://deb.debian.org/debian", tools: "debootstrap debian-archive-keyring wget", memory: 4096, usual: &[10.7, 4.2, 325., 0.6, 1.2, 280., 0.1, 2.1, 5.7, 40., 3.6, 7.2, 0.3, 2.4, 15.] },
    Kind { id: "debian-13-plasma", system: DEBIAN, desktop: "plasma", name: "Debian 13 with KDE Plasma", icon: "monitor", gb: store::IMAGE_GB, room: 18, server: "https://deb.debian.org/debian", tools: "debootstrap debian-archive-keyring wget", memory: 4096, usual: &[10.7, 4.2, 325., 0.6, 1.2, 330., 0.1, 2.1, 5.7, 40., 3.6, 8., 0.3, 2.4, 18.] },
    Kind { id: "debian-13-cosmic", system: DEBIAN, desktop: "cosmic", name: "Debian 13 with COSMIC", icon: "monitor", gb: store::IMAGE_GB, room: 18, server: "https://deb.debian.org/debian", tools: "debootstrap debian-archive-keyring wget", memory: 4096, usual: &[10.7, 4.2, 325., 0.6, 1.2, 330., 0.1, 2.1, 5.7, 40., 30., 3.6, 8., 0.3, 2.4, 18.] },
    Kind { id: CACHYOS, system: CACHYOS, desktop: "plasma", name: "CachyOS with KDE Plasma", icon: "monitor", gb: store::IMAGE_GB, room: 18, server: "https://mirror.cachyos.org/repo", tools: "pacman archlinux-keyring gnupg curl lvm2", memory: 4096, usual: &[10.1, 3.3, 1.2, 8.1, 228., 0.3, 1.5, 0.1, 3.3, 0.1, 19.3] },
    Kind { id: "cachyos-cosmic", system: CACHYOS, desktop: "cosmic", name: "CachyOS with COSMIC", icon: "monitor", gb: store::IMAGE_GB, room: 18, server: "https://mirror.cachyos.org/repo", tools: "pacman archlinux-keyring gnupg curl lvm2", memory: 4096, usual: &[10.1, 3.3, 1.2, 8.1, 228., 0.3, 1.5, 0.1, 3.3, 0.1, 19.3] },
    Kind { id: UBUNTU, system: UBUNTU, desktop: "gnome", name: "Ubuntu 26.04", icon: "monitor", gb: store::IMAGE_GB, room: 18, server: "https://archive.ubuntu.com/ubuntu", tools: "debootstrap debian-archive-keyring wget", memory: 4096, usual: &[10.1, 3.6, 310., 0.6, 3., 328., 0.1, 2.4, 5.4, 48.3, 3.6, 7.2, 0.3, 2.4, 20.7] },
    Kind { id: OMARCHY, system: OMARCHY, desktop: "hyprland", name: "Omarchy", icon: "monitor", gb: store::IMAGE_GB, room: 24, server: "https://pkgs.omarchy.org", tools: "pacman archlinux-keyring gnupg curl lvm2", memory: 4096, usual: &[10.1, 3.3, 1.5, 9.9, 191.7, 19.9, 1.8, 0.3, 3.6, 0.1, 37.3] },
    Kind { id: ALPINE, system: ALPINE, desktop: "none", name: "Alpine Linux for terminals", icon: "terminal", gb: 16, room: 2, server: "https://dl-cdn.alpinelinux.org/alpine", tools: "grub grub-bios", memory: 1024, usual: &[8.9, 2.1, 0.6, 10.6, 1.2, 0.6, 0.6] },
];

/// The desktops that a ready-made system can have, the usual one first.
pub fn desktops(system: &str) -> impl Iterator<Item = &'static str> + '_ {
    KINDS.iter().filter(move |k| k.system == system).map(|k| k.desktop)
}

pub fn desktop_name(desktop: &str) -> &'static str {
    match desktop {
        "lxqt" => "LXQt",
        "plasma" => "KDE Plasma",
        "cosmic" => "COSMIC",
        "hyprland" => "Hyprland",
        "gnome" => "GNOME",
        _ => "None",
    }
}

/// Each step of a script says "== " and its name.
fn told(script: &str) -> usize {
    script.lines().filter(|l| l.trim_start().starts_with("echo \"== ")).count()
}

impl Kind {
    /// The folder in image/ with its script.
    fn family(&self) -> &'static str {
        match self.system {
            ALPINE => "alpine",
            id if pacman(id) => "arch",
            _ => "debian",
        }
    }

    /// The steps of its scripts, starting the VM, and compressing.
    fn steps(&self) -> usize {
        let own = match self.family() {
            "alpine" => include_str!("../../image/alpine/build.sh"),
            "arch" => include_str!("../../image/arch/build.sh"),
            _ => include_str!("../../image/debian/build.sh"),
        };
        told(include_str!("../../image/live/etc/local.d/microman.start")) + told(own) + 2
    }
}

/// Where it is made.
fn place(images: &Path, id: &str) -> PathBuf {
    images.join(format!("making-{id}"))
}

/// What the VM that makes it says.
pub fn console(images: &Path, id: &str) -> PathBuf {
    place(images, id).join("logs").join("console.log")
}

pub fn kind(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

/// Packages are signed, but the address is shown to a shell.
pub fn check_server(address: &str) -> Result<()> {
    let rest = address.strip_prefix("https://").context("The address must start with https://")?;
    let plain = !rest.is_empty() && !rest.starts_with('/') && rest.chars().all(|c| c.is_ascii_alphanumeric() || "./-_:~".contains(c));
    ensure!(plain, "The address has characters that cannot be used");
    Ok(())
}

/// How far it is.
pub struct Build {
    pub step: Mutex<String>,
    /// Which of its steps that is. 0: they have not begun.
    pub number: AtomicUsize,
    /// How many seconds each of them usually takes.
    usual: Vec<f32>,
    /// When each one began, in seconds after `began`.
    begun: Mutex<Vec<f32>>,
    pub began: Instant,
    /// Of the ISO file.
    pub download: Progress,
    pub stop: AtomicBool,
}

impl Build {
    pub fn new(kind: &Kind, images: &Path) -> Self {
        // As long as the last time on this PC, or else as on the maker's.
        let last = times(images).remove(kind.id).filter(|t| t.len() == kind.steps());
        let usual = last.unwrap_or_else(|| (0..kind.steps()).map(|n| kind.usual.get(n).copied().unwrap_or(5.)).collect());
        Build { step: Mutex::default(), number: AtomicUsize::new(0), usual, begun: Mutex::default(), began: Instant::now(), download: Progress::default(), stop: AtomicBool::new(false) }
    }

    pub fn steps(&self) -> usize {
        self.usual.len()
    }

    /// The first step is 1.
    fn reached(&self, number: usize) {
        let mut begun = self.begun.lock().unwrap();
        // Two can pass between two looks.
        while begun.len() < number.min(self.steps()) {
            begun.push(self.began.elapsed().as_secs_f32());
        }
        self.number.store(number.min(self.steps()), Relaxed);
    }

    /// How much is done, from 0 to 1, and how many seconds are left.
    pub fn progress(&self) -> (f32, f32) {
        far(&self.usual, &self.begun.lock().unwrap(), self.began.elapsed().as_secs_f32())
    }

    /// Kept for the next time.
    fn keep_times(&self, images: &Path, id: &str) -> Result<()> {
        let mut begun = self.begun.lock().unwrap().clone();
        begun.push(self.began.elapsed().as_secs_f32());
        let mut all = times(images);
        all.insert(id.to_owned(), begun.windows(2).map(|w| w[1] - w[0]).collect());
        Ok(fs::write(images.join(TIMES), serde_json::to_vec_pretty(&all)?)?)
    }

    pub fn say(&self, step: &str) {
        *self.step.lock().unwrap() = step.to_owned();
    }
}

const TIMES: &str = "making-times.json";

fn times(images: &Path) -> std::collections::BTreeMap<String, Vec<f32>> {
    fs::read(images.join(TIMES)).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}

/// From how long each step usually takes, and when those so far began.
fn far(usual: &[f32], begun: &[f32], now: f32) -> (f32, f32) {
    let all: f32 = usual.iter().sum();
    let Some(done) = begun.len().checked_sub(1).filter(|_| all > 0.) else { return (0., all) };
    let before: f32 = usual[..done].iter().sum();
    // A step that takes longer than usual comes ever closer to its end.
    let (usually, takes) = (usual[done].max(0.1), now - begun[done]);
    let part = if takes < usually * 0.8 { takes / usually } else { 1. - 0.2 * (-(takes / usually - 0.8) / 0.4).exp() };
    // This PC or its internet may be faster or slower today.
    let (spent, meant) = (now - begun[0], before + usually * part);
    let pace = ((spent + 20.) / (meant + 20.)).clamp(0.2, 10.);
    let left = usually * (1. - part) + usual[done + 1..].iter().sum::<f32>();
    ((meant / all).clamp(0., 0.99), left * pace)
}

/// What the start script and the build scripts are for Alpine's installer (build.rs).
const OVERLAY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/overlay.tar.gz"));

/// `servers`: of Alpine and of the system itself.
pub fn make(kind: &Kind, images: &Path, iso: &Path, servers: [&str; 2], build: &Build) -> Result<()> {
    servers.iter().try_for_each(|s| check_server(s))?;
    let place = place(images, kind.id);
    let system = System::installed(images).context("the VM engine is not installed")?;
    let free = crate::folder::check(images, false).free_gb.unwrap_or(u64::MAX);
    ensure!(free >= kind.room, "making it needs {} GB of free space in {}", kind.room, images.display());
    fs::create_dir_all(&place)?;
    let clear = || {
        for name in ["job", "logs", "clipboard"] {
            let _ = fs::remove_dir_all(place.join(name));
        }
        for name in ["disk.qcow2", "space.qcow2", "new.qcow2", "vm.json", "in-use"] {
            let _ = fs::remove_file(place.join(name));
        }
        let _ = fs::remove_dir(&place);
    };
    // Left by a build that was cut off.
    drop(store::hold(&place).context("it is already being made")?);
    clear();
    let result = run(kind, images, &place, &system, iso, servers, build);
    clear();
    result
}

fn run(kind: &Kind, images: &Path, place: &Path, system: &System, iso: &Path, servers: [&str; 2], build: &Build) -> Result<()> {
    build.say("Starting the VM that makes it");
    build.reached(1);
    fs::create_dir_all(place.join("job"))?;
    let vm = Vm {
        name: format!("Making {}", kind.name),
        system: ISO.into(),
        cpus: std::thread::available_parallelism().map_or(2, |n| n.get() as u64 / 2).clamp(2, 8) as _,
        memory: kind.memory,
        disk: kind.gb << 10,
        dvd: iso.display().to_string(),
        boot: vec!["dvd".into(), "disk".into()],
        ..Vm::default()
    };
    let home = vm.homes()?.remove(0);
    let (what, id, desktop) = (kind.family(), kind.id, kind.desktop);
    let job = format!(
        "WHAT={what}\nKIND={id}\nDESKTOP={desktop}\nTOOLS='{}'\nSERVER='{}'\nMIRROR='{}'\nADDRESS={}/{}\nGATEWAY={}\nADDRESS6={}/{}\nGATEWAY6={}\n",
        kind.tools, servers[0].trim_end_matches('/'), servers[1].trim_end_matches('/'), home.ip, home.prefix, home.gateway, home.ip6, home.prefix6, home.gateway6
    );
    fs::write(place.join("job").join("job"), job)?;
    fs::write(place.join("job").join("microman.apkovl.tar.gz"), OVERLAY)?;
    let program = system.program(images, "qemu-img");
    let tool = Tool { program: &program, key: None };
    tool.blank(&place.join("disk.qcow2"), kind.gb << 10)?;
    tool.blank(&place.join("space.qcow2"), 24 << 10)?;
    let saved = Saved { vm, job: true, plain_graphics: true, to_vm: false, from_vm: false, synced: Some(vec![]), ..Saved::default() };
    saved.save(place)?;

    let stream = crate::machines::launch(place, Start { key: None, images: images.to_owned() })?;
    let over = AtomicBool::new(false);
    let console = console(images, kind.id);
    let steps = || {
        let text = fs::read(&console).unwrap_or_default();
        String::from_utf8_lossy(&text).lines().filter_map(|l| Some(l.strip_prefix("== ")?.trim().to_owned())).collect::<Vec<_>>()
    };
    let why = std::thread::scope(|s| {
        s.spawn(|| {
            let mut asked = false;
            while !over.load(Relaxed) {
                if build.stop.load(Relaxed) && !asked {
                    asked = true;
                    let _ = (&stream).write_all(b"{\"op\":\"kill\"}\n");
                }
                let steps: Vec<_> = steps().into_iter().filter(|s| s != "done" && s != "failed").collect();
                if let Some(step) = steps.last() {
                    build.say(step);
                    build.reached(steps.len() + 1);
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        let _ = (&stream).write_all(b"{\"op\":\"watch\"}\n");
        let mut why = None;
        for line in BufReader::new(&stream).lines().map_while(Result::ok) {
            let news: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
            why = news["over"].as_str().map(str::to_owned).or(why);
        }
        over.store(true, Relaxed);
        why
    });
    ensure!(!build.stop.load(Relaxed), "stopped");
    if let Some(why) = why {
        bail!("{why}");
    }
    if steps().last().is_none_or(|s| s != "done") {
        // The whole log is kept, because the folder goes away.
        let log = images.join(format!("{}-failed.log", kind.id));
        let _ = fs::copy(&console, &log);
        let text = String::from_utf8_lossy(&fs::read(&console).unwrap_or_default()).into_owned();
        let last = text.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with("== ")).unwrap_or("it ended early").to_owned();
        bail!("{last}. All of it is in {}", log.display());
    }

    build.say("Compressing");
    build.reached(build.steps());
    let made = chrono::Utc::now();
    let file = format!("{}-{}.qcow2", kind.id, made.format("%Y%m%d%H%M%S"));
    let part = place.join("new.qcow2");
    let slashes = |p: &Path| p.display().to_string().replace('\\', "/");
    // Its own process may still be ending.
    let _held = (0..50).find_map(|_| store::hold(place).ok().or_else(|| { std::thread::sleep(Duration::from_millis(100)); None })).context("its disk is still in use")?;
    tool.run(&["convert", "-O", "qcow2", "-c", "-o", "compression_type=zstd", "-W", "-m", "8", &slashes(&place.join("disk.qcow2")), &slashes(&part)])?;
    crate::clone::protect(&part, true)?;
    fs::rename(&part, images.join(&file))?;
    drop(_held);
    let _ = build.keep_times(images, kind.id);
    store::keep_image(images, kind.id, Image { file, made: made.format("%Y-%m-%d").to_string(), from: iso.file_name().unwrap_or_default().to_string_lossy().into_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_addresses_reach_the_shell() {
        for good in KINDS.map(|k| k.server) {
            check_server(good).unwrap();
        }
        for bad in ["http://deb.debian.org/debian", "https://", "https:///x", "https://a/$(id)", "https://a/'; id; '", "https://a/b c", "https://a/\nX=1"] {
            assert!(check_server(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_steps_are_counted() {
        let steps = KINDS.map(|k| k.steps());
        assert!(steps[0] > 10 && steps[1] == steps[0] && steps[2] > 8 && steps[3] > 4, "{steps:?}");
    }

    #[test]
    fn time_left() {
        let usual = [10., 60., 30.];
        assert_eq!(far(&usual, &[], 5.), (0., 100.));
        let (share, left) = far(&usual, &[0., 10.], 40.);
        assert!((share - 0.4).abs() < 0.01 && (left - 60.).abs() < 1., "{share} {left}");
        // Twice as slow as usual: more is left, and it never says that it is done.
        let slow = far(&usual, &[0., 20.], 80.);
        assert!(slow.0 < 0.7 && slow.1 > 40., "{slow:?}");
        assert!(far(&usual, &[0., 10., 70.], 5000.).0 <= 0.99);
        // It never goes back within a step.
        let all: Vec<_> = (10..400).map(|s| far(&usual, &[0., 10.], s as f32).0).collect();
        assert!(all.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn the_overlay_has_what_the_installer_starts() {
        let mut files = vec![];
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(OVERLAY));
        for e in tar.entries().unwrap() {
            let mut e = e.unwrap();
            let name = e.path().unwrap().to_string_lossy().into_owned();
            let mut text = vec![];
            std::io::Read::read_to_end(&mut e, &mut text).unwrap();
            assert!(!name.ends_with(".sh") || !text.contains(&b'\r'), "{name}");
            files.push(name);
        }
        for name in ["etc/.default_boot_services", "etc/runlevels/default/local", "etc/local.d/microman.start", "usr/share/microman/alpine/build.sh", "usr/share/microman/debian/build.sh", "usr/share/microman/arch/cachyos.txt", "usr/share/microman/files/etc/nftables.conf"] {
            assert!(files.iter().any(|f| f == name), "{name} is missing");
        }
    }
}
