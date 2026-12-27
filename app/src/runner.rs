//! The process that runs one VM: `<this program> --run-vm FOLDER`.
//!
//! Each VM has its own, so two VMs share neither a network, nor a clipboard,
//! nor a crash. It goes on when the window is closed or updated. The window
//! reaches it through a socket: a request per line, answers and news per line.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uds_windows::UnixStream;

use crate::bridge::{self, Bridge};
use crate::disk::{Key, Service};
use crate::engine::{self, Job, Peer, Qmp};
use crate::guest::Guest;
use crate::net::{self, Traffic};
use crate::template::{Home, MAX_ADAPTERS};
use crate::settings::{Settings, data_folder};
use crate::store::{self, Saved, System};
use crate::template::USER;
use crate::tpm::{self, Tpm};

pub const RUN: &str = "--run-vm";
const NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Starting,
    Running,
    Stopping,
    Restarting,
    /// It waits, because Windows could not write to its disk.
    Paused,
}

/// GB and MB per second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stats {
    pub cpu: f64,
    pub memory: f64,
    pub disk: [f64; 2],
    pub net: [[f64; 2]; MAX_ADAPTERS],
    /// Zero while not known.
    pub disk_used: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub state: State,
    /// What the VM is busy with.
    pub task: String,
    pub error: String,
    pub gpu: bool,
    /// The system in a VM that was installed from an ISO file, if it has the
    /// QEMU guest agent.
    pub agent: String,
    /// The VM wants to be started again after an update.
    pub restart: bool,
    /// Where the USB devices it has are plugged in.
    pub usb: Vec<String>,
    pub stats: Stats,
}

struct Live {
    status: Status,
    guest: Arc<Guest>,
    qmp: Option<Arc<Qmp>>,
    /// Shutting down was asked for, so it does not start again.
    ending: bool,
    /// Restarting was asked for: when it has shut down, it starts again.
    again: bool,
    engine: Option<OwnedHandle>,
    /// Gives the engine its disks.
    disks: Option<Arc<Service>>,
    /// Processors and MB of memory it has now.
    has: (u64, u64),
}

/// Asks Linux how many bytes of memory and disk are in use.
const USED: &str = "awk '/MemTotal/{t=$2}/MemAvailable/{print (t-$2)*1024}' /proc/meminfo; df -B1 --output=used / | tail -1";

fn numbers(text: &str) -> VecDeque<f64> {
    text.split_whitespace().filter_map(|n| n.parse().ok()).collect()
}

struct Runner {
    folder: PathBuf,
    run: PathBuf,
    key: Option<Key>,
    system: (System, PathBuf),
    live: Mutex<Live>,
    /// Apps and updates go one at a time.
    working: Mutex<()>,
    bridge: Arc<Bridge>,
    allow: Arc<Mutex<Option<Vec<crate::firewall::Rule>>>>,
    traffic: [Arc<Traffic>; MAX_ADAPTERS],
    peer: Arc<Peer>,
    agent: Arc<crate::agent::Agent>,
    tpm: Mutex<Option<Arc<Tpm>>>,
    /// What is in the two DVD drives.
    dvds: Mutex<[String; 2]>,
    /// Bytes of memory and disk in use, as a guest agent says.
    used: Mutex<VecDeque<f64>>,
    watchers: Mutex<Vec<(u64, Sender<Value>)>>,
    /// USB devices in the VM, and the connections to them.
    usb: Mutex<Vec<(String, std::net::TcpStream)>>,
    plugged: AtomicU64,
    log: Arc<Log>,
    over: AtomicBool,
}

struct Log(Mutex<File>);

impl Log {
    fn say(&self, text: &str) {
        let _ = writeln!(self.0.lock().unwrap(), "{} {text}", chrono::Local::now().format("%F %T"));
    }
}

/// Whether Windows lets us run VMs. The library is there only when the feature is.
fn hypervisor() -> bool {
    use windows_sys::Win32::{Foundation::FreeLibrary, System::LibraryLoader::*};
    type Ask = unsafe extern "system" fn(i32, *mut u32, u32, *mut u32) -> i32;
    // SAFETY: only from Windows' own folder. The function is called as Windows
    // describes it: 0 asks for a BOOL, whether the hypervisor runs.
    unsafe {
        let library = LoadLibraryExW(windows_sys::core::w!("WinHvPlatform.dll"), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if library.is_null() {
            return false;
        }
        let (mut runs, mut size) = (0u32, 0u32);
        let known = GetProcAddress(library, windows_sys::s!("WHvGetCapability")).is_some_and(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, Ask>(f)(0, &mut runs, 4, &mut size) >= 0);
        FreeLibrary(library);
        known && runs != 0
    }
}

/// The first line on standard input.
#[derive(Serialize, Deserialize)]
pub struct Start {
    /// Of the disk, in hex.
    pub key: Option<String>,
    pub images: PathBuf,
}

fn key_from(text: &str) -> Result<Key> {
    let mut key = Key::new();
    ensure!(text.len() == 64 && text.is_ascii(), "no key");
    for (i, b) in key.0.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)?;
    }
    Ok(key)
}

fn append(file: &Path) -> Result<File> {
    if file.metadata().is_ok_and(|m| m.len() > 5 << 20) {
        let _ = fs::rename(file, file.with_extension("old.log"));
    }
    Ok(OpenOptions::new().create(true).append(true).open(file)?)
}

fn tail(file: &Path) -> String {
    let text = String::from_utf8_lossy(&fs::read(file).unwrap_or_default()).into_owned();
    let last: Vec<_> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let last = last[last.len().saturating_sub(3)..].join(" ");
    if last.is_empty() { "the engine gave no reason".into() } else { last }
}

/// Tells the VM its addresses, and its own firewall which gateways to let through.
fn network_request(homes: &[Home], search: &str) -> Value {
    let list = |ips: Vec<String>| format!("elements = {{ {} }}", ips.join(", "));
    let rules = include_str!("../../image/files/etc/nftables.conf")
        .replace("\r\n", "\n")
        .replace("elements = { 10.77.77.1 }", &list(homes.iter().map(|h| h.gateway.to_string()).collect()))
        .replace("elements = { fd77:77:77::1 }", &list(homes.iter().map(|h| h.gateway6.to_string()).collect()));
    let adapter = |(n, home): (usize, &Home)| {
        let mut a = json!(home);
        a["mac"] = engine::mac(n).into();
        a
    };
    json!({ "op": "network", "adapters": homes.iter().enumerate().map(adapter).collect::<Vec<_>>(), "search": search, "rules": rules })
}

/// The traffic log: a file per day, kept as long as the settings say.
pub fn traffic_files(folder: &Path) -> Vec<PathBuf> {
    let files = fs::read_dir(folder.join("logs")).into_iter().flatten().filter_map(|e| Some(e.ok()?.path()));
    let mut files: Vec<_> = files.filter(|f| f.file_name().is_some_and(|n| n.to_string_lossy().starts_with("traffic-"))).collect();
    files.sort();
    files
}

