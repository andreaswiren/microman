//! The list of networks, choosing one for an adapter, and your own networks.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::sure::sure;
use crate::look::{card, row, value};
use crate::nics::{self, Vlan};
use crate::template::{Library, Mode, Network};
use crate::{LATER, Microman, icon, note, option, page, seen, table};

pub const MAX_VLAN: u64 = 4094;

/// A network made in the window. Kept in the settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Own {
    pub id: String,
    pub name: String,
    pub mode: Mode,
    /// 0 is none.
    pub vlan: u16,
    /// The physical card, for a bridged one.
    pub card: String,
    pub ipv4: String,
}

impl Own {
    fn network(&self) -> Network {
        let about = match self.mode {
            Mode::Bridged if self.vlan > 0 => format!("VMs are their own machines on VLAN {} of your local network.", self.vlan),
            Mode::Bridged => "VMs are their own machines on your local network, with addresses from your router.".into(),
            Mode::Private => "VMs on this network reach each other. Internet access is off.".into(),
            Mode::Nat => "Internet and your local network, through this PC's address.".into(),
            Mode::Limited => "Internet only. This PC and your local network are unreachable.".into(),
        };
        Network {
            id: self.id.clone(),
            name: self.name.clone(),
            about,
            mode: self.mode,
            vlan: self.vlan,
            ipv4: self.ipv4.clone(),
            ipv6: ipv6_for(&self.ipv4),
            dns_proxy: false,
            log: false,
            internet: self.mode != Mode::Private,
            dhcp: vec![],
        }
    }
}

/// The IPv6 network that goes with 10.77.120.0/24: fd77:77:120::/64.
fn ipv6_for(ipv4: &str) -> String {
    address(ipv4).map_or(String::new(), |ip| format!("fd77:77:{}::/64", ip.octets()[2]))
}

/// What is known, with your own networks.
pub fn with_own(mut library: Library, own: &[Own]) -> Library {
    for o in own {
        library.networks.retain(|n| n.id != o.id);
        library.networks.push(o.network());
    }
    library
}

/// A name for templates: "Kund A, VLAN 20" is kund-a-vlan-20.
pub fn id_for(kind: &str, name: &str, taken: impl Fn(&str) -> bool) -> String {
    let plain: String = name.to_lowercase().chars().map(|c| match c {
        'å' | 'ä' => 'a',
        'ö' => 'o',
        c if c.is_ascii_alphanumeric() => c,
        _ => '-',
    }).collect();
    let words: Vec<_> = plain.split('-').filter(|w| !w.is_empty()).collect();
    let mut id = words.join("-");
    // A name in a template cannot start with a digit.
    if !id.starts_with(|c: char| c.is_ascii_alphabetic()) {
        id = format!("{kind}-{id}").trim_end_matches('-').to_owned();
    }
    let first = id.clone();
    let mut n = 2;
    while taken(&id) {
        id = format!("{first}-{n}");
        n += 1;
    }
    id
}

/// Every word must be somewhere: in the name, kind, VLAN, addresses or VMs.
fn matches(n: &Network, vms: &[&str], typed: &str) -> bool {
    let mut all = format!("{} {} {} {} {} {}", n.name, n.id, kind(n.mode), n.ipv4, n.ipv6, vms.join(" "));
    if n.vlan > 0 {
        all += &format!(" vlan {0} vlan{0}", n.vlan);
    }
    for (_, v) in &n.dhcp {
        all += " ";
        all += v;
    }
    let all = all.to_lowercase();
    typed.to_lowercase().split_whitespace().all(|w| all.contains(w))
}

