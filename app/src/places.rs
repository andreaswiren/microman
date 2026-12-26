//! The left side's folders, which hold VMs, connections and other folders, and
//! the search above them.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::sure::sure;
use crate::{GROUPS, Microman, Page, credentials, icon, passkey, seen, ssh};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    pub id: String,
    pub name: String,
    /// The folder it is in. Empty: none.
    pub parent: String,
    pub closed: bool,
}

/// Something that can be moved: "vm:NAME", "remote:ID" or "folder:ID".
#[derive(Clone)]
pub struct Moved {
    pub key: String,
    name: SharedString,
}

impl Render for Moved {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div().px_3().py_1().rounded(t.radius).bg(t.primary).text_sm().text_color(t.primary_foreground).child(self.name.clone())
    }
}

pub fn vm_key(name: &str) -> String {
    format!("vm:{name}")
}

pub fn remote_key(id: &str) -> String {
    format!("remote:{id}")
}

/// Whether `folder` is `above` or somewhere in it. Ends also if a settings file has them in a ring.
fn within(folders: &[Folder], folder: &str, above: &str) -> bool {
    let mut at = folder.to_owned();
    for _ in 0..=folders.len() {
        if at == above {
            return true;
        }
        let Some(f) = folders.iter().find(|f| f.id == at) else { return false };
        at = f.parent.clone();
    }
    true
}

/// The names of the folders down to this one.
fn path(folders: &[Folder], folder: &str) -> String {
    let (mut names, mut at) = (vec![], folder.to_owned());
    while let Some(f) = folders.iter().find(|f| f.id == at).filter(|_| names.len() < folders.len()) {
        names.insert(0, f.name.clone());
        at = f.parent.clone();
    }
    names.join(" / ")
}

/// What was read from the settings file, made sound: no folder is in one that is gone, or in itself.
pub fn mend(folders: &mut [Folder]) {
    for i in 0..folders.len() {
        let (id, parent) = (folders[i].id.clone(), folders[i].parent.clone());
        let lost = !parent.is_empty() && !folders.iter().any(|f| f.id == parent);
        if lost || !parent.is_empty() && within(folders, &parent, &id) {
            folders[i].parent.clear();
        }
    }
}

/// The dialog for a folder's name.
struct NameBox {
    app: Entity<Microman>,
    /// Empty for a new one, which goes into `parent`.
    id: String,
    parent: String,
    field: Entity<InputState>,
    _typed: Subscription,
}

impl NameBox {
    fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.field.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let (id, parent) = (self.id.clone(), self.parent.clone());
        self.app.update(cx, |app, cx| {
            let all = &mut app.settings.folders;
            match all.iter_mut().find(|f| f.id == id) {
                Some(f) => f.name = name,
                None => all.push(Folder { id: u64::from_le_bytes(passkey::random()).to_string(), name, parent, closed: false }),
            }
            app.save_settings(cx);
            cx.notify();
        });
        window.close_dialog(cx);
    }
}

impl Render for NameBox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.field.read(cx).value().trim().is_empty();
        v_flex().gap_4().child(Input::new(&self.field).aria_label("Name of the folder")).child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(Button::new("name-no").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                .child(Button::new("name-yes").label("Save").accessibility_label("Save folder").primary().disabled(empty).on_click(cx.listener(|this, _, window, cx| this.done(window, cx)))),
        )
    }
}

/// Where a found thing leads.
#[derive(Clone)]
enum Goal {
    Page(Page),
    /// A card on the page General.
    Card(usize),
    Credential(String),
}

struct Found {
    kind: &'static str,
    name: String,
    about: String,
    image: &'static str,
    goal: Goal,
}

