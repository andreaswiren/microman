//! The Windows half of image/files/usr/local/bin/compact-agent: clipboard and
//! keyboard layout. The wire format is described there. Whatever comes from
//! the VM is treated as hostile: sizes are bounded, file names are rebuilt.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};
use uds_windows::UnixStream;

const HELLO: u8 = 1;
const BEGIN: u8 = 2;
const DATA: u8 = 3;
const END: u8 = 4;
const CHUNK: usize = 256 << 10;
pub const MAX_TEXT: usize = 16 << 20;
pub const MAX_IMAGE: usize = 64 << 20;
const MAX_FILES: u64 = 2 << 30;
const MAX_COUNT: usize = 50_000;
/// Folders of received files: an earlier paste may still be copying.
const KEPT: usize = 3;
/// An item from the VM is taken this long after the VM had the keyboard.
const JUST_USED: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Text(String),
    /// A PNG file.
    Image(Vec<u8>),
    Files(Vec<PathBuf>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub layout: String,
    pub to_vm: bool,
    pub from_vm: bool,
}

struct State {
    engine: Option<UnixStream>,
    /// The desktop has said hello.
    ready: bool,
    options: Options,
    focused: bool,
    used: Option<Instant>,
    received: Option<Item>,
    /// Counts what is sent. A newer item makes an older one stop.
    turn: u64,
}

pub struct Bridge {
    folder: PathBuf,
    state: Mutex<State>,
    sending: Mutex<()>,
    log: Box<dyn Fn(String) + Send + Sync>,
}

impl Bridge {
    /// `folder` is emptied. Files copied in the VM are put there.
    pub fn new(folder: PathBuf, options: Options, log: impl Fn(String) + Send + Sync + 'static) -> Arc<Self> {
        let _ = fs::remove_dir_all(&folder);
        let state = State { engine: None, ready: false, options, focused: false, used: None, received: None, turn: 0 };
        Arc::new(Bridge { folder, state: Mutex::new(state), sending: Mutex::default(), log: Box::new(log) })
    }

    pub fn set(&self, options: Options) {
        self.state.lock().unwrap().options = options;
        self.hello();
    }

    /// Whether the VM has the keyboard now.
    pub fn focus(&self, on: bool) {
        let mut s = self.state.lock().unwrap();
        if on || s.focused {
            s.used = Some(Instant::now());
        }
        s.focused = on;
    }

    /// Windows' clipboard goes to the VM only while the user is in it, so
    /// passwords copied for Windows programs do not stream into it.
    pub fn wants(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.focused && s.ready && s.options.to_vm
    }

    pub fn take(&self) -> Option<Item> {
        self.state.lock().unwrap().received.take()
    }

    fn frame(&self, kind: u8, data: &[u8]) -> Result<()> {
        let engine = self.state.lock().unwrap().engine.as_ref().context("the desktop is not ready")?.try_clone()?;
        let mut f = Vec::with_capacity(9 + data.len());
        f.extend(b"CLX1");
        f.push(kind);
        f.extend((data.len() as u32).to_be_bytes());
        f.extend(data);
        Ok((&engine).write_all(&f)?)
    }

    fn say(&self, kind: u8, value: Value) -> Result<()> {
        self.frame(kind, value.to_string().as_bytes())
    }

    fn hello(&self) {
        let _turn = self.sending.lock().unwrap();
        let s = self.state.lock().unwrap();
        let (ready, layout, clipboard) = (s.ready, s.options.layout.clone(), s.options.from_vm);
        drop(s);
        if ready {
            let _ = self.say(HELLO, json!({ "layout": layout, "clipboard": clipboard }));
        }
    }

    /// Listens to the VM until the engine hangs up.
    pub fn serve(self: &Arc<Self>, engine: UnixStream) -> Result<()> {
        let mut from = BufReader::with_capacity(CHUNK, engine.try_clone()?);
        {
            let mut s = self.state.lock().unwrap();
            (s.engine, s.ready) = (Some(engine), false);
        }
        let _ = self.listen(&mut from);
        let mut s = self.state.lock().unwrap();
        (s.engine, s.ready, s.turn) = (None, false, s.turn + 1);
        Ok(())
    }

