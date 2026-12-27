//! USB devices of this PC in a VM.
//!
//! Windows only lets go of a device for a signed driver. Microman has none, so
//! this needs usbipd-win, which is a program of its own that the user installs.
//! It offers a device on port 3240 of this PC. The VM's process asks for the
//! device there, and hands its messages to the engine (`usb-far`). Nothing is
//! needed in the VM, and the VM cannot reach the port itself.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::look::{card, row, value};
use crate::sure::ask_first;
use crate::{Microman, icon};

/// usbipd-win. Another version: change all four, and try a real device.
const VERSION: &str = "5.3.0";
const FILE: &str = "https://github.com/dorssel/usbipd-win/releases/download/v5.3.0/usbipd-win_5.3.0_x64.msi";
const SIZE: u64 = 4_501_504;
const SHA256: &str = "1c984914aec944de19b64eff232421439629699f8138e3ddc29301175bc6d938";
const PORT: u16 = 3240;

/// How many a VM can have at a time.
pub const MOST: usize = 6;

/// A device that was added to a VM.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Own {
    /// What Windows calls this very device. With its serial number, if it has one.
    pub instance: String,
    pub name: String,
    pub id: String,
    /// Connects again when the VM has restarted, or was shut down and started.
    pub after_vm: bool,
    /// Connects at the VM's first start after this PC has restarted.
    pub after_pc: bool,
    /// The Windows login (`session`) it was last connected in.
    pub session: String,
}

impl Own {
    /// Whether it connects by itself when the VM starts in this login.
    pub fn wanted(&self, session: &str) -> bool {
        if self.session == session { self.after_vm } else { self.after_pc }
    }
}

/// The time of this login to Windows. After a restart of the PC it is another
/// one, also when Windows only pretended to shut down (fast startup).
pub fn session() -> String {
    #[cfg(feature = "driver")]
    if let Ok(text) = std::env::var("MICROMAN_TEST_SESSION") {
        return text;
    }
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::Authentication::Identity::{LsaFreeReturnBuffer, LsaGetLogonSessionData};
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_STATISTICS, TokenStatistics};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: each result is only read after its call succeeded, and freed once.
    unsafe {
        let (mut token, mut about, mut size) = (std::ptr::null_mut(), std::mem::zeroed::<TOKEN_STATISTICS>(), 0);
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return String::new();
        }
        let read = GetTokenInformation(token, TokenStatistics, (&raw mut about).cast(), size_of::<TOKEN_STATISTICS>() as u32, &mut size);
        CloseHandle(token);
        let mut data = std::ptr::null_mut();
        if read == 0 || LsaGetLogonSessionData(&about.AuthenticationId, &mut data) != 0 || data.is_null() {
            return String::new();
        }
        let time = (&raw const (*data).LogonTime).read_unaligned();
        LsaFreeReturnBuffer(data.cast());
        time.to_string()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// Where it is plugged in, such as "1-4". What usbipd calls it.
    pub bus: String,
    pub name: String,
    pub instance: String,
    /// Such as "046d:c52b".
    pub id: String,
    /// The user allowed that it leaves Windows.
    pub shared: bool,
    /// Somebody has it now.
    pub taken: bool,
}

fn is_bus(text: &str) -> bool {
    text.split_once('-').is_some_and(|(a, b)| [a, b].iter().all(|n| (1..=3).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_digit())))
}

