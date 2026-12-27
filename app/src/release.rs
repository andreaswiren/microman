//! Finds the newest release of an ISO file on a web server.
//!
//! An address may have * where the version is, in the name of a folder or of
//! the file: the server's list of files is read, and the highest one is taken.

use std::cmp::Ordering;
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use anyhow::{Context as _, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};

const LIST: u64 = 8 << 20;
/// How many versions are looked into when the highest has no file yet.
const DEPTH: usize = 4;

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub url: String,
    pub file: String,
    /// In hex, of SHA-256 or SHA-512. Empty: none is published there.
    pub sum: String,
}

/// 9 comes before 10.
fn compare(a: &str, b: &str) -> Ordering {
    let pieces = |s: &str| {
        let mut out: Vec<(u128, String)> = vec![];
        let mut rest = s;
        while !rest.is_empty() {
            let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            let (number, more) = rest.split_at(digits);
            let words = more.find(|c: char| c.is_ascii_digit()).unwrap_or(more.len());
            let (word, more) = more.split_at(words);
            out.push((number.parse().unwrap_or(0), word.to_owned()));
            rest = more;
        }
        out
    };
    pieces(a).cmp(&pieces(b))
}

/// Whether `name` is `pattern` with a version for each *: it starts with a
/// digit, and is no test release.
pub fn matches(pattern: &str, name: &str) -> bool {
    let Some((before, after)) = pattern.split_once('*') else { return pattern == name };
    let Some(rest) = name.strip_prefix(before) else { return false };
    // What stands before the * can already be a part of the version.
    let begins = rest.starts_with(|c: char| c.is_ascii_digit()) || before.ends_with(|c: char| c.is_ascii_digit());
    let lower = name.to_lowercase();
    if !begins || ["beta", "alpha", "_rc", "-rc", "preview"].iter().any(|w| lower.contains(w) && !pattern.contains(w)) {
        return false;
    }
    (0..=rest.len()).filter(|n| rest.is_char_boundary(*n)).any(|n| if after.contains('*') { ends(after, &rest[n..]) } else { &rest[n..] == after })
}

fn ends(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((before, after)) => name.strip_prefix(before).is_some_and(|rest| (0..=rest.len()).filter(|n| rest.is_char_boundary(*n)).any(|n| ends(after, &rest[n..]))),
    }
}

/// The names in a server's list of files. Folders end with /.
fn names(html: &str) -> Vec<String> {
    let mut out = vec![];
    for part in html.split("href=").skip(1) {
        let Some(quote) = part.chars().next().filter(|c| matches!(c, '"' | '\'')) else { continue };
        let Some(link) = part[1..].split(quote).next() else { continue };
        let link = link.split(['?', '#']).next().unwrap_or_default().replace("%2B", "+").replace("%2b", "+");
        let folder = link.ends_with('/');
        let name = link.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        let plain = !name.is_empty() && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+~".contains(c));
        if plain {
            out.push(format!("{name}{}", if folder { "/" } else { "" }));
        }
    }
    out.sort_by(|a, b| compare(b, a));
    out.dedup();
    out
}

pub struct Web {
    agent: ureq::Agent,
    safe: bool,
}

impl Web {
    pub fn new() -> Self {
        // Tests have a server of their own on this PC.
        let safe = !(cfg!(feature = "driver") && std::env::var_os("MICROMAN_TEST_WEB").is_some());
        Web { agent: crate::update::web(safe), safe }
    }

    fn text(&self, url: &str) -> Result<String> {
        let mut answer = self.agent.get(url).call().with_context(|| url.to_owned())?;
        Ok(answer.body_mut().with_config().limit(LIST).lossy_utf8(true).read_to_string()?)
    }

    /// `checksum`: the file with checksums next to it, where {file} is its name.
    pub fn find(&self, address: &str, checksum: &str) -> Result<Found> {
        check(address, self.safe)?;
        let (scheme, rest) = address.split_once("://").expect("checked");
        let parts: Vec<_> = rest.split('/').collect();
        if parts[0] == "github.com" && parts.len() == 7 && parts[3] == "releases" && parts[4] == "download" && address.contains('*') {
            return self.on_github(&parts);
        }
        let base = format!("{scheme}://{}/", parts[0]);
        let mut found = self.walk(&base, &parts[1..])?;
        if !checksum.is_empty() {
            found.sum = self.sum(&found, checksum)?;
        }
        Ok(found)
    }

    fn walk(&self, base: &str, parts: &[&str]) -> Result<Found> {
        let (part, more) = parts.split_first().context("the address has no file name")?;
        if !part.contains('*') {
            return match more {
                [] => Ok(Found { url: format!("{base}{part}"), file: part.to_string(), sum: String::new() }),
                _ => self.walk(&format!("{base}{part}/"), more),
            };
        }
        let list = names(&self.text(base)?);
        let fits = list.iter().filter(|n| n.ends_with('/') != more.is_empty() && matches(part, n.trim_end_matches('/')));
        let mut why = None;
        for name in fits.take(DEPTH) {
            if more.is_empty() {
                return Ok(Found { url: format!("{base}{name}"), file: name.clone(), sum: String::new() });
            }
            match self.walk(&format!("{base}{name}"), more) {
                Ok(found) => return Ok(found),
                Err(e) => why = why.or(Some(e)),
            }
        }
        Err(why.unwrap_or_else(|| anyhow::anyhow!("{base} has nothing named {part}")))
    }

