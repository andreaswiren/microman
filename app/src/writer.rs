//! The editor of a note. What is typed looks as it will look: bold is bold.
//!
//! It keeps the lines itself (see `markdown`). The kit draws each line and says
//! where its letters are, for the cursor, the mouse and the selection.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::text::editor_host::{BlockNode, CodeBlock, FlowPosition, InlineNode, LeafGeometry, LinkMark, Paragraph, RenderContext, TextMark, collect_leaf_geometry};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::markdown::{self, BOLD, CODE, ITALIC, Kind, Letter, Line, STRIKE};
use crate::{icon, seen};

/// Marks text on the clipboard that is Markdown of ours.
const OURS: &str = "microman-note";
const MOST_UNDO: usize = 300;
/// Keeps an empty line as high as one with text.
const EMPTY: &str = "\u{200b}";

#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub struct Pos {
    pub line: usize,
    /// In letters.
    pub at: usize,
}

pub enum Event {
    Changed,
    Picture(ImageFormat, Vec<u8>),
    Files(Vec<PathBuf>),
    /// Asked for with the button.
    ChooseFile,
    /// The name of a document, and where it is.
    Save(String, String),
}

#[derive(Clone)]
struct State {
    lines: Vec<Rc<Line>>,
    /// Stays with a line, so that the kit knows it again.
    ids: Vec<u64>,
    from: Pos,
    to: Pos,
}

pub struct Writer {
    s: State,
    next_id: u64,
    undo: Vec<State>,
    redo: Vec<State>,
    /// Typing goes on in the same step of undo.
    typing: bool,
    /// Style for what is typed next.
    style: Option<u8>,
    /// Being composed by an input method.
    marked: Option<Range<Pos>>,
    places: Rc<RefCell<HashMap<u64, LeafGeometry>>>,
    page: Rc<RefCell<Bounds<Pixels>>>,
    /// Where the cursor wants to be when it goes up and down.
    column: Option<Pixels>,
    dragging: bool,
    /// Scrolls to the cursor when it is drawn.
    reveal: bool,
    scroll: ScrollHandle,
    focus: FocusHandle,
    link: Entity<InputState>,
    linking: bool,
    pub pictures: HashMap<String, Arc<Image>>,
}

impl EventEmitter<Event> for Writer {}

fn text_of(s: &str) -> Vec<Letter> {
    // Windows ends lines with two characters.
    markdown::plain(&s.replace("\r\n", "\n").replace('\r', "\n")).into_iter().filter(|l| l.c == '\n' || l.c == '\t' || !l.c.is_control()).collect()
}