/// The settings on the page General: their names, other words for them, and their card there.
const SETTINGS: [(&str, &str, usize); 22] = [
    ("Light or dark", "theme mode appearance", 0),
    ("Colours", "theme accent custom colors", 0),
    ("Terminal colours", "theme dracula black colors", 1),
    ("Size of the letters", "font terminal", 1),
    ("Start with Windows", "autostart autolaunch login sign in startup", 2),
    ("Keep running in the tray", "minimise close background", 2),
    ("First-run setup", "wizard", 2),
    ("Lock when the PC is unused", "passkey pin timeout idle", 3),
    ("Folders", "place drive path vms iso templates backups move", 4),
    ("Network of new VMs", "default limited", 5),
    ("First keyboard layout", "swedish english us language", 5),
    ("Ready-made systems", "debian alpine image package server mirror", 6),
    ("Back up all VMs", "backup schedule daily weekly", 7),
    ("Backups kept per VM", "history number", 7),
    ("Updates", "new version automatic", 8),
    ("Release page", "github repository", 8),
    ("New version", "check now update", 8),
    ("Look for new ISO releases", "download check", 8),
    ("Update VMs automatically", "debian apt upgrade", 8),
    ("Keep the activity log", "days history privacy", 8),
    ("Version info", "about copy", 9),
    ("Restore defaults", "reset", 0),
];