    fn on_github(&self, parts: &[&str]) -> Result<Found> {
        #[derive(Deserialize)]
        struct Release {
            assets: Vec<Asset>,
        }
        #[derive(Deserialize)]
        struct Asset {
            name: String,
            digest: Option<String>,
            browser_download_url: String,
        }
        let release: Release = serde_json::from_str(&self.text(&format!("https://api.github.com/repos/{}/{}/releases/latest", parts[1], parts[2]))?)?;
        let asset = release.assets.into_iter().find(|a| matches(parts[6], &a.name)).with_context(|| format!("the newest release has nothing named {}", parts[6]))?;
        let sum = asset.digest.and_then(|d| d.strip_prefix("sha256:").map(str::to_owned)).unwrap_or_default();
        Ok(Found { url: asset.browser_download_url, file: asset.name, sum })
    }

    fn sum(&self, found: &Found, checksum: &str) -> Result<String> {
        let folder = &found.url[..found.url.len() - found.file.len()];
        let name = checksum.replace("{file}", &found.file);
        let name = match name.contains('*') {
            true => names(&self.text(folder)?).into_iter().find(|n| matches(&name, n)).with_context(|| format!("there is no {name}"))?,
            false => name,
        };
        sum_in(&self.text(&format!("{folder}{name}"))?, &found.file).with_context(|| format!("{name} says nothing about {}", found.file))
    }

    /// Into `to`, which then exists only if it is complete.
    pub fn download(&self, found: &Found, to: &Path, progress: &Progress) -> Result<()> {
        let part = PathBuf::from(format!("{}.part", to.display()));
        let result = self.fetch(found, &part, progress).and_then(|()| Ok(fs::rename(&part, to).with_context(|| format!("{} cannot be replaced. Is a VM using it?", to.display()))?));
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result
    }

    fn fetch(&self, found: &Found, part: &Path, progress: &Progress) -> Result<()> {
        let answer = self.agent.get(&found.url).call()?;
        let size = answer.body().content_length();
        progress.size.store(size.unwrap_or(0), Relaxed);
        let mut from = answer.into_body().into_reader();
        let mut file = fs::File::create(part).with_context(|| format!("{} cannot be written", part.display()))?;
        let (mut short, mut long) = (Sha256::new(), Sha512::new());
        let is_long = found.sum.len() == 128;
        let (mut buffer, mut done) = (vec![0; 1 << 18], 0u64);
        loop {
            ensure!(!progress.stop.load(Relaxed), "stopped");
            let n = from.read(&mut buffer).context("the connection broke")?;
            if n == 0 {
                break;
            }
            if is_long { long.update(&buffer[..n]) } else { short.update(&buffer[..n]) }
            file.write_all(&buffer[..n]).context("it cannot be saved")?;
            done += n as u64;
            progress.done.store(done, Relaxed);
        }
        file.sync_all()?;
        ensure!(size.is_none_or(|s| s == done), "the download is not complete");
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let sum = if is_long { hex(&long.finalize()) } else { hex(&short.finalize()) };
        ensure!(found.sum.is_empty() || sum == found.sum, "the download does not match its checksum");
        Ok(())
    }
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub size: AtomicU64,
    pub stop: AtomicBool,
}

/// "hash  name", "hash *name" and "SHA256 (name) = hash". A file with only a hash is about its own ISO file.
fn sum_in(text: &str, file: &str) -> Option<String> {
    let hash = |w: &str| matches!(w.len(), 64 | 128) && w.bytes().all(|b| b.is_ascii_hexdigit());
    let lines = || text.lines().map(str::trim).filter(|l| !l.is_empty());
    let named = lines().find_map(|line| {
        let words: Vec<_> = line.split_whitespace().collect();
        let about = words.iter().any(|w| w.trim_start_matches(['*', '(']).trim_end_matches(')').rsplit('/').next() == Some(file));
        words.iter().find(|w| about && hash(w)).map(|w| w.to_lowercase())
    });
    named.or_else(|| match lines().collect::<Vec<_>>()[..] {
        [one] if hash(one) => Some(one.to_lowercase()),
        _ => None,
    })
}

/// Whether an address can be used.
pub fn check(address: &str, safe: bool) -> Result<()> {
    let rest = address.strip_prefix("https://").or_else(|| address.strip_prefix("http://").filter(|_| !safe));
    let rest = rest.context("The address must start with https://")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host.is_empty() || host.contains(['*', '@', ' ']) {
        bail!("The address needs the name of a server, without *");
    }
    let file = path.rsplit('/').next().unwrap_or_default().split('?').next().unwrap_or_default().to_lowercase();
    ensure!(file.ends_with(".iso") || file.ends_with(".zip"), "The address must end with the name of an .iso file, or a .zip with one in it");
    ensure!(!path.split('/').any(|p| p == ".."), "The address cannot have ..");
    Ok(())
}