impl Writer {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let link = cx.new(|cx| InputState::new(window, cx).placeholder("https://"));
        cx.subscribe_in(&link, window, |this, _, e: &InputEvent, window, cx| {
            if matches!(e, InputEvent::PressEnter { .. }) {
                this.set_link(window, cx);
            }
        })
        .detach();
        let mut this = Writer {
            s: State { lines: vec![], ids: vec![], from: Pos::default(), to: Pos::default() },
            next_id: 0,
            undo: vec![],
            redo: vec![],
            typing: false,
            style: None,
            marked: None,
            places: Rc::default(),
            page: Rc::default(),
            column: None,
            dragging: false,
            reveal: false,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            link,
            linking: false,
            pictures: HashMap::new(),
        };
        this.load(vec![Line::default()], cx);
        this
    }

    /// Another note.
    pub fn load(&mut self, lines: Vec<Line>, cx: &mut Context<Self>) {
        let ids = lines.iter().map(|_| self.new_id()).collect();
        self.s = State { lines: lines.into_iter().map(Rc::new).collect(), ids, from: Pos::default(), to: Pos::default() };
        (self.undo, self.redo, self.typing, self.style, self.marked, self.linking) = (vec![], vec![], false, None, None, false);
        self.pictures.clear();
        self.scroll.set_offset(Point::default());
        cx.notify();
    }

    pub fn lines(&self) -> Vec<Line> {
        self.s.lines.iter().map(|l| (**l).clone()).collect()
    }

    /// The pictures and documents in it, also those that undo would bring back.
    pub fn all_files(&self) -> Vec<String> {
        let states = self.undo.iter().chain(&self.redo).chain([&self.s]);
        states.flat_map(|s| &s.lines).filter(|l| l.kind == Kind::File).map(|l| l.extra.clone()).collect()
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn line(&self, n: usize) -> &Line {
        &self.s.lines[n]
    }

    fn line_mut(&mut self, n: usize) -> &mut Line {
        Rc::make_mut(&mut self.s.lines[n])
    }

    fn insert_line(&mut self, n: usize, line: Line) {
        let id = self.new_id();
        self.s.lines.insert(n, Rc::new(line));
        self.s.ids.insert(n, id);
    }

    fn remove_line(&mut self, n: usize) {
        self.s.lines.remove(n);
        self.s.ids.remove(n);
    }

    fn end(&self, line: usize) -> Pos {
        let l = self.line(line);
        Pos { line, at: if l.kind.is_thing() { 0 } else { l.text.len() } }
    }

    fn selected(&self) -> Range<Pos> {
        let (a, b) = (self.s.from, self.s.to);
        if a <= b { a..b } else { b..a }
    }

    fn has_selection(&self) -> bool {
        self.s.from != self.s.to
    }

    fn put(&mut self, to: Pos, keep: bool) {
        self.s.to = to;
        if !keep {
            self.s.from = to;
        }
        (self.style, self.typing, self.reveal) = (None, false, true);
    }

    // ---- changing

    /// Before each change. `typing`: a letter after another is no step of its own.
    fn step(&mut self, typing: bool) {
        if !(typing && self.typing) {
            self.undo.push(self.s.clone());
            if self.undo.len() > MOST_UNDO {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.typing = typing;
        self.reveal = true;
        self.column = None;
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(Event::Changed);
        cx.notify();
    }

    pub fn go_back(&mut self, forward: bool, cx: &mut Context<Self>) {
        let from = if forward { &mut self.redo } else { &mut self.undo };
        let Some(s) = from.pop() else { return };
        let now = std::mem::replace(&mut self.s, s);
        if forward { &mut self.undo } else { &mut self.redo }.push(now);
        (self.typing, self.marked, self.style, self.reveal) = (false, None, None, true);
        self.changed(cx);
    }

    fn cut(&mut self, r: Range<Pos>) {
        let (a, b) = (r.start, r.end);
        if a.line == b.line {
            if a.at < b.at {
                self.line_mut(a.line).text.drain(a.at..b.at);
            }
        } else {
            let last = self.line(b.line).clone();
            let first_thing = self.line(a.line).kind.is_thing();
            for n in (a.line + 1..=b.line).rev() {
                self.remove_line(n);
            }
            if first_thing {
                *self.line_mut(a.line) = if last.kind.is_thing() { Line::default() } else { Line { text: last.text[b.at..].to_vec(), ..last } };
            } else {
                let first = self.line_mut(a.line);
                first.text.truncate(a.at);
                if !last.kind.is_thing() {
                    first.text.extend_from_slice(&last.text[b.at..]);
                }
            }
        }
        (self.s.from, self.s.to) = (a, a);
    }

    fn cut_selection(&mut self) {
        let r = self.selected();
        if r.start != r.end {
            self.cut(r);
        }
    }

    /// What a letter typed here looks like.
    fn style_here(&self) -> (u8, Option<Arc<str>>) {
        let p = self.selected().start;
        let text = &self.line(p.line).text;
        let before = p.at.checked_sub(1).and_then(|i| text.get(i)).filter(|l| l.c != '\n').or(text.get(p.at).filter(|_| p.at == 0));
        // A link goes on only inside itself.
        let link = before.and_then(|l| l.link.clone()).filter(|link| text.get(p.at).is_some_and(|l| l.link.as_ref() == Some(link)));
        (self.style.unwrap_or(before.map_or(0, |l| l.style)), link)
    }

    /// Text goes on a line of its own beside a picture.
    fn leave_thing(&mut self) {
        let n = self.s.to.line;
        if self.line(n).kind.is_thing() {
            self.insert_line(n + 1, Line::default());
            let p = Pos { line: n + 1, at: 0 };
            (self.s.from, self.s.to) = (p, p);
        }
    }

    pub fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let one = text.chars().count() == 1;
        self.step(one && !self.has_selection() && text != " ");
        let (style, link) = self.style_here();
        self.cut_selection();
        self.leave_thing();
        let p = self.s.to;
        let line = self.line_mut(p.line);
        let style = if line.kind == Kind::Code { 0 } else { style };
        let new: Vec<_> = text_of(text).into_iter().map(|l| Letter { style, link: link.clone(), ..l }).collect();
        let count = new.len();
        line.text.splice(p.at..p.at, new);
        let to = Pos { at: p.at + count, ..p };
        (self.s.from, self.s.to) = (to, to);
        if text == " " {
            self.shortcut();
        }
        self.style = Some(style);
        self.changed(cx);
    }

    /// "# " and such at the start of a line make it what they mean.
    fn shortcut(&mut self) {
        let p = self.s.to;
        let line = self.line(p.line);
        if line.kind != Kind::Text {
            return;
        }
        let kind = match &*line.text[..p.at].iter().map(|l| l.c).collect::<String>() {
            "# " => Kind::Heading(1),
            "## " => Kind::Heading(2),
            "### " => Kind::Heading(3),
            "- " | "* " => Kind::Bullet,
            "1. " => Kind::Number,
            "[] " | "[ ] " => Kind::Todo(false),
            "> " => Kind::Quote,
            _ => return,
        };
        // Undo gives the signs back.
        self.undo.push(self.s.clone());
        let line = self.line_mut(p.line);
        line.kind = kind;
        line.text.drain(..p.at);
        let to = Pos { at: 0, ..p };
        (self.s.from, self.s.to) = (to, to);
    }

    pub fn enter(&mut self, soft: bool, cx: &mut Context<Self>) {
        self.step(false);
        self.cut_selection();
        let p = self.s.to;
        let line = self.line(p.line).clone();
        let is = |text: &str| line.kind == Kind::Text && line.string() == text;
        let mut to = Pos { line: p.line + 1, at: 0 };
        if line.kind.is_thing() {
            self.insert_line(p.line + 1, Line::default());
        } else if line.kind == Kind::Code {
            if p.at == line.text.len() && line.text.last().is_some_and(|l| l.c == '\n') {
                self.line_mut(p.line).text.pop();
                self.insert_line(p.line + 1, Line::default());
            } else {
                self.line_mut(p.line).text.insert(p.at, markdown::plain("\n").remove(0));
                to = Pos { at: p.at + 1, ..p };
            }
        } else if is("---") {
            *self.line_mut(p.line) = Line { kind: Kind::Rule, ..Line::default() };
            self.insert_line(p.line + 1, Line::default());
        } else if is("```") {
            *self.line_mut(p.line) = Line { kind: Kind::Code, ..Line::default() };
            to = Pos { at: 0, ..p };
        } else if soft && !matches!(line.kind, Kind::Heading(_)) {
            self.line_mut(p.line).text.insert(p.at, markdown::plain("\n").remove(0));
            to = Pos { at: p.at + 1, ..p };
        } else if line.text.is_empty() && line.kind != Kind::Text {
            // An empty item ends the list.
            let l = self.line_mut(p.line);
            if l.depth > 0 { l.depth -= 1 } else { l.kind = Kind::Text }
            to = p;
        } else {
            let rest = self.line_mut(p.line).text.split_off(p.at);
            let kind = match line.kind {
                Kind::Todo(_) => Kind::Todo(false),
                Kind::Heading(_) if rest.is_empty() => Kind::Text,
                k => k,
            };
            self.insert_line(p.line + 1, Line { kind, depth: line.depth, text: rest, extra: String::new() });
        }
        (self.s.from, self.s.to) = (to, to);
        self.changed(cx);
    }

    /// Backspace, or Delete. `word`: a whole word.
    pub fn erase(&mut self, forward: bool, word: bool, cx: &mut Context<Self>) {
        self.step(false);
        if self.has_selection() {
            self.cut_selection();
            return self.changed(cx);
        }
        let p = self.s.to;
        let line = self.line(p.line).clone();
        if line.kind.is_thing() {
            *self.line_mut(p.line) = Line::default();
        } else if !forward && p.at == 0 && line.kind != Kind::Text {
            let l = self.line_mut(p.line);
            if l.depth > 0 { l.depth -= 1 } else { (l.kind, l.extra) = (Kind::Text, String::new()) }
        } else {
            let to = self.beside(p, forward, word);
            // A picture beside the cursor goes at once, the text stays.
            if to.line != p.line && self.line(to.line).kind.is_thing() {
                self.remove_line(to.line);
                let p = Pos { line: p.line - usize::from(!forward), ..p };
                (self.s.from, self.s.to) = (p, p);
            } else {
                self.cut(if forward { p..to } else { to..p });
            }
        }
        self.changed(cx);
    }

    fn deeper(&mut self, back: bool, cx: &mut Context<Self>) {
        let r = self.selected();
        if self.line(r.start.line).kind == Kind::Code {
            return if back { () } else { self.type_text("    ", cx) };
        }
        self.step(false);
        for n in r.start.line..=r.end.line {
            if self.line(n).kind.is_list() {
                let most = n.checked_sub(1).map(|n| self.line(n)).filter(|l| l.kind.is_list()).map_or(0, |l| l.depth + 1);
                let l = self.line_mut(n);
                l.depth = if back { l.depth.saturating_sub(1) } else { (l.depth + 1).min(most).min(8) };
            }
        }
        self.changed(cx);
    }

    /// Makes the chosen lines this kind, or plain text if they are already.
    pub fn set_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.step(false);
        let r = self.selected();
        let same = |k: Kind| std::mem::discriminant(&k) == std::mem::discriminant(&kind) && (!matches!(kind, Kind::Heading(_)) || k == kind);
        let lines = r.start.line..=r.end.line;
        let all = lines.clone().all(|n| same(self.line(n).kind) || self.line(n).kind.is_thing());
        for n in lines {
            let l = self.line_mut(n);
            if !l.kind.is_thing() {
                l.kind = if all { Kind::Text } else { kind };
                l.extra.clear();
                if !l.kind.is_list() {
                    l.depth = 0;
                }
                if l.kind == Kind::Code {
                    l.text.iter_mut().for_each(|l| (l.style, l.link) = (0, None));
                }
            }
        }
        self.changed(cx);
    }

    pub fn toggle(&mut self, bit: u8, cx: &mut Context<Self>) {
        if !self.has_selection() {
            self.style = Some(self.style_here().0 ^ bit);
            self.typing = false;
            return cx.notify();
        }
        self.step(false);
        let all = self.chosen_letters().all(|l| l.style & bit != 0);
        self.each_chosen(|l| if all { l.style &= !bit } else { l.style |= bit });
        self.changed(cx);
    }

    fn parts(&self) -> Vec<(usize, Range<usize>)> {
        let r = self.selected();
        let part = |n: usize| {
            let end = self.end(n).at;
            (n, if n == r.start.line { r.start.at.min(end) } else { 0 }..if n == r.end.line { r.end.at.min(end) } else { end })
        };
        (r.start.line..=r.end.line).map(part).collect()
    }

    fn chosen_letters(&self) -> impl Iterator<Item = &Letter> {
        self.parts().into_iter().filter(|(n, _)| self.line(*n).kind != Kind::Code).flat_map(|(n, r)| self.line(n).text[r].iter()).filter(|l| l.c != '\n')
    }

    fn each_chosen(&mut self, f: impl Fn(&mut Letter)) {
        for (n, r) in self.parts() {
            if self.line(n).kind != Kind::Code {
                self.line_mut(n).text[r].iter_mut().for_each(&f);
            }
        }
    }

    /// With the address that was typed. An empty one takes the link away.
    fn set_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.link.read(cx).value().trim().to_owned();
        let url = if url.is_empty() || url.contains(':') { url } else { format!("https://{url}") };
        self.linking = false;
        self.add_link(&url, cx);
        window.focus(&self.focus, cx);
    }

    fn add_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let link: Option<Arc<str>> = (!url.is_empty()).then(|| url.into());
        if !self.has_selection() && link.is_some() {
            self.type_text(url, cx);
            self.s.from = Pos { line: self.s.to.line, at: self.s.to.at - url.chars().count() };
            self.each_chosen(|l| l.link = link.clone());
            self.s.from = self.s.to;
        } else {
            self.step(false);
            self.each_chosen(|l| l.link = link.clone());
        }
        self.changed(cx);
    }

    /// Whole lines go between the lines, the rest into the text.
    fn insert_lines(&mut self, lines: Vec<Line>, cx: &mut Context<Self>) {
        self.step(false);
        self.cut_selection();
        let p = self.s.to;
        if let [one] = &lines[..] && one.kind == Kind::Text && !self.line(p.line).kind.is_thing() {
            let text = one.text.clone();
            let to = Pos { at: p.at + text.len(), ..p };
            self.line_mut(p.line).text.splice(p.at..p.at, text);
            (self.s.from, self.s.to) = (to, to);
            return self.changed(cx);
        }
        let mut at = p.line + 1;
        if !self.line(p.line).kind.is_thing() {
            let rest = self.line_mut(p.line).text.split_off(p.at);
            if !rest.is_empty() {
                let line = Line { text: rest, ..self.line(p.line).clone() };
                self.insert_line(at, line);
            }
            if self.line(p.line).text.is_empty() && self.line(p.line).kind == Kind::Text {
                self.remove_line(p.line);
                at -= 1;
            }
        }
        let count = lines.len();
        for (n, line) in lines.into_iter().enumerate() {
            self.insert_line(at + n, line);
        }
        let to = self.end(at + count - 1);
        (self.s.from, self.s.to) = (to, to);
        self.changed(cx);
    }

    /// A picture or document that is in the store now.
    pub fn insert_file(&mut self, name: &str, at: &str, cx: &mut Context<Self>) {
        self.insert_lines(vec![Line::file(name, at)], cx);
        let n = self.s.to.line;
        if n + 1 == self.s.lines.len() {
            self.insert_line(n + 1, Line::default());
        }
        let to = Pos { line: n + 1, at: 0 };
        (self.s.from, self.s.to) = (to, to);
    }

    // ---- clipboard

    fn chosen(&self) -> Vec<Line> {
        self.parts().into_iter().map(|(n, r)| {
            let line = self.line(n);
            if line.kind.is_thing() { line.clone() } else { Line { text: line.text[r].to_vec(), ..line.clone() } }
        }).collect()
    }

    fn copy(&mut self, cut: bool, cx: &mut Context<Self>) {
        let r = self.selected();
        if r.start == r.end {
            return;
        }
        let mut lines = self.chosen();
        // A part of one line is only text.
        if let [line] = &mut lines[..] && r.start.line == r.end.line && !line.kind.is_thing() && line.kind != Kind::Code {
            (line.kind, line.depth) = (Kind::Text, 0);
        }
        let plain = lines.iter().all(|l| l.kind == Kind::Text && l.text.iter().all(|l| l.style == 0 && l.link.is_none()));
        let text = markdown::write(&lines);
        let shown = if plain || lines.len() == 1 { lines.iter().map(Line::string).collect::<Vec<_>>().join("\n") } else { text.clone() };
        cx.write_to_clipboard(ClipboardItem::new_string_with_metadata(shown, format!("{OURS}\n{text}")));
        if cut {
            self.step(false);
            self.cut_selection();
            self.changed(cx);
        }
    }

    pub fn paste(&mut self, item: ClipboardItem, cx: &mut Context<Self>) {
        let entries = item.into_entries();
        let mut text = None;
        for e in entries {
            match e {
                ClipboardEntry::ExternalPaths(p) => return cx.emit(Event::Files(p.paths().to_vec())),
                // Word offers a picture of its text too, so text comes first.
                ClipboardEntry::Image(i) if text.is_none() => return cx.emit(Event::Picture(i.format, i.bytes)),
                ClipboardEntry::String(s) if text.is_none() => text = Some(s),
                _ => {}
            }
        }
        let Some(s) = text else { return };
        let in_code = self.line(self.selected().start.line).kind == Kind::Code;
        if let Some(ours) = s.metadata.as_deref().and_then(|m| m.strip_prefix(OURS)).filter(|_| !in_code) {
            // What was copied from another note may have files that are not in this one's.
            return self.insert_lines(markdown::read(ours), cx);
        }
        let text = s.text().replace("\r\n", "\n");
        let one = text.trim();
        if one.starts_with("https://") && !one.contains(char::is_whitespace) && !in_code {
            return self.add_link(one, cx);
        }
        if in_code || !text.contains('\n') {
            return self.type_text(&text, cx);
        }
        self.insert_lines(text.trim_end_matches('\n').split('\n').map(|l| Line { text: text_of(l), ..Line::default() }).collect(), cx);
    }

    // ---- moving

    /// The next or last letter, or word. Letters that are drawn as one count as one.
    fn beside(&self, p: Pos, forward: bool, word: bool) -> Pos {
        let line = self.line(p.line);
        let end = self.end(p.line).at;
        if forward && p.at >= end {
            return if p.line + 1 < self.s.lines.len() { Pos { line: p.line + 1, at: 0 } } else { p };
        }
        if !forward && p.at == 0 {
            return if p.line > 0 { self.end(p.line - 1) } else { p };
        }
        let c = |i: usize| line.text[i].c;
        let mut at = p.at;
        if word {
            let kind = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
            if forward {
                let first = kind(c(at));
                while at < end && kind(c(at)) == first { at += 1 }
                while at < end && kind(c(at)) == 1 { at += 1 }
            } else {
                while at > 0 && kind(c(at - 1)) == 1 { at -= 1 }
                let first = at.checked_sub(1).map(|i| kind(c(i)));
                while at > 0 && Some(kind(c(at - 1))) == first { at -= 1 }
            }
            return Pos { at, ..p };
        }
        // Accents and parts of one emoji.
        let joins = |c: char| matches!(c as u32, 0x300..=0x36f | 0x200d | 0xfe00..=0xfe0f | 0x20d0..=0x20ff | 0x1f3fb..=0x1f3ff);
        let whole = |i: usize| i == 0 || i >= end || !joins(c(i)) && c(i - 1) != '\u{200d}';
        loop {
            at = if forward { at + 1 } else { at - 1 };
            if whole(at) {
                return Pos { at, ..p };
            }
        }
    }

    fn byte(&self, p: Pos) -> usize {
        let text = &self.line(p.line).text;
        text[..p.at.min(text.len())].iter().map(|l| l.c.len_utf8()).sum()
    }

    fn letter(&self, line: usize, byte: usize) -> usize {
        let mut sum = 0;
        self.line(line).text.iter().take_while(|l| { sum += l.c.len_utf8(); sum <= byte }).count()
    }

    fn place(&self, p: Pos) -> Option<Bounds<Pixels>> {
        let places = self.places.borrow();
        let g = places.get(self.s.ids.get(p.line)?)?;
        let (top, line, high) = (g.position_for_index(self.byte(p)), g.line_height(), g.caret_height());
        Some(Bounds::new(point(top.x, top.y + (line - high) / 2.), size(px(2.), high)))
    }

    fn up_down(&mut self, down: bool, keep: bool) {
        let p = self.s.to;
        let here = self.place(p);
        let x = self.column.or(here.map(|b| b.origin.x)).unwrap_or_default();
        let (places, ids) = (self.places.clone(), &self.s.ids);
        let places = places.borrow();
        let inside = here.zip(places.get(&ids[p.line])).and_then(|(b, g)| {
            let y = b.center().y + g.line_height() * if down { 1. } else { -1. };
            (y > g.bounds().top() && y < g.bounds().bottom()).then(|| self.letter(p.line, g.index_for_position(point(x, y))))
        });
        let to = match inside {
            Some(at) => Pos { at, ..p },
            None if down && p.line + 1 == self.s.lines.len() => self.end(p.line),
            None if !down && p.line == 0 => Pos::default(),
            None => {
                let line = if down { p.line + 1 } else { p.line - 1 };
                let at = places.get(&ids[line]).map_or(0, |g| {
                    let b = g.bounds();
                    let y = if down { b.top() + g.line_height() / 2. } else { b.bottom() - g.line_height() / 2. };
                    self.letter(line, g.index_for_position(point(x, y)))
                });
                Pos { line, at }
            }
        };
        drop(places);
        self.put(to, keep);
        self.column = Some(x);
    }

    /// The letter nearest to a point.
    fn hit(&self, at: Point<Pixels>) -> Pos {
        let places = self.places.borrow();
        let far = |b: Bounds<Pixels>| (b.top() - at.y).max(at.y - b.bottom()).max(px(0.));
        let near = self.s.ids.iter().enumerate().filter_map(|(n, id)| Some((n, places.get(id)?))).min_by(|a, b| far(a.1.bounds()).partial_cmp(&far(b.1.bounds())).unwrap_or(std::cmp::Ordering::Equal));
        near.map_or(self.s.to, |(line, g)| Pos { line, at: self.letter(line, g.index_for_position(at)).min(self.end(line).at) })
    }

    fn press(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let p = self.hit(e.position);
        self.column = None;
        match e.click_count {
            2 => {
                let from = if p.at > 0 { self.beside(p, false, true) } else { p };
                let end = self.end(p.line).at;
                let word = |i: usize| self.line(p.line).text[i].c.is_alphanumeric();
                let to = (p.at..end).find(|i| !word(*i)).unwrap_or(end);
                self.put(from, false);
                self.put(Pos { at: to, ..p }, true);
            }
            3.. => {
                self.put(Pos { at: 0, ..p }, false);
                self.put(self.end(p.line), true);
            }
            _ => {
                self.put(p, e.modifiers.shift);
                self.dragging = true;
            }
        }
        cx.notify();
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let (ctrl, shift, alt) = (k.modifiers.control || k.modifiers.platform, k.modifiers.shift, k.modifiers.alt);
        if alt {
            return; // AltGr types letters.
        }
        let last = self.s.lines.len() - 1;
        match (&*k.key, ctrl) {
            ("left" | "right", _) => {
                let forward = k.key == "right";
                let r = self.selected();
                let to = if self.has_selection() && !shift && !ctrl { if forward { r.end } else { r.start } } else { self.beside(self.s.to, forward, ctrl) };
                self.put(to, shift);
                self.column = None;
            }
            ("up" | "down", false) => self.up_down(k.key == "down", shift),
            ("pageup" | "pagedown", _) => (0..15).for_each(|_| self.up_down(k.key == "pagedown", shift)),
            ("home" | "end", _) => {
                let (p, home) = (self.s.to, k.key == "home");
                let to = match (home, ctrl) {
                    (true, true) => Pos::default(),
                    (false, true) => self.end(last),
                    // The end of the line as it is drawn.
                    _ => self.place(p).and_then(|b| {
                        let places = self.places.borrow();
                        let g = places.get(&self.s.ids[p.line])?;
                        let x = if home { g.bounds().left() } else { g.bounds().right() + px(1000.) };
                        Some(Pos { at: self.letter(p.line, g.index_for_position(point(x, b.center().y))), ..p })
                    }).unwrap_or(p),
                };
                self.put(to, shift);
                self.column = None;
            }
            ("enter", _) => self.enter(shift, cx),
            ("backspace" | "delete", _) => self.erase(k.key == "delete", ctrl, cx),
            ("tab", false) => self.deeper(shift, cx),
            ("escape", _) => (self.linking, self.s.from) = (false, self.s.to),
            ("a", true) => (self.s.from, self.s.to) = (Pos::default(), self.end(last)),
            ("c", true) => self.copy(false, cx),
            ("x", true) if shift => self.toggle(STRIKE, cx),
            ("x", true) => self.copy(true, cx),
            // Tests leave the user's clipboard alone.
            #[cfg(feature = "driver")]
            ("v", true) if std::env::var_os("MICROMAN_TEST_PASTE").is_some() => {
                let text = std::env::var_os("MICROMAN_TEST_PASTE").and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
                let item = match text.split_once(' ') {
                    Some(("picture", path)) => ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, std::fs::read(path).unwrap_or_default())),
                    Some(("files", paths)) => ClipboardItem { entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(paths.lines().map(PathBuf::from).collect()))] },
                    Some((_, text)) => ClipboardItem::new_string(text.to_owned()),
                    None => return,
                };
                self.paste(item, cx);
            }
            ("v", true) => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste(item, cx);
                }
            }
            ("z", true) => self.go_back(shift, cx),
            ("y", true) => self.go_back(true, cx),
            ("b", true) => self.toggle(BOLD, cx),
            ("i", true) => self.toggle(ITALIC, cx),
            ("e", true) => self.toggle(CODE, cx),
            ("k", true) => self.ask_link(window, cx),
            ("1" | "2" | "3", true) => self.set_kind(Kind::Heading(k.key.parse().unwrap_or(1)), cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn ask_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.chosen_letters().find_map(|l| l.link.clone()).unwrap_or_default();
        self.linking = true;
        self.link.update(cx, |f, cx| {
            f.set_value(now.to_string(), window, cx);
            f.focus(window, cx);
        });
        cx.notify();
    }

    // ---- drawing

    fn draw_line(&self, n: usize, number: usize, focused: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let (line, id) = (self.line(n).clone(), self.s.ids[n]);
        let before = n.checked_sub(1).map(|n| self.line(n).kind);
        let text = line.string();
        let chosen = self.selected();
        let on = focused && line.kind.is_thing() && (chosen.start.line..=chosen.end.line).contains(&n);
        let gap = match (before, line.kind) {
            (None, _) => 0.,
            (_, Kind::Heading(_)) => 16.,
            (Some(b), k) if b.is_list() && k.is_list() => 2.,
            _ => 8.,
        };
        let pick = cx.listener(move |this: &mut Self, _: &MouseDownEvent, window, cx| {
            window.focus(&this.focus, cx);
            this.put(Pos { line: n, at: 0 }, false);
            cx.stop_propagation();
            cx.notify();
        });
        let thing = |d: Div| d.rounded(t.radius).border_2().border_color(if on { t.primary } else { t.transparent }).on_mouse_down(MouseButton::Left, pick);
        let body = match line.kind {
            Kind::Rule => thing(div()).py_2().child(div().h(px(1.)).bg(t.border)).into_any_element(),
            Kind::File => {
                let save = {
                    let (name, at) = (text.clone(), line.extra.clone());
                    Button::new(("save-file", id)).label("Save a copy").small().accessibility_label(format!("Save a copy of {name}")).on_click(cx.listener(move |_, _, _, cx| cx.emit(Event::Save(name.clone(), at.clone()))))
                };
                let picture = self.pictures.get(&line.extra).cloned();
                match picture {
                    Some(p) => thing(div()).child(div().relative().children(seen(format!("Picture {text}"))).child(img(p).max_w_full().max_h(px(600.)).object_fit(ObjectFit::ScaleDown))).when(on, |d| d.child(h_flex().p_2().gap_2().child(div().text_sm().text_color(t.muted_foreground).child(text.clone())).child(save))).into_any_element(),
                    None => thing(h_flex()).gap_3().p_3().bg(t.muted).child(icon(if line.is_picture() { "image" } else { "file" }).size_4().text_color(t.muted_foreground)).child(div().flex_1().min_w_0().truncate().relative().children(seen(format!("File {text}"))).child(text.clone())).child(save).into_any_element(),
                }
            }
            kind => {
                let shown = if text.is_empty() { EMPTY.to_owned() } else { text.clone() };
                let node = if kind == Kind::Code {
                    BlockNode::CodeBlock(CodeBlock::from_code(shown, None::<SharedString>).with_leaf_key(id))
                } else {
                    let mut marks: Vec<(Range<usize>, TextMark)> = vec![];
                    let (mut from, mut at) = (0, 0);
                    for (i, l) in line.text.iter().enumerate() {
                        at += l.c.len_utf8();
                        if line.text.get(i + 1).is_none_or(|o| o.style != l.style || o.link != l.link) {
                            let mut m = TextMark::default();
                            (m.bold, m.italic, m.strikethrough, m.code) = (l.style & BOLD != 0, l.style & ITALIC != 0, l.style & STRIKE != 0 || matches!(kind, Kind::Todo(true)), l.style & CODE != 0);
                            marks.push((from..at, if let Some(link) = &l.link { m.link(LinkMark { url: SharedString::from(link.to_string()), ..Default::default() }) } else { m }));
                            from = at;
                        }
                    }
                    if marks.is_empty() {
                        marks.push((0..shown.len(), TextMark::default()));
                    }
                    let mut p = Paragraph::default();
                    p.push(InlineNode::new(shown).marks(marks));
                    let p = p.with_leaf_key(id);
                    if let Kind::Heading(level) = kind { BlockNode::Heading { level, children: p, span: None } } else { BlockNode::Paragraph(p) }
                };
                let context = RenderContext::from_app(cx).on_link_click(|url, e, _, cx| {
                    // Otherwise the text of a link could not be changed.
                    if e.modifiers().control && ["https://", "http://", "mailto:"].iter().any(|s| url.starts_with(s)) {
                        cx.open_url(url);
                    }
                });
                let drawn = node.render_with_id(("line", id), FlowPosition::at(&[&node], 0, true), &context, window, cx);
                let sign = match kind {
                    Kind::Bullet => Some(div().child("•").into_any_element()),
                    Kind::Number => Some(div().child(format!("{number}.")).into_any_element()),
                    Kind::Todo(done) => Some(
                        div()
                            .id(("todo", id))
                            .role(Role::CheckBox)
                            .aria_label(format!("Done: {text}"))
                            .relative()
                            .children(seen(format!("Done: {text}")))
                            .mt(px(4.))
                            .size_4()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(if done { t.primary } else { t.muted_foreground })
                            .cursor_pointer()
                            .when(done, |d| d.bg(t.primary).child(icon("check").size_3p5().text_color(t.primary_foreground)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.step(false);
                                this.line_mut(n).kind = Kind::Todo(!done);
                                this.changed(cx);
                            }))
                            .into_any_element(),
                    ),
                    _ => None,
                };
                h_flex()
                    .items_start()
                    .when(line.depth > 0, |d| d.pl(px(24. * line.depth as f32)))
                    .children(sign.map(|s| div().w(px(26.)).flex_none().text_color(t.muted_foreground).child(s)))
                    .when(kind == Kind::Quote, |d| d.pl_3().border_l_2().border_color(t.primary).text_color(t.muted_foreground))
                    .child(div().flex_1().min_w_0().child(drawn))
                    .into_any_element()
            }
        };
        div().when(gap > 0., |d| d.pt(px(gap))).child(body).into_any_element()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let here = self.line(self.s.to.line).kind;
        let style = if self.has_selection() { self.chosen_letters().map(|l| l.style).reduce(|a, b| a & b).unwrap_or(0) } else { self.style_here().0 };
        let tool = |name: &'static str, image: &str, keys: &str, on: bool| {
            let tip = if keys.is_empty() { name.to_owned() } else { format!("{name} ({keys})") };
            Button::new(name).icon(icon(image)).small().ghost().selected(on).tooltip(tip).accessibility_label(name)
        };
        let kind = |name: &'static str, image: &str, keys: &str, kind: Kind, cx: &mut Context<Self>| {
            let on = std::mem::discriminant(&here) == std::mem::discriminant(&kind) && (!matches!(kind, Kind::Heading(_)) || here == kind);
            tool(name, image, keys, on).on_click(cx.listener(move |this, _, window, cx| {
                this.set_kind(kind, cx);
                window.focus(&this.focus, cx);
            }))
        };
        let mark = |name: &'static str, image: &str, keys: &str, bit: u8, cx: &mut Context<Self>| {
            tool(name, image, keys, style & bit != 0).on_click(cx.listener(move |this, _, window, cx| {
                this.toggle(bit, cx);
                window.focus(&this.focus, cx);
            }))
        };
        let gap = || div().w(px(1.)).h(px(18.)).mx_1().bg(t.border);
        h_flex()
            .gap_0p5()
            .p_1()
            .flex_wrap()
            .border_b_1()
            .border_color(t.border)
            .child(kind("Heading 1", "heading-1", "Ctrl+1", Kind::Heading(1), cx))
            .child(kind("Heading 2", "heading-2", "Ctrl+2", Kind::Heading(2), cx))
            .child(kind("Heading 3", "heading-3", "Ctrl+3", Kind::Heading(3), cx))
            .child(gap())
            .child(mark("Bold", "bold", "Ctrl+B", BOLD, cx))
            .child(mark("Italic", "italic", "Ctrl+I", ITALIC, cx))
            .child(mark("Strikethrough", "strikethrough", "Ctrl+Shift+X", STRIKE, cx))
            .child(mark("Code in text", "code", "Ctrl+E", CODE, cx))
            .child(tool("Link", "link", "Ctrl+K", self.linking).on_click(cx.listener(|this, _, window, cx| this.ask_link(window, cx))))
            .child(gap())
            .child(kind("Bullet list", "list", "", Kind::Bullet, cx))
            .child(kind("Numbered list", "list-ordered", "", Kind::Number, cx))
            .child(kind("Checklist", "list-todo", "", Kind::Todo(false), cx))
            .child(kind("Quote", "quote", "", Kind::Quote, cx))
            .child(kind("Code block", "square-code", "", Kind::Code, cx))
            .child(tool("Line", "minus", "", false).on_click(cx.listener(|this, _, window, cx| {
                this.insert_lines(vec![Line { kind: Kind::Rule, ..Line::default() }], cx);
                this.enter(false, cx);
                window.focus(&this.focus, cx);
            })))
            .child(gap())
            .child(tool("Add picture or file", "paperclip", "or paste it", false).on_click(cx.listener(|_, _, _, cx| cx.emit(Event::ChooseFile))))
            .child(gap())
            .child(tool("Undo", "undo-2", "Ctrl+Z", false).disabled(self.undo.is_empty()).on_click(cx.listener(|this, _, _, cx| this.go_back(false, cx))))
            .child(tool("Redo", "redo-2", "Ctrl+Y", false).disabled(self.redo.is_empty()).on_click(cx.listener(|this, _, _, cx| this.go_back(true, cx))))
            .when(self.linking, |d| {
                d.child(gap()).child(div().w(px(240.)).child(Input::new(&self.link).small().aria_label("Link address"))).child(Button::new("set-link").label("Set link").small().on_click(cx.listener(|this, _, window, cx| this.set_link(window, cx))))
            })
    }
}

