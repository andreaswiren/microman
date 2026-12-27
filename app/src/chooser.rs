//! The list of apps: to look at, or to tick for a VM. Only the rows on the
//! screen are made, so that it stays quick with hundreds of apps.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::apps::{Form, OTHER};
use crate::template::App as Known;
use crate::look::row;
use crate::{Microman, Page, icon, icons, note, option, seen, store};

const ROW: f32 = 52.;
/// So many changes are named below the list. The rest is a click away.
const NAMED: usize = 12;

/// Which of the apps are listed.
#[derive(Clone, Copy, PartialEq)]
pub enum Show {
    All,
    Chosen,
    Changes,
}

/// What the lists of apps have in common.
pub struct Apps {
    pub search: Entity<InputState>,
    /// Empty is all.
    pub category: String,
    pub form: Option<Form>,
    show: Show,
    /// The app that the arrow keys are at.
    at: String,
    /// The app whose details are beside the list.
    about: String,
    scroll: UniformListScrollHandle,
    /// The search is to be emptied, which needs the window.
    stale: bool,
}

pub type Toggle = Rc<dyn Fn(&mut Microman, &str, &mut Context<Microman>)>;
type Turn = Rc<dyn Fn(&mut Microman, bool, &mut Context<Microman>)>;

/// Apps to tick.
pub struct Pick<'a> {
    pub chosen: &'a [String],
    /// What the VM has now.
    pub had: &'a [String],
    pub toggle: Toggle,
    /// Only what Windows can have.
    pub windows: bool,
    /// Whether the VM has 3D, and how to change that.
    pub three_d: Option<(bool, Turn)>,
}

/// How an app of a VM stands.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Out,
    Has,
    Coming,
    Going,
}

impl Pick<'_> {
    fn state(&self, id: &str) -> State {
        let within = |all: &[String]| all.iter().any(|a| a == id);
        match (within(self.chosen), within(self.had)) {
            (true, true) => State::Has,
            (true, false) => State::Coming,
            (false, true) => State::Going,
            (false, false) => State::Out,
        }
    }
}

impl Apps {
    pub fn new(window: &mut Window, cx: &mut Context<Microman>) -> (Self, Subscription) {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search apps, packages or sources"));
        let follow = cx.subscribe(&search, |this, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                this.apps.top();
            }
            cx.notify();
        });
        (Apps { search, category: String::new(), form: None, show: Show::All, at: String::new(), about: String::new(), scroll: UniformListScrollHandle::new(), stale: false }, follow)
    }

    fn top(&mut self) {
        self.at.clear();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    /// For another VM or page, everything shows again.
    pub fn reset(&mut self) {
        (self.show, self.category) = (Show::All, String::new());
        self.about.clear();
        self.stale = true;
        self.top();
    }

    pub fn fill(&mut self, window: &mut Window, cx: &mut Context<Microman>) {
        if std::mem::take(&mut self.stale) {
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
        }
    }
}

/// How well it fits what was typed: 0 is best, None not at all.
pub fn rank(app: &Known, typed: &str) -> Option<u8> {
    let (typed, name) = (typed.trim().to_lowercase(), app.name.to_lowercase());
    if typed.is_empty() {
        return Some(0);
    }
    let some = |text: &str| typed.split_whitespace().all(|w| text.contains(w));
    let known = store::entry(app).unwrap_or_default();
    let also = known["words"].as_str().unwrap_or_default();
    let about = format!("{name} {} {} {also}", app.about, app.category).to_lowercase();
    if name.starts_with(&typed) {
        Some(0)
    } else if name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&typed)) {
        Some(1)
    } else if some(&name) {
        Some(2)
    } else if some(&about) {
        Some(3)
    } else {
        some(&format!("{about} {} {}", app.source.to_lowercase(), app.packages.join(" ").to_lowercase())).then_some(4)
    }
}

