//! Files on this PC and in VMs, shown the same way. Both sides answer the same
//! requests: `answer` here for the data folders, and compact-files in a VM.

use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::os::windows::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context as _, Result, bail, ensure};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde::Deserialize;
use serde_json::{Value, json};
use uds_windows::UnixStream;

/// Entries of one folder.
pub const MOST: usize = 2000;
/// Bytes of a file to edit.
const LARGEST: u64 = 1 << 20;
/// Bytes of a file in one answer.
const PART: u64 = 2 << 20;

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub link: bool,
    pub size: u64,
    pub time: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// Not everything is shown.
    pub more: bool,
    /// Nothing in it may be changed.
    pub fixed: bool,
    /// What is deleted can be brought back.
    pub trash: bool,
}

/// A VM's answer is not to be trusted: a name must be only that.
pub fn listing(answer: Value) -> Result<Listing> {
    let mut l: Listing = serde_json::from_value(answer)?;
    let all = l.entries.len();
    l.entries.retain(|e| !e.name.is_empty() && e.name != "." && e.name != ".." && !e.name.contains(['/', '\0']));
    l.entries.truncate(MOST);
    l.more |= l.entries.len() < all;
    Ok(l)
}

/// A name without letters that could make it look like another one.
pub fn shown(name: &str) -> String {
    let odd = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    name.chars().map(|c| if odd(c) { '\u{fffd}' } else { c }).collect()
}

/// Asks a running VM. `socket`: of its process.
pub fn ask_vm(socket: &Path, request: &Value) -> Result<Value> {
    let mut stream = UnixStream::connect(socket).context("the VM is not running")?;
    stream.write_all(format!("{}\n", json!({ "id": 1, "op": "files", "request": request })).as_bytes())?;
    for line in BufReader::new(stream).lines() {
        let mut m: Value = serde_json::from_str(&line?)?;
        if m["id"] == 1 {
            return match m["error"].as_str() {
                Some(e) => bail!("{e}"),
                None => Ok(m["ok"].take()),
            };
        }
    }
    bail!("the VM stopped before it answered")
}

/// What the file browser may do on this PC.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    /// Nothing outside these.
    pub roots: Vec<PathBuf>,
    /// Folders of VMs, and of system images. Changing them here would damage a
    /// VM, so they can only be looked at and copied from.
    pub fixed: Vec<PathBuf>,
    /// Of locked VMs.
    pub closed: Vec<PathBuf>,
}

fn real(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path).with_context(|| path.display().to_string())
}

fn within(path: &Path, any: &[PathBuf]) -> bool {
    any.iter().filter_map(|p| real(p).ok()).any(|p| path.starts_with(p))
}

impl Rules {
    /// The path without links, if it may be seen.
    pub fn see(&self, path: &str) -> Result<PathBuf> {
        let path = Path::new(path);
        ensure!(path.is_absolute() && !path.components().any(|c| c == Component::ParentDir), "this is not a full path");
        // The thing itself is not followed, only the way to it.
        let full = match (path.parent(), path.file_name()) {
            (Some(up), Some(name)) if !self.roots.iter().any(|r| r == path) => real(up)?.join(name),
            _ => real(path)?,
        };
        ensure!(within(&full, &self.roots), "this is not in one of Microman's folders");
        ensure!(!within(&full, &self.closed), "the VM is locked");
        Ok(full)
    }

    fn is_fixed(&self, full: &Path) -> bool {
        within(full, &self.fixed)
    }

    /// A folder to put something in.
    pub fn into(&self, path: &str) -> Result<PathBuf> {
        let full = self.see(path)?;
        ensure!(!is_link(&full)? && full.is_dir(), "this is not a folder");
        ensure!(!self.is_fixed(&full), "VMs use this folder, so it cannot be changed here");
        Ok(full)
    }

    /// Something to rename, move or delete.
    fn change(&self, path: &str) -> Result<PathBuf> {
        let full = self.see(path)?;
        let holds = |any: &[PathBuf]| any.iter().filter_map(|p| real(p).ok()).any(|p| p.starts_with(&full));
        ensure!(!self.is_fixed(&full) && !holds(&self.fixed), "VMs use this, so it cannot be changed here");
        ensure!(!holds(&self.roots), "Microman needs this folder. Choose another one in Settings");
        fs::symlink_metadata(&full)?;
        Ok(full)
    }
}

