//! Remote desktops: a page for each connection. The desktops themselves are tiles on the Workspace page.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use microman_rdp::{Certificate, Options, Session, webauthn};
use zeroize::Zeroizing;

use crate::sure::sure;
use crate::ask::{self, Answer, Question};
use crate::credentials::STORE;
use crate::live::{self, Live};
use crate::look::{card, row, value};
use crate::rdp::{self, Said};
use crate::ssh::Connection;
use crate::{Microman, icon, note, page};

/// In front of the id, in the name of a tile. No VM can have a colon in its name.
pub const TILE: &str = "rdp:";

pub fn tile_of(id: &str) -> String {
    format!("{TILE}{id}")
}

/// A connection that is open or being made.
pub struct Remote {
    pub id: String,
    session: Arc<Session>,
    /// Also for its files.
    login: (String, Zeroizing<String>),
    connected: bool,
    /// The open question about a passkey, and whether it is over.
    question: Option<(u64, Rc<Cell<bool>>)>,
    /// No more questions about passkeys until it is connected again.
    never: bool,
    _listen: Task<()>,
}

pub struct Login {
    id: String,
    user: Entity<InputState>,
    password: Entity<InputState>,
}

impl Remote {
    pub fn login(&self) -> (String, Zeroizing<String>) {
        self.login.clone()
    }
}

/// In groups of four, to compare it with the server's.
fn groups(fingerprint: &str) -> String {
    fingerprint.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).to_uppercase()).collect::<Vec<_>>().join(" ")
}

impl Microman {
    pub fn remote(&self, id: &str) -> Option<&Remote> {
        self.remotes.iter().find(|r| r.id == id)
    }

    /// The connection behind a tile.
    pub fn remote_of(&self, tile: &str) -> Option<&Connection> {
        self.connection(tile.strip_prefix(TILE)?)
    }

    /// Shows it if it is open, asks for what is missing, or connects.
    pub fn connect_remote(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote(id).is_some() {
            return self.open_tiles(vec![tile_of(id)], cx);
        }
        let Some(c) = self.connection(id).cloned() else { return };
        let mut login = self.credential(&c.credential).map(|k| k.login()).unwrap_or_default();
        if !c.user.is_empty() {
            login.user = c.user.clone();
        }
        if !login.user.is_empty() && !login.password.is_empty() {
            return self.begin_remote(c, login.user, login.password, window, cx);
        }
        let page = self.settings.connections.iter().position(|o| o.id == id).map(crate::Page::Ssh);
        page.into_iter().for_each(|p| self.go(p, cx));
        let user = cx.new(|cx| InputState::new(window, cx).placeholder("name, DOMAIN\\name or name@domain").default_value(login.user.clone()));
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let first = if login.user.is_empty() { &user } else { &password };
        first.update(cx, |f, cx| f.focus(window, cx));
        for field in [&user, &password] {
            cx.subscribe_in(field, window, |this, _, e: &gpui_kit::component::input::InputEvent, window, cx| {
                if matches!(e, gpui_kit::component::input::InputEvent::PressEnter { .. }) {
                    this.log_in_remote(window, cx);
                }
            })
            .detach();
        }
        self.rdp_login = Some(Login { id: id.to_owned(), user, password });
        cx.notify();
    }

