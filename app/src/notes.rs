//! Notes, in the same encrypted store as the credentials, so one passkey, PIN
//! or recovery key opens both.
//!
//! Each note, picture and document is a file of its own under a name that says
//! nothing. Only their number, size and time can be seen from outside.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::sure::sure;
use crate::chip::Secret;
use crate::credentials::STORE;
use crate::disk::{Key, derive};
use crate::markdown::{self, FILES, Kind, is_picture};
use crate::passkey::random;
use crate::writer::{self, Writer};
use crate::{Microman, Page, icon, note, page, seen};

pub const FOLDER: &str = "notes";
const HEAD: &[u8] = b"Notes 1\n";
const NOTE: &str = "note";
/// The names of folders, as some may be empty.
const LIST: &str = "folders.list";
/// The whole file is in memory while it is encrypted.
const LARGEST: u64 = 200 << 20;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    #[serde(skip)]
    pub id: String,
    pub title: String,
    /// Such as "Work/Servers". Empty: at the top.
    pub folder: String,
    /// The VM that it is about, by name.
    pub vm: String,
    /// When it was changed, in seconds since 1970.
    pub changed: i64,
    pub text: String,
}

// ---- the files

/// The place of the notes, and the key to them while the store is unlocked.
#[derive(Clone)]
pub struct Shelf {
    folder: PathBuf,
    key: Arc<LessSafeKey>,
}

impl Shelf {
    pub fn new(store: &Path, key: &Key) -> Self {
        let secret: Secret = derive(&key.0[..], b"", "notes");
        Shelf { folder: store.join(FOLDER), key: Arc::new(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &secret[..]).expect("32 bytes"))) }
    }

    /// The name is sealed in, so that files cannot be exchanged unnoticed.
    fn put(&self, name: &str, plain: &[u8]) -> Result<()> {
        use std::io::Write as _;
        let nonce = random::<12>();
        let mut data = Zeroizing::new(plain.to_vec());
        let tag = self.key.seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::from([HEAD, name.as_bytes()].concat()), &mut data).ok().context("too large")?;
        std::fs::create_dir_all(&self.folder)?;
        let new = self.folder.join(format!("{name}.new"));
        let mut file = std::fs::File::create(&new)?;
        for part in [HEAD, &nonce[..], &data[..], tag.as_ref()] {
            file.write_all(part)?;
        }
        file.sync_all()?;
        drop(file);
        Ok(std::fs::rename(new, self.folder.join(name))?)
    }

    pub fn get(&self, name: &str) -> Result<Zeroizing<Vec<u8>>> {
        let mut data = Zeroizing::new(std::fs::read(self.folder.join(name))?);
        let start = HEAD.len() + 12;
        ensure!(data.starts_with(HEAD) && data.len() >= start, "a newer version made the file, or it is damaged");
        let nonce = Nonce::try_assume_unique_for_key(&data[HEAD.len()..start]).ok().context("damaged")?;
        let size = self.key.open_in_place(nonce, Aad::from([HEAD, name.as_bytes()].concat()), &mut data[start..]).ok().context("the file is damaged, or belongs to other keys")?.len();
        data.copy_within(start..start + size, 0);
        data.truncate(size);
        Ok(data)
    }

    /// The notes, and what is wrong with the rest.
    pub fn read(&self) -> (BTreeMap<String, Note>, BTreeSet<String>, Vec<String>) {
        let (mut notes, mut wrong) = (BTreeMap::new(), vec![]);
        for file in std::fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".note") else { continue };
            match self.load(id) {
                Ok(note) => drop(notes.insert(id.to_owned(), note)),
                Err(e) => wrong.push(format!("{name}: {e:#}")),
            }
        }
        let mut folders: BTreeSet<String> = self.get(LIST).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
        folders.extend(notes.values().map(|n| n.folder.clone()).filter(|f| !f.is_empty()));
        (notes, folders, wrong)
    }

    fn load(&self, id: &str) -> Result<Note> {
        Ok(Note { id: id.to_owned(), ..serde_json::from_slice(&self.get(&format!("{id}.{NOTE}"))?)? })
    }

    /// `known`: how it was when it was last read or written here. If another PC
    /// has changed it since, both are kept, and this gives the id of ours.
    pub fn save(&self, note: &Note, known: Option<&Note>) -> Result<String> {
        let theirs = self.load(&note.id).ok();
        let id = if theirs.is_some() && theirs.as_ref() != known { new_id() } else { note.id.clone() };
        self.put(&format!("{id}.{NOTE}"), &Zeroizing::new(serde_json::to_vec(note)?))?;
        Ok(id)
    }

    /// A picture or document. Gives where the note finds it.
    pub fn add(&self, name: &str, data: &[u8]) -> Result<String> {
        let end: String = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).filter(|e| e.len() < 9 && e.bytes().all(|b| b.is_ascii_alphanumeric()) && e != NOTE).unwrap_or("bin".into());
        let file = format!("{}.{end}", new_id());
        self.put(&file, data)?;
        Ok(format!("{FILES}{file}"))
    }

    pub fn file(&self, at: &str) -> Result<Zeroizing<Vec<u8>>> {
        self.get(at.strip_prefix(FILES).context("not a file of a note")?)
    }

    fn remove(&self, name: &str) {
        let _ = std::fs::remove_file(self.folder.join(name));
    }

    /// As ordinary Markdown files, readable by everyone.
    pub fn export(&self, notes: &BTreeMap<String, Note>, to: &Path) -> Result<usize> {
        let clean = |s: &str| {
            let s: String = s.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).take(80).collect();
            let s = s.trim().trim_end_matches('.').to_owned();
            if s.is_empty() { "Untitled".into() } else { s }
        };
        for n in notes.values() {
            let folder = n.folder.split('/').filter(|p| !p.is_empty()).fold(to.to_owned(), |to, p| to.join(clean(p)));
            std::fs::create_dir_all(&folder)?;
            let title = clean(&n.title);
            let free = (1..).map(|i| folder.join(if i == 1 { format!("{title}.md") } else { format!("{title} {i}.md") })).find(|p| !p.exists()).context("no free name")?;
            for at in files_in(&n.text) {
                std::fs::create_dir_all(folder.join(FILES))?;
                std::fs::write(folder.join(&at), self.file(&at)?)?;
            }
            std::fs::write(free, &n.text)?;
        }
        Ok(notes.len())
    }
}

