#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![recursion_limit = "512"]

mod access;
mod ask;
mod rdp;
mod rdpview;
mod activity;
mod agent;
mod apps;
mod chooser;
mod backup;
mod chip;
mod brand;
mod builder;
mod bridge;
mod browser;
mod clipboard;
mod clone;
mod components;
mod console;
mod copies;
mod credentials;
mod engine;
mod firewall;
mod guest;
mod disk;
mod drives;
mod files;
mod folder;
mod guide;
mod hardware;
mod icons;
mod input;
mod iso;
mod live;
mod login;
mod machines;
mod locks;
mod look;
mod markdown;
mod net;
mod netview;
mod networks;
mod mcp;
mod notes;
mod nics;
mod online;
mod overview;
mod pages;
mod passkey;
mod pin;
mod places;
mod power;
mod recovery;
mod performance;
mod release;
mod rename;
mod runner;
mod sftp;
#[cfg(any(test, feature = "driver"))]
mod sftp_server;
mod share;
mod far;
mod ssh;
mod status;
#[cfg(any(test, feature = "driver"))]
mod ssh_server;
mod sshview;
mod store;
mod sure;
mod screen;
mod secret;
mod settings;
mod setup;
mod template;
mod templates;
mod term;
mod terminals;
mod termtheme;
mod texture;
mod sizes;
mod theme;
mod thumbs;
mod tiles;
mod tree;
mod tpm;
mod transfer;
mod tray;
mod uefi;
mod update;
mod usb;
mod vault;
mod typing;
mod windows;
mod wizard;
mod writer;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{EditorState, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use machines::{Event, Machine};
use serde_json::json;
use settings::Settings;
use template::{Library, Mode, Step, Vm};

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Overview,
    Vm(usize),
    New,
    Workspace,
    Networks,
    Activity,
    /// All data folders, and a file from one of them or from a VM.
    Files,
    Edit,
    /// Its place in the settings.
    Ssh(usize),
    Credentials,
    Notes,
    Programs,
    Isos,
    /// What hardware of this PC the VMs have.
    Hardware,
    Templates,
    Apps,
    App(usize),
    Master(usize),
    Template,
    Settings,
    Help(usize),
}

/// Pages that share one row on the left. They have a menu of their own beside them.
const GROUPS: [(&str, &[(&str, &str, Page)]); 2] = [
    ("Networks", &[("Networks", "network", Page::Networks), ("Activity", "activity", Page::Activity), ("Program access", "bot", Page::Programs)]),
    ("Settings", &[("General", "settings", Page::Settings), ("Apps", "package", Page::Apps), ("Templates", "braces", Page::Templates), ("ISO files", "disc-3", Page::Isos), ("Hardware", "usb", Page::Hardware)]),
];

struct Microman {
    page: Page,
    /// The window is narrow: menus on a page show icons, and lists fewer columns.
    slim: bool,
    /// Its height.
    high: f32,
    /// What is typed above the menu on the left.
    search: Entity<InputState>,
    settings_scroll: ScrollHandle,
    library: Library,
    machines: Vec<Machine>,
    /// What the VMs' traffic logs say, newest first.
    events: Vec<Event>,
    engine: machines::Engine,
    /// To show as notifications, as soon as there is a window to do it.
    notices: Vec<String>,
    /// VMs still to be made, and whether one is being made.
    to_make: std::collections::VecDeque<Vm>,
    making: bool,
    seconds: u64,
    /// The apps ticked for a VM and not applied yet.
    chosen_apps: Option<(String, Vec<String>)>,
    /// Picked on the page "After install" of a Windows VM.
    windows_apps: Vec<String>,
    draft: Vm,
    /// The name typed for the new VM.
    name: Entity<InputState>,
    /// The login, address and cloud-init text of the new VM, and of the one shown.
    sizes: sizes::Form,
    usb: usb::Usb,
    isos: iso::Isos,
    notes: notes::Notes,
    access: access::Access,
    /// Programs that wait for the user's answer.
    approvals: Vec<mcp::Question>,
    release_page: Entity<InputState>,
    components: components::Components,
    new_step: usize,
    new_login: login::Form,
    vm_login: login::Form,
    /// The new VM's password, protected, on its way to vm.json.
    new_secret: Option<String>,
    /// 3D for the VM that is being set up, if that was chosen.
    draft_3d: Option<bool>,
    /// The same for those that wait to be made.
    make_3d: std::collections::HashMap<String, bool>,
    /// The system installs itself, as Windows Server can.
    draft_auto: bool,
    make_auto: std::collections::HashSet<String>,
    setup_step: usize,
    /// Summary, performance or hardware.
    vm_tab: usize,
    /// Which of performance::RANGES.
    range: usize,
    host: hardware::Host,
    /// What each running VM did in the last hour.
    histories: performance::Histories,
    usage: Entity<status::Usage>,
    network: usize,
    networks: networks::Networks,
    /// Map, networks or allow-lists.
    network_tab: usize,
    /// Master templates, or template files.
    templates: templates::Templates,
    watched: usize,
    rule: Entity<InputState>,
    rule_error: Option<String>,
    activity: activity::Activity,
    apps: chooser::Apps,
    editor: Entity<EditorState>,
    /// The template in the editor, read; or what is wrong with it.
    checked: Result<Vec<Step>, String>,
    settings: Settings,
    tiles: tiles::Tiles,
    browser: browser::Browser,
    terminals: terminals::Terminals,
    credentials: credentials::Credentials,
    ssh_form: Option<sshview::Form>,
    remotes: Vec<rdpview::Remote>,
    links: far::Links,
    /// The connection that asks for a user name and a password.
    rdp_login: Option<rdpview::Login>,
    /// Why connections ended, by their ids.
    rdp_said: std::collections::HashMap<String, String>,
    /// The SSH connection to open when the credential store is unlocked.
    connect_next: Option<String>,
    /// The VMs with a real screen.
    live: Vec<(String, Entity<live::Live>)>,
    thumbs: thumbs::Thumbs,
    /// Ticked on the overview.
    picked: Vec<String>,
    /// One field per app option: app, option, text.
    options: Vec<(String, String, Entity<InputState>)>,
    /// Background and accent of the custom theme.
    pickers: [Entity<ColorPickerState>; 2],
    /// The VM being backed up.
    backing_up: Option<String>,
    locks: locks::Locks,
    update: update::State,
    /// The main window, and whether it is away in the tray.
    window: isize,
    in_tray: bool,
    /// Quit was chosen while these run.
    quitting: Option<Vec<String>>,
    _changes: Vec<Subscription>,
}

