//! Passkeys, through Windows' own WebAuthn dialogs: Windows Hello, a security
//! key or a phone. We keep the public key and check the signature ourselves.
//!
//! A passkey also gives a secret that is the same each time (the PRF extension),
//! and only after it checked who is there. That secret opens the VM's disk.

use anyhow::{Context as _, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use ciborium::Value;
use ring::{
    rand::{SecureRandom as _, SystemRandom},
    signature::{ECDSA_P256_SHA256_ASN1, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents, UnparsedPublicKey},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

use crate::brand;
use crate::chip::Secret;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Passkey {
    pub id: String,
    /// The public key, as the authenticator wrote it (COSE).
    pub key: String,
    pub made: String,
}

/// The name passkeys are tied to.
const SITE: &str = concat!(env!("BRAND_ID"), ".local");
const ES256: i32 = -7;
/// What Windows Hello uses on some PCs.
const RS256: i32 = -257;

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    SystemRandom::new().fill(&mut bytes).expect("Windows always has random numbers");
    bytes
}

/// What gets signed. The random part makes every answer good for one time only.
fn question(kind: &str) -> String {
    serde_json::json!({
        "type": format!("webauthn.{kind}"),
        "challenge": BASE64.encode(random::<32>()),
        "origin": format!("https://{SITE}"),
        "crossOrigin": false,
    })
    .to_string()
}

/// Checks the part that is the same in both answers: for us, by a present and
/// recognised person. Returns the flags.
fn check_data(data: &[u8]) -> Result<u8> {
    ensure!(data.len() >= 37, "the answer is too short");
    ensure!(data[..32] == Sha256::digest(SITE)[..], "the passkey belongs to something else");
    let flags = data[32];
    ensure!(flags & 0b101 == 0b101, "the passkey did not check who you are");
    Ok(flags)
}

/// Reads the new passkey out of the authenticator's answer.
fn read_new(data: &[u8]) -> Result<Passkey> {
    ensure!(check_data(data)? & 0x40 != 0 && data.len() > 55, "the answer holds no passkey");
    let end = 55 + u16::from_be_bytes([data[53], data[54]]) as usize;
    let id = data.get(55..end).context("the answer is too short")?;
    let mut rest = &data[end..];
    let before = rest.len();
    let _: Value = ciborium::from_reader(&mut rest).context("the key cannot be read")?;
    let key = &data[end..end + before - rest.len()];
    let new = Passkey { id: BASE64.encode(id), key: BASE64.encode(key), made: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string() };
    public(&new)?;
    Ok(new)
}

enum Public {
    Curve(Vec<u8>),
    Rsa(Vec<u8>, Vec<u8>),
}

fn public(passkey: &Passkey) -> Result<Public> {
    let key: Value = ciborium::from_reader(&BASE64.decode(&passkey.key)?[..])?;
    let map = key.as_map().context("not a key")?;
    let get = |n: i32| map.iter().find(|(k, _)| *k == Value::from(n)).map(|(_, v)| v);
    let bytes = |n: i32| get(n).and_then(Value::as_bytes).cloned().context("part of the key is missing");
    match get(3) {
        Some(a) if *a == Value::from(ES256) => {
            let (x, y) = (bytes(-2)?, bytes(-3)?);
            ensure!(x.len() == 32 && y.len() == 32, "not a P-256 key");
            Ok(Public::Curve([&[4][..], &x, &y].concat()))
        }
        Some(a) if *a == Value::from(RS256) => Ok(Public::Rsa(bytes(-1)?, bytes(-2)?)),
        _ => bail!("this kind of passkey is not supported"),
    }
}

/// An answer to `question`, by the passkey with this id.
struct Answer {
    id: Vec<u8>,
    data: Vec<u8>,
    signature: Vec<u8>,
    secret: Option<Secret>,
}

fn verify(passkeys: &[Passkey], question: &str, answer: &Answer) -> Result<()> {
    check_data(&answer.data)?;
    let id = BASE64.encode(&answer.id);
    let passkey = passkeys.iter().find(|p| p.id == id).context("this passkey is not for this VM")?;
    let signed = [&answer.data[..], &Sha256::digest(question)].concat();
    match public(passkey)? {
        Public::Curve(point) => UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point).verify(&signed, &answer.signature),
        Public::Rsa(n, e) => RsaPublicKeyComponents { n, e }.verify(&RSA_PKCS1_2048_8192_SHA256, &signed, &answer.signature),
    }
    .ok()
    .context("the signature is wrong")
}

