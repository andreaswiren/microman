//! The Templates page: master templates to clone, and template files that
//! describe VMs, with a page for each.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::sure::sure;
use crate::look::{card, row, value};
use crate::machines::size;
use crate::template::{self, Library, Step, Vm};
use crate::{Microman, Page, dot, files, header, icon, icons, note, option, page, seen};

const BLANK: &str = r#"# What this template is for.

vm "new" {
  name    = "New VM"
  system  = system.debian-13
  desktop = "lxqt"
  network = network.limited
  apps    = [app.firefox]

  cpus   = 4
  memory = "8 GB"
  disk   = "64 GB"
}
"#;

#[derive(Clone, Debug, PartialEq)]
struct File {
    path: PathBuf,
    name: String,
    text: String,
    about: String,
    vms: Result<usize, String>,
}

/// The one that the editor holds.
#[derive(Clone, Default)]
struct Open {
    /// None: not a file yet.
    path: Option<PathBuf>,
    name: String,
    /// As it is in the file, or as it began.
    saved: String,
}

impl Open {
    fn is(&self, other: &Open) -> bool {
        self.path == other.path && (self.path.is_some() || self.name == other.name)
    }
}

pub struct Templates {
    search: Entity<InputState>,
    name: Entity<InputState>,
    kind: usize,
    files: Vec<File>,
    open: Open,
    editing: bool,
    /// Changed and left without saving.
    drafts: Vec<(Open, String)>,
}

impl Templates {
    pub fn new(window: &mut Window, cx: &mut Context<Microman>) -> (Self, Vec<Subscription>) {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search templates"));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let follow = [&search, &name].map(|f| cx.subscribe(f, |_, _, _: &InputEvent, cx| cx.notify()));
        (Templates { search, name, kind: 0, files: vec![], open: Open::default(), editing: false, drafts: vec![] }, follow.into())
    }
}

/// The comment it begins with.
fn about(text: &str) -> String {
    let lines = text.lines().map(str::trim).skip_while(|l| l.is_empty()).map_while(|l| l.strip_prefix('#'));
    lines.map(str::trim).take_while(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Name, description and value of each variable.
fn variables(text: &str) -> Vec<(String, String, String)> {
    let Ok(body) = hcl::parse(text) else { return vec![] };
    let plain = |v: &hcl::Expression| match v {
        hcl::Expression::String(s) => s.clone(),
        hcl::Expression::Array(all) => all.iter().map(|v| v.to_string().trim_matches('"').to_owned()).collect::<Vec<_>>().join(", "),
        v => v.to_string(),
    };
    let blocks = body.blocks().filter(|b| b.identifier.as_str() == "variable");
    let read = |b: &hcl::Block| {
        let get = |key: &str| b.body.attributes().find(|a| a.key.as_str() == key).map(|a| plain(&a.expr)).unwrap_or_default();
        Some((b.labels.first()?.as_str().to_owned(), get("description"), get("default")))
    };
    blocks.filter_map(read).collect()
}

fn read_files(folder: &Path, library: &Library) -> Vec<File> {
    let files = std::fs::read_dir(folder).into_iter().flatten().filter_map(|e| Some(e.ok()?.path()));
    let files = files.filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("hcl")));
    let mut files: Vec<_> = files
        .filter_map(|path| {
            path.metadata().ok().filter(|m| m.is_file() && m.len() < 1 << 20)?;
            let text = std::fs::read_to_string(&path).ok()?;
            let mut lib = library.clone();
            let vms = lib.add(&text).map(|()| lib.vms.len()).map_err(|e| e.to_string());
            Some(File { name: path.file_stem()?.to_string_lossy().into_owned(), about: about(&text), vms, text, path })
        })
        .collect();
    files.sort_by_key(|f| f.name.to_lowercase());
    files
}

