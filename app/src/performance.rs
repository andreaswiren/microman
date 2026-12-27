//! What each running VM is doing: processor, memory, disk and network.
//!
//! Each VM's process counts (see runner.rs): processor use comes from Windows,
//! disk activity from the engine, traffic from our own network code, and memory
//! and disk in use from inside the VM.

use std::collections::{HashMap, VecDeque};

use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::*;
use gpui_kit::*;

use crate::sizes::amount;

use crate::machines::SECOND;
use crate::template::MAX_ADAPTERS;
use crate::{Microman, Page, dot, note, option};

/// One per second, for an hour.
const KEPT: usize = 3600;
/// Seconds shown, and seconds per point.
pub const RANGES: [(&str, usize, usize); 3] = [("1 minute", 60, 1), ("10 minutes", 600, 10), ("1 hour", 3600, 60)];

/// Percent, GB, then MB per second: disk read and write, network down and up.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    pub cpu: f64,
    pub memory: f64,
    pub disk: [f64; 2],
    /// Per adapter.
    pub net: [[f64; 2]; MAX_ADAPTERS],
}

impl Sample {
    fn all_net(&self) -> [f64; 2] {
        self.net.iter().fold([0.; 2], |a, n| [a[0] + n[0], a[1] + n[1]])
    }
}

#[derive(Default)]
pub struct History {
    samples: VecDeque<Sample>,
    /// Seconds seen, so that points keep their place when old ones go.
    seconds: usize,
}

/// A point on a graph: how long ago, and up to two values.
type Point = (SharedString, [f64; 2]);

impl History {
    pub fn push(&mut self, s: Sample) {
        self.samples.push_back(s);
        self.seconds += 1;
        if self.samples.len() > KEPT {
            self.samples.pop_front();
        }
    }

    pub fn last(&self) -> Sample {
        self.samples.back().copied().unwrap_or_default()
    }

    /// Averages of `size` seconds each. A group always covers the same
    /// seconds, so the graph moves along instead of trembling.
    fn points(&self, range: usize, size: usize, value: impl Fn(&Sample) -> [f64; 2]) -> Vec<Point> {
        let first = self.seconds - self.samples.len();
        let end = self.seconds / size * size;
        let start = end.saturating_sub(range).max(first.next_multiple_of(size));
        let groups = (start..end).step_by(size).map(|from| {
            let group = self.samples.range(from - first..from - first + size).map(&value);
            let sum = group.fold([0.; 2], |a, v| [a[0] + v[0], a[1] + v[1]]);
            (ago(end - from - size), sum.map(|v| v / size as f64))
        });
        groups.collect()
    }
}

fn ago(seconds: usize) -> SharedString {
    match seconds {
        0 => "Now".into(),
        s if s < 60 => format!("{s} s ago").into(),
        s if s % 60 == 0 => format!("{} min ago", s / 60).into(),
        s => format!("{} min {} s ago", s / 60, s % 60).into(),
    }
}

/// The next round number above `v`, to end an axis on.
fn ceiling(v: f64) -> f64 {
    let ten = 10f64.powf(v.max(0.1).log10().floor());
    [1., 2., 5., 10.].into_iter().map(|n| n * ten).find(|n| *n >= v).unwrap_or(10. * ten)
}

pub fn speed(mb: f64) -> String {
    match mb {
        m if m >= 10. => format!("{m:.0} MB/s"),
        m if m >= 1. => format!("{m:.1} MB/s"),
        m => format!("{:.0} KB/s", m * 1000.),
    }
}

/// Blue and orange stay apart for colour-blind readers, in light and dark.
pub fn colours(t: &Theme) -> [Hsla; 2] {
    let pair: [u32; 2] = if t.is_dark() { [0x338ced, 0xe76624] } else { [0x257de0, 0xf47230] };
    pair.map(|c| rgb(c).into())
}