/// Without the apps that cannot be in one VM with this one.
pub fn tick(apps: &mut Vec<String>, id: &str) {
    match apps.iter().position(|a| a == id) {
        Some(i) => drop(apps.remove(i)),
        None => {
            let against = |a: &str, b: &str| store::known(a).is_some_and(|e| e["conflicts"].as_array().is_some_and(|c| c.iter().any(|c| c == b)));
            apps.retain(|a| !against(a, id) && !against(id, a));
            apps.push(id.to_owned());
        }
    }
}

impl Microman {
    fn typed_in_apps(&self, cx: &App) -> String {
        self.apps.search.read(cx).value().to_string()
    }

    pub fn app_categories(&self) -> Vec<String> {
        let mut all: Vec<_> = self.library.apps.iter().map(|a| a.category.clone()).filter(|c| !c.is_empty() && c != OTHER).collect();
        all.sort();
        all.dedup();
        all.push(OTHER.into());
        all
    }

    fn choose_category(&mut self, category: String, cx: &mut Context<Self>) {
        self.apps.category = category;
        self.apps.top();
        // From the page of one app, back to the list.
        if let Page::App(_) = self.page {
            self.go(Page::Apps, cx);
        }
        cx.notify();
    }

    /// Whether an app belongs in the list, whatever its category.
    fn listed(&self, app: &Known, pick: Option<&Pick>, skip: &[String]) -> bool {
        if skip.contains(&app.id) || pick.is_some_and(|p| p.windows && crate::guide::winget_id(&app.id).is_none()) {
            return false;
        }
        let state = pick.map_or(State::Out, |p| p.state(&app.id));
        match self.apps.show {
            _ if pick.is_none() => true,
            Show::All => true,
            Show::Chosen => matches!(state, State::Has | State::Coming),
            Show::Changes => matches!(state, State::Coming | State::Going),
        }
    }

    /// Each category with how many of its apps match. The empty one is all.
    fn category_counts(&self, pick: Option<&Pick>, skip: &[String], cx: &App) -> Vec<(String, usize)> {
        let typed = self.typed_in_apps(cx);
        let apps: Vec<_> = self.library.apps.iter().filter(|a| self.listed(a, pick, skip) && rank(a, &typed).is_some()).collect();
        let counted = self.app_categories().into_iter().map(|c| (apps.iter().filter(|a| a.category == c).count(), c)).map(|(n, c)| (c, n));
        // The chosen one stays, so that it can be left again.
        std::iter::once((String::new(), apps.len())).chain(counted.filter(|(c, n)| *n > 0 || *c == self.apps.category)).collect()
    }