/// Makes a passkey for a VM. None: the user cancelled. Waits for the user, so
/// not for the window's thread.
pub fn make(window: isize, vm: &str, have: &[Passkey]) -> Result<Option<Passkey>> {
    let question = question("create");
    #[cfg(feature = "driver")]
    if let Some(play) = pretend::from_environment()? {
        return play.then(|| read_new(&pretend::make(ES256))).transpose();
    }
    windows::make(window, vm, &question, &ids(have)?)?.map(|data| read_new(&data)).transpose()
}

/// Asks for one of the passkeys. Returns which one it was and its secret, which
/// depends on `salt`. None: the user cancelled.
pub fn ask(window: isize, passkeys: &[Passkey], salt: &[u8; 32]) -> Result<Option<(String, Secret)>> {
    let question = question("get");
    #[cfg(feature = "driver")]
    if let Some(play) = pretend::from_environment()? {
        return play.then(|| read_answer(passkeys, &question, pretend::answer(&passkeys[0].id, &question, salt))).transpose();
    }
    let Some(answer) = windows::ask(window, &question, &ids(passkeys)?, salt)? else { return Ok(None) };
    read_answer(passkeys, &question, answer).map(Some)
}

fn read_answer(passkeys: &[Passkey], question: &str, answer: Answer) -> Result<(String, Secret)> {
    verify(passkeys, question, &answer)?;
    let secret = answer.secret.context("this passkey cannot open an encrypted disk (it has no PRF support). Use Windows Hello on an updated Windows 11, a newer security key, or a PIN")?;
    Ok((BASE64.encode(&answer.id), secret))
}

fn ids(passkeys: &[Passkey]) -> Result<Vec<Vec<u8>>> {
    passkeys.iter().map(|p| Ok(BASE64.decode(&p.id)?)).collect()
}

mod windows {
    use std::ptr::null_mut;

    use windows_sys::Win32::{Foundation::HWND, Networking::WindowsWebServices::*};

    use super::*;

    /// NTE_USER_CANCELLED, and ERROR_CANCELLED as a result code.
    const CANCELLED: [i32; 2] = [0x8009_0036_u32 as i32, 0x8007_04c7_u32 as i32];
    const PATIENCE: u32 = 120_000;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// # Safety
    /// `at` points to `size` bytes, or `size` is 0.
    unsafe fn copy(at: *const u8, size: u32) -> Vec<u8> {
        if size == 0 { vec![] } else { unsafe { std::slice::from_raw_parts(at, size as usize) }.to_vec() }
    }

