//! What is left to do in a VM that was installed from an ISO file, and its DVDs.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::iso::DRIVERS;
use crate::look::{card, row, tall, value};
use crate::pages::choose;
use crate::template::Vm;
use crate::{Microman, icon, look, note, option};

/// Commands that install and start the QEMU guest agent.
pub fn agent_commands(os: &str) -> Option<&'static str> {
    Some(match os {
        "apt" => "sudo apt update\nsudo apt install -y qemu-guest-agent\nsudo systemctl start qemu-guest-agent",
        "dnf" => "sudo dnf install -y qemu-guest-agent\nsudo systemctl start qemu-guest-agent",
        "pacman" => "sudo pacman -Syu --needed qemu-guest-agent\nsudo systemctl start qemu-guest-agent",
        "zypper" => "sudo zypper install -y qemu-guest-agent\nsudo systemctl start qemu-guest-agent",
        "apk" => "apk add qemu-guest-agent\nrc-update add qemu-guest-agent\nrc-service qemu-guest-agent start",
        _ => return None,
    })
}

/// Installs apps in Windows, from PowerShell: with winget, which asks about
/// their terms by itself, or with the maker's script where winget has none.
/// Nothing if one of them is not for Windows.
pub fn windows_command(apps: &[&str]) -> Option<String> {
    let (mut names, mut commands) = (vec![], vec![]);
    for app in apps {
        let entry = crate::store::known(app)?;
        match (entry["winget"].as_str(), entry["script"].as_str()) {
            (Some(id), _) => names.push(id.to_owned()),
            (_, Some(address)) => commands.push(format!("irm {address} | iex")),
            _ => return None,
        }
    }
    if !names.is_empty() {
        commands.insert(0, format!("winget install --exact {}", names.join(" ")));
    }
    (!commands.is_empty()).then(|| commands.join("; "))
}

const SHARE: &str = "sudo mkdir -p /mnt/shared\nsudo mount -t 9p -o trans=virtio,version=9p2000.L clxqtshare /mnt/shared";

impl Microman {
    /// The VM's hardware can only be exchanged while it is off, its DVDs always.
    pub fn set_vm(&mut self, i: Option<usize>, cx: &mut Context<Self>, f: impl FnOnce(&mut Vm)) {
        match i {
            Some(i) => f(&mut self.machines[i].vm),
            None => f(&mut self.draft),
        }
        self.check(cx);
    }

    fn insert(&mut self, i: Option<usize>, drive: usize, dvd: &str, cx: &mut Context<Self>) {
        // A VM that is there already gets the file, a new one when it is made.
        let dvd = if i.is_some() { self.iso_file(dvd) } else { Ok(dvd.to_owned()) };
        match dvd {
            Ok(dvd) => self.set_vm(i, cx, |vm| if drive == 0 { vm.dvd = dvd } else { vm.dvd2 = dvd }),
            Err(e) => self.say(e, cx),
        }
    }

    /// Takes out what is in the DVD drives. The VM may be running.
    pub fn eject(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(i) = self.at(name) else { return };
        self.set_vm(Some(i), cx, |vm| {
            vm.dvd.clear();
            vm.dvd2.clear();
        });
        self.say("The DVD is out. Put it back under Hardware or After install", cx);
    }