fn new_id() -> String {
    random::<12>().iter().map(|b| format!("{b:02x}")).collect()
}

fn files_in(text: &str) -> Vec<String> {
    markdown::read(text).into_iter().filter(|l| l.kind == Kind::File).map(|l| l.extra).collect()
}

/// "a / b//" becomes "a/b".
fn tidy(folder: &str) -> String {
    folder.split(['/', '\\']).map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/")
}

/// `folder` after `from` was renamed to `to`.
fn renamed(folder: &str, from: &str, to: &str) -> String {
    match folder.strip_prefix(from) {
        Some("") => to.to_owned(),
        Some(rest) if rest.starts_with('/') => tidy(&format!("{to}{rest}")),
        _ => folder.to_owned(),
    }
}

// ---- in the app

struct Open {
    id: String,
    /// How it is on disk. None: it was never saved.
    known: Option<Note>,
    dirty: bool,
}

pub struct Notes {
    shelf: Option<Shelf>,
    all: BTreeMap<String, Note>,
    folders: BTreeSet<String>,
    error: String,
    open: Option<Open>,
    writer: Entity<Writer>,
    title: Entity<InputState>,
    place: Entity<InputState>,
    search: Entity<InputState>,
    /// The folder that gets a name now. An empty one is new.
    naming: Option<String>,
    name: Entity<InputState>,
    folded: BTreeSet<String>,
    /// Being filled by the app, not by the user.
    filling: bool,
    saving: Option<Task<()>>,
}

impl Notes {
    pub fn new(window: &mut Window, cx: &mut Context<Microman>) -> (Self, Vec<Subscription>) {
        let field = |hint: &'static str, window: &mut Window, cx: &mut Context<Microman>| cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let (title, place) = (field("Title", window, cx), field("Folder, such as Work/Servers", window, cx));
        let (search, name) = (field("Search notes", window, cx), field("Name of the folder", window, cx));
        let writer = cx.new(|cx| Writer::new(window, cx));
        let follow = vec![
            cx.subscribe_in(&writer, window, |this, _, e: &writer::Event, window, cx| this.note_event(e, window, cx)),
            cx.subscribe(&title, |this, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) && !this.notes.filling {
                    this.note_changed(cx);
                }
            }),
            cx.subscribe(&place, |this, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::PressEnter { .. } | InputEvent::Blur) && !this.notes.filling {
                    this.move_note(cx);
                }
            }),
            cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(&name, |this, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::PressEnter { .. }) {
                    this.name_folder(cx);
                }
            }),
        ];
        let this = Notes { shelf: None, all: BTreeMap::new(), folders: BTreeSet::new(), error: String::new(), open: None, writer, title, place, search, naming: None, name, folded: BTreeSet::new(), filling: false, saving: None };
        (this, follow)
    }
}

