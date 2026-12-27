//! New versions of the app, from the brand's GitHub releases.
//!
//! A release holds `<id>.exe`. GitHub states its SHA-256, and only a download
//! that matches is used.

use std::{
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::settings::Updates;
use crate::{Microman, brand, icon, tray};

const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
    url: String,
    size: u64,
    sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Unknown,
    Checking,
    Newest,
    Available(Release),
    /// Percent.
    Downloading(Release, u32),
    Failed(String),
}

#[derive(Deserialize)]
struct Answer {
    tag_name: String,
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

/// 1.2.3 as numbers. Anything else, such as a test version, is not a version.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Option<Vec<u32>> = version.strip_prefix('v').unwrap_or(version).split('.').map(|p| p.parse().ok()).collect();
    parts?.try_into().ok()
}

fn read(answer: Answer, now: &str) -> Result<Option<Release>> {
    let new = numbers(&answer.tag_name).with_context(|| format!("the newest release is named {}, not like v1.2.3", answer.tag_name))?;
    if new <= numbers(now).context("this version has no number")? {
        return Ok(None);
    }
    let file = format!("{}.exe", brand::ID);
    let asset = answer.assets.into_iter().find(|a| a.name.eq_ignore_ascii_case(&file));
    let asset = asset.with_context(|| format!("release {} has no {file}", answer.tag_name))?;
    let sha256 = asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).filter(|d| d.len() == 64);
    Ok(Some(Release {
        version: new.map(|n| n.to_string()).join("."),
        notes: answer.body.unwrap_or_default(),
        sha256: sha256.with_context(|| format!("release {} has no checksum", answer.tag_name))?.to_lowercase(),
        url: asset.browser_download_url,
        size: asset.size,
    }))
}

/// owner/name in what the user typed, which may be the address of the page.
pub fn repository(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches('/');
    let text = text.strip_prefix("https://").unwrap_or(text);
    let text = text.strip_prefix("github.com/").unwrap_or(text);
    let text = text.trim_end_matches("/releases/latest").trim_end_matches("/releases");
    let parts: Vec<_> = text.split('/').collect();
    let plain = |p: &&str| !p.is_empty() && !p.starts_with('.') && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    (parts.len() == 2 && parts.iter().all(plain)).then(|| parts.join("/"))
}

/// Where to ask, and whether it must be https. None: no release page is known.
/// `chosen` is from the settings.
fn address(chosen: &str) -> Option<(String, bool)> {
    #[cfg(feature = "driver")]
    if let Ok(test) = std::env::var("MICROMAN_TEST_RELEASES") {
        return Some((test, false));
    }
    let place = repository(if chosen.is_empty() { brand::RELEASES } else { chosen })?;
    Some((format!("https://api.github.com/repos/{place}/releases/latest"), true))
}

pub fn web(safe: bool) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).root_certs(ureq::tls::RootCerts::PlatformVerifier);
    ureq::Agent::config_builder()
        .https_only(safe)
        .tls_config(tls.build())
        .user_agent(brand::ID)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn check(chosen: &str) -> Result<Option<Release>> {
    let (url, safe) = address(chosen).context("no release address")?;
    let mut answer = match web(safe).get(&url).header("Accept", "application/vnd.github+json").call() {
        // A repository without releases.
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        other => other?,
    };
    read(answer.body_mut().read_json()?, env!("CARGO_PKG_VERSION"))
}

/// A file whose size and checksum are known beforehand.
pub fn get(url: &str, size: u64, sha256: &str, to: &Path) -> Result<()> {
    let release = Release { version: String::new(), notes: String::new(), url: url.into(), size, sha256: sha256.into() };
    download(&release, true, to, |_| ())
}

/// Downloads the new version next to this one.
fn download(release: &Release, safe: bool, to: &Path, mut progress: impl FnMut(u32)) -> Result<()> {
    let answer = web(safe).get(&release.url).call()?;
    let mut from = answer.into_body().into_reader().take(release.size + 1);
    let mut file = fs::File::create(to).with_context(|| format!("{} cannot be written", to.display()))?;
    let (mut hash, mut buffer, mut done, mut told) = (Sha256::new(), vec![0; 1 << 16], 0u64, 0);
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        file.write_all(&buffer[..n])?;
        done += n as u64;
        let percent = (done * 100 / release.size.max(1)).min(100) as u32;
        if percent != told {
            told = percent;
            progress(percent);
        }
    }
    file.sync_all()?;
    let sum: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    ensure!(done == release.size && sum == release.sha256, "the download is damaged");
    Ok(())
}