pub fn is_link(path: &Path) -> Result<bool> {
    Ok(fs::symlink_metadata(path)?.is_symlink())
}

/// Whether Windows can use it as a name.
pub fn check_name(name: &str) -> Result<&str> {
    let base = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let device = matches!(&base[..], "CON" | "PRN" | "AUX" | "NUL")
        || base.strip_prefix("COM").or(base.strip_prefix("LPT")).is_some_and(|n| n.chars().count() == 1 && !n.starts_with(|c: char| c.is_ascii_alphabetic()));
    let bad = name.is_empty() || name.ends_with(['.', ' ']) || name.chars().any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c));
    ensure!(!bad && !device && name.encode_utf16().count() < 256, "Windows cannot use this name");
    Ok(name)
}

/// The name, or "name (2)" if it is taken.
pub fn free(folder: &Path, name: &OsStr) -> PathBuf {
    let name = Path::new(name);
    let base = name.file_stem().unwrap_or_default().to_string_lossy();
    let end = name.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut to = folder.join(name);
    for n in 2.. {
        if fs::symlink_metadata(&to).is_err() {
            break;
        }
        to = folder.join(format!("{base} ({n}){end}"));
    }
    to
}

/// False: links in it were left out.
fn copy(from: &Path, to: &Path) -> Result<bool> {
    let about = fs::symlink_metadata(from)?;
    if about.is_symlink() {
        return Ok(false);
    }
    if !about.is_dir() {
        fs::copy(from, to).with_context(|| from.file_name().unwrap_or_default().to_string_lossy().into_owned())?;
        return Ok(true);
    }
    fs::create_dir(to)?;
    let mut all = true;
    for e in fs::read_dir(from)? {
        let e = e?;
        all &= copy(&e.path(), &to.join(e.file_name()))?;
    }
    Ok(all)
}

/// Only drives in this PC have a Recycle Bin.
fn has_bin(path: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(p)) = path.components().next() else { return false };
    let (std::path::Prefix::Disk(d) | std::path::Prefix::VerbatimDisk(d)) = p.kind() else { return false };
    let root: Vec<u16> = format!("{}:\\", d as char).encode_utf16().chain([0]).collect();
    // SAFETY: the text ends with a zero.
    unsafe { GetDriveTypeW(root.as_ptr()) == 3 }
}

pub fn recycle(path: &Path) -> Result<()> {
    use windows_sys::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW};
    // The shell does not know the long form of a path.
    let plain = PathBuf::from(path.to_string_lossy().trim_start_matches(r"\\?\"));
    let from: Vec<u16> = plain.as_os_str().encode_wide().chain([0, 0]).collect();
    // SAFETY: all zeros is valid here, and the list of paths ends with two.
    let code = unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        // Windows itself asks if something is too large for the Recycle Bin.
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING) as u16;
        SHFileOperationW(&mut op)
    };
    ensure!(code == 0 && fs::symlink_metadata(path).is_err(), "it was not deleted. A program may be using it");
    Ok(())
}

fn stamp(about: &fs::Metadata) -> String {
    about.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(String::new(), |d| d.as_nanos().to_string())
}

fn text<'a>(q: &'a Value, name: &str) -> Result<&'a str> {
    q[name].as_str().context("the request is not complete")
}

/// The file that parts are written to.
fn part(rules: &Rules, q: &Value) -> Result<PathBuf> {
    let path = Path::new(text(q, "path")?);
    let name = path.file_name().and_then(OsStr::to_str).context("this is not a full path")?;
    Ok(rules.into(&path.parent().context("this is not a full path")?.to_string_lossy())?.join(check_name(name)?))
}

