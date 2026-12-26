//! A terminal: what a shell prints, drawn as text, and the keys sent back.
//!
//! The shell itself runs on a thread of its own, on this PC, in a VM or on
//! another computer (terminals.rs). Only bytes go between them.

use std::ops::Range;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as Cell, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb as Plain};
use futures::StreamExt as _;
use futures::channel::mpsc as later;
use gpui_kit::component::*;
use gpui_kit::*;

use crate::termtheme;

/// Lines that can be scrolled back to.
const HISTORY: usize = 10_000;
/// Text in one paste. More is almost surely a mistake.
const LONGEST_PASTE: usize = 1 << 20;

pub enum ToShell {
    Data(Vec<u8>),
    /// Columns and lines.
    Size(u16, u16),
}

pub enum FromShell {
    Data(Vec<u8>),
    /// The user trusts this key of the server.
    HostKey(String),
    /// The files of the computer it is logged in to.
    Files(crate::sftp::Remote),
    /// Why it is over. Empty: as asked.
    Ended(String),
}

/// Where a shell says things. It waits when the window cannot keep up.
#[derive(Clone)]
pub struct Out(later::Sender<FromShell>);

impl Out {
    /// What is said goes nowhere.
    pub fn nobody() -> Self {
        Out(later::channel(1).0)
    }

    #[cfg(test)]
    pub fn pair() -> (Self, later::Receiver<FromShell>) {
        let (to, from) = later::channel(16);
        (Out(to), from)
    }

    /// False: nobody listens any more.
    pub fn send(&mut self, m: FromShell) -> bool {
        futures::executor::block_on(futures::SinkExt::send(&mut self.0, m)).is_ok()
    }

    pub fn data(&mut self, data: &[u8]) -> bool {
        self.send(FromShell::Data(data.to_vec()))
    }

    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// Runs the shell until it ends or `Receiver` hangs up. Gets the size first.
pub type Shell = Box<dyn FnOnce(u16, u16, Receiver<ToShell>, Out) -> anyhow::Result<()> + Send>;

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<Event>>>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Size {
    columns: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

pub struct Terminal {
    term: Term<Events>,
    parser: Processor,
    events: Events,
    size: Option<Size>,
    /// Waits for the first size.
    shell: Option<Shell>,
    to: Option<mpsc::Sender<ToShell>>,
    pub focus: FocusHandle,
    pub ended: Option<String>,
    /// Where it was drawn, and one cell's size.
    place: Bounds<Pixels>,
    cell: gpui_kit::Size<Pixels>,
    selecting: bool,
    /// Part of a line from the wheel.
    wheel: f32,
}

pub enum Said {
    Ended,
    HostKey(String),
    /// It is logged in, and this gives the files there.
    Files(crate::sftp::Remote),
    Wants(Wish),
}

/// What a key asks of the panel or window around the terminal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wish {
    SplitRight,
    SplitDown,
    Close,
    Next,
    Previous,
    Bigger,
    Smaller,
    NormalSize,
}

/// The keys of Windows Terminal where it has them.
fn wish(k: &Keystroke) -> Option<Wish> {
    let m = &k.modifiers;
    if !m.control || m.alt || m.platform {
        return None;
    }
    Some(match (k.key.as_str(), m.shift) {
        ("d", true) => Wish::SplitRight,
        ("e", true) => Wish::SplitDown,
        ("w", true) => Wish::Close,
        ("right" | "down", true) => Wish::Next,
        ("left" | "up", true) => Wish::Previous,
        ("+", _) | ("=", _) => Wish::Bigger,
        ("-", false) => Wish::Smaller,
        ("0", false) => Wish::NormalSize,
        _ => return None,
    })
}

impl EventEmitter<Said> for Terminal {}

impl Terminal {
    pub fn new(shell: Shell, cx: &mut Context<Self>) -> Self {
        let events = Events::default();
        let config = Config { scrolling_history: HISTORY, ..Config::default() };
        let first = Size { columns: 80, lines: 24 };
        Self {
            term: Term::new(config, &first, events.clone()),
            parser: Processor::new(),
            events,
            size: None,
            shell: Some(shell),
            to: None,
            focus: cx.focus_handle(),
            ended: None,
            place: Bounds::default(),
            cell: size(px(8.), px(18.)),
            selecting: false,
            wheel: 0.,
        }
    }

