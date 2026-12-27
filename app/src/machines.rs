//! The VMs in the window: what is in their folders, what is being done to them,
//! and the connection to the process of each running one (see `runner`).

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone as _};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::*;
use serde_json::{Value, json};
use uds_windows::UnixStream;

use crate::disk::{Key, Tool};
use crate::live::Live;
use crate::runner::{RUN, Start, State, Status, traffic_files};
use crate::settings::{Schedule, Settings, data_folder};
use crate::store::{self, First, Saved, System};
use crate::template::{Mode, Vm};
use crate::{Microman, Page, backup, clone, folder, hardware};

pub struct Snapshot {
    pub label: String,
    pub file: PathBuf,
}

pub struct Backup {
    pub time: DateTime<Local>,
    pub bytes: u64,
    pub file: PathBuf,
}

pub struct Machine {
    /// As chosen in the window. `Microman::keep_changes` writes it down.
    pub vm: Vm,
    pub starred: bool,
    /// As in vm.json.
    pub saved: Saved,
    /// Its process is there, though the system in it may still be starting.
    pub running: bool,
    pub status: Status,
    /// What is being done to it while it is shut down.
    pub busy: String,
    pub error: String,
    pub snapshots: Vec<Snapshot>,
    pub backups: Vec<Backup>,
    /// How many of its disk files can be read without a key, and of how many.
    pub plain: (usize, usize),
    /// Bytes of its own disk file, and of all its files.
    pub own: u64,
    pub files: u64,
    /// Its serial port, to read and to type in.
    pub console: Option<Entity<crate::term::Terminal>>,
    link: Option<Link>,
    /// Told to its process: the keyboard is in the VM.
    focus: bool,
}

impl Machine {
    fn new(saved: Saved) -> Self {
        Machine {
            vm: saved.vm.clone(),
            starred: saved.starred,
            saved,
            running: false,
            status: Status::default(),
            busy: String::new(),
            error: String::new(),
            snapshots: vec![],
            backups: vec![],
            plain: (0, 0),
            own: 0,
            files: 0,
            console: None,
            link: None,
            focus: false,
        }
    }

    /// What is in it, for people.
    pub fn system(&self, library: &crate::template::Library) -> String {
        match library.system(&self.vm.system) {
            _ if !self.saved.installed.is_empty() => self.saved.installed.clone(),
            Some(system) => system.name.clone(),
            None => self.vm.system.clone(),
        }
    }

    /// The system in it is up, so it can be asked to do things.
    pub fn ready(&self) -> bool {
        self.runs() && !self.vm.is_iso()
    }

    /// A guest agent answers in a VM that was installed from an ISO file.
    pub fn has_agent(&self) -> bool {
        self.running && self.vm.is_iso() && !self.status.agent.is_empty()
    }

    pub fn runs(&self) -> bool {
        self.running && self.status.state == State::Running
    }

    pub fn state(&self) -> String {
        match self.status.state {
            _ if !self.busy.is_empty() => self.busy.clone(),
            _ if !self.running => "Shut down".into(),
            State::Starting => "Starting".into(),
            State::Stopping => "Shutting down".into(),
            State::Restarting => "Restarting".into(),
            State::Paused => "Paused".into(),
            State::Running if self.status.task.is_empty() => "Running".into(),
            State::Running => self.status.task.clone(),
        }
    }

    pub fn problem(&self) -> &str {
        if self.running { &self.status.error } else { &self.error }
    }

    pub fn updated(&self) -> String {
        match Local.timestamp_opt(self.saved.updated, 0).single().filter(|_| self.saved.updated > 0) {
            Some(t) => when(t),
            None => "Not yet".into(),
        }
    }
}

/// The connection to a VM's process.
struct Link {
    to: UnixStream,
    next: std::cell::Cell<u64>,
}

impl Link {
    fn send(&self, mut request: Value) {
        self.next.set(self.next.get() + 1);
        request["id"] = self.next.get().into();
        // If it is gone, the reader finds out.
        let _ = (&self.to).write_all(format!("{request}\n").as_bytes());
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.to.shutdown(std::net::Shutdown::Both);
    }
}

/// The engine and the image with Debian.
#[derive(Clone)]
pub enum Engine {
    Ready,
    /// Being unpacked, in percent.
    Installing(Arc<AtomicU8>),
    Missing(String),
}

/// One line of the activity page.
#[derive(Clone)]
pub struct Event {
    pub time: i64,
    pub vm: String,
    pub kind: String,
    pub target: String,
    pub detail: String,
    pub blocked: bool,
    pub unlisted: bool,
}

pub fn when(t: DateTime<Local>) -> String {
    let days = (Local::now().date_naive() - t.date_naive()).num_days();
    match days {
        0 => t.format("Today %H:%M").to_string(),
        1 => t.format("Yesterday %H:%M").to_string(),
        2..=300 => t.format("%-d %b %H:%M").to_string(),
        _ => t.format("%-d %b %Y").to_string(),
    }
}

pub fn size(bytes: u64) -> String {
    match bytes as f64 / 1e6 {
        mb if mb >= 1000. => format!("{:.1} GB", mb / 1000.),
        mb if mb >= 10. => format!("{mb:.0} MB"),
        mb => format!("{mb:.1} MB"),
    }
}

const STAMP: &str = "%Y-%m-%d %H%M%S";

/// Reads the time at the start of a snapshot's name, and what follows.
fn stamp(name: &str) -> Option<(DateTime<Local>, &str)> {
    let time = NaiveDateTime::parse_from_str(name.get(..17)?, STAMP).ok()?;
    Some((Local.from_local_datetime(&time).earliest()?, name[17..].trim_start()))
}

fn list(folder: &Path, extension: &str) -> Vec<(String, PathBuf, u64)> {
    let files = fs::read_dir(folder).into_iter().flatten().filter_map(|e| {
        let e = e.ok()?;
        let path = e.path();
        let good = path.extension()? == extension;
        good.then(|| Some((path.file_stem()?.to_str()?.to_owned(), path.clone(), e.metadata().ok()?.len())))?
    });
    let mut files: Vec<_> = files.collect();
    // The names start with the time: newest first.
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files
}

