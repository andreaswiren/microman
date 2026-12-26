//! WebAuthn through a real session with `ironrdp-server`, with a made-up authenticator. Windows is never asked.

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ironrdp_dvc::{DvcMessage, DvcProcessor, DvcServerProcessor};
use ironrdp_pdu::PduResult;
use ironrdp_rdpewa::pdu::{CborKey, CborValue, decode_all, encode_to_vec};
use ironrdp_rdpewa::{
    RdpewaRequest, RdpewaResponse, RpcCommand, WebAuthnPara, WebAuthnRequestBody, WebAuthnResponsePayload,
    WebAuthnSubcommand,
};
use ironrdp_server::ServerEvent;
use microman_rdp::webauthn::*;
use microman_rdp::{Event, Options};
use common::{Client, Kind, LONG, Server, options, serve, start};

const SITE: &str = "example.com";
const DATA: &[u8] = br#"{"type":"webauthn.get","challenge":"AAAA","origin":"https://example.com"}"#;
const BUSY: u32 = 0x8007_00AA;
const INVALID: u32 = 0x8007_0057;
const NOT_IMPLEMENTED: u32 = 0x8000_4001;

#[derive(Default)]
struct Fake {
    calls: AtomicUsize,
    /// Wait for `cancel`, as a dialog does.
    waits: AtomicBool,
    panics: AtomicBool,
    cancelled: AtomicBool,
    last: Mutex<Vec<String>>,
}

