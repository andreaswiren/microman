//! The PC's security chip (TPM), through Windows.
//!
//! A secret is encrypted by a key that never leaves the chip, and the chip uses
//! it only for the right PIN. It counts wrong ones itself and stops answering
//! after too many. So a copied file can not be tried out on another computer.

use anyhow::{Context as _, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::w;
use zeroize::Zeroizing;

pub type Secret = Zeroizing<[u8; 32]>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sealed {
    /// The chip's key, as only this chip can read it.
    key: String,
    secret: String,
}

struct Handle(NCRYPT_HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: made by us, dropped once.
        unsafe { NCryptFreeObject(self.0) };
    }
}

const BLOB: windows_sys::core::PCWSTR = w!("OpaqueKeyBlob");
/// Never a dialog of its own.
const FLAGS: u32 = NCRYPT_SILENT_FLAG | NCRYPT_PAD_OAEP_FLAG;
/// NTE_PERM, NTE_BAD_KEYSET's relative for a wrong PIN, TPM_20_E_AUTH_FAIL
/// and TPM_20_E_BAD_AUTH.
const WRONG: [u32; 3] = [0x8009_0010, 0x8028_008e, 0x8028_00a2];
/// TPM_20_E_LOCKOUT and TPM_E_DEFEND_LOCK_RUNNING.
const TIRED: [u32; 2] = [0x8028_0921, 0x8028_0803];

fn check(what: &str, result: i32) -> Result<()> {
    if TIRED.contains(&(result as u32)) {
        bail!("the PC's security chip has seen too many wrong PINs and needs a rest of some hours. Use a passkey or the recovery key");
    }
    ensure!(result == 0, "the PC's security chip could not {what} ({result:#010x})");
    Ok(())
}

fn set(key: &Handle, name: windows_sys::core::PCWSTR, value: &[u8]) -> i32 {
    // SAFETY: a live key and a buffer of the given size.
    unsafe { NCryptSetProperty(key.0, name, value.as_ptr(), value.len() as u32, 0) }
}

fn provider() -> Result<Handle> {
    let mut handle = 0;
    // SAFETY: writes the handle.
    let r = unsafe { NCryptOpenStorageProvider(&mut handle, MS_PLATFORM_CRYPTO_PROVIDER, 0) };
    ensure!(r == 0, "this PC has no usable security chip (TPM), which a PIN needs. Use a passkey");
    Ok(Handle(handle))
}

fn padding() -> BCRYPT_OAEP_PADDING_INFO {
    BCRYPT_OAEP_PADDING_INFO { pszAlgId: BCRYPT_SHA256_ALGORITHM, pbLabel: std::ptr::null_mut(), cbLabel: 0 }
}

/// A new secret, that the chip gives back only for `auth`. Takes some seconds.
pub fn seal(auth: &Secret) -> Result<(Sealed, Secret)> {
    let secret = Zeroizing::new(crate::passkey::random::<32>());
    #[cfg(any(test, feature = "driver"))]
    if pretend::on() {
        return Ok((pretend::seal(auth, &secret), secret));
    }
    let provider = provider()?;
    let (mut handle, mut size) = (0, 0);
    // SAFETY: every buffer lives until its call returns, with its real size.
    unsafe {
        check("make a key", NCryptCreatePersistedKey(provider.0, &mut handle, BCRYPT_RSA_ALGORITHM, std::ptr::null(), 0, 0))?;
        let key = Handle(handle);
        check("set the size", set(&key, NCRYPT_LENGTH_PROPERTY, &2048u32.to_le_bytes()))?;
        check("set the use", set(&key, NCRYPT_KEY_USAGE_PROPERTY, &NCRYPT_ALLOW_DECRYPT_FLAG.to_le_bytes()))?;
        check("take the PIN", set(&key, NCRYPT_PCP_USAGEAUTH_PROPERTY, &auth[..]))?;
        check("finish the key", NCryptFinalizeKey(key.0, NCRYPT_SILENT_FLAG))?;
        check("export the key", NCryptExportKey(key.0, 0, BLOB, std::ptr::null(), std::ptr::null_mut(), 0, &mut size, 0))?;
        let mut blob = vec![0; size as usize];
        check("export the key", NCryptExportKey(key.0, 0, BLOB, std::ptr::null(), blob.as_mut_ptr(), size, &mut size, 0))?;
        blob.truncate(size as usize);
        let mut out = vec![0; 256];
        let pad = padding();
        check("encrypt", NCryptEncrypt(key.0, secret.as_ptr(), 32, &raw const pad as _, out.as_mut_ptr(), 256, &mut size, FLAGS))?;
        out.truncate(size as usize);
        Ok((Sealed { key: BASE64.encode(blob), secret: BASE64.encode(out) }, secret))
    }
}