/// Takes the ISO file out of a zip.
pub fn unzip(zip: &Path) -> Result<PathBuf> {
    let mut archive = zip::ZipArchive::new(fs::File::open(zip)?)?;
    let name = archive.file_names().filter_map(Result::ok).find(|n| n.to_lowercase().ends_with(".iso")).context("there is no ISO file in it")?.into_owned();
    let file = Path::new(&*name).file_name().context("there is no ISO file in it")?;
    let to = zip.with_file_name(file);
    let part = PathBuf::from(format!("{}.part", to.display()));
    std::io::copy(&mut archive.by_name(&name)?, &mut fs::File::create(&part)?)?;
    drop(archive);
    fs::rename(&part, &to)?;
    fs::remove_file(zip)?;
    Ok(to)
}

/// Whether the file is on this PC already, with the right checksum.
pub fn is_here(found: &Found, file: &Path) -> bool {
    fn sum<D: Digest>(file: &Path) -> std::io::Result<String>
    where
        D: std::io::Write,
    {
        let mut hash = D::new();
        std::io::copy(&mut fs::File::open(file)?, &mut hash)?;
        Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }
    let sum = match found.sum.len() {
        64 => sum::<Sha256>(file),
        128 => sum::<Sha512>(file),
        _ => return false,
    };
    sum.is_ok_and(|s| s.eq_ignore_ascii_case(&found.sum))
}

#[cfg(test)]
mod tests {
    use super::{Web, check, compare, matches, names, sum_in};

    #[test]
    fn the_highest_release_is_taken() {
        let html = r#"<a href="../">up</a><a href="24.04.5/">x</a><a href='9.10/'>x</a><a href="noble/">x</a><a href="/a/b/26.04/">x</a><a href="?C=N;O=D">x</a><a href="./26.10/">x</a>"#;
        let all: Vec<_> = names(html).into_iter().filter(|n| matches("*", n.trim_end_matches('/'))).collect();
        assert_eq!(all, ["26.10/", "26.04/", "24.04.5/", "9.10/"]);
        assert!(compare("a-9.iso", "a-10.iso").is_lt() && compare("3.25.1", "3.25.0").is_gt());
    }

    #[test]
    fn only_real_releases_match() {
        let ubuntu = "ubuntu-*-desktop-amd64.iso";
        assert!(matches(ubuntu, "ubuntu-26.10-desktop-amd64.iso"));
        assert!(!matches(ubuntu, "ubuntu-26.10-beta-desktop-amd64.iso") && !matches(ubuntu, "ubuntu-26.10-desktop-amd64.iso.zsync"));
        assert!(!matches("debian-*-amd64-netinst.iso", "debian-mac-13.8.0-amd64-netinst.iso"));
        assert!(!matches("alpine-virt-*-x86_64.iso", "alpine-virt-3.25.0_rc2-x86_64.iso"));
        assert!(matches("26.04*", "26.04.1") && matches("26.04*", "26.04") && !matches("26.04*", "26.10"));
        assert!(matches("a-*-b-*.iso", "a-1-b-2.iso") && !matches("a-*-b-*.iso", "a-1-c-2.iso"));
    }

    #[test]
    fn checksums_are_read() {
        let (a, b) = ("a".repeat(64), "B".repeat(128));
        let text = format!("# comment\n{a}  other.iso\n{b} *./x.iso\nSHA256 (y.iso) = {a}\n");
        assert_eq!(sum_in(&text, "x.iso"), Some(b.to_lowercase()));
        assert_eq!(sum_in(&text, "y.iso"), Some(a.clone()));
        assert_eq!(sum_in(&text, "z.iso"), None);
        assert_eq!(sum_in(&format!("{a}\n"), "z.iso"), Some(a));
    }

    #[test]
    fn addresses_are_checked() {
        for bad in ["http://a.b/x.iso", "https://*/x.iso", "https://a.b/x.exe", "https://a.b/", "x.iso", "https://a.b/../x.iso", "https://u@a.b/x.iso"] {
            assert!(check(bad, true).is_err(), "{bad}");
        }
        assert!(check("https://a.b/*/x-*.iso", true).is_ok());
    }

    /// Asks the real servers, but downloads no ISO file.
    #[test]
    #[ignore]
    fn every_source_has_a_release_now() {
        let mut wrong = vec![];
        let all = crate::iso::builtin();
        std::thread::scope(|s| {
            let asked: Vec<_> = all.iter().filter(|i| !i.address.is_empty()).map(|i| (i, s.spawn(|| Web::new().find(&i.address, &i.checksum)))).collect();
            for (i, found) in asked {
                match found.join().unwrap() {
                    Ok(f) => println!("{}: {} {}", i.name, f.url, if f.sum.is_empty() { "no checksum" } else { "checksum" }),
                    Err(e) => wrong.push(format!("{}: {e:#}", i.name)),
                }
            }
        });
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}
