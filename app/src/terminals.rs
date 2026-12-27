//! The panel with terminals at the bottom of the window, and what runs in them.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, bail};
use base64::{Engine as _, prelude::BASE64_STANDARD as BASE64};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde_json::{Value, json};
use uds_windows::UnixStream;

use crate::browser::Place;
use crate::template::Vm;
use crate::term::{Said, Shell, Terminal, ToShell, Wish};
use crate::{Microman, termtheme, icon, seen, store};

/// The small VM for a Linux terminal.
pub const LINUX: &str = "Linux terminal";
/// The guest sends this many pieces before it waits (compact-control).
const PIECES: u64 = 16;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    PowerShell,
    Vm(String),
    /// The id of a connection.
    Ssh(String),
}

/// One terminal.
struct Pane {
    id: u64,
    source: Source,
    view: Entity<Terminal>,
}

/// Terminals side by side: columns, each with one or more of them.
struct Tab {
    id: u64,
    /// In its own window: the files beside it.
    files: bool,
    columns: Vec<Vec<Pane>>,
    /// The one that was used last.
    active: u64,
    /// It has a window of its own.
    window: Option<AnyWindowHandle>,
    away: bool,
}

/// Panes in one tab.
const MOST: usize = 8;

/// Where the pane with this id is: column and row.
fn place_of(ids: &[Vec<u64>], id: u64) -> Option<(usize, usize)> {
    ids.iter().enumerate().find_map(|(c, column)| Some((c, column.iter().position(|p| *p == id)?)))
}

impl Tab {
    fn panes(&self) -> impl Iterator<Item = &Pane> {
        self.columns.iter().flatten()
    }

    fn ids(&self) -> Vec<Vec<u64>> {
        self.columns.iter().map(|c| c.iter().map(|p| p.id).collect()).collect()
    }

    fn pane(&self, id: u64) -> Option<&Pane> {
        self.panes().find(|p| p.id == id)
    }

    /// Takes away the panes that `keep` says no to.
    fn keep(&mut self, keep: impl Fn(&Pane) -> bool) {
        self.columns.iter_mut().for_each(|c| c.retain(&keep));
        self.columns.retain(|c| !c.is_empty());
        if self.pane(self.active).is_none() {
            self.active = self.columns.first().and_then(|c| c.first()).map_or(0, |p| p.id);
        }
    }

    fn add(&mut self, pane: Pane, down: bool) {
        let id = pane.id;
        let (column, row) = place_of(&self.ids(), self.active).unwrap_or((0, 0));
        match down {
            true if column < self.columns.len() => self.columns[column].insert(row + 1, pane),
            _ => self.columns.insert((column + 1).min(self.columns.len()), vec![pane]),
        }
        self.active = id;
    }

    /// The pane `by` steps after the active one, around the end.
    fn step(&self, by: isize) -> u64 {
        let all: Vec<_> = self.panes().map(|p| p.id).collect();
        let now = all.iter().position(|id| *id == self.active).unwrap_or(0) as isize;
        all.get((now + by).rem_euclid(all.len().max(1) as isize) as usize).copied().unwrap_or(0)
    }
}

/// The side of the page that the terminals fold in from.
#[derive(Clone, Copy, Default, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dock {
    #[default]
    Bottom,
    Top,
    Left,
    Right,
}

impl Dock {
    const ALL: [(Dock, &str, &str); 4] =
        [(Dock::Bottom, "Bottom", "panel-bottom"), (Dock::Top, "Top", "panel-top"), (Dock::Left, "Left", "panel-left"), (Dock::Right, "Right", "panel-right")];

    fn icon(self) -> &'static str {
        Self::ALL.iter().find(|d| d.0 == self).map_or("panel-bottom", |d| d.2)
    }

    /// Beside the page, not above or below it.
    pub fn beside(self) -> bool {
        matches!(self, Dock::Left | Dock::Right)
    }

    /// Before the page in reading order.
    pub fn first(self) -> bool {
        matches!(self, Dock::Left | Dock::Top)
    }

    /// The new size, when the edge was dragged this far right or down.
    fn dragged(self, size: f32, by: f32, room: f32) -> f32 {
        let (least, page) = if self.beside() { (300., 420.) } else { (120., 260.) };
        (if self.first() { size + by } else { size - by }).clamp(least, (room - page).max(least))
    }
}

pub struct Terminals {
    tabs: Vec<Tab>,
    /// The id of the tab that shows in the panel.
    current: u64,
    last_id: u64,
    open: bool,
    height: f32,
    /// The same when it is beside the page.
    width: f32,
    /// Where the mouse and the size were when dragging began.
    dragging: Option<(f32, f32)>,
    /// A VM that gets a terminal as soon as it runs.
    waiting: Option<String>,
    /// Nothing else was opened since one was asked for, so it may take the keyboard.
    pub expected: bool,
    /// This pane takes the keyboard when it is drawn next.
    grab: Option<u64>,
}

impl Terminals {
    fn size(&mut self, beside: bool) -> &mut f32 {
        if beside { &mut self.width } else { &mut self.height }
    }
}

