//! The Apps page: the list, what each app installs and runs, and making and
//! changing them. Also the list to pick from for a VM.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::sure::sure;
use crate::look::{card, row, tall, value};
use crate::networks::id_for;
use crate::template::{App as Known, Library, Object};
use hcl::Value;
use crate::{Microman, Page, icon, icons, note, option, page, seen, store};

/// An app the user added, or how one that came along was changed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Own {
    pub id: String,
    pub name: String,
    pub about: String,
    pub category: String,
    pub icon: String,
    pub packages: Vec<String>,
    /// Empty: from what the VM has already.
    pub repo: Repo,
    /// One a line, as `name: What it is = value`, or `name[]` for several values.
    pub options: String,
    /// Commands, one a line. `{name}` is the value of an option.
    pub install: String,
    pub setup: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Repo {
    pub uri: String,
    pub suite: String,
    pub components: String,
    pub key_url: String,
    pub fingerprint: String,
}

const ICONS: [&str; 24] = [
    "package", "globe", "terminal", "code", "database", "server", "shield", "key-round", "lock", "mail", "message-circle", "file-text", "image", "palette", "pencil-ruler", "music",
    "video", "calculator", "folder-sync", "network", "monitor", "rocket", "wrench", "gamepad-2",
];
pub const OTHER: &str = "Other";

type Options = Vec<(String, String, Value)>;

fn quoted(word: &str) -> String {
    let plain = !word.is_empty() && word.chars().all(|c| c.is_alphanumeric() || "-_./:=@+,%".contains(c));
    if plain { word.to_owned() } else { format!("'{}'", word.replace('\'', "'\\''")) }
}

/// The lines as commands. A line with a list is repeated for each of its
/// values; one with an empty value is left out.
pub fn expand(text: &str, values: &Object) -> Result<Vec<String>, String> {
    let mut out = vec![];
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        // The text around the placeholders, and the names between.
        let (mut parts, mut names) = (vec![String::new()], vec![]);
        let (mut quote, mut at) = (None, 0);
        while let Some(c) = line[at..].chars().next() {
            let name = line[at..].strip_prefix('{').and_then(|r| r.split_once('}')).map(|(n, _)| n).filter(|n| values.contains_key(*n) && !line[..at].ends_with('$'));
            if let Some(name) = name {
                if quote.is_some() {
                    return Err(format!("Write {{{name}}} without quotes around it. Its value gets them when it needs them."));
                }
                names.push(name);
                parts.push(String::new());
                at += name.len() + 2;
                continue;
            }
            match (quote, c) {
                (None, '\'' | '"') => quote = Some(c),
                (Some(q), c) if q == c => quote = None,
                (None | Some('"'), '\\') => {
                    parts.last_mut().unwrap().push(c);
                    at += 1;
                    let Some(next) = line[at..].chars().next() else { continue };
                    parts.last_mut().unwrap().push(next);
                    at += next.len_utf8();
                    continue;
                }
                _ => {}
            }
            parts.last_mut().unwrap().push(c);
            at += c.len_utf8();
        }
        if quote.is_some() {
            return Err(format!("A quote is not closed in: {line}"));
        }
        let mut lists: Vec<_> = names.iter().filter(|n| values[**n].is_array()).collect();
        lists.dedup();
        if lists.len() > 1 {
            return Err(format!("Only one list can be used in: {line}"));
        }
        let each: Vec<Option<&Value>> = match lists.first() {
            Some(n) => values[**n].as_array().unwrap().iter().map(Some).collect(),
            None => vec![None],
        };
        for item in each {
            let mut command = parts[0].clone();
            let mut empty = false;
            for (name, rest) in names.iter().zip(&parts[1..]) {
                let v = if values[*name].is_array() { item.unwrap() } else { &values[*name] };
                let v = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
                if v.contains(['\n', '\r', '\0']) {
                    return Err(format!("{name} must be one line."));
                }
                empty |= v.is_empty();
                command += &quoted(&v);
                command += rest;
            }
            if !empty {
                out.push(command);
            }
        }
    }
    Ok(out)
}

fn read_options(text: &str) -> Result<Options, String> {
    let mut out: Options = vec![];
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (left, given) = line.split_once('=').unwrap_or((line, ""));
        let (name, label) = left.split_once(':').unwrap_or((left, ""));
        let (name, label, given) = (name.trim(), label.trim(), given.trim());
        let (name, list) = name.strip_suffix("[]").map_or((name, false), |n| (n, true));
        if !name.starts_with(|c: char| c.is_ascii_alphabetic()) || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("An option's name is letters, digits and _: {line}"));
        }
        if out.iter().any(|(n, ..)| n == name) {
            return Err(format!("The option {name} is there twice."));
        }
        let given = match list {
            true => Value::Array(given.split(',').map(str::trim).filter(|w| !w.is_empty()).map(Value::from).collect()),
            false => given.into(),
        };
        out.push((name.to_owned(), if label.is_empty() { name } else { label }.to_owned(), given));
    }
    Ok(out)
}