impl Microman {
    /// The store was unlocked or locked. Its key may be gone already, but not ours.
    pub fn follow_notes(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.locks.key(STORE) {
            let shelf = Shelf::new(&self.settings.credential_folder, key);
            let (all, folders, wrong) = shelf.read();
            let n = &mut self.notes;
            (n.all, n.folders, n.shelf) = (all, folders, Some(shelf));
            n.error = if wrong.is_empty() { String::new() } else { format!("Some notes cannot be read. {}", wrong.join(". ")) };
        } else {
            self.save_note(cx);
            self.close_note(cx);
            let n = &mut self.notes;
            (n.all, n.folders, n.shelf, n.naming) = (BTreeMap::new(), BTreeSet::new(), None, None);
        }
        cx.notify();
    }

    fn note_changed(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.notes.open else { return };
        open.dirty = true;
        self.notes.saving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(900)).await;
            let _ = this.update(cx, |this, cx| this.save_note(cx));
        }));
        cx.notify();
    }

    pub fn save_note(&mut self, cx: &mut Context<Self>) {
        let n = &mut self.notes;
        let (Some(open), Some(shelf)) = (&mut n.open, &n.shelf) else { return };
        if !open.dirty {
            return;
        }
        let Some(old) = n.all.get(&open.id) else { return };
        let title = n.title.read(cx).value().trim().to_owned();
        let note = Note { title, changed: chrono::Utc::now().timestamp(), text: markdown::write(&n.writer.read(cx).lines()), ..old.clone() };
        match shelf.save(&note, open.known.as_ref()) {
            Ok(id) => {
                open.dirty = false;
                n.error.clear();
                if id != note.id {
                    // The other one stays under its own id.
                    if let Ok(theirs) = shelf.load(&note.id) {
                        n.all.insert(note.id.clone(), theirs);
                    }
                    open.id = id.clone();
                    n.error = "This note was changed on another PC too. Both are kept".into();
                }
                let note = Note { id: id.clone(), ..note };
                open.known = Some(note.clone());
                n.all.insert(id, note);
            }
            // Tried again at the next change.
            Err(e) => n.error = format!("The note is not saved: {e:#}"),
        }
        cx.notify();
    }

    fn close_note(&mut self, cx: &mut Context<Self>) {
        self.save_note(cx);
        let n = &mut self.notes;
        let Some(open) = n.open.take() else { return };
        let used: Vec<_> = n.all.values().flat_map(|n| files_in(&n.text)).collect();
        // What was deleted from it, now that undo no longer brings it back.
        if !open.dirty && let Some(shelf) = &n.shelf {
            for at in n.writer.read(cx).all_files().iter().filter(|a| !used.contains(a)) {
                shelf.remove(at.trim_start_matches(FILES));
            }
        }
        n.writer.update(cx, |w, cx| w.load(vec![Default::default()], cx));
    }

    pub fn open_note(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.notes.open.as_ref().is_some_and(|o| o.id == id) {
            return;
        }
        self.close_note(cx);
        let n = &mut self.notes;
        let Some(note) = n.all.get(id).cloned() else { return };
        n.filling = true;
        n.title.update(cx, |f, cx| f.set_value(note.title.clone(), window, cx));
        n.place.update(cx, |f, cx| f.set_value(note.folder.clone(), window, cx));
        n.filling = false;
        n.writer.update(cx, |w, cx| w.load(markdown::read(&note.text), cx));
        for at in files_in(&note.text).into_iter().filter(|a| is_picture(a)) {
            self.show_picture(at, cx);
        }
        self.notes.open = Some(Open { id: id.to_owned(), known: Some(note), dirty: false });
        cx.notify();
    }

    fn show_picture(&mut self, at: String, cx: &mut Context<Self>) {
        let Some(shelf) = self.notes.shelf.clone() else { return };
        let work = cx.background_executor().spawn(async move { (shelf.file(&at), at) });
        cx.spawn(async move |this, cx| {
            let (data, at) = work.await;
            let _ = this.update(cx, |this, cx| {
                let format = data.ok().and_then(|d| Some((format_of(&d)?, d)));
                if let Some((format, data)) = format {
                    let picture = Arc::new(Image::from_bytes(format, data.to_vec()));
                    this.notes.writer.update(cx, |w, cx| {
                        w.pictures.insert(at, picture);
                        cx.notify();
                    });
                }
            });
        })
        .detach();
    }

    pub fn new_note(&mut self, folder: String, vm: String, window: &mut Window, cx: &mut Context<Self>) {
        self.close_note(cx);
        let note = Note { id: new_id(), folder, vm, changed: chrono::Utc::now().timestamp(), ..Note::default() };
        let id = note.id.clone();
        self.notes.all.insert(id.clone(), note);
        self.open_note(&id, window, cx);
        if let Some(open) = &mut self.notes.open {
            open.known = None;
        }
        self.notes.title.update(cx, |f, cx| f.focus(window, cx));
        self.note_changed(cx);
    }

    fn move_note(&mut self, cx: &mut Context<Self>) {
        let folder = tidy(&self.notes.place.read(cx).value());
        let n = &mut self.notes;
        let Some(note) = n.open.as_ref().and_then(|o| n.all.get_mut(&o.id)) else { return };
        if note.folder != folder {
            note.folder = folder.clone();
            if !folder.is_empty() {
                n.folders.insert(folder);
                self.save_folders();
            }
            self.note_changed(cx);
        }
    }

    fn note_vm(&mut self, vm: String, cx: &mut Context<Self>) {
        let n = &mut self.notes;
        if let Some(note) = n.open.as_ref().and_then(|o| n.all.get_mut(&o.id)) {
            note.vm = vm;
            self.note_changed(cx);
        }
    }

    fn save_folders(&mut self) {
        let n = &mut self.notes;
        if let Some(shelf) = &n.shelf && let Err(e) = serde_json::to_vec(&n.folders).map_err(Into::into).and_then(|d| shelf.put(LIST, &d)) {
            n.error = format!("The folders are not saved: {e:#}");
        }
    }

    /// Makes or renames a folder, with the name that was typed.
    fn name_folder(&mut self, cx: &mut Context<Self>) {
        let to = tidy(&self.notes.name.read(cx).value());
        let Some(from) = self.notes.naming.take() else { return };
        self.save_note(cx);
        if to.is_empty() || to == from {
            return cx.notify();
        }
        let n = &mut self.notes;
        if !from.is_empty() {
            n.folders = n.folders.iter().map(|f| renamed(f, &from, &to)).collect();
            let shelf = n.shelf.clone();
            for note in n.all.values_mut() {
                let new = renamed(&note.folder, &from, &to);
                if new != note.folder {
                    let known = note.clone();
                    note.folder = new;
                    if let Some(Err(e)) = shelf.as_ref().map(|s| s.save(note, Some(&known))) {
                        n.error = format!("A note was not moved: {e:#}");
                    }
                    if let Some(open) = n.open.as_mut().filter(|o| o.id == note.id) {
                        open.known = Some(note.clone());
                    }
                }
            }
        }
        n.folders.insert(to);
        self.save_folders();
        cx.notify();
    }

    /// A VM has another name now.
    pub fn rename_in_notes(&mut self, old: &str, new: &str, cx: &mut Context<Self>) {
        self.save_note(cx);
        let n = &mut self.notes;
        let shelf = n.shelf.clone();
        for note in n.all.values_mut().filter(|n| n.vm == old) {
            let known = note.clone();
            note.vm = new.to_owned();
            if let Some(Err(e)) = shelf.as_ref().map(|s| s.save(note, Some(&known))) {
                n.error = format!("A note still has the VM's old name: {e:#}");
            }
            if let Some(open) = n.open.as_mut().filter(|o| o.id == note.id) {
                open.known = Some(note.clone());
            }
        }
    }

    fn delete_folder(&mut self, folder: &str, cx: &mut Context<Self>) {
        self.notes.folders.remove(folder);
        self.save_folders();
        cx.notify();
    }

    fn ask_delete_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.notes.open.as_ref().map(|o| o.id.clone()) else { return };
        let title = self.note_title(&id, cx);
        sure(cx.entity(), format!("Delete {title}?"), "Its pictures and documents go too. It cannot be brought back.", "Delete note", window, cx, move |this, _, cx| {
            this.save_note(cx);
            let n = &mut this.notes;
            n.all.remove(&id);
            if let Some(shelf) = &n.shelf {
                shelf.remove(&format!("{id}.{NOTE}"));
            }
            this.close_note(cx);
            cx.notify();
        });
    }

    fn note_event(&mut self, e: &writer::Event, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            writer::Event::Changed => {
                // Pasted from another note.
                let missing: Vec<_> = {
                    let w = self.notes.writer.read(cx);
                    w.lines().into_iter().filter(|l| l.is_picture() && !w.pictures.contains_key(&l.extra)).map(|l| l.extra).collect()
                };
                missing.into_iter().for_each(|at| self.show_picture(at, cx));
                self.note_changed(cx);
            }
            writer::Event::Picture(format, data) => {
                let (name, data) = (format!("Screenshot {}", chrono::Local::now().format("%Y-%m-%d %H.%M")), data.clone());
                let end = format.mime_type().rsplit('/').next().unwrap_or("png").to_owned();
                self.add_files(vec![(format!("{name}.{end}"), Box::new(move || Ok(data)))], cx);
            }
            writer::Event::Files(paths) => {
                let files = paths.iter().filter_map(|p| {
                    let path = p.clone();
                    let read = move || {
                        let about = path.metadata()?;
                        ensure!(about.is_file(), "it is a folder");
                        ensure!(about.len() <= LARGEST, "it is larger than {} MB", LARGEST >> 20);
                        Ok(std::fs::read(&path)?)
                    };
                    Some((p.file_name()?.to_string_lossy().into_owned(), Box::new(read) as Box<dyn FnOnce() -> Result<Vec<u8>> + Send>))
                });
                self.add_files(files.collect(), cx);
            }
            writer::Event::ChooseFile => {
                let answer = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Add".into()) });
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = answer.await {
                        let _ = this.update_in(cx, |this, window, cx| this.note_event(&writer::Event::Files(paths), window, cx));
                    }
                })
                .detach();
            }
            writer::Event::Save(name, at) => {
                let (Some(shelf), at) = (self.notes.shelf.clone(), at.clone()) else { return };
                let answer = cx.prompt_for_new_path(&self.settings.main_folder, Some(name));
                cx.spawn(async move |this, cx| {
                    let Ok(Ok(Some(to))) = answer.await else { return };
                    let result = cx.background_executor().spawn(async move { shelf.file(&at).and_then(|d| Ok(std::fs::write(&to, d)?)) }).await;
                    let _ = this.update(cx, |this, cx| this.say(result.map_or_else(|e| format!("It was not saved: {e:#}"), |()| "Saved. The copy is not encrypted".into()), cx));
                })
                .detach();
            }
        }
    }

    /// Encrypts them, and puts them where the cursor is.
    #[allow(clippy::type_complexity)]
    fn add_files(&mut self, files: Vec<(String, Box<dyn FnOnce() -> Result<Vec<u8>> + Send>)>, cx: &mut Context<Self>) {
        let (Some(shelf), Some(id)) = (self.notes.shelf.clone(), self.notes.open.as_ref().map(|o| o.id.clone())) else { return };
        let work = cx.background_executor().spawn(async move {
            files.into_iter().map(|(name, read)| (read().and_then(|d| shelf.add(&name, &d)), name)).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                let here = this.notes.open.as_ref().is_some_and(|o| o.id == id);
                for (at, name) in done {
                    match at {
                        Ok(at) if here => this.notes.writer.update(cx, |w, cx| w.insert_file(&name, &at, cx)),
                        Ok(at) => {
                            if let Some(shelf) = &this.notes.shelf {
                                shelf.remove(at.trim_start_matches(FILES));
                            }
                        }
                        Err(e) => this.say(format!("{name} was not added: {e:#}"), cx),
                    }
                }
            });
        })
        .detach();
    }

    fn ask_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_note(cx);
        let answer = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Export here, not encrypted".into()) });
        let (shelf, all) = (self.notes.shelf.clone(), self.notes.all.clone());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let (Some(to), Some(shelf)) = (paths.into_iter().next(), shelf) else { return };
            let to = to.join("Notes");
            let result = cx.background_executor().spawn(async move { shelf.export(&all, &to).map(|n| (n, to)) }).await;
            let _ = this.update(cx, |this, cx| this.say(match result {
                Ok((n, to)) => format!("{n} notes are in {}, and are not encrypted there", to.display()),
                Err(e) => format!("The export stopped: {e:#}"),
            }, cx));
        })
        .detach();
    }

    // ---- the page

    fn note_title(&self, id: &str, cx: &App) -> String {
        let n = &self.notes;
        let title = match n.open.as_ref().filter(|o| o.id == id) {
            Some(_) => n.title.read(cx).value().trim().to_owned(),
            None => n.all.get(id).map(|n| n.title.clone()).unwrap_or_default(),
        };
        if title.is_empty() { "Untitled".into() } else { title }
    }

    fn note_row(&self, note: &Note, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (id, title) = (note.id.clone(), self.note_title(&note.id, cx));
        let on = self.notes.open.as_ref().is_some_and(|o| o.id == id);
        h_flex()
            .id(SharedString::from(format!("note-{id}")))
            .role(Role::Button)
            .aria_label(format!("Note {title}"))
            .relative()
            .children(seen(format!("Note {title}")))
            .pl(px(10. + 16. * depth as f32))
            .pr_2()
            .h(px(32.))
            .gap_2()
            .text_sm()
            .rounded(t.radius)
            .cursor_pointer()
            .when(on, |d| d.bg(t.sidebar_accent))
            .hover(|d| d.bg(t.list_hover))
            .child(icon("file-text").size_3p5().flex_none().text_color(if on { t.primary } else { t.muted_foreground }))
            .child(div().flex_1().min_w_0().truncate().child(title))
            .on_click(cx.listener(move |this, _, window, cx| this.open_note(&id, window, cx)))
            .into_any_element()
    }

    fn notes_folder(&self, folder: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let depth = folder.matches('/').count();
        let name = folder.rsplit('/').next().unwrap_or(folder).to_owned();
        let shut = self.notes.folded.contains(folder);
        let empty = !self.notes.all.values().any(|n| n.folder == folder || n.folder.starts_with(&format!("{folder}/"))) && !self.notes.folders.iter().any(|f| f.starts_with(&format!("{folder}/")));
        if self.notes.naming.as_deref() == Some(folder) {
            return div().p_1().child(Input::new(&self.notes.name).small().aria_label("Folder name")).into_any_element();
        }
        let own = folder.to_owned();
        let (add, app) = (own.clone(), cx.entity());
        let menu = Button::new(SharedString::from(format!("folder-menu-{folder}"))).icon(icon("ellipsis")).xsmall().ghost().accessibility_label(format!("Folder menu {name}")).dropdown_menu({
            let own = own.clone();
            move |menu, _, _| {
                let (rename, remove) = ((app.clone(), own.clone()), (app.clone(), own.clone()));
                menu.item(PopupMenuItem::new("Rename").on_click(move |_, window, cx| rename.0.update(cx, |this, cx| this.ask_folder(Some(rename.1.clone()), window, cx))))
                    .item(PopupMenuItem::new("Delete empty folder").disabled(!empty).on_click(move |_, window, cx| {
                        let folder = remove.1.clone();
                        sure(remove.0.clone(), format!("Delete the folder {folder}?"), "It is empty.", "Delete folder", window, cx, move |this, _, cx| this.delete_folder(&folder, cx));
                    }))
            }
        });
        h_flex()
            .id(SharedString::from(format!("folder-{folder}")))
            .role(Role::Button)
            .aria_label(format!("Folder {name}"))
            .relative()
            .children(seen(format!("Folder {name}")))
            .pl(px(10. + 16. * depth as f32))
            .pr_1()
            .h(px(32.))
            .gap_2()
            .text_sm()
            .rounded(t.radius)
            .cursor_pointer()
            .hover(|d| d.bg(t.list_hover))
            .child(icon(if shut { "folder" } else { "folder-open" }).size_3p5().flex_none().text_color(t.muted_foreground))
            .child(div().flex_1().min_w_0().truncate().child(name.clone()))
            .child(Button::new(SharedString::from(format!("add-in-{folder}"))).icon(icon("plus")).xsmall().ghost().accessibility_label(format!("New note in {name}")).tooltip("New note here").on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.new_note(add.clone(), String::new(), window, cx);
            })))
            .child(menu)
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.notes.folded.remove(&own) {
                    this.notes.folded.insert(own.clone());
                }
                cx.notify();
            }))
            .into_any_element()
    }

    fn ask_folder(&mut self, folder: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let now = folder.unwrap_or_default();
        self.notes.name.update(cx, |f, cx| {
            f.set_value(now.clone(), window, cx);
            f.focus(window, cx);
        });
        self.notes.naming = Some(now);
        cx.notify();
    }

    /// Notes in their folders, then those about VMs.
    fn note_tree(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let search = self.notes.search.read(cx).value().trim().to_lowercase();
        let mut sorted: Vec<_> = self.notes.all.values().cloned().collect();
        sorted.sort_by_key(|n| (n.title.to_lowercase(), n.id.clone()));
        if !search.is_empty() {
            let has = |n: &&Note| search.split_whitespace().all(|w| [&n.title, &n.folder, &n.vm, &n.text].iter().any(|s| s.to_lowercase().contains(w)));
            return sorted.iter().filter(has).map(|n| self.note_row(n, 0, cx)).collect();
        }
        // Folders above others come with them.
        let mut folders = BTreeSet::new();
        for f in &self.notes.folders {
            folders.extend(f.match_indices('/').map(|(i, _)| f[..i].to_owned()).chain([f.clone()]));
        }
        let hidden = |f: &str| f.match_indices('/').any(|(i, _)| self.notes.folded.contains(&f[..i]));
        let mut out = vec![];
        for f in &folders {
            if hidden(f) {
                continue;
            }
            out.push(self.notes_folder(f, cx));
            if !self.notes.folded.contains(f) {
                out.extend(sorted.iter().filter(|n| n.folder == *f).map(|n| self.note_row(n, f.matches('/').count() + 1, cx)));
            }
        }
        out.extend(sorted.iter().filter(|n| n.folder.is_empty()).map(|n| self.note_row(n, 0, cx)));
        let mut vms: HashMap<&str, Vec<&Note>> = HashMap::new();
        for n in sorted.iter().filter(|n| !n.vm.is_empty()) {
            vms.entry(&n.vm).or_default().push(n);
        }
        let mut names: Vec<_> = vms.keys().copied().collect();
        names.sort_unstable();
        let muted = cx.theme().muted_foreground;
        for vm in names {
            out.push(h_flex().gap_2().px_2p5().pt_3().pb_1().text_xs().text_color(muted).child(icon("monitor").size_3()).child(vm.to_owned()).into_any_element());
            out.extend(vms[vm].iter().map(|n| self.note_row(n, 0, cx)));
        }
        out
    }

    fn note_editor(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let n = &self.notes;
        let Some(note) = n.open.as_ref().and_then(|o| n.all.get(&o.id)) else {
            return v_flex().flex_1().items_center().justify_center().gap_2().text_color(t.muted_foreground).child(icon("notebook-pen").size_8()).child(div().text_sm().child(if n.all.is_empty() { "No notes yet" } else { "Choose a note, or make a new one" }));
        };
        let app = cx.entity();
        let vms: Vec<_> = self.machines.iter().map(|m| m.vm.name.clone()).collect();
        let vm = Button::new("note-vm").small().ghost().icon(icon("monitor")).label(if note.vm.is_empty() { "No VM".to_owned() } else { note.vm.clone() }).accessibility_label("VM of the note").dropdown_menu(move |menu, _, _| {
            [String::new()].iter().chain(&vms).fold(menu, |menu, vm| {
                let (app, vm) = (app.clone(), vm.clone());
                menu.item(PopupMenuItem::new(if vm.is_empty() { "No VM".to_owned() } else { vm.clone() }).on_click(move |_, _, cx| app.update(cx, |this, cx| this.note_vm(vm.clone(), cx))))
            })
        });
        let saved = n.open.as_ref().is_some_and(|o| !o.dirty);
        v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                h_flex()
                    .gap_2()
                    .p_2()
                    .border_b_1()
                    .border_color(t.border)
                    .child(div().flex_1().min_w(px(120.)).child(Input::new(&n.title).appearance(false).aria_label("Note title")))
                    .child(div().text_xs().text_color(t.muted_foreground).child(if saved { "Saved" } else { "Saving" }))
                    .child(div().w(px(220.)).child(Input::new(&n.place).small().prefix(icon("folder").size_3p5().text_color(t.muted_foreground)).aria_label("Note folder")))
                    .child(vm)
                    .child(Button::new("delete-note").icon(icon("trash")).small().ghost().tooltip("Delete note").accessibility_label("Delete note").on_click(cx.listener(|this, _, window, cx| this.ask_delete_note(window, cx)))),
            )
            .child(div().flex_1().min_h_0().child(n.writer.clone()))
    }

    /// Shown instead of notes until the store is there and open.
    fn notes_closed(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.theme().clone();
        if !self.has_store() {
            let to = Button::new("make-store").label("Make the store").primary().on_click(cx.listener(|this, _, _, cx| this.go(Page::Credentials, cx)));
            return Some(v_flex().gap_4().child(note("Notes are kept encrypted || Notes are kept in the same encrypted store as your credentials. Make it once, with a passkey or PIN.".into(), &t)).child(h_flex().child(to)).into_any_element());
        }
        self.locked(STORE).then(|| self.lock_screen(&cx.entity(), STORE, cx).h(px(320.)).rounded(t.radius_lg).border_1().border_color(t.border).into_any_element())
    }

    pub fn notes_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        if let Some(closed) = self.notes_closed(cx) {
            return page("Notes", div(), v_flex().pt_1().child(closed), &t);
        }
        let n = &self.notes;
        let actions = h_flex()
            .gap_2()
            .child(Button::new("export-notes").label("Export").tooltip("As Markdown files, which are not encrypted").accessibility_label("Export notes").disabled(n.all.is_empty()).on_click(cx.listener(|this, _, window, cx| this.ask_export(window, cx))))
            .child(Button::new("lock-notes").icon(icon("lock")).tooltip("Lock notes and credentials").accessibility_label("Lock notes").on_click(cx.listener(|this, _, _, cx| this.lock(STORE, cx))))
            .child(Button::new("new-folder").label("New folder").icon(icon("folder-plus")).on_click(cx.listener(|this, _, window, cx| this.ask_folder(None, window, cx))))
            .child(Button::new("new-note").label("New note").icon(icon("plus")).primary().on_click(cx.listener(|this, _, window, cx| this.new_note(String::new(), String::new(), window, cx))));
        let naming = n.naming.as_deref() == Some("");
        let list = v_flex()
            .w(px(260.))
            .flex_none()
            .min_h_0()
            .border_r_1()
            .border_color(t.border)
            .child(div().p_2().child(Input::new(&n.search).small().prefix(icon("search").size_3p5().text_color(t.muted_foreground)).cleanable(true).aria_label("Search notes")))
            .when(naming, |d| d.child(div().px_2().pb_2().child(Input::new(&n.name).small().aria_label("Folder name"))))
            .child(div().flex_1().min_h_0().child(div().size_full().px_1().overflow_y_scrollbar().child(v_flex().pb_4().children(self.note_tree(cx)))));
        v_flex()
            .id("Notes")
            .size_full()
            .child(crate::header("Notes".into(), actions))
            .when(!n.error.is_empty(), |d| d.child(div().px_6().pb_2().text_sm().text_color(t.danger).child(n.error.clone())))
            .child(h_flex().items_stretch().flex_1().min_h_0().mx_6().mb_6().rounded(t.radius_lg).border_1().border_color(t.border).overflow_hidden().child(list).child(self.note_editor(cx)))
            .into_any_element()
    }

    /// The tab of a VM.
    pub fn vm_notes(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        if let Some(closed) = self.notes_closed(cx) {
            return v_flex().child(closed);
        }
        let vm = self.machines[i].vm.name.clone();
        let mut about: Vec<_> = self.notes.all.values().filter(|n| n.vm == vm).cloned().collect();
        about.sort_by_key(|n| (n.title.to_lowercase(), n.id.clone()));
        let open = self.notes.open.as_ref().is_some_and(|o| about.iter().any(|n| n.id == o.id));
        let rows: Vec<_> = about.iter().map(|n| self.note_row(n, 0, cx)).collect();
        let new = Button::new("new-vm-note").label("New note").icon(icon("plus")).small().accessibility_label("New note for the VM").on_click(cx.listener(move |this, _, window, cx| this.new_note(String::new(), vm.clone(), window, cx)));
        let list = v_flex().w(px(220.)).flex_none().p_2().gap_1().border_r_1().border_color(t.border).child(new).children(rows);
        let right = if open { self.note_editor(cx) } else { v_flex().flex_1().p_6().child(note("Encrypted, and also under Notes || Notes about this VM. They are encrypted, and also under Notes.".into(), &t)) };
        h_flex().items_stretch().h(px(600.)).rounded(t.radius_lg).border_1().border_color(t.border).overflow_hidden().child(list).child(right)
    }
}