impl Default for Terminals {
    fn default() -> Self {
        Self { tabs: vec![], current: 0, last_id: 0, open: false, height: 280., width: 520., dragging: None, waiting: None, expected: false, grab: None }
    }
}

// ---- on this PC

fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|p| p.join(program)).find(|p| p.is_file())
}

/// The newer PowerShell if it is installed, or the one of Windows.
fn powershell() -> Shell {
    let windows = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_default();
    let program = on_path("pwsh.exe").unwrap_or_else(|| windows.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    Box::new(move |columns, lines, from_window, mut out| {
        let size = |cols, rows| PtySize { rows, cols, pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size(columns, lines))?;
        let mut command = CommandBuilder::new(&program);
        command.arg("-NoLogo");
        command.env("TERM_PROGRAM", crate::brand::NAME);
        if let Some(home) = std::env::var_os("USERPROFILE") {
            command.cwd(home);
        }
        let mut child = pair.slave.spawn_command(command).with_context(|| program.display().to_string())?;
        drop(pair.slave);
        let (mut reader, mut writer) = (pair.master.try_clone_reader()?, pair.master.take_writer()?);
        let (over, mut killer, master) = (Arc::new(AtomicBool::new(false)), child.clone_killer(), pair.master);
        let ended = over.clone();
        let input = std::thread::spawn(move || {
            loop {
                match from_window.recv_timeout(Duration::from_millis(200)) {
                    Ok(ToShell::Data(data)) => drop(writer.write_all(&data).and_then(|()| writer.flush())),
                    Ok(ToShell::Size(c, l)) => drop(master.resize(size(c, l))),
                    Err(RecvTimeoutError::Timeout) if !ended.load(Relaxed) => {}
                    // The tab was closed, or the shell ended.
                    Err(_) => break,
                }
            }
            let _ = killer.kill();
            // This also ends what still runs in it, and the reading below.
            drop((writer, master));
        });
        let output = std::thread::spawn(move || {
            let mut data = [0; 16 << 10];
            while let Ok(n @ 1..) = reader.read(&mut data) {
                if !out.data(&data[..n]) {
                    break;
                }
            }
        });
        let _ = child.wait();
        over.store(true, Relaxed);
        let _ = (input.join(), output.join());
        Ok(())
    })
}

// ---- in a VM

/// `socket`: of the VM's process.
fn vm_shell(socket: PathBuf) -> Shell {
    Box::new(move |columns, lines, from_window, mut out| {
        let mut stream = UnixStream::connect(&socket).context("the VM is not running")?;
        let session = u64::from_le_bytes(crate::passkey::random::<8>()).to_string();
        let say = |to: &mut UnixStream, m: Value| to.write_all(format!("{m}\n").as_bytes());
        say(&mut stream, json!({ "id": 1, "op": "terminal", "session": session, "columns": columns, "lines": lines }))?;
        let (mut to, name) = (stream.try_clone()?, session.clone());
        std::thread::spawn(move || {
            for m in from_window {
                let m = match m {
                    ToShell::Data(data) => json!({ "op": "terminal-input", "session": name, "data": BASE64.encode(data) }),
                    ToShell::Size(c, l) => json!({ "op": "terminal-size", "session": name, "columns": c, "lines": l }),
                };
                if say(&mut to, m).is_err() {
                    break;
                }
            }
            // The tab was closed. The VM's process ends the shell.
            let _ = to.shutdown(std::net::Shutdown::Both);
        });
        let mut to = stream.try_clone()?;
        let mut pieces = 0;
        for line in BufReader::new(stream).lines() {
            let m: Value = serde_json::from_str(&line?)?;
            if let Some(data) = m["out"].as_str() {
                if !out.data(&BASE64.decode(data)?) {
                    return Ok(());
                }
                pieces += 1;
                if pieces % PIECES == 0 {
                    say(&mut to, json!({ "op": "terminal-more", "session": session }))?;
                }
            } else if let Some(e) = m["error"].as_str() {
                bail!("{e}");
            } else if m["id"] == 1 {
                return Ok(());
            }
        }
        bail!("the VM was shut down")
    })
}

// ---- the panel

impl Microman {
    fn shell_for(&self, source: &Source) -> Option<Shell> {
        match source {
            Source::PowerShell => Some(powershell()),
            Source::Ssh(id) => self.ssh_shell(id),
            Source::Vm(name) => {
                let m = self.machine(name).filter(|m| m.running && !self.locked(name))?;
                Some(vm_shell(store::run_folder(&self.place(&m.vm)).join("vm.sock")))
            }
        }
    }

    fn new_pane(&mut self, source: Source, cx: &mut Context<Self>) -> Option<Pane> {
        let shell = self.shell_for(&source)?;
        let view = cx.new(|cx| Terminal::new(shell, cx));
        let asked = match &source {
            Source::Ssh(id) => self.host_of(id).map(|host| (id.clone(), host)),
            _ => None,
        };
        self.terminals.last_id += 1;
        let id = self.terminals.last_id;
        cx.subscribe(&view, move |this, _, said: &Said, cx| {
            match (said, &asked) {
                (Said::HostKey(key), Some((server, host))) => this.trust(server, host.clone(), key.clone(), cx),
                (Said::Files(files), Some((server, _))) => this.linked(server, files.clone(), cx),
                (Said::Wants(wish), _) => this.grant(id, *wish, cx),
                _ => {}
            }
            cx.notify();
        })
        .detach();
        self.terminals.grab = Some(id);
        Some(Pane { id, source, view })
    }

    /// In a new tab. `focus`: it takes the keyboard.
    pub fn open_terminal(&mut self, source: Source, focus: bool, cx: &mut Context<Self>) {
        let Some(pane) = self.new_pane(source, cx) else { return };
        let s = &mut self.terminals;
        if !focus {
            s.grab = None;
        }
        s.last_id += 1;
        let id = s.last_id;
        s.tabs.push(Tab { id, files: false, active: pane.id, columns: vec![vec![pane]], window: None, away: false });
        (s.current, s.open) = (id, true);
        cx.notify();
    }

    /// Beside or below the active terminal of a tab. None: another of the same kind.
    fn split(&mut self, tab: u64, source: Option<Source>, down: bool, cx: &mut Context<Self>) {
        let Some(t) = self.terminals.tabs.iter().find(|t| t.id == tab) else { return };
        if t.panes().count() >= MOST {
            return self.say(format!("A tab holds at most {MOST} terminals. Open a new tab for more"), cx);
        }
        let Some(source) = source.or_else(|| t.pane(t.active).map(|p| p.source.clone())) else { return };
        if matches!(source, Source::Ssh(_)) && self.has_store() && self.locked(crate::credentials::STORE) {
            return self.say("Unlock the credential store first", cx);
        }
        let Some(pane) = self.new_pane(source, cx) else { return self.say("That terminal cannot be opened now", cx) };
        if let Some(t) = self.terminals.tabs.iter_mut().find(|t| t.id == tab) {
            t.add(pane, down);
        }
        cx.notify();
    }

    /// A key was pressed in the terminal with this id.
    fn grant(&mut self, pane: u64, wish: Wish, cx: &mut Context<Self>) {
        let Some(t) = self.terminals.tabs.iter_mut().find(|t| t.pane(pane).is_some()) else { return };
        t.active = pane;
        let tab = t.id;
        let step = |t: &mut Tab, by| {
            t.active = t.step(by);
            Some(t.active)
        };
        match wish {
            Wish::SplitRight => self.split(tab, None, false, cx),
            Wish::SplitDown => self.split(tab, None, true, cx),
            Wish::Close => self.close_pane(pane, cx),
            Wish::Next => self.terminals.grab = step(t, 1),
            Wish::Previous => self.terminals.grab = step(t, -1),
            Wish::Bigger => self.terminal_size(self.settings.terminal_size + 1, cx),
            Wish::Smaller => self.terminal_size(self.settings.terminal_size.saturating_sub(1), cx),
            Wish::NormalSize => self.terminal_size(termtheme::SIZE, cx),
        }
    }

    pub fn terminal_size(&mut self, size: u32, cx: &mut Context<Self>) {
        self.settings.terminal_size = size.clamp(*termtheme::SIZES.start(), *termtheme::SIZES.end());
        self.terminal_look(cx);
    }

    pub fn terminal_colors(&mut self, name: &str, cx: &mut Context<Self>) {
        self.settings.terminal_theme = name.to_owned();
        self.terminal_look(cx);
    }

    fn terminal_look(&mut self, cx: &mut Context<Self>) {
        termtheme::choose(&self.settings.terminal_theme, self.settings.terminal_size, cx);
        self.save_settings(cx);
        cx.notify();
    }

    /// Makes and starts the small Linux VM if needed, then opens a terminal in it.
    pub fn open_linux(&mut self, cx: &mut Context<Self>) {
        self.terminals.open = true;
        if self.machine(LINUX).is_none() {
            let vm = Vm {
                name: LINUX.into(),
                networks: vec!["limited".into()],
                cpus: 2,
                memory: 1024,
                disk: 16 << 10,
                system: crate::builder::ALPINE.into(),
                desktop: "none".into(),
                ..Vm::default()
            };
            self.make(vm, cx);
        }
        self.open_vm_terminal(LINUX, cx);
    }

    pub fn open_vm_terminal(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.terminal_ready(name) {
            return self.open_terminal(Source::Vm(name.to_owned()), true, cx);
        }
        self.terminals.open = true;
        self.terminals.waiting = Some(name.to_owned());
        self.terminals.expected = true;
        self.keep_terminals(cx);
    }

    fn terminal_ready(&self, name: &str) -> bool {
        self.machine(name).is_some_and(|m| m.ready() && m.saved.first.is_empty() && m.status.task.is_empty()) && !self.locked(name)
    }

    /// Once a second, and after VMs were locked.
    pub fn keep_terminals(&mut self, cx: &mut Context<Self>) {
        // What a locked VM shows is closed with it.
        let closed: Vec<_> = self.terminals.tabs.iter().flat_map(Tab::panes).filter_map(|p| match &p.source {
            Source::Vm(name) if self.locked(name) => Some(name.clone()),
            _ => None,
        }).collect();
        if !closed.is_empty() {
            self.terminals.tabs.iter_mut().for_each(|t| t.keep(|p| !matches!(&p.source, Source::Vm(n) if closed.contains(n))));
            self.tidy_terminals(cx);
        }
        let Some(name) = self.terminals.waiting.clone() else { return };
        let Some(m) = self.machine(&name) else {
            if self.to_make.iter().any(|vm| vm.name == name) {
                return cx.notify();
            }
            // Making it failed, which was said.
            self.terminals.waiting = None;
            return cx.notify();
        };
        if self.locked(&name) || !m.error.is_empty() {
            self.terminals.waiting = None;
        } else if self.terminal_ready(&name) {
            self.terminals.waiting = None;
            let focus = std::mem::take(&mut self.terminals.expected);
            self.open_terminal(Source::Vm(name), focus, cx);
        } else if !m.running && m.busy.is_empty() {
            if name == LINUX && !m.saved.plain_graphics {
                self.adjust(&name, cx, |s| s.plain_graphics = true);
            }
            self.start(&name, cx);
            // It could not even try, and said why.
            if !self.machine(&name).is_some_and(|m| m.running) {
                self.terminals.waiting = None;
            }
        }
        cx.notify();
    }

    fn close_pane(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(t) = self.terminals.tabs.iter_mut().find(|t| t.pane(id).is_some()) {
            t.keep(|p| p.id != id);
            self.terminals.grab = Some(t.active);
        }
        self.tidy_terminals(cx);
    }

    fn close_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(t) = self.terminals.tabs.iter_mut().find(|t| t.id == id) {
            t.keep(|_| false);
        }
        self.tidy_terminals(cx);
    }

    /// Drops the tabs that have nothing in them, with their windows, and
    /// shows another tab if the one in the panel is gone.
    fn tidy_terminals(&mut self, cx: &mut Context<Self>) {
        let before = self.terminals.tabs.iter().filter(|t| !t.away).position(|t| t.id == self.terminals.current).unwrap_or(0);
        for t in self.terminals.tabs.extract_if(.., |t| t.columns.is_empty()) {
            if let Some(window) = t.window {
                // Not at once: a click in that very window may have led here.
                cx.defer(move |cx| drop(window.update(cx, |_, window, _| window.remove_window())));
            }
        }
        let here: Vec<_> = self.terminals.tabs.iter().filter(|t| !t.away).map(|t| (t.id, t.active)).collect();
        if !here.iter().any(|(id, _)| *id == self.terminals.current) {
            let next = here.get(before.min(here.len().saturating_sub(1))).copied().unwrap_or((0, 0));
            self.terminals.current = next.0;
        }
        cx.notify();
    }

    fn show_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        self.terminals.current = id;
        self.terminals.grab = self.terminals.tabs.iter().find(|t| t.id == id).map(|t| t.active);
        cx.notify();
    }

    /// Moves the keyboard to the terminal that asked for it, if it is in this
    /// window: that of a tab, or the main one.
    pub fn grab_keyboard(&mut self, tab: Option<u64>, window: &mut Window, cx: &mut App) {
        let Some(id) = self.terminals.grab else { return };
        let Some(t) = self.terminals.tabs.iter().find(|t| t.pane(id).is_some()) else {
            self.terminals.grab = None;
            return;
        };
        let here = if t.away { tab == Some(t.id) } else { tab.is_none() };
        if here && let Some(pane) = t.pane(id) {
            let focus = pane.view.read(cx).focus.clone();
            window.focus(&focus, cx);
            self.terminals.grab = None;
        }
    }

    // ---- a window of its own

    fn detach_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(t) = self.terminals.tabs.iter_mut().find(|t| t.id == id && !t.away) else { return };
        t.away = true;
        let active = t.active;
        self.tidy_terminals(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(960.), px(600.)), cx)),
            window_min_size: Some(size(px(420.), px(240.))),
            ..TitleBar::window_options()
        };
        let app = cx.entity();
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title(&format!("Terminal - {}", crate::brand::NAME));
            // Closing the window puts the tab back, so nothing that runs is lost.
            let back = app.clone();
            window.on_window_should_close(cx, move |_, cx| {
                back.update(cx, |this, cx| this.attach_tab(id, cx));
                true
            });
            cx.new(|cx| TabWindow { tab: id, _changes: cx.observe(&app, |_, _, cx| cx.notify()), app })
        });
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            let _ = this.update(cx, |this, cx| {
                match (opened, this.terminals.tabs.iter_mut().find(|t| t.id == id)) {
                    (Ok((window, _)), Some(t)) => {
                        t.window = Some(window);
                        this.terminals.grab = Some(active);
                    }
                    // Everything in it was closed in the meantime.
                    (Ok((window, _)), None) => drop(window.update(cx, |_, window, _| window.remove_window())),
                    (Err(e), _) => {
                        this.attach_tab(id, cx);
                        this.say(format!("The window could not be opened: {e:#}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn attach_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(t) = self.terminals.tabs.iter_mut().find(|t| t.id == id) {
            (t.away, t.window) = (false, None);
            self.terminals.open = true;
            self.show_tab(id, cx);
        }
    }

    /// What the terminal in use is connected to, in the panel or in a tab's own window.
    fn files_of(&self, tab: &Tab) -> Option<Place> {
        match &tab.pane(tab.active)?.source {
            Source::PowerShell => None,
            Source::Vm(name) => Some(Place::Vm(name.clone())),
            Source::Ssh(id) => Some(Place::Far(id.clone())),
        }
    }

    pub fn terminal_place(&self) -> Option<Place> {
        let s = &self.terminals;
        self.files_of(s.tabs.iter().find(|t| s.open && t.id == s.current && !t.away)?)
    }

    /// Whose files show in windows of terminals.
    pub fn window_places(&self) -> Vec<Place> {
        self.terminals.tabs.iter().filter(|t| t.away && t.files).filter_map(|t| self.files_of(t)).collect()
    }

    pub fn close_terminal_windows(&mut self, cx: &mut Context<Self>) {
        for t in &mut self.terminals.tabs {
            t.away = false;
            if let Some(window) = t.window.take() {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        }
    }

    /// The button in the title bar.
    pub fn terminal_button(&self, cx: &mut Context<Self>) -> Button {
        let open = self.terminals.open;
        let label = if open { "Fold the terminals" } else { "Show the terminals" };
        Button::new("fold-terminals").icon(icon(&format!("{}-{}", self.settings.terminal_dock.icon(), if open { "close" } else { "open" }))).ghost().small().accessibility_label(label).tooltip(label).on_click(cx.listener(
            |this, _, _, cx| {
                this.terminals.open = !this.terminals.open;
                if this.terminals.open {
                    this.show_tab(this.terminals.current, cx);
                }
                cx.notify();
            },
        ))
    }

    /// Chooses the side that the terminals fold in from.
    fn dock_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (app, now) = (cx.entity(), self.settings.terminal_dock);
        Button::new("dock-terminals").icon(icon(now.icon())).ghost().small().accessibility_label("Dock the terminals").tooltip("Dock left, right, top or bottom").dropdown_menu(move |menu, _, _| {
            Dock::ALL.iter().fold(menu, |menu, &(dock, name, image)| {
                let app = app.clone();
                menu.item(PopupMenuItem::new(name).icon(icon(image)).checked(dock == now).on_click(move |_, _, cx| {
                    app.update(cx, |this, cx| {
                        this.settings.terminal_dock = dock;
                        this.save_settings(cx);
                        cx.notify();
                    })
                }))
            })
        })
    }

    fn terminal_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let app = cx.entity();
        let vms: Vec<_> = self.machines.iter().filter(|m| m.running && m.vm.name != LINUX && !self.locked(&m.vm.name)).map(|m| m.vm.name.clone()).collect();
        let servers: Vec<_> = self.settings.connections.iter().filter(|c| c.kind == crate::ssh::Kind::Ssh).map(|c| (c.id.clone(), c.name.clone())).collect();
        Button::new("new-terminal").icon(icon("plus")).ghost().small().accessibility_label("New terminal").tooltip("New terminal").dropdown_menu(move |menu, _, _| {
            let item = |label: &str, image: &str, f: Arc<dyn Fn(&mut Microman, &mut Window, &mut Context<Microman>)>| {
                let app = app.clone();
                PopupMenuItem::new(label.to_owned()).icon(icon(image)).on_click(move |_, window, cx| app.update(cx, |this, cx| f(this, window, cx)))
            };
            let mut menu = menu
                .item(item("PowerShell", "square-terminal", Arc::new(|this, _, cx| this.open_terminal(Source::PowerShell, true, cx))))
                .item(item("Linux", "terminal", Arc::new(|this, _, cx| this.open_linux(cx))));
            if !vms.is_empty() || !servers.is_empty() {
                menu = menu.separator();
            }
            for (id, name) in &servers {
                let id = id.clone();
                menu = menu.item(item(name, "server", Arc::new(move |this, window, cx| this.connect(&id, window, cx))));
            }
            for name in &vms {
                let vm = name.clone();
                menu = menu.item(item(name, "monitor", Arc::new(move |this, _, cx| this.open_vm_terminal(&vm, cx))));
            }
            menu
        })
    }

    fn source_name(&self, source: &Source) -> (String, &'static str) {
        match source {
            Source::PowerShell => ("PowerShell".to_owned(), "square-terminal"),
            Source::Ssh(id) => (self.connection_name(id), "server"),
            Source::Vm(name) => (name.clone(), if name == LINUX { "terminal" } else { "monitor" }),
        }
    }

    fn tab_name(&self, tab: &Tab) -> (String, &'static str) {
        let (name, image) = tab.pane(tab.active).map_or((String::new(), "square-terminal"), |p| self.source_name(&p.source));
        match tab.panes().count() {
            0 | 1 => (name, image),
            n => (format!("{name} and {} more", n - 1), "columns-2"),
        }
    }

    /// Splitting, letters and colours: the same in the panel and in a window.
    fn tab_tools(&self, tab: &Tab, app: &Entity<Self>, cx: &App) -> Div {
        let id = tab.id;
        let button = |name: &'static str, image: &'static str| Button::new(name).icon(icon(image)).ghost().small().accessibility_label(name).tooltip(name);
        let act = |f: fn(&mut Microman, u64, &mut Context<Microman>)| {
            let app = app.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| app.update(cx, |this, cx| f(this, id, cx))
        };
        let others: Vec<_> = std::iter::once(Source::PowerShell)
            .chain(self.machines.iter().map(|m| &m.vm.name).filter(|n| self.terminal_ready(n)).map(|n| Source::Vm(n.clone())))
            .map(|s| (self.source_name(&s), s))
            .collect();
        let (a, b) = (app.clone(), app.clone());
        let now = self.settings.terminal_theme.clone();
        let size = self.settings.terminal_size;
        let t = cx.theme();
        h_flex()
            .flex_none()
            .gap_0p5()
            .child(button("Split right (Ctrl+Shift+D)", "columns-2").on_click(act(|this, id, cx| this.split(id, None, false, cx))))
            .child(button("Split down (Ctrl+Shift+E)", "rows-2").on_click(act(|this, id, cx| this.split(id, None, true, cx))))
            .child(button("Split with another terminal", "chevron-down").dropdown_menu(move |menu, _, _| {
                others.iter().fold(menu, |menu, ((name, image), source)| {
                    [("right", false), ("below", true)].into_iter().fold(menu, |menu, (side, down)| {
                        let (app, source) = (a.clone(), source.clone());
                        let label = if down { format!("{name} {side}") } else { format!("{name} to the {side}") };
                        menu.item(PopupMenuItem::new(label).icon(icon(image)).on_click(move |_, _, cx| app.update(cx, |this, cx| this.split(id, Some(source.clone()), down, cx))))
                    })
                })
            }))
            .child(button("Smaller letters (Ctrl+-)", "minus").disabled(size <= *termtheme::SIZES.start()).on_click(act(|this, _, cx| this.terminal_size(this.settings.terminal_size - 1, cx))))
            .child(div().w(px(20.)).text_center().text_xs().text_color(t.muted_foreground).relative().children(seen(format!("Letters {size}"))).child(size.to_string()))
            .child(button("Larger letters (Ctrl++)", "plus").disabled(size >= *termtheme::SIZES.end()).on_click(act(|this, _, cx| this.terminal_size(this.settings.terminal_size + 1, cx))))
            .child(button("Terminal colours", "palette").dropdown_menu(move |menu, _, _| {
                std::iter::once(termtheme::SAME).chain(termtheme::THEMES.iter().map(|(n, _)| *n)).fold(menu, |menu, name| {
                    let app = b.clone();
                    menu.item(PopupMenuItem::new(name).checked(name == now).on_click(move |_, _, cx| app.update(cx, |this, cx| this.terminal_colors(name, cx))))
                })
            }))
    }

    fn pane(&self, tab: &Tab, pane: &Pane, app: &Entity<Self>, cx: &App) -> Div {
        let t = cx.theme().clone();
        let p = termtheme::palette(cx);
        let id = pane.id;
        let (name, _) = self.source_name(&pane.source);
        let several = tab.panes().count() > 1;
        // It goes on, but nobody sees it or types in it.
        if matches!(pane.source, Source::Ssh(_)) && self.has_store() && self.locked(crate::credentials::STORE) {
            return v_flex().size_full().child(self.lock_screen(app, crate::credentials::STORE, cx));
        }
        let ended = pane.view.read(cx).ended.clone();
        let (used, closed, again) = (app.clone(), app.clone(), app.clone());
        v_flex()
            .size_full()
            .relative()
            .bg(p.back)
            .when(several, |d| d.border_t_2().border_color(if tab.active == id { t.primary } else { p.back }))
            .capture_any_mouse_down(move |_, _, cx| {
                used.update(cx, |this, cx| {
                    if let Some(t) = this.terminals.tabs.iter_mut().find(|t| t.pane(id).is_some()).filter(|t| t.active != id) {
                        t.active = id;
                        cx.notify();
                    }
                });
            })
            .child(div().flex_1().min_h_0().px_3().py_2().child(pane.view.clone()))
            .when(several, |d| {
                d.child(div().absolute().top_1().right_1().child(
                    Button::new(("close-pane", id)).icon(icon("x")).xsmall().ghost().accessibility_label(format!("Close {name}, terminal {id}")).tooltip("Close this terminal (Ctrl+Shift+W)").on_click(move |_, _, cx| closed.update(cx, |this, cx| this.close_pane(id, cx))),
                ))
            })
            .children(ended.map(|why| {
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_3()
                    .text_sm()
                    .bg(t.background)
                    .border_t_1()
                    .border_color(t.border)
                    .child(div().flex_1().min_w_0().relative().children(seen(format!("Ended: {}", why.split(". ").next().unwrap_or_default()))).text_color(t.muted_foreground).child(if why.is_empty() { "Ended.".to_owned() } else { format!("Ended: {why}.") }))
                    .child(Button::new(("again", id)).label("Start again").icon(icon("rotate-cw")).small().on_click(move |_, _, cx| again.update(cx, |this, cx| this.start_again(id, cx))))
            }))
    }

    fn start_again(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(source) = self.terminals.tabs.iter().find_map(|t| t.pane(id)).map(|p| p.source.clone()) else { return };
        let Some(new) = self.new_pane(source, cx) else { return self.say("That terminal cannot be opened now", cx) };
        if let Some(t) = self.terminals.tabs.iter_mut().find(|t| t.pane(id).is_some())
            && let Some((column, row)) = place_of(&t.ids(), id)
        {
            t.active = new.id;
            t.columns[column][row] = new;
        }
        cx.notify();
    }

    /// All terminals of a tab.
    fn tab_body(&self, tab: &Tab, app: &Entity<Self>, cx: &App) -> AnyElement {
        if let [column] = &tab.columns[..] && let [pane] = &column[..] {
            return self.pane(tab, pane, app, cx).into_any_element();
        }
        // Sizes belong to one arrangement, so each has its own id.
        let shape = tab.columns.iter().map(|c| c.len().to_string()).collect::<Vec<_>>().join("-");
        let columns: Vec<_> = tab
            .columns
            .iter()
            .enumerate()
            .map(|(n, column)| {
                let rows: Vec<_> = column.iter().map(|p| resizable_panel().child(self.pane(tab, p, app, cx))).collect();
                resizable_panel().child(v_resizable(SharedString::from(format!("rows-{}-{shape}-{n}", tab.id))).children(rows))
            })
            .collect();
        h_resizable(SharedString::from(format!("columns-{}-{shape}", tab.id))).children(columns).into_any_element()
    }

    pub fn terminal_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let s = &self.terminals;
        if !s.open {
            return None;
        }
        let t = cx.theme().clone();
        let tabs = s.tabs.iter().filter(|t| !t.away).map(|tab| {
            let n = tab.id;
            let (name, image) = self.tab_name(tab);
            let on = n == s.current;
            h_flex()
                .id(("terminal-tab", n))
                .role(Role::Tab)
                .aria_label(name.clone())
                .relative()
                .children(seen(format!("Terminal tab {name}")))
                .h(px(28.))
                .pl_2p5()
                .pr_1()
                .gap_2()
                .text_sm()
                .rounded(t.radius)
                .cursor_pointer()
                .text_color(if on { t.foreground } else { t.muted_foreground })
                .when(on, |d| d.bg(t.sidebar_accent))
                .when(!on, |d| d.hover(|d| d.bg(t.list_hover)))
                .child(icon(image).size_4().text_color(if on { t.primary } else { t.muted_foreground }))
                .child(div().max_w(px(180.)).truncate().child(name.clone()))
                .child(Button::new(("close-terminal", n)).icon(icon("x")).xsmall().ghost().accessibility_label(format!("Close terminal {name}")).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_tab(n, cx);
                })))
                .on_click(cx.listener(move |this, _, _, cx| this.show_tab(n, cx)))
        });
        let tabs: Vec<_> = tabs.collect();
        let small = |name: &'static str, image: &'static str| Button::new(name).label(name).icon(icon(image)).small();
        let body = match (&s.waiting, s.tabs.iter().find(|t| t.id == s.current && !t.away)) {
            (Some(name), _) => {
                let what = self.machine(name).map_or("Getting Alpine".to_owned(), |m| if m.busy.is_empty() { m.state() } else { m.busy.clone() });
                let about = if name == LINUX { "A tiny Alpine VM. It is set up the first time." } else { "The terminal opens when it is ready." };
                v_flex().size_full().items_center().justify_center().gap_2().child(spinner::Spinner::new()).child(format!("{name}: {what}")).child(crate::note(about.into(), &t))
            }
            (None, None) => v_flex().size_full().items_center().justify_center().gap_3().child(crate::note("No terminal is open.".into(), &t)).child(
                h_flex()
                    .gap_2()
                    .child(small("Open PowerShell", "square-terminal").on_click(cx.listener(|this, _, _, cx| this.open_terminal(Source::PowerShell, true, cx))))
                    .child(small("Open Linux", "terminal").on_click(cx.listener(|this, _, _, cx| this.open_linux(cx)))),
            ),
            (None, Some(tab)) => div().size_full().child(self.tab_body(tab, &cx.entity(), cx)),
        };
        let shown = s.tabs.iter().find(|t| t.id == s.current && !t.away);
        let mut tools = shown.map(|tab| {
            let id = tab.id;
            let files = self.files_of(tab).map(|place| {
                let on = self.shows_files(&place);
                Button::new("terminal-files").icon(icon("folder-tree")).ghost().small().selected(on).accessibility_label("Files of the terminal").tooltip(if on { "Hide the files" } else { "Files" }).on_click(cx.listener(move |this, _, _, cx| this.toggle_files(&place, cx)))
            });
            self.tab_tools(tab, &cx.entity(), cx).children(files).child(
                Button::new("detach-terminal").icon(icon("square-arrow-out-up-right")).ghost().small().accessibility_label("Move to own window").tooltip("Move to own window").on_click(cx.listener(move |this, _, _, cx| this.detach_tab(id, cx))),
            )
        });
        let app = cx.entity();
        let dragging = s.dragging;
        let dock = self.settings.terminal_dock;
        let beside = dock.beside();
        // Follows the mouse also when it leaves the narrow handle.
        let follow = canvas(|_, _, _| {}, move |_, (), window, _| {
            let Some((from, size)) = dragging else { return };
            let done = app.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, _, window, cx| {
                let (at, room) = if beside { (e.position.x, window.viewport_size().width) } else { (e.position.y, window.viewport_size().height) };
                let size = dock.dragged(size, f32::from(at) - from, room.into());
                app.update(cx, |this, cx| {
                    *this.terminals.size(beside) = size;
                    cx.notify();
                });
            });
            window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                done.update(cx, |this, cx| {
                    this.terminals.dragging = None;
                    cx.notify();
                });
            });
        })
        .absolute()
        .size_0();
        let line = t.border;
        let row = || h_flex().flex_none().h(px(38.)).px_2().gap_1().border_b_1().border_color(line);
        let edge = div().id("terminal-size").absolute();
        let edge = if beside { edge.top_0().h_full().w(px(7.)).cursor_col_resize() } else { edge.left_0().w_full().h(px(7.)).cursor_row_resize() };
        let edge = match dock {
            Dock::Bottom => edge.top(px(-3.)),
            Dock::Top => edge.bottom(px(-3.)),
            Dock::Left => edge.right(px(-3.)),
            Dock::Right => edge.left(px(-3.)),
        };
        Some(
            v_flex()
                .flex_none()
                .map(|d| if beside { d.w(px(s.width)).h_full() } else { d.h(px(s.height)).w_full() })
                .relative()
                .bg(t.background)
                .map(|d| match dock {
                    Dock::Bottom => d.border_t_1(),
                    Dock::Top => d.border_b_1(),
                    Dock::Left => d.border_r_1(),
                    Dock::Right => d.border_l_1(),
                })
                .border_color(t.border)
                .child(follow)
                .child(
                    row()
                        .child(h_flex().id("terminal-tabs").min_w_0().gap_1().overflow_x_scroll().children(tabs))
                        .child(self.terminal_menu(cx))
                        .child(Button::new("new-powershell").label("PowerShell").icon(icon("plus")).outline().small().accessibility_label("New PowerShell").tooltip("New PowerShell on this PC").on_click(cx.listener(|this, _, _, cx| this.open_terminal(Source::PowerShell, true, cx))))
                        .child(div().flex_1())
                        .when(!beside, |d| d.children(tools.take()).child(self.dock_menu(cx))),
                )
                .when(beside, |d| d.child(row().justify_end().children(tools.take()).child(self.dock_menu(cx))))
                .child(div().flex_1().min_h_0().child(body))
                // Over the rest, so that the edge can be taken anywhere.
                .child(edge.on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    let at = if beside { e.position.x } else { e.position.y };
                    this.terminals.dragging = Some((at.into(), *this.terminals.size(beside)));
                    cx.stop_propagation();
                    cx.notify();
                }))),
        )
    }
}