    fn listen(self: &Arc<Self>, from: &mut impl Read) -> Result<()> {
        let mut item: Option<Incoming> = None;
        let mut head = [0; 9];
        loop {
            from.read_exact(&mut head)?;
            while &head[..4] != b"CLX1" {
                // The other half was restarted: find the next frame.
                head.rotate_left(1);
                from.read_exact(&mut head[8..])?;
            }
            let size = u32::from_be_bytes(head[5..].try_into().unwrap()) as usize;
            if size > 1 << 20 {
                continue;
            }
            let mut data = vec![0; size];
            from.read_exact(&mut data)?;
            match head[4] {
                HELLO => {
                    self.state.lock().unwrap().ready = true;
                    // On its own, because the VM may not be reading yet.
                    let this = self.clone();
                    std::thread::spawn(move || this.hello());
                }
                BEGIN => {
                    let s = self.state.lock().unwrap();
                    let allowed = s.options.from_vm && (s.focused || s.used.is_some_and(|t| t.elapsed() < JUST_USED));
                    drop(s);
                    let kind = serde_json::from_slice::<Value>(&data).unwrap_or_default();
                    item = allowed.then(|| Incoming::begin(kind["kind"].as_str().unwrap_or_default(), &self.folder)).flatten();
                }
                DATA => {
                    if let Some(i) = &mut item
                        && let Err(e) = i.add(data)
                    {
                        (self.log)(format!("clipboard: something from the VM was refused: {e:#}"));
                        item = None;
                    }
                }
                END => {
                    let whole = serde_json::from_slice::<Value>(&data).is_ok_and(|v| v["ok"] == true);
                    match item.take().filter(|_| whole).map(Incoming::finish) {
                        Some(Ok(done)) => self.state.lock().unwrap().received = Some(done),
                        Some(Err(e)) => (self.log)(format!("clipboard: something from the VM was refused: {e:#}")),
                        None => {}
                    }
                }
                _ => {}
            }
        }
    }

    /// Sends one item to the VM.
    pub fn send(&self, item: Item) -> Result<()> {
        let mine = {
            let mut s = self.state.lock().unwrap();
            s.turn += 1;
            s.turn
        };
        let _turn = self.sending.lock().unwrap();
        let current = || self.state.lock().unwrap().turn == mine;
        let kind = match &item {
            Item::Text(t) => {
                ensure!(t.len() <= MAX_TEXT, "the copied text is too large; use the shared folder instead");
                "text"
            }
            Item::Image(i) => {
                ensure!(i.len() <= MAX_IMAGE, "the copied image is too large; use the shared folder instead");
                "image"
            }
            Item::Files(f) => {
                size_of_all(f)?;
                "files"
            }
        };
        if !current() {
            return Ok(());
        }
        self.say(BEGIN, json!({ "id": mine, "kind": kind }))?;
        let mut out = Chunks { bridge: self, current: &current, data: vec![] };
        let sent = match &item {
            Item::Text(t) => out.write_all(t.as_bytes()).map_err(Into::into),
            Item::Image(i) => out.write_all(i).map_err(Into::into),
            Item::Files(f) => pack(&mut out, f),
        };
        let sent = sent.and_then(|()| out.rest());
        self.say(END, json!({ "id": mine, "ok": sent.is_ok() }))?;
        if current() { sent } else { Ok(()) }
    }
}

struct Chunks<'a> {
    bridge: &'a Bridge,
    current: &'a dyn Fn() -> bool,
    data: Vec<u8>,
}

impl Chunks<'_> {
    fn rest(&mut self) -> Result<()> {
        if self.data.is_empty() { Ok(()) } else { self.bridge.frame(DATA, &std::mem::take(&mut self.data)) }
    }
}

impl Write for Chunks<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.data.extend(data);
        while self.data.len() >= CHUNK {
            if !(self.current)() {
                return Err(std::io::Error::other("replaced by a newer copy"));
            }
            self.bridge.frame(DATA, &self.data[..CHUNK]).map_err(std::io::Error::other)?;
            self.data.drain(..CHUNK);
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// ---- from the VM

enum Incoming {
    Data { image: bool, data: Vec<u8> },
    Files { parts: Option<SyncSender<Part>>, work: Option<std::thread::JoinHandle<Result<Vec<PathBuf>>>>, folder: PathBuf },
}

enum Part {
    Data(Vec<u8>),
    /// Without this, the VM stopped in the middle.
    Done,
}

struct Parts {
    from: Receiver<Part>,
    data: std::io::Cursor<Vec<u8>>,
    done: bool,
}

impl Read for Parts {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let n = self.data.read(out)?;
            if n > 0 || self.done || out.is_empty() {
                return Ok(n);
            }
            match self.from.recv() {
                Ok(Part::Data(d)) => self.data = std::io::Cursor::new(d),
                Ok(Part::Done) => self.done = true,
                Err(_) => return Err(std::io::Error::other("it was not sent completely")),
            }
        }
    }
}

