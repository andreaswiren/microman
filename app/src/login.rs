//! The user name, password, address and cloud-init text of a VM: the tab on
//! its page, and the same fields for a new one.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use zeroize::Zeroizing;

use crate::credentials::STORE;
use crate::look::{card, row, tall};
use crate::machines::Machine;
use crate::template::{Address, MAX_ADAPTERS, USER, Vm, check_cloud_init, check_names, check_user, trimmed};
use crate::{Microman, Page, icon, note, option, secret};

const EXAMPLE: &str = "#cloud-config\npackages: [htop]\nruncmd:\n  - echo ready > /etc/motd";

pub struct Form {
    /// The VM whose values are in the fields.
    of: Option<String>,
    /// User name, password, the password again, then address and gateway for
    /// IPv4 and IPv6 of one adapter, DNS, search domain.
    fields: [Entity<InputState>; 9],
    /// The adapter whose addresses are in the fields, and those of the others.
    adapter: usize,
    addresses: [Address; MAX_ADAPTERS],
    cloud_init: Entity<TextareaState>,
    ask: bool,
    error: String,
}

/// What the fields say.
pub struct Typed {
    user: String,
    ask: bool,
    password: Option<Zeroizing<String>>,
    addresses: Vec<Address>,
    dns: Vec<std::net::IpAddr>,
    search: String,
    cloud_init: String,
}

impl Typed {
    pub fn put(&self, vm: &mut Vm) {
        (vm.user, vm.ask) = (self.user.clone(), self.ask);
        (vm.addresses, vm.cloud_init) = (self.addresses.clone(), self.cloud_init.clone());
        (vm.dns, vm.search) = (self.dns.clone(), self.search.clone());
    }

    /// The password as it is kept until the VM has it.
    pub fn secret(&self) -> anyhow::Result<Option<String>> {
        self.password.as_ref().map(|p| secret::protect(p)).transpose()
    }
}

impl Form {
    pub fn new(window: &mut Window, cx: &mut Context<Microman>) -> (Self, Vec<Subscription>) {
        let hints = [USER, "Not changed", "", "Automatic, or such as 10.0.5.20/24", "The first address of the network", "Automatic, or such as fd12:3456:789a::20/64", "The first address of the network", "Quad9 and Cloudflare", "Such as corp.example.com"];
        let mut n = 0;
        let fields = hints.map(|hint| {
            n += 1;
            cx.new(|cx| InputState::new(window, cx).masked(n == 2 || n == 3).placeholder(hint))
        });
        let cloud_init = cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 18).placeholder(EXAMPLE));
        let mut follow: Vec<_> = fields.iter().map(|f| cx.subscribe(f, |_, _, _: &InputEvent, cx| cx.notify())).collect();
        follow.push(cx.subscribe(&cloud_init, |_, _, _: &InputEvent, cx| cx.notify()));
        (Form { of: None, fields, adapter: 0, addresses: Default::default(), cloud_init, ask: false, error: String::new() }, follow)
    }

    /// None: the fields are filled in again.
    pub fn of(&mut self, vm: Option<String>) {
        self.of = vm;
    }

    fn fill(&mut self, of: &str, vm: &Vm, window: &mut Window, cx: &mut App) {
        let dns = vm.dns.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
        self.addresses = std::array::from_fn(|n| vm.address(n));
        self.adapter = self.adapter.min(vm.networks.len().saturating_sub(1));
        let a = &self.addresses[self.adapter];
        let values = [&vm.user, "", "", &a.ip, &a.gateway, &a.ip6, &a.gateway6, &dns, &vm.search];
        for (field, value) in self.fields.iter().zip(values) {
            field.update(cx, |f, cx| f.set_value(value.to_owned(), window, cx));
        }
        self.cloud_init.update(cx, |f, cx| f.set_value(vm.cloud_init.clone(), window, cx));
        (self.of, self.ask, self.error) = (Some(of.to_owned()), vm.ask, String::new());
    }

    /// Why Windows Server would not take this password for its administrator.
    pub fn windows_problem(&self, cx: &App) -> Option<&'static str> {
        crate::windows::password_problem(&self.fields[1].read(cx).value())
    }

    /// The addresses in the fields.
    fn shown(&self, cx: &App) -> Address {
        let [ip, gateway, ip6, gateway6] = [3, 4, 5, 6].map(|n| self.fields[n].read(cx).value().trim().to_owned());
        Address { ip, gateway, ip6, gateway6 }
    }

    /// Puts the addresses of another adapter into the fields.
    pub fn show(&mut self, adapter: usize, window: &mut Window, cx: &mut App) {
        self.addresses[self.adapter] = self.shown(cx);
        self.adapter = adapter;
        self.refill(window, cx);
    }

    /// The adapter is gone, and the ones after it move up.
    pub fn removed(&mut self, adapter: usize, left: usize, window: &mut Window, cx: &mut App) {
        self.addresses[self.adapter] = self.shown(cx);
        self.addresses[adapter..].rotate_left(1);
        self.addresses[MAX_ADAPTERS - 1] = Address::default();
        self.adapter = self.adapter.min(left.saturating_sub(1));
        self.refill(window, cx);
    }

    fn refill(&self, window: &mut Window, cx: &mut App) {
        let a = &self.addresses[self.adapter];
        for (n, value) in [(3, &a.ip), (4, &a.gateway), (5, &a.ip6), (6, &a.gateway6)] {
            self.fields[n].update(cx, |f, cx| f.set_value(value.clone(), window, cx));
        }
    }

    /// `has`: the VM has a password that was set here.
    pub fn typed(&self, has: bool, vm: &Vm, cx: &App) -> Result<Typed, String> {
        let text = |n: usize| self.fields[n].read(cx).value().trim().to_owned();
        let plain = |e: anyhow::Error| {
            let e = format!("{e:#}");
            let mut c = e.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        };
        let mut user = text(0);
        if user == USER {
            user.clear();
        }
        check_user(&user).map_err(plain)?;
        let [password, again] = [1, 2].map(|n| Zeroizing::new(self.fields[n].read(cx).value().to_string()));
        if password != again {
            return Err("The two passwords are not the same".into());
        }
        if password.chars().any(char::is_control) {
            return Err("This password cannot be used".into());
        }
        let password = Some(password).filter(|p| !p.is_empty());
        if self.ask && password.is_none() && !has {
            return Err("Set a password to be asked for".into());
        }
        let dns = text(7);
        let dns: Vec<_> = dns.split([',', ' ']).filter(|d| !d.is_empty()).map(|d| d.parse().map_err(|_| format!("{d} is not an IP address"))).collect::<Result<_, _>>()?;
        let search = text(8);
        check_names(&dns, &search).map_err(plain)?;
        let mut addresses = self.addresses.to_vec();
        addresses[self.adapter] = self.shown(cx);
        addresses.truncate(vm.networks.len());
        let addresses = trimmed(addresses);
        Vm { networks: vm.networks.clone(), addresses: addresses.clone(), ..Vm::default() }.homes().map_err(plain)?;
        let cloud = self.cloud_init.read(cx).value().replace('\r', "");
        let cloud_init = if cloud.trim().is_empty() { String::new() } else { format!("{}\n", cloud.trim()) };
        check_cloud_init(&cloud_init).map_err(plain)?;
        Ok(Typed { user, ask: self.ask, password, addresses, dns, search, cloud_init })
    }
}