pub fn kind(mode: Mode) -> &'static str {
    match mode {
        Mode::Limited => "Limited",
        Mode::Nat => "NAT",
        Mode::Bridged => "Bridged",
        Mode::Private => "Private",
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Column {
    Name,
    Kind,
    Vlan,
    Ipv4,
    Ipv6,
    Vms,
}

const COLUMNS: [(Column, &str, f32); 6] =
    [(Column::Name, "Name", 0.), (Column::Kind, "Kind", 90.), (Column::Vlan, "VLAN", 70.), (Column::Ipv4, "IPv4", 130.), (Column::Ipv6, "IPv6", 150.), (Column::Vms, "VMs", 60.)];

/// So that 10.2.0.0 comes before 10.10.0.0.
fn address(text: &str) -> Option<std::net::Ipv4Addr> {
    text.split('/').next()?.parse().ok()
}

pub struct Networks {
    search: Entity<InputState>,
    sort: (Column, bool),
    /// The adapter that is getting another network.
    pub choosing: Option<usize>,
    /// Being made, or changed when it has an id.
    form: Option<Own>,
    name: Entity<InputState>,
    vlan: Entity<InputState>,
    cards: Vec<nics::Card>,
}

pub type Pick = Rc<dyn Fn(&mut Microman, String, &mut Context<Microman>)>;

impl Networks {
    pub fn new(window: &mut Window, cx: &mut Context<Microman>) -> (Self, Vec<Subscription>) {
        let field = |hint: &'static str, window: &mut Window, cx: &mut Context<Microman>| cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let search = field("Search name, VLAN ID, address or VM", window, cx);
        let name = field("Such as Customers", window, cx);
        let vlan = field("None", window, cx);
        let follow = [&search, &name, &vlan].map(|f| cx.subscribe(f, |_, _, _: &InputEvent, cx| cx.notify()));
        let this = Self { search, sort: (Column::Name, false), choosing: None, form: None, name, vlan, cards: vec![] };
        (this, follow.into())
    }
}

/// The number typed for a VLAN; 0 for nothing.
fn vlan_id(text: &str) -> Result<u16, &'static str> {
    match text.trim() {
        "" => Ok(0),
        t => t.parse().ok().filter(|n| (1..=MAX_VLAN).contains(&u64::from(*n))).ok_or("A VLAN ID is a number from 1 to 4094."),
    }
}

impl Microman {
    /// The names of the VMs on it.
    fn users(&self, id: &str) -> Vec<&str> {
        self.machines.iter().filter(|m| m.vm.networks.iter().any(|n| n == id)).map(|m| m.vm.name.as_str()).collect()
    }

