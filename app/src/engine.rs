//! Starts the VM engine and talks to it.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;
use std::process::Child;
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};
use uds_windows::{UnixListener, UnixStream};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::GetProcessTimes;

use crate::store::Saved;

/// Values with a comma end an option, unless it is written twice.
fn opt(text: &str) -> String {
    text.replace(',', ",,")
}

fn slashes(path: &Path) -> String {
    opt(&path.to_string_lossy().replace('\\', "/"))
}

/// How the VM tells its adapters apart.
pub fn mac(adapter: usize) -> String {
    format!("52:54:00:4d:4d:{:02x}", adapter + 2)
}

/// How many times memory can be added to a running VM.
pub const MODULES: usize = 32;

/// One more hard drive, as the engine opens it, and the device the VM sees. It
/// can come and go while the VM runs.
pub fn drive(number: u32, mut image: Value) -> (Value, Value) {
    let id = crate::drives::id(number);
    image["node-name"] = id.as_str().into();
    image["discard"] = "unmap".into();
    image["detect-zeroes"] = "unmap".into();
    let device = json!({ "driver": "scsi-hd", "id": format!("hd{number}"), "bus": "drives.0", "scsi-id": number, "lun": 0, "drive": id, "serial": id, "rotation_rate": 1, "werror": "stop", "rerror": "report" });
    (image, device)
}

