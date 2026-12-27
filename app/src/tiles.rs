//! Several VM screens in one window: side by side, resizable, moved by
//! dragging, and each one can be popped out into a window of its own.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::live::Live;
use crate::places::Moved;
use crate::rdpview::tile_of;
use crate::tree::{Side, Tree};
use crate::{Microman, Page, header, icon, note, option};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout {
    Grid,
    Columns,
    Rows,
    Main,
}

/// What is dragged into the workspace, and where it would land now.
#[derive(Clone, PartialEq)]
pub struct Drop {
    what: String,
    /// The tile below the mouse, or nothing in an empty workspace.
    at: Option<String>,
    side: Side,
}

/// What is on the Workspace page. A VM that is running and not listed here is shown.
pub struct Tiles {
    pub layout: Layout,
    pub order: Vec<String>,
    /// How the user laid them out by dragging, instead of `layout`.
    pub own: Option<Tree>,
    drop: Option<Drop>,
    pub hidden: Vec<String>,
    /// The tile the keyboard goes to.
    pub active: Option<String>,
    pub popped: Vec<(String, AnyWindowHandle)>,
    /// The one tile that fills the page.
    pub full: Option<String>,
    /// Percent, where the picture is not fitted to the tile.
    pub zoom: Vec<(String, u32)>,
    /// Where the user chose the console (`true`) or the screen.
    pub console: Vec<(String, bool)>,
}

impl Default for Tiles {
    fn default() -> Self {
        Tiles { layout: Layout::Grid, order: vec![], own: None, drop: None, hidden: vec![], active: None, popped: vec![], full: None, zoom: vec![], console: vec![] }
    }
}

/// The tiles as one of the ready arrangements.
fn arranged(layout: Layout, names: &[String]) -> Option<Tree> {
    let (across, groups) = arrange(layout, names);
    let parts = groups.iter().enumerate().map(|(n, g)| Tree::Split { across: !across, id: n + 1, parts: g.iter().map(|n| Tree::tile(n)).collect() }).collect();
    // This also takes away the splits with one part only.
    Tree::Split { across, id: 0, parts }.only(&|_| true)
}

/// The tiles as columns of rows (`true`) or rows of columns (`false`).
fn arrange(layout: Layout, names: &[String]) -> (bool, Vec<Vec<String>>) {
    let one_each = || names.iter().map(|n| vec![n.clone()]).collect();
    match layout {
        Layout::Columns => (true, one_each()),
        Layout::Rows => (false, one_each()),
        Layout::Grid => {
            let across = (names.len() as f32).sqrt().ceil().max(1.) as usize;
            (false, names.chunks(across).map(<[String]>::to_vec).collect())
        }
        Layout::Main => match names.split_first() {
            Some((first, [])) => (true, vec![vec![first.clone()]]),
            Some((first, rest)) => (true, vec![vec![first.clone()], rest.to_vec()]),
            None => (true, vec![]),
        },
    }
}

/// A tile being dragged: its name, and what the user calls it.
#[derive(Clone)]
struct Dragged(String, SharedString);

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div().px_3().py_1().rounded(t.radius).bg(t.primary).text_color(t.primary_foreground).child(self.1.clone())
    }
}

/// A small button in a tile's title bar.
fn tool(id: String, image: &str, tip: &'static str, label: String) -> Button {
    Button::new(SharedString::from(id)).icon(icon(image)).ghost().xsmall().accessibility_label(label).tooltip(tip)
}

const FIT: u32 = 0;

/// Keys that Windows keeps for itself, or that are hard to press, by position.
const SEND: [(&str, &[u32]); 5] = [
    ("Ctrl+Alt+Del", &[0x1d, 0x38, 0xd3]),
    ("Alt+Tab", &[0x38, 0x0f]),
    ("Windows key", &[0xdb]),
    ("Print Screen", &[0xb7]),
    ("Ctrl+Alt+F2", &[0x1d, 0x38, 0x3c]),
];

impl Microman {
    fn desktop_name(&self, name: &str) -> String {
        if let Some(c) = self.remote_of(name) {
            return format!("Remote desktop, {}", c.host);
        }
        let Some(m) = self.machines.iter().find(|m| m.vm.name == name) else { return String::new() };
        let system = self.library.system(&m.vm.system);
        let desktop = system.and_then(|s| s.desktops.iter().find(|d| d.id == m.vm.desktop));
        let name = m.system(&self.library);
        match desktop {
            Some(d) if !m.vm.is_iso() => format!("{name}, {}", d.name),
            _ => name,
        }
    }

