//! The network map, and each VM's allow-list.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::firewall::Rule;
use crate::template::{Mode, Network, Vm};
use crate::{Microman, Page, clock, dot, icon, note, option, section};

const TOP: f32 = 36.;
const CARD: f32 = 56.;
const STEP: f32 = 72.;
const SIDE: f32 = 170.;

#[derive(Clone, Copy, PartialEq)]
enum Line {
    Quiet,
    Open,
    Blocked,
}

/// Whether the network reaches the internet, and the local network with this PC.
fn reaches(n: &Network) -> [bool; 2] {
    [n.internet, matches!(n.mode, Mode::Nat | Mode::Bridged)]
}

fn summary(vm: &Vm, on: &[&Network]) -> String {
    if on.is_empty() {
        return format!("{} has no network adapter, so it reaches nothing.", vm.name);
    }
    let [internet, local] = [0, 1].map(|p| on.iter().any(|n| reaches(n)[p]));
    let bridged = on.iter().any(|n| n.mode == Mode::Bridged);
    let list = vm.allow.as_ref().filter(|_| !bridged);
    let can = match (internet, list) {
        (false, _) => "cannot reach the internet".to_owned(),
        (true, None) => "reaches the whole internet".to_owned(),
        (true, Some(rules)) => format!("reaches only the {} entries on its allow-list", rules.len()),
    };
    let near = match (local, list) {
        (true, None) => "It also reaches your local network and this PC.",
        (true, Some(_)) => "Addresses on your local network must be on the list too.",
        (false, _) => "Your local network and this PC are blocked.",
    };
    let shared = on.iter().filter(|n| matches!(n.mode, Mode::Private | Mode::Bridged));
    let shared: Vec<_> = shared.map(|n| n.name.as_str()).collect();
    let others = match shared[..] {
        [] => "Other VMs are blocked.".to_owned(),
        _ => format!("It reaches other VMs on {}.", shared.join(" and ")),
    };
    format!("{} {can}. {near} {others}", vm.name)
}

/// Names a system's own updates come from, where there are few enough to list.
fn update_servers(system: &str) -> &'static [&'static str] {
    match system {
        "debian-13" => &["deb.debian.org", "security.debian.org"],
        "cachyos" => &["mirror.cachyos.org", "cdn77.cachyos.org", "cdn-1.cachyos.org", "geo.mirror.pkgbuild.com"],
        "omarchy" => &["pkgs.omarchy.org", "stable-mirror.omarchy.org"],
        // Firefox and Chromium come from the snap store.
        s if s.starts_with("ubuntu") => &["archive.ubuntu.com", "security.ubuntu.com", "api.snapcraft.io", "*.snapcraftcontent.com"],
        _ => &[],
    }
}

impl Microman {
    /// The networks a VM is on.
    pub fn on(&self, vm: &Vm) -> Vec<&Network> {
        vm.networks.iter().filter_map(|id| self.library.network(id)).collect()
    }

    /// The VM shown on the map and in the allow-list.
    fn watched(&self) -> usize {
        let runs = |i: &usize| self.machines.get(*i).is_some_and(|m| !m.vm.master);
        let first = || (0..self.machines.len()).find(runs);
        Some(self.watched).filter(runs).or_else(first).unwrap_or(0)
    }

    pub fn network_tabs(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        h_flex().gap_1().children(["Map", "Networks", "Allow-lists"].into_iter().enumerate().map(|(i, name)| {
            option(name, &t, self.network_tab == i).text_sm().on_click(cx.listener(move |this, _, _, cx| {
                this.network_tab = i;
                this.read_cards();
                cx.notify();
            }))
        }))
    }

    pub fn open_allow_list(&mut self, name: &str, cx: &mut Context<Self>) {
        self.watched = self.machines.iter().position(|m| m.vm.name == name).unwrap_or(0);
        self.network_tab = 2;
        self.go(Page::Networks, cx);
    }

    // ---- map