impl EntityInputHandler for Writer {
    fn text_for_range(&mut self, _: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        None
    }
    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        None
    }
    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }
    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = self.marked.take() {
            self.cut(m);
        }
        if !text.is_empty() {
            self.type_text(text, cx);
        }
    }
    fn replace_and_mark_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: Option<Range<usize>>, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = self.marked.take() {
            self.cut(m);
        }
        if !text.is_empty() {
            self.type_text(text, cx);
            let to = self.s.to;
            self.marked = Some(Pos { at: to.at - text.chars().count().min(to.at), ..to }..to);
        }
    }
    fn bounds_for_range(&mut self, _: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        self.place(self.s.to)
    }
    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Focusable for Writer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Keys that the window would otherwise use to move between fields.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(["tab", "shift-tab", "escape", "enter"].map(|k| KeyBinding::new(k, NoAction, Some("Writer"))));
}

impl Render for Writer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let focused = self.focus.is_focused(window);
        let mut numbers = [0; 256];
        let lines: Vec<_> = (0..self.s.lines.len()).map(|n| {
            let (kind, depth) = (self.line(n).kind, self.line(n).depth as usize);
            numbers[depth + 1..].fill(0);
            if kind == Kind::Number { numbers[depth] += 1 } else { numbers[if kind.is_list() { depth } else { 0 }..].fill(0) }
            self.draw_line(n, numbers[depth], focused, window, cx)
        }).collect();
        let empty = self.s.lines.len() == 1 && self.line(0) == &Line::default();
        #[cfg(feature = "driver")]
        if let Some(to) = std::env::var_os("MICROMAN_TEST_NOTE") {
            let _ = std::fs::write(to, markdown::write(&self.lines()));
        }
        let mut shades: HashMap<u64, Vec<(Range<usize>, Hsla)>> = HashMap::new();
        if self.has_selection() {
            for (n, r) in self.parts() {
                let (from, to) = (self.byte(Pos { line: n, at: r.start }), self.byte(Pos { line: n, at: r.end }));
                shades.insert(self.s.ids[n], vec![(from..to.max(if self.line(n).text.is_empty() { EMPTY.len() } else { 0 }), t.selection)]);
            }
        }
        let text = div().relative().max_w(px(860.)).px_6().py_4().pb(px(120.)).line_height(relative(1.6)).when(empty, |d| d.child(div().absolute().text_color(t.muted_foreground).opacity(0.6).child("Write, or paste pictures and files. Start a line with # for a heading, - for a list"))).children(lines);
        v_flex().size_full().min_h_0().child(self.toolbar(cx)).child(
            div()
                .id("writer")
                .key_context("Writer")
                .track_focus(&self.focus)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .cursor_text()
                .on_key_down(cx.listener(Self::key))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                    if this.dragging && e.pressed_button == Some(MouseButton::Left) {
                        let p = this.hit(e.position);
                        this.put(p, true);
                        cx.notify();
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
                .on_drop(cx.listener(|_, paths: &ExternalPaths, _, cx| cx.emit(Event::Files(paths.paths().to_vec()))))
                .child(Sheet { child: text.into_any_element(), writer: cx.entity(), shades }),
        )
    }
}