    fn dvd_row(&self, i: Option<usize>, drive: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let vm = i.map_or(&self.draft, |i| &self.machines[i].vm);
        let dvd = if drive == 0 { &vm.dvd } else { &vm.dvd2 };
        let have: Vec<_> = self.iso_sources().into_iter().filter(|s| self.has_iso(&s.id)).map(|s| (format!("iso.{}", s.id), s.name)).collect();
        let (app, name) = (cx.entity(), if drive == 0 { "DVD drive" } else { "Second DVD drive" });
        let change = Button::new(("dvd", drive)).label("Change").icon(icon("chevron-down")).small().accessibility_label(format!("Change the {}", name.to_lowercase())).dropdown_menu(move |menu, _, _| {
            let menu = have.iter().fold(menu, |menu, (dvd, name)| {
                let (app, dvd) = (app.clone(), dvd.clone());
                menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| app.update(cx, |this, cx| this.insert(i, drive, &dvd, cx))))
            });
            let app = app.clone();
            menu.item(PopupMenuItem::new("Choose a file").on_click(move |_, _, cx| app.update(cx, |_, cx| choose(true, cx, move |this, path, cx| this.insert(i, drive, &path, cx)))))
        });
        let about = if dvd.is_empty() { "Empty".into() } else { self.iso_name(dvd) };
        row("disc-3", name, about, &t)
            .child(change)
            .when(!dvd.is_empty(), |d| {
                d.child(Button::new(("eject", drive)).label("Eject").icon(icon("eject")).small().accessibility_label(format!("Take out the {}", if drive == 0 { "DVD" } else { "second DVD" })).on_click(cx.listener(move |this, _, _, cx| this.insert(i, drive, "", cx))))
            })
    }

    /// DVDs, what to start from, and how fast the virtual hardware is.
    pub fn dvd_card(&self, i: Option<usize>, locked: bool, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let vm = i.map_or(&self.draft, |i| &self.machines[i].vm);
        let dvd_first = vm.boot.first().is_some_and(|b| b == "dvd");
        let boot = [("Disk", false), ("DVD", true)].map(|(name, dvd)| {
            option(name, &t, dvd == dvd_first).on_click(cx.listener(move |this, _, _, cx| {
                this.set_vm(i, cx, |vm| vm.boot = if dvd { ["dvd", "disk"] } else { ["disk", "dvd"] }.map(String::from).to_vec());
            }))
        });
        let kind = [("Works with anything", false), ("Fast (virtio)", true)].map(|(name, fast)| {
            option(name, &t, fast == vm.virtio).on_click(cx.listener(move |this, _, _, cx| this.set_vm(i, cx, |vm| vm.virtio = fast)))
        });
        let first = row("list-ordered", "Start from", "Press Esc at the start to choose once || An empty disk is passed over, so an installer starts the first time. Press Esc right after the start to choose once", &t);
        let speed = row("zap", "Virtual hardware", "Windows needs drivers first || Linux has the drivers for fast hardware. Windows needs them installed first", &t);
        card("Installation", &t, vec![
            self.dvd_row(i, 0, cx),
            self.dvd_row(i, 1, cx),
            if locked { first.child(value(if dvd_first { "DVD" } else { "Disk" }, &t)) } else { first.children(boot) },
            if locked { speed.child(value(if vm.virtio { "Fast (virtio)" } else { "Works with anything" }, &t)) } else { speed.children(kind) },
        ])
    }

    /// Firmware, Secure Boot and the TPM.
    pub fn security_card(&self, i: Option<usize>, locked: bool, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let vm = i.map_or(&self.draft, |i| &self.machines[i].vm);
        let mut rows = vec![];
        if vm.is_iso() {
            let kind = [("BIOS", false), ("UEFI", true)].map(|(name, uefi)| {
                option(name, &t, uefi == vm.uefi).on_click(cx.listener(move |this, _, _, cx| {
                    this.set_vm(i, cx, |vm| (vm.uefi, vm.secure_boot) = (uefi, uefi && vm.secure_boot));
                }))
            });
            let firmware = row("cpu", "Firmware", "Choose before you install || Choose before you install: an installed system starts only with the one it was installed with", &t);
            rows.push(if locked { firmware.child(value(crate::template::firmware(vm.uefi), &t)) } else { firmware.children(kind) });
            let about = "Starts only systems signed with Microsoft's keys, such as Windows, Ubuntu, Fedora and Debian. Needs UEFI";
            rows.push(row("shield-check", "Secure Boot", about, &t).child(
                Switch::new("secure-boot").accessibility_label("Secure Boot").checked(vm.secure_boot).disabled(locked || !vm.uefi).on_click(cx.listener(move |this, on: &bool, _, cx| {
                    let on = *on;
                    this.set_vm(i, cx, |vm| vm.secure_boot = on);
                })),
            ));
        }
        rows.push(row("key-round", "TPM 2.0", "For BitLocker, Windows Hello and more || A security chip of its own, for BitLocker, Windows Hello and disk encryption in the VM", &t).child(
            Switch::new("tpm").accessibility_label("TPM 2.0").checked(vm.tpm).disabled(locked).on_click(cx.listener(move |this, on: &bool, _, cx| {
                let on = *on;
                this.set_vm(i, cx, |vm| vm.tpm = on);
            })),
        ));
        let open = i.is_some_and(|i| !self.locks.protected(&self.machines[i].vm.name));
        let about = match (vm.tpm, vm.clone_of.is_empty(), open) {
            (false, ..) => None,
            (_, false, _) => Some("A clone gets a new TPM. If its master uses BitLocker, the clone asks for the recovery key the first time."),
            (_, _, true) => Some("This VM is not protected, so anyone who can read its folder or its backups can also read the keys in its TPM. Protect it on its Summary page to encrypt them."),
            _ => None,
        };
        card("Firmware and TPM", &t, rows).children(about.map(|text| note(text.into(), &t)))
    }

    fn command(&self, text: &'static str, id: &'static str, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        h_flex()
            .items_start()
            .gap_2()
            .child(div().flex_1().min_w_0().p_3().rounded(t.radius).bg(t.background).font_family(t.mono_font_family.clone()).text_size(px(13.)).children(text.lines().map(|l| div().child(l))))
            .child(Button::new(id).icon(icon("copy")).small().tooltip("Copy").accessibility_label("Copy the commands").on_click(move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
                window.push_notification("Copied", cx);
            }))
    }

    fn windows_apps_card(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let toggle: crate::chooser::Toggle = std::rc::Rc::new(|this, id, cx| {
            crate::chooser::tick(&mut this.windows_apps, id);
            cx.notify();
        });
        let list = self.app_list("windows-apps", Some(crate::chooser::Pick { chosen: &self.windows_apps, had: &[], toggle, windows: true, system: "", three_d: None }), &[], 480., cx);
        let wanted: Vec<String> = self.windows_apps.iter().filter(|id| windows_command(&[id.as_str()]).is_some()).cloned().collect();
        let ids: Vec<&str> = wanted.iter().map(String::as_str).collect();
        let command = windows_command(&ids).unwrap_or_default();
        let (copied, name, keyboard) = (command.clone(), m.vm.name.clone(), m.saved.keyboard.clone());
        let about = look::explained("Installed by Windows' own winget || Windows 11 and Windows Server 2025 have winget. It gets the apps from their makers and keeps them up to date with winget upgrade --all. Gitea CLI is not in winget and comes with its maker's own script", &t).pl_1().text_sm().text_color(t.muted_foreground);
        let mut rows = vec![];
        if !ids.is_empty() {
            let buttons = h_flex()
                .gap_2()
                .child(Button::new("install-winget").label("Install").icon(icon("download")).small().primary().disabled(!m.has_agent()).tooltip(if m.has_agent() { "Opens a window in the VM" } else { "Needs the VM running, with its guest agent" }).accessibility_label("Install the apps in the VM").on_click(cx.listener({
                    let (name, ids) = (name.clone(), wanted.clone());
                    move |this, _, _, cx| this.ask_vm(&name, serde_json::json!({ "op": "install", "apps": ids }), cx)
                })))
                .child(Button::new("copy-winget").label("Copy").icon(icon("copy")).small().accessibility_label("Copy the install command").on_click(move |_, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                    window.push_notification("Copied", cx);
                }))
                .child(Button::new("type-winget").label("Type it in the VM").icon(icon("keyboard")).small().disabled(!m.running).on_click(cx.listener({
                    let command = command.clone();
                    move |this, _, window, cx| {
                        let done = this.live(&name).map(|l| l.read(cx).type_text(&command, &keyboard));
                        match done {
                            Some(Ok(())) => window.push_notification("Typed. Press Enter in the VM.", cx),
                            Some(Err(e)) => this.say(format!("Not typed: {e:#}"), cx),
                            None => this.say("Start the VM first.", cx),
                        }
                    }
                })));
            let shown = div().w_full().p_3().rounded(t.radius).bg(t.background).font_family(t.mono_font_family.clone()).text_size(px(13.)).child(command);
            rows.push(tall("terminal", "Install", "Sign in to Windows in the VM first || Install opens a window in the VM, where you answer what winget asks. It needs the guest agent. Without one, open Terminal in the VM and let the command be typed there: the VM's keyboard layout must be the one chosen for it here", &t, v_flex().gap_2().child(shown).child(buttons)));
        }
        v_flex()
            .gap_2()
            .child(div().pl_1().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(t.muted_foreground).child("Apps"))
            .child(about)
            .child(list)
            .when(!rows.is_empty(), |d| d.child(card("", &t, rows)))
    }

    /// The tab "After install".
    pub fn guide(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let vm = &m.vm;
        let windows = vm.os == "windows";
        let agent = &m.status.agent;
        let mut steps: Vec<Div> = vec![];
        let mut step = |name: &str, about: &str, body: Option<AnyElement>| {
            let name = format!("{}. {name}", steps.len() + 1);
            let line = match body {
                Some(body) => tall("circle", name, about.to_owned(), &t, body),
                None => row("circle", name, about.to_owned(), &t),
            };
            steps.push(line);
        };
        let network = "The network sets itself up: the VM gets the addresses that are chosen for it, over IPv4 and IPv6.";
        let key = if windows && vm.uefi { " When it says Press any key to boot from CD or DVD, click the screen and press a key." } else { "" };
        step("Install the system", &format!("Start the VM and follow its installer || Start the VM and follow its installer.{key} {network}"), None);
        if windows {
            step("Install the drivers and the guest agent", "Run virtio-win-guest-tools.exe in the VM || In the VM, open the DVD with the drivers and run virtio-win-guest-tools.exe. If it is missing, put it in the second DVD drive below. The installer of Windows itself needs no drivers here", None);
            if !vm.dvd2.is_empty() || self.has_iso(DRIVERS) {
                step("Take a snapshot", "With the VM shut down || Shut the VM down first. If the next step does not work, you can go back", None);
            }
            step("Turn on the fast hardware", "Choose Fast (virtio) below || With the VM shut down, choose Fast (virtio) for the virtual hardware below. If Windows does not start with it, choose Works with anything again", None);
        } else if let Some(commands) = agent_commands(&vm.os) {
            step("Install the guest agent", "In a terminal in the VM || In a terminal in the VM. It lets the VM shut down properly and shows here what runs in it", Some(self.command(commands, "copy-agent", cx).into_any_element()));
            step("Drivers", "Nothing to do || Nothing to do. Linux has the virtio drivers for the disk, network and screen already", None);
        } else {
            step("Install the guest agent", "The package qemu-guest-agent || Look for a package named qemu-guest-agent. It lets the VM shut down properly. Without one, the VM still works", None);
        }
        if !vm.dvd.is_empty() {
            step("Take out the DVD", "With the button below || With the button below, so that the installer does not start again", None);
        }
        let found = if !agent.is_empty() { format!("Found. The VM runs {agent}") } else if m.running { "Not found yet. The VM is running, but no agent answers".into() } else { "Shows here when the VM runs".into() };
        let name = vm.name.clone();
        let share = (vm.virtio && !windows).then(|| {
            let folder = m.saved.share.folder.display().to_string();
            let on = Switch::new("iso-share").accessibility_label("Shared folder").checked(m.saved.share.on).on_click(cx.listener(move |this, on: &bool, _, cx| {
                let on = *on;
                this.adjust(&name, cx, |s| s.share.on = on);
            }));
            let mut rows = vec![row("folder", "Shared folder", format!("{folder}. Counts from the next start"), &t).child(on)];
            if m.saved.share.on {
                rows.push(tall("terminal", "In the VM", "Under /mnt/shared until it restarts || Shows the folder under /mnt/shared until the VM restarts", &t, self.command(SHARE, "copy-share", cx)));
            }
            card("Sharing", &t, rows)
        });
        let locked = m.running || !m.busy.is_empty();
        v_flex()
            .gap_6()
            .child(card("Guest agent", &t, vec![row(if agent.is_empty() { "circle-dashed" } else { "circle-check" }, "QEMU guest agent", found, &t)]))
            .child(card("What to do", &t, steps))
            .when(windows, |d| d.child(self.windows_apps_card(i, cx)))
            .child(self.dvd_card(Some(i), locked, cx))
            .children(share)
            .child(note("Some features need the ready-made Debian || Copy and paste, the file panel and terminals work only in the ready-made Debian. Updates come from the system itself.".into(), &t))
    }
}

#[cfg(test)]
mod tests {
    use crate::template::KINDS;

    #[test]
    fn apps_for_windows() {
        let library = crate::template::Library::builtin().unwrap();
        assert!(["godot", "gitea-cli", "netbird"].iter().all(|a| library.app(a).is_some()));
        assert_eq!((super::windows_command(&["windows-apps"]), super::windows_command(&["godot", "x"]), super::windows_command(&[])), (None, None, None));
        let all = super::windows_command(&["gitea-cli", "godot", "netbird"]).unwrap();
        assert_eq!(all, "winget install --exact GodotEngine.GodotEngine Netbird.Netbird; irm https://gitea.com/gitea/cli/raw/branch/main/scripts/install.ps1 | iex");
        assert!(crate::typing::text(&all, "se").is_ok() && crate::typing::text(&all, "us").is_ok());
    }

    #[test]
    fn every_linux_has_commands() {
        for (os, _) in KINDS {
            assert_eq!(super::agent_commands(os).is_some(), !matches!(os, "windows" | "drivers" | ""), "{os}");
        }
    }
}