impl Incoming {
    fn begin(kind: &str, folder: &Path) -> Option<Self> {
        match kind {
            "text" | "image" => Some(Incoming::Data { image: kind == "image", data: vec![] }),
            "files" => {
                let to = folder.join(chrono::Local::now().format("%Y%m%d-%H%M%S%.3f").to_string());
                fs::create_dir_all(&to).ok()?;
                prune(folder);
                let (parts, from) = sync_channel(4);
                let target = to.clone();
                let work = std::thread::spawn(move || {
                    let mut parts = Parts { from, data: Default::default(), done: false };
                    let files = unpack(&mut parts, &target)?;
                    std::io::copy(&mut parts, &mut std::io::sink())?;
                    Ok(files)
                });
                Some(Incoming::Files { parts: Some(parts), work: Some(work), folder: to })
            }
            _ => None,
        }
    }

    fn add(&mut self, part: Vec<u8>) -> Result<()> {
        match self {
            Incoming::Data { image, data } => {
                ensure!(data.len() + part.len() <= if *image { MAX_IMAGE } else { MAX_TEXT }, "too large");
                data.extend(part);
            }
            Incoming::Files { parts, work, .. } => {
                if parts.as_ref().is_some_and(|p| p.send(Part::Data(part)).is_err()) {
                    // The other end stopped, and says why.
                    work.take().map(|w| w.join().unwrap_or_else(|_| bail!("it could not be read"))).transpose()?;
                }
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Item> {
        match &mut self {
            Incoming::Data { image: false, data } => Ok(Item::Text(String::from_utf8_lossy(data).replace('\0', ""))),
            Incoming::Data { data, .. } => Ok(Item::Image(std::mem::take(data))),
            Incoming::Files { parts, work, folder } => {
                if let Some(parts) = parts.take() {
                    let _ = parts.send(Part::Done);
                }
                let files = work.take().context("it was refused")?.join().unwrap_or_else(|_| bail!("it could not be read"))?;
                ensure!(!files.is_empty(), "no files");
                folder.clear(); // keep them
                Ok(Item::Files(files))
            }
        }
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        if let Incoming::Files { parts, work, folder } = self
            && !folder.as_os_str().is_empty()
        {
            drop(parts.take());
            let _ = work.take().map(|w| w.join());
            let _ = fs::remove_dir_all(folder);
        }
    }
}

fn prune(folder: &Path) {
    let mut old: Vec<_> = fs::read_dir(folder).into_iter().flatten().filter_map(|e| Some(e.ok()?.path())).collect();
    old.sort(); // the names are times
    for f in old.iter().rev().skip(KEPT) {
        let _ = fs::remove_dir_all(f);
    }
}

/// Turns any name from the VM into one Windows treats as a plain file in the
/// folder it is put in.
pub fn safe_name(name: &str) -> String {
    let hidden = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'); // these turn text around
    let name: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) || hidden(c) { '_' } else { c }).collect();
    let mut name = name.trim_end_matches(['.', ' ']).to_owned();
    if name.is_empty() {
        return "_".into();
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = stem.strip_prefix("COM").or(stem.strip_prefix("LPT")).is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n));
    if numbered || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        name.insert(0, '_');
    }
    let letters: Vec<char> = name.chars().collect();
    if letters.len() > 200 {
        let ending = letters.iter().rposition(|c| *c == '.').map(|i| &letters[i..]).filter(|e| e.len() <= 20).unwrap_or_default();
        name = letters[..200 - ending.len()].iter().chain(ending).collect();
    }
    name
}