/// None: `auth` is wrong, and the chip has counted it.
pub fn open(sealed: &Sealed, auth: &Secret) -> Result<Option<Secret>> {
    #[cfg(any(test, feature = "driver"))]
    if pretend::on() {
        return Ok(pretend::open(sealed, auth));
    }
    let provider = provider()?;
    let (blob, data) = (BASE64.decode(&sealed.key)?, BASE64.decode(&sealed.secret)?);
    let (mut handle, mut size) = (0, 0);
    let mut out = Zeroizing::new([0u8; 256]);
    // SAFETY: as in `seal`.
    unsafe {
        let r = NCryptImportKey(provider.0, 0, BLOB, std::ptr::null(), &mut handle, blob.as_ptr(), blob.len() as u32, NCRYPT_SILENT_FLAG);
        ensure!(r == 0, "this PIN belongs to the security chip of another PC, or the chip was reset. Use a passkey or the recovery key ({r:#010x})");
        let key = Handle(handle);
        check("take the PIN", set(&key, NCRYPT_PCP_USAGEAUTH_PROPERTY, &auth[..]))?;
        let pad = padding();
        let r = NCryptDecrypt(key.0, data.as_ptr(), data.len() as u32, &raw const pad as _, out.as_mut_ptr(), 256, &mut size, FLAGS);
        if WRONG.contains(&(r as u32)) {
            return Ok(None);
        }
        check("open the PIN's key", r)?;
    }
    let mut secret = Zeroizing::new([0; 32]);
    secret.copy_from_slice(out.get(..size as usize).filter(|s| s.len() == 32).context("the chip gave a wrong answer")?);
    Ok(Some(secret))
}

/// For tests: the real chip would soon refuse after so many wrong PINs, for
/// Windows too.
#[cfg(any(test, feature = "driver"))]
mod pretend {
    use super::*;
    use crate::disk::derive;

    pub fn on() -> bool {
        cfg!(test) && std::env::var_os("MICROMAN_REAL_CHIP").is_none() || std::env::var_os("MICROMAN_TEST_CHIP").is_some()
    }

    pub fn seal(auth: &Secret, secret: &Secret) -> Sealed {
        let hidden: Vec<u8> = derive::<32>(&auth[..], b"", "hide").iter().zip(secret.iter()).map(|(a, b)| a ^ b).collect();
        Sealed { key: BASE64.encode(&derive::<32>(&auth[..], b"", "check")[..]), secret: BASE64.encode(hidden) }
    }

    pub fn open(sealed: &Sealed, auth: &Secret) -> Option<Secret> {
        let hidden: [u8; 32] = BASE64.decode(&sealed.secret).unwrap().try_into().unwrap();
        let secret = Zeroizing::new(hidden);
        let same = seal(auth, &secret); // hiding twice shows it again
        (same.key == sealed.key).then(|| Zeroizing::new(BASE64.decode(same.secret).unwrap().try_into().unwrap()))
    }
}

#[cfg(test)]
mod tests {
    /// One wrong PIN: the real chip counts it for a while.
    #[test]
    #[ignore]
    fn the_real_chip() {
        use super::*;
        // SAFETY: this test is run alone.
        unsafe { std::env::set_var("MICROMAN_REAL_CHIP", "1") };
        let (right, wrong) = (Zeroizing::new([7; 32]), Zeroizing::new([8; 32]));
        let (sealed, secret) = seal(&right).unwrap();
        let saved = serde_json::to_string(&sealed).unwrap();
        let sealed: Sealed = serde_json::from_str(&saved).unwrap();
        assert!(open(&sealed, &wrong).unwrap().is_none());
        assert!(open(&sealed, &right).unwrap().unwrap() == secret);
        let broken = Sealed { key: BASE64.encode([1; 768]), ..sealed };
        assert!(open(&broken, &right).unwrap_err().to_string().contains("another PC"));
    }
}
