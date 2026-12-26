//! The file browser for the data folders, and the panel with a VM's files.
//! What may be done is decided in files.rs and, in a VM, by its own user.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use anyhow::Result;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Value, json};

use crate::files::{self, Entry, Listing, Rules, Shape};
use crate::machines::size;
use crate::{Microman, Page, header, icon, note, seen, store};

/// Whose files.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Pc,
    Vm(String),
}

impl Place {
    fn join(&self, folder: &str, name: &str) -> String {
        let mark = if *self == Place::Pc { '\\' } else { '/' };
        format!("{}{mark}{name}", folder.trim_end_matches(mark))
    }

    fn parent(&self, path: &str) -> String {
        let mark = if *self == Place::Pc { '\\' } else { '/' };
        match path.rsplit_once(mark) {
            Some(("", _)) | None => mark.to_string(),
            Some((up, _)) => up.to_owned(),
        }
    }
}

enum Folder {
    Loading,
    Ready(Listing),
    Failed(String),
}

#[derive(Default)]
struct Tree {
    open: HashSet<String>,
    folders: HashMap<String, Folder>,
    picked: Vec<String>,
    /// What is being done.
    busy: String,
    error: String,
}

#[derive(Clone, PartialEq)]
enum What {
    File,
    Folder,
    Rename,
}

/// A name being typed.
struct Naming {
    place: Place,
    /// The folder to make it in, or what gets the new name.
    path: String,
    what: What,
    field: Entity<InputState>,
    _changes: Subscription,
}

struct Clip {
    place: Place,
    paths: Vec<String>,
    cut: bool,
}

/// The file in the editor.
pub struct Edit {
    place: Place,
    path: String,
    editor: Entity<EditorState>,
    shape: Shape,
    time: String,
    /// As it is on the disk.
    saved: String,
    busy: bool,
    error: String,
    /// Somebody else changed the file meanwhile.
    changed: bool,
    back: Page,
}

#[derive(Default)]
pub struct Browser {
    /// The panel with a VM's files is unfolded.
    shown: bool,
    trees: HashMap<Place, Tree>,
    clip: Option<Clip>,
    naming: Option<Naming>,
    edit: Option<Edit>,
    focus: Option<FocusHandle>,
}

/// One line of the tree.
#[derive(Clone)]
struct Row {
    path: String,
    /// In this folder. Empty for the top ones.
    folder: String,
    label: String,
    depth: usize,
    kind: Kind,
}

#[derive(Clone)]
enum Kind {
    Root,
    Entry(Entry, bool),
    Naming,
    Note(String),
}

impl Row {
    fn is_folder(&self) -> bool {
        match &self.kind {
            Kind::Root => true,
            Kind::Entry(e, _) => e.dir && !e.link,
            _ => false,
        }
    }

    fn fixed(&self) -> bool {
        matches!(self.kind, Kind::Entry(_, true))
    }
}

const ROW: f32 = 28.;

impl Microman {
    fn tree(&mut self, place: &Place) -> &mut Tree {
        self.browser.trees.entry(place.clone()).or_default()
    }

    /// The folders at the top, with a name for each.
    fn roots(&self, place: &Place) -> Vec<(String, String)> {
        if let Place::Vm(_) = place {
            return vec![("Home".into(), "/home/lxqt".into()), ("Whole system".into(), "/".into())];
        }
        let s = &self.settings;
        let mut all: Vec<(String, PathBuf)> = vec![
            ("VMs".into(), s.vm_folder.clone()),
            ("Template files".into(), s.template_folder.clone()),
            ("Backups".into(), s.backup_folder.clone()),
            ("System images".into(), s.image_folder.clone()),
        ];
        for m in self.machines.iter().filter(|m| !self.locked(&m.vm.name)) {
            if m.saved.share.on && store::check_share(&m.saved.share.folder).is_ok() {
                all.push((format!("Shared with {}", m.vm.name), m.saved.share.folder.clone()));
            }
            let folder = self.place(&m.vm);
            if !folder.starts_with(&s.vm_folder) {
                all.push((m.vm.name.clone(), folder));
            }
        }
        // As Windows writes them, so that a path has one form only.
        all.into_iter().map(|(name, p)| (name, p.to_string_lossy().replace('/', "\\"))).collect()
    }

