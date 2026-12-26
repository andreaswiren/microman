//! Passkeys and security keys of this computer, used by programs in the session (WebAuthn, MS-RDPEWA).
//!
//! The server opens a channel, sends one request and waits for the answer. The messages are read and written with
//! `ironrdp-rdpewa`; this module decides what is allowed. The server chooses the relying party (the web site), so
//! nothing reaches the [`Authenticator`] before the app has said yes to [`Event::Passkey`]. After that the
//! authenticator still asks the user by itself.
//!
//! On Windows, [`system`] gives Windows' own dialogs: Windows Hello, security keys and phones. **On Linux there is no
//! authenticator yet**: [`system`] returns `None`, and the channel is then not offered to the server at all.
//!
//! Not supported: extensions other than credProtect (so no PRF/hmac-secret and no large blobs), listing the passkeys
//! of this computer, and servers that send only the hash of the client data, as `webauthn.dll` wants the data itself.

#[cfg(windows)]
mod windows;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ironrdp_dvc::{DvcClientProcessor, DvcMessage, DvcProcessor};
use ironrdp_pdu::PduResult;
use ironrdp_rdpewa::pdu::{CborKey, CborValue, decode_all, encode_to_vec};
use ironrdp_rdpewa::{
    CTAPCLT_UV_NOT_REQUIRED_FLAG, CTAPCLT_UV_PREFERRED_FLAG, CTAPCLT_UV_REQUIRED_FLAG, E_BUSY, E_FAIL, E_INVALIDARG,
    E_NOTIMPL, RdpewaRequest, RdpewaResponse, RpcCommand, S_OK, WebAuthnPara,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::{Command, Event, lock};

pub(crate) const CHANNEL: &str = ironrdp_rdpewa::CHANNEL_NAME;

/// Codes that Windows' WebAuthn functions use too, so that the other side understands them.
pub const CANCELLED: u32 = 0x8009_0036; // NTE_USER_CANCELLED
pub const TIMED_OUT: u32 = 0x8007_05B4; // ERROR_TIMEOUT
pub const NOT_SUPPORTED: u32 = 0x8009_0029; // NTE_NOT_SUPPORTED

// Limits on what the server may send. The standards allow 1023 bytes for an id and 64 for a user handle.
const MAX_REQUEST: usize = 64 << 10;
const MAX_CLIENT_DATA: usize = 16 << 10;
const MAX_ID: usize = 1023;
const MAX_USER: usize = 64;
const MAX_TEXT: usize = 512;
const MAX_CREDENTIALS: usize = 128;
const MAX_ALGORITHMS: usize = 32;
const MAX_QUERIES: usize = 4;

/// Something that holds passkeys. The errors are HRESULTs, such as [`CANCELLED`].
///
/// `make_credential` and `get_assertion` wait for the user. They are called on a thread of their own, never both or
/// twice at the same time.
pub trait Authenticator: Send + Sync {
    /// The version of Windows' WebAuthn functions that this is like. Must return at once.
    fn version(&self) -> u32;
    /// Whether this computer itself can check who the user is, such as with Windows Hello.
    fn has_platform_authenticator(&self) -> Result<bool, u32>;
    fn make_credential(&self, request: &MakeCredential) -> Result<Attestation, u32>;
    fn get_assertion(&self, request: &GetAssertion) -> Result<Assertion, u32>;
    /// Ends the running call, which then returns an error. Called from another thread, again and again until the call
    /// has returned, so it may miss a call that has only just begun.
    fn cancel(&self);
}

/// Windows' own passkey dialogs, above the window with this handle (HWND). `None` on other systems.
pub fn system(window: isize) -> Option<Arc<dyn Authenticator>> {
    #[cfg(windows)]
    return Some(Arc::new(windows::Windows::new(window)));
    #[cfg(not(windows))]
    {
        let _ = window;
        None
    }
}

/// What both kinds of request have. The numbers are those of `webauthn.h` (`WEBAUTHN_...`).
pub struct Common {
    pub relying_party: String,
    /// JSON in UTF-8, with the challenge.
    pub client_data: Vec<u8>,
    pub timeout: Duration,
    pub attachment: u32,
    pub user_verification: u32,
    /// The passkeys that may be used to sign in (any, if there are none), or that must not exist yet.
    pub credentials: Vec<Credential>,
}

pub struct Credential {
    pub id: Vec<u8>,
    pub transports: u32,
}

pub struct MakeCredential {
    pub common: Common,
    pub relying_party_name: String,
    pub user_id: Vec<u8>,
    pub user_name: String,
    pub user_display_name: String,
    /// COSE numbers, the best first.
    pub algorithms: Vec<i32>,
    pub require_resident: bool,
    pub prefer_resident: bool,
    pub attestation: u32,
    /// credProtect, 1 to 3.
    pub protection: Option<u32>,
}

pub struct GetAssertion {
    pub common: Common,
}

pub struct Attestation {
    pub format: String,
    pub authenticator_data: Vec<u8>,
    /// CBOR.
    pub statement: Vec<u8>,
    pub transports: u32,
    pub resident: bool,
}

pub struct Assertion {
    pub credential: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub signature: Vec<u8>,
    /// Empty if the authenticator did not say.
    pub user_id: Vec<u8>,
    pub transports: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasskeyUse {
    SignIn,
    Create,
}

enum Ask {
    Make(MakeCredential),
    Get(GetAssertion),
}

/// Lets one request at a time through to the authenticator. Lives as long as the session.
pub(crate) struct Gate {
    authenticator: Arc<dyn Authenticator>,
    commands: UnboundedSender<Command>,
    current: Mutex<Current>,
    queries: AtomicUsize,
}

/// The request that is being handled.
#[derive(Default)]
struct Current {
    id: u64,
    busy: bool,
    /// The app's answer goes here. `None` once it is given, or when the request is cancelled.
    answer: Option<mpsc::Sender<bool>>,
    running: bool,
    cancelled: bool,
    /// What the server calls it.
    name: Option<Vec<u8>>,
    open: Arc<AtomicBool>,
}

impl Gate {
    pub fn new(authenticator: Arc<dyn Authenticator>, commands: UnboundedSender<Command>) -> Arc<Self> {
        Arc::new(Self { authenticator, commands, current: Mutex::default(), queries: AtomicUsize::new(0) })
    }

    pub fn answer(&self, id: u64, yes: bool) {
        let mut current = lock(&self.current);
        if current.busy && current.id == id
            && let Some(answer) = current.answer.take()
        {
            let _ = answer.send(yes);
        }
    }

    fn cancel(self: &Arc<Self>, which: impl Fn(&Current) -> bool) {
        let mut current = lock(&self.current);
        if !current.busy || current.cancelled || !which(&current) {
            return;
        }
        current.cancelled = true;
        current.answer = None;
        if current.running {
            let (gate, id) = (self.clone(), current.id);
            let still_there = move || {
                let current = lock(&gate.current);
                (current.busy && current.id == id).then(|| gate.authenticator.clone())
            };
            let _ = thread::Builder::new().name("passkey-cancel".into()).spawn(move || {
                while let Some(authenticator) = still_there() {
                    authenticator.cancel();
                    thread::sleep(Duration::from_millis(100));
                }
            });
        }
    }

    /// Asks the app and then the authenticator, on a new thread. An error is the answer to the server.
    fn start(self: &Arc<Self>, ask: Ask, name: Option<Vec<u8>>, reply: Reply) -> Result<(), u32> {
        let (answer, answered) = mpsc::channel();
        let id = {
            let mut current = lock(&self.current);
            if current.busy {
                return Err(E_BUSY);
            }
            let id = current.id + 1;
            let open = reply.open.clone();
            *current = Current { id, busy: true, answer: Some(answer), running: false, cancelled: false, name, open };
            id
        };
        let (common, use_) = match &ask {
            Ask::Make(make) => (&make.common, PasskeyUse::Create),
            Ask::Get(get) => (&get.common, PasskeyUse::SignIn),
        };
        self.send(Command::Event(Event::Passkey { id, relying_party: common.relying_party.clone(), use_ }));
        let gate = self.clone();
        let thread = thread::Builder::new().name("passkey".into()).spawn(move || {
            // A panic must not leave the gate shut.
            let result = catch_unwind(AssertUnwindSafe(|| gate.run(ask, &answered))).unwrap_or(Err(E_FAIL));
            gate.finish(id);
            gate.send(reply.with(match result {
                Ok(payload) => RdpewaResponse::with_payload(S_OK, payload),
                Err(code) => RdpewaResponse::from_hresult(code),
            }));
        });
        thread.map(drop).map_err(|_| {
            self.finish(id);
            E_FAIL
        })
    }

    fn run(&self, mut ask: Ask, answered: &mpsc::Receiver<bool>) -> Result<Vec<u8>, u32> {
        let common = match &mut ask {
            Ask::Make(make) => &mut make.common,
            Ask::Get(get) => &mut get.common,
        };
        let end = Instant::now() + common.timeout;
        match answered.recv_timeout(common.timeout) {
            Ok(true) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(TIMED_OUT),
            _ => return Err(CANCELLED),
        }
        common.timeout = end.saturating_duration_since(Instant::now()).max(MIN_TIMEOUT);
        {
            let mut current = lock(&self.current);
            if current.cancelled {
                return Err(CANCELLED);
            }
            current.running = true;
        }
        match &ask {
            Ask::Make(make) => made(&self.authenticator.make_credential(make)?),
            Ask::Get(get) => signed(&self.authenticator.get_assertion(get)?, &get.common.credentials),
        }
    }

    fn finish(&self, id: u64) {
        *lock(&self.current) = Current { id, ..Current::default() };
        self.send(Command::Event(Event::PasskeyOver { id }));
    }

    /// Asked on a thread, as Windows may take its time. Pages ask this without the user noticing.
    fn query(self: &Arc<Self>, reply: Reply) -> Result<(), u32> {
        if self.queries.fetch_add(1, Ordering::SeqCst) >= MAX_QUERIES {
            self.queries.fetch_sub(1, Ordering::SeqCst);
            return Err(E_BUSY);
        }
        let gate = self.clone();
        let thread = thread::Builder::new().name("passkey-query".into()).spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(|| gate.authenticator.has_platform_authenticator()));
            gate.queries.fetch_sub(1, Ordering::SeqCst);
            gate.send(reply.with(match result.unwrap_or(Err(E_FAIL)) {
                Ok(yes) => RdpewaResponse::with_u32(S_OK, yes.into()),
                Err(code) => RdpewaResponse::from_hresult(code),
            }));
        });
        thread.map(drop).map_err(|_| {
            self.queries.fetch_sub(1, Ordering::SeqCst);
            E_FAIL
        })
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command); // Fails only when the connection has ended.
    }
}