/// The same requests as compact-files, for folders on this PC.
pub fn answer(q: &Value, rules: &Rules) -> Result<Value> {
    let paths = || q["paths"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let plain = |p: &Path| {
        let p = p.to_string_lossy();
        match p.strip_prefix(r"\\?\UNC\") {
            Some(p) => format!(r"\\{p}"),
            None => p.trim_start_matches(r"\\?\").to_owned(),
        }
    };
    Ok(match text(q, "op")? {
        "list" => {
            let folder = rules.see(text(q, "path")?)?;
            ensure!(!is_link(&folder)?, "links are not followed");
            let mut more = false;
            let mut entries = vec![];
            for e in fs::read_dir(&folder)? {
                let e = e?;
                let (Ok(about), Ok(name)) = (e.metadata(), e.file_name().into_string()) else {
                    more = true;
                    continue;
                };
                let time = about.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                entries.push((!about.is_dir(), name.to_lowercase(), json!({ "name": name, "dir": about.is_dir(), "link": about.is_symlink(), "size": about.len(), "time": time })));
            }
            entries.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
            more |= entries.len() > MOST;
            let entries: Vec<_> = entries.into_iter().take(MOST).map(|e| e.2).collect();
            json!({ "entries": entries, "more": more, "fixed": rules.is_fixed(&folder), "trash": has_bin(&folder) })
        }
        "read" => {
            let path = rules.see(text(q, "path")?)?;
            let about = fs::symlink_metadata(&path)?;
            ensure!(about.is_file(), "this is not a file");
            ensure!(about.len() <= LARGEST, "only files up to 1 MB can be edited here");
            json!({ "data": BASE64_STANDARD.encode(fs::read(&path)?), "time": stamp(&about) })
        }
        "write" => {
            let path = rules.change(text(q, "path")?)?;
            let about = fs::symlink_metadata(&path)?;
            ensure!(about.is_file(), "this is not a file");
            if q["time"].as_str().is_some_and(|t| t != stamp(&about)) {
                return Ok(json!({ "changed": true }));
            }
            ensure!(!about.permissions().readonly(), "this file is read-only");
            let data = BASE64_STANDARD.decode(text(q, "data")?)?;
            // A new file in its place, so that a full disk cannot leave half of it.
            let new = free(path.parent().context("no folder")?, OsStr::new(&format!(".microman-{}.new", std::process::id())));
            let result = fs::write(&new, data).and_then(|()| fs::rename(&new, &path));
            if result.is_err() {
                let _ = fs::remove_file(&new);
            }
            result?;
            json!({ "time": stamp(&fs::metadata(&path)?) })
        }
        "get" => {
            let path = rules.see(text(q, "path")?)?;
            ensure!(fs::symlink_metadata(&path)?.is_file(), "this is not a file");
            let mut file = fs::File::open(&path)?;
            file.seek(SeekFrom::Start(q["at"].as_u64().unwrap_or(0)))?;
            let mut data = vec![];
            file.take(PART).read_to_end(&mut data)?;
            json!({ "data": BASE64_STANDARD.encode(&data), "end": (data.len() as u64) < PART })
        }
        "put" => {
            let (path, at) = (part(rules, q)?, q["at"].as_u64().unwrap_or(0));
            let mut file = if at == 0 { fs::File::create_new(&path)? } else { fs::OpenOptions::new().write(true).open(&path)? };
            file.seek(SeekFrom::Start(at))?;
            file.write_all(&BASE64_STANDARD.decode(text(q, "data")?)?)?;
            json!({})
        }
        "place" => {
            let path = part(rules, q)?;
            let to = free(&rules.into(text(q, "to")?)?, OsStr::new(check_name(text(q, "name")?)?));
            if let Some(time) = q["time"].as_u64() {
                let _ = fs::OpenOptions::new().write(true).open(&path)?.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(time.min(1 << 34)));
            }
            fs::rename(&path, &to)?;
            json!({ "path": plain(&to) })
        }
        "new" => {
            let folder = rules.into(text(q, "path")?)?;
            let name = check_name(text(q, "name")?)?;
            let path = if q["free"] == true { free(&folder, OsStr::new(name)) } else { folder.join(name) };
            if q["dir"] == true {
                fs::create_dir(&path)?;
            } else {
                fs::File::create_new(&path)?;
            }
            json!({ "path": plain(&path) })
        }
        "rename" => {
            let path = rules.change(text(q, "path")?)?;
            let to = path.with_file_name(check_name(text(q, "name")?)?);
            // The same name in other letters is the same file.
            let same = to.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase();
            ensure!(same || fs::symlink_metadata(&to).is_err(), "there is already something with this name");
            fs::rename(&path, &to)?;
            json!({ "path": plain(&to) })
        }
        op @ ("copy" | "move") => {
            let (folder, moves) = (rules.into(text(q, "to")?)?, op == "move");
            let mut made = vec![];
            for path in paths() {
                let from = if moves { rules.change(path)? } else { rules.see(path)? };
                let name = from.file_name().context("a whole drive cannot be copied")?.to_owned();
                let label = name.to_string_lossy();
                ensure!(!is_link(&from)?, "{label} is a link, which cannot be copied here");
                ensure!(!folder.starts_with(&from), "{label} cannot be put into itself");
                if moves && from.parent() == Some(&folder) {
                    made.push(plain(&from));
                    continue;
                }
                let to = free(&folder, &name);
                if !moves || fs::rename(&from, &to).is_err() {
                    let all = copy(&from, &to)?;
                    // On another drive: gone here only when all of it is there.
                    if moves {
                        ensure!(all, "{label} was copied without the links in it, and not removed here");
                        if from.is_dir() { fs::remove_dir_all(&from)? } else { fs::remove_file(&from)? }
                    }
                }
                made.push(plain(&to));
            }
            json!({ "paths": made })
        }
        "delete" => {
            for path in paths() {
                let path = rules.change(path)?;
                if has_bin(&path) {
                    recycle(&path)?;
                } else {
                    ensure!(q["forever"] == true, "this can only be deleted for good");
                    if fs::symlink_metadata(&path)?.is_dir() { fs::remove_dir_all(&path)? } else { fs::remove_file(&path)? }
                }
            }
            json!({})
        }
        other => bail!("\"{other}\" is not known"),
    })
}

/// A file's text, as the editor needs it and as it was.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    /// Windows' line endings.
    crlf: bool,
    /// The mark some programs put first.
    mark: bool,
}