/// What `usbipd state` says.
fn read(text: &[u8]) -> Result<Vec<Device>> {
    let all: Value = serde_json::from_slice(text).context("usbipd-win gave an answer that cannot be read")?;
    let mut devices: Vec<_> = all["Devices"].as_array().context("usbipd-win gave no list")?.iter().filter_map(|d| {
        let full = |key: &str| d[key].as_str().is_some_and(|s| !s.is_empty());
        // Without a place it is shared, but not plugged in.
        let bus = d["BusId"].as_str().filter(|b| is_bus(b))?;
        let instance = d["InstanceId"].as_str().unwrap_or_default().to_lowercase();
        let part = |key: &str| instance.split_once(key).map(|(_, r)| r.chars().take(4).collect::<String>()).unwrap_or_default();
        (!instance.is_empty()).then(|| Device {
            bus: bus.into(),
            name: d["Description"].as_str().filter(|n| !n.is_empty()).unwrap_or("USB device").into(),
            id: format!("{}:{}", part("vid_"), part("pid_")),
            shared: full("PersistedGuid"),
            taken: full("ClientIPAddress"),
            instance: instance.clone(),
        })
    }).collect();
    devices.sort_by_key(|d| d.bus.split('-').map(|n| n.parse().unwrap_or(0u32)).collect::<Vec<_>>());
    Ok(devices)
}

fn program() -> Option<PathBuf> {
    #[cfg(feature = "driver")]
    if let Some(list) = std::env::var_os("MICROMAN_TEST_USB") {
        return Some(list.into());
    }
    let file = PathBuf::from(std::env::var_os("ProgramFiles")?).join("usbipd-win").join("usbipd.exe");
    file.is_file().then_some(file)
}

/// The devices of this PC, or nothing without usbipd-win.
pub fn list() -> Result<Option<Vec<Device>>> {
    let Some(program) = program() else { return Ok(None) };
    // The tests have a file with the answer.
    if program.extension().is_some_and(|e| e == "json") {
        return read(&std::fs::read(program)?).map(Some);
    }
    use std::os::windows::process::CommandExt as _;
    let out = std::process::Command::new(program).arg("state").creation_flags(0x0800_0000 /* no window */).output()?;
    ensure!(out.status.success(), "usbipd-win does not answer: {}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or_default());
    read(&out.stdout).map(Some)
}

/// Runs a program as administrator, which Windows asks the user about.
fn elevated(program: &Path, args: &str) -> Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file, args) = (wide("runas"), wide(&program.display().to_string()), wide(args));
    // SAFETY: the texts live until the call returns, and the handle is closed once.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        (info.lpVerb, info.lpFile, info.lpParameters) = (verb.as_ptr(), file.as_ptr(), args.as_ptr());
        if ShellExecuteExW(&mut info) == 0 {
            ensure!(GetLastError() != ERROR_CANCELLED, "Windows was told not to allow it");
            bail!("{} did not start: {}", program.display(), std::io::Error::last_os_error());
        }
        ensure!(!info.hProcess.is_null(), "it did not start");
        let mut code = 0;
        WaitForSingleObject(info.hProcess, INFINITE);
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        // 3010: done, and Windows wants to be restarted.
        ensure!(code == 0 || code == 3010, "it ended with code {code}");
    }
    Ok(())
}

