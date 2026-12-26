//! The TPM 2.0 of a VM.
//!
//! The engine's own program for it (tpm/tpm.c) does what a TPM does. It has no
//! files and no network, only pipes to us. We stand between it and the engine,
//! and keep what it remembers in the VM's folder:
//!
//!     tpm.bin                a line that says which kind, then the state,
//!                            encrypted (AES-256-GCM) if the VM is
//!     snapshots/<name>.tpm   as it was at that snapshot
//!
//! The VM hears that a command is done only when its effect is on the drive.
//! A lost or older TPM costs the VM what it keeps in there, such as the key of
//! BitLocker.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context as _, Result, bail, ensure};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use uds_windows::UnixStream;

use crate::disk::{Key, derive};
use crate::engine::Job;

pub const FILE: &str = "tpm.bin";
pub const PROGRAM: &str = "microman-tpm";
/// The ending of the copy that belongs to a snapshot.
pub const KEPT: &str = "tpm";

const PLAIN: &[u8; 16] = b"TPM 2.0 plain 1\n";
const SEALED: &[u8; 16] = b"TPM 2.0 locked 1";
const MOST: usize = 4 << 20;

// ---- its file

pub fn is_plain(file: &Path) -> bool {
    let mut start = [0; 16];
    File::open(file).is_ok_and(|mut f| f.read_exact(&mut start).is_ok() && start == *PLAIN)
}

fn lock(key: &Key, salt: &[u8]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &derive::<32>(&key.0[..], salt, "tpm")[..]).expect("32 bytes"))
}

fn read(file: &Path, key: Option<&Key>) -> Result<Vec<u8>> {
    let data = fs::read(file).with_context(|| format!("{} cannot be read", file.display()))?;
    let (kind, rest) = data.split_at_checked(16).context("the TPM's file is damaged")?;
    if kind == PLAIN {
        return Ok(rest.to_vec());
    }
    ensure!(kind == SEALED, "{} is not the state of a TPM", file.display());
    let key = key.context("the VM is locked")?;
    let (salt, rest) = rest.split_at_checked(32).context("the TPM's file is damaged")?;
    let mut data = rest.to_vec();
    // Each file has a key of its own, so the number may always be the same.
    let nonce = Nonce::assume_unique_for_key([0; 12]);
    let long = lock(key, salt).open_in_place(nonce, Aad::from(SEALED), &mut data).ok().context("the TPM's file is damaged, or belongs to another key")?.len();
    data.truncate(long);
    Ok(data)
}

fn write(file: &Path, key: Option<&Key>, state: &[u8]) -> Result<()> {
    let data = match key {
        None => [&PLAIN[..], state].concat(),
        Some(key) => {
            let salt = crate::passkey::random::<32>();
            let mut data = state.to_vec();
            let nonce = Nonce::assume_unique_for_key([0; 12]);
            lock(key, &salt).seal_in_place_append_tag(nonce, Aad::from(SEALED), &mut data).expect("it is short");
            [&SEALED[..], &salt, &data].concat()
        }
    };
    // The old one stays until the new one is complete.
    let new = file.with_extension(format!("{}.new", file.extension().unwrap_or_default().to_string_lossy()));
    let mut out = File::create(&new)?;
    out.write_all(&data)?;
    out.sync_all()?;
    drop(out);
    Ok(fs::rename(&new, file)?)
}

/// All of a VM: its own, and those of its snapshots.
pub fn files(place: &Path) -> Vec<PathBuf> {
    let kept = fs::read_dir(place.join("snapshots")).into_iter().flatten().filter_map(|e| Some(e.ok()?.path()));
    std::iter::once(place.join(FILE)).chain(kept.filter(|p| p.extension().is_some_and(|e| e == KEPT))).filter(|p| p.exists()).collect()
}

/// Encrypts or decrypts all of a VM's.
pub fn convert(place: &Path, key: &Key, encrypt: bool) -> Result<()> {
    for file in files(place) {
        if is_plain(&file) == encrypt {
            let state = read(&file, Some(key))?;
            write(&file, encrypt.then_some(key), &state)?;
        }
    }
    Ok(())
}

// ---- the program

pub struct Tpm {
    pipes: Mutex<Pipes>,
    locality: Mutex<u8>,
    child: Mutex<Child>,
    _job: Job,
}

struct Pipes {
    to: ChildStdin,
    from: ChildStdout,
    file: PathBuf,
    key: Option<Key>,
}

impl Pipes {
    fn say(&mut self, kind: u8, data: &[u8]) -> Result<()> {
        self.to.write_all(&[&[kind][..], &(data.len() as u32).to_be_bytes(), data].concat())?;
        Ok(self.to.flush()?)
    }