pub fn to_text(data: &str) -> Result<(String, Shape)> {
    let data = BASE64_STANDARD.decode(data)?;
    let text = String::from_utf8(data).ok().filter(|t| !t.contains('\0')).context("this is not a text file")?;
    let mark = text.starts_with('\u{feff}');
    let crlf = text.contains("\r\n");
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    Ok((text, Shape { crlf, mark }))
}

pub fn to_data(text: &str, shape: Shape) -> String {
    let text = text.replace("\r\n", "\n");
    let text = if shape.crlf { text.replace('\n', "\r\n") } else { text };
    BASE64_STANDARD.encode(format!("{}{text}", if shape.mark { "\u{feff}" } else { "" }))
}

#[cfg(test)]
mod tests {
    use super::{Rules, answer, check_name, fs, json, listing, shown, to_data, to_text};

    #[test]
    fn text_comes_back_as_it_was() {
        use base64::Engine as _;
        for t in ["", "a\nb", "a\r\nb\r\n", "\u{feff}å\r\n", "one"] {
            let data = base64::prelude::BASE64_STANDARD.encode(t);
            let (text, shape) = to_text(&data).unwrap();
            assert!(!text.contains('\r') && to_data(&text, shape) == data, "{t:?}");
        }
        assert!(to_text("AAEC").is_err() && to_text("/w==").is_err());
    }

    #[test]
    fn a_vm_cannot_send_paths_as_names() {
        let entry = |name: &str| json!({ "name": name, "dir": false, "link": false, "size": 1, "time": 1 });
        let l = listing(json!({ "entries": [entry("a"), entry("../b"), entry(".."), entry("")], "more": false, "fixed": false, "trash": true })).unwrap();
        assert!(l.entries.len() == 1 && l.more);
        assert_eq!(shown("exe\u{202e}txt.\n"), "exe\u{fffd}txt.\u{fffd}");
        for bad in ["", "a:b", "nul", "COM1.txt", "a.", "a/b", r"a\b", "x?"] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
        assert!(check_name("Common å (2).txt").is_ok() && check_name("command.txt").is_ok());
    }

