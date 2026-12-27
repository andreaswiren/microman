//! Windows Server that installs itself: Microsoft's Setup reads its answers
//! from a small disk, and what runs at the first login adds the drivers and
//! the guest agent. Then the VM changes to the fast virtual hardware.

use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result};
use base64::prelude::*;
use zeroize::Zeroizing;

use crate::store::Saved;

/// The ISO files it works with: the English evaluation editions.
pub const SERVERS: [(&str, &str); 2] = [("windows-server-2025", "Windows Server 2025"), ("windows-server-2022", "Windows Server 2022")];

/// How far it is (`Saved::auto`). Empty: nothing installs itself.
pub const BEGIN: &str = "begin";
pub const GOES_ON: &str = "goes on";

/// The folder in the VM's folder that is the disk with the answers.
pub const DISK: &str = "answers";
/// Says that it is done.
pub const IS_READY: &str = r"if (Test-Path C:\ProgramData\Microman\ready.txt) { Get-Content C:\ProgramData\Microman\ready.txt } else { exit 3 }";

pub fn is_server(id: &str) -> bool {
    SERVERS.iter().any(|(s, _)| *s == id)
}

/// What Windows Server asks of the password of its administrator.
pub fn password_problem(password: &str) -> Option<&'static str> {
    let kinds = [char::is_lowercase as fn(char) -> bool, char::is_uppercase, |c| c.is_numeric(), |c| !c.is_alphanumeric()];
    if password.is_empty() {
        Some("Set a password for the administrator")
    } else if password.chars().count() < 8 || kinds.iter().filter(|k| password.contains(**k)).count() < 3 {
        Some("Windows wants at least 8 characters, of three kinds: small, large, digits, others")
    } else if password.to_lowercase().contains("administrator") {
        Some("Windows does not take a password with the user name in it")
    } else {
        None
    }
}

/// As Setup reads it: with a word after it, in UTF-16 and Base64.
fn hidden(password: &str, word: &str) -> Zeroizing<String> {
    let bytes = Zeroizing::new(password.encode_utf16().chain(word.encode_utf16()).flat_map(u16::to_le_bytes).collect::<Vec<_>>());
    Zeroizing::new(BASE64_STANDARD.encode(&*bytes))
}

/// At most 15 letters, digits and hyphens, and not only digits.
fn computer(name: &str) -> String {
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '-' }).collect();
    let name = name.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let name = name.chars().take(15).collect::<String>().trim_end_matches('-').to_owned();
    if name.chars().all(|c| c.is_ascii_digit()) { format!("SERVER{}", &name[..name.len().min(9)]) } else { name }
}

/// This PC's time zone, by the name that is the same in every language.
fn zone() -> String {
    use windows_sys::Win32::System::Time::{DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation};
    // SAFETY: it is plain data, and only written to.
    let mut z: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    unsafe { GetDynamicTimeZoneInformation(&mut z) };
    let name = String::from_utf16_lossy(&z.TimeZoneKeyName);
    let name = name.split('\0').next().unwrap_or_default();
    let plain = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || " .-+()".contains(c));
    if plain { name.to_owned() } else { "UTC".to_owned() }
}

fn answers(name: &str, keyboard: &str, password: &str, zone: &str) -> Zeroizing<String> {
    let layouts = if keyboard == "us" { "0409:00000409;0409:0000041d" } else { "0409:0000041d;0409:00000409" };
    let text = include_str!("../templates/windows-answers.xml").replace("@INPUT@", layouts).replace("@NAME@", &computer(name)).replace("@ZONE@", zone);
    let text = Zeroizing::new(text.replace("@PASSWORD@", &hidden(password, "AdministratorPassword")));
    Zeroizing::new(text.replace("@LOGON@", &hidden(password, "Password")))
}

/// Writes the disk with the answers. It is there only while Windows installs.
pub fn prepare(folder: &Path, saved: &Saved) -> Result<()> {
    let disk = folder.join(DISK);
    fs::create_dir_all(&disk)?;
    let password = crate::secret::open(&saved.secret).context("the administrator's password")?;
    fs::write(disk.join("Autounattend.xml"), answers(&saved.vm.name, &saved.keyboard, &password, &zone()).as_bytes())?;
    let layouts = if saved.keyboard == "us" { "0409:00000409 0409:0000041D" } else { "0409:0000041D 0409:00000409" };
    fs::write(disk.join("first.ps1"), include_str!("../templates/windows-first.ps1").replace("@KEYBOARDS@", layouts).replace('\n', "\r\n"))?;
    Ok(())
}

pub fn clear(folder: &Path) {
    let disk = folder.join(DISK);
    for file in ["Autounattend.xml", "first.ps1"] {
        let _ = fs::remove_file(disk.join(file));
    }
    let _ = fs::remove_dir(disk);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_gets_its_answers() {
        let text = answers("My server & <1>", "se", "Hemligt-1", "W. Europe Standard Time");
        assert!(!text.contains('@') && !text.contains("Hemligt"));
        assert!(text.contains("<ComputerName>MY-SERVER-1</ComputerName>") && text.contains("0409:0000041d;0409:00000409"));
        // The example in Microsoft's documentation of how it is written.
        let word = BASE64_STANDARD.decode(&*hidden("pw", "Password")).unwrap();
        assert_eq!(word, "pwPassword".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        assert!(text.contains(&*hidden("Hemligt-1", "AdministratorPassword")) && text.contains(&*hidden("Hemligt-1", "Password")));
        assert!(!zone().is_empty());
    }

    #[test]
    fn names_and_passwords() {
        assert_eq!((computer("Windows Server 2025"), computer("2025"), computer("åäö")), ("WINDOWS-SERVER".into(), "SERVER2025".into(), "SERVER".into()));
        for bad in ["", "Ab1-", "abcdefgh", "abcdefg1", "Administrator-1"] {
            assert!(password_problem(bad).is_some(), "{bad}");
        }
        for good in ["Abcdefg1", "abcdef-1", "Åbcdefg-"] {
            assert_eq!(password_problem(good), None, "{good}");
        }
    }
}
