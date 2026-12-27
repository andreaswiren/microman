//! The question before something is removed. The user types a code that was
//! made for this one question, so that a click too many removes nothing.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use crate::Microman;
use crate::passkey::random;

type Run = Box<dyn FnOnce(&mut Microman, &mut Window, &mut Context<Microman>)>;

pub struct Sure {
    app: Entity<Microman>,
    text: String,
    yes: &'static str,
    code: String,
    field: Entity<InputState>,
    run: Option<Run>,
    _typed: Subscription,
}

fn new_code() -> String {
    // Known in tests, which cannot read it from the screen.
    if cfg!(feature = "driver") && let Ok(code) = std::env::var("MICROMAN_TEST_CODE") {
        return code;
    }
    format!("{:04}", u64::from_le_bytes(random()) % 10_000)
}

/// Asks, and runs `run` once the code is typed. `yes` is the button's label.
pub fn sure(app: Entity<Microman>, title: String, text: impl Into<String>, yes: &'static str, window: &mut Window, cx: &mut App, run: impl FnOnce(&mut Microman, &mut Window, &mut Context<Microman>) + 'static) {
    question(app, title, text, yes, new_code(), window, cx, run);
}

/// The same for what removes nothing, without a code.
pub fn ask_first(app: Entity<Microman>, title: String, text: impl Into<String>, yes: &'static str, window: &mut Window, cx: &mut App, run: impl FnOnce(&mut Microman, &mut Window, &mut Context<Microman>) + 'static) {
    question(app, title, text, yes, String::new(), window, cx, run);
}

#[allow(clippy::too_many_arguments)]
fn question(app: Entity<Microman>, title: String, text: impl Into<String>, yes: &'static str, code: String, window: &mut Window, cx: &mut App, run: impl FnOnce(&mut Microman, &mut Window, &mut Context<Microman>) + 'static) {
    let (text, run) = (text.into(), Box::new(run));
    // The menu or button that asked is still being drawn.
    window.defer(cx, move |window, cx| {
        let form = cx.new(|cx| {
            let digits = |s: &str, _: &mut App| s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit());
            let field = cx.new(|cx| InputState::new(window, cx).validate(digits));
            let _typed = cx.subscribe_in(&field, window, |this: &mut Sure, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.done(window, cx);
                }
                cx.notify();
            });
            Sure { app, text, yes, code, field, run: Some(run), _typed }
        });
        let shown = form.clone();
        window.open_dialog(cx, move |dialog, _, _| dialog.title(title.clone()).w(px(420.)).on_ok(|_, _, _| false).child(shown.clone()));
        if !form.read(cx).code.is_empty() {
            form.read(cx).field.clone().update(cx, |f, cx| f.focus(window, cx));
        }
    });
}

impl Sure {
    fn right(&self, cx: &App) -> bool {
        self.field.read(cx).value().as_ref() == self.code
    }

    fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.right(cx) {
            return;
        }
        let Some(run) = self.run.take() else { return };
        let app = self.app.clone();
        window.close_dialog(cx);
        window.defer(cx, move |window, cx| app.update(cx, |app, cx| run(app, window, cx)));
    }
}

impl Render for Sure {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (muted, mono) = (cx.theme().muted_foreground, cx.theme().mono_font_family.clone());
        let (coded, yes) = (!self.code.is_empty(), Button::new("sure-yes").label(self.yes).accessibility_label(format!("Confirm {}", self.yes)).disabled(!self.right(cx)));
        v_flex()
            .gap_4()
            .text_sm()
            .child(div().text_color(muted).child(self.text.clone()))
            .children(coded.then(|| {
                h_flex()
                    .gap_3()
                    .child("Type")
                    .child(div().font_family(mono).text_xl().font_weight(FontWeight::SEMIBOLD).child(self.code.clone()))
                    .child("to confirm")
                    .child(div().w(px(110.)).child(Input::new(&self.field).aria_label("Confirmation code")))
            }))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(Button::new("sure-no").label("Cancel").accessibility_label(if coded { "Keep it" } else { "Cancel" }).on_click(|_, window, cx| window.close_dialog(cx)))
                    .child((if coded { yes.danger() } else { yes.primary() }).on_click(cx.listener(|this, _, window, cx| this.done(window, cx)))),
            )
    }
}