/// How the VM's machine looks. `disk` comes from `disk::Service::image`.
pub fn arguments(saved: &Saved, folder: &Path, run: &Path, mut disk: Value, drives: Vec<(u32, Value)>, gpu: bool, sound: bool) -> Vec<String> {
    let vm = &saved.vm;
    let iso = vm.is_iso();
    // What Windows knows without drivers of its own.
    let plain = iso && !vm.virtio;
    let windows = iso && vm.os == "windows";
    // Its driver for the fast screen has no 3D, and shows nothing on the card that has.
    let gpu = gpu && !plain && !windows;
    let hot = !iso && !saved.job;
    let pc = crate::hardware::host();
    let socket = |name: &str| slashes(&run.join(name));
    disk["node-name"] = "d0".into();
    disk["discard"] = "unmap".into();
    disk["detect-zeroes"] = "unmap".into();
    let dvd_first = vm.boot.first().is_some_and(|b| b == "dvd");
    let place = |dvd: bool| if dvd == dvd_first { 0 } else { 1 };
    let mut a: Vec<String> = vec![];
    let mut add = |name: &str, value: String| a.extend([name.to_owned(), value]);
    for (name, value) in [
        ("-name", opt(&vm.name)),
        ("-machine", if vm.uefi { "q35,accel=whpx,vmport=off,pflash0=firmware" } else { "q35,accel=whpx,vmport=off" }.into()),
        ("-cpu", "host".into()),
        // Ready-made systems take more while they run.
        ("-smp", if hot { let most = vm.cpus.max(pc.cpus); format!("cpus={},sockets=1,cores={most},threads=1,maxcpus={most}", vm.cpus) } else { vm.cpus.to_string() }),
        ("-m", if hot { format!("{}M,slots={MODULES},maxmem={}M", vm.memory, vm.memory.max(pc.memory_gb << 10) + 1024) } else { format!("{}M", vm.memory) }),
        ("-boot", if iso { "strict=on,menu=on,splash-time=2000" } else { "strict=on" }.into()),
        ("-blockdev", disk.to_string()),
        ("-device", "virtio-rng-pci".into()),
        ("-global", "ICH9-LPC.disable_s3=1".into()),
        ("-global", "ICH9-LPC.disable_s4=1".into()),
        ("-device", "virtio-serial-pci".into()),
        // What it says is written down. The window can also type there.
        ("-chardev", format!("{},id=serial,logfile={}", if saved.job { "null".into() } else { format!("socket,path={},server=on,wait=off", socket("serial.sock")) }, slashes(&folder.join("logs").join("console.log")))),
        ("-serial", "chardev:serial".into()),
        ("-qmp", format!("unix:{},server=on,wait=off", socket("engine.sock"))),
        ("-qmp", format!("unix:{},server=on,wait=off", socket("screen.sock"))),
        ("-display", if gpu { "dbus,p2p=on,gl=on" } else { "dbus,p2p=on" }.into()),
    ] {
        add(name, value);
    }
    if vm.uefi {
        // Next to the engine, which runs in its own folder.
        let file = json!({ "driver": "file", "filename": "share/uefi-x64.fd", "read-only": true });
        add("-blockdev", json!({ "driver": "raw", "node-name": "firmware", "read-only": true, "file": file }).to_string());
        add("-device", format!("uefi-vars-x64,jsonfile={}", slashes(&folder.join(crate::uefi::FILE))));
    }
    if vm.tpm {
        add("-chardev", format!("socket,id=tpm,path={}", socket("tpm.sock")));
        add("-tpmdev", format!("emulator,id=tpm0,chardev=tpm,data={}", socket("tpm-data.sock")));
        add("-device", "tpm-tis,tpmdev=tpm0".into());
    }
    if plain {
        add("-device", format!("ide-hd,drive=d0,bus=ide.0,bootindex={},werror=stop,rerror=report", place(false)));
        // Empty. With it there, Windows gets the driver for the fast disk
        // ready to start from when the drivers are installed.
        add("-blockdev", json!({ "driver": "null-co", "node-name": "none", "size": 1 << 20, "read-only": true }).to_string());
        add("-device", "virtio-blk-pci,drive=none".into());
    } else {
        add("-object", "iothread,id=io0".into());
        add("-device", format!("virtio-blk-pci,drive=d0,iothread=io0,bootindex={},werror=stop,rerror=report", if iso { place(false) } else { 0 }));
    }
    if !plain && !saved.job {
        // More drives come and go here. Not in PCIe slots: a device below a
        // root port can be made to reset or remove itself in the middle of its
        // work (CVE-2026-148665, not fixed in QEMU). At the end, so that the
        // other devices keep the places, and names, they had without it.
        add("-device", "virtio-scsi-pci,id=drives,iothread=io0,addr=1c".into());
    }
    for (n, (number, image)) in drives.into_iter().enumerate() {
        let (image, device) = self::drive(number, image);
        add("-blockdev", image.to_string());
        let id = crate::drives::id(number);
        add("-device", if plain { format!("ide-hd,bus=ide.{},drive={id},serial={id},werror=stop,rerror=report", n + 3) } else { device.to_string() });
    }
    if plain || windows {
        // Windows and what is like it keep the local time in the PC's clock.
        add("-rtc", "base=localtime".into());
    }
    if saved.job {
        // What to do, as a small disk, and room to work in.
        let job = json!({ "driver": "vvfat", "dir": folder.join("job").to_string_lossy().replace('\\', "/"), "read-only": true });
        add("-drive", format!("if=none,id=space,format=qcow2,discard=unmap,detect-zeroes=unmap,cache=unsafe,file={}", slashes(&folder.join("space.qcow2"))));
        add("-device", "virtio-blk-pci,drive=space".into());
        add("-blockdev", json!({ "driver": "raw", "node-name": "job", "read-only": true, "file": job }).to_string());
        add("-device", "virtio-blk-pci,drive=job".into());
    }
    if iso {
        for (n, file) in [&vm.dvd, &vm.dvd2].into_iter().enumerate() {
            let mut drive = format!("ide-cd,id=dvd{n},bus=ide.{}", n + 1);
            if !file.is_empty() {
                let file = json!({ "driver": "file", "filename": file.replace('\\', "/"), "read-only": true });
                add("-blockdev", json!({ "driver": "raw", "node-name": format!("iso{n}"), "read-only": true, "file": file }).to_string());
                drive += &format!(",drive=iso{n}");
            }
            add("-device", if n == 0 { format!("{drive},bootindex={}", place(true)) } else { drive });
        }
        // The keyboard is the ordinary one, which works before any system runs.
        // Older systems, and ReactOS, only know the first kind of USB. Without
        // it they use the PS/2 mouse, which gets nothing from us.
        add("-device", if plain { "piix3-usb-uhci" } else if vm.usb { "qemu-xhci,id=usb,p2=8,p3=8" } else { "qemu-xhci" }.into());
        add("-device", "usb-tablet".into());
        if !saved.auto.is_empty() {
            // The answers for Windows Setup, which looks for them on every disk
            // that can be taken out.
            let file = json!({ "driver": "vvfat", "dir": folder.join(crate::windows::DISK).to_string_lossy().replace('\\', "/"), "read-only": true });
            add("-blockdev", json!({ "driver": "raw", "node-name": "answers", "read-only": true, "file": file }).to_string());
            add("-device", "usb-storage,drive=answers,removable=on".into());
        }
        add("-chardev", format!("socket,id=agent,path={}", socket("agent.sock")));
        add("-device", "virtserialport,chardev=agent,name=org.qemu.guest_agent.0".into());
    } else {
        if vm.usb && !saved.job {
            // At the end, for the same reason as the drives.
            add("-device", "qemu-xhci,id=usb,p2=8,p3=8,addr=1b".into());
        }
        add("-device", "virtio-keyboard-pci".into());
        add("-device", "virtio-tablet-pci".into());
        add("-chardev", format!("socket,id=bridge,path={}", socket("bridge.sock")));
        add("-device", "virtserialport,chardev=bridge,name=dev.compactlxqt.bridge".into());
        add("-chardev", format!("socket,id=control,path={}", socket("control.sock")));
        add("-device", "virtserialport,chardev=control,name=dev.compactlxqt.control".into());
    }
    let card = match vm.os.as_str() {
        _ if !plain => "virtio-net-pci",
        // The one that most systems know, ReactOS among them.
        "" => "rtl8139",
        _ => "e1000e",
    };
    for n in 0..vm.networks.len() {
        // A cable of its own for each adapter. The engine's own network, which
        // would reach the local network, is never used.
        add("-netdev", format!("stream,id=n{n},server=off,addr.type=unix,addr.path={}", socket(&format!("net{n}.sock"))));
        add("-device", format!("{card},netdev=n{n},romfile=,mac={}", mac(n)));
    }
    if saved.share.on && !plain {
        let only_read = if saved.share.read_only { ",readonly=on" } else { "" };
        add("-virtfs", format!("local,id=share0,path={},mount_tag=clxqtshare,security_model=none{only_read}", opt(&saved.share.folder.to_string_lossy())));
    }
    if gpu {
        // With Vulkan (venus) the VM reaches the PC's Vulkan driver, so only
        // when it was asked for.
        add("-device", if saved.has_3d() { "virtio-vga-gl,blob=on,hostmem=4G,venus=on" } else { "virtio-vga-gl,blob=on" }.into());
    } else if plain {
        add("-device", "VGA,vgamem_mb=64".into());
    } else if iso {
        add("-device", "virtio-vga".into());
    } else {
        add("-vga", "none".into());
        add("-device", "virtio-gpu-pci".into());
    }
    if sound {
        add("-audiodev", format!("dsound,id=snd{}", if saved.microphone { "" } else { ",in.voices=0" }));
        // Windows has no driver for the other one.
        if plain || windows {
            add("-device", "ich9-intel-hda".into());
            add("-device", "hda-output,audiodev=snd".into());
        } else {
            add("-device", "virtio-sound-pci,audiodev=snd".into());
        }
    }
    a.extend(["-nodefaults", "-no-user-config", "-no-reboot"].map(str::to_owned));
    // For tests: writes what the engine does to its log, like "virtio_gpu_cmd*".
    if cfg!(feature = "driver") && let Ok(what) = std::env::var("MICROMAN_TEST_TRACE") {
        a.extend(what.split(',').flat_map(|w| ["-trace".to_owned(), w.to_owned()]));
    }
    a
}