    /// `only`: networks that do not work yet can be seen but not picked.
    pub fn network_list(&self, id: &'static str, chosen: &str, only: bool, pick: Pick, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let typed = self.networks.search.read(cx).value().to_string();
        let mut shown: Vec<_> = self.library.networks.iter().map(|n| (n, self.users(&n.id))).filter(|(n, vms)| matches(n, vms, &typed)).collect();
        let (by, down) = self.networks.sort;
        shown.sort_by_cached_key(|(n, _)| n.name.to_lowercase());
        shown.sort_by(|(a, x), (b, y)| match by {
            Column::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            Column::Kind => kind(a.mode).cmp(kind(b.mode)),
            Column::Vlan => a.vlan.cmp(&b.vlan),
            Column::Ipv4 => address(&a.ipv4).cmp(&address(&b.ipv4)),
            Column::Ipv6 => a.ipv6.cmp(&b.ipv6),
            Column::Vms => x.len().cmp(&y.len()),
        });
        if down {
            shown.reverse();
        }
        let cell = |width: f32| if width > 0. { div().w(px(width)).flex_none() } else { div().flex_1().min_w_0() };
        let slim = self.slim;
        let heads = COLUMNS.into_iter().filter(|(c, ..)| !slim || *c != Column::Ipv6).map(|(column, name, width)| {
            cell(width).child(
                h_flex()
                    .id(name)
                    .role(Role::Button)
                    .aria_label(format!("Sort by {name}"))
                    .relative()
                    .children(seen(format!("Sort by {name}")))
                    .gap_1()
                    .cursor_pointer()
                    .hover(|d| d.text_color(t.foreground))
                    .child(name)
                    .when(by == column, |d| d.child(icon(if down { "chevron-down" } else { "chevron-up" }).size_3()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let (by, down) = this.networks.sort;
                        this.networks.sort = (column, by == column && !down);
                        cx.notify();
                    })),
            )
        });
        let (count, all) = (shown.len(), self.library.networks.len());
        let quiet = t.muted_foreground;
        let rows = shown.into_iter().enumerate().map(|(i, (n, vms))| {
            let (here, later) = (n.id == chosen, n.mode != Mode::Limited);
            let (id, pick) = (n.id.clone(), pick.clone());
            h_flex()
                .id(SharedString::from(n.id.clone()))
                .role(Role::Button)
                .aria_label(n.name.clone())
                .relative()
                .children(seen(format!("Network {}", n.name)))
                .h(px(36.))
                .flex_none()
                .px_4()
                .gap_3()
                .when(i > 0, |d| d.border_t_1().border_color(t.border))
                .when(here, |d| d.bg(t.list_active))
                .child(
                    cell(0.).child(
                        h_flex()
                            .gap_2()
                            .child(icon(if here { "circle-check" } else { "network" }).size_4().flex_none().text_color(if here { t.primary } else { quiet }))
                            .child(div().truncate().child(n.name.clone()))
                            .when(later && !slim, |d| d.child(div().flex_none().text_xs().text_color(quiet).child(LATER))),
                    ),
                )
                .child(cell(COLUMNS[1].2).child(kind(n.mode)))
                .child(cell(COLUMNS[2].2).child(if n.vlan > 0 { n.vlan.to_string() } else { "–".into() }))
                .child(cell(COLUMNS[3].2).truncate().text_color(quiet).child(match n.ipv4.as_str() {
                    "" => "From your router".to_owned(),
                    ip => ip.to_owned(),
                }))
                .when(!slim, |d| {
                    d.child(cell(COLUMNS[4].2).truncate().text_color(quiet).child(match n.ipv6.as_str() {
                        "" => "From your router".to_owned(),
                        ip => ip.to_owned(),
                    }))
                })
                .child(cell(COLUMNS[5].2).text_color(quiet).child(vms.len().to_string()))
                .map(|d| match only && later {
                    true => d.opacity(0.55).cursor_not_allowed(),
                    false => d.cursor_pointer().hover(|d| d.bg(t.list_hover)).on_click(cx.listener(move |this, _, _, cx| pick(this, id.clone(), cx))),
                })
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .gap_2()
            .text_sm()
            .child(
                h_flex()
                    .gap_3()
                    .child(div().w(px(320.)).child(Input::new(&self.networks.search).cleanable(true).prefix(icon("search").size_4().text_color(quiet))))
                    .child(note(if count == all { format!("{all} networks") } else { format!("{count} of {all} networks") }, &t)),
            )
            .child(
                v_flex()
                    .rounded(t.radius_lg)
                    .border_1()
                    .border_color(t.border)
                    .bg(t.muted)
                    .overflow_hidden()
                    .child(h_flex().h(px(32.)).px_4().gap_3().text_xs().text_color(quiet).border_b_1().border_color(t.border).children(heads))
                    .child(v_flex().id(id).max_h(px(360.)).overflow_y_scroll().when(rows.is_empty(), |d| d.child(div().p_4().child(note("No network matches.".into(), &t)))).children(rows)),
            )
    }

    // ---- the page

    pub fn networks_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let views = self.network_tabs(cx);
        if self.network_tab != 1 {
            let body = if self.network_tab == 0 { self.map(cx) } else { self.allow_list(cx) };
            return page("Networks", views, body, &t);
        }
        let views = h_flex().gap_3().child(views).child(Button::new("new-network").label("New network").icon(icon("plus")).on_click(cx.listener(|this, _, window, cx| {
            this.edit_network(Own { mode: Mode::Bridged, ..Own::default() }, window, cx);
        })));
        let n = &self.library.networks[self.network.min(self.library.networks.len() - 1)];
        let pick: Pick = Rc::new(|this, id, cx| {
            this.network = this.library.networks.iter().position(|n| n.id == id).unwrap_or(0);
            this.networks.form = None;
            this.read_cards();
            cx.notify();
        });
        let list = self.network_list("networks", &n.id, false, pick, cx);
        let below = match &self.networks.form {
            Some(form) => self.network_form(form, cx),
            None => self.network_facts(n, cx),
        };
        page("Networks", views, v_flex().gap_6().child(list).child(below), &t)
    }

    pub fn read_cards(&mut self) {
        self.networks.cards = nics::cards();
    }