/// Where an answer goes: a channel, while it is open. Numbers of closed channels are used again.
struct Reply {
    channel: u32,
    open: Arc<AtomicBool>,
}

impl Reply {
    fn with(self, response: RdpewaResponse) -> Command {
        Command::Passkey { channel: self.channel, open: self.open, response }
    }
}

/// One opened channel.
pub(crate) struct Channel {
    gate: Arc<Gate>,
    open: Arc<AtomicBool>,
}

impl Channel {
    pub fn new(gate: Arc<Gate>) -> Self {
        Self { gate, open: Arc::new(AtomicBool::new(true)) }
    }

    /// `None` if the answer comes later.
    fn handle(&self, channel: u32, data: &[u8]) -> Result<Option<RdpewaResponse>, u32> {
        if data.len() > MAX_REQUEST {
            return Err(E_INVALIDARG);
        }
        let request = RdpewaRequest::decode(data).map_err(|_| match unknown_command(data) {
            true => E_NOTIMPL,
            false => E_INVALIDARG,
        })?;
        let reply = Reply { channel, open: self.open.clone() };
        match request.command {
            RpcCommand::ApiVersion => {
                return Ok(Some(RdpewaResponse::with_u32(S_OK, self.gate.authenticator.version())));
            }
            RpcCommand::Iuvpaa => self.gate.query(reply)?,
            RpcCommand::CancelCurOp => {
                if request.request_body.len() != 16 {
                    return Err(E_INVALIDARG);
                }
                self.gate.cancel(|current| current.name.as_ref() == Some(&request.request_body));
                return Ok(Some(RdpewaResponse::ok_empty()));
            }
            RpcCommand::WebAuthn => {
                let name = request.webauthn_para.as_ref().and_then(|para| para.cancellation_id.clone());
                if name.as_ref().is_some_and(|name| name.len() != 16) {
                    return Err(E_INVALIDARG);
                }
                self.gate.start(read(&request)?, name, reply)?;
            }
            // The server need not know which passkeys there are.
            RpcCommand::GetCredentials | RpcCommand::GetAuthenticatorList => return Err(E_NOTIMPL),
        }
        Ok(None)
    }
}

