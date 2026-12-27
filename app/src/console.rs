//! A VM's serial port in a view like a terminal. The engine writes what the VM
//! says to a file, which this reads. What is typed goes to the engine's socket.

use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use uds_windows::UnixStream;

use crate::term::{Shell, ToShell};

/// So much is shown of a long log.
const MOST: u64 = 1 << 20;

/// What was added to the file since `at`. True: it is a new file, or a part was left out.
fn news(file: &Path, at: &mut u64) -> std::io::Result<(bool, Vec<u8>)> {
    let mut f = File::open(file)?;
    let size = f.metadata()?.len();
    let anew = size < *at || size - *at > MOST;
    if anew {
        *at = size.saturating_sub(MOST);
    }
    let mut data = vec![];
    f.seek(SeekFrom::Start(*at))?;
    f.take(1 << 16).read_to_end(&mut data)?;
    *at += data.len() as u64;
    Ok((anew, data))
}

/// The way to the VM.
struct Line(UnixStream, Arc<AtomicBool>);

impl Line {
    fn open(socket: &Path) -> std::io::Result<Self> {
        let (line, over) = (UnixStream::connect(socket)?, Arc::new(AtomicBool::new(false)));
        // What comes here is in the file too, but the engine waits until it is read.
        let (mut from, ended) = (line.try_clone()?, over.clone());
        std::thread::spawn(move || {
            let mut data = [0; 4096];
            while from.read(&mut data).is_ok_and(|n| n > 0) {}
            ended.store(true, Relaxed);
        });
        Ok(Line(line, over))
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

/// Follows the file, which need not be there yet, until the view is gone.
/// Without a socket nothing can be typed.
pub fn follow(file: PathBuf, socket: Option<PathBuf>) -> Shell {
    Box::new(move |_, _, asked, mut out| {
        let mut at = 0;
        let mut line: Option<Line> = None;
        let mut tried = Instant::now();
        // The view also answers what the VM asked its terminal long ago. That
        // would be typed into whatever runs there now.
        let mut read_all: Option<Instant> = None;
        loop {
            if line.as_ref().is_some_and(|l| l.1.load(Relaxed)) {
                line = None;
            }
            if line.is_none() && tried.elapsed() > Duration::from_millis(300) && let Some(s) = &socket {
                line = Line::open(s).ok();
                tried = Instant::now();
            }
            loop {
                match asked.try_recv() {
                    Ok(ToShell::Data(data)) if read_all.is_some_and(|t| t.elapsed() > Duration::from_millis(500)) => {
                        if line.as_mut().is_some_and(|l| l.0.write_all(&data).is_err()) {
                            line = None;
                        }
                    }
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            let (anew, data) = news(&file, &mut at).unwrap_or_default();
            if anew && !out.data(b"\x1bc") || !data.is_empty() && !out.data(&data) {
                return Ok(());
            }
            if data.is_empty() {
                read_all.get_or_insert_with(Instant::now);
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_is_followed() {
        let file = std::env::temp_dir().join(format!("mm-console-{}", std::process::id()));
        let mut at = 0;
        assert!(news(&file, &mut at).is_err());
        std::fs::write(&file, "one\n").unwrap();
        assert_eq!(news(&file, &mut at).unwrap(), (false, b"one\n".to_vec()));
        std::fs::write(&file, "one\ntwo\n").unwrap();
        assert_eq!(news(&file, &mut at).unwrap(), (false, b"two\n".to_vec()));
        assert_eq!(news(&file, &mut at).unwrap(), (false, vec![]));
        // The VM was started again.
        std::fs::write(&file, "new\n").unwrap();
        assert_eq!(news(&file, &mut at).unwrap(), (true, b"new\n".to_vec()));
        // Only the end of a very long one.
        std::fs::write(&file, vec![b'x'; MOST as usize * 2]).unwrap();
        assert!(news(&file, &mut at).unwrap().0 && at == MOST + (1 << 16));
        std::fs::remove_file(&file).unwrap();
    }
}