fn snapshots_of(place: &Path) -> Vec<(Snapshot, u64)> {
    let label = |name: &str| match stamp(name) {
        Some((t, "")) => when(t),
        Some((t, more)) => format!("{}, {more}", when(t)),
        None => name.to_owned(),
    };
    list(&place.join("snapshots"), "qcow2").into_iter().map(|(n, file, size)| (Snapshot { label: label(&n), file }, size)).collect()
}

pub fn backups_of(folder: &Path, name: &str) -> Vec<Backup> {
    let files = list(folder, "zip").into_iter().filter_map(|(n, file, bytes)| {
        let (time, "") = stamp(n.strip_prefix(name)?.strip_prefix(' ')?)? else { return None };
        Some(Backup { time, bytes, file })
    });
    files.collect()
}

/// The last lines of a VM's traffic log, newest first.
fn traffic(vm: &str, place: &Path) -> Vec<Event> {
    const ENOUGH: u64 = 256 << 10;
    let mut out = vec![];
    for file in traffic_files(place).iter().rev().take(2) {
        let Ok(mut f) = fs::File::open(file) else { continue };
        let start = f.metadata().map_or(0, |m| m.len()).saturating_sub(ENOUGH);
        let mut bytes = vec![];
        if f.seek(SeekFrom::Start(start)).and_then(|_| f.read_to_end(&mut bytes)).is_err() {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        out.extend(text.lines().rev().filter_map(|l| serde_json::from_str::<crate::net::Event>(l).ok()).map(|e| Event {
            time: e.time,
            vm: vm.to_owned(),
            kind: e.kind,
            target: e.target,
            unlisted: e.detail.starts_with(crate::net::UNLISTED),
            detail: e.detail,
            blocked: e.blocked,
        }));
    }
    out
}

/// Deletes a VM's own files. Anything else in its folder stays.
fn remove(place: &Path) -> Result<()> {
    for (_, file, _) in list(&place.join("snapshots"), "qcow2").into_iter().chain(list(place, "qcow2")) {
        clone::protect(&file, false)?;
        fs::remove_file(&file).with_context(|| file.display().to_string())?;
    }
    crate::uefi::remove(place);
    for file in ["vm.json", crate::vault::FILE, "in-use", "disk.converting"] {
        let _ = fs::remove_file(place.join(file));
    }
    for folder in ["logs", "clipboard"] {
        let _ = fs::remove_dir_all(place.join(folder));
    }
    let _ = fs::remove_dir(place.join("snapshots"));
    let _ = fs::remove_dir(place);
    Ok(())
}

fn copy_all(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let (e, name) = e.map(|e| (e.path(), e.file_name()))?;
        if name == "in-use" {
            continue;
        }
        if e.is_dir() { copy_all(&e, &to.join(name))? } else { let _: u64 = fs::copy(&e, to.join(name)).with_context(|| e.display().to_string())?; }
    }
    Ok(())
}

/// Commands that make a VM someone else than what it was copied from. They
/// count from its next start, because the running desktop knows the old name.
fn identity(vm: &Vm) -> First {
    // Alpine has no desktop, so its name counts at once.
    let id = if vm.system == crate::builder::ALPINE { "; hostname -F /etc/hostname" } else { "; rm -f /etc/machine-id /var/lib/dbus/machine-id; systemd-machine-id-setup; ln -sf /etc/machine-id /var/lib/dbus/machine-id" };
    let name = hostname(&vm.name);
    First { run: name.run + id, ..name }
}

/// Lets go of a VM's folder, so that it can be moved.
pub fn remove_link(w: &mut Work) {
    w.held = None;
}

/// The name that the system in a VM calls itself, from its next start.
pub fn hostname(name: &str) -> First {
    let plain: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let plain = plain.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let host = if plain.is_empty() { "vm".to_owned() } else { plain.chars().take(60).collect() };
    First {
        root: true,
        run: format!(
            "echo {host} > /etc/hostname; sed -i '/^127.0.1.1/d' /etc/hosts; echo '127.0.1.1 {host}' >> /etc/hosts"
        ),
    }
}

/// What work on a stopped VM gets. While it lives, the VM cannot start.
pub struct Work {
    pub place: PathBuf,
    key: Option<Key>,
    program: PathBuf,
    held: Option<fs::File>,
}

impl Work {
    pub fn tool(&self) -> Tool<'_> {
        Tool { program: &self.program, key: self.key.as_ref() }
    }

    pub fn disk(&self) -> PathBuf {
        self.place.join("disk.qcow2")
    }
}

/// Starts the VM's process and connects to it.
pub fn launch(place: &Path, start: Start) -> Result<UnixStream> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(RUN).arg(place).creation_flags(0x0800_0000); // no console window
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let line = zeroize::Zeroizing::new(serde_json::to_string(&start)? + "\n");
    child.stdin.take().context("no way to talk to it")?.write_all(line.as_bytes())?;
    let mut said = String::new();
    BufReader::new(child.stdout.take().context("no way to hear it")?).read_line(&mut said)?;
    let said: Value = serde_json::from_str(&said).context("its process ended at once")?;
    if let Some(e) = said["error"].as_str() {
        bail!("{e}");
    }
    Ok(UnixStream::connect(store::run_folder(place).join("vm.sock"))?)
}

fn listen(stream: &UnixStream) -> Result<UnboundedReceiver<Value>> {
    let (tell, news) = unbounded();
    let from = BufReader::new(stream.try_clone()?);
    std::thread::spawn(move || {
        for line in from.lines() {
            let Some(m) = line.ok().and_then(|l| serde_json::from_str(&l).ok()) else { break };
            if tell.unbounded_send(m).is_err() {
                break;
            }
        }
    });
    Ok(news)
}

impl Microman {
    /// Something to tell the user, also when no window is at hand.
    pub fn say(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.notices.push(text.into());
        cx.notify();
    }

