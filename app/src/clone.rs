//! Masters, clones and snapshots: disks that share what they have in common.
//!
//! A disk file holds only what differs from the file it is built on. So a
//! clone starts out empty and grows with its own changes, and a snapshot is
//! the disk as it was, with a new file on top. A file that others are built
//! on must never change: it is made read-only and never opened for writing.

use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail};

#[cfg(test)]
use crate::disk::Key;
use crate::disk::{Tool, chain};

fn text(p: &Path) -> Result<String> {
    Ok(p.to_str().with_context(|| format!("{} has unusable characters", p.display()))?.replace('\\', "/"))
}

/// `to` as seen from the folder of `from`, so that the main folder can be
/// moved. On another drive there is only the full path.
fn link(from: &Path, to: &Path) -> Result<String> {
    let (a, b): (Vec<_>, Vec<_>) = (from.parent().unwrap_or(from).components().collect(), to.components().collect());
    let same = |x: &Component, y: &Component| x.as_os_str().eq_ignore_ascii_case(y.as_os_str());
    let shared = a.iter().zip(&b).take_while(|(x, y)| same(x, y)).count();
    if shared == 0 {
        return text(to);
    }
    let up = a[shared..].iter().map(|_| Component::ParentDir);
    text(&up.chain(b[shared..].iter().copied()).collect::<PathBuf>())
}

pub fn protect(disk: &Path, on: bool) -> Result<()> {
    let mut p = fs::metadata(disk)?.permissions();
    p.set_readonly(on);
    Ok(fs::set_permissions(disk, p)?)
}

/// Which of `disks` are built on `disk`.
#[cfg(test)]
pub fn users(key: Option<&Key>, disk: &Path, disks: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let disk = fs::canonicalize(disk)?;
    let mut out = vec![];
    for d in disks {
        // An unreadable disk is an error: it might need this one.
        if chain(d, key)?.iter().skip(1).any(|f| *f == disk) {
            out.push(d.clone());
        }
    }
    Ok(out)
}

/// Makes `new`, an empty disk on top of `master`. The master may not run again.
pub fn clone(tool: Tool, master: &Path, new: &Path) -> Result<()> {
    if new.exists() {
        bail!("{} already exists", new.display());
    }
    protect(master, true)?;
    tool.on_top(master, &link(new, master)?, new)
}

/// Keeps the disk of a stopped VM as `kept`. The VM goes on from there.
pub fn snapshot(tool: Tool, disk: &Path, kept: &Path) -> Result<()> {
    if kept.exists() {
        bail!("{} already exists", kept.display());
    }
    let base = chain(disk, tool.key)?.into_iter().nth(1);
    fs::create_dir_all(kept.parent().context("no folder")?)?;
    fs::rename(disk, kept)?;
    let made = (|| {
        if let Some(base) = &base {
            relink(tool, kept, base)?;
        }
        clone(tool, kept, disk)
    })();
    if made.is_err() {
        let _ = protect(kept, false);
        let _ = fs::remove_file(disk);
        fs::rename(kept, disk)?;
        if let Some(base) = &base {
            relink(tool, disk, base)?;
        }
    }
    made
}

/// After a disk was moved: names the file below as seen from the new place.
fn relink(tool: Tool, disk: &Path, base: &Path) -> Result<()> {
    let full = fs::canonicalize(disk)?;
    tool.relink(&full, &link(&full, base)?)
}

/// Copies in what a clone uses from its master, so that it stands alone. It
/// still shares the system image, which every VM of that kind uses.
pub fn detach(tool: Tool, disk: &Path) -> Result<()> {
    let files = chain(disk, tool.key)?;
    let (Some(base), true) = (files.last(), files.len() > 2) else { return Ok(()) };
    let full = fs::canonicalize(disk)?;
    tool.stand_on(&full, base, &link(&full, base)?)
}

/// Where a VM's own files end: its lowest one, seen from its folder, and what
/// that is built on.
pub struct Below {
    lowest: PathBuf,
    base: Option<PathBuf>,
}