impl Microman {
    fn new(in_tray: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx).line_number(true).soft_wrap(false)
        });
        let mut _changes = vec![
            cx.subscribe(&editor, |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.check(cx);
                }
            }),
            cx.observe_window_appearance(window, |this, window, cx| this.show_appearance(window, cx)),
        ];
        let pickers = [0, 1].map(|_| cx.new(|cx| ColorPickerState::new(window, cx)));
        for (i, picker) in pickers.iter().enumerate() {
            _changes.push(cx.subscribe_in(picker, window, move |this, _, event, window, cx| {
                let ColorPickerEvent::Change(Some(color)) = event else { return };
                let dark = theme::is_dark(&this.settings, window);
                this.set(window, cx, |s| {
                    let colors = if dark { &mut s.custom.dark } else { &mut s.custom.light };
                    *(if i == 0 { &mut colors.background } else { &mut colors.accent }) = color.to_rgb().into();
                });
            }));
        }
        let rule = cx.new(|cx| InputState::new(window, cx).placeholder("github.com"));
        _changes.push(cx.subscribe_in(&rule, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.add_typed(window, cx);
            }
        }));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Such as PAW contoso"));
        _changes.push(cx.subscribe(&name, |_, _, _: &InputEvent, cx| cx.notify()));
        let (networks, follow) = networks::Networks::new(window, cx);
        _changes.extend(follow);
        let (activity, follow) = activity::Activity::new(window, cx);
        _changes.push(follow);
        let (templates, follow) = templates::Templates::new(window, cx);
        _changes.extend(follow);
        let settings = Settings::load(&settings::data_folder());
        let usage = cx.new(|cx| status::Usage::new(settings.vm_folder.clone(), cx));
        let library = settings.library();
        let (options, follow) = apps::option_fields(&library, window, cx);
        _changes.extend(follow);
        let (search, follow_search) = Self::search_box(window, cx);
        follow_search.detach();
        _changes.push(cx.observe_keystrokes(|this, e, window, cx| {
            let m = &e.keystroke.modifiers;
            if e.keystroke.key == "enter" && m.control && m.alt && !m.shift && !m.platform {
                this.fullscreen_here(false, window, cx);
            }
        }));
        let (apps, follow) = chooser::Apps::new(window, cx);
        _changes.push(follow);
        let (sizes, follow) = sizes::Form::new(window, cx);
        _changes.extend(follow);
        let release_page = cx.new(|cx| InputState::new(window, cx).default_value(settings.releases.clone()).placeholder(if brand::RELEASES.is_empty() { "owner/name" } else { brand::RELEASES }));
        _changes.push(cx.subscribe(&release_page, |this, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                this.typed_release_page(cx);
            }
        }));
        let (components, follow) = components::Components::new(&settings, window, cx);
        _changes.extend(follow);
        let (notes, follow) = notes::Notes::new(window, cx);
        _changes.extend(follow);
        let (isos, follow) = iso::Isos::new(window, cx);
        _changes.extend(follow);
        let (new_login, follow) = login::Form::new(window, cx);
        _changes.extend(follow);
        let (vm_login, follow) = login::Form::new(window, cx);
        _changes.extend(follow);
        let mut this = Self {
            sizes,
            usb: usb::Usb::default(),
            isos,
            notes,
            access: Default::default(),
            approvals: vec![],
            release_page,
            components,
            new_step: 0,
            new_login,
            vm_login,
            new_secret: None,
            draft_3d: None,
            make_3d: Default::default(),
            draft_auto: false,
            make_auto: Default::default(),
            page: Page::Overview,
            slim: false,
            high: 800.,
            search,
            settings_scroll: ScrollHandle::new(),
            library,
            machines: vec![],
            events: vec![],
            engine: machines::Engine::Missing(String::new()),
            notices: vec![],
            to_make: Default::default(),
            making: false,
            seconds: 0,
            chosen_apps: None,
            windows_apps: vec![],
            draft: Vm::default(),
            name,
            setup_step: 0,
            vm_tab: 0,
            range: 0,
            host: hardware::host(),
            histories: Default::default(),
            usage,
            network: 0,
            networks,
            apps,
            network_tab: 0,
            templates,
            watched: 0,
            rule,
            rule_error: None,
            activity,
            editor,
            checked: Ok(vec![]),
            settings,
            tiles: tiles::Tiles::default(),
            browser: browser::Browser::new(cx),
            terminals: Default::default(),
            credentials: Default::default(),
            ssh_form: None,
            remotes: vec![],
            links: Default::default(),
            rdp_login: None,
            rdp_said: Default::default(),
            connect_next: None,
            live: vec![],
            thumbs: Default::default(),
            picked: vec![],
            options,
            pickers,
            backing_up: None,
            locks: Default::default(),
            update: Default::default(),
            window: live::handle(window).unwrap_or_default(),
            in_tray,
            quitting: None,
            _changes,
        };
        if this.settings.set_up {
            this.read_machines(cx);
            this.prepare(cx);
        }
        this.find_store();
        this.look_for_online(cx);
        this.draft = this.new_vm();
        let app = cx.entity();
        window.on_window_should_close(cx, move |_, cx| {
            app.update(cx, |this, cx| {
                if this.settings.tray {
                    this.to_tray(cx);
                } else {
                    this.ask_quit(cx);
                }
            });
            false
        });
        tray::follow(this.window);
        this.show_appearance(window, cx);
        this.check(cx);
        this.watch(cx);
        this.follow_keyboard(cx);
        this.watch_updates(cx);
        this.watch_isos(cx);
        this.serve_programs(cx);
        this
    }

    // ---- the tray

    fn listen(&mut self, mut events: futures::channel::mpsc::UnboundedReceiver<tray::Event>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Some(event) = futures::StreamExt::next(&mut events).await {
                let alive = this.update(cx, |this, cx| match event {
                    tray::Event::Show => {
                        this.in_tray = false;
                        tray::show(this.window);
                        cx.notify();
                    }
                    tray::Event::Minimized if this.settings.tray => this.to_tray(cx),
                    tray::Event::Minimized => {}
                    tray::Event::LockAll | tray::Event::WindowsLocked => this.lock_all(|_| false, cx),
                    tray::Event::Quit => this.ask_quit(cx),
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// VMs in windows of their own stay there, unlocked, for whoever is using them.
    fn to_tray(&mut self, cx: &mut Context<Self>) {
        self.in_tray = true;
        tray::hide(self.window);
        let popped: Vec<_> = self.tiles.popped.iter().map(|(n, _)| n.clone()).collect();
        self.lock_all(|vm| popped.iter().any(|p| p == vm), cx);
        self.update_quietly(cx);
    }

    /// VMs go on without the window, so whoever quits should know.
    fn ask_quit(&mut self, cx: &mut Context<Self>) {
        let on: Vec<_> = self.machines.iter().filter(|m| m.running).map(|m| m.vm.name.clone()).collect();
        if on.is_empty() {
            return self.quit(cx);
        }
        self.in_tray = false;
        tray::show(self.window);
        self.quitting = Some(on);
        cx.notify();
    }

    fn quit(&mut self, cx: &mut Context<Self>) {
        tray::show_icon(false);
        self.close_pop_outs(cx);
        self.close_terminal_windows(cx);
        cx.quit();
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let source = self.editor.read(cx).value();
        let existing: Vec<_> = self.machines.iter().map(|m| m.vm.clone()).collect();
        let read = Some(self.settings.library()).map(|mut lib| lib.add(&source).map(|()| lib)).expect("there");
        let read = read.and_then(|lib| template::resolve(lib.vms, &existing));
        self.checked = read.map(|vms| template::plan(&vms, &existing)).map_err(|e| e.to_string()).and_then(|steps| {
            // A clone shows what is in its source, and a change could open a way in.
            let closed = steps.iter().find_map(|s| match s {
                Step::Change(name, _) => Some(name.as_str()).filter(|n| self.locked(n)),
                Step::Create(vm) => Some(vm.clone_of.as_str()).filter(|n| !n.is_empty() && self.locked(n)),
                Step::Keep(_) => None,
            });
            closed.map_or(Ok(()), |name| Err(format!("{name} is locked. Unlock it first.")))?;
            let cannot = steps.iter().find_map(|s| match s {
                Step::Create(vm) => Some(format!("{}: {}", vm.name, self.unavailable(vm)?)),
                _ => None,
            });
            cannot.map_or(Ok(steps), Err)
        });
        self.keep_changes(cx);
        cx.notify();
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        let source = self.editor.read(cx).value();
        if self.checked.is_err() || self.library.add(&source).is_err() {
            return;
        }
        let existing: Vec<_> = self.machines.iter().map(|m| m.vm.clone()).collect();
        let Ok(vms) = template::resolve(std::mem::take(&mut self.library.vms), &existing) else { return };
        for vm in vms {
            match self.machines.iter_mut().find(|m| m.vm.name == vm.name) {
                Some(m) => m.vm = vm,
                None => self.make(vm, cx),
            }
        }
        self.check(cx);
    }

    fn new_vm(&self) -> Vm {
        Vm { networks: vec![self.settings.network.clone()], apps: template::INCLUDED.map(String::from).to_vec(), ..Vm::default() }
    }

    fn show_appearance(&self, window: &mut Window, cx: &mut App) {
        theme::show(&self.settings, window, cx);
        termtheme::choose(&self.settings.terminal_theme, self.settings.terminal_size, cx);
        let dark = theme::is_dark(&self.settings, window);
        let colors = if dark { self.settings.custom.dark } else { self.settings.custom.light };
        for (picker, color) in self.pickers.iter().zip([colors.background, colors.accent]) {
            picker.update(cx, |p, cx| p.set_value(rgb(color.0), window, cx));
        }
    }

    fn set(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings)) {
        f(&mut self.settings);
        if let Err(e) = self.settings.save(&settings::data_folder()) {
            window.push_notification(format!("The settings could not be saved: {e}"), cx);
        }
        self.show_appearance(window, cx);
        cx.notify();
    }

    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.networks.choosing = None;
        self.apps.form = None;
        if !matches!(page, Page::Apps | Page::App(_)) {
            self.apps.reset();
        }
        self.leave_isos();
        if matches!(page, Page::Isos | Page::New) {
            self.adopt_isos();
        }
        self.terminals.expected = false;
        if page == Page::Templates {
            self.read_templates(cx);
        }
        (self.ssh_form, self.connect_next, self.rdp_login) = (None, None, None);
        self.keep_files(cx);
        if page == Page::Activity {
            self.read_events(cx);
            self.read_stats(cx);
        }
        cx.notify();
    }

    // ---- what can be done to a VM

    /// Runs `f` on the named VM. A menu can outlive the VM it was opened for.
    fn change(&mut self, name: &str, cx: &mut Context<Self>, f: impl FnOnce(&mut Machine)) {
        if self.locked(name) {
            return;
        }
        if let Some(m) = self.machines.iter_mut().find(|m| m.vm.name == name) {
            f(m);
        }
        self.check(cx);
    }

    fn free_name(&self, base: &str) -> String {
        let taken = |n: &String| self.machines.iter().map(|m| &m.vm.name).chain(self.to_make.iter().map(|vm| &vm.name)).any(|v| v == n);
        let mut names = std::iter::once(base.to_owned()).chain((2..).map(|i| format!("{base} ({i})")));
        names.find(|n| !taken(n)).expect("endless")
    }

    fn save_as_template(&mut self, vm: &Vm, window: &mut Window, cx: &mut Context<Self>) {
        self.new_template(&vm.name, as_template(vm), window, cx);
    }

    fn ask_delete(name: String, app: Entity<Self>, window: &mut Window, cx: &mut App) {
        sure::sure(app, format!("Delete {name}?"), "Its disk and snapshots are deleted too. This cannot be undone.", "Delete VM", window, cx, move |this, _, cx| this.delete(&name, cx));
    }


    /// The right-click menu of a VM.
    fn vm_menu(&self, i: usize, cx: &Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let app = cx.entity();
        let m = &self.machines[i];
        let (vm, running, used) = (m.vm.clone(), m.running, !self.clones(&m.vm.name).is_empty());
        let (busy, ready, paused) = (!m.busy.is_empty(), m.ready() && m.status.task.is_empty(), m.status.state == runner::State::Paused);
        let (locked, protected) = (self.locked(&vm.name), self.locks.protected(&vm.name));
        let fixed = self.fixed_name(&vm.name).is_some();
        let (mover, master) = (self.move_menu(places::vm_key(&vm.name), cx), vm.master);
        move |menu, window, cx| {
            let item = |label: &str, image: &str, f: fn(&mut Self, &Vm, &mut Window, &mut Context<Self>)| {
                let (app, vm) = (app.clone(), vm.clone());
                PopupMenuItem::new(label.to_owned())
                    .icon(icon(image))
                    .on_click(move |_, window, cx| app.update(cx, |this, cx| f(this, &vm, window, cx)))
            };
            if locked {
                let menu = menu.item(item("Unlock", "key-round", |this, vm, window, cx| this.unlock(&vm.name, window, cx)));
                return if master { menu } else { mover(menu, window, cx) };
            }
            let (delete, name) = (app.clone(), vm.name.clone());
            let delete = PopupMenuItem::new("Delete VM")
                .icon(icon("trash"))
                .danger()
                // Copying or deleting a disk in use would damage it.
                .disabled(running || used || busy)
                .on_click(move |_, window, cx| Self::ask_delete(name.clone(), delete.clone(), window, cx));
            let back_up = item("Back up", "archive", |this, vm, _, cx| this.back_up(vm.name.clone(), cx)).disabled(running || busy);
            let template = item("Save as template file", "braces", |this, vm, window, cx| this.save_as_template(vm, window, cx));
            let menu = match protected {
                true => menu.item(item("Lock", "key-round", |this, vm, _, cx| this.lock(&vm.name, cx))).item(PopupMenuItem::separator()),
                false => menu,
            };
            if vm.master {
                return menu
                    .item(item("New clone", "copy-plus", |this, vm, window, cx| this.new_clone(&vm.name, window, cx)))
                    .item(item("New version", "pencil", |this, vm, window, cx| this.new_version(&vm.name, window, cx)))
                    .item(PopupMenuItem::separator())
                    .item(back_up)
                    .item(template)
                    .item(item("Rename", "pencil", |this, vm, window, cx| this.ask_rename(vm.name.clone(), window, cx)).disabled(fixed))
                    .item(item("Turn back to normal VM", "lock-open", |this, vm, _, cx| this.make_master(&vm.name, false, cx)).disabled(used))
                    .item(PopupMenuItem::separator())
                    .item(delete);
            }
            let menu = match running {
                true if paused => menu.item(item("Continue", "play", |this, vm, _, cx| this.ask_vm(&vm.name, json!({ "op": "continue" }), cx))),
                true => menu,
                false => menu.item(item("Start", "play", |this, vm, _, cx| this.start(&vm.name, cx)).disabled(busy)),
            };
            let menu = if running {
                let (app, vm) = (app.clone(), vm.name.clone());
                menu.submenu_with_icon(Some(icon("power")), "Power", window, cx, move |menu, _, _| power::items(menu, &app, &vm))
            } else {
                menu
            };
            let menu = menu.item(item("Show in the workspace", "layout-dashboard", |this, vm, window, cx| this.add_tile(&vm.name, window, cx)).disabled(busy));
            let menu = menu.item(
                item("Open in own window", "square-arrow-out-up-right", |this, vm, _, cx| this.pop_out(vm.name.clone(), cx))
                    .disabled(!running),
            );
            let menu = menu
                .item(item("Fullscreen", "fullscreen", |this, vm, window, cx| this.fullscreen(&vm.name, false, window, cx)).disabled(!running))
                .item(item("Terminal", "square-terminal", |this, vm, _, cx| this.open_vm_terminal(&vm.name, cx)).disabled(vm.is_iso()))
                .item(item("Update", "refresh-cw", |this, vm, _, cx| this.ask_vm(&vm.name, json!({ "op": "update" }), cx)).disabled(!ready))
                .item(PopupMenuItem::separator())
                .item(back_up)
                .item(item("Take snapshot", "camera", |this, vm, _, cx| this.snapshot(&vm.name, cx)).disabled(running || busy))
                .item(item("Clone", "copy-plus", |this, vm, window, cx| this.new_clone(&vm.name, window, cx)).disabled(running || busy))
                .item(item("Make master template", "layers", |this, vm, _, cx| this.make_master(&vm.name, true, cx)).disabled(running || busy))
                .item(item("Rename", "pencil", |this, vm, window, cx| this.ask_rename(vm.name.clone(), window, cx)).disabled(fixed))
                .item(PopupMenuItem::separator());
            // A menu is cut off when it is higher than 450 pixels, so its pages are in one of their own.
            let (pages, of) = (app.clone(), vm.clone());
            let menu = menu.submenu_with_icon(Some(icon("settings-2")), "Settings of the VM", window, cx, move |menu, _, _| {
                let open = |label: &str, image: &str, tab: usize| {
                    let (app, name) = (pages.clone(), of.name.clone());
                    PopupMenuItem::new(label.to_owned()).icon(icon(image)).on_click(move |_, _, cx| app.update(cx, |this, cx| this.open_tab(&name, tab, cx)))
                };
                let (app, name) = (pages.clone(), of.name.clone());
                let (saver, kept) = (pages.clone(), of.clone());
                menu.item(open("Performance", "chart-line", 1).disabled(!running))
                    .item(open("Hardware", "cpu", 2))
                    .item(open("Apps", "package", 3).disabled(of.is_iso()))
                    .item(open("Copying and sharing", "clipboard", 4).disabled(of.is_iso()))
                    .item(open("Login and setup", "user-round", 5))
                    .item(PopupMenuItem::new("Save as template file").icon(icon("braces")).on_click(move |_, window, cx| saver.update(cx, |this, cx| this.save_as_template(&kept, window, cx))))
                    .item(PopupMenuItem::new("Allow-list").icon(icon("shield")).on_click(move |_, _, cx| app.update(cx, |this, cx| this.open_allow_list(&name, cx))))
            });
            mover(menu, window, cx)
                .item(PopupMenuItem::separator())
                .item(delete)
        }
    }

    // ---- frame

    /// The group that the page is in, and its place there.
    fn group(&self) -> Option<(usize, Page)> {
        let place = match self.page {
            // A master template is found under Templates.
            Page::Vm(i) if self.machines[i].vm.master => Page::Templates,
            Page::Master(_) | Page::Template => Page::Templates,
            Page::App(_) => Page::Apps,
            page => page,
        };
        GROUPS.iter().position(|(_, pages)| pages.iter().any(|(_, _, p)| *p == place)).map(|n| (n, place))
    }

    fn group_menu(&self, group: usize, open: Page, cx: &Context<Self>) -> AnyElement {
        let (t, slim) = (cx.theme().clone(), self.slim);
        let (title, pages) = GROUPS[group];
        let rows = pages.iter().map(|&(name, image, page)| {
            let here = page == open;
            let row = self
                .menu_row(name.into(), page, here, slim, cx)
                .child(icon(image).size_4().text_color(if here { t.primary } else { t.muted_foreground }))
                .when(!slim, |d| d.child(name));
            let below = if here && page == Page::Apps && !slim { self.category_rows(None, &[], cx) } else { vec![] };
            v_flex().flex_none().gap_0p5().child(row).when(!below.is_empty(), |d| d.child(v_flex().ml_4().pl_2().border_l_1().border_color(t.border).children(below)))
        });
        v_flex()
            .id("group")
            .flex_none()
            .w(px(if slim { 52. } else { 236. }))
            .h_full()
            .overflow_y_scroll()
            .p_2()
            .gap_0p5()
            .border_r_1()
            .border_color(t.border)
            .when(!slim, |d| d.child(div().px_2p5().pt_3().pb_2().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(t.muted_foreground).child(title)))
            .children(rows)
            .into_any_element()
    }

    /// A row that opens a page. With only its icon, its name is a tooltip.
    fn menu_row(&self, id: SharedString, page: Page, here: bool, narrow: bool, cx: &Context<Self>) -> Stateful<Div> {
        let t = cx.theme();
        let tip = id.clone();
        h_flex()
            .id(id.clone())
            .role(Role::Button)
            .aria_label(id.clone())
            .relative()
            .children(seen(format!("Go to {id}")))
            .h(px(36.))
            .px_2p5()
            .gap_3()
            .text_sm()
            .rounded(t.radius)
            .cursor_pointer()
            .when(narrow, |d| d.px_0().justify_center().tooltip(move |window, cx| tooltip::Tooltip::new(tip.clone()).build(window, cx)))
            .when(here, |d| d.bg(t.sidebar_accent).text_color(t.sidebar_accent_foreground))
            .hover(|d| d.bg(t.sidebar_accent))
            .on_click(cx.listener(move |this, _, _, cx| this.go(page, cx)))
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme().clone();
        let narrow = self.settings.narrow;
        let machine = |(i, m): (usize, &Machine), folder: &str| {
            let row = self.menu_row(m.vm.name.clone().into(), Page::Vm(i), self.page == Page::Vm(i), narrow, cx)
                .child(self.thumb(&m.vm.name, &m.vm.name, if self.locked(&m.vm.name) { "key-round" } else { "monitor" }, m.running, cx))
                .when(!narrow, |d| d.child(div().flex_1().truncate().child(m.vm.name.clone())));
            let row = self.movable(row, places::vm_key(&m.vm.name), m.vm.name.clone().into(), folder.to_owned(), cx);
            row.context_menu(self.vm_menu(i, cx)).into_any_element()
        };
        let connection = |(n, c): (usize, &ssh::Connection), folder: &str| {
            let (rdp, tile) = (c.kind == ssh::Kind::Rdp, rdpview::tile_of(&c.id));
            let row = self
                .menu_row(c.name.clone().into(), Page::Ssh(n), self.page == Page::Ssh(n), narrow, cx)
                .child(self.thumb(&tile, &c.name, if rdp { "screen-share" } else { "server" }, self.remote(&c.id).is_some(), cx))
                .when(!narrow, |d| d.child(div().flex_1().truncate().child(c.name.clone())));
            let row = self.movable(row, places::remote_key(&c.id), c.name.clone().into(), folder.to_owned(), cx);
            row.context_menu(self.connection_menu(n, cx)).into_any_element()
        };
        let machines = |folder: &str| -> Vec<_> { self.machines.iter().enumerate().filter(|(_, m)| !m.vm.master && self.side_folder(&places::vm_key(&m.vm.name)) == folder).map(|m| machine(m, folder)).collect() };
        let connections = |kind: ssh::Kind, folder: &str| -> Vec<_> { self.settings.connections.iter().enumerate().filter(|(_, c)| c.kind == kind && self.side_folder(&places::remote_key(&c.id)) == folder).map(|c| connection(c, folder)).collect() };
        let inside = |folder: &str| {
            let mut all = machines(folder);
            all.extend(connections(ssh::Kind::Ssh, folder));
            all.extend(connections(ssh::Kind::Rdp, folder));
            all
        };
        let folders = self.side_folders("", 0, &inside, cx);
        let found = self.found_rows(cx).filter(|_| !narrow);
        let searching = found.is_some();
        let add = |label: &'static str| Button::new(label).icon(icon("plus")).ghost().small().accessibility_label(label).tooltip(label);
        let screens = [
            ("Overview", icon("layout-dashboard"), Page::Overview),
            ("Workspace", icon("monitor"), Page::Workspace),
        ];
        let places = [
            ("Networks", icon("network"), Page::Networks),
            ("Files", icon("folder-tree"), Page::Files),
            ("Notes", icon("notebook-pen"), Page::Notes),
            ("Credentials", icon("vault"), Page::Credentials),
            ("Settings", icon("settings"), Page::Settings),
            ("Help", icon("circle-question-mark"), Page::Help(0)),
        ];
        let group = self.group().map(|(n, _)| n);
        let place = |(name, image, page): (&'static str, Icon, Page)| {
            let here = std::mem::discriminant(&self.page) == std::mem::discriminant(&page) || group.is_some_and(|n| GROUPS[n].1[0].2 == page);
            self.menu_row(name.into(), page, here, narrow, cx).child(image.size_4().text_color(if here { t.primary } else { t.muted_foreground })).when(!narrow, |d| d.child(name))
        };
        let (screens, places) = (screens.map(place), places.map(place));
        let heading = |name: &'static str| {
            h_flex().h(px(32.)).pl_2().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(t.muted_foreground).when(narrow, |d| d.pl_0().justify_center()).when(!narrow, |d| d.child(name))
        };
        v_flex()
            // Keeps "Notes" here apart from "Notes" on a page.
            .id("sidebar")
            .w(px(if narrow { 56. } else { 220. }))
            .h_full()
            .flex_none()
            .p_2()
            .gap_1()
            .bg(t.sidebar)
            .map(|d| match narrow {
                false => d.child(div().relative().children(seen("Search everything")).pb_1().child(Input::new(&self.search).small().cleanable(true).prefix(icon("search").size_4().text_color(t.muted_foreground)))),
                true => d.child(h_flex().h(px(36.)).justify_center().child(Button::new("search").icon(icon("search")).ghost().small().accessibility_label("Search").tooltip("Search").on_click(cx.listener(|this, _, window, cx| {
                    this.settings.narrow = false;
                    this.save_settings(cx);
                    this.search.update(cx, |s, cx| s.focus(window, cx));
                    cx.notify();
                })))),
            })
            .child(v_flex().gap_0p5().pb_2().children(screens))
            .child(
                v_flex()
                    .id("vms")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_0p5()
                    // Dropped beside the folders: out of them.
                    .on_drop(cx.listener(|this, moved: &places::Moved, _, cx| this.move_object(&moved.key, "", cx)))
                    .children(found.unwrap_or_default())
                    .when(!searching, |d| d
                    .child(heading("Folders").flex_none().when(!narrow, |d| d.justify_between()).child(self.new_folder_button(cx)))
                    .children(folders)
                    .child(heading("VMs").flex_none().mt_3().when(!narrow, |d| d.justify_between()).child(add("New VM").on_click(cx.listener(|this, _, window, cx| {
                        let draft = this.new_vm();
                        this.start_new(draft, String::new(), window, cx);
                    }))))
                    .children(machines(""))
                    .child(heading("SSH").flex_none().mt_3().when(!narrow, |d| d.justify_between()).child(
                        add("New SSH connection").on_click(cx.listener(|this, _, window, cx| this.edit_connection(ssh::Connection::default(), window, cx))),
                    ))
                    .children(connections(ssh::Kind::Ssh, ""))
                    .child(heading("RDP").flex_none().mt_3().when(!narrow, |d| d.justify_between()).child(
                        add("New remote desktop").on_click(cx.listener(|this, _, window, cx| this.edit_connection(ssh::Connection { kind: ssh::Kind::Rdp, ..Default::default() }, window, cx))),
                    ))
                    .children(connections(ssh::Kind::Rdp, ""))),
            )
            .child(v_flex().gap_0p5().children(places))
            .children(self.update_button(cx).filter(|_| !narrow).map(|b| div().pt_2().child(b.w_full())))
    }

    // ---- one VM

    fn vm_page(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let vm = &m.vm;
        if self.locked(&vm.name) {
            return self.locked_page(&vm.name, cx);
        }
        let passkeys = self.passkeys(&vm.name, cx);
        let system = self.library.system(&vm.system);
        let desktop = system.and_then(|s| s.desktops.iter().find(|d| d.id == vm.desktop));
        let (running, iso) = (m.running, vm.is_iso());
        let (busy, ready, paused) = (!m.busy.is_empty(), m.ready() && m.status.task.is_empty(), m.status.state == runner::State::Paused);
        let state = self.state_line(m, &t);

        let screen = div()
            .id("screen")
            // High enough to make out the whole desktop.
            .h(px(if running { 360. } else { 200. }))
            .overflow_hidden()
            .rounded(t.radius_lg)
            .border_1()
            .border_color(t.border)
            .bg(t.muted)
            .map(|d| {
                if running {
                    let name = vm.name.clone();
                    return d
                        .cursor_pointer()
                        .child(self.preview(m, cx).rounded(t.radius_lg))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_tiles(vec![name.clone()], cx)));
                }
                d.child(v_flex().size_full().items_center().justify_center().child(note(if vm.master && m.busy.is_empty() { "A master template does not run || A master template does not run. Its clones start from this state.".into() } else { m.state() }, &t)))
            })
            .context_menu(self.vm_menu(i, cx));

        let system_name = m.system(&self.library);
        let desktop_name = match desktop {
            _ if !m.saved.installed.is_empty() => String::new(),
            Some(d) => format!("{} {}", d.name, d.version).trim().to_owned(),
            None => vm.desktop.clone(),
        };
        let backups = self.backups(i, cx);
        let (snapshots, family, folder) = (self.snapshots(i, cx), self.family(i, cx), self.folder_of(i, cx));
        let (sealed, seal, about) = self.sealed(m);
        let encryption = look::row(if sealed { "shield-check" } else { "shield-off" }, "Encryption on this PC", about, &t).child(self.seal(sealed, seal, &t));
        let master = vm.master;
        let on = self.on(vm);
        let bridged = on.iter().any(|n| n.mode == Mode::Bridged);
        let adapters = on.iter().map(|n| format!("{}: {}", n.name, n.about)).collect::<Vec<_>>().join(" ");
        let adapters = if adapters.is_empty() { "No network adapter".to_owned() } else { adapters };
        let strip = self.activity_strip(i, cx);
        // A master has no activity to show.
        let tab = match self.vm_tab {
            n if master && n != 2 && n != 7 => 0,
            3 | 4 if vm.is_iso() => 6,
            6 if !vm.is_iso() => 0,
            n => n,
        };
        let tabs = [("Summary", "layout-list"), ("Performance", "chart-line"), ("Hardware", "cpu"), ("Apps", "package"), ("Copying and sharing", "clipboard"), ("Login and setup", "user-round"), ("After install", "list-checks"), ("Notes", "notebook-pen")];
        let tabs = tabs.into_iter().enumerate().filter(|(n, _)| if master { matches!(n, 0 | 2 | 7) } else if vm.is_iso() { !matches!(n, 3 | 4) } else { *n != 6 }).map(|(n, (name, image))| {
            look::tab(name, image, &t, tab == n).on_click(cx.listener(move |this, _, _, cx| {
                this.vm_tab = n;
                cx.notify();
            }))
        });
        let tabs = look::tabs(&t).children(tabs);
        let other = match tab {
            1 => Some(self.performance(i, cx)),
            2 => Some(self.hardware(Some(i), cx)),
            3 => Some(self.vm_apps(i, cx)),
            4 => Some(self.sharing(i, cx)),
            5 => Some(self.login_cards(Some(i), cx)),
            6 => Some(self.guide(i, cx)),
            7 => Some(self.vm_notes(i, cx)),
            _ => None,
        };
        let apps = vm.apps.iter().map(|a| {
            let (name, image) = self.library.app(a).map_or((a, ""), |a| (&a.name, &a.icon));
            h_flex().gap_2().px_2().py_1().rounded(t.radius).border_1().border_color(t.border).child(icons::named(image).size_4().text_color(t.muted_foreground)).child(name.clone())
        });

        page(
            vm.name.clone(),
            h_flex()
                .gap_2()
                .when(!master, |d| d.child(self.files_button(browser::Place::Vm(vm.name.clone()), cx)))
                .child(Button::new("rename").icon(icon("pencil")).ghost().disabled(self.fixed_name(&vm.name).is_some()).accessibility_label("Rename the VM").tooltip(self.fixed_name(&vm.name).unwrap_or("Rename")).on_click(cx.listener(
                    move |this, _, window, cx| this.ask_rename(this.machines[i].vm.name.clone(), window, cx),
                )))
                .child(Button::new("backup").label("Back up").icon(icon("archive")).disabled(running || busy).tooltip(if running { "Shut down the VM first" } else { "Compress it into one file" }).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let name = this.machines[i].vm.name.clone();
                        this.back_up(name, cx);
                    },
                )))
                .when(master, |d| {
                    d.child(Button::new("version").label("New version").icon(icon("pencil")).on_click(cx.listener(
                        move |this, _, window, cx| {
                            let name = this.machines[i].vm.name.clone();
                            this.new_version(&name, window, cx);
                        },
                    )))
                    .child(Button::new("clone").label("New clone").icon(icon("copy-plus")).primary().on_click(cx.listener(
                        move |this, _, window, cx| {
                            let name = this.machines[i].vm.name.clone();
                            this.new_clone(&name, window, cx);
                        },
                    )))
                })
                .when(!master, |d| d.child(Button::new("snapshot").label("Snapshot").icon(icon("camera")).disabled(running || busy).tooltip(if running { "Shut down the VM first" } else { "A point to go back to" }).on_click(cx.listener(move |this, _, _, cx| {
                    let name = this.machines[i].vm.name.clone();
                    this.snapshot(&name, cx);
                })))
                .when(!iso, |d| d.child(Button::new("update").label("Update").icon(icon("refresh-cw")).disabled(!ready).on_click(cx.listener(move |this, _, _, cx| {
                    let name = this.machines[i].vm.name.clone();
                    this.ask_vm(&name, json!({ "op": "update" }), cx);
                }))))
                .when(running, |d| d.child(Button::new("fullscreen").label("Fullscreen").icon(icon("fullscreen")).tooltip("Ctrl+Alt+Enter").on_click(cx.listener(move |this, _, window, cx| {
                    let name = this.machines[i].vm.name.clone();
                    this.fullscreen(&name, false, window, cx);
                }))))
                .when(running, |d| d.children(self.eject_button(&vm.name, "page", cx)).children(self.power_buttons(&vm.name, cx)))
                .child(
                    Button::new("power")
                        .label(if paused { "Continue" } else if running { "Shut down" } else { "Start" })
                        .disabled(busy || matches!(m.status.state, runner::State::Stopping | runner::State::Restarting))
                        .icon(if running { icon("power") } else { icon("play") })
                        .when(!running, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let name = this.machines[i].vm.name.clone();
                            match running {
                                true => this.ask_vm(&name, json!({ "op": if paused { "continue" } else { "shutdown" } }), cx),
                                false => this.start(&name, cx),
                            }
                        })),
                )),
            v_flex().gap_6().child(tabs).children(state).map(|d| match other {
                Some(other) => d.child(other),
                None => {
                    let edit = |what: &'static str, cx: &mut Context<Self>| {
                        Button::new(what).label("Edit").accessibility_label(format!("Edit {what}")).small().on_click(cx.listener(|this, _, _, cx| {
                            this.vm_tab = 2;
                            cx.notify();
                        }))
                    };
                    let line = |image: &str, name: &'static str, about: String, text: String, edit: Option<Button>| look::row(image, name, about, &t).child(look::value(text, &t)).child(look::slot(edit));
                    let drives = m.saved.drives.iter().map(|d| line("hard-drive", "Hard drive", format!("Number {}", d.number), format!("Up to {}", sizes::amount(d.size)), None)).collect::<Vec<_>>();
                    let machine = [
                        line("monitor", "System", desktop_name, system_name, None),
                        line("cpu", "Processors", String::new(), vm.cpus.to_string(), Some(edit("processors", cx))),
                        line("memory-stick", "Memory", String::new(), sizes::amount(vm.memory), Some(edit("memory", cx))),
                        line("hard-drive", "Disk", format!("Takes {} on this PC now", machines::size(m.files)), format!("Up to {}", sizes::amount(vm.disk)), Some(edit("disk", cx))),
                    ].into_iter().chain(drives).chain([folder]).collect();
                    let protection = vec![
                        encryption,
                        look::tall("key-round", "Lock", "", &t, passkeys).pt_1(),
                        look::row("network", "Network", adapters, &t).child(look::slot(Some(edit("network", cx)))),
                        look::row("shield", "Allow-list", match &vm.allow {
                            _ if bridged => "Does not work on a bridged network".to_owned(),
                            Some(rules) => format!("Only {} addresses can be reached", rules.len()),
                            None => "Every address on the internet can be reached".to_owned(),
                        }, &t).child(look::slot(Some(Button::new("allow-list").label("Edit").accessibility_label("Edit allow-list").small().on_click(cx.listener(move |this, _, _, cx| {
                            let name = this.machines[i].vm.name.clone();
                            this.open_allow_list(&name, cx);
                        }))))),
                    ];
                    let copies = [
                        (!master).then(|| look::tall("camera", "Snapshots", "Points to go back to || Points to go back to, taken while the VM is shut down", &t, snapshots)),
                        Some(look::tall("archive", "Backups", "The whole VM in one compressed file", &t, backups)),
                    ].into_iter().flatten().collect();
                    let software = if iso {
                        vec![
                            look::row("circle-check", "Guest agent", if m.status.agent.is_empty() { "Not found. After install shows how to add it".to_owned() } else { format!("The VM runs {}", m.status.agent) }, &t),
                            look::row("refresh-cw", "Updates and apps", "Handled by the system you installed", &t),
                        ]
                    } else {
                        vec![
                            look::row("refresh-cw", "Updates", "Debian and all apps are updated together", &t).child(look::value(m.updated(), &t)),
                            look::tall("package", "Apps", "", &t, h_flex().gap_1().flex_wrap().when(vm.apps.is_empty(), |d| d.child(note("Only what comes with the system.".into(), &t))).children(apps)),
                        ]
                    };
                    let left = std::iter::once(look::card("Machine", &t, machine)).chain(family).collect();
                    d.child(screen)
                        .children(strip)
                        .child(look::pair(left, vec![look::card("Protection", &t, protection)]))
                        .child(look::pair(vec![look::card("Kept copies", &t, copies)], vec![look::card("Software", &t, software)]))
                }
            }),
            &t,
        )
    }

    // ---- activity

    /// Writes the log as a table that a spreadsheet can open.
    fn export(&mut self, cx: &mut Context<Self>) {
        let mut text = String::from("Time,VM,Type,Destination,Details,Blocked\r\n");
        for e in self.events.iter().filter(|e| !self.locked(&e.vm)) {
            let time = chrono::DateTime::from_timestamp(e.time, 0).map_or(String::new(), |t| t.with_timezone(&chrono::Local).format("%F %T").to_string());
            // A field that starts like a formula is not run as one.
            let safe = |s: &str| format!("\"{}{}\"", if s.starts_with(['=', '+', '-', '@']) { "'" } else { "" }, s.replace('"', "\"\""));
            text += &[time, safe(&e.vm), e.kind.clone(), safe(&e.target), safe(&e.detail), e.blocked.to_string()].join(",");
            text += "\r\n";
        }
        let answer = cx.prompt_for_new_path(&self.settings.main_folder, Some("Activity.csv"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = answer.await else { return };
            // The mark tells Excel that it is UTF-8.
            let result = std::fs::write(&path, format!("\u{feff}{text}"));
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.say(format!("Saved to {}", path.display()), cx),
                Err(e) => this.say(format!("The log could not be saved: {e}"), cx),
            });
        })
        .detach();
    }

    // ---- templates

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let Some(path) = paths.first() else { return };
            let text = std::fs::read_to_string(path);
            let _ = this.update_in(cx, |this, window, cx| match text {
                Ok(text) => {
                    let name = path.file_stem().unwrap_or_default().to_string_lossy();
                    this.new_template(&name, text, window, cx);
                }
                Err(e) => this.say(format!("The template could not be read: {e}"), cx),
            });
        })
        .detach();
    }
}

