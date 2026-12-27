//! Masters, clones, snapshots and folders in the window. The work on real
//! disks is in clone.rs.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::sure::sure;
use crate::pages::choose;
use crate::look::{card, row};
use crate::machines::{Machine, size};
use crate::setup::verdict;
use crate::template::Vm;
use crate::{Microman, Page, icon, note, section};

impl Microman {
    pub fn machine(&self, name: &str) -> Option<&Machine> {
        self.machines.iter().find(|m| m.vm.name == name)
    }

    /// The VMs that cannot do without this one's disk.
    pub fn clones(&self, name: &str) -> Vec<&str> {
        self.machines.iter().filter(|m| m.vm.clone_of == name).map(|m| m.vm.name.as_str()).collect()
    }

    /// Its own folder, or the usual one.
    pub fn folder_for(&self, vm: &Vm) -> PathBuf {
        if vm.folder.is_empty() { self.settings.vm_folder.clone() } else { PathBuf::from(&vm.folder) }
    }

    pub fn place(&self, vm: &Vm) -> PathBuf {
        self.folder_for(vm).join(&vm.name)
    }

    /// Opens the New VM page with this as the starting point.
    pub fn start_new(&mut self, draft: Vm, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = draft;
        self.new_step = 0;
        self.draft_3d = None;
        self.draft_auto = false;
        self.new_login.of(None);
        self.name.update(cx, |field, cx| field.set_value(name, window, cx));
        self.go(Page::New, cx);
    }

    pub fn new_clone(&mut self, from: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(vm) = self.machine(from).filter(|_| !self.locked(from)).map(|m| clone_draft(&m.vm)) else { return };
        let name = self.free_name(&format!("{from} clone"));
        self.start_new(vm, name, window, cx);
    }

    /// A master never changes, so a new version is a clone made into a master.
    pub fn new_version(&mut self, from: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(vm) = self.machine(from).filter(|_| !self.locked(from)).map(|m| clone_draft(&m.vm)) else { return };
        let (base, next) = match from.rsplit_once(" v").and_then(|(b, n)| Some((b, n.parse::<u32>().ok()?))) {
            Some((base, n)) => (base, n.saturating_add(1)),
            None => (from, 2),
        };
        let name = self.free_name(&format!("{base} v{next}"));
        self.start_new(vm, name, window, cx);
    }

    pub fn make_master(&mut self, name: &str, on: bool, cx: &mut Context<Self>) {
        if self.locked(name) || !on && !self.clones(name).is_empty() {
            return;
        }
        let Some(m) = self.machine(name).filter(|m| !m.running && m.busy.is_empty()) else { return };
        if !on {
            // Its clones needed the disk unchanged.
            let _ = crate::clone::protect(&self.place(&m.vm).join("disk.qcow2"), false);
        }
        self.picked.retain(|n| n != name);
        self.change(name, cx, |m| m.vm.master = on);
        if on {
            self.say(format!("{name} is a master template now. Find it in Settings, Templates."), cx);
        }
    }

    pub fn detach(&mut self, name: &str, cx: &mut Context<Self>) {
        let master = self.machine(name).map(|m| m.vm.clone_of.clone()).unwrap_or_default();
        self.work(name, "Detaching it", cx, |w| crate::clone::detach_vm(w.tool(), &w.place), move |this, name, result, cx| {
            if result.is_ok() {
                this.change(name, cx, |m| m.vm.clone_of.clear());
                this.say(format!("{name} no longer needs {master}"), cx);
            }
        });
    }