ironrdp_core::impl_as_any!(Channel);

impl DvcProcessor for Channel {
    fn channel_name(&self) -> &str {
        CHANNEL
    }

    fn max_message_size(&self) -> Option<usize> {
        Some(MAX_REQUEST)
    }

    fn start(&mut self, _: u32) -> PduResult<Vec<DvcMessage>> {
        Ok(Vec::new())
    }

    fn process(&mut self, channel: u32, data: &[u8]) -> PduResult<Vec<DvcMessage>> {
        let response = self.handle(channel, data).unwrap_or_else(|code| Some(RdpewaResponse::from_hresult(code)));
        Ok(response.into_iter().map(|response| Box::new(response) as DvcMessage).collect())
    }

    /// Also called when the session ends. Nobody waits for the answer any more.
    fn close(&mut self, _: u32) {
        self.open.store(false, Ordering::SeqCst);
        self.gate.cancel(|current| Arc::ptr_eq(&current.open, &self.open));
    }
}

impl DvcClientProcessor for Channel {}

// ---- Reading requests ----

const MIN_TIMEOUT: Duration = Duration::from_secs(15);

type Map = std::collections::BTreeMap<CborKey, CborValue>;

/// Whether this is a good message with a command from a newer version.
fn unknown_command(data: &[u8]) -> bool {
    let map = decode_all(data).and_then(CborValue::into_map);
    let command = map.ok().and_then(|map| map.get(&CborKey::text("command"))?.as_u32().ok());
    command.is_some_and(|command| RpcCommand::from_u32(command).is_none())
}

