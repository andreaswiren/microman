//! Whether a folder is a good place for VMs, checked before it is used.

use std::os::windows::ffi::OsStrExt as _;
use std::path::{Component, Path, Prefix};

use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeInformationW};

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub free_gb: Option<u64>,
    /// The folder cannot be used.
    pub problem: Option<&'static str>,
    pub warning: Option<&'static str>,
}

/// Less than this fills up with the first VM.
const TIGHT_GB: u64 = 30;
const REMOVABLE: u32 = 2;
const REMOTE: u32 = 4;

/// `disks`: the folder will hold the disks of VMs, not just files.
pub fn check(folder: &Path, disks: bool) -> Report {
    let mut r = Report::default();
    let Some(Component::Prefix(prefix)) = folder.components().next().filter(|_| folder.is_absolute()) else {
        r.problem = Some("Choose a full path, such as D:\\VMs");
        return r;
    };
    let root = match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => format!("{}:\\", letter as char),
        _ => {
            if disks {
                r.problem = Some("VMs need a drive in this PC, not a network folder");
            }
            return r;
        }
    };
    let below = |var: &str| std::env::var_os(var).is_some_and(|p| !p.is_empty() && inside(folder, Path::new(&p)));
    if ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)"].into_iter().any(below) {
        r.problem = Some("This folder belongs to Windows or its programs");
        return r;
    }

    let root: Vec<u16> = Path::new(&root).as_os_str().encode_wide().chain([0]).collect();
    let (mut free, mut name) = (0u64, [0u16; 32]);
    // SAFETY: `root` ends with a zero, and the outputs outlive the calls.
    let (kind, found, named) = unsafe {
        (
            GetDriveTypeW(root.as_ptr()),
            GetDiskFreeSpaceExW(root.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) != 0,
            GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                name.as_mut_ptr(),
                name.len() as u32,
            ) != 0,
        )
    };
    if !found {
        r.problem = Some("This drive is not available");
        return r;
    }
    r.free_gb = Some(free >> 30);
    if !disks {
        return r;
    }
    let name = String::from_utf16_lossy(&name).trim_end_matches('\0').to_owned();
    if kind == REMOTE {
        r.problem = Some("VMs need a drive in this PC, not a network folder");
    } else if named && name != "NTFS" && name != "ReFS" {
        r.problem = Some("This drive must be formatted as NTFS");
    } else if ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"].into_iter().any(below) {
        r.warning = Some("OneDrive would upload every VM and may damage running ones. Choose another folder");
    } else if free >> 30 < TIGHT_GB {
        r.warning = Some("Little free space. Each system takes several GB");
    } else if kind == REMOVABLE {
        r.warning = Some("The drive must be connected when a VM runs");
    }
    r
}

fn inside(folder: &Path, parent: &Path) -> bool {
    let lower = |p: &Path| Path::new(&p.to_string_lossy().to_lowercase()).to_owned();
    lower(folder).starts_with(lower(parent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsuitable_folders_are_named() {
        let windows = std::env::var("SystemRoot").unwrap();
        for (folder, part) in [
            ("VMs", "full path"),
            (r"\\server\share\VMs", "network folder"),
            (&format!(r"{windows}\VMs"), "belongs to Windows"),
            (&windows.to_uppercase(), "belongs to Windows"),
        ] {
            let problem = check(Path::new(folder), true).problem;
            assert!(problem.is_some_and(|p| p.contains(part)), "{folder}: {problem:?}");
        }
        // Backups may be on a server.
        assert_eq!(check(Path::new(r"\\server\share\Backups"), false), Report::default());
        let here = check(&std::env::temp_dir().join("not there yet"), true);
        assert!(here.problem.is_none() && here.free_gb.is_some());
        assert!(!inside(Path::new(r"C:\WindowsVMs"), Path::new(r"C:\Windows")));
    }
}