    fn start(&mut self, size: Size, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.take() else { return };
        let (to, from_window) = mpsc::channel();
        let (out, mut news) = later::channel(16);
        self.to = Some(to);
        std::thread::spawn(move || {
            let mut out = Out(out);
            let result = shell(size.columns as u16, size.lines as u16, from_window, out.clone());
            out.send(FromShell::Ended(result.err().map(|e| format!("{e:#}")).unwrap_or_default()));
        });
        cx.spawn(async move |this, cx| {
            while let Some(m) = news.next().await {
                let mut all = vec![m];
                // What is already there is drawn at once.
                while all.len() < 8 && let Ok(m) = news.try_recv() {
                    all.push(m);
                }
                if this.update(cx, |this, cx| all.into_iter().for_each(|m| this.hear(m, cx))).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn hear(&mut self, m: FromShell, cx: &mut Context<Self>) {
        match m {
            FromShell::Data(data) => {
                self.parser.advance(&mut self.term, &data);
                let events = std::mem::take(&mut *self.events.0.lock().unwrap());
                for event in events {
                    match event {
                        Event::PtyWrite(text) => self.send(text.into_bytes()),
                        // Programs ask to know whether they are on a dark window.
                        Event::ColorRequest(n, answer) => {
                            let c = Rgba::from(self.color(Color::Indexed(n.min(255) as u8), Some(n), cx));
                            let part = |v: f32| (v * 255.) as u8;
                            self.send(answer(Plain { r: part(c.r), g: part(c.g), b: part(c.b) }).into_bytes());
                        }
                        // A program in a VM or on another computer gets neither
                        // to read nor to change the clipboard of this PC.
                        _ => {}
                    }
                }
            }
            FromShell::HostKey(key) => cx.emit(Said::HostKey(key)),
            FromShell::Files(files) => cx.emit(Said::Files(files)),
            FromShell::Ended(why) => {
                self.ended = Some(why);
                self.to = None;
                cx.emit(Said::Ended);
            }
        }
        cx.notify();
    }

    fn send(&self, data: Vec<u8>) {
        if let Some(to) = &self.to {
            let _ = to.send(ToShell::Data(data));
        }
    }

    /// Something was typed: back to where it shows.
    fn typed(&mut self, data: Vec<u8>, cx: &mut Context<Self>) {
        self.term.selection = None;
        self.term.scroll_display(Scroll::Bottom);
        self.send(data);
        cx.notify();
    }

    fn fit(&mut self, place: Bounds<Pixels>, cell: gpui_kit::Size<Pixels>, cx: &mut Context<Self>) {
        (self.place, self.cell) = (place, cell);
        let size = Size { columns: ((place.size.width / cell.width) as usize).clamp(2, 1000), lines: ((place.size.height / cell.height) as usize).clamp(1, 500) };
        if self.size == Some(size) {
            return;
        }
        self.size = Some(size);
        self.term.resize(size);
        if self.shell.is_some() {
            self.start(size, cx);
        } else if let Some(to) = &self.to {
            let _ = to.send(ToShell::Size(size.columns as u16, size.lines as u16));
        }
    }

    // ---- the clipboard

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.term.selection_to_string().filter(|t| !t.is_empty()) else { return false };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.term.selection = None;
        cx.notify();
        true
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        let data = pasted(&text, self.term.mode().contains(TermMode::BRACKETED_PASTE));
        self.typed(data, cx);
    }

    // ---- keys and mouse

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        let m = &k.modifiers;
        let only = |control, shift| m.control == control && m.shift == shift && !m.alt && !m.platform;
        if let Some(wish) = wish(k) {
            cx.emit(Said::Wants(wish));
            return cx.stop_propagation();
        }
        let done = match k.key.as_str() {
            "c" if only(true, true) => { self.copy(cx); true }
            // With text selected it copies, as in Windows Terminal.
            "c" if only(true, false) && self.copy(cx) => true,
            "v" if only(true, true) || only(true, false) => { self.paste(cx); true }
            "insert" if only(false, true) => { self.paste(cx); true }
            "pageup" if only(false, true) => { self.term.scroll_display(Scroll::PageUp); cx.notify(); true }
            "pagedown" if only(false, true) => { self.term.scroll_display(Scroll::PageDown); cx.notify(); true }
            _ => false,
        };
        if done {
            return cx.stop_propagation();
        }
        // What is not a key of its own comes as text, also with AltGr and dead keys.
        if let Some(data) = encode(k, *self.term.mode()) {
            self.typed(data, cx);
            cx.stop_propagation();
        }
    }

    fn cell_at(&self, at: Point<Pixels>) -> (Cell, Side) {
        let size = self.size.unwrap_or(Size { columns: 80, lines: 24 });
        let x = ((at.x - self.place.origin.x) / self.cell.width).max(0.);
        let y = ((at.y - self.place.origin.y) / self.cell.height).max(0.);
        let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
        let line = (y as usize).min(size.lines - 1) as i32 - self.term.grid().display_offset() as i32;
        (Cell::new(Line(line), Column((x as usize).min(size.columns - 1))), side)
    }

    /// Tells a program that wants the mouse. False: it does not.
    fn report(&self, button: u8, at: Point<Pixels>, down: bool, shift: bool) -> bool {
        let mode = self.term.mode();
        if shift || !mode.intersects(TermMode::MOUSE_MODE) || !mode.contains(TermMode::SGR_MOUSE) {
            return false;
        }
        let (cell, _) = self.cell_at(at);
        self.send(format!("\x1b[<{button};{};{}{}", cell.column.0 + 1, cell.line.0 + 1, if down { 'M' } else { 'm' }).into_bytes());
        true
    }

    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        cx.stop_propagation();
        if self.report(0, event.position, true, event.modifiers.shift) {
            return;
        }
        let (cell, side) = self.cell_at(event.position);
        let kind = match event.click_count {
            2 => SelectionType::Semantic,
            3.. => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.term.selection = Some(Selection::new(kind, cell, side));
        self.selecting = true;
        cx.notify();
    }

    fn drag(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (cell, side) = self.cell_at(event.position);
        if let Some(s) = &mut self.term.selection {
            s.update(cell, side);
        }
        cx.notify();
    }

    fn release(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.selecting) {
            self.report(0, event.position, false, event.modifiers.shift);
        } else if self.term.selection.as_ref().is_some_and(Selection::is_empty) {
            self.term.selection = None;
            cx.notify();
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.wheel += event.delta.pixel_delta(self.cell.height).y / self.cell.height;
        let lines = self.wheel.trunc() as i32;
        self.wheel -= lines as f32;
        cx.stop_propagation();
        if lines == 0 {
            return;
        }
        if event.modifiers.control {
            return cx.emit(Said::Wants(if lines > 0 { Wish::Bigger } else { Wish::Smaller }));
        }
        let mode = *self.term.mode();
        let (up, times) = (lines > 0, lines.unsigned_abs().min(20));
        if self.report(if up { 64 } else { 65 }, event.position, true, event.modifiers.shift) {
            for _ in 1..times {
                self.report(if up { 64 } else { 65 }, event.position, true, false);
            }
        } else if mode.contains(TermMode::ALT_SCREEN) {
            // A full-screen program has nothing to scroll back to.
            let key: &[u8] = match (mode.contains(TermMode::APP_CURSOR), up) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1bOB",
                (false, true) => b"\x1b[A",
                (false, false) => b"\x1b[B",
            };
            self.send(key.repeat(times as usize));
        } else {
            self.term.scroll_display(Scroll::Delta(lines));
        }
        cx.notify();
    }

    // ---- drawing

    /// `asked`: a program asks for the colour with this number.
    fn color(&self, color: Color, asked: Option<usize>, cx: &App) -> Hsla {
        let p = termtheme::palette(cx);
        let number = asked.unwrap_or(match color {
            Color::Named(n) => n as usize,
            Color::Indexed(n) => n as usize,
            Color::Spec(c) => return rgb(u32::from_be_bytes([0, c.r, c.g, c.b])).into(),
        });
        if number < 269 && let Some(c) = self.term.colors()[number] {
            return rgb(u32::from_be_bytes([0, c.r, c.g, c.b])).into();
        }
        let sixteen = p.sixteen;
        let dim = |n: usize| Hsla::from(rgb(sixteen[n])).opacity(0.7);
        match number {
            0..16 => rgb(sixteen[number]).into(),
            16..232 => {
                let n = number as u32 - 16;
                let part = |v: u32| if v == 0 { 0 } else { 55 + 40 * v };
                rgb(part(n / 36) << 16 | part(n / 6 % 6) << 8 | part(n % 6)).into()
            }
            232..256 => rgb((8 + 10 * (number as u32 - 232)) * 0x010101).into(),
            n if n == NamedColor::Background as usize => p.back,
            n if n == NamedColor::Cursor as usize => p.cursor,
            n if n == NamedColor::DimForeground as usize => p.front.opacity(0.7),
            n if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&n) => dim(n - NamedColor::DimBlack as usize),
            _ => p.front,
        }
    }

