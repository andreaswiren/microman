//! The recovery key: shown once, and asked for when all else is lost.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::locks::Then;
use crate::vault::Recovery;
use crate::{Microman, brand};

/// Shows a new recovery key. It is not kept, so this is the only time.
pub struct Show {
    vm: String,
    code: Recovery,
    saved: String,
}

impl Show {
    pub fn open(vm: String, code: Recovery, window: &mut Window, cx: &mut App) {
        let title = format!("Recovery key for {vm}");
        let form = cx.new(|_| Show { vm, code, saved: String::new() });
        window.open_dialog(cx, move |dialog, _, _| {
            // Not to be lost by a stray click or key.
            dialog.title(title.clone()).w(px(480.)).overlay_closable(false).keyboard(false).close_button(false).child(form.clone())
        });
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let text = format!(
            "{} recovery key\r\n\r\nFor:  {}\r\nKey:  {}\r\nMade: {}\r\n\r\nWhoever has this key and the files it is for can read them. Keep it away from this PC.\r\n",
            brand::NAME,
            self.vm,
            &self.code.0[..],
            chrono::Local::now().format("%Y-%m-%d %H:%M"),
        );
        let name = format!("{}_{}.txt", brand::NAME, chrono::Local::now().format("%Y-%m-%d_%H%M"));
        #[cfg(feature = "driver")]
        if let Some(to) = std::env::var_os("MICROMAN_TEST_RECOVERY") {
            std::fs::write(&to, &text).unwrap();
            self.saved = "Saved".into();
            return cx.notify();
        }
        let home = std::env::home_dir().unwrap_or_default();
        let answer = cx.prompt_for_new_path(&home, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(to))) = answer.await else { return };
            let saved = match std::fs::write(&to, text) {
                Ok(()) => format!("Saved as {}", to.display()),
                Err(e) => format!("It could not be saved: {e}"),
            };
            let _ = this.update(cx, |this, cx| {
                this.saved = saved;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Show {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let half = self.code.0.len() / 2;
        v_flex()
            .gap_3()
            .text_sm()
            .child("This opens it if you lose your passkey or PIN, or if this PC breaks. Without any of them, nobody can get what is in it back.")
            .child(
                v_flex()
                    .items_center()
                    .py_3()
                    .rounded(t.radius)
                    .bg(t.muted)
                    .font_family(t.mono_font_family.clone())
                    .text_base()
                    .child(self.code.0[..half].to_owned())
                    .child(self.code.0[half + 1..].to_owned()),
            )
            .child(div().text_color(t.muted_foreground).child("Write it down, or save it on a USB stick or in a password manager. It is not shown again."))
            .when(!self.saved.is_empty(), |d| d.child(div().text_color(t.muted_foreground).child(self.saved.clone())))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(Button::new("copy-recovery").label("Copy").icon(crate::icon("copy")).accessibility_label("Copy the recovery key").tooltip("For 30 seconds. VMs and the clipboard history do not get it").on_click(cx.listener(|this, _, window, cx| crate::credentials::copy_secret(&this.code.0, window, cx))))
                    .child(Button::new("save-recovery").label("Save to a file").on_click(cx.listener(|this, _, _, cx| this.save(cx))))
                    .child(Button::new("recovery-kept").label("I have kept it").primary().on_click(|_, window, cx| window.close_dialog(cx))),
            )
    }
}

/// Asks for the recovery key.
pub struct Ask {
    app: Entity<Microman>,
    vm: String,
    then: Then,
    field: Entity<InputState>,
    wrong: bool,
    _changes: Subscription,
}

impl Ask {
    pub fn open(app: Entity<Microman>, vm: String, then: Then, window: &mut Window, cx: &mut App) {
        let title = format!("Recovery key for {vm}");
        let form = cx.new(|cx| {
            let field = cx.new(|cx| InputState::new(window, cx).placeholder("XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX"));
            let _changes = cx.subscribe_in(&field, window, |this: &mut Self, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.done(window, cx);
                }
            });
            Ask { app, vm, then, field, wrong: false, _changes }
        });
        let shown = form.clone();
        window.open_dialog(cx, move |dialog, _, _| dialog.title(title.clone()).w(px(480.)).on_ok(|_, _, _| false).child(shown.clone()));
        form.read(cx).field.clone().update(cx, |f, cx| f.focus(window, cx));
    }

    fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.app.read(cx).recover(&self.vm, &self.field.read(cx).value());
        self.wrong = key.is_none();
        if let Some(key) = key {
            window.close_dialog(cx);
            let (vm, then) = (self.vm.clone(), self.then);
            self.app.update(cx, |app, cx| app.proceed(vm, then, key, window, cx));
        }
        cx.notify();
    }
}

impl Render for Ask {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        v_flex()
            .gap_3()
            .text_sm()
            .child(Input::new(&self.field).aria_label("Recovery key"))
            .when(self.wrong, |d| d.child(div().text_color(t.danger).child("This is not the right recovery key.")))
            .child(h_flex().justify_end().child(
                Button::new("recovery-ok").label("Continue").primary().on_click(cx.listener(|this, _, window, cx| this.done(window, cx))),
            ))
    }
}
