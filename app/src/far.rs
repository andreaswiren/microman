//! The files of a computer that a connection leads to. For SSH they use the
//! terminal's connection if there is one. RDP itself cannot list files, so for a
//! remote desktop they come over SSH from the same computer, or from Windows
//! file sharing.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;
use zeroize::Zeroizing;

use crate::ask::{self, Answer, Question};
use crate::browser::Place;
use crate::credentials::STORE;
use crate::files::{self, Rules};
use crate::sftp::Remote;
use crate::share::{self, Shares};
use crate::ssh::{self, Connection, Kind, Login, Quiet};
use crate::{Microman, note};

#[derive(Clone)]
pub enum Access {
    Ssh(Remote),
    Shares(Arc<Shares>),
}

impl Access {
    /// Waits for the answer.
    pub fn ask(&self, q: Value) -> Result<Value> {
        match self {
            Access::Ssh(r) => r.ask(q),
            Access::Shares(s) => {
                // Only the shares it is about: each one is looked up on the server.
                let paths: Vec<&str> = ["path", "to"].iter().filter_map(|n| q[*n].as_str()).chain(q["paths"].as_array().into_iter().flatten().filter_map(Value::as_str)).collect();
                let used = |root: &str| paths.iter().any(|p| p.strip_prefix(root).is_some_and(|r| r.is_empty() || r.starts_with('\\')));
                let roots = s.all.iter().filter(|(_, root)| used(root)).map(|(_, root)| root.into()).collect();
                files::answer(&q, &Rules { roots, ..Rules::default() })
            }
        }
    }

    pub fn roots(&self) -> Vec<(String, String)> {
        match self {
            Access::Ssh(_) => vec![("Home".into(), ".".into()), ("Whole system".into(), "/".into())],
            Access::Shares(s) => s.all.clone(),
        }
    }

    fn over(&self) -> bool {
        matches!(self, Access::Ssh(r) if r.over())
    }
}

enum Link {
    /// The number tells an old attempt from a new one.
    Connecting(u64),
    Ready(Access),
    Failed(String),
}

struct Form {
    id: String,
    user: Entity<InputState>,
    password: Entity<InputState>,
    /// For a remote desktop, whose SSH may have a port of its own.
    port: Option<Entity<InputState>>,
    wrong: bool,
}

#[derive(Default)]
pub struct Links {
    all: HashMap<String, Link>,
    form: Option<Form>,
    last: u64,
}

/// The same computer over SSH.
fn over_ssh(c: &Connection) -> Connection {
    match c.kind {
        Kind::Ssh => c.clone(),
        Kind::Rdp => Connection { kind: Kind::Ssh, port: c.files_port, host_key: c.files_key.clone(), ..c.clone() },
    }
}

impl Microman {
    /// The files of this connection, if they can be used now.
    pub fn far(&self, id: &str) -> Option<&Access> {
        match self.links.all.get(id) {
            Some(Link::Ready(a)) if !a.over() && !self.far_locked() => Some(a),
            _ => None,
        }
    }

    pub fn far_locked(&self) -> bool {
        self.has_store() && self.locked(STORE)
    }

    pub fn why_not_far(&self, id: &str) -> Option<String> {
        if self.far(id).is_some() {
            return None;
        }
        Some(match self.links.all.get(id) {
            _ if self.far_locked() => "Unlock the credential store to see these files.".into(),
            Some(Link::Connecting(_)) => "Connecting.".into(),
            Some(Link::Failed(why)) => format!("No files: {why}."),
            Some(Link::Ready(_)) => "The connection has ended.".into(),
            None => "Connect to see its files.".into(),
        })
    }

    /// A terminal has logged in.
    pub fn linked(&mut self, id: &str, files: Remote, cx: &mut Context<Self>) {
        self.links.form.take_if(|f| f.id == id);
        self.links.all.insert(id.to_owned(), Link::Ready(Access::Ssh(files)));
        self.keep_files(cx);
        cx.notify();
    }

    /// Ends what was only for the files. A terminal goes on.
    pub fn unlink(&mut self, id: &str) {
        self.links.all.remove(id);
        self.links.form.take_if(|f| f.id == id);
    }

    fn link(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.connection(id).cloned() else { return };
        if !c.credential.is_empty() && self.far_locked() {
            return self.unlock(STORE, window, cx);
        }
        let mut login = self.credential(&c.credential).map(|k| k.login()).unwrap_or_default();
        if let Some((user, password)) = self.remote(id).map(|r| r.login()) {
            // As the desktop is logged in.
            if login.user.is_empty() || login.password.is_empty() {
                (login.user, login.password) = (user, password);
            }
        }
        if !c.user.is_empty() {
            login.user = c.user.clone();
        }
        self.link_with(c, login, window, cx);
    }