fn beside(exe: &Path, end: &str) -> PathBuf {
    exe.with_extension(end)
}

/// Puts the new file in place of a running one, which Windows lets us rename
/// but not overwrite. `old` can be deleted after the next start.
fn swap(exe: &Path) -> Result<()> {
    let (new, old) = (beside(exe, "new"), beside(exe, "old"));
    let _ = fs::remove_file(&old);
    fs::rename(exe, &old).context("this version cannot be replaced")?;
    if let Err(e) = fs::rename(&new, exe) {
        fs::rename(&old, exe).context("the old version could not be put back")?;
        bail!("the new version could not be put in place: {e}");
    }
    Ok(())
}

/// Left over from an update.
pub fn clean() {
    if let Ok(exe) = std::env::current_exe() {
        for end in ["old", "new"] {
            let _ = fs::remove_file(beside(&exe, end));
        }
    }
}

impl Microman {
    pub fn can_update(&self) -> bool {
        address(&self.settings.releases).is_some()
    }

    /// Kept when it is empty or can be used.
    pub fn typed_release_page(&mut self, cx: &mut Context<Self>) {
        let text = self.release_page.read(cx).value().trim().to_owned();
        let place = if text.is_empty() { Some(String::new()) } else { repository(&text) };
        if let Some(place) = place.filter(|p| *p != self.settings.releases) {
            // What was found elsewhere no longer counts.
            if !matches!(self.update, State::Downloading(..)) {
                self.update = State::Unknown;
            }
            self.settings.releases = place;
            self.save_settings(cx);
        }
        cx.notify();
    }