    pub fn live(&self, name: &str) -> Option<&Entity<Live>> {
        self.live.iter().find(|(n, _)| n == name).map(|(_, live)| live)
    }

    fn is_popped(&self, name: &str) -> bool {
        self.tiles.popped.iter().any(|(n, _)| n == name)
    }

    /// The running VMs and the remote desktops.
    pub fn with_screen(&self) -> Vec<String> {
        self.machines.iter().filter(|m| m.running).map(|m| m.vm.name.clone()).chain(self.remotes.iter().map(|r| tile_of(&r.id))).collect()
    }

    /// What the user calls this tile.
    fn title(&self, name: &str) -> String {
        self.remote_of(name).map_or(name.to_owned(), |c| c.name.clone())
    }

    /// The names of the tiles, in order.
    pub fn tiled(&self) -> Vec<String> {
        let shown = |n: &String| !self.tiles.hidden.contains(n) && !self.is_popped(n);
        let mut names: Vec<_> = self.with_screen().into_iter().filter(shown).collect();
        let own = self.tiles.own.as_ref().map(Tree::names);
        let order = own.as_ref().unwrap_or(&self.tiles.order);
        names.sort_by_key(|n| order.iter().position(|o| o == n).unwrap_or(usize::MAX));
        names
    }

    /// The tiles as they lie. New ones come to the right of the user's own arrangement.
    fn tile_tree(&self) -> Option<Tree> {
        let names = self.tiled();
        let Some(own) = &self.tiles.own else { return arranged(self.tiles.layout, &names) };
        let there = own.names();
        let old = own.only(&|n| names.iter().any(|x| x == n));
        names.iter().filter(|n| !there.contains(n)).fold(old, |tree, n| Some(tree.map_or_else(|| Tree::tile(n), |t| t.beside(n))))
    }

    /// The tile of something on the left side: a VM or a remote desktop.
    fn tile_for(&self, key: &str) -> Option<String> {
        if let Some(name) = key.strip_prefix("vm:") {
            return self.machines.iter().find(|m| m.vm.name == name && !m.vm.master).map(|m| m.vm.name.clone());
        }
        let id = key.strip_prefix("remote:")?;
        self.settings.connections.iter().find(|c| c.id == id && c.kind == crate::ssh::Kind::Rdp).map(|c| tile_of(&c.id))
    }

    /// The mouse is over a tile, or an empty workspace, with something that can be put there.
    fn dragged_over(&mut self, what: Option<String>, at: Option<&str>, bounds: Bounds<Pixels>, mouse: Point<Pixels>, cx: &mut Context<Self>) {
        let here = self.tiles.drop.as_ref().is_some_and(|d| d.at.as_deref() == at);
        let drop = match what {
            Some(what) if bounds.contains(&mouse) => {
                let far = mouse - bounds.origin;
                let side = if at.is_some() { Side::at(far.x / bounds.size.width, far.y / bounds.size.height) } else { Side::Middle };
                (at != Some(&what)).then(|| Drop { what, at: at.map(str::to_owned), side })
            }
            // Another tile says where it is now.
            _ if !here => return,
            _ => None,
        };
        if self.tiles.drop != drop {
            self.tiles.drop = drop;
            cx.notify();
        }
    }