fn read(request: &RdpewaRequest) -> Result<Ask, u32> {
    parse(request)?.ok_or(E_INVALIDARG)
}

/// `Ok(None)` if anything is missing, of the wrong type, too long or contradictory.
fn parse(request: &RdpewaRequest) -> Result<Option<Ask>, u32> {
    let Ok(body) = request.webauthn_body() else { return Ok(None) };
    let Some(map) = decode_all(&body.ctap_cbor).ok().and_then(|value| value.into_map().ok()) else { return Ok(None) };
    let Some(client_data) = request.client_data_json.clone() else { return Err(NOT_SUPPORTED) };
    let make = matches!(body.subcommand, ironrdp_rdpewa::WebAuthnSubcommand::MakeCredential);
    Ok(read_map(request, &map, client_data, make))
}

fn read_map(request: &RdpewaRequest, map: &Map, client_data: Vec<u8>, make: bool) -> Option<Ask> {
    let field = |key: i64| map.get(&CborKey::Int(key));
    let default = WebAuthnPara::default();
    let para = request.webauthn_para.as_ref().unwrap_or(&default);

    let (hash, party, list) = if make { (1, 2, 5) } else { (2, 1, 3) };
    let hash = field(hash)?.as_bytes().ok()?;
    let good = client_data.len() <= MAX_CLIENT_DATA
        && std::str::from_utf8(&client_data).is_ok()
        && ring::digest::digest(&ring::digest::SHA256, &client_data).as_ref() == hash;
    if !good {
        return None;
    }
    let party = if make { field(party)?.as_map().ok()?.get(&CborKey::text("id"))? } else { field(party)? };
    let party = party.as_text().ok()?;
    // Shown to the user, so nothing that could look like something else. A name in another script is in punycode.
    if party.is_empty() || party.len() > 253 || !party.bytes().all(|byte| byte.is_ascii_graphic()) {
        return None;
    }
    if request.rp_id.as_ref().is_some_and(|other| other != party) {
        return None;
    }
    let user_verification = match para.user_verification.as_u32() {
        0 if request.flags & CTAPCLT_UV_REQUIRED_FLAG != 0 => 1,
        0 if request.flags & CTAPCLT_UV_PREFERRED_FLAG != 0 => 2,
        0 if request.flags & CTAPCLT_UV_NOT_REQUIRED_FLAG != 0 => 3,
        given => given,
    };
    let timeout = match request.timeout_ms {
        0 => Duration::from_secs(120),
        given => Duration::from_millis(given.into()).clamp(MIN_TIMEOUT, Duration::from_secs(600)),
    };
    let common = Common {
        relying_party: party.to_owned(),
        client_data,
        timeout,
        attachment: para.attachment.as_u32(),
        user_verification,
        credentials: match field(list) {
            Some(list) => credentials(list)?,
            None => Vec::new(),
        },
    };
    if !make {
        return Some(Ask::Get(GetAssertion { common }));
    }

    let user = field(3)?.as_map().ok()?;
    let user_id = user.get(&CborKey::text("id"))?.as_bytes().ok()?;
    if user_id.is_empty() || user_id.len() > MAX_USER {
        return None;
    }
    let algorithms = field(4)?.as_array().ok()?;
    if algorithms.is_empty() || algorithms.len() > MAX_ALGORITHMS {
        return None;
    }
    let algorithm = |entry: &CborValue| {
        let entry = entry.as_map().ok()?;
        (entry.get(&CborKey::text("type"))?.as_text().ok()? == "public-key").then_some(())?;
        i32::try_from(entry.get(&CborKey::text("alg"))?.as_i64().ok()?).ok()
    };
    let resident = match field(7) {
        Some(options) => options.as_map().ok()?.get(&CborKey::text("rk")).is_some_and(|v| v.as_bool().unwrap_or(true)),
        None => false,
    };
    let protection = match field(6) {
        Some(extensions) => match extensions.as_map().ok()?.get(&CborKey::text("credProtect")) {
            Some(level) => Some(level.as_u32().ok().filter(|level| (1..=3).contains(level))?),
            None => None,
        },
        None => None,
    };
    Some(Ask::Make(MakeCredential {
        relying_party_name: text(field(2)?.as_map().ok()?, "name")?,
        user_id: user_id.to_vec(),
        user_name: text(user, "name")?,
        user_display_name: text(user, "displayName")?,
        algorithms: algorithms.iter().map(algorithm).collect::<Option<_>>()?,
        // "rk" is also set for "preferred", where the two flags are more exact.
        require_resident: para.require_resident_key || (resident && !para.prefer_resident_key),
        prefer_resident: para.prefer_resident_key,
        attestation: para.attestation.as_u32(),
        protection,
        common,
    }))
}

