//! A note as lines of styled letters, and as Markdown.
//!
//! What `write` makes, `read` turns back into the same lines. It reads other
//! Markdown too, but what it does not know, such as tables, stays plain text.

use std::sync::Arc;

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;
pub const STRIKE: u8 = 4;
pub const CODE: u8 = 8;
/// Where the pictures and documents of notes are, seen from the note.
pub const FILES: &str = "files/";
/// Stands for nothing on a line that would otherwise be lost.
const NOTHING: &str = "&nbsp;";

#[derive(Clone, Debug, PartialEq)]
pub struct Letter {
    pub c: char,
    pub style: u8,
    pub link: Option<Arc<str>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Text,
    Heading(u8),
    Bullet,
    Number,
    Todo(bool),
    Quote,
    Code,
    Rule,
    /// A picture or document. The text is its name.
    File,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub kind: Kind,
    /// How far a list item is moved in.
    pub depth: u8,
    pub text: Vec<Letter>,
    /// The language of code, or where the file is.
    pub extra: String,
}

impl Kind {
    pub fn is_list(self) -> bool {
        matches!(self, Kind::Bullet | Kind::Number | Kind::Todo(_))
    }

    /// Has no text that can be edited.
    pub fn is_thing(self) -> bool {
        matches!(self, Kind::Rule | Kind::File)
    }
}

impl Line {
    pub fn new(kind: Kind, text: &str) -> Self {
        Line { kind, text: plain(text), ..Line::default() }
    }

    pub fn file(name: &str, at: &str) -> Self {
        Line { extra: at.into(), ..Line::new(Kind::File, name) }
    }

    pub fn string(&self) -> String {
        self.text.iter().map(|l| l.c).collect()
    }

    pub fn is_picture(&self) -> bool {
        self.kind == Kind::File && is_picture(&self.extra)
    }
}

pub fn is_picture(name: &str) -> bool {
    let end = name.rsplit('.').next().unwrap_or_default().to_lowercase();
    matches!(&*end, "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp")
}

pub fn plain(text: &str) -> Vec<Letter> {
    text.chars().map(|c| Letter { c, style: 0, link: None }).collect()
}

// ---- writing

pub fn write(lines: &[Line]) -> String {
    let mut out = String::new();
    // The next number on each depth.
    let mut numbers = vec![0; 256];
    let last = lines.iter().rposition(|l| l.kind != Kind::Text || !l.text.is_empty()).map_or(0, |n| n + 1);
    for (n, line) in lines[..last].iter().enumerate() {
        let before = n.checked_sub(1).map(|n| lines[n].kind);
        match before {
            None => {}
            Some(Kind::Quote) if line.kind == Kind::Quote => out += ">\n",
            Some(b) if b.is_list() && line.kind.is_list() => {}
            Some(_) => out.push('\n'),
        }
        let depth = line.depth as usize;
        let deeper = depth + 1;
        numbers[deeper..].fill(0);
        if line.kind != Kind::Number {
            numbers[if line.kind.is_list() { depth } else { 0 }..].fill(0);
        }
        let indent = "    ".repeat(depth);
        let marker = match line.kind {
            Kind::Heading(n) => "#".repeat(n as usize) + " ",
            Kind::Bullet => "- ".into(),
            Kind::Todo(done) => format!("- [{}] ", if done { "x" } else { " " }),
            Kind::Number => {
                numbers[depth] += 1;
                format!("{}. ", numbers[depth])
            }
            Kind::Quote => "> ".into(),
            _ => String::new(),
        };
        match line.kind {
            Kind::Rule => out += "---\n",
            Kind::File => {
                let sign = if line.is_picture() { "!" } else { "" };
                out += &format!("{sign}[{}]({})\n", inline(&line.text, "").trim(), line.extra);
            }
            Kind::Code => {
                let text = line.string();
                let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
                let fence = "`".repeat(longest.max(2) + 1);
                out += &format!("{fence}{}\n{text}\n{fence}\n", line.extra);
            }
            _ => {
                let next = if line.kind == Kind::Quote { "> ".to_owned() } else { indent.clone() + &" ".repeat(if line.kind.is_list() { 2 } else { 0 }) };
                let text = inline(&line.text, &next);
                let text = if text.is_empty() && matches!(line.kind, Kind::Text | Kind::Quote) { NOTHING.into() } else { text };
                out += format!("{indent}{marker}{text}").trim_end();
                out.push('\n');
            }
        }
    }
    out
}

