//! What is left to do in a VM that was installed from an ISO file, and its DVDs.

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::iso::DRIVERS;
use crate::look::{card, row, tall, value};
use crate::pages::choose;
use crate::template::Vm;
use crate::{Microman, icon, note, option};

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

const SHARE: &str = "sudo mkdir -p /mnt/shared\nsudo mount -t 9p -o trans=virtio,version=9p2000.L clxqtshare /mnt/shared";

impl Microman {
    /// The VM's hardware can only be exchanged while it is off, its DVDs always.
    fn set_vm(&mut self, i: Option<usize>, cx: &mut Context<Self>, f: impl FnOnce(&mut Vm)) {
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
                d.child(Button::new(("eject", drive)).label("Take out").small().accessibility_label(format!("Take out the {}", if drive == 0 { "DVD" } else { "second DVD" })).on_click(cx.listener(move |this, _, _, cx| this.insert(i, drive, "", cx))))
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
            .child(self.dvd_card(Some(i), locked, cx))
            .children(share)
            .child(note("Some features need the ready-made Debian || Copy and paste, the file panel, terminals and app installs work only in the ready-made Debian. Updates come from the system itself.".into(), &t))
    }
}

#[cfg(test)]
mod tests {
    use crate::template::KINDS;

    #[test]
    fn every_linux_has_commands() {
        for (os, _) in KINDS {
            assert_eq!(super::agent_commands(os).is_some(), !matches!(os, "windows" | "drivers" | ""), "{os}");
        }
    }
}
