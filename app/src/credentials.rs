//! The credential store: user names, passwords and SSH keys in one encrypted file.
//!
//! It opens like a protected VM, with a passkey, PIN or recovery key (see
//! `vault`). Nothing is written before it is encrypted, so it may lie in a
//! folder that an online service copies.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::chip::Secret;
use crate::disk::{Key, derive};
use crate::look::{card, row, tall};
use crate::online::Online;
use crate::notes::FOLDER as NOTES;
use crate::passkey::random;
use crate::{Microman, brand, icon, note, page, ssh, vault};

/// Its name among the locks. No VM may have it.
pub const STORE: &str = "the credential store";
const FILE: &str = "credentials.dat";
const HEAD: &[u8] = b"Credentials 1\n";
/// Larger is not a key.
const LONGEST_KEY: u64 = 64 << 10;

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Credential {
    pub id: String,
    pub name: String,
    pub user: String,
    pub password: Zeroizing<String>,
    pub private_key: Zeroizing<String>,
    pub passphrase: Zeroizing<String>,
    pub public_key: String,
}

impl Credential {
    pub fn login(&self) -> ssh::Login {
        ssh::Login { user: self.user.clone(), password: self.password.clone(), private_key: self.private_key.clone(), passphrase: self.passphrase.clone() }
    }

    fn about(&self) -> String {
        let has = [(!self.user.is_empty()).then(|| self.user.clone()), (!self.password.is_empty()).then(|| "password".into()), (!self.private_key.is_empty()).then(|| "SSH key".into())];
        has.into_iter().flatten().collect::<Vec<String>>().join(", ")
    }
}

// ---- the file

fn file_key(key: &Key) -> LessSafeKey {
    let secret: Secret = derive(&key.0[..], b"", "credentials");
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &secret[..]).expect("32 bytes"))
}

fn seal(all: &[Credential], key: &Key) -> Result<Vec<u8>> {
    let nonce = random::<12>();
    let mut plain = Zeroizing::new(serde_json::to_vec(all)?);
    let tag = file_key(key).seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::from(HEAD), &mut plain).ok().context("too large")?;
    // In place, so what is left in `plain` is encrypted too.
    Ok([HEAD, &nonce[..], &plain[..], tag.as_ref()].concat())
}

fn unseal(data: &[u8], key: &Key) -> Result<Vec<Credential>> {
    let rest = data.strip_prefix(HEAD).context("a newer version made the file, or it is damaged")?;
    let (nonce, rest) = rest.split_at_checked(12).context("the file is damaged")?;
    let mut data = Zeroizing::new(rest.to_vec());
    let plain = file_key(key).open_in_place(Nonce::try_assume_unique_for_key(nonce).ok().context("damaged")?, Aad::from(HEAD), &mut data);
    Ok(serde_json::from_slice(plain.ok().context("the file is damaged, or belongs to other keys")?)?)
}