    pub fn at(&self, name: &str) -> Option<usize> {
        self.machines.iter().position(|m| m.vm.name == name)
    }

    // ---- what is on the disk

    /// Reads the VMs that are not in the list yet, and finds the running ones.
    pub fn read_machines(&mut self, cx: &mut Context<Self>) {
        for place in store::folders(&self.settings) {
            let Some(name) = place.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            if self.machines.iter().any(|m| m.vm.name.eq_ignore_ascii_case(&name)) || name.eq_ignore_ascii_case(crate::credentials::STORE) {
                continue;
            }
            match Saved::load(&place) {
                Ok(saved) => self.add(saved, &place, cx),
                Err(e) => self.say(format!("{name}: {e:#}"), cx),
            }
        }
    }

    /// The folder's name is the VM's name, also after someone changed it.
    fn add(&mut self, mut saved: Saved, place: &Path, cx: &mut Context<Self>) {
        let name = place.file_name().unwrap_or_default().to_string_lossy().into_owned();
        saved.vm.name = name.clone();
        let parent = place.parent().unwrap_or(place);
        saved.vm.folder = if parent == self.settings.vm_folder { String::new() } else { parent.display().to_string() };
        self.machines.push(Machine::new(saved));
        self.locks.add(&name, place);
        self.look(&name);
        let socket = store::run_folder(place).join("vm.sock");
        if socket.exists()
            && let Ok(stream) = UnixStream::connect(socket)
        {
            self.join(&name, stream, cx);
        }
    }

    /// Reads what else is in a VM's folder, and its backups.
    pub fn look(&mut self, name: &str) {
        let Some(i) = self.at(name) else { return };
        let place = self.place(&self.machines[i].vm);
        let snapshots = snapshots_of(&place);
        let backups = backups_of(&self.settings.backup_folder, name);
        let files = || std::iter::once(place.join("disk.qcow2")).chain(crate::drives::files(&place)).chain(snapshots.iter().map(|(s, _)| s.file.clone())).filter(|f| f.exists());
        // Looks at the files themselves, not at what the settings say.
        let plain = files().filter(|f| !crate::disk::is_encrypted(f).unwrap_or(false)).count();
        let plain = (plain + crate::tpm::files(&place).iter().filter(|f| crate::tpm::is_plain(f)).count(), files().count() + crate::tpm::files(&place).len());
        let m = &mut self.machines[i];
        m.plain = plain;
        m.own = place.join("disk.qcow2").metadata().map_or(0, |d| d.len());
        m.files = m.own + crate::drives::files(&place).iter().filter_map(|f| f.metadata().ok()).map(|f| f.len()).sum::<u64>() + snapshots.iter().map(|(_, size)| size).sum::<u64>();
        m.snapshots = snapshots.into_iter().map(|(s, _)| s).collect();
        m.backups = backups;
        if m.busy.is_empty()
            && let Ok(mut saved) = Saved::load(&place)
        {
            (saved.vm.name, saved.vm.folder) = (m.saved.vm.name.clone(), m.saved.vm.folder.clone());
            // Its process may have made the disk larger, or finished an installation.
            // What the user is changing right now stays.
            macro_rules! follow {
                ($($what:ident)*) => { $(if m.vm.$what == m.saved.vm.$what { m.vm.$what = saved.vm.$what.clone(); })* };
            }
            follow!(disk virtio dvd dvd2);
            m.saved = saved;
        }
    }

    /// VMs outside the usual folder have to be remembered.
    pub fn remember_places(&mut self, cx: &mut Context<Self>) {
        let usual = self.settings.vm_folder.clone();
        let away: Vec<_> = self.machines.iter().map(|m| self.place(&m.vm)).filter(|p| p.parent() != Some(&usual)).collect();
        let before = self.settings.other_vms.len();
        for place in away {
            if !self.settings.other_vms.contains(&place) {
                self.settings.other_vms.push(place);
            }
        }
        if self.settings.other_vms.len() != before {
            self.save_settings(cx);
        }
    }

