//! With the examples of the specification (MS-RDPEWA, section 4).

use super::*;

const VERSION: &str = "A467636F6D6D616E640565666C616773006774696D656F7574006D7472616E73616374696F6E49645000000000000000000000000000000000";
const CANCEL: &str = "A567636F6D6D616E640765666C616773006774696D656F7574006772657175657374507FDFBDDF0000000000000000000000006D7472616E73616374696F6E49645000000000000000000000000000000000";
const LIST: &str = "AA67636F6D6D616E640965666C616773006774696D656F7574006D7472616E73616374696F6E496450D68633AC1123364E9709E201FD05693C7566696C7465724879627269645472616E73706F7274F4647270496468637461702E646576782061757468656E74696361746F72496E666F4C6F676F526571756573745479706500781F706C7567696E4175746F66696C6C5363656E6172696F537570706F72746564F46F75765472616E73616374696F6E4964500000000000000000000000000000000071746869726450617274795061796D656E74F4";
/// The inner map of the example for a new passkey.
const MAKE: &str = "A701582019EEDF1F51A140B34B316293B10C2BC0E6C53860771BB1DDA4A82E5DE94A4E7C02A262696468637461702E646576646E616D6574576562417574686E20546573742053657276657203A3626964506D696B65406578616D706C652E636F6D646E616D65706D696B65406578616D706C652E636F6D6B646973706C61794E616D656C4D696B65204D61726C6F77650482A263616C672664747970656A7075626C69632D6B6579A263616C6739010064747970656A7075626C69632D6B65790582A3626964501CA0E7AAAB613DA3FAC3C76366A6046E64747970656A7075626C69632D6B65796A7472616E73706F72747301A3626964502180DA5815A4443A91050803E93EF39A64747970656A7075626C69632D6B65796A7472616E73706F7274730106A56863726564426C6F624431323132696C61726765426C6F62A167737570706F7274697072656665727265646B6372656450726F74656374026C6C61726765426C6F624B6579F56C6D696E50696E4C656E677468F507A162726BF5";
const MAKE_DATA: &str = "7B2274797065223A22776562617574686E2E637265617465222C226368616C6C656E6765223A226158774C66703935524A6D5F5F366E4D753442504C7152476D42453675504D75582D3170506B6542517841222C226F726967696E223A2268747470733A2F2F637461702E646576222C2263726F73734F726967696E223A66616C73652C226F746865725F6B6579735F63616E5F62655F61646465645F68657265223A22646F206E6F7420636F6D7061726520636C69656E74446174614A534F4E20616761696E737420612074656D706C6174652E205365652068747470733A2F2F676F6F2E676C2F796162506578227D";
const GET: &str = "A50168637461702E6465760258206F43BB640674BE2C2CC33AD6F0F08E450DC035F2113D1FB38A6985E32D3CB14F0382A262696458301C1AEF38C820EE448C7BF0EE8512BF9A813A96B73019E028E14270EB5AD74D2383EE72AC40DDABF53D3222CEBEA861D464747970656A7075626C69632D6B6579A26269645820BC365B699040F8B4819833CF2F0FB4733BD424A3B043913C8CF5527799F4373A64747970656A7075626C69632D6B657904A16863726564426C6F62F505A1627570F5";
const GET_DATA: &str = "7B2274797065223A22776562617574686E2E676574222C226368616C6C656E6765223A2250755F3865394D4C4F6245415459454E396841765F4F57435A7567594C706E4C6B464B46684C3478486949222C226F726967696E223A2268747470733A2F2F637461702E646576222C2263726F73734F726967696E223A66616C73657D";

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

fn key(name: &str) -> CborKey {
    CborKey::text(name)
}

/// The outer message, as in the examples. The names of the keys are checked against the examples in other tests.
fn outer(command: u8, inner: Map, client_data: &[u8], change: impl FnOnce(&mut Map)) -> Vec<u8> {
    let mut request = vec![command];
    request.extend(encode_to_vec(&CborValue::Map(inner)).unwrap());
    let para = [
        (key("wnd"), CborValue::Unsigned(197430)),
        (key("attachment"), CborValue::Unsigned(2)),
        (key("requireResident"), CborValue::Bool(true)),
        (key("preferResident"), CborValue::Bool(false)),
        (key("userVerification"), CborValue::Unsigned(1)),
        (key("attestationPreference"), CborValue::Unsigned(3)),
        (key("cancellationId"), CborValue::Bytes(vec![7; 16])),
    ];
    let mut map = Map::from([
        (key("command"), CborValue::Unsigned(5)),
        (key("flags"), CborValue::Unsigned(0x1440_0000)),
        (key("timeout"), CborValue::Unsigned(300_000)),
        (key("request"), CborValue::Bytes(request)),
        (key("webAuthNPara"), CborValue::Map(para.into())),
        (key("clientDataJSON"), CborValue::Bytes(client_data.to_vec())),
    ]);
    change(&mut map);
    encode_to_vec(&CborValue::Map(map)).unwrap()
}