    fn rules(&self) -> Rules {
        let place = |locked: bool| self.machines.iter().filter(|m| !locked || self.locked(&m.vm.name)).map(|m| self.place(&m.vm)).collect::<Vec<_>>();
        let mut fixed = place(false);
        fixed.push(self.settings.image_folder.clone());
        Rules { roots: self.roots(&Place::Pc).into_iter().map(|(_, p)| p.into()).collect(), fixed, closed: place(true) }
    }

    /// Why a VM's files cannot be shown now.
    fn no_files(&self, place: &Place) -> Option<String> {
        let Place::Vm(name) = place else { return None };
        match self.machine(name) {
            _ if self.locked(name) => Some("Unlock the VM to see its files.".into()),
            Some(m) if m.ready() => None,
            Some(m) if m.running => Some("The VM is starting.".into()),
            _ => Some("Start the VM to see its files. They are read from inside it.".into()),
        }
    }

    fn request(&self, place: &Place, q: Value, cx: &mut Context<Self>) -> Task<Result<Value>> {
        if let Some(why) = self.no_files(place) {
            return Task::ready(Err(anyhow::anyhow!(why)));
        }
        match place {
            Place::Pc => {
                let rules = self.rules();
                cx.background_executor().spawn(async move { files::answer(&q, &rules) })
            }
            Place::Vm(name) => {
                let folder = self.machine(name).map(|m| self.place(&m.vm)).unwrap_or_default();
                cx.background_executor().spawn(async move { files::ask_vm(&store::run_folder(&folder).join("vm.sock"), &q) })
            }
        }
    }

    // ---- reading