    fn went_well(result: i32) -> Result<bool> {
        if result >= 0 {
            return Ok(true);
        }
        if CANCELLED.contains(&result) {
            return Ok(false);
        }
        // SAFETY: Windows returns a text that lives as long as the program.
        let name = unsafe {
            let at = WebAuthNGetErrorName(result);
            let long = (0..64).take_while(|i| *at.add(*i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(at, long))
        };
        match &name[..] {
            // Also what Windows answers when time ran out.
            "NotAllowedError" => Ok(false),
            "InvalidStateError" => bail!("this device already has a passkey for the VM"),
            _ => bail!("Windows could not use a passkey: {name} ({result:#010x})"),
        }
    }

    fn data(question: &str) -> WEBAUTHN_CLIENT_DATA {
        WEBAUTHN_CLIENT_DATA {
            dwVersion: WEBAUTHN_CLIENT_DATA_CURRENT_VERSION,
            cbClientDataJSON: question.len() as u32,
            pbClientDataJSON: question.as_ptr().cast_mut(),
            pwszHashAlgId: WEBAUTHN_HASH_ALGORITHM_SHA_256,
        }
    }

    fn list(ids: &[Vec<u8>]) -> Vec<WEBAUTHN_CREDENTIAL> {
        ids.iter()
            .map(|id| WEBAUTHN_CREDENTIAL {
                dwVersion: WEBAUTHN_CREDENTIAL_CURRENT_VERSION,
                cbId: id.len() as u32,
                pbId: id.as_ptr().cast_mut(),
                pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
            })
            .collect()
    }

    /// The first version of Windows' passkeys that has everything we use.
    fn new_enough() -> Result<()> {
        // SAFETY: no arguments.
        ensure!(unsafe { WebAuthNGetApiVersionNumber() } >= 7, "this Windows is too old for passkeys that open encrypted disks. Update it, or use a PIN");
        Ok(())
    }

    pub fn make(window: isize, vm: &str, question: &str, have: &[Vec<u8>]) -> Result<Option<Vec<u8>>> {
        new_enough()?;
        let mut yes: windows_sys::core::BOOL = 1;
        let mut with_secret = WEBAUTHN_EXTENSION {
            pwszExtensionIdentifier: WEBAUTHN_EXTENSIONS_IDENTIFIER_HMAC_SECRET,
            cbExtension: 4,
            pvExtension: &raw mut yes as _,
        };
        let (site, name, vm, user) = (wide(SITE), wide(brand::NAME), wide(vm), random::<16>());
        let mut have = list(have);
        let mut kinds = [ES256, RS256].map(|kind| WEBAUTHN_COSE_CREDENTIAL_PARAMETER {
            dwVersion: WEBAUTHN_COSE_CREDENTIAL_PARAMETER_CURRENT_VERSION,
            pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
            lAlg: kind,
        });
        let kinds = WEBAUTHN_COSE_CREDENTIAL_PARAMETERS { cCredentialParameters: 2, pCredentialParameters: kinds.as_mut_ptr() };
        let app = WEBAUTHN_RP_ENTITY_INFORMATION {
            dwVersion: WEBAUTHN_RP_ENTITY_INFORMATION_CURRENT_VERSION,
            pwszId: site.as_ptr(),
            pwszName: name.as_ptr(),
            pwszIcon: std::ptr::null(),
        };
        let user = WEBAUTHN_USER_ENTITY_INFORMATION {
            dwVersion: WEBAUTHN_USER_ENTITY_INFORMATION_CURRENT_VERSION,
            cbId: user.len() as u32,
            pbId: user.as_ptr().cast_mut(),
            pwszName: vm.as_ptr(),
            pwszIcon: std::ptr::null(),
            pwszDisplayName: vm.as_ptr(),
        };
        let options = WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS {
            dwVersion: WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS_VERSION_6,
            Extensions: WEBAUTHN_EXTENSIONS { cExtensions: 1, pExtensions: &mut with_secret },
            bEnablePrf: 1,
            dwTimeoutMilliseconds: PATIENCE,
            CredentialList: WEBAUTHN_CREDENTIALS { cCredentials: have.len() as u32, pCredentials: have.as_mut_ptr() },
            dwUserVerificationRequirement: WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
            dwAttestationConveyancePreference: WEBAUTHN_ATTESTATION_CONVEYANCE_PREFERENCE_NONE,
            ..Default::default()
        };
        let mut made = null_mut();
        // SAFETY: everything pointed to lives until the call returns. The
        // answer is copied, then freed.
        unsafe {
            let result = WebAuthNAuthenticatorMakeCredential(window as HWND, &app, &user, &kinds, &data(question), &options, &mut made);
            if !went_well(result)? || made.is_null() {
                return Ok(None);
            }
            let bytes = copy((*made).pbAuthenticatorData, (*made).cbAuthenticatorData);
            WebAuthNFreeCredentialAttestation(made);
            Ok(Some(bytes))
        }
    }

    pub fn ask(window: isize, question: &str, ids: &[Vec<u8>], salt: &[u8; 32]) -> Result<Option<Answer>> {
        new_enough()?;
        let mut salt = WEBAUTHN_HMAC_SECRET_SALT { cbFirst: 32, pbFirst: salt.as_ptr().cast_mut(), ..Default::default() };
        let mut salts = WEBAUTHN_HMAC_SECRET_SALT_VALUES { pGlobalHmacSalt: &mut salt, ..Default::default() };
        let (site, mut ids) = (wide(SITE), list(ids));
        let options = WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS {
            dwVersion: WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS_VERSION_6,
            pHmacSecretSaltValues: &mut salts,
            dwTimeoutMilliseconds: PATIENCE,
            CredentialList: WEBAUTHN_CREDENTIALS { cCredentials: ids.len() as u32, pCredentials: ids.as_mut_ptr() },
            dwUserVerificationRequirement: WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
            ..Default::default()
        };
        let mut given = null_mut();
        // SAFETY: as in `make`.
        unsafe {
            let result = WebAuthNAuthenticatorGetAssertion(window as HWND, site.as_ptr(), &data(question), &options, &mut given);
            if !went_well(result)? || given.is_null() {
                return Ok(None);
            }
            let g = &*given;
            // Older answers end before this part.
            let secret = if g.dwVersion >= 3 { g.pHmacSecret.as_ref() } else { None };
            let secret = secret.filter(|s| s.cbFirst == 32 && !s.pbFirst.is_null()).map(|s| {
                let mut out = Zeroizing::new([0; 32]);
                out.copy_from_slice(std::slice::from_raw_parts(s.pbFirst, 32));
                out
            });
            let answer = Answer {
                secret,
                id: copy(g.Credential.pbId, g.Credential.cbId),
                data: copy(g.pbAuthenticatorData, g.cbAuthenticatorData),
                signature: copy(g.pbSignature, g.cbSignature),
            };
            WebAuthNFreeAssertion(given);
            Ok(Some(answer))
        }
    }
}

/// An authenticator made of software, for tests. Never in a normal build.
#[cfg(any(test, feature = "driver"))]
mod pretend {
    use std::sync::Mutex;

    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};

