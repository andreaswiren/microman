//! ISO files to install systems from: where they come from, which release is
//! the newest, and which are on this PC. Every address can be changed.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::sure::sure;
use crate::look::{card, row, tall};
use crate::machines::size;
use crate::pages::choose;
use crate::release::{self, Found, Progress, Web};
use crate::template::KINDS;
use crate::{Microman, icon, note, option, page, settings};

const DAY: i64 = 24 * 60 * 60;
pub const DRIVERS: &str = "virtio-win";
pub const ALPINE: &str = "alpine";

/// Where a system's ISO file comes from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub about: String,
    /// One of `template::KINDS`.
    pub os: String,
    /// May have * for the version. Empty: the user downloads it from `page`.
    pub address: String,
    pub checksum: String,
    pub page: String,
    /// The licence terms to accept before it is downloaded.
    pub terms: String,
    pub virtio: bool,
}

impl Default for Source {
    fn default() -> Self {
        Source { id: String::new(), name: String::new(), about: String::new(), os: "apt".into(), address: String::new(), checksum: String::new(), page: String::new(), terms: String::new(), virtio: true }
    }
}

pub fn builtin() -> Vec<Source> {
    serde_json::from_str(include_str!("../templates/isos.json")).expect("tested")
}

/// What came along, with the user's own and changed ones.
pub fn sources(own: &[Source]) -> Vec<Source> {
    let mut all = builtin();
    for o in own {
        match all.iter_mut().find(|s| s.id == o.id) {
            Some(s) => *s = o.clone(),
            None => all.push(o.clone()),
        }
    }
    all
}

/// Whose turn it is to download a file: two at once would be in each other's way.
struct Turn(PathBuf);

static LOADING: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(vec![]);

impl Turn {
    fn wait(file: &Path, progress: &Progress) -> anyhow::Result<Self> {
        loop {
            anyhow::ensure!(!progress.stop.load(std::sync::atomic::Ordering::Relaxed), "stopped");
            {
                let mut all = LOADING.lock().unwrap();
                if !all.iter().any(|f| f == file) {
                    all.push(file.to_owned());
                    return Ok(Turn(file.to_owned()));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        LOADING.lock().unwrap().retain(|f| *f != self.0);
    }
}

/// Downloads the newest release. Looked up anew, so that it is the newest.
pub fn fetch(source: &Source, folder: &Path, progress: &Progress, must_check: bool) -> anyhow::Result<(Found, PathBuf)> {
    let web = Web::new();
    let found = web.find(&source.address, &source.checksum)?;
    anyhow::ensure!(!must_check || !found.sum.is_empty(), "{} has no checksum. Set one in Settings, ISO files", source.name);
    std::fs::create_dir_all(folder)?;
    let to = folder.join(&found.file);
    let _turn = Turn::wait(&to, progress)?;
    // Another one may have got it just now, and a VM may have it open.
    if !release::is_here(&found, &to) {
        web.download(&found, &to, progress)?;
    }
    let file = if found.file.to_lowercase().ends_with(".zip") { release::unzip(&to)? } else { to };
    Ok((found, file))
}

/// A file on this PC.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub file: PathBuf,
    /// What it was called on the server. Empty: the user chose the file.
    pub release: String,
    /// It matched a checksum.
    pub checked: bool,
}

/// The newest file for each source, as its address ends.
fn in_folder(folder: &Path, sources: &[Source]) -> Vec<(String, Kept)> {
    let files: Vec<_> = std::fs::read_dir(folder).into_iter().flatten().flatten().filter_map(|e| {
        let about = e.metadata().ok().filter(|m| m.is_file() && m.len() > 0)?;
        Some((about.modified().ok()?, e.file_name().into_string().ok().filter(|n| n.to_lowercase().ends_with(".iso"))?, e.path()))
    }).collect();
    sources.iter().filter_map(|s| {
        let name = s.address.rsplit('/').next().filter(|n| n.ends_with(".iso"))?;
        let (_, release, file) = files.iter().filter(|(_, n, _)| release::matches(name, n)).max()?;
        Some((s.id.clone(), Kept { file: file.clone(), release: release.clone(), checked: false }))
    }).collect()
}

/// isos.json in the data folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Book {
    kept: BTreeMap<String, Kept>,
    /// When new releases were last looked for, in seconds since 1970.
    looked: i64,
    /// The release that was already told about.
    told: BTreeMap<String, String>,
}

pub struct Isos {
    book: Book,
    found: HashMap<String, Result<Found, String>>,
    checking: usize,
    loading: HashMap<String, Arc<Progress>>,
    /// The source being changed. An empty id: a new one.
    form: Option<Source>,
    /// Name, address, checksum file, web page.
    fields: [Entity<InputState>; 4],
}

impl Isos {
    pub fn new(window: &mut Window, cx: &mut Context<Microman>) -> (Self, Vec<Subscription>) {
        let hints = ["Such as Debian testing", "https://example.com/iso/name-*-amd64.iso", "Such as SHA256SUMS or {file}.sha256", "https://example.com/download"];
        let fields = hints.map(|h| cx.new(|cx| InputState::new(window, cx).placeholder(h)));
        let follow = fields.iter().map(|f| cx.subscribe(f, |_, _, _: &InputEvent, cx| cx.notify())).collect();
        let book = std::fs::read(settings::data_folder().join("isos.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        (Isos { book, found: HashMap::new(), checking: 0, loading: HashMap::new(), form: None, fields }, follow)
    }

    fn save(&self) {
        let folder = settings::data_folder();
        let new = folder.join("isos.json.new");
        let text = serde_json::to_vec_pretty(&self.book).expect("plain data");
        let _ = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&new, text)).and_then(|()| std::fs::rename(&new, folder.join("isos.json")));
    }

