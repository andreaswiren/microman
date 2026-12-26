//! A password on its way into a VM. Until the VM has it, Windows keeps it
//! encrypted for this user on this PC (DPAPI).

use anyhow::{Context as _, Result, ensure};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
use zeroize::{Zeroize as _, Zeroizing};

fn change(data: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>> {
    let from = CRYPT_INTEGER_BLOB { cbData: data.len().try_into()?, pbData: data.as_ptr().cast_mut() };
    let mut to = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let none = std::ptr::null::<u16>();
    // SAFETY: `from` is only read, and `to` is what Windows made, freed below.
    unsafe {
        let ok = match protect {
            true => CryptProtectData(&from, none, none.cast(), none.cast(), none.cast(), CRYPTPROTECT_UI_FORBIDDEN, &mut to),
            false => CryptUnprotectData(&from, std::ptr::null_mut(), none.cast(), none.cast(), none.cast(), CRYPTPROTECT_UI_FORBIDDEN, &mut to),
        };
        ensure!(ok != 0 && !to.pbData.is_null(), "Windows refused");
        let made = std::slice::from_raw_parts_mut(to.pbData, to.cbData as usize);
        let copy = Zeroizing::new(made.to_vec());
        made.zeroize();
        LocalFree(to.pbData.cast());
        Ok(copy)
    }
}

pub fn protect(text: &str) -> Result<String> {
    Ok(BASE64_STANDARD.encode(&change(text.as_bytes(), true).context("the password could not be protected")?[..]))
}

pub fn open(text: &str) -> Result<Zeroizing<String>> {
    let read = || Ok::<_, anyhow::Error>(Zeroizing::new(std::str::from_utf8(&change(&BASE64_STANDARD.decode(text)?, false)?)?.to_owned()));
    read().context("the new password belongs to another PC or user. Set it again")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_password_comes_back() {
        let kept = super::protect("Sömmar 2026").unwrap();
        assert!(!kept.contains("mmar") && *super::open(&kept).unwrap() == *"Sömmar 2026");
        assert!(super::open("AAAA").is_err() && super::open("").is_err());
    }
}