/// Text for a dialog, or an empty one if there is none.
fn text(map: &Map, key: &str) -> Option<String> {
    let Some(value) = map.get(&CborKey::text(key)) else { return Some(String::new()) };
    let text = value.as_text().ok()?;
    (text.len() <= MAX_TEXT && !text.chars().any(char::is_control)).then(|| text.to_owned())
}

/// One bad entry spoils the list: with fewer entries, or none, it would mean something else.
fn credentials(list: &CborValue) -> Option<Vec<Credential>> {
    let list = list.as_array().ok().filter(|list| list.len() <= MAX_CREDENTIALS)?;
    let read = |entry: &CborValue| {
        let entry = entry.as_map().ok()?;
        let id = entry.get(&CborKey::text("id"))?.as_bytes().ok()?;
        let kind = entry.get(&CborKey::text("type"))?.as_text().ok()?;
        let transports = match entry.get(&CborKey::text("transports")) {
            Some(transports) => transports.as_u32().ok()?,
            None => 0,
        };
        let good = kind == "public-key" && !id.is_empty() && id.len() <= MAX_ID;
        good.then(|| Credential { id: id.to_vec(), transports })
    };
    list.iter().map(read).collect()
}

// ---- Writing answers ----

fn made(made: &Attestation) -> Result<Vec<u8>, u32> {
    let statement = decode_all(&made.statement).and_then(CborValue::into_map).map_err(|_| E_FAIL)?;
    let body = [
        (CborKey::Int(1), CborValue::Text(made.format.clone())),
        (CborKey::Int(2), CborValue::Bytes(made.authenticator_data.clone())),
        (CborKey::Int(3), CborValue::Map(statement)),
    ];
    // The model of the authenticator, if the data says so: 32 bytes of hash, the flags and a counter come first.
    let data = &made.authenticator_data;
    let model = data.get(37..53).filter(|_| data[32] & 0x40 != 0).unwrap_or(&[0; 16]);
    let index = ("credentialListIndexPlusOne", CborValue::Negative(-1));
    payload(body.into(), model, made.transports, [index, ("residentKey", CborValue::Bool(made.resident))])
}

