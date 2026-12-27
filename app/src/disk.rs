//! Encrypted disk files.
//!
//! The VM engine was built without encryption, so it never sees these files.
//! It reads and writes them through this program, over a private socket (the
//! NBD protocol). Only the engine that we started may connect.
//!
//! A file is a header of 64 KiB, then the disk image, encrypted by Windows
//! with AES-256-XTS in blocks of 4 KiB. The key differs for each file: it is
//! derived from the VM's key and a random part in the header. A block that is
//! all zeros in the file was never written, or was given back, and reads as
//! zeros. So the file shows which blocks are in use, but not what is in them.
//!
//! The name of the file a disk is built on is kept in our header, encrypted,
//! and not in the image: the engine cannot find such a file by itself.
//!
//! XTS hides the content. It does not tell when someone changed the file.
#![cfg_attr(not(any(test, feature = "driver")), allow(dead_code))] // no real VMs in the app yet

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek as _, SeekFrom, Write};
use std::os::windows::{fs::{FileExt as _, OpenOptionsExt as _}, io::AsRawHandle as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, mpsc};

use anyhow::{Context as _, Result, bail, ensure};
use ring::{hkdf, hmac};
use uds_windows::{UnixListener, UnixStream};
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{FILE_ZERO_DATA_INFORMATION, FSCTL_SET_SPARSE, FSCTL_SET_ZERO_DATA};
use zeroize::Zeroizing;

const MAGIC: &[u8; 16] = b"Encrypted disk 1";
const HEADER: u64 = 64 << 10;
const BLOCK: usize = 4096;
/// Where in the header the name of the file below is.
const LINK: u64 = 4096;
/// Where an image has the place and length of that name.
const NAME: std::ops::Range<usize> = 8..20;
/// What the engine is told. An image grows as it is used, far below this.
const ROOM: u64 = 8 << 40;
/// The longest request, a limit of the protocol.
const MOST: usize = 32 << 20;
const WORKERS: usize = 6;

/// A VM's key. It is wiped from memory when dropped.
#[derive(Clone, PartialEq)]
pub struct Key(pub Zeroizing<[u8; 32]>);

impl Key {
    /// For the VM's own process.
    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn new() -> Self {
        Key(Zeroizing::new(crate::passkey::random()))
    }
}

/// Derives a key for one purpose from another.
pub fn derive<const N: usize>(from: &[u8], salt: &[u8], purpose: &str) -> Zeroizing<[u8; N]> {
    struct Long(usize);
    impl hkdf::KeyType for Long {
        fn len(&self) -> usize {
            self.0
        }
    }
    let mut key = Zeroizing::new([0; N]);
    let made = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(from);
    made.expand(&[purpose.as_bytes()], Long(N)).and_then(|k| k.fill(&mut key[..])).expect("the length is allowed");
    key
}

/// Windows' own AES-256-XTS.
struct Cipher(BCRYPT_KEY_HANDLE);
// SAFETY: each thread gets a copy of its own.
unsafe impl Send for Cipher {}

impl Cipher {
    fn new(key: &[u8; 64], block: usize) -> Result<Self> {
        let mut handle = std::ptr::null_mut();
        // SAFETY: plain values that live until the calls return.
        unsafe {
            let r = BCryptGenerateSymmetricKey(BCRYPT_XTS_AES_ALG_HANDLE, &mut handle, std::ptr::null_mut(), 0, key.as_ptr(), 64, 0);
            ensure!(r == 0, "Windows did not take the key ({r:#x})");
            let cipher = Cipher(handle);
            let size = (block as u32).to_le_bytes();
            let r = BCryptSetProperty(handle, BCRYPT_MESSAGE_BLOCK_LENGTH, size.as_ptr(), 4, 0);
            ensure!(r == 0, "Windows did not take the block size ({r:#x})");
            Ok(cipher)
        }
    }

    fn copy(&self) -> Result<Self> {
        let mut handle = std::ptr::null_mut();
        // SAFETY: a live key.
        let r = unsafe { BCryptDuplicateKey(self.0, &mut handle, std::ptr::null_mut(), 0, 0) };
        ensure!(r == 0, "Windows did not copy the key ({r:#x})");
        Ok(Cipher(handle))
    }

    /// Changes whole blocks in place. `number` is the number of the first.
    fn run(&self, encrypt: bool, number: u64, data: &mut [u8]) {
        let (at, size, mut done) = (data.as_mut_ptr(), data.len() as u32, 0);
        let mut number = number.to_le_bytes();
        // SAFETY: in place is allowed, and nothing grows.
        let r = unsafe {
            if encrypt {
                BCryptEncrypt(self.0, at, size, std::ptr::null(), number.as_mut_ptr(), 8, at, size, &mut done, 0)
            } else {
                BCryptDecrypt(self.0, at, size, std::ptr::null(), number.as_mut_ptr(), 8, at, size, &mut done, 0)
            }
        };
        // Going on would write readable data, or hand out garbage.
        assert!(r == 0 && done == size, "encryption failed ({r:#x})");
    }
}

