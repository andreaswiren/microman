//! The New VM page: step by step, or all on one page when a master template
//! has decided most of it already.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::iso::DRIVERS;
use crate::look::{card, row, tab, tabs, value};
use crate::pages::choose;
use crate::sizes::amount;
use crate::template::{ISO, Vm};
use crate::{Microman, Page, folder, hardware, icon, machines, note, page, section, seen};

/// Name and picture of each step. "Apps" is only for systems of ours.
const STEPS: [(&str, &str); 6] =
    [("Start from", "play"), ("System", "disc-3"), ("Size and network", "cpu"), ("Login and address", "user-round"), ("Apps", "package"), ("Check and create", "list-checks")];

/// A large choice with a line about it.
fn tile(name: &str, image: &str, about: String, t: &Theme, chosen: bool) -> Stateful<Div> {
    let label = SharedString::from(name.to_owned());
    v_flex()
        .id(label.clone())
        .role(Role::Button)
        .aria_label(label.clone())
        .relative()
        .children(seen(label.clone()))
        .w(px(300.))
        .p_4()
        .gap_1()
        .rounded(t.radius_lg)
        .border_1()
        .border_color(if chosen { t.primary } else { t.border })
        .bg(if chosen { t.list_active } else { t.muted })
        .hover(|d| d.border_color(t.primary))
        .cursor_pointer()
        .child(h_flex().gap_2().child(icon(image).size_4().text_color(if chosen { t.primary } else { t.muted_foreground })).child(div().font_weight(FontWeight::MEDIUM).child(label)))
        .child(div().text_sm().text_color(t.muted_foreground).child(crate::look::explained(&about, t)))
}

impl Microman {
    fn steps(&self) -> Vec<usize> {
        (0..STEPS.len()).filter(|n| *n != 4 || !self.draft.is_iso()).collect()
    }

    /// A draft for a system that is installed from an ISO file.
    fn iso_draft(&self, id: &str) -> Vm {
        let source = self.iso_sources().into_iter().find(|s| s.id == id);
        let windows = source.as_ref().is_some_and(|s| s.os == "windows");
        let vm = Vm {
            system: ISO.into(),
            desktop: "installer".into(),
            apps: vec![],
            dvd: if id.is_empty() { String::new() } else { format!("iso.{id}") },
            dvd2: if windows { format!("iso.{DRIVERS}") } else { String::new() },
            os: source.as_ref().map(|s| s.os.clone()).unwrap_or_default(),
            virtio: source.as_ref().is_none_or(|s| s.virtio),
            memory: if windows { 8192 } else { 4096 },
            ..self.new_vm()
        };
        if windows { vm.for_windows() } else { vm }
    }

    /// Windows Server that installs itself.
    fn choose_windows(&mut self, id: &str) {
        let (new, old) = (self.iso_draft(id), self.draft.clone());
        self.draft = Vm { networks: old.networks, addresses: old.addresses, folder: old.folder, disk: new.disk.max(old.disk), ..new };
        self.draft_auto = true;
    }

    /// It is installed by hand, from an ISO file.
    fn by_hand(&self) -> bool {
        self.draft.is_iso() && !self.draft_auto
    }

    pub fn new_from_iso(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.iso_draft(id);
        self.start_new(draft, String::new(), window, cx);
        self.new_step = 2;
    }

    /// Why the new VM cannot be made yet, and the step where that is changed.
    fn not_ready(&self, cx: &App) -> Option<(usize, String)> {
        let source = self.machine(&self.draft.clone_of);
        if !matches!(self.engine, machines::Engine::Ready) {
            return Some((0, "The VM engine is not ready yet.".into()));
        }
        if self.draft.is_iso() && self.draft.dvd.is_empty() && source.is_none() {
            return Some((1, "Choose an ISO file to install from.".into()));
        }
        if let Some(why) = self.unavailable(&self.draft) {
            return Some((1, why));
        }
        if let Err(why) = self.typed_name(cx) {
            return Some((1, format!("{why}.")));
        }
        if let Some(why) = folder::check(&self.folder_for(&self.draft), true).problem {
            return Some((1, format!("The folder cannot hold VMs. {why}")));
        }
        for (n, what) in ["Memory", "Disk"].into_iter().enumerate() {
            if let Err(why) = self.typed_size(n, cx) {
                return Some((2, format!("{what}: {why}.")));
            }
        }
        if let Some(why) = hardware::problem(&self.draft, self.host) {
            return Some((2, why));
        }
        if self.draft_auto && let Some(why) = self.new_login.windows_problem(cx) {
            return Some((3, format!("{why}.")));
        }
        self.new_login.typed(source.is_some_and(Self::has_password), &self.draft, cx).err().map(|why| (3, format!("{why}.")))
    }