fn read(folder: &Path, key: &Key) -> Result<Vec<Credential>> {
    match std::fs::read(folder.join(FILE)) {
        Ok(data) => unseal(&data, key),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}

/// Changes what is in the file now: another PC may have changed it too.
fn change(folder: &Path, key: &Key, f: impl FnOnce(&mut Vec<Credential>)) -> Result<Vec<Credential>> {
    use std::io::Write as _;
    let mut all = read(folder, key)?;
    f(&mut all);
    let new = folder.join(format!("{FILE}.new"));
    let mut file = std::fs::File::create(&new)?;
    file.write_all(&seal(&all, key)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(new, folder.join(FILE))?;
    Ok(all)
}

pub fn is_store(folder: &Path) -> bool {
    folder.join(vault::FILE).is_file()
}

/// To another folder. The old files go when the new ones are there.
fn transfer(from: &Path, to: &Path) -> Result<()> {
    ensure!(!is_store(to), "there is a credential store already");
    std::fs::create_dir_all(to)?;
    let mut files: Vec<_> = std::fs::read_dir(from.join(NOTES)).into_iter().flatten().flatten().map(|f| (f.path(), to.join(NOTES).join(f.file_name()))).collect();
    if !files.is_empty() {
        std::fs::create_dir_all(to.join(NOTES))?;
    }
    files.extend([FILE, vault::FILE].map(|f| (from.join(f), to.join(f))));
    // The keys go last: they make it a store.
    for (old, new) in files.iter().filter(|(old, _)| old.exists()) {
        std::fs::copy(old, new)?;
        ensure!(std::fs::read(old)? == std::fs::read(new)?, "the copy is not the same");
    }
    for (old, _) in files.iter().rev().filter(|(old, _)| old.exists()) {
        std::fs::remove_file(old)?;
    }
    let _ = std::fs::remove_dir(from.join(NOTES));
    let _ = std::fs::remove_dir(from); // only if it is empty
    Ok(())
}

// ---- in the app

struct Form {
    /// As it was, or a new one.
    credential: Credential,
    /// Name, user name, password, passphrase.
    fields: [Entity<InputState>; 4],
    error: String,
    /// Goes to this SSH connection when it is saved.
    connection: Option<String>,
    _changes: Vec<Subscription>,
}

#[derive(Default)]
pub struct Credentials {
    /// What is in the store, while it is unlocked.
    all: Vec<Credential>,
    error: String,
    form: Option<Form>,
    /// None: still looking.
    online: Option<Vec<Online>>,
    /// The store can be moved, and this shows where to.
    moving: bool,
}

impl Microman {
    pub fn has_store(&self) -> bool {
        self.locks.protected(STORE)
    }

    pub fn credentials(&self) -> &[Credential] {
        &self.credentials.all
    }

    pub fn credential(&self, id: &str) -> Option<&Credential> {
        self.credentials.all.iter().find(|c| c.id == id)
    }

    /// At the start, and after the folder was chosen.
    pub fn find_store(&mut self) {
        let folder = self.settings.credential_folder.clone();
        if !folder.as_os_str().is_empty() {
            self.locks.add(STORE, &folder);
        }
    }

    /// After it was locked or unlocked.
    pub fn follow_store(&mut self, cx: &mut Context<Self>) {
        self.follow_notes(cx);
        let s = &mut self.credentials;
        if let Some(key) = self.locks.key(STORE) {
            match read(&self.settings.credential_folder, key) {
                Ok(all) => (s.all, s.error) = (all, String::new()),
                Err(e) => (s.all, s.error) = (vec![], format!("The credentials cannot be read: {e:#}")),
            }
        } else {
            (s.all, s.form) = (vec![], None);
        }
        cx.notify();
    }

    fn change_store(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Vec<Credential>)) -> Result<()> {
        let key = self.locks.key(STORE).context("the credential store is locked")?;
        self.credentials.all = change(&self.settings.credential_folder, key, f)?;
        cx.notify();
        Ok(())
    }

    pub fn look_for_online(&mut self, cx: &mut Context<Self>) {
        let work = cx.background_executor().spawn(async { crate::online::folders() });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                this.credentials.online = Some(found);
                cx.notify();
            });
        })
        .detach();
    }

    /// Where a new store goes, or this one if it is being moved.
    fn use_store_folder(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_store() {
            let from = self.settings.credential_folder.clone();
            if from == folder {
                self.credentials.moving = false;
                return cx.notify();
            }
            if let Err(e) = transfer(&from, &folder) {
                return window.push_notification(format!("The credential store was not moved: {e:#}"), cx);
            }
            self.locks.moved(STORE, &folder);
            self.settings.credential_folder = folder.clone();
            self.follow_notes(cx);
            window.push_notification(format!("The credential store is in {} now", folder.display()), cx);
        }
        self.credentials.moving = false;
        self.settings.credential_folder = folder;
        self.save_settings(cx);
        self.find_store();
        cx.notify();
    }

    fn pick_store_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            // A folder that has a store is meant itself.
            let folder = if is_store(&folder) { folder } else { folder.join(format!("{} credentials", brand::NAME)) };
            let _ = this.update_in(cx, |this, window, cx| this.use_store_folder(folder, window, cx));
        })
        .detach();
    }

    // ---- one credential

    /// `connection`: the SSH connection it is for.
    pub fn open_credential(&mut self, credential: Credential, connection: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let texts = [(&credential.name, "Such as Server admin"), (&credential.user, ""), (&*credential.password, ""), (&*credential.passphrase, "")];
        let mut n = 0;
        let fields = texts.map(|(text, hint)| {
            n += 1;
            let secret = n > 2;
            cx.new(|cx| InputState::new(window, cx).masked(secret).placeholder(hint).default_value(text.clone()))
        });
        let _changes = fields.iter().map(|f| cx.subscribe(f, |_, _, _: &InputEvent, cx| cx.notify())).collect();
        fields[0].update(cx, |f, cx| f.focus(window, cx));
        self.credentials.form = Some(Form { credential, fields, error: String::new(), connection, _changes });
        self.go(crate::Page::Credentials, cx);
    }

    fn save_credential(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.credentials.form else { return };
        let [name, user, password, passphrase] = form.fields.each_ref().map(|f| Zeroizing::new(f.read(cx).value().to_string()));
        let mut c = form.credential.clone();
        (c.name, c.user, c.password, c.passphrase) = (name.trim().to_owned(), user.trim().to_owned(), password, passphrase);
        if !c.private_key.is_empty() {
            match ssh::public_key(&c.private_key, &c.passphrase) {
                Ok(public) => c.public_key = public,
                Err(e) => {
                    form.error = format!("{e:#}");
                    return cx.notify();
                }
            }
        }
        if c.id.is_empty() {
            c.id = u64::from_le_bytes(random()).to_string();
        }
        let (id, connection) = (c.id.clone(), form.connection.clone());
        let result = self.change_store(cx, |all| match all.iter_mut().find(|o| o.id == c.id) {
            Some(old) => *old = c,
            None => all.push(c),
        });
        if let Err(e) = result {
            if let Some(form) = &mut self.credentials.form {
                form.error = format!("It was not saved: {e:#}");
            }
            return cx.notify();
        }
        self.credentials.form = None;
        if let Some(connection) = connection {
            self.assign_credential(&connection, &id, cx);
        }
        cx.notify();
    }

    fn import_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Import".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let Some(file) = paths.into_iter().next() else { return };
            let read = || -> Result<Zeroizing<String>> {
                ensure!(file.metadata()?.len() <= LONGEST_KEY, "this is not a private key");
                Ok(Zeroizing::new(std::fs::read_to_string(&file).ok().context("this is not a private key")?))
            };
            let key = read();
            let _ = this.update_in(cx, |this, _, cx| {
                let Some(form) = &mut this.credentials.form else { return };
                match key {
                    Ok(key) => form.set_key(key, cx),
                    Err(e) => form.error = format!("{e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn ask_delete_credential(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.credential(&id).map(|c| c.name.clone()) else { return };
        let used: Vec<_> = self.settings.connections.iter().filter(|c| c.credential == id).map(|c| c.name.clone()).collect();
        let about = match &used[..] {
            [] => "It cannot be brought back.".to_owned(),
            names => format!("It cannot be brought back. {} will ask for a password instead.", names.join(", ")),
        };
        let app = cx.entity();
        window.defer(cx, move |window, cx| {
            window.open_alert_dialog(cx, move |alert, _, _| {
                let (app, id) = (app.clone(), id.clone());
                alert.title(format!("Delete {name}?")).description(about.clone()).confirm().ok_text("Delete credential").on_ok(move |_, window, cx| {
                    app.update(cx, |this, cx| {
                        if let Err(e) = this.change_store(cx, |all| all.retain(|c| c.id != id)) {
                            window.push_notification(format!("It was not deleted: {e:#}"), cx);
                        }
                    });
                    true
                })
            });
        });
    }

    // ---- the page

    fn store_places(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let sub = format!("{} credentials", brand::NAME);
        let own = crate::settings::data_folder().join("Credentials");
        let mut places = vec![("This PC only".to_owned(), "hard-drive", own, "Not copied anywhere. Back it up yourself.".to_owned())];
        for o in self.credentials.online.iter().flatten() {
            let about = format!("{} copies it to your other PCs. It only ever sees encrypted data.", o.name);
            places.push((o.name.clone(), "cloud", o.folder.join(&sub), about));
        }
        let moving = self.has_store();
        let mut rows: Vec<_> = places
            .into_iter()
            .map(|(name, image, folder, about)| {
                let here = self.settings.credential_folder == folder;
                let there = !here && is_store(&folder);
                let label = match () {
                    _ if here => "Chosen",
                    _ if there && !moving => "Open the store there",
                    _ if moving => "Move here",
                    _ => "Use this",
                };
                let path = folder.display().to_string();
                row(image, name.clone(), format!("{about}\n{path}"), &t).child(
                    Button::new(SharedString::from(format!("place-{path}")))
                        .label(label)
                        .small()
                        .disabled(here || there && moving)
                        .accessibility_label(format!("{label}: {name}"))
                        .on_click(cx.listener(move |this, _, window, cx| this.use_store_folder(folder.clone(), window, cx))),
                )
            })
            .collect();
        rows.push(row("folder", "Another folder", "Or a folder that has a store already", &t).child(Button::new("place-other").label("Choose").small().accessibility_label("Choose another folder").on_click(cx.listener(|this, _, window, cx| this.pick_store_folder(window, cx)))));
        v_flex()
            .gap_2()
            .child(card(if moving { "Move the store" } else { "Where to keep it" }, &t, rows))
            .when(self.credentials.online.is_none(), |d| d.child(note("Looking for online folders...".into(), &t)))
    }

    pub fn credentials_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let s = &self.credentials;
        let body = v_flex().gap_6().pt_1();
        if !self.has_store() {
            let chosen = !self.settings.credential_folder.as_os_str().is_empty();
            let body = body
                .child(note("Encrypted, for logins, keys and notes || Keeps user names, passwords and SSH keys for your connections, and your notes. Everything is encrypted before it is written, and opens only with your passkey, PIN or recovery key.".into(), &t))
                .child(self.store_places(cx))
                .when(chosen, |d| {
                    let about = "A passkey on a phone or security key opens the store on every PC. A PIN works on this PC only. The recovery key, which you get next, works everywhere.";
                    d.child(card("How to open it", &t, vec![row("key-round", "Make the store", about, &t).children(self.store_protection(cx))]))
                });
            return page("Credentials", div(), body, &t);
        }
        if self.locked(STORE) {
            let screen = self.lock_screen(&cx.entity(), STORE, cx).h(px(320.)).rounded(t.radius_lg).border_1().border_color(t.border);
            return page("Credentials", div(), body.child(screen), &t);
        }
        if let Some(form) = &s.form {
            return self.credential_form(form, cx);
        }
        let list = s.all.iter().map(|c| {
            let (edit, delete) = (c.clone(), c.id.clone());
            let image = if c.private_key.is_empty() { "user-round" } else { "key-round" };
            row(image, c.name.clone(), c.about(), &t)
                .when(!c.password.is_empty(), |d| {
                    let password = c.password.clone();
                    d.child(Button::new(SharedString::from(format!("copy-{}", c.id))).label("Copy password").small().ghost().accessibility_label(format!("Copy password of {}", c.name)).on_click(cx.listener(move |_, _, window, cx| copy_secret(&password, window, cx))))
                })
                .child(Button::new(SharedString::from(format!("edit-{}", c.id))).label("Edit").small().accessibility_label(format!("Edit {}", c.name)).on_click(cx.listener(move |this, _, window, cx| this.open_credential(edit.clone(), None, window, cx))))
                .child(Button::new(SharedString::from(format!("delete-{}", c.id))).icon(icon("trash")).small().ghost().accessibility_label(format!("Delete {}", c.name)).tooltip("Delete").on_click(cx.listener(move |this, _, window, cx| this.ask_delete_credential(delete.clone(), window, cx))))
        });
        let list: Vec<_> = list.collect();
        let place = tall("folder", "Where it is", self.settings.credential_folder.display().to_string(), &t, div()).pb_0();
        let place = div().child(h_flex().child(place.flex_1().min_w_0()).child(div().pr_4().child(Button::new("move-store").label(if s.moving { "Cancel" } else { "Move" }).small().accessibility_label("Move the store").on_click(cx.listener(|this, _, _, cx| {
            this.credentials.moving = !this.credentials.moving;
            cx.notify();
        })))));
        let body = body
            .when(!s.error.is_empty(), |d| d.child(div().text_sm().text_color(t.danger).child(s.error.clone())))
            .map(|d| match list.is_empty() {
                true => d.child(note("Nothing here yet.".into(), &t)),
                false => d.child(card("Credentials", &t, list)),
            })
            .child(card("The store", &t, vec![place, tall("key-round", "Protection", "", &t, self.passkeys(STORE, cx))]))
            .when(s.moving, |d| d.child(self.store_places(cx)));
        let new = Button::new("new-credential").icon(icon("plus")).label("New credential").disabled(!s.error.is_empty()).on_click(cx.listener(|this, _, window, cx| this.open_credential(Credential::default(), None, window, cx)));
        page("Credentials", new, body, &t)
    }

    fn credential_form(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let [name, user, password, passphrase] = &form.fields;
        let wide = |field: &Entity<InputState>, label: &'static str| div().w(px(320.)).child(Input::new(field).aria_label(label));
        let hidden = |field: &Entity<InputState>, label: &'static str| div().w(px(320.)).child(Input::new(field).mask_toggle().aria_label(label));
        let has_key = !form.credential.private_key.is_empty();
        let public = form.credential.public_key.clone();
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label).small();
        let keys = h_flex()
            .gap_2()
            .flex_wrap()
            .child(button("new-key", "Make a new key").on_click(cx.listener(|this, _, _, cx| {
                let Some(form) = &mut this.credentials.form else { return };
                let name = form.fields[0].read(cx).value().trim().replace(char::is_whitespace, "-");
                match ssh::new_pair(if name.is_empty() { brand::ID } else { &name }) {
                    Ok((private, _)) => form.set_key(private, cx),
                    Err(e) => form.error = format!("{e:#}"),
                }
                cx.notify();
            })))
            .child(button("import-key", "Import a private key").on_click(cx.listener(|this, _, window, cx| this.import_key(window, cx))))
            .when(has_key, |d| {
                d.child(button("remove-key", "Remove the key").ghost().on_click(cx.listener(|this, _, _, cx| {
                    let Some(form) = &mut this.credentials.form else { return };
                    form.set_key(Default::default(), cx);
                    cx.notify();
                })))
            });
        let shown = public.clone();
        let public_part = v_flex()
            .gap_2()
            .child(div().p_3().rounded(t.radius).bg(t.background).font_family(t.mono_font_family.clone()).text_xs().whitespace_normal().child(public.clone()))
            .child(note(ssh::fingerprint(&public), &t))
            .child(h_flex().child(button("copy-public", "Copy public key").on_click(move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(shown.clone()));
                window.push_notification("The public key is on the clipboard", cx);
            })));
        let mut rows = vec![
            row("text-cursor-input", "Name", "", &t).child(wide(name, "Name")),
            row("user-round", "User name", "", &t).child(wide(user, "User name")),
            row("rectangle-ellipsis", "Password", "Leave it empty if a key is enough", &t).child(hidden(password, "Password")),
            tall("key-round", "SSH key", if has_key { "This credential has a private key" } else { "Safer than a password || A key is safer than a password. The server gets only the public part." }, &t, keys),
        ];
        if has_key {
            rows.push(row("rectangle-ellipsis", "Passphrase of the key", "Only if the imported key has one", &t).child(hidden(passphrase, "Passphrase")));
        }
        if !public.is_empty() {
            rows.push(tall("file-key", "Public key", "For ~/.ssh/authorized_keys on the server || Add this line to ~/.ssh/authorized_keys on the server", &t, public_part));
        }
        let empty = name.read(cx).value().trim().is_empty();
        let body = v_flex().gap_4().pt_1().child(card("", &t, rows)).when(!form.error.is_empty(), |d| d.child(div().text_sm().text_color(t.danger).child(form.error.clone())));
        let actions = h_flex()
            .gap_2()
            .child(Button::new("cancel-credential").label("Cancel").ghost().accessibility_label("Cancel credential").on_click(cx.listener(|this, _, _, cx| {
                this.credentials.form = None;
                cx.notify();
            })))
            .child(Button::new("save-credential").label("Save").primary().disabled(empty).accessibility_label("Save credential").on_click(cx.listener(|this, _, _, cx| this.save_credential(cx))));
        page(if form.credential.id.is_empty() { "New credential".to_owned() } else { form.credential.name.clone() }, actions, body, &t)
    }
}

