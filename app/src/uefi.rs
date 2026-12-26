//! What a VM with UEFI remembers: what to start from, and the Secure Boot keys.
//!
//!     uefi.json               written by the engine while the VM runs
//!     snapshots/<name>.uefi   as it was at that snapshot
//!
//! The engine guards it from the system in the VM. It holds nothing secret, so
//! it is not encrypted.

use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result};
use serde_json::{Value, json};

pub const FILE: &str = "uefi.json";
pub const KEPT: &str = "uefi";
/// Made by tpm/secure-boot.py.
const KEYS: &str = include_str!("secureboot.json");
const SWITCH: (&str, &str) = ("f0a30bc7-af08-4556-99c4-001009c93a44", "SecureBootEnable");

/// Before each start. Everything else in there stays as it is.
pub fn prepare(place: &Path, secure: bool) -> Result<()> {
    let file = place.join(FILE);
    let mut store: Value = match fs::read_to_string(&file) {
        Ok(text) if !text.trim().is_empty() => serde_json::from_str(&text).with_context(|| format!("{} is damaged", file.display()))?,
        _ => json!({ "version": 2, "variables": [] }),
    };
    let all = store["variables"].as_array_mut().with_context(|| format!("{} is damaged", file.display()))?;
    if secure && !all.iter().any(|v| v["name"] == "PK") {
        let keys: Value = serde_json::from_str(KEYS)?;
        let names = ["PK", "KEK", "db", "dbx"];
        all.retain(|v| !names.iter().any(|n| v["name"] == *n));
        all.extend(keys["variables"].as_array().into_iter().flatten().cloned());
    }
    all.retain(|v| v["name"] != SWITCH.1);
    // For the firmware only, and kept.
    all.push(json!({ "guid": SWITCH.0, "name": SWITCH.1, "attr": 3, "data": if secure { "01" } else { "00" } }));
    let new = place.join("uefi.new");
    fs::write(&new, serde_json::to_vec_pretty(&store)?)?;
    Ok(fs::rename(new, file)?)
}

// ---- what goes along with a disk

const ALONG: [(&str, &str); 2] = [(crate::tpm::FILE, crate::tpm::KEPT), (FILE, KEPT)];

/// Keeps both for the snapshot whose disk is `kept`.
pub fn keep(place: &Path, kept: &Path) -> Result<()> {
    for (own, ending) in ALONG {
        if place.join(own).exists() {
            fs::copy(place.join(own), kept.with_extension(ending))?;
        }
    }
    Ok(())
}

/// Both as they were at that snapshot. One from before the VM had them changes nothing.
pub fn bring_back(place: &Path, kept: &Path) -> Result<()> {
    for (own, ending) in ALONG {
        let old = kept.with_extension(ending);
        if old.exists() {
            let new = place.join(format!("{ending}.new"));
            fs::copy(old, &new)?;
            fs::rename(new, place.join(own))?;
        }
    }
    Ok(())
}

/// When a VM is deleted.
pub fn remove(place: &Path) {
    for (own, ending) in ALONG {
        let _ = fs::remove_file(place.join(own));
        for e in fs::read_dir(place.join("snapshots")).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == ending)) {
            let _ = fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_boot_is_turned_on_and_off() {
        let dir = std::env::temp_dir().join(format!("microman-uefi-{}", std::process::id()));
        fs::create_dir_all(dir.join("snapshots")).unwrap();
        let read = || serde_json::from_str::<Value>(&fs::read_to_string(dir.join(FILE)).unwrap()).unwrap()["variables"].as_array().unwrap().clone();
        let has = |name: &str| read().iter().filter(|v| v["name"] == name).count();
        prepare(&dir, false).unwrap();
        assert_eq!((has("PK"), read().len()), (0, 1));
        prepare(&dir, true).unwrap();
        assert_eq!((has("PK"), has("KEK"), has("db"), has("dbx"), has(SWITCH.1)), (1, 1, 1, 1, 1));
        assert!(read().iter().any(|v| v["name"] == SWITCH.1 && v["data"] == "01"));
        keep(&dir, &dir.join("snapshots/2020-01-01 000000 for a.b.qcow2")).unwrap();
        // What the system stored stays, and so do keys that are there.
        prepare(&dir, false).unwrap();
        assert!(has("PK") == 1 && read().iter().any(|v| v["name"] == SWITCH.1 && v["data"] == "00"));
        bring_back(&dir, &dir.join("snapshots/2020-01-01 000000 for a.b.qcow2")).unwrap();
        assert!(read().iter().any(|v| v["name"] == SWITCH.1 && v["data"] == "01"));
        remove(&dir);
        assert!(!dir.join(FILE).exists() && fs::read_dir(dir.join("snapshots")).unwrap().count() == 0);
        fs::remove_dir_all(dir).unwrap();
    }
}