    /// Puts it where the marker is.
    fn dropped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Drop { what, at, side }) = self.tiles.drop.take() else { return };
        let mut tree = self.tile_tree();
        let shown = tree.as_ref().is_some_and(|t| t.names().contains(&what));
        match (&mut tree, at) {
            (Some(tree), Some(at)) if shown && side == Side::Middle => tree.swap(&what, &at),
            (Some(_), Some(at)) => {
                let mut rest = tree.and_then(|t| t.only(&|n| n != what));
                if let Some(rest) = &mut rest {
                    rest.put(&what, &at, side);
                }
                if side == Side::Middle {
                    self.tiles.hidden.push(at);
                }
                tree = rest;
            }
            _ => tree = Some(Tree::tile(&what)),
        }
        self.tiles.own = tree;
        self.bring(&what, window, cx);
    }

    /// Makes sure that something has a tile: opens it, starts it, or takes it out of its window.
    fn bring(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.tiles.hidden.retain(|n| n != name);
        (self.tiles.full, self.tiles.active) = (None, Some(name.to_owned()));
        if let Some(at) = self.tiles.popped.iter().position(|(n, _)| n == name) {
            let (_, window) = self.tiles.popped.remove(at);
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            });
        }
        if !self.with_screen().iter().any(|n| n == name) {
            match name.strip_prefix(crate::rdpview::TILE) {
                Some(id) => self.connect_remote(&id.to_owned(), window, cx),
                None => self.start(name, cx),
            }
        }
        cx.notify();
    }

    /// "Show in the workspace", for those who do not drag.
    pub fn add_tile(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.bring(name, window, cx);
        self.go(Page::Workspace, cx);
    }

    /// Where the dragged thing would land, over the tile below the mouse.
    fn drop_marker(&self, at: Option<&str>, cx: &App) -> Option<Div> {
        let drop = self.tiles.drop.as_ref().filter(|d| d.at.as_deref() == at && cx.has_active_drag())?;
        let t = cx.theme();
        let (what, shown) = (self.title(&drop.what), self.tiled().contains(&drop.what));
        let starts = !self.with_screen().contains(&drop.what);
        let near = at.map(|n| self.title(n)).unwrap_or_default();
        let text = match drop.side {
            _ if at.is_none() => format!("Show {what} here"),
            Side::Left => format!("{what} left of {near}"),
            Side::Right => format!("{what} right of {near}"),
            Side::Above => format!("{what} above {near}"),
            Side::Below => format!("{what} below {near}"),
            Side::Middle if shown => format!("{what} and {near} change places"),
            Side::Middle => format!("{what} instead of {near}"),
        };
        let text = if starts { format!("Start: {text}") } else { text };
        let half = relative(0.5);
        let marker = v_flex()
            .absolute()
            .items_center()
            .justify_center()
            .p_2()
            .border_2()
            .border_color(t.primary)
            .rounded(t.radius)
            .bg(t.primary.opacity(0.3))
            .children(crate::seen(format!("Drop: {text}")))
            .child(div().max_w_full().px_3().py_1p5().rounded(t.radius).bg(t.primary).text_color(t.primary_foreground).text_sm().text_center().child(text));
        let marker = match drop.side {
            Side::Left => marker.left_0().top_0().bottom_0().w(half),
            Side::Right => marker.right_0().top_0().bottom_0().w(half),
            Side::Above => marker.left_0().right_0().top_0().h(half),
            Side::Below => marker.left_0().right_0().bottom_0().h(half),
            Side::Middle => marker.inset_0(),
        };
        // Nothing below it may show through as a target of its own.
        Some(div().absolute().inset_0().child(marker))
    }

    /// Makes a tile, or the empty workspace, a place to drop on.
    fn drop_place(&self, d: Stateful<Div>, at: Option<String>, cx: &Context<Self>) -> Stateful<Div> {
        let (one, two) = (at.clone(), at);
        d.on_drag_move(cx.listener(move |this, e: &DragMoveEvent<Dragged>, _, cx| {
            let what = Some(e.drag(cx).0.clone());
            this.dragged_over(what, one.as_deref(), e.bounds, e.event.position, cx);
        }))
        .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<Moved>, _, cx| {
            let what = this.tile_for(&e.drag(cx).key.clone());
            this.dragged_over(what, two.as_deref(), e.bounds, e.event.position, cx);
        }))
        .on_drop(cx.listener(|this, _: &Dragged, window, cx| this.dropped(window, cx)))
        .on_drop(cx.listener(|this, _: &Moved, window, cx| this.dropped(window, cx)))
    }

    /// One part of the arrangement, with lines to drag between its parts.
    fn part(&self, tree: &Tree, names: &[String], roomy: bool, kind: &str, cx: &mut Context<Self>) -> AnyElement {
        match tree {
            Tree::Tile(n) => {
                let number = names.iter().position(|x| x == n).unwrap_or(0) + 1;
                self.tile(number, n, roomy, cx)
            }
            Tree::Split { across, id, parts } => {
                // The sizes belong to one arrangement, so each arrangement has its own name.
                let id = SharedString::from(format!("{kind}-{across}-{id}-{}", parts.len()));
                let panels: Vec<_> = parts.iter().map(|p| resizable_panel().child(self.part(p, names, roomy, kind, cx))).collect();
                if *across { h_resizable(id) } else { v_resizable(id) }.children(panels).into_any_element()
            }
        }
    }

    /// Opens the VM's screen in its own window, or brings that window forward.
    pub fn pop_out(&mut self, name: String, cx: &mut Context<Self>) {
        self.open_window(name, None, false, cx);
    }

    /// Into fullscreen, or back to where it was. `window` is where it was asked for.
    pub fn fullscreen(&mut self, name: &str, keyboard: bool, window: &Window, cx: &mut Context<Self>) {
        if self.is_popped(name) {
            self.with_window(name, cx, move |out, window, cx| out.toggle(keyboard, window, cx));
        } else if self.with_screen().iter().any(|n| n == name) && !self.locked(name) {
            self.open_window(name.to_owned(), window.display(cx), keyboard, cx);
        }
    }

    /// Later, as that window may be the one in use now.
    fn with_window(&self, name: &str, cx: &mut Context<Self>, f: impl FnOnce(&mut PopOut, &mut Window, &mut Context<PopOut>) + 'static) {
        let Some((_, window)) = self.tiles.popped.iter().find(|(n, _)| n == name).cloned() else { return };
        cx.defer(move |cx| {
            let _ = window.update(cx, |view, window, cx| {
                let out = view.downcast::<Root>().ok().and_then(|root| root.read(cx).view().clone().downcast::<PopOut>().ok());
                if let Some(out) = out {
                    out.update(cx, |out, cx| f(out, window, cx));
                }
            });
        });
    }

    /// Ctrl+Alt+Enter: the VM that this window shows.
    pub fn fullscreen_here(&mut self, keyboard: bool, window: &Window, cx: &mut Context<Self>) {
        let here = window.window_handle();
        let shown = self.tiles.popped.iter().find(|(_, w)| *w == here).map(|(n, _)| n.clone());
        let name = shown.or_else(|| match self.page {
            Page::Vm(i) => self.machines.get(i).map(|m| m.vm.name.clone()),
            Page::Workspace => {
                let names = self.tiled();
                self.tiles.active.clone().filter(|a| names.contains(a)).or_else(|| names.first().cloned())
            }
            _ => None,
        });
        if let Some(name) = name {
            self.fullscreen(&name, keyboard, window, cx);
        }
    }

    /// On `full`, the whole of that display, and back into this window afterwards.
    fn open_window(&mut self, name: String, full: Option<std::rc::Rc<dyn PlatformDisplay>>, keyboard: bool, cx: &mut Context<Self>) {
        if let Some((_, window)) = self.tiles.popped.iter().find(|(n, _)| *n == name) {
            let _ = window.update(cx, |_, window, _| window.activate_window());
            return;
        }
        let options = WindowOptions {
            window_bounds: Some(match &full {
                Some(display) => WindowBounds::centered(Some(display.id()), size(px(960.), px(640.)), cx),
                None => WindowBounds::centered(None, size(px(960.), px(640.)), cx),
            }),
            display_id: full.as_ref().map(|d| d.id()),
            window_min_size: Some(size(px(480.), px(320.))),
            ..TitleBar::window_options()
        };
        let (app, vm, title, borrowed) = (cx.entity(), name.clone(), self.title(&name), full.is_some());
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title(&format!("{title} - {}", crate::brand::NAME));
            // Closing the window puts the screen back; the VM keeps running.
            let (back, closed) = (app.clone(), vm.clone());
            window.on_window_should_close(cx, move |_, cx| {
                back.update(cx, |this, cx| {
                    this.tiles.popped.retain(|(n, _)| *n != closed);
                    if this.in_tray {
                        this.lock(&closed, cx);
                        this.update_quietly(cx);
                    }
                    cx.notify();
                });
                true
            });
            if borrowed {
                window.toggle_fullscreen();
            }
            window.activate_window();
            cx.new(|cx| PopOut {
                name: vm,
                _changes: cx.observe(&app, |_, _, cx| cx.notify()),
                _active: cx.observe_window_activation(window, |_, _, cx| cx.notify()),
                app,
                borrowed,
                keyboard,
                open: borrowed,
            })
        });
        cx.spawn(async move |this, cx| {
            let Ok((window, _)) = opened.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.tiles.popped.push((name, window));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn close_pop_outs(&mut self, cx: &mut Context<Self>) {
        for (_, window) in self.tiles.popped.drain(..) {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn zoom(&self, name: &str) -> u32 {
        self.tiles.zoom.iter().find(|(n, _)| n == name).map_or(FIT, |(_, z)| *z)
    }

    fn set_zoom(&mut self, name: &str, zoom: u32, cx: &mut Context<Self>) {
        self.tiles.zoom.retain(|(n, _)| n != name);
        self.tiles.zoom.push((name.to_owned(), zoom));
        if let Some(live) = self.live(name).cloned() {
            live.update(cx, |live, _| live.follow = zoom == FIT);
        }
    }

    /// What a VM says on its console, if that shows and not its screen: while
    /// it starts, or when the user asks for it.
    fn console(&self, name: &str) -> Option<&Entity<crate::term::Terminal>> {
        let m = self.machines.iter().find(|m| m.vm.name == name && m.running)?;
        let chosen = self.tiles.console.iter().find(|(n, _)| n == name).map(|(_, on)| *on);
        m.console.as_ref().filter(|_| chosen.unwrap_or(m.saved.headless || m.status.state == crate::runner::State::Starting))
    }

    pub fn show_console(&mut self, name: &str, on: bool, cx: &mut Context<Self>) {
        self.tiles.console.retain(|(n, _)| n != name);
        self.tiles.console.push((name.to_owned(), on));
        cx.notify();
    }

    /// The console, and above it what the VM does.
    fn console_view(&self, name: &str, console: &Entity<crate::term::Terminal>, app: &Entity<Self>, cx: &App) -> Div {
        let t = cx.theme();
        let state = self.machines.iter().find(|m| m.vm.name == name);
        let starting = state.is_some_and(|m| m.status.state == crate::runner::State::Starting);
        let (app, vm) = (app.clone(), name.to_owned());
        v_flex()
            .size_full()
            .bg(crate::termtheme::palette(cx).back)
            .child(
                h_flex()
                    .flex_none()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .bg(t.muted)
                    .text_sm()
                    .text_color(t.foreground)
                    .when(starting, |d| d.child(spinner::Spinner::new()))
                    .child(div().flex_1().min_w_0().truncate().child(format!("{}. This is its serial console.", state.map(|m| m.state()).unwrap_or_default())))
                    .child(Button::new(SharedString::from(format!("to-screen-{name}"))).label("Show the screen").xsmall().accessibility_label(format!("Show the screen of {name}")).on_click(move |_, _, cx| {
                        app.update(cx, |this, cx| this.show_console(&vm, false, cx));
                    })),
            )
            .child(div().flex_1().min_h_0().p_2().child(console.clone()))
    }

    /// The VM's picture, in the middle of the space there is.
    fn screen(&self, name: &str, app: &Entity<Self>, cx: &App) -> Div {
        if self.locked(name) {
            return self.lock_screen(app, name, cx);
        }
        if let Some(console) = self.console(name) {
            return self.console_view(name, console, app, cx);
        }
        let zoom = self.zoom(name);
        let picture = match self.live(name) {
            Some(live) => div().child(live.clone()),
            None => div().child(v_flex().size_full().items_center().justify_center().text_color(rgb(0xe0e0e0)).child("Starting")),
        };
        div().size_full().overflow_hidden().flex().items_center().justify_center().bg(rgb(0x000000)).child(match zoom {
            FIT => picture.size_full(),
            z => picture.flex_none().w(px(12.8 * z as f32)).h(px(7.2 * z as f32)),
        })
    }

    fn tile(&self, number: usize, name: &str, roomy: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let active = self.tiles.active.as_deref() == Some(name);
        let full = self.tiles.full.as_deref() == Some(name);
        let zoom = self.zoom(name);
        let title = SharedString::from(self.title(name));
        let named = || name.to_owned();
        let (click, out, hide, fill, screen) = (named(), named(), named(), named(), named());
        let (less, fit, more) = (named(), named(), named());
        let locked = self.locked(name);
        let live = self.live(name).filter(|_| !locked).cloned();
        let (keyboard, sends) = (live.as_ref().map(|l| l.read(cx).has_keyboard()), live);
        let keys = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            SEND.into_iter().fold(menu, |menu, (key, codes)| {
                let live = sends.clone();
                menu.item(PopupMenuItem::new(format!("Send {key}")).on_click(move |_, _, cx| {
                    if let Some(live) = &live {
                        live.read(cx).send_keys(codes);
                    }
                }))
            })
        };
        let hint = match keyboard {
            _ if locked || self.console(name).is_some() => None,
            Some(true) => None,
            Some(false) => Some("Click to use keyboard and mouse. Ctrl+Alt lets go."),
            None => None,
        };
        let bar = h_flex()
            .id(SharedString::from(format!("bar-{name}")))
            .h(px(32.))
            .flex_none()
            .px_1()
            .gap_0p5()
            .border_b_2()
            .border_color(if active { t.primary } else { t.muted })
            .bg(if active { t.list_active } else { t.muted })
            .cursor_grab()
            .on_drag(Dragged(named(), title.clone()), |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .child(icon("grip-vertical").size_4().text_color(t.muted_foreground))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .text_sm()
                    .child(div().text_color(t.muted_foreground).child(number.to_string()))
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                    .child(div().truncate().text_color(t.muted_foreground).child(self.desktop_name(name))),
            )
            .when(roomy, |d| {
                d.child(tool(format!("less-{name}"), "minus", "Smaller", format!("Zoom out {title}")).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.set_zoom(&less, if zoom == FIT { 40 } else { zoom.saturating_sub(10).max(20) }, cx);
                        cx.notify();
                    }),
                ))
                .child(
                    Button::new(SharedString::from(format!("fit-{name}")))
                        .label(if zoom == FIT { "Fit".to_owned() } else { format!("{zoom}%") })
                        .ghost()
                        .xsmall()
                        .tooltip("Fit to the tile")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_zoom(&fit, FIT, cx);
                            cx.notify();
                        })),
                )
                .child(tool(format!("more-{name}"), "plus", "Larger", format!("Zoom in {title}")).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.set_zoom(&more, if zoom == FIT { 60 } else { (zoom + 10).min(200) }, cx);
                        cx.notify();
                    },
                )))
            })
            .when(!locked && self.machines.iter().any(|m| m.vm.name == name && m.console.is_some()), |d| {
                let (vm, on) = (named(), self.console(name).is_some());
                let (about, label) = if on { ("Show the screen", format!("Screen of {title}")) } else { ("Show the serial console", format!("Console of {title}")) };
                d.child(tool(format!("console-{name}"), if on { "monitor" } else { "square-terminal" }, about, label).on_click(cx.listener(move |this, _, _, cx| this.show_console(&vm, !on, cx))))
            })
            .children(self.tile_place(name).map(|place| {
                let on = self.shows_files(&place);
                tool(format!("files-{name}"), "folder-tree", if on { "Hide the files" } else { "Files" }, format!("Files of {title}")).selected(on).on_click(cx.listener(move |this, _, _, cx| this.toggle_files(&place, cx)))
            }))
            .children(self.usb_button(name, "tile", cx))
            .when(!locked, |d| d.children(self.eject_button(name, "tile", cx)))
            .when(!locked && self.machines.iter().any(|m| m.vm.name == name && m.running), |d| {
                let (app, vm) = (cx.entity(), named());
                d.child(tool(format!("power-{name}"), "power", "Shut down, reboot or reset", format!("Power of {title}")).dropdown_menu(move |menu, _, _| crate::power::items(menu, &app, &vm)))
            })
            .child(
                tool(format!("keys-{name}"), "keyboard", "Send keys", format!("Send keys to {title}")).dropdown_menu(keys),
            )
            .child(
                tool(
                    format!("full-{name}"),
                    if full { "minimize-2" } else { "maximize-2" },
                    if full { "Show all" } else { "Fill the page" },
                    format!("Fill the page with {title}"),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tiles.full = if full { None } else { Some(fill.clone()) };
                    this.tiles.active = Some(fill.clone());
                    cx.notify();
                })),
            )
            .child(
                tool(format!("screen-{name}"), "fullscreen", "Fullscreen (Ctrl+Alt+Enter)", format!("Fullscreen {title}"))
                    .on_click(cx.listener(move |this, _, window, cx| this.fullscreen(&screen, false, window, cx))),
            )
            .child(
                tool(
                    format!("out-{name}"),
                    "square-arrow-out-up-right",
                    "Open in its own window",
                    format!("Pop out {title}"),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.pop_out(out.clone(), cx))),
            )
            .child(
                tool(format!("hide-{name}"), "x", "Hide. It goes on.", format!("Hide {title}")).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.tiles.hidden.push(hide.clone());
                        cx.notify();
                    }),
                ),
            );
        let tile = v_flex().id(SharedString::from(format!("tile-{name}"))).relative().size_full().overflow_hidden();
        self.drop_place(tile, Some(named()), cx)
            .children(crate::seen(format!("Tile {title}")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tiles.active = Some(click.clone());
                cx.notify();
            }))
            .child(bar)
            .child(div().relative().flex_1().min_h_0().child(self.screen(name, &cx.entity(), cx)).when_some(hint, |d, hint| {
                d.child(
                    h_flex().absolute().bottom_6().w_full().justify_center().child(
                        div()
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .text_xs()
                            .bg(rgba(0x000000b8))
                            .text_color(rgb(0xffffff))
                            .child(hint),
                    ),
                )
            }))
            .children(self.drop_marker(Some(name), cx))
            .into_any_element()
    }

    pub fn workspace_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let mut names = self.tiled();
        let layouts = [
            ("Grid", Layout::Grid),
            ("Columns", Layout::Columns),
            ("Rows", Layout::Rows),
            ("One large", Layout::Main),
        ]
        .map(|(name, layout)| {
            option(name, &t, self.tiles.own.is_none() && self.tiles.layout == layout).text_sm().on_click(cx.listener(move |this, _, _, cx| {
                this.tiles.order = this.tiled();
                (this.tiles.layout, this.tiles.own) = (layout, None);
                cx.notify();
            }))
        });
        let mut tree = self.tile_tree();
        if let Some(full) = self.tiles.full.as_ref().filter(|f| names.contains(f)) {
            names = vec![full.clone()];
            tree = Some(Tree::tile(full));
        }
        let hint = "Drag a VM or a remote desktop from the left side to here || Drop it on a screen to put it beside, above or below that one, or in the middle to take its place.";
        let kind = if self.tiles.own.is_some() { "own".to_owned() } else { format!("{:?}-{}", self.tiles.layout, names.len()) };
        let place = div().id("tiles").relative().flex_1().min_h_0().border_t_1().border_color(t.border);
        let place = match tree {
            Some(tree) => {
                let roomy = tree.across() <= 2;
                place.child(self.part(&tree, &names, roomy, &kind, cx))
            }
            None => self.drop_place(place, None, cx).child(v_flex().size_full().items_center().justify_center().child(note(hint.into(), &t))).children(self.drop_marker(None, cx)),
        };

        v_flex()
            .size_full()
            .child(header("Workspace".into(), h_flex().gap_1().children(layouts)))
            .child(place)
            .into_any_element()
    }
}

