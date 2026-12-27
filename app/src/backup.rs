//! Backups: one ordinary zip file per backup, which Explorer can open.
//!
//!     backup.json   what it is, with the disk's SHA-256
//!     vm.json       the VM's settings
//!     disk.qcow2    the whole disk, compressed, and encrypted if the VM is
//!     drive-2.qcow2 and so on: its other hard drives, the same way
//!     vault.json    what opens an encrypted disk
//!     tpm.bin       what its TPM remembers, encrypted if the VM is
//!     uefi.json     what its UEFI firmware remembers
//!
//! The disk is joined with the system image it was built on, so a backup can
//! be restored on another PC and after the image has been replaced.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use crate::disk::Tool;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

pub const VAULT: &str = "vault.json";
/// Only VMs that have them.
const MORE: [&str; 2] = [crate::tpm::FILE, crate::uefi::FILE];

#[derive(Debug, Serialize, Deserialize)]
pub struct Info {
    pub format: u32,
    pub name: String,
    pub created: String,
    /// The version that made it.
    pub app: String,
    pub disk_sha256: String,
    /// File name and SHA-256 of its other hard drives.
    #[serde(default)]
    pub drives: Vec<(String, String)>,
}

fn copy(mut from: impl Read, mut to: impl Write) -> Result<String> {
    let (mut hash, mut buffer) = (Sha256::new(), vec![0; 1 << 20]);
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return Ok(format!("{:x}", hash.finalize()));
        }
        hash.update(&buffer[..n]);
        to.write_all(&buffer[..n])?;
    }
}

/// Removes a half-written file unless told to keep it.
struct Unfinished(PathBuf);
impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Backs up the VM in `vm`, which must not be running. Returns the zip file.
pub fn create(tool: Tool, vm: &Path, name: &str, folder: &Path) -> Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let now = chrono::Local::now();
    let safe: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let target = folder.join(format!("{safe} {}.zip", now.format("%Y-%m-%d %H%M%S")));
    if target.exists() {
        bail!("{} already exists", target.display());
    }
    let disk = Unfinished(target.with_extension("disk.part"));
    tool.pack(&vm.join("disk.qcow2"), &disk.0)?;

    let part = Unfinished(target.with_extension("zip.part"));
    let mut zip = ZipWriter::new(File::create(&part.0)?);
    // The disk is compressed already; large files need the zip64 format.
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored).large_file(true);
    zip.start_file("disk.qcow2", stored)?;
    let disk_sha256 = copy(File::open(&disk.0)?, &mut zip)?;
    let mut drives = vec![];
    for file in crate::drives::files(vm) {
        let name = file.file_name().context("no name")?.to_string_lossy().into_owned();
        // One at a time, so that only one needs room besides the backup.
        let packed = Unfinished(target.with_extension("drive.part"));
        tool.pack(&file, &packed.0)?;
        zip.start_file(&name, stored)?;
        let sum = copy(File::open(&packed.0)?, &mut zip)?;
        drives.push((name, sum));
    }
    zip.start_file("vm.json", stored)?;
    zip.write_all(&fs::read(vm.join("vm.json"))?)?;
    if tool.key.is_some() {
        zip.start_file(VAULT, stored)?;
        zip.write_all(&fs::read(vm.join(VAULT)).context("the VM's keys are missing")?)?;
    }
    for name in MORE {
        if vm.join(name).exists() {
            zip.start_file(name, stored)?;
            zip.write_all(&fs::read(vm.join(name))?)?;
        }
    }
    let info = Info {
        format: 1,
        name: name.to_owned(),
        created: now.to_rfc3339(),
        app: env!("CARGO_PKG_VERSION").to_owned(),
        disk_sha256,
        drives,
    };
    zip.start_file("backup.json", stored)?;
    zip.write_all(&serde_json::to_vec_pretty(&info)?)?;
    zip.finish()?.sync_all()?;
    read(&part.0)?; // a backup that cannot be read back is not a backup
    fs::rename(&part.0, &target)?;
    Ok(target)
}

/// Reads and checks a backup without unpacking it.
pub fn read(file: &Path) -> Result<Info> {
    unpack(file, None)
}

/// Checks everything, and writes the disks to a folder if there is one.
fn unpack(file: &Path, to: Option<&Path>) -> Result<Info> {
    let mut zip = ZipArchive::new(File::open(file)?).context(concat!("this is not a ", env!("BRAND_NAME"), " backup, or it is damaged"))?;
    let entry = zip.by_name("backup.json").context(concat!("this is not a ", env!("BRAND_NAME"), " backup"))?;
    let info: Info = serde_json::from_reader(entry.take(1 << 20))?;
    if info.format != 1 {
        bail!("this backup was made by a newer version of {}", crate::brand::NAME);
    }
    let disk = ("disk.qcow2".to_owned(), info.disk_sha256.clone());
    for (name, right) in std::iter::once(&disk).chain(&info.drives) {
        // The name comes from the file, and becomes a path.
        if name != "disk.qcow2" && !crate::drives::is_drive(name) {
            bail!("this backup is damaged");
        }
        let out: Box<dyn Write> = match to {
            Some(folder) => Box::new(File::create(folder.join(name))?),
            None => Box::new(std::io::sink()),
        };
        if copy(zip.by_name(name)?, out).context("this backup is damaged")? != *right {
            bail!("this backup is damaged");
        }
    }
    Ok(info)
}

