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
use gpui_kit::component::button::Button;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use serde_json::{Value, json};

use crate::look::{card, row, value};
use crate::sure::ask_first;
use crate::Microman;

/// usbipd-win. Another version: change all four, and try a real device.
const VERSION: &str = "5.3.0";
const FILE: &str = "https://github.com/dorssel/usbipd-win/releases/download/v5.3.0/usbipd-win_5.3.0_x64.msi";
const SIZE: u64 = 4_501_504;
const SHA256: &str = "1c984914aec944de19b64eff232421439629699f8138e3ddc29301175bc6d938";
const PORT: u16 = 3240;

/// How many a VM can have at a time.
pub const MOST: usize = 6;

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// Where it is plugged in, such as "1-4". What usbipd calls it.
    pub bus: String,
    pub name: String,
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
        Some(Device {
            bus: bus.into(),
            name: d["Description"].as_str().filter(|n| !n.is_empty()).unwrap_or("USB device").into(),
            id: format!("{}:{}", part("vid_"), part("pid_")),
            shared: full("PersistedGuid"),
            taken: full("ClientIPAddress"),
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
fn list() -> Result<Option<Vec<Device>>> {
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

    fn connect_usb(&mut self, name: &str, device: &Device, cx: &mut Context<Self>) {
        let request = json!({ "op": "usb", "bus": device.bus, "name": device.name });
        if device.shared {
            return self.ask_vm(name, request, cx);
        }
        let (name, bus) = (name.to_owned(), device.bus.clone());
        self.usb_work("Waiting for your OK to Windows' question", cx, move || {
            ensure!(is_bus(&bus), "\"{bus}\" is no USB port");
            elevated(&program().context("usbipd-win is not installed")?, &format!("bind --busid {bus}"))
        }, move |this, cx| this.ask_vm(&name, request, cx));
    }

    pub fn usb_card(&self, i: usize, locked: bool, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let vm = self.machines[i].vm.clone();
        let running = self.machines[i].running;
        let mut rows = vec![
            row("usb", "USB devices", "Plug devices of this PC into the VM || Off for a new VM. The VM then has a USB controller, which is one more thing between it and the PC, so leave it off where you do not need it", &t).child(
                Switch::new("usb").checked(vm.usb).disabled(locked).accessibility_label("USB devices").on_click(cx.listener(move |this, on: &bool, _, cx| {
                    let on = *on;
                    this.set_vm(Some(i), cx, |vm| vm.usb = on);
                })),
            ),
        ];
        if !vm.usb {
            return card("USB", &t, rows);
        }
        if vm.is_iso() && !vm.virtio {
            rows.push(row("info", "Needs the fast virtual hardware", "Choose Fast (virtio) above", &t));
            return card("USB", &t, rows);
        }
        // This only draws, so the looking comes after it.
        cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.look_for_usb(cx))).detach();
        let busy = !self.usb.busy.is_empty();
        let has: Vec<_> = self.machines[i].status.usb.clone();
        match &self.usb.devices {
            None if self.usb.looked.is_none() => {}
            None => rows.push(
                row("download", "usbipd-win", format!("Version {VERSION}, a program of its own || Windows lets go of a USB device only for a driver, and this program has one that is signed for Secure Boot. It comes from its own project on GitHub. {} needs it only for USB. Some anti-cheat programs may object to its driver. It opens a port to the PCs near you, which is closed again here. WSL needs that port for USB: turn on the firewall rule usbipd if you use that", crate::brand::NAME), &t).child(
                    Button::new("install-usbipd").label("Install").small().disabled(busy).on_click(cx.listener(|_, _, window, cx| {
                        ask_first(cx.entity(), format!("Install usbipd-win {VERSION}?"), "It is made by the usbipd-win project, not by us, and adds two signed drivers to Windows. Windows asks for your permission next.", "Install", window, cx, |this, _, cx| {
                            this.usb_work("Installing usbipd-win", cx, install, |_, _| ());
                        });
                    })),
                ),
            ),
            Some(devices) => {
                let devices = devices.clone();
                if devices.is_empty() {
                    rows.push(row("info", "Nothing is plugged in", "Plug in a device and it shows here", &t));
                }
                for d in devices {
                    let here = has.contains(&d.bus);
                    let about = if here { "In this VM" } else if d.taken { "In another VM" } else { "In Windows" };
                    let line = row("usb", d.name.clone(), format!("{about}. Port {}, {}", d.bus, d.id), &t);
                    let (name, label) = (vm.name.clone(), format!("{} {}", if here { "Disconnect" } else { "Connect" }, d.name));
                    rows.push(if here {
                        line.child(Button::new(SharedString::from(format!("usb-{}", d.bus))).label("Disconnect").accessibility_label(label).small().tooltip("Close or eject it in the VM first").on_click(cx.listener(move |this, _, _, cx| this.ask_vm(&name, json!({ "op": "usb-away", "bus": d.bus }), cx))))
                    } else if d.taken {
                        line.child(value("In use", &t))
                    } else {
                        line.child(Button::new(SharedString::from(format!("usb-{}", d.bus))).label("Connect").accessibility_label(label).small().disabled(busy || !running || has.len() >= MOST).tooltip(if running { "Windows lets go of it until it is disconnected" } else { "Start the VM first" }).on_click(cx.listener(move |_, _, window, cx| {
                            let (name, d) = (name.clone(), d.clone());
                            let text = "Windows lets go of it, and the VM can do anything with it. Do not choose the keyboard or mouse you work with. Close files that are open on it first.";
                            ask_first(cx.entity(), format!("Connect {} to {name}?", d.name), text, "Connect", window, cx, move |this, _, cx| this.connect_usb(&name, &d, cx));
                        })))
                    });
                }
            }
        }
        if busy {
            rows.push(row("loader", self.usb.busy.clone(), "", &t));
        } else if !self.usb.error.is_empty() {
            rows.push(row("triangle-alert", "USB does not work", self.usb.error.clone(), &t).child(Button::new("usb-again").label("Try again").small().on_click(cx.listener(|this, _, _, cx| {
                this.usb.error.clear();
                this.usb.looked = None;
                this.look_for_usb(cx);
                cx.notify();
            }))));
        }
        card("USB", &t, rows)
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
