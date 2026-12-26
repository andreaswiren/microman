//! What opens an encrypted VM.
//!
//! The VM's key is random and stored only wrapped: once for each passkey, for
//! the PIN and for the recovery key. Any of them gives it back. Without one of
//! them the VM is lost.

use std::path::Path;

use anyhow::{Context as _, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::chip::Secret;
use crate::disk::{Key, derive};
use crate::passkey::{Passkey, random};
use crate::pin::Pin;

pub const FILE: &str = crate::backup::VAULT;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Vault {
    format: u32,
    /// Also what the passkeys are asked with.
    salt: String,
    pub passkeys: Vec<Opener>,
    pub pin: Option<Pin>,
    recovery: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Opener {
    #[serde(flatten)]
    pub passkey: Passkey,
    wrapped: String,
}

/// Encrypts the VM's key with another one.
pub fn wrap(key: &Key, with: &Secret, purpose: &str) -> String {
    let nonce = random::<12>();
    let lock = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &with[..]).expect("32 bytes"));
    let mut data = key.0.to_vec();
    let nonce_ = Nonce::assume_unique_for_key(nonce);
    lock.seal_in_place_append_tag(nonce_, Aad::from(purpose), &mut data).expect("it is short");
    BASE64.encode([&nonce[..], &data].concat())
}

/// None: it is another key.
pub fn unwrap(wrapped: &str, with: &Secret, purpose: &str) -> Option<Key> {
    let data = BASE64.decode(wrapped).ok()?;
    let (nonce, data) = data.split_at_checked(12)?;
    let mut data = Zeroizing::new(data.to_vec());
    let lock = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &with[..]).ok()?);
    let plain = lock.open_in_place(Nonce::try_assume_unique_for_key(nonce).ok()?, Aad::from(purpose), &mut data).ok()?;
    let mut key = Zeroizing::new([0; 32]);
    key.copy_from_slice(Some(&*plain).filter(|p| p.len() == 32)?);
    Some(Key(key))
}

/// Letters and digits that are not mistaken for each other.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// 160 random bits, in groups to write down.
pub struct Recovery(pub Zeroizing<String>);

impl Recovery {
    fn new() -> Self {
        let letters: Vec<u8> = random::<32>().iter().map(|b| LETTERS[(b & 31) as usize]).collect();
        let groups: Vec<_> = letters.chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect();
        Recovery(Zeroizing::new(groups.join("-")))
    }

    /// As typed: small letters, spaces and lookalikes are fine.
    fn read(text: &str) -> Option<Zeroizing<String>> {
        let mut plain = Zeroizing::new(String::new());
        for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            if !c.is_ascii() || !LETTERS.contains(&(c as u8)) {
                return None;
            }
            plain.push(c);
        }
        (plain.len() == 32).then_some(plain)
    }
}

impl Vault {
    /// Nothing but the recovery key opens it yet.
    pub fn new() -> (Self, Key, Recovery) {
        let key = Key::new();
        let mut vault = Vault { format: 1, salt: BASE64.encode(random::<32>()), passkeys: vec![], pin: None, recovery: String::new() };
        let code = vault.new_recovery(&key);
        (vault, key, code)
    }

    /// The one before opens it no more.
    pub fn new_recovery(&mut self, key: &Key) -> Recovery {
        let code = Recovery::new();
        self.recovery = wrap(key, &self.recovery_key(&Recovery::read(&code.0).expect("just made")), "recovery");
        code
    }

    fn recovery_key(&self, plain: &str) -> Secret {
        derive(plain.as_bytes(), self.salt.as_bytes(), "recovery")
    }

    pub fn recover(&self, typed: &str) -> Option<Key> {
        unwrap(&self.recovery, &self.recovery_key(&Recovery::read(typed)?), "recovery")
    }

    pub fn salt(&self) -> Result<[u8; 32]> {
        BASE64.decode(&self.salt)?.try_into().ok().context("the VM's keys are damaged")
    }

    pub fn opener(&self, passkey: Passkey, secret: &Secret, key: &Key) -> Opener {
        Opener { wrapped: wrap(key, &self.passkey_key(secret), "passkey"), passkey }
    }

    fn passkey_key(&self, secret: &Secret) -> Secret {
        derive(&secret[..], self.salt.as_bytes(), "passkey")
    }

    /// `secret` is what the passkey with this id answered.
    pub fn open(&self, id: &str, secret: &Secret) -> Result<Key> {
        let opener = self.passkeys.iter().find(|p| p.passkey.id == id).context("this passkey is not for this VM")?;
        unwrap(&opener.wrapped, &self.passkey_key(secret), "passkey").context("the passkey gave another key than before. Use another passkey, the PIN or the recovery key")
    }

    pub fn load(folder: &Path) -> Result<Option<Self>> {
        let text = match std::fs::read(folder.join(FILE)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if crate::disk::is_encrypted(&folder.join("disk.qcow2")).unwrap_or(false) {
                    bail!("{FILE} is missing");
                }
                return Ok(None);
            }
            other => other?,
        };
        let vault: Vault = serde_json::from_slice(&text).ok().context("the file is damaged")?;
        ensure!(vault.format == 1, "a newer version made it");
        Ok(Some(vault))
    }

    /// Never leaves a half-written file: it may be the only way in.
    pub fn save(&self, folder: &Path) -> Result<()> {
        use std::io::Write as _;
        std::fs::create_dir_all(folder)?;
        let new = folder.join(format!("{FILE}.new"));
        let mut file = std::fs::File::create(&new)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        drop(file);
        Ok(std::fs::rename(new, folder.join(FILE))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_way_in_gives_the_same_key() {
        let (mut vault, key, code) = Vault::new();
        let secret = Zeroizing::new([5; 32]);
        let passkey = Passkey { id: "a".into(), key: "k".into(), made: String::new() };
        vault.passkeys.push(vault.opener(passkey, &secret, &key));
        vault.pin = Some(Pin::new("0123", &key).unwrap());
        let dir = std::env::temp_dir().join(format!("vault-{}", std::process::id()));
        vault.save(&dir).unwrap();
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        for private in [&code.0[..], &BASE64.encode(&key.0[..]), "0123\""] {
            assert!(!text.contains(private));
        }
        let mut back = Vault::load(&dir).unwrap().unwrap();
        assert!(back == vault);
        assert!(back.open("a", &secret).unwrap() == key);
        assert!(back.pin.as_ref().unwrap().open("0123").unwrap().unwrap() == key);
        assert!(back.pin.as_ref().unwrap().open("0124").unwrap().is_none());
        let typed = code.0.to_lowercase().replace('-', " ").replace('0', "o").replace('1', "l");
        assert!(back.recover(&typed).unwrap() == key);

        assert!(back.open("a", &Zeroizing::new([6; 32])).is_err() && back.open("b", &secret).is_err());
        assert!(back.recover(&Vault::new().2.0).is_none() && back.recover("").is_none() && back.recover("ÅÄÖ").is_none());
        let next = back.new_recovery(&key);
        assert!(back.recover(&code.0).is_none() && back.recover(&next.0).unwrap() == key);

        // Encrypted, but its keys are gone or broken: not the same as unprotected.
        std::fs::write(dir.join(FILE), "{").unwrap();
        assert!(Vault::load(&dir).is_err());
        std::fs::remove_file(dir.join(FILE)).unwrap();
        assert!(Vault::load(&dir).unwrap().is_none());
        std::fs::write(dir.join("disk.qcow2"), b"Encrypted disk 1").unwrap();
        assert!(Vault::load(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