impl Render for Microman {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (set_up, narrow) = (self.settings.set_up, self.settings.narrow);
        self.show_approvals(window, cx);
        for text in std::mem::take(&mut self.notices) {
            window.push_notification(text, cx);
        }
        self.grab_keyboard(None, window, cx);
        if let Some(on) = self.quitting.take() {
            let app = cx.entity();
            window.defer(cx, move |window, cx| {
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let app = app.clone();
                    let (verb, them) = if on.len() == 1 { ("is", "it") } else { ("are", "them") };
                    alert
                        .title(format!("Quit while {} {verb} running?", on.join(" and ")))
                        .description(format!("Without {}, running VMs go on in the background. Open it again to use {them}, or shut {them} down first.", brand::NAME))
                        .confirm()
                        .ok_text("Quit")
                        .on_ok(move |_, _, cx| {
                            app.update(cx, |this, cx| this.quit(cx));
                            true
                        })
                });
            });
        }
        if set_up {
            self.fill_login(window, cx);
            self.fill_sizes(window, cx);
            self.apps.fill(window, cx);
        }
        self.slim = window.viewport_size().width < px(1200.);
        self.high = window.viewport_size().height.into();
        let dock = self.settings.terminal_dock;
        let mut terminals = if set_up { self.terminal_panel(cx) } else { None };
        let content = match self.page {
            _ if !set_up => self.setup_page(cx),
            Page::Vm(i) => self.vm_page(i, cx),
            Page::New => self.new_page(cx),
            Page::Networks => self.networks_page(cx),
            Page::Activity => self.activity_page(cx),
            Page::Templates => self.templates_page(cx),
            Page::Files => self.browser_page(cx),
            Page::Edit => self.edit_page(cx),
            Page::Ssh(n) => self.ssh_page(n, cx),
            Page::Credentials => self.credentials_page(cx),
            Page::Overview => self.overview_page(cx),
            Page::Workspace => self.workspace_page(cx),
            Page::Apps => self.apps_page(cx),
            Page::Notes => self.notes_page(cx),
            Page::Programs => self.programs_page(cx),
            Page::Isos => self.isos_page(cx),
            Page::Hardware => self.hardware_page(cx),
            Page::Master(i) => self.master_page(i, cx),
            Page::Template => self.template_page(cx),
            Page::App(i) => self.app_page(i, cx),
            Page::Settings => self.settings_page(window, cx),
            Page::Help(i) => self.help_page(i, cx),
        };
        let content = match self.group().filter(|_| set_up) {
            Some((group, open)) => {
                h_flex().size_full().items_stretch().child(self.group_menu(group, open, cx)).child(div().flex_1().min_w_0().h_full().child(content)).into_any_element()
            }
            None => content,
        };
        let t = cx.theme();
        let (background, foreground, muted, frame, line) =
            (t.background, t.foreground, t.muted_foreground, t.sidebar, t.border);
        v_flex()
            .size_full()
            .bg(frame)
            .text_color(foreground)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .gap_3()
                        // Without occlude, Windows takes a click on a button
                        // here as the start of moving the window.
                        .when(set_up, |d| d.child(h_flex().occlude().gap_3().map(|d| {
                            let label = if narrow { "Unfold the left side" } else { "Fold the left side" };
                            d.child(Button::new("fold-side").icon(icon(if narrow { "panel-left-open" } else { "panel-left-close" })).ghost().small().accessibility_label(label).tooltip(label).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.settings.narrow = !this.settings.narrow;
                                    this.save_settings(cx);
                                    cx.notify();
                                }),
                            ))
                        })))
                        .child(brand::logo(18.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(brand::NAME))
                        .when(!DEBUG_NOTE.is_empty(), |d| d.child(div().text_sm().text_color(muted).child(DEBUG_NOTE))),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .when(set_up, |d| d.child(self.sidebar(cx)))
                    .child(
                        // The page is a sheet on the window's frame.
                        div()
                            .flex()
                            .map(|d| if dock.beside() { d.flex_row() } else { d.flex_col() })
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .bg(background)
                            .when(set_up, |d| d.rounded_tl(px(12.)).border_l_1())
                            .border_t_1()
                            .border_color(line)
                            .overflow_hidden()
                            .children(terminals.take_if(|_| dock.first()))
                            .child(div().flex_1().min_h_0().min_w_0().map(|d| if dock.beside() { d.h_full() } else { d.w_full() }).child(content))
                            .children(terminals),
                    )
                    .when(set_up, |d| d.children(self.files_panel(cx))),
            )
            .when(set_up, |d| d.child(self.status_bar(cx)))
    }
}