    use super::*;

    static KEYS: Mutex<Vec<(String, Vec<u8>)>> = Mutex::new(vec![]);

    /// MICROMAN_TEST_PASSKEY names a file: "yes" approves, "no" cancels, and
    /// anything else goes wrong.
    #[cfg(feature = "driver")]
    pub fn from_environment() -> Result<Option<bool>> {
        let Some(file) = std::env::var_os("MICROMAN_TEST_PASSKEY") else { return Ok(None) };
        match std::fs::read_to_string(file)?.trim() {
            "yes" => Ok(Some(true)),
            "no" => Ok(Some(false)),
            _ => bail!("the test said so"),
        }
    }

    pub fn head(flags: u8) -> Vec<u8> {
        [&Sha256::digest(SITE)[..], &[flags, 0, 0, 0, 0]].concat()
    }

    pub fn make(kind: i32) -> Vec<u8> {
        let secret = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new()).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, secret.as_ref(), &SystemRandom::new()).unwrap();
        let point = pair.public_key().as_ref();
        let key = [(1, Value::from(2)), (3, kind.into()), (-1, 1.into()), (-2, point[1..33].to_vec().into()), (-3, point[33..].to_vec().into())];
        let mut cose = vec![];
        ciborium::into_writer(&Value::Map(key.into_iter().map(|(k, v)| (Value::from(k), v)).collect()), &mut cose).unwrap();
        let id = random::<16>();
        KEYS.lock().unwrap().push((BASE64.encode(id), secret.as_ref().to_vec()));
        [&head(0x45)[..], &[0; 16], &[0, 16], &id, &cose].concat()
    }

    pub fn answer(id: &str, question: &str, salt: &[u8; 32]) -> Answer {
        let keys = KEYS.lock().unwrap();
        let secret = &keys.iter().find(|(k, _)| k == id).unwrap().1;
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, secret, &SystemRandom::new()).unwrap();
        let data = head(5);
        let signed = [&data[..], &Sha256::digest(question)].concat();
        let given = crate::disk::derive(secret, salt, "pretend");
        Answer { secret: Some(given), id: BASE64.decode(id).unwrap(), signature: pair.sign(&SystemRandom::new(), &signed).unwrap().as_ref().to_vec(), data }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_passkey_opens() {
        let mine = read_new(&pretend::make(ES256)).unwrap();
        let other = read_new(&pretend::make(ES256)).unwrap();
        let q = question("get");
        let good = || pretend::answer(&mine.id, &q, &[1; 32]);
        verify(std::slice::from_ref(&mine), &q, &good()).unwrap();
        verify(&[other.clone(), mine.clone()], &q, &good()).unwrap();

        // Another VM's passkey, and one that claims to be mine.
        assert!(verify(std::slice::from_ref(&other), &q, &good()).is_err());
        let liar = Answer { id: BASE64.decode(&mine.id).unwrap(), ..pretend::answer(&other.id, &q, &[1; 32]) };
        assert!(verify(std::slice::from_ref(&mine), &q, &liar).is_err());
        // An answer from another time.
        assert!(verify(std::slice::from_ref(&mine), &question("get"), &good()).is_err());
        assert!(verify(&[], &q, &good()).is_err());
        // Someone only touched the key: no PIN, face or finger.
        let mut touched = good();
        touched.data[32] = 1;
        assert!(verify(std::slice::from_ref(&mine), &q, &touched).unwrap_err().to_string().contains("who you are"));
        // The secret: the same each time, another for another VM, and required.
        let ask = |salt: u8| read_answer(std::slice::from_ref(&mine), &q, pretend::answer(&mine.id, &q, &[salt; 32])).unwrap().1;
        assert!(ask(1) == ask(1) && ask(1) != ask(2));
        let without = Answer { secret: None, ..good() };
        assert!(read_answer(std::slice::from_ref(&mine), &q, without).err().unwrap().to_string().contains("PRF"));
        // For another app.
        let mut elsewhere = good();
        elsewhere.data[0] ^= 1;
        assert!(verify(std::slice::from_ref(&mine), &q, &elsewhere).is_err());
    }

    /// Windows Hello signs this way on some PCs.
    #[test]
    fn rsa_works_too() {
        use ring::signature::{KeyPair as _, RSA_PKCS1_SHA256, RsaKeyPair};
        let pair = RsaKeyPair::from_pkcs8(include_bytes!("../testdata/only-for-tests-rsa.der")).unwrap();
        let RsaPublicKeyComponents::<Vec<u8>> { n, e } = pair.public_key().into();
        let key = [(1, Value::from(3)), (3, RS256.into()), (-1, n.into()), (-2, e.into())];
        let mut cose = vec![];
        ciborium::into_writer(&Value::Map(key.into_iter().map(|(k, v)| (Value::from(k), v)).collect()), &mut cose).unwrap();
        let mine = read_new(&[&pretend::head(0x45)[..], &[0; 16], &[0, 4], b"mine", &cose].concat()).unwrap();
        let (q, data) = (question("get"), pretend::head(5));
        let mut signature = vec![0; pair.public_key().modulus_len()];
        let signed = [&data[..], &Sha256::digest(&q)].concat();
        pair.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), &signed, &mut signature).unwrap();
        let mut answer = Answer { id: b"mine".to_vec(), data, signature, secret: None };
        verify(std::slice::from_ref(&mine), &q, &answer).unwrap();
        answer.signature[9] ^= 1;
        assert!(verify(&[mine], &q, &answer).is_err());
    }

    #[test]
    fn a_damaged_answer_is_refused() {
        let whole = pretend::make(ES256);
        for end in 0..whole.len() {
            assert!(read_new(&whole[..end]).is_err(), "{end}");
        }
        assert!(read_new(&pretend::make(-8)).is_err(), "a kind we cannot check");
    }
}
