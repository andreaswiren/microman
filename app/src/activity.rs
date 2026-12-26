//! What the VMs do on the network: statistics, alerts and the log.

use std::collections::BTreeMap;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::look::{card, row, tab};
use crate::machines::{Event, size};
use crate::net::stats::{Count, Day};
use crate::net::{ALERT, UNLISTED};
use crate::performance::colours;
use crate::{Microman, cell, clock, dot, icon, note, option, page};

/// Name and days.
const RANGES: [(&str, u32); 3] = [("Today", 1), ("7 days", 7), ("30 days", 30)];
const SHOWN: usize = 300;

pub struct Activity {
    tab: usize,
    range: usize,
    /// Only this VM.
    vm: Option<String>,
    filter: &'static str,
    search: Entity<InputState>,
    /// Of each VM, oldest first.
    days: Vec<(String, Vec<Day>)>,
}

impl Activity {
    pub fn new(window: &mut Window, cx: &mut Context<Microman>) -> (Self, Subscription) {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search destination, VM or details"));
        let follow = cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify());
        (Activity { tab: 0, range: 0, vm: None, filter: "All", search, days: vec![] }, follow)
    }
}

/// The range's days, oldest first.
fn dates(days: u32) -> Vec<String> {
    let today = chrono::Local::now().date_naive();
    (0..days).rev().filter_map(|n| today.checked_sub_days(chrono::Days::new(n.into()))).map(|d| d.format("%F").to_string()).collect()
}

struct Bar {
    label: String,
    count: Count,
}

/// An hour each for one day, otherwise a day each.
fn bars(days: &[&Day]) -> Vec<Bar> {
    let mut all: BTreeMap<String, Count> = BTreeMap::new();
    let one = days.iter().all(|d| d.date == days[0].date);
    for d in days {
        if one {
            for h in 0..24u8 {
                all.entry(format!("{h:02}:00")).or_default().add(&d.hours.get(&h).copied().unwrap_or_default());
            }
        } else {
            all.entry(d.date.clone()).or_default().add(&d.total());
        }
    }
    all.into_iter().map(|(label, count)| Bar { label, count }).collect()
}

/// The largest first, without those that have none.
fn top(days: &[&Day], most: usize, by: fn(&Count) -> u64) -> Vec<(String, Count)> {
    let mut all: BTreeMap<&str, Count> = BTreeMap::new();
    days.iter().flat_map(|d| &d.targets).for_each(|(name, c)| all.entry(name).or_default().add(c));
    let mut all: Vec<_> = all.into_iter().filter(|(_, c)| by(c) > 0).map(|(n, c)| (n.to_owned(), c)).collect();
    all.sort_by_key(|(_, c)| std::cmp::Reverse(by(c)));
    all.truncate(most);
    all
}

fn matches(e: &Event, typed: &str) -> bool {
    let all = format!("{} {} {} {}", e.vm, e.kind, e.target, e.detail).to_lowercase();
    typed.to_lowercase().split_whitespace().all(|w| all.contains(w))
}

/// A share of the largest, as a thin line.
fn meter(share: f32, colour: Hsla, t: &Theme) -> Div {
    div().w_full().h(px(4.)).rounded_full().bg(t.foreground.opacity(0.08)).child(div().h_full().rounded_full().bg(colour).w(relative(share.clamp(0.01, 1.))))
}

