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
        if on && !self.locked(name) {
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

    fn pick_box(&self, name: &str, cx: &Context<Self>) -> Checkbox {
        let pick = name.to_owned();
        Checkbox::new(SharedString::from(format!("pick-{name}"))).checked(self.picked.contains(&pick)).disabled(self.locked(name)).accessibility_label(format!("Select {name}")).on_click(cx.listener(move |this, on: &bool, _, cx| {
            this.pick(&pick, *on);
            cx.notify();
        }))
    }

    /// Every VM on a line, with what it uses.
    fn overview_table(&self, order: &[usize], cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let gb = |n: f64| if n >= 100. { format!("{n:.0}") } else { format!("{n:.1}") };
        let cell = |part: f32| div().flex_basis(px(0.)).flex_grow(part).min_w_0().truncate();
        const PARTS: [(&str, f32); 8] = [("Name", 2.), ("State", 1.3), ("Processors", 1.1), ("Memory", 1.3), ("Disk", 1.5), ("Disk activity", 1.2), ("Network", 1.2), ("USB", 0.6)];
        let line = || h_flex().px_3().gap_3().min_h(px(40.)).text_sm();
        let able: Vec<_> = order.iter().map(|i| self.machines[*i].vm.name.clone()).filter(|n| !self.locked(n)).collect();
        let all = !able.is_empty() && able.iter().all(|n| self.picked.contains(n));
        let head = line().text_color(t.muted_foreground).child(Checkbox::new("pick-all").checked(all).disabled(able.is_empty()).accessibility_label("Select all VMs").on_click(cx.listener(move |this, on: &bool, _, cx| {
            able.iter().for_each(|n| this.pick(n, *on));
            cx.notify();
        })));
        let head = head.children(PARTS.map(|(name, part)| cell(part).child(name))).child(div().w(px(28.)).flex_none());
        let rows: Vec<_> = order.iter().map(|&i| {
            let m = &self.machines[i];
            let (name, s, locked) = (m.vm.name.clone(), &m.status.stats, self.locked(&m.vm.name));
            let live = m.running && !locked;
            let none = || "\u{2013}".to_owned();
            let size = crate::sizes::amount;
            let texts = [
                if locked { "Locked".into() } else { m.state().to_string() },
                if live { format!("{:.0} % of {}", s.cpu, m.vm.cpus) } else { m.vm.cpus.to_string() },
                // Without our programs in the VM only its size is known.
                if live && s.memory > 0. { format!("{} of {}", gb(s.memory), size(m.vm.memory)) } else { size(m.vm.memory) },
                if live && s.disk_used > 0. { format!("{} of {}", gb(s.disk_used), size(m.vm.disk)) } else { size(m.vm.disk) },
                if live { crate::performance::speed(s.disk.iter().sum()) } else { none() },
                if live { crate::performance::speed(s.net.iter().flatten().sum()) } else { none() },
                if locked { none() } else { match (m.status.usb.len(), m.saved.usb.len()) { (0, 0) => none(), (on, all) => format!("{on} of {}", all.max(on)) } },
            ];
            line()
                .border_t_1()
                .border_color(t.border)
                .id(SharedString::from(format!("line-{name}")))
                .when(self.picked.contains(&name), |d| d.bg(t.list_active))
                .child(self.pick_box(&name, cx))
                .child(cell(PARTS[0].1).id(SharedString::from(format!("name-{name}"))).cursor_pointer().font_weight(FontWeight::SEMIBOLD).hover(|d| d.text_color(t.primary)).child(name.clone()).on_click(cx.listener(move |this, _, _, cx| this.go(Page::Vm(i), cx))))
                .children(texts.into_iter().zip(&PARTS[1..]).map(|(text, (what, part))| cell(*part).relative().children(crate::seen(format!("{what} of {name}: {text}"))).child(text)))
                .child(h_flex().w(px(28.)).flex_none().justify_end().child(Button::new(SharedString::from(format!("more-{name}"))).icon(icon("ellipsis")).ghost().xsmall().accessibility_label(format!("More for {name}")).dropdown_menu(self.vm_menu(i, cx))))
                .context_menu(self.vm_menu(i, cx))
        }).collect();
        let running = || order.iter().map(|i| &self.machines[*i]).filter(|m| m.running);
        let sum = running().next().is_some().then(|| format!("Running VMs: {} processors, {} of memory", running().map(|m| m.vm.cpus).sum::<u64>(), crate::sizes::amount(running().map(|m| m.vm.memory).sum())));
        v_flex().gap_2().child(v_flex().rounded(t.radius_lg).border_1().border_color(t.border).overflow_hidden().child(head).children(rows)).children(sum.map(|s| note(s, &t)))
    }

    fn card(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let name = m.vm.name.clone();
        let running = m.running;
        let locked = self.locked(&name);
        let (star, open, own, start) = (name.clone(), name.clone(), name.clone(), name.clone());
        let picked = self.picked.contains(&name);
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
                let d = d.child(
                    div().occlude().absolute().top_2().right_2().p_1().rounded(px(4.)).bg(t.background).child(self.pick_box(&name, cx)),
                );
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
                    div().occlude().absolute().top_2().right_2().p_1().rounded(px(4.)).bg(t.background).child(self.pick_box(&name, cx)),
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
        let all: Vec<_> = on.iter().chain(&off).copied().collect();
        let as_table = self.settings.overview_table;
        let table = (as_table && !all.is_empty()).then(|| self.overview_table(&all, cx));
        let (on, off) = if as_table { (vec![], vec![]) } else { (on, off) };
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
        let picked: Vec<_> = all.iter().map(|i| self.machines[*i].vm.name.clone()).filter(|n| self.picked.contains(n) && !self.locked(n)).collect();
        let screens: Vec<_> = picked.iter().filter(|n| self.machines.iter().any(|m| m.vm.name == **n && m.running)).cloned().collect();
        let view = |id: &'static str, image: &str, tip: &'static str, table: bool| {
            Button::new(id).icon(icon(image)).ghost().small().selected(as_table == table).accessibility_label(tip).tooltip(tip).on_click(cx.listener(move |this, _, _, cx| {
                this.settings.overview_table = table;
                this.save_settings(cx);
                cx.notify();
            }))
        };
        let actions = h_flex().gap_1().when(!all.is_empty(), |d| d.child(view("as-cards", "layout-grid", "Show as cards", false)).child(view("as-table", "table", "Show as a table", true)));
        let chosen = (!picked.is_empty()).then(|| {
            let open = screens.len();
            h_flex()
                .p_2()
                .gap_2()
                .flex_wrap()
                .rounded(t.radius_lg)
                .border_1()
                .border_color(t.border)
                .bg(t.muted)
                .child(div().px_1().text_sm().child(format!("{} selected", picked.len())))
                .children(self.power_many(&picked, cx))
                .child(Button::new("side-by-side").label("Open side by side").icon(icon("columns-2")).small().disabled(open == 0 || open > SIDE_BY_SIDE).tooltip(format!("Up to {SIDE_BY_SIDE} running VMs")).on_click(cx.listener(move |this, _, _, cx| {
                    this.picked.clear();
                    this.open_tiles(screens.clone(), cx);
                })))
                .child(div().flex_1())
                .child(Button::new("select-all").label("Select all").ghost().small().on_click(cx.listener(move |this, _, _, cx| {
                    for name in this.machines.iter().filter(|m| !m.vm.master).map(|m| m.vm.name.clone()).collect::<Vec<_>>() {
                        this.pick(&name, true);
                    }
                    cx.notify();
                })))
                .child(Button::new("clear").label("Clear").ghost().small().on_click(cx.listener(|this, _, _, cx| {
                    this.picked.clear();
                    cx.notify();
                })))
        });
        let empty = all.is_empty();
        let body = v_flex().gap_6().children(self.engine_line(cx)).children(self.making_lines(cx)).children(self.terminal_offer(cx)).children(chosen).children(table).children(groups).when(empty, |d| {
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
