//! Files and folders between this PC and a VM or a computer over SSH. The other
//! side is only asked for lists and parts of files (compact-files, sftp.rs),
//! and what it answers is not to be trusted.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context as _, Result, ensure};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};

use crate::files;

/// Bytes sent at once.
const PART: usize = 2 << 20;
const MOST: u64 = 200_000;
const DEEPEST: usize = 60;

/// How far it is, and whether to go on.
#[derive(Default)]
pub struct Progress {
    pub bytes: AtomicU64,
    pub files: AtomicU64,
    /// Links and such, and names or folders that could not be read.
    pub left_out: AtomicU64,
    pub stop: AtomicBool,
}

impl Progress {
    fn go_on(&self) -> Result<()> {
        ensure!(!self.stop.load(Relaxed), "stopped");
        Ok(())
    }

    fn one_more(&self) -> Result<()> {
        ensure!(self.files.fetch_add(1, Relaxed) < MOST, "these are too many files at once");
        self.go_on()
    }
}

/// Removes what was not finished.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

type Ask<'a> = &'a dyn Fn(Value) -> Result<Value>;

fn below(folder: &str, name: &str) -> String {
    let mark = crate::browser::mark(folder);
    format!("{}{mark}{name}", folder.trim_end_matches(mark))
}

/// `paths`: what each is, with its folder's list entry. Gives what was made.
pub fn download(ask: Ask, paths: &[(String, files::Entry)], to: &Path, p: &Progress) -> Result<Vec<PathBuf>> {
    let mut made = vec![];
    for (path, entry) in paths {
        if let Some(new) = fetch(ask, path, entry, to, 0, p).with_context(|| files::shown(&entry.name))? {
            made.push(new);
        }
    }
    Ok(made)
}

fn fetch(ask: Ask, path: &str, entry: &files::Entry, to: &Path, depth: usize, p: &Progress) -> Result<Option<PathBuf>> {
    if entry.link || depth > DEEPEST {
        p.left_out.fetch_add(1, Relaxed);
        return Ok(None);
    }
    p.one_more()?;
    // Windows gets a name that it can use, and never one that is taken.
    let target = files::free(to, OsStr::new(&crate::bridge::safe_name(&entry.name)));
    ensure!(target.parent() == Some(to), "the name leaves the folder");
    if entry.dir {
        fs::create_dir(&target)?;
        let list = files::listing(ask(json!({ "op": "list", "path": path }))?)?;
        if list.more {
            p.left_out.fetch_add(1, Relaxed);
        }
        for e in &list.entries {
            fetch(ask, &below(path, &e.name), e, &target, depth + 1, p).with_context(|| files::shown(&e.name))?;
        }
        return Ok(Some(target));
    }
    let part = Part(to.join(format!(".microman-{:016x}.part", u64::from_le_bytes(crate::passkey::random::<8>()))));
    let mut file = File::create_new(&part.0)?;
    let mut at = 0;
    loop {
        p.go_on()?;
        let answer = match ask(json!({ "op": "get", "path": path, "at": at })) {
            // Such as a pipe, a device, or a file of somebody else in a whole folder.
            Err(_) if at == 0 && depth > 0 => {
                p.left_out.fetch_add(1, Relaxed);
                return Ok(None);
            }
            answer => answer?,
        };
        let data = BASE64_STANDARD.decode(answer["data"].as_str().context("no answer")?)?;
        file.write_all(&data)?;
        at += data.len() as u64;
        p.bytes.fetch_add(data.len() as u64, Relaxed);
        // It could go on for ever otherwise. A log may have grown a little.
        ensure!(at <= entry.size.saturating_mul(2).saturating_add(64 << 20), "it is much larger than it said");
        if answer["end"] == true || data.is_empty() {
            break;
        }
    }
    let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(entry.time.clamp(0, 1 << 34) as u64));
    drop(file);
    fs::rename(&part.0, &target)?;
    crate::bridge::mark(&target);
    Ok(Some(target))
}

/// Gives the paths there.
pub fn upload(ask: Ask, from: &[PathBuf], to: &str, p: &Progress) -> Result<Vec<String>> {
    let mut made = vec![];
    for path in from {
        let name = path.file_name().context("a whole drive cannot be copied")?.to_string_lossy().into_owned();
        if let Some(new) = send(ask, path, &name, to, 0, p).with_context(|| name.clone())? {
            made.push(new);
        }
    }
    Ok(made)
}

fn send(ask: Ask, path: &Path, name: &str, to: &str, depth: usize, p: &Progress) -> Result<Option<String>> {
    if files::is_link(path)? || depth > DEEPEST {
        p.left_out.fetch_add(1, Relaxed);
        return Ok(None);
    }
    p.one_more()?;
    let said = |answer: Value| answer["path"].as_str().map(String::from).context("no answer");
    if path.is_dir() {
        let there = said(ask(json!({ "op": "new", "path": to, "name": name, "dir": true, "free": true }))?)?;
        for e in fs::read_dir(path)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            send(ask, &e.path(), &name, &there, depth + 1, p).with_context(|| name.clone())?;
        }
        return Ok(Some(there));
    }
    let mut file = File::open(path)?;
    let time = file.metadata()?.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs());
    let part = below(to, &format!(".microman-{:016x}.part", u64::from_le_bytes(crate::passkey::random::<8>())));
    let mut begun = false;
    let result = (|| {
        let mut at = 0u64;
        loop {
            p.go_on()?;
            let mut data = vec![];
            (&mut file).take(PART as u64).read_to_end(&mut data)?;
            if data.is_empty() && at > 0 {
                break;
            }
            ask(json!({ "op": "put", "path": part, "at": at, "data": BASE64_STANDARD.encode(&data) }))?;
            begun = true;
            at += data.len() as u64;
            p.bytes.fetch_add(data.len() as u64, Relaxed);
            if data.len() < PART {
                break;
            }
        }
        said(ask(json!({ "op": "place", "path": part, "to": to, "name": name, "time": time }))?)
    })();
    if result.is_err() && begun {
        let _ = ask(json!({ "op": "delete", "paths": [part], "forever": true }));
    }
    result.map(Some)
}

/// What to say when it is done, if there is something to say.
pub fn remark(p: &Progress) -> Option<String> {
    match p.left_out.load(Relaxed) {
        0 => None,
        1 => Some("One item was left out: a link, or something that cannot be read.".into()),
        n => Some(format!("{n} items were left out: links, or what cannot be read.")),
    }
}
