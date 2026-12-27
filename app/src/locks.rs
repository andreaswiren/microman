//! VMs that need a passkey or a PIN before the app shows them.
//!
//! The same passkey or PIN gives the key of the VM's disk, which is encrypted
//! (see `vault` and `disk`). The key is kept in memory while the VM is unlocked.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::sure::sure;
use crate::disk::{self, Key};
use crate::pin::{Pin, PinBox};
use crate::vault::{Opener, Recovery, Vault};
use crate::{Microman, Page, credentials, icon, note, page, passkey, recovery, vault};

struct Entry {
    folder: PathBuf,
    /// Or why it cannot be read. Then the VM stays locked.
    vault: Result<Vault, String>,
}

#[derive(Default)]
pub struct Locks {
    /// Of each protected VM.
    entries: BTreeMap<String, Entry>,
    /// Unlocked now, with their keys.
    open: HashMap<String, Key>,
    /// Disks that are being encrypted or decrypted, in percent.
    work: HashMap<String, Arc<AtomicU8>>,
    /// Windows is asking for a passkey.
    pub asking: bool,
}

impl Locks {
    #[cfg(test)]
    pub fn load(vms: impl Iterator<Item = (String, PathBuf)>) -> Self {
        let read = |(name, folder): (String, PathBuf)| {
            let vault = Vault::load(&folder).map_err(|e| format!("{e:#}")).transpose()?;
            Some((name, Entry { folder, vault }))
        };
        Locks { entries: vms.filter_map(read).collect(), ..Self::default() }
    }

    pub fn locked(&self, vm: &str) -> bool {
        // A remote desktop is behind the store that holds its login.
        let vm = if vm.starts_with(crate::rdpview::TILE) { credentials::STORE } else { vm };
        self.entries.get(vm).is_some_and(|e| e.vault.is_err()) || self.protected(vm) && !self.open.contains_key(vm)
    }

    pub fn any_open(&self) -> bool {
        !self.open.is_empty()
    }

    pub fn protected(&self, vm: &str) -> bool {
        self.entries.contains_key(vm)
    }

    /// Of the disk of an unlocked VM.
    pub fn key(&self, vm: &str) -> Option<&Key> {
        self.open.get(vm)
    }

    /// Its disk is being encrypted or decrypted.
    pub fn working(&self, vm: &str) -> bool {
        self.work.contains_key(vm)
    }

    /// A VM that was found or restored.
    pub fn add(&mut self, vm: &str, folder: &Path) {
        if let Some(vault) = Vault::load(folder).map_err(|e| format!("{e:#}")).transpose() {
            self.entries.insert(vm.to_owned(), Entry { folder: folder.to_owned(), vault });
        }
    }

    /// The VM's folder, with its keys, is somewhere else now.
    pub fn moved(&mut self, vm: &str, folder: &Path) {
        if let Some(entry) = self.entries.get_mut(vm) {
            entry.folder = folder.to_owned();
        }
    }

    pub fn renamed(&mut self, old: &str, new: &str, folder: &Path) {
        if let Some(entry) = self.entries.remove(old) {
            self.entries.insert(new.to_owned(), Entry { folder: folder.to_owned(), ..entry });
        }
        if let Some(key) = self.open.remove(old) {
            self.open.insert(new.to_owned(), key);
        }
    }

    fn vault(&self, vm: &str) -> Result<&Vault> {
        let entry = self.entries.get(vm).context("this VM is not protected any more")?;
        entry.vault.as_ref().map_err(|e| anyhow::anyhow!("the keys of {vm} cannot be read: {e}"))
    }

    /// Changes what opens a VM, and saves it. If that fails, nothing changes.
    fn change(&mut self, vm: &str, f: impl FnOnce(&mut Vault)) -> Result<()> {
        let mut new = self.vault(vm)?.clone();
        f(&mut new);
        let entry = self.entries.get_mut(vm).context("this VM is not protected any more")?;
        new.save(&entry.folder)?;
        entry.vault = Ok(new);
        Ok(())
    }
}