    fn network_facts(&self, n: &Network, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let users = self.users(&n.id).into_iter().map(String::from).collect::<Vec<_>>();
        let given = |s: &str| if s.is_empty() { "From your router".to_owned() } else { s.to_owned() };
        let yes = |on: bool, a: &'static str, b: &'static str| value(if on { a } else { b }, &t);
        let near = matches!(n.mode, Mode::Nat | Mode::Bridged);
        let together = matches!(n.mode, Mode::Private | Mode::Bridged);
        let own = self.settings.networks.iter().find(|o| o.id == n.id).cloned();
        let used = !users.is_empty();
        let title = h_flex()
            .gap_2()
            .child(div().flex_1().text_lg().font_weight(FontWeight::SEMIBOLD).child(n.name.clone()))
            .children(own.clone().map(|own| {
                h_flex()
                    .gap_2()
                    .child(Button::new("edit-network").label("Edit").accessibility_label("Edit network").small().on_click(cx.listener(move |this, _, window, cx| this.edit_network(own.clone(), window, cx))))
                    .child({
                        let id = n.id.clone();
                        Button::new("delete-network").label("Delete").accessibility_label("Delete network").small().disabled(used).tooltip(if used { "VMs use it" } else { "Delete this network" }).on_click(
                            cx.listener(move |_, _, window, cx| {
                                let id = id.clone();
                                sure(cx.entity(), "Delete this network?".into(), "Its addresses and other settings are lost.", "Delete network", window, cx, move |this, _, cx| {
                                    this.settings.networks.retain(|o| o.id != id);
                                    this.networks_changed(cx);
                                    this.network = 0;
                                });
                            }),
                        )
                    })
            }));
        let mut addresses = vec![
            row("hash", "IPv4", "", &t).child(value(given(&n.ipv4), &t)),
            row("hash", "IPv6", "", &t).child(value(if n.mode == Mode::Bridged { given(&n.ipv6) } else if n.ipv6.is_empty() { "None".into() } else { n.ipv6.clone() }, &t)),
        ];
        if n.mode == Mode::Bridged {
            addresses.push(row("tag", "VLAN ID", "", &t).child(value(if n.vlan > 0 { n.vlan.to_string() } else { "None, untagged".into() }, &t)));
        }
        addresses.push(row("monitor", "Used by", if used { users.join(", ") } else { "No VMs".into() }, &t));
        v_flex()
            .gap_4()
            .child(title)
            .child(note(n.about.clone(), &t))
            .when(n.mode != Mode::Limited, |d| {
                d.child(
                    h_flex().p_3().gap_3().rounded(t.radius).border_1().border_color(t.warning).child(icon("triangle-alert").text_color(t.warning)).child(
                        div().flex_1().text_sm().child("This network does not carry anything in this version. VMs can use Limited, or no network at all."),
                    ),
                )
            })
            .child(
                h_flex()
                    .items_start()
                    .gap_6()
                    .child(div().flex_1().min_w_0().child(card("Access", &t, vec![
                        row("globe", "Internet", "", &t).child(yes(n.internet, "Allowed", "Off")),
                        row("house", "Your local network and this PC", "", &t).child(yes(near, "Allowed", "Blocked")),
                        row("boxes", "Other VMs on it", "", &t).child(yes(together, "Allowed", "Blocked")),
                    ])))
                    .child(div().flex_1().min_w_0().child(card("Addresses", &t, addresses))),
            )
            .when(!n.dhcp.is_empty(), |d| d.child(table(n.dhcp.iter().map(|(a, b)| (a.as_str(), b.clone())), &t)))
            .when(n.mode == Mode::Bridged, |d| {
                let chosen = own.map(|o| o.card).unwrap_or_default();
                d.child(card("Network cards in this PC", &t, self.card_rows(&chosen, &t)))
            })
            .when(n.mode == Mode::Limited, |d| {
                d.child(note(
                    concat!("Lookups go through ", env!("BRAND_NAME"), ", which asks Quad9 and Cloudflare unless a VM has other DNS servers. Lookups and connections are kept in the activity log. Choose for how long in Settings.").into(),
                    &t,
                ))
            })
    }