/// `next` begins each line after a line break.
fn inline(text: &[Letter], next: &str) -> String {
    let mut styles: Vec<u8> = text.iter().map(|l| if l.c == '\n' { 0 } else { l.style }).collect();
    // A mark cannot stand beside a space, so spaces at its ends lose it.
    for bit in [BOLD, ITALIC, STRIKE] {
        let blank = |n: usize| text[n].c.is_whitespace() && text[n].style & CODE == 0;
        let mut n = 0;
        while n < styles.len() {
            let end = (n..styles.len()).find(|i| styles[*i] & bit == 0).unwrap_or(styles.len());
            for i in (n..end).take_while(|i| blank(*i)).chain((n..end).rev().take_while(|i| blank(*i))) {
                styles[i] &= !bit;
            }
            n = end + 1;
        }
    }
    let (mut out, mut open, mut link) = (String::new(), Vec::<u8>::new(), None::<&Arc<str>>);
    let mark = |bit| match bit {
        BOLD => "**",
        ITALIC => "*",
        _ => "~~",
    };
    let mut n = 0;
    while n <= text.len() {
        let end = n == text.len();
        let (style, to) = if end { (0, None) } else { (styles[n], text[n].link.as_ref()) };
        let other = to != link;
        for i in (0..open.len()).rev() {
            if other || style & open[i] == 0 {
                out += mark(open.remove(i));
            }
        }
        if other {
            if let Some(url) = link {
                out += &format!("]({})", url_out(url));
            }
            if to.is_some() {
                out.push('[');
            }
            link = to;
        }
        if end {
            break;
        }
        for bit in [STRIKE, BOLD, ITALIC] {
            if style & bit != 0 && !open.contains(&bit) {
                out += mark(bit);
                open.push(bit);
            }
        }
        if style & CODE != 0 {
            let stop = (n..text.len()).find(|i| styles[*i] != style || text[*i].link.as_ref() != to).unwrap_or(text.len());
            let code: String = text[n..stop].iter().map(|l| l.c).collect();
            let ticks = "`".repeat(code.split(|c| c != '`').map(str::len).max().unwrap_or(0) + 1);
            let pad = if code.starts_with(['`', ' ']) || code.ends_with(['`', ' ']) { " " } else { "" };
            out += &format!("{ticks}{pad}{code}{pad}{ticks}");
            n = stop;
            continue;
        }
        let c = text[n].c;
        let near = |i: Option<usize>| i.and_then(|i| text.get(i)).map(|l| l.c);
        let (before, after) = (near(n.checked_sub(1)), near(Some(n + 1)));
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let first = n == 0 || before == Some('\n');
        match c {
            '\n' => out += &format!("\\\n{next}"),
            ' ' | '\t' if first || end_of_line(text, n) => out += NOTHING,
            '\\' | '`' | '*' | '[' | ']' | '<' | '~' => out.extend(['\\', c]),
            '_' if !(word(before) && word(after)) => out += "\\_",
            '&' if text[n + 1..].iter().find(|l| !l.c.is_alphanumeric() && l.c != '#').is_some_and(|l| l.c == ';') => out += "\\&",
            '#' | '>' | '+' | '-' | '=' if first => out.extend(['\\', c]),
            '.' | ')' if !first && text[..n].iter().rev().take_while(|l| l.c != '\n').all(|l| l.c.is_ascii_digit()) => out.extend(['\\', c]),
            c => out.push(c),
        }
        n += 1;
    }
    out
}

fn end_of_line(text: &[Letter], n: usize) -> bool {
    text[n..].iter().find(|l| l.c != ' ' && l.c != '\t').is_none_or(|l| l.c == '\n')
}

