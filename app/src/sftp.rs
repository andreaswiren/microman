//! The files of a computer over SSH, for the files panel. They use the
//! connection of a terminal that is logged in, so nothing is asked twice.
//! The requests are those of files.rs.

use std::io::SeekFrom;
use std::sync::Arc;

use anyhow::{Context as _, Result, bail, ensure};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use russh::client::Handle;
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};

use crate::ssh::Client;

/// Bytes of a file in one answer.
const PART: u64 = 2 << 20;
/// Bytes of a file to edit.
const LARGEST: u64 = 1 << 20;
const DEEPEST: usize = 60;

#[derive(Clone)]
pub struct Remote(Arc<Inner>);

struct Inner {
    runtime: tokio::runtime::Handle,
    session: Arc<Handle<Client>>,
    sftp: tokio::sync::Mutex<Option<Arc<SftpSession>>>,
    /// The threads, if the connection is only for this.
    own: Option<tokio::runtime::Runtime>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // This also ends the connection. It may happen on one of these threads.
        if let Some(own) = self.own.take() {
            own.shutdown_background();
        }
    }
}

impl Remote {
    /// Call it on the connection's own threads.
    pub fn new(session: Arc<Handle<Client>>, own: Option<tokio::runtime::Runtime>) -> Self {
        Self(Arc::new(Inner { runtime: tokio::runtime::Handle::current(), session, sftp: Default::default(), own }))
    }

    /// The connection has ended.
    pub fn over(&self) -> bool {
        self.0.session.is_closed()
    }

    /// Waits for the answer.
    pub fn ask(&self, q: Value) -> Result<Value> {
        let (tell, answer) = std::sync::mpsc::channel();
        let inner = self.0.clone();
        self.0.runtime.spawn(async move {
            let _ = tell.send(inner.answer(&q).await);
        });
        // The threads end with the connection.
        answer.recv().context("the connection has ended")?
    }
}

fn plain(e: SftpError) -> anyhow::Error {
    match e {
        SftpError::Status(s) => match s.status_code {
            StatusCode::PermissionDenied => anyhow::anyhow!("you may not do this there"),
            StatusCode::NoSuchFile => anyhow::anyhow!("it is not there any more"),
            _ if !s.error_message.is_empty() => anyhow::anyhow!("the server says: {}", crate::files::shown(&s.error_message)),
            _ => anyhow::anyhow!("the server could not do this"),
        },
        e => anyhow::anyhow!("no answer from the server: {e}"),
    }
}

fn text<'a>(q: &'a Value, name: &str) -> Result<&'a str> {
    q[name].as_str().with_context(|| format!("{name} is missing"))
}

fn path<'a>(q: &'a Value, name: &str) -> Result<&'a str> {
    let p = text(q, name)?;
    ensure!((p.starts_with('/') || p == "." || p.starts_with("./")) && !p.split('/').any(|p| p == "..") && !p.contains('\0'), "this is not a full path");
    Ok(p)
}

/// Not the folders that everything else is in.
fn changeable(p: &str) -> Result<&str> {
    ensure!(!p.split('/').all(|p| matches!(p, "" | ".")), "this folder cannot be changed");
    Ok(p)
}

fn name(q: &Value) -> Result<&str> {
    let n = text(q, "name")?;
    ensure!(!matches!(n, "" | "." | "..") && !n.contains(['/', '\0']) && n.len() < 256, "this name cannot be used");
    Ok(n)
}

fn below(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}

fn stamp(a: &FileAttributes) -> String {
    format!("{} {}", a.mtime.unwrap_or(0), a.len())
}

async fn there(s: &SftpSession, p: &str) -> bool {
    s.symlink_metadata(p).await.is_ok()
}

async fn free(s: &SftpSession, folder: &str, name: &str) -> String {
    let (base, end) = match name.char_indices().skip(1).find(|(_, c)| *c == '.') {
        Some((i, _)) if !name.starts_with('.') => name.split_at(i),
        _ => (name, ""),
    };
    let mut to = below(folder, name);
    for n in 2..1000 {
        if !there(s, &to).await {
            break;
        }
        to = below(folder, &format!("{base} ({n}){end}"));
    }
    to
}

