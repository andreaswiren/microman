//! Apps, settings, help, and the backup and start-up parts of a VM's page.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::ColorPicker;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::text::TextView;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hcl::Value;

use crate::sure::sure;
use crate::look::{card, row, tall};
use crate::machines::{Engine, Machine, size, when};
use crate::settings::{Appearance, Schedule, Settings, Updates};
use crate::store::{self, Saved};
use crate::template::{App as Installed, Object};
use crate::theme::{CUSTOM, Pair, THEMES, is_dark, palette};
use crate::tray::{self, Startup};
use crate::{Microman, Page, brand, termtheme, header, icon, note, option, table};

const HELP: [(&str, &str); 15] = [
    ("Getting started", include_str!("../help/start.md")),
    ("Install from an ISO file", include_str!("../help/iso.md")),
    ("Login, address and cloud-init", include_str!("../help/login.md")),
    ("Networks", include_str!("../help/networks.md")),
    ("Apps", include_str!("../help/apps.md")),
    ("Templates", include_str!("../help/templates.md")),
    ("Files", include_str!("../help/files.md")),
    ("Terminals, SSH and credentials", include_str!("../help/terminals.md")),
    ("Remote desktops (RDP)", include_str!("../help/rdp.md")),
    ("Notes", include_str!("../help/notes.md")),
    ("Program access (MCP)", include_str!("../help/programs.md")),
    ("Backups and clones", include_str!("../help/backups.md")),
    ("Locking, tray and updates", include_str!("../help/running.md")),
    ("Keyboard, copying and sharing", include_str!("../help/keyboard.md")),
    ("Something is not working", include_str!("../help/trouble.md")),
];

const VERSIONS: [(&str, &str); 3] = [
    (env!("BRAND_NAME"), env!("CARGO_PKG_VERSION")),
    ("VM engine", "QEMU 11.2.0"),
    ("Interface", "GPUI Kit 1.1"),
];

pub fn choose(files: bool, cx: &mut Context<Microman>, done: impl FnOnce(&mut Microman, String, &mut Context<Microman>) + 'static) {
    let answer = cx.prompt_for_paths(PathPromptOptions { files, directories: !files, multiple: false, prompt: None });
    cx.spawn(async move |this, cx| {
        if let Ok(Ok(Some(paths))) = answer.await
            && let Some(path) = paths.first()
        {
            let path = path.display().to_string();
            let _ = this.update(cx, |this, cx| {
                done(this, path, cx);
                cx.notify();
            });
        }
    })
    .detach();
}

/// A small picture of the window in the theme's own colours.
fn theme_tile(name: &'static str, pair: Pair, dark: bool, chosen: bool, t: &Theme) -> Stateful<Div> {
    let p = palette(if dark { pair.dark } else { pair.light });
    let bar = |width: f32, color: u32| div().h(px(4.)).w(px(width)).rounded_full().bg(rgb(color));
    v_flex()
        .id(name)
        .role(Role::Button)
        .aria_label(name)
        .w(px(116.))
        .rounded(t.radius)
        .border_2()
        .border_color(if chosen { t.primary } else { t.border })
        .hover(|d| d.border_color(t.primary))
        .cursor_pointer()
        .overflow_hidden()
        .child(
            h_flex()
                .h(px(52.))
                .items_stretch()
                .bg(rgb(p.frame.0))
                .child(v_flex().w(px(34.)).p_2().gap_1().child(bar(18., p.muted.0)).child(bar(14., p.muted.0)))
                .child(
                    v_flex()
                        .flex_1()
                        .mt_1()
                        .p_2()
                        .gap_1()
                        .rounded_tl(px(6.))
                        .bg(rgb(p.sheet.0))
                        .child(bar(40., p.text.0))
                        .child(bar(28., p.muted.0))
                        .child(div().mt_1().h(px(9.)).w(px(24.)).rounded_full().bg(rgb(p.accent.0))),
                ),
        )
        .child(div().px_2().py_1().text_xs().bg(t.background).child(name))
}

impl Microman {
    // ---- backups