/// One graph: its name, the value now, and what the two lines are called.
struct Graph {
    name: SharedString,
    now: String,
    /// Name and value now. One line needs no name.
    lines: Vec<(&'static str, String)>,
    value: Box<dyn Fn(&Sample) -> [f64; 2]>,
    /// The end of the axis, where it is given.
    most: Option<f64>,
    show: fn(f64) -> String,
}

fn two(name: impl Into<SharedString>, names: [&'static str; 2], s: Sample, value: impl Fn(&Sample) -> [f64; 2] + 'static) -> Graph {
    let now = value(&s);
    Graph {
        name: name.into(),
        now: speed(now[0] + now[1]),
        lines: vec![(names[0], speed(now[0])), (names[1], speed(now[1]))],
        value: Box::new(value),
        most: None,
        show: speed,
    }
}

/// Processors, memory and disk; the network differs from page to page.
fn graphs(s: Sample, gb: f64) -> Vec<Graph> {
    let size = |v: f64| if v.fract() == 0. { format!("{v:.0} GB") } else { format!("{v:.1} GB") };
    vec![
        Graph {
            name: "Processors".into(),
            now: format!("{:.0} %", s.cpu),
            lines: vec![],
            value: Box::new(|s| [s.cpu, 0.]),
            most: Some(100.),
            show: |v| format!("{v:.0} %"),
        },
        Graph {
            name: "Memory".into(),
            // Nothing in the VM has told how much it uses.
            now: if s.memory > 0. { format!("{:.1} GB of {}", s.memory, amount((gb * 1024.) as u64)) } else { amount((gb * 1024.) as u64) },
            lines: vec![],
            value: Box::new(|s| [s.memory, 0.]),
            most: Some(gb),
            show: size,
        },
        two("Disk activity", ["Read", "Write"], s, |s| s.disk),
    ]
}

impl Graph {
    fn chart(&self, id: SharedString, h: &History, range: usize, size: usize, small: bool, t: &Theme) -> AreaChart<Point, SharedString, f64> {
        let points = h.points(range, size, &self.value);
        let top = points.iter().flat_map(|p| p.1).fold(0., f64::max);
        let show = self.show;
        let mut chart = AreaChart::new(points)
            .id(id)
            .x(|p: &Point| p.0.clone())
            .y_domain(0., self.most.unwrap_or_else(|| ceiling(top)))
            .y_padding(0., 0.)
            .appear(false)
            .interactive(!small)
            .grid(!small)
            .grid_dashed(false)
            .x_axis(!small)
            .x_tick_count(3)
            .y_axis(!small)
            .y_tick_count(3)
            .y_tick_format(show)
            .tooltip_value(move |_, _, v| show(v).into())
            .accessibility_label(format!("{}, now {}", self.name, self.now));
        for (n, colour) in colours(t).into_iter().enumerate().take(self.lines.len().max(1)) {
            chart = chart.y(move |p: &Point| p.1[n]).stroke(colour).fill(colour.opacity(0.1)).linear();
            chart = chart.name(self.lines.get(n).map_or(self.name.clone(), |l| l.0.into()));
        }
        chart
    }
}

impl Microman {
    pub fn watch(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SECOND).await;
                let alive = this.update(cx, |this, cx| {
                    this.remember();
                    this.tick(cx);
                    this.keep_thumbs(cx);
                    let after = this.settings.lock_minutes;
                    if after > 0 && this.locks.any_open() && crate::tray::idle_minutes() >= after {
                        this.lock_all(|_| false, cx);
                    }
                    if matches!(this.page, Page::Overview | Page::Vm(_)) && !this.live.is_empty() {
                        for (_, live) in &this.live {
                            live.update(cx, |live, cx| live.refresh(None, cx));
                        }
                        cx.notify();
                    }
                    if matches!(this.page, Page::Vm(i) if this.machines[i].running && this.vm_tab < 2) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Adds this second to the graphs.
    fn remember(&mut self) {
        for m in self.machines.iter().filter(|m| m.runs()) {
            let s = m.status.stats;
            let net = s.net;
            self.histories.entry(m.vm.name.clone()).or_default().push(Sample { cpu: s.cpu, memory: s.memory, disk: s.disk, net });
        }
    }

    /// Four small graphs that open the large ones.
    pub fn activity_strip(&self, i: usize, cx: &mut Context<Self>) -> Option<Div> {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let h = self.histories.get(&m.vm.name).filter(|_| m.running)?;
        let mut graphs = graphs(h.last(), m.vm.memory as f64 / 1024.);
        graphs.push(two("Network", ["Down", "Up"], h.last(), Sample::all_net));
        let tiles = graphs.into_iter().map(|g| {
            v_flex()
                .id(g.name.clone())
                .role(Role::Button)
                .aria_label(format!("{} graph", g.name))
                .flex_1()
                .min_w_0()
                .p_3()
                .gap_1()
                .rounded(t.radius)
                .border_1()
                .border_color(t.border)
                .bg(t.muted)
                .cursor_pointer()
                .hover(|d| d.border_color(t.primary))
                .child(div().truncate().text_xs().text_color(t.muted_foreground).child(g.name.clone()))
                .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(g.now.clone()))
                .child(div().h(px(36.)).child(g.chart(format!("small-{}", g.name).into(), h, 60, 1, true, &t)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.vm_tab = 1;
                    cx.notify();
                }))
        });
        Some(h_flex().gap_2().items_stretch().children(tiles))
    }

    pub fn performance(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let Some(h) = self.histories.get(&m.vm.name).filter(|_| m.running) else {
            return note("Start the VM to see what it is doing.".into(), &t);
        };
        let (_, range, size) = RANGES[self.range];
        let ranges = RANGES.iter().enumerate().map(|(n, (name, ..))| {
            option(name, &t, n == self.range).text_sm().on_click(cx.listener(move |this, _, _, cx| {
                this.range = n;
                cx.notify();
            }))
        });
        let card = || {
            v_flex().w(px(300.)).flex_grow(1.).p_4().gap_3().rounded(t.radius_lg).border_1().border_color(t.border).bg(t.muted)
        };
        let title = |name: SharedString, now: String| {
            h_flex()
                .justify_between()
                .child(div().flex_1().min_w_0().truncate().text_color(t.muted_foreground).child(name))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(now))
        };
        let mut graphs = graphs(h.last(), m.vm.memory as f64 / 1024.);
        for (a, id) in m.vm.networks.iter().enumerate() {
            let on = self.library.network(id).map_or(id.as_str(), |n| &n.name);
            let name = if m.vm.networks.len() == 1 { "Network".to_owned() } else { format!("Adapter {}, {on}", a + 1) };
            graphs.push(two(name, ["Down", "Up"], h.last(), move |s| s.net[a]));
        }
        let cards = graphs.into_iter().map(|g| {
            // The value now stands next to the colour, so neither is needed alone.
            let key = g.lines.iter().zip(colours(&t)).map(|((name, now), colour)| {
                h_flex().gap_1p5().text_xs().child(dot(colour)).child(*name).child(div().text_color(t.muted_foreground).child(now.clone()))
            });
            let chart = g.chart(format!("{}-{}", g.name, m.vm.name).into(), h, range, size, false, &t);
            card()
                .child(title(g.name.clone(), g.now.clone()))
                .child(h_flex().h(px(16.)).gap_4().children(key.collect::<Vec<_>>()))
                .child(div().h(px(150.)).child(chart))
        });
        let (used, file) = (m.status.stats.disk_used, crate::machines::size(m.files));
        let share = used / (m.vm.disk as f64 / 1024.) * 100.;
        let disk = card()
            .w_full()
            .child(title("Disk space".into(), format!("{used:.1} GB of {}", amount(m.vm.disk))))
            .child(Progress::new("disk-space").value(share as f32).accessibility_label("Disk space in use"))
            .child(note(format!("Its file on this PC takes {file}."), &t));
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .child(h_flex().gap_1().children(ranges)),
            )
            .child(h_flex().items_stretch().gap_4().flex_wrap().children(cards))
            .child(disk)
    }
}