    fn hear(&mut self) -> Result<(u8, Vec<u8>)> {
        let mut head = [0; 5];
        self.from.read_exact(&mut head).context("the TPM stopped")?;
        let long = u32::from_be_bytes(head[1..].try_into()?) as usize;
        ensure!(long <= MOST, "the TPM said too much");
        let mut data = vec![0; long];
        self.from.read_exact(&mut data).context("the TPM stopped")?;
        Ok((head[0], data))
    }

    /// The result of a request, and what came with it.
    fn ask(&mut self, kind: u8, data: &[u8]) -> Result<(u32, Vec<u8>)> {
        self.say(kind, data)?;
        loop {
            match self.hear()? {
                (b'W', state) => {
                    let kept = write(&self.file, self.key.as_ref(), &state);
                    self.say(if kept.is_ok() { b'K' } else { b'N' }, &[])?;
                    kept.context("what the TPM remembers could not be kept")?;
                }
                (b'A', data) if data.len() >= 4 => return Ok((u32::from_be_bytes(data[..4].try_into()?), data[4..].to_vec())),
                _ => bail!("the TPM gave no answer"),
            }
        }
    }
}

impl Tpm {
    /// `place` is the VM's folder. A VM without a TPM file gets a new TPM.
    pub fn start(program: &Path, place: &Path, key: Option<Key>, log: File) -> Result<Self> {
        ensure!(program.is_file(), "this VM engine has no TPM");
        let file = place.join(FILE);
        let state = if file.exists() { read(&file, key.as_ref())? } else { vec![] };
        let mut command = Command::new(program);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(log).creation_flags(0x0800_0000); // no console window
        let mut child = command.spawn().context("the TPM did not start")?;
        let job = Job::new(&child)?;
        let mut pipes = Pipes { to: child.stdin.take().context("no pipe")?, from: child.stdout.take().context("no pipe")?, file, key };
        ensure!(pipes.ask(b'S', &state)?.0 == 0, "the TPM did not take its state");
        Ok(Tpm { pipes: Mutex::new(pipes), locality: Mutex::new(0), child: Mutex::new(child), _job: job })
    }

    fn ask(&self, kind: u8, data: &[u8]) -> Result<(u32, Vec<u8>)> {
        self.pipes.lock().unwrap().ask(kind, data)
    }

    /// The TPM commands of the VM: each has its length in it.
    pub fn commands(&self, mut s: &UnixStream) -> Result<()> {
        loop {
            let mut head = [0; 10];
            if s.read_exact(&mut head).is_err() {
                return Ok(());
            }
            let long = u32::from_be_bytes(head[2..6].try_into()?) as usize;
            ensure!((10..=8192).contains(&long), "a TPM command of {long} bytes");
            let mut command = vec![*self.locality.lock().unwrap()];
            command.extend(head);
            command.resize(1 + long, 0);
            s.read_exact(&mut command[11..])?;
            let (result, answer) = self.ask(b'C', &command)?;
            // TPM_RC_FAILURE, without anything else.
            let answer = if result == 0 && answer.len() >= 10 { answer } else { [&[0x80, 0x01][..], &10u32.to_be_bytes(), &0x101u32.to_be_bytes()].concat() };
            s.write_all(&answer)?;
        }
    }

    /// The engine's own requests, as it makes them to the program swtpm
    /// (backends/tpm/tpm_ioctl.h in QEMU).
    pub fn control(&self, mut s: &UnixStream) -> Result<()> {
        const CAN: u32 = 1 | 1 << 1 | 1 << 2 | 1 << 3 | 1 << 7 | 1 << 10 | 1 << 12 | 1 << 13;
        loop {
            let mut four = [0; 4];
            if s.read_exact(&mut four).is_err() {
                return Ok(());
            }
            let code = u32::from_be_bytes(four);
            let mut more = || s.read_exact(&mut four).map(|()| four);
            let answer: Vec<u8> = match code {
                1 => [0, CAN].map(u32::to_be_bytes).concat(),
                2 => {
                    more()?;
                    self.ask(b'I', &[])?.0.to_be_bytes().to_vec()
                }
                3 | 14 => self.ask(b'X', &[])?.0.to_be_bytes().to_vec(),
                4 => {
                    let (result, bit) = self.ask(b'E', &[])?;
                    [&result.to_be_bytes()[..], &[bit.first().copied().unwrap_or(0), 0, 0, 0]].concat()
                }
                5 => {
                    let new = more()?[0];
                    let good = new <= 4;
                    if good {
                        *self.locality.lock().unwrap() = new;
                    }
                    // TPM_RC_LOCALITY
                    if good { 0u32 } else { 0x907 }.to_be_bytes().to_vec()
                }
                11 => {
                    let place = more()?[0];
                    self.ask(b'R', &[place])?.0.to_be_bytes().to_vec()
                }
                16 => vec![0; 4],
                17 => {
                    let wanted = more()?;
                    let (result, sizes) = self.ask(b'B', &wanted)?;
                    [&result.to_be_bytes()[..], &sizes].concat()
                }
                _ => bail!("the engine asked the TPM for {code}"),
            };
            s.write_all(&answer)?;
        }
    }
}