/// The disk files that belong to a VM alone, what is below first.
fn own_disks(folder: &Path, key: &Key) -> Result<Vec<PathBuf>> {
    let mut files = vec![folder.join("disk.qcow2")];
    files.extend(crate::drives::files(folder));
    if let Ok(entries) = std::fs::read_dir(folder.join("snapshots")) {
        files.extend(entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|e| e == "qcow2")));
    }
    let mut files: Vec<_> = files.into_iter().filter(|f| f.exists()).map(|f| Ok((disk::chain(&f, Some(key))?.len(), f))).collect::<Result<_>>()?;
    files.sort();
    Ok(files.into_iter().map(|(_, f)| f).collect())
}

/// Goes on where it stopped, if it was interrupted.
fn convert_disks(folder: &Path, key: &Key, encrypt: bool, percent: &AtomicU8) -> Result<()> {
    crate::tpm::convert(folder, key, encrypt)?;
    let files = own_disks(folder, key)?;
    let whole: u64 = files.iter().map(|f| f.metadata().map_or(0, |m| m.len())).sum();
    let mut before = 0;
    for file in files {
        let size = file.metadata()?.len();
        disk::convert(&file, key, encrypt, &|done, _| percent.store(((before + done.min(size)) * 100 / whole.max(1)) as u8, Ordering::Relaxed))
            .with_context(|| file.display().to_string())?;
        before += size;
    }
    Ok(())
}

/// What the passkey or PIN is asked for.
#[derive(Clone, Copy, PartialEq)]
pub enum Then {
    Unlock,
    AddPasskey,
    SetPin,
    NewRecovery,
    Remove,
}

/// A new way in, made with the key in `Draft`.
pub enum Slot {
    Passkey(Opener),
    Pin(Pin),
}

/// The VM's vault as it is, or a new one with its recovery key.
pub struct Draft {
    pub vault: Vault,
    pub key: Key,
    code: Option<Recovery>,
}

impl Microman {
    pub fn locked(&self, vm: &str) -> bool {
        self.locks.locked(vm)
    }

    /// Locks every protected VM, except those `keep` says are in use.
    pub fn lock_all(&mut self, keep: impl Fn(&str) -> bool, cx: &mut Context<Self>) {
        self.locks.open.retain(|vm, _| keep(vm));
        for (vm, live) in &self.live {
            if self.locks.locked(vm) {
                live.update(cx, |live, _| live.let_go());
            }
        }
        self.picked.retain(|vm| !self.locks.locked(vm));
        if self.locks.locked(credentials::STORE) {
            self.follow_store(cx);
        }
        self.keep_terminals(cx);
        // It would tell what is in the VM it copies.
        if self.locks.locked(&self.draft.clone_of) {
            self.draft = self.new_vm();
            if self.page == Page::New {
                self.page = Page::Overview;
            }
        }
        self.check(cx);
        cx.notify();
    }

    pub fn lock(&mut self, vm: &str, cx: &mut Context<Self>) {
        self.lock_all(|v| v != vm, cx);
    }

    /// A copy is encrypted with the same key, so the same passkeys and PIN open it.
    pub fn protect_copy(&mut self, from: &str, copy: &str, folder: PathBuf) -> Result<()> {
        if !self.locks.protected(from) {
            return Ok(());
        }
        let vault = self.locks.vault(from)?.clone();
        let key = self.locks.open.get(from).context("the VM is locked")?.clone();
        vault.save(&folder)?;
        self.locks.entries.insert(copy.to_owned(), Entry { folder, vault: Ok(vault) });
        self.locks.open.insert(copy.to_owned(), key);
        Ok(())
    }

    /// The VM was deleted, or is no longer encrypted.
    pub fn forget_lock(&mut self, vm: &str) {
        if let Some(entry) = self.locks.entries.remove(vm) {
            let _ = std::fs::remove_file(entry.folder.join(vault::FILE));
            let _ = std::fs::remove_dir(entry.folder); // only if it is empty
        }
        self.locks.open.remove(vm);
    }

    pub fn unlock(&mut self, vm: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(vm, Then::Unlock, window, cx);
    }