/// Downloads usbipd-win from its own project and installs it.
fn install() -> Result<()> {
    let folder = std::env::temp_dir().join(format!("microman-usb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir(&folder).context("a folder for the download")?;
    let file = folder.join("usbipd-win.msi");
    let done = crate::update::get(FILE, SIZE, SHA256, &file).and_then(|()| elevated(&powershell()?, &format!("-NoProfile -NonInteractive -WindowStyle Hidden -Command {}", steps(&file))));
    let _ = std::fs::remove_dir_all(&folder);
    done
}

fn powershell() -> Result<PathBuf> {
    Ok(PathBuf::from(std::env::var_os("SystemRoot").context("no Windows folder")?).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
}

/// Looks at the file once more, as an administrator and while nobody can change
/// it. Then installs it, and closes the port to the network: usbipd-win opens
/// it to all PCs nearby, and Microman only uses it inside this one.
fn steps(file: &Path) -> String {
    let file = file.display().to_string().replace('\'', "''");
    format!(
        "$f='{file}'; $h=[IO.File]::Open($f,'Open','Read','Read'); if((Get-FileHash -InputStream $h).Hash -ne '{SHA256}'){{exit 9}}; \
         $q=[char]34; $p=Start-Process msiexec.exe -ArgumentList ('/i '+$q+$f+$q+' /qn /norestart') -Wait -PassThru; \
         if($p.ExitCode -in 0,3010){{Disable-NetFirewallRule -DisplayName usbipd -ErrorAction SilentlyContinue}}; exit $p.ExitCode"
    )
}

/// Asks for a device, and gives the connection to it and its speed as QEMU
/// counts them.
pub fn import(bus: &str) -> Result<(TcpStream, u32)> {
    ensure!(is_bus(bus), "\"{bus}\" is no USB port");
    #[cfg(feature = "driver")]
    let port = std::env::var("MICROMAN_TEST_USB_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(PORT);
    #[cfg(not(feature = "driver"))]
    let port = PORT;
    let stream = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_secs(5)).context("usbipd-win does not answer. Is it installed, and its service running?")?;
    stream.set_nodelay(true)?;
    // Windows may have to load its driver first.
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let speed = ask(&stream, bus)?;
    stream.set_read_timeout(None)?;
    Ok((stream, speed))
}

fn ask(mut stream: impl Read + Write, bus: &str) -> Result<u32> {
    let mut request = [0u8; 40];
    request[..4].copy_from_slice(&[1, 0x11, 0x80, 3]);
    request[8..8 + bus.len()].copy_from_slice(bus.as_bytes());
    stream.write_all(&request)?;
    let mut head = [0u8; 8];
    stream.read_exact(&mut head).context("usbipd-win did not answer")?;
    ensure!(head[..4] == [1, 0x11, 0, 3], "usbipd-win gave an answer that cannot be read");
    match head[7] {
        0 => {}
        2 => bail!("it is in use, in Windows or in another VM. Close what uses it and try again"),
        4 => bail!("it is not plugged in any more, or not shared"),
        n => bail!("Windows did not let go of it ({n})"),
    }
    let mut device = [0u8; 312];
    stream.read_exact(&mut device).context("usbipd-win did not answer")?;
    let number = u32::from_be_bytes(device[296..300].try_into().unwrap());
    Ok(match number {
        1 => 0,
        2 => 1,
        5 | 6 => 3,
        _ => 2,
    })
}

/// Hands everything on, both ways, until one side ends.
pub fn carry(remote: &TcpStream, engine: &uds_windows::UnixStream) {
    std::thread::scope(|s| {
        let one = |mut from: Box<dyn Read + Send>, mut to: Box<dyn Write + Send>| {
            let mut buffer = vec![0; 1 << 16];
            while let Ok(n) = from.read(&mut buffer) {
                if n == 0 || to.write_all(&buffer[..n]).is_err() {
                    break;
                }
            }
            let _ = (remote.shutdown(Shutdown::Both), engine.shutdown(Shutdown::Both));
        };
        let (Ok(r), Ok(e)) = (remote.try_clone(), engine.try_clone()) else { return };
        let (Ok(r2), Ok(e2)) = (remote.try_clone(), engine.try_clone()) else { return };
        s.spawn(move || one(Box::new(r), Box::new(e)));
        one(Box::new(e2), Box::new(r2));
    });
}

// ---- the window

#[derive(Default)]
pub struct Usb {
    /// Nothing without usbipd-win.
    devices: Option<Vec<Device>>,
    looked: Option<Instant>,
    looking: bool,
    busy: String,
    error: String,
}

impl Microman {
    /// Looks at what is plugged in, at most every other second.
    fn look_for_usb(&mut self, cx: &mut Context<Self>) {
        if self.usb.looking || self.usb.looked.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        self.usb.looking = true;
        let found = cx.background_executor().spawn(async { list() });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                let u = &mut this.usb;
                (u.looking, u.looked) = (false, Some(Instant::now()));
                match found {
                    Ok(devices) => {
                        if u.devices != devices {
                            u.devices = devices;
                            cx.notify();
                        }
                    }
                    Err(e) if u.error.is_empty() => {
                        u.error = format!("{e:#}");
                        cx.notify();
                    }
                    Err(_) => {}
                }
            });
        })
        .detach();
    }

    fn usb_work(&mut self, what: &str, cx: &mut Context<Self>, work: impl FnOnce() -> Result<()> + Send + 'static, then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static) {
        (self.usb.busy, self.usb.error) = (what.into(), String::new());
        cx.notify();
        // Waits for the user, so not on one of the few threads for short work.
        let (send, done) = futures::channel::oneshot::channel();
        std::thread::spawn(move || drop(send.send(work())));
        cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                this.usb.busy.clear();
                this.usb.looked = None;
                match done {
                    Ok(Ok(())) => then(this, cx),
                    Ok(Err(e)) => this.usb.error = format!("{e:#}"),
                    Err(_) => {}
                }
                this.look_for_usb(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds a device to a VM, and connects it if the VM runs.
    fn choose_usb(&mut self, name: &str, device: &Device, cx: &mut Context<Self>) {
        let Some(i) = self.at(name).filter(|_| !self.locked(name)) else { return };
        self.machines[i].vm.usb = true;
        let own = Own { instance: device.instance.clone(), name: device.name.clone(), id: device.id.clone(), after_vm: true, after_pc: true, session: session() };
        self.adjust(name, cx, |s| {
            s.vm.usb = true;
            if s.usb.iter().all(|d| d.instance != own.instance) {
                s.usb.push(own);
            }
        });
        if self.machines[i].running {
            self.connect_usb(name, device, cx);
        } else if !device.shared {
            // Then it can connect by itself when the VM starts.
            self.share_usb(&device.bus, cx, |_, _| ());
        }
    }

    fn connect_usb(&mut self, name: &str, device: &Device, cx: &mut Context<Self>) {
        let request = json!({ "op": "usb", "bus": device.bus, "name": device.name, "instance": device.instance });
        if device.shared {
            return self.ask_vm(name, request, cx);
        }
        let name = name.to_owned();
        self.share_usb(&device.bus, cx, move |this, cx| this.ask_vm(&name, request, cx));
    }

    /// Windows asks the user, once for every device.
    fn share_usb(&mut self, bus: &str, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static) {
        let bus = bus.to_owned();
        self.usb_work("Waiting for your OK to Windows' question", cx, move || {
            ensure!(is_bus(&bus), "\"{bus}\" is no USB port");
            elevated(&program().context("usbipd-win is not installed")?, &format!("bind --busid {bus}"))
        }, then);
    }

    fn remove_usb(&mut self, name: &str, instance: &str, cx: &mut Context<Self>) {
        let Some(i) = self.at(name).filter(|_| !self.locked(name)) else { return };
        let bus = self.usb.devices.iter().flatten().find(|d| d.instance == instance).map(|d| d.bus.clone());
        if let Some(bus) = bus.filter(|b| self.machines[i].status.usb.contains(b)) {
            self.ask_vm(name, json!({ "op": "usb-away", "bus": bus }), cx);
        }
        let last = self.machines[i].saved.usb.iter().all(|d| d.instance == instance);
        // Without devices it needs no USB controller either, from its next start.
        self.machines[i].vm.usb &= !last;
        self.adjust(name, cx, |s| {
            s.usb.retain(|d| d.instance != instance);
            s.vm.usb &= !last;
        });
    }

    /// Opens the list of this PC's devices, to pick one for the VM.
    pub fn pick_usb(app: Entity<Self>, name: String, window: &mut Window, cx: &mut App) {
        window.defer(cx, move |window, cx| {
            let title = format!("USB devices for {name}");
            let form = cx.new(|cx| {
                let _changes = cx.observe(&app, |_, _, cx| cx.notify());
                // A device that is plugged in now shows, too.
                let look = app.downgrade();
                let _looking = cx.spawn(async move |_, cx| {
                    while look.update(cx, |app, cx| app.look_for_usb(cx)).is_ok() {
                        cx.background_executor().timer(Duration::from_millis(2100)).await;
                    }
                });
                Picker { app, name, picked: String::new(), _changes, _looking }
            });
            window.open_dialog(cx, move |dialog, _, _| dialog.title(title.clone()).w(px(560.)).child(form.clone()));
        });
    }

    /// In the bar above the screen of a VM.
    pub fn usb_button(&self, name: &str, place: &str, cx: &Context<Self>) -> Option<Button> {
        let m = self.machines.iter().find(|m| m.vm.name == name && m.running && !self.locked(name))?;
        if m.vm.is_iso() && !m.vm.virtio {
            return None;
        }
        let (app, name) = (cx.entity(), name.to_owned());
        let button = Button::new(SharedString::from(format!("usb-{place}-{name}"))).icon(icon("usb")).ghost().selected(!m.status.usb.is_empty());
        let button = if place == "tile" { button.xsmall() } else { button.small() };
        Some(button.accessibility_label(format!("USB devices of {name}")).tooltip("USB devices").on_click(move |_, window, cx| Self::pick_usb(app.clone(), name.clone(), window, cx)))
    }

    /// A device that was added to a VM. `list`: among those of other VMs.
    fn own_usb(&self, i: usize, n: usize, list: bool, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let own = m.saved.usb[n].clone();
        let (name, running, busy) = (m.vm.name.clone(), m.running, !self.usb.busy.is_empty());
        let now = self.usb.devices.iter().flatten().find(|d| d.instance == own.instance).cloned();
        let here = now.as_ref().is_some_and(|d| m.status.usb.contains(&d.bus));
        let about = match &now {
            Some(_) if here => "Connected",
            Some(d) if d.taken => "In use by another VM",
            Some(_) => "Not connected",
            None if self.usb.looked.is_none() => "",
            None => "Not plugged in",
        };
        let place = now.as_ref().map(|d| format!(". Port {}", d.bus)).unwrap_or_default();
        let key = |what: &str| SharedString::from(format!("usb-{what}-{name}-{}", own.instance));
        // The list has the same device once for every VM it was added to.
        let of = if list { format!("{} of {name}", own.name) } else { own.name.clone() };
        let option = |what: &'static str, label: &'static str, tip: &'static str, on: bool, set: fn(&mut Own, bool)| {
            let (vm, instance) = (name.clone(), own.instance.clone());
            Checkbox::new(key(what)).checked(on).label(label).tooltip(tip).accessibility_label(format!("{label}: {of}")).on_click(cx.listener(move |this, on: &bool, _, cx| {
                let on = *on;
                this.adjust(&vm, cx, |s| s.usb.iter_mut().filter(|d| d.instance == instance).for_each(|d| set(d, on)));
                cx.notify();
            }))
        };
        let vm_too = option("vm", "Reconnect after VM restart", "Connect it again when the VM has restarted, or was shut down and started", own.after_vm, |d, on| d.after_vm = on);
        let pc_too = option("pc", "Reconnect after PC restart", "Connect it when the VM starts for the first time after this PC has restarted, or you have signed in again", own.after_pc, |d, on| d.after_pc = on);
        let vm = name.clone();
        let button = match now {
            Some(d) if here => Button::new(key("out")).label("Disconnect").accessibility_label(format!("Disconnect {of}")).small().w(px(92.)).tooltip("Close or eject it in the VM first").on_click(cx.listener(move |this, _, _, cx| this.ask_vm(&vm, json!({ "op": "usb-away", "bus": d.bus }), cx))),
            now => {
                let able = running && !busy && now.as_ref().is_some_and(|d| !d.taken) && m.status.usb.len() < MOST;
                Button::new(key("in")).label("Connect").accessibility_label(format!("Connect {of}")).small().w(px(92.)).disabled(!able).tooltip(if running { "Windows lets go of it until it is disconnected" } else { "Start the VM first" }).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(d) = &now {
                        this.connect_usb(&vm, d, cx);
                    }
                }))
            }
        };
        let (vm, instance, device) = (name.clone(), own.instance.clone(), own.name.clone());
        let remove = Button::new(key("remove")).icon(icon("x")).ghost().small().accessibility_label(format!("Remove {of}")).tooltip("Remove it from the VM").on_click(cx.listener(move |_, _, window, cx| {
            let (vm, instance) = (vm.clone(), instance.clone());
            ask_first(cx.entity(), format!("Remove {device} from {vm}?"), "Nothing on the device is changed. If it is connected, Windows gets it back, so eject it in the VM first.", "Remove", window, cx, move |this, _, cx| this.remove_usb(&vm, &instance, cx));
        }));
        let about = if list { format!("{name}. {about}{place} || {}", own.id) } else { format!("{about}{place} || {}", own.id) };
        row("usb", own.name.clone(), about, &t).child(v_flex().flex_none().gap_1().child(vm_too).child(pc_too)).child(button).child(remove)
    }

    /// What hardware of this PC the VMs have.
    pub fn hardware_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.look_for_usb(cx))).detach();
        let vms: Vec<_> = (0..self.machines.len()).filter(|i| !self.machines[*i].vm.master && !self.locked(&self.machines[*i].vm.name)).collect();
        let mut rows: Vec<_> = vms.iter().flat_map(|i| (0..self.machines[*i].saved.usb.len()).map(move |n| (*i, n))).map(|(i, n)| self.own_usb(i, n, true, cx)).collect();
        if rows.is_empty() {
            rows.push(row("info", "No VM has a USB device", "Add one under Hardware on the VM's page", &t));
        }
        if self.machines.iter().any(|m| self.locked(&m.vm.name)) {
            rows.push(row("lock", "Locked VMs are left out", "Unlock a VM to see its devices", &t));
        }
        rows.extend(self.usb_state(&t, cx));
        let added = |d: &Device| vms.iter().any(|i| self.machines[*i].saved.usb.iter().any(|o| o.instance == d.instance));
        let mut others: Vec<_> = self.usb.devices.iter().flatten().filter(|d| !added(d)).map(|d| {
            row("usb", d.name.clone(), format!("Port {}, {}", d.bus, d.id), &t).child(value(if d.taken { "In use" } else { "In Windows" }, &t))
        }).collect();
        if others.is_empty() {
            let (name, about) = if self.usb.devices.is_none() && self.usb.looked.is_some() { ("The devices of this PC cannot be listed", "Add a USB device to a VM, and usbipd-win is offered") } else { ("No other devices", "") };
            others.push(row("info", name, about, &t));
        }
        let body = v_flex().gap_6().child(card("USB devices of the VMs", &t, rows)).child(card("Other USB devices of this PC", &t, others));
        crate::page("Hardware", div(), body, &t)
    }

    pub fn usb_card(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let name = m.vm.name.clone();
        if m.vm.is_iso() && !m.vm.virtio {
            return card("USB devices", &t, vec![row("info", "Needs the fast virtual hardware", "Choose Fast (virtio) above", &t)]);
        }
        let mut rows = vec![];
        if !m.saved.usb.is_empty() {
            // This only draws, so the looking comes after it.
            cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.look_for_usb(cx))).detach();
        }
        rows.extend((0..m.saved.usb.len()).map(|n| self.own_usb(i, n, false, cx)));
        rows.extend(self.usb_state(&t, cx));
        rows.push(row("plus", "Add a USB device", "Pick one that is plugged into this PC || The VM gets a USB controller with its first device. That is one more thing between it and the PC, so add devices only where you need them", &t).child(
            Button::new("add-usb").label("Add").accessibility_label("Add a USB device").small().on_click(cx.listener(move |_, _, window, cx| Self::pick_usb(cx.entity(), name.clone(), window, cx))),
        ));
        card("USB devices", &t, rows)
    }

    /// What it waits for, or what went wrong.
    fn usb_state(&self, t: &Theme, cx: &Context<Self>) -> Option<Div> {
        if !self.usb.busy.is_empty() {
            return Some(row("loader", self.usb.busy.clone(), "", t));
        }
        let app = cx.entity();
        (!self.usb.error.is_empty()).then(|| row("triangle-alert", "USB does not work", self.usb.error.clone(), t).child(Button::new("usb-again").label("Try again").small().on_click(move |_, _, cx| app.update(cx, |this, cx| {
            this.usb.error.clear();
            this.usb.looked = None;
            this.look_for_usb(cx);
            cx.notify();
        }))))
    }
}