    /// The categories below each other, however many there are.
    pub fn category_rows(&self, pick: Option<&Pick>, skip: &[String], cx: &Context<Self>) -> Vec<Stateful<Div>> {
        let t = cx.theme();
        let rows = self.category_counts(pick, skip, cx).into_iter().map(|(c, count)| {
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
    fn category_button(&self, pick: Option<&Pick>, skip: &[String], cx: &Context<Self>) -> impl IntoElement + use<> {
        let (app, all) = (cx.entity(), self.category_counts(pick, skip, cx));
        let now = if self.apps.category.is_empty() { "All apps".to_owned() } else { self.apps.category.clone() };
        Button::new("category").label(now).icon(icon("chevron-down")).accessibility_label("Choose a category").dropdown_menu(move |menu, _, _| {
            all.iter().fold(menu, |menu, (c, count)| {
                let (app, c) = (app.clone(), c.clone());
                let name = if c.is_empty() { "All apps" } else { &c };
                menu.item(PopupMenuItem::new(format!("{name} ({count})")).on_click(move |_, _, cx| app.update(cx, |this, cx| this.choose_category(c.clone(), cx))))
            })
        })
    }

    /// All apps to look at, or to tick for a VM. `less` is the height that the
    /// page needs for everything else.
    pub fn app_list(&self, id: &'static str, pick: Option<Pick>, skip: &[String], less: f32, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let typed = self.typed_in_apps(cx);
        let (quiet, slim) = (t.muted_foreground, self.slim);
        let mut shown: Vec<_> = self.library.apps.iter().filter(|a| self.listed(a, pick.as_ref(), skip) && (self.apps.category.is_empty() || a.category == self.apps.category)).filter_map(|a| Some((rank(a, &typed)?, a))).collect();
        shown.sort_by_cached_key(|(rank, a)| (*rank, a.name.to_lowercase()));
        let all = self.library.apps.iter().filter(|a| self.listed(a, pick.as_ref(), skip)).count();
        let rows: Rc<Vec<(String, Option<State>)>> = Rc::new(shown.iter().map(|(_, a)| (a.id.clone(), pick.as_ref().map(|p| p.state(&a.id)))).collect());
        let count = rows.len();
        let three_d = pick.as_ref().and_then(|p| self.app_3d(p, cx));
        let height = (self.high - less - if three_d.is_some() { 80. } else { 0. }).clamp(240., 1400.);

        let changes = pick.as_ref().map_or(0, |p| self.library.apps.iter().filter(|a| matches!(p.state(&a.id), State::Coming | State::Going)).count());
        let shows = pick.as_ref().map(|p| {
            let all = [("All".to_owned(), Show::All), (format!("Chosen {}", p.chosen.len()), Show::Chosen), (format!("Changes {changes}"), Show::Changes)];
            let all = all.into_iter().filter(|(_, s)| *s != Show::Changes || !p.had.is_empty()).map(|(name, show)| {
                option(&name, &t, self.apps.show == show).on_click(cx.listener(move |this, _, _, cx| {
                    this.apps.show = show;
                    this.apps.top();
                    cx.notify();
                }))
            });
            h_flex().gap_2().children(all)
        });

        let toggle = pick.as_ref().map(|p| p.toggle.clone());
        let (keys, keyed) = (rows.clone(), toggle.clone());
        let empty = match (self.apps.show, typed.is_empty()) {
            (Show::Chosen, true) if pick.is_some() => "No apps chosen yet.",
            (Show::Changes, true) if pick.is_some() => "No changes.",
            _ => "No app matches.",
        };
        let list = v_flex().flex_1().min_w_0().h(px(height)).rounded(t.radius_lg).border_1().border_color(t.border).bg(t.muted).overflow_hidden().map(|d| {
            if count == 0 {
                return d.child(div().p_4().child(note(empty.into(), &t)));
            }
            d.relative()
                .child(
                    uniform_list(
                        id,
                        count,
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| range.filter_map(|n| this.app_row(n, rows.get(n)?, toggle.as_ref(), cx)).collect::<Vec<_>>()),
                    )
                    .size_full()
                    .track_scroll(&self.apps.scroll),
                )
                .vertical_scrollbar(&self.apps.scroll)
        });
        // On the page Apps they are in the menu beside it.
        let beside = (pick.is_some() && !slim).then(|| v_flex().id("categories").w(px(190.)).h(px(height)).flex_none().gap_0p5().overflow_y_scroll().children(self.category_rows(pick.as_ref(), skip, cx)));
        let about = pick.as_ref().and_then(|p| self.library.app(&self.apps.about).map(|a| self.app_about(a, p, height, cx)));
        let tray = pick.as_ref().filter(|_| changes > 0).map(|p| self.app_changes(p, changes, cx));
        v_flex()
            .gap_3()
            .text_sm()
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let now = keys.iter().position(|(id, _)| *id == this.apps.at);
                let last = keys.len().saturating_sub(1);
                let to = match event.keystroke.key.as_str() {
                    _ if keys.is_empty() => return,
                    "down" => now.map_or(0, |n| (n + 1).min(last)),
                    "up" => now.map_or(0, |n| n.saturating_sub(1)),
                    "pagedown" => now.map_or(0, |n| (n + 8).min(last)),
                    "pageup" => now.map_or(0, |n| n.saturating_sub(8)),
                    "enter" => {
                        // Without the arrow keys it is the best match, but only of a search.
                        let Some(n) = now.or((!this.typed_in_apps(cx).is_empty()).then_some(0)) else { return };
                        this.app_clicked(&keys[n].0.clone(), keyed.as_ref(), cx);
                        return cx.stop_propagation();
                    }
                    _ => return,
                };
                this.apps.at = keys[to].0.clone();
                this.apps.scroll.scroll_to_item(to, ScrollStrategy::Nearest);
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_3()
                    .when(slim, |d| d.child(self.category_button(pick.as_ref(), skip, cx)))
                    .child(div().w(px(if slim { 220. } else { 320. })).child(Input::new(&self.apps.search).cleanable(true).prefix(icon("search").size_4().text_color(quiet))))
                    .children(shows)
                    .child(note(if count == all { format!("{all} apps") } else { format!("{count} of {all} apps") }, &t)),
            )
            .child(h_flex().items_start().gap_4().children(beside).child(list).children(about))
            .children(tray)
            .children(three_d)
    }

    /// Some apps are of little use without 3D, so its switch is here too.
    fn app_3d(&self, pick: &Pick, cx: &mut Context<Self>) -> Option<Div> {
        let (on, turn) = pick.three_d.clone()?;
        let mut names: Vec<_> = pick.chosen.iter().filter(|id| store::known(id).is_some_and(|e| e["3d"] == true)).filter_map(|id| Some(self.library.app(id)?.name.clone())).collect();
        names.sort();
        let who = match &names[..] {
            [] => return None,
            [one] => one.clone(),
            [one, two] => format!("{one} and {two}"),
            [one, more @ ..] => format!("{one} and {} more", more.len()),
        };
        let t = cx.theme().clone();
        let about = format!("{} || They then draw on your PC's graphics card. The VM reaches much more of its driver, so leave this off in VMs that must be safe. It counts from the VM's next start.", if on { format!("For {who}") } else { format!("{who} will be slow without it") });
        Some(row("box", "3D on your PC's graphics card", about, &t).rounded(t.radius_lg).border_1().border_color(if on { t.border } else { t.warning }).child(
            Switch::new("apps-3d").accessibility_label("3D for the chosen apps").checked(on).on_click(cx.listener(move |this, on: &bool, _, cx| turn(this, *on, cx))),
        ))
    }

    fn app_clicked(&mut self, id: &str, toggle: Option<&Toggle>, cx: &mut Context<Self>) {
        match toggle {
            Some(f) => {
                self.apps.at = id.to_owned();
                f(self, id, cx);
            }
            None => {
                if let Some(i) = self.library.apps.iter().position(|a| a.id == id) {
                    self.go(Page::App(i), cx);
                }
            }
        }
        cx.notify();
    }

    fn app_row(&self, n: usize, (id, state): &(String, Option<State>), toggle: Option<&Toggle>, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let t = cx.theme().clone();
        let (quiet, slim) = (t.muted_foreground, self.slim);
        let a = self.library.app(id)?;
        let own = self.settings.apps.iter().any(|o| o.id == a.id);
        let on = matches!(state, Some(State::Has | State::Coming));
        let (toggle, app, info) = (toggle.cloned(), id.clone(), id.clone());
        let narrow = slim || !self.apps.about.is_empty();
        let word = match state {
            Some(State::Has) => Some(("Installed", quiet)),
            Some(State::Coming) => Some(("Install", t.primary)),
            Some(State::Going) => Some(("Remove", t.danger)),
            _ => None,
        };
        let line = h_flex()
            .id(SharedString::from(id.clone()))
            .role(if state.is_some() { Role::CheckBox } else { Role::Button })
            .aria_label(a.name.clone())
            .relative()
            .children(seen(format!("App {}", a.name)))
            .w_full()
            .h(px(ROW))
            .px_4()
            .gap_4()
            .cursor_pointer()
            .when(n > 0, |d| d.border_t_1().border_color(t.border))
            .when(on, |d| d.bg(t.list_active))
            .when(self.apps.at == *id, |d| d.child(div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(t.primary)))
            .hover(|d| d.bg(t.list_hover))
            .children(state.map(|_| icon(if on { "square-check" } else { "square" }).size_4().flex_none().text_color(if on { t.primary } else { quiet })))
            .child(icons::named(&a.icon).size_5().flex_none())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(h_flex().gap_2().child(div().truncate().child(a.name.clone())).when(own, |d| d.child(div().flex_none().text_xs().text_color(t.primary).child("Yours"))))
                    .child(div().truncate().text_xs().text_color(quiet).child(a.about.clone())),
            )
            .when(!narrow, |d| d.child(div().w(px(150.)).flex_none().truncate().text_color(quiet).child(a.category.clone())));
        let line = if state.is_some() {
            line.child(div().w(px(64.)).flex_none().text_xs().children(word.map(|(word, color)| div().text_color(color).child(word)))).child(
                Button::new(SharedString::from(format!("about-{id}"))).icon(icon("info")).xsmall().ghost().tooltip("Details").accessibility_label(format!("About {}", a.name)).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.apps.about = if this.apps.about == info { String::new() } else { info.clone() };
                    cx.notify();
                })),
            )
        } else {
            let users = match self.app_users(id).len() {
                0 => "–".to_owned(),
                1 => "1 VM".into(),
                n => format!("{n} VMs"),
            };
            line.when(!slim, |d| d.child(div().w(px(200.)).flex_none().truncate().text_color(quiet).child(a.source.clone())))
                .child(div().w(px(56.)).flex_none().text_color(quiet).child(users))
                .child(icon("chevron-right").size_4().flex_none().text_color(quiet))
        };
        Some(line.on_click(cx.listener(move |this, _, _, cx| this.app_clicked(&app, toggle.as_ref(), cx))))
    }

    /// What an app is, beside the list.
    fn app_about(&self, app: &Known, pick: &Pick, height: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = cx.theme().clone();
        let quiet = t.muted_foreground;
        let entry = store::entry(app).unwrap_or_default();
        let fact = |name: &'static str, text: String| v_flex().child(div().text_xs().text_color(quiet).child(name)).child(div().child(text));
        let mut facts = vec![];
        if pick.windows {
            facts.push(fact("Comes from", format!("winget, {}", entry["winget"].as_str().unwrap_or_default())));
        } else {
            facts.push(fact("Comes from", app.source.clone()));
            facts.push(fact("Updates", if app.packages.is_empty() && !entry["release"].is_object() { "By itself" } else { "Together with the system" }.into()));
        }
        if entry["3d"] == true && !pick.windows {
            facts.push(fact("3D", "Draws on your PC's graphics card when the VM has 3D. The switch is below the list".into()));
        }
        let against: Vec<_> = entry["conflicts"].as_array().into_iter().flatten().filter_map(|c| self.library.app(c.as_str()?)).map(|a| a.name.clone()).collect();
        if !against.is_empty() {
            facts.push(fact("Not together with", against.join(", ")));
        }
        if let Some(text) = entry["note"].as_str().filter(|_| !pick.windows) {
            facts.push(fact("Good to know", text.to_owned()));
        }
        let users = self.app_users(&app.id);
        if !users.is_empty() {
            facts.push(fact("Installed in", users.join(", ")));
        }
        let on = matches!(pick.state(&app.id), State::Has | State::Coming);
        let (id, open, toggle) = (app.id.clone(), app.id.clone(), pick.toggle.clone());
        v_flex()
            .id("about-app")
            .w(px(260.))
            .h(px(height))
            .flex_none()
            .p_4()
            .gap_3()
            .rounded(t.radius_lg)
            .border_1()
            .border_color(t.border)
            .overflow_y_scroll()
            .child(h_flex().justify_between().child(icons::named(&app.icon).size_8()).child(Button::new("close-about").icon(icon("x")).xsmall().ghost().accessibility_label("Close the details").on_click(cx.listener(|this, _, _, cx| {
                this.apps.about.clear();
                cx.notify();
            }))))
            .child(v_flex().child(div().font_weight(FontWeight::SEMIBOLD).child(app.name.clone())).child(div().text_xs().text_color(quiet).child(app.category.clone())))
            .child(div().child(app.about.clone()))
            .children(facts)
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("about-tick").label(if on { "Remove" } else { "Choose" }).small().accessibility_label(if on { "Do not have this app" } else { "Choose this app" }).on_click(cx.listener(move |this, _, _, cx| toggle(this, &id, cx))))
                    .child(Button::new("about-more").label("More").small().ghost().accessibility_label("Open the app's page").on_click(cx.listener(move |this, _, _, cx| this.app_clicked(&open, None, cx)))),
            )
    }

    /// What was changed, each with a way back.
    fn app_changes(&self, pick: &Pick, count: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let mut changed: Vec<_> = self.library.apps.iter().map(|a| (pick.state(&a.id), a)).filter(|(s, _)| matches!(s, State::Coming | State::Going)).collect();
        changed.sort_by_cached_key(|(s, a)| (*s == State::Going, a.name.to_lowercase()));
        let chips: Vec<_> = changed.iter().take(NAMED).map(|(state, a)| {
            let coming = *state == State::Coming;
            let (toggle, id) = (pick.toggle.clone(), a.id.clone());
            h_flex()
                .h(px(28.))
                .pl_2()
                .pr_1()
                .gap_1p5()
                .rounded(t.radius)
                .border_1()
                .border_color(t.border)
                .child(icon(if coming { "plus" } else { "minus" }).size_3().text_color(if coming { t.primary } else { t.danger }))
                .child(a.name.clone())
                .child(Button::new(SharedString::from(format!("undo-{id}"))).icon(icon("x")).xsmall().ghost().accessibility_label(format!("Undo {}", a.name)).on_click(cx.listener(move |this, _, _, cx| toggle(this, &id, cx))))
        }).collect();
        let (coming, going) = (changed.iter().filter(|(s, _)| *s == State::Coming).count(), changed.iter().filter(|(s, _)| *s == State::Going).count());
        let title = match (coming, going) {
            (n, 0) => format!("{n} to install"),
            (0, n) => format!("{n} to remove"),
            (n, m) => format!("{n} to install, {m} to remove"),
        };
        h_flex().flex_wrap().gap_2().child(div().font_weight(FontWeight::MEDIUM).child(title)).children(chips).when(count > NAMED, |d| {
            let to = if pick.had.is_empty() { Show::Chosen } else { Show::Changes };
            d.child(Button::new("more-changes").label(format!("and {} more", count - NAMED)).small().ghost().on_click(cx.listener(move |this, _, _, cx| {
                this.apps.show = to;
                this.apps.top();
                cx.notify();
            })))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{rank, tick};

    #[test]
    fn the_name_comes_first() {
        let library = crate::template::Library::builtin().unwrap();
        let mut found: Vec<_> = library.apps.iter().filter_map(|a| Some((rank(a, "code")?, a.name.clone()))).collect();
        found.sort();
        // The start of a name, the start of a word in it, and then what only mentions it.
        let names: Vec<_> = found.iter().take(3).map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, ["Codex CLI", "Claude Code", "VS Code"]);
        assert!(library.apps.iter().all(|a| rank(a, " ").is_some() && rank(a, "no such thing").is_none()));
    }

    #[test]
    fn two_that_exclude_each_other() {
        let mut apps = vec!["firefox".to_owned(), "forticlient".into()];
        tick(&mut apps, "forticlient-7-4");
        assert_eq!(apps, ["firefox", "forticlient-7-4"]);
        tick(&mut apps, "forticlient-7-4");
        assert_eq!(apps, ["firefox"]);
    }
}