    /// Asks for the PIN if there is one. That dialog also offers the passkey.
    fn ask(&mut self, vm: &str, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        if self.locks.asking {
            return;
        }
        // The dialogs read the app, which is busy until this is done.
        let (app, name) = (cx.entity(), vm.to_owned());
        match self.locks.vault(vm) {
            Err(e) => window.push_notification(format!("{e:#}"), cx),
            Ok(v) if v.pin.is_some() => window.defer(cx, move |window, cx| PinBox::open(app, name, Some(then), window, cx)),
            Ok(v) if v.passkeys.is_empty() => window.defer(cx, move |window, cx| recovery::Ask::open(app, name, then, window, cx)),
            Ok(_) => self.ask_passkey(name, then, window, cx),
        }
    }

    pub fn has_passkey(&self, vm: &str) -> bool {
        self.locks.vault(vm).is_ok_and(|v| !v.passkeys.is_empty())
    }

    pub fn recover(&self, vm: &str, typed: &str) -> Option<Key> {
        self.locks.vault(vm).ok()?.recover(typed)
    }

    /// The PIN to compare with, or the seconds to wait. The try is counted, and
    /// without that there is no try.
    pub fn try_pin(&mut self, vm: &str) -> Result<Result<Pin, i64>> {
        let now = chrono::Utc::now().timestamp();
        let pin = self.locks.vault(vm)?.pin.clone().context("this VM has no PIN any more")?;
        if pin.wait(now) > 0 {
            return Ok(Err(pin.wait(now)));
        }
        self.change_pin(vm, |p| p.count(now))?;
        Ok(Ok(pin))
    }

    /// Returns the seconds until the next try.
    pub fn pin_result(&mut self, vm: &str, right: bool) -> i64 {
        if right {
            let _ = self.change_pin(vm, Pin::right);
            return 0;
        }
        let pin = self.locks.vault(vm).ok().and_then(|v| v.pin.as_ref());
        pin.map_or(0, |p| p.wait(chrono::Utc::now().timestamp()))
    }

    fn change_pin(&mut self, vm: &str, f: impl FnOnce(&mut Pin)) -> Result<()> {
        self.locks.change(vm, |v| v.pin.as_mut().map(f).unwrap_or_default())
    }

    /// What a new passkey or PIN is made with.
    pub fn draft_vault(&self, vm: &str) -> Result<Draft> {
        if self.locks.protected(vm) {
            let key = self.locks.open.get(vm).context("the VM is locked")?.clone();
            return Ok(Draft { vault: self.locks.vault(vm)?.clone(), key, code: None });
        }
        if vm == credentials::STORE {
            let (vault, key, code) = Vault::new();
            return Ok(Draft { vault, key, code: Some(code) });
        }
        // They could not read its disk any more.
        ensure!(self.clones(vm).is_empty(), "{vm} has clones that use its disk. Detach them first, or protect a VM before you clone it");
        let m = self.machine(vm).context("no such VM")?;
        ensure!(!m.running && m.busy.is_empty(), "shut down {vm} first, so its disk can be encrypted");
        let (vault, key, code) = Vault::new();
        Ok(Draft { vault, key, code: Some(code) })
    }

    /// Adds a new way in. The first one also encrypts the disk.
    pub fn keep(&mut self, vm: &str, draft: Draft, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        let what = if matches!(slot, Slot::Pin(_)) { "PIN" } else { "passkey" };
        let result = (|| {
            let mut vault = if draft.code.is_some() { draft.vault } else { self.locks.vault(vm)?.clone() };
            match slot {
                Slot::Passkey(opener) => vault.passkeys.push(opener),
                Slot::Pin(pin) => vault.pin = Some(pin),
            }
            let folder = match vm {
                credentials::STORE => self.settings.credential_folder.clone(),
                _ => self.place(&self.machine(vm).context("the VM is gone")?.vm),
            };
            ensure!(draft.code.is_none() || !self.locks.protected(vm), "{vm} was protected in the meantime");
            vault.save(&folder)?;
            self.locks.entries.insert(vm.to_owned(), Entry { folder, vault: Ok(vault) });
            Ok(())
        })();
        if let Err(e) = result {
            return window.push_notification(format!("The {what} could not be saved: {e:#}"), cx);
        }
        window.push_notification(format!("{vm} is protected by a {what}"), cx);
        if let Some(code) = draft.code {
            // The one who made it is still here.
            self.locks.open.insert(vm.to_owned(), draft.key);
            if vm == credentials::STORE {
                self.follow_store(cx);
            }
            let vm = vm.to_owned();
            window.defer(cx, move |window, cx| recovery::Show::open(vm, code, window, cx));
        }
        self.convert(vm, true, window, cx);
        cx.notify();
    }