/// Writes plain files and folders below `folder` and returns the topmost
/// ones. Links, devices and paths that lead elsewhere are refused.
fn unpack(from: impl Read, folder: &Path) -> Result<Vec<PathBuf>> {
    let (mut tops, mut seen, mut total) = (vec![], HashSet::new(), 0u64);
    let mut archive = tar::Archive::new(from);
    for (n, entry) in archive.entries()?.enumerate() {
        ensure!(n < MAX_COUNT, "too many files");
        let mut entry = entry?;
        let path = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let parts: Vec<_> = path.split('/').filter(|p| !matches!(*p, "" | ".")).collect();
        ensure!(!parts.contains(&".."), "\"{path}\" leaves the folder");
        if parts.is_empty() || parts.len() > 100 {
            continue;
        }
        let target = parts.iter().fold(folder.to_owned(), |f, p| f.join(safe_name(p)));
        ensure!(target.starts_with(folder), "\"{path}\" leaves the folder");
        let top = folder.join(safe_name(parts[0]));
        if seen.insert(top.to_string_lossy().to_lowercase()) {
            tops.push(top);
        }
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        ensure!(kind.is_file(), "\"{path}\" is not a plain file or folder");
        total = total.saturating_add(entry.size());
        ensure!(total <= MAX_FILES, "too large");
        fs::create_dir_all(target.parent().context("no folder")?)?;
        let (mut file, target) = create_new(&target)?;
        std::io::copy(&mut entry, &mut file)?;
        if let Ok(time) = entry.header().mtime() {
            let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(time.min(1 << 34)));
        }
        drop(file);
        // Windows and Office then treat the file like a download.
        mark(&target);
    }
    Ok(tops)
}

/// Says that a file came from elsewhere. It keeps its time, which Windows would
/// change with this.
pub fn mark(file: &Path) {
    let time = fs::metadata(file).and_then(|m| m.modified());
    let mut mark = file.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    let _ = fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
    if let Ok(time) = time {
        let _ = OpenOptions::new().write(true).open(file).and_then(|f| f.set_modified(time));
    }
}

/// Never overwrites: Linux allows names that differ only in case.
fn create_new(path: &Path) -> Result<(File, PathBuf)> {
    let (stem, ending) = (path.file_stem().unwrap_or_default().to_string_lossy(), path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default());
    for n in 1..100 {
        let p = if n == 1 { path.to_owned() } else { path.with_file_name(format!("{stem} ({n}){ending}")) };
        match OpenOptions::new().write(true).create_new(true).open(&p) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            f => return Ok((f?, p)),
        }
    }
    bail!("too many files with the same name")
}

// ---- to the VM

/// Calls `f` for each file and folder. Links and junctions stay behind.
fn walk(path: &Path, f: &mut dyn FnMut(&Path, &fs::Metadata) -> Result<()>) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    if m.is_file() {
        return f(path, &m);
    }
    if m.is_dir() {
        f(path, &m)?;
        for e in fs::read_dir(path)? {
            walk(&e?.path(), f)?;
        }
    }
    Ok(())
}

fn size_of_all(paths: &[PathBuf]) -> Result<u64> {
    let mut total = 0;
    for p in paths {
        walk(p, &mut |_, m| {
            total += if m.is_file() { m.len() } else { 0 };
            ensure!(total <= MAX_FILES, "more than 2 GB was copied; use the shared folder instead");
            Ok(())
        })?;
    }
    Ok(total)
}