// ---- small pieces

fn as_template(vm: &Vm) -> String {
    let apps: Vec<_> = vm.apps.iter().map(|a| format!("app.{a}")).collect();
    let id: String = vm.name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let from = match vm.clone_of.as_str() {
        "" => format!("  system  = system.{}\n  desktop = \"{}\"\n", vm.system, vm.desktop),
        master => format!("  clone_of = {master:?}\n"),
    };
    let from = if vm.is_iso() {
        let drivers = if vm.dvd2.is_empty() { String::new() } else { format!("  drivers = {:?}\n", vm.dvd2.replace('\\', "/")) };
        format!("{from}  dvd     = {:?}\n{drivers}  os      = {:?}\n  virtio  = {}\n  firmware = {:?}\n  secure_boot = {}\n", vm.dvd.replace('\\', "/"), vm.os, vm.virtio, if vm.uefi { "uefi" } else { "bios" }, vm.secure_boot)
    } else {
        from
    };
    let from = if vm.tpm { format!("{from}  tpm     = true\n") } else { from };
    let folder = if vm.folder.is_empty() { String::new() } else { format!("  folder  = {:?}\n", vm.folder.replace('\\', "/")) };
    let networks: Vec<_> = vm.networks.iter().map(|n| format!("network.{n}")).collect();
    let network = if let [one] = &networks[..] { one.clone() } else { format!("[{}]", networks.join(", ")) };
    let mut login = String::new();
    if !vm.user.is_empty() || vm.ask {
        login = format!("\n  login {{\n    user         = {:?}\n    ask_password = {}\n  }}\n", vm.user, vm.ask);
    }
    let mut address = String::new();
    for a in &vm.addresses {
        address += &format!("\n  address {{\n    ip       = {:?}\n    gateway  = {:?}\n    ip6      = {:?}\n    gateway6 = {:?}\n  }}\n", a.ip, a.gateway, a.ip6, a.gateway6);
    }
    if !vm.dns.is_empty() || !vm.search.is_empty() {
        let dns: Vec<_> = vm.dns.iter().map(|d| format!("\"{d}\"")).collect();
        address += &format!("\n  dns    = [{}]\n  search = {:?}\n", dns.join(", "), vm.search);
    }
    let mut cloud_init = String::new();
    if !vm.cloud_init.is_empty() {
        let text = vm.cloud_init.replace("${", "$${").replace("%{", "%%{");
        let lines: String = text.lines().map(|l| if l.is_empty() { "\n".into() } else { format!("    {l}\n") }).collect();
        cloud_init = format!("\n  cloud_init = <<-CLOUD_INIT\n{lines}  CLOUD_INIT\n");
    }
    format!(
        "vm \"{id}\" {{\n  name    = {:?}\n{from}{folder}  network = {network}\n  apps    = [{}]\n\n  cpus   = {}\n  memory = {:?}\n  disk   = {:?}\n{login}{address}{cloud_init}}}\n",
        vm.name, apps.join(", "), vm.cpus, sizes::amount(vm.memory), sizes::amount(vm.disk)
    )
}