impl Microman {
    /// Once in a while as long as the page shows.
    pub fn read_stats(&mut self, cx: &mut Context<Self>) {
        let vms: Vec<_> = self.machines.iter().filter(|m| !m.vm.master && !self.locked(&m.vm.name)).map(|m| (m.vm.name.clone(), self.place(&m.vm).join("logs"))).collect();
        let dates = dates(RANGES[self.activity.range].1);
        let read = cx.background_executor().spawn(async move {
            vms.into_iter().map(|(name, folder)| (name, dates.iter().map(|d| Day::load(&folder, d)).collect())).collect()
        });
        cx.spawn(async move |this, cx| {
            let days = read.await;
            let _ = this.update(cx, |this, cx| {
                this.activity.days = days;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn activity_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let a = &self.activity;
        let chosen = |vm: &str| !self.locked(vm) && a.vm.as_deref().is_none_or(|v| v == vm);
        let of: Vec<_> = a.days.iter().filter(|(vm, _)| chosen(vm)).collect();
        let mut alerts: Vec<_> = of.iter().flat_map(|(vm, days)| days.iter().flat_map(|d| &d.alerts).map(move |x| (vm.as_str(), x))).collect();
        alerts.sort_by_key(|(_, x)| std::cmp::Reverse(x.time));
        let names = ["Statistics", "Alerts", "Log"].into_iter().zip(["chart-column", "triangle-alert", "list"]).enumerate().map(|(n, (name, image))| {
            let count = (n == 1 && !alerts.is_empty()).then(|| div().px_1p5().rounded_full().text_xs().bg(t.warning.opacity(0.2)).text_color(t.warning).child(alerts.len().to_string()));
            tab(name, image, &t, a.tab == n).children(count).on_click(cx.listener(move |this, _, _, cx| {
                this.activity.tab = n;
                cx.notify();
            }))
        });
        let ranges = RANGES.iter().enumerate().map(|(n, (name, _))| {
            option(name, &t, a.range == n).text_sm().on_click(cx.listener(move |this, _, _, cx| {
                this.activity.range = n;
                this.read_stats(cx);
            }))
        });
        let (app, vms): (_, Vec<_>) = (cx.entity(), a.days.iter().map(|(vm, _)| vm.clone()).filter(|vm| !self.locked(vm)).collect());
        let choose = Button::new("activity-vm").label(a.vm.clone().unwrap_or("All VMs".into())).icon(icon("chevron-down")).small().accessibility_label("Choose a VM").dropdown_menu(move |menu, _, _| {
            let item = |label: &str, vm: Option<String>| {
                let app = app.clone();
                PopupMenuItem::new(label.to_owned()).on_click(move |_, _, cx| {
                    app.update(cx, |this, cx| {
                        this.activity.vm = vm.clone();
                        cx.notify();
                    });
                })
            };
            vms.iter().fold(menu.item(item("All VMs", None)), |m, vm| m.item(item(vm, Some(vm.clone()))))
        });
        let bar = h_flex()
            .justify_between()
            .flex_wrap()
            .gap_2()
            .pb_2()
            .border_b_1()
            .border_color(t.border)
            .child(h_flex().gap_1().children(names))
            .child(h_flex().gap_1().when(a.tab < 2, |d| d.children(ranges)).child(choose));
        let body = match a.tab {
            0 => self.statistics(&of, alerts.len(), cx),
            1 => {
                let rows = alerts.iter().take(SHOWN).map(|(vm, x)| {
                    let look = x.target.clone();
                    row("triangle-alert", x.target.clone(), format!("{}\n{vm}, {}", x.detail, clock(x.time)), &t)
                        .child(div().flex_none().text_color(if x.blocked { t.danger } else { t.warning }).child(if x.blocked { "Blocked" } else { "Let through" }))
                        .child(Button::new(SharedString::from(format!("look-{vm}-{}-{}", x.time, x.target))).label("Show in log").small().on_click(cx.listener(move |this, _, window, cx| {
                            // "Port 22" and "Local network" are not destinations.
                            let word = look.strip_prefix("Port ").map(|p| format!(":{p}")).unwrap_or(look.clone());
                            this.activity.search.update(cx, |s, cx| s.set_value(word, window, cx));
                            (this.activity.tab, this.activity.filter) = (2, "All");
                            cx.notify();
                        })))
                });
                let rows: Vec<_> = rows.collect();
                let looked_for = [
                    ("scan-search", "Port and address scans", "15 ports on one address, or one unusual port on 12 addresses, within a minute"),
                    ("house", "Looking around in the local network", "5 local addresses within a minute. They are blocked, but no normal program does this."),
                    ("message-circle-question-mark", "DNS tunnels", "50 long, made-up names below one domain within a minute"),
                    ("upload", "Large uploads", "More than 1 GB to one destination in a day"),
                    ("plug", "Unusual ports", "Telnet, direct mail, file sharing, IRC and coin mining"),
                ];
                v_flex()
                    .gap_6()
                    .child(match rows.is_empty() {
                        true => card("", &t, vec![row("shield-check", "No alerts", "Nothing suspicious in this time", &t)]),
                        false => card("Alerts", &t, rows),
                    })
                    .child(card("What gives an alert", &t, looked_for.into_iter().map(|(image, name, about)| row(image, name, about, &t)).collect()))
                    .child(note("Hints about what the VMs do, not proof || VMs take no connections from outside, so other computers cannot scan them. These rules are about what the VMs do themselves. They are hints, not proof.".into(), &t))
            }
            _ => self.log_table(cx),
        };
        let actions = Button::new("export").label("Export log").icon(icon("download")).on_click(cx.listener(|this, _, _, cx| this.export(cx)));
        page("Activity", actions, v_flex().gap_5().child(bar).child(body), &t)
    }

    fn statistics(&self, of: &[&(String, Vec<Day>)], alerts: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let [down, up] = colours(&t);
        let days: Vec<&Day> = of.iter().flat_map(|(_, days)| days).collect();
        let sum = |days: &[&Day]| {
            days.iter().fold(Count::default(), |mut s, d| {
                s.add(&d.total());
                s
            })
        };
        let all = sum(&days);
        if all == Count::default() && alerts == 0 {
            return v_flex().child(note("No traffic in this time || No traffic in this time. It is counted from when a VM first runs with this version.".into(), &t));
        }
        let tile = |name: &'static str, value: String, colour: Option<Hsla>| {
            v_flex()
                .flex_1()
                .min_w(px(130.))
                .p_4()
                .gap_1()
                .rounded(t.radius_lg)
                .border_1()
                .border_color(t.border)
                .bg(t.muted)
                .child(h_flex().gap_1p5().text_xs().text_color(t.muted_foreground).children(colour.map(dot)).child(name))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(value))
        };
        let tiles = h_flex().items_stretch().gap_3().flex_wrap().children([
            tile("Received", size(all.down), Some(down)),
            tile("Sent", size(all.up), Some(up)),
            tile("Connections", all.connections.to_string(), None),
            tile("Blocked attempts", all.blocked.to_string(), None),
            tile("Alerts", alerts.to_string(), None),
        ]);

        // Time.
        let bars = bars(&days);
        let most = bars.iter().map(|b| b.count.bytes()).max().unwrap_or(0).max(1);
        let last = bars.len() - 1;
        let marks = if bars.len() == 24 { 6 } else { bars.len().div_ceil(7) };
        const HIGH: f32 = 130.;
        let columns = bars.iter().enumerate().map(|(i, b)| {
            let tall = |bytes: u64| if bytes == 0 { 0. } else { (bytes as f32 / most as f32 * HIGH).max(2.) };
            let text = format!("{}: {} received, {} sent, {} blocked", b.label, size(b.count.down), size(b.count.up), b.count.blocked);
            let label = if i % marks == 0 && (i + marks / 2 <= last || i == last) { b.label.trim_start_matches("20").get(if bars.len() == 24 { 0..5 } else { 3..8 }).unwrap_or(&b.label).to_owned() } else { String::new() };
            v_flex()
                .id(("bar", i))
                .role(Role::Image)
                .aria_label(text.clone())
                .flex_1()
                .min_w_0()
                .gap_1()
                .hover(|d| d.bg(t.foreground.opacity(0.05)))
                .tooltip(move |window, cx| tooltip::Tooltip::new(text.clone()).build(window, cx))
                .child(
                    v_flex()
                        .border_b_1()
                        .border_color(t.border)
                        .h(px(HIGH + 1.))
                        .justify_end()
                        .items_center()
                        .gap(px(2.))
                        .child(div().w(relative(0.7)).max_w(px(24.)).rounded_t(px(3.)).bg(up).h(px(tall(b.count.up))))
                        .child(div().w(relative(0.7)).max_w(px(24.)).rounded_t(px(3.)).bg(down).h(px(tall(b.count.down)))),
                )
                .child(h_flex().h(px(16.)).justify_center().text_xs().whitespace_nowrap().text_color(t.muted_foreground).child(label))
        });
        let key = |colour, name: &'static str| h_flex().gap_1p5().text_xs().child(dot(colour)).child(name);
        let time = div().p_4().child(
            v_flex()
                .gap_3()
                .child(h_flex().gap_4().child(key(down, "Received")).child(key(up, "Sent")).child(div().flex_1()).child(div().text_xs().text_color(t.muted_foreground).child(format!("Top of the graph: {}", size(most)))))
                .child(h_flex().children(columns)),
        );

        // Whoever uses most.
        let mut vms: Vec<_> = of.iter().map(|(vm, days)| (vm.clone(), sum(&days.iter().collect::<Vec<_>>()))).collect();
        vms.sort_by_key(|(_, c)| std::cmp::Reverse(c.bytes()));
        let largest = vms.first().map_or(1, |(_, c)| c.bytes()).max(1);
        let line = |name: String, c: &Count, share: f32, value: String, colour: Hsla| {
            v_flex()
                .px_4()
                .py_2p5()
                .gap_1p5()
                .text_sm()
                .child(h_flex().gap_3().child(div().flex_1().min_w_0().truncate().child(name)).child(div().flex_none().text_color(t.muted_foreground).child(value)))
                .child(meter(share, colour, &t))
                .child(div().text_xs().text_color(t.muted_foreground).child(format!("{} received, {} sent, {} connections, {} blocked", size(c.down), size(c.up), c.connections, c.blocked)))
        };
        let total = all.bytes().max(1);
        let by_vm = vms.iter().map(|(vm, c)| line(vm.clone(), c, c.bytes() as f32 / largest as f32, format!("{}, {} %", size(c.bytes()), c.bytes() * 100 / total), t.primary)).collect();
        let list = |title: &'static str, by: fn(&Count) -> u64, show: fn(u64) -> String, colour: Hsla, none: &'static str| {
            let found = top(&days, 8, by);
            let largest = found.first().map_or(1, |(_, c)| by(c)).max(1);
            let rows: Vec<_> = found.iter().map(|(name, c)| line(name.clone(), c, by(c) as f32 / largest as f32, show(by(c)), colour)).collect();
            let rows = if rows.is_empty() { vec![div().p_4().child(note(none.into(), &t))] } else { rows };
            card(title, &t, rows).flex_1().min_w(px(320.))
        };
        v_flex()
            .gap_6()
            .child(tiles)
            .child(card("Traffic over time", &t, vec![time]))
            .child(card("Traffic by VM", &t, by_vm))
            .child(
                h_flex()
                    .items_start()
                    .gap_4()
                    .flex_wrap()
                    .child(list("Top destinations", Count::bytes, size, t.primary, "None yet."))
                    .child(list("Blocked most", |c| c.blocked, |n| if n == 1 { "1 time".into() } else { format!("{n} times") }, t.danger, "Nothing was blocked.")),
            )
    }

    fn log_table(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let a = &self.activity;
        let typed = a.search.read(cx).value().to_string();
        let filters = ["All", "DNS", "TCP", "UDP", "ICMP", "Blocked", ALERT].map(|f| {
            option(if f == ALERT { "Suspicious" } else { f }, &t, a.filter == f).text_sm().on_click(cx.listener(move |this, _, _, cx| {
                this.activity.filter = f;
                cx.notify();
            }))
        });
        let shown = self.events.iter().filter(|e| !self.locked(&e.vm) && a.vm.as_ref().is_none_or(|v| *v == e.vm) && matches(e, &typed)).filter(|e| match a.filter {
            "All" => true,
            "Blocked" => e.blocked,
            kind => e.kind == kind,
        });
        let shown: Vec<_> = shown.take(SHOWN).collect();
        let line = || h_flex().h(px(34.)).px_4().gap_4();
        let rows = shown.iter().map(|e| {
            let alert = e.kind == ALERT;
            line()
                .border_t_1()
                .border_color(t.border)
                .child(cell(100.).text_color(t.muted_foreground).font_family(t.mono_font_family.clone()).text_xs().child(clock(e.time)))
                .child(cell(110.).child(e.vm.clone()))
                .child(cell(44.).text_color(if alert { t.warning } else { t.muted_foreground }).child(e.kind.clone()))
                .child(cell(250.).child(e.target.clone()))
                .child(div().flex_1().min_w_0().truncate().text_color(t.muted_foreground).child(e.detail.clone()))
                .child(cell(64.).text_color(if e.blocked { t.danger } else { t.muted_foreground }).child(if e.blocked { "Blocked" } else { "Allowed" }))
        });
        let rows: Vec<_> = rows.collect();
        let head = line()
            .h(px(32.))
            .text_xs()
            .text_color(t.muted_foreground)
            .child(cell(100.).child("Time"))
            .child(cell(110.).child("VM"))
            .child(cell(44.).child("Type"))
            .child(cell(250.).child("Destination"))
            .child(div().flex_1().child("Details"))
            .child(cell(64.).child("Result"));
        let empty = if typed.is_empty() && a.filter == "All" { "Nothing here yet. The log fills when a VM runs." } else { "Nothing matches." };
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(div().w(px(320.)).child(Input::new(&a.search).cleanable(true).prefix(icon("search").size_4().text_color(t.muted_foreground))))
                    .child(h_flex().gap_1().children(filters)),
            )
            .child(v_flex().text_sm().rounded(t.radius_lg).border_1().border_color(t.border).bg(t.muted).overflow_hidden().child(head).when(rows.is_empty(), |d| d.child(div().p_4().border_t_1().border_color(t.border).child(note(empty.into(), &t)))).children(rows))
            .when(shown.len() == SHOWN, |d| d.child(note(format!("The newest {SHOWN} lines || The newest {SHOWN} lines. Export has more, and the VM's logs folder has all."), &t)))
            .when(self.events.iter().any(|e| e.detail.starts_with(UNLISTED)), |d| d.child(note("Allow blocked sites under Networks || What an allow-list blocked can be allowed on the Networks page.".into(), &t)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Count, Day, Event, bars, dates, matches, top};

    fn day(date: &str, hour: u8, target: &str, down: u64, blocked: u64) -> Day {
        let c = Count { down, blocked, ..Count::default() };
        Day { date: date.into(), hours: [(hour, c)].into(), targets: [(target.to_owned(), c)].into(), ..Day::default() }
    }

    #[test]
    fn days_of_several_vms_add_up() {
        let (a, b, c) = (day("2026-12-25", 3, "x", 5, 0), day("2026-12-26", 3, "y", 7, 2), day("2026-12-26", 3, "x", 1, 0));
        let today = bars(&[&b, &c]);
        assert!(today.len() == 24 && today[3].count.down == 8 && today[4].count.down == 0);
        let week = bars(&[&a, &b, &c]);
        assert_eq!(week.iter().map(|b| (b.label.as_str(), b.count.down)).collect::<Vec<_>>(), [("2026-12-25", 5), ("2026-12-26", 8)]);
        let names = |by: fn(&Count) -> u64| top(&[&a, &b, &c], 8, by).into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        assert_eq!((names(|c| c.down), names(|c| c.blocked)), (vec!["y".into(), "x".into()], vec!["y".into()]));
        assert!(dates(7).len() == 7 && dates(7).is_sorted());
    }

    #[test]
    fn the_log_is_searched_by_words() {
        let e = Event { time: 0, vm: "PAW Ärlig".into(), kind: "TCP".into(), target: "github.com:443".into(), detail: "140.82.1.1".into(), blocked: false, unlisted: false };
        assert!(matches(&e, "") && matches(&e, "GITHUB ärlig") && matches(&e, ":443 tcp") && !matches(&e, "github udp"));
    }
}