pub type Histories = HashMap<String, History>;

#[cfg(test)]
mod tests {
    use super::{History, KEPT, Sample, ago, ceiling, speed};

    #[test]
    fn points_are_averages_that_keep_their_place() {
        let mut h = History::default();
        let cpu = |h: &History, range, size| h.points(range, size, |s| [s.cpu, 0.]).iter().map(|p| p.1[0]).collect::<Vec<_>>();
        for n in 0..25 {
            h.push(Sample { cpu: n as f64, ..Sample::default() });
        }
        // The seconds 20 to 24 are not a whole group yet.
        assert_eq!(cpu(&h, 600, 10), [4.5, 14.5]);
        assert_eq!(cpu(&h, 3, 1), [22., 23., 24.]);
        for n in 25..KEPT + 7 {
            h.push(Sample { cpu: n as f64, ..Sample::default() });
        }
        assert_eq!(h.samples.len(), KEPT);
        // The first group lost its start, so it is left out.
        assert_eq!(cpu(&h, KEPT, 10)[0], 14.5);
        assert_eq!(cpu(&h, 600, 10).len(), 60);
        assert_eq!(h.points(60, 1, |_| [0.; 2]).last().unwrap().0, "Now");
    }

    #[test]
    fn numbers_are_easy_to_read() {
        assert_eq!([0.03, 1., 1.2, 4.9, 61.].map(ceiling), [0.1, 1., 2., 5., 100.]);
        assert_eq!([0.034, 3.14, 42.4].map(speed), ["34 KB/s", "3.1 MB/s", "42 MB/s"]);
        assert_eq!([0, 5, 120, 90].map(|s| ago(s).to_string()), ["Now", "5 s ago", "2 min ago", "1 min 30 s ago"]);
    }
}