fn traffic_log(folder: PathBuf, days: u32) -> impl Fn(net::Event) + Send + Sync {
    let (tell, events) = channel::<net::Event>();
    std::thread::spawn(move || {
        let (mut day, mut out) = (String::new(), None);
        for e in events {
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            if today != day {
                let oldest = (chrono::Local::now() - chrono::Duration::days(days.into())).format("traffic-%Y-%m-%d.jsonl").to_string();
                for old in traffic_files(&folder).iter().filter(|f| f.file_name().is_some_and(|n| *n < *oldest)) {
                    let _ = fs::remove_file(old);
                }
                let oldest = (chrono::Local::now() - chrono::Duration::days(days.into())).format("stats-%Y-%m-%d.json").to_string();
                for old in fs::read_dir(folder.join("logs")).into_iter().flatten().flatten() {
                    let name = old.file_name();
                    if name.to_string_lossy().starts_with("stats-2") && *name < *oldest {
                        let _ = fs::remove_file(old.path());
                    }
                }
                out = append(&folder.join("logs").join(format!("traffic-{today}.jsonl"))).ok();
                day = today;
            }
            if let (Some(out), Ok(line)) = (&mut out, serde_json::to_string(&e)) {
                let _ = writeln!(out, "{line}");
            }
        }
    });
    move |e| drop(tell.send(e))
}

/// Runs the VM until it is shut down.
pub fn run(folder: &Path) -> Result<()> {
    let mut line = zeroize::Zeroizing::new(String::new());
    std::io::stdin().read_line(&mut line)?;
    let start: Start = serde_json::from_str(&line)?;
    let key = start.key.map(zeroize::Zeroizing::new).map(|k| key_from(&k)).transpose()?;
    let folder = fs::canonicalize(folder).context("there is no such VM")?;
    let folder = PathBuf::from(folder.to_string_lossy().trim_start_matches(r"\\?\"));
    let _held = store::hold(&folder)?;
    let saved = Saved::load(&folder)?;
    ensure!(!saved.vm.master, "a master does not run");
    ensure!(hypervisor(), "Windows Hypervisor Platform is turned off. Turn it on under \"Turn Windows features on or off\", then restart the PC");
    let settings = Settings::load(&data_folder());
    let system = System::installed(&start.images).context("the VM engine is not installed")?;
    let run = store::run_folder(&folder);
    fs::create_dir_all(&run)?;
    fs::create_dir_all(folder.join("logs"))?;
    let log = Arc::new(Log(Mutex::new(append(&folder.join("logs").join("vm.log"))?)));
    let (tell, options) = (log.clone(), clip_options(&saved));
    let runner = Arc::new(Runner {
        live: Mutex::new(Live { status: Status::default(), guest: Arc::default(), qmp: None, ending: false, again: false, engine: None, disks: None, has: (0, 0) }),
        working: Mutex::default(),
        bridge: Bridge::new(folder.join("clipboard"), options, move |t| tell.say(&t)),
        allow: Arc::new(Mutex::new(saved.vm.allow.clone())),
        traffic: Default::default(),
        peer: Arc::default(),
        agent: Arc::default(),
        tpm: Mutex::default(),
        dvds: Mutex::default(),
        used: Mutex::default(),
        watchers: Mutex::default(),
        usb: Mutex::default(),
        plugged: AtomicU64::default(),
        over: AtomicBool::new(false),
        system: (system, start.images),
        folder,
        run,
        key,
        log,
    });
    let r = runner.clone();
    engine::door(&runner.run.join("control.sock"), runner.peer.clone(), move |s| {
        let guest = r.live.lock().unwrap().guest.clone();
        guest.serve(s);
    })?;
    let r = runner.clone();
    engine::door(&runner.run.join("bridge.sock"), runner.peer.clone(), move |s| drop(r.bridge.serve(s)))?;
    let agent = runner.agent.clone();
    engine::door(&runner.run.join("agent.sock"), runner.peer.clone(), move |s| agent.serve(s))?;
    for (name, control) in [("tpm.sock", true), ("tpm-data.sock", false)] {
        let r = runner.clone();
        engine::door(&runner.run.join(name), runner.peer.clone(), move |s| {
            let Some(tpm) = r.tpm.lock().unwrap().clone() else { return };
            if let Err(e) = if control { tpm.control(&s) } else { tpm.commands(&s) } {
                r.log.say(&format!("the TPM: {e:#}"));
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        })?;
    }
    let book = Arc::new(net::stats::Book::new(runner.folder.join("logs")));
    let log = {
        let (keep, r) = (traffic_log(runner.folder.clone(), settings.log_days), runner.clone());
        let tell = move |e: net::Event| {
            if e.kind == net::ALERT {
                r.tell(json!({ "notice": format!("Suspicious traffic to {}. {}", e.target, e.detail) }));
            }
            keep(e);
        };
        net::Log::new(tell, runner.allow.clone(), book.clone())
    };
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(5));
            book.save();
        }
    });
    let dns: Vec<_> = if saved.vm.dns.is_empty() { &saved.dns } else { &saved.vm.dns }.iter().copied().filter(|ip| !net::policy::is_local(*ip)).collect();
    for (n, home) in saved.vm.homes()?.into_iter().enumerate() {
        let options = net::Options { home, dns: dns.clone(), lookup: net::policy::windows_route, log: log.clone(), traffic: runner.traffic[n].clone(), dhcp: saved.vm.is_iso().then(|| saved.vm.search.trim().into()) };
        engine::door(&runner.run.join(format!("net{n}.sock")), runner.peer.clone(), move |s| drop(net::serve(s, options.clone())))?;
    }

    let listener = engine::listen(&runner.run.join("vm.sock"))?;
    let r = runner.clone();
    std::thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            let r = r.clone();
            std::thread::spawn(move || r.serve(stream));
        }
    });
    let r = runner.clone();
    std::thread::spawn(move || r.watch());
    let r = runner.clone();
    std::thread::spawn(move || r.clipboard());
    let r = runner.clone();
    std::thread::spawn(move || r.windows_ends());
    // The window can connect now.
    println!("{}", json!({ "ok": true }));
    let result = runner.run_engine();
    if let Err(e) = &result {
        runner.log.say(&format!("{e:#}"));
        runner.set(|s| s.error = format!("{e:#}"));
    }
    runner.over.store(true, Relaxed);
    runner.tell(json!({ "over": result.as_ref().err().map(|e| format!("{e:#}")) }));
    std::thread::sleep(Duration::from_millis(300));
    let _ = fs::remove_dir_all(&runner.run);
    let _ = fs::remove_dir_all(runner.folder.join("clipboard"));
    result
}

fn clip_options(saved: &Saved) -> bridge::Options {
    bridge::Options { layout: saved.keyboard.clone(), to_vm: saved.to_vm, from_vm: saved.from_vm }
}