    #[test]
    fn only_what_is_allowed_is_changed() {
        let top = std::env::temp_dir().join(format!("microman files {}", std::process::id()));
        for f in ["Shared/in", "VMs/paw/logs", "Outside", "VMs/secret"] {
            fs::create_dir_all(top.join(f)).unwrap();
        }
        let p = |name: &str| top.join(name).to_string_lossy().replace('/', "\\");
        fs::write(p("Shared/a.txt"), "one").unwrap();
        fs::write(p("VMs/paw/disk.qcow2"), "disk").unwrap();
        fs::write(p("Outside/x"), "x").unwrap();
        fs::write(p("VMs/secret/x"), "x").unwrap();
        let rules = Rules { roots: vec![top.join("Shared"), top.join("VMs")], fixed: vec![top.join("VMs/paw"), top.join("VMs/secret")], closed: vec![top.join("VMs/secret")] };
        let ask = |q| answer(&q, &rules);
        let names = |folder: &str| -> Vec<_> { listing(ask(json!({ "op": "list", "path": p(folder) })).unwrap()).unwrap().entries.into_iter().map(|e| e.name).collect() };
        assert_eq!(names("Shared"), ["in", "a.txt"]);

        // Edit, and notice that somebody else did.
        let read = ask(json!({ "op": "read", "path": p("Shared/a.txt") })).unwrap();
        let write = |time: &serde_json::Value, data: &str| ask(json!({ "op": "write", "path": p("Shared/a.txt"), "data": data, "time": time }));
        let new = write(&read["time"], "dHdv").unwrap();
        assert_eq!(fs::read_to_string(p("Shared/a.txt")).unwrap(), "two");
        fs::write(p("Shared/a.txt"), "three").unwrap();
        assert_eq!(write(&json!("1"), "dHdv").unwrap()["changed"], true);
        assert!(new["time"].is_string() && write(&json!(null), "dHdv").is_ok());

        // Make, rename, copy and move.
        ask(json!({ "op": "new", "path": p("Shared"), "name": "b", "dir": true })).unwrap();
        assert!(ask(json!({ "op": "new", "path": p("Shared"), "name": "b", "dir": true })).is_err());
        ask(json!({ "op": "rename", "path": p("Shared/b"), "name": "B" })).unwrap();
        assert!(ask(json!({ "op": "rename", "path": p("Shared/B"), "name": "a.txt" })).is_err());
        ask(json!({ "op": "copy", "paths": [p("Shared/a.txt"), p("VMs/paw/disk.qcow2")], "to": p("Shared") })).unwrap();
        ask(json!({ "op": "move", "paths": [p("Shared/a.txt")], "to": p("Shared/B") })).unwrap();
        assert!(ask(json!({ "op": "move", "paths": [p("Shared/B")], "to": p("Shared/B") })).is_err());
        assert_eq!(names("Shared"), ["B", "in", "a (2).txt", "disk.qcow2"]);
        assert_eq!(names("Shared/B"), ["a.txt"]);

        // Not a VM's own files, not what is locked, and nothing outside.
        for bad in [
            json!({ "op": "delete", "paths": [p("VMs/paw/disk.qcow2")], "forever": true }),
            json!({ "op": "rename", "path": p("VMs/paw"), "name": "x" }),
            json!({ "op": "new", "path": p("VMs/paw"), "name": "x", "dir": false }),
            json!({ "op": "write", "path": p("VMs/paw/disk.qcow2"), "data": "" }),
            json!({ "op": "move", "paths": [p("Shared")], "to": p("VMs") }),
            json!({ "op": "list", "path": p("VMs/secret") }),
            json!({ "op": "copy", "paths": [p("VMs/secret/x")], "to": p("Shared") }),
            json!({ "op": "read", "path": p("Outside/x") }),
            json!({ "op": "read", "path": p("Shared") + "\\..\\Outside\\x" }),
            json!({ "op": "copy", "paths": [p("Shared/a (2).txt")], "to": p("Outside") }),
        ] {
            assert!(ask(bad.clone()).is_err(), "{bad}");
        }

        // A junction, which needs no administrator, does not lead out.
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J", &p("Shared/way"), &p("Outside")]).output().unwrap();
        assert!(made.status.success());
        assert!(ask(json!({ "op": "list", "path": p("Shared/way") })).is_err());
        assert!(ask(json!({ "op": "read", "path": p("Shared/way/x") })).is_err());
        assert!(ask(json!({ "op": "copy", "paths": [p("Shared/way")], "to": p("Shared/in") })).is_err());
        fs::remove_dir(p("Shared/way")).unwrap();
        assert!(fs::read(p("Outside/x")).is_ok());

        ask(json!({ "op": "delete", "paths": [p("Shared/disk.qcow2"), p("Shared/B")] })).unwrap();
        assert_eq!(names("Shared"), ["in", "a (2).txt"]);
        fs::remove_dir_all(top).unwrap();
    }
}