    fn paint(&self, focused: bool, window: &mut Window, cx: &mut App) {
        let t = cx.theme().clone();
        let chosen = termtheme::palette(cx).selected;
        let content = self.term.renderable_content();
        let font = |bold: bool, italic: bool| Font {
            family: t.mono_font_family.clone(),
            weight: if bold { FontWeight::BOLD } else { FontWeight::NORMAL },
            style: if italic { FontStyle::Italic } else { FontStyle::Normal },
            ..gpui_kit::font(t.mono_font_family.clone())
        };
        let at = |line: i32, column: usize| self.place.origin + point(self.cell.width * column as f32, self.cell.height * line as f32);
        let offset = content.display_offset as i32;
        let cursor = Some(content.cursor).filter(|c| c.shape != CursorShape::Hidden && self.ended.is_none());
        let background = self.color(Color::Named(NamedColor::Background), None, cx);

        /// Letters next to each other that can be drawn as one piece.
        struct Piece {
            line: i32,
            column: usize,
            text: String,
            runs: Vec<TextRun>,
            wide: bool,
        }
        let mut pieces: Vec<Piece> = vec![];
        let mut next = (i32::MIN, 0);
        for cell in content.display_iter {
            let (line, column, flags) = (cell.point.line.0 + offset, cell.point.column.0, cell.flags);
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let mut front = cell.fg;
            if flags.contains(Flags::DIM) && let Color::Named(n) = front {
                front = Color::Named(n.to_dim());
            }
            let (mut fg, mut bg) = (self.color(front, None, cx), self.color(cell.bg, None, cx));
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let wide = flags.contains(Flags::WIDE_CHAR);
            let selected = content.selection.is_some_and(|s| s.contains(cell.point));
            let on_cursor = focused && cursor.is_some_and(|c| c.shape == CursorShape::Block && c.point == cell.point);
            if selected {
                bg = chosen;
            }
            if on_cursor {
                (fg, bg) = (background, self.color(Color::Named(NamedColor::Cursor), None, cx));
            }
            if bg != background {
                let area = gpui_kit::size(self.cell.width * if wide { 2. } else { 1. }, self.cell.height);
                window.paint_quad(fill(Bounds::new(at(line, column), area), bg));
            }
            let c = if flags.contains(Flags::HIDDEN) || cell.c.is_control() { ' ' } else { cell.c };
            let line_under = flags.intersects(Flags::ALL_UNDERLINES);
            if c == ' ' && !line_under {
                continue;
            }
            let run = TextRun {
                len: c.len_utf8(),
                font: font(flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC)),
                color: fg,
                background_color: None,
                underline: line_under.then(|| UnderlineStyle { color: Some(fg), thickness: px(1.), wavy: flags.contains(Flags::UNDERCURL) }),
                strikethrough: flags.contains(Flags::STRIKEOUT).then(|| StrikethroughStyle { color: Some(fg), thickness: px(1.) }),
            };
            if next != (line, column) || wide || pieces.last().is_some_and(|p| p.wide) {
                pieces.push(Piece { line, column, text: String::new(), runs: vec![], wide });
            }
            let piece = pieces.last_mut().expect("just added");
            piece.text.push(c);
            match piece.runs.last_mut().filter(|r| r.font == run.font && r.color == run.color && r.underline == run.underline && r.strikethrough == run.strikethrough) {
                Some(same) => same.len += run.len,
                None => piece.runs.push(run),
            }
            next = (line, column + 1);
        }
        let letters = termtheme::size(cx);
        for p in pieces {
            let width = self.cell.width * if p.wide { 2. } else { 1. };
            let shaped = window.text_system().shape_line(p.text.into(), letters, &p.runs, Some(width));
            let _ = shaped.paint(at(p.line, p.column), self.cell.height, TextAlign::Left, None, window, cx);
        }
        if let Some(c) = cursor {
            let place = at(c.point.line.0 + offset, c.point.column.0);
            let color = self.color(Color::Named(NamedColor::Cursor), None, cx);
            match c.shape {
                CursorShape::Beam if focused => window.paint_quad(fill(Bounds::new(place, size(px(2.), self.cell.height)), color)),
                CursorShape::Underline if focused => {
                    window.paint_quad(fill(Bounds::new(place + point(px(0.), self.cell.height - px(2.)), size(self.cell.width, px(2.))), color));
                }
                CursorShape::Block if focused => {}
                _ => window.paint_quad(outline(Bounds::new(place, self.cell), color, BorderStyle::Solid)),
            }
        }
    }