    pub fn save_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.settings.save(&data_folder()) {
            self.say(format!("The settings could not be saved: {e}"), cx);
        }
    }

    /// Existing VMs stay where they are when the folder for new ones changes.
    pub fn change_folders(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings)) {
        let places: Vec<_> = self.machines.iter().map(|m| self.place(&m.vm)).collect();
        f(&mut self.settings);
        for (m, place) in self.machines.iter_mut().zip(places) {
            let parent = place.parent().unwrap_or(&place);
            let folder = if parent == self.settings.vm_folder { String::new() } else { parent.display().to_string() };
            m.vm.folder.clone_from(&folder);
            m.saved.vm.folder = folder;
        }
        if self.settings.set_up {
            self.remember_places(cx);
            self.save_settings(cx);
            self.read_machines(cx);
            self.prepare(cx);
        }
    }

    // ---- the engine and the image

    /// Unpacks what this program brings, if that is new.
    pub fn prepare(&mut self, cx: &mut Context<Self>) {
        if matches!(self.engine, Engine::Installing(_)) {
            return;
        }
        let images = self.settings.image_folder.clone();
        let percent = Arc::new(AtomicU8::new(0));
        self.engine = Engine::Installing(percent.clone());
        let work = cx.background_executor().spawn(async move {
            if store::needs_install(&images)? {
                store::install(&images, &|done, all| percent.store((done * 100 / all.max(1)) as u8, Relaxed))?;
            }
            anyhow::Ok(())
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.engine = match result {
                    Ok(()) => Engine::Ready,
                    // An older one still works.
                    Err(e) if System::installed(&this.settings.image_folder).is_some() => {
                        this.say(format!("The newer VM engine could not be unpacked: {e:#}"), cx);
                        Engine::Ready
                    }
                    Err(e) => Engine::Missing(format!("{e:#}")),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ---- what this version can do

    /// Why a VM like this cannot be made or started yet.
    pub fn unavailable(&self, vm: &Vm) -> Option<String> {
        if vm.is_iso() {
            for dvd in [&vm.dvd, &vm.dvd2] {
                if let Err(e) = self.iso_file(dvd) {
                    return Some(e);
                }
            }
        } else if vm.uefi {
            return Some("Ready-made systems start with BIOS. UEFI is for what you install from an ISO file.".into());
        } else if !crate::builder::desktops(&vm.system).any(|d| d == vm.desktop) {
            return Some("This version runs Debian 13 with LXQt, KDE Plasma or COSMIC, CachyOS with KDE Plasma or COSMIC, Ubuntu, Omarchy, and what you install from an ISO file.".into());
        }
        if let Err(e) = vm.homes() {
            return Some(format!("Its addresses: {e:#}."));
        }
        let limited = |id: &String| self.library.network(id).is_some_and(|n| n.mode == Mode::Limited);
        (!vm.networks.iter().all(limited)).then(|| "Only the Limited network works in this version.".into())
    }

    // ---- running

    pub fn start(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(i) = self.at(name) else { return };
        let m = &self.machines[i];
        if m.running || self.locked(name) {
            return;
        }
        let place = self.place(&m.vm);
        let refused = match &self.engine {
            _ if m.vm.master => Some("A master template does not run.".into()),
            _ if !m.busy.is_empty() => Some(format!("Wait until this is done: {}.", m.busy)),
            _ if self.locks.working(name) => Some("Its disk is being encrypted or decrypted.".into()),
            Engine::Missing(e) => Some(e.clone()),
            Engine::Installing(_) => Some("The VM engine is still being unpacked.".into()),
            Engine::Ready => self.unavailable(&m.vm).or_else(|| hardware::problem(&m.vm, self.host)),
        };
        if let Some(why) = refused {
            return self.say(format!("{name} cannot start. {why}"), cx);
        }
        let start = Start { key: self.locks.key(name).map(Key::hex), images: self.settings.image_folder.clone() };
        let m = &mut self.machines[i];
        (m.running, m.status, m.error) = (true, Status::default(), String::new());
        cx.notify();
        let work = cx.background_executor().spawn(async move { launch(&place, start) });
        let name = name.to_owned();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(stream) => this.join(&name, stream, cx),
                Err(e) => {
                    if let Some(i) = this.at(&name) {
                        (this.machines[i].running, this.machines[i].error) = (false, format!("{e:#}"));
                    }
                    this.say(format!("{name} did not start: {e:#}"), cx);
                }
            });
        })
        .detach();
    }

    /// Follows a VM's process until it ends.
    fn join(&mut self, name: &str, stream: UnixStream, cx: &mut Context<Self>) {
        let (Some(i), Ok(mut news)) = (self.at(name), listen(&stream)) else { return };
        let screen = store::run_folder(&self.place(&self.machines[i].vm)).join("screen.sock");
        self.live.retain(|(n, _)| n != name);
        self.live.push((name.to_owned(), cx.new(|cx| Live::new(screen, cx))));
        let link = Link { to: stream, next: Default::default() };
        link.send(json!({ "op": "watch" }));
        let log = self.place(&self.machines[i].vm).join("logs").join("console.log");
        let line = store::run_folder(&self.place(&self.machines[i].vm)).join("serial.sock");
        let console = Some(cx.new(|cx| crate::term::Terminal::new(crate::console::follow(log, Some(line)), cx)));
        self.tiles.console.retain(|(n, _)| n != name);
        let m = &mut self.machines[i];
        m.console = console;
        (m.running, m.link, m.focus) = (true, Some(link), false);
        let name = name.to_owned();
        cx.spawn(async move |this, cx| {
            while let Some(m) = news.next().await {
                if this.update(cx, |this, cx| this.hear(&name, m, cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| this.gone(&name, cx));
        })
        .detach();
        cx.notify();
    }

    fn hear(&mut self, name: &str, news: Value, cx: &mut Context<Self>) {
        let Some(i) = self.at(name) else { return };
        if let Ok(status) = serde_json::from_value::<Status>(news["status"].clone()) {
            let done = !self.machines[i].status.task.is_empty() && status.task.is_empty();
            self.machines[i].status = status;
            if done {
                self.look(name);
            }
            cx.notify();
        } else if news["saved"] == true {
            self.look(name);
            cx.notify();
        } else if let Some(e) = news["over"].as_str() {
            self.machines[i].error = e.to_owned();
            self.say(format!("{name}: {e}"), cx);
        } else if let Some(text) = news["notice"].as_str().or(news["error"].as_str()) {
            self.say(format!("{name}: {text}"), cx);
        }
    }

    fn gone(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(i) = self.at(name) else { return };
        let m = &mut self.machines[i];
        (m.running, m.link, m.focus, m.status, m.console) = (false, None, false, Status::default(), None);
        self.live.retain(|(n, _)| n != name);
        self.histories.remove(name);
        self.picked.retain(|n| n != name);
        self.look(name);
        self.check(cx);
    }

    /// Asks a running VM's process for something.
    pub fn ask_vm(&mut self, name: &str, request: Value, cx: &mut Context<Self>) {
        if self.locked(name) {
            return;
        }
        if let Some(link) = self.machine(name).and_then(|m| m.link.as_ref()) {
            link.send(request);
        }
        cx.notify();
    }

    /// Tells each VM's process whether the keyboard is in it. Only then may
    /// anything be copied.
    pub fn tell_focus(&mut self, cx: &mut Context<Self>) {
        for (name, live) in &self.live {
            let on = live.read(cx).has_keyboard();
            if let Some(m) = self.machines.iter_mut().find(|m| m.vm.name == *name)
                && m.focus != on
                && let Some(link) = &m.link
            {
                link.send(json!({ "op": "focus", "on": on }));
                m.focus = on;
            }
        }
        cx.notify();
    }

    // ---- changes

    /// Writes down what was changed in the window.
    pub fn keep_changes(&mut self, cx: &mut Context<Self>) {
        for i in 0..self.machines.len() {
            let m = &self.machines[i];
            if !m.busy.is_empty() || m.vm == m.saved.vm && m.starred == m.saved.starred {
                continue;
            }
            let (name, place) = (m.vm.name.clone(), self.place(&m.saved.vm));
            let (mut vm, starred, old) = (m.vm.clone(), m.starred, m.saved.vm.clone());
            let grow = vm.disk;
            if grow != old.disk {
                vm.disk = old.disk;
                if m.running || grow < old.disk {
                    self.machines[i].vm.disk = old.disk;
                    let why = if grow < old.disk { "A disk cannot be made smaller" } else { "Shut it down to make its disk larger" };
                    self.say(format!("{name}: {why}."), cx);
                }
            }
            if vm.folder != old.folder {
                // That takes moving it.
                (vm.folder, self.machines[i].vm.folder) = (old.folder.clone(), old.folder.clone());
                self.say(format!("{name}: move it from its page."), cx);
            }
            // Its first start is over, so only what comes with new apps is run.
            let more = store::first(&self.library, &Vm { bootstrap: vec![], ..vm.clone() }, &old.apps);
            let (entries, apps) = (store::entries(&self.library, &vm.system), vm.apps != old.apps);
            let written = more.and_then(|more| {
                Saved::change(&place, |s| {
                    (s.vm, s.starred) = (vm, starred);
                    if apps {
                        s.first.extend(more);
                        s.entries = entries;
                    }
                })
            });
            match written {
                Ok(saved) => {
                    self.machines[i].saved = saved;
                    self.ask_vm(&name, json!({ "op": "reload" }), cx);
                }
                Err(e) => {
                    self.machines[i].vm = old;
                    self.machines[i].starred = self.machines[i].saved.starred;
                    self.say(format!("{name} was not changed: {e:#}"), cx);
                    continue;
                }
            }
            if self.machines[i].vm.disk > self.machines[i].saved.vm.disk {
                self.work(&name, "Making its disk larger", cx, move |w| {
                    w.tool().grow(&w.disk(), grow)?;
                    Saved::change(&w.place, |s| s.vm.disk = grow)
                }, |this, name, result, _| {
                    let Some(i) = this.at(name) else { return };
                    if result.is_err() {
                        this.machines[i].vm.disk = this.machines[i].saved.vm.disk;
                    }
                });
            }
        }
    }

    /// Changes what is not part of a template: copying, sharing, sound.
    pub fn adjust(&mut self, name: &str, cx: &mut Context<Self>, f: impl FnOnce(&mut Saved)) {
        let Some(i) = self.at(name).filter(|_| !self.locked(name)) else { return };
        let place = self.place(&self.machines[i].vm);
        match Saved::change(&place, f) {
            Ok(saved) => {
                self.machines[i].saved = saved;
                self.ask_vm(name, json!({ "op": "reload" }), cx);
            }
            Err(e) => self.say(format!("{name} was not changed: {e:#}"), cx),
        }
    }

    /// Does something to a stopped VM in the background. `done` runs when it
    /// ended, well or not.
    pub fn work<T: Send + 'static>(
        &mut self,
        name: &str,
        text: &str,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Work) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, &str, Result<T>, &mut Context<Self>) + 'static,
    ) {
        let Some(i) = self.at(name) else { return };
        let Some(system) = System::installed(&self.settings.image_folder) else {
            return self.say("Debian and the VM engine are not unpacked yet.", cx);
        };
        let m = &self.machines[i];
        if m.running || !m.busy.is_empty() || self.locks.working(name) {
            return self.say(format!("Shut down {name} first, or wait until it is free."), cx);
        }
        let mut work = Work {
            place: self.place(&m.vm),
            key: self.locks.key(name).cloned(),
            program: system.program(&self.settings.image_folder, "qemu-img"),
            held: None,
        };
        self.machines[i].busy = text.to_owned();
        cx.notify();
        let (name, text) = (name.to_owned(), text.to_owned());
        let run = cx.background_executor().spawn(async move {
            work.held = Some(store::hold(&work.place)?);
            f(&mut work)
        });
        cx.spawn(async move |this, cx| {
            let result = run.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(i) = this.at(&name) {
                    this.machines[i].busy.clear();
                }
                if let Err(e) = &result {
                    this.say(format!("{name}. {text} failed: {e:#}"), cx);
                }
                this.look(&name);
                done(this, &name, result, cx);
                this.check(cx);
            });
        })
        .detach();
    }

    // ---- making and removing

    /// Makes a VM. Several are made one after the other, because a template
    /// may make a master and its clones at once.
    pub fn make(&mut self, vm: Vm, cx: &mut Context<Self>) {
        self.to_make.push_back(vm);
        self.make_next(cx);
    }

    pub fn make_next(&mut self, cx: &mut Context<Self>) {
        if self.making {
            return;
        }
        // One whose system or master is not here yet waits, and lets others pass.
        let waits = |vm: &Vm| self.system_missing(vm) || self.to_make.iter().any(|v| !vm.clone_of.is_empty() && v.name == vm.clone_of);
        let next = self.to_make.iter().position(|vm| !waits(vm));
        let wanted: Vec<_> = self.to_make.iter().filter(|vm| self.system_missing(vm) && self.unavailable(vm).is_none()).map(|vm| vm.image().to_owned()).collect();
        wanted.iter().for_each(|system| self.get_system(system, cx));
        let next = next.or_else(|| self.to_make.iter().position(|vm| self.system_missing(vm) && self.unavailable(vm).is_some()));
        let Some(vm) = next.and_then(|n| self.to_make.remove(n)) else { return };
        let name = vm.name.clone();
        if let Err(e) = self.begin_making(vm, cx) {
            self.say(format!("{name} was not made: {e:#}"), cx);
            self.make_next(cx);
        }
    }

    fn begin_making(&mut self, mut vm: Vm, cx: &mut Context<Self>) -> Result<()> {
        if let Some(why) = self.unavailable(&vm) {
            bail!("{why}");
        }
        let images = self.settings.image_folder.clone();
        let system = System::installed(&images).context("the VM engine is still being unpacked")?;
        for dvd in [&mut vm.dvd, &mut vm.dvd2] {
            *dvd = self.iso_file(dvd).map_err(anyhow::Error::msg)?;
        }
        let iso = vm.is_iso();
        let place = self.place(&vm);
        ensure!(folder::check(&self.folder_for(&vm), true).problem.is_none(), "{} cannot hold VMs", self.folder_for(&vm).display());
        ensure!(fs::read_dir(&place).map_or(true, |mut d| d.next().is_none()), "{} already holds something", place.display());
        let source = match vm.clone_of.as_str() {
            "" => None,
            from => {
                let m = self.machine(from).with_context(|| format!("{from} is not there"))?;
                ensure!(!self.locked(from), "{from} is locked");
                ensure!(!m.running && m.busy.is_empty() && !self.locks.working(from), "shut down {from} first, or wait until it is free");
                Some((self.place(&m.vm), m.vm.master, m.saved.clone()))
            }
        };
        let mut saved = Saved {
            keyboard: self.settings.keyboard.clone(),
            entries: store::entries(&self.library, &vm.system),
            created: chrono::Utc::now().timestamp(),
            ..Saved::default()
        };
        saved.share.folder = self.settings.main_folder.join("Shared").join(&vm.name);
        // What its source did not get to do yet comes along.
        let has = source.as_ref().map(|(.., s)| s.vm.apps.clone()).unwrap_or_default();
        if let Some((.., s)) = &source {
            (saved.synced, saved.first, saved.updated) = (s.synced.clone(), s.first.clone(), s.updated);
            (saved.keyboard, saved.plain_graphics, saved.vulkan) = (s.keyboard.clone(), s.plain_graphics, s.vulkan);
            (saved.to_vm, saved.from_vm) = (s.to_vm, s.from_vm);
            // The copy has the same login, but is a new VM to cloud-init.
            (saved.given, saved.secret) = (store::Given { cloud_init: String::new(), problems: String::new(), ..s.given.clone() }, s.secret.clone());
        }
        if iso {
            // Nothing of ours is in there to do anything.
            (saved.first, saved.synced) = (vec![], Some(vec![]));
        } else {
            if vm.system == crate::builder::ALPINE {
                (saved.synced, saved.entries) = (Some(vec![]), vec![]);
            }
            saved.first.insert(0, identity(&vm));
            saved.first.extend(store::first(&self.library, &vm, &has)?);
        }
        // The image is this large, and a disk cannot be made smaller.
        vm.disk = vm.disk.max(source.as_ref().map_or(crate::sizes::limits(&vm.system).1, |(.., s)| s.vm.disk));
        if let Some(secret) = self.new_secret.take() {
            saved.secret = secret;
        }
        if let Some(on) = self.make_3d.remove(&vm.name) {
            saved.set_3d(on);
        }
        if self.make_auto.remove(&vm.name) {
            // An empty disk starts nothing, so the DVD is next. Later the disk does.
            (saved.auto, vm.boot) = (crate::windows::BEGIN.into(), vec!["disk".into(), "dvd".into()]);
        }
        saved.vm = vm.clone();
        fs::create_dir_all(&place)?;
        self.protect_copy(&vm.clone_of, &vm.name, place.clone())?;
        self.machines.push(Machine { busy: "Being made".into(), ..Machine::new(saved.clone()) });
        self.remember_places(cx);
        self.making = true;
        cx.notify();
        let image = store::images(&images).get(vm.image()).map(|i| images.join(&i.file));
        let (key, program, name) = (self.locks.key(&vm.name).cloned(), system.program(&images, "qemu-img"), vm.name.clone());
        let source_name = vm.clone_of.clone();
        let made = place.clone();
        let run = cx.background_executor().spawn(async move {
            let tool = Tool { program: &program, key: key.as_ref() };
            let result = (|| {
                let mut _source = None;
                let below = match &source {
                    None if iso => {
                        let _held = store::hold(&made)?;
                        tool.blank(&made.join("disk.qcow2"), saved.vm.disk)?;
                        return saved.save(&made);
                    }
                    None => image.context("the system it starts from is not on this PC")?,
                    Some((from, master, _)) => {
                        _source = Some(store::hold(from)?);
                        let disk = from.join("disk.qcow2");
                        if *master {
                            disk
                        } else {
                            let kept = from.join("snapshots").join(format!("{} for {name}.qcow2", Local::now().format(STAMP)));
                            clone::snapshot(tool, &disk, &kept)?;
                            crate::uefi::keep(from, &kept)?;
                            kept
                        }
                    }
                };
                let _held = store::hold(&made)?;
                // What to start from comes along. The TPM does not: it is what
                // tells one VM from another.
                if let Some((from, ..)) = &source
                    && from.join(crate::uefi::FILE).exists()
                {
                    fs::copy(from.join(crate::uefi::FILE), made.join(crate::uefi::FILE))?;
                }
                clone::clone(tool, &below, &made.join("disk.qcow2"))?;
                tool.grow(&made.join("disk.qcow2"), saved.vm.disk)?;
                // Last, because it makes the folder a VM.
                saved.save(&made)
            })();
            if result.is_err() {
                let _ = remove(&made);
            }
            result
        });
        cx.spawn(async move |this, cx| {
            let result = run.await;
            let _ = this.update(cx, |this, cx| {
                this.making = false;
                match result {
                    Ok(()) => {
                        if let Some(i) = this.at(&vm.name) {
                            this.machines[i].busy.clear();
                        }
                        this.look(&vm.name);
                        this.look(&source_name);
                    }
                    Err(e) => {
                        this.say(format!("{} was not made: {e:#}", vm.name), cx);
                        this.drop_machine(&vm.name, cx);
                    }
                }
                this.check(cx);
                this.make_next(cx);
            });
        })
        .detach();
        Ok(())
    }

    /// Takes a VM off the list.
    fn drop_machine(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(i) = self.at(name) else { return };
        let place = self.place(&self.machines[i].vm);
        self.machines.remove(i);
        self.picked.retain(|n| n != name);
        self.forget_lock(name);
        self.forget_for_programs(name);
        self.settings.placed.remove(&crate::places::vm_key(name));
        self.save_settings(cx);
        if self.settings.other_vms.contains(&place) {
            self.settings.other_vms.retain(|p| *p != place);
            self.save_settings(cx);
        }
        self.page = match self.page {
            Page::Vm(p) if p == i => Page::Overview,
            Page::Vm(p) if p > i => Page::Vm(p - 1),
            page => page,
        };
        cx.notify();
    }

    pub fn delete(&mut self, name: &str, cx: &mut Context<Self>) {
        if !self.clones(name).is_empty() || self.locked(name) {
            return;
        }
        self.work(name, "Deleting it", cx, |w| {
            w.held = None;
            remove(&w.place)
        }, |this, name, result, cx| {
            if result.is_ok() {
                this.drop_machine(name, cx);
            }
        });
    }

    /// Moves a VM's files to another folder, also on another drive.
    pub fn move_to(&mut self, name: &str, folder: String, cx: &mut Context<Self>) {
        let to = PathBuf::from(&folder).join(name);
        if let Some(why) = folder::check(Path::new(&folder), true).problem {
            return self.say(format!("{name} stays where it is. {why}."), cx);
        }
        if self.locked(name) || !self.clones(name).is_empty() || self.machine(name).is_some_and(|m| self.place(&m.vm) == to) {
            return;
        }
        let new = to.clone();
        self.work(name, "Moving it", cx, move |w| {
            ensure!(!new.exists(), "{} already exists", new.display());
            let below = clone::below(w.tool(), &w.place)?;
            w.held = None;
            if fs::rename(&w.place, &new).is_err() {
                if let Err(e) = copy_all(&w.place, &new) {
                    let _ = remove(&new);
                    return Err(e);
                }
                clone::rejoin(w.tool(), &new, &below)?;
                return remove(&w.place);
            }
            clone::rejoin(w.tool(), &new, &below)
        }, move |this, name, _, cx| {
            // It may have been moved although the last step failed.
            let Some(i) = this.at(name).filter(|_| to.join("vm.json").exists()) else { return };
            let old = this.place(&this.machines[i].vm);
            this.settings.other_vms.retain(|p| *p != old);
            let folder = if Path::new(&folder) == this.settings.vm_folder { String::new() } else { folder };
            this.machines[i].vm.folder.clone_from(&folder);
            this.machines[i].saved.vm.folder = folder;
            this.locks.moved(name, &to);
            this.remember_places(cx);
            this.save_settings(cx);
            this.look(name);
        });
    }

    // ---- snapshots and backups

    pub fn snapshot(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.locked(name) {
            return;
        }
        self.work(name, "Taking a snapshot", cx, |w| {
            let kept = w.place.join("snapshots").join(format!("{}.qcow2", Local::now().format(STAMP)));
            clone::snapshot(w.tool(), &w.disk(), &kept)?;
            crate::uefi::keep(&w.place, &kept)
        }, |_, _, _, _| ());
    }

    pub fn go_back(&mut self, name: &str, file: PathBuf, cx: &mut Context<Self>) {
        if self.locked(name) {
            return;
        }
        self.work(name, "Going back", cx, move |w| {
            let new = w.place.join("disk.new.qcow2");
            let _ = fs::remove_file(&new);
            clone::clone(w.tool(), &file, &new)?;
            fs::rename(new, w.disk())?;
            crate::uefi::bring_back(&w.place, &file)
        }, |this, name, result, cx| {
            if result.is_ok() {
                // What was installed after the snapshot has to be checked again.
                this.adjust(name, cx, |s| {
                    (s.synced, s.given.unsure) = (None, true);
                    // The system may be from before it knew of its other drives.
                    if !s.vm.is_iso() {
                        s.first.extend(s.drives.iter().map(|d| crate::drives::mount(d, false)));
                    }
                });
                this.say(format!("{name} is back as it was"), cx);
            }
        });
    }

    pub fn back_up(&mut self, name: String, cx: &mut Context<Self>) {
        if self.locked(&name) {
            return;
        }
        if self.backing_up.is_some() {
            return self.say("Another backup is running", cx);
        }
        let folder = self.settings.backup_folder.clone();
        let own = name.clone();
        self.work(&name, "Backing up", cx, move |w| backup::create(w.tool(), &w.place, &own, &folder), |this, name, result, _| {
            this.backing_up = None;
            let kept = this.settings.backups_kept as usize;
            if result.is_ok()
                && let Some(i) = this.at(name)
            {
                for old in this.machines[i].backups.iter().skip(kept) {
                    let _ = fs::remove_file(&old.file);
                }
                this.look(name);
            }
        });
        if self.machine(&name).is_some_and(|m| m.busy == "Backing up") {
            self.backing_up = Some(name);
        }
    }

    /// Makes a new VM from a backup file.
    pub fn restore(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        let stem = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        // Without the time at the end.
        let name = stem.len().checked_sub(18).filter(|n| stem.is_char_boundary(*n) && stamp(&stem[*n + 1..]).is_some()).map_or(&stem[..], |n| &stem[..n]);
        let name = self.free_name(&format!("{name} restored"));
        let place = self.settings.vm_folder.join(&name);
        self.say(format!("Restoring {name}"), cx);
        let to = place.clone();
        let run = cx.background_executor().spawn(async move {
            fs::create_dir_all(to.parent().context("no folder")?)?;
            backup::restore(&file, &to)?;
            // It holds the whole disk, so it needs no master.
            Saved::change(&to, |s| (s.vm.clone_of, s.vm.master, s.vm.folder, s.starred) = (String::new(), false, String::new(), false))
        });
        cx.spawn(async move |this, cx| {
            let result = run.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(saved) => {
                    this.add(saved, &place, cx);
                    this.check(cx);
                    this.go(Page::Vm(this.machines.len() - 1), cx);
                }
                Err(e) => this.say(format!("The backup was not restored: {e:#}"), cx),
            });
        })
        .detach();
    }

    /// Backs up one VM that is due and shut down.
    pub fn back_up_due(&mut self, cx: &mut Context<Self>) {
        let days = match self.settings.backup_schedule {
            Schedule::Off => return,
            Schedule::Daily => 1,
            Schedule::Weekly => 7,
        };
        if self.backing_up.is_some() || !matches!(self.engine, Engine::Ready) {
            return;
        }
        let due = self.machines.iter().find(|m| {
            let changed = self.place(&m.vm).join("disk.qcow2").metadata().and_then(|d| d.modified()).ok().map(DateTime::<Local>::from);
            let new = |b: &Backup| Local::now() - b.time < chrono::Duration::days(days) || changed.is_none_or(|c| c < b.time);
            !m.running && m.busy.is_empty() && !self.locked(&m.vm.name) && !self.locks.working(&m.vm.name) && changed.is_some() && !m.backups.first().is_some_and(new)
        });
        if let Some(name) = due.map(|m| m.vm.name.clone()) {
            self.back_up(name, cx);
        }
    }

    // ---- the traffic log

    pub fn read_events(&mut self, cx: &mut Context<Self>) {
        let vms: Vec<_> = self.machines.iter().filter(|m| !self.locked(&m.vm.name)).map(|m| (m.vm.name.clone(), self.place(&m.vm))).collect();
        let read = cx.background_executor().spawn(async move {
            let mut all: Vec<_> = vms.iter().flat_map(|(name, place)| traffic(name, place)).collect();
            all.sort_by_key(|e| std::cmp::Reverse(e.time));
            all
        });
        cx.spawn(async move |this, cx| {
            let events = read.await;
            let _ = this.update(cx, |this, cx| {
                this.events = events;
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs once a second.
    pub fn tick(&mut self, cx: &mut Context<Self>) {
        self.seconds += 1;
        self.keep_files(cx);
        self.keep_terminals(cx);
        if matches!(self.page, Page::Activity) || matches!(self.page, Page::Networks) && self.network_tab == 2 {
            self.read_events(cx);
        }
        if self.seconds % 5 == 0 && self.page == Page::Activity {
            self.read_stats(cx);
        }
        if self.seconds % 5 == 0 {
            for i in 0..self.machines.len() {
                if self.machines[i].running || !self.machines[i].busy.is_empty() {
                    let place = self.place(&self.machines[i].vm);
                    let own = place.join("disk.qcow2").metadata().map_or(0, |d| d.len());
                    let m = &mut self.machines[i];
                    m.files = (m.files + own).saturating_sub(m.own);
                    m.own = own;
                }
            }
        }
        if self.seconds % 60 == 30 {
            self.back_up_due(cx);
        }
        if matches!(self.engine, Engine::Installing(_)) || self.machines.iter().any(|m| !m.busy.is_empty()) {
            cx.notify();
        }
    }

    /// Follows the keyboard as it goes into and out of VMs.
    pub fn follow_keyboard(&mut self, cx: &mut Context<Self>) {
        let (tell, mut changes) = unbounded();
        crate::input::tell(tell);
        let (full, mut asked) = unbounded();
        crate::input::tell_full(full);
        cx.spawn(async move |this, cx| {
            while asked.next().await.is_some() {
                let this = this.clone();
                cx.update(|cx| {
                    if let Some(window) = cx.active_window() {
                        let _ = window.update(cx, |_, window, cx| this.update(cx, |this, cx| this.fullscreen_here(true, window, cx)));
                    }
                });
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while changes.next().await.is_some() {
                if this.update(cx, |this, cx| this.tell_focus(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}

/// How often the window looks at what goes on by itself.
pub const SECOND: Duration = Duration::from_secs(1);

#[cfg(test)]
mod tests {
    use super::{backups_of, clone, fs, identity, remove, snapshots_of};

    #[test]
    fn names_of_snapshots_and_backups_are_read() {
        let d = std::env::temp_dir().join(format!("microman-look-{}", std::process::id()));
        fs::create_dir_all(d.join("snapshots")).unwrap();
        for f in ["snapshots/2020-01-02 030405.qcow2", "snapshots/2020-01-03 030405 for PAW ö.qcow2", "snapshots/x.txt"] {
            fs::write(d.join(f), "12345").unwrap();
        }
        let labels: Vec<_> = snapshots_of(&d).into_iter().map(|(s, _)| s.label).collect();
        assert_eq!(labels, ["3 Jan 2020, for PAW ö", "2 Jan 2020"]);
        for f in ["PAW 2020-01-02 030405.zip", "PAW 2 2020-01-02 030405.zip", "PAW 2020-01-04 030405.zip", "PAW notes.zip"] {
            fs::write(d.join(f), "").unwrap();
        }
        let days: Vec<_> = backups_of(&d, "PAW").iter().map(|b| b.time.format("%d").to_string()).collect();
        assert_eq!(days, ["04", "02"]);
        assert_eq!(backups_of(&d, "PAW 2").len(), 1);

        // Deleting a VM leaves what is not its own.
        clone::protect(&d.join("snapshots/2020-01-02 030405.qcow2"), true).unwrap();
        fs::write(d.join("vm.json"), "{}").unwrap();
        remove(&d).unwrap();
        assert!(snapshots_of(&d).is_empty() && !d.join("vm.json").exists());
        assert!(d.join("snapshots/x.txt").exists() && d.join("PAW notes.zip").exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_name_cannot_add_a_command() {
        let named = |name: &str| crate::template::Vm { name: name.into(), ..Default::default() };
        let run = identity(&named("PAW $(reboot); 'Ö' & co")).run;
        assert!(run.starts_with("echo paw-reboot-co > /etc/hostname;"), "{run}");
        // No program could open a window on a desktop whose name changes.
        assert!(!run.contains("; hostname "), "{run}");
        assert!(identity(&named("åäö")).run.starts_with("echo vm > "));
    }
}