fn inner(text: &str) -> Map {
    decode_all(&hex(text)).unwrap().into_map().unwrap()
}

fn read_bytes(data: &[u8]) -> Result<Ask, u32> {
    read(&RdpewaRequest::decode(data).map_err(|_| E_INVALIDARG)?)
}

#[test]
fn requests_of_the_specification() {
    let Ok(Ask::Make(make)) = read_bytes(&outer(1, inner(MAKE), &hex(MAKE_DATA), |_| {})) else { panic!() };
    assert_eq!((&*make.common.relying_party, &*make.relying_party_name), ("ctap.dev", "WebAuthn Test Server"));
    assert_eq!((&*make.user_name, &*make.user_display_name), ("mike@example.com", "Mike Marlowe"));
    assert_eq!((&*make.user_id, &*make.algorithms), (&b"mike@example.com"[..], &[-7, -257][..]));
    assert_eq!((make.common.attachment, make.common.user_verification, make.attestation), (2, 1, 3));
    assert_eq!((make.require_resident, make.prefer_resident, make.protection), (true, false, Some(2)));
    assert_eq!(make.common.timeout, Duration::from_secs(300));
    let ids: Vec<_> = make.common.credentials.iter().map(|c| (c.id.len(), c.transports)).collect();
    assert_eq!(ids, [(16, 1), (16, 1)]);

    let Ok(Ask::Get(get)) = read_bytes(&outer(2, inner(GET), &hex(GET_DATA), |_| {})) else { panic!() };
    assert_eq!(get.common.relying_party, "ctap.dev");
    assert_eq!(get.common.credentials.iter().map(|c| c.id.len()).collect::<Vec<_>>(), [48, 32]);

    let list = RdpewaRequest::decode(&hex(LIST)).unwrap();
    assert_eq!((list.command, list.rp_id.as_deref()), (RpcCommand::GetCredentials, Some("ctap.dev")));
    let cancel = RdpewaRequest::decode(&hex(CANCEL)).unwrap();
    assert_eq!((cancel.command, cancel.request_body.len()), (RpcCommand::CancelCurOp, 16));
    // The example for the version has the number of another command, but it shows the names of the keys.
    assert_eq!(RdpewaRequest::decode(&hex(VERSION)).unwrap().transaction_id, [0; 16]);
}

#[test]
fn bad_requests_are_refused() {
    let refused = |what: &str, data: &[u8], code: u32| assert_eq!(read_bytes(data).err(), Some(code), "{what}");
    let get = |change: &dyn Fn(&mut Map)| {
        let mut map = inner(GET);
        change(&mut map);
        outer(2, map, &hex(GET_DATA), |_| {})
    };
    let make = |change: &dyn Fn(&mut Map)| {
        let mut map = inner(MAKE);
        change(&mut map);
        outer(1, map, &hex(MAKE_DATA), |_| {})
    };
    let set = |at: i64, value: CborValue| move |map: &mut Map| drop(map.insert(CborKey::Int(at), value.clone()));
    let text = |text: &str| CborValue::Text(text.into());
    let entry = |id: usize, kind: &str| {
        CborValue::Map([(key("id"), CborValue::Bytes(vec![1; id])), (key("type"), text(kind))].into())
    };
    assert!(read_bytes(&get(&set(3, CborValue::Array(vec![entry(1023, "public-key"); 40])))).is_ok());
    for party in ["", "a b", "bänk.example", "bank.example\u{202e}", "a\0b", &"a".repeat(254)] {
        refused(party, &get(&set(1, text(party))), E_INVALIDARG);
    }
    refused("another hash", &get(&set(2, CborValue::Bytes(vec![0; 32]))), E_INVALIDARG);
    refused("no list", &get(&set(3, text("x"))), E_INVALIDARG);
    refused("a long id", &get(&set(3, CborValue::Array(vec![entry(1024, "public-key")]))), E_INVALIDARG);
    refused("an empty id", &get(&set(3, CborValue::Array(vec![entry(0, "public-key")]))), E_INVALIDARG);
    refused("a strange kind", &get(&set(3, CborValue::Array(vec![entry(9, "other")]))), E_INVALIDARG);
    refused("a long list", &get(&set(3, CborValue::Array(vec![entry(9, "public-key"); 129]))), E_INVALIDARG);
    for at in 1..=4 {
        refused("something missing", &make(&|map| drop(map.remove(&CborKey::Int(at)))), E_INVALIDARG);
        refused("a wrong type", &make(&set(at, CborValue::Null)), E_INVALIDARG);
    }
    refused("no algorithm", &make(&set(4, CborValue::Array(vec![]))), E_INVALIDARG);
    for (field, value) in [
        ("name", text("two\nlines")),
        ("name", text(&"a".repeat(513))),
        ("id", CborValue::Bytes(vec![1; 65])),
        ("id", CborValue::Bytes(vec![])),
    ] {
        let mut user = inner(MAKE)[&CborKey::Int(3)].clone().into_map().unwrap();
        user.insert(key(field), value);
        refused("a bad user", &make(&set(3, CborValue::Map(user))), E_INVALIDARG);
    }
    refused("another site outside", &outer(2, inner(GET), &hex(GET_DATA), |map| {
        map.insert(key("rpId"), text("other.example"));
    }), E_INVALIDARG);
    refused("only the hash", &outer(2, inner(GET), &hex(GET_DATA), |map| {
        map.remove(&key("clientDataJSON"));
    }), NOT_SUPPORTED);
    let long = vec![b' '; MAX_CLIENT_DATA + 1];
    let hash = CborValue::Bytes(ring::digest::digest(&ring::digest::SHA256, &long).as_ref().to_vec());
    let mut map = inner(GET);
    map.insert(CborKey::Int(2), hash);
    refused("long client data", &outer(2, map, &long, |_| {}), E_INVALIDARG);
    refused("an unknown request", &outer(3, inner(GET), &hex(GET_DATA), |_| {}), E_INVALIDARG);
}

