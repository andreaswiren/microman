//! Windows' own WebAuthn dialogs (`webauthn.dll`).

use std::ptr::{null, null_mut};
use std::sync::Mutex;

use windows_sys::Win32::Networking::WindowsWebServices::*;
use windows_sys::core::{BOOL, GUID, HRESULT, PCWSTR};

use super::{Assertion, Attestation, Authenticator, Common, Credential, E_FAIL, GetAssertion, MakeCredential};
use crate::lock;

pub struct Windows {
    window: isize,
    /// The name of the running call, for `cancel`.
    running: Mutex<Option<GUID>>,
}

impl Windows {
    pub fn new(window: isize) -> Self {
        Self { window, running: Mutex::new(None) }
    }

    /// Runs `call` with a name that `cancel` knows.
    fn cancellable<R>(&self, call: impl FnOnce(*mut GUID) -> Result<R, u32>) -> Result<R, u32> {
        let mut name = GUID::from_u128(0);
        // SAFETY: `name` is written to.
        check(unsafe { WebAuthNGetCancellationId(&mut name) })?;
        *lock(&self.running) = Some(name);
        let result = call(&mut name);
        *lock(&self.running) = None;
        result
    }
}

fn check(result: HRESULT) -> Result<(), u32> {
    if result >= 0 { Ok(()) } else { Err(result as u32) }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// # Safety
/// `at` points to `size` bytes, or is null.
unsafe fn copy(at: *const u8, size: u32) -> Vec<u8> {
    if at.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(at, size as usize) }.to_vec() }
}

/// # Safety
/// `at` points to text that ends with a zero, or is null.
unsafe fn string(at: PCWSTR) -> String {
    if at.is_null() {
        return String::new();
    }
    let length = (0..).take_while(|i| unsafe { *at.add(*i) } != 0).count();
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(at, length) })
}

/// The result points into `common`.
fn client_data(common: &Common) -> WEBAUTHN_CLIENT_DATA {
    WEBAUTHN_CLIENT_DATA {
        dwVersion: WEBAUTHN_CLIENT_DATA_CURRENT_VERSION,
        cbClientDataJSON: common.client_data.len() as u32,
        pbClientDataJSON: common.client_data.as_ptr().cast_mut(),
        pwszHashAlgId: WEBAUTHN_HASH_ALGORITHM_SHA_256,
    }
}

/// The result points into `credentials`.
fn entries(credentials: &[Credential]) -> Vec<WEBAUTHN_CREDENTIAL_EX> {
    let entry = |credential: &Credential| WEBAUTHN_CREDENTIAL_EX {
        dwVersion: WEBAUTHN_CREDENTIAL_EX_CURRENT_VERSION,
        cbId: credential.id.len() as u32,
        pbId: credential.id.as_ptr().cast_mut(),
        pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
        dwTransports: credential.transports & WEBAUTHN_CTAP_TRANSPORT_FLAGS_MASK,
    };
    credentials.iter().map(entry).collect()
}

impl Authenticator for Windows {
    fn version(&self) -> u32 {
        // SAFETY: no arguments.
        unsafe { WebAuthNGetApiVersionNumber() }
    }

    fn has_platform_authenticator(&self) -> Result<bool, u32> {
        let mut yes: BOOL = 0;
        // SAFETY: `yes` is written to.
        check(unsafe { WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable(&mut yes) })?;
        Ok(yes != 0)
    }