impl Form {
    fn set_key(&mut self, key: Zeroizing<String>, cx: &App) {
        let passphrase = Zeroizing::new(self.fields[3].read(cx).value().to_string());
        let public = if key.is_empty() { Ok(String::new()) } else { ssh::public_key(&key, &passphrase) };
        self.credential.private_key = key;
        self.credential.public_key = public.as_ref().cloned().unwrap_or_default();
        self.error = public.err().map(|e| format!("{e:#}")).unwrap_or_default();
    }
}

/// VMs and the clipboard history do not get it, and it is gone after a while.
pub fn copy_secret(text: &str, window: &mut Window, cx: &mut Context<Microman>) {
    let copied = crate::clipboard::Clipboard::new().and_then(|c| c.write_secret(text));
    match copied {
        Err(e) => window.push_notification(format!("It was not copied: {e:#}"), cx),
        Ok(()) => {
            let sequence = crate::clipboard::sequence();
            window.push_notification("Copied for 30 seconds. VMs do not get it.", cx);
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(30)).await;
                if crate::clipboard::sequence() == sequence {
                    let _ = crate::clipboard::Clipboard::new().and_then(|c| c.clear());
                }
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Credential, FILE, change, is_store, read, transfer};
    use crate::disk::Key;
    use crate::vault::Vault;

    fn one(name: &str) -> Credential {
        Credential { id: name.into(), name: name.into(), password: "Hemligt åäö".to_owned().into(), ..Credential::default() }
    }

    #[test]
    fn nothing_readable_is_written_and_only_the_key_opens_it() {
        let dir = std::env::temp_dir().join(format!("credentials-{}", std::process::id()));
        let (vault, key, _) = Vault::new();
        vault.save(&dir).unwrap();
        assert!(is_store(&dir) && read(&dir, &key).unwrap().is_empty());
        change(&dir, &key, |all| all.push(one("server"))).unwrap();
        // As another PC would, in between.
        change(&dir, &key, |all| all.push(one("other"))).unwrap();
        assert_eq!(read(&dir, &key).unwrap().len(), 2);
        let file = dir.join(FILE);
        let data = std::fs::read(&file).unwrap();
        for word in ["server", "Hemligt", "password"] {
            assert!(!data.windows(word.len()).any(|w| w == word.as_bytes()), "{word}");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "nothing is left over");
        assert!(read(&dir, &Key::new()).is_err());

        let to = dir.join("moved");
        transfer(&dir, &to).unwrap();
        assert!(!is_store(&dir) && !file.exists() && read(&to, &key).unwrap()[0] == one("server"));

        let mut broken = data.clone();
        *broken.last_mut().unwrap() ^= 1;
        std::fs::write(to.join(FILE), broken).unwrap();
        // Damaged data is not overwritten with an empty list.
        assert!(change(&to, &key, |all| all.clear()).is_err() && std::fs::read(to.join(FILE)).unwrap().len() == data.len());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