    pub fn watch_updates(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            while this
                .update(cx, |this, cx| {
                    if this.settings.updates != Updates::Off {
                        this.check_updates(cx);
                    }
                })
                .is_ok()
            {
                cx.background_executor().timer(EVERY).await;
            }
        })
        .detach();
    }

    pub fn check_updates(&mut self, cx: &mut Context<Self>) {
        if !self.can_update() || matches!(self.update, State::Checking | State::Downloading(..)) {
            return;
        }
        self.update = State::Checking;
        cx.notify();
        let chosen = self.settings.releases.clone();
        let found = cx.background_executor().spawn(async move { check(&chosen) });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                this.update = match found {
                    Ok(None) => State::Newest,
                    Ok(Some(release)) => State::Available(release),
                    Err(e) => State::Failed(format!("{e:#}")),
                };
                this.update_quietly(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Installs by itself, but never while someone is using the app.
    pub fn update_quietly(&mut self, cx: &mut Context<Self>) {
        let unused = self.in_tray && self.tiles.popped.is_empty() && self.remotes.is_empty() && self.backing_up.is_none() && !self.locks.asking;
        if self.settings.updates == Updates::Automatic && unused && matches!(self.update, State::Available(_)) {
            self.install(cx);
        }
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        let State::Available(release) = self.update.clone() else { return };
        let Ok(exe) = std::env::current_exe() else { return };
        self.update = State::Downloading(release.clone(), 0);
        cx.notify();
        let (tell, mut told) = futures::channel::mpsc::unbounded();
        let safe = address(&self.settings.releases).is_none_or(|a| a.1);
        let (wanted, to) = (release.clone(), beside(&exe, "new"));
        let work = cx.background_executor().spawn(async move {
            download(&wanted, safe, &to, |percent| drop(tell.unbounded_send(percent))).inspect_err(|_| drop(fs::remove_file(&to)))
        });
        cx.spawn(async move |this, cx| {
            while let Some(percent) = futures::StreamExt::next(&mut told).await {
                let _ = this.update(cx, |this, cx| {
                    this.update = State::Downloading(release.clone(), percent);
                    cx.notify();
                });
            }
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                // It may have become busy during the download.
                let result = result.and_then(|()| {
                    ensure!(this.backing_up.is_none(), "a backup is running");
                    swap(&exe)?;
                    let mut next = std::process::Command::new(&exe);
                    next.args([tray::AFTER, &std::process::id().to_string()]);
                    if this.in_tray {
                        next.arg(tray::QUIET);
                    }
                    next.spawn().context("the new version did not start")
                });
                match result {
                    Ok(_) => this.quit(cx),
                    Err(e) => this.update = State::Failed(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ask_update(release: &Release, app: Entity<Self>, window: &mut Window, cx: &mut App) {
        let release = release.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let app = app.clone();
            let size = release.size.div_ceil(1 << 20);
            let notes: String = release.notes.chars().take(600).collect();
            alert
                .title(format!("Update to {} {}?", brand::NAME, release.version))
                .description(format!("{notes}\n\nDownloads {size} MB, then {} restarts. Protected VMs are locked again.", brand::NAME))
                .confirm()
                .ok_text("Update and restart")
                .ok_variant(ButtonVariant::Primary)
                .on_ok(move |_, _, cx| {
                    app.update(cx, |this, cx| this.install(cx));
                    true
                })
        });
    }

    /// Below the places on the left, when there is something to say.
    pub fn update_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let button = Button::new("update-app").small().icon(icon("download"));
        match &self.update {
            State::Available(release) => {
                let release = release.clone();
                Some(button.label(format!("Update to {}", release.version)).primary().on_click(cx.listener(move |_, _, window, cx| {
                    Self::ask_update(&release, cx.entity(), window, cx);
                })))
            }
            State::Downloading(_, percent) => Some(button.label(format!("Updating, {percent}%")).disabled(true)),
            _ => None,
        }
    }

    pub fn update_text(&self) -> String {
        match &self.update {
            _ if !self.can_update() => "Give the release page above to look for new versions".into(),
            State::Unknown => "Not checked yet".into(),
            State::Checking => "Checking".into(),
            State::Newest => "You have the newest version".into(),
            State::Available(r) => format!("Version {} is ready to install", r.version),
            State::Downloading(r, percent) => format!("Downloading {}, {percent}%", r.version),
            State::Failed(why) => format!("Did not work: {why}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Answer, Asset, beside, brand, fs, read, repository, swap};

    #[test]
    fn a_release_page_can_be_typed_in_several_ways() {
        for text in ["a/b-c.d", "github.com/a/b-c.d", " https://github.com/a/b-c.d/ ", "https://github.com/a/b-c.d/releases", "https://github.com/a/b-c.d/releases/latest"] {
            assert_eq!(repository(text).as_deref(), Some("a/b-c.d"), "{text}");
        }
        for text in ["", "a", "a/b/c", "https://example.com/a/b", "a/b?x", "../b", "a/.."] {
            assert_eq!(repository(text), None, "{text}");
        }
    }

    fn answer(tag: &str, name: &str, digest: Option<&str>) -> Answer {
        let asset = Asset { name: name.into(), size: 5, digest: digest.map(Into::into), browser_download_url: "https://example.com/x".into() };
        Answer { tag_name: tag.into(), body: None, assets: vec![asset] }
    }

    #[test]
    fn only_a_newer_and_complete_release_is_offered() {
        let file = format!("{}.exe", brand::ID);
        let sum = format!("sha256:{}", "a".repeat(64));
        let offer = |tag| read(answer(tag, &file, Some(&sum)), "1.9.0").unwrap().map(|r| r.version);
        assert_eq!(offer("v1.10.0").as_deref(), Some("1.10.0"));
        assert_eq!(offer("2.0.0").as_deref(), Some("2.0.0"));
        assert_eq!((offer("v1.9.0"), offer("v1.8.9")), (None, None));
        for bad in [answer("nightly", &file, Some(&sum)), answer("v2.0.0", "other.exe", Some(&sum)), answer("v2.0.0", &file, None), answer("v2.0.0", &file, Some("sha256:12"))] {
            assert!(read(bad, "1.9.0").is_err());
        }
    }

    #[test]
    fn the_old_version_stays_when_the_new_one_is_missing() {
        let dir = std::env::temp_dir().join(format!("swap-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("app.exe");
        fs::write(&exe, "one").unwrap();
        assert!(swap(&exe).is_err());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "one");
        fs::write(beside(&exe, "new"), "two").unwrap();
        swap(&exe).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "two");
        assert_eq!(fs::read_to_string(beside(&exe, "old")).unwrap(), "one");
        fs::remove_dir_all(dir).unwrap();
    }
}