/// This PC's devices, to pick one for a VM.
struct Picker {
    app: Entity<Microman>,
    name: String,
    /// The device's `instance`.
    picked: String,
    _changes: Subscription,
    _looking: Task<()>,
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let state = self.app.update(cx, |app, cx| app.usb_state(&t, cx));
        let app = self.app.read(cx);
        let Some(m) = app.machines.iter().find(|m| m.vm.name == self.name && !app.locked(&self.name)) else { return div().child("The VM is locked.") };
        let (running, has, own) = (m.running, m.status.usb.clone(), m.saved.usb.clone());
        let (busy, looked, devices) = (!app.usb.busy.is_empty(), app.usb.looked.is_some(), app.usb.devices.clone());
        let missing = looked && devices.is_none();
        let devices = devices.unwrap_or_default();
        let mut rows = vec![];
        if missing {
            let main = self.app.clone();
            rows.push(
                row("download", "usbipd-win", format!("Version {VERSION}, a program of its own || Windows lets go of a USB device only for a driver, and this program has one that is signed for Secure Boot. It comes from its own project on GitHub. {} needs it only for USB. Some anti-cheat programs may object to its driver. It opens a port to the PCs near you, which is closed again here. WSL needs that port for USB: turn on the firewall rule usbipd if you use that", crate::brand::NAME), &t).child(
                    Button::new("install-usbipd").label("Install").small().disabled(busy).on_click(move |_, window, cx| {
                        ask_first(main.clone(), format!("Install usbipd-win {VERSION}?"), "It is made by the usbipd-win project, not by us, and adds two signed drivers to Windows. Windows asks for your permission next.", "Install", window, cx, |this, _, cx| {
                            this.usb_work("Installing usbipd-win", cx, install, |_, _| ());
                        });
                    }),
                ),
            );
        } else if looked && devices.is_empty() {
            rows.push(row("info", "Nothing is plugged in", "Plug in a device and it shows here", &t));
        }
        for d in &devices {
            let here = has.contains(&d.bus);
            let about = if here { "In this VM" } else if d.taken { "In use by another VM" } else if own.iter().any(|o| o.instance == d.instance) { "Added, not connected" } else { "In Windows" };
            let (on, instance) = (self.picked == d.instance, d.instance.clone());
            rows.push(
                row("usb", d.name.clone(), format!("{about}. Port {}, {}", d.bus, d.id), &t)
                    .when(on, |r| r.bg(t.list_active))
                    .child(if d.taken && !here { value("In use", &t).into_any_element() } else {
                        Button::new(SharedString::from(format!("pick-{}", d.instance))).label(if on { "Picked" } else { "Pick" }).accessibility_label(format!("Pick {}", d.name)).small().selected(on).on_click(cx.listener(move |this, _, _, cx| {
                            this.picked = instance.clone();
                            cx.notify();
                        })).into_any_element()
                    }),
            );
        }
        rows.extend(state);
        let picked = devices.into_iter().find(|d| d.instance == self.picked && (!d.taken || has.contains(&d.bus)));
        let here = picked.as_ref().is_some_and(|d| has.contains(&d.bus));
        let what = if here { "Disconnect" } else if running { "Connect" } else { "Add" };
        let able = picked.is_some() && !busy && (here || has.len() < MOST);
        v_flex()
            .gap_4()
            .text_sm()
            .child(div().id("usb-devices").max_h(px(360.)).overflow_y_scroll().child(card("", &t, rows)))
            .child(div().text_color(t.muted_foreground).child("Windows lets go of the device while it is connected, and the VM can do anything with it. Close its files first, and do not pick the keyboard or mouse you work with."))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(Button::new("usb-close").label("Close").accessibility_label("Close the USB devices").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("usb-go").label(what).accessibility_label(format!("{what} the picked device")).primary().disabled(!able).on_click(cx.listener(move |this, _, window, cx| {
                        let Some(d) = picked.clone() else { return };
                        let (app, name) = (this.app.clone(), this.name.clone());
                        app.update(cx, |app, cx| if here { app.ask_vm(&name, json!({ "op": "usb-away", "bus": d.bus }), cx) } else { app.choose_usb(&name, &d, cx) });
                        // Windows' question comes next, and its answer shows here.
                        if here || d.shared {
                            window.close_dialog(cx);
                        }
                    }))),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::path::Path;

