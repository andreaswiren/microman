//! The pieces that every page is made of. Their layout follows Arke's design:
//! cards of rows, each with an icon, a name, an explanation and its control.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{icon, seen};

/// A titled group of rows.
pub fn card(title: impl Into<SharedString>, t: &Theme, rows: Vec<Div>) -> Div {
    let title: SharedString = title.into();
    let last = rows.len().saturating_sub(1);
    let rows = rows.into_iter().enumerate().map(|(i, row)| div().when(i < last, |d| d.border_b_1().border_color(t.border)).child(row));
    v_flex()
        .gap_2()
        .when(!title.is_empty(), |d| d.child(div().pl_1().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(t.muted_foreground).child(title)))
        .child(v_flex().rounded(t.radius_lg).border_1().border_color(t.border).bg(t.muted).overflow_hidden().children(rows))
}

fn words(name: SharedString, about: SharedString, t: &Theme) -> Div {
    v_flex()
        .flex_1()
        .min_w(px(150.))
        .gap_0p5()
        .child(div().child(name))
        .when(!about.is_empty(), |d| d.child(div().text_xs().text_color(t.muted_foreground).child(about)))
}

/// One row. What is added to it goes to its right end.
pub fn row(image: &str, name: impl Into<SharedString>, about: impl Into<SharedString>, t: &Theme) -> Div {
    h_flex()
        .min_h(px(56.))
        .px_4()
        .py_2()
        .gap_4()
        .text_sm()
        .child(icon(image).size_4().flex_none().text_color(t.muted_foreground))
        .child(words(name.into(), about.into(), t))
}

/// A row with something larger below its name.
pub fn tall(image: &str, name: impl Into<SharedString>, about: impl Into<SharedString>, t: &Theme, body: impl IntoElement) -> Div {
    v_flex().text_sm().child(row(image, name, about, t)).child(div().pl(px(48.)).pr_4().pb_4().child(body))
}

/// A value that cannot be changed here.
pub fn value(text: impl Into<SharedString>, t: &Theme) -> Div {
    div().flex_none().max_w(px(360.)).text_right().text_color(t.muted_foreground).child(text.into())
}

/// One of the tabs at the top of a page.
pub fn tab(name: &'static str, image: &str, t: &Theme, on: bool) -> Stateful<Div> {
    h_flex()
        .id(name)
        .role(Role::Tab)
        .aria_label(name)
        .relative()
        .children(seen(name))
        .h(px(36.))
        .px_3()
        .gap_2()
        .text_sm()
        .rounded(t.radius)
        .cursor_pointer()
        .text_color(if on { t.foreground } else { t.muted_foreground })
        .when(on, |d| d.bg(t.sidebar_accent).font_weight(FontWeight::MEDIUM))
        .when(!on, |d| d.hover(|d| d.bg(t.list_hover).text_color(t.foreground)))
        .child(icon(image).size_4().text_color(if on { t.primary } else { t.muted_foreground }))
        .child(name)
}

pub fn tabs(t: &Theme) -> Div {
    h_flex().gap_1().flex_wrap().pb_2().border_b_1().border_color(t.border)
}