fn write_options(options: &Options) -> String {
    let lines = options.iter().map(|(name, label, given)| match given.as_array() {
        Some(all) => format!("{name}[]: {label} = {}", all.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")),
        None => format!("{name}: {label} = {}", given.as_str().unwrap_or_default()),
    });
    lines.map(|l| l.trim_end().to_owned()).collect::<Vec<_>>().join("\n")
}

fn defaults(options: &Options) -> Object {
    options.iter().map(|(n, _, v)| (n.clone(), v.clone())).collect()
}

fn https(url: &str) -> bool {
    url.strip_prefix("https://").is_some_and(|r| r.contains('.') && !r.starts_with('/')) && url.chars().all(|c| c.is_ascii_graphic() && !"\"'\\<>`".contains(c))
}

impl Own {
    /// What is wrong with it.
    pub fn check(&self) -> Result<(), String> {
        let named = |n: &str| n.len() > 1 && n.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+.-".contains(c));
        if self.name.is_empty() || self.name.chars().count() > 60 || self.name.chars().any(char::is_control) {
            return Err("Give it a name of 1 to 60 characters.".into());
        }
        if let Some(p) = self.packages.iter().find(|p| !named(p)) {
            return Err(format!("{p} is not a Debian package name."));
        }
        let r = &self.repo;
        if !r.uri.is_empty() {
            let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || " ./_-".contains(c));
            if !https(&r.uri) || !(https(&r.key_url) || r.key_url.is_empty()) {
                return Err("The package source and its key need addresses that start with https://".into());
            }
            if !plain(&r.suite) || !plain(&r.components) {
                return Err("The package source needs a suite and components, such as stable and main.".into());
            }
            if r.fingerprint.len() != 40 || !r.fingerprint.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err("The key's full fingerprint has 40 characters, 0 to 9 and A to F. It is on the app's own website.".into());
            }
            if self.packages.is_empty() {
                return Err("Name the packages to install from the package source.".into());
            }
        }
        let values = defaults(&read_options(&self.options)?);
        let install = expand(&self.install, &values).map_err(|e| format!("Install commands: {e}"))?;
        expand(&self.setup, &values).map_err(|e| format!("Setup commands: {e}"))?;
        if self.packages.is_empty() && install.is_empty() && self.install.trim().is_empty() && !self.archive() {
            return Err("Name a package, or write a command that installs it.".into());
        }
        Ok(())
    }

    /// It comes as an archive that is unpacked, which has no packages.
    fn archive(&self) -> bool {
        store::known(&self.id).is_some_and(|e| store::unpacked(&e))
    }

    pub fn of(app: &Known) -> Self {
        let entry = store::entry(app).unwrap_or_default();
        let part = |key: &str| entry["repo"][key].as_str().unwrap_or_default().to_owned();
        let (install, setup) = app.lines();
        Own {
            id: app.id.clone(),
            name: app.name.clone(),
            about: app.about.clone(),
            category: app.category.clone(),
            icon: app.icon.clone(),
            packages: app.packages.clone(),
            repo: Repo { uri: part("uri"), suite: part("suite"), components: part("components"), key_url: part("keyUrl"), fingerprint: part("fingerprint") },
            options: write_options(&app.options),
            install,
            setup,
        }
    }

    /// `before`: the one that it replaces.
    fn app(&self, before: Option<&Known>) -> Known {
        let known = store::known(&self.id);
        let released = known.as_ref().is_some_and(|k| k.get("release").is_some());
        let mut entry = known.unwrap_or_else(|| json!({ "id": self.id }));
        entry["name"] = self.name.clone().into();
        entry["packages"] = json!(self.packages);
        let parts = entry.as_object_mut().expect("made as one");
        // What the commands here say goes.
        parts.remove("setup");
        if self.repo.uri.is_empty() {
            parts.remove("repo");
        } else {
            let r = &self.repo;
            // A key that came along is only good for its own fingerprint.
            let mut repo = parts.get("repo").filter(|o| o["fingerprint"] == r.fingerprint.as_str()).cloned().unwrap_or_else(|| json!({}));
            for (k, v) in [("uri", &r.uri), ("suite", &r.suite), ("components", &r.components), ("keyUrl", &r.key_url), ("fingerprint", &r.fingerprint)] {
                if !v.is_empty() {
                    repo[k] = v.clone().into();
                }
            }
            parts.insert("repo".into(), repo);
        }
        let host = self.repo.uri.trim_start_matches("https://").split('/').next().unwrap_or_default();
        let source = match before {
            Some(b) if released || Own::of(b).repo == self.repo => b.source.clone(),
            _ if !host.is_empty() => format!("The apt repository on {host}"),
            _ if self.packages.is_empty() => "Your install commands".into(),
            _ => "Debian".into(),
        };
        Known {
            id: self.id.clone(),
            name: self.name.clone(),
            icon: self.icon.clone(),
            about: self.about.clone(),
            category: self.category.clone(),
            source,
            packages: self.packages.clone(),
            options: read_options(&self.options).unwrap_or_default(),
            as_user: true,
            entry: Some(entry),
            text: Some((self.install.clone(), self.setup.clone())),
            ..Known::default()
        }
    }
}