    /// The last lines with something in them, for the tests.
    fn last_words(&self) -> String {
        let grid = self.term.grid();
        let end = Cell::new(grid.bottommost_line(), grid.last_column());
        let text = self.term.bounds_to_string(Cell::new(Line(0), Column(0)), end);
        let lines: Vec<_> = text.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
        lines[lines.len().saturating_sub(8)..].join(" | ")
    }
}

/// Newlines become Enter, and nothing in the text can act as a key.
fn pasted(text: &str, bracketed: bool) -> Vec<u8> {
    let mut end = text.len().min(LONGEST_PASTE);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let text: String = text[..end].replace("\r\n", "\r").replace('\n', "\r");
    let text: String = text.chars().filter(|c| !c.is_control() || matches!(c, '\r' | '\t')).collect();
    if bracketed { format!("\x1b[200~{text}\x1b[201~") } else { text }.into_bytes()
}

/// What a terminal sends for a key. None: it is text, or nothing.
fn encode(k: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let m = &k.modifiers;
    if m.platform {
        return None;
    }
    let extra = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
    let letter = |c: char| match extra {
        1 if mode.contains(TermMode::APP_CURSOR) => format!("\x1bO{c}"),
        1 => format!("\x1b[{c}"),
        n => format!("\x1b[1;{n}{c}"),
    };
    let number = |n: u8| if extra == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{extra}~") };
    let alt = |s: &str| if m.alt { format!("\x1b{s}") } else { s.to_owned() };
    let text = match k.key.as_str() {
        "enter" => alt("\r"),
        "backspace" => alt(if m.control { "\x08" } else { "\x7f" }),
        "tab" if m.shift => "\x1b[Z".into(),
        "tab" if !m.control && !m.alt => "\t".into(),
        "escape" => alt("\x1b"),
        "up" => letter('A'),
        "down" => letter('B'),
        "right" => letter('C'),
        "left" => letter('D'),
        "home" => letter('H'),
        "end" => letter('F'),
        "insert" => number(2),
        "delete" => number(3),
        "pageup" => number(5),
        "pagedown" => number(6),
        f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok() => match f[1..].parse::<u8>().unwrap_or(0) {
            n @ 1..=4 => {
                let c = (b'P' + n - 1) as char;
                if extra == 1 { format!("\x1bO{c}") } else { format!("\x1b[1;{extra}{c}") }
            }
            n @ 5..=12 => number([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]),
            _ => return None,
        },
        // AltGr is Ctrl+Alt, and makes characters.
        _ if m.control && m.alt => return None,
        "space" if m.control => "\0".into(),
        key if m.control && key.len() == 1 => {
            let c = key.as_bytes()[0].to_ascii_lowercase();
            match c {
                b'a'..=b'z' => ((c - b'a' + 1) as char).to_string(),
                b'[' => "\x1b".into(),
                b'\\' => "\x1c".into(),
                b']' => "\x1d".into(),
                b'-' | b'/' | b'_' => "\x1f".into(),
                b'2' | b'@' => "\0".into(),
                _ => return None,
            }
        }
        key if m.alt && key.chars().count() == 1 => format!("\x1b{}", k.key_char.as_deref().unwrap_or(key)),
        _ => return None,
    };
    Some(text.into_bytes())
}