fn url_out(url: &str) -> String {
    url.chars().map(|c| match c {
        ' ' => "%20".into(),
        '(' => "%28".into(),
        ')' => "%29".into(),
        '<' => "%3C".into(),
        '>' => "%3E".into(),
        '\\' => "%5C".into(),
        c if c.is_control() => String::new(),
        c => c.to_string(),
    }).collect()
}

// ---- reading

pub fn read(text: &str) -> Vec<Line> {
    let mut out: Vec<Line> = vec![];
    // The text of the last line goes on: after a line break, or in the same paragraph.
    let (mut broken, mut open) = (false, false);
    let mut lines = text.lines();
    while let Some(raw) = lines.next() {
        let trimmed = raw.trim();
        let ends = |s: &str| s.len() - s.trim_end_matches('\\').len();
        if broken && let Some(last) = out.last_mut() {
            let part = if last.kind == Kind::Quote { trimmed.strip_prefix('>').unwrap_or(trimmed).trim_start() } else { trimmed };
            broken = ends(part) % 2 == 1;
            last.text.push(Letter { c: '\n', style: 0, link: None });
            last.text.extend(letters(if broken { &part[..part.len() - 1] } else { part }));
            continue;
        }
        if trimmed.is_empty() {
            open = false;
            continue;
        }
        let ticks = trimmed.len() - trimmed.trim_start_matches('`').len();
        if ticks >= 3 && !trimmed[ticks..].contains('`') {
            let mut code: Vec<&str> = vec![];
            for l in lines.by_ref() {
                if l.trim().len() >= ticks && l.trim().bytes().all(|b| b == b'`') {
                    break;
                }
                code.push(l);
            }
            out.push(Line { extra: trimmed[ticks..].trim().into(), ..Line::new(Kind::Code, &code.join("\n")) });
            open = false;
            continue;
        }
        if trimmed.len() >= 3 && ["-", "*", "_"].iter().any(|c| trimmed.replace(c, "").is_empty()) {
            out.push(Line { kind: Kind::Rule, ..Line::default() });
            open = false;
            continue;
        }
        if let Some(file) = file(trimmed) {
            out.push(file);
            open = false;
            continue;
        }
        let (kind, part) = start(trimmed);
        let depth = if kind.is_list() { raw.chars().take_while(|c| *c == ' ').count() / 4 } else { 0 };
        if kind == Kind::Quote && part.is_empty() {
            open = false;
            continue;
        }
        broken = ends(part) % 2 == 1;
        let part = if broken { &part[..part.len() - 1] } else { part };
        let text = if part == NOTHING { vec![] } else { letters(part) };
        let goes_on = open && (kind == Kind::Text || kind == Kind::Quote && out.last().is_some_and(|l| l.kind == kind));
        match out.last_mut().filter(|_| goes_on) {
            Some(last) => {
                last.text.push(Letter { c: ' ', style: 0, link: None });
                last.text.extend(text);
            }
            None => out.push(Line { kind, depth: depth.min(8) as u8, text, extra: String::new() }),
        }
        open = !matches!(kind, Kind::Heading(_));
    }
    if out.is_empty() {
        out.push(Line::default());
    }
    out
}

/// What a line is, and what is after its sign.
fn start(line: &str) -> (Kind, &str) {
    let after = |sign: &str| line.strip_prefix(sign).filter(|r| r.is_empty() || r.starts_with(' ')).map(str::trim_start);
    let hashes = line.len() - line.trim_start_matches('#').len();
    if let Some(rest) = (1..=6).contains(&hashes).then(|| after(&line[..hashes])).flatten() {
        return (Kind::Heading(hashes as u8), rest);
    }
    for (sign, kind) in [("- [ ]", Kind::Todo(false)), ("- [x]", Kind::Todo(true)), ("- [X]", Kind::Todo(true)), ("-", Kind::Bullet), ("*", Kind::Bullet), ("+", Kind::Bullet)] {
        if let Some(rest) = after(sign) {
            return (kind, rest);
        }
    }
    if let Some(rest) = line.strip_prefix('>') {
        return (Kind::Quote, rest.trim_start());
    }
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if (1..=9).contains(&digits) && let Some(rest) = after(&line[..(digits + 1).min(line.len())]) && line[digits..].starts_with(['.', ')']) {
        return (Kind::Number, rest);
    }
    (Kind::Text, line)
}