pub fn below(tool: Tool, vm: &Path) -> Result<Below> {
    let files = chain(&vm.join("disk.qcow2"), tool.key)?;
    let vm = fs::canonicalize(vm)?;
    let own = files.iter().take_while(|f| f.starts_with(&vm)).count();
    let lowest = files[..own].last().context("the disk is not in the VM's folder")?;
    Ok(Below { lowest: lowest.strip_prefix(&vm)?.to_owned(), base: files.get(own).cloned() })
}

/// Changes the lowest file, which is locked if it is a snapshot.
fn with_lowest(vm: &Path, lowest: &Path, f: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let file = fs::canonicalize(vm.join(lowest))?;
    let locked = fs::metadata(&file)?.permissions().readonly();
    protect(&file, false)?;
    let result = f(&file);
    protect(&file, locked)?;
    result
}

/// After the VM's folder was moved.
pub fn rejoin(tool: Tool, vm: &Path, below: &Below) -> Result<()> {
    let Some(base) = &below.base else { return Ok(()) };
    with_lowest(vm, &below.lowest, |file| relink(tool, file, base))
}

/// Makes a VM and its snapshots independent of its master.
pub fn detach_vm(tool: Tool, vm: &Path) -> Result<()> {
    with_lowest(vm, &below(tool, vm)?.lowest, |file| detach(tool, file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_relative_on_one_drive() {
        let l = |a: &str, b: &str| link(Path::new(a), Path::new(b)).unwrap();
        assert_eq!(l(r"D:\VMs\a\disk.qcow2", r"d:\VMs\m\disk.qcow2"), "../m/disk.qcow2");
        assert_eq!(l(r"D:\VMs\a\snapshots\1.qcow2", r"D:\Images\base.qcow2"), "../../../Images/base.qcow2");
        assert_eq!(l(r"D:\VMs\a\disk.qcow2", r"E:\VMs\m\disk.qcow2"), "E:/VMs/m/disk.qcow2");
    }

    /// Needs MICROMAN_QEMU_IMG.
    #[test]
    #[ignore]
    fn masters_clones_and_snapshots() {
        std::thread::scope(|s| {
            s.spawn(|| works(None));
            s.spawn(|| works(Some(&Key::new())));
        });
    }

    fn works(key: Option<&Key>) {
        let program = PathBuf::from(std::env::var_os("MICROMAN_QEMU_IMG").expect("MICROMAN_QEMU_IMG"));
        let plain = Tool { program: &program, key: None };
        let p = Tool { key, ..plain };
        let dir = std::env::temp_dir().join(format!("microman clone, {} {}", key.is_some(), std::process::id()));
        let file = |name: &str| {
            let f = dir.join(name);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            f
        };
        let raw = |byte: u8| {
            let f = dir.join(format!("{byte}.raw"));
            fs::write(&f, vec![byte; 4 << 20]).unwrap();
            f
        };
        let path = |f: &Path| text(f).unwrap();
        // Writes a disk's whole content, as a VM would.
        let write = |disk: &Path, byte: u8| {
            p.fill(&raw(byte), disk)
        };
        let holds = |disk: &Path, byte: u8| {
            p.same(disk, &raw(byte)).inspect_err(|e| println!("{} {byte}: {e:#}", disk.display())).is_ok()
        };
        let (base, master) = (file("Images/base.qcow2"), file("VMs/master/disk.qcow2"));
        plain.run(&["convert", "-f", "raw", "-O", "qcow2", &path(&raw(1)), &path(&base)]).unwrap();
        clone(p, &base, &master).unwrap();
        write(&master, 2).unwrap();

        let (a, b) = (file("VMs/a/disk.qcow2"), file("VMs/b/disk.qcow2"));
        clone(p, &master, &a).unwrap();
        clone(p, &master, &b).unwrap();
        assert!(fs::metadata(&a).unwrap().len() < 1 << 20, "a clone starts small");
        assert!(holds(&a, 2) && holds(&b, 2));
        write(&a, 3).unwrap();
        assert!(holds(&a, 3) && holds(&b, 2) && holds(&master, 2));
        assert!(write(&master, 9).is_err(), "a master cannot be written");
        assert_eq!(users(key, &master, &[a.clone(), b.clone(), master.clone()]).unwrap(), [a.clone(), b.clone()]);
        assert!(clone(p, &master, &a).is_err(), "an existing disk is not replaced");

        let kept = dir.join("VMs/a/snapshots/1.qcow2");
        snapshot(p, &a, &kept).unwrap();
        write(&a, 4).unwrap();
        assert!(holds(&kept, 3) && holds(&a, 4));
        assert_eq!(chain(&a, key).unwrap().len(), 4);

        for f in [&master, &a, &b, &kept] {
            assert_eq!(crate::disk::is_encrypted(f).unwrap(), key.is_some());
        }
        detach(p, &a).unwrap();
        detach(p, &b).unwrap();
        assert!(holds(&a, 4) && holds(&b, 2));
        assert_eq!(chain(&a, key).unwrap().len(), 2);
        assert!(users(key, &master, &[a.clone(), b.clone()]).unwrap().is_empty());

        // Moved, with a snapshot in between, and then made independent.
        clone(p, &master, &file("VMs/e/disk.qcow2")).unwrap();
        write(&file("VMs/e/disk.qcow2"), 6).unwrap();
        snapshot(p, &file("VMs/e/disk.qcow2"), &file("VMs/e/snapshots/1.qcow2")).unwrap();
        write(&file("VMs/e/disk.qcow2"), 7).unwrap();
        let (old, new) = (dir.join("VMs/e"), dir.join("Other/deep/e"));
        fs::create_dir_all(new.parent().unwrap()).unwrap();
        let from = below(p, &old).unwrap();
        fs::rename(&old, &new).unwrap();
        rejoin(p, &new, &from).unwrap();
        assert!(holds(&new.join("disk.qcow2"), 7) && holds(&new.join("snapshots/1.qcow2"), 6));
        assert_eq!(chain(&new.join("disk.qcow2"), key).unwrap().len(), 4);
        detach_vm(p, &new).unwrap();
        assert_eq!(chain(&new.join("disk.qcow2"), key).unwrap().len(), 3);
        assert!(holds(&new.join("disk.qcow2"), 7) && holds(&new.join("snapshots/1.qcow2"), 6));
        assert!(write(&new.join("snapshots/1.qcow2"), 1).is_err(), "still locked");
        // Larger, never smaller.
        p.grow(&new.join("disk.qcow2"), 1024).unwrap();
        assert_eq!(crate::disk::look(&new.join("disk.qcow2"), key).unwrap().0, 1 << 30);
        p.grow(&new.join("disk.qcow2"), 0).unwrap();
        assert_eq!(crate::disk::look(&new.join("disk.qcow2"), key).unwrap().0, 1 << 30);

        // Off and on again: the kept disk first, since the other needs it.
        if let Some(key) = key {
            let refused = crate::disk::convert(&kept, key, false, &|_, _| ()).unwrap_err().to_string();
            assert!(refused.contains("Detach"), "{refused}");
            for on in [false, true] {
                for f in [&master, &kept, &a] {
                    crate::disk::convert(f, key, on, &|_, _| ()).unwrap();
                }
                assert!(crate::disk::is_encrypted(&kept).unwrap() == on);
                assert_eq!(chain(&kept, Some(key)).unwrap().len(), 3);
                assert!(holds(&a, 4) && holds(&kept, 3));
            }
        }

        // The whole folder can be moved.
        clone(p, &master, &file("VMs/c/disk.qcow2")).unwrap();
        let moved = dir.with_extension("moved");
        fs::rename(&dir, &moved).unwrap();
        assert!(chain(&moved.join("VMs/c/disk.qcow2"), key).unwrap().len() == 3);
        for f in ["Images/base.qcow2", "VMs/master/disk.qcow2", "VMs/a/snapshots/1.qcow2", "Other/deep/e/snapshots/1.qcow2"] {
            protect(&moved.join(f), false).unwrap();
        }
        fs::remove_dir_all(moved).unwrap();
    }
}