impl Drop for Tpm {
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_file_is_kept_encrypted_and_back() {
        let dir = std::env::temp_dir().join(format!("microman-tpm-{}", std::process::id()));
        fs::create_dir_all(dir.join("snapshots")).unwrap();
        let (file, key) = (dir.join(FILE), Key::new());
        write(&file, None, b"what it remembers").unwrap();
        fs::copy(&file, dir.join("snapshots/2020-01-01 000000.tpm")).unwrap();
        assert!(files(&dir).len() == 2 && files(&dir).iter().all(|f| is_plain(f)));
        for _ in 0..2 {
            convert(&dir, &key, true).unwrap();
            for f in files(&dir) {
                assert!(!is_plain(&f) && !fs::read(&f).unwrap().windows(4).any(|w| w == b"what"));
                assert_eq!(read(&f, Some(&key)).unwrap(), b"what it remembers");
                assert!(read(&f, None).is_err() && read(&f, Some(&Key::new())).is_err());
            }
        }
        let mut damaged = fs::read(&file).unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        fs::write(&file, damaged).unwrap();
        assert!(read(&file, Some(&key)).is_err());
        write(&file, Some(&key), b"new").unwrap();
        convert(&dir, &key, false).unwrap();
        assert!(files(&dir).iter().all(|f| is_plain(f)) && read(&file, None).unwrap() == b"new");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2, "nothing is left over");
        fs::remove_dir_all(dir).unwrap();
    }

    fn command(tag: u16, code: u32, rest: &[u8]) -> Vec<u8> {
        [&[0][..], &tag.to_be_bytes(), &(10 + rest.len() as u32).to_be_bytes(), &code.to_be_bytes(), rest].concat()
    }

    /// Needs MICROMAN_TPM, the engine's program.
    #[test]
    #[ignore]
    fn a_tpm_remembers() {
        let program = PathBuf::from(std::env::var_os("MICROMAN_TPM").expect("MICROMAN_TPM"));
        let dir = std::env::temp_dir().join(format!("microman-tpm-real-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let key = Key::new();
        let log = || File::create(dir.join("log")).unwrap();
        let start = || {
            let tpm = Tpm::start(&program, &dir, Some(key.clone()), log()).unwrap();
            assert_eq!(tpm.ask(b'I', &[]).unwrap().0, 0);
            let done = tpm.ask(b'C', &command(0x8001, 0x144, &[0, 0])).unwrap(); // Startup
            assert_eq!((done.0, &done.1[6..10]), (0, &[0; 4][..]));
            tpm
        };
        let random = |tpm: &Tpm| tpm.ask(b'C', &command(0x8001, 0x17b, &[0, 16])).unwrap().1[12..].to_vec();
        // An empty password.
        let auth = [&9u32.to_be_bytes()[..], &0x4000_0009u32.to_be_bytes(), &[0, 0, 0, 0, 0]].concat();
        let (owner, place) = (0x4000_0001u32.to_be_bytes(), 0x0180_0001u32.to_be_bytes());
        let good = |answer: (u32, Vec<u8>)| {
            assert_eq!((answer.0, &answer.1[6..10]), (0, &[0; 4][..]), "{:02x?}", answer.1);
            answer.1
        };
        let tpm = start();
        assert!(!is_plain(&dir.join(FILE)), "a new TPM is encrypted from the start");
        assert_ne!(random(&tpm), random(&tpm));
        // Four bytes of memory, for the owner to read and write.
        let shape = [&place[..], &0x000bu16.to_be_bytes(), &0x0002_0002u32.to_be_bytes(), &[0, 0, 0, 4]].concat();
        good(tpm.ask(b'C', &command(0x8002, 0x12a, &[&owner[..], &auth, &[0, 0], &(shape.len() as u16).to_be_bytes(), &shape].concat())).unwrap());
        good(tpm.ask(b'C', &command(0x8002, 0x137, &[&owner[..], &place, &auth, &[0, 4], b"kept", &[0, 0]].concat())).unwrap());
        // As if the PC lost power.
        drop(tpm);
        let tpm = start();
        let answer = good(tpm.ask(b'C', &command(0x8002, 0x14e, &[&owner[..], &place, &auth, &[0, 4, 0, 0]].concat())).unwrap());
        assert!(answer.windows(4).any(|w| w == b"kept"), "{answer:02x?}");
        drop(tpm);
        assert!(Tpm::start(&program, &dir, None, log()).is_err(), "not without its key");
        // A clone has none, and so gets another.
        fs::remove_file(dir.join(FILE)).unwrap();
        let tpm = start();
        assert_ne!(tpm.ask(b'C', &command(0x8002, 0x14e, &[&owner[..], &place, &auth, &[0, 4, 0, 0]].concat())).unwrap().1[6..10], [0; 4]);
        drop(tpm);
        fs::remove_dir_all(dir).unwrap();
    }
}