/// Restores into a new folder, so an existing VM is never overwritten.
pub fn restore(file: &Path, vm: &Path) -> Result<Info> {
    if vm.exists() {
        bail!("{} already exists", vm.display());
    }
    let part = vm.with_extension("restoring");
    fs::create_dir(&part)?;
    let result = (|| {
        let info = unpack(file, Some(&part))?;
        let mut zip = ZipArchive::new(File::open(file)?)?;
        for name in ["vm.json", VAULT] {
            if name == VAULT && !crate::disk::is_encrypted(&part.join("disk.qcow2"))? {
                continue;
            }
            let mut text = String::new();
            zip.by_name(name).with_context(|| format!("{name} is missing"))?.take(1 << 20).read_to_string(&mut text)?;
            fs::write(part.join(name), text)?;
        }
        for name in MORE {
            if let Ok(entry) = zip.by_name(name) {
                let mut data = vec![];
                entry.take(8 << 20).read_to_end(&mut data)?;
                fs::write(part.join(name), data)?;
            }
        }
        fs::rename(&part, vm)?;
        Ok(info)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&part);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs MICROMAN_QEMU_IMG, and a system image in MICROMAN_BASE.
    #[test]
    #[ignore]
    fn a_real_vm_survives_backup_and_restore() {
        use crate::{clone, disk::{Key, chain, convert, is_encrypted}};
        let [program, base] = ["MICROMAN_QEMU_IMG", "MICROMAN_BASE"].map(|n| PathBuf::from(std::env::var_os(n).unwrap()));
        let (key, plain) = (Key::new(), Tool { program: &program, key: None });
        let dir = base.parent().unwrap().join(format!("backup-test-{}", std::process::id()));
        let vm = dir.join("vm");
        fs::create_dir_all(&vm).unwrap();
        // Something of its own on top of the system: more than a header.
        clone::clone(plain, &base, &vm.join("disk.qcow2")).unwrap();
        plain.run(&["bitmap", "--add", vm.join("disk.qcow2").to_str().unwrap(), "mark"]).unwrap();
        fs::write(vm.join("vm.json"), "{}").unwrap();
        fs::write(vm.join(VAULT), "{\"a\":1}").unwrap();
        for key in [None, Some(&key)] {
            let tool = Tool { program: &program, key };
            if let Some(key) = key {
                convert(&vm.join("disk.qcow2"), key, true, &|_, _| ()).unwrap();
            }
            let out = dir.join(format!("out {}", key.is_some()));
            let start = std::time::Instant::now();
            let file = create(tool, &vm, "Köket: PAW", &out).unwrap();
            println!("encrypted {}: {} MiB in {:?}", key.is_some(), fs::metadata(&file).unwrap().len() >> 20, start.elapsed());
            assert_eq!(fs::read_dir(&out).unwrap().count(), 1, "temporary files left behind");
            let restored = out.join("restored");
            assert_eq!(restore(&file, &restored).unwrap().name, "Köket: PAW");
            assert!(restore(&file, &restored).is_err());
            let disk = restored.join("disk.qcow2");
            assert_eq!((is_encrypted(&disk).unwrap(), restored.join(VAULT).exists()), (key.is_some(), key.is_some()));
            // Same contents as the original, and no longer tied to its system image.
            assert_eq!(chain(&disk, key).unwrap().len(), 1);
            tool.equal(&vm.join("disk.qcow2"), &disk).unwrap();
        }
        let mut free = fs::metadata(&base).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        free.set_readonly(false);
        fs::set_permissions(&base, free).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn damaged_and_foreign_files_are_refused() {
        let dir = std::env::temp_dir().join(format!("microman-backup-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("b.zip");
        let make = |sum: &str| {
            let mut zip = ZipWriter::new(File::create(&file).unwrap());
            let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file("disk.qcow2", stored).unwrap();
            zip.write_all(b"disk").unwrap();
            zip.start_file("vm.json", stored).unwrap();
            zip.write_all(b"{}").unwrap();
            zip.start_file("backup.json", stored).unwrap();
            let info = format!(r#"{{"format":1,"name":"a","created":"","app":"","disk_sha256":"{sum}"}}"#);
            zip.write_all(info.as_bytes()).unwrap();
            zip.finish().unwrap();
        };
        make(&format!("{:x}", Sha256::digest(b"disk")));
        assert!(read(&file).is_ok());
        make("wrong");
        assert!(restore(&file, &dir.join("vm")).unwrap_err().to_string().contains("damaged"));
        assert!(!dir.join("vm").exists() && !dir.join("vm.restoring").exists());
        fs::write(&file, "hello").unwrap();
        assert!(read(&file).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