/// The lines, which tells the editor where they are and draws the cursor.
struct Sheet {
    child: AnyElement,
    writer: Entity<Writer>,
    shades: HashMap<u64, Vec<(Range<usize>, Hsla)>>,
}

impl Element for Sheet {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, (): &mut (), window: &mut Window, cx: &mut App) {
        let ((), places) = collect_leaf_geometry(std::mem::take(&mut self.shades), || {
            self.child.prepaint(window, cx);
        });
        let writer = self.writer.read(cx);
        *writer.places.borrow_mut() = places;
        *writer.page.borrow_mut() = bounds;
    }
    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, (): &mut (), (): &mut (), window: &mut Window, cx: &mut App) {
        self.child.paint(window, cx);
        let focus = self.writer.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.writer.clone()), cx);
        let (color, writer) = (cx.theme().caret, self.writer.read(cx));
        let caret = writer.place(writer.s.to);
        if let Some(caret) = caret.filter(|_| focus.is_focused(window) && !writer.line(writer.s.to.line).kind.is_thing()) {
            window.paint_quad(fill(caret, color));
        }
        if writer.reveal {
            let (view, scroll) = (writer.scroll.bounds(), writer.scroll.clone());
            let off = caret.map_or(px(0.), |c| {
                let (top, bottom) = (view.top() + px(24.), view.bottom() - px(40.));
                if c.top() < top { top - c.top() } else if c.bottom() > bottom { bottom - c.bottom() } else { px(0.) }
            });
            self.writer.update(cx, |w, cx| {
                w.reveal = false;
                if off != px(0.) {
                    let now = scroll.offset();
                    scroll.set_offset(point(now.x, (now.y + off).min(px(0.))));
                    cx.notify();
                }
            });
        }
    }
}