fn header(title: SharedString, actions: impl IntoElement) -> Div {
    h_flex()
        .flex_none()
        .h(px(72.))
        .px_6()
        .gap_4()
        .justify_between()
        .child(div().min_w_0().truncate().text_2xl().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(actions)
}

fn page(title: impl Into<SharedString>, actions: impl IntoElement, body: Div, _: &Theme) -> AnyElement {
    let title = title.into();
    v_flex()
        // Each page scrolls on its own, and opens at its top.
        .id(title.clone())
        .size_full()
        .child(header(title, actions))
        .child(div().flex_1().min_h_0().child(div().size_full().px_6().pb_6().overflow_y_scrollbar().child(body)))
        .into_any_element()
}

fn section(title: &'static str, _: &Theme) -> Div {
    v_flex().gap_3().child(div().font_weight(FontWeight::SEMIBOLD).child(title))
}

fn note(text: String, t: &Theme) -> Div {
    div().text_sm().text_color(t.muted_foreground).max_w(px(640.)).child(look::explained(&text, t))
}

fn table<'a>(rows: impl IntoIterator<Item = (&'a str, String)>, t: &Theme) -> Div {
    let muted = t.muted_foreground;
    v_flex().gap_2().text_sm().children(rows.into_iter().map(move |(name, value)| {
        h_flex()
            .items_start()
            .gap_4()
            .child(div().w(px(130.)).flex_none().text_color(muted).child(name.to_owned()))
            .child(div().flex_1().min_w_0().child(value))
    }))
}