    fn read_folder(&mut self, place: &Place, path: &str, cx: &mut Context<Self>) {
        let work = self.request(place, json!({ "op": "list", "path": path }), cx);
        let tree = self.tree(place);
        // What is shown stays until the new list is there.
        tree.folders.entry(path.to_owned()).or_insert(Folder::Loading);
        let (place, path) = (place.clone(), path.to_owned());
        cx.spawn(async move |this, cx| {
            let found = work.await.and_then(files::listing);
            let _ = this.update(cx, |this, cx| {
                // Locked meanwhile: nothing about it is kept.
                if this.no_files(&place).is_none() {
                    let folder = found.map_or_else(|e| Folder::Failed(format!("{e:#}")), Folder::Ready);
                    this.tree(&place).folders.insert(path, folder);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads all that is open again.
    fn read_open(&mut self, place: &Place, cx: &mut Context<Self>) {
        let open: Vec<_> = self.tree(place).open.iter().cloned().collect();
        for path in open {
            self.read_folder(place, &path, cx);
        }
    }

    fn fold(&mut self, place: &Place, path: &str, cx: &mut Context<Self>) {
        let tree = self.tree(place);
        if !tree.open.remove(path) {
            tree.open.insert(path.to_owned());
            self.read_folder(place, path, cx);
        }
        cx.notify();
    }

    /// Called every second, and when a page is opened.
    pub fn keep_files(&mut self, cx: &mut Context<Self>) {
        let gone: Vec<_> = self.browser.trees.keys().filter(|p| self.no_files(p).is_some()).cloned().collect();
        for place in gone {
            self.browser.trees.remove(&place);
            self.browser.naming.take_if(|n| n.place == place);
        }
        let place = match self.page {
            Page::Files => Some(Place::Pc),
            _ if self.browser.shown => self.panel_vm().map(Place::Vm),
            _ => None,
        };
        if let Some(place) = place.filter(|p| !self.browser.trees.contains_key(p) && self.no_files(p).is_none()) {
            let first = self.roots(&place).swap_remove(0).1;
            self.tree(&place).open.insert(first);
            self.read_open(&place, cx);
        }
    }

    /// The VM whose files belong beside this page.
    fn panel_vm(&self) -> Option<String> {
        match self.page {
            Page::Vm(i) => self.machines.get(i).filter(|m| !m.vm.master).map(|m| m.vm.name.clone()),
            Page::Workspace => {
                let mut names = self.tiled();
                names.retain(|n| self.machine(n).is_some());
                self.tiles.active.clone().filter(|a| names.contains(a)).or(names.into_iter().next())
            }
            Page::Edit => match &self.browser.edit.as_ref()?.place {
                Place::Vm(name) => Some(name.clone()),
                Place::Pc => None,
            },
            _ => None,
        }
    }

    // ---- changing

    fn change_files(&mut self, place: &Place, busy: &str, q: Value, cx: &mut Context<Self>) {
        if !self.tree(place).busy.is_empty() {
            return;
        }
        let work = self.request(place, q, cx);
        let tree = self.tree(place);
        (tree.busy, tree.error) = (busy.to_owned(), String::new());
        let place = place.clone();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.no_files(&place).is_some() {
                    return;
                }
                let tree = this.tree(&place);
                tree.busy.clear();
                match result {
                    Err(e) => tree.error = format!("{e:#}"),
                    Ok(answer) => {
                        let made = answer["paths"].as_array().cloned().unwrap_or_else(|| vec![answer["path"].clone()]);
                        tree.picked = made.iter().filter_map(|p| p.as_str().map(String::from)).collect();
                    }
                }
                this.read_open(&place, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn take_files(&mut self, place: &Place, cut: bool, cx: &mut Context<Self>) {
        let paths = self.tree(place).picked.clone();
        if !paths.is_empty() {
            self.browser.clip = Some(Clip { place: place.clone(), paths, cut });
        }
        cx.notify();
    }

    fn paste_files(&mut self, place: &Place, to: &str, cx: &mut Context<Self>) {
        let Some(clip) = &self.browser.clip else { return };
        if clip.place != *place {
            let text = "Files are only pasted where they were copied. To move them between Windows and a VM, use the VM's shared folder.";
            self.tree(place).error = text.into();
            return cx.notify();
        }
        let (op, busy) = if clip.cut { ("move", "Moving") } else { ("copy", "Copying") };
        let q = json!({ "op": op, "paths": clip.paths, "to": to });
        if clip.cut {
            self.browser.clip = None;
        }
        self.tree(place).open.insert(to.to_owned());
        self.change_files(place, busy, q, cx);
    }

    fn name_file(&mut self, place: &Place, path: String, what: What, window: &mut Window, cx: &mut Context<Self>) {
        let old = if what == What::Rename { path.rsplit(['/', '\\']).next().unwrap_or_default().to_owned() } else { String::new() };
        let hint = if what == What::Folder { "Name of the folder" } else { "Name of the file" };
        let field = cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(old));
        let _changes = cx.subscribe_in(&field, window, |this, _, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { .. } => this.named(cx),
            InputEvent::Blur => {
                this.browser.naming = None;
                cx.notify();
            }
            _ => {}
        });
        if what != What::Rename && !self.tree(place).open.contains(&path) {
            self.fold(place, &path, cx);
        }
        field.update(cx, |f, cx| {
            f.focus(window, cx);
            f.select_all(window, cx);
        });
        self.browser.naming = Some(Naming { place: place.clone(), path, what, field, _changes });
        cx.notify();
    }

    fn named(&mut self, cx: &mut Context<Self>) {
        let Some(n) = self.browser.naming.take() else { return };
        let name = n.field.read(cx).value().trim().to_owned();
        cx.notify();
        if name.is_empty() {
            return;
        }
        let q = match n.what {
            What::Rename => json!({ "op": "rename", "path": n.path, "name": name }),
            what => json!({ "op": "new", "path": n.path, "name": name, "dir": what == What::Folder }),
        };
        self.change_files(&n.place, "Working", q, cx);
    }

    fn ask_delete_files(&mut self, place: &Place, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.tree(place).picked.clone();
        let Some(one) = paths.first() else { return };
        let up = place.parent(one);
        let trash = matches!(self.tree(place).folders.get(&up), Some(Folder::Ready(l)) if l.trash);
        let what = match &paths[..] {
            [one] => files::shown(one.rsplit(['/', '\\']).next().unwrap_or(one)),
            all => format!("{} items", all.len()),
        };
        let text = match place {
            _ if !trash => "There is no Recycle Bin for this folder, so it cannot be brought back.",
            Place::Pc => "It goes to the Recycle Bin.",
            Place::Vm(_) => "It goes to the VM's trash.",
        };
        let (app, place) = (cx.entity(), place.clone());
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, place, paths) = (app.clone(), place.clone(), paths.clone());
            alert.title(format!("Delete {what}?")).description(text).confirm().ok_text("Delete").ok_variant(ButtonVariant::Danger).on_ok(move |_, _, cx| {
                let q = json!({ "op": "delete", "paths": paths, "forever": !trash });
                app.update(cx, |this, cx| this.change_files(&place, "Deleting", q, cx));
                true
            })
        });
    }

    // ---- the editor

    fn unsaved(&self, cx: &App) -> bool {
        self.browser.edit.as_ref().is_some_and(|e| e.editor.read(cx).value() != e.saved)
    }

    /// Runs `then` at once, or after the user gave up what is not saved.
    fn give_up(&mut self, window: &mut Window, cx: &mut Context<Self>, then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static) {
        if !self.unsaved(cx) {
            return then(self, window, cx);
        }
        let name = self.browser.edit.as_ref().map(|e| files::shown(e.path.rsplit(['/', '\\']).next().unwrap_or_default())).unwrap_or_default();
        let (app, then) = (cx.entity(), std::rc::Rc::new(then));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, then) = (app.clone(), then.clone());
            alert
                .title(format!("Close {name} without saving?"))
                .description("What you changed in it is lost.")
                .confirm()
                .ok_text("Close without saving")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    app.update(cx, |this, cx| then(this, window, cx));
                    true
                })
        });
    }

    fn edit_file(&mut self, place: &Place, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.browser.edit.as_ref().is_some_and(|e| e.place == *place && e.path == path) {
            return self.go(Page::Edit, cx);
        }
        let place = place.clone();
        self.give_up(window, cx, move |this, window, cx| this.open_file(place.clone(), path.clone(), window, cx));
    }

    fn open_file(&mut self, place: Place, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let work = self.request(&place, json!({ "op": "read", "path": path }), cx);
        self.tree(&place).error.clear();
        cx.spawn_in(window, async move |this, cx| {
            let read = work.await.and_then(|a| {
                let (text, shape) = files::to_text(a["data"].as_str().unwrap_or_default())?;
                Ok((text, shape, a["time"].as_str().unwrap_or_default().to_owned()))
            });
            let _ = this.update_in(cx, |this, window, cx| {
                if this.no_files(&place).is_some() {
                    return;
                }
                match read {
                    Err(e) => this.tree(&place).error = format!("{}: {e:#}", files::shown(path.rsplit(['/', '\\']).next().unwrap_or(&path))),
                    Ok((text, shape, time)) => {
                        let editor = cx.new(|cx| EditorState::new(window, cx).line_number(true).soft_wrap(false).default_value(text));
                        // What the editor made of it counts as not changed.
                        let saved = editor.read(cx).value().to_string();
                        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
                        let back = match (this.page, &this.browser.edit) {
                            (Page::Edit, Some(e)) => e.back,
                            (page, _) => page,
                        };
                        this.browser.edit = Some(Edit { place, path, editor, shape, time, saved, busy: false, error: String::new(), changed: false, back });
                        this.go(Page::Edit, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_file(&mut self, anyway: bool, cx: &mut Context<Self>) {
        let Some(e) = self.browser.edit.as_mut().filter(|e| !e.busy) else { return };
        let text = e.editor.read(cx).value().to_string();
        (e.busy, e.changed, e.error) = (true, false, String::new());
        let time = if anyway { Value::Null } else { e.time.clone().into() };
        let q = json!({ "op": "write", "path": e.path, "data": files::to_data(&text, e.shape), "time": time });
        let (place, path) = (e.place.clone(), e.path.clone());
        let work = self.request(&place, q, cx);
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let Some(e) = this.browser.edit.as_mut().filter(|e| e.place == place && e.path == path) else { return };
                e.busy = false;
                match result {
                    Err(err) => e.error = format!("Not saved: {err:#}"),
                    Ok(a) if a["changed"] == true => e.changed = true,
                    Ok(a) => {
                        e.time = a["time"].as_str().unwrap_or_default().to_owned();
                        e.saved = text;
                        if this.browser.trees.contains_key(&place) {
                            this.read_open(&place, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn edit_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let Some(e) = &self.browser.edit else { return div().into_any_element() };
        // What was typed is kept, but not shown, while the VM is locked.
        if let Place::Vm(name) = &e.place
            && self.locked(name)
        {
            return self.locked_page(name, cx);
        }
        let name = files::shown(e.path.rsplit(['/', '\\']).next().unwrap_or_default());
        let unsaved = self.unsaved(cx);
        let whose = match &e.place {
            Place::Pc => String::new(),
            Place::Vm(vm) => format!("{vm}: "),
        };
        let actions = h_flex()
            .gap_2()
            .when(unsaved, |d| d.child(div().text_sm().text_color(t.muted_foreground).child("Not saved")))
            .child(Button::new("close-file").label("Close").accessibility_label("Close file").on_click(cx.listener(|this, _, window, cx| {
                this.give_up(window, cx, |this, _, cx| {
                    let back = this.browser.edit.take().map_or(Page::Overview, |e| e.back);
                    // The VM may have been deleted meanwhile.
                    let back = if matches!(back, Page::Vm(i) if i >= this.machines.len()) { Page::Overview } else { back };
                    this.go(back, cx);
                });
            })))
            .child(Button::new("save-file").label("Save").primary().loading(e.busy).disabled(!unsaved).on_click(cx.listener(|this, _, _, cx| this.save_file(false, cx))));
        v_flex()
            .size_full()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "s" && event.keystroke.modifiers.control && this.unsaved(cx) {
                    this.save_file(false, cx);
                }
            }))
            .child(header(name.into(), actions))
            .child(div().px_6().pb_3().text_sm().text_color(t.muted_foreground).child(files::shown(&format!("{whose}{}", e.path))))
            .when(!e.error.is_empty(), |d| d.child(div().px_6().pb_3().text_sm().text_color(t.danger).child(e.error.clone())))
            .when(e.changed, |d| {
                d.child(
                    h_flex()
                        .px_6()
                        .pb_3()
                        .gap_3()
                        .text_sm()
                        .child(div().text_color(t.warning).child("Something else changed this file after you opened it."))
                        .child(Button::new("save-anyway").label("Save mine instead").small().on_click(cx.listener(|this, _, _, cx| this.save_file(true, cx)))),
                )
            })
            .child(
                div().flex_1().min_h_0().border_t_1().border_color(t.border).child(
                    Editor::new(&e.editor).bordered(false).h(relative(1.)).font_family(t.mono_font_family.clone()).text_size(px(13.)),
                ),
            )
            .into_any_element()
    }

    // ---- the tree

    fn rows(&self, place: &Place) -> Vec<Row> {
        let mut rows = vec![];
        let Some(tree) = self.browser.trees.get(place) else { return rows };
        for (label, path) in self.roots(place) {
            rows.push(Row { path: path.clone(), folder: String::new(), label, depth: 0, kind: Kind::Root });
            self.rows_below(place, tree, &path, 1, &mut rows);
        }
        rows
    }

    fn rows_below(&self, place: &Place, tree: &Tree, folder: &str, depth: usize, rows: &mut Vec<Row>) {
        if !tree.open.contains(folder) || depth > 40 {
            return;
        }
        let said = |text: String| Row { path: String::new(), folder: folder.to_owned(), label: String::new(), depth, kind: Kind::Note(text) };
        let naming = self.browser.naming.as_ref().filter(|n| n.place == *place && n.what != What::Rename && n.path == folder);
        if naming.is_some() {
            rows.push(Row { path: String::new(), folder: folder.to_owned(), label: String::new(), depth, kind: Kind::Naming });
        }
        match tree.folders.get(folder) {
            None | Some(Folder::Loading) => rows.push(said("Reading".into())),
            Some(Folder::Failed(e)) => rows.push(said(e.clone())),
            Some(Folder::Ready(l)) => {
                for e in &l.entries {
                    let path = place.join(folder, &e.name);
                    rows.push(Row { path: path.clone(), folder: folder.to_owned(), label: files::shown(&e.name), depth, kind: Kind::Entry(e.clone(), l.fixed) });
                    if e.dir && !e.link {
                        self.rows_below(place, tree, &path, depth + 1, rows);
                    }
                }
                if l.more {
                    rows.push(said("Not everything in this folder is shown".into()));
                } else if l.entries.is_empty() && naming.is_none() {
                    rows.push(said("Empty".into()));
                }
            }
        }
    }

    fn click_row(&mut self, place: &Place, row: &Row, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let tree = self.tree(place);
        if event.modifiers().control && !matches!(row.kind, Kind::Root) {
            match tree.picked.iter().position(|p| *p == row.path) {
                Some(i) => drop(tree.picked.remove(i)),
                None => tree.picked.push(row.path.clone()),
            }
            return cx.notify();
        }
        tree.picked = vec![row.path.clone()];
        if row.is_folder() {
            self.fold(place, &row.path, cx);
        } else if event.click_count() == 2 {
            self.edit_file(place, row.path.clone(), window, cx);
        }
        cx.notify();
    }

    fn row_key(&mut self, place: &Place, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The keys belong to the name being typed.
        if self.browser.naming.is_some() {
            if event.keystroke.key == "escape" {
                self.browser.naming = None;
                cx.notify();
            }
            return;
        }
        let rows: Vec<_> = self.rows(place).into_iter().filter(|r| !r.path.is_empty()).collect();
        let last = self.tree(place).picked.last().cloned();
        let at = last.and_then(|p| rows.iter().position(|r| r.path == p));
        let row = at.map(|i| rows[i].clone());
        let changeable = row.as_ref().is_some_and(|r| !r.fixed() && !matches!(r.kind, Kind::Root));
        let open = row.as_ref().is_some_and(|r| self.tree(place).open.contains(&r.path));
        let (key, ctrl) = (event.keystroke.key.as_str(), event.keystroke.modifiers.control);
        let to = match (key, at) {
            ("up", Some(i)) => Some(i.saturating_sub(1)),
            ("down", Some(i)) => Some((i + 1).min(rows.len() - 1)),
            ("up" | "down", None) if !rows.is_empty() => Some(0),
            _ => None,
        };
        if let Some(i) = to {
            self.tree(place).picked = vec![rows[i].path.clone()];
            return cx.notify();
        }
        let Some(row) = row else { return };
        match key {
            "c" if ctrl => self.take_files(place, false, cx),
            "x" if ctrl && changeable => self.take_files(place, true, cx),
            "v" if ctrl => self.paste_files(place, if row.is_folder() { &row.path } else { &row.folder }, cx),
            "delete" if changeable => self.ask_delete_files(place, window, cx),
            "f2" if changeable => self.name_file(place, row.path, What::Rename, window, cx),
            "f5" => self.read_open(place, cx),
            "right" if row.is_folder() && !open => self.fold(place, &row.path, cx),
            "left" if row.is_folder() && open => self.fold(place, &row.path, cx),
            "enter" if row.is_folder() => self.fold(place, &row.path, cx),
            "enter" => self.edit_file(place, row.path, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn row_menu(&self, place: &Place, row: &Row, cx: &mut Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static + use<> {
        let (app, place, row) = (cx.entity(), place.clone(), row.clone());
        move |menu, _, cx| {
            type Do = fn(&mut Microman, &Place, &Row, &mut Window, &mut Context<Microman>);
            let item = |label: &'static str, image: &str, f: Do| {
                let (app, place, row) = (app.clone(), place.clone(), row.clone());
                PopupMenuItem::new(label).icon(icon(image)).on_click(move |_, window, cx| app.update(cx, |this, cx| f(this, &place, &row, window, cx)))
            };
            let this = app.read(cx);
            let root = matches!(row.kind, Kind::Root);
            let tree = this.browser.trees.get(&place);
            let several = tree.is_some_and(|t| t.picked.len() > 1);
            let into = if row.is_folder() { &row.path } else { &row.folder };
            let into_fixed = matches!(tree.and_then(|t| t.folders.get(into)), Some(Folder::Ready(l)) if l.fixed) || row.is_folder() && row.fixed();
            let (fixed, link) = (row.fixed() || root, matches!(&row.kind, Kind::Entry(e, _) if e.link));
            let menu = if row.is_folder() {
                menu.item(item("New file", "file-plus", |this, place, row, window, cx| this.name_file(place, row.path.clone(), What::File, window, cx)).disabled(into_fixed))
                    .item(item("New folder", "folder-plus", |this, place, row, window, cx| this.name_file(place, row.path.clone(), What::Folder, window, cx)).disabled(into_fixed))
            } else {
                menu.item(item("Edit", "pencil", |this, place, row, window, cx| this.edit_file(place, row.path.clone(), window, cx)).disabled(several || link && place == Place::Pc))
            };
            let menu = menu
                .item(PopupMenuItem::separator())
                .item(item("Cut", "scissors", |this, place, _, _, cx| this.take_files(place, true, cx)).disabled(fixed))
                .item(item("Copy", "copy", |this, place, _, _, cx| this.take_files(place, false, cx)).disabled(root))
                .item(
                    item("Paste", "clipboard-paste", |this, place, row, _, cx| this.paste_files(place, if row.is_folder() { &row.path } else { &row.folder }, cx))
                        .disabled(into_fixed || this.browser.clip.is_none()),
                )
                .item(PopupMenuItem::separator())
                .item(item("Rename", "text-cursor-input", |this, place, row, window, cx| this.name_file(place, row.path.clone(), What::Rename, window, cx)).disabled(fixed || several))
                .item(item("Delete", "trash", |this, place, _, window, cx| this.ask_delete_files(place, window, cx)).disabled(fixed))
                .item(PopupMenuItem::separator())
                .item(item("Refresh", "refresh-cw", |this, place, _, _, cx| this.read_open(place, cx)));
            if place == Place::Pc { menu.item(item("Show in Explorer", "external-link", |_, _, row, _, cx| cx.reveal_path(row.path.as_ref()))) } else { menu }
        }
    }

    fn row_view(&self, n: usize, place: &Place, row: &Row, wide: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let tree = self.browser.trees.get(place);
        let line = h_flex().h(px(ROW)).w_full().pl(px(8. + 16. * row.depth as f32)).pr_2().gap_1p5().text_sm();
        let field = |n: &Naming| Input::new(&n.field).small().aria_label("Name");
        let naming = self.browser.naming.as_ref().filter(|n| n.place == *place);
        let entry = match &row.kind {
            Kind::Note(text) => return line.text_color(t.muted_foreground).child(div().truncate().child(text.clone())).into_any_element(),
            Kind::Naming => return line.children(naming.map(field)).into_any_element(),
            Kind::Root => None,
            Kind::Entry(e, _) => Some(e),
        };
        if let Some(n) = naming.filter(|n| n.what == What::Rename && n.path == row.path) {
            return line.child(field(n)).into_any_element();
        }
        let folder = row.is_folder();
        let open = tree.is_some_and(|t| t.open.contains(&row.path));
        let picked = tree.is_some_and(|t| t.picked.contains(&row.path));
        let cut = self.browser.clip.as_ref().is_some_and(|c| c.cut && c.place == *place && c.paths.contains(&row.path));
        let image = match entry {
            None => "hard-drive",
            Some(e) if e.link => "link",
            Some(_) if folder && open => "folder-open",
            Some(_) if folder => "folder",
            Some(_) => "file",
        };
        let (click, right) = ((place.clone(), row.clone()), (place.clone(), row.path.clone()));
        line.id(("file", n))
            .role(Role::TreeItem)
            .aria_label(row.label.clone())
            .relative()
            .children(seen(format!("File {}", row.label)))
            .rounded(t.radius)
            .cursor_pointer()
            .when(picked, |d| d.bg(t.list_active))
            .when(!picked, |d| d.hover(|d| d.bg(t.list_hover)))
            .when(cut, |d| d.opacity(0.5))
            .child(match folder {
                true => icon(if open { "chevron-down" } else { "chevron-right" }).size_3().text_color(t.muted_foreground).into_any_element(),
                false => div().size_3().flex_none().into_any_element(),
            })
            .child(icon(image).size_4().text_color(if folder { t.primary } else { t.muted_foreground }))
            .child(div().flex_1().min_w_0().truncate().when(entry.is_none(), |d| d.font_weight(FontWeight::MEDIUM)).child(row.label.clone()))
            .when_some(entry.filter(|_| wide), |d, e| {
                d.child(div().w(px(90.)).flex_none().text_right().text_color(t.muted_foreground).child(if folder { String::new() } else { size(e.size) }))
                    .child(div().w(px(130.)).flex_none().text_right().text_color(t.muted_foreground).child(crate::clock(e.time)))
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if let Some(f) = &this.browser.focus {
                    f.focus(window, cx);
                }
                this.click_row(&click.0, &click.1, event, window, cx);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| {
                let tree = this.tree(&right.0);
                if !tree.picked.contains(&right.1) {
                    tree.picked = vec![right.1.clone()];
                    cx.notify();
                }
            }))
            .context_menu(self.row_menu(place, row, cx))
            .into_any_element()
    }

    fn tree_view(&self, place: Place, wide: bool, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        if let Some(why) = self.no_files(&place) {
            return div().p_4().child(note(why, &t));
        }
        let Some(tree) = self.browser.trees.get(&place) else { return div() };
        let count = self.rows(&place).len();
        let (keys, shown) = (place.clone(), place.clone());
        let close = place.clone();
        v_flex()
            .size_full()
            .when_some(self.browser.focus.clone(), |d, f| d.track_focus(&f))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| this.row_key(&keys, event, window, cx)))
            .when(!tree.busy.is_empty(), |d| d.child(div().px_3().py_2().text_sm().text_color(t.muted_foreground).child(tree.busy.clone())))
            .when(!tree.error.is_empty(), |d| {
                d.child(
                    h_flex()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_start()
                        .text_sm()
                        .text_color(t.danger)
                        .child(div().flex_1().min_w_0().child(files::shown(&tree.error)))
                        .child(Button::new("close-error").icon(icon("x")).xsmall().ghost().accessibility_label("Close message").on_click(cx.listener(move |this, _, _, cx| {
                            this.tree(&close).error.clear();
                            cx.notify();
                        }))),
                )
            })
            .child(
                uniform_list(
                    "files",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        let rows = this.rows(&shown);
                        range.filter_map(|n| Some(this.row_view(n, &shown, rows.get(n)?, wide, cx))).collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0()
                .px_1(),
            )
    }

    /// All data folders.
    pub fn browser_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let actions = Button::new("refresh-files").label("Refresh").icon(icon("refresh-cw")).on_click(cx.listener(|this, _, _, cx| this.read_open(&Place::Pc, cx)));
        v_flex()
            .size_full()
            .child(header("Files".into(), actions))
            .child(div().px_6().pb_3().child(note("Your data folders on this PC || Your data folders on this PC. Double-click a text file to edit it, or right-click for more. The files of VMs and system images can only be copied from here, because a change would damage a VM.".into(), &t)))
            .child(div().flex_1().min_h_0().px_5().pb_4().child(self.tree_view(Place::Pc, true, cx)))
            .into_any_element()
    }

    /// Beside a page about a VM: its files, or a strip to unfold them.
    pub fn files_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = cx.theme().clone();
        let name = self.panel_vm()?;
        let turn = |id: &'static str, image: &str, label: &'static str| {
            Button::new(id).icon(icon(image)).ghost().small().accessibility_label(label).tooltip(label).on_click(cx.listener(|this, _, _, cx| {
                this.browser.shown = !this.browser.shown;
                this.keep_files(cx);
                cx.notify();
            }))
        };
        let side = v_flex().h_full().flex_none().border_l_1().border_t_1().border_color(t.border).bg(t.sidebar);
        if !self.browser.shown {
            return Some(side.w(px(36.)).pt_2().items_center().child(turn("show-files", "folder-tree", "Show the VM's files")));
        }
        let (refresh, title) = (Place::Vm(name.clone()), format!("Files in {name}"));
        Some(
            side.w(px(320.))
                .child(
                    h_flex()
                        .h(px(44.))
                        .flex_none()
                        .pl_3()
                        .pr_1()
                        .gap_1()
                        .child(div().flex_1().min_w_0().truncate().text_sm().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(
                            Button::new("refresh-vm-files").icon(icon("refresh-cw")).ghost().small().accessibility_label("Refresh the VM's files").tooltip("Refresh").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    if this.no_files(&refresh).is_none() {
                                        this.read_open(&refresh, cx);
                                    }
                                }),
                            ),
                        )
                        .child(turn("hide-files", "panel-right-close", "Hide the VM's files")),
                )
                .child(div().flex_1().min_h_0().child(self.tree_view(Place::Vm(name), false, cx))),
        )
    }
}

impl Browser {
    pub fn new(cx: &mut Context<Microman>) -> Self {
        Browser { focus: Some(cx.focus_handle()), ..Browser::default() }
    }
}