fn signed(signed: &Assertion, allowed: &[Credential]) -> Result<Vec<u8>, u32> {
    let credential = [("id", CborValue::Bytes(signed.credential.clone())), ("type", CborValue::Text("public-key".into()))];
    let mut body = Map::from([
        (CborKey::Int(1), CborValue::Map(credential.map(|(key, value)| (CborKey::text(key), value)).into())),
        (CborKey::Int(2), CborValue::Bytes(signed.authenticator_data.clone())),
        (CborKey::Int(3), CborValue::Bytes(signed.signature.clone())),
    ]);
    if !signed.user_id.is_empty() {
        let user = [(CborKey::text("id"), CborValue::Bytes(signed.user_id.clone()))];
        body.insert(CborKey::Int(4), CborValue::Map(user.into()));
    }
    let index = allowed.iter().position(|credential| credential.id == signed.credential).map_or(0, |at| at as u64 + 1);
    payload(body, &[0; 16], signed.transports, [("credentialListIndexPlusOne", CborValue::Unsigned(index))])
}

/// Written here because `ironrdp-rdpewa` spells some names as in the tables of the specification. What Windows sends,
/// in the examples there, is in lower case.
fn payload<const N: usize>(
    body: Map,
    model: &[u8],
    transports: u32,
    more: [(&str, CborValue); N],
) -> Result<Vec<u8>, u32> {
    let text = |text: &str| CborValue::Text(text.into());
    let map = |entries: Vec<(&str, CborValue)>| {
        CborValue::Map(entries.into_iter().map(|(key, value)| (CborKey::text(key), value)).collect())
    };
    let mut device = vec![
        ("maxMsgSize", CborValue::Unsigned(1200)),
        ("maxSerializedLargeBlobArray", CborValue::Unsigned(1024)),
        ("providerType", text("Platform")),
        ("providerName", text("microman")),
        ("devicePath", text("")),
        ("manufacturer", text("")),
        ("product", text("")),
        ("aaGuid", CborValue::Bytes(model.to_vec())),
        ("uvStatus", CborValue::Unsigned(0)),
        ("uvRetries", CborValue::Unsigned(0)),
        ("transports", CborValue::Unsigned(transports.into())),
    ];
    device.extend(more);
    let mut response = vec![0]; // Success.
    response.extend(encode_to_vec(&CborValue::Map(body)).map_err(|_| E_FAIL)?);
    let all = [("deviceInfo", map(device)), ("status", CborValue::Unsigned(0)), ("response", CborValue::Bytes(response))];
    encode_to_vec(&map(all.into())).map_err(|_| E_FAIL)
}

#[cfg(test)]
mod tests;