/// What the engine may not do, even if the VM broke into it: start programs,
/// use the clipboard, or end Windows. It ends together with us.
pub struct Job(HANDLE);
// SAFETY: a handle can be used from any thread.
unsafe impl Send for Job {}
// SAFETY: nothing is done with it but closing it.
unsafe impl Sync for Job {}

impl Job {
    pub fn new(engine: &Child) -> Result<Self> {
        // SAFETY: the structures are ours and have the sizes that are given.
        unsafe {
            let job = Job(CreateJobObjectW(std::ptr::null(), std::ptr::null()));
            ensure!(!job.0.is_null(), "the engine cannot be confined");
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            limits.BasicLimitInformation.ActiveProcessLimit = 1;
            let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
                UIRestrictionsClass: JOB_OBJECT_UILIMIT_READCLIPBOARD
                    | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                    | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                    | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                    | JOB_OBJECT_UILIMIT_GLOBALATOMS
                    | JOB_OBJECT_UILIMIT_DESKTOP
                    | JOB_OBJECT_UILIMIT_EXITWINDOWS,
            };
            let done = SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32) != 0
                && SetInformationJobObject(job.0, JobObjectBasicUIRestrictions, (&raw const ui).cast(), size_of_val(&ui) as u32) != 0
                && AssignProcessToJobObject(job.0, engine.as_raw_handle() as HANDLE) != 0;
            ensure!(done, "the engine cannot be confined: {}", std::io::Error::last_os_error());
            Ok(job)
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: made by `new`.
        unsafe { CloseHandle(self.0) };
    }
}