/// Cut or changed anywhere: an answer or a refusal, never a panic.
#[test]
fn damaged_requests() {
    let good = [outer(1, inner(MAKE), &hex(MAKE_DATA), |_| {}), outer(2, inner(GET), &hex(GET_DATA), |_| {}), hex(LIST)];
    for good in &good {
        for at in 0..good.len() {
            assert!(read_bytes(&good[..at]).is_err());
            for change in [0x01, 0x20, 0x80, 0xFF] {
                let mut bad = good.clone();
                bad[at] ^= change;
                let _ = read_bytes(&bad);
                let _ = unknown_command(&bad);
            }
        }
    }
    let deep = [vec![0x81; 60_000], vec![0]].concat();
    assert!(read_bytes(&deep).is_err());
    assert!(read_bytes(&[0xBB, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]).is_err());
}

/// The answers of the specification, with the device's details left out.
#[test]
fn answers_are_like_those_of_the_specification() {
    let data = hex("3D3CA4E1D7E11F604B32D0EFE18B449B057CC736ECE0BF820A42555426DB8834C500000003D8522D9F575B486688A9BA99FA02F35B0000");
    let statement = hex("A163616C6726");
    let answer = Attestation { format: "packed".into(), authenticator_data: data.clone(), statement, transports: 1, resident: true };
    let map = decode_all(&made(&answer).unwrap()).unwrap().into_map().unwrap();
    assert_eq!(map[&key("status")], CborValue::Unsigned(0));
    let response = map[&key("response")].as_bytes().unwrap();
    // 00, then a map with 1: "packed", 2: the data ...
    assert_eq!(response[..12], hex("00A301667061636B65640258"));
    assert_eq!(response[13..13 + data.len()], data);
    assert_eq!(response[13 + data.len()..], hex("03A163616C6726"));
    let device = map[&key("deviceInfo")].as_map().unwrap();
    assert_eq!(device[&key("aaGuid")], CborValue::Bytes(hex("D8522D9F575B486688A9BA99FA02F35B")));
    assert_eq!(device[&key("residentKey")], CborValue::Bool(true));

    let answer = Assertion {
        credential: hex("BC36"),
        authenticator_data: hex("3D3C"),
        signature: hex("3045"),
        user_id: b"mike".to_vec(),
        transports: 0,
    };
    let allowed = [Credential { id: vec![1], transports: 0 }, Credential { id: hex("BC36"), transports: 0 }];
    let map = decode_all(&signed(&answer, &allowed).unwrap()).unwrap().into_map().unwrap();
    let response = map[&key("response")].as_bytes().unwrap();
    let expected = "00A401A262696442BC3664747970656A7075626C69632D6B657902423D3C0342304504A1626964446D696B65";
    assert_eq!(response, hex(expected));
    let device = map[&key("deviceInfo")].as_map().unwrap();
    assert_eq!(device[&key("credentialListIndexPlusOne")], CborValue::Unsigned(2));

    let broken = Attestation { format: "x".into(), authenticator_data: vec![], statement: vec![0xFF], transports: 0, resident: false };
    assert_eq!(made(&broken), Err(E_FAIL));
}

/// Only asks for the version and whether Windows Hello is there. Nothing is shown.
#[cfg(windows)]
#[test]
fn windows_answers_quiet_questions() {
    let windows = system(0).unwrap();
    assert!(windows.version() > 0);
    windows.has_platform_authenticator().unwrap();
    windows.cancel();
}
