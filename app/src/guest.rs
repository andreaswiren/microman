//! Requests to the root service in the VM (image/files/usr/local/sbin/compact-control).

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use uds_windows::UnixStream;

/// The longest line from the VM.
const LONGEST: u64 = 4 << 20;

#[derive(Default)]
struct State {
    to: Option<UnixStream>,
    ready: bool,
    next: u64,
    waiting: HashMap<u64, Sender<Value>>,
}

#[derive(Default)]
pub struct Guest {
    state: Mutex<State>,
    changed: Condvar,
}

impl Guest {
    pub fn ready(&self) -> bool {
        self.state.lock().unwrap().ready
    }

    /// False: the time is up.
    pub fn wait(&self, most: Duration) -> bool {
        let s = self.state.lock().unwrap();
        self.changed.wait_timeout_while(s, most, |s| !s.ready).unwrap().0.ready
    }

    /// Listens until the engine hangs up.
    pub fn serve(&self, stream: UnixStream) {
        let Ok(copy) = stream.try_clone() else { return };
        self.state.lock().unwrap().to = Some(copy);
        let mut from = BufReader::new(stream);
        let mut line = vec![];
        loop {
            line.clear();
            let read = std::io::Read::take(&mut from, LONGEST).read_until(b'\n', &mut line);
            if !matches!(read, Ok(1..)) {
                break;
            }
            let Ok(m) = serde_json::from_slice::<Value>(&line) else { continue };
            let mut s = self.state.lock().unwrap();
            if m["ready"] == true {
                s.ready = true;
                // Its service was started again, and has forgotten what it was asked.
                s.waiting.clear();
                self.changed.notify_all();
            } else if let Some(to) = m["id"].as_u64().and_then(|id| s.waiting.get(&id)) {
                let _ = to.send(m);
            }
        }
        let mut s = self.state.lock().unwrap();
        (s.to, s.ready) = (None, false);
        s.waiting.clear();
    }

    /// Sends a request, tells `out` what it prints, and returns the answer.
    pub fn ask(&self, mut request: Value, out: &mut dyn FnMut(&str)) -> Result<Value> {
        let (tell, answers) = channel();
        {
            let mut s = self.state.lock().unwrap();
            if !s.ready {
                bail!("the VM is not ready yet");
            }
            s.next += 1;
            request["id"] = s.next.into();
            let id = s.next;
            s.waiting.insert(id, tell);
            let mut to = s.to.as_ref().context("the VM is not ready yet")?;
            to.write_all(format!("{request}\n").as_bytes())?;
        }
        for m in &answers {
            if let Some(text) = m["out"].as_str() {
                out(text);
            }
            if m["rc"].is_number() {
                self.state.lock().unwrap().waiting.remove(&request["id"].as_u64().unwrap_or(0));
                match m["error"].as_str().filter(|e| !e.is_empty()) {
                    Some(e) => bail!("{e}"),
                    None => return Ok(m),
                }
            }
        }
        bail!("the VM stopped before it answered")
    }

    /// Says something that is not answered.
    pub fn tell(&self, m: &Value) {
        if let Some(mut to) = self.state.lock().unwrap().to.as_ref() {
            let _ = to.write_all(format!("{m}\n").as_bytes());
        }
    }

    /// Runs a command and returns what it printed, and its result.
    pub fn run(&self, root: bool, command: &str) -> Result<(String, i64)> {
        self.run_most(root, command, 1 << 20)
    }

    fn run_most(&self, root: bool, command: &str, most: usize) -> Result<(String, i64)> {
        self.run_with(root, command, None, most)
    }

    /// `input`: what the command reads.
    fn run_with(&self, root: bool, command: &str, input: Option<String>, most: usize) -> Result<(String, i64)> {
        let mut text = String::new();
        let user = if root { "root" } else { "lxqt" };
        let done = self.ask(json!({ "op": "exec", "user": user, "cmd": command, "input": input }), &mut |t| {
            if text.len() < most {
                text.push_str(t);
            }
        })?;
        Ok((text, done["rc"].as_i64().unwrap_or(1)))
    }

    /// Asks compact-files in the VM.
    pub fn files(&self, request: &Value) -> Result<Value> {
        let (text, _) = self.run_with(false, "compact-files", Some(request.to_string()), 4 << 20)?;
        let mut answer: Value = serde_json::from_str(text.trim()).context("the VM is not ready for this yet")?;
        match answer["error"].as_str() {
            Some(e) => bail!("{e}"),
            None => Ok(answer["ok"].take()),
        }
    }

