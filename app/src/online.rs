//! Finds folders that are kept in step with an online drive.

use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::{GetLogicalDrives, GetVolumeInformationW};
use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW};

#[derive(Clone, Debug, PartialEq)]
pub struct Online {
    /// Such as "OneDrive" or "Google Drive".
    pub name: String,
    pub folder: PathBuf,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn text(data: &[u16]) -> String {
    String::from_utf16_lossy(&data[..data.iter().position(|&c| c == 0).unwrap_or(data.len())])
}

/// Each account of OneDrive has a folder: personal, and one per workplace.
fn onedrive() -> Vec<Online> {
    const ACCOUNTS: &str = r"Software\Microsoft\OneDrive\Accounts";
    let mut found = vec![];
    // SAFETY: plain values that live until each call returns, and the key is closed.
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide(ACCOUNTS).as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return found;
        }
        for i in 0.. {
            let (mut name, mut size) = ([0u16; 256], 256);
            if RegEnumKeyExW(key, i, name.as_mut_ptr(), &mut size, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
                break;
            }
            let read = |value: &str| {
                let (mut data, mut size) = ([0u16; 1024], 2048);
                let code = RegGetValueW(key, name.as_ptr(), wide(value).as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), data.as_mut_ptr().cast(), &mut size);
                (code == 0).then(|| text(&data)).filter(|t| !t.is_empty())
            };
            if let Some(folder) = read("UserFolder") {
                let company = read("DisplayName").filter(|_| self::text(&name) != "Personal");
                found.push(Online { name: company.map_or("OneDrive".into(), |c| format!("OneDrive, {c}")), folder: folder.into() });
            }
        }
        RegCloseKey(key);
    }
    found
}

/// Google's program shows the drive as a disk of its own, or as a normal folder.
fn google(home: &Path) -> Vec<Online> {
    // SAFETY: no arguments.
    let drives = unsafe { GetLogicalDrives() };
    let own = (0..26).filter(|n| drives & 1 << n != 0).filter_map(|n| {
        let root = format!("{}:\\", (b'A' + n as u8) as char);
        // Asking a drive without a disk could wait for it.
        if n < 2 {
            return None;
        }
        let mut label = [0u16; 256];
        let none = std::ptr::null_mut();
        // SAFETY: the buffer is as long as said.
        let ok = unsafe { GetVolumeInformationW(wide(&root).as_ptr(), label.as_mut_ptr(), 256, none, none, none, std::ptr::null_mut(), 0) };
        (ok != 0 && text(&label).starts_with("Google Drive")).then(|| PathBuf::from(root))
    });
    let own = own.filter_map(|root| {
        // In the user's language, beside the shared drives and hidden folders.
        let known = ["My Drive", "Min enhet", "Meine Ablage", "Mon Drive", "Mi unidad"].map(|n| root.join(n)).into_iter().find(|p| p.is_dir());
        known.map(|folder| Online { name: "Google Drive".into(), folder })
    });
    own.chain([home.join("My Drive"), home.join("Min enhet"), home.join("Google Drive")].into_iter().map(|folder| Online { name: "Google Drive".into(), folder })).collect()
}

fn dropbox() -> Vec<Online> {
    let read = |base: &str| std::fs::read(PathBuf::from(std::env::var_os(base)?).join(r"Dropbox\info.json")).ok();
    let Some(data) = read("LOCALAPPDATA").or_else(|| read("APPDATA")) else { return vec![] };
    dropbox_folders(&data)
}

fn dropbox_folders(info: &[u8]) -> Vec<Online> {
    let accounts: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(info).unwrap_or_default();
    accounts.values().filter_map(|a| Some(Online { name: "Dropbox".into(), folder: a["path"].as_str()?.into() })).collect()
}

/// Those that are there now. May take a moment, so not for the window's thread.
pub fn folders() -> Vec<Online> {
    // Tests have no business in the user's folders.
    if cfg!(feature = "driver") {
        let made = std::env::var_os("MICROMAN_TEST_ONLINE").map(|f| Online { name: "OneDrive".into(), folder: f.into() });
        return made.into_iter().collect();
    }
    let home = std::env::home_dir().unwrap_or_default();
    let mut all = onedrive();
    all.extend(google(&home));
    all.extend(dropbox());
    all.extend([("iCloud Drive", "iCloudDrive"), ("Nextcloud", "Nextcloud")].map(|(name, folder)| Online { name: name.into(), folder: home.join(folder) }));
    let mut found: Vec<Online> = vec![];
    for o in all {
        if o.folder.is_dir() && !found.iter().any(|f| f.folder == o.folder) {
            found.push(o);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    #[test]
    fn dropbox_accounts_are_read() {
        let info = br#"{"personal": {"path": "C:\\Users\\a\\Dropbox", "host": 1}, "business": {"host": 2}}"#;
        let found = super::dropbox_folders(info);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].folder, std::path::Path::new(r"C:\Users\a\Dropbox"));
        assert!(super::dropbox_folders(b"{").is_empty());
    }
}
