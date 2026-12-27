//! The SSH connections: their section on the left side, and a page for each.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;

use crate::sure::sure;
use crate::credentials::{Credential, STORE};
use crate::look::{card, row, value};
use crate::ssh::{self, Connection, Kind};
use crate::terminals::Source;
use crate::{Microman, Page, icon, note, page};

pub struct Form {
    /// As it was, or a new one without an id.
    connection: Connection,
    /// Name, host, port, user name.
    fields: [Entity<InputState>; 4],
    _changes: Vec<Subscription>,
}

fn usual_port(kind: Kind) -> u16 {
    if kind == Kind::Rdp { 3389 } else { 22 }
}

/// None: that is no port.
fn port(text: &str, usual: u16) -> Option<u16> {
    if text.trim().is_empty() { Some(usual) } else { text.trim().parse().ok().filter(|p| *p > 0) }
}

/// What was typed as the address, which may be a whole "user@host:port".
fn address(text: &str) -> Result<(Option<&str>, &str, Option<u16>), &'static str> {
    const WRONG: &str = "This is not an address. Type a name or an IP address.";
    let text = text.trim();
    let text = text.strip_prefix("ssh://").or(text.strip_prefix("rdp://")).unwrap_or(text);
    let (user, rest) = match text.rsplit_once('@') {
        Some((u, r)) if !u.is_empty() => (Some(u), r),
        Some(_) => return Err(WRONG),
        None => (None, text),
    };
    let (host, number) = match rest.strip_prefix('[') {
        Some(r) => {
            let (h, after) = r.split_once(']').ok_or(WRONG)?;
            (h, if after.is_empty() { None } else { Some(after.strip_prefix(':').ok_or(WRONG)?) })
        }
        // More than one colon is an IPv6 address.
        None if rest.matches(':').count() == 1 => rest.split_once(':').map(|(h, p)| (h, Some(p))).unwrap_or((rest, None)),
        None => (rest, None),
    };
    let number = number.map(|p| p.parse().ok().filter(|p| *p > 0).ok_or("The port is a number from 1 to 65535.")).transpose()?;
    let good = !host.is_empty() && !host.starts_with('-') && host.len() <= 253 && host.chars().all(|c| c.is_alphanumeric() || ".-_:%".contains(c));
    if good { Ok((user, host, number)) } else { Err(WRONG) }
}

impl Microman {
    pub fn connection(&self, id: &str) -> Option<&Connection> {
        self.settings.connections.iter().find(|c| c.id == id)
    }

    pub fn connection_name(&self, id: &str) -> String {
        self.connection(id).map_or("SSH".into(), |c| c.name.clone())
    }

    /// The program for a terminal, with what the credential store has for it.
    pub fn ssh_shell(&self, id: &str) -> Option<crate::term::Shell> {
        let c = self.connection(id)?.clone();
        let login = self.credential(&c.credential).map(Credential::login).unwrap_or_default();
        Some(ssh::shell(c, login))
    }

    /// Asks for the credential store first if the connection needs it.
    pub fn connect(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.connection(id) else { return };
        if !c.credential.is_empty() && self.has_store() && self.locked(STORE) {
            self.connect_next = Some(id.to_owned());
            return self.unlock(STORE, window, cx);
        }
        match c.kind {
            Kind::Ssh => self.open_terminal(Source::Ssh(id.to_owned()), true, cx),
            Kind::Rdp => self.connect_remote(&id.to_owned(), window, cx),
        }
    }

    /// The user accepted the server's key in a terminal.
    pub fn trust(&mut self, id: &str, host: (String, u16), key: String, cx: &mut Context<Self>) {
        // It may have been pointed to another server in the meantime.
        if let Some(c) = self.settings.connections.iter_mut().find(|c| c.id == id && (&c.host, c.port) == (&host.0, host.1)) {
            c.host_key = key;
            self.save_settings(cx);
            cx.notify();
        }
    }

    pub fn host_of(&self, id: &str) -> Option<(String, u16)> {
        self.connection(id).map(|c| (c.host.clone(), c.port))
    }

    pub fn assign_credential(&mut self, connection: &str, credential: &str, cx: &mut Context<Self>) {
        let Some(n) = self.settings.connections.iter().position(|c| c.id == connection) else { return };
        self.settings.connections[n].credential = credential.to_owned();
        self.save_settings(cx);
        self.go(Page::Ssh(n), cx);
    }