/// A tab of terminals in a window of its own.
struct TabWindow {
    tab: u64,
    app: Entity<Microman>,
    _changes: Subscription,
}

impl Render for TabWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let id = self.tab;
        self.app.update(cx, |this, cx| this.grab_keyboard(Some(id), window, cx));
        let app = self.app.read(cx);
        let tab = app.terminals.tabs.iter().find(|t| t.id == id && t.away);
        let (name, _) = tab.map_or((String::new(), ""), |t| app.tab_name(t));
        let (tools, body) = (tab.map(|t| app.tab_tools(t, &self.app, cx)), tab.map(|t| app.tab_body(t, &self.app, cx)));
        let place = tab.and_then(|t| app.files_of(t));
        let open = tab.is_some_and(|t| t.files);
        window.set_window_title(&format!("{name} - {}", crate::brand::NAME));
        let side = place.clone().filter(|_| open).map(|p| self.app.update(cx, |this, cx| this.files_side(p, vec![], cx)));
        let back = self.app.clone();
        v_flex()
            .size_full()
            .bg(t.sidebar)
            .text_color(t.foreground)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .gap_3()
                        .child(div().max_w(px(260.)).truncate().font_weight(FontWeight::SEMIBOLD).child(name))
                        .children(tools)
                        .children(place.is_some().then(|| {
                            let app = self.app.clone();
                            Button::new("window-files").icon(icon("folder-tree")).ghost().small().accessibility_label("Files beside the terminal").tooltip("Files").on_click(move |_, _, cx| {
                                app.update(cx, |this, cx| {
                                    if let Some(t) = this.terminals.tabs.iter_mut().find(|t| t.id == id) {
                                        t.files = !t.files;
                                    }
                                    this.keep_files(cx);
                                    cx.notify();
                                })
                            })
                        }))
                        .child(Button::new("terminal-back").label("Put back").small().on_click(move |_, window, cx| {
                            back.update(cx, |this, cx| this.attach_tab(id, cx));
                            window.remove_window();
                        })),
                ),
            )
            .child(h_flex().flex_1().min_h_0().items_stretch().child(div().flex_1().min_w_0().h_full().children(body)).children(side))
    }
}

#[cfg(test)]
mod tests {
    use super::place_of;

    #[test]
    fn a_pane_is_found() {
        let ids = [vec![3], vec![5, 9]];
        assert_eq!((place_of(&ids, 3), place_of(&ids, 9), place_of(&ids, 4)), (Some((0, 0)), Some((1, 1)), None));
    }
}