impl Inner {
    async fn open(&self) -> Result<Arc<SftpSession>> {
        let mut sftp = self.sftp.lock().await;
        if let Some(s) = &*sftp {
            return Ok(s.clone());
        }
        let channel = self.session.channel_open_session().await.context("the server allows no more channels")?;
        channel.request_subsystem(true, "sftp").await?;
        let s = Arc::new(SftpSession::new(channel.into_stream()).await.ok().context("this server gives no access to files (SFTP)")?);
        s.set_timeout(60);
        Ok(sftp.insert(s).clone())
    }

    async fn answer(&self, q: &Value) -> Result<Value> {
        let s = self.open().await?;
        let result = self.work(&s, q).await;
        // Tried again from the start after the channel broke.
        if result.is_err() && s.canonicalize(".").await.is_err() {
            *self.sftp.lock().await = None;
        }
        result
    }

    async fn work(&self, s: &SftpSession, q: &Value) -> Result<Value> {
        let paths = || q["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|p| path(&json!({ "p": p }), "p").and_then(changeable).map(String::from)).collect::<Result<Vec<_>>>();
        Ok(match text(q, "op")? {
            "list" => {
                let mut more = false;
                let mut entries = vec![];
                for e in s.read_dir(path(q, "path")?).await.map_err(plain)? {
                    let about = e.metadata();
                    let Ok(name) = e.file_name().into_string() else {
                        more = true;
                        continue;
                    };
                    if name == "." || name == ".." {
                        continue;
                    }
                    let (dir, link) = (about.file_type().is_dir(), about.file_type().is_symlink());
                    entries.push((!dir, name.to_lowercase(), json!({ "name": name, "dir": dir, "link": link, "size": about.len(), "time": about.mtime.unwrap_or(0) })));
                }
                entries.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
                more |= entries.len() > crate::files::MOST;
                let entries: Vec<_> = entries.into_iter().take(crate::files::MOST).map(|e| e.2).collect();
                json!({ "entries": entries, "more": more, "fixed": false, "trash": false })
            }
            "read" => {
                let p = path(q, "path")?;
                let about = s.metadata(p).await.map_err(plain)?;
                ensure!(about.file_type().is_file(), "this is not a file");
                let mut data = vec![];
                s.open(p).await.map_err(plain)?.take(LARGEST + 1).read_to_end(&mut data).await?;
                ensure!(data.len() as u64 <= LARGEST, "only files up to 1 MB can be edited here");
                json!({ "data": BASE64_STANDARD.encode(data), "time": stamp(&about) })
            }
            "write" => {
                // What a link points to is changed, not the link.
                let p = s.canonicalize(path(q, "path")?).await.map_err(plain)?.into_string().ok().context("this name cannot be used")?;
                let about = s.metadata(p.as_str()).await.map_err(plain)?;
                ensure!(about.file_type().is_file(), "this is not a file");
                if q["time"].as_str().is_some_and(|t| t != stamp(&about)) {
                    return Ok(json!({ "changed": true }));
                }
                let data = BASE64_STANDARD.decode(text(q, "data")?)?;
                if !self.replace(s, &p, &about, &data).await {
                    let mut f = s.open_with_flags(p.as_str(), OpenFlags::WRITE | OpenFlags::TRUNCATE).await.map_err(plain)?;
                    f.write_all(&data).await?;
                    f.close().await?;
                }
                json!({ "time": stamp(&s.metadata(p.as_str()).await.map_err(plain)?) })
            }
            "get" => {
                let mut f = s.open(path(q, "path")?).await.map_err(plain)?;
                ensure!(f.metadata().await.map_err(plain)?.file_type().is_file(), "this is not a file");
                f.seek(SeekFrom::Start(q["at"].as_u64().unwrap_or(0))).await?;
                let mut data = vec![];
                (&mut f).take(PART).read_to_end(&mut data).await?;
                let _ = f.close().await;
                json!({ "data": BASE64_STANDARD.encode(&data), "end": (data.len() as u64) < PART })
            }
            "put" => {
                let at = q["at"].as_u64().unwrap_or(0);
                let how = if at == 0 { OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE } else { OpenFlags::WRITE };
                let mut f = s.open_with_flags(changeable(path(q, "path")?)?, how).await.map_err(plain)?;
                f.seek(SeekFrom::Start(at)).await?;
                f.write_all(&BASE64_STANDARD.decode(text(q, "data")?)?).await?;
                f.close().await?;
                json!({})
            }
            "place" => {
                let (from, to) = (changeable(path(q, "path")?)?, free(s, path(q, "to")?, name(q)?).await);
                if let Some(t) = q["time"].as_u64().and_then(|t| u32::try_from(t).ok()) {
                    let _ = s.set_metadata(from, FileAttributes { atime: Some(t), mtime: Some(t), ..FileAttributes::empty() }).await;
                }
                s.rename(from, to.as_str()).await.map_err(plain)?;
                json!({ "path": to })
            }
            "new" => {
                let (folder, name) = (path(q, "path")?, name(q)?);
                let to = if q["free"] == true { free(s, folder, name).await } else { below(folder, name) };
                ensure!(!there(s, &to).await, "there is already something with this name");
                if q["dir"] == true {
                    s.create_dir(to.as_str()).await.map_err(plain)?;
                } else {
                    s.open_with_flags(to.as_str(), OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE).await.map_err(plain)?.close().await?;
                }
                json!({ "path": to })
            }
            "rename" => {
                let from = changeable(path(q, "path")?)?;
                let to = below(from.rsplit_once('/').map_or(".", |(up, _)| up), name(q)?);
                if to != from {
                    ensure!(!there(s, &to).await, "there is already something with this name");
                    s.rename(from, to.as_str()).await.map_err(plain)?;
                }
                json!({ "path": to })
            }
            op @ ("copy" | "move") => {
                let (folder, mut made) = (path(q, "to")?, vec![]);
                for from in paths()? {
                    let (up, name) = from.rsplit_once('/').context("this cannot be copied")?;
                    ensure!(!format!("{folder}/").starts_with(&format!("{from}/")), "{} cannot be put into itself", crate::files::shown(name));
                    if op == "move" && up == folder.trim_end_matches('/') {
                        made.push(from);
                        continue;
                    }
                    let to = free(s, folder, name).await;
                    if op == "move" {
                        s.rename(from.as_str(), to.as_str()).await.map_err(plain)?;
                    } else {
                        Box::pin(copy(s, &from, &to, 0)).await?;
                    }
                    made.push(to);
                }
                json!({ "paths": made })
            }
            "delete" => {
                ensure!(q["forever"] == true, "this can only be deleted for good");
                for p in paths()? {
                    Box::pin(delete(s, &p, 0)).await?;
                }
                json!({})
            }
            other => bail!("\"{other}\" is not known"),
        })
    }

    /// Puts a new file in place of the old one, so that a lost connection cannot
    /// leave half of it. False: it could not be the same but for its content.
    async fn replace(&self, s: &SftpSession, p: &str, about: &FileAttributes, data: &[u8]) -> bool {
        let new = format!("{}/.microman-{:016x}.new", p.rsplit_once('/').map_or("", |(up, _)| up), u64::from_le_bytes(crate::passkey::random::<8>()));
        let done = async {
            let mut f = s.open_with_flags(new.as_str(), OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE).await.ok()?;
            let same = FileAttributes { permissions: about.permissions.map(|m| m & 0o7777), ..FileAttributes::empty() };
            s.set_metadata(new.as_str(), same).await.ok()?;
            f.write_all(data).await.ok()?;
            f.close().await.ok()?;
            let is = s.metadata(new.as_str()).await.ok()?;
            if (is.uid, is.gid, is.permissions) != (about.uid, about.gid, about.permissions) {
                return None;
            }
            s.posix_rename(new.as_str(), p).await.ok()?.then_some(())
        };
        let done = done.await.is_some();
        if !done {
            let _ = s.remove_file(new.as_str()).await;
        }
        done
    }
}

/// Through this PC, because servers seldom copy by themselves. Without links.
async fn copy(s: &SftpSession, from: &str, to: &str, depth: usize) -> Result<()> {
    ensure!(depth < DEEPEST, "the folders are too deep");
    let about = s.symlink_metadata(from).await.map_err(plain)?;
    if about.file_type().is_dir() {
        s.create_dir(to).await.map_err(plain)?;
        for e in s.read_dir(from).await.map_err(plain)? {
            let Ok(name) = e.file_name().into_string() else { continue };
            if name != "." && name != ".." && !name.contains('/') && (e.file_type().is_dir() || e.file_type().is_file()) {
                Box::pin(copy(s, &below(from, &name), &below(to, &name), depth + 1)).await?;
            }
        }
        return Ok(());
    }
    ensure!(about.file_type().is_file(), "{} is not a file", crate::files::shown(from));
    let mut a = s.open(from).await.map_err(plain)?;
    let mut b = s.open_with_flags(to, OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE).await.map_err(plain)?;
    let mut data = vec![0; 256 << 10];
    loop {
        let n = a.read(&mut data).await?;
        if n == 0 {
            break;
        }
        b.write_all(&data[..n]).await?;
    }
    b.close().await?;
    let _ = s.set_metadata(to, FileAttributes { permissions: about.permissions.map(|m| m & 0o777), ..FileAttributes::empty() }).await;
    Ok(())
}

/// A link is removed, not what it points to.
async fn delete(s: &SftpSession, p: &str, depth: usize) -> Result<()> {
    ensure!(depth < DEEPEST, "the folders are too deep");
    if !s.symlink_metadata(p).await.map_err(plain)?.file_type().is_dir() {
        return s.remove_file(p).await.map_err(plain);
    }
    for e in s.read_dir(p).await.map_err(plain)? {
        let name = e.file_name().into_string().ok().context("a name in this folder cannot be read")?;
        if name != "." && name != ".." && !name.contains('/') {
            Box::pin(delete(s, &below(p, &name), depth + 1)).await?;
        }
    }
    s.remove_dir(p).await.map_err(plain)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::Ordering::Relaxed;

    use serde_json::{Value, json};

    use super::{changeable, name, path};
    use crate::files::{self, Entry};
    use crate::ssh::{self, Connection, Login, Quiet};
    use crate::ssh_server::{PASSWORD, Server, serve};
    use crate::transfer::{self, Progress};

    /// Only the checks themselves. No server is asked, so nothing can be deleted
    /// if one of them is wrong.
    #[test]
    fn what_must_not_be_touched_is_refused_before_any_server_is_asked() {
        for p in ["/", "//", ".", "./", "/.", "./.", ""] {
            assert!(changeable(p).is_err(), "{p:?}");
        }
        assert!(changeable("./a").is_ok() && changeable("/home/anna/a").is_ok());
        for p in ["./../x", "/a/../b", "a", "", "..", "/a\0"] {
            assert!(path(&json!({ "path": p }), "path").is_err(), "{p:?}");
        }
        for n in ["", ".", "..", "a/b", "../x", "a\0"] {
            assert!(name(&json!({ "name": n })).is_err(), "{n:?}");
        }
        assert!(name(&json!({ "name": "a..b å" })).is_ok());
    }

    /// The server only knows one new temporary folder (sftp_server.rs).
    #[test]
    fn files_over_ssh() {
        let top = std::env::temp_dir().join(format!("microman-sftp-{}", std::process::id()));
        let (home, pc) = (top.join("home"), top.join("pc"));
        fs::create_dir_all(home.join("Docs/Old")).unwrap();
        fs::create_dir_all(pc.join("Up/Deep/Empty")).unwrap();
        fs::write(home.join("Docs/a.txt"), "one").unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let mut c = Connection { host: "127.0.0.1".into(), port: listener.local_addr().unwrap().port(), ..Connection::default() };
        runtime.spawn(serve(listener, Server::with_files(&home)));

        // Nothing is sent to a server whose key nobody has accepted.
        let login = |password: &str| Login { user: "anna".into(), password: password.to_owned().into(), ..Login::default() };
        assert!(matches!(ssh::quietly(&c, &login("")).unwrap(), Quiet::Login(false)));
        let Quiet::New(key) = ssh::quietly(&c, &login(PASSWORD)).unwrap() else { panic!("not asked about the key") };
        c.host_key = key;
        assert!(matches!(ssh::quietly(&c, &login("wrong")).unwrap(), Quiet::Login(true)));
        let Quiet::In(remote) = ssh::quietly(&c, &login(PASSWORD)).unwrap() else { panic!("not logged in") };
        let other = Connection { host_key: ssh::new_pair("x").unwrap().1, ..c.clone() };
        assert!(ssh::quietly(&other, &login(PASSWORD)).err().unwrap().to_string().contains("another key"));

        let ask = |q: Value| remote.ask(q);
        let list = |folder: &str| files::listing(ask(json!({ "op": "list", "path": folder })).unwrap()).unwrap().entries;
        let names = |folder: &str| -> Vec<String> { list(folder).into_iter().map(|e| e.name).collect() };
        assert_eq!((names("."), names("./Docs")), (vec!["Docs".to_owned()], vec!["Old".to_owned(), "a.txt".to_owned()]));

        // Edit, and notice that somebody else did.
        let read = ask(json!({ "op": "read", "path": "./Docs/a.txt" })).unwrap();
        assert_eq!(read["data"], "b25l");
        ask(json!({ "op": "write", "path": "./Docs/a.txt", "data": "dHdvIQ==", "time": read["time"] })).unwrap();
        assert_eq!(fs::read_to_string(home.join("Docs/a.txt")).unwrap(), "two!");
        assert_eq!(ask(json!({ "op": "write", "path": "./Docs/a.txt", "data": "b25l", "time": "1 1" })).unwrap()["changed"], true);

        ask(json!({ "op": "new", "path": "./Docs", "name": "Ny å", "dir": true })).unwrap();
        assert!(ask(json!({ "op": "new", "path": "./Docs", "name": "Ny å", "dir": true })).is_err());
        ask(json!({ "op": "rename", "path": "./Docs/Ny å", "name": "B" })).unwrap();
        ask(json!({ "op": "copy", "paths": ["./Docs/a.txt", "./Docs/Old"], "to": "./Docs/B" })).unwrap();
        ask(json!({ "op": "copy", "paths": ["./Docs/a.txt"], "to": "./Docs" })).unwrap();
        ask(json!({ "op": "move", "paths": ["./Docs/a.txt"], "to": "./Docs/Old" })).unwrap();
        assert!(ask(json!({ "op": "move", "paths": ["./Docs/B"], "to": "./Docs/B/Old" })).is_err());
        assert_eq!((names("./Docs"), names("./Docs/B")), (vec!["B".to_owned(), "Old".to_owned(), "a (2).txt".to_owned()], vec!["Old".to_owned(), "a.txt".to_owned()]));

        // Both ways: larger than one part, exactly parts, and empty.
        let large: Vec<u8> = (0..5_000_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        fs::write(pc.join("Up/large.bin"), &large).unwrap();
        fs::write(pc.join("Up/Deep/exact.bin"), &large[..4 << 20]).unwrap();
        fs::write(pc.join("Up/Deep/nothing"), "").unwrap();
        let p = Progress::default();
        let before = std::time::Instant::now();
        assert_eq!(transfer::upload(&ask, &[pc.join("Up")], "./Docs", &p).unwrap(), ["./Docs/Up"]);
        println!("9 MB up in {:?}", before.elapsed());
        assert!(fs::read(home.join("Docs/Up/large.bin")).unwrap() == large);
        assert_eq!(names("./Docs/Up/Deep"), ["Empty", "exact.bin", "nothing"]);
        // Never over what is there.
        assert_eq!(transfer::upload(&ask, &[pc.join("Up/Deep")], "./Docs/Up", &p).unwrap(), ["./Docs/Up/Deep (2)"]);
        let up = list("./Docs").into_iter().find(|e| e.name == "Up").unwrap();
        let before = std::time::Instant::now();
        assert_eq!(transfer::download(&ask, &[("./Docs/Up".into(), up)], &pc, &p).unwrap(), [pc.join("Up (2)")]);
        println!("13 MB down in {:?}", before.elapsed());
        assert!(fs::read(pc.join("Up (2)/large.bin")).unwrap() == large);
        assert_eq!((fs::read(pc.join("Up (2)/Deep/exact.bin")).unwrap().len(), fs::read(pc.join("Up (2)/Deep/nothing")).unwrap().len()), (4 << 20, 0));
        let time = |f: &str| fs::metadata(pc.join(f)).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(time("Up (2)/large.bin"), time("Up/large.bin"));

        // Stopped in between: nothing half stays.
        let p = Progress::default();
        let stopping = |q: Value| {
            if q["op"] == "put" {
                p.stop.store(true, Relaxed);
            }
            remote.ask(q)
        };
        assert!(transfer::upload(&stopping, &[pc.join("Up/large.bin")], "./Docs/Old", &p).is_err());
        assert_eq!(names("./Docs/Old"), ["a.txt"]);

        ask(json!({ "op": "delete", "paths": ["./Docs/Up", "./Docs/a (2).txt"], "forever": true })).unwrap();
        assert_eq!(names("./Docs"), ["B", "Old"]);
        assert!(!remote.over());
        drop(runtime);
        (0..50).take_while(|_| !remote.over()).for_each(|_| std::thread::sleep(std::time::Duration::from_millis(100)));
        assert!(remote.over() && remote.ask(json!({ "op": "list", "path": "." })).is_err());
        drop(remote);
        fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn a_server_cannot_choose_where_things_go() {
        let to = std::env::temp_dir().join(format!("microman-names-{}", std::process::id()));
        fs::create_dir_all(&to).unwrap();
        let one = |name: &str, dir: bool, link: bool| json!({ "name": name, "dir": dir, "link": link, "size": 1, "time": 1 });
        let ask = |q: Value| -> anyhow::Result<Value> {
            Ok(match q["op"].as_str().unwrap() {
                "get" => json!({ "data": "eA==", "end": true }),
                _ => json!({ "entries": [one("a\\..\\..\\b", false, false), one("nul", false, false), one("../c", false, false), one("way", true, true)], "more": false, "fixed": false, "trash": false }),
            })
        };
        let entry = |name: &str, dir| (format!("./{name}"), Entry { name: name.into(), dir, link: false, size: 1, time: 1 });
        let p = Progress::default();
        let got = transfer::download(&ask, &[entry("..\\..\\evil.txt", false), entry("x:y", true)], &to, &p).unwrap();
        assert!(got.iter().all(|g| g.parent() == Some(&to)), "{got:?}");
        assert_eq!(fs::read_dir(&got[1]).unwrap().count(), 2);
        assert!(p.left_out.load(Relaxed) >= 1);
        assert!(fs::read_to_string(format!("{}:Zone.Identifier", got[0].display())).unwrap().contains("ZoneId=3"));
        // A file that never ends.
        let endless = |_: Value| -> anyhow::Result<Value> { Ok(json!({ "data": "A".repeat(4 << 20), "end": false })) };
        assert!(transfer::download(&endless, &[entry("big", false)], &to, &Progress::default()).is_err());
        assert_eq!(fs::read_dir(&to).unwrap().count(), 2);
        fs::remove_dir_all(to).unwrap();
    }
}