    fn kept(&self, id: &str) -> Option<&Kept> {
        self.book.kept.get(id).filter(|k| k.file.is_file())
    }

    /// A release that is newer than the file that is here.
    fn newer(&self, id: &str) -> Option<&Found> {
        let (kept, found) = (self.kept(id)?, self.found.get(id)?.as_ref().ok()?);
        (!kept.release.is_empty() && kept.release != found.file).then_some(found)
    }
}

fn id_for(name: &str, taken: &[Source]) -> String {
    let id: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let id = id.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let id = if id.is_empty() { "iso".to_owned() } else { id };
    (1..).map(|n| if n == 1 { id.clone() } else { format!("{id}-{n}") }).find(|id| !taken.iter().any(|s| s.id == *id)).expect("there are more numbers than sources")
}

impl Microman {
    pub fn iso_sources(&self) -> Vec<Source> {
        sources(&self.settings.isos)
    }

    pub fn has_iso(&self, id: &str) -> bool {
        self.isos.kept(id).is_some()
    }

    /// The file for a VM's DVD drive: a path, or "iso." and the name of a source.
    pub fn iso_file(&self, dvd: &str) -> Result<String, String> {
        if let Some(id) = dvd.strip_prefix("iso.") {
            let name = self.iso_sources().into_iter().find(|s| s.id == id).map(|s| s.name).ok_or(format!("There is no source of ISO files named {id}."))?;
            let kept = self.isos.kept(id).ok_or(format!("The ISO file of {name} is not on this PC yet. Get it in Settings, ISO files."))?;
            return Ok(kept.file.display().to_string());
        }
        if dvd.is_empty() || Path::new(dvd).is_file() { Ok(dvd.to_owned()) } else { Err(format!("The ISO file {dvd} is not there.")) }
    }

    pub fn iso_name(&self, dvd: &str) -> String {
        let source = dvd.strip_prefix("iso.").and_then(|id| self.iso_sources().into_iter().find(|s| s.id == id));
        source.map(|s| s.name).unwrap_or_else(|| Path::new(dvd).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default())
    }

    /// Finds files that were put into the folder by hand, by their names.
    pub fn adopt_isos(&mut self) {
        let missing: Vec<_> = self.iso_sources().into_iter().filter(|s| !self.has_iso(&s.id)).collect();
        let found = in_folder(&self.settings.iso_folder, &missing);
        if !found.is_empty() {
            self.isos.book.kept.extend(found);
            self.isos.save();
        }
    }

    // ---- looking for releases