/// The engine refused, perhaps because of what this PC does not have.
#[derive(Debug)]
struct NotStarted(String);
impl std::fmt::Display for NotStarted {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for NotStarted {}

/// Why the engine ended.
#[derive(Default)]
struct End {
    reset: AtomicBool,
}

impl Runner {
    fn set(&self, f: impl FnOnce(&mut Status)) {
        let status = {
            let mut live = self.live.lock().unwrap();
            let before = live.status.clone();
            f(&mut live.status);
            if live.status == before {
                return;
            }
            live.status.clone()
        };
        self.tell(json!({ "status": status }));
    }

    fn tell(&self, news: Value) {
        self.watchers.lock().unwrap().retain(|(_, w)| w.send(news.clone()).is_ok());
    }

    // ---- the engine

    fn run_engine(self: &Arc<Self>) -> Result<()> {
        let mut gpu = !Saved::load(&self.folder)?.plain_graphics;
        let mut sound = true;
        loop {
            let started = Instant::now();
            let again = match self.run_once(gpu, sound) {
                Err(e) if e.is::<NotStarted>() && started.elapsed() < Duration::from_secs(30) && (gpu || sound) => {
                    // A PC without sound, or graphics that do not work.
                    let text = format!("{e:#}").to_lowercase();
                    if sound && (text.contains("audio") || text.contains("dsound")) || !gpu {
                        sound = false;
                    } else {
                        gpu = false;
                    }
                    self.log.say(&format!("trying again (graphics card: {gpu}, sound: {sound}) after: {e:#}"));
                    true
                }
                other => other?,
            };
            let mut live = self.live.lock().unwrap();
            if !again || live.ending {
                return Ok(());
            }
            live.guest = Arc::default();
            live.status = Status::default();
            let status = live.status.clone();
            drop(live);
            self.tell(json!({ "status": status }));
        }
    }

    /// True: the VM asked to start again.
    fn run_once(self: &Arc<Self>, gpu: bool, sound: bool) -> Result<bool> {
        let saved = Saved::load(&self.folder)?;
        if saved.share.on {
            store::check_share(&saved.share.folder)?;
            fs::create_dir_all(&saved.share.folder).context("the shared folder")?;
        }
        let dvds = [saved.vm.dvd.clone(), saved.vm.dvd2.clone()];
        if saved.vm.is_iso() {
            for dvd in dvds.iter().filter(|d| !d.is_empty()) {
                ensure!(Path::new(dvd).is_file(), "the ISO file {dvd} is not there. Choose another under Hardware, or take the DVD out");
            }
            *self.dvds.lock().unwrap() = dvds;
        }
        if saved.auto.is_empty() {
            crate::windows::clear(&self.folder);
        } else {
            crate::windows::prepare(&self.folder, &saved)?;
        }
        for old in ["engine.sock", "screen.sock", "serial.sock"] {
            let _ = fs::remove_file(self.run.join(old));
        }
        let program = self.system.0.program(&self.system.1, "qemu-system-x86_64");
        // The one before ends first, so that only one writes the file.
        *self.tpm.lock().unwrap() = None;
        if saved.vm.uefi {
            ensure!(program.with_file_name("share").join("uefi-x64.fd").is_file(), "this VM engine has no UEFI firmware");
            crate::uefi::prepare(&self.folder, saved.vm.secure_boot)?;
        }
        if saved.vm.tpm {
            let log = File::create(self.folder.join("logs").join("tpm.log"))?;
            let tpm = Tpm::start(&program.with_file_name(format!("{}.exe", tpm::PROGRAM)), &self.folder, self.key.clone(), log)?;
            *self.tpm.lock().unwrap() = Some(Arc::new(tpm));
        }
        let disks = Arc::new(Service::new()?);
        let disk = disks.image(&self.folder.join("disk.qcow2"), self.key.as_ref(), true)?;
        let most = crate::drives::most(&saved.vm);
        ensure!(saved.drives.len() <= most, "with this virtual hardware it can have {most} more hard drives, and it has {}", saved.drives.len());
        let drives = saved.drives.iter().map(|d| {
            let file = self.folder.join(d.file());
            ensure!(file.is_file(), "its hard drive {} is not there: {}", d.number, file.display());
            Ok((d.number, disks.image(&file, self.key.as_ref(), true)?))
        });
        let drives = drives.collect::<Result<Vec<_>>>()?;
        let args = engine::arguments(&saved, &self.folder, &self.run, disk, drives, gpu, sound);
        let output = self.folder.join("logs").join("engine.log");
        let out = File::create(&output)?;
        self.log.say(&format!("starting (graphics card: {gpu})"));
        self.peer.set(None);
        let mut command = Command::new(&program);
        command.args(args).current_dir(program.parent().context("no folder")?).stdin(Stdio::null());
        command.stdout(out.try_clone()?).stderr(out).creation_flags(NO_WINDOW);
        let child = disks.start(&mut command)?;
        // Closing the job ends the engine, on every way out of here.
        let job = Job::new(&child)?;
        self.peer.set(Some(child.id()));
        let handle = std::os::windows::io::AsHandle::as_handle(&child).try_clone_to_owned()?;
        let child = Mutex::new(child);
        let (end, r) = (Arc::new(End::default()), self.clone());
        let ended = end.clone();
        let qmp = Qmp::connect(&self.run.join("engine.sock"), &child, move |name, data| match name {
            "SHUTDOWN" => ended.reset.store(matches!(data["reason"].as_str(), Some("guest-reset" | "host-qmp-system-reset")), Relaxed),
            "BLOCK_IO_ERROR" => r.set(|s| {
                s.state = State::Paused;
                s.error = "Windows could not write to the VM's disk. Make room on the drive, then choose Continue.".into();
            }),
            "RESUME" => r.set(|s| {
                if s.state == State::Paused {
                    (s.state, s.error) = (State::Running, String::new());
                }
            }),
            _ => {}
        });
        let qmp = match qmp {
            Ok(q) => Arc::new(q),
            Err(e) => {
                drop(job);
                let _ = child.lock().unwrap().wait();
                return Err(NotStarted(format!("the VM did not start ({e:#}): {}", tail(&output))).into());
            }
        };
        let guest = {
            let mut live = self.live.lock().unwrap();
            live.has = (saved.vm.cpus, saved.vm.memory);
            (live.qmp, live.engine, live.disks) = (Some(qmp), Some(handle), Some(disks.clone()));
            live.status.gpu = gpu && (!saved.vm.is_iso() || saved.vm.virtio && saved.vm.os != "windows");
            live.guest.clone()
        };
        if saved.vm.usb && !saved.job && !saved.usb.is_empty() {
            let (r, own) = (self.clone(), saved.usb.clone());
            std::thread::spawn(move || r.plug_own(&own));
        }
        let r = self.clone();
        if saved.vm.is_iso() {
            // Nobody in there tells us when it is up.
            self.set(|s| s.state = State::Running);
            if saved.auto == crate::windows::BEGIN {
                let r = self.clone();
                std::thread::spawn(move || r.press_a_key());
            }
            std::thread::spawn(move || r.follow_agent(&guest));
        } else {
            std::thread::spawn(move || r.when_ready(&guest));
        }
        let code = wait(&child)?;
        drop(job);
        let (ending, again) = {
            let mut live = self.live.lock().unwrap();
            (live.qmp, live.engine, live.disks) = (None, None, None);
            (live.ending, std::mem::take(&mut live.again))
        };
        let again = again || end.reset.load(Relaxed);
        if again && saved.auto == crate::windows::BEGIN {
            Saved::change(&self.folder, |s| s.auto = crate::windows::GOES_ON.into())?;
        }
        // Its last words may still be on their way.
        std::thread::sleep(Duration::from_millis(100));
        self.log.say(&format!("the engine ended ({code}), start again: {again}"));
        ensure!(code == 0 || ending, "the VM stopped unexpectedly: {}", tail(&output));
        Ok(again)
    }