    pub fn map(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let watched = self.watched();
        let networks = &self.library.networks;
        let at = |i: usize| TOP + i as f32 * STEP;
        // Two places on the right, spread over the height of the networks.
        let place = |i: usize| TOP + (networks.len().max(2) - 1) as f32 * STEP * i as f32;
        let current = self.machines.get(watched).map(|m| &m.vm);
        // Masters never run, so they reach nothing.
        let shown: Vec<_> = self.machines.iter().enumerate().filter(|(_, m)| !m.vm.master).collect();

        // From, to, and whether it is the left or the right gap.
        let mut lines: Vec<(f32, f32, bool, Line)> = Vec::new();
        for (row, (i, m)) in shown.iter().enumerate() {
            for n in (0..networks.len()).filter(|n| m.vm.networks.contains(&networks[*n].id)) {
                lines.push((at(row), at(n), true, if *i == watched { Line::Open } else { Line::Quiet }));
            }
        }
        for (i, n) in networks.iter().enumerate() {
            let mine = current.is_some_and(|vm| vm.networks.contains(&n.id));
            for (p, open) in reaches(n).into_iter().enumerate() {
                match (open, mine) {
                    (true, mine) => lines.push((at(i), place(p), false, if mine { Line::Open } else { Line::Quiet })),
                    (false, true) => lines.push((at(i), place(p), false, Line::Blocked)),
                    (false, false) => {}
                }
            }
        }
        // The chosen VM's lines go on top.
        lines.sort_by_key(|l| l.3 != Line::Quiet);
        let (quiet, open, blocked) = (t.muted_foreground.opacity(0.35), t.primary, t.danger);
        let drawing = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let middle = (b.size.width - px(SIDE)) / 2.;
                for (from, to, left, line) in lines {
                    let (x1, x2) = if left {
                        (px(SIDE), middle)
                    } else {
                        (middle + px(SIDE), b.size.width - px(SIDE))
                    };
                    let half = px(CARD / 2.);
                    let a = b.origin + point(x1, px(from) + half);
                    let z = b.origin + point(x2, px(to) + half);
                    let bend = (z.x - a.x) / 2.;
                    let mut path = PathBuilder::stroke(px(if line == Line::Quiet { 1.5 } else { 2.5 }));
                    if line == Line::Blocked {
                        path = path.dash_array(&[px(5.), px(5.)]);
                    }
                    path.move_to(a);
                    path.cubic_bezier_to(z, point(a.x + bend, a.y), point(z.x - bend, z.y));
                    if let Ok(path) = path.build() {
                        let color = match line {
                            Line::Quiet => quiet,
                            Line::Open => open,
                            Line::Blocked => blocked,
                        };
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let card = |title: &str, detail: String, lit: bool| {
            v_flex()
                .h(px(CARD))
                .w(px(SIDE))
                .px_3()
                .justify_center()
                .rounded(t.radius)
                .border_1()
                .border_color(if lit { t.primary } else { t.border })
                .bg(if lit { t.list_active } else { t.muted })
                .child(div().truncate().child(title.to_owned()))
                .child(div().text_xs().truncate().text_color(t.muted_foreground).child(detail))
        };
        let vms = shown.iter().enumerate().map(|(row, &(i, m))| {
            let bridged = self.on(&m.vm).iter().any(|n| n.mode == Mode::Bridged);
            let detail = match &m.vm.allow {
                Some(rules) if !bridged => format!("Allow-list, {} entries", rules.len()),
                _ => m.state(),
            };
            div().absolute().left_0().top(px(at(row))).child(
                card(&m.vm.name, detail, i == watched)
                    .id(("map-vm", i))
                    .role(Role::Button)
                    .aria_label(m.vm.name.clone())
                    .cursor_pointer()
                    .hover(|d| d.border_color(t.primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.watched = i;
                        cx.notify();
                    }))
                    .child(div().absolute().top_3().right_3().child(dot(if m.running {
                        t.success
                    } else {
                        t.muted_foreground.opacity(0.4)
                    }))),
            )
        });
        let middle = networks.iter().enumerate().map(|(i, n)| {
            let apart = if matches!(n.mode, Mode::Private | Mode::Bridged) { "VMs reach each other" } else { "VMs kept apart" };
            card(&n.name, if n.vlan > 0 { format!("VLAN {}, {apart}", n.vlan) } else { apart.to_owned() }, current.is_some_and(|vm| vm.networks.contains(&n.id)))
                .id(("map-network", i))
                .role(Role::Button)
                .aria_label(n.name.clone())
                .cursor_pointer()
                .hover(|d| d.border_color(t.primary))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.network = i;
                    this.network_tab = 1;
                    this.read_cards();
                    cx.notify();
                }))
        });
        let middle: Vec<_> = middle.collect();
        let open = [0, 1].map(|p| current.is_some_and(|vm| self.on(vm).iter().any(|n| reaches(n)[p])));
        let places = [("Internet", "IPv4"), ("Local network", "Router, printers, this PC")];
        let places = places.into_iter().enumerate().map(|(i, (name, detail))| {
            div().absolute().right_0().top(px(place(i))).child(card(name, detail.to_owned(), open[i]))
        });
        let head = |text: &'static str| div().w(px(SIDE)).text_sm().text_color(t.muted_foreground).child(text);
        let rows = shown.len().max(networks.len()).max(2);
        let key = [("Allowed", t.primary), ("Blocked, dashed", t.danger)]
            .map(|(name, color)| h_flex().gap_2().text_sm().child(dot(color)).child(name));

        v_flex()
            .gap_4()
            .child(note("Click a VM or a network || Click a VM to see what it reaches. Click a network to change it.".into(), &t))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(TOP + rows as f32 * STEP))
                    .child(drawing)
                    .child(
                        h_flex()
                            .absolute()
                            .w_full()
                            .justify_between()
                            .child(head("VMs"))
                            .child(head("Networks"))
                            .child(head("Outside")),
                    )
                    .children(vms)
                    .child(
                        // Centred, where the lines expect it.
                        h_flex().absolute().top(px(TOP)).w_full().justify_center().items_start().child(
                            v_flex().gap(px(STEP - CARD)).children(middle),
                        ),
                    )
                    .children(places),
            )
            .children(current.map(|vm| {
                let name = vm.name.clone();
                    h_flex()
                        .gap_4()
                        .child(div().flex_1().min_w_0().child(summary(vm, &self.on(vm))))
                        .child(Button::new("edit-list").label("Edit allow-list").on_click(
                            cx.listener(move |this, _, _, cx| this.open_allow_list(&name, cx)),
                        ))
            }))
            .child(h_flex().gap_6().children(key))
    }

    // ---- allow-list

    pub fn add_rule(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        self.rule_error = None;
        let i = self.watched();
        if self.machines.get(i).is_some_and(|m| self.locked(&m.vm.name)) {
            return false;
        }
        let Some(m) = self.machines.get_mut(i) else { return false };
        cx.notify();
        match text.parse::<Rule>() {
            Err(e) => self.rule_error = Some(e.to_string()),
            Ok(rule) => {
                let list = m.vm.allow.get_or_insert_default();
                if !list.contains(&rule) {
                    list.push(rule);
                }
                self.check(cx);
            }
        }
        self.rule_error.is_none()
    }

    pub fn add_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.rule.read(cx).value().to_string();
        if self.add_rule(&text, cx) {
            self.rule.update(cx, |f, cx| f.set_value("", window, cx));
        }
    }

    pub fn allow_list(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let i = self.watched();
        let Some(m) = self.machines.get(i) else { return note("There are no VMs yet.".into(), &t) };
        let vm = &m.vm;
        let who = self.machines.iter().enumerate().filter(|(_, m)| !m.vm.master).map(|(n, m)| {
            option(&m.vm.name, &t, n == i).on_click(cx.listener(move |this, _, _, cx| {
                this.watched = n;
                this.rule_error = None;
                cx.notify();
            }))
        });
        let body = v_flex().gap_6().child(h_flex().gap_1().flex_wrap().children(who));
        if self.locked(&vm.name) {
            return body.child(self.lock_screen(&cx.entity(), &vm.name, cx).h(px(240.)).rounded(t.radius_lg));
        }
        let on = self.on(vm);
        if on.iter().any(|n| n.mode == Mode::Bridged) {
            return body.child(note(concat!("A bridged VM talks directly to your local network, so ", env!("BRAND_NAME"), " cannot filter it. Choose another network to use an allow-list.").into(), &t));
        }
        let modes = [("Everything the network allows", false), ("Only the allow-list", true)].map(|(name, on)| {
            option(name, &t, vm.allow.is_some() == on).on_click(cx.listener(move |this, _, _, cx| {
                let allow = &mut this.machines[i].vm.allow;
                if on { allow.get_or_insert_default(); } else { *allow = None; }
                this.check(cx);
            }))
        });
        let body = body.child(
            section("This VM may reach", &t)
                .child(h_flex().gap_1().children(modes))
                .child(note(on.iter().map(|n| n.about.as_str()).collect::<Vec<_>>().join(" "), &t)),
        );
        let Some(rules) = &vm.allow else { return body };

        let closed = !on.iter().any(|n| reaches(n)[1]);
        let names = on.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join(" and ");
        let rows = rules.iter().enumerate().map(|(r, rule)| {
            let useless = closed && rule.is_local();
            h_flex()
                .h(px(40.))
                .px_3()
                .gap_3()
                .when(r > 0, |d| d.border_t_1().border_color(t.border))
                .child(div().font_family(t.mono_font_family.clone()).text_sm().child(rule.to_string()))
                .child(div().flex_1().text_sm().text_color(t.warning).when(useless, |d| {
                    d.child(format!("Still blocked by {names}"))
                }))
                .child(
                    Button::new(("remove-rule", r))
                        .icon(icon("x"))
                        .ghost()
                        .small()
                        .accessibility_label(format!("Remove {rule}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(list) = &mut this.machines[i].vm.allow {
                                list.remove(r);
                            }
                            this.check(cx);
                        })),
                )
        });
        let servers = update_servers(&vm.system);
        let missing = !servers.is_empty() && !servers.iter().all(|s| rules.iter().any(|r| r.covers_name(s)));
        let updates = if servers.is_empty() {
            Some(note("Add its update servers too || Add the update servers of this system too, or it cannot be updated.".into(), &t))
        } else {
            missing.then(|| {
                h_flex()
                    .gap_3()
                    .child(icon("triangle-alert").text_color(t.warning))
                    .child(div().text_sm().child("System updates are blocked."))
                    .child(Button::new("allow-updates").label("Allow update servers").small().on_click(cx.listener(
                        move |this, _, _, cx| {
                            for s in servers {
                                this.add_rule(s, cx);
                            }
                        },
                    )))
            })
        };
        let blocked = self.events.iter().filter(|e| e.vm == vm.name && e.unlisted);
        let blocked = blocked.filter(|e| !e.target.parse::<Rule>().is_ok_and(|r| rules.contains(&r)));
        let mut seen = std::collections::HashSet::new();
        let blocked: Vec<_> = blocked
            .filter(|e| seen.insert(&e.target))
            .take(20)
            .enumerate()
            .map(|(n, e)| {
                let target = e.target.clone();
                h_flex()
                    .gap_4()
                    .text_sm()
                    .child(div().w(px(110.)).text_color(t.muted_foreground).child(clock(e.time)))
                    .child(div().w(px(260.)).truncate().child(e.target.clone()))
                    .child(Button::new(("allow", n)).label("Allow").small().on_click(cx.listener(move |this, _, _, cx| {
                        this.add_rule(&target, cx);
                    })))
            })
            .collect();
        body.child(
            section("Allow-list", &t)
                .child(
                    v_flex()
                        .rounded(t.radius_lg)
                        .border_1()
                        .border_color(t.border)
                        .bg(t.muted)
                        .when(rules.is_empty(), |d| {
                            d.child(div().p_3().child(note("Empty, so everything is blocked.".into(), &t)))
                        })
                        .children(rows),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(380.)).child(Input::new(&self.rule)))
                        .child(Button::new("add-rule").label("Add").primary().on_click(
                            cx.listener(|this, _, window, cx| this.add_typed(window, cx)),
                        )),
                )
                .children(self.rule_error.clone().map(|e| div().text_sm().text_color(t.danger).child(e)))
                .child(note("A site, address or range || A site, address or range, with ports if you want: github.com, *.debian.org:443, 203.0.113.0/24:22".into(), &t))
                .children(updates),
        )
        .when(!blocked.is_empty(), |d| d.child(section("Recently blocked", &t).children(blocked)))
    }
}