impl Drop for Cipher {
    fn drop(&mut self) {
        // SAFETY: made by us, dropped once.
        unsafe { BCryptDestroyKey(self.0) };
    }
}

fn empty(block: &[u8]) -> bool {
    // SAFETY: any bytes are good as numbers.
    let (a, b, c) = unsafe { block.align_to::<u64>() };
    b.iter().all(|x| *x == 0) && a.iter().chain(c).all(|x| *x == 0)
}

/// An open encrypted file. Positions are those of the image inside.
struct Disk {
    file: File,
    cipher: Cipher,
    writable: bool,
}

pub fn is_encrypted(path: &Path) -> Result<bool> {
    let mut start = [0; 16];
    let mut file = shared(OpenOptions::new().read(true)).open(path).with_context(|| path.display().to_string())?;
    Ok(file.read(&mut start)? == 16 && start == *MAGIC)
}

/// Others may read along, but only one may write.
fn shared(o: &mut OpenOptions) -> &mut OpenOptions {
    o.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
}

impl Disk {
    fn create(path: &Path, key: &Key) -> Result<Self> {
        let file = OpenOptions::new().read(true).write(true).create_new(true).share_mode(FILE_SHARE_READ).open(path)?;
        let mut done = 0;
        // Fails on a drive that knows no holes. Then the file is just larger.
        // SAFETY: no buffers.
        unsafe { DeviceIoControl(file.as_raw_handle(), FSCTL_SET_SPARSE, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut done, std::ptr::null_mut()) };
        let salt = crate::passkey::random::<32>();
        let mut header = vec![0; HEADER as usize];
        header[..16].copy_from_slice(MAGIC);
        header[16..48].copy_from_slice(&salt);
        header[48..80].copy_from_slice(Self::mark(key, &salt).as_ref());
        (&file).write_all(&header)?;
        Ok(Disk { file, cipher: Cipher::new(&*derive(&key.0[..], &salt, "disk"), BLOCK)?, writable: true })
    }

