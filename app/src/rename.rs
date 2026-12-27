//! Gives a VM another name. The name is also that of its folder and backups.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::credentials::STORE;
use crate::machines::{backups_of, hostname, remove_link};
use crate::store::Saved;
use crate::terminals::LINUX;
use crate::{Microman, clone};

struct Ask {
    app: Entity<Microman>,
    name: String,
    field: Entity<InputState>,
    _typed: Subscription,
}

impl Ask {
    fn new_name(&self, cx: &App) -> Result<String, &'static str> {
        let new = self.field.read(cx).value().trim().to_owned();
        match self.app.read(cx).name_problem(&new, &self.name) {
            Some(why) => Err(why),
            None => Ok(new),
        }
    }

    fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(new) = self.new_name(cx) else { return };
        window.close_dialog(cx);
        let name = self.name.clone();
        self.app.update(cx, |app, cx| app.rename(&name, new, cx));
    }
}

impl Render for Ask {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let wrong = self.new_name(cx).err();
        let app = self.app.read(cx);
        let notes = app.has_store() && app.locked(STORE);
        v_flex()
            .gap_3()
            .text_sm()
            .child(Input::new(&self.field).aria_label("New name of the VM"))
            .children(wrong.map(|w| div().text_color(t.danger).child(w)))
            .when(notes, |d| d.child(div().text_color(t.muted_foreground).child("The credential store is locked, so notes about this VM keep its old name.")))
            .child(h_flex().justify_end().child(
                Button::new("rename").label("Rename").primary().accessibility_label("Give it this name").disabled(wrong.is_some()).on_click(cx.listener(|this, _, window, cx| this.done(window, cx))),
            ))
    }
}

impl Microman {
    /// Why it cannot have another name now.
    pub fn fixed_name(&self, name: &str) -> Option<&'static str> {
        let m = self.machine(name)?;
        match () {
            _ if name == LINUX => Some("The terminals use it by this name"),
            _ if m.running || !m.busy.is_empty() => Some("Shut down the VM first"),
            _ if !self.clones(name).is_empty() => Some("Its clones know it by this name"),
            _ => None,
        }
    }

    pub fn ask_rename(&self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity();
        // The menu or button that asked is still being drawn.
        window.defer(cx, move |window, cx| {
            let title = format!("Rename {name}");
            let form = cx.new(|cx| {
                let field = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));
                let _typed = cx.subscribe_in(&field, window, |this: &mut Ask, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.done(window, cx);
                    }
                    cx.notify();
                });
                Ask { app, name, field, _typed }
            });
            let shown = form.clone();
            window.open_dialog(cx, move |dialog, _, _| dialog.title(title.clone()).w(px(420.)).on_ok(|_, _, _| false).child(shown.clone()));
            form.read(cx).field.clone().update(cx, |f, cx| {
                f.focus(window, cx);
                f.select_all(window, cx);
            });
        });
    }

    pub fn rename(&mut self, name: &str, new: String, cx: &mut Context<Self>) {
        if new == name || self.locked(name) || self.fixed_name(name).is_some() || self.name_problem(&new, name).is_some() {
            return;
        }
        let Some(m) = self.machine(name) else { return };
        let to = self.folder_for(&m.vm).join(&new);
        let (backups, old, wanted, place) = (self.settings.backup_folder.clone(), name.to_owned(), new.clone(), to.clone());
        self.work(name, "Renaming it", cx, move |w| {
            // The same folder when only the size of letters changes.
            anyhow::ensure!(old.to_lowercase() == wanted.to_lowercase() || !place.exists(), "{} already exists", place.display());
            let below = clone::below(w.tool(), &w.place)?;
            remove_link(w);
            std::fs::rename(&w.place, &place)?;
            clone::rejoin(w.tool(), &place, &below)?;
            Saved::change(&place, |s| {
                s.vm.name.clone_from(&wanted);
                if !s.vm.is_iso() {
                    s.first.push(hostname(&wanted));
                }
            })?;
            for b in backups_of(&backups, &old) {
                let file = b.file.file_name().and_then(|n| n.to_str()?.strip_prefix(&*old).map(|rest| format!("{wanted}{rest}")));
                if let Some(file) = file.map(|f| backups.join(f)).filter(|f| !f.exists()) {
                    let _ = std::fs::rename(&b.file, file);
                }
            }
            Ok(())
        }, move |this, name, _, cx| {
            // It may have its new name although the last step failed.
            if to.join("vm.json").exists() {
                this.renamed(name, &new, &to, cx);
            }
        });
    }

    /// Everything else that knows the VM by its name.
    fn renamed(&mut self, old: &str, new: &str, place: &std::path::Path, cx: &mut Context<Self>) {
        let Some(m) = self.machines.iter_mut().find(|m| m.vm.name == old) else { return };
        let before = place.with_file_name(old);
        (m.vm.name, m.saved.vm.name) = (new.to_owned(), new.to_owned());
        self.locks.renamed(old, new, place);
        let key = crate::places::vm_key;
        if let Some(folder) = self.settings.placed.remove(&key(old)) {
            self.settings.placed.insert(key(new), folder);
        }
        let swap = |names: &mut dyn Iterator<Item = &mut String>| names.filter(|n| *n == old).for_each(|n| *n = new.to_owned());
        swap(&mut self.settings.passes.iter_mut().flat_map(|p| p.vms.iter_mut()));
        swap(&mut self.tiles.order.iter_mut().chain(&mut self.tiles.hidden).chain(&mut self.tiles.active).chain(&mut self.picked));
        swap(&mut self.tiles.zoom.iter_mut().map(|(n, _)| n).chain(self.tiles.console.iter_mut().map(|(n, _)| n)));
        if let Some(own) = &mut self.tiles.own {
            own.rename(&|n| (n == old).then(|| new.to_owned()));
        }
        swap(&mut self.events.iter_mut().map(|e| &mut e.vm));
        self.settings.other_vms.iter_mut().filter(|p| **p == before).for_each(|p| *p = place.to_owned());
        self.histories.remove(old);
        self.vm_login.of(None);
        self.rename_in_notes(old, new, cx);
        self.save_settings(cx);
        self.look(new);
        cx.notify();
    }
}