    use super::{SHA256, SIZE, ask, read, steps};

    #[test]
    fn reads_the_list() {
        let text = br#"{"Devices":[
            {"BusId":"2-1","ClientIPAddress":null,"Description":"USB Mass Storage Device","InstanceId":"USB\\VID_0781&PID_5581\\1","IsForced":false,"PersistedGuid":null,"StubInstanceId":null},
            {"BusId":"1-10","ClientIPAddress":"127.0.0.1","Description":"","InstanceId":"USB\\VID_1050&PID_0407\\2","IsForced":false,"PersistedGuid":"a","StubInstanceId":"b"},
            {"BusId":null,"Description":"Gone","InstanceId":"USB\\VID_1&PID_2\\3","PersistedGuid":"c"},
            {"BusId":"1-2 & calc","Description":"Bad","InstanceId":""}]}"#;
        let d = read(text).unwrap();
        assert_eq!(d.iter().map(|d| (d.bus.as_str(), d.name.as_str(), d.id.as_str(), d.shared, d.taken)).collect::<Vec<_>>(), [
            ("1-10", "USB device", "1050:0407", true, true),
            ("2-1", "USB Mass Storage Device", "0781:5581", false, false),
        ]);
        assert!(read(b"no").is_err() && read(b"{}").is_err());
    }

    #[test]
    fn connects_again_when_wanted() {
        let own = |after_vm, after_pc| super::Own { instance: "a".into(), name: "a".into(), id: "a".into(), after_vm, after_pc, session: "1".into() };
        assert!(own(true, false).wanted("1") && !own(true, false).wanted("2"));
        assert!(!own(false, true).wanted("1") && own(false, true).wanted("2"));
        assert!(!super::session().is_empty() && super::session() == super::session());
    }

    #[test]
    fn asks_for_a_device() {
        struct Both(std::io::Cursor<Vec<u8>>, Vec<u8>);
        impl Read for Both {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(b)
            }
        }
        impl Write for Both {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.1.write(b)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut answer = vec![1, 0x11, 0, 3, 0, 0, 0, 0];
        answer.resize(320, 0);
        answer[8 + 299] = 3;
        let mut both = Both(std::io::Cursor::new(answer), vec![]);
        assert_eq!(ask(&mut both, "1-4").unwrap(), 2);
        assert_eq!((both.1.len(), &both.1[..12]), (40, &[1, 0x11, 0x80, 3, 0, 0, 0, 0, b'1', b'-', b'4', 0][..]));
        let mut busy = Both(std::io::Cursor::new(vec![1, 0x11, 0, 3, 0, 0, 0, 2]), vec![]);
        assert!(ask(&mut busy, "1-4").unwrap_err().to_string().contains("in use"));
    }

    #[test]
    fn the_file_name_cannot_end_the_command() {
        assert!(steps(Path::new(r"C:\Users\O'Neil\a.msi")).starts_with(r"$f='C:\Users\O''Neil\a.msi'; "));
        assert!(!steps(Path::new("a")).contains('"') && SHA256.len() == 64 && SIZE > 0);
    }
}
