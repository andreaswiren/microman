//! The file browser for the data folders, and the panel with those of a VM or
//! another computer.
//! What may be done is decided in files.rs and, in a VM, by its own user.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use anyhow::Result;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Value, json};

use crate::sure::sure;
use crate::files::{self, Entry, Listing, Rules, Shape};
use crate::machines::size;
use crate::transfer::{self, Progress};
use crate::{Microman, Page, header, icon, note, seen, store};

/// Whose files.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Pc,
    Vm(String),
    /// Of the computer that the connection with this id leads to.
    Far(String),
}

/// What is between the names in a path like this one: a full path, or one that
/// starts at "." on an SSH server.
pub fn mark(path: &str) -> char {
    if path.starts_with(['/', '.']) { '/' } else { '\\' }
}

/// Asks a place for something, and waits for the answer.
type Ask = Arc<dyn Fn(Value) -> Result<Value> + Send + Sync>;

/// Files on their way.
struct Moving {
    id: u64,
    /// The VM or server, whichever way they go.
    place: Place,
    title: String,
    progress: Arc<Progress>,
}

impl Place {
    fn join(&self, folder: &str, name: &str) -> String {
        let mark = mark(folder);
        format!("{}{mark}{name}", folder.trim_end_matches(mark))
    }

    fn parent(&self, path: &str) -> String {
        let mark = mark(path);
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
    /// Among several, the one that was chosen for the panel.
    choice: Option<Place>,
    moving: Vec<Moving>,
    last: u64,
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
        match place {
            Place::Vm(_) => return vec![("Home".into(), "/home/lxqt".into()), ("Whole system".into(), "/".into())],
            Place::Far(id) => return self.far(id).map(|a| a.roots()).unwrap_or_default(),
            Place::Pc => {}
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
        let name = match place {
            Place::Pc => return None,
            Place::Far(id) => return self.why_not_far(id),
            Place::Vm(name) => name,
        };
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
        let ask = self.asker(place);
        cx.background_executor().spawn(async move { ask(q) })
    }

    fn asker(&self, place: &Place) -> Ask {
        match place {
            Place::Pc => {
                let rules = self.rules();
                Arc::new(move |q| files::answer(&q, &rules))
            }
            Place::Vm(name) => {
                let folder = self.machine(name).map(|m| self.place(&m.vm)).unwrap_or_default();
                Arc::new(move |q| files::ask_vm(&store::run_folder(&folder).join("vm.sock"), &q))
            }
            Place::Far(id) => match self.far(id).cloned() {
                Some(a) => Arc::new(move |q| a.ask(q)),
                None => Arc::new(|_| anyhow::bail!("it is not connected")),
            },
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
        self.keep_links();
        for m in &self.browser.moving {
            if self.no_files(&m.place).is_some() {
                m.progress.stop.store(true, Relaxed);
            }
        }
        let gone: Vec<_> = self.browser.trees.keys().filter(|p| self.no_files(p).is_some()).cloned().collect();
        for place in gone {
            self.browser.trees.remove(&place);
            self.browser.naming.take_if(|n| n.place == place);
        }
        let mut places = self.window_places();
        if self.page == Page::Files {
            places.push(Place::Pc);
        }
        if self.browser.shown {
            places.extend(self.panel_place());
        }
        for place in places {
            if self.browser.trees.contains_key(&place) || self.no_files(&place).is_some() {
                continue;
            }
            if let Some((_, first)) = self.roots(&place).into_iter().next() {
                self.tree(&place).open.insert(first);
                self.read_open(&place, cx);
            }
        }
    }

    /// Whose files belong beside what is on the window: the page, and the terminal.
    fn panel_places(&self) -> Vec<Place> {
        if self.page == Page::Workspace {
            // The one that is used comes first.
            let active = self.tiles.active.as_ref();
            let mut names = self.tiled();
            names.sort_by_key(|n| Some(n) != active);
            let mut all: Vec<_> = names.iter().filter_map(|n| self.tile_place(n)).collect();
            all.extend(self.terminal_place().filter(|p| !all.contains(p)));
            return all;
        }
        let page = match self.page {
            Page::Vm(i) => self.machines.get(i).filter(|m| !m.vm.master).map(|m| Place::Vm(m.vm.name.clone())),
            Page::Ssh(n) if self.ssh_form.is_none() => self.settings.connections.get(n).map(|c| Place::Far(c.id.clone())),
            Page::Edit => self.browser.edit.as_ref().map(|e| e.place.clone()).filter(|p| *p != Place::Pc),
            _ => None,
        };
        let mut all: Vec<_> = page.into_iter().collect();
        all.extend(self.terminal_place().filter(|p| !all.contains(p)));
        all
    }

    fn panel_place(&self) -> Option<Place> {
        let all = self.panel_places();
        self.browser.choice.clone().filter(|c| all.contains(c)).or(all.into_iter().next())
    }

    // ---- between this PC and elsewhere

    /// Runs in the background and shows how far it is. `into`: where the new things are.
    fn carry(&mut self, place: Place, into: Place, title: String, work: impl FnOnce(&Progress) -> Result<Vec<String>> + Send + 'static, cx: &mut Context<Self>) {
        self.browser.last += 1;
        let (id, progress) = (self.browser.last, Arc::new(Progress::default()));
        self.browser.moving.push(Moving { id, place: place.clone(), title: title.clone(), progress: progress.clone() });
        let mine = progress.clone();
        let done = cx.background_executor().spawn(async move { work(&mine) });
        cx.spawn(async move |this, cx| {
            // Shows the numbers until it is done.
            loop {
                cx.background_executor().timer(Duration::from_millis(400)).await;
                match this.update(cx, |this, cx| {
                    cx.notify();
                    this.browser.moving.iter().any(|m| m.id == id)
                }) {
                    Ok(true) => {}
                    _ => break,
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                this.browser.moving.retain(|m| m.id != id);
                let stopped = progress.stop.load(Relaxed);
                match result {
                    _ if this.no_files(&into).is_some() => {}
                    Ok(made) => {
                        this.tree(&into).picked = made;
                        this.say(transfer::remark(&progress).unwrap_or(format!("{title}: done")), cx);
                    }
                    Err(e) if !stopped => {
                        let text = format!("{title}: {e:#}");
                        // The panel may be folded.
                        this.tree(if this.no_files(&place).is_none() { &place } else { &into }).error = text;
                    }
                    Err(_) => this.say(format!("{title}: stopped. What was finished is kept"), cx),
                }
                if this.browser.trees.contains_key(&into) {
                    this.read_open(&into, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn upload(&mut self, place: &Place, to: String, from: Vec<PathBuf>, cx: &mut Context<Self>) {
        if from.is_empty() || self.no_files(place).is_some() {
            return;
        }
        self.tree(place).open.insert(to.clone());
        let ask = self.asker(place);
        let title = format!("Upload to {}", self.far_name(place));
        self.carry(place.clone(), place.clone(), title, move |p| transfer::upload(&*ask, &from, &to, p), cx);
    }

    /// `to`: a folder on this PC.
    fn download(&mut self, place: &Place, paths: &[String], to: PathBuf, into: Place, cx: &mut Context<Self>) {
        let Some(tree) = self.browser.trees.get(place) else { return };
        let all: Vec<_> = tree.folders.iter().filter_map(|(f, l)| if let Folder::Ready(l) = l { Some((f, l)) } else { None }).flat_map(|(f, l)| l.entries.iter().map(|e| (place.join(f, &e.name), e))).filter(|(p, _)| paths.contains(p)).map(|(p, e)| (p, e.clone())).collect();
        if all.is_empty() {
            return;
        }
        let ask = self.asker(place);
        let title = format!("Download from {}", self.far_name(place));
        let work = move |p: &Progress| Ok(transfer::download(&*ask, &all, &to, p)?.iter().map(|p| p.to_string_lossy().trim_start_matches(r"\\?\").to_owned()).collect());
        self.carry(place.clone(), into, title, work, cx);
    }

    /// The picked folder, or the one that the picked thing is in.
    fn aim(&self, place: &Place) -> Option<String> {
        let picked = self.browser.trees.get(place).and_then(|t| t.picked.last().cloned());
        let row = picked.and_then(|p| self.rows(place).into_iter().find(|r| r.path == p));
        row.map(|r| if r.is_folder() { r.path } else { r.folder }).or_else(|| self.roots(place).into_iter().next().map(|r| r.1))
    }

    fn choose_upload(&mut self, place: &Place, to: Option<String>, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(to) = to.or_else(|| self.aim(place)) else { return };
        let place = place.clone();
        let chosen = choose(PathPromptOptions { files: !folders, directories: folders, multiple: true, prompt: Some("Upload".into()) }, cx);
        cx.spawn_in(window, async move |this, cx| {
            let from = chosen.await;
            let _ = this.update(cx, |this, cx| this.upload(&place, to, from, cx));
        })
        .detach();
    }

    fn choose_download(&mut self, place: &Place, window: &mut Window, cx: &mut Context<Self>) {
        let (place, paths) = (place.clone(), self.tree(place).picked.clone());
        let chosen = choose(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Download here".into()) }, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(to) = chosen.await.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| this.download(&place, &paths, to, place.clone(), cx));
        })
        .detach();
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
            let (from, paths, cut) = (clip.place.clone(), clip.paths.clone(), clip.cut);
            let no = |this: &mut Self, text: String, cx: &mut Context<Self>| {
                this.tree(place).error = text;
                cx.notify();
            };
            if cut {
                return no(self, "Files are only moved within one computer. Copy them instead, and delete the old ones afterwards.".into(), cx);
            }
            if let Some(why) = self.no_files(&from) {
                return no(self, format!("They cannot be read where they were copied. {why}"), cx);
            }
            let rules = self.rules();
            return match (&from, place) {
                (Place::Pc, _) => match paths.iter().map(|p| rules.see(p)).collect::<Result<Vec<_>>>() {
                    Ok(paths) => self.upload(place, to.to_owned(), paths, cx),
                    Err(e) => no(self, format!("{e:#}"), cx),
                },
                (_, Place::Pc) => match (&rules).into(to) {
                    Ok(folder) => self.download(&from, &paths, folder, Place::Pc, cx),
                    Err(e) => no(self, format!("{e:#}"), cx),
                },
                _ => no(self, "Files go through this PC: download them first, then upload them here.".into(), cx),
            };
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
            _ => "It goes to the VM's trash.",
        };
        let place = place.clone();
        sure(cx.entity(), format!("Delete {what}?"), text, "Delete", window, cx, move |this, _, cx| {
            this.change_files(&place, "Deleting", json!({ "op": "delete", "paths": paths, "forever": !trash }), cx);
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
        match &e.place {
            Place::Vm(name) if self.locked(name) => return self.locked_page(name, cx),
            Place::Far(_) if self.far_locked() => return self.locked_page(crate::credentials::STORE, cx),
            _ => {}
        }
        let name = files::shown(e.path.rsplit(['/', '\\']).next().unwrap_or_default());
        let unsaved = self.unsaved(cx);
        let whose = match &e.place {
            Place::Pc => String::new(),
            place => format!("{}: ", self.far_name(place)),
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
            let menu = if place == Place::Pc {
                menu
            } else {
                let menu = menu.item(PopupMenuItem::separator());
                let menu = if row.is_folder() {
                    menu.item(item("Upload files here", "upload", |this, place, row, window, cx| this.choose_upload(place, Some(row.path.clone()), false, window, cx)))
                        .item(item("Upload a folder here", "folder-up", |this, place, row, window, cx| this.choose_upload(place, Some(row.path.clone()), true, window, cx)))
                } else {
                    menu
                };
                menu.item(item("Download", "download", |this, place, _, window, cx| this.choose_download(place, window, cx)).disabled(root || link))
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
        let drop = (place.clone(), if folder { row.path.clone() } else { row.folder.clone() });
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
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                this.upload(&drop.0, drop.1.clone(), paths.paths().to_vec(), cx);
            }))
            .context_menu(self.row_menu(place, row, cx))
            .into_any_element()
    }

    fn tree_view(&self, place: Place, wide: bool, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        if let Some(why) = self.no_files(&place) {
            if let Place::Far(id) = &place {
                return self.link_view(id, cx);
            }
            return div().p_4().child(note(why, &t));
        }
        let Some(tree) = self.browser.trees.get(&place) else { return div() };
        let count = self.rows(&place).len();
        let (keys, shown) = (place.clone(), place.clone());
        let (close, onto) = (place.clone(), place.clone());
        let moving: Vec<_> = self.browser.moving.iter().filter(|m| m.place == place).map(|m| self.moving_view(m, cx)).collect();
        v_flex()
            .size_full()
            .when_some(self.browser.focus.clone(), |d, f| d.track_focus(&f))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| this.row_key(&keys, event, window, cx)))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                if let Some(to) = this.aim(&onto) {
                    this.upload(&onto, to, paths.paths().to_vec(), cx);
                }
            }))
            .children(moving)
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

    fn moving_view(&self, m: &Moving, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let (files, bytes, id) = (m.progress.files.load(Relaxed), m.progress.bytes.load(Relaxed), m.id);
        h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .text_sm()
            .child(spinner::Spinner::new().small())
            .child(div().flex_1().min_w_0().truncate().child(m.title.clone()))
            .child(div().flex_none().text_color(t.muted_foreground).child(format!("{files}, {}", size(bytes))))
            .child(Button::new(("stop-moving", id as usize)).icon(icon("x")).xsmall().ghost().accessibility_label("Stop the transfer").tooltip("Stop").on_click(cx.listener(move |this, _, _, cx| {
                for m in this.browser.moving.iter().filter(|m| m.id == id) {
                    m.progress.stop.store(true, Relaxed);
                }
                cx.notify();
            })))
    }

    /// Beside a page or a terminal, when unfolded: the files that belong to it.
    pub fn files_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let place = self.panel_place().filter(|_| self.browser.shown)?;
        Some(self.files_side(place, self.panel_places(), cx))
    }

    /// Whether the panel shows these files now.
    pub fn shows_files(&self, place: &Place) -> bool {
        self.browser.shown && self.panel_place().as_ref() == Some(place)
    }

    /// Shows these files beside the page, or folds them in again.
    pub fn toggle_files(&mut self, place: &Place, cx: &mut Context<Self>) {
        self.browser.shown = !self.shows_files(place);
        self.browser.choice = Some(place.clone());
        self.keep_files(cx);
        cx.notify();
    }

    /// For the top of a page.
    pub fn files_button(&self, place: Place, cx: &mut Context<Self>) -> Button {
        let on = self.shows_files(&place);
        Button::new("page-files")
            .icon(icon("folder-tree"))
            .ghost()
            .selected(on)
            .accessibility_label(if on { "Fold the files" } else { "Show the files" })
            .tooltip("Files")
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_files(&place, cx)))
    }

    /// Of the VM or the remote desktop with this name on the workspace.
    pub fn tile_place(&self, name: &str) -> Option<Place> {
        match name.strip_prefix(crate::rdpview::TILE) {
            Some(id) => self.connection(id).map(|c| Place::Far(c.id.clone())),
            None => self.machine(name).map(|m| Place::Vm(m.vm.name.clone())),
        }
    }

    /// `others`: to choose from. Empty in a window of its own.
    pub fn files_side(&self, place: Place, others: Vec<Place>, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let title = format!("Files in {}", self.far_name(&place));
        let there = self.no_files(&place).is_none();
        let picked = self.browser.trees.get(&place).is_some_and(|tree| {
            let roots = self.roots(&place);
            !tree.picked.is_empty() && !tree.picked.iter().any(|p| roots.iter().any(|(_, r)| r == p))
        });
        let tool = |id: &'static str, image: &str, label: &'static str| Button::new(id).icon(icon(image)).ghost().small().accessibility_label(label).tooltip(label);
        let (refresh, down, app, up) = (place.clone(), place.clone(), cx.entity(), place.clone());
        let head = h_flex().h(px(44.)).flex_none().pl_3().pr_1().gap_1();
        let head = match others.len() {
            0 | 1 => head.child(div().flex_1().min_w_0().truncate().text_sm().font_weight(FontWeight::SEMIBOLD).child(title)),
            _ => {
                let (app, now) = (cx.entity(), place.clone());
                let all: Vec<_> = others.into_iter().map(|p| (self.far_name(&p), p)).collect();
                head.child(div().flex_1().min_w_0().child(Button::new("choose-files").label(title).icon(icon("chevron-down")).ghost().small().accessibility_label("Choose whose files").dropdown_menu(move |menu, _, _| {
                    all.iter().fold(menu, |menu, (name, place)| {
                        let (app, place) = (app.clone(), place.clone());
                        menu.item(PopupMenuItem::new(name.clone()).checked(place == now).on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| {
                                this.browser.choice = Some(place.clone());
                                this.keep_files(cx);
                                cx.notify();
                            })
                        }))
                    })
                })))
            }
        };
        let head = head.when(there, |d| {
            d.child(tool("upload-files", "upload", "Upload to the picked folder").dropdown_menu(move |menu, _, _| {
                [("Files", "file", false), ("Folder", "folder", true)].into_iter().fold(menu, |menu, (label, image, folders)| {
                    let (app, place) = (app.clone(), up.clone());
                    menu.item(PopupMenuItem::new(label).icon(icon(image)).on_click(move |_, window, cx| app.update(cx, |this, cx| this.choose_upload(&place, None, folders, window, cx))))
                })
            }))
            .child(tool("download-files", "download", "Download what is picked").disabled(!picked).on_click(cx.listener(move |this, _, window, cx| this.choose_download(&down, window, cx))))
            .child(tool("refresh-vm-files", "refresh-cw", "Refresh the files").on_click(cx.listener(move |this, _, _, cx| {
                if this.no_files(&refresh).is_none() {
                    this.read_open(&refresh, cx);
                }
            })))
        });
        let own = self.panel_place().as_ref() == Some(&place) && self.browser.shown;
        v_flex()
            .h_full()
            .flex_none()
            .border_l_1()
            .border_t_1()
            .border_color(t.border)
            .bg(t.sidebar)
            .w(px(320.))
            .child(head.when(own, |d| {
                let place = self.panel_place();
                d.child(tool("hide-files", "x", "Hide the files").on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(place) = &place {
                        this.toggle_files(place, cx);
                    }
                })))
            }))
            .child(div().flex_1().min_h_0().child(self.tree_view(place, false, cx)))
    }
}

/// Lets the user choose files or folders on this PC. Empty: nothing was chosen.
fn choose(options: PathPromptOptions, cx: &mut Context<Microman>) -> impl Future<Output = Vec<PathBuf>> + 'static + use<> {
    // A test cannot click in Windows' own dialog.
    #[cfg(feature = "driver")]
    let given = std::env::var("MICROMAN_TEST_CHOOSE").ok().and_then(|f| std::fs::read_to_string(f).ok());
    #[cfg(not(feature = "driver"))]
    let given: Option<String> = None;
    let asked = given.is_none().then(|| cx.prompt_for_paths(options));
    async move {
        match (given, asked) {
            (Some(paths), _) => paths.lines().map(PathBuf::from).collect(),
            (None, Some(asked)) => asked.await.ok().and_then(Result::ok).flatten().unwrap_or_default(),
            _ => vec![],
        }
    }
}

impl Browser {
    pub fn new(cx: &mut Context<Microman>) -> Self {
        Browser { focus: Some(cx.focus_handle()), ..Browser::default() }
    }
}