    /// Brings our own files in the VM up to date with this program.
    pub fn refresh(&self, system: &str) -> Result<bool> {
        let alpine = system == crate::builder::ALPINE;
        let mut scripts = vec![String::new()];
        let arch = |path: &str| ARCH_FILES.contains(&path);
        let files: Vec<_> = if alpine { ALPINE_FILES.to_vec() } else { FILES.iter().copied().filter(|f| !crate::builder::pacman(system) || arch(f.0)).collect() };
        for (path, mode, text) in files {
            let text = text.replace("\r\n", "\n");
            let sum = format!("{:x}", Sha256::digest(&text));
            let data = base64::prelude::BASE64_STANDARD.encode(&text);
            let one = format!("echo '{sum}  {path}' | sha256sum -c --status 2>/dev/null || {{ mkdir -p \"$(dirname {path})\"; echo {data} | base64 -d > {path}.new && chmod {mode} {path}.new && mv {path}.new {path} && echo new {path}; }}\n");
            // Linux takes at most 128 KB as one argument of a program.
            if scripts.last().is_some_and(|s| s.len() + one.len() > MOST) {
                scripts.push(String::new());
            }
            *scripts.last_mut().unwrap() += &one;
        }
        let mut text = String::new();
        for script in scripts {
            let (said, code) = self.run(true, &script)?;
            if code != 0 {
                bail!("{said}");
            }
            text += &said;
        }
        if text.contains("sysctl.d") {
            self.run(true, "sysctl -q -p /etc/sysctl.d/60-ping.conf")?;
        }
        if text.contains(".desktop") {
            self.run(true, "update-desktop-database -q /usr/local/share/applications")?;
        }
        if text.contains("compact-look") {
            // The panel reads the theme when it starts, and the session starts it again.
            self.run(true, "/usr/local/sbin/compact-look && pkill -KILL -x -u 1000 lxqt-panel; true")?;
        }
        if text.contains("compact-agent") {
            // It is started with the desktop. This one follows the newer file.
            let agent = "/usr/local/bin/compact-agent";
            self.run(false, &format!("pkill -u 1000 -f {agent} && sleep 0.5; ls /tmp/.X11-unix/X0 /run/user/1000/wayland-? 2>/dev/null | grep -q . && setsid -f {agent} >/dev/null 2>&1 </dev/null; true"))?;
        }
        if text.contains("-control") {
            // It carries this request, so it is started again after the answer.
            let restart = if alpine { "setsid -f sh -c 'sleep 0.3; rc-service microman restart' >/dev/null 2>&1 </dev/null" } else { "systemd-run --quiet --collect sh -c 'sleep 0.3; systemctl restart compact-control'" };
            self.run(true, restart)?;
            self.state.lock().unwrap().ready = false;
            if !self.wait(Duration::from_secs(30)) {
                bail!("the control service did not start again");
            }
        }
        Ok(!text.is_empty())
    }
}

const MOST: usize = 100_000;

/// The same for Alpine, which has no desktop.
const ALPINE_FILES: [(&str, &str, &str); 3] = [
    ("/usr/local/bin/compact-files", "755", include_str!("../../image/files/usr/local/bin/compact-files")),
    ("/usr/local/sbin/compact-control", "755", include_str!("../../image/files/usr/local/sbin/compact-control")),
    ("/usr/local/sbin/microman-control", "755", include_str!("../../image/alpine/files/usr/local/sbin/microman-control")),
];

/// Those of `FILES` that a system with Arch's package manager has.
const ARCH_FILES: [&str; 5] = ["/etc/systemd/system.conf.d/compact.conf", "/etc/sysctl.d/60-ping.conf", "/usr/local/bin/compact-agent", "/usr/local/bin/compact-files", "/usr/local/sbin/compact-control"];

/// Our own programs in the VM.
const FILES: [(&str, &str, &str); 18] = [
    ("/etc/systemd/system.conf.d/compact.conf", "644", include_str!("../../image/files/etc/systemd/system.conf.d/compact.conf")),
    ("/etc/needrestart/conf.d/compact.conf", "644", include_str!("../../image/files/etc/needrestart/conf.d/compact.conf")),
    ("/etc/sysctl.d/60-ping.conf", "644", include_str!("../../image/files/etc/sysctl.d/60-ping.conf")),
    ("/usr/local/bin/compact-agent", "755", include_str!("../../image/files/usr/local/bin/compact-agent")),
    ("/usr/local/bin/compact-files", "755", include_str!("../../image/files/usr/local/bin/compact-files")),
    ("/usr/local/sbin/compact-control", "755", include_str!("../../image/files/usr/local/sbin/compact-control")),
    ("/usr/local/sbin/compact-look", "755", include_str!("../../image/files/usr/local/sbin/compact-look")),
    ("/etc/xdg/compact/picom.conf", "644", include_str!("../../image/files/etc/xdg/compact/picom.conf")),
    ("/usr/local/bin/lxqt-config-monitor", "755", include_str!("../../image/files/usr/local/bin/lxqt-config-monitor")),
    ("/usr/local/bin/3d", "755", include_str!("../../image/files/usr/local/bin/3d")),
    ("/usr/local/bin/windows-app", "755", include_str!("../../image/files/usr/local/bin/windows-app")),
    ("/usr/local/bin/windows-programs", "755", include_str!("../../image/files/usr/local/bin/windows-programs")),
    ("/usr/local/bin/android-app", "755", include_str!("../../image/files/usr/local/bin/android-app")),
    ("/usr/local/bin/mac-app", "755", include_str!("../../image/files/usr/local/bin/mac-app")),
    ("/usr/local/share/applications/android-app.desktop", "644", include_str!("../../image/files/usr/local/share/applications/android-app.desktop")),
    ("/usr/local/share/applications/windows-app.desktop", "644", include_str!("../../image/files/usr/local/share/applications/windows-app.desktop")),
    ("/etc/xdg/mimeapps.list", "644", include_str!("../../image/files/etc/xdg/mimeapps.list")),
    ("/etc/X11/xinit/xinitrc.d/50-microman", "755", include_str!("../../image/files/etc/X11/xinit/xinitrc.d/50-microman")),
];

#[cfg(test)]
mod tests {
    use super::{ALPINE_FILES, FILES, MOST};

    #[test]
    fn each_file_fits_in_one_command() {
        for (path, _, text) in FILES.iter().chain(&ALPINE_FILES) {
            assert!(text.len() * 4 / 3 + 1000 < MOST, "{path} is too large to send at once");
        }
    }
}