/// A VM's screen in a window of its own.
struct PopOut {
    name: String,
    app: Entity<Microman>,
    /// It was opened for fullscreen only, and closes after it.
    borrowed: bool,
    /// The VM gets the keyboard once the window is in front.
    keyboard: bool,
    /// The tab at the top in fullscreen is unfolded.
    open: bool,
    _changes: Subscription,
    _active: Subscription,
}

impl PopOut {
    /// Into fullscreen, or out of it.
    fn toggle(&mut self, keyboard: bool, window: &mut Window, cx: &mut Context<Self>) {
        if window.is_fullscreen() && self.borrowed {
            return self.put_back(window, cx);
        }
        window.toggle_fullscreen();
        (self.keyboard, self.open) = (keyboard, true);
        cx.notify();
    }

    fn put_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (name, borrowed) = (self.name.clone(), self.borrowed);
        self.app.update(cx, |this, cx| {
            this.tiles.popped.retain(|(n, _)| *n != name);
            this.tiles.hidden.retain(|n| *n != name);
            if !borrowed {
                this.go(Page::Workspace, cx);
            }
            cx.notify();
        });
        window.remove_window();
    }

    /// The small tab at the top in fullscreen. It unfolds under the pointer.
    fn tab(&self, title: String, live: Option<Entity<Live>>, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let bar = h_flex()
            .id("full-tab")
            .occlude()
            .bg(t.sidebar)
            .text_color(t.foreground)
            .border_1()
            .border_t_0()
            .border_color(t.border)
            .rounded_b(px(8.))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if *over && !this.open {
                    this.open = true;
                    cx.notify();
                }
            }));
        let bar = if self.open {
            bar.h(px(40.))
                .px_3()
                .gap_2()
                .shadow_lg()
                .child(div().max_w(px(260.)).truncate().text_sm().font_weight(FontWeight::SEMIBOLD).child(title))
                .children(SEND.iter().take(3).map(|(key, codes)| {
                    let live = live.clone();
                    Button::new(*key).label(*key).ghost().small().tooltip("Send to the VM").on_click(move |_, _, cx| {
                        if let Some(live) = &live {
                            live.read(cx).send_keys(codes);
                        }
                    })
                }))
                .children(self.app.update(cx, |app, cx| app.usb_button(&self.name, "full", cx)))
                .child(tool("full-minimize".into(), "minus", "Minimize", "Minimize fullscreen".into()).on_click(|_, window, _| window.minimize_window()))
                .child(
                    Button::new("full-leave")
                        .label("Leave fullscreen")
                        .icon(icon("shrink"))
                        .primary()
                        .small()
                        .tooltip("Ctrl+Alt+Enter")
                        .on_click(cx.listener(|this, _, window, cx| this.toggle(false, window, cx))),
                )
        } else {
            bar.w(px(72.)).h(px(12.)).justify_center().opacity(0.75).child(icon("chevron-down").size_3()).children(crate::seen("Fullscreen tab".to_owned()))
        };
        h_flex().absolute().top_0().left_0().w_full().justify_center().child(bar)
    }
}

