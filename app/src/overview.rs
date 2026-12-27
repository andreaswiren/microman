//! Every VM as a card with its latest picture, facts and actions.

use gpui_kit::component::button::{Button, ButtonVariants as _, DropdownButton};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{Microman, Page, dot, icon, note, page};

/// As many screens as still can be read next to each other.
pub const SIDE_BY_SIDE: usize = 6;

impl Microman {
    /// The VM's latest screen, small but whole.
    pub fn preview(&self, m: &crate::machines::Machine, cx: &App) -> Div {
        match self.live(&m.vm.name).and_then(|live| live.read(cx).image()) {
            // Placed absolutely, or the picture takes the height that its width asks for.
            Some(image) => div().relative().size_full().overflow_hidden().child(img(image).absolute().inset_0().size_full().object_fit(ObjectFit::Contain)),
            None => div().size_full().child(v_flex().size_full().items_center().justify_center().rounded(px(8.)).bg(rgb(0x000000)).text_sm().text_color(rgb(0xb0b0b0)).child(m.state())),
        }
    }

    fn pick(&mut self, name: &str, on: bool) {
        self.picked.retain(|n| n != name);
        if on && !self.locked(name) && self.picked.len() < SIDE_BY_SIDE {
            self.picked.push(name.to_owned());
        }
    }

    /// Shows just these VMs on the Workspace page.
    pub fn open_tiles(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        self.tiles.hidden = self.with_screen().into_iter().filter(|n| !names.contains(n)).collect();
        (self.tiles.full, self.tiles.own) = (None, None);
        self.tiles.active = names.first().cloned();
        self.tiles.order = names;
        self.go(Page::Workspace, cx);
    }