    pub fn new_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let cloning = !self.draft.clone_of.is_empty();
        let (missing, steps) = (self.not_ready(cx), self.steps());
        let sized = (0..2).all(|n| self.typed_size(n, cx).is_ok());
        let at = steps.iter().position(|s| *s == self.new_step).unwrap_or(0);
        let actions = h_flex()
            .gap_2()
            .child(Button::new("as-template").label("Save as template").disabled(!sized).on_click(cx.listener(|this, _, window, cx| {
                let mut vm = this.draft.clone();
                // Without the password, which a template never holds.
                if let Ok(login) = this.new_login.typed(true, &this.draft, cx) {
                    login.put(&mut vm);
                }
                this.save_as_template(&vm, window, cx);
            })))
            .child(Button::new("create").label("Create VM").primary().disabled(missing.is_some()).on_click(cx.listener(|this, _, _, cx| this.create(cx))));
        let engine = self.engine_line(cx);
        let body = if cloning {
            let missing = missing.map(|(_, why)| self.missing_line(None, why, cx));
            v_flex()
                .gap_6()
                .children(engine)
                .child(self.name_line(cx))
                .child(self.start_from(cx))
                .child(self.choose_folder(cx))
                .child(self.hardware(None, cx))
                .child(self.login_cards(None, cx))
                .when(!self.draft.is_iso(), |d| d.child(self.new_apps(cx)))
                .children(missing)
        } else {
            let bar = steps.iter().map(|s| {
                let (n, (name, image)) = (*s, STEPS[*s]);
                tab(name, image, &t, steps[at] == n).on_click(cx.listener(move |this, _, _, cx| {
                    this.new_step = n;
                    cx.notify();
                }))
            });
            let bar = tabs(&t).children(bar.collect::<Vec<_>>());
            let here = match steps[at] {
                0 => self.start_from(cx),
                1 => v_flex().gap_6().child(self.system_step(cx)).child(self.choose_folder(cx)),
                2 => self.hardware(None, cx),
                3 => self.login_cards(None, cx),
                4 => self.new_apps(cx),
                _ => self.summary_step(missing, cx),
            };
            let turn = |id: &'static str, to: usize| {
                Button::new(id).label(id).on_click(cx.listener(move |this, _, _, cx| {
                    this.new_step = to;
                    cx.notify();
                }))
            };
            let buttons = h_flex()
                .gap_2()
                .when(at > 0, |d| d.child(turn("Back", steps[at - 1]).icon(icon("chevron-left"))))
                .when(at + 1 < steps.len(), |d| d.child(turn("Next", steps[at + 1]).primary().icon(icon("chevron-right"))));
            // A page of its own for each step, so that it opens at its top.
            v_flex().gap_6().children(engine).child(self.name_line(cx)).child(bar).child(here).child(buttons)
        };
        page("New VM", actions, body, &t)
    }

    /// Ready-made, from an ISO file, or from what the user has already.
    pub fn start_from(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let draft = &self.draft;
        let ready = tile("Ready-made", "zap", "Linux or Windows Server, set up for you || Debian 13 with the LXQt, KDE Plasma or COSMIC desktop, CachyOS with KDE Plasma or COSMIC, Ubuntu, Omarchy, or an evaluation of Windows Server. You choose in the next step.".into(), &t, draft.clone_of.is_empty() && !self.by_hand()).on_click(cx.listener(|this, _, _, cx| {
            if this.by_hand() || !this.draft.clone_of.is_empty() {
                this.draft = this.new_vm();
            }
            this.new_step = 1;
            cx.notify();
        }));
        let iso = tile("Install from an ISO file", "disc-3", "Such as Ubuntu, Arch or Windows || Any system with its own installer, such as Ubuntu, Fedora, Arch or Windows.".into(), &t, draft.clone_of.is_empty() && self.by_hand()).on_click(cx.listener(|this, _, _, cx| {
            if !this.by_hand() || !this.draft.clone_of.is_empty() {
                this.draft = this.iso_draft("");
                this.draft_auto = false;
            }
            this.new_step = 1;
            cx.notify();
        }));
        let masters = self.machines.iter().filter(|m| !self.locked(&m.vm.name) && (m.vm.master || m.vm.name == draft.clone_of)).map(|m| {
            let vm = crate::copies::clone_draft(&m.vm);
            tile(&m.vm.name, "layers", "An exact copy, ready at once || An exact copy, ready at once. It stores only what it changes.".into(), &t, m.vm.name == draft.clone_of).on_click(cx.listener(move |this, _, _, cx| {
                this.draft = vm.clone();
                this.draft_auto = false;
                cx.notify();
            }))
        });
        let masters: Vec<_> = masters.collect();
        let files = tile("A template file", "braces", "Makes all VMs in the file || Makes the VMs that the file describes, all at once.".into(), &t, false).on_click(cx.listener(|this, _, _, cx| this.go(Page::Templates, cx)));
        let backup = tile("A backup file", "archive", "Brings a VM back as it was.".into(), &t, false).on_click(cx.listener(|_, _, _, cx| {
            choose(true, cx, |this, path, cx| this.restore(path.into(), cx));
        }));
        let tiles = |tiles: Vec<Stateful<Div>>| h_flex().items_stretch().gap_3().flex_wrap().children(tiles);
        v_flex()
            .gap_6()
            .when(!masters.is_empty(), |d| d.child(section("Your master templates", &t).child(tiles(masters))))
            .child(section("A new system", &t).child(tiles(vec![ready, iso])))
            .child(section("What you have", &t).child(tiles(vec![files, backup])))
    }

    fn system_step(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        if !self.by_hand() {
            let ids = [&self.draft.dvd, &self.draft.dvd2].map(|d| d.trim_start_matches("iso.").to_owned());
            let needs = self.iso_sources().into_iter().filter(|s| ids.contains(&s.id));
            let needs = needs.map(|s| row(if self.has_iso(&s.id) { "circle-check" } else { "download" }, s.name.clone(), if self.has_iso(&s.id) { self.iso_state(&s) } else { s.about.clone() }, &t).child(self.iso_actions(&s, cx)));
            let needs: Vec<_> = needs.collect();
            let system = |id: &'static str, desktop: &'static str, name: &'static str| {
                crate::option(name, &t, self.draft.system == id).on_click(cx.listener(move |this, _, _, cx| {
                    if this.draft_auto {
                        (this.draft, this.draft_auto) = (Vm { networks: this.draft.networks.clone(), addresses: this.draft.addresses.clone(), folder: this.draft.folder.clone(), ..this.new_vm() }, false);
                    }
                    this.choose_system(id, desktop);
                    cx.notify();
                }))
            };
            let desktop = |id: &'static str| {
                crate::option(crate::builder::desktop_name(id), &t, self.draft.desktop == id).on_click(cx.listener(move |this, _, _, cx| {
                    this.draft.desktop = id.into();
                    cx.notify();
                }))
            };
            let about = match self.draft.desktop.as_str() {
                "hyprland" => "Tiles its windows, and is used from the keyboard || Press the Windows key and Space for the menu, and the Windows key and K for all shortcuts. While the VM has your keyboard, the Windows key goes to it.",
                "gnome" => "Ubuntu's own, calm and simple. Uses about 1.5 GB of memory",
                "plasma" => "Large and full of settings. Uses about 1 GB of memory",
                "cosmic" => "New, from System76, with windows that can tile themselves",
                _ => "Small and quick",
            };
            let windows = |(id, name): (&'static str, &'static str)| {
                crate::option(name, &t, self.draft_auto && self.draft.dvd == format!("iso.{id}")).on_click(cx.listener(move |this, _, _, cx| {
                    this.choose_windows(id);
                    cx.notify();
                }))
            };
            let windows = row("server", "Windows Server", "An evaluation for 180 days, which installs itself || Microsoft's Standard edition with its desktop, in English. Setup, the drivers and the guest agent need nothing from you. It has to reach the internet within 10 days, and works for 180 days.", &t)
                .child(h_flex().gap_1().children(crate::windows::SERVERS.map(windows)));
            if self.draft_auto {
                let linux = row("monitor", "Linux", "", &t).child(h_flex().gap_1().child(system(crate::builder::DEBIAN, "lxqt", "Debian 13")).child(system(crate::builder::UBUNTU, "gnome", "Ubuntu")).child(system(crate::builder::CACHYOS, "plasma", "CachyOS")).child(system(crate::builder::OMARCHY, "hyprland", "Omarchy")));
                return v_flex().gap_6().child(card("System", &t, vec![linux, windows])).child(card("Files it needs", &t, needs));
            }
            return card("System", &t, vec![
                row("monitor", "Linux", match self.draft.system.as_str() {
                    crate::builder::CACHYOS => "Always the newest programs, tuned for speed || CachyOS is Arch Linux with packages built for newer processors and a kernel of its own. It has updates every day, which come when you choose to update.",
                    crate::builder::UBUNTU => "The best known, with updates for five years || Ubuntu 26.04 LTS. Firefox and Chromium come as snap packages, at the first start.",
                    crate::builder::OMARCHY => "Arch Linux, chosen and set up by its makers || Omarchy is Arch Linux with the Hyprland desktop and many programs, ready to use. It has an updater of its own, which Microman uses. About 3 GB is downloaded.",
                    _ => "Stable base for work and PAW machines",
                }, &t)
                    .child(h_flex().gap_1().child(system(crate::builder::DEBIAN, "lxqt", "Debian 13")).child(system(crate::builder::UBUNTU, "gnome", "Ubuntu")).child(system(crate::builder::CACHYOS, "plasma", "CachyOS")).child(system(crate::builder::OMARCHY, "hyprland", "Omarchy"))),
                row("layout-dashboard", "Desktop", about, &t).child(h_flex().gap_1().children(crate::builder::desktops(&self.draft.system).map(desktop))),
                windows,
            ]);
        }
        let sources = self.iso_sources().into_iter().filter(|s| s.os != "drivers").map(|s| {
            let (id, chosen) = (s.id.clone(), self.draft.dvd == format!("iso.{}", s.id));
            row(if chosen { "circle-check" } else { "disc-3" }, s.name.clone(), self.iso_state(&s), &t)
                .id(SharedString::from(format!("choose-{id}")))
                .role(Role::Button)
                .aria_label(format!("Install {}", s.name))
                .relative()
                .child(div().absolute().inset_0().children(seen(format!("Install {}", s.name))))
                .cursor_pointer()
                .hover(|d| d.bg(t.list_hover))
                .when(chosen, |d| d.bg(t.list_active))
                .child(self.iso_actions(&s, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let (new, old) = (this.iso_draft(&id), this.draft.clone());
                    this.draft = Vm { networks: old.networks, addresses: old.addresses, folder: old.folder, cpus: old.cpus.max(new.cpus), ..new };
                    cx.notify();
                }))
        });
        let mut rows: Vec<Div> = sources.map(|r| div().child(r)).collect();
        let own = !self.draft.dvd.is_empty() && !self.draft.dvd.starts_with("iso.");
        rows.push(row(if own { "circle-check" } else { "folder-open" }, "Your own file", if own { self.draft.dvd.clone() } else { "An ISO file that is on this PC".into() }, &t).when(own, |d| d.bg(t.list_active)).child(
            Button::new("own-iso").label("Choose file").small().accessibility_label("Choose your own ISO file").on_click(cx.listener(|_, _, _, cx| {
                choose(true, cx, |this, path, _| {
                    let vm = this.iso_draft("");
                    this.draft = Vm { dvd: path, ..vm };
                });
            })),
        ));
        let drivers = self.draft.dvd2.strip_prefix("iso.").filter(|id| !self.has_iso(id)).and_then(|id| self.iso_sources().into_iter().find(|s| s.id == id));
        let drivers = drivers.map(|s| {
            card("Also needed for Windows", &t, vec![row("disc-3", s.name.clone(), self.iso_state(&s), &t).child(self.iso_actions(&s, cx)).child(
                Button::new("no-drivers").label("Do without").small().ghost().on_click(cx.listener(|this, _, _, cx| {
                    this.draft.dvd2.clear();
                    cx.notify();
                })),
            )])
        });
        v_flex()
            .gap_6()
            .child(card("Install", &t, rows).child(h_flex().gap_2().child(note("More systems are under ISO files || The addresses can be changed, and more systems added, under ISO files. UEFI, Secure Boot and a TPM are on the next step.".into(), &t)).child(
                Button::new("to-isos").label("ISO files").small().accessibility_label("Go to the ISO files page").on_click(cx.listener(|this, _, _, cx| this.go(Page::Isos, cx))),
            )))
            .children(drivers)
    }

    /// A clone starts with what its source has.
    pub fn new_3d(&self) -> bool {
        self.draft_3d.unwrap_or_else(|| self.machine(&self.draft.clone_of).is_some_and(|m| m.saved.has_3d()))
    }

    /// Another ready-made system, with those of the chosen apps that it has.
    fn choose_system(&mut self, id: &str, desktop: &str) {
        if self.draft.system == id || !self.draft.clone_of.is_empty() {
            return;
        }
        (self.draft.system, self.draft.desktop) = (id.into(), desktop.into());
        let usual = crate::template::INCLUDED.map(String::from);
        let mut apps = std::mem::take(&mut self.draft.apps);
        apps.extend(usual.into_iter().filter(|a| !apps.contains(a)).collect::<Vec<_>>());
        apps.retain(|a| self.library.app(a).is_some_and(|a| crate::store::has_app(a, id)));
        self.draft.apps = apps;
    }

    fn new_apps(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let source = self.machine(&self.draft.clone_of).map(|m| &m.vm);
        let has = source.map(|s| s.apps.clone()).unwrap_or_default();
        let toggle: crate::chooser::Toggle = std::rc::Rc::new(|this, id, cx| {
            crate::chooser::tick(&mut this.draft.apps, id);
            cx.notify();
        });
        let turn = std::rc::Rc::new(|this: &mut Self, on: bool, cx: &mut Context<Self>| {
            this.draft_3d = Some(on);
            cx.notify();
        });
        let three_d = Some((self.new_3d(), turn as _));
        let list = self.app_list("new-apps", Some(crate::chooser::Pick { chosen: &self.draft.apps, had: &[], toggle, windows: false, system: &self.draft.system, three_d }), &has, 350., cx);
        let names: Vec<_> = has.iter().map(|a| self.library.app(a).map_or(a.as_str(), |a| &a.name)).collect();
        section("Apps", &t).when(!names.is_empty(), |d| d.child(note(format!("Already has {}.", names.join(", ")), &t))).child(list)
    }

    fn missing_line(&self, step: Option<usize>, why: String, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        h_flex().gap_3().text_sm().child(icon("circle-x").size_4().text_color(t.danger)).child(div().child(why)).children(step.map(|n| {
            Button::new("fix").label("Go there").small().on_click(cx.listener(move |this, _, _, cx| {
                this.new_step = n;
                cx.notify();
            }))
        }))
    }

    fn summary_step(&self, missing: Option<(usize, String)>, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let mut vm = self.draft.clone();
        // What is typed is not in the draft before the VM is made.
        if let Ok(login) = self.new_login.typed(false, &self.draft, cx) {
            login.put(&mut vm);
        }
        let system = if vm.is_iso() { self.iso_name(&vm.dvd) } else { crate::builder::kind(vm.image()).map_or("Debian 13", |k| k.name).into() };
        let missing_system = self.system_missing(&vm);
        let homes = vm.homes().unwrap_or_default();
        let addresses = homes.iter().map(|h| format!("{} and {}", h.ip, h.ip6)).collect::<Vec<_>>().join(", ");
        let apps: Vec<_> = vm.apps.iter().map(|a| self.library.app(a).map_or(a.as_str(), |a| &a.name)).collect();
        let next = if self.draft_auto {
            "Start the VM, and Windows installs itself. It starts again a few times. Then log in as Administrator."
        } else if vm.is_iso() {
            "Start the VM and follow the system's own installer. The page After install then shows what it still needs."
        } else if missing_system {
            "Debian is downloaded and set up first, which takes a while."
        } else {
            "The first start takes a few minutes, while your apps are installed."
        };
        let ready = missing.is_none();
        let mut rows = vec![
            row("text-cursor-input", "Name", "", &t).child(value(self.typed_name(cx).unwrap_or_default(), &t)),
            row("disc-3", "System", "", &t).child(value(system, &t)),
            row("cpu", "Size", "", &t).child(value(format!("{} processors, {} memory, {} disk", vm.cpus, amount(vm.memory), amount(vm.disk)), &t)),
            row("network", "Addresses", "", &t).child(value(if addresses.is_empty() { "No network adapter".into() } else { addresses }, &t)),
        ];
        if !vm.is_iso() {
            rows.push(row("package", "Apps", "", &t).child(value(if apps.is_empty() { "None".into() } else { apps.join(", ") }, &t)));
        }
        v_flex()
            .gap_6()
            .child(card("New VM", &t, rows))
            .children(missing.map(|(n, why)| self.missing_line(Some(n), why, cx)))
            .when(ready, |d| d.child(note(next.into(), &t)))
            .child(h_flex().child(Button::new("create-here").label("Create").primary().accessibility_label("Create it").disabled(!ready).on_click(cx.listener(|this, _, _, cx| this.create(cx)))))
    }
}