    fn link_with(&mut self, c: Connection, login: Login, window: &mut Window, cx: &mut Context<Self>) {
        self.links.last += 1;
        let (id, number) = (c.id.clone(), self.links.last);
        if login.user.is_empty() {
            return self.ask_login(&c, &login.user, false, window, cx);
        }
        self.links.form.take_if(|f| f.id == id);
        self.links.all.insert(id.clone(), Link::Connecting(number));
        let shares = c.kind == Kind::Rdp && c.shares;
        let (server, mine) = (over_ssh(&c), login.clone());
        enum Got {
            Shares(Shares),
            Ssh(Quiet),
        }
        let work = cx.background_executor().spawn(async move {
            Ok::<_, anyhow::Error>(if shares { Got::Shares(share::connect(&server.host, &mine.user, &mine.password)?) } else { Got::Ssh(ssh::quietly(&server, &mine)?) })
        });
        cx.spawn_in(window, async move |this, cx| {
            let got = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Given up, or a terminal was faster.
                if !matches!(this.links.all.get(&id), Some(Link::Connecting(n)) if *n == number) {
                    return;
                }
                this.links.all.remove(&id);
                let ready = |a| Link::Ready(a);
                match got {
                    Err(e) => drop(this.links.all.insert(id, Link::Failed(format!("{e:#}")))),
                    Ok(Got::Shares(s)) => drop(this.links.all.insert(id, ready(Access::Shares(Arc::new(s))))),
                    Ok(Got::Ssh(Quiet::In(r))) => drop(this.links.all.insert(id, ready(Access::Ssh(r)))),
                    Ok(Got::Ssh(Quiet::Login(tried))) => this.ask_login(&c, &login.user, tried, window, cx),
                    Ok(Got::Ssh(Quiet::New(key))) => this.ask_key(c, login, key, window, cx),
                }
                this.keep_files(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn ask_key(&mut self, c: Connection, login: Login, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let question = Question {
            title: format!("Is this {}?", c.host),
            text: format!(
                "{} connects to it over SSH for the first time. The server's key is\n\n{}\n\nCompare it with what the server's owner gave you. Your user name and password are sent only after a yes.",
                crate::brand::NAME,
                ssh::fingerprint(&key)
            ),
            yes: "Trust and connect",
            no: "Cancel",
            never: None,
        };
        let app = cx.entity();
        ask::ask(question, Default::default(), window, cx, move |answer, window, cx| {
            app.update(cx, |this, cx| {
                // It may have been pointed to another server in the meantime.
                let same = |o: &&mut Connection| o.id == c.id && (&o.host, o.port, o.files_port) == (&c.host, c.port, c.files_port);
                if answer != Answer::Yes {
                    return;
                }
                let Some(o) = this.settings.connections.iter_mut().find(same) else { return };
                match o.kind {
                    Kind::Ssh => o.host_key = key,
                    Kind::Rdp => o.files_key = key,
                }
                let c = o.clone();
                this.save_settings(cx);
                this.link_with(c, login, window, cx);
            })
        });
    }

    fn ask_login(&mut self, c: &Connection, user: &str, wrong: bool, window: &mut Window, cx: &mut Context<Self>) {
        let user = cx.new(|cx| InputState::new(window, cx).placeholder("User name").default_value(user.to_owned()));
        let password = cx.new(|cx| InputState::new(window, cx).placeholder("Password").masked(true));
        let port = (c.kind == Kind::Rdp && !c.shares).then(|| cx.new(|cx| InputState::new(window, cx).placeholder("SSH port").default_value(c.files_port.to_string())));
        let first = if user.read(cx).value().is_empty() { &user } else { &password };
        first.update(cx, |f, cx| f.focus(window, cx));
        for field in [&user, &password].into_iter().chain(&port) {
            cx.subscribe_in(field, window, |this, _, e: &InputEvent, window, cx| {
                if matches!(e, InputEvent::PressEnter { .. }) {
                    this.log_in_far(window, cx);
                }
            })
            .detach();
        }
        self.links.all.remove(&c.id);
        self.links.form = Some(Form { id: c.id.clone(), user, password, port, wrong });
        cx.notify();
    }

    fn log_in_far(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = &self.links.form else { return };
        let (user, password) = (f.user.read(cx).value().trim().to_owned(), Zeroizing::new(f.password.read(cx).value().to_string()));
        let port = f.port.as_ref().and_then(|p| p.read(cx).value().trim().parse().ok()).filter(|p| *p > 0);
        let id = f.id.clone();
        if user.is_empty() || password.is_empty() {
            return;
        }
        let Some(c) = self.settings.connections.iter_mut().find(|c| c.id == id) else { return };
        if let Some(port) = port.filter(|p| *p != c.files_port) {
            (c.files_port, c.files_key) = (port, String::new());
        }
        // What was typed counts, not what the connection says.
        let c = Connection { user: user.clone(), ..c.clone() };
        self.save_settings(cx);
        self.link_with(c, Login { user, password, ..Login::default() }, window, cx);
    }

    /// Instead of the files: why there are none, and what to do about it.
    pub fn link_view(&self, id: &str, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let Some(c) = self.connection(id) else { return div() };
        let (one, two, three) = (id.to_owned(), id.to_owned(), c.clone());
        let failed = matches!(self.links.all.get(id), Some(Link::Failed(_)));
        let form = self.links.form.as_ref().filter(|f| f.id == id);
        let connecting = matches!(self.links.all.get(id), Some(Link::Connecting(_)));
        let field = |f: &Entity<InputState>, label: &'static str| Input::new(f).small().aria_label(label);
        let body = v_flex().p_4().gap_3();
        if self.far_locked() {
            return body.child(note(self.why_not_far(id).unwrap_or_default(), &t)).child(
                Button::new("unlock-far").label("Unlock").small().on_click(cx.listener(|this, _, window, cx| this.unlock(STORE, window, cx))),
            );
        }
        let how = match (c.kind, c.shares) {
            (Kind::Ssh, _) => "Over SFTP || They come over SFTP, which most SSH servers have.",
            (_, false) => "Over SSH (SFTP) || Remote desktop itself cannot list files. They come over SSH from the same computer, so an SSH server must run there. On Windows it is the optional feature OpenSSH Server.",
            (_, true) => "Windows file sharing || Remote desktop itself cannot list files. These are the shared folders of the same computer (SMB, port 445). Folders with $ are only for administrators.",
        };
        body.child(match form {
            Some(f) => v_flex()
                .gap_2()
                .child(note(if f.wrong { "This login was not accepted there.".into() } else { "Log in to see the files.".into() }, &t))
                .child(field(&f.user, "User name for files"))
                .child(field(&f.password, "Password for files"))
                .children(f.port.as_ref().map(|p| field(p, "SSH port")))
                .child(Button::new("log-in-far").label("Show files").small().primary().on_click(cx.listener(|this, _, window, cx| this.log_in_far(window, cx)))),
            None => v_flex()
                .gap_3()
                .child(h_flex().gap_2().when(connecting, |d| d.child(spinner::Spinner::new())).child(note(files::shown(&self.why_not_far(id).unwrap_or_default()), &t)))
                .child(match connecting {
                    true => Button::new("stop-far").label("Cancel").small().on_click(cx.listener(move |this, _, _, cx| {
                        this.unlink(&one);
                        cx.notify();
                    })),
                    false => Button::new("link-far").label("Show files").small().primary().on_click(cx.listener(move |this, _, window, cx| this.link(&one, window, cx))),
                }),
        })
        .when(failed, |d| {
            let label = if c.kind == Kind::Rdp && !c.shares { "Other login or port" } else { "Other login" };
            d.child(Button::new("other-login").label(label).small().on_click(cx.listener(move |this, _, window, cx| this.ask_login(&three, &three.user, false, window, cx))))
        })
        .child(note(how.into(), &t))
        .when(c.kind == Kind::Rdp && !connecting, |d| {
            let label = if c.shares { "Use SSH instead" } else { "Use Windows file sharing instead" };
            d.child(Button::new("other-way").label(label).small().ghost().on_click(cx.listener(move |this, _, _, cx| {
                this.unlink(&two);
                if let Some(c) = this.settings.connections.iter_mut().find(|c| c.id == two) {
                    c.shares = !c.shares;
                }
                this.save_settings(cx);
                cx.notify();
            })))
        })
    }

    /// Drops what has ended.
    pub fn keep_links(&mut self) {
        let ended: Vec<_> = self.links.all.iter().filter(|(_, l)| matches!(l, Link::Ready(a) if a.over())).map(|(id, _)| id.clone()).collect();
        for id in ended {
            self.links.all.remove(&id);
        }
    }

    pub fn far_name(&self, place: &Place) -> String {
        match place {
            Place::Pc => "this PC".into(),
            Place::Vm(name) => name.clone(),
            Place::Far(id) => self.connection_name(id),
        }
    }
}