    /// The DVD of Windows starts only when a key is pressed.
    fn press_a_key(&self) {
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(500));
            let Ok(engine) = self.engine() else { return };
            let _ = engine.ask("send-key", json!({ "keys": [{ "type": "qcode", "data": "ret" }] }));
        }
    }

    /// Windows has installed itself, with the drivers: from now on it has the
    /// fast hardware, and the answers are gone.
    fn windows_ready(&self) -> Result<bool> {
        let (said, code) = self.agent.run(true, crate::windows::IS_READY, Duration::from_secs(30))?;
        if code != 0 {
            return Ok(false);
        }
        // 3010: they want a restart.
        let drivers = matches!(said.trim(), "0" | "3010");
        self.log.say(&format!("Windows is installed, drivers: {}", said.trim()));
        Saved::change(&self.folder, |s| {
            (s.auto, s.secret) = (String::new(), String::new());
            s.vm.virtio |= drivers;
            s.vm.dvd.clear();
            if drivers {
                s.vm.dvd2.clear();
            }
        })?;
        self.tell(json!({ "saved": true }));
        self.live.lock().unwrap().again = true;
        let _ = self.agent.run(true, "Restart-Computer -Force", Duration::from_secs(20));
        Ok(true)
    }

    /// As long as this engine runs.
    fn follow_agent(&self, guest: &Arc<Guest>) {
        self.used.lock().unwrap().clear();
        let mut asked = None::<Instant>;
        while !self.over.load(Relaxed) && Arc::ptr_eq(guest, &self.live.lock().unwrap().guest) {
            let system = self.agent.system().unwrap_or_default();
            let saved = Saved::load(&self.folder).unwrap_or_default();
            let auto = !saved.auto.is_empty();
            let known = !system.is_empty();
            if known && saved.vm.is_iso() && saved.installed != system && Saved::change(&self.folder, |s| s.installed.clone_from(&system)).is_ok() {
                self.tell(json!({ "saved": true }));
            }
            self.set(|s| {
                s.agent = system;
                s.task = if auto { "Installing Windows".into() } else { String::new() };
            });
            if auto && known && let Err(e) = self.windows_ready() {
                self.log.say(&format!("asking Windows how far it is: {e:#}"));
            }
            // Not often: each time starts a program in the VM.
            if known && !auto && !self.watchers.lock().unwrap().is_empty() && asked.is_none_or(|a| a.elapsed() > Duration::from_secs(30)) {
                asked = Some(Instant::now());
                let windows = saved.vm.os == "windows";
                let command = if windows { "$o = Get-CimInstance Win32_OperatingSystem; ($o.TotalVisibleMemorySize - $o.FreePhysicalMemory) * 1024; $d = Get-PSDrive $env:SystemDrive[0]; $d.Used" } else { USED };
                let numbers = numbers(&self.agent.run(windows, command, Duration::from_secs(20)).unwrap_or_default().0);
                if numbers.len() == 2 {
                    *self.used.lock().unwrap() = numbers;
                }
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    }

    /// Puts other DVDs into a running VM.
    fn change_dvds(&self, saved: &Saved) -> Result<()> {
        let mut now = self.dvds.lock().unwrap();
        for (n, dvd) in [&saved.vm.dvd, &saved.vm.dvd2].into_iter().enumerate() {
            if now[n] == *dvd {
                continue;
            }
            let (engine, drive) = (self.engine()?, format!("dvd{n}"));
            if dvd.is_empty() {
                engine.ask("eject", json!({ "id": drive, "force": true }))?;
            } else {
                ensure!(Path::new(dvd).is_file(), "the ISO file {dvd} is not there");
                engine.ask("blockdev-change-medium", json!({ "id": drive, "filename": dvd.replace('\\', "/"), "format": "raw", "read-only-mode": "read-only", "force": true }))?;
            }
            now[n].clone_from(dvd);
        }
        Ok(())
    }

    /// Gives a running system the processors and memory chosen for it. What
    /// cannot be done now is there from its next start.
    fn resize(&self, vm: &crate::template::Vm) -> Result<()> {
        let (cpus, memory) = {
            let live = self.live.lock().unwrap();
            if vm.is_iso() || live.has == (vm.cpus, vm.memory) || !live.guest.ready() {
                return Ok(());
            }
            live.has
        };
        let engine = self.engine()?;
        // Linux takes memory in pieces of this size.
        let more = vm.memory.saturating_sub(memory) / 128 * 128;
        if more > 0 {
            let id = format!("m{memory}");
            engine.ask("object-add", json!({ "qom-type": "memory-backend-ram", "id": id, "size": more << 20 })).context("the memory was not added")?;
            if let Err(e) = engine.ask("device_add", json!({ "driver": "pc-dimm", "id": format!("d{id}"), "memdev": id })) {
                let _ = engine.ask("object-del", json!({ "id": id }));
                return Err(e.context("the memory was not added"));
            }
            self.live.lock().unwrap().has.1 += more;
        }
        if vm.cpus != cpus {
            let all = engine.ask("query-hotpluggable-cpus", json!({}))?;
            let all = all.as_array().context("the VM engine did not tell its processors")?;
            let there = all.iter().filter(|c| c["qom-path"].is_string()).count() as u64;
            let mut free: Vec<_> = all.iter().filter(|c| !c["qom-path"].is_string()).collect();
            free.sort_by_key(|c| c["props"]["core-id"].as_u64());
            for c in free.into_iter().take(vm.cpus.saturating_sub(there) as usize) {
                let mut device = c["props"].clone();
                (device["driver"], device["id"]) = (c["type"].clone(), format!("cpu{}", device["core-id"]).into());
                engine.ask("device_add", device).context("the processors were not added")?;
            }
            // Those that are too many are not taken out but left unused.
            self.inside("Changing the processors", &format!(
                "for i in $(seq 50); do [ -e /sys/devices/system/cpu/cpu{0} ] && break; sleep 0.1; done; for c in /sys/devices/system/cpu/cpu[0-9]*; do n=${{c##*cpu}}; f=$c/online; [ -e $f ] || continue; if [ $n -lt {1} ]; then w=1; else w=0; fi; [ $(cat $f) = $w ] || echo $w > $f || exit 1; done",
                vm.cpus - 1, vm.cpus
            ))?;
            self.live.lock().unwrap().has.0 = vm.cpus;
        }
        if more > 0 {
            self.inside("Adding memory", "sleep 1; for m in /sys/devices/system/memory/memory*/state; do grep -q offline $m && echo online > $m; done; true")?;
        }
        if memory + more != vm.memory {
            self.tell(json!({ "notice": "the new amount of memory counts from its next start" }));
        }
        Ok(())
    }

    /// Makes a disk larger while the VM uses it. 0 is the system's own.
    fn grow(&self, number: u32, mb: u64) -> Result<()> {
        let saved = Saved::load(&self.folder)?;
        let had = match number {
            0 => saved.vm.disk,
            n => saved.drives.iter().find(|d| d.number == n).context("this drive is not there")?.size,
        };
        ensure!(mb > had, "a disk cannot be made smaller");
        let most = if number == 0 { crate::sizes::limits(&saved.vm.system).2 } else { 16 << 20 };
        ensure!(mb <= most, "that is too much");
        let node = if number == 0 { "d0".to_owned() } else { crate::drives::id(number) };
        self.engine()?.ask("block_resize", json!({ "node-name": node, "size": mb << 20 }))?;
        Saved::change(&self.folder, |s| match s.drives.iter_mut().find(|d| d.number == number) {
            Some(d) => d.size = mb,
            None => s.vm.disk = mb,
        })?;
        self.tell(json!({ "saved": true }));
        // Otherwise it does the same at its next start.
        if !saved.vm.is_iso() && self.live.lock().unwrap().guest.ready() {
            self.inside("Making the disk larger", &crate::drives::fill(number))?;
        }
        Ok(())
    }

    /// The devices that connect by themselves when the VM starts.
    fn plug_own(self: &Arc<Self>, own: &[crate::usb::Own]) {
        let session = crate::usb::session();
        for d in own.iter().filter(|d| d.wanted(&session)) {
            let mut left = 8;
            let why = loop {
                let now = crate::usb::list().map(|l| l.unwrap_or_default().into_iter().find(|n| n.instance == d.instance));
                let why = match now {
                    Ok(None) => "it is not plugged in".into(),
                    Ok(Some(n)) if !n.shared => "Windows has to allow it first. Connect it by hand once".into(),
                    // This VM may just have had it, before it started again.
                    Ok(Some(n)) if left > 0 && (n.taken || self.usb.lock().unwrap().iter().any(|(b, _)| *b == n.bus)) => {
                        left -= 1;
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                    Ok(Some(n)) => match self.plug(&n.bus, &n.name, &n.instance) {
                        Ok(()) => break None,
                        Err(e) => format!("{e:#}"),
                    },
                    Err(e) => format!("{e:#}"),
                };
                break Some(why);
            };
            if let Some(why) = why {
                self.log.say(&format!("USB device {} was not connected: {why}", d.name));
            }
        }
    }

    /// A USB device of this PC, from usbipd-win to the engine.
    fn plug(self: &Arc<Self>, bus: &str, name: &str, instance: &str) -> Result<()> {
        let plugged = bus;
        let saved = Saved::load(&self.folder)?;
        ensure!(saved.vm.usb, "add the device to this VM first");
        let engine = self.engine()?;
        ensure!(engine.ask("qom-get", json!({ "path": "/machine/peripheral/usb", "property": "realized" })).is_ok(), "it is the first USB device of this VM, and was added while the VM ran. Shut down and start the VM, and then connect it");
        {
            let has = self.usb.lock().unwrap();
            ensure!(has.iter().all(|(b, _)| b != bus), "it is in this VM already");
            ensure!(has.len() < crate::usb::MOST, "a VM can have {} USB devices", crate::usb::MOST);
        }
        let (remote, speed) = crate::usb::import(bus)?;
        let n = self.plugged.fetch_add(1, Relaxed);
        let (line, id, path) = (format!("usbline{n}"), format!("usb{n}"), self.run.join(format!("usb{n}.sock")));
        let listener = engine::listen(&path)?;
        let backend = json!({ "type": "socket", "data": { "addr": { "type": "unix", "data": { "path": path.to_string_lossy() } }, "server": false } });
        engine.ask("chardev-add", json!({ "id": line, "backend": backend }))?;
        let _ = fs::remove_file(&path);
        // The engine has connected by now, so this does not wait.
        let (stream, _) = listener.accept()?;
        ensure!(self.peer.is(&stream), "another program came in between");
        self.usb.lock().unwrap().push((bus.into(), remote.try_clone()?));
        self.set(|s| s.usb.push(bus.into()));
        self.log.say(&format!("USB device in: {bus} {name}"));
        let (r, bus, name) = (self.clone(), bus.to_owned(), name.to_owned());
        let (away, gone) = (line.clone(), id.clone());
        let e = engine.clone();
        std::thread::spawn(move || {
            crate::usb::carry(&remote, &stream);
            // Unplugged, disconnected, or the VM ended.
            let _ = e.ask("device_del", json!({ "id": gone }));
            let end = Instant::now() + Duration::from_secs(10);
            // Not when the whole engine is gone.
            while e.ask("query-status", json!({})).is_ok() && e.ask("chardev-remove", json!({ "id": away })).is_err() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(200));
            }
            r.usb.lock().unwrap().retain(|(b, _)| *b != bus);
            r.set(|s| s.usb.retain(|b| *b != bus));
            r.log.say(&format!("USB device out: {bus} {name}"));
        });
        if let Err(e) = engine.ask("device_add", json!({ "driver": "usb-far", "id": id, "bus": "usb.0", "chardev": line, "speed": speed })) {
            let _ = self.unplug(plugged);
            return Err(e);
        }
        Saved::change(&self.folder, |s| s.usb.iter_mut().filter(|d| d.instance == instance).for_each(|d| d.session = crate::usb::session()))?;
        Ok(())
    }

    fn unplug(&self, bus: &str) -> Result<()> {
        // What was written to a disk may still wait in the VM.
        let guest = self.live.lock().unwrap().guest.clone();
        if self.live.lock().unwrap().status.usb.iter().any(|b| b == bus) && guest.ready() {
            let _ = guest.run(true, "timeout 20 sync");
        }
        let has = self.usb.lock().unwrap();
        let (_, line) = has.iter().find(|(b, _)| b == bus).context("it is not in this VM")?;
        line.shutdown(std::net::Shutdown::Both).context("it could not be taken out")
    }

    fn inside(&self, task: &str, run: &str) -> Result<()> {
        self.work(task, |guest, out| {
            let (text, code) = guest.run(true, run)?;
            out(&text);
            ensure!(code == 0, "{}", text.trim());
            Ok(())
        })
    }

    fn add_drive(&self, mb: u64) -> Result<()> {
        let saved = Saved::load(&self.folder)?;
        ensure!(!saved.vm.is_iso() || saved.vm.virtio, "with the hardware this VM has, a drive is added while it is shut down");
        ensure!((1..=16 << 20).contains(&mb), "that is too much");
        let disks = self.live.lock().unwrap().disks.clone().context("the VM is not running")?;
        let engine = self.engine()?;
        let program = self.system.0.program(&self.system.1, "qemu-img");
        let drive = crate::drives::make(&crate::disk::Tool { program: &program, key: self.key.as_ref() }, &self.folder, mb)?;
        let file = self.folder.join(drive.file());
        let added = (|| {
            let (image, device) = engine::drive(drive.number, disks.image(&file, self.key.as_ref(), true)?);
            engine.ask("blockdev-add", image)?;
            if let Err(e) = engine.ask("device_add", device) {
                let _ = engine.ask("blockdev-del", json!({ "node-name": drive.id() }));
                return Err(e);
            }
            Saved::change(&self.folder, |s| crate::drives::has(s, &drive))
        })();
        if added.is_err() {
            let _ = fs::remove_file(&file);
        }
        added?;
        self.tell(json!({ "saved": true }));
        if self.live.lock().unwrap().guest.ready() { self.apps() } else { Ok(()) }
    }

    fn remove_drive(&self, number: u32) -> Result<()> {
        let saved = Saved::load(&self.folder)?;
        let drive = saved.drives.iter().find(|d| d.number == number).context("this drive is not there")?;
        // In another system nobody can say whether it is in use.
        ensure!(!saved.vm.is_iso(), "shut it down first, so that nothing on the drive is in use");
        ensure!(self.live.lock().unwrap().guest.ready(), "wait until it has started");
        self.inside("Taking out the drive", &crate::drives::let_go(number))?;
        let engine = self.engine()?;
        engine.ask("device_del", json!({ "id": format!("hd{number}") }))?;
        // It goes when the VM's system has let go of it.
        let end = Instant::now() + Duration::from_secs(15);
        while let Err(e) = engine.ask("blockdev-del", json!({ "node-name": drive.id() })) {
            ensure!(Instant::now() < end, "the VM did not let go of the drive: {e:#}");
            std::thread::sleep(Duration::from_millis(200));
        }
        Saved::change(&self.folder, |s| s.drives.retain(|d| d.number != number))?;
        self.tell(json!({ "saved": true }));
        if let Some(disks) = &self.live.lock().unwrap().disks {
            disks.close(&self.folder.join(drive.file()));
        }
        // The engine's connection to it may take a moment to end.
        let end = Instant::now() + Duration::from_secs(5);
        while fs::remove_file(self.folder.join(drive.file())).is_err() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
        }
        if !self.folder.join(drive.file()).exists() {
            return Ok(());
        }
        fs::remove_file(self.folder.join(drive.file())).context("the drive's file could not be deleted")
    }

    fn when_ready(self: &Arc<Self>, guest: &Arc<Guest>) {
        if !guest.wait(Duration::from_secs(3600)) || !Arc::ptr_eq(guest, &self.live.lock().unwrap().guest) {
            return;
        }
        self.log.say("the VM is ready");
        let system = Saved::load(&self.folder).map(|s| s.vm.system).unwrap_or_default();
        match guest.refresh(&system) {
            Ok(true) => self.log.say("our programs in the VM were updated"),
            Ok(false) => {}
            Err(e) => self.log.say(&format!("our programs in the VM: {e:#}")),
        }
        self.set(|s| if s.state == State::Starting { s.state = State::Running });
        let automatic = Settings::load(&data_folder()).update_vms;
        let how = if automatic { "enable" } else { "disable" };
        let _ = guest.run(true, &format!("systemctl {how} --now apt-daily.timer apt-daily-upgrade.timer compact-apps.timer"));
        // Only now, because the network's other end has it from the start on.
        let saved = Saved::load(&self.folder);
        if let Ok(saved) = saved.as_ref()
            && let Ok(homes) = saved.vm.homes()
            && !homes.is_empty()
        {
            let request = network_request(&homes, saved.vm.search.trim());
            let text = request.to_string();
            if text != saved.given.network || saved.given.unsure {
                let done = self.work("Setting its addresses", |guest, out| guest.ask(request, out).map(drop));
                if done.is_ok() {
                    self.gave(|g| g.network = text);
                }
            }
        }
        // It may have been changed while it started.
        if let Err(e) = Saved::load(&self.folder).and_then(|s| self.resize(&s.vm)) {
            self.log.say(&format!("its hardware was not changed: {e:#}"));
        }
        let _ = self.sync();
    }

    fn gave(&self, f: impl FnOnce(&mut store::Given)) {
        if let Err(e) = Saved::change(&self.folder, |s| f(&mut s.given)) {
            self.log.say(&format!("{e:#}"));
        }
        self.tell(json!({ "saved": true }));
    }

    /// The user name, the password, and whether they are asked for.
    fn login(&self) -> Result<()> {
        let saved = Saved::load(&self.folder)?;
        let (vm, given) = (&saved.vm, &saved.given);
        if vm.user == given.user && vm.ask == given.ask && saved.secret.is_empty() && !given.unsure {
            return Ok(());
        }
        self.work("Setting up the login", |guest, out| {
            let user = if vm.user.is_empty() { USER } else { &vm.user };
            let mut request = json!({ "op": "login", "user": user, "ask": vm.ask });
            if !saved.secret.is_empty() {
                request["password"] = crate::secret::open(&saved.secret)?.as_str().into();
            }
            guest.ask(request, out).map(drop)
        })?;
        Saved::change(&self.folder, |s| {
            // Unless there is a newer one already.
            if s.secret == saved.secret && !s.secret.is_empty() {
                s.secret.clear();
                s.given.password = true;
            }
            (s.given.user, s.given.ask) = (vm.user.clone(), vm.ask);
        })?;
        self.tell(json!({ "saved": true }));
        Ok(())
    }

    fn cloud_init(&self) -> Result<()> {
        let saved = Saved::load(&self.folder)?;
        let text = saved.vm.cloud_init;
        let unsure = saved.given.unsure;
        if text == saved.given.cloud_init && !unsure {
            return Ok(());
        }
        let mut problems = String::new();
        if !text.is_empty() {
            self.work("Running cloud-init", |guest, out| {
                let done = guest.ask(json!({ "op": "cloud-init", "user-data": text, "if-new": unsure }), out)?;
                problems = done["problems"].as_str().unwrap_or_default().to_owned();
                Ok(())
            })?;
        }
        self.gave(|g| (g.cloud_init, g.problems, g.unsure) = (text, problems, false));
        Ok(())
    }

    // ---- work in the VM

    fn work(&self, task: &str, f: impl FnOnce(&Guest, &mut dyn FnMut(&str)) -> Result<()>) -> Result<()> {
        let _turn = self.working.lock().unwrap();
        self.set(|s| (s.task, s.error) = (task.to_owned(), String::new()));
        let guest = self.live.lock().unwrap().guest.clone();
        let mut log = append(&self.folder.join("logs").join("apps.log"))?;
        let _ = writeln!(log, "=== {} {task}", chrono::Local::now().format("%F %T"));
        let result = f(&guest, &mut |text| drop(log.write_all(text.as_bytes())));
        let error = result.as_ref().err().map(|e| format!("{e:#}")).unwrap_or_default();
        let _ = writeln!(log, "{}", if error.is_empty() { "done" } else { &error });
        self.set(|s| (s.task, s.error) = (String::new(), error));
        result
    }

    /// Makes the VM match what was chosen for it.
    fn sync(&self) -> Result<()> {
        let login = self.login();
        self.apps()?;
        self.cloud_init()?;
        // The work after it has cleared this from the window.
        if let Err(e) = &login {
            self.set(|s| s.error = format!("The login was not changed: {e:#}"));
        }
        login
    }

    fn apps(&self) -> Result<()> {
        let saved = Saved::load(&self.folder)?;
        if let Some(request) = store::sync(&saved) {
            self.work("Setting up apps", |guest, out| guest.ask(request, out).map(drop))?;
            let mut has = saved.vm.apps.clone();
            has.sort();
            Saved::change(&self.folder, |s| s.synced = Some(has))?;
            self.tell(json!({ "saved": true }));
        }
        // One by one, so that it goes on where it was if the VM is shut down.
        while let Some(first) = Saved::load(&self.folder)?.first.into_iter().next() {
            self.work("Running first-start commands", |guest, out| {
                out(&format!("$ {}\n", first.run));
                let (text, code) = guest.run(first.root, &first.run)?;
                out(&text);
                ensure!(code == 0, "\"{}\" ended with {code}", first.run);
                Ok(())
            })?;
            Saved::change(&self.folder, |s| if s.first.first() == Some(&first) { s.first.remove(0); })?;
            self.tell(json!({ "saved": true }));
        }
        Ok(())
    }

    fn update(&self) -> Result<()> {
        self.work("Updating", |guest, out| {
            let done = guest.ask(json!({ "op": "update" }), out)?;
            self.set(|s| s.restart = done["rebootRequired"] == true);
            Ok(())
        })?;
        Saved::change(&self.folder, |s| s.updated = chrono::Utc::now().timestamp())?;
        self.tell(json!({ "saved": true }));
        Ok(())
    }

    fn engine(&self) -> Result<Arc<Qmp>> {
        self.live.lock().unwrap().qmp.clone().context("the VM is not running")
    }

    /// Asks the system in the VM to shut down, and with `again` to start after
    /// that. Without a guest agent this is the power button of a PC.
    fn shut_down(&self, again: bool) -> Result<()> {
        let guest = {
            let mut live = self.live.lock().unwrap();
            (live.ending, live.again) = (!again, again);
            live.guest.clone()
        };
        self.set(|s| s.state = if again { State::Restarting } else { State::Stopping });
        if guest.ready() {
            // The desktop may keep the power button to itself. Alpine has no systemctl.
            std::thread::spawn(move || drop(guest.run(true, "systemctl poweroff || poweroff")));
            return Ok(());
        }
        // It may have come up after it was last looked for.
        if self.agent.system().is_some() {
            self.agent.shut_down();
            return Ok(());
        }
        self.engine()?.ask("system_powerdown", json!({})).map(drop)
    }

    // ---- the window

    fn serve(self: &Arc<Self>, stream: UnixStream) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let Ok(mut to) = stream.try_clone() else { return };
        let (tell, news) = channel::<Value>();
        std::thread::spawn(move || {
            for n in news {
                if to.write_all(format!("{n}\n").as_bytes()).is_err() {
                    break;
                }
            }
            let _ = to.shutdown(std::net::Shutdown::Both);
        });
        let me = NEXT.fetch_add(1, Relaxed);
        let mut terminals = vec![];
        for line in BufReader::new(stream).lines() {
            let Some(m) = line.ok().and_then(|l| serde_json::from_str::<Value>(&l).ok()) else { break };
            if m["op"] == "watch" {
                let _ = tell.send(json!({ "status": self.live.lock().unwrap().status }));
                self.watchers.lock().unwrap().push((me, tell.clone()));
                continue;
            }
            if m["op"] == "focus" {
                self.bridge.focus(m["on"] == true);
                continue;
            }
            // In the order they came.
            if matches!(m["op"].as_str(), Some("terminal-input" | "terminal-size" | "terminal-more")) {
                if terminals.contains(&m["session"]) {
                    let guest = self.live.lock().unwrap().guest.clone();
                    guest.tell(&m);
                }
                continue;
            }
            if m["op"] == "terminal" {
                terminals.push(m["session"].clone());
            }
            let (r, tell) = (self.clone(), tell.clone());
            std::thread::spawn(move || {
                let id = m["id"].clone();
                let answer = match r.answer(&m, &mut |text| drop(tell.send(json!({ "id": id, "out": text })))) {
                    Ok(v) => json!({ "id": id, "ok": v }),
                    Err(e) => json!({ "id": id, "error": format!("{e:#}") }),
                };
                let _ = tell.send(answer);
            });
        }
        for session in terminals {
            let guest = self.live.lock().unwrap().guest.clone();
            guest.tell(&json!({ "op": "terminal-close", "session": session }));
        }
        // The keyboard went with the window.
        self.bridge.focus(false);
        self.watchers.lock().unwrap().retain(|(id, _)| *id != me);
    }

    fn answer(self: &Arc<Self>, m: &Value, out: &mut dyn FnMut(&str)) -> Result<Value> {
        match m["op"].as_str().unwrap_or_default() {
            "shutdown" => self.shut_down(false)?,
            "reboot" => self.shut_down(true)?,
            // Like the reset button of a PC.
            "reset" => {
                let engine = self.engine()?;
                self.live.lock().unwrap().ending = false;
                engine.ask("system_reset", json!({}))?;
            }
            "kill" => {
                self.live.lock().unwrap().ending = true;
                self.engine()?.ask("quit", json!({}))?;
            }
            "continue" => drop(self.engine()?.ask("cont", json!({}))?),
            "update" => self.update()?,
            // vm.json was changed: what can change while the VM runs.
            "reload" => {
                let saved = Saved::load(&self.folder)?;
                self.bridge.set(clip_options(&saved));
                *self.allow.lock().unwrap() = saved.vm.allow.clone();
                self.resize(&saved.vm)?;
                if saved.vm.is_iso() {
                    self.change_dvds(&saved)?;
                }
                if self.live.lock().unwrap().guest.ready() {
                    self.sync()?;
                }
            }
            "grow" => self.grow(m["drive"].as_u64().unwrap_or(0) as u32, m["mb"].as_u64().unwrap_or(0))?,
            "add-drive" => self.add_drive(m["mb"].as_u64().unwrap_or(0))?,
            "usb" => self.plug(m["bus"].as_str().unwrap_or_default(), m["name"].as_str().unwrap_or("the device"), m["instance"].as_str().unwrap_or_default())?,
            "usb-away" => self.unplug(m["bus"].as_str().unwrap_or_default())?,
            "remove-drive" => self.remove_drive(m["drive"].as_u64().unwrap_or(0) as u32)?,
            "exec" if Saved::load(&self.folder)?.vm.is_iso() => {
                let windows = Saved::load(&self.folder)?.vm.os == "windows";
                let limit = Duration::from_secs(m["seconds"].as_u64().unwrap_or(60).clamp(1, 615));
                let (text, code) = self.agent.run(windows, m["cmd"].as_str().unwrap_or_default(), limit)?;
                out(&text);
                return Ok(code.into());
            }
            "install" => {
                let apps: Vec<&str> = m["apps"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                self.agent.install(&apps)?;
                self.tell(json!({ "notice": "Installing. See the window in the VM" }));
            }
            "exec" => {
                let guest = self.live.lock().unwrap().guest.clone();
                let user = if m["root"] == true { "root" } else { USER };
                return Ok(guest.ask(json!({ "op": "exec", "user": user, "cmd": m["cmd"] }), out)?["rc"].take());
            }
            "terminal" => {
                let guest = self.live.lock().unwrap().guest.clone();
                let request = json!({ "op": "terminal", "session": m["session"], "columns": m["columns"], "lines": m["lines"] });
                guest.ask(request, out)?;
            }
            "files" => {
                let guest = self.live.lock().unwrap().guest.clone();
                return guest.files(&m["request"]);
            }
            #[cfg(feature = "driver")]
            "engine" => return self.engine()?.ask(m["command"].as_str().unwrap_or_default(), m["arguments"].clone()),
            other => bail!("\"{other}\" is not known"),
        }
        Ok(Value::Null)
    }

    // ---- numbers for the graphs

    fn watch(&self) {
        let (mut last, mut before) = (Instant::now(), None::<([f64; 3], [[f64; 2]; MAX_ADAPTERS])>);
        let mut inside: VecDeque<f64> = VecDeque::new();
        for second in 0u64.. {
            std::thread::sleep(Duration::from_secs(1));
            if self.over.load(Relaxed) {
                return;
            }
            if self.watchers.lock().unwrap().is_empty() {
                before = None;
                continue;
            }
            let (engine, qmp, guest, ready) = {
                let live = self.live.lock().unwrap();
                let engine = live.engine.as_ref().and_then(|e| e.try_clone().ok());
                (engine, live.qmp.clone(), live.guest.clone(), live.status.state == State::Running)
            };
            let (Some(engine), Some(qmp)) = (engine, qmp) else {
                before = None;
                continue;
            };
            let blocks = qmp.ask("query-blockstats", json!({})).unwrap_or_default();
            // All its drives together.
            let bytes = |what: &str| blocks.as_array().map_or(0., |b| b.iter().filter(|b| b["qdev"].is_string()).filter_map(|b| b["stats"][what].as_f64()).sum());
            let carried = self.traffic.each_ref().map(|t| [t.down.load(Relaxed) as f64, t.up.load(Relaxed) as f64]);
            let now = [
                engine::cpu_seconds(engine.as_raw_handle() as _),
                bytes("rd_bytes"),
                bytes("wr_bytes"),
            ];
            if ready && guest.ready() && (second % 5 == 0 || inside.is_empty()) {
                let (text, _) = guest.run(true, USED).unwrap_or_default();
                let numbers = numbers(&text);
                if numbers.len() == 2 {
                    inside = numbers;
                }
            }
            if !guest.ready() {
                inside.clone_from(&self.used.lock().unwrap());
            }
            let seconds = last.elapsed().as_secs_f64();
            last = Instant::now();
            if let Some((b, old)) = before {
                let per = |i: usize| (now[i] - b[i]).max(0.) / seconds;
                let cpus = Saved::load(&self.folder).map_or(1, |s| s.vm.cpus.max(1)) as f64;
                let gb = f64::from(1 << 30);
                let stats = Stats {
                    cpu: (per(0) / cpus * 100.).min(100.),
                    memory: inside.front().map_or(0., |b| b / gb),
                    disk: [per(1) / 1e6, per(2) / 1e6],
                    net: std::array::from_fn(|n| std::array::from_fn(|way| (carried[n][way] - old[n][way]).max(0.) / seconds / 1e6)),
                    disk_used: inside.back().map_or(0., |b| b / gb),
                };
                self.set(|s| s.stats = stats);
            }
            before = Some((now, carried));
        }
    }

    // ---- Windows' clipboard

    fn clipboard(self: &Arc<Self>) {
        use crate::clipboard::{Clipboard, sequence};
        let clipboard = match Clipboard::new() {
            Ok(c) => c,
            Err(e) => return self.log.say(&format!("{e:#}")),
        };
        // What was copied before the VM started counts as new for it.
        let mut seen = 0;
        while !self.over.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(item) = self.bridge.take() {
                if let Err(e) = clipboard.write(&item) {
                    self.log.say(&format!("clipboard: {e:#}"));
                }
                seen = sequence();
                continue;
            }
            let now = sequence();
            if now == seen || !self.bridge.wants() {
                continue;
            }
            seen = now;
            match clipboard.read() {
                Ok(None) => {}
                Err(e) => self.log.say(&format!("clipboard: {e:#}")),
                Ok(Some(copied)) => {
                    let r = self.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = copied.item().and_then(|i| r.bridge.send(i)) {
                            r.log.say(&format!("clipboard: {e:#}"));
                            r.tell(json!({ "notice": format!("Not copied: {e:#}") }));
                        }
                    });
                }
            }
        }
    }

    /// Windows is being shut down: the VM first, so nothing in it gets lost.
    fn windows_ends(self: &Arc<Self>) {
        let r = self.clone();
        crate::tray::when_windows_ends("The VM is being shut down", move || {
            r.log.say("Windows is being shut down");
            let _ = r.shut_down(false);
            let end = Instant::now() + Duration::from_secs(60);
            while !r.over.load(Relaxed) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
}

/// Waits without keeping others from looking at it.
fn wait(child: &Mutex<Child>) -> Result<i32> {
    loop {
        if let Some(code) = child.lock().unwrap().try_wait()? {
            return Ok(code.code().unwrap_or(1));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