/// Seconds of processor time it has used.
pub fn cpu_seconds(engine: HANDLE) -> f64 {
    let mut t = [FILETIME::default(); 4];
    let [a, b, c, d] = &mut t;
    // SAFETY: four times to fill in; a wrong handle is refused.
    unsafe { GetProcessTimes(engine, a, b, c, d) };
    t[2..].iter().map(|t| ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as f64 / 1e7).sum()
}

// ---- its control socket

pub struct Qmp {
    to: Mutex<(UnixStream, Receiver<Value>)>,
}

impl Qmp {
    /// `events`: name and data. Waits until the engine listens.
    pub fn connect(path: &Path, engine: &Mutex<Child>, events: impl Fn(&str, &Value) + Send + 'static) -> Result<Self> {
        let end = Instant::now() + Duration::from_secs(20);
        let stream = loop {
            match UnixStream::connect(path) {
                Ok(s) => break s,
                Err(e) => {
                    ensure!(engine.lock().unwrap().try_wait()?.is_none(), "it stopped at once");
                    ensure!(Instant::now() < end, "it does not answer: {e}");
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let from = BufReader::new(stream.try_clone()?);
        let (tell, answers) = sync_channel(8);
        std::thread::spawn(move || {
            for line in from.lines() {
                let Some(m) = line.ok().and_then(|l| serde_json::from_str::<Value>(&l).ok()) else { break };
                if let Some(name) = m["event"].as_str() {
                    events(name, &m["data"]);
                } else if m.get("QMP").is_none() && tell.send(m).is_err() {
                    break;
                }
            }
        });
        let q = Qmp { to: Mutex::new((stream, answers)) };
        q.ask("qmp_capabilities", json!({}))?;
        Ok(q)
    }

    pub fn ask(&self, command: &str, arguments: Value) -> Result<Value> {
        let mut to = self.to.lock().unwrap();
        // An answer that came too late belongs to nobody.
        while to.1.try_recv().is_ok() {}
        to.0.write_all(format!("{}\n", json!({ "execute": command, "arguments": arguments })).as_bytes())?;
        let mut m = to.1.recv_timeout(Duration::from_secs(15)).context("the engine does not answer")?;
        if let Some(e) = m.get("error") {
            bail!("{}", e["desc"].as_str().unwrap_or("the engine refused"));
        }
        Ok(m["return"].take())
    }
}

// ---- sockets that only the engine may use

/// Which process the engine is. None while it is being started.
#[derive(Default)]
pub struct Peer(Mutex<Option<u32>>, Condvar);

impl Peer {
    pub fn set(&self, engine: Option<u32>) {
        *self.0.lock().unwrap() = engine;
        self.1.notify_all();
    }
    pub fn is(&self, stream: &UnixStream) -> bool {
        let known = self.0.lock().unwrap();
        let (known, _) = self.1.wait_timeout_while(known, Duration::from_secs(10), |p| p.is_none()).unwrap();
        known.is_some() && crate::screen::peer(stream).ok() == *known
    }
}

pub fn listen(path: &Path) -> Result<UnixListener> {
    let _ = std::fs::remove_file(path); // from a crash; we hold the VM
    UnixListener::bind(path).with_context(|| format!("{} cannot be used", path.display()))
}

/// Calls `serve` on a thread of its own for each connection of the engine.
pub fn door(path: &Path, peer: Arc<Peer>, serve: impl Fn(UnixStream) + Send + Sync + 'static) -> Result<()> {
    let listener = listen(path)?;
    let serve = Arc::new(serve);
    std::thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            let (peer, serve) = (peer.clone(), serve.clone());
            std::thread::spawn(move || {
                if peer.is(&stream) {
                    serve(stream);
                }
            });
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// engine/vulnerabilities.json says of known holes in QEMU that a VM cannot
    /// reach them, because it has no such hardware. That has to stay true.
    #[test]
    fn a_vm_has_only_hardware_that_was_examined() {
        // Another one here: first look for its known holes, and read what
        // engine/vulnerabilities.json takes for granted.
        let known = [
            "VGA", "e1000e", "hda-output", "ich9-intel-hda", "ide-cd", "ide-hd", "piix3-usb-uhci", "qemu-xhci", "rtl8139", "scsi-hd", "tpm-tis", "uefi-vars-x64", "usb-tablet", "virtio-blk-pci",
            "virtio-gpu-pci", "virtio-keyboard-pci", "virtio-net-pci", "virtio-rng-pci", "virtio-scsi-pci", "virtio-serial-pci", "virtio-sound-pci", "virtio-tablet-pci", "virtio-vga", "virtio-vga-gl", "virtserialport",
        ];
        let mut seen = std::collections::BTreeSet::new();
        for n in 0..128 {
            let on = |bit: u32| n >> bit & 1 == 1;
            let mut saved = Saved { vulkan: on(0), job: on(6), ..Saved::default() };
            saved.vm.system = if on(1) { crate::template::ISO.into() } else { "debian-13".into() };
            (saved.vm.virtio, saved.vm.uefi, saved.vm.tpm) = (on(2), on(3), on(3));
            saved.vm.os = if on(4) { "windows".into() } else { String::new() };
            saved.vm.networks = vec!["limited".into()];
            (saved.share.on, saved.vm.usb) = (true, on(2));
            let args = arguments(&saved, Path::new("C:/vm"), Path::new("C:/run"), json!({}), vec![(2, json!({}))], on(5), on(0));
            for pair in args.windows(2).filter(|p| p[0] == "-device") {
                let device: Value = serde_json::from_str(&pair[1]).unwrap_or_default();
                let name = device["driver"].as_str().unwrap_or(pair[1].split(',').next().unwrap()).to_owned();
                assert!(known.contains(&name.as_str()), "{name} is new");
                // On the root bus, where no port above it can reset or remove it.
                assert!(!name.contains("root-port") && !name.contains("bridge") && !pair[1].contains("bus=slot"), "{}", pair[1]);
                seen.insert(name);
            }
        }
        assert_eq!(seen.len(), known.len(), "no longer used: {:?}", known.iter().filter(|k| !seen.contains(**k)).collect::<Vec<_>>());
    }
}