impl Microman {
    pub fn search_box(window: &mut Window, cx: &mut Context<Self>) -> (Entity<InputState>, Subscription) {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let follow = cx.subscribe_in(&field, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. })
                && let Some(first) = this.found(cx).into_iter().next()
            {
                this.open_found(first.goal, window, cx);
            }
            cx.notify();
        });
        (field, follow)
    }

    // ---- folders

    /// The folder that something is in. One that is gone does not count.
    pub fn side_folder(&self, key: &str) -> &str {
        let at = match key.strip_prefix("folder:") {
            Some(id) => self.settings.folders.iter().find(|f| f.id == id).map(|f| f.parent.as_str()),
            None => self.settings.placed.get(key).map(String::as_str),
        };
        at.filter(|a| self.settings.folders.iter().any(|f| f.id == *a)).unwrap_or_default()
    }

    pub fn move_object(&mut self, key: &str, to: &str, cx: &mut Context<Self>) {
        if let Some(id) = key.strip_prefix("folder:") {
            // Not into itself.
            if !to.is_empty() && within(&self.settings.folders, to, id) {
                return;
            }
            if let Some(f) = self.settings.folders.iter_mut().find(|f| f.id == id) {
                f.parent = to.to_owned();
            }
        } else if to.is_empty() {
            self.settings.placed.remove(key);
        } else {
            self.settings.placed.insert(key.to_owned(), to.to_owned());
        }
        if let Some(f) = self.settings.folders.iter_mut().find(|f| f.id == to) {
            f.closed = false;
        }
        self.save_settings(cx);
        cx.notify();
    }

    fn name_side_folder(app: Entity<Self>, id: String, parent: String, window: &mut Window, cx: &mut App) {
        window.defer(cx, move |window, cx| {
            let now = app.read(cx).settings.folders.iter().find(|f| f.id == id).map(|f| f.name.clone()).unwrap_or_default();
            let title = if id.is_empty() { "New folder" } else { "Rename folder" };
            let form = cx.new(|cx| {
                let field = cx.new(|cx| InputState::new(window, cx).default_value(now).validate(|s, _| s.chars().count() <= 60 && !s.contains(['\n', '\r'])));
                let _typed = cx.subscribe_in(&field, window, |this: &mut NameBox, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.done(window, cx);
                    }
                    cx.notify();
                });
                NameBox { app, id, parent, field, _typed }
            });
            let shown = form.clone();
            window.open_dialog(cx, move |dialog, _, _| dialog.title(title).w(px(380.)).on_ok(|_, _, _| false).child(shown.clone()));
            form.read(cx).field.clone().update(cx, |f, cx| f.focus(window, cx));
        });
    }

    /// What is in it is kept, and moves to where the folder was.
    fn remove_side_folder(&mut self, id: &str, cx: &mut Context<Self>) {
        let up = self.side_folder(&format!("folder:{id}")).to_owned();
        self.settings.folders.retain(|f| f.id != id);
        for f in self.settings.folders.iter_mut().filter(|f| f.parent == id) {
            f.parent = up.clone();
        }
        match up.is_empty() {
            true => self.settings.placed.retain(|_, f| f != id),
            false => self.settings.placed.values_mut().filter(|f| *f == id).for_each(|f| *f = up.clone()),
        }
        self.save_settings(cx);
        cx.notify();
    }

    /// "Move to folder", for those who do not drag.
    pub fn move_menu(&self, key: String, cx: &Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let (app, now) = (cx.entity(), self.side_folder(&key).to_owned());
        let own = key.strip_prefix("folder:").map(str::to_owned);
        let folders = self.settings.folders.iter().filter(|f| own.as_ref().is_none_or(|own| !within(&self.settings.folders, &f.id, own)));
        let mut folders: Vec<_> = folders.map(|f| (f.id.clone(), path(&self.settings.folders, &f.id))).collect();
        folders.sort_by_key(|(_, name)| name.to_lowercase());
        folders.insert(0, (String::new(), "No folder".into()));
        move |menu, window, cx| {
            let (app, key, now, folders) = (app.clone(), key.clone(), now.clone(), folders.clone());
            menu.submenu_with_icon(Some(icon("folder-input")), "Move to folder", window, cx, move |menu, _, _| {
                folders.iter().fold(menu, |menu, (id, name)| {
                    let (app, key, to) = (app.clone(), key.clone(), id.clone());
                    menu.item(PopupMenuItem::new(name.clone()).checked(*id == now).on_click(move |_, _, cx| app.update(cx, |this, cx| this.move_object(&key, &to, cx))))
                })
            })
        }
    }

    /// Makes a row something to drag, and a place to drop on. `into` is the folder that a drop goes to.
    pub fn movable(&self, row: Stateful<Div>, key: String, name: SharedString, into: String, cx: &Context<Self>) -> Stateful<Div> {
        let accent = cx.theme().primary;
        row.on_drag(Moved { key, name }, |moved, _, _, cx| cx.new(|_| moved.clone()))
            .drag_over::<Moved>(move |d, _, _, _| d.bg(accent.opacity(0.25)))
            .on_drop(cx.listener(move |this, moved: &Moved, _, cx| this.move_object(&moved.key, &into, cx)))
    }

    /// The folders in `parent`, each with what is in it. `rows` draws the objects of one folder.
    pub fn side_folders(&self, parent: &str, depth: usize, rows: &dyn Fn(&str) -> Vec<AnyElement>, cx: &Context<Self>) -> Vec<AnyElement> {
        let t = cx.theme().clone();
        let narrow = self.settings.narrow;
        let mut here: Vec<_> = self.settings.folders.iter().filter(|f| self.side_folder(&format!("folder:{}", f.id)) == parent).collect();
        here.sort_by_key(|f| f.name.to_lowercase());
        // Deeper than this is only possible in a damaged file.
        if depth > 20 {
            return vec![];
        }
        let folder = |f: &Folder| {
            let (id, name, app) = (f.id.clone(), SharedString::from(f.name.clone()), cx.entity());
            let key = format!("folder:{id}");
            let mover = self.move_menu(key.clone(), cx);
            let menu = {
                let (id, name) = (id.clone(), name.clone());
                move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
                    let (one, two, three) = (app.clone(), app.clone(), app.clone());
                    let (inside, own, gone, name) = (id.clone(), id.clone(), id.clone(), name.clone());
                    let menu = menu
                        .item(PopupMenuItem::new("Rename folder").icon(icon("pencil")).on_click(move |_, window, cx| Self::name_side_folder(one.clone(), own.clone(), String::new(), window, cx)))
                        .item(PopupMenuItem::new("New folder in it").icon(icon("folder-plus")).on_click(move |_, window, cx| Self::name_side_folder(two.clone(), String::new(), inside.clone(), window, cx)));
                    mover(menu, window, cx).item(PopupMenuItem::separator()).item(PopupMenuItem::new("Remove folder").icon(icon("trash")).danger().on_click(move |_, window, cx| {
                        let id = gone.clone();
                        sure(three.clone(), format!("Remove the folder {name}?"), "What is in it is kept, and moves out of the folder.", "Remove folder", window, cx, move |this, _, cx| this.remove_side_folder(&id, cx));
                    }))
                }
            };
            let toggle = id.clone();
            let row = h_flex()
                .id(SharedString::from(key.clone()))
                .role(Role::Button)
                .aria_label(format!("Folder {name}"))
                .relative()
                .children(seen(format!("Folder {name}")))
                .h(px(34.))
                .flex_none()
                .px_2p5()
                .gap_2()
                .text_sm()
                .rounded(t.radius)
                .cursor_pointer()
                .hover(|d| d.bg(t.sidebar_accent))
                .when(narrow, |d| {
                    let tip = name.clone();
                    d.px_0().justify_center().tooltip(move |window, cx| tooltip::Tooltip::new(tip.clone()).build(window, cx))
                })
                .child(icon(if f.closed { "folder" } else { "folder-open" }).size_4().flex_none().text_color(t.muted_foreground))
                .when(!narrow, |d| {
                    d.child(div().flex_1().min_w_0().truncate().child(name.clone())).child(icon(if f.closed { "chevron-right" } else { "chevron-down" }).size_3().flex_none().text_color(t.muted_foreground))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.settings.folders.iter_mut().find(|f| f.id == toggle) {
                        f.closed = !f.closed;
                    }
                    this.save_settings(cx);
                    cx.notify();
                }));
            let row = self.movable(row, key, name.clone(), id.clone(), cx).context_menu(menu);
            let inside = (!f.closed).then(|| {
                let mut all = self.side_folders(&id, depth + 1, rows, cx);
                all.extend(rows(&id));
                all
            });
            let inside = inside.filter(|all| !all.is_empty()).map(|all| v_flex().gap_0p5().when(!narrow, |d| d.ml_4().pl_1().border_l_1().border_color(t.border)).children(all));
            v_flex().flex_none().gap_0p5().child(row).children(inside).into_any_element()
        };
        here.into_iter().map(folder).collect()
    }

    pub fn new_folder_button(&self, cx: &Context<Self>) -> Button {
        let app = cx.entity();
        Button::new("new-folder").icon(icon("folder-plus")).ghost().small().accessibility_label("Add folder").tooltip("New folder. Drag VMs and connections into it").on_click(move |_, window, cx| Self::name_side_folder(app.clone(), String::new(), String::new(), window, cx))
    }

    // ---- search

    fn found(&self, cx: &App) -> Vec<Found> {
        let typed = self.search.read(cx).value().to_lowercase();
        let words: Vec<_> = typed.split_whitespace().collect();
        if words.is_empty() {
            return vec![];
        }
        let mut out = vec![];
        let mut add = |kind, name: &str, about: String, more: &str, image, goal| {
            let all = format!("{name} {about} {more}").to_lowercase();
            if words.iter().all(|w| all.contains(w)) {
                out.push(Found { kind, name: name.to_owned(), about, image, goal });
            }
        };
        let place = |key: &str| path(&self.settings.folders, self.side_folder(key));
        for (i, m) in self.machines.iter().enumerate() {
            let system = self.library.system(&m.vm.system).map_or(m.vm.system.clone(), |s| s.name.clone());
            let kind = if m.vm.master { "Master templates" } else { "VMs" };
            add(kind, &m.vm.name, place(&vm_key(&m.vm.name)), &system, if m.vm.master { "layers" } else { "monitor" }, Goal::Page(Page::Vm(i)));
        }
        for (n, c) in self.settings.connections.iter().enumerate() {
            let (kind, image) = if c.kind == ssh::Kind::Rdp { ("RDP", "monitor") } else { ("SSH", "server") };
            add(kind, &c.name, c.host.clone(), &format!("{} {} {kind}", c.user, place(&remote_key(&c.id))), image, Goal::Page(Page::Ssh(n)));
        }
        for c in self.credentials_open() {
            add("Credentials", &c.name, c.user.clone(), "", "key-round", Goal::Credential(c.id.clone()));
        }
        for (name, words, card) in SETTINGS {
            add("Settings", name, String::new(), &format!("{words} settings"), "settings", Goal::Card(card));
        }
        let single = [("Files", "folder-tree", Page::Files), ("Notes", "notebook-pen", Page::Notes), ("Credentials", "vault", Page::Credentials), ("Help", "circle-question-mark", Page::Help(0))];
        for (name, image, page) in GROUPS.iter().flat_map(|(_, pages)| pages.iter().copied()).chain(single) {
            add("Pages", name, String::new(), "", image, Goal::Page(page));
        }
        out
    }

    fn open_found(&mut self, goal: Goal, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        match goal {
            Goal::Page(page) => self.go(page, cx),
            Goal::Card(card) => {
                self.go(Page::Settings, cx);
                self.settings_scroll.scroll_to_top_of_item(card);
            }
            Goal::Credential(id) => {
                self.go(Page::Credentials, cx);
                if let Some(c) = self.credential(&id).cloned() {
                    self.open_credential(c, None, window, cx);
                }
            }
        }
    }

    /// In place of the lists while something is typed. None: nothing is.
    pub fn found_rows(&self, cx: &Context<Self>) -> Option<Vec<AnyElement>> {
        if self.search.read(cx).value().trim().is_empty() {
            return None;
        }
        let t = cx.theme().clone();
        let mut rows = vec![];
        let mut kind = "";
        let small = |text: String| div().px_2().py_1().text_xs().text_color(t.muted_foreground).child(text);
        for (n, f) in self.found(cx).into_iter().enumerate() {
            if f.kind != kind {
                kind = f.kind;
                rows.push(small(kind.to_owned()).pt_2().font_weight(FontWeight::SEMIBOLD).into_any_element());
            }
            let goal = f.goal.clone();
            rows.push(
                h_flex()
                    .id(("found", n))
                    .role(Role::Button)
                    .aria_label(format!("{} {}", f.kind, f.name))
                    .relative()
                    .children(seen(format!("Found {}", f.name)))
                    .min_h(px(34.))
                    .flex_none()
                    .px_2p5()
                    .gap_3()
                    .text_sm()
                    .rounded(t.radius)
                    .cursor_pointer()
                    // Enter opens the first.
                    .when(n == 0, |d| d.bg(t.sidebar_accent))
                    .hover(|d| d.bg(t.sidebar_accent))
                    .child(icon(f.image).size_4().flex_none().text_color(t.muted_foreground))
                    .child(v_flex().flex_1().min_w_0().child(div().truncate().child(f.name)).when(!f.about.is_empty(), |d| d.child(div().truncate().text_xs().text_color(t.muted_foreground).child(f.about))))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_found(goal.clone(), window, cx)))
                    .into_any_element(),
            );
        }
        if rows.is_empty() {
            rows.push(small("Nothing found".into()).into_any_element());
        }
        if !self.settings.credential_folder.as_os_str().is_empty() && self.locked(credentials::STORE) {
            rows.push(small("Credentials are found only while their store is unlocked.".into()).pt_3().into_any_element());
        }
        Some(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::{Folder, mend, path, within};

    fn folders(all: &[(&str, &str)]) -> Vec<Folder> {
        all.iter().map(|(id, parent)| Folder { id: id.to_string(), name: id.to_uppercase(), parent: parent.to_string(), closed: false }).collect()
    }

    #[test]
    fn folders_in_folders() {
        let all = folders(&[("a", ""), ("b", "a"), ("c", "b"), ("d", "")]);
        assert!(within(&all, "c", "a") && within(&all, "a", "a"));
        assert!(!within(&all, "a", "c") && !within(&all, "d", "a"));
        assert_eq!(path(&all, "c"), "A / B / C");
        assert_eq!(path(&all, "gone"), "");
    }

    #[test]
    fn a_damaged_file_does_not_hide_folders() {
        let mut all = folders(&[("a", "b"), ("b", "a"), ("c", "gone"), ("d", "d")]);
        path(&all, "a");
        mend(&mut all);
        for f in &all {
            assert!(!within(&all, &f.parent, &f.id), "{f:?}");
        }
        assert!(all.iter().filter(|f| f.parent.is_empty()).count() >= 3);
    }
}