fn cell(width: f32) -> Div {
    div().w(px(width)).flex_none().truncate()
}

/// One of the Lucide icons in the kit, by file name.
fn icon(name: &str) -> Icon {
    Icon::empty().path(format!("icons/{name}.svg"))
}

fn dot(color: Hsla) -> Div {
    div().size_2().flex_none().rounded_full().bg(color)
}

/// On what this version does not do.
const LATER: &str = "In a later version";

/// So that nobody takes a build for tests for the real one.
const DEBUG_NOTE: &str = if cfg!(feature = "driver") { "Build for tests" } else { "" };

/// Today only the time.
fn clock(time: i64) -> String {
    let Some(t) = chrono::DateTime::from_timestamp(time, 0).map(|t| t.with_timezone(&chrono::Local)) else { return String::new() };
    let today = t.date_naive() == chrono::Local::now().date_naive();
    t.format(if today { "%H:%M:%S" } else { "%-d %b %H:%M" }).to_string()
}

/// Lets the tests find what has no component of its own.
fn seen(name: impl Into<SharedString>) -> Option<AnyElement> {
    let name = name.into();
    cfg!(feature = "driver").then(|| div().absolute().inset_0().id(name.clone()).role(Role::Button).aria_label(name).test_support().into_any_element())
}

/// A choice in a set. The chosen one has a coloured border and tint.
fn option(name: &str, t: &Theme, chosen: bool) -> Stateful<Div> {
    choice(name, None, t, chosen)
}

