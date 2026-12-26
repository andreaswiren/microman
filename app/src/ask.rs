//! A question that comes up by itself, while the user may be doing something
//! else. Typing or clicking on must not answer it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Answer {
    Yes,
    No,
    /// The extra button.
    Never,
}

pub struct Question {
    pub title: String,
    pub text: String,
    pub yes: &'static str,
    pub no: &'static str,
    pub never: Option<&'static str>,
}

/// `answer` is called once at most. The question can no longer be answered with yes when `over` is set.
pub fn ask(q: Question, over: Rc<Cell<bool>>, window: &mut Window, cx: &mut App, answer: impl FnOnce(Answer, &mut Window, &mut App) + 'static) {
    let shown = Instant::now();
    let answer = Rc::new(RefCell::new(Some(answer)));
    window.defer(cx, move |window, cx| {
        window.open_alert_dialog(cx, move |alert, _, _| {
            let early = move |e: &ClickEvent| shown.elapsed() < Duration::from_millis(if e.is_keyboard() { 2000 } else { 500 });
            let button = |id: &'static str, label: &'static str, what: Answer| {
                let answer = answer.clone();
                Button::new(id).label(label).on_click(move |e, window, cx| {
                    if early(e) {
                        return;
                    }
                    if let Some(answer) = answer.take() {
                        answer(what, window, cx);
                    }
                    window.close_dialog(cx);
                })
            };
            let (gone, closed) = (over.get(), answer.clone());
            let buttons = h_flex()
                .gap_2()
                .justify_end()
                .children(q.never.map(|label| button("never", label, Answer::Never).ghost()))
                .child(button("refuse", q.no, Answer::No))
                .child(button("allow", q.yes, Answer::Yes).primary().disabled(gone));
            let text = if gone { "This is over: it was not answered in time, or it was cancelled.".to_owned() } else { q.text.clone() };
            alert
                .title(q.title.clone())
                .description(div().max_h(px(300.)).id("asked").overflow_y_scroll().child(text))
                .footer(buttons)
                // Enter anywhere but on a button does nothing.
                .on_ok(|_, _, _| false)
                .on_cancel(move |_, window, cx| {
                    if shown.elapsed() < Duration::from_millis(500) {
                        return false;
                    }
                    if let Some(answer) = closed.take() {
                        answer(Answer::No, window, cx);
                    }
                    true
                })
        });
    });
}