    fn card(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let name = m.vm.name.clone();
        let running = m.running;
        let locked = self.locked(&name);
        let (pick, star, open, own, start) = (name.clone(), name.clone(), name.clone(), name.clone(), name.clone());
        let picked = self.picked.contains(&name);
        let full = self.picked.len() >= SIDE_BY_SIDE && !picked;
        let id = |what: &str| SharedString::from(format!("{what}-{name}"));

        let large = name.clone();
        let shot = div()
            .id(id("shot"))
            .relative()
            .when(!locked, |d| {
                d.role(Role::Button).aria_label(format!("View {name}")).cursor_pointer().on_click(cx.listener(move |this, _, _, cx| match this.machines.iter().position(|m| m.vm.name == large) {
                    Some(i) if this.machines[i].running => this.open_tiles(vec![large.clone()], cx),
                    Some(i) => this.go(Page::Vm(i), cx),
                    None => {}
                }))
            })
            // The whole of a 16:10 desktop.
            .h(px(175.))
            .overflow_hidden()
            .border_b_1()
            .border_color(t.border)
            .bg(t.sidebar)
            .map(|d| {
                if locked {
                    return d.child(self.lock_screen(&cx.entity(), &name, cx).rounded_t(t.radius_lg));
                }
                if !running {
                    return d.bg(t.sidebar).rounded_t(t.radius_lg).child(
                        v_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .text_color(t.muted_foreground)
                            .child(icon("power").size_6()),
                    );
                }
                d.child(self.preview(m, cx).rounded_t(t.radius_lg)).child(
                    div().occlude().absolute().top_2().right_2().p_1().rounded(px(4.)).bg(t.background).child(
                        Checkbox::new(id("pick"))
                            .checked(picked)
                            .disabled(full)
                            .accessibility_label(format!("Select {name}"))
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                this.pick(&pick, *on);
                                cx.notify();
                            })),
                    ),
                )
            });
        let fact = |image: &str, text: String| {
            h_flex().gap_1p5().child(icon(image).size_4()).child(text).text_sm().text_color(t.muted_foreground)
        };
        let system = self.library.system(&m.vm.system).map_or(m.vm.system.clone(), |s| s.name.clone());
        let main = if locked {
            div().into_any_element()
        } else if running {
            let app = cx.entity();
            DropdownButton::new(id("open"))
                .button(
                    Button::new(id("open-here"))
                        .label("Open")
                        .icon(icon("monitor"))
                        .accessibility_label(format!("Open {name}"))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_tiles(vec![open.clone()], cx))),
                )
                .primary()
                .menu_accessibility_label(format!("Ways to open {name}"))
                .dropdown_menu(move |menu, _, _| {
                    let (a, b, one, two) = (app.clone(), app.clone(), own.clone(), own.clone());
                    menu.item(menu::PopupMenuItem::new("Open here").icon(icon("monitor")).on_click(move |_, _, cx| {
                        a.update(cx, |this, cx| this.open_tiles(vec![one.clone()], cx));
                    }))
                    .item(
                        menu::PopupMenuItem::new("Open in own window").icon(icon("square-arrow-out-up-right")).on_click(
                            move |_, _, cx| b.update(cx, |this, cx| this.pop_out(two.clone(), cx)),
                        ),
                    )
                })
                .into_any_element()
        } else {
            Button::new(id("start"))
                .label("Start")
                .disabled(!m.busy.is_empty())
                .icon(icon("play"))
                .accessibility_label(format!("Start {name}"))
                .on_click(cx.listener(move |this, _, _, cx| this.start(&start, cx)))
                .into_any_element()
        };
        let state = if locked { "Locked".into() } else { m.state() };
        let ip = match m.vm.clone_of.as_str() {
            "" => state,
            master => format!("{state}, clone of {master}"),
        };
        let (sealed, seal, about) = self.sealed(m);
        let seal = self.seal(sealed, seal, &t).id(id("sealed")).tooltip(move |window, cx| tooltip::Tooltip::new(about.clone()).build(window, cx));
        v_flex()
            .id(id("card"))
            .w(px(280.))
            .rounded(t.radius_lg)
            .border_1()
            .border_color(if picked { t.primary } else { t.border })
            .bg(t.muted)
            .overflow_hidden()
            .child(shot)
            .child(
                v_flex()
                    .p_3()
                    .gap_3()
                    .child(
                        h_flex()
                            .items_start()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .id(id("name"))
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .cursor_pointer()
                                            .hover(|d| d.text_color(t.primary))
                                            .child(name.clone())
                                            .on_click(cx.listener(move |this, _, _, cx| this.go(Page::Vm(i), cx))),
                                    )
                                    .child(div().truncate().text_sm().text_color(t.muted_foreground).child(ip))
                                    .child(div().pt_1().child(seal)),
                            )
                            .child(
                                Button::new(id("star"))
                                    .icon(
                                        icon(if m.starred { "star-fill" } else { "star" })
                                            .when(m.starred, |i| i.text_color(t.warning)),
                                    )
                                    .ghost()
                                    .small()
                                    .accessibility_label(format!("Favourite {name}"))
                                    .tooltip("Favourites are shown first")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.change(&star, cx, |m| m.starred = !m.starred)
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_4()
                            .child(fact("cpu", format!("{} vCPU", m.vm.cpus)))
                            .child(fact("memory-stick", crate::sizes::amount(m.vm.memory)))
                            .child(div().flex_1().truncate().text_sm().text_color(t.muted_foreground).child(system)),
                    )
                    .child(
                        h_flex().justify_between().child(main).child(
                            Button::new(id("more"))
                                .icon(icon("ellipsis"))
                                .accessibility_label(format!("More for {name}"))
                                .dropdown_menu(self.vm_menu(i, cx)),
                        ),
                    ),
            )
            .context_menu(self.vm_menu(i, cx))
            .into_any_element()
    }

    pub fn overview_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let mut order: Vec<_> = (0..self.machines.len()).collect();
        order.sort_by_key(|i| !self.machines[*i].starred);
        // Masters are under Templates.
        order.retain(|i| !self.machines[*i].vm.master);
        let (on, off): (Vec<_>, Vec<_>) = order.into_iter().partition(|i| self.machines[*i].running);
        let grey = t.muted_foreground.opacity(0.4);
        let groups = [("Running", on, t.success), ("Shut down", off, grey)]
            .into_iter()
            .filter(|(_, group, _)| !group.is_empty())
            .map(|(title, group, color)| {
                let cards: Vec<_> = group.iter().map(|i| self.card(*i, cx)).collect();
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(dot(color))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().text_color(t.muted_foreground).child(cards.len().to_string())),
                    )
                    .child(h_flex().items_start().gap_4().flex_wrap().children(cards))
            })
            .collect::<Vec<_>>();
        let picked = self.picked.len();
        let actions = h_flex().gap_3().map(|d| {
            if picked == 0 && self.machines.iter().filter(|m| m.running).count() < 2 {
                return d;
            }
            if picked == 0 {
                let hint = format!("Select up to {SIDE_BY_SIDE} to open side by side");
                return d.child(div().text_sm().text_color(t.muted_foreground).child(hint));
            }
            d.child(Button::new("clear").label("Clear").ghost().on_click(cx.listener(|this, _, _, cx| {
                this.picked.clear();
                cx.notify();
            })))
            .child(Button::new("side-by-side").label(format!("Open {picked} side by side")).primary().on_click(
                cx.listener(|this, _, _, cx| {
                    let names = std::mem::take(&mut this.picked);
                    this.open_tiles(names, cx);
                }),
            ))
        });
        let empty = groups.is_empty();
        let body = v_flex().gap_6().children(self.engine_line(cx)).children(self.making_lines(cx)).children(self.terminal_offer(cx)).children(groups).when(empty, |d| {
            d.child(note("You have no VMs yet.".into(), &t)).child(h_flex().child(Button::new("first-vm").label("New VM").icon(icon("plus")).primary().on_click(
                cx.listener(|this, _, window, cx| {
                    let draft = this.new_vm();
                    this.start_new(draft, String::new(), window, cx);
                }),
            )))
        });
        page("Overview", actions, body, &t)
    }
}