    fn log_in_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(l) = &self.rdp_login else { return };
        let (user, password) = (l.user.read(cx).value().trim().to_owned(), Zeroizing::new(l.password.read(cx).value().to_string()));
        if user.is_empty() || password.is_empty() {
            return;
        }
        let Some(c) = self.connection(&l.id).cloned() else { return };
        self.begin_remote(c, user, password, window, cx);
    }

    fn begin_remote(&mut self, c: Connection, user: String, password: Zeroizing<String>, window: &mut Window, cx: &mut Context<Self>) {
        let login = (user.clone(), password.clone());
        let options = Options {
            host: c.host.clone(),
            port: c.port,
            user,
            password,
            keyboard_layout: if self.settings.keyboard == "us" { 0x0409 } else { 0x041d },
            scale: ((window.scale_factor() * 100.) as u32).clamp(100, 500),
            allow_without_nla: c.without_nla,
            graphics_pipeline: c.new_graphics,
            passkeys: live::handle(window).filter(|_| c.passkeys).and_then(webauthn::system),
            ..Options::default()
        };
        let (say, mut said) = futures::channel::mpsc::unbounded();
        // At most one message waits, so a fast server never builds a queue.
        let (tell, changed) = futures::channel::mpsc::channel::<()>(0);
        let tell = Mutex::new(tell);
        let link = rdp::start(options, c.host_key.clone(), c.clipboard, say, move || drop(tell.lock().unwrap().try_send(())));
        let (id, tile) = (c.id.clone(), tile_of(&c.id));
        let _listen = cx.spawn_in(window, async move |this, cx| {
            while let Some(what) = futures::StreamExt::next(&mut said).await {
                if this.update_in(cx, |this, window, cx| this.remote_said(&id, what, window, cx)).is_err() {
                    return;
                }
            }
        });
        self.rdp_said.remove(&c.id);
        self.live.retain(|(n, _)| *n != tile);
        self.live.push((tile.clone(), cx.new(|cx| Live::remote(link.screen, changed, cx))));
        self.remotes.push(Remote { id: c.id, session: link.session, login, connected: false, question: None, never: false, _listen });
        // Dropped into the workspace, it already has its place there.
        if self.tiles.own.as_ref().is_some_and(|t| t.names().contains(&tile)) {
            return self.add_tile(&tile, window, cx);
        }
        self.open_tiles(vec![tile], cx);
    }

    fn remote_said(&mut self, id: &str, what: Said, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(c), Some(at)) = (self.connection(id).cloned(), self.remotes.iter().position(|r| r.id == id)) else { return };
        match what {
            Said::Connected => self.remotes[at].connected = true,
            Said::Trust(certificate, reply) => self.ask_trust(c, certificate, reply, window, cx),
            Said::PasskeyOver(over) => {
                if let Some((_, gone)) = self.remotes[at].question.take_if(|q| q.0 == over) {
                    gone.set(true);
                }
            }
            Said::Passkey { id: number, site, create } => {
                // Only for someone who is looking at it.
                if self.remotes[at].never || self.in_tray || self.locked(&tile_of(id)) {
                    return self.remotes[at].session.answer_passkey(number, false);
                }
                let over = Rc::new(Cell::new(false));
                self.remotes[at].question = Some((number, over.clone()));
                let question = Question {
                    title: format!("{} asks for a passkey", c.name),
                    text: format!(
                        "A program on {} wants to {} for:\n\n{site}\n\nSay yes only if you started this yourself, just now. The server chose the name above. After a yes, Windows asks you for the passkey.",
                        c.host,
                        if create { "create a passkey" } else { "sign in with a passkey" }
                    ),
                    yes: "Continue",
                    no: "Refuse",
                    never: Some("Refuse all from this connection"),
                };
                let (app, id) = (cx.entity(), id.to_owned());
                ask::ask(question, over, window, cx, move |answer, _, cx| {
                    app.update(cx, |this, _| {
                        if let Some(r) = this.remotes.iter_mut().find(|r| r.id == id) {
                            r.never |= answer == Answer::Never;
                            r.session.answer_passkey(number, answer == Answer::Yes);
                        }
                    })
                });
                if self.tiles.popped.iter().any(|(n, _)| *n == tile_of(&c.id)) {
                    // The question is in the main window.
                    window.activate_window();
                }
            }
            Said::Closed(result) => {
                self.disconnect_remote(id, cx);
                let text = result.err().unwrap_or("The session has ended.".into());
                self.say(format!("{}: {text}", c.name), cx);
                self.rdp_said.insert(id.to_owned(), text);
            }
        }
        cx.notify();
    }

    fn ask_trust(&mut self, c: Connection, certificate: Certificate, reply: std::sync::mpsc::Sender<bool>, window: &mut Window, cx: &mut Context<Self>) {
        let question = Question {
            title: format!("Is this {}?", c.host),
            text: format!(
                "{} connects to it for the first time. Its certificate has this SHA-256 fingerprint:\n\n{}\n\nIt says that its name is {}. Compare the fingerprint with what the server's owner gave you. Your user name and password are sent only after a yes.",
                crate::brand::NAME,
                groups(&certificate.fingerprint),
                crate::files::shown(&certificate.subject)
            ),
            yes: "Trust and connect",
            no: "Cancel",
            never: None,
        };
        let app = cx.entity();
        ask::ask(question, Default::default(), window, cx, move |answer, _, cx| {
            app.update(cx, |this, cx| {
                // It may have been pointed to another server in the meantime.
                let same = this.settings.connections.iter_mut().find(|o| o.id == c.id && (&o.host, o.port) == (&c.host, c.port));
                let yes = answer == Answer::Yes && same.is_some();
                if let (true, Some(o)) = (yes, same) {
                    o.host_key = certificate.fingerprint.clone();
                    this.save_settings(cx);
                }
                let _ = reply.send(yes);
            })
        });
    }

    /// Ends it. What runs there goes on, as the server decides.
    pub fn disconnect_remote(&mut self, id: &str, cx: &mut Context<Self>) {
        let tile = tile_of(id);
        if let Some((_, live)) = self.live.iter().find(|(n, _)| *n == tile) {
            live.update(cx, |live, _| live.let_go());
        }
        self.unlink(id);
        for r in self.remotes.extract_if(.., |r| r.id == id) {
            r.question.into_iter().for_each(|q| q.1.set(true));
            r.session.close();
        }
        self.live.retain(|(n, _)| *n != tile);
        for (_, window) in self.tiles.popped.extract_if(.., |(n, _)| *n == tile) {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        cx.notify();
    }

    pub fn change_connection(&mut self, n: usize, cx: &mut Context<Self>, f: impl FnOnce(&mut Connection)) {
        if let Some(c) = self.settings.connections.get_mut(n) {
            f(c);
        }
        self.save_settings(cx);
        cx.notify();
    }

    pub fn rdp_page(&self, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let c = &self.settings.connections[n];
        let (id, end, edit) = (c.id.clone(), c.id.clone(), c.clone());
        let remote = self.remote(&c.id);
        let known = match c.host_key.is_empty() {
            true => row("shield", "Certificate", "Asked for the first time || You are asked to accept it the first time you connect", &t),
            false => row("shield-check", "Certificate", format!("{}\nIf the server ever shows another one, the connection is refused.", groups(&c.host_key)), &t)
                .child(Button::new("forget-key").label("Forget its certificate").small().on_click(cx.listener(move |_, _, window, cx| {
                    sure(cx.entity(), "Forget the server's certificate?".into(), "The next connection asks you to accept a new one. Compare that one with what the server's owner gives you.", "Forget its certificate", window, cx, move |this, _, cx| this.change_connection(n, cx, |c| c.host_key.clear()));
                }))),
        };
        let files = (!c.files_key.is_empty()).then(|| {
            row("folder-tree", "SSH key for its files", crate::ssh::fingerprint(&c.files_key), &t).child(Button::new("forget-files-key").label("Forget its SSH key").small().on_click(cx.listener(move |_, _, window, cx| {
                sure(cx.entity(), "Forget the server's SSH key?".into(), "The next connection asks you to accept a new one. Compare that one with what the server's owner gives you.", "Forget its SSH key", window, cx, move |this, _, cx| this.change_connection(n, cx, |c| c.files_key.clear()));
            })))
        });
        let user = match (&c.user[..], self.credential(&c.credential).map(|k| &k.user[..])) {
            ("", Some(u)) if !u.is_empty() => format!("{u} (from the credential)"),
            ("", _) => "Asked for".into(),
            (u, _) => u.to_owned(),
        };
        let about = if !c.credential.is_empty() && self.locked(STORE) { "Has a credential in the locked store" } else { "Its password is used, not its SSH key" };
        let switch = |image: &str, name: &'static str, about: &'static str, on: bool, set: fn(&mut Connection, bool)| {
            row(image, name, about, &t).child(Switch::new(name).accessibility_label(name).checked(on).on_click(cx.listener(move |this, on: &bool, _, cx| this.change_connection(n, cx, |c| set(c, *on)))))
        };
        let options = vec![
            switch("clipboard", "Copy and paste text", "Text, both ways || Both ways, while you use the remote desktop. Passwords copied from the credential store are left out", c.clipboard, |c, on| c.clipboard = on),
            switch("key-round", "Use this PC's passkeys there", "You are asked each time || Web sites and programs in the session can ask for a passkey or security key of this PC. You are asked each time. Works with servers that send the full request", c.passkeys, |c, on| c.passkeys = on),
            switch("monitor", "Newer graphics", "GNOME needs it. Windows does not", c.new_graphics, |c, on| c.new_graphics = on),
            switch("shield-off", "Allow servers without NLA", "The server gets the password itself || Such a server gets the password itself, so only use it when you are sure of its certificate", c.without_nla, |c, on| c.without_nla = on),
        ];
        let login = self.rdp_login.as_ref().filter(|l| l.id == c.id).map(|l| {
            let field = |f: &Entity<InputState>, label: &'static str| div().w(px(320.)).child(Input::new(f).aria_label(label));
            v_flex()
                .gap_2()
                .child(card("Log in", &t, vec![
                    row("user-round", "User name", "", &t).child(field(&l.user, "User name")),
                    row("key-round", "Password", "Not saved || Not saved. A credential keeps it for the next time", &t).child(field(&l.password, "Password")),
                ]))
                .child(h_flex().justify_end().child(Button::new("log-in").label("Log in").primary().on_click(cx.listener(|this, _, window, cx| this.log_in_remote(window, cx)))))
        });
        let state = match remote {
            Some(r) if r.connected => Some("Connected".to_owned()),
            Some(_) => Some("Connecting".to_owned()),
            None => self.rdp_said.get(&c.id).cloned(),
        };
        let body = v_flex()
            .gap_6()
            .pt_1()
            .children(state.map(|s| card("State", &t, vec![row("activity", s, "", &t)])))
            .children(login)
            .child(card("Server", &t, vec![row("server", "Address", "", &t).child(value(c.host.clone(), &t)), row("plug", "Port", "", &t).child(value(c.port.to_string(), &t)), known].into_iter().chain(files).collect()))
            .child(card("Login", &t, vec![row("user-round", "User name", "", &t).child(value(user, &t)), row("vault", "Credential", about, &t).child(self.credential_choice(c, cx))]))
            .child(card("Options", &t, options))
            .child(note("Reaches your local network || They count from the next connection. RDP runs on this PC, not in a VM, so it can reach your local network. Sound and printers are not passed on. The folder button shows its files.".into(), &t));
        let on = remote.is_some();
        let actions = h_flex()
            .gap_2()
            .child(self.files_button(crate::browser::Place::Far(c.id.clone()), cx))
            .child(Button::new("edit-connection").icon(icon("pencil")).label("Edit").accessibility_label("Edit connection").disabled(on).on_click(cx.listener(move |this, _, window, cx| this.edit_connection(edit.clone(), window, cx))))
            .children(on.then(|| Button::new("disconnect").label("Disconnect").on_click(cx.listener(move |this, _, _, cx| this.disconnect_remote(&end, cx)))))
            .child(Button::new("connect").icon(icon("plug")).label(if on { "Show" } else { "Connect" }).primary().on_click(cx.listener(move |this, _, window, cx| this.connect(&id, window, cx))));
        page(c.name.clone(), actions, body, &t)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_fingerprint_is_easy_to_compare() {
        assert_eq!(super::groups("00ff12abcd"), "00FF 12AB CD");
    }
}