    pub fn backups(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let rows = m.backups.iter().enumerate().map(|(b, backup)| {
            let (file, show) = (backup.file.clone(), backup.file.clone());
            h_flex()
                .gap_4()
                .text_sm()
                .child(div().w(px(130.)).flex_none().child(when(backup.time)))
                .child(div().w(px(60.)).text_color(t.muted_foreground).child(size(backup.bytes)))
                .child(Button::new(("restore", b)).label("Restore").small().tooltip("As a new VM").on_click(cx.listener(move |this, _, _, cx| this.restore(file.clone(), cx))))
                .child(Button::new(("show-backup", b)).icon(icon("folder-open")).small().ghost().accessibility_label("Show the file").tooltip("Show the file").on_click(move |_, _, cx| cx.reveal_path(&show)))
        });
        let working = self.backing_up.as_ref() == Some(&m.vm.name);
        v_flex()
            .gap_2()
            .when(working, |d| d.child(note("Compressing the disk. This takes a while.".into(), &t)))
            .when(!working && m.backups.is_empty(), |d| d.child(note("No backups yet.".into(), &t)))
            .children(rows)
    }

    // ---- what a VM's page shows besides

    /// What the VM is busy with, or what is wrong.
    pub fn state_line(&self, m: &Machine, t: &Theme) -> Option<Div> {
        if m.running && m.status.restart && m.problem().is_empty() {
            return Some(note("Restart the VM to finish its update.".into(), t));
        }
        let problem = (!m.problem().is_empty()).then(|| div().flex_1().min_w_0().child(m.problem().to_owned()));
        let line = h_flex().p_3().gap_3().rounded(t.radius).border_1();
        match problem {
            Some(p) => Some(line.items_start().border_color(t.warning).child(icon("triangle-alert").text_color(t.warning)).child(p)),
            None if !m.busy.is_empty() || !m.status.task.is_empty() => Some(line.border_color(t.border).child(icon("loader").text_color(t.muted_foreground)).child(m.state())),
            None => None,
        }
    }