    /// Each physical card, and whether it can carry VLANs.
    fn card_rows(&self, chosen: &str, t: &Theme) -> Vec<Div> {
        if self.networks.cards.is_empty() {
            return vec![row("ethernet-port", "No network card was found", "", t)];
        }
        let rows = self.networks.cards.iter().map(|c| {
            let color = match c.vlan {
                Vlan::Yes => t.success,
                Vlan::Off => t.warning,
                _ => t.muted_foreground,
            };
            let name = format!("{}{}{}", c.name, if c.connected { "" } else { ", not connected" }, if c.id == chosen { ", used by this network" } else { "" });
            row(if c.vlan == Vlan::Wifi { "wifi" } else { "ethernet-port" }, name, format!("{}. {}", c.model, c.vlan.text()), t)
                .child(div().flex_none().text_color(color).child(c.vlan.short()))
        });
        rows.collect()
    }

    // ---- making one

    fn edit_network(&mut self, form: Own, window: &mut Window, cx: &mut Context<Self>) {
        self.read_cards();
        let vlan = if form.vlan > 0 { form.vlan.to_string() } else { String::new() };
        self.networks.name.update(cx, |f, cx| f.set_value(form.name.clone(), window, cx));
        self.networks.vlan.update(cx, |f, cx| f.set_value(vlan, window, cx));
        let mut form = form;
        // The connected card that can do most comes first.
        if form.card.is_empty() {
            form.card = self.networks.cards.first().map(|c| c.id.clone()).unwrap_or_default();
        }
        self.networks.form = Some(form);
        cx.notify();
    }

    /// The form as a network, or what is wrong with it.
    fn typed_network(&self, form: &Own, cx: &App) -> Result<Own, String> {
        let name = self.networks.name.read(cx).value().trim().to_owned();
        if name.is_empty() || name.chars().count() > 60 || name.chars().any(char::is_control) {
            return Err("Give it a name of 1 to 60 characters.".into());
        }
        let others = || self.library.networks.iter().filter(|n| n.id != form.id);
        if others().any(|n| n.name.to_lowercase() == name.to_lowercase()) {
            return Err(format!("There is already a network named {name}."));
        }
        let bridged = form.mode == Mode::Bridged;
        let vlan = if bridged { vlan_id(&self.networks.vlan.read(cx).value())? } else { 0 };
        let card = if bridged { form.card.clone() } else { String::new() };
        if vlan > 0 {
            let on = self.networks.cards.iter().find(|c| c.id == card).ok_or("Choose a network card for the VLAN.")?;
            if on.vlan != Vlan::Yes {
                return Err(format!("{} cannot carry VLAN {vlan}. {}", on.name, on.vlan.text()));
            }
            if let Some(twin) = self.settings.networks.iter().find(|o| o.id != form.id && o.vlan == vlan && o.card == card) {
                return Err(format!("{} is already VLAN {vlan} on that card.", twin.name));
            }
        }
        let id = if form.id.is_empty() { id_for("network", &name, |id| self.library.network(id).is_some()) } else { form.id.clone() };
        let taken: HashSet<_> = others().filter_map(|n| address(&n.ipv4)).map(|ip| ip.octets()[..3].to_vec()).collect();
        let ipv4 = match bridged {
            true => String::new(),
            false if !form.ipv4.is_empty() => form.ipv4.clone(),
            false => (100..=250).find(|n| !taken.contains(&vec![10, 77, *n])).map_or(String::new(), |n| format!("10.77.{n}.0/24")),
        };
        Ok(Own { id, name, mode: form.mode, vlan, card, ipv4 })
    }

    fn networks_changed(&mut self, cx: &mut Context<Self>) {
        self.library = self.settings.library();
        self.save_settings(cx);
        self.check(cx);
        cx.notify();
    }