/// A line that is only a picture or document of ours.
fn file(line: &str) -> Option<Line> {
    let rest = line.strip_prefix('!').unwrap_or(line).strip_prefix('[')?;
    let (name, at) = rest.strip_suffix(')')?.rsplit_once("](")?;
    let id = at.strip_prefix(FILES)?;
    let ours = !id.is_empty() && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.');
    ours.then(|| Line { kind: Kind::File, text: letters(name), extra: at.into(), depth: 0 })
}

fn letters(text: &str) -> Vec<Letter> {
    let all: Vec<char> = text.chars().collect();
    spans(&all, 0, None)
}

fn spans(all: &[char], mut style: u8, link: Option<&Arc<str>>) -> Vec<Letter> {
    let mut out = vec![];
    let run = |n: usize| all[n..].iter().take_while(|c| **c == all[n]).count();
    let mut n = 0;
    while n < all.len() {
        let c = all[n];
        let mut put = |c: char, style: u8| out.push(Letter { c, style, link: link.cloned() });
        let near = |i: Option<&char>| i.copied().unwrap_or(' ');
        let before = near(n.checked_sub(1).and_then(|i| all.get(i)));
        match c {
            '\\' if all.get(n + 1).is_some_and(char::is_ascii_punctuation) => {
                put(all[n + 1], style);
                n += 2;
            }
            '&' if all[n..].starts_with(&['&', 'n', 'b', 's', 'p', ';']) => {
                put(' ', style);
                n += 6;
            }
            '`' => {
                let ticks = run(n);
                let mut end = n + ticks;
                while end < all.len() && !(all[end] == '`' && run(end) == ticks) {
                    end += if all[end] == '`' { run(end) } else { 1 };
                }
                if end >= all.len() {
                    (0..ticks).for_each(|_| put('`', style));
                    n += ticks;
                    continue;
                }
                let mut code = &all[n + ticks..end];
                if code.len() > 1 && code[0] == ' ' && code[code.len() - 1] == ' ' && code.iter().any(|c| *c != ' ') {
                    code = &code[1..code.len() - 1];
                }
                code.iter().for_each(|c| put(*c, style | CODE));
                n = end + ticks;
            }
            '*' | '_' | '~' => {
                let count = run(n);
                let after = near(all.get(n + count));
                let literal = before.is_whitespace() && after.is_whitespace() || c == '_' && before.is_alphanumeric() && after.is_alphanumeric() || c == '~' && count != 2 || count > 3;
                if literal {
                    (0..count).for_each(|_| put(c, style));
                } else {
                    style ^= if c == '~' { STRIKE } else { [ITALIC, BOLD, BOLD | ITALIC][count - 1] };
                }
                n += count;
            }
            '[' if link.is_none() => {
                let close = (n + 1..all.len()).find(|i| all[*i] == ']' && all[i - 1] != '\\' && all.get(i + 1) == Some(&'('));
                let end = close.and_then(|close| (close + 2..all.len()).find(|i| all[*i] == ')').map(|end| (close, end)));
                let Some((close, end)) = end else {
                    put(c, style);
                    n += 1;
                    continue;
                };
                let url: Arc<str> = all[close + 2..end].iter().collect::<String>().into();
                out.extend(spans(&all[n + 1..close], style, Some(&url)));
                n = end + 1;
            }
            _ => {
                put(c, style);
                n += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{BOLD, CODE, ITALIC, Kind, Letter, Line, STRIKE, plain, read, write};

    fn styled(parts: &[(&str, u8, &str)]) -> Vec<Letter> {
        parts.iter().flat_map(|(text, style, link)| plain(text).into_iter().map(|l| Letter { style: *style, link: (!link.is_empty()).then(|| (*link).into()), ..l })).collect()
    }

    fn back(lines: Vec<Line>) {
        let text = write(&lines);
        assert_eq!(read(&text), lines, "\n{text}");
    }

    #[test]
    fn all_kinds_come_back() {
        let list = |kind, depth, text: &str| Line { depth, ..Line::new(kind, text) };
        back(vec![
            Line::new(Kind::Heading(1), "Server #1"),
            Line::new(Kind::Text, "One\ntwo"),
            Line::default(),
            Line::new(Kind::Text, "- not a list"),
            Line::new(Kind::Text, "1. nor this"),
            Line::new(Kind::Text, "  spaces  "),
            list(Kind::Bullet, 0, "a"),
            list(Kind::Bullet, 1, "b\nc"),
            list(Kind::Number, 2, "first"),
            list(Kind::Number, 2, "second"),
            list(Kind::Todo(false), 0, ""),
            list(Kind::Todo(true), 0, "done"),
            Line::new(Kind::Quote, "said"),
            Line::new(Kind::Quote, "more\nand more"),
            Line { extra: "sh".into(), ..Line::new(Kind::Code, "echo ```\n\n  # hi\\") },
            Line::new(Kind::Rule, ""),
            Line::file("Skärm [1].png", "files/ab12.png"),
            Line::file("Plan.pdf", "files/cd34.pdf"),
            Line::new(Kind::Heading(3), "End"),
        ]);
    }

    #[test]
    fn styles_come_back() {
        let line = |parts: &[(&str, u8, &str)]| Line { text: styled(parts), ..Line::default() };
        back(vec![line(&[("bold", BOLD, ""), ("italic", ITALIC, ""), (" ", 0, ""), ("both", BOLD | ITALIC, ""), ("bold", BOLD, "")])]);
        back(vec![line(&[("a ", 0, ""), ("x * y", BOLD | STRIKE, ""), (" and ", 0, ""), ("cat `a`", CODE, ""), (" ", 0, ""), ("bold code", CODE | BOLD, "")])]);
        back(vec![line(&[("see ", 0, ""), ("the ", 0, "https://a.b/c_d"), ("page", BOLD, "https://a.b/c_d"), ("next", ITALIC, "https://e.f"), (" snake_case &amp; _x_ <b> \\", 0, "")])]);
        // A space at the end of bold text is not bold afterwards, but is there.
        assert_eq!(write(&[line(&[("bold ", BOLD, ""), ("text", 0, "")])]), "**bold** text\n");
    }

    #[test]
    fn any_text_comes_back() {
        // Every string of up to four of the letters that mean something.
        let signs = ['*', '_', '`', '\\', '[', ']', '(', '!', '#', '-', '1', '.', '>', '~', '&', 'a', ' '];
        let mut all = vec![String::new()];
        for _ in 0..4 {
            all = all.iter().flat_map(|s| signs.map(|c| format!("{s}{c}"))).collect();
            for s in all.iter().filter(|s| !s.trim().is_empty()) {
                for kind in [Kind::Text, Kind::Bullet, Kind::Heading(2), Kind::Quote] {
                    let line = Line::new(kind, s);
                    let text = write(std::slice::from_ref(&line));
                    assert_eq!(read(&text), [line], "{s:?} as {text:?}");
                }
            }
        }
    }

    #[test]
    fn other_programs_read_the_same() {
        let text = write(&read("# A\n\nSome **bold *and italic* text** with `code` and [a link](https://a.b).\n\n- one\n    - two\n\n1. x\n2. y\n"));
        let nodes = gpui_kit::base::text::editor_host::parse_markdown(&text, Default::default()).unwrap();
        let said = format!("{nodes:?}");
        for word in ["Heading", "bold: true", "italic: true", "code: true", "https://a.b", "ordered: true", "ordered: false"] {
            assert!(said.contains(word), "{word}\n{text}\n{said}");
        }
        assert!(!said.contains("**") && !said.contains('`'), "{said}");
    }
}