    /// While the engine is not ready.
    pub fn engine_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = cx.theme();
        let line = h_flex().p_3().gap_3().rounded(t.radius).border_1();
        match &self.engine {
            Engine::Ready => None,
            Engine::Installing(p) => {
                let percent = p.load(std::sync::atomic::Ordering::Relaxed);
                Some(line.border_color(t.border).child("Unpacking the VM engine").child(Progress::new("unpacking").value(percent.into()).w(px(200.))).child(format!("{percent} %")))
            }
            Engine::Missing(e) => Some(
                line.items_start()
                    .border_color(t.warning)
                    .child(icon("triangle-alert").text_color(t.warning))
                    .child(div().flex_1().min_w_0().child(format!("VMs cannot start: {e}.")))
                    .child(Button::new("prepare").label("Try again").small().on_click(cx.listener(|this, _, _, cx| this.prepare(cx)))),
            ),
        }
    }

    /// The apps of one VM, to tick and then apply.
    pub fn vm_apps(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let name = m.vm.name.clone();
        let chosen = self.chosen_apps.as_ref().filter(|(n, _)| *n == name).map_or(&m.vm.apps, |(_, apps)| apps);
        let names = |ids: Vec<&String>| ids.iter().map(|id| self.library.app(id).map_or(id.as_str(), |a| &a.name)).collect::<Vec<_>>().join(", ");
        let add = names(chosen.iter().filter(|a| !m.vm.apps.contains(a)).collect());
        let drop = names(m.vm.apps.iter().filter(|a| !chosen.contains(a)).collect());
        let vm = name.clone();
        let toggle: crate::apps::Toggle = std::rc::Rc::new(move |this, id, cx| {
            let mut now = this.chosen_apps.take().filter(|(n, _)| *n == vm).map_or_else(|| this.machines[i].vm.apps.clone(), |(_, apps)| apps);
            match now.iter().position(|a| a == id) {
                Some(n) => std::mem::drop(now.remove(n)),
                None => now.push(id.to_owned()),
            }
            this.chosen_apps = Some((vm.clone(), now));
            cx.notify();
        });
        let list = self.app_list("vm-apps", Some((chosen, toggle)), &[], cx);
        let nothing = add.is_empty() && drop.is_empty();
        let waiting = m.saved.synced.is_none() || !m.saved.first.is_empty();
        v_flex()
            .gap_4()
            .child(note("Ticked apps are installed || Ticked apps are installed, and the others removed. They are updated together with the system.".into(), &t))
            .child(list)
            .when(!add.is_empty(), |d| d.child(div().text_sm().child(format!("Will be installed: {add}"))))
            .when(!drop.is_empty(), |d| d.child(div().text_sm().child(format!("Will be removed: {drop}"))))
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("apply-apps").label("Apply").primary().disabled(nothing || !m.busy.is_empty()).on_click(cx.listener(move |this, _, _, cx| {
                        if let Some((vm, apps)) = this.chosen_apps.take() {
                            this.change(&vm, cx, |m| m.vm.apps = apps);
                        }
                    })))
                    .child(Button::new("reset-apps").label("Undo").ghost().disabled(nothing).on_click(cx.listener(|this, _, _, cx| {
                        this.chosen_apps = None;
                        cx.notify();
                    }))),
            )
            .when(!m.running, |d| {
                d.child(note(if waiting { "Installed at the next start || Not installed yet. That happens the next time the VM starts." } else { "Changes are made the next time the VM starts." }.into(), &t))
            })
    }

    /// The clipboard, the shared folder and sound.
    pub fn sharing(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let s = &m.saved;
        let name = m.vm.name.clone();
        let switch = |image: &str, id: &'static str, about: &'static str, on: bool, f: fn(&mut Saved, bool)| {
            let name = name.clone();
            row(image, id, about, &t).child(Switch::new(id).accessibility_label(id).checked(on).on_click(cx.listener(move |this, on: &bool, _, cx| {
                let on = *on;
                this.adjust(&name, cx, |s| f(s, on));
            })))
        };
        let keys = [("Swedish", "se"), ("English (US)", "us")].map(|(label, id)| {
            let name = name.clone();
            option(label, &t, s.keyboard == id).on_click(cx.listener(move |this, _, _, cx| this.adjust(&name, cx, |s| s.keyboard = id.into())))
        });
        let folder = s.share.folder.clone();
        let wrong = store::check_share(&folder).err().filter(|_| s.share.on).map(|e| e.to_string());
        let (own, open) = (name.clone(), folder.clone());
        let shown = row("folder", "Its folder on this PC", folder.display().to_string(), &t)
            .child(Button::new("share-folder").label("Change").small().on_click(cx.listener(move |_, _, _, cx| {
                let name = own.clone();
                choose(false, cx, move |this, path, cx| match store::check_share(std::path::Path::new(&path)) {
                    Ok(()) => this.adjust(&name, cx, |s| s.share.folder = path.into()),
                    Err(e) => this.say(format!("Not shared: {e}"), cx),
                })
            })))
            .when(folder.is_dir(), |d| d.child(Button::new("open-share").label("Open").small().ghost().on_click(move |_, _, cx| cx.open_with_system(&open))));
        v_flex()
            .gap_6()
            .text_sm()
            .child(card("Copy and paste", &t, vec![
                switch("log-in", "From Windows to the VM", "Text, images, files and folders", s.to_vm, |s, on| s.to_vm = on),
                switch("log-out", "From the VM to Windows", "Files are marked as coming from outside", s.from_vm, |s, on| s.from_vm = on),
            ]).child(note("Only while the keyboard is in this VM || Only while the keyboard is in this VM, so other VMs do not see what you copy.".into(), &t).pl_1()))
            .child(card("Shared folder", &t, vec![
                switch("folder-sync", "Share a folder", "The folder Shared in the VM || In the VM it is the folder Shared in your home folder", s.share.on, |s, on| s.share.on = on),
                shown,
                switch("book-open", "The VM may only read it", "", s.share.read_only, |s, on| s.share.read_only = on),
            ]).children(wrong.map(|w| div().pl_1().text_color(t.danger).child(w))))
            .child(card("Sound, keyboard and graphics", &t, vec![
                switch("mic", "The VM may use the microphone", "Sound from the VM is always played", s.microphone, |s, on| s.microphone = on),
                row("keyboard", "First keyboard layout", "Alt+Shift switches || Both are there. Alt+Shift switches between them", &t).children(keys),
                switch("monitor", "Draw without the graphics card", "Slower. Try it if the picture is wrong", s.plain_graphics, |s, on| s.plain_graphics = on),
                switch("box", "3D for programs such as Blender", "On your PC's graphics card. The VM is less separate || Programs that draw in 3D use your PC's graphics card. The VM then reaches much more of its driver, so leave this off in VMs that must be safe.", s.vulkan && !s.plain_graphics, |s, on| {
                    s.vulkan = on;
                    s.plain_graphics &= !on;
                }),
            ]))
            .when(m.running, |d| d.child(note("Some changes count from the next start || The shared folder, microphone and graphics change the next time the VM is started. The rest changes at once.".into(), &t)))
    }

    // ---- apps

    /// What was typed on the Apps page.
    pub fn option_values(&self, app: &Installed, cx: &App) -> Object {
        let mut values = Object::new();
        for (_, name, field) in self.options.iter().filter(|(id, ..)| *id == app.id) {
            let text = field.read(cx).value().trim().to_string();
            let list = app.options.iter().any(|(n, _, default)| n == name && default.is_array());
            let words = text.split(',').map(str::trim).filter(|w| !w.is_empty());
            let value = if list { Value::Array(words.map(Value::from).collect()) } else { Value::from(text.clone()) };
            values.insert(name.clone(), value);
        }
        values
    }

    // ---- settings

    pub fn settings_page(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let folders = self.folder_rows(cx);
        let s = &self.settings;
        let dark = is_dark(s, window);
        macro_rules! choices {
            ($field:ident, $($name:expr => $value:expr),+) => {
                // The row's id keeps "Off" in one row apart from "Off" in another.
                [$(div().id(stringify!($field)).child(option($name, &t, s.$field == $value).on_click(cx.listener(move |this, _, window, cx| {
                    this.set(window, cx, |s| s.$field = $value.into());
                })))),+]
            };
        }
        macro_rules! switch {
            ($field:ident) => {
                Switch::new(stringify!($field)).checked(s.$field).on_click(cx.listener(|this, on: &bool, window, cx| {
                    let on = *on;
                    this.set(window, cx, |s| s.$field = on);
                }))
            };
        }
        let networks = self.library.networks.iter().map(|n| {
            let id = n.id.clone();
            option(&n.name, &t, s.network == n.id).when(n.mode != crate::template::Mode::Limited, |d| d.hidden()).on_click(cx.listener(move |this, _, window, cx| {
                this.set(window, cx, |s| s.network = id.clone());
                this.draft.networks = vec![id.clone()];
            }))
        });
        let versions = VERSIONS.iter().copied().chain(Some(("Made by", brand::PUBLISHER)).filter(|(_, p)| !p.is_empty()));
        let versions = versions.map(|(a, b)| (a, b.to_owned()));
        let startup = match tray::startup() {
            Startup::TurnedOff => note("Turned off in Windows || Turned off in Windows. Turn it on in Windows Settings, Apps, Startup.".into(), &t),
            state => div().child(Switch::new("startup").accessibility_label("Start with Windows").checked(state == Startup::On).on_click(cx.listener(|_, on: &bool, window, cx| {
                if let Err(e) = tray::set_startup(*on) {
                    window.push_notification(format!("Windows did not accept it: {e}"), cx);
                }
                cx.notify();
            }))),
        };
        let themes = THEMES.iter().copied().chain([(CUSTOM, s.custom)]).map(|(name, pair)| {
            theme_tile(name, pair, dark, s.theme == name, &t).on_click(cx.listener(move |this, _, window, cx| {
                this.set(window, cx, |s| s.theme = name.into());
            }))
        });
        let mono = t.mono_font_family.clone();
        let terminal_themes = std::iter::once((termtheme::SAME, None)).chain(termtheme::THEMES.iter().map(|(n, c)| (*n, Some(*c)))).map(|(name, colors)| {
            let (back, front) = colors.map_or((t.background, t.foreground), |c| (Hsla::from(rgb(c.back)), Hsla::from(rgb(c.front))));
            let samples = colors.map_or(vec![], |c| c.sixteen[1..7].to_vec());
            v_flex()
                .id(SharedString::from(format!("terminal-{name}")))
                .role(Role::Button)
                .aria_label(format!("Terminal colours {name}"))
                .relative()
                .children(crate::seen(format!("Terminal colours {name}")))
                .w(px(130.))
                .rounded(t.radius)
                .border_2()
                .border_color(if s.terminal_theme == name { t.primary } else { t.border })
                .hover(|d| d.border_color(t.primary))
                .cursor_pointer()
                .overflow_hidden()
                .child(
                    v_flex().h(px(52.)).p_2().gap_1().bg(back).text_color(front).font_family(mono.clone()).text_xs().child("~ $ ls").child(h_flex().gap_1().children(samples.into_iter().map(|c| div().size(px(10.)).rounded(px(2.)).bg(rgb(c))))),
                )
                .child(div().px_2().py_1().text_xs().bg(t.background).child(name))
                .on_click(cx.listener(move |this, _, _, cx| this.terminal_colors(name, cx)))
        });
        let terminal_themes: Vec<_> = terminal_themes.collect();
        let custom = s.theme == CUSTOM;
        let [background, accent] = &self.pickers;
        let cards = vec![
                card("Theme", &t, vec![
                    row("sun-moon", "Light or dark", "", &t).children(choices!(appearance,
                        "Dark" => Appearance::Dark, "Light" => Appearance::Light, "Same as Windows" => Appearance::System)),
                    tall("palette", "Colours", "", &t, h_flex().gap_2().flex_wrap().children(themes)),
                    row("pipette", "Your colours", if custom { format!("Used in {} mode", if dark { "dark" } else { "light" }) } else { "Choose Custom to set your own".into() }, &t).when(custom, |d| {
                        d.gap_4()
                            .child(ColorPicker::new(background).label("Background"))
                            .child(ColorPicker::new(accent).label("Accent"))
                    }),
                ]),
                card("Terminals", &t, vec![
                    tall("palette", "Terminal colours", "", &t, h_flex().gap_2().flex_wrap().children(terminal_themes)),
                    row("a-large-small", "Size of the letters", "Also Ctrl and + or - in a terminal", &t)
                        .child(Button::new("letters-smaller").icon(icon("minus")).small().accessibility_label("Smaller terminal letters").on_click(cx.listener(|this, _, _, cx| this.terminal_size(this.settings.terminal_size.saturating_sub(1), cx))))
                        .child(div().w(px(24.)).text_center().child(s.terminal_size.to_string()))
                        .child(Button::new("letters-larger").icon(icon("plus")).small().accessibility_label("Larger terminal letters").on_click(cx.listener(|this, _, _, cx| this.terminal_size(this.settings.terminal_size + 1, cx)))),
                ]),
                card("General", &t, vec![
                    row("zap", "Start with Windows", "Waits in the tray without a window", &t).child(startup),
                    row("panel-bottom", "Keep running in the tray", "Closing the window hides it || Closing or minimising the window hides it. Quit from the icon by the clock.", &t).child(Switch::new("tray").accessibility_label("Keep running in the tray").checked(s.tray).on_click(cx.listener(|this, on: &bool, window, cx| {
                        let on = *on;
                        this.set(window, cx, |s| s.tray = on);
                        tray::show_icon(on);
                    }))),
                    row("undo-2", "First-run setup", "Choose folders and the usual settings again", &t).child(Button::new("setup-again").label("Run again").small().on_click(cx.listener(
                        |this, _, _, cx| {
                            this.settings.set_up = false;
                            this.setup_step = 0;
                            cx.notify();
                        },
                    ))),
                ]),
                card("Locked VMs", &t, vec![
                    row("lock", "Lock when the PC is unused", "", &t).children(choices!(lock_minutes,
                        "5 minutes" => 5u32, "15 minutes" => 15u32, "1 hour" => 60u32, "Never" => 0u32)),
                ]).child(note("Set a passkey or PIN on a VM's page || Set a passkey or PIN on a VM's page. Protected VMs are also locked when Windows locks and when the window goes to the tray. A VM that is running stays decrypted until it is shut down.".into(), &t).pl_1()),
                card("Folders", &t, folders),
                card("New VMs", &t, vec![
                    row("network", "Network", "Limited: only the internet || Internet only: this PC and the local network are unreachable", &t).children(networks),
                    row("keyboard", "First keyboard layout", "", &t).children(choices!(keyboard, "Swedish" => "se", "English (US)" => "us")),
                ]),
                self.components_card(cx),
                card("Backups", &t, vec![
                    row("archive", "Back up all VMs", "While shut down and unlocked || Each while it is shut down and unlocked, if it was used since last time", &t).children(choices!(backup_schedule,
                        "Off" => Schedule::Off, "Every day" => Schedule::Daily, "Every week" => Schedule::Weekly)),
                    row("layers", "Backups kept per VM", "", &t).children(choices!(backups_kept, "3" => 3u32, "5" => 5u32, "10" => 10u32)),
                ]),
                card("Updates and log", &t, vec![
                    row("download", concat!(env!("BRAND_NAME"), " updates"), "", &t).children(choices!(updates,
                        "Ask me" => Updates::Ask, "Install automatically" => Updates::Automatic, "Off" => Updates::Off)),
                    row("link", "Release page", "A GitHub repository you trust || The GitHub repository with new versions, as owner/name or its address. It decides what program gets installed, so use only one you trust", &t).child(div().w(px(260.)).child(gpui_kit::component::input::Input::new(&self.release_page).aria_label("Release page"))),
                    row("info", "New version", self.update_text(), &t).child(
                        Button::new("check-now").label("Check now").small().disabled(!self.can_update()).on_click(cx.listener(
                            |this, _, _, cx| this.check_updates(cx),
                        )),
                    ),
                    row("disc-3", "Look for new ISO releases", "Once a day, for the ISO files on this PC", &t).child(switch!(check_isos)),
                    row("refresh-cw", "Update VMs automatically", "Once a day while a VM runs || Debian and all apps, once a day while a VM runs", &t).child(switch!(update_vms)),
                    row("activity", "Keep the activity log", "Lookups and connections of each VM", &t).children(choices!(log_days,
                        "7 days" => 7u32, "30 days" => 30u32, "90 days" => 90u32)),
                ]),
                card("About", &t, vec![
                    h_flex().p_4().gap_4().items_start().child(brand::logo(48.)).child(table(versions, &t)),
                    h_flex()
                        .px_4()
                        .py_2()
                        .gap_2()
                        .child(Button::new("copy-version").label("Copy version info").on_click(|_, window, cx| {
                            let text = VERSIONS.map(|(a, b)| format!("{a}: {b}")).join("\n");
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            window.push_notification("Copied", cx);
                        }))
                        .child(
                            Button::new("help")
                                .label("Help")
                                .on_click(cx.listener(|this, _, _, cx| this.go(Page::Help(0), cx))),
                        ),
                ]),
        ];
        let defaults = Button::new("defaults").label("Restore defaults").on_click(cx.listener(|_, _, window, cx| {
            let text = "Themes and the choices on this page go back to how they came. Folders, networks, apps, connections and credentials stay.";
            sure(cx.entity(), "Restore the default settings?".into(), text, "Restore defaults", window, cx, |this, window, cx| {
                this.set(window, cx, |s| {
                    let old = std::mem::take(s);
                    // Moving to other folders is not something to do by the way.
                    *s = Settings {
                        set_up: true,
                        one_folder: old.one_folder,
                        main_folder: old.main_folder,
                        other_vms: old.other_vms,
                        vm_folder: old.vm_folder,
                        image_folder: old.image_folder,
                        template_folder: old.template_folder,
                        iso_folder: old.iso_folder,
                        isos: old.isos,
                        servers: old.servers,
                        releases: old.releases,
                        backup_folder: old.backup_folder,
                        custom: old.custom,
                        networks: old.networks,
                        apps: old.apps,
                        credential_folder: old.credential_folder,
                        connections: old.connections,
                        folders: old.folders,
                        placed: old.placed,
                        mcp: old.mcp,
                        mcp_port: old.mcp_port,
                        passes: old.passes,
                        ..Settings::default()
                    };
                });
            });
        }));
        // The search leads to a card by its number: see places.rs.
        let cards = cards.into_iter().map(|c: Div| c.flex_none());
        v_flex()
            .id("general")
            .size_full()
            .child(header("General".into(), defaults))
            .child(v_flex().id("cards").flex_1().min_h_0().px_6().pb_6().gap_6().text_sm().overflow_y_scroll().track_scroll(&self.settings_scroll).children(cards))
            .into_any_element()
    }

    // ---- help

    pub fn help_page(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let topics = HELP.iter().enumerate().map(|(n, (name, _))| {
            div()
                .id(*name)
                .role(Role::Button)
                .aria_label(*name)
                .px_2()
                .py_1()
                .rounded(t.radius)
                .cursor_pointer()
                .when(n == i, |d| d.bg(t.accent).text_color(t.accent_foreground))
                .hover(|d| d.bg(t.accent))
                .child(*name)
                .on_click(cx.listener(move |this, _, _, cx| this.go(Page::Help(n), cx)))
        });
        v_flex()
            .size_full()
            .child(header("Help".into(), div()))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(v_flex().w(px(250.)).flex_none().pl_4().gap_0p5().children(topics))
                    .child(
                        div().flex_1().min_w_0().h_full().child(
                            div()
                                .size_full()
                                .px_6()
                                .pb_6()
                                .overflow_y_scrollbar()
                                .child(div().max_w(px(640.)).child(TextView::markdown(("help", i), brand::fill(HELP[i].1)))),
                        ),
                    ),
            )
            .into_any_element()
    }
}
