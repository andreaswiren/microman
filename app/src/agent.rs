//! Talks to the QEMU guest agent, which any system can have. It is how
//! Microman knows what runs in a VM that was installed from an ISO file.

use std::io::{BufRead as _, BufReader, Write as _};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};
use uds_windows::UnixStream;

const LONGEST: u64 = 1 << 20;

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

    /// It never answers this when it works.
    pub fn shut_down(&self) {
        let _ = self.ask("guest-shutdown", json!({ "mode": "powerdown" }), Duration::from_millis(500));
    }
}