    pub fn edit_connection(&mut self, connection: Connection, window: &mut Window, cx: &mut Context<Self>) {
        let port = if connection.id.is_empty() { String::new() } else { connection.port.to_string() };
        let texts = [(connection.name.clone(), "The address if empty"), (connection.host.clone(), "server.example.com"), (port, if connection.kind == Kind::Rdp { "3389" } else { "22" }), (connection.user.clone(), "From the credential, or asked for")];
        let fields = texts.map(|(text, hint)| cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(text)));
        let _changes = fields.iter().map(|f| cx.subscribe(f, |_, _, _: &InputEvent, cx| cx.notify())).collect();
        let n = self.settings.connections.iter().position(|c| c.id == connection.id).unwrap_or(usize::MAX);
        fields[1].update(cx, |f, cx| f.focus(window, cx));
        self.go(Page::Ssh(n), cx);
        self.ssh_form = Some(Form { connection, fields, _changes });
    }

    fn typed_connection(&self, form: &Form, cx: &App) -> Result<Connection, &'static str> {
        let [name, host, number, user] = form.fields.each_ref().map(|f| f.read(cx).value().trim().to_owned());
        let (in_user, host, in_port) = address(&host)?;
        let number = in_port.or(port(&number, usual_port(form.connection.kind))).ok_or("The port is a number from 1 to 65535.")?;
        let mut c = form.connection.clone();
        if (c.host.as_str(), c.port) != (host, number) {
            c.host_key.clear();
        }
        if c.host != host {
            c.files_key.clear();
        }
        (c.host, c.port) = (host.to_owned(), number);
        c.user = in_user.map(str::to_owned).unwrap_or(user);
        c.name = if name.is_empty() { c.host.clone() } else { name.chars().filter(|c| !c.is_control()).take(60).collect() };
        Ok(c)
    }

    fn save_connection(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(mut c)) = self.ssh_form.as_ref().map(|f| self.typed_connection(f, cx)) else { return };
        let all = &mut self.settings.connections;
        let n = match all.iter().position(|o| o.id == c.id) {
            Some(n) => {
                all[n] = c;
                n
            }
            None => {
                c.id = u64::from_le_bytes(crate::passkey::random()).to_string();
                all.push(c);
                all.len() - 1
            }
        };
        let id = self.settings.connections[n].id.clone();
        self.unlink(&id);
        self.save_settings(cx);
        self.go(Page::Ssh(n), cx);
    }

    fn ask_delete_connection(id: String, name: String, app: Entity<Self>, window: &mut Window, cx: &mut App) {
        sure(app, format!("Delete {name}?"), "The credential it uses stays in the store.", "Delete connection", window, cx, move |this, _, cx| {
            this.disconnect_remote(&id, cx);
            this.settings.connections.retain(|c| c.id != id);
            this.settings.placed.remove(&crate::places::remote_key(&id));
            this.save_settings(cx);
            if matches!(this.page, Page::Ssh(_)) {
                this.go(Page::Overview, cx);
            }
            cx.notify();
        });
    }

    pub fn connection_menu(&self, n: usize, cx: &Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let (app, c) = (cx.entity(), self.settings.connections[n].clone());
        let mover = self.move_menu(crate::places::remote_key(&c.id), cx);
        move |menu, window, cx| {
            let (one, two, three) = (app.clone(), app.clone(), app.clone());
            let (id, edit, delete) = (c.id.clone(), c.clone(), c.clone());
            let menu = menu
                .item(PopupMenuItem::new("Connect").icon(icon("plug")).on_click(move |_, window, cx| one.update(cx, |this, cx| this.connect(&id, window, cx))))
                .item(PopupMenuItem::new("Edit").icon(icon("pencil")).on_click(move |_, window, cx| two.update(cx, |this, cx| this.edit_connection(edit.clone(), window, cx))));
            let menu = match c.kind {
                crate::ssh::Kind::Rdp => {
                    let (app, tile) = (app.clone(), crate::rdpview::tile_of(&c.id));
                    menu.item(PopupMenuItem::new("Show in the workspace").icon(icon("layout-dashboard")).on_click(move |_, window, cx| app.update(cx, |this, cx| this.add_tile(&tile, window, cx))))
                }
                _ => menu,
            };
            mover(menu, window, cx)
                .item(PopupMenuItem::separator())
                .item(PopupMenuItem::new("Delete").icon(icon("trash")).danger().on_click(move |_, window, cx| Self::ask_delete_connection(delete.id.clone(), delete.name.clone(), three.clone(), window, cx)))
        }
    }

    /// Chooses among the stored credentials, or makes one.
    pub fn credential_choice(&self, c: &Connection, cx: &mut Context<Self>) -> AnyElement {
        let id = c.id.clone();
        if !self.has_store() {
            return Button::new("make-store").label("Set up the credential store").small().on_click(cx.listener(|this, _, _, cx| this.go(Page::Credentials, cx))).into_any_element();
        }
        if self.locked(STORE) {
            return Button::new("unlock-store").label("Unlock the credential store").small().on_click(cx.listener(|this, _, window, cx| this.unlock(STORE, window, cx))).into_any_element();
        }
        let now = self.credential(&c.credential).map_or("Ask every time".to_owned(), |c| c.name.clone());
        let all: Vec<_> = self.credentials().iter().map(|c| (c.id.clone(), c.name.clone())).collect();
        let (app, name, user) = (cx.entity(), c.name.clone(), c.user.clone());
        Button::new("choose-credential")
            .label(now)
            .icon(icon("chevron-down"))
            .small()
            .accessibility_label("Choose a credential")
            .dropdown_menu(move |menu, _, _| {
                let item = |label: String, credential: String| {
                    let (app, id) = (app.clone(), id.clone());
                    PopupMenuItem::new(label).on_click(move |_, _, cx| app.update(cx, |this, cx| this.assign_credential(&id, &credential, cx)))
                };
                let menu = all.iter().fold(menu.item(item("Ask every time".into(), String::new())), |m, (id, name)| m.item(item(name.clone(), id.clone())));
                let (app, id) = (app.clone(), id.clone());
                let new = Credential { name: name.clone(), user: user.clone(), ..Credential::default() };
                menu.separator().item(PopupMenuItem::new("New credential").icon(icon("plus")).on_click(move |_, window, cx| app.update(cx, |this, cx| this.open_credential(new.clone(), Some(id.clone()), window, cx))))
            })
            .into_any_element()
    }

    pub fn ssh_page(&self, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        if let Some(form) = &self.ssh_form {
            return self.connection_form(form, cx);
        }
        let Some(c) = self.settings.connections.get(n) else { return page("SSH", div(), note("This connection is gone.".into(), &t), &t) };
        if c.kind == Kind::Rdp {
            return self.rdp_page(n, cx);
        }
        let (id, edit) = (c.id.clone(), c.clone());
        let credential = self.credential(&c.credential);
        let about = match credential {
            Some(k) if !k.private_key.is_empty() => "Its private key is used, and its password if the server asks for one",
            Some(_) => "Its user name and password are used",
            None if !c.credential.is_empty() && self.locked(STORE) => "Has a credential in the locked store",
            None => "Password, or a private and public key of its own, from the credential store",
        };
        let user = match (&c.user[..], credential.map(|k| &k.user[..])) {
            ("", Some(u)) if !u.is_empty() => format!("{u} (from the credential)"),
            ("", _) => "Asked for".into(),
            (u, _) => u.to_owned(),
        };
        let mut login = vec![row("user-round", "User name", "", &t).child(value(user, &t)), row("vault", "Credential", about, &t).child(self.credential_choice(c, cx))];
        if let Some(public) = credential.map(|k| k.public_key.clone()).filter(|p| !p.is_empty()) {
            let copy = public.clone();
            login.push(row("file-key", "Public key", format!("{}\nAdd it to ~/.ssh/authorized_keys on the server", ssh::fingerprint(&public)), &t).child(Button::new("copy-public").label("Copy public key").small().on_click(move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                window.push_notification("The public key is on the clipboard", cx);
            })));
        }
        let known = match c.host_key.is_empty() {
            true => row("shield", "Server key", "Asked for the first time || You are asked to accept it the first time you connect", &t),
            false => row("shield-check", "Server key", format!("{}\nIf the server ever shows another key, the connection is refused.", ssh::fingerprint(&c.host_key)), &t).child(Button::new("forget-key").label("Forget its key").small().on_click(cx.listener(move |_, _, window, cx| {
                sure(cx.entity(), "Forget the server's key?".into(), "The next connection asks you to accept a new one. Compare that one with what the server's owner gives you.", "Forget its key", window, cx, move |this, _, cx| this.change_connection(n, cx, |c| c.host_key.clear()));
            }))),
        };
        let body = v_flex()
            .gap_6()
            .pt_1()
            .child(card("Server", &t, vec![row("server", "Address", "", &t).child(value(c.host.clone(), &t)), row("plug", "Port", "", &t).child(value(c.port.to_string(), &t)), known]))
            .child(card("Login", &t, login))
            .child(note("Reaches your local network || SSH runs on this PC, not in a VM, so it can reach your local network.".into(), &t));
        let actions = h_flex()
            .gap_2()
            .child(self.files_button(crate::browser::Place::Far(c.id.clone()), cx))
            .child(Button::new("edit-connection").icon(icon("pencil")).label("Edit").accessibility_label("Edit connection").on_click(cx.listener(move |this, _, window, cx| this.edit_connection(edit.clone(), window, cx))))
            .child(Button::new("connect").icon(icon("plug")).label("Connect").primary().on_click(cx.listener(move |this, _, window, cx| this.connect(&id, window, cx))));
        page(c.name.clone(), actions, body, &t)
    }

    fn connection_form(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let [name, host, number, user] = &form.fields;
        let field = |f: &Entity<InputState>, label: &'static str, width: f32| div().w(px(width)).child(Input::new(f).aria_label(label));
        let typed = self.typed_connection(form, cx);
        let empty = host.read(cx).value().trim().is_empty();
        let rows = vec![
            row("server", "Address", "A name or an IP address, or user@name:port", &t).child(field(host, "Address", 320.)),
            row("plug", "Port", "", &t).child(field(number, "Port", 120.)),
            row("user-round", "User name", "", &t).child(field(user, "User name", 320.)),
            row("text-cursor-input", "Name", "", &t).child(field(name, "Name", 320.)),
        ];
        let body = v_flex()
            .gap_4()
            .pt_1()
            .child(card("", &t, rows))
            .children(typed.as_ref().err().filter(|_| !empty).map(|e| div().text_sm().text_color(t.danger).child(*e)))
            .child(note(if form.connection.kind == Kind::Rdp { "Asked for when it is saved || You choose a credential for it when it is saved." } else { "Asked for when it is saved || You choose a password or a key for it when it is saved." }.into(), &t));
        let (new, rdp) = (form.connection.id.is_empty(), form.connection.kind == Kind::Rdp);
        let actions = h_flex()
            .gap_2()
            .child(Button::new("cancel-connection").label("Cancel").ghost().accessibility_label("Cancel connection").on_click(cx.listener(move |this, _, _, cx| {
                let page = if new { Page::Overview } else { this.page };
                this.go(page, cx);
            })))
            .child(Button::new("save-connection").label("Save").primary().disabled(typed.is_err()).accessibility_label("Save connection").on_click(cx.listener(|this, _, _, cx| this.save_connection(cx))));
        page(if new && rdp { "New remote desktop".to_owned() } else if new { "New SSH connection".to_owned() } else { form.connection.name.clone() }, actions, body, &t)
    }
}

#[cfg(test)]
mod tests {
    use super::{address, port};

    #[test]
    fn addresses_are_read_as_people_type_them() {
        assert_eq!(address(" server.example.com "), Ok((None, "server.example.com", None)));
        assert_eq!(address("ssh://me@10.0.0.5:2222"), Ok((Some("me"), "10.0.0.5", Some(2222))));
        assert_eq!(address("me@[fe80::1%4]:22"), Ok((Some("me"), "fe80::1%4", Some(22))));
        assert_eq!(address("fd00::5"), Ok((None, "fd00::5", None)));
        for wrong in ["", "@host", "a b", "host:0", "host:99999", "host/x", "[::1", "-o\n"] {
            assert!(address(wrong).is_err(), "{wrong}");
        }
        assert_eq!((port("", 22), port(" 2022 ", 22), port("0", 22), port("x", 22)), (Some(22), Some(2022), None, None));
    }
}
