//! Which programs may use which VMs, and for what. See `mcp` for how they ask.

use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::sure::sure;
use crate::ask::{self, Answer, Question as Asked};
use crate::look::{card, row, tall};
use crate::mcp::{self, Grant, Question, RIGHTS, Refusal, Right, Target, Wants};
use crate::passkey::random;
use crate::{Microman, brand, icon, note, option, page, settings, store};

pub const PORT: u16 = 47615;
/// Kept in the window. The file has all.
const SHOWN: usize = 200;

/// A credential of a program.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pass {
    pub id: String,
    pub name: String,
    /// Of the credential, which itself is shown once and not kept.
    pub hash: String,
    pub vms: Vec<String>,
    pub rights: Vec<Right>,
    /// The user is asked before commands, changed files, and starting or shutting down.
    pub ask: bool,
    /// Seconds since 1970. 0: no end.
    pub until: i64,
    pub paused: bool,
}

impl Default for Pass {
    fn default() -> Self {
        Pass { id: String::new(), name: String::new(), hash: String::new(), vms: vec![], rights: vec![Right::See], ask: true, until: 0, paused: false }
    }
}

#[derive(Clone, Serialize)]
struct Entry {
    time: i64,
    credential: String,
    vm: String,
    tool: String,
    detail: String,
    /// Empty: it was allowed.
    refused: String,
}

struct Form {
    pass: Pass,
    /// 0 is no end.
    hours: i64,
    name: Entity<InputState>,
    _change: Subscription,
}

#[derive(Default)]
pub struct Access {
    server: Option<mcp::Server>,
    error: String,
    form: Option<Form>,
    /// Shown until it was kept.
    fresh: Option<(String, String)>,
    log: Vec<Entry>,
}

const ENDS: [(&str, i64); 5] = [("1 hour", 1), ("1 day", 24), ("30 days", 720), ("1 year", 8760), ("No end", 0)];

impl Pass {
    fn valid(&self) -> bool {
        !self.paused && (self.until == 0 || chrono::Utc::now().timestamp() < self.until)
    }