/// Replaces those that were changed where they are, and adds the user's own.
pub fn with_own(mut library: Library, own: &[Own]) -> Library {
    for o in own {
        match library.apps.iter().position(|a| a.id == o.id) {
            Some(i) => library.apps[i] = o.app(Some(&library.apps[i])),
            None => library.apps.push(o.app(None)),
        }
    }
    library
}

/// What happens in the VM to install it, for people to read.
fn steps(app: &Known, values: &Object) -> Vec<String> {
    let entry = store::entry(app).unwrap_or_default();
    let (repo, release) = (&entry["repo"], &entry["release"]);
    let mut out = vec![];
    if let Some(uri) = repo["uri"].as_str() {
        out.push(format!("# Check the signing key {}", repo["fingerprint"].as_str().unwrap_or_default()));
        out.push(format!("# Add {uri} {} {}, for these packages only", repo["suite"].as_str().unwrap_or_default(), repo["components"].as_str().unwrap_or_default()));
    }
    if release.is_object() {
        let from = release["github"].as_str().map_or("its maker".to_owned(), |g| format!("github.com/{g}"));
        out.push(format!("# Download the newest release from {from} and check its checksum"));
        if release["signer"].is_object() {
            out.push(format!("# Check that it is signed with {}", release["signer"]["fingerprint"].as_str().unwrap_or_default()));
        }
        out.push(if app.packages.is_empty() { "# Unpack it".into() } else { format!("apt-get install ./{}.deb", app.packages[0]) });
    } else if !app.packages.is_empty() {
        out.push(format!("apt-get install {}", app.packages.join(" ")));
    }
    out.extend(app.steps(values).into_iter().flatten().filter(|s| s.root).map(|s| s.run));
    out
}

pub struct Form {
    app: Own,
    /// Name, about, packages, and the package source: address, suite,
    /// components, key's address, fingerprint.
    fields: [Entity<InputState>; 8],
    /// Options, install, setup.
    texts: [Entity<TextareaState>; 3],
    _changes: Vec<Subscription>,
}

pub struct Apps {
    pub search: Entity<InputState>,
    /// Empty is all.
    category: String,
    pub form: Option<Form>,
}

pub type Toggle = Rc<dyn Fn(&mut Microman, &str, &mut Context<Microman>)>;

impl Apps {
    pub fn new(window: &mut Window, cx: &mut Context<Microman>) -> (Self, Subscription) {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search apps, packages or sources"));
        let follow = cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify());
        (Apps { search, category: String::new(), form: None }, follow)
    }
}

fn matches(app: &Known, typed: &str) -> bool {
    let all = format!("{} {} {} {} {}", app.name, app.about, app.category, app.source, app.packages.join(" ")).to_lowercase();
    typed.to_lowercase().split_whitespace().all(|w| all.contains(w))
}

pub type OptionFields = Vec<(String, String, Entity<InputState>)>;

/// A field for each option of each app.
pub fn option_fields(library: &Library, window: &mut Window, cx: &mut Context<Microman>) -> (OptionFields, Vec<Subscription>) {
    let (mut fields, mut follow) = (vec![], vec![]);
    for app in &library.apps {
        for (name, _, default) in &app.options {
            let text = match default.as_array() {
                Some(items) => items.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(", "),
                None => default.as_str().unwrap_or_default().to_owned(),
            };
            let field = cx.new(|cx| InputState::new(window, cx).default_value(text));
            follow.push(cx.subscribe(&field, |_, _, _: &InputEvent, cx| cx.notify()));
            fields.push((app.id.clone(), name.clone(), field));
        }
    }
    (fields, follow)
}

impl Microman {
    fn app_users(&self, id: &str) -> Vec<&str> {
        self.machines.iter().filter(|m| m.vm.apps.iter().any(|a| a == id)).map(|m| m.vm.name.as_str()).collect()
    }

    fn app_categories(&self) -> Vec<String> {
        let mut all: Vec<_> = self.library.apps.iter().map(|a| a.category.clone()).filter(|c| !c.is_empty() && c != OTHER).collect();
        all.sort();
        all.dedup();
        all.push(OTHER.into());
        all
    }

    fn choose_category(&mut self, category: String, cx: &mut Context<Self>) {
        self.apps.category = category;
        // From the page of one app, back to the list.
        if let Page::App(_) = self.page {
            self.go(Page::Apps, cx);
        }
        cx.notify();
    }

    /// Each category with its number of apps. The empty one is all.
    fn category_counts(&self, skip: &[String]) -> Vec<(String, usize)> {
        let apps = || self.library.apps.iter().filter(|a| !skip.contains(&a.id));
        let counted = self.app_categories().into_iter().map(|c| (c.clone(), apps().filter(|a| a.category == c).count()));
        std::iter::once((String::new(), apps().count())).chain(counted.filter(|(_, n)| *n > 0)).collect()
    }

