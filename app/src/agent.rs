//! Talks to the QEMU guest agent, which any system can have. It is how
//! Microman knows what runs in a VM that was installed from an ISO file.

use std::io::{BufRead as _, BufReader, Write as _};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};
use uds_windows::UnixStream;

/// The agent keeps 16 MB of a command's output and as much of its errors, coded.
const LONGEST: u64 = 48 << 20;

/// PowerShell, coded so that no sign in it means something on the way.
fn coded(script: &str) -> String {
    let quiet = format!("$ProgressPreference='SilentlyContinue';[Console]::OutputEncoding=[Text.Encoding]::UTF8;{script}");
    BASE64_STANDARD.encode(quiet.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>())
}

/// Installs apps in a window of who is signed in. Services have no winget, and
/// this way the user sees its questions about terms and answers them.
fn install(apps: &[&str]) -> Result<String> {
    let command = crate::guide::windows_command(apps).context("these are not names of apps for Windows")?;
    ensure!(command.chars().all(|c| c.is_ascii_alphanumeric() || " .-_+:/|;".contains(c)), "these are not names of apps");
    Ok(format!(r#"$ErrorActionPreference='Stop'
try {{
  $user=(Get-CimInstance Win32_ComputerSystem).UserName
  if (!$user) {{ throw 'Sign in to Windows in the VM first' }}
  $do=New-ScheduledTaskAction -Execute powershell.exe -Argument '-NoExit -Command "{command}"'
  $who=New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive
  $how=New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
  Register-ScheduledTask -TaskName InstallApps -Action $do -Principal $who -Settings $how -Force | Out-Null
  Start-ScheduledTask -TaskName InstallApps
}} catch {{ Write-Output $_.Exception.Message; exit 1 }}"#))
}

#[derive(Default)]
pub struct Agent(Mutex<Option<(UnixStream, Receiver<Value>)>>);

impl Agent {
    /// Until the engine hangs up.
    pub fn serve(&self, stream: UnixStream) {
        let Ok(to) = stream.try_clone() else { return };
        let (tell, answers) = sync_channel(8);
        *self.0.lock().unwrap() = Some((to, answers));
        let mut from = BufReader::new(stream);
        loop {
            let mut line = vec![];
            // What is in the VM writes here, so a line without an end is cut off.
            match std::io::Read::take(&mut from, LONGEST).read_until(b'\n', &mut line) {
                Ok(1..) => {}
                _ => break,
            }
            // The mark before an answer that starts anew.
            line.retain(|b| *b != 0xff);
            if let Ok(v) = serde_json::from_slice(&line) {
                let _ = tell.try_send(v);
            }
        }
    }

    fn ask(&self, command: &str, arguments: Value, wait: Duration) -> Result<Value> {
        let mut link = self.0.lock().unwrap();
        let (to, answers) = link.as_mut().context("no guest agent")?;
        while answers.try_recv().is_ok() {}
        to.write_all(format!("{}\n", json!({ "execute": command, "arguments": arguments })).as_bytes())?;
        let mut answer = answers.recv_timeout(wait).context("the guest agent does not answer")?;
        if let Some(e) = answer.get("error") {
            bail!("{}", e["desc"].as_str().unwrap_or("the guest agent refused"));
        }
        Ok(answer["return"].take())
    }

    /// The name of the system, if there is an agent.
    pub fn system(&self) -> Option<String> {
        let wait = Duration::from_secs(2);
        // One that was asked while it did not run answers late; this is told apart by its number.
        let id = u64::from(std::process::id()) * 1000 + chrono::Utc::now().timestamp() as u64 % 1000;
        let answer = self.ask("guest-sync", json!({ "id": id }), wait).ok()?;
        if answer.as_u64() != Some(id) {
            return None;
        }
        let info = self.ask("guest-get-osinfo", json!({}), wait).unwrap_or_default();
        let name = info["pretty-name"].as_str().or(info["name"].as_str()).unwrap_or("Unknown system");
        Some(name.chars().filter(|c| !c.is_control()).take(60).collect())
    }

    /// Runs a command as the system itself, and gives its output and exit code.
    pub fn run(&self, windows: bool, command: &str, limit: Duration) -> Result<(String, i64)> {
        ensure!(self.system().is_some(), "The guest agent does not answer. Install it in the VM first");
        let wait = Duration::from_secs(10);
        let begin = |path: &str, arguments: Value| self.ask("guest-exec", json!({ "path": path, "arg": arguments, "capture-output": true }), wait);
        let started = if windows { begin("powershell.exe", json!(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", coded(command)])) } else { begin("/bin/sh", json!(["-c", command])) };
        let pid = started?["pid"].as_i64().context("the guest agent did not start it")?;
        let until = Instant::now() + limit;
        loop {
            let state = self.ask("guest-exec-status", json!({ "pid": pid }), wait)?;
            if state["exited"] == true {
                let text = |key: &str| String::from_utf8_lossy(&BASE64_STANDARD.decode(state[key].as_str().unwrap_or_default()).unwrap_or_default()).into_owned();
                // Ended by a signal: as a shell counts it.
                let code = state["exitcode"].as_i64().or(state["signal"].as_i64().map(|s| 128 + s)).unwrap_or(-1);
                return Ok((text("out-data") + &text("err-data"), code));
            }
            if Instant::now() > until {
                let pid = pid.to_string();
                let _ = if windows { begin("taskkill.exe", json!(["/T", "/F", "/PID", pid])) } else { begin("/bin/sh", json!(["-c", format!("kill -9 {pid}")])) };
                return Ok((String::new(), 124));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Lets Windows install apps, where its user can see it.
    pub fn install(&self, apps: &[&str]) -> Result<()> {
        let (said, code) = self.run(true, &install(apps)?, Duration::from_secs(60))?;
        ensure!(code == 0, "Not installed: {}", match said.trim() { _ if code == 124 => "Windows did not answer in time", "" => "Windows gave no reason", text => text });
        Ok(())
    }

    /// It never answers this when it works.
    pub fn shut_down(&self) {
        let _ = self.ask("guest-shutdown", json!({ "mode": "powerdown" }), Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_names_reach_windows() {
        for bad in ["a b", "a'b", "a&b", "a;b", "--all", "", "a%b", "a\nb"] {
            assert!(super::install(&[bad]).is_err(), "{bad}");
        }
        assert!(super::install(&[]).is_err());
        let script = super::install(&["godot", "gitea-cli"]).unwrap();
        assert!(script.contains("-Argument '-NoExit -Command \"winget install --exact GodotEngine.GodotEngine; irm https://gitea.com/gitea/cli/raw/branch/main/scripts/install.ps1 | iex\"'"));
        if let Ok(file) = std::env::var("MICROMAN_SCRIPT") {
            std::fs::write(file, script).unwrap();
        }
    }
}