    fn about(&self) -> String {
        let rights = RIGHTS.iter().filter(|(r, ..)| self.rights.contains(r)).map(|(_, name, _)| name.to_lowercase()).collect::<Vec<_>>().join(", ");
        let end = match self.until {
            0 => String::new(),
            t if t < chrono::Utc::now().timestamp() => ". Has ended".into(),
            t => format!(". Until {}", chrono::DateTime::from_timestamp(t, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()),
        };
        format!("{}: {rights}{end}{}", self.vms.join(", "), if self.ask { ". Asks first" } else { "" })
    }
}

impl Microman {
    /// Begins or stops listening, as the settings say.
    pub fn serve_programs(&mut self, cx: &mut Context<Self>) {
        self.access.server = None;
        self.access.error.clear();
        if !self.settings.mcp {
            return cx.notify();
        }
        let (tell, mut questions) = futures::channel::mpsc::unbounded::<Question>();
        // An old server may still be letting go of the port.
        let port = self.settings.mcp_port;
        let ask: mcp::Ask = Arc::new(move |q| drop(tell.unbounded_send(q)));
        let started = (0..10).find_map(|n| {
            if n > 0 {
                std::thread::sleep(Duration::from_millis(30));
            }
            mcp::serve(port, ask.clone()).ok()
        });
        match started {
            Some(server) => self.access.server = Some(server),
            None => self.access.error = format!("Port {port} is used by another program. Choose another"),
        }
        cx.spawn(async move |this, cx| {
            while let Some(q) = futures::StreamExt::next(&mut questions).await {
                if this.update(cx, |this, cx| this.program_asks(q, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn program_asks(&mut self, mut q: Question, cx: &mut Context<Self>) {
        let Some(pass) = self.settings.passes.iter().find(|p| p.hash == q.hash && p.valid()).cloned() else {
            return drop(q.reply.send(Err(Refusal::Unknown)));
        };
        if let Some(w) = q.wants.as_mut().filter(|w| w.tool == "run_command")
            && !w.detail.starts_with(mcp::AS_ADMIN)
            && self.machine(&w.vm).is_some_and(|m| m.vm.is_iso())
        {
            w.detail.insert_str(0, mcp::AS_ADMIN);
        }
        let Some(wants) = &q.wants else {
            let vms = pass.vms.iter().map(|vm| self.vm_for_programs(vm)).collect();
            return drop(q.reply.send(Ok(Grant { rights: pass.rights, vms, target: None })));
        };
        if let Err(why) = self.may(&pass, wants, cx) {
            self.log_program(&pass, wants, &why, cx);
            return drop(q.reply.send(Err(Refusal::No(why))));
        }
        if pass.ask && matches!(wants.right, Right::Run | Right::Write | Right::Power) {
            self.approvals.push(q);
            // It must be seen to be answered.
            self.in_tray = false;
            crate::tray::show(self.window);
            return cx.notify();
        }
        self.let_program(q, cx);
    }

    fn vm_for_programs(&self, name: &str) -> serde_json::Value {
        match self.machine(name) {
            None => json!({ "name": name, "state": "Deleted" }),
            Some(_) if self.locked(name) => json!({ "name": name, "state": "Locked. The user must unlock it" }),
            Some(m) => json!({ "name": name, "state": m.state(), "system": m.vm.system, "commands": m.ready() || m.has_agent(), "shell": if m.vm.os == "windows" { "powershell" } else { "sh" }, "files": m.ready(), "keyboard": m.saved.keyboard }),
        }
    }

    /// Every rule, each time.
    fn may(&self, pass: &Pass, w: &Wants, cx: &App) -> Result<(), String> {
        let no = |text: String| Err(text);
        // The same answer for VMs that are there and those that are not.
        let Some(m) = self.machine(&w.vm).filter(|_| pass.vms.contains(&w.vm)) else { return no(format!("The credential does not include a VM named {}", w.vm)) };
        if !pass.rights.contains(&w.right) {
            let name = RIGHTS.iter().find(|r| r.0 == w.right).map_or("", |r| r.1);
            return no(format!("The credential does not include \"{name}\""));
        }
        if self.locked(&w.vm) {
            return no("The VM is locked. The user must unlock it".into());
        }
        match w.tool.as_str() {
            "start_vm" if m.running => return no("It is running already".into()),
            "start_vm" => return Ok(()),
            _ if !m.running => return no("The VM is not running".into()),
            _ => {}
        }
        // Two at one keyboard would type into each other's work.
        if w.right == Right::Control && self.live(&w.vm).is_some_and(|l| l.read(cx).has_keyboard()) {
            return no("The user is using the VM's mouse and keyboard. Try again later".into());
        }
        Ok(())
    }

    fn let_program(&mut self, q: Question, cx: &mut Context<Self>) {
        let Some(wants) = &q.wants else { return };
        let name = wants.vm.clone();
        // It may have been paused or locked while the user was asked.
        let pass = self.settings.passes.iter().find(|p| p.hash == q.hash && p.valid()).cloned();
        let Some(pass) = pass else { return drop(q.reply.send(Err(Refusal::Unknown))) };
        if let Err(why) = self.may(&pass, wants, cx) {
            self.log_program(&pass, wants, &why, cx);
            return drop(q.reply.send(Err(Refusal::No(why))));
        }
        self.log_program(&pass, wants, "", cx);
        let target = match wants.tool.as_str() {
            "start_vm" => {
                self.start(&name, cx);
                None
            }
            "shut_down_vm" => {
                self.ask_vm(&name, json!({ "op": "shutdown" }), cx);
                None
            }
            _ => self.machine(&name).map(|m| Target {
                screen: self.live(&name).and_then(|l| l.read(cx).screen()),
                socket: m.ready().then(|| store::run_folder(&self.place(&m.vm)).join("vm.sock")),
                agent: m.has_agent().then(|| (store::run_folder(&self.place(&m.vm)).join("vm.sock"), m.vm.os == "windows")),
                keyboard: m.saved.keyboard.clone(),
            }),
        };
        let _ = q.reply.send(Ok(Grant { rights: pass.rights, vms: vec![], target }));
    }

    /// Asks the user, once the window draws.
    pub fn show_approvals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for q in std::mem::take(&mut self.approvals) {
            let (Some(w), Some(pass)) = (&q.wants, self.settings.passes.iter().find(|p| p.hash == q.hash)) else { continue };
            let what = match w.tool.as_str() {
                "start_vm" => "Start the VM".to_owned(),
                "shut_down_vm" => "Shut the VM down".to_owned(),
                "run_command" => format!("Run this command:\n{}", crate::files::shown(&w.detail)),
                _ => format!("Write this file:\n{}", crate::files::shown(&w.detail)),
            };
            let title = format!("{} asks to use the VM {}", pass.name, w.vm);
            let app = cx.entity();
            let question = Asked { title, text: what, yes: "Allow once", no: "Refuse", never: None };
            ask::ask(question, Default::default(), window, cx, move |answer, _, cx| {
                app.update(cx, |this, cx| {
                    if answer == Answer::Yes {
                        return match Instant::now() < q.until {
                            true => this.let_program(q, cx),
                            false => this.say("That was too late: the program no longer waits", cx),
                        };
                    }
                    let why = "The user said no";
                    if let (Some(w), Some(pass)) = (&q.wants, this.settings.passes.iter().find(|p| p.hash == q.hash).cloned()) {
                        this.log_program(&pass, w, why, cx);
                    }
                    let _ = q.reply.send(Err(Refusal::No(why.into())));
                })
            });
        }
    }

    fn log_program(&mut self, pass: &Pass, w: &Wants, refused: &str, cx: &mut Context<Self>) {
        let entry = Entry { time: chrono::Utc::now().timestamp(), credential: pass.name.clone(), vm: w.vm.clone(), tool: w.tool.clone(), detail: w.detail.chars().take(1000).collect(), refused: refused.into() };
        let folder = settings::data_folder().join("logs");
        let write = || -> anyhow::Result<()> {
            use std::io::Write as _;
            std::fs::create_dir_all(&folder)?;
            let file = folder.join(chrono::Local::now().format("programs-%Y-%m.jsonl").to_string());
            Ok(writeln!(std::fs::OpenOptions::new().create(true).append(true).open(file)?, "{}", serde_json::to_string(&entry)?)?)
        };
        if let Err(e) = write() {
            self.access.error = format!("The log cannot be written: {e:#}");
        }
        self.access.log.insert(0, entry);
        self.access.log.truncate(SHOWN);
        cx.notify();
    }

    /// The VM is gone. A new one with its name must not be open to programs.
    pub fn forget_for_programs(&mut self, vm: &str) {
        self.settings.passes.iter_mut().for_each(|p| p.vms.retain(|v| v != vm));
    }

    // ---- the page

    fn open_pass(&mut self, pass: Pass, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Such as Claude Code").default_value(pass.name.clone()));
        let _change = cx.subscribe(&name, |_, _, _: &InputEvent, cx| cx.notify());
        name.update(cx, |f, cx| f.focus(window, cx));
        self.access.form = Some(Form { pass, hours: 720, name, _change });
        cx.notify();
    }

    fn save_pass(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.access.form.take() else { return };
        let mut pass = form.pass;
        pass.name = form.name.read(cx).value().trim().to_owned();
        if form.hours >= 0 {
            pass.until = if form.hours == 0 { 0 } else { chrono::Utc::now().timestamp() + form.hours * 3600 };
        }
        if pass.id.is_empty() {
            let token = format!("mm_{}", URL_SAFE_NO_PAD.encode(random::<32>()));
            (pass.id, pass.hash) = (u64::from_le_bytes(random()).to_string(), mcp::hash(&token));
            #[cfg(feature = "driver")]
            if let Some(to) = std::env::var_os("MICROMAN_TEST_PASS") {
                let _ = std::fs::write(to, &token);
            }
            self.access.fresh = Some((pass.name.clone(), token));
        }
        match self.settings.passes.iter_mut().find(|p| p.id == pass.id) {
            Some(old) => *old = pass,
            None => self.settings.passes.push(pass),
        }
        self.save_settings(cx);
    }

    pub fn programs_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let a = &self.access;
        if let Some(form) = &a.form {
            return self.pass_form(form, cx);
        }
        let port = self.settings.mcp_port;
        let on = a.server.is_some();
        let about = if on { format!("Listens on http://127.0.0.1:{port}/mcp, for programs on this PC only") } else { "Off. No program can connect".into() };
        let switch = row("bot", "Access for programs", about, &t).child(Switch::new("mcp").accessibility_label("Access for programs").checked(self.settings.mcp).on_click(cx.listener(|this, on: &bool, _, cx| {
            this.settings.mcp = *on;
            this.save_settings(cx);
            this.serve_programs(cx);
        })));
        let rows: Vec<_> = self.settings.passes.iter().map(|p| {
            let (id, edit, delete) = (p.id.clone(), p.clone(), p.id.clone());
            let about = if p.vms.is_empty() { "No VM. Nothing can be done with it".into() } else { p.about() };
            row(if p.valid() { "key-round" } else { "lock" }, p.name.clone(), about, &t)
                .child(Switch::new(SharedString::from(format!("pass-{id}"))).accessibility_label(format!("Use {}", p.name)).checked(!p.paused).on_click(cx.listener(move |this, on: &bool, _, cx| {
                    if let Some(p) = this.settings.passes.iter_mut().find(|p| p.id == id) {
                        p.paused = !on;
                    }
                    this.save_settings(cx);
                })))
                .child(Button::new(SharedString::from(format!("edit-pass-{}", p.id))).label("Edit").small().accessibility_label(format!("Edit {}", p.name)).on_click(cx.listener(move |this, _, window, cx| {
                    this.open_pass(edit.clone(), window, cx);
                    // Its end stays unless another is chosen.
                    this.access.form.iter_mut().for_each(|f| f.hours = -1);
                })))
                .child(Button::new(SharedString::from(format!("delete-pass-{}", p.id))).icon(icon("trash")).small().ghost().tooltip("Delete. It stops working at once").accessibility_label(format!("Delete {}", p.name)).on_click(cx.listener(move |_, _, window, cx| {
                    let delete = delete.clone();
                    sure(cx.entity(), "Delete this credential for programs?".into(), "The program that uses it is shut out at once.", "Delete credential", window, cx, move |this, _, cx| {
                        this.settings.passes.retain(|p| p.id != delete);
                        this.save_settings(cx);
                        cx.notify();
                    });
                })))
        }).collect();
        let log: Vec<_> = a.log.iter().take(50).map(|e| {
            let what = format!("{} in {}{}{}", e.tool.replace('_', " "), e.vm, if e.detail.is_empty() { "" } else { ": " }, crate::files::shown(&e.detail).chars().take(160).collect::<String>().replace('\n', " "));
            let about = format!("{}, {}{}", crate::clock(e.time), e.credential, if e.refused.is_empty() { String::new() } else { format!(". Refused: {}", e.refused) });
            row(if e.refused.is_empty() { "check" } else { "ban" }, what, about, &t)
        }).collect();
        let body = v_flex()
            .gap_6()
            .pt_1()
            .child(note(format!("Lets AI agents see and control VMs || Lets AI agents and other programs see and control VMs through the Model Context Protocol (MCP). Each program gets a credential of its own, for the VMs and actions that you choose. {} must be running, also if only in the tray.", brand::NAME), &t))
            .when(!a.error.is_empty(), |d| {
                let other = Button::new("other-port").label("Use another port").small().on_click(cx.listener(|this, _, _, cx| {
                    let free = std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr());
                    if let Ok(at) = free {
                        this.settings.mcp_port = at.port();
                        this.save_settings(cx);
                        this.serve_programs(cx);
                    }
                }));
                d.child(h_flex().gap_3().child(div().text_sm().text_color(t.danger).child(a.error.clone())).when(self.settings.mcp && !on, |d| d.child(other)))
            })
            .child(card("", &t, vec![switch]))
            .children(a.fresh.as_ref().map(|(name, token)| self.fresh_pass(name, token, cx)))
            .map(|d| if rows.is_empty() { d.child(note("No credentials yet || No credentials yet. Without one, nothing can connect.".into(), &t)) } else { d.child(card("Credentials", &t, rows)) })
            .when(!log.is_empty(), |d| d.child(card("What programs asked for", &t, log)))
            .child(note(format!("What they typed is not kept || Everything is also in {}, except what was typed: only its length is kept. Locked VMs stay closed to programs, and so do mouse and keyboard while you use them yourself.", settings::data_folder().join("logs").display()), &t));
        let new = Button::new("new-pass").icon(icon("plus")).label("New credential").primary().on_click(cx.listener(|this, _, window, cx| this.open_pass(Pass::default(), window, cx)));
        page("Program access", new, body, &t)
    }

    fn fresh_pass(&self, name: &str, token: &str, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let port = self.settings.mcp_port;
        let program = std::env::current_exe().unwrap_or_default().display().to_string();
        let code = format!("claude mcp add --transport http {} http://127.0.0.1:{port}/mcp --header \"Authorization: Bearer {token}\"", brand::ID);
        let desktop = serde_json::to_string_pretty(&json!({ "mcpServers": { brand::ID: { "command": program, "args": ["--mcp"], "env": { "MICROMAN_CREDENTIAL": token } } } })).unwrap_or_default();
        let copy = |id: &'static str, text: String, about: &'static str, cx: &mut Context<Self>| {
            Button::new(id).icon(icon("copy")).label("Copy").small().accessibility_label(about).on_click(cx.listener(move |_, _, window, cx| crate::credentials::copy_secret(&text, window, cx)))
        };
        // Shown without the credential itself, in case someone looks on.
        let shown = |text: &str| div().p_3().rounded(t.radius).bg(t.background).font_family(t.mono_font_family.clone()).text_size(px(13.)).children(text.replace(token, "mm_…").lines().map(|l| div().child(l.replace(' ', "\u{a0}"))).collect::<Vec<_>>());
        let done = Button::new("pass-kept").label("I have kept it").small().primary().on_click(cx.listener(|this, _, _, cx| {
            this.access.fresh = None;
            cx.notify();
        }));
        card(format!("The credential for {name} is shown only now"), &t, vec![
            row("key-round", "The credential", "For any program. Send it as a bearer token", &t).child(copy("copy-pass", token.to_owned(), "Copy the credential", cx)),
            tall("terminal", "Claude Code", "Run this once in a terminal", &t, v_flex().gap_2().child(shown(&code)).child(h_flex().child(copy("copy-code", code.clone(), "Copy the command for Claude Code", cx)))),
            tall("bot", "Such as Claude Desktop || Claude Desktop, and others that start a program", "Add this to its MCP settings", &t, v_flex().gap_2().child(shown(&desktop)).child(h_flex().child(copy("copy-desktop", desktop.clone(), "Copy the settings for Claude Desktop", cx)))),
            row("check", "Done", "Shown only once || It cannot be shown again, but you can make a new one", &t).child(done),
        ])
    }

    fn pass_form(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let p = &form.pass;
        let vms: Vec<_> = self.machines.iter().filter(|m| !m.vm.master).map(|m| m.vm.name.clone()).collect();
        let vms = vms.into_iter().map(|vm| {
            option(&vm, &t, p.vms.contains(&vm)).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(f) = &mut this.access.form {
                    match f.pass.vms.iter().position(|v| *v == vm) {
                        Some(i) => drop(f.pass.vms.remove(i)),
                        None => f.pass.vms.push(vm.clone()),
                    }
                }
                cx.notify();
            }))
        }).collect::<Vec<_>>();
        let none = vms.is_empty();
        let rights: Vec<_> = RIGHTS.iter().map(|(right, name, about)| {
            let image = match right {
                Right::See => "eye",
                Right::Control => "mouse-pointer",
                Right::Run => "terminal",
                Right::Read => "file-text",
                Right::Write => "pencil",
                Right::Power => "power",
            };
            row(image, *name, *about, &t).child(Switch::new(*name).accessibility_label(*name).checked(p.rights.contains(right)).on_click(cx.listener(move |this, on: &bool, _, cx| {
                if let Some(f) = &mut this.access.form {
                    f.pass.rights.retain(|r| r != right);
                    if *on {
                        f.pass.rights.push(*right);
                    }
                }
                cx.notify();
            })))
        }).collect();
        let ends = ENDS.iter().map(|(name, hours)| {
            option(name, &t, form.hours == *hours).on_click(cx.listener(move |this, _, _, cx| {
                this.access.form.iter_mut().for_each(|f| f.hours = *hours);
                cx.notify();
            }))
        }).collect::<Vec<_>>();
        let ask = row("shield", "Ask me first", "Before commands and changes || Before commands, changed files, and starting or shutting down. Mouse and keyboard are not asked about", &t).child(Switch::new("ask-first").accessibility_label("Ask me first").checked(p.ask).on_click(cx.listener(|this, on: &bool, _, cx| {
            this.access.form.iter_mut().for_each(|f| f.pass.ask = *on);
            cx.notify();
        })));
        let ready = !form.name.read(cx).value().trim().is_empty() && !p.vms.is_empty() && !p.rights.is_empty();
        let new = p.id.is_empty();
        let chosen = if none { note("There are no VMs yet.".into(), &t) } else { h_flex().flex_wrap().gap_2().children(vms) };
        let body = v_flex()
            .gap_6()
            .pt_1()
            .child(card("", &t, vec![
                row("bot", "Name", "The program that uses it", &t).child(div().w(px(320.)).child(Input::new(&form.name).aria_label("Credential name"))),
                tall("monitor", "VMs", "It cannot see that there are others", &t, chosen),
                tall("clock", "Ends after", if form.hours < 0 { "As before, unless you choose another" } else { "" }, &t, h_flex().flex_wrap().gap_2().children(ends)),
            ]))
            .child(card("What it may do", &t, rights))
            .child(card("", &t, vec![ask]))
            .child(h_flex().gap_2().child(Button::new("save-pass").label(if new { "Make credential" } else { "Save" }).primary().disabled(!ready).on_click(cx.listener(|this, _, _, cx| this.save_pass(cx)))).child(Button::new("cancel-pass").label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.access.form = None;
                cx.notify();
            }))));
        page(if new { "New credential for a program" } else { "Edit credential" }, div(), body, &t)
    }
}