fn pack(out: &mut dyn Write, paths: &[PathBuf]) -> Result<()> {
    let mut tar = tar::Builder::new(out);
    for top in paths {
        let parent = top.parent().unwrap_or(top);
        walk(top, &mut |path, m| {
            let name = path.strip_prefix(parent)?.to_string_lossy().replace('\\', "/");
            let mut h = tar::Header::new_gnu();
            h.set_mtime(m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs()));
            if m.is_dir() {
                h.set_entry_type(tar::EntryType::Directory);
                h.set_mode(0o755);
                h.set_size(0);
                return Ok(tar.append_data(&mut h, format!("{name}/"), std::io::empty())?);
            }
            let file = File::open(path)?;
            let size = file.metadata()?.len();
            h.set_entry_type(tar::EntryType::Regular);
            h.set_mode(0o644);
            h.set_size(size);
            // It may shrink meanwhile; the archive must keep its promise.
            Ok(tar.append_data(&mut h, name, file.take(size).chain(std::io::repeat(0)).take(size))?)
        })?;
    }
    Ok(tar.finish()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bridge-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn archive(kind: tar::EntryType, name: &str, size: u64) -> Vec<u8> {
        let mut h = tar::Header::new_gnu();
        h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
        h.set_entry_type(kind);
        h.set_size(size);
        let _ = h.set_link_name("target");
        h.set_cksum();
        let mut a = h.as_bytes().to_vec();
        a.extend(vec![b'x'; (size.min(4096) as usize).next_multiple_of(512)]);
        a.extend([0; 1024]);
        a
    }

    #[test]
    fn hostile_archives_are_refused() {
        use tar::EntryType as T;
        let d = folder("hostile");
        for (kind, name, size) in [
            (T::Regular, "../out", 1), (T::Regular, "a/../../out", 1), (T::Symlink, "link", 0), (T::Link, "hard", 0),
            (T::Fifo, "pipe", 0), (T::Char, "device", 0), (T::Regular, "huge", 3 << 30),
        ] {
            assert!(unpack(&archive(kind, name, size)[..], &d).is_err(), "{name}");
        }
        assert!(!d.with_file_name("out").exists());
        for name in ["/etc/passwd", "C:/Windows/x", "a:stream", "con.txt", "dir\\..\\..\\x"] {
            let got = unpack(&archive(T::Regular, name, 3)[..], &d).unwrap();
            assert!(got.iter().all(|f| f.parent() == Some(&d) && f.exists()), "{name}: {got:?}");
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn names_become_safe() {
        for (name, safe) in [
            ("a.txt", "a.txt"), ("CON", "_CON"), ("com1.txt", "_com1.txt"), ("COM10", "COM10"), ("x. .", "x"), ("...", "_"),
            ("a:b", "a_b"), ("nul .txt", "_nul .txt"), ("ex\u{202e}txt.exe", "ex_txt.exe"), ("räksmörgås", "räksmörgås"),
        ] {
            assert_eq!(safe_name(name), safe);
        }
        let long = safe_name(&format!("{}.docx", "å".repeat(300)));
        assert!(long.chars().count() == 200 && long.ends_with(".docx"));
    }

    #[test]
    fn a_folder_survives_the_way_there_and_back() {
        let (from, to) = (folder("from"), folder("to"));
        let top = from.join("Mapp åäö");
        fs::create_dir_all(top.join("empty")).unwrap();
        fs::write(top.join("a.bin"), vec![7; 700_000]).unwrap();
        let deep = "long name ".repeat(12);
        fs::write(top.join(format!("{deep}x.txt")), "hej").unwrap();
        let mut packed = vec![];
        pack(&mut packed, std::slice::from_ref(&top)).unwrap();
        let got = unpack(&packed[..], &to).unwrap();
        assert_eq!(got, [to.join("Mapp åäö")]);
        assert_eq!(fs::read(got[0].join("a.bin")).unwrap(), vec![7; 700_000]);
        assert_eq!(fs::read(got[0].join(format!("{deep}x.txt"))).unwrap(), b"hej");
        assert!(got[0].join("empty").is_dir());
        assert!(fs::read_to_string(format!("{}:Zone.Identifier", got[0].join("a.bin").display())).unwrap().contains("ZoneId=3"));
        fs::remove_dir_all(from).unwrap();
        fs::remove_dir_all(to).unwrap();
    }

    #[test]
    fn only_a_vm_in_use_reaches_the_clipboard() {
        let d = folder("focus");
        let path = d.join("s");
        let listener = uds_windows::UnixListener::bind(&path).unwrap();
        let mut vm = UnixStream::connect(&path).unwrap();
        let options = Options { layout: "se".into(), to_vm: true, from_vm: true };
        let bridge = Bridge::new(d.join("clipboard"), options, |_| {});
        let (serving, engine) = (bridge.clone(), listener.accept().unwrap().0);
        let thread = std::thread::spawn(move || serving.serve(engine));
        let mut say = |kind: u8, data: &[u8]| {
            vm.write_all(&[b"CLX1", &[kind][..], &(data.len() as u32).to_be_bytes(), data].concat()).unwrap();
        };
        let mut text = |t: &str| {
            say(BEGIN, br#"{"kind":"text"}"#);
            say(DATA, t.as_bytes());
            say(END, br#"{"ok":true}"#);
            say(HELLO, b"{}");
            std::thread::sleep(Duration::from_millis(150));
            bridge.take()
        };
        assert_eq!(text("before"), None);
        assert!(!bridge.wants());
        bridge.focus(true);
        assert!(bridge.wants());
        assert_eq!(text("hej"), Some(Item::Text("hej".into())));
        bridge.set(Options { layout: "us".into(), to_vm: false, from_vm: false });
        assert!(!bridge.wants());
        assert_eq!(text("closed"), None);
        vm.shutdown(std::net::Shutdown::Both).unwrap();
        thread.join().unwrap().unwrap();
        fs::remove_dir_all(d).unwrap();
    }
}