    /// Once a day, for the systems whose ISO file is on this PC.
    pub fn watch_isos(&mut self, cx: &mut Context<Self>) {
        self.adopt_isos();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(8)).await;
            while this
                .update(cx, |this, cx| {
                    let due = chrono::Utc::now().timestamp() - this.isos.book.looked > DAY;
                    if this.settings.check_isos && due {
                        let have = this.isos.book.kept.iter().filter(|(_, k)| !k.release.is_empty()).map(|(id, _)| id.clone()).collect();
                        this.look_for_isos(have, cx);
                    }
                })
                .is_ok()
            {
                cx.background_executor().timer(Duration::from_secs(60 * 60)).await;
            }
        })
        .detach();
    }

    pub fn look_for_isos(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        self.isos.book.looked = chrono::Utc::now().timestamp();
        self.isos.save();
        for s in self.iso_sources().into_iter().filter(|s| ids.contains(&s.id) && !s.address.is_empty()) {
            self.isos.checking += 1;
            let find = cx.background_executor().spawn(async move { (Web::new().find(&s.address, &s.checksum).map_err(|e| format!("{e:#}")), s) });
            cx.spawn(async move |this, cx| {
                let (found, s) = find.await;
                let _ = this.update(cx, |this, cx| {
                    this.isos.checking -= 1;
                    // The address may have been changed meanwhile.
                    if this.iso_sources().contains(&s) {
                        this.isos.found.insert(s.id.clone(), found);
                        this.tell_new_iso(&s, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn tell_new_iso(&mut self, s: &Source, cx: &mut Context<Self>) {
        let Some(new) = self.isos.newer(&s.id).map(|f| f.file.clone()) else { return };
        if self.isos.book.told.get(&s.id) != Some(&new) {
            self.isos.book.told.insert(s.id.clone(), new.clone());
            self.isos.save();
            self.say(format!("There is a new release of {}: {new}. Get it in Settings, ISO files.", s.name), cx);
        }
    }

    // ---- getting them

    pub fn get_iso(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(s) = self.iso_sources().into_iter().find(|s| s.id == id) else { return };
        if self.isos.loading.contains_key(id) || s.address.is_empty() {
            return;
        }
        let progress = Arc::new(Progress::default());
        self.isos.loading.insert(id.to_owned(), progress.clone());
        cx.notify();
        let (folder, p) = (self.settings.iso_folder.clone(), progress.clone());
        let source = s.clone();
        let work = cx.background_executor().spawn(async move {
            fetch(&source, &folder, &p, false)
        });
        cx.spawn(async move |this, cx| {
            let mut work = std::pin::pin!(work);
            let result = loop {
                let tick = std::pin::pin!(cx.background_executor().timer(Duration::from_millis(500)));
                match futures::future::select(work.as_mut(), tick).await {
                    futures::future::Either::Left((result, _)) => break result,
                    futures::future::Either::Right(_) => drop(this.update(cx, |_, cx| cx.notify())),
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.isos.loading.remove(&s.id);
                match result {
                    Ok((found, file)) => {
                        this.keep_iso(&s.id, found, file);
                        this.say(format!("{} is ready to install", s.name), cx);
                    }
                    Err(_) if progress.stop.load(Relaxed) => {}
                    Err(e) => this.say(format!("{} was not downloaded: {e:#}", s.name), cx),
                }
                this.check(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn keep_iso(&mut self, id: &str, found: Found, file: PathBuf) {
        let kept = Kept { file, release: found.file.clone(), checked: !found.sum.is_empty() };
        self.isos.book.kept.insert(id.to_owned(), kept);
        self.isos.save();
        self.isos.found.insert(id.to_owned(), Ok(found));
    }

    pub fn kept_iso(&self, id: &str) -> Option<PathBuf> {
        self.isos.kept(id).map(|k| k.file.clone())
    }

    fn use_iso_file(&mut self, id: &str, path: String, cx: &mut Context<Self>) {
        if !path.to_lowercase().ends_with(".iso") {
            return self.say("Choose a file that ends with .iso", cx);
        }
        self.isos.book.kept.insert(id.to_owned(), Kept { file: path.into(), ..Kept::default() });
        self.isos.save();
        self.check(cx);
    }

    // ---- the page

    /// What is known about a source, and what can be done.
    pub fn iso_actions(&self, s: &Source, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let (id, name) = (s.id.clone(), s.name.clone());
        if let Some(p) = self.isos.loading.get(&s.id) {
            let (done, all) = (p.done.load(Relaxed), p.size.load(Relaxed));
            let text = if done == 0 { "Looking for it".to_owned() } else if all == 0 { size(done) } else { format!("{} of {}", size(done), size(all)) };
            let (p, percent) = (p.clone(), if all == 0 { 0. } else { done as f32 / all as f32 * 100. });
            return h_flex()
                .gap_2()
                .child(div().text_color(t.muted_foreground).child(text))
                .child(progress::Progress::new(SharedString::from(format!("iso-{id}"))).value(percent).w(px(100.)))
                .child(Button::new(SharedString::from(format!("stop-{id}"))).label("Stop").small().accessibility_label(format!("Stop {name}")).on_click(move |_, _, _| p.stop.store(true, Relaxed)));
        }
        let (kept, newer) = (self.isos.kept(&s.id), self.isos.newer(&s.id));
        let button = |what: &str| Button::new(SharedString::from(format!("{what}-{id}"))).small();
        let get = (!s.address.is_empty() && (kept.is_none() || newer.is_some())).then(|| {
            let id = id.clone();
            button("get").label(if s.terms.is_empty() { "Download" } else { "Accept and download" }).icon(icon("download")).accessibility_label(format!("Download {name}")).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.get_iso(&id, cx);
            }))
        });
        let web = (s.address.is_empty() && kept.is_none() && s.page.starts_with("https://")).then(|| {
            let page = s.page.clone();
            button("web").label("Open its page").icon(icon("external-link")).accessibility_label(format!("Open the page of {name}")).on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.open_url(&page);
            })
        });
        let terms = (kept.is_none() && !s.address.is_empty() && s.terms.starts_with("https://")).then(|| {
            let page = s.terms.clone();
            button("terms").label("Read the terms").icon(icon("external-link")).accessibility_label(format!("Read the terms of {name}")).on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.open_url(&page);
            })
        });
        let own = (kept.is_none() || s.address.is_empty()).then(|| {
            let id = id.clone();
            button("own").label("Choose file").accessibility_label(format!("Choose a file for {name}")).on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                let id = id.clone();
                choose(true, cx, move |this, path, cx| this.use_iso_file(&id, path, cx));
            }))
        });
        let show = kept.map(|k| {
            let file = k.file.clone();
            button("show").icon(icon("folder-open")).ghost().tooltip("Show the file").accessibility_label(format!("Show the file of {name}")).on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.reveal_path(&file);
            })
        });
        h_flex().gap_2().flex_none().children(web).children(terms).children(own).children(get).children(show)
    }

    pub fn iso_state(&self, s: &Source) -> String {
        let kept = self.isos.kept(&s.id).map(|k| {
            let name = k.file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let how = if k.checked { ", matches its checksum" } else if k.release.is_empty() { "" } else { ", without a checksum to compare" };
            format!("{name}{how}")
        });
        match (kept, self.isos.newer(&s.id), self.isos.found.get(&s.id)) {
            (Some(kept), Some(new), _) => format!("New release: {}. You have {kept}", new.file),
            (Some(kept), ..) => kept,
            (None, _, Some(Ok(f))) => format!("Newest: {}", f.file),
            (None, _, Some(Err(e))) => format!("No release found: {e}"),
            (None, ..) => s.about.clone(),
        }
    }

    pub fn isos_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        if let Some(form) = &self.isos.form {
            return self.iso_form(form, cx);
        }
        let all = self.iso_sources();
        let lines = |here: bool, cx: &mut Context<Self>| {
            let fits = all.iter().filter(|s| self.has_iso(&s.id) == here);
            fits.map(|s| {
                let (edit, id) = (s.clone(), s.id.clone());
                let install = (here && s.os != "drivers").then(|| {
                    Button::new(SharedString::from(format!("install-{id}"))).label("New VM").small().primary().accessibility_label(format!("New VM from {}", s.name)).on_click(cx.listener(move |this, _, window, cx| {
                        this.new_from_iso(&id, window, cx);
                    }))
                });
                row("disc-3", s.name.clone(), self.iso_state(s), &t).child(self.iso_actions(s, cx)).children(install).child(
                    Button::new(SharedString::from(format!("edit-{}", s.id))).icon(icon("pencil")).small().ghost().tooltip("Change its address").accessibility_label(format!("Change {}", s.name)).on_click(cx.listener(
                        move |this, _, window, cx| this.edit_iso(edit.clone(), window, cx),
                    )),
                )
            })
            .collect::<Vec<_>>()
        };
        let (here, more) = (lines(true, cx), lines(false, cx));
        let ids: Vec<_> = all.iter().map(|s| s.id.clone()).collect();
        let busy = self.isos.checking > 0;
        let actions = h_flex()
            .gap_2()
            .child(Button::new("look-isos").label(if busy { "Looking" } else { "Check for new releases" }).icon(icon("refresh-cw")).disabled(busy).on_click(cx.listener(move |this, _, _, cx| this.look_for_isos(ids.clone(), cx))))
            .child(Button::new("add-iso").label("Add a source").icon(icon("plus")).on_click(cx.listener(|this, _, window, cx| this.edit_iso(Source::default(), window, cx))));
        page(
            "ISO files",
            actions,
            v_flex()
                .gap_6()
                .child(note("Install any system from its own installer || Install any system from its own installer. New releases of what you have here are looked for once a day.".into(), &t))
                .when(!here.is_empty(), |d| d.child(card("On this PC", &t, here)))
                .child(card("Available", &t, more)),
            &t,
        )
    }

    fn edit_iso(&mut self, s: Source, window: &mut Window, cx: &mut Context<Self>) {
        for (field, value) in self.isos.fields.iter().zip([&s.name, &s.address, &s.checksum, &s.page]) {
            field.update(cx, |f, cx| f.set_value(value.clone(), window, cx));
        }
        self.isos.form = Some(s);
        cx.notify();
    }

    fn typed_iso(&self, form: &Source, cx: &App) -> Result<Source, String> {
        let [name, address, checksum, page] = [0, 1, 2, 3].map(|n| self.isos.fields[n].read(cx).value().trim().to_owned());
        if name.is_empty() {
            return Err("Give it a name".into());
        }
        if !address.is_empty() {
            release::check(&address, true).map_err(|e| e.to_string())?;
        }
        if checksum.contains(['/', '\\']) {
            return Err("The checksum file has to be next to the ISO file, so give only its name".into());
        }
        if !page.is_empty() && !page.starts_with("https://") {
            return Err("The web page must start with https://".into());
        }
        let id = if form.id.is_empty() { id_for(&name, &self.iso_sources()) } else { form.id.clone() };
        Ok(Source { id, name, address, checksum, page, virtio: form.os != "windows" && form.virtio, ..form.clone() })
    }

    fn save_isos(&mut self, id: &str, own: Option<Source>, cx: &mut Context<Self>) {
        self.settings.isos.retain(|s| s.id != id);
        self.settings.isos.extend(own);
        self.isos.found.remove(id);
        self.isos.form = None;
        self.save_settings(cx);
        self.look_for_isos(vec![id.to_owned()], cx);
    }

    fn iso_form(&self, form: &Source, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let [name, address, checksum, web] = &self.isos.fields;
        let field = |f: &Entity<InputState>, label: &'static str| Input::new(f).aria_label(label);
        let typed = self.typed_iso(form, cx);
        let empty = form.id.is_empty() && name.read(cx).value().is_empty();
        let kinds = KINDS.into_iter().map(|(os, name)| {
            option(name, &t, form.os == os).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(f) = &mut this.isos.form {
                    f.os = os.into();
                }
                cx.notify();
            }))
        });
        let kinds: Vec<_> = kinds.collect();
        let changed = self.settings.isos.iter().any(|s| s.id == form.id);
        let came = builtin().iter().any(|s| s.id == form.id);
        let id = form.id.clone();
        let actions = h_flex()
            .gap_2()
            .when(changed, |d| {
                d.child(Button::new("undo-iso").label(if came { "Restore the original" } else { "Remove" }).on_click(cx.listener(move |_, _, window, cx| {
                    let id = id.clone();
                    let (title, yes) = if came { ("Restore the original source?", "Restore source") } else { ("Remove this source?", "Remove source") };
                    sure(cx.entity(), title.into(), "The address that you gave is lost. A downloaded file stays.", yes, window, cx, move |this, _, cx| this.save_isos(&id, None, cx));
                })))
            })
            .child(Button::new("cancel-iso").label("Cancel").ghost().accessibility_label("Cancel ISO source").on_click(cx.listener(|this, _, _, cx| {
                this.isos.form = None;
                cx.notify();
            })))
            .child(Button::new("save-iso").label("Save").primary().disabled(typed.is_err()).accessibility_label("Save ISO source").on_click(cx.listener(|this, _, _, cx| {
                if let Some(Ok(s)) = this.isos.form.as_ref().map(|f| this.typed_iso(f, cx)) {
                    let id = s.id.clone();
                    this.save_isos(&id, Some(s), cx);
                }
            })));
        page(
            if form.id.is_empty() { "New source".to_owned() } else { form.name.clone() },
            actions,
            v_flex()
                .gap_6()
                .children(typed.err().filter(|_| !empty).map(|e| h_flex().gap_2().text_sm().text_color(t.danger).child(icon("circle-x").size_4()).child(e)))
                .child(card("Source", &t, vec![
                    tall("text-cursor-input", "Name", "", &t, field(name, "Source name")),
                    tall("link", "Address of the ISO file", "Put * where the version is || Put * where the version is, in folders and in the name. The highest version is taken, without betas. Empty if you download it yourself", &t, field(address, "ISO address")),
                    tall("shield-check", "File with its checksum", "The file with checksums, may be empty || Next to the ISO file. {file} stands for the name of the ISO file. May be empty, but then a damaged file is not noticed", &t, field(checksum, "Checksum file")),
                    tall("globe", "Web page", "To read about it, or to download it yourself", &t, field(web, "Web page")),
                    tall("tag", "What it installs", "Decides which instructions you get afterwards", &t, h_flex().gap_1().flex_wrap().children(kinds)),
                ]))
                .child(note("Shows that the file arrived whole || A checksum from the same server shows that the file arrived whole. It does not prove who made it.".into(), &t)),
            &t,
        )
    }

    pub fn leave_isos(&mut self) {
        self.isos.form = None;
    }
}