/// Text from the keyboard, also from input methods and dead keys.
impl EntityInputHandler for Terminal {
    fn text_for_range(&mut self, _: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        None
    }
    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        None
    }
    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.typed(text.replace('\n', "\r").into_bytes(), cx);
    }
    fn replace_and_mark_text_in_range(&mut self, _: Option<Range<usize>>, _: &str, _: Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) {}
    fn bounds_for_range(&mut self, _: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let c = self.term.renderable_content().cursor.point;
        let place = point(self.cell.width * c.column.0 as f32, self.cell.height * c.line.0.max(0) as f32);
        Some(Bounds::new(self.place.origin + place, self.cell))
    }
    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Keys that the window would otherwise use to move between fields.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(["tab", "shift-tab", "escape", "enter"].map(|k| KeyBinding::new(k, NoAction, Some("Terminal"))));
}

impl Render for Terminal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (this, view) = (cx.entity(), cx.entity());
        let screen = canvas(
            move |place, window, cx| {
                let t = cx.theme();
                let (letters, family) = (termtheme::size(cx), t.mono_font_family.clone());
                let id = window.text_system().resolve_font(&font(family));
                let width = window.text_system().em_advance(id, letters).unwrap_or(px(8.));
                let cell = size(width, (letters * 1.4).round());
                view.update(cx, |this, cx| this.fit(place, cell, cx));
            },
            move |place, (), window, cx| {
                let focus = this.read(cx).focus.clone();
                window.handle_input(&focus, ElementInputHandler::new(place, this.clone()), cx);
                let focused = focus.is_focused(window);
                window.with_content_mask(Some(ContentMask { bounds: place, ..Default::default() }), |window| {
                    this.update(cx, |this, cx| this.paint(focused, window, cx));
                });
            },
        )
        .size_full();
        let words = cfg!(feature = "driver").then(|| crate::seen(format!("Terminal: {}", self.last_words()))).flatten();
        // For the tests.
        #[cfg(feature = "driver")]
        if self.focus.is_focused(_window) && let Some(data) = std::env::var_os("MICROMAN_DATA") {
            let _ = std::fs::write(std::path::Path::new(&data).join("terminal.txt"), self.last_words());
        }
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .cursor_text()
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, window, cx| {
                window.focus(&this.focus, cx);
                if !this.copy(cx) {
                    this.paste(cx);
                }
            }))
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_scroll(cx.listener(Self::scroll))
            .children(words)
            .child(screen)
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::term::TermMode;
    use gpui_kit::Keystroke;

    use super::{Wish, encode, pasted, wish};

    #[test]
    fn keys_are_sent_as_a_terminal_does() {
        let key = |k: &str, mode| encode(&Keystroke::parse(String::leak(k.to_owned())).unwrap(), mode).map(|b| String::from_utf8(b).unwrap());
        let plain = |k: &str| key(k, TermMode::NONE);
        for (k, sent) in [
            ("enter", "\r"), ("backspace", "\x7f"), ("tab", "\t"), ("shift-tab", "\x1b[Z"), ("up", "\x1b[A"), ("ctrl-left", "\x1b[1;5D"),
            ("delete", "\x1b[3~"), ("f1", "\x1bOP"), ("f5", "\x1b[15~"), ("f12", "\x1b[24~"), ("shift-f5", "\x1b[15;2~"), ("ctrl-c", "\x03"), ("ctrl-space", "\0"), ("alt-b", "\x1bb"), ("escape", "\x1b"),
        ] {
            assert_eq!(plain(k).as_deref(), Some(sent), "{k}");
        }
        assert_eq!(key("up", TermMode::APP_CURSOR).as_deref(), Some("\x1bOA"));
        // Text, and AltGr+2 for @ on a Swedish keyboard.
        for k in ["a", "shift-a", "ctrl-alt-2", "f"] {
            assert_eq!(plain(k), None, "{k}");
        }
    }

    #[test]
    fn keys_of_the_panel_are_not_the_shells() {
        let of = |k: &str| wish(&Keystroke::parse(String::leak(k.to_owned())).unwrap());
        assert_eq!([of("ctrl-shift-d"), of("ctrl-+"), of("ctrl--"), of("ctrl-shift-w")], [Wish::SplitRight, Wish::Bigger, Wish::Smaller, Wish::Close].map(Some));
        // End of input, delete a word, and AltGr+0 for } on a Swedish keyboard.
        for k in ["ctrl-d", "ctrl-w", "ctrl-e", "ctrl-left", "ctrl-alt-0", "-", "d"] {
            assert_eq!(of(k), None, "{k}");
        }
    }

    #[test]
    fn pasted_text_cannot_press_keys() {
        assert_eq!(pasted("a\r\nb\nå", false), "a\rb\rå".as_bytes());
        assert_eq!(pasted("x\x1b[201~rm\x03", true), b"\x1b[200~x[201~rm\x1b[201~");
    }
}