    /// Tells a wrong key, without giving the right one away.
    fn mark(key: &Key, salt: &[u8]) -> hmac::Tag {
        hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &derive::<32>(&key.0[..], salt, "mark")[..]), MAGIC)
    }

    fn open(path: &Path, key: &Key, writable: bool) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(writable);
        let options = if writable { options.share_mode(FILE_SHARE_READ) } else { shared(&mut options) };
        Self::open_file(options.open(path).with_context(|| path.display().to_string())?, path, key, writable)
    }

    fn open_file(mut file: File, path: &Path, key: &Key, writable: bool) -> Result<Self> {
        let mut header = [0; 80];
        file.read_exact(&mut header).with_context(|| format!("{} is damaged", path.display()))?;
        ensure!(header[..16] == *MAGIC, "{} is not encrypted", path.display());
        let salt = &header[16..48];
        let check = hmac::Key::new(hmac::HMAC_SHA256, &derive::<32>(&key.0[..], salt, "mark")[..]);
        ensure!(hmac::verify(&check, MAGIC, &header[48..]).is_ok(), "{} belongs to another key", path.display());
        Ok(Disk { cipher: Cipher::new(&*derive(&key.0[..], salt, "disk"), BLOCK)?, file, writable })
    }

    fn copy(&self) -> Result<Self> {
        Ok(Disk { file: self.file.try_clone()?, cipher: self.cipher.copy()?, writable: self.writable })
    }

    fn read(&self, at: u64, data: &mut [u8]) -> std::io::Result<()> {
        let mut have = 0;
        while have < data.len() {
            match self.file.seek_read(&mut data[have..], HEADER + at + have as u64)? {
                0 => break,
                n => have += n,
            }
        }
        data[have..].fill(0);
        // Runs of blocks in use, since one call for many is much faster.
        let mut start = None;
        for i in 0..=data.len() / BLOCK {
            let used = data.get(i * BLOCK..(i + 1) * BLOCK).is_some_and(|b| !empty(b));
            match (used, start) {
                (true, None) => start = Some(i),
                (false, Some(s)) => {
                    self.cipher.run(false, at / BLOCK as u64 + s as u64, &mut data[s * BLOCK..i * BLOCK]);
                    start = None;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Leaves `data` encrypted.
    fn write(&self, at: u64, data: &mut [u8]) -> std::io::Result<()> {
        self.cipher.run(true, at / BLOCK as u64, data);
        let mut done = 0;
        while done < data.len() {
            done += self.file.seek_write(&data[done..], HEADER + at + done as u64)?;
        }
        Ok(())
    }

    /// The name of the file below, or nothing.
    fn link(&self) -> Result<String> {
        let mut data = vec![0; BLOCK];
        self.file.seek_read(&mut data, LINK)?;
        if empty(&data) {
            return Ok(String::new());
        }
        self.cipher.run(false, u64::MAX, &mut data);
        let end = data.iter().position(|b| *b == 0).context("the disk is damaged")?;
        Ok(String::from_utf8(data[..end].to_vec()).context("the disk is damaged")?)
    }

    fn set_link(&self, link: &str) -> Result<()> {
        ensure!(link.len() < BLOCK, "the path is too long");
        let mut data = link.as_bytes().to_vec();
        data.resize(BLOCK, 0);
        self.cipher.run(true, u64::MAX, &mut data);
        ensure!(self.file.seek_write(&data, LINK)? == BLOCK, "the disk could not be written");
        self.read(0, &mut data)?;
        data[NAME].fill(0);
        self.write(0, &mut data)?;
        Ok(self.file.sync_data()?)
    }

    fn clear(&self, at: u64, size: u64) -> std::io::Result<()> {
        let end = (HEADER + at + size).min(self.file.metadata()?.len());
        if end <= HEADER + at {
            return Ok(());
        }
        let hole = FILE_ZERO_DATA_INFORMATION { FileOffset: (HEADER + at) as i64, BeyondFinalZero: end as i64 };
        let mut done = 0;
        // SAFETY: reads the struct, returns nothing.
        let ok = unsafe {
            let size = size_of_val(&hole) as u32;
            DeviceIoControl(self.file.as_raw_handle(), FSCTL_SET_ZERO_DATA, &raw const hole as _, size, std::ptr::null_mut(), 0, &mut done, std::ptr::null_mut())
        };
        if ok == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
    }
}

// ---- whole files

/// Encrypts or decrypts a disk file that is not in use. The old one stays until
/// the new one is complete and was read back. Deleting it does not wipe the drive.
pub fn convert(path: &Path, key: &Key, encrypt: bool, progress: &dyn Fn(u64, u64)) -> Result<()> {
    if is_encrypted(path)? == encrypt {
        return Ok(());
    }
    if !encrypt && let Some(below) = look(path, Some(key))?.1 {
        ensure!(!is_encrypted(&below)?, "this VM is a clone of an encrypted VM. Detach it first");
    }
    let new = path.with_extension("converting");
    match fs::remove_file(&new) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let result = (|| {
        // Nobody else may have it open.
        let mut plain = OpenOptions::new().read(true).share_mode(0).open(path).context("the disk is in use")?;
        let kept = fs::metadata(path)?.permissions();
        let whole = plain.metadata()?.len();
        let mut data = vec![0; 1 << 20];
        if encrypt {
            let disk = Disk::create(&new, key)?;
            for again in [false, true] {
                let (mut at, mut back) = (0, vec![0; data.len()]);
                plain.seek(SeekFrom::Start(0))?;
                loop {
                    let n = fill(&mut plain, &mut data)?;
                    if n == 0 {
                        break;
                    }
                    let end = n.next_multiple_of(BLOCK);
                    data[n..end].fill(0);
                    if again {
                        disk.read(at, &mut back[..end])?;
                        ensure!(back[..end] == data[..end], "the drive did not keep what was written");
                    } else if !empty(&data[..end]) {
                        disk.write(at, &mut data[..end])?;
                    }
                    at += end as u64;
                    progress(at / 2 + if again { whole / 2 } else { 0 }, whole);
                }
                disk.file.sync_all()?;
            }
            plain.seek(SeekFrom::Start(0))?;
            data.truncate(HEADER as usize);
            fill(&mut plain, &mut data)?;
            disk.set_link(&name(&data)?)?;
        } else {
            let disk = Disk::open_file(plain, path, key, false)?;
            plain = disk.file.try_clone()?;
            let mut out = OpenOptions::new().read(true).write(true).create_new(true).open(&new)?;
            let mut at = 0;
            while at + HEADER < whole {
                let n = ((whole - HEADER - at) as usize).next_multiple_of(BLOCK).min(data.len());
                disk.read(at, &mut data[..n])?;
                if empty(&data[..n]) { out.seek_relative(n as i64)? } else { out.write_all(&data[..n])? }
                at += n as u64;
                progress(at, whole);
            }
            out.set_len(at)?;
            let link = disk.link()?;
            if !link.is_empty() {
                out.seek(SeekFrom::Start(0))?;
                data.truncate(HEADER as usize);
                fill(&mut out, &mut data)?;
                put_name(&mut data, &link)?;
                ensure!(out.seek_write(&data, 0)? == data.len(), "the disk could not be written");
            }
            out.sync_all()?;
        }
        drop(plain);
        // A disk that others are built on is read-only, and stays so.
        let mut free = kept.clone();
        #[allow(clippy::permissions_set_readonly_false)]
        free.set_readonly(false);
        fs::set_permissions(path, free)?;
        fs::rename(&new, path)?;
        Ok(fs::set_permissions(path, kept)?)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result
}

fn fill(from: &mut File, data: &mut [u8]) -> std::io::Result<usize> {
    let mut have = 0;
    while have < data.len() {
        match from.read(&mut data[have..])? {
            0 => break,
            n => have += n,
        }
    }
    Ok(have)
}

/// The name of the file below, as an image has it.
fn name(start: &[u8]) -> Result<String> {
    let number = |at: usize, long: usize| start.get(at..at + long).map(|b| b.iter().fold(0, |n, b| n << 8 | *b as usize));
    let place = if start.starts_with(b"QFI\xfb") { number(NAME.start, 8).zip(number(NAME.start + 8, 4)) } else { None };
    let Some((at @ 1.., long)) = place else { return Ok(String::new()) };
    let name = start.get(at..at.saturating_add(long)).context("the disk is damaged")?;
    Ok(std::str::from_utf8(name)?.to_owned())
}

/// The other way: at the end of the first cluster, which has nothing else there.
fn put_name(start: &mut [u8], name: &str) -> Result<()> {
    let end = 1usize.checked_shl(u32::from_be_bytes(start[20..24].try_into()?)).unwrap_or(0);
    let at = end.checked_sub(name.len()).filter(|_| end <= start.len() && name.len() < 1024).context("the disk is damaged")?;
    start[at..end].copy_from_slice(name.as_bytes());
    start[8..16].copy_from_slice(&(at as u64).to_be_bytes());
    start[16..20].copy_from_slice(&(name.len() as u32).to_be_bytes());
    Ok(())
}

/// The disk's size, and the file it is built on.
pub fn look(path: &Path, key: Option<&Key>) -> Result<(u64, Option<PathBuf>)> {
    let mut start = vec![0; HEADER as usize];
    let link = if is_encrypted(path)? {
        let disk = Disk::open(path, key.context("this disk is encrypted, and its VM is locked")?, false)?;
        disk.read(0, &mut start)?;
        disk.link()?
    } else {
        fill(&mut shared(OpenOptions::new().read(true)).open(path)?, &mut start)?;
        name(&start)?
    };
    ensure!(start.starts_with(b"QFI\xfb"), "{} is not a disk", path.display());
    let size = u64::from_be_bytes(start[24..32].try_into()?);
    // Joining with a full path gives that path.
    let below = path.parent().context("no folder")?.join(&link);
    Ok((size, (!link.is_empty()).then_some(below)))
}

/// The files a disk consists of: itself first, the system image last.
pub fn chain(path: &Path, key: Option<&Key>) -> Result<Vec<PathBuf>> {
    let mut files = vec![fs::canonicalize(path).with_context(|| path.display().to_string())?];
    while let Some(next) = look(files.last().unwrap(), key)?.1 {
        let next = fs::canonicalize(&next).with_context(|| format!("a part of the disk is missing: {}", next.display()))?;
        ensure!(!files.contains(&next), "the disk is built on itself");
        files.push(next);
    }
    Ok(files)
}

// ---- qemu-img

/// The engine's tool for disks, and the key of the VM they belong to, if it
/// has one.
#[derive(Clone, Copy)]
pub struct Tool<'a> {
    pub program: &'a Path,
    pub key: Option<&'a Key>,
}

impl Tool<'_> {
    pub fn run(&self, args: &[&str]) -> Result<()> {
        self.with(|_| Ok(args.iter().map(|a| a.to_string()).collect()))
    }

    fn with(&self, args: impl FnOnce(&Service) -> Result<Vec<String>>) -> Result<()> {
        use std::os::windows::process::CommandExt as _;
        let service = Service::new()?;
        let args = args(&service)?;
        let mut command = Command::new(self.program);
        command.args(args).creation_flags(0x0800_0000); // no console window
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let out = service.start(&mut command)?.wait_with_output()?;
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    /// An empty disk on top of another file, named `link` as seen from `new`.
    pub fn on_top(&self, below: &Path, link: &str, new: &Path) -> Result<()> {
        let size = look(below, self.key)?.0.to_string();
        // It holds nothing yet, so it may start out unencrypted.
        self.run(&["create", "-q", "-u", "-f", "qcow2", "-F", "qcow2", "-o", "lazy_refcounts=on", "-b", link, &json_path(new)?, &size])?;
        self.key.map_or(Ok(()), |key| convert(new, key, true, &|_, _| ()))
    }

    /// An empty disk for a system that is still to be installed.
    pub fn blank(&self, new: &Path, mb: u64) -> Result<()> {
        self.run(&["create", "-q", "-f", "qcow2", "-o", "lazy_refcounts=on", &json_path(new)?, &format!("{mb}M")])?;
        self.key.map_or(Ok(()), |key| convert(new, key, true, &|_, _| ()))
    }

    /// Makes a disk larger, if it is smaller than this.
    pub fn grow(&self, disk: &Path, mb: u64) -> Result<()> {
        if look(disk, self.key)?.0 >= mb << 20 {
            return Ok(());
        }
        self.with(|s| Ok(vec!["resize".into(), "-q".into(), format!("json:{}", s.image(disk, self.key, true)?), format!("{mb}M")]))
    }

    /// Changes only the name of the file below.
    pub fn relink(&self, disk: &Path, link: &str) -> Result<()> {
        if is_encrypted(disk)? {
            return Disk::open(disk, self.key.context("the VM is locked")?, true)?.set_link(link);
        }
        self.with(|s| {
            // The file below cannot be found before this is done.
            let image = s.layer(disk, self.key, true, serde_json::Value::Null)?;
            Ok(["rebase", "-u", "-F", "qcow2", "-b", link, &format!("json:{image}")].map(String::from).into())
        })
    }

    /// Copies in what the disk needs from the files between it and `base`.
    pub fn stand_on(&self, disk: &Path, base: &Path, link: &str) -> Result<()> {
        self.with(|s| {
            let image = format!("json:{}", s.image(disk, self.key, true)?);
            Ok(["rebase", "-q", "-F", "qcow2", "-b", &json_path(base)?, &image].map(String::from).into())
        })?;
        self.relink(disk, link)
    }

    /// Writes everything a disk shows into one compressed file, which is
    /// encrypted if the VM is. Nothing is written unencrypted on the way.
    pub fn pack(&self, disk: &Path, to: &Path) -> Result<()> {
        let size = look(disk, self.key)?.0.to_string();
        self.run(&["create", "-q", "-f", "qcow2", "-o", "compression_type=zstd", &json_path(to)?, &size])?;
        if let Some(key) = self.key {
            convert(to, key, true, &|_, _| ())?;
        }
        self.with(|s| {
            let from = format!("json:{}", s.image(disk, self.key, false)?);
            let to = match self.key {
                Some(key) => s.target(to, key)?,
                None => format!("driver=qcow2,file.filename={}", json_path(to)?.replace(',', ",,")),
            };
            Ok(["convert", "-n", "-c", "-W", "-m", "8", "--target-image-opts", &from, &to].map(String::from).into())
        })
    }

    /// Writes a raw image over a disk, as a VM would.
    #[cfg(test)]
    pub fn fill(&self, raw: &Path, disk: &Path) -> Result<()> {
        self.with(|s| {
            let to = match self.key {
                Some(key) => s.target(disk, key)?,
                None => format!("driver=qcow2,file.filename={}", json_path(disk)?.replace(',', ",,")),
            };
            Ok(["convert", "-n", "-f", "raw", "--target-image-opts", &json_path(raw)?, &to].map(String::from).into())
        })
    }

    #[cfg(test)]
    pub fn equal(&self, a: &Path, b: &Path) -> Result<()> {
        self.with(|s| {
            let [a, b] = [s.image(a, self.key, false)?, s.image(b, self.key, false)?].map(|i| format!("json:{i}"));
            Ok(vec!["compare".into(), a, b])
        })
    }

    #[cfg(test)]
    pub fn same(&self, disk: &Path, raw: &Path) -> Result<()> {
        self.with(|s| {
            let raw = serde_json::json!({ "driver": "raw", "file": { "driver": "file", "filename": json_path(raw)? } });
            Ok(["compare", &format!("json:{}", s.image(disk, self.key, false)?), &format!("json:{raw}")].map(String::from).into())
        })
    }
}

// ---- for the engine

/// Hands disks to one program of the engine.
pub struct Service {
    socket: PathBuf,
    /// The program that may connect. 0: none any more.
    peer: Arc<(Mutex<Option<u32>>, Condvar)>,
    /// Each under its number. Gone: it was taken out.
    disks: Arc<Mutex<Vec<Option<(PathBuf, Disk)>>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn json_path(path: &Path) -> Result<String> {
    let text = path.to_str().with_context(|| format!("{} has unusable characters", path.display()))?;
    Ok(text.strip_prefix(r"\\?\").unwrap_or(text).replace('\\', "/"))
}

impl Service {
    pub fn new() -> Result<Self> {
        let name = crate::passkey::random::<8>().map(|b| format!("{b:02x}")).concat();
        let socket = std::env::temp_dir().join(format!("{}-{name}.sock", crate::brand::ID));
        let listener = UnixListener::bind(&socket).context("the disk service did not start")?;
        let mut service = Service { socket, peer: Arc::default(), disks: Arc::default(), thread: None };
        let (peer, disks) = (service.peer.clone(), service.disks.clone());
        service.thread = Some(std::thread::spawn(move || {
            let mut open = vec![];
            while let Ok((stream, _)) = listener.accept() {
                if *peer.0.lock().unwrap() == Some(0) {
                    break;
                }
                let (peer, disks, copy) = (peer.clone(), disks.clone(), stream.try_clone());
                let thread = std::thread::spawn(move || {
                    // It may connect before we know which program it is.
                    let known = peer.1.wait_while(peer.0.lock().unwrap(), |p| p.is_none()).unwrap().unwrap();
                    if known != 0 && crate::screen::peer(&stream).ok() == Some(known) {
                        let _ = serve(&stream, &disks);
                    }
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                });
                open.push((copy, thread));
            }
            for (stream, thread) in open {
                let _ = stream.map(|s| s.shutdown(std::net::Shutdown::Both));
                let _ = thread.join();
            }
        }));
        Ok(service)
    }

    /// How the engine opens this disk and everything below it (`-blockdev`,
    /// or after `json:` in place of a file name).
    pub fn image(&self, path: &Path, key: Option<&Key>, writable: bool) -> Result<serde_json::Value> {
        let mut image = serde_json::Value::Null;
        let files = chain(path, key)?;
        for (i, file) in files.iter().enumerate().rev() {
            image = self.layer(file, key, writable && i == 0, image)?;
        }
        Ok(image)
    }

    fn layer(&self, file: &Path, key: Option<&Key>, writable: bool, below: serde_json::Value) -> Result<serde_json::Value> {
        let source = if is_encrypted(file)? {
            let disk = Disk::open(file, key.context("the VM is locked")?, writable)?;
            let mut disks = self.disks.lock().unwrap();
            disks.push(Some((file.to_owned(), disk)));
            let server = serde_json::json!({ "type": "unix", "path": json_path(&self.socket)? });
            serde_json::json!({ "driver": "nbd", "server": server, "export": (disks.len() - 1).to_string() })
        } else {
            serde_json::json!({ "driver": "file", "filename": json_path(file)? })
        };
        Ok(serde_json::json!({ "driver": "qcow2", "file": source, "backing": below }))
    }

    /// The same for one encrypted file, as an option of `qemu-img`.
    fn target(&self, path: &Path, key: &Key) -> Result<String> {
        let mut disks = self.disks.lock().unwrap();
        disks.push(Some((path.to_owned(), Disk::open(path, key, true)?)));
        let socket = json_path(&self.socket)?.replace(',', ",,");
        Ok(format!("driver=qcow2,file.driver=nbd,file.server.type=unix,file.server.path={socket},file.export={}", disks.len() - 1))
    }

    /// The engine does not use this file any more, so it can be deleted.
    pub fn close(&self, file: &Path) {
        let file = fs::canonicalize(file).unwrap_or(file.to_owned());
        for disk in self.disks.lock().unwrap().iter_mut() {
            if disk.as_ref().is_some_and(|(f, _)| *f == file) {
                *disk = None;
            }
        }
    }

    /// Starts the program that may use the disks.
    pub fn start(&self, command: &mut Command) -> Result<Child> {
        let child = command.spawn().context("the VM engine did not start")?;
        *self.peer.0.lock().unwrap() = Some(child.id());
        self.peer.1.notify_all();
        Ok(child)
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        *self.peer.0.lock().unwrap() = Some(0);
        self.peer.1.notify_all();
        // Wakes `accept`. The files are closed when this returns.
        if UnixStream::connect(&self.socket).is_ok() {
            let _ = self.thread.take().map(|t| t.join());
        }
        let _ = fs::remove_file(&self.socket);
    }
}

const REPLY: u64 = 0x0003_e889_0455_65a9;
const OPTION: &[u8; 8] = b"IHAVEOPT";
/// Flush, forced writes, giving back, zeroing.
const FLAGS: u16 = 0b110_1101;
const READ_ONLY: u16 = 2;
const INVALID: u32 = 22;
const BROKEN: u32 = 5;

struct Request {
    kind: u16,
    now: bool,
    handle: [u8; 8],
    at: u64,
    size: usize,
    data: Vec<u8>,
}

/// One connection, which chooses one disk.
fn serve(mut stream: &UnixStream, disks: &Mutex<Vec<Option<(PathBuf, Disk)>>>) -> Result<()> {
    stream.write_all(b"NBDMAGICIHAVEOPT\0\x03")?;
    let mut four = [0; 4];
    stream.read_exact(&mut four)?;
    let short = u32::from_be_bytes(four) & 2 != 0;
    let disk = loop {
        let mut start = [0; 16];
        stream.read_exact(&mut start)?;
        ensure!(start[..8] == *OPTION, "not a request");
        let option = u32::from_be_bytes(start[8..12].try_into()?);
        let long = u32::from_be_bytes(start[12..].try_into()?) as usize;
        ensure!(long <= 4096, "too long");
        let mut data = vec![0; long];
        stream.read_exact(&mut data)?;
        let mut answer = |kind: u32, data: &[u8]| {
            let long = data.len() as u32;
            stream.write_all(&[&REPLY.to_be_bytes()[..], &option.to_be_bytes(), &kind.to_be_bytes(), &long.to_be_bytes(), data].concat())
        };
        let find = |name: &[u8]| -> Option<Result<Disk>> {
            let number: usize = std::str::from_utf8(name).ok()?.parse().ok()?;
            disks.lock().unwrap().get(number)?.as_ref().map(|(_, d)| d.copy())
        };
        let flags = |d: &Disk| (FLAGS | if d.writable { 0 } else { READ_ONLY }).to_be_bytes();
        match option {
            // The old way in: no answer but the disk's size.
            1 => {
                let disk = find(&data).context("no such disk")??;
                stream.write_all(&[&ROOM.to_be_bytes()[..], &flags(&disk), if short { &[] } else { &[0; 124] }].concat())?;
                break disk;
            }
            2 => return Ok(answer(1, &[])?),
            6 | 7 => {
                let long = data.get(..4).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap())) as usize;
                let Some(disk) = data.get(4..4usize.saturating_add(long)).and_then(find) else {
                    answer(0x8000_0006, &[])?;
                    continue;
                };
                let disk = disk?;
                answer(3, &[&0u16.to_be_bytes()[..], &ROOM.to_be_bytes(), &flags(&disk)].concat())?;
                let sizes = [BLOCK as u32, 64 << 10, MOST as u32].map(u32::to_be_bytes).concat();
                answer(3, &[&3u16.to_be_bytes()[..], &sizes].concat())?;
                answer(1, &[])?;
                if option == 7 {
                    break disk;
                }
            }
            _ => answer(0x8000_0001, &[])?,
        }
    };

    let answers = Mutex::new(stream.try_clone()?);
    let (give, take) = mpsc::sync_channel::<Request>(WORKERS * 4);
    let take = Mutex::new(take);
    std::thread::scope(|s| {
        let give = give; // The workers stop when this is gone.
        for _ in 0..WORKERS {
            let disk = disk.copy()?;
            let (take, answers) = (&take, &answers);
            s.spawn(move || {
                loop {
                    let Ok(mut r) = ({ take.lock().unwrap().recv() }) else { break };
                    let result = work(&disk, &mut r);
                    let error = result.map_or(BROKEN, |()| 0).to_be_bytes();
                    let start = [&0x6744_6698u32.to_be_bytes()[..], &error, &r.handle].concat();
                    let data = if r.kind == 0 && error == [0; 4] { &r.data[..] } else { &[] };
                    let mut to = answers.lock().unwrap();
                    if to.write_all(&start).and_then(|()| to.write_all(data)).is_err() {
                        break;
                    }
                }
            });
        }
        loop {
            let mut start = [0; 28];
            if stream.read_exact(&mut start).is_err() {
                return Ok(());
            }
            ensure!(start[..4] == 0x2560_9513u32.to_be_bytes(), "not a request");
            let half = |at: usize| u16::from_be_bytes([start[at], start[at + 1]]);
            let (kind, handle) = (half(6), <[u8; 8]>::try_from(&start[8..16])?);
            let at = u64::from_be_bytes(start[16..24].try_into()?);
            let size = u32::from_be_bytes(start[24..].try_into()?) as usize;
            if kind == 2 {
                return Ok(());
            }
            // Its data follows, wanted or not.
            ensure!(kind != 1 || size <= MOST, "too long");
            let mut data = vec![0; if kind == 1 { size } else { 0 }];
            stream.read_exact(&mut data)?;
            let whole = at % BLOCK as u64 == 0 && size % BLOCK == 0 && at.checked_add(size as u64).is_some_and(|end| end <= ROOM);
            let fits = kind != 0 || size <= MOST;
            if !matches!(kind, 0 | 1 | 3 | 4 | 6) || !whole || !fits || !disk.writable && matches!(kind, 1 | 4 | 6) {
                answers.lock().unwrap().write_all(&[&0x6744_6698u32.to_be_bytes()[..], &INVALID.to_be_bytes(), &handle].concat())?;
                continue;
            }
            if give.send(Request { kind, now: half(4) & 1 != 0, handle, at, size, data }).is_err() {
                bail!("the workers stopped");
            }
        }
    })
}

fn work(disk: &Disk, r: &mut Request) -> std::io::Result<()> {
    match r.kind {
        0 => {
            r.data = vec![0; r.size];
            disk.read(r.at, &mut r.data)?;
        }
        1 => disk.write(r.at, &mut r.data)?,
        3 => disk.file.sync_data()?,
        _ => disk.clear(r.at, r.size as u64)?,
    }
    if r.now && r.kind != 0 { disk.file.sync_data() } else { Ok(()) }
}

/// For tests with real VMs: `--test-disk DISK PROGRAM ARGUMENTS...` runs the
/// engine with a disk, whose key comes in as hex. `{disk}` becomes the disk.
#[cfg(feature = "driver")]
pub fn run_for_test(args: &[String]) -> Result<i32> {
    let mut text = String::new();
    std::io::stdin().read_line(&mut text)?;
    let mut key = Key::new();
    for (i, b) in key.0.iter_mut().enumerate() {
        *b = u8::from_str_radix(text.get(i * 2..i * 2 + 2).context("no key")?, 16)?;
    }
    let (disk, program) = (Path::new(&args[0]), &args[1]);
    if program == "encrypt" || program == "decrypt" {
        convert(disk, &key, program == "encrypt", &|_, _| ())?;
        return Ok(0);
    }
    let service = Service::new()?;
    let mut image = service.image(disk, Some(&key), true)?;
    image["node-name"] = "d0".into();
    image["discard"] = "unmap".into();
    let args = args[2..].iter().map(|a| a.replace("{disk}", &image.to_string()));
    let mut child = service.start(Command::new(program).args(args))?;
    Ok(child.wait()?.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("disk-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// IEEE 1619, test 10.
    #[test]
    fn it_is_the_standard_cipher() {
        let hex = |t: &str| (0..t.len() / 2).map(|i| u8::from_str_radix(&t[i * 2..][..2], 16).unwrap()).collect::<Vec<_>>();
        let key = hex(concat!(
            "2718281828459045235360287471352662497757247093699959574966967627",
            "3141592653589793238462643383279502884197169399375105820974944592"
        ));
        let mut data: Vec<u8> = (0..512).map(|i| i as u8).collect();
        let plain = data.clone();
        let c = Cipher::new(&key.try_into().unwrap(), 512).unwrap();
        c.run(true, 0xff, &mut data);
        assert_eq!(data[..32], hex("1c3b3a102f770386e4836c99e370cf9bea00803f5e482357a4ae12d414a3e63b")[..]);
        c.run(false, 0xff, &mut data);
        assert!(data == plain);
        // Two blocks at once are the same as one after the other.
        let mut two = [&plain[..], &plain].concat();
        c.run(true, 7, &mut two);
        let (mut a, mut b) = (plain.clone(), plain);
        c.run(true, 7, &mut a);
        c.run(true, 8, &mut b);
        assert!(two == [a, b].concat());
    }

    #[test]
    fn blocks_holes_and_keys() {
        let dir = folder("blocks");
        let (path, key) = (dir.join("d"), Key::new());
        let disk = Disk::create(&path, &key).unwrap();
        assert!(Disk::open(&path, &key, true).is_err(), "only one may write");
        let text = b"secret text ".repeat(BLOCK).to_vec();
        disk.write(BLOCK as u64 * 5, &mut text.clone()).unwrap();
        let mut back = vec![1; text.len() + BLOCK * 9];
        disk.read(0, &mut back).unwrap();
        assert!(empty(&back[..BLOCK * 5]) && back[BLOCK * 5..][..text.len()] == text && empty(&back[BLOCK * 5 + text.len()..]));
        disk.clear(BLOCK as u64 * 6, BLOCK as u64).unwrap();
        disk.read(0, &mut back).unwrap();
        assert!(back[BLOCK * 5..BLOCK * 6] == text[..BLOCK] && empty(&back[BLOCK * 6..BLOCK * 7]) && !empty(&back[BLOCK * 7..BLOCK * 8]));
        drop(disk);
        let file = fs::read(&path).unwrap();
        assert!(!file.windows(6).any(|w| w == b"secret"));
        let wrong = Disk::open(&path, &Key::new(), false).err().unwrap().to_string();
        assert!(wrong.contains("another key"), "{wrong}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_disk_is_encrypted_and_back() {
        let dir = folder("convert");
        let (path, key) = (dir.join("d"), Key::new());
        let mut whole = vec![0; 3 << 20];
        whole[..4].copy_from_slice(b"QFI\xfb");
        whole[100..105].copy_from_slice(b"start");
        whole[(2 << 20) + 9] = 9;
        whole.extend(b"an odd end");
        fs::write(&path, &whole).unwrap();
        convert(&path, &key, true, &|_, _| ()).unwrap();
        assert!(is_encrypted(&path).unwrap() && !fs::read(&path).unwrap().windows(5).any(|w| w == b"start"));
        assert!(convert(&path, &Key::new(), false, &|_, _| ()).is_err());
        assert!(is_encrypted(&path).unwrap(), "a wrong key leaves it alone");
        let open = File::open(&path).unwrap();
        drop(open);
        convert(&path, &key, false, &|_, _| ()).unwrap();
        let back = fs::read(&path).unwrap();
        assert!(back[..whole.len()] == whole && empty(&back[whole.len()..]));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    /// Anyone else is turned away, also while the right one is connected.
    #[test]
    fn strangers_get_nothing() {
        let service = Service::new().unwrap();
        *service.peer.0.lock().unwrap() = Some(4);
        service.peer.1.notify_all();
        let mut stranger = UnixStream::connect(&service.socket).unwrap();
        let mut answer = vec![];
        let _ = stranger.read_to_end(&mut answer);
        assert!(answer.is_empty());
    }
}