    fn network_form(&self, form: &Own, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let bridged = form.mode == Mode::Bridged;
        let kinds = [Mode::Bridged, Mode::Private, Mode::Nat].map(|mode| {
            option(kind(mode), &t, form.mode == mode).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(f) = &mut this.networks.form {
                    f.mode = mode;
                    f.ipv4.clear();
                }
                cx.notify();
            }))
        });
        let about = match form.mode {
            Mode::Bridged => "VMs are their own machines on your local network",
            Mode::Private => "VMs reach each other, not the internet",
            _ => "Internet and local network, through this PC's address",
        };
        let mut rows = vec![
            row("text-cursor-input", "Name", "", &t).child(div().w(px(280.)).child(Input::new(&self.networks.name))),
            row("network", "Kind", about, &t).children(kinds),
        ];
        if bridged {
            rows.push(row("tag", "VLAN ID", "1 to 4094. Empty for untagged traffic.", &t).child(div().w(px(120.)).child(Input::new(&self.networks.vlan))));
        }
        let cards = self.networks.cards.iter().zip(self.card_rows("", &t)).map(|(c, line)| {
            let id = c.id.clone();
            let here = c.id == form.card;
            line.child(option(if here { "Chosen" } else { "Choose" }, &t, here).id(SharedString::from(id.clone())).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(f) = &mut this.networks.form {
                    f.card = id.clone();
                }
                cx.notify();
            })))
        });
        let cards: Vec<_> = cards.collect();
        let typed = self.typed_network(form, cx);
        let empty = self.networks.name.read(cx).value().trim().is_empty();
        v_flex()
            .gap_4()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(if form.id.is_empty() { "New network" } else { "Change network" }))
            .child(card("", &t, rows))
            .when(bridged && !cards.is_empty(), |d| d.child(card("Network card", &t, cards)))
            .children(typed.as_ref().err().filter(|_| !empty).map(|e| div().text_sm().text_color(t.danger).child(e.clone())))
            .child(note("Prepared only: they carry no traffic yet || You can prepare networks now. They start to carry traffic in a later version.".into(), &t))
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("save-network").label("Save").accessibility_label("Save network").primary().disabled(typed.is_err()).on_click(cx.listener(|this, _, _, cx| {
                        let Some(Ok(own)) = this.networks.form.as_ref().map(|f| this.typed_network(f, cx)) else { return };
                        this.networks.form = None;
                        let id = own.id.clone();
                        match this.settings.networks.iter_mut().find(|o| o.id == own.id) {
                            Some(old) => *old = own,
                            None => this.settings.networks.push(own),
                        }
                        this.networks_changed(cx);
                        this.network = this.library.networks.iter().position(|n| n.id == id).unwrap_or(0);
                    })))
                    .child(Button::new("cancel-network").label("Cancel").accessibility_label("Cancel network").ghost().on_click(cx.listener(|this, _, _, cx| {
                        this.networks.form = None;
                        cx.notify();
                    }))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Own, id_for, ipv6_for, matches, vlan_id, with_own};
    use crate::template::{Library, Mode};

    #[test]
    fn names_vlans_addresses_and_vms_are_found() {
        let own = Own { id: "kund".into(), name: "Kund Ärlig".into(), mode: Mode::Bridged, vlan: 120, ..Own::default() };
        let n = own.network();
        for typed in ["", "ärlig", "VLAN 120", "vlan120", "bridged kund", "paw"] {
            assert!(matches(&n, &["PAW one"], typed), "{typed}");
        }
        assert_eq!((ipv6_for("10.77.120.0/24"), ipv6_for("")), ("fd77:77:120::/64".into(), String::new()));
        for typed in ["121", "nat", "kund 7"] {
            assert!(!matches(&n, &[], typed), "{typed}");
        }
        let lab = Library::builtin().unwrap();
        assert!(matches(lab.network("lab").unwrap(), &[], "10.20 lab.internal"));
    }

    #[test]
    fn a_network_made_here_works_in_templates() {
        let id = id_for("network", "20 Åkes nät", |id| id == "network-20-akes-nat");
        assert_eq!(id, "network-20-akes-nat-2");
        assert_eq!(id_for("network", "!!", |_| false), "network");
        let own = Own { id: id.clone(), name: "Å".into(), mode: Mode::Private, ipv4: "10.77.20.0/24".into(), ..Own::default() };
        let mut library = with_own(Library::builtin().unwrap(), &[own]);
        library.add(&format!("vm \"a\" {{\n system = system.debian-13\n desktop = \"lxqt\"\n network = network.{id}\n}}")).unwrap();
        assert_eq!(library.vms[0].networks, [id]);
    }

    #[test]
    fn vlan_ids_have_limits() {
        assert_eq!((vlan_id(""), vlan_id(" 1 "), vlan_id("4094")), (Ok(0), Ok(1), Ok(4094)));
        assert!(["0", "4095", "-1", "x", "70000"].iter().all(|v| vlan_id(v).is_err()));
    }
}