    /// The categories below each other, however many there are.
    pub fn category_rows(&self, skip: &[String], cx: &Context<Self>) -> Vec<Stateful<Div>> {
        let t = cx.theme();
        let rows = self.category_counts(skip).into_iter().map(|(c, count)| {
            let name = if c.is_empty() { "All apps".to_owned() } else { c.clone() };
            let here = self.apps.category == c;
            h_flex()
                .id(SharedString::from(format!("category-{c}")))
                .role(Role::Button)
                .aria_label(format!("{name}, {count}"))
                .relative()
                .children(seen(format!("Category {name}")))
                .h(px(30.))
                .flex_none()
                .px_2p5()
                .gap_2()
                .text_sm()
                .rounded(t.radius)
                .cursor_pointer()
                .text_color(if here { t.primary } else { t.muted_foreground })
                .hover(|d| d.bg(t.sidebar_accent))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(div().flex_none().text_xs().text_color(t.muted_foreground).child(count.to_string()))
                .on_click(cx.listener(move |this, _, _, cx| this.choose_category(c.clone(), cx)))
        });
        rows.collect()
    }

    /// The same as one button, for a narrow window.
    fn category_button(&self, skip: &[String], cx: &Context<Self>) -> impl IntoElement + use<> {
        let (app, all) = (cx.entity(), self.category_counts(skip));
        let now = if self.apps.category.is_empty() { "All apps".to_owned() } else { self.apps.category.clone() };
        Button::new("category").label(now).icon(icon("chevron-down")).accessibility_label("Choose a category").dropdown_menu(move |menu, _, _| {
            all.iter().fold(menu, |menu, (c, count)| {
                let (app, c) = (app.clone(), c.clone());
                let name = if c.is_empty() { "All apps" } else { &c };
                menu.item(PopupMenuItem::new(format!("{name} ({count})")).on_click(move |_, _, cx| app.update(cx, |this, cx| this.choose_category(c.clone(), cx))))
            })
        })
    }