impl Fake {
    fn call(&self, common: &Common, kind: &str) -> Result<(), u32> {
        assert_eq!(common.client_data, DATA);
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.last.lock().unwrap().push(format!("{kind} {}", common.relying_party));
        assert!(!self.panics.load(Ordering::SeqCst), "on purpose");
        while self.waits.load(Ordering::SeqCst) {
            if self.cancelled.swap(false, Ordering::SeqCst) {
                return Err(CANCELLED);
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

impl Authenticator for Fake {
    fn version(&self) -> u32 {
        7
    }
    fn has_platform_authenticator(&self) -> Result<bool, u32> {
        Ok(true)
    }
    fn make_credential(&self, request: &MakeCredential) -> Result<Attestation, u32> {
        self.call(&request.common, "make")?;
        let authenticator_data = vec![0x41; 60];
        Ok(Attestation { format: "none".into(), authenticator_data, statement: vec![0xA0], transports: 16, resident: true })
    }
    fn get_assertion(&self, request: &GetAssertion) -> Result<Assertion, u32> {
        self.call(&request.common, "get")?;
        Ok(Assertion {
            credential: request.common.credentials[0].id.clone(),
            authenticator_data: vec![5; 37],
            signature: vec![9; 3000], // More than one fragment.
            user_id: b"me".to_vec(),
            transports: 16,
        })
    }
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

/// The server's side of one channel: sends a message when it opens, and hands on what comes back.
struct Remote(Vec<u8>, Sender<Vec<u8>>);
ironrdp_core::impl_as_any!(Remote);
impl DvcProcessor for Remote {
    fn channel_name(&self) -> &str {
        "WebAuthN_Channel"
    }
    fn start(&mut self, _: u32) -> PduResult<Vec<DvcMessage>> {
        Ok(vec![Box::new(RdpewaResponse {
            hresult: u32::from_le_bytes(self.0[..4].try_into().unwrap()),
            payload: self.0[4..].to_vec(),
        })])
    }
    fn process(&mut self, _: u32, data: &[u8]) -> PduResult<Vec<DvcMessage>> {
        let _ = self.1.send(data.to_vec());
        Ok(vec![])
    }
}
impl DvcServerProcessor for Remote {}

struct Call {
    id: u32,
    answer: Receiver<Vec<u8>>,
}

impl Call {
    fn answer(&self) -> (u32, Vec<u8>) {
        let response = RdpewaResponse::decode(&self.answer.recv_timeout(LONG).unwrap()).unwrap();
        (response.hresult, response.payload)
    }
}

fn send(server: &Server, data: Vec<u8>) -> Call {
    for _ in 0..500 {
        let (answer_sender, answer) = channel();
        let (id_sender, id) = channel();
        let data = data.clone();
        let create = move |id| -> Box<dyn DvcServerProcessor> {
            id_sender.send(id).unwrap();
            Box::new(Remote(data, answer_sender))
        };
        server.events.send(ServerEvent::CreateDynamicChannel(Box::new(create))).unwrap();
        // The server drops the request if it comes before the channels are negotiated.
        if let Ok(id) = id.recv_timeout(LONG) {
            return Call { id, answer };
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the server does not open channels");
}

fn request(command: RpcCommand, body: Vec<u8>) -> RdpewaRequest {
    RdpewaRequest {
        command,
        flags: 0,
        rp_id: None,
        timeout_ms: 0,
        transaction_id: vec![0; 16],
        client_data_json: None,
        webauthn_para: None,
        request_body: body,
        raw: Default::default(),
    }
}

fn text(text: &str) -> CborValue {
    CborValue::Text(text.into())
}

fn map<const N: usize>(entries: [(&str, CborValue); N]) -> CborValue {
    CborValue::Map(entries.into_iter().map(|(key, value)| (CborKey::text(key), value)).collect())
}

fn ceremony(create: bool, name: u8) -> Vec<u8> {
    let hash = CborValue::Bytes(ring::digest::digest(&ring::digest::SHA256, DATA).as_ref().to_vec());
    let id = |id: &[u8]| ("id", CborValue::Bytes(id.to_vec()));
    let fields = match create {
        true => vec![
            (1, hash),
            (2, map([("id", text(SITE))])),
            (3, map([id(b"me"), ("name", text("me"))])),
            (4, CborValue::Array(vec![map([("alg", CborValue::Negative(-7)), ("type", text("public-key"))])])),
        ],
        false => vec![
            (1, text(SITE)),
            (2, hash),
            (3, CborValue::Array(vec![map([id(b"passkey"), ("type", text("public-key"))])])),
        ],
    };
    let fields = CborValue::Map(fields.into_iter().map(|(key, value)| (CborKey::Int(key), value)).collect());
    let subcommand = if create { WebAuthnSubcommand::MakeCredential } else { WebAuthnSubcommand::GetAssertion };
    let body = WebAuthnRequestBody { subcommand, ctap_cbor: encode_to_vec(&fields).unwrap() };
    let mut request = request(RpcCommand::WebAuthn, body.encode());
    request.client_data_json = Some(DATA.to_vec());
    request.webauthn_para = Some(WebAuthnPara { cancellation_id: Some(vec![name; 16]), ..Default::default() });
    request.encode().unwrap()
}

fn cancel(name: u8) -> Vec<u8> {
    request(RpcCommand::CancelCurOp, vec![name; 16]).encode().unwrap()
}

fn begin() -> (Server, Client, Arc<Fake>) {
    let (server, fake) = (serve(Kind::Nla), Arc::new(Fake::default()));
    let client = start(Options { passkeys: Some(fake.clone()), ..options(server.address) });
    client.connected();
    (server, client, fake)
}

fn question(client: &Client) -> (u64, PasskeyUse) {
    client.wait("a question", |event| match event {
        Event::Passkey { id, relying_party, use_ } => {
            assert_eq!(relying_party, SITE);
            Some((*id, *use_))
        }
        Event::PasskeyOver { .. } => panic!("over too early"),
        _ => None,
    })
}

fn over(client: &Client, expected: u64) {
    client.wait("the end of the question", |event| (*event == Event::PasskeyOver { id: expected }).then_some(()));
}

#[test]
fn sign_in_and_create_after_a_yes() {
    let (server, client, fake) = begin();
    let version = send(&server, request(RpcCommand::ApiVersion, vec![]).encode().unwrap());
    assert_eq!(version.answer(), (0, vec![7, 0, 0, 0]));
    let here = send(&server, request(RpcCommand::Iuvpaa, vec![]).encode().unwrap());
    assert_eq!(here.answer(), (0, vec![1, 0, 0, 0]));

    let call = send(&server, ceremony(false, 1));
    let (id, kind) = question(&client);
    assert_eq!(kind, PasskeyUse::SignIn);
    // Nothing happens before the answer, also not after an answer to something else.
    client.session.answer_passkey(id + 1, true);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    assert!(call.answer.try_recv().is_err());
    client.session.answer_passkey(id, true);
    over(&client, id);
    let (code, payload) = call.answer();
    assert_eq!(code, 0);
    let payload = WebAuthnResponsePayload::decode(&payload).unwrap();
    assert_eq!((payload.status, payload.response[0], payload.device_info.transports), (0, 0, 16));
    let body = decode_all(&payload.response[1..]).unwrap().into_map().unwrap();
    assert_eq!(body[&CborKey::Int(3)], CborValue::Bytes(vec![9; 3000]));

    let call = send(&server, ceremony(true, 2));
    let (id, kind) = question(&client);
    assert_eq!(kind, PasskeyUse::Create);
    client.session.answer_passkey(id, true);
    let payload = WebAuthnResponsePayload::decode(&call.answer().1).unwrap();
    assert_eq!(payload.device_info.aa_guid, [0x41; 16]);
    let body = decode_all(&payload.response[1..]).unwrap().into_map().unwrap();
    assert_eq!(body[&CborKey::Int(1)], text("none"));
    assert_eq!(*fake.last.lock().unwrap(), ["get example.com", "make example.com"]);
}

#[test]
fn a_no_and_bad_requests() {
    let (server, client, fake) = begin();
    let call = send(&server, ceremony(false, 1));
    let (id, _) = question(&client);
    client.session.answer_passkey(id, false);
    client.session.answer_passkey(id, true); // Too late.
    assert_eq!(call.answer(), (CANCELLED, vec![]));
    over(&client, id);

    let mut only_hash = RdpewaRequest::decode(&ceremony(false, 1)).unwrap();
    only_hash.client_data_json = None;
    let unknown = encode_to_vec(&map([("command", CborValue::Unsigned(99))])).unwrap();
    for (data, code) in [
        (b"nonsense".to_vec(), INVALID),
        (ceremony(false, 1)[..200].to_vec(), INVALID),
        (only_hash.encode().unwrap(), NOT_SUPPORTED),
        (unknown, NOT_IMPLEMENTED),
        (request(RpcCommand::GetAuthenticatorList, vec![]).encode().unwrap(), NOT_IMPLEMENTED),
        (request(RpcCommand::CancelCurOp, vec![1; 3]).encode().unwrap(), INVALID),
    ] {
        assert_eq!(send(&server, data).answer(), (code, vec![]));
    }
    // Too large: the channel is closed without an answer, and the session goes on.
    let call = send(&server, vec![0xA0; 70_000]);
    assert!(call.answer.recv_timeout(Duration::from_secs(1)).is_err());
    let version = send(&server, request(RpcCommand::ApiVersion, vec![]).encode().unwrap());
    assert_eq!(version.answer().0, 0);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn one_at_a_time_and_cancel() {
    let (server, client, fake) = begin();
    // While the app asks.
    let call = send(&server, ceremony(false, 1));
    let (id, _) = question(&client);
    assert_eq!(send(&server, ceremony(true, 2)).answer(), (BUSY, vec![]));
    assert_eq!(send(&server, cancel(2)).answer(), (0, vec![])); // Another one.
    assert!(call.answer.recv_timeout(Duration::from_millis(200)).is_err());
    assert_eq!(send(&server, cancel(1)).answer(), (0, vec![]));
    assert_eq!(call.answer(), (CANCELLED, vec![]));
    over(&client, id);
    client.session.answer_passkey(id, true);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);

    // While the authenticator asks. The session goes on meanwhile.
    fake.waits.store(true, Ordering::SeqCst);
    let call = send(&server, ceremony(false, 3));
    let (id, _) = question(&client);
    client.session.answer_passkey(id, true);
    client.session.mouse_move(5, 6);
    assert_eq!(server.input.recv_timeout(LONG).unwrap(), "Move { x: 5, y: 6 }");
    while fake.calls.load(Ordering::SeqCst) == 0 {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(send(&server, ceremony(false, 4)).answer(), (BUSY, vec![]));
    assert_eq!(send(&server, cancel(3)).answer(), (0, vec![]));
    assert_eq!(call.answer(), (CANCELLED, vec![]));
    over(&client, id);

    // The server closes the channel.
    let call = send(&server, ceremony(false, 5));
    let (id, _) = question(&client);
    let close = ServerEvent::CloseDynamicChannel { channel_id: call.id, is_current: Box::new(|| true) };
    server.events.send(close).unwrap();
    over(&client, id);

    // An authenticator that breaks does not shut the gate.
    fake.waits.store(false, Ordering::SeqCst);
    fake.panics.store(true, Ordering::SeqCst);
    let call = send(&server, ceremony(false, 6));
    let (id, _) = question(&client);
    client.session.answer_passkey(id, true);
    assert_eq!(call.answer(), (0x8000_4005, vec![]));
    over(&client, id);
    fake.panics.store(false, Ordering::SeqCst);
    let call = send(&server, ceremony(false, 7));
    client.session.answer_passkey(question(&client).0, true);
    assert_eq!(call.answer().0, 0);
}

#[test]
fn closing_the_session_cancels() {
    for answered in [false, true] {
        let (server, client, fake) = begin();
        fake.waits.store(true, Ordering::SeqCst);
        let _call = send(&server, ceremony(false, 1));
        let (id, _) = question(&client);
        if answered {
            client.session.answer_passkey(id, true);
            while fake.calls.load(Ordering::SeqCst) == 0 {
                thread::sleep(Duration::from_millis(5));
            }
        }
        client.session.close();
        assert_eq!(client.closed(), Ok(()));
        drop(client);
        // All threads are gone when only the test still has the authenticator.
        for _ in 0..1000 {
            if Arc::strong_count(&fake) == 1 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(Arc::strong_count(&fake), 1, "answered: {answered}");
        assert_eq!(fake.calls.load(Ordering::SeqCst), usize::from(answered));
    }
}

#[test]
fn off_by_default() {
    let server = serve(Kind::Nla);
    let client = start(options(server.address));
    client.connected();
    let call = send(&server, ceremony(false, 1));
    assert!(call.answer.recv_timeout(Duration::from_secs(1)).is_err());
    client.session.mouse_move(1, 2);
    assert_eq!(server.input.recv_timeout(LONG).unwrap(), "Move { x: 1, y: 2 }");
}

/// A server for the window test of the app. It says what it got, and does what it is told: `passkey`, `end`.
#[test]
#[ignore = "waits for commands"]
fn by_hand() {
    let server = serve(Kind::Nla);
    println!("\nport {} {}", server.address.port(), server.fingerprint);
    let (lines, commands) = channel();
    thread::spawn(move || std::io::stdin().lines().map_while(Result::ok).for_each(|line| drop(lines.send(line))));
    let mut calls = Vec::new();
    loop {
        server.input.try_iter().for_each(|input| println!("input {input}"));
        server.pasted.try_iter().for_each(|text| println!("pasted {text}"));
        calls.retain(|call: &Call| match call.answer.try_recv() {
            Ok(data) => {
                println!("answer {:#x}", RdpewaResponse::decode(&data).unwrap().hresult);
                false
            }
            Err(_) => true,
        });
        match commands.recv_timeout(Duration::from_millis(20)) {
            Ok(line) if line == "passkey" => calls.push(send(&server, ceremony(false, 1))),
            Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Err(_) => {}
        }
    }
}
