//! Several VM screens in one window: side by side, resizable, moved by
//! dragging, and each one can be popped out into a window of its own.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::live::Live;
use crate::rdpview::tile_of;
use crate::{Microman, Page, header, icon, note, option};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout {
    Grid,
    Columns,
    Rows,
    Main,
}

/// What is on the Workspace page. A VM that is running and not listed here is shown.
pub struct Tiles {
    pub layout: Layout,
    pub order: Vec<String>,
    pub hidden: Vec<String>,
    /// The tile the keyboard goes to.
    pub active: Option<String>,
    pub popped: Vec<(String, AnyWindowHandle)>,
    /// The one tile that fills the page.
    pub full: Option<String>,
    /// Percent, where the picture is not fitted to the tile.
    pub zoom: Vec<(String, u32)>,
}

impl Default for Tiles {
    fn default() -> Self {
        Tiles { layout: Layout::Grid, order: vec![], hidden: vec![], active: None, popped: vec![], full: None, zoom: vec![] }
    }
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

/// A tile being dragged.
#[derive(Clone)]
struct Dragged(SharedString);

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div().px_3().py_1().rounded(t.radius).bg(t.primary).text_color(t.primary_foreground).child(self.0.clone())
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
        let parts = [system.map(|s| s.name.as_str()), desktop.map(|d| d.name.as_str())];
        parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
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
        names.sort_by_key(|n| self.tiles.order.iter().position(|o| o == n).unwrap_or(usize::MAX));
        names
    }

    fn swap_tiles(&mut self, a: &str, b: &str) {
        let mut names = self.tiled();
        let at = |n: &str| names.iter().position(|x| x == n);
        if let (Some(a), Some(b)) = (at(a), at(b)) {
            names.swap(a, b);
            self.tiles.order = names;
        }
    }

    /// Opens the VM's screen in its own window, or brings that window forward.
    pub fn pop_out(&mut self, name: String, cx: &mut Context<Self>) {
        if let Some((_, window)) = self.tiles.popped.iter().find(|(n, _)| *n == name) {
            let _ = window.update(cx, |_, window, _| window.activate_window());
            return;
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(960.), px(640.)), cx)),
            window_min_size: Some(size(px(480.), px(320.))),
            ..TitleBar::window_options()
        };
        let (app, vm, title) = (cx.entity(), name.clone(), self.title(&name));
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
            cx.new(|cx| PopOut { name: vm, _changes: cx.observe(&app, |_, _, cx| cx.notify()), app })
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

    /// The VM's picture, in the middle of the space there is.
    fn screen(&self, name: &str, app: &Entity<Self>, cx: &App) -> Div {
        if self.locked(name) {
            return self.lock_screen(app, name, cx);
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
        let (click, dropped, out, hide, fill) = (named(), named(), named(), named(), named());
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
            _ if locked => None,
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
            .on_drag(Dragged(title.clone()), |dragged, _, _, cx| cx.new(|_| dragged.clone()))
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
        v_flex()
            .id(SharedString::from(format!("tile-{name}")))
            .size_full()
            .overflow_hidden()
            .drag_over::<Dragged>(|d, _, _, cx| d.opacity(0.7).bg(cx.theme().primary))
            .on_drop(cx.listener(move |this, dragged: &Dragged, _, cx| {
                this.swap_tiles(&dragged.0, &dropped);
                cx.notify();
            }))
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
            option(name, &t, self.tiles.layout == layout).text_sm().on_click(cx.listener(move |this, _, _, cx| {
                this.tiles.layout = layout;
                cx.notify();
            }))
        });
        let running = self.with_screen();
        let away = running.iter().filter(|n| !names.contains(n)).map(|name| {
            let popped = self.is_popped(name);
            let title = self.title(name);
            let label = if popped { format!("{title}: own window") } else { format!("Show {title}") };
            let name = name.clone();
            Button::new(SharedString::from(label.clone())).label(label).small().on_click(cx.listener(move |this, _, _, cx| {
                if popped {
                    this.pop_out(name.clone(), cx);
                } else {
                    this.tiles.hidden.retain(|n| *n != name);
                    cx.notify();
                }
            }))
        });
        let away: Vec<_> = away.collect();

        if let Some(full) = self.tiles.full.as_ref().filter(|f| names.contains(f)) {
            names = vec![full.clone()];
        }
        let (columns, groups) = arrange(self.tiles.layout, &names);
        // The sizes belong to one arrangement, so each arrangement has its own id.
        let id = format!("{:?}-{}", self.tiles.layout, names.len());
        let across = if columns { groups.len() } else { groups.iter().map(Vec::len).max().unwrap_or(1) };
        let number = |n: &String| names.iter().position(|x| x == n).unwrap_or(0) + 1;
        let panels: Vec<_> = groups
            .iter()
            .enumerate()
            .map(|(g, group)| {
                let tiles: Vec<_> = group.iter().map(|n| resizable_panel().child(self.tile(number(n), n, across <= 2, cx))).collect();
                let inner = SharedString::from(format!("{id}-{g}"));
                let inner = if columns { v_resizable(inner) } else { h_resizable(inner) };
                resizable_panel().child(inner.children(tiles))
            })
            .collect();
        let outer = SharedString::from(id);
        let outer = if columns { h_resizable(outer) } else { v_resizable(outer) };

        v_flex()
            .size_full()
            .child(header("Workspace".into(), h_flex().gap_1().children(layouts)))
            .when(!away.is_empty(), |d| d.child(h_flex().px_6().pb_3().gap_2().flex_wrap().children(away)))
            .child(div().flex_1().min_h_0().border_t_1().border_color(t.border).map(|d| {
                if names.is_empty() {
                    let text = if running.is_empty() { "No VM is running." } else { "No screens here right now." };
                    d.child(div().p_6().child(note(text.into(), &t)))
                } else {
                    d.child(outer.children(panels))
                }
            }))
            .into_any_element()
    }
}

/// A VM's screen in a window of its own.
struct PopOut {
    name: String,
    app: Entity<Microman>,
    _changes: Subscription,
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
        let (app, name) = (self.app.clone(), self.name.clone());
        v_flex()
            .size_full()
            .bg(t.sidebar)
            .text_color(t.foreground)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .gap_3()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(Button::new("return").label("Put back").small().on_click(move |_, window, cx| {
                            app.update(cx, |this, cx| {
                                this.tiles.popped.retain(|(n, _)| *n != name);
                                this.tiles.hidden.retain(|n| *n != name);
                                this.go(Page::Workspace, cx);
                            });
                            window.remove_window();
                        })),
                ),
            )
            .child(div().flex_1().min_h_0().child(if running == Some(true) {
                screen
            } else {
                v_flex().size_full().items_center().justify_center().child(note("Shut down".into(), &t))
            }))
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