    /// All apps to look at, or to tick for a VM.
    pub fn app_list(&self, id: &'static str, pick: Option<(&[String], Toggle)>, skip: &[String], cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let typed = self.apps.search.read(cx).value().to_string();
        let (quiet, slim) = (t.muted_foreground, self.slim);
        let mut shown: Vec<_> = self.library.apps.iter().enumerate().filter(|(_, a)| !skip.contains(&a.id)).collect();
        let all = shown.len();
        shown.retain(|(_, a)| matches(a, &typed) && (self.apps.category.is_empty() || a.category == self.apps.category));
        shown.sort_by_cached_key(|(_, a)| a.name.to_lowercase());
        let count = shown.len();
        let rows = shown.into_iter().enumerate().map(|(n, (i, a))| {
            let users = self.app_users(&a.id).len();
            let own = self.settings.apps.iter().any(|o| o.id == a.id);
            let ticked = pick.as_ref().map(|(chosen, _)| chosen.contains(&a.id));
            let toggle = pick.as_ref().map(|(_, f)| f.clone());
            let app = a.id.clone();
            h_flex()
                .id(SharedString::from(a.id.clone()))
                .role(if ticked.is_some() { Role::CheckBox } else { Role::Button })
                .aria_label(a.name.clone())
                .relative()
                .children(seen(format!("App {}", a.name)))
                .min_h(px(52.))
                .flex_none()
                .px_4()
                .gap_4()
                .cursor_pointer()
                .when(n > 0, |d| d.border_t_1().border_color(t.border))
                .when(ticked == Some(true), |d| d.bg(t.list_active))
                .hover(|d| d.bg(t.list_hover))
                .children(ticked.map(|on| icon(if on { "square-check" } else { "square" }).size_4().flex_none().text_color(if on { t.primary } else { quiet })))
                .child(icons::named(&a.icon).size_5().flex_none())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(h_flex().gap_2().child(div().truncate().child(a.name.clone())).when(own, |d| d.child(div().flex_none().text_xs().text_color(t.primary).child("Yours"))))
                        .child(div().truncate().text_xs().text_color(quiet).child(a.about.clone())),
                )
                .when(!slim, |d| d.child(div().w(px(150.)).flex_none().truncate().text_color(quiet).child(a.category.clone())))
                .when(ticked.is_none(), |d| {
                    d.when(!slim, |d| d.child(div().w(px(200.)).flex_none().truncate().text_color(quiet).child(a.source.clone())))
                        .child(div().w(px(56.)).flex_none().text_color(quiet).child(match users {
                            0 => "–".to_owned(),
                            1 => "1 VM".into(),
                            n => format!("{n} VMs"),
                        }))
                        .child(icon("chevron-right").size_4().flex_none().text_color(quiet))
                })
                .on_click(cx.listener(move |this, _, _, cx| match &toggle {
                    Some(f) => f(this, &app, cx),
                    None => this.go(Page::App(i), cx),
                }))
        });
        let rows: Vec<_> = rows.collect();
        // On the page Apps they are in the menu beside it.
        let beside = (pick.is_some() && !slim).then(|| v_flex().w(px(190.)).flex_none().gap_0p5().children(self.category_rows(skip, cx)));
        v_flex()
            .gap_3()
            .text_sm()
            .child(
                h_flex()
                    .gap_3()
                    .when(slim, |d| d.child(self.category_button(skip, cx)))
                    .child(div().w(px(if slim { 220. } else { 320. })).child(Input::new(&self.apps.search).cleanable(true).prefix(icon("search").size_4().text_color(quiet))))
                    .child(note(if count == all { format!("{all} apps") } else { format!("{count} of {all} apps") }, &t)),
            )
            .child(h_flex().items_start().gap_4().children(beside).child(
                v_flex()
                    .id(id)
                    .flex_1()
                    .min_w_0()
                    .when(pick.is_some(), |d| d.max_h(px(420.)).overflow_y_scroll())
                    .rounded(t.radius_lg)
                    .border_1()
                    .border_color(t.border)
                    .bg(t.muted)
                    .when(rows.is_empty(), |d| d.child(div().p_4().child(note("No app matches.".into(), &t))))
                    .children(rows),
            ))
    }

    pub fn apps_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let new = Button::new("new-app").label("New app").icon(icon("plus")).on_click(cx.listener(|this, _, window, cx| {
            this.edit_app(Own { icon: "package".into(), category: OTHER.into(), ..Own::default() }, window, cx);
        }));
        page("Apps", new, self.app_list("apps", None, &[], cx), &t)
    }

    fn commands_box(lines: Vec<String>, none: &'static str, t: &Theme) -> Div {
        if lines.is_empty() {
            return div().p_4().child(note(none.into(), t));
        }
        let lines = lines.into_iter().map(|l| div().when(l.starts_with('#'), |d| d.text_color(t.muted_foreground)).child(l));
        v_flex().p_4().gap_1().font_family(t.mono_font_family.clone()).text_size(px(13.)).children(lines)
    }

    pub fn app_page(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        if let Some(form) = &self.apps.form {
            return self.app_form(form, cx);
        }
        let Some(app) = self.library.apps.get(i) else { return self.apps_page(cx) };
        let t = cx.theme().clone();
        let values = self.option_values(app, cx);
        let after: Result<Vec<_>, _> = app.steps(&values);
        let after = match after {
            Ok(all) => all.into_iter().filter(|s| !s.root || app.text.is_none()).map(|s| s.run).collect(),
            Err(e) => vec![format!("# {e}")],
        };
        let entry = store::entry(app).unwrap_or_default();
        let users = self.app_users(&app.id);
        let own = self.settings.apps.iter().any(|o| o.id == app.id);
        let came = store::known(&app.id).is_some();
        let (id, used) = (app.id.clone(), !users.is_empty() && !came);
        let edit = Own::of(app);
        let actions = h_flex()
            .gap_2()
            .child(Button::new("all-apps").label("All apps").ghost().icon(icon("arrow-left")).on_click(cx.listener(|this, _, _, cx| this.go(Page::Apps, cx))))
            .when(own, |d| {
                d.child(
                    Button::new("remove-app")
                        .label(if came { "Undo my changes" } else { "Delete" })
                        .accessibility_label(if came { "Undo my changes to the app" } else { "Delete app" })
                        .disabled(used)
                        .tooltip(if used { "VMs have it" } else if came { "Back to how it came" } else { "Delete this app" })
                        .on_click(cx.listener(move |_, _, window, cx| {
                            let id = id.clone();
                            let (title, yes) = if came { ("Undo your changes to this app?", "Undo changes") } else { ("Delete this app from the list?", "Delete app") };
                            sure(cx.entity(), title.into(), "What you set up for it here is lost.", yes, window, cx, move |this, window, cx| {
                                this.settings.apps.retain(|o| o.id != id);
                                this.apps_changed(window, cx);
                                if !came {
                                    this.go(Page::Apps, cx);
                                }
                            });
                        })),
                )
            })
            .child(Button::new("edit-app").label("Edit").icon(icon("pencil")).accessibility_label("Edit app").on_click(cx.listener(move |this, _, window, cx| this.edit_app(edit.clone(), window, cx))));
        let fields = app.options.iter().filter_map(|(name, label, default)| {
            let (.., field) = self.options.iter().find(|(id, n, _)| *id == app.id && n == name)?;
            Some(row("settings-2", label.clone(), if default.is_array() { "Several, separated by commas" } else { "" }, &t).child(div().w(px(320.)).child(Input::new(field))))
        });
        let fields: Vec<_> = fields.collect();
        let updates = if entry["release"].is_object() { concat!("New releases are fetched by ", env!("BRAND_NAME"), " when the VM updates") } else if app.packages.is_empty() { "Only by its own commands" } else { "With the system's updates" };
        let mut facts = vec![
            row("package", "Comes from", entry["repo"]["uri"].as_str().unwrap_or_default().to_owned(), &t).child(value(app.source.clone(), &t)),
            row("boxes", "Packages", "", &t).child(value(if app.packages.is_empty() { "None".into() } else { app.packages.join(", ") }, &t)),
            row("refresh-cw", "Updates", "", &t).child(value(updates, &t)),
        ];
        if let Some(print) = entry["repo"]["fingerprint"].as_str().or(entry["release"]["signer"]["fingerprint"].as_str()) {
            facts.push(row("shield-check", "Signing key", "Another key is refused", &t).child(value(print.to_owned(), &t).font_family(t.mono_font_family.clone()).text_xs()));
        }
        facts.push(row("monitor", "Installed in", if users.is_empty() { "No VMs".into() } else { users.join(", ") }, &t));
        let who = if app.as_user { "Setup commands, as your user in the VM" } else { "Setup commands, as root in the VM" };
        let body = v_flex()
            .gap_6()
            .child(
                h_flex()
                    .gap_4()
                    .child(icons::named(&app.icon).size_8())
                    .child(v_flex().when(!app.about.is_empty(), |d| d.child(div().child(app.about.clone()))).child(div().text_sm().text_color(t.muted_foreground).child(app.category.clone()))),
            )
            .child(card("What gets installed", &t, facts))
            .when(!fields.is_empty(), |d| {
                d.child(card("Options", &t, fields).child(note("For new VMs, until the app closes || Used for new VMs, until the app is closed. A template can set them for each VM.".into(), &t).pl_1()))
            })
            .child(card("Install, as root in the VM", &t, vec![Self::commands_box(steps(app, &values), "Nothing to install.", &t)]))
            .children(entry["winget"].as_str().map(|id| {
                card("In a Windows VM", &t, vec![row("app-window", "With winget, which Windows 11 has", "Pick it on the VM's page After install", &t).child(value(crate::guide::winget(&[id]), &t).font_family(t.mono_font_family.clone()).text_xs())])
            }))
            .child(card(who, &t, vec![Self::commands_box(after, "None.", &t)]).child(note("Run once, after everything || These run once, after everything is installed.".into(), &t).pl_1()));
        page(app.name.clone(), actions, body, &t)
    }

    // ---- making one

    fn edit_app(&mut self, app: Own, window: &mut Window, cx: &mut Context<Self>) {
        let packages = app.packages.join(" ");
        let r = &app.repo;
        let fields = [
            (&app.name, "Such as Zed"), (&app.about, "What it is, in a few words"), (&packages, "Such as git curl"), (&r.uri, "https://apt.example.com/debian/"), (&r.suite, "stable"),
            (&r.components, "main"), (&r.key_url, "https://apt.example.com/key.asc"), (&r.fingerprint, "40 characters"),
        ]
        .map(|(text, hint)| cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(text.clone())));
        let texts = [&app.options, &app.install, &app.setup].map(|text| cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 12).default_value(text.clone())));
        let mut _changes: Vec<_> = fields.iter().map(|f| cx.subscribe(f, |_, _, _: &InputEvent, cx| cx.notify())).collect();
        _changes.extend(texts.iter().map(|f| cx.subscribe(f, |_, _, _: &InputEvent, cx| cx.notify())));
        let at = self.library.apps.iter().position(|a| a.id == app.id).unwrap_or(usize::MAX);
        self.go(Page::App(at), cx);
        self.apps.form = Some(Form { app, fields, texts, _changes });
    }

    fn typed_app(&self, form: &Form, cx: &App) -> Result<Own, String> {
        let [name, about, packages, uri, suite, components, key_url, print] = form.fields.each_ref().map(|f| f.read(cx).value().trim().to_owned());
        let [options, install, setup] = form.texts.each_ref().map(|f| f.read(cx).value().trim().to_owned());
        let taken = |id: &str| self.library.app(id).is_some();
        let mut own = Own {
            id: if form.app.id.is_empty() { id_for("app", &name, taken) } else { form.app.id.clone() },
            packages: packages.split([' ', ',', '\t']).filter(|p| !p.is_empty()).map(String::from).collect(),
            repo: Repo { uri, suite, components, key_url, fingerprint: print.replace([' ', ':'], "").to_uppercase() },
            name,
            about,
            options,
            install,
            setup,
            ..form.app.clone()
        };
        if own.repo.uri.is_empty() {
            own.repo = Repo::default();
        }
        if self.library.apps.iter().any(|a| a.id != own.id && a.name.to_lowercase() == own.name.to_lowercase()) {
            return Err(format!("There is already an app named {}.", own.name));
        }
        own.check()?;
        // Only a key that came along needs no address.
        let with_key = own.app(self.library.app(&own.id)).entry.is_some_and(|e| e["repo"]["key"].is_string());
        if !own.repo.uri.is_empty() && own.repo.key_url.is_empty() && !with_key {
            return Err("Say where the package source's key can be downloaded.".into());
        }
        Ok(own)
    }

    fn save_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(own)) = self.apps.form.as_ref().map(|f| self.typed_app(f, cx)) else { return };
        let id = own.id.clone();
        match self.settings.apps.iter_mut().find(|o| o.id == own.id) {
            Some(old) => *old = own,
            None => self.settings.apps.push(own),
        }
        self.apps_changed(window, cx);
        let at = self.library.apps.iter().position(|a| a.id == id).unwrap_or_default();
        self.go(Page::App(at), cx);
    }

    fn apps_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.library = self.settings.library();
        let (fields, follow) = option_fields(&self.library, window, cx);
        self.options = fields;
        self._changes.extend(follow);
        self.save_settings(cx);
        self.check(cx);
        cx.notify();
    }

    fn app_form(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let [name, about, packages, uri, suite, components, key_url, print] = &form.fields;
        let [options, install, setup] = &form.texts;
        let typed = self.typed_app(form, cx);
        let field = |f: &Entity<InputState>, label: &'static str| div().w(px(380.)).child(Input::new(f).aria_label(label));
        let lines = |f: &Entity<TextareaState>, label: &'static str| Textarea::new(f).aria_label(label).font_family(t.mono_font_family.clone()).text_size(px(13.));
        // A logo that it has already stays to choose from.
        let mut images = ICONS.to_vec();
        let before = self.library.app(&form.app.id).map(|a| a.icon.as_str()).unwrap_or("package");
        if !images.contains(&before) {
            images.insert(0, before);
        }
        let images = images.into_iter().map(|name| {
            let (own, on) = (name.to_owned(), form.app.icon == name);
            div()
                .id(SharedString::from(format!("icon-{name}")))
                .role(Role::Button)
                .aria_label(format!("Icon {name}"))
                .p_2()
                .rounded(t.radius)
                .border_1()
                .border_color(if on { t.primary } else { t.border })
                .hover(|d| d.border_color(t.primary))
                .cursor_pointer()
                .child(icons::named(name).size_4())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = &mut this.apps.form {
                        f.app.icon = own.clone();
                    }
                    cx.notify();
                }))
        });
        let categories = self.app_categories().into_iter().map(|c| {
            option(&c, &t, form.app.category == c).text_sm().on_click(cx.listener(move |this, _, _, cx| {
                if let Some(f) = &mut this.apps.form {
                    f.app.category = c.clone();
                }
                cx.notify();
            }))
        });
        let released = store::known(&form.app.id).is_some_and(|k| k.get("release").is_some());
        let new = form.app.id.is_empty();
        let empty = new && name.read(cx).value().is_empty();
        let mut install_rows = vec![row("boxes", "Packages", "Debian package names, separated by spaces", &t).child(field(packages, "Packages"))];
        if released {
            install_rows = vec![row("package", "Comes from its maker's releases", "The newest release, checked || The newest release is downloaded and checked. That cannot be changed here.", &t)];
        } else {
            install_rows.extend([
                row("globe", "Package source", format!("An apt repository. Empty for {}", self.library.app(&form.app.id).filter(|_| form.app.repo.uri.is_empty()).map_or("Debian's own", |a| if a.source == "Debian" { "Debian's own" } else { &a.source })), &t).child(field(uri, "Package source")),
                row("tag", "Suite", "", &t).child(field(suite, "Suite")),
                row("list", "Components", "", &t).child(field(components, "Components")),
                row("link", "Address of its key", "", &t).child(field(key_url, "Address of its key")),
                row("shield-check", "Fingerprint of its key", "Another key is refused", &t).child(field(print, "Fingerprint of its key")),
            ]);
        }
        install_rows.push(tall("terminal", "Install commands", "One a line, run as root after the packages", &t, lines(install, "Install commands")));
        let body = v_flex()
            .gap_6()
            .children(typed.as_ref().err().filter(|_| !empty).map(|e| h_flex().gap_2().text_sm().text_color(t.danger).child(icon("circle-x").size_4()).child(e.clone())))
            .child(card("App", &t, vec![
                row("text-cursor-input", "Name", "", &t).child(field(name, "Name")),
                row("info", "Description", "", &t).child(field(about, "Description")),
                tall("tag", "Category", "", &t, h_flex().gap_1().flex_wrap().children(categories)),
                tall("image", "Icon", "", &t, h_flex().gap_1().flex_wrap().children(images)),
            ]))
            .child(card("Install", &t, install_rows))
            .child(card("Set up", &t, vec![
                tall("terminal", "Setup commands", "One a line, as your user || One a line, run once as your user in the VM. Start one with sudo for root", &t, lines(setup, "Setup commands")),
                tall("settings-2", "Options", "One a line, set for each VM || Values that you can set for each VM. One a line, such as server: VPN server = vpn.example.com, or extensions[]: Extensions = a, b", &t, lines(options, "Options")),
            ]).child(note("{server} becomes the option's value || In a command, {server} becomes the value of the option server. With several values, the command runs once for each. Without a value it does not run.".into(), &t).pl_1()))
            .child(note("For VMs that get the app from now on || Changes count for VMs that get the app from now on.".into(), &t));
        let actions = h_flex()
            .gap_2()
            .child(Button::new("cancel-app").label("Cancel").ghost().accessibility_label("Cancel app").on_click(cx.listener(move |this, _, _, cx| {
                let page = if new { Page::Apps } else { this.page };
                this.go(page, cx);
            })))
            .child(Button::new("save-app").label("Save").primary().disabled(typed.is_err()).accessibility_label("Save app").on_click(cx.listener(|this, _, window, cx| this.save_app(window, cx))));
        page(if new { "New app".to_owned() } else { form.app.name.clone() }, actions, body, &t)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Library, Own, Repo, expand, matches, read_options, steps, with_own, write_options};
    use crate::store;

    fn object(v: serde_json::Value) -> crate::template::Object {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn values_cannot_add_commands() {
        let values = object(json!({ "server": "a; rm -rf / '", "port": "443", "none": "", "all": ["x", "y z"] }));
        let run = |t: &str| expand(t, &values);
        assert_eq!(run("vpn --to {server}:{port}\n\n# no\n").unwrap(), [r"vpn --to 'a; rm -rf / '\''':443"]);
        assert_eq!(run("add {all} {port}").unwrap(), ["add x 443", "add 'y z' 443"]);
        assert!(run("x {none}").unwrap().is_empty());
        // Others are the shell's.
        assert_eq!(run("echo ${port} {other} '{'").unwrap(), ["echo ${port} {other} '{'"]);
        assert!(run("sh -c \"x {server}\"").unwrap_err().contains("without quotes"));
        assert!(run("sh -c 'x {server}'").is_err() && run("it's").is_err());
        assert!(run(r#"echo \" {server} \""#).is_ok(), "escaped quotes are not quotes");
        assert!(expand("{all}{b}", &object(json!({ "all": [], "b": [] }))).is_err());
    }

    #[test]
    fn options_are_read_as_written() {
        let text = "server: VPN server = vpn.example.com\nport: Port = 443\nall[]: Several = a, b\nempty: empty =";
        let all = read_options(text).unwrap();
        assert_eq!(all[2], ("all".into(), "Several".into(), vec!["a", "b"].into()));
        assert_eq!(write_options(&all), text);
        assert!(read_options("a b = 1").is_err() && read_options("a\na").is_err());
        assert_eq!(read_options("x").unwrap(), [("x".to_owned(), "x".to_owned(), "".into())]);
    }

    /// Opening an app that came along and saving it changes nothing that is run.
    #[test]
    fn every_app_can_be_edited() {
        let lib = Library::builtin().unwrap();
        for app in &lib.apps {
            let own = Own::of(app);
            own.check().unwrap_or_else(|e| panic!("{}: {e}", app.name));
            assert!(!app.about.is_empty() && !app.category.is_empty(), "{}", app.name);
            let edited = with_own(lib.clone(), &[own.clone()]);
            let again = edited.app(&app.id).unwrap();
            assert_eq!(Own::of(again), own);
            assert_eq!(again.source, app.source);
            let values: crate::template::Object = app.options.iter().map(|(n, _, d)| (n.clone(), if d.is_array() { vec!["one", "two words"].into() } else { "some value".into() })).collect();
            for v in [&values, &Default::default()] {
                // 'a':'b' and 'a:b' are the same to the shell.
                let run = |a: &crate::template::App| a.steps(v).unwrap().into_iter().map(|s| (s.root, s.run.replace('\'', ""))).collect::<Vec<_>>();
                assert_eq!(run(again), run(app), "{}", app.name);
            }
            let (mut a, b) = (store::entry(app).unwrap(), store::entry(again).unwrap());
            a.as_object_mut().unwrap().remove("setup");
            // These have one name here and another in the VM's own list.
            a["name"] = b["name"].clone();
            a["packages"] = b["packages"].clone();
            assert_eq!(a, b, "{}", app.name);
            assert_eq!(edited.apps.len(), lib.apps.len());
        }
    }

    #[test]
    fn an_app_of_ones_own() {
        let print = "0123456789ABCDEF0123456789ABCDEF01234567";
        let own = Own {
            id: "zed".into(),
            name: "Zed".into(),
            packages: vec!["zed".into()],
            repo: Repo { uri: "https://apt.example.com/x/".into(), suite: "stable".into(), components: "main".into(), key_url: "https://apt.example.com/key".into(), fingerprint: print.into() },
            options: "theme: Theme = dark".into(),
            install: "touch /etc/zed".into(),
            setup: "zed --theme {theme}".into(),
            ..Own::default()
        };
        own.check().unwrap();
        let lib = with_own(Library::builtin().unwrap(), &[own.clone()]);
        let app = lib.app("zed").unwrap();
        assert_eq!(app.source, "The apt repository on apt.example.com");
        assert!(matches(app, "ZED example") && !matches(app, "zed debian"));
        assert_eq!(store::entry(app).unwrap()["repo"]["fingerprint"], print);
        let run: Vec<_> = app.steps(&Default::default()).unwrap().into_iter().map(|s| (s.root, s.run)).collect();
        assert_eq!(run, [(true, "touch /etc/zed".to_owned()), (false, "zed --theme dark".to_owned())]);
        assert!(steps(app, &Default::default()).iter().any(|l| l == "apt-get install zed"));

        let wrong = |f: fn(&mut Own)| {
            let mut o = own.clone();
            f(&mut o);
            o.check().is_err()
        };
        assert!(wrong(|o| o.name.clear()) && wrong(|o| o.packages = vec!["-x".into()]) && wrong(|o| o.repo.fingerprint.truncate(16)));
        assert!(wrong(|o| o.repo.uri = "http://apt.example.com".into()) && wrong(|o| o.repo.suite = "a\nb".into()) && wrong(|o| o.packages.clear()));
        // Only commands, and nothing at all.
        let only = Own { packages: vec![], repo: Repo::default(), ..own.clone() };
        only.check().unwrap();
        assert!(Own { install: String::new(), ..only.clone() }.check().is_err());
        let lib = with_own(Library::builtin().unwrap(), &[only]);
        assert!(!store::entries(&lib).iter().any(|e| e["id"] == "zed"), "nothing for the VM's package manager");
    }
}