fn counted(n: usize, one: &str) -> String {
    match n {
        0 => format!("No {one}s"),
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

impl Microman {
    /// The files are the user's, and can change at any time.
    pub fn read_templates(&mut self, cx: &mut Context<Self>) {
        let (folder, library) = (self.settings.template_folder.clone(), self.settings.library());
        let read = cx.background_executor().spawn(async move { read_files(&folder, &library) });
        cx.spawn(async move |this, cx| {
            let files = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.templates.files != files {
                    this.templates.files = files;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ---- the list

    pub fn templates_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let quiet = t.muted_foreground;
        let s = &self.templates;
        let typed = s.search.read(cx).value().to_lowercase();
        let fits = |text: String| typed.split_whitespace().all(|w| text.to_lowercase().contains(w));
        let line = |id: String, image: Icon, name: String, about: String, facts: String, wrong: bool| {
            h_flex()
                .id(SharedString::from(id.clone()))
                .role(Role::Button)
                .aria_label(name.clone())
                .relative()
                .children(seen(id))
                .min_h(px(56.))
                .px_4()
                .gap_4()
                .cursor_pointer()
                .hover(|d| d.bg(t.list_hover))
                .child(image.size_5().flex_none())
                .child(v_flex().flex_1().min_w_0().child(div().truncate().child(name)).child(div().truncate().text_xs().text_color(quiet).child(about)))
                .child(div().flex_none().max_w(px(260.)).truncate().text_color(if wrong { t.danger } else { quiet }).child(facts))
        };
        let end = || icon("chevron-right").size_4().flex_none().text_color(quiet);

        let mut masters = vec![];
        for (i, m) in self.machines.iter().enumerate().filter(|(_, m)| m.vm.master) {
            let name = m.vm.name.clone();
            let system = self.library.system(&m.vm.system).map_or(m.vm.system.clone(), |s| s.name.clone());
            if !fits(format!("{name} {system} master")) {
                continue;
            }
            let clones = self.clones(&name).len();
            let from = name.clone();
            let image = if self.locked(&name) { icon("key-round") } else { icons::system(&m.vm.system) };
            masters.push(div().child(
                line(format!("Master {name}"), image, name.clone(), format!("{system}, {}", size(m.own)), counted(clones, "clone"), false)
                    .when(!self.locked(&name), |d| {
                        d.child(Button::new(SharedString::from(format!("clone-{name}"))).label("New clone").small().accessibility_label(format!("New clone of {name}")).on_click(cx.listener(
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.new_clone(&from, window, cx);
                            },
                        )))
                    })
                    .child(end())
                    .on_click(cx.listener(move |this, _, _, cx| this.go(Page::Master(i), cx)))
                    .context_menu(self.vm_menu(i, cx)),
            ));
        }

        let open = |id: String, o: Open, about: String, facts: (String, bool)| {
            let named = o.name.clone();
            div().child(line(id, icon("file-code").text_color(t.primary), named, about, facts.0, facts.1).child(end()).on_click(cx.listener(move |this, _, window, cx| {
                this.open_template(o.clone(), window, cx);
            })))
        };
        let unsaved = |o: &Open| s.drafts.iter().any(|(d, _)| d.is(o)) || s.open.is(o) && self.template_changed(cx);
        let mut files: Vec<Div> = vec![];
        // Those that are no file yet.
        let new = s.drafts.iter().map(|(o, text)| (o.clone(), text.clone())).chain(Some((s.open.clone(), self.editor.read(cx).value().to_string())));
        for (o, text) in new.filter(|(o, text)| o.path.is_none() && !o.name.is_empty() && *text != o.saved) {
            files.push(open(format!("Template {}", o.name), o, about(&text), ("Not saved".into(), true)));
        }
        for f in s.files.iter().filter(|f| fits(format!("{} {}", f.name, f.text))) {
            let o = Open { path: Some(f.path.clone()), name: f.name.clone(), saved: f.text.clone() };
            let facts = match &f.vms {
                _ if unsaved(&o) => ("Not saved".into(), true),
                Ok(n) => (counted(*n, "VM"), false),
                Err(_) => ("Has a mistake".into(), true),
            };
            files.push(open(format!("Template {}", f.name), o, f.about.clone(), facts));
        }
        let examples = template::EXAMPLES.iter().filter(|(name, text)| fits(format!("{name} {text}"))).map(|(name, text)| {
            open(format!("Example {name}"), Open { path: None, name: (*name).into(), saved: (*text).into() }, about(text), ("Example".into(), false))
        });
        let examples: Vec<_> = examples.collect();

        let kinds = ["All", "Master templates", "Template files", "Examples"].into_iter().enumerate().map(|(n, name)| {
            option(name, &t, s.kind == n).text_sm().on_click(cx.listener(move |this, _, _, cx| {
                this.templates.kind = n;
                cx.notify();
            }))
        });
        let kinds: Vec<_> = kinds.collect();
        let group = |n: usize, title: &'static str, rows: Vec<Div>, none: &'static str| {
            let shown = s.kind == 0 || s.kind == n;
            let empty = rows.is_empty();
            let rows = if empty { vec![div().p_4().child(note(if typed.is_empty() { none } else { "No match." }.into(), &t))] } else { rows };
            shown.then(|| card(title, &t, rows))
        };
        let body = v_flex()
            .gap_6()
            .text_sm()
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(div().w(px(320.)).child(Input::new(&s.search).cleanable(true).prefix(icon("search").size_4().text_color(quiet))))
                    .child(h_flex().gap_1().children(kinds)),
            )
            .children(group(1, "Master templates", masters, "A master template is a finished VM that others are cloned from. Set up a VM the way you want it, shut it down, right-click it and choose Make master template."))
            .children(group(2, "Template files", files, "A template file describes VMs with their apps, networks and commands. Start with an example, or right-click a VM and choose Save as template file."))
            .children(group(3, "Examples", examples, ""));
        let actions = h_flex()
            .gap_2()
            .child(Button::new("import").label("Import").icon(icon("folder-open")).on_click(cx.listener(|this, _, window, cx| this.import(window, cx))))
            .child(Button::new("new-template").label("New template").icon(icon("plus")).on_click(cx.listener(|this, _, window, cx| {
                this.new_template("New template", BLANK.into(), window, cx);
            })));
        page("Templates", actions, body, &t)
    }

    // ---- a master template

    pub fn master_page(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(m) = self.machines.get(i).filter(|m| m.vm.master) else { return self.templates_page(cx) };
        let t = cx.theme().clone();
        let name = m.vm.name.clone();
        let locked = self.locked(&name);
        let system = self.library.system(&m.vm.system);
        let desktop = system.and_then(|s| s.desktops.iter().find(|d| d.id == m.vm.desktop)).map_or(m.vm.desktop.clone(), |d| format!("{} {}", d.name, d.version));
        let apps: Vec<_> = m.vm.apps.iter().map(|a| self.library.app(a).map_or(a.as_str(), |a| &a.name)).collect();
        let facts = vec![
            div().child(row("monitor", "System", "", &t).child(value(system.map_or(m.vm.system.clone(), |s| s.name.clone()), &t))),
            row("layout-dashboard", "Desktop", "", &t).child(value(desktop, &t)),
            row("package", "Apps", if apps.is_empty() { "Only what comes with the system".into() } else { apps.join(", ") }, &t),
            row("cpu", "Hardware of new clones", "", &t).child(value(format!("{} processors, {} memory, {} disk", m.vm.cpus, crate::sizes::amount(m.vm.memory), crate::sizes::amount(m.vm.disk)), &t)),
            row("hard-drive", "Its size on this PC", "", &t).child(value(size(m.files), &t)),
            row("folder", "Folder", self.place(&m.vm).display().to_string(), &t),
        ];
        let clones = self.machines.iter().enumerate().filter(|(_, c)| c.vm.clone_of == name).map(|(c, clone)| {
            let state = if self.locked(&clone.vm.name) { "Locked".to_owned() } else { clone.state() };
            div().child(
                h_flex()
                    .id(SharedString::from(format!("clone-{}", clone.vm.name)))
                    .role(Role::Button)
                    .aria_label(clone.vm.name.clone())
                    .relative()
                    .children(seen(format!("Clone {}", clone.vm.name)))
                    .h(px(48.))
                    .px_4()
                    .gap_4()
                    .text_sm()
                    .cursor_pointer()
                    .hover(|d| d.bg(t.list_hover))
                    .child(dot(if clone.running { t.success } else { t.muted_foreground.opacity(0.4) }))
                    .child(div().flex_1().min_w_0().truncate().child(clone.vm.name.clone()))
                    .child(value(state, &t))
                    .child(value(format!("{} of its own", size(clone.own)), &t))
                    .child(icon("chevron-right").size_4().text_color(t.muted_foreground))
                    .on_click(cx.listener(move |this, _, _, cx| this.go(Page::Vm(c), cx))),
            )
        });
        let clones: Vec<_> = clones.collect();
        let clones = if clones.is_empty() { vec![div().p_4().child(note("None yet.".into(), &t))] } else { clones };
        let (from, version) = (name.clone(), name.clone());
        let actions = h_flex()
            .gap_2()
            .child(self.all_templates(cx))
            .child(Button::new("master-settings").label("Settings").icon(icon("settings-2")).accessibility_label("Settings of the master template").on_click(cx.listener(move |this, _, _, cx| this.go(Page::Vm(i), cx))))
            .when(!locked, |d| {
                d.child(
                    Button::new("version")
                        .label("New version")
                        .accessibility_label(format!("New version of {name}"))
                        .tooltip("A copy to change, which becomes the next master template")
                        .on_click(cx.listener(move |this, _, window, cx| this.new_version(&version, window, cx))),
                )
                .child(Button::new("clone").label("New clone").icon(icon("copy-plus")).primary().accessibility_label(format!("New clone of {name}")).on_click(cx.listener(move |this, _, window, cx| this.new_clone(&from, window, cx))))
            })
            .child(Button::new("more").icon(icon("ellipsis")).ghost().accessibility_label(format!("More for {name}")).dropdown_menu(self.vm_menu(i, cx)));
        let body = v_flex()
            .gap_6()
            .child(note("A clone stores only what differs || A clone takes little space, because it only keeps what is different. The master template does not run or change while it has clones.".into(), &t))
            .child(card("Clones", &t, clones))
            .child(card("What it is", &t, facts));
        page(name, actions, body, &t)
    }

    fn all_templates(&self, cx: &mut Context<Self>) -> Button {
        Button::new("all-templates").label("All templates").ghost().icon(icon("arrow-left")).on_click(cx.listener(|this, _, _, cx| this.go(Page::Templates, cx)))
    }

    // ---- a template file

    fn template_changed(&self, cx: &App) -> bool {
        let o = &self.templates.open;
        !o.name.is_empty() && *self.editor.read(cx).value() != o.saved
    }

    fn open_template(&mut self, open: Open, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.templates.open.clone();
        let text = self.editor.read(cx).value().to_string();
        if !old.name.is_empty() && !old.is(&open) {
            self.templates.drafts.retain(|(d, _)| !d.is(&old));
            if text != old.saved {
                self.templates.drafts.push((old.clone(), text.clone()));
            }
        }
        if !old.is(&open) || old.name.is_empty() {
            let draft = self.templates.drafts.iter().position(|(d, _)| d.is(&open)).map(|i| self.templates.drafts.remove(i));
            let (open, text) = draft.unwrap_or_else(|| (open.clone(), open.saved.clone()));
            self.templates.name.update(cx, |f, cx| f.set_value(open.name.clone(), window, cx));
            self.editor.update(cx, |e, cx| e.set_value(text, window, cx));
            (self.templates.open, self.templates.editing) = (open, false);
        } else if text == old.saved && open.saved != old.saved {
            // Another program changed the file.
            self.editor.update(cx, |e, cx| e.set_value(open.saved.clone(), window, cx));
            self.templates.open = open;
        }
        self.check(cx);
        self.go(Page::Template, cx);
    }

    /// One that is not a file yet, ready to change.
    pub fn new_template(&mut self, name: &str, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let taken = |n: &str| self.templates.files.iter().any(|f| f.name.eq_ignore_ascii_case(n)) || self.templates.drafts.iter().any(|(d, _)| d.name == n) || self.templates.open.name == n;
        let plain: String = name.chars().filter(|c| !c.is_control() && !"<>:\"/\\|?*".contains(*c)).collect();
        let name = (1..).map(|n| if n == 1 { plain.clone() } else { format!("{plain} {n}") }).find(|n| !taken(n)).unwrap_or_default();
        // Nothing of it is saved.
        self.open_template(Open { path: None, name, saved: String::new() }, window, cx);
        self.editor.update(cx, |e, cx| e.set_value(text, window, cx));
        self.templates.editing = true;
        self.check(cx);
    }

    fn save_template(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.settings.template_folder.clone();
        let (name, text) = (self.templates.name.read(cx).value().trim().to_owned(), self.editor.read(cx).value().to_string());
        let open = self.templates.open.clone();
        let result = (|| -> anyhow::Result<PathBuf> {
            files::check_name(&name)?;
            let path = open.path.as_ref().and_then(|p| p.parent()).unwrap_or(&folder).join(format!("{name}.hcl"));
            let same = open.path.as_ref().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&path.to_string_lossy()));
            anyhow::ensure!(same || !path.exists(), "there is already a template named {name}");
            if let Some(old) = &open.path {
                let now = std::fs::read_to_string(old).unwrap_or(open.saved.clone());
                anyhow::ensure!(now == open.saved, "another program changed the file. Copy your text, then open it again");
            }
            std::fs::create_dir_all(&folder)?;
            // The old one is there until the new one is whole.
            let new = path.with_extension("hcl.new");
            std::fs::write(&new, &text)?;
            if let Some(old) = open.path.as_ref().filter(|p| **p != path && p.exists()) {
                std::fs::rename(old, &path)?;
            }
            std::fs::rename(&new, &path)?;
            Ok(path)
        })();
        match result {
            Ok(path) => {
                self.templates.open = Open { path: Some(path), name, saved: text };
                self.read_templates(cx);
                window.push_notification("Saved", cx);
            }
            Err(e) => self.say(format!("Not saved: {e:#}."), cx),
        }
        cx.notify();
    }

    fn delete_template(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = std::mem::take(&mut self.templates.open);
        if let Some(path) = &open.path
            && path.exists()
            && let Err(e) = files::recycle(path)
        {
            self.templates.open = open;
            return self.say(format!("Not deleted: {e:#}."), cx);
        }
        self.editor.update(cx, |e, cx| e.set_value("", window, cx));
        self.templates.files.retain(|f| Some(&f.path) != open.path.as_ref());
        self.read_templates(cx);
        self.go(Page::Templates, cx);
    }

    /// What applying it does, a row for each VM.
    fn template_steps(&self, cx: &App) -> Vec<Div> {
        let t = cx.theme();
        let entry = |image: &str, color: Hsla, title: String, lines: Vec<String>| {
            let lines = lines.into_iter().map(|l| {
                let command = l.starts_with(['$', '#']) || color == t.danger;
                div().text_xs().text_color(t.muted_foreground).when(command, |d| d.font_family(t.mono_font_family.clone())).child(l)
            });
            h_flex()
                .items_start()
                .p_4()
                .gap_4()
                .text_sm()
                .child(icon(image).size_4().flex_none().mt_0p5().text_color(color))
                .child(v_flex().flex_1().min_w_0().gap_1().child(div().font_weight(FontWeight::MEDIUM).child(title)).children(lines))
        };
        // Apps the template brings itself are only known after reading it.
        let mut lib = self.library.clone();
        let _ = lib.add(&self.editor.read(cx).value());
        let created = |vm: &Vm| {
            let system = lib.system(&vm.system).map_or(vm.system.clone(), |s| s.name.clone());
            let on: Vec<_> = vm.networks.iter().map(|id| lib.network(id).map_or(id.clone(), |n| n.name.clone())).collect();
            let network = if on.is_empty() { "no".to_owned() } else { on.join(" and ") };
            let mut lines = vec![match vm.clone_of.as_str() {
                "" => format!("{system}, {network} network"),
                master => format!("Clone of {master}, {network} network"),
            }];
            if !vm.folder.is_empty() {
                lines.push(format!("Kept in {}", vm.folder));
            }
            if vm.allow.is_some() {
                lines.push(format!("Reaches only {}", template::allow_text(vm)));
            }
            if !vm.dvd.is_empty() {
                lines.push(format!("{}, starts from {}", template::firmware(vm.uefi), vm.boot.join(", then ")));
                lines.push(format!("DVD: {}", vm.dvd));
            }
            if !vm.answer_file.is_empty() {
                lines.push(format!("Installs itself with {}", vm.answer_file));
            }
            let has = self.machine(&vm.clone_of).map_or(&[][..], |m| &m.vm.apps);
            for app in vm.apps.iter().filter(|a| !has.contains(a)).filter_map(|id| lib.app(id)) {
                lines.push(format!("Install {}", app.name));
                let values = vm.options.get(&app.id).cloned().unwrap_or_default();
                lines.extend(app.commands(&values).unwrap_or_default().iter().map(|c| format!("$ {c}")));
            }
            lines.extend(vm.bootstrap.iter().map(|c| format!("# {c}")));
            lines
        };
        match &self.checked {
            Err(e) => vec![entry("circle-x", t.danger, "This template has a mistake".into(), vec![e.clone()])],
            Ok(steps) if steps.is_empty() => vec![div().p_4().child(note("It describes no VMs.".into(), t))],
            Ok(steps) => {
                let rows = steps.iter().map(|s| match s {
                    Step::Create(vm) => entry("plus", t.success, format!("Create {}", vm.name), created(vm)),
                    Step::Change(name, changes) => entry("pencil", t.warning, format!("Change {name}"), changes.clone()),
                    Step::Keep(name) => entry("check", t.muted_foreground, format!("{name} is up to date"), vec![]),
                });
                rows.collect()
            }
        }
    }

    pub fn template_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.templates;
        if s.open.name.is_empty() {
            return self.templates_page(cx);
        }
        let t = cx.theme().clone();
        let text = self.editor.read(cx).value().to_string();
        let typed = s.name.read(cx).value().trim().to_owned();
        let changed = text != s.open.saved || typed != s.open.name;
        let count = self.checked.as_ref().map_or(0, |s| s.iter().filter(|s| !matches!(s, Step::Keep(_))).count());
        let label = match count {
            0 => "Nothing to apply".to_owned(),
            1 => "Apply 1 change".to_owned(),
            n => format!("Apply {n} changes"),
        };
        let editing = s.editing;
        let actions = h_flex()
            .gap_2()
            .child(self.all_templates(cx))
            .when(s.open.path.is_some() || s.open.saved.is_empty(), |d| {
                d.child(Button::new("delete-template").icon(icon("trash")).ghost().accessibility_label("Delete template").tooltip("Move it to the Recycle Bin").on_click(cx.listener(|_, _, window, cx| {
                    sure(cx.entity(), "Delete this template?".into(), "It goes to the Recycle Bin. VMs made from it stay.", "Delete template", window, cx, |this, window, cx| this.delete_template(window, cx));
                })))
            })
            .child(Button::new("edit-template").label(if editing { "Overview" } else { "Edit" }).icon(icon(if editing { "eye" } else { "pencil" })).accessibility_label(if editing { "Overview of the template" } else { "Edit template" }).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.templates.editing = !editing;
                    cx.notify();
                }),
            ))
            .when(changed, |d| d.child(Button::new("save-template").label("Save").accessibility_label("Save template").on_click(cx.listener(|this, _, window, cx| this.save_template(window, cx)))))
            .child(Button::new("apply").label(label).primary().disabled(count == 0).on_click(cx.listener(|this, _, _, cx| this.apply(cx))));
        let title = format!("{}{}", s.open.name, if changed { ", not saved" } else { "" });
        let steps = self.template_steps(cx);
        if !editing {
            let from = match &s.open.path {
                Some(p) => p.display().to_string(),
                None if s.open.saved.is_empty() => "Not saved yet".into(),
                None => "An example. Saving a change makes it a file of your own".into(),
            };
            let values = variables(&text).into_iter().map(|(name, about, given)| row("braces", name, about, &t).child(value(given, &t)));
            let values: Vec<_> = values.collect();
            let about = about(&text);
            let body = v_flex()
                .gap_6()
                .when(!about.is_empty(), |d| d.child(note(about, &t)))
                .when(!values.is_empty(), |d| d.child(card("Values", &t, values)))
                .child(card("What will change", &t, steps).child(note("Templates never delete a VM.".into(), &t).pl_1()))
                .child(card("File", &t, vec![row("file-code", "Where it is", from, &t)]));
            return page(title, actions, body, &t);
        }
        v_flex()
            .size_full()
            .child(header(title.into(), actions))
            .child(h_flex().px_6().pb_4().gap_3().text_sm().child("Name").child(div().w(px(320.)).child(Input::new(&s.name).aria_label("Template name"))))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .border_t_1()
                    .border_color(t.border)
                    .child(div().flex_1().min_w_0().h_full().child(Editor::new(&self.editor).bordered(false).h(relative(1.)).font_family(t.mono_font_family.clone()).text_size(px(13.))))
                    .child(
                        v_flex()
                            .id("plan")
                            .w(px(340.))
                            .flex_none()
                            .p_4()
                            .gap_4()
                            .border_l_1()
                            .border_color(t.border)
                            .overflow_y_scroll()
                            .child(card("What will change", &t, steps))
                            .child(note("Templates never delete a VM.".into(), &t)),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{BLANK, about, counted, read_files, variables};
    use crate::template::{EXAMPLES, Library};

    #[test]
    fn a_vm_saved_as_a_template_comes_back() {
        use crate::template::{Address, Vm};
        let addresses = vec![Address::default(), Address { ip: "10.0.5.20/24".into(), gateway: "10.0.5.9".into(), ip6: "fd12::20/64".into(), gateway6: "fd12::9".into() }];
        let (networks, dns, search) = (vec!["limited".to_owned(); 2], vec!["2620:fe::fe".parse().unwrap()], "corp.example".to_owned());
        let cloud_init = "#cloud-config\nruncmd:\n  - echo \"${HOME}\" %{x} \\n\n  - done\n".to_owned();
        let vm = Vm { name: "a".into(), user: "anna".into(), ask: true, networks, addresses, dns, search, cloud_init, ..Vm::default() };
        let mut lib = Library::builtin().unwrap();
        let text = crate::as_template(&vm);
        lib.add(&text).unwrap_or_else(|e| panic!("{e:#}\n{text}"));
        let back = lib.vms.last().unwrap();
        assert_eq!((&back.user, back.ask, &back.addresses, &back.dns, &back.search, &back.cloud_init), (&vm.user, true, &vm.addresses, &vm.dns, &vm.search, &vm.cloud_init), "{text}");
    }

    #[test]
    fn a_template_says_what_it_is() {
        assert_eq!(about(BLANK), "What this template is for.");
        assert_eq!(about("\n# One\n# two.\n#\n# no\nvm"), "One two.");
        assert_eq!(about("vm \"x\" {} # no"), "");
        assert_eq!(variables(EXAMPLES[0].1), [("customers".into(), String::new(), "contoso, fabrikam".into())]);
        assert!(EXAMPLES.iter().all(|(_, text)| !about(text).is_empty()));
        assert_eq!([0, 1, 2].map(|n| counted(n, "VM")), ["No VMs", "1 VM", "2 VMs"]);
    }

    #[test]
    fn the_folder_is_read() {
        let dir = std::env::temp_dir().join(format!("templates-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in [("b.hcl", BLANK), ("Ärlig.HCL", EXAMPLES[0].1), ("a.hcl", "vm {"), ("note.txt", "x")] {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let files = read_files(&dir, &Library::builtin().unwrap());
        assert_eq!(files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["a", "b", "Ärlig"]);
        assert!(files[0].vms.is_err() && files[1].vms == Ok(1) && files[2].vms == Ok(2));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
