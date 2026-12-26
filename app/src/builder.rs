//! Makes the ready-made systems on this PC, from what their own projects
//! publish. A hidden VM starts Alpine's official ISO file, and that installs
//! the system on an empty disk (image/live). So nothing of Alpine or Debian
//! comes with this program.

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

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
    pub icon: &'static str,
    /// The size of its disk.
    pub gb: u64,
    /// Free space that making it needs for a while.
    pub room: u64,
    pub server: &'static str,
    tools: &'static str,
    memory: u64,
}

pub const ALPINE: &str = "alpine";
pub const DEBIAN: &str = "debian-13";

pub const KINDS: [Kind; 2] = [
    Kind { id: DEBIAN, name: "Debian 13 with LXQt", icon: "monitor", gb: store::IMAGE_GB, room: 16, server: "https://deb.debian.org/debian", tools: "debootstrap debian-archive-keyring wget", memory: 4096 },
    Kind { id: ALPINE, name: "Alpine Linux for terminals", icon: "terminal", gb: 16, room: 2, server: "https://dl-cdn.alpinelinux.org/alpine", tools: "grub grub-bios", memory: 1024 },
];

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
#[derive(Default)]
pub struct Build {
    pub step: Mutex<String>,
    /// Of the ISO file.
    pub download: Progress,
    pub stop: AtomicBool,
}

impl Build {
    pub fn say(&self, step: &str) {
        *self.step.lock().unwrap() = step.to_owned();
    }
}

/// What the start script and the build scripts are for Alpine's installer (build.rs).
const OVERLAY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/overlay.tar.gz"));

/// `servers`: of Alpine and of Debian.
pub fn make(kind: &Kind, images: &Path, iso: &Path, servers: [&str; 2], build: &Build) -> Result<()> {
    servers.iter().try_for_each(|s| check_server(s))?;
    let place = images.join(format!("making-{}", kind.id));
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
    build.say("Starting");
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
    let what = if kind.id == ALPINE { "alpine" } else { "debian" };
    let job = format!(
        "WHAT={what}\nTOOLS='{}'\nSERVER='{}'\nMIRROR='{}'\nADDRESS={}/{}\nGATEWAY={}\nADDRESS6={}/{}\nGATEWAY6={}\n",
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
    let console = place.join("logs").join("console.log");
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
                if let Some(step) = steps().last().filter(|s| *s != "done" && *s != "failed") {
                    build.say(step);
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
        for name in ["etc/.default_boot_services", "etc/runlevels/default/local", "etc/local.d/microman.start", "usr/share/microman/alpine/build.sh", "usr/share/microman/debian/build.sh", "usr/share/microman/files/etc/nftables.conf"] {
            assert!(files.iter().any(|f| f == name), "{name} is missing");
        }
    }
}