impl Microman {
    /// Puts the values of the VM that is shown now into the fields.
    pub fn fill_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            Page::New if self.new_login.of.is_none() => self.new_login.fill("", &self.draft, window, cx),
            Page::Vm(i) if self.vm_tab == 5 => {
                let vm = &self.machines[i].vm;
                if self.vm_login.of.as_ref() != Some(&vm.name) {
                    self.vm_login.fill(&vm.name, vm, window, cx);
                }
            }
            // Nothing half typed, above all no password, stays behind.
            Page::New => {}
            _ if self.vm_login.of.is_some() => {
                self.vm_login.fill("", &Vm::default(), window, cx);
                self.vm_login.of = None;
            }
            // The new VM was made, and its password is no longer needed.
            _ if self.new_login.of.is_none() && !self.new_login.fields[1].read(cx).value().is_empty() => {
                self.new_login.fill("", &Vm::default(), window, cx);
                self.new_login.of = None;
            }
            _ => {}
        }
    }

    pub fn has_password(m: &Machine) -> bool {
        m.saved.given.password || !m.saved.secret.is_empty()
    }

    fn save_login(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(m) = self.machine(name).filter(|_| !self.locked(name)) else { return };
        let before = (m.vm.addresses.clone(), m.vm.dns.clone(), m.vm.search.clone());
        let done = self.vm_login.typed(Self::has_password(m), &m.vm, cx).and_then(|t| Ok((t.secret().map_err(|e| format!("{e:#}"))?, t)));
        let (secret, typed) = match done {
            Ok(done) => done,
            Err(e) => {
                self.vm_login.error = e;
                return cx.notify();
            }
        };
        let restart = self.machine(name).is_some_and(|m| m.running) && before != (typed.addresses.clone(), typed.dns.clone(), typed.search.clone());
        self.vm_login.of = None; // read again, which empties the password
        let mut vm = None;
        self.adjust(name, cx, |s| {
            typed.put(&mut s.vm);
            if let Some(secret) = secret {
                s.secret = secret;
            }
            vm = Some(s.vm.clone());
        });
        if let (Some(vm), Some(m)) = (vm, self.machines.iter_mut().find(|m| m.vm.name == name)) {
            typed.put(&mut m.vm);
            debug_assert_eq!(m.vm, vm);
        }
        if restart {
            self.say(format!("{name} gets its new addresses after you shut it down and start it"), cx);
        }
        self.check(cx);
        cx.notify();
    }

    fn ask_save_login(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.machine(&name) else { return };
        let old = &m.saved.given.user;
        let renamed = self.vm_login.typed(Self::has_password(m), &m.vm, cx).is_ok_and(|t| t.user != *old);
        if !m.running || !renamed {
            return self.save_login(&name, cx);
        }
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, name) = (app.clone(), name.clone());
            alert
                .title(format!("Change the user name in {name}?"))
                .description("Its desktop is closed and starts again. Save your work in the VM first: what is not saved is lost. Files and settings stay.")
                .confirm()
                .ok_text("Change")
                .on_ok(move |_, _, cx| {
                    app.update(cx, |this, cx| this.save_login(&name, cx));
                    true
                })
        });
    }

    fn login_form(&mut self, new: bool) -> &mut Form {
        if new { &mut self.new_login } else { &mut self.vm_login }
    }

    /// Fills in a user name and password from the credential store.
    fn pick_login(&self, new: bool, cx: &mut Context<Self>) -> AnyElement {
        if !self.has_store() {
            return Button::new("login-store").label("Set up the credential store").small().on_click(cx.listener(|this, _, _, cx| this.go(Page::Credentials, cx))).into_any_element();
        }
        if self.locked(STORE) {
            return Button::new("login-unlock").label("Unlock the credential store").small().on_click(cx.listener(|this, _, window, cx| this.unlock(STORE, window, cx))).into_any_element();
        }
        let all: Vec<_> = self.credentials().iter().filter(|c| !c.password.is_empty()).map(|c| (c.id.clone(), c.name.clone())).collect();
        let app = cx.entity();
        Button::new("login-credential")
            .label("Choose")
            .icon(icon("chevron-down"))
            .small()
            .disabled(all.is_empty())
            .accessibility_label("Choose a credential for the login")
            .dropdown_menu(move |menu, _, _| {
                all.iter().fold(menu, |menu, (id, name)| {
                    let (app, id) = (app.clone(), id.clone());
                    menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, window, cx| {
                        app.update(cx, |this, cx| {
                            let Some(c) = this.credential(&id).cloned() else { return };
                            let fields = this.login_form(new).fields.clone();
                            for (n, value) in [(0, c.user.clone()), (1, c.password.to_string()), (2, c.password.to_string())] {
                                if !value.is_empty() {
                                    fields[n].update(cx, |f, cx| f.set_value(value, window, cx));
                                }
                            }
                            cx.notify();
                        })
                    }))
                })
            })
            .into_any_element()
    }

    /// The cards, for a VM or for the new one.
    pub fn login_cards(&self, i: Option<usize>, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let new = i.is_none();
        let form = if new { &self.new_login } else { &self.vm_login };
        let [user, password, again, ip, gateway, ip6, gateway6, dns, search] = &form.fields;
        let vm = i.map_or(&self.draft, |i| &self.machines[i].vm);
        let field = |f: &Entity<InputState>, label: &'static str| div().w(px(300.)).child(Input::new(f).aria_label(label));
        let hidden = |f: &Entity<InputState>, label: &'static str| div().w(px(300.)).child(Input::new(f).mask_toggle().aria_label(label));
        let m = i.map(|i| &self.machines[i]);
        let given = m.map(|m| &m.saved.given);
        let state = match m {
            Some(m) if !m.saved.secret.is_empty() => "A new password waits for the VM to start. Windows keeps it encrypted until then",
            Some(m) if m.saved.given.password => "Set. Type a new one to change it",
            _ => "None is set. The desktop opens by itself",
        };
        let again_shown = !password.read(cx).value().is_empty();
        let mut login = vec![
            row("vault", "From the credential store", "Fills in the user name and password", &t).child(self.pick_login(new, cx)),
            row("user-round", "User name in the VM", "What you log in with, not the VM's name || What you log in to the system in the VM with. Small letters, digits, - and _. Files and settings stay when you change it", &t).child(field(user, "User name in the VM")),
            row("key-round", "Password", state, &t).child(hidden(password, "Password in the VM")),
        ];
        if new && self.draft_auto {
            login.truncate(1);
            login.push(row("key-round", "Password of Administrator", "At least 8 characters || At least 8 characters, of three kinds: small letters, large letters, digits and others. It is kept encrypted, and only until Windows is installed.", &t).child(hidden(password, "Password in the VM")));
        }
        if again_shown {
            login.push(row("key-round", "Password again", "", &t).child(hidden(again, "Password in the VM again")));
        }
        if !(new && self.draft_auto) {
        login.push(row("lock", "Ask for the password", "When the VM starts, and for sudo", &t).child(Switch::new("ask-password").accessibility_label("Ask for the password").checked(form.ask).on_click(cx.listener(
            move |this, on: &bool, _, cx| {
                this.login_form(new).ask = *on;
                cx.notify();
            },
        ))));
        }
        let adapter = form.adapter;
        let chips = (0..vm.networks.len()).map(|n| {
            option(&format!("Adapter {}", n + 1), &t, n == adapter).on_click(cx.listener(move |this, _, window, cx| {
                this.login_form(new).show(n, window, cx);
                cx.notify();
            }))
        });
        let chips: Vec<_> = chips.collect();
        let mut address = vec![];
        if chips.len() > 1 {
            address.push(row("ethernet-port", "Network adapter", "Each has its own addresses || Each has its own addresses, in networks of their own", &t).child(h_flex().gap_1().flex_wrap().justify_end().children(chips)));
        }
        if vm.networks.is_empty() {
            address.push(row("network", "No network adapter", "Add one under Hardware to give it an address", &t));
        } else {
            address.extend([
                row("network", "IPv4 address", "Private, with the size of its network || A private address with the size of its network", &t).child(field(ip, "IPv4 address")),
                row("route", "IPv4 gateway", "", &t).child(field(gateway, "IPv4 gateway")),
                row("network", "IPv6 address", "A private address that starts with fd", &t).child(field(ip6, "IPv6 address")),
                row("route", "IPv6 gateway", "", &t).child(field(gateway6, "IPv6 gateway")),
            ]);
        }
        let names = vec![
            row("server", "DNS servers", "Servers on the internet || Asked for the VM, so that the log and allow-list work. They have to be on the internet", &t).child(field(dns, "DNS servers")),
            row("search", "Search domain", "Added to short names", &t).child(field(search, "Search domain")),
        ];
        let text = Textarea::new(&form.cloud_init).aria_label("cloud-init user-data").font_family(t.mono_font_family.clone()).text_size(px(13.));
        let ran = match (m, given) {
            (Some(m), Some(g)) if !m.vm.cloud_init.is_empty() && g.cloud_init == m.vm.cloud_init && !g.problems.is_empty() => Some(format!("Ran, with problems:\n{}", g.problems)),
            (Some(m), Some(g)) if !m.vm.cloud_init.is_empty() && g.cloud_init == m.vm.cloud_init => Some("Ran without problems.".into()),
            (Some(m), _) if !m.vm.cloud_init.is_empty() => Some("Has not run to its end yet.".into()),
            _ => None,
        };
        let again = m.filter(|m| !m.vm.cloud_init.is_empty()).map(|m| m.vm.name.clone());
        let cloud = tall("cloud", "User-data", "Runs once || Runs once after the apps are installed, and again when you change it", &t, v_flex()
            .gap_2()
            .child(text)
            .child(note("Kept unencrypted, so no passwords here || Packages, files, users and commands, as #cloud-config or a script that starts with #!. The address is set above and not here. The text is kept unencrypted on this PC, so put no passwords in it.".into(), &t))
            .child(h_flex().gap_3().children(ran.map(|r| div().flex_1().child(r))).children(again.map(|name| {
                Button::new("cloud-again").label("Run again").small().on_click(cx.listener(move |this, _, _, cx| this.adjust(&name, cx, |s| s.given.cloud_init.clear())))
            }))));
        let has = m.is_some_and(Self::has_password);
        let wrong = form.typed(has, vm, cx).err().or(Some(form.error.clone()).filter(|e| !e.is_empty()));
        v_flex()
            .gap_6()
            .when(!vm.is_iso() || new && self.draft_auto, |d| d.child(card("Login", &t, login)))
            .child(card("Addresses", &t, address))
            .when(vm.is_iso(), |d| d.child(note("The installer gets these over DHCP || The system you install gets these by itself, over DHCP. Leave its network settings on automatic. A login is chosen in its installer.".into(), &t)))
            .child(card("Names", &t, names))
            .when(!vm.is_iso(), |d| d.child(card("cloud-init", &t, vec![cloud])))
            .children(wrong.clone().map(|e| h_flex().gap_2().text_sm().text_color(t.danger).child(icon("circle-x").size_4()).child(e)))
            .when_some(m, |d, m| {
                let name = m.vm.name.clone();
                d.child(
                    h_flex()
                        .gap_3()
                        .child(Button::new("save-login").label("Save").primary().disabled(wrong.is_some() || !m.busy.is_empty()).on_click(cx.listener(move |this, _, window, cx| this.ask_save_login(name.clone(), window, cx))))
                        .child(note(if m.running { "Addresses count from the next start || The login and cloud-init are changed at once. New addresses, and asking for the password, count from the next start." } else { "The VM gets this the next time it starts." }.into(), &t)),
                )
            })
    }
}