#[cfg(test)]
mod tests {
    use super::{Source, builtin, id_for, sources};
    use crate::template::KINDS;

    #[test]
    fn finds_files_put_there_by_hand() {
        let folder = std::env::temp_dir().join(format!("mm-isos-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["SERVER_EVAL_x64FRE_en-us.iso", "a.SERVER_EVAL_x64FRE_en-us.iso", "virtio-win-0.1.302.iso", "virtio-win-0.1.303.iso.part", "other.iso"] {
            std::fs::write(folder.join(name), "x").unwrap();
        }
        let found = super::in_folder(&folder, &builtin());
        std::fs::remove_dir_all(&folder).unwrap();
        let mut found: Vec<_> = found.iter().map(|(id, k)| (id.as_str(), k.release.as_str())).collect();
        found.sort();
        assert_eq!(found, [("virtio-win", "virtio-win-0.1.302.iso"), ("windows-server-2022", "SERVER_EVAL_x64FRE_en-us.iso")]);
    }

    #[test]
    fn what_came_along_is_complete_and_can_be_changed() {
        let all = builtin();
        for s in &all {
            assert!(KINDS.iter().any(|k| k.0 == s.os), "{}", s.name);
            assert!(s.page.starts_with("https://") && !s.about.is_empty(), "{}", s.name);
            assert!(s.address.is_empty() || crate::release::check(&s.address, true).is_ok(), "{}", s.name);
        }
        let own = Source { address: "https://mirror.example/debian-*.iso".into(), ..all[0].clone() };
        let new = Source { id: "mine".into(), ..Source::default() };
        let now = sources(&[own.clone(), new.clone()]);
        assert_eq!((now.len(), &now[0], now.last()), (all.len() + 1, &own, Some(&new)));
        assert_eq!((id_for("Debian", &all), id_for(" My OS! ", &all)), ("debian-2".into(), "my-os".into()));
    }
}