    /// The name typed for the new VM, or why it cannot be used.
    pub fn typed_name(&self, cx: &App) -> Result<String, &'static str> {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            if self.draft.is_iso() && !self.draft.dvd.is_empty() {
                let name = self.iso_name(&self.draft.dvd);
                return Ok(self.free_name(name.trim_end_matches(".iso")));
            }
            let system = self.library.system(&self.draft.system).map_or("VM", |s| &s.name);
            return Ok(self.free_name(system));
        }
        match self.name_problem(&name, "") {
            Some(why) => Err(why),
            None => Ok(name),
        }
    }

    /// Why a VM cannot have this name. `own` is the one it has.
    pub fn name_problem(&self, name: &str, own: &str) -> Option<&'static str> {
        if name.is_empty() {
            return Some("Type a name");
        }
        // The name is also the name of its folder.
        if name.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)) || name.ends_with('.') {
            return Some("Leave out < > : \" / \\ | ? * and a dot at the end");
        }
        if name.chars().count() > 60 {
            return Some("Use at most 60 characters");
        }
        let mut names = self.machines.iter().map(|m| &m.vm.name).chain(self.to_make.iter().map(|vm| &vm.name)).filter(|n| *n != own);
        if names.any(|n| n.to_lowercase() == name.to_lowercase()) || name.eq_ignore_ascii_case(crate::credentials::STORE) {
            return Some("Another VM has this name");
        }
        None
    }

    pub fn create(&mut self, cx: &mut Context<Self>) {
        let Ok(name) = self.typed_name(cx) else { return };
        let source = self.draft.clone_of.clone();
        if self.locked(&source) {
            return;
        }
        let source_has = self.machine(&source).is_some_and(Self::has_password);
        let Ok(login) = self.new_login.typed(source_has, &self.draft, cx) else { return };
        match login.secret() {
            Ok(secret) => self.new_secret = secret,
            Err(e) => return self.say(format!("{e:#}"), cx),
        }
        login.put(&mut self.draft);
        self.new_login.of(None);
        let fresh = self.new_vm();
        let mut vm = Vm { name: name.clone(), ..std::mem::replace(&mut self.draft, fresh) };
        for app in self.library.apps.iter().filter(|a| vm.apps.contains(&a.id) && !a.options.is_empty()) {
            let values = self.option_values(app, cx);
            vm.options.entry(app.id.clone()).or_insert(values);
        }
        let iso = vm.is_iso();
        if let Some(on) = self.draft_3d.take() {
            self.make_3d.insert(name.clone(), on);
        }
        if std::mem::take(&mut self.draft_auto) {
            self.make_auto.insert(name.clone());
        }
        self.make(vm, cx);
        let made = self.machines.iter().position(|m| m.vm.name == name);
        self.vm_tab = if iso { 6 } else { 0 };
        self.go(made.map_or(Page::Overview, Page::Vm), cx);
        self.check(cx);
    }

    // ---- parts of the New VM page

    /// Shown at every step, so that it is not mistaken for the login's name.
    pub fn name_line(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let empty = self.name.read(cx).value().trim().is_empty();
        let (text, color) = match self.typed_name(cx) {
            Err(why) => (why.to_owned(), t.danger),
            Ok(name) if empty => (format!("Without one it is called {name}"), t.muted_foreground),
            Ok(_) => (String::new(), t.muted_foreground),
        };
        h_flex()
            .gap_3()
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child("VM name"))
            .child(Input::new(&self.name).aria_label("Name of the new VM").w(px(320.)))
            .child(div().text_sm().text_color(color).child(text))
    }

    pub fn choose_folder(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let draft = &self.draft;
        let line = |name: &'static str| {
            h_flex().items_start().gap_3().child(div().w(px(70.)).pt_1().flex_none().text_color(t.muted_foreground).child(name))
        };
        let folder = self.folder_for(draft);
        let drive = |p: &Path| p.components().next().map(|c| c.as_os_str().to_ascii_uppercase());
        let apart = self.machine(&draft.clone_of).is_some_and(|m| drive(&self.place(&m.vm)) != drive(&folder));
        section("Folder", &t)
            .child(
                line("Folder")
                    .child(
                        v_flex()
                            .min_w_0()
                            .pt_1()
                            .gap_0p5()
                            .child(div().truncate().child(folder.display().to_string()))
                            .child(verdict(&folder, true, &t))
                            .when(apart, |d| {
                                let text = format!("{} is on another drive. Both must be connected.", draft.clone_of);
                                d.child(div().text_sm().text_color(t.warning).child(text))
                            }),
                    )
                    .child(Button::new("draft-folder").label("Change").accessibility_label("Change VM folder").on_click(cx.listener(
                        |_, _, _, cx| choose(false, cx, |this, path, _| this.draft.folder = path),
                    )))
                    .when(!draft.folder.is_empty(), |d| {
                        d.child(Button::new("usual-folder").label("Use the usual one").ghost().on_click(cx.listener(|this, _, _, cx| {
                            this.draft.folder.clear();
                            cx.notify();
                        })))
                    }),
            )
    }

    // ---- parts of a VM's page

    pub fn snapshots(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let rows = m.snapshots.iter().enumerate().map(|(n, s)| {
            let (vm, when, file, app) = (m.vm.name.clone(), s.label.clone(), s.file.clone(), cx.entity());
            h_flex()
                .gap_2()
                .text_sm()
                .child(div().flex_1().min_w_0().truncate().child(when.clone()))
                .child(
                    Button::new(("go-back", n))
                        .label("Go back")
                        .small()
                        .accessibility_label(format!("Go back to {when}"))
                        // The disk cannot be exchanged under a running VM.
                        .disabled(m.running || !m.busy.is_empty())
                        .on_click(move |_, window, cx| Self::ask_go_back(vm.clone(), when.clone(), file.clone(), app.clone(), window, cx)),
                )
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .gap_2()
            .when(rows.is_empty(), |d| d.child(note(if m.running { "No snapshots yet || No snapshots yet. Shut down the VM to take one." } else { "No snapshots yet." }.into(), &t)))
            .when(m.running && !rows.is_empty(), |d| d.child(note("Shut down the VM to go back.".into(), &t)))
            .children(rows)
    }

    fn ask_go_back(vm: String, when: String, file: PathBuf, app: Entity<Self>, window: &mut Window, cx: &mut App) {
        let text = format!("Everything changed in {vm} since then is lost. Take a snapshot first if you want to keep it.");
        sure(app, format!("Go back to {when}?"), text, "Go back", window, cx, move |this, _, cx| this.go_back(&vm, file, cx));
    }

    /// What a master or clone has to do with other VMs.
    pub fn family(&self, i: usize, cx: &mut Context<Self>) -> Option<Div> {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let (vm, clones) = (&m.vm, self.clones(&m.vm.name));
        let name = vm.name.clone();
        if vm.master {
            let free = clones.is_empty();
            let text = if free { "No clones yet".to_owned() } else { format!("Used by {}, so it cannot be changed or deleted", clones.join(", ")) };
            return Some(card("Master template", &t, vec![row("layers", "Clones", text, &t).child(
                Button::new("normal").label("Turn back to normal VM").small().disabled(!free).on_click(cx.listener(move |this, _, _, cx| this.make_master(&name, false, cx))),
            )]));
        }
        if vm.clone_of.is_empty() {
            return (!clones.is_empty()).then(|| card("Clones", &t, vec![row("copy", "Clones", format!("Used by {}. It cannot be deleted until they are detached.", clones.join(", ")), &t)]));
        }
        let about = format!("{} of its own changes. Detaching copies in the rest, so it works without {}.", size(m.own), vm.clone_of);
        Some(card("Clone", &t, vec![row("layers", format!("Built on {}", vm.clone_of), about, &t).child(
            Button::new("detach").label("Detach").small().disabled(m.running || !m.busy.is_empty()).on_click(cx.listener(move |this, _, _, cx| this.detach(&name, cx))),
        )]))
    }

    /// Every master template with the VMs that are built on it.
    pub fn folder_of(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let locked = m.running || !m.busy.is_empty() || !self.clones(&m.vm.name).is_empty();
        let name = m.vm.name.clone();
        // Lets a long path break after each folder.
        let path = self.place(&m.vm).display().to_string().replace('/', "\\").replace('\\', "\\\u{200b}");
        row("folder", "Folder", path, &t)
            .child(crate::look::slot(Some(Button::new("move").icon(icon("folder-input")).small().disabled(locked).accessibility_label("Move to another folder").tooltip(
                if locked { "Shut down the VM first. A VM with clones cannot be moved" } else { "Move to another folder" },
            ).on_click(cx.listener(move |_, _, _, cx| {
                let name = name.clone();
                choose(false, cx, move |this, path, cx| this.move_to(&name, path, cx))
            })))))
    }
}

pub fn clone_draft(from: &Vm) -> Vm {
    Vm { clone_of: from.name.clone(), master: false, dvd: String::new(), dvd2: String::new(), answer_file: String::new(), bootstrap: vec![], ..from.clone() }
}