    /// Encrypts or decrypts the disk in the background, if that is not done.
    fn convert(&mut self, vm: &str, encrypt: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(entry), Some(key)) = (self.locks.entries.get(vm), self.locks.open.get(vm)) else { return };
        if self.locks.work.contains_key(vm) {
            return;
        }
        let (folder, key, vm) = (entry.folder.clone(), key.clone(), vm.to_owned());
        // A running VM uses its disk. Then it is looked at the next time.
        if self.machine(&vm).is_none_or(|m| m.running || !m.busy.is_empty()) {
            if !encrypt {
                window.push_notification(format!("Shut down {vm} first, so its disk can be decrypted"), cx);
            }
            return;
        }
        let percent = Arc::new(AtomicU8::new(0));
        self.locks.work.insert(vm.clone(), percent.clone());
        let work = cx.background_executor().spawn(async move {
            let _held = crate::store::hold(&folder)?;
            convert_disks(&folder, &key, encrypt, &percent)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.locks.work.remove(&vm);
                match result {
                    Ok(()) if !encrypt => {
                        this.forget_lock(&vm);
                        window.push_notification(format!("{vm} is no longer protected or encrypted"), cx);
                    }
                    Ok(()) => {}
                    Err(e) if encrypt => window.push_notification(format!("The disk of {vm} is not encrypted yet: {e:#}. Unlock it again to go on."), cx),
                    Err(e) => window.push_notification(format!("{vm} stays protected: {e:#}"), cx),
                }
                this.look(&vm);
                this.check(cx);
                cx.notify();
            });
        })
        .detach();
        // Shows how far it is.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                let going = this.update(cx, |this, cx| {
                    cx.notify();
                    !this.locks.work.is_empty()
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// The right passkey, PIN or recovery key was given.
    pub fn proceed(&mut self, vm: String, then: Then, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        self.locks.open.insert(vm.clone(), key.clone());
        if vm == credentials::STORE {
            self.follow_store(cx);
            if let Some(connection) = self.connect_next.take() {
                self.connect(&connection, window, cx);
            }
        }
        match then {
            Then::Unlock => self.convert(&vm, true, window, cx),
            Then::AddPasskey | Then::SetPin => self.begin(vm, then, window, cx),
            Then::NewRecovery => {
                let mut code = None;
                match self.locks.change(&vm, |v| code = Some(v.new_recovery(&key))) {
                    Ok(()) => window.defer(cx, move |window, cx| recovery::Show::open(vm, code.expect("just made"), window, cx)),
                    Err(e) => window.push_notification(format!("{e:#}"), cx),
                }
            }
            Then::Remove => self.convert(&vm, false, window, cx),
        }
        self.check(cx);
        cx.notify();
    }

    /// Adds a passkey or PIN to a VM that is unlocked or unprotected.
    fn begin(&mut self, vm: String, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        match self.draft_vault(&vm) {
            Err(e) => window.push_notification(format!("{e:#}"), cx),
            Ok(draft) if then == Then::AddPasskey => self.make_passkey(vm, draft, window, cx),
            Ok(_) => {
                let app = cx.entity();
                window.defer(cx, move |window, cx| PinBox::open(app, vm, None, window, cx));
            }
        }
    }

    pub fn ask_passkey(&mut self, vm: String, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(vault) = self.locks.vault(&vm).cloned() else { return };
        let handle = crate::live::handle(window).unwrap_or_default();
        let work = move || {
            let passkeys: Vec<_> = vault.passkeys.iter().map(|p| p.passkey.clone()).collect();
            let answer = passkey::ask(handle, &passkeys, &vault.salt()?)?;
            answer.map(|(id, secret)| vault.open(&id, &secret)).transpose()
        };
        self.wait_for_windows(window, cx, work, move |this, key, window, cx| {
            if let Some(key) = key {
                this.proceed(vm, then, key, window, cx);
            }
            Ok(())
        });
    }

    fn make_passkey(&mut self, vm: String, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        let handle = crate::live::handle(window).unwrap_or_default();
        let name = vm.clone();
        let work = move || {
            let have: Vec<_> = draft.vault.passkeys.iter().map(|p| p.passkey.clone()).collect();
            let Some(made) = passkey::make(handle, &name, &have)? else { return Ok(None) };
            // Used once right away, which gives its secret and shows that it works.
            let Some((_, secret)) = passkey::ask(handle, std::slice::from_ref(&made), &draft.vault.salt()?)? else { return Ok(None) };
            let opener = draft.vault.opener(made, &secret, &draft.key);
            Ok(Some((draft, opener)))
        };
        self.wait_for_windows(window, cx, work, move |this, made, window, cx| {
            if let Some((draft, opener)) = made {
                this.keep(&vm, draft, Slot::Passkey(opener), window, cx);
            }
            Ok(())
        });
    }

    /// Windows' dialog blocks, so it gets a thread. One dialog at a time.
    fn wait_for_windows<T: Send + 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) -> Result<()> + 'static,
    ) {
        if self.locks.asking {
            return;
        }
        self.locks.asking = true;
        cx.notify();
        let (tell, told) = futures::channel::oneshot::channel();
        std::thread::spawn(move || drop(tell.send(work())));
        cx.spawn_in(window, async move |this, cx| {
            let result = told.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.locks.asking = false;
                let result = result.map_err(anyhow::Error::from).flatten();
                if let Err(e) = result.and_then(|r| done(this, r, window, cx)) {
                    window.push_notification(format!("{e:#}"), cx);
                }
                this.check(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // ---- what is shown

    /// In place of anything that belongs to a locked VM.
    pub fn lock_screen(&self, app: &Entity<Self>, vm: &str, cx: &App) -> Div {
        let t = cx.theme().clone();
        let vm = if vm.starts_with(crate::rdpview::TILE) { credentials::STORE } else { vm };
        let name = vm.to_owned();
        let app = app.clone();
        // The store is "the credential store", a VM is written as its owner did.
        let locked = if vm == crate::credentials::STORE { "The credential store is locked".to_owned() } else { format!("{vm} is locked") };
        let body = v_flex().size_full().items_center().justify_center().gap_3().bg(t.sidebar).text_color(t.foreground);
        let body = body.child(icon("key-round").size_6().text_color(t.muted_foreground));
        if let Some(Entry { folder, vault: Err(e) }) = self.locks.entries.get(vm) {
            return body
                .child(locked.clone())
                .child(note(format!("Its keys cannot be read: {e}. Put back {} from a backup.", folder.join(vault::FILE).display()), &t));
        }
        let (again, only_code) = (app.clone(), name.clone());
        body.child(locked.clone()).child(
            Button::new(SharedString::from(format!("unlock-{vm}")))
                .label("Unlock")
                .primary()
                .accessibility_label(format!("Unlock {vm}"))
                .disabled(self.locks.asking)
                .on_click(move |_, window, cx| app.update(cx, |this, cx| this.unlock(&name, window, cx))),
        )
        .child(
            Button::new(SharedString::from(format!("recover-{vm}")))
                .label("Use recovery key")
                .ghost()
                .small()
                .accessibility_label(format!("Use recovery key for {vm}"))
                .disabled(self.locks.asking)
                .on_click(move |_, window, cx| recovery::Ask::open(again.clone(), only_code.clone(), Then::Unlock, window, cx)),
        )
    }

    pub fn locked_page(&self, vm: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let screen = self.lock_screen(&cx.entity(), vm, cx).h(px(320.)).rounded(t.radius_lg).border_1().border_color(t.border);
        page(vm.to_owned(), div(), div().child(screen), &t)
    }

    /// The first passkey or PIN of a credential store.
    pub fn store_protection(&self, cx: &mut Context<Self>) -> [Button; 2] {
        [("store-passkey", "Use a passkey", Then::AddPasskey), ("store-pin", "Use a PIN", Then::SetPin)].map(|(id, label, then)| {
            Button::new(id).label(label).small().disabled(self.locks.asking).on_click(cx.listener(move |this, _, window, cx| this.begin(credentials::STORE.into(), then, window, cx)))
        })
    }

    /// Whether all of its disk is encrypted, in short and in full.
    pub fn sealed(&self, m: &crate::machines::Machine) -> (bool, &'static str, String) {
        let below = &m.vm.clone_of;
        match m.plain {
            _ if self.locks.working(&m.vm.name) => (false, "Being changed", "The disk is being encrypted or decrypted now".into()),
            (_, 0) => (false, "Unknown", "Its disk is not there yet".into()),
            (0, _) if !below.is_empty() && !self.machine(below).is_some_and(|b| self.sealed(b).0) => {
                (false, "Partly encrypted", format!("Its own disk is encrypted, but not what it shares with {below}. Detach it to encrypt that too"))
            }
            (0, 1) => (true, "Encrypted", "The whole disk (AES-256). Its settings, logs and shared folder are not".into()),
            (0, _) => (true, "Encrypted", "The whole disk and all snapshots (AES-256). Its settings, logs and shared folder are not".into()),
            (n, all) if n < all => (false, "Partly encrypted", format!("{n} of its {all} disk files are not encrypted")),
            _ => (false, "Not encrypted", "Anyone who can read this PC's drive can read its disk, unless Windows encrypts the drive. Protect it below".into()),
        }
    }

    pub fn seal(&self, sealed: bool, text: &'static str, t: &Theme) -> Div {
        let color = if sealed { t.success } else if text == "Partly encrypted" { t.warning } else { t.muted_foreground };
        h_flex().flex_none().relative().children(crate::seen(text)).gap_1p5().text_sm().text_color(color).child(icon(if sealed { "shield-check" } else { "shield-off" }).size_4()).child(text)
    }

    /// The lock part of a VM's page.
    pub fn passkeys(&self, vm: &str, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let protected = self.locks.protected(vm);
        if let Some(percent) = self.locks.work.get(vm) {
            let what = format!("Encrypting or decrypting the disk: {} %. Keep the PC on.", percent.load(Ordering::Relaxed));
            return v_flex().child(note(what, &t));
        }
        let (passkeys, pin) = self.locks.vault(vm).map_or((0, false), |v| (v.passkeys.len(), v.pin.is_some()));
        let button = |id: &'static str, label: &'static str, then: Then| {
            let vm = vm.to_owned();
            Button::new(id).label(label).small().disabled(self.locks.asking).on_click(cx.listener(move |this, _, window, cx| {
                if then == Then::Remove {
                    let vm = vm.clone();
                    let text = "Its disk is decrypted, and anyone who uses this PC can open it. Your passkeys, PIN and recovery key for it stop working.";
                    return sure(cx.entity(), format!("Remove the protection of {vm}?"), text, "Remove protection", window, cx, move |this, window, cx| this.ask(&vm, then, window, cx));
                }
                // Changing the protection needs what protects it now.
                if this.locks.protected(&vm) {
                    this.ask(&vm, then, window, cx);
                } else {
                    this.begin(vm.clone(), then, window, cx);
                }
            }))
        };
        let locked_by = match (passkeys, pin) {
            (0, false) if !protected => concat!("Anyone who opens ", env!("BRAND_NAME"), " on this PC can use this VM, and its disk is not encrypted.").into(),
            (0, false) => "Encrypted. Only the recovery key opens it.".into(),
            (0, true) => "Encrypted, and opened by a PIN on this PC only.".into(),
            (1, false) => "Encrypted, and opened by 1 passkey.".into(),
            (1, true) => "Encrypted, and opened by 1 passkey or a PIN.".into(),
            (n, false) => format!("Encrypted, and opened by any of {n} passkeys."),
            (n, true) => format!("Encrypted, and opened by any of {n} passkeys or a PIN."),
        };
        let below = self.machine(vm).map_or(String::new(), |m| m.vm.clone_of.clone());
        let shares = protected && !below.is_empty() && !self.locks.protected(&below);
        let name = vm.to_owned();
        let buttons = h_flex().gap_2().flex_wrap();
        let buttons = if protected {
            buttons
                .child(Button::new("lock-now").label("Lock now").small().on_click(cx.listener(move |this, _, _, cx| this.lock(&name, cx))))
                .child(button("passkey", if passkeys == 0 { "Add passkey" } else { "Add another passkey" }, Then::AddPasskey))
                .child(button("pin", if pin { "Change PIN" } else { "Add PIN" }, Then::SetPin))
                .child(button("recovery", "New recovery key", Then::NewRecovery))
                .when(vm != credentials::STORE, |d| d.child(button("unprotect", "Remove protection", Then::Remove).ghost()))
        } else {
            buttons.child(button("passkey", "Protect with a passkey", Then::AddPasskey)).child(button("pin", "Protect with a PIN", Then::SetPin))
        };
        v_flex()
            .gap_2()
            .child(note(locked_by, &t))
            .when(shares, |d| d.child(note(format!("What it shares with {below} is not encrypted || What it shares with {below} is not encrypted. Detach it to encrypt that too."), &t)))
            .child(buttons)
            .when(self.locks.asking, |d| d.child(note("Follow the steps in the Windows dialog || Follow the steps in the Windows dialog. A new passkey is asked for twice: to make it and to try it.".into(), &t)))
    }
}

#[cfg(test)]
mod tests {
    use super::{AtomicU8, Key, Locks, Vault, convert_disks, disk, vault};

    #[test]
    fn stays_locked_after_a_restart_and_when_a_file_is_damaged() {
        let dir = std::env::temp_dir().join(format!("locks-{}", std::process::id()));
        let load = || Locks::load(["a", "b"].map(|n| (n.to_string(), dir.join(n))).into_iter());
        assert!(!load().locked("a"));
        let (v, key, _) = Vault::new();
        v.save(&dir.join("a")).unwrap();
        let mut l = load();
        assert!(l.locked("a") && !l.locked("b"));
        l.open.insert("a".into(), key);
        assert!(!l.locked("a") && l.any_open());

        std::fs::write(dir.join("a").join(vault::FILE), "{").unwrap();
        let mut l = load();
        assert!(l.locked("a") && !l.locked("b"), "only the damaged one");
        // The damaged file is all there is, so it is not overwritten.
        assert!(l.change("a", |_| ()).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("a").join(vault::FILE)).unwrap(), "{");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// As after a power cut in the middle.
    #[test]
    fn a_half_done_vm_is_finished() {
        let dir = std::env::temp_dir().join(format!("half-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("snapshots")).unwrap();
        let mut image = vec![0; 200_000];
        image[..4].copy_from_slice(b"QFI\xfb");
        let files = [dir.join("disk.qcow2"), dir.join("snapshots/1.qcow2")];
        files.iter().for_each(|f| std::fs::write(f, &image).unwrap());
        let (key, percent) = (Key::new(), AtomicU8::new(0));
        disk::convert(&files[1], &key, true, &|_, _| ()).unwrap();
        std::fs::write(dir.join("disk.converting"), "half").unwrap();
        convert_disks(&dir, &key, true, &percent).unwrap();
        assert!(files.iter().all(|f| disk::is_encrypted(f).unwrap()));
        assert!(convert_disks(&dir, &Key::new(), false, &percent).is_err());
        convert_disks(&dir, &key, false, &percent).unwrap();
        assert!(files.iter().all(|f| std::fs::read(f).unwrap().starts_with(&image)));
        assert!(!dir.join("disk.converting").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