/// The same, with an icon before the name.
fn choice(name: &str, image: Option<Icon>, t: &Theme, chosen: bool) -> Stateful<Div> {
    named(name.to_owned().into(), name, image, t, chosen)
}

/// The same, where the text alone does not say what it is for.
fn named(name: SharedString, text: &str, image: Option<Icon>, t: &Theme, chosen: bool) -> Stateful<Div> {
    h_flex()
        .id(name.clone())
        .role(Role::Button)
        .aria_label(name.clone())
        .gap_2()
        .px_3()
        .py_1()
        .rounded(t.radius)
        .border_1()
        .border_color(if chosen { t.primary } else { t.border })
        .bg(if chosen { t.list_active } else { t.muted })
        .hover(|d| d.border_color(t.primary))
        .cursor_pointer()
        .relative()
        .children(seen(name))
        .children(image.map(|i| i.size_4().flex_none().text_color(if chosen { t.primary } else { t.muted_foreground })))
        .child(text.to_owned())
}

fn main() {
    #[cfg(feature = "driver")]
    if let [_, what, port] = &std::env::args().collect::<Vec<_>>()[..]
        && what == "--test-ssh-server"
    {
        return ssh_server::run(port.parse().expect("a port"));
    }
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(feature = "driver")]
    if arguments.first().is_some_and(|a| a == "--test-disk") {
        let result = disk::run_for_test(&arguments[1..]);
        std::process::exit(result.unwrap_or_else(|e| {
            eprintln!("{e:#}");
            1
        }));
    }
    if let [run, folder] = &arguments[..]
        && run == runner::RUN
    {
        if let Err(e) = runner::run(std::path::Path::new(folder)) {
            println!("{}", serde_json::json!({ "error": format!("{e:#}") }));
            std::process::exit(1);
        }
        return;
    }
    if arguments.first().is_some_and(|a| a == tray::FORGET) {
        return tray::forget_startup();
    }
    if arguments.first().is_some_and(|a| a == "--mcp") {
        let port = Settings::load(&settings::data_folder()).mcp_port;
        if let Err(e) = mcp::bridge(port) {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    let after = arguments.iter().position(|a| a == tray::AFTER).and_then(|i| arguments.get(i + 1)?.parse().ok());
    if let Some(process) = after {
        tray::wait_for(process);
    }
    if !tray::only_one() {
        return;
    }
    update::clean();
    tray::mend_startup();
    let settings = Settings::load(&settings::data_folder());
    let in_tray = settings.tray && settings.set_up && arguments.iter().any(|a| a == tray::QUIET);
    let events = tray::start(settings.tray);
    gpui_kit::application().with_assets(icons::Icons).run(move |cx| {
        gpui_kit::init(cx);
        term::bind_keys(cx);
        writer::bind_keys(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1180.), px(780.)), cx)),
            window_min_size: Some(size(px(900.), px(600.))),
            show: !in_tray,
            focus: !in_tray,
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title(brand::NAME);
            cx.new(|cx| {
                let mut app = Microman::new(in_tray, window, cx);
                app.listen(events, cx);
                app
            })
        }).detach_and_log_err(cx);
    });
}