fn format_of(data: &[u8]) -> Option<ImageFormat> {
    Some(match data {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [0xff, 0xd8, 0xff, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', b'8', ..] => ImageFormat::Gif,
        [b'B', b'M', ..] => ImageFormat::Bmp,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ImageFormat::Webp,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{FILES, Note, Shelf, files_in, renamed, tidy};
    use crate::disk::Key;
    use std::fs;

    #[test]
    fn notes_are_encrypted_kept_apart_and_exported() {
        let dir = std::env::temp_dir().join(format!("microman-notes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let shelf = Shelf::new(&dir, &Key([7; 32].into()));
        let at = shelf.add("Bild.PNG", b"secret picture").unwrap();
        assert!(at.starts_with(FILES) && at.ends_with(".png"));
        let note = Note { id: "one".into(), title: "Hemligt: a/b?".into(), folder: "Work/Servers".into(), vm: "PAW".into(), changed: 5, text: format!("# Hej\n\n![Bild]({at})\n") };
        assert_eq!(shelf.save(&note, None).unwrap(), "one");
        for file in fs::read_dir(dir.join("notes")).unwrap() {
            let data = String::from_utf8_lossy(&fs::read(file.unwrap().path()).unwrap()).into_owned();
            assert!(!data.contains("secret") && !data.contains("Hemligt") && !data.contains("PAW"));
        }
        // Another PC changed it: both stay.
        let theirs = Note { text: "theirs".into(), ..note.clone() };
        assert_eq!(shelf.save(&theirs, Some(&note)).unwrap(), "one");
        let ours = Note { text: "ours".into(), ..note.clone() };
        let id = shelf.save(&ours, Some(&note)).unwrap();
        let (all, folders, wrong) = shelf.read();
        assert!(id != "one" && all["one"].text == "theirs" && all[&id].text == "ours" && wrong.is_empty());
        assert_eq!(folders.into_iter().collect::<Vec<_>>(), ["Work/Servers"]);
        // Files that change places, other keys and damage are noticed.
        fs::copy(dir.join("notes/one.note"), dir.join("notes/two.note")).unwrap();
        assert_eq!(shelf.read().2.len(), 1);
        assert_eq!(Shelf::new(&dir, &Key([8; 32].into())).read().2.len(), 3);
        let out = dir.join("out");
        shelf.export(&[("one".to_owned(), note.clone())].into(), &out).unwrap();
        assert_eq!(fs::read_to_string(out.join("Work/Servers/Hemligt_ a_b_.md")).unwrap(), note.text);
        assert_eq!(fs::read(out.join("Work/Servers").join(&files_in(&note.text)[0])).unwrap(), b"secret picture");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folders_are_renamed_with_what_is_in_them() {
        assert_eq!(tidy(" a /b\\ c//"), "a/b/c");
        assert_eq!((renamed("a/b", "a", "x/y"), renamed("ab", "a", "x"), renamed("a", "a", "x")), ("x/y/b".into(), "ab".into(), "x".into()));
    }
}