    fn make_credential(&self, request: &MakeCredential) -> Result<Attestation, u32> {
        let common = &request.common;
        let (party, party_name) = (wide(&common.relying_party), wide(&request.relying_party_name));
        let (user_name, display_name) = (wide(&request.user_name), wide(&request.user_display_name));
        let party = WEBAUTHN_RP_ENTITY_INFORMATION {
            dwVersion: WEBAUTHN_RP_ENTITY_INFORMATION_CURRENT_VERSION,
            pwszId: party.as_ptr(),
            pwszName: party_name.as_ptr(),
            pwszIcon: null(),
        };
        let user = WEBAUTHN_USER_ENTITY_INFORMATION {
            dwVersion: WEBAUTHN_USER_ENTITY_INFORMATION_CURRENT_VERSION,
            cbId: request.user_id.len() as u32,
            pbId: request.user_id.as_ptr().cast_mut(),
            pwszName: user_name.as_ptr(),
            pwszIcon: null(),
            pwszDisplayName: display_name.as_ptr(),
        };
        let algorithm = |number: &i32| WEBAUTHN_COSE_CREDENTIAL_PARAMETER {
            dwVersion: WEBAUTHN_COSE_CREDENTIAL_PARAMETER_CURRENT_VERSION,
            pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
            lAlg: *number,
        };
        let mut algorithms: Vec<_> = request.algorithms.iter().map(algorithm).collect();
        let algorithms = WEBAUTHN_COSE_CREDENTIAL_PARAMETERS {
            cCredentialParameters: algorithms.len() as u32,
            pCredentialParameters: algorithms.as_mut_ptr(),
        };
        let mut excluded = entries(&common.credentials);
        let mut excluded: Vec<_> = excluded.iter_mut().map(|entry| &raw mut *entry).collect();
        let mut excluded =
            WEBAUTHN_CREDENTIAL_LIST { cCredentials: excluded.len() as u32, ppCredentials: excluded.as_mut_ptr() };
        let mut protection =
            WEBAUTHN_CRED_PROTECT_EXTENSION_IN { dwCredProtect: request.protection.unwrap_or(0), bRequireCredProtect: 0 };
        let mut extension = WEBAUTHN_EXTENSION {
            pwszExtensionIdentifier: WEBAUTHN_EXTENSIONS_IDENTIFIER_CRED_PROTECT,
            cbExtension: size_of_val(&protection) as u32,
            pvExtension: (&raw mut protection).cast(),
        };
        let mut options = WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS {
            // An older Windows refuses versions it does not know. Preferring a resident key came with version 4.
            dwVersion: if self.version() >= 3 { 4 } else { 3 },
            dwTimeoutMilliseconds: common.timeout.as_millis() as u32,
            Extensions: WEBAUTHN_EXTENSIONS {
                cExtensions: request.protection.is_some().into(),
                pExtensions: &mut extension,
            },
            dwAuthenticatorAttachment: common.attachment,
            bRequireResidentKey: request.require_resident.into(),
            dwUserVerificationRequirement: common.user_verification,
            dwAttestationConveyancePreference: request.attestation,
            pExcludeCredentialList: if excluded.cCredentials == 0 { null_mut() } else { &mut excluded },
            bPreferResidentKey: request.prefer_resident.into(),
            ..Default::default()
        };
        let data = client_data(common);
        self.cancellable(|name| {
            options.pCancellationId = name;
            let mut made = null_mut();
            // SAFETY: all that is pointed to lives until the call returns. The answer is copied, then freed. Fields
            // that an older Windows does not have are not read.
            unsafe {
                check(WebAuthNAuthenticatorMakeCredential(
                    self.window as _, &party, &user, &algorithms, &data, &options, &mut made,
                ))?;
                let m = made.as_ref().ok_or(E_FAIL)?;
                let mut statement = copy(m.pbAttestation, m.cbAttestation);
                if statement.is_empty() {
                    statement = vec![0xA0]; // An empty map.
                }
                let answer = Attestation {
                    format: string(m.pwszFormatType),
                    authenticator_data: copy(m.pbAuthenticatorData, m.cbAuthenticatorData),
                    statement,
                    transports: if m.dwVersion >= 3 { m.dwUsedTransport } else { 0 },
                    resident: if m.dwVersion >= 4 { m.bResidentKey != 0 } else { request.require_resident },
                };
                WebAuthNFreeCredentialAttestation(made);
                Ok(answer)
            }
        })
    }

    fn get_assertion(&self, request: &GetAssertion) -> Result<Assertion, u32> {
        let common = &request.common;
        let party = wide(&common.relying_party);
        let mut allowed = entries(&common.credentials);
        let mut allowed: Vec<_> = allowed.iter_mut().map(|entry| &raw mut *entry).collect();
        let mut allowed =
            WEBAUTHN_CREDENTIAL_LIST { cCredentials: allowed.len() as u32, ppCredentials: allowed.as_mut_ptr() };
        let mut options = WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS {
            dwVersion: 4, // The first with a list that has transports. All versions of Windows know it.
            dwTimeoutMilliseconds: common.timeout.as_millis() as u32,
            dwAuthenticatorAttachment: common.attachment,
            dwUserVerificationRequirement: common.user_verification,
            pAllowCredentialList: if allowed.cCredentials == 0 { null_mut() } else { &mut allowed },
            ..Default::default()
        };
        let data = client_data(common);
        self.cancellable(|name| {
            options.pCancellationId = name;
            let mut signed = null_mut();
            // SAFETY: as in `make_credential`.
            unsafe {
                check(WebAuthNAuthenticatorGetAssertion(self.window as _, party.as_ptr(), &data, &options, &mut signed))?;
                let s = signed.as_ref().ok_or(E_FAIL)?;
                let answer = Assertion {
                    credential: copy(s.Credential.pbId, s.Credential.cbId),
                    authenticator_data: copy(s.pbAuthenticatorData, s.cbAuthenticatorData),
                    signature: copy(s.pbSignature, s.cbSignature),
                    user_id: copy(s.pbUserId, s.cbUserId),
                    transports: if s.dwVersion >= 4 { s.dwUsedTransport } else { 0 },
                };
                WebAuthNFreeAssertion(signed);
                Ok(answer)
            }
        })
    }

    fn cancel(&self) {
        if let Some(name) = *lock(&self.running) {
            // SAFETY: `name` is only read. An error means that there is nothing to cancel.
            unsafe { WebAuthNCancelCurrentOperation(&name) };
        }
    }
}