impl Render for PopOut {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let app = self.app.read(cx);
        let running = app.machines.iter().find(|m| m.vm.name == self.name).map(|m| m.running).or(app.remotes.iter().any(|r| tile_of(&r.id) == self.name).then_some(true));
        let title = app.title(&self.name);
        let screen = app.screen(&self.name, &self.app, cx);
        if running.is_none() {
            window.remove_window(); // The VM was deleted, or the connection ended.
        }
        let live = self.app.read(cx).live(&self.name).cloned();
        if self.keyboard && window.is_window_active() {
            self.keyboard = false;
            if let Some(live) = &live {
                live.update(cx, |live, cx| live.take_keyboard(window, cx));
            }
        }
        let full = window.is_fullscreen();
        v_flex()
            .size_full()
            .relative()
            .bg(t.sidebar)
            .text_color(t.foreground)
            .when(!full, |d| {
                d.child(
                    TitleBar::new().child(
                        h_flex()
                            .gap_3()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                            .child(div().occlude().child(Button::new("return").label("Put back").small().on_click(cx.listener(|this, _, window, cx| this.put_back(window, cx)))))
                            .child(div().occlude().child(
                                Button::new("fullscreen")
                                    .label("Fullscreen")
                                    .icon(icon("fullscreen"))
                                    .small()
                                    .tooltip("Ctrl+Alt+Enter")
                                    .on_click(cx.listener(|this, _, window, cx| this.toggle(false, window, cx))),
                            )),
                    ),
                )
            })
            .child(
                div()
                    .id("screen")
                    .flex_1()
                    .min_h_0()
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        // Folded once the pointer has left the tab.
                        if this.open && e.position.y > px(56.) {
                            this.open = false;
                            cx.notify();
                        }
                    }))
                    .child(if running == Some(true) {
                        screen
                    } else {
                        v_flex().size_full().items_center().justify_center().child(note("Shut down".into(), &t))
                    }),
            )
            .when(full, |d| d.child(self.tab(title, live, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Layout, arrange};

    #[test]
    fn every_tile_is_placed_once() {
        for count in 0..9 {
            let names: Vec<_> = (0..count).map(|i| i.to_string()).collect();
            for layout in [Layout::Grid, Layout::Columns, Layout::Rows, Layout::Main] {
                let (_, groups) = arrange(layout, &names);
                assert_eq!(groups.concat(), names, "{layout:?} {count}");
                assert!(groups.iter().all(|g| !g.is_empty()));
            }
        }
        let four: Vec<_> = (0..4).map(|i| i.to_string()).collect();
        assert_eq!(arrange(Layout::Grid, &four).1.len(), 2);
    }
}
