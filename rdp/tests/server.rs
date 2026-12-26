//! Tests against `ironrdp-server` and against small hand-made bad servers.

mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use ironrdp_server::*;
use microman_rdp::{Button, Event, Options, Pointer, Zeroizing, connect};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::{ServerConnection, StreamOwned};

use common::*;

// ---- Tests with ironrdp-server ----

#[test]
fn picture_pointer_and_certificate() {
    let server = serve(Kind::Nla);
    let (sender, seen) = channel();
    let client = start_with(options(server.address), move |certificate| {
        sender.send(certificate.clone()).unwrap();
        true
    });
    assert_eq!(client.connected(), (640, 480));
    let certificate = seen.try_recv().unwrap();
    assert_eq!(certificate.fingerprint, server.fingerprint);
    assert_eq!(certificate.subject, "CN=rcgen self signed cert");
    client.shows_pattern((640, 480), 16);

    let pointer = |client: &Client| {
        client.wait("a pointer", |event| match event {
            Event::Pointer(pointer) => Some(pointer.clone()),
            _ => None,
        })
    };
    server.updates.send(DisplayUpdate::HidePointer).unwrap();
    assert_eq!(pointer(&client), Pointer::Hidden);
    server.updates.send(DisplayUpdate::DefaultPointer).unwrap();
    assert_eq!(pointer(&client), Pointer::Default);
    let data = [10, 20, 30, 255].repeat(32 * 32);
    let sent = RGBAPointer { cache_index: 0, width: 32, height: 32, hot_x: 3, hot_y: 4, data };
    server.updates.send(DisplayUpdate::RGBAPointer(sent)).unwrap();
    let Pointer::Bitmap { width: 32, height: 32, hotspot_x: 3, hotspot_y: 4, bgra } = pointer(&client) else {
        panic!("wrong pointer")
    };
    // The server crate sends the bytes on as they are, and on the wire they are in the order BGRA.
    assert_eq!((bgra.len(), &bgra[..4]), (32 * 32 * 4, &[10, 20, 30, 255][..]));
}

#[test]
fn exact_colours_without_remotefx() {
    let server = serve(Kind::Plain);
    let client = start(options(server.address));
    client.connected();
    client.shows_pattern((640, 480), 0);
}

#[test]
fn graphics_pipeline() {
    let server = serve(Kind::Graphics);
    let client = start(Options { graphics_pipeline: true, ..options(server.address) });
    client.connected();
    server.gfx_ready.recv_timeout(LONG).unwrap();
    let messages = {
        let gfx = server.gfx.lock().unwrap().clone().unwrap();
        let mut gfx = gfx.lock().unwrap();
        gfx.resize(320, 240);
        let surface = gfx.create_surface(320, 240).unwrap();
        assert!(gfx.map_surface_to_output(surface, 0, 0));
        gfx.send_uncompressed_frame(surface, &pattern((320, 240)), 320, 240, 0).unwrap();
        let id = gfx.channel_id().unwrap();
        ironrdp_dvc::encode_dvc_messages(id, gfx.drain_output(), ironrdp_svc::ChannelFlags::SHOW_PROTOCOL).unwrap()
    };
    server.events.send(ServerEvent::Egfx(EgfxServerMessage::SendMessages { messages })).unwrap();
    assert_eq!(client.connected(), (320, 240));
    client.shows_pattern((320, 240), 0);
}

#[test]
fn input_arrives() {
    let server = serve(Kind::Nla);
    let client = start(options(server.address));
    client.connected();
    let expect = |all: &[&str]| {
        for expected in all {
            assert_eq!(server.input.recv_timeout(LONG).unwrap(), *expected);
        }
    };
    let s = &client.session;
    s.mouse_move(12, 34);
    s.mouse_button(Button::Left, true);
    s.mouse_button(Button::Left, true); // Ignored.
    s.mouse_button(Button::Left, false);
    s.mouse_button(Button::X2, true);
    expect(&[
        "Move { x: 12, y: 34 }",
        "Button { x: 12, y: 34, button: Left, pressed: true }",
        "Button { x: 12, y: 34, button: Left, pressed: false }",
        "Button { x: 12, y: 34, button: X2, pressed: true }",
    ]);
    s.wheel(300, -120);
    expect(&["VerticalScroll { value: 240 }", "VerticalScroll { value: 60 }", "HorizontalScroll { value: -120 }"]);
    s.key(0x1E, false, true);
    s.key(0x1E, false, true); // Repeats.
    s.key(0x1E, false, false);
    s.key(0x1E, false, false); // Ignored.
    s.key(0x1D, true, true);
    s.key(0xE05B, false, true);
    expect(&[
        "Pressed { code: 30, extended: false, extended1: false }",
        "Pressed { code: 30, extended: false, extended1: false }",
        "Released { code: 30, extended: false, extended1: false }",
        "Pressed { code: 29, extended: true, extended1: false }",
        "Pressed { code: 91, extended: true, extended1: false }",
    ]);
    s.unicode('å');
    s.unicode('😀');
    expect(&[
        "UnicodePressed(229)",
        "UnicodeReleased(229)",
        "UnicodePressed(55357)",
        "UnicodePressed(56832)",
        "UnicodeReleased(55357)",
        "UnicodeReleased(56832)",
    ]);
    s.release_all();
    s.release_all(); // Nothing left.
    s.mouse_move(1, 2);
    expect(&[
        "Released { code: 29, extended: true, extended1: false }",
        "Released { code: 91, extended: true, extended1: false }",
        "Button { x: 12, y: 34, button: X2, pressed: false }",
        "Move { x: 1, y: 2 }",
    ]);
}

#[test]
fn clipboard_both_ways() {
    let server = serve(Kind::Nla);
    let client = start(options(server.address));
    let text = client.wait("the clipboard", |event| match event {
        Event::Clipboard(text) => Some(text.clone()),
        _ => None,
    });
    assert_eq!(text, "from the server\nåäö");
    client.session.set_clipboard("from the client\nåäö");
    assert_eq!(server.pasted.recv_timeout(LONG).unwrap(), "from the client\r\nåäö");
}

#[test]
fn resize() {
    let server = serve(Kind::Nla);
    let client = start(options(server.address));
    client.session.resize(1000, 700); // Too early, so it has to wait.
    client.session.resize(801, 600); // The width must be even.
    assert_eq!(client.connected(), (640, 480));
    assert_eq!(client.connected(), (800, 600));
    client.shows_pattern((800, 600), 16);
    client.session.resize(1024, 768);
    assert_eq!(client.connected(), (1024, 768));
    client.shows_pattern((1024, 768), 16);
    client.session.mouse_move(1000, 700);
    assert_eq!(server.input.recv_timeout(LONG).unwrap(), "Move { x: 1000, y: 700 }");
}

#[test]
fn wrong_user_or_password() {
    let server = serve(Kind::Nla);
    for wrong in [
        Options { password: Zeroizing::new("wrong".into()), ..options(server.address) },
        Options { user: "nobody".into(), ..options(server.address) },
    ] {
        assert_eq!(start(wrong).closed().unwrap_err(), "The user name or the password is wrong.");
    }
    // The server still works, and the right password too.
    start(options(server.address)).connected();
}

#[test]
fn without_nla_only_when_allowed() {
    let server = serve(Kind::Tls);
    let error = start(options(server.address)).closed().unwrap_err();
    assert!(error.contains("NLA"), "{error}");
    let client = start(Options { allow_without_nla: true, ..options(server.address) });
    client.connected();
    client.shows_pattern((640, 480), 16);
}

#[test]
fn names_and_ipv6() {
    let server = serve(Kind::Nla);
    start(Options { host: "localhost".into(), ..options(server.address) }).connected();
    let server = serve_at(Kind::Nla, "[::1]:0");
    start(Options { host: "[::1]".into(), ..options(server.address) }).connected();
    start(options(server.address)).connected();
}

#[test]
fn a_slow_answer_starts_again_without_a_new_question() {
    let server = serve(Kind::Nla);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let client = start_with(options(server.address), move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        thread::sleep(Duration::from_secs(6));
        true
    });
    client.connected();
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn the_server_ends_the_session() {
    let server = serve(Kind::Nla);
    let client = start(options(server.address));
    client.connected();
    server.events.send(ServerEvent::UserRequestedDisconnect).unwrap();
    assert_eq!(client.closed(), Ok(()));
    let client = start(options(server.address));
    client.connected();
    let info = ironrdp_pdu::rdp::server_error_info::ProtocolIndependentCode::IdleTimeout;
    server.events.send(ServerEvent::Disconnect(ErrorInfo::ProtocolIndependentCode(info))).unwrap();
    let error = client.closed().unwrap_err();
    assert_eq!(error, "The server ended the session: The idle session limit timer on the server has elapsed.");
}

/// The callbacks are dropped when the threads that own them end.
fn watched(options: Options, trust: impl Fn() + Send + 'static) -> (Client, Arc<()>) {
    let alive = Arc::new(());
    let (in_trust, in_events) = (alive.clone(), alive.clone());
    let (sender, events) = channel();
    let session = connect(
        options,
        move |_| {
            let _keep = &in_trust;
            trust();
            true
        },
        move |event| {
            let _keep = &in_events;
            let _ = sender.send(event);
        },
    );
    (Client { session, events }, alive)
}

fn ends(alive: &Arc<()>) {
    let end = Instant::now() + Duration::from_secs(5);
    while Arc::strong_count(alive) > 1 {
        assert!(Instant::now() < end, "a thread is still there");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn close_and_drop_end_the_threads() {
    let server = serve(Kind::Nla);
    let (client, alive) = watched(options(server.address), || {});
    client.connected();
    client.session.close();
    client.session.close();
    assert_eq!(client.closed(), Ok(()));
    ends(&alive);
    client.session.mouse_move(1, 1); // Harmless.

    let (client, alive) = watched(options(server.address), || {});
    client.connected();
    drop(client.session);
    ends(&alive);
    assert!(client.events.iter().last() == Some(Event::Closed(Ok(()))));

    // A server that never says anything.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let (client, alive) = watched(options(silent.local_addr().unwrap()), || {});
    let _connection = silent.accept().unwrap();
    client.session.close();
    assert_eq!(client.closed(), Ok(()));
    ends(&alive);

    // While the user is asked about the certificate.
    let (asked, question) = channel();
    let (answer, answered) = channel();
    let (client, alive) = watched(options(server.address), move || {
        asked.send(()).unwrap();
        let _ = answered.recv();
    });
    if question.recv_timeout(LONG).is_err() {
        panic!("it was never asked: {:?}", client.closed());
    }
    client.session.close();
    assert_eq!(client.closed(), Ok(()));
    drop::<Sender<()>>(answer);
    ends(&alive);
}

// ---- Tests with bad servers ----

/// Answers one connection request with the given protocol. Returns what the client sent first.
fn negotiate(listener: &TcpListener, protocol: u8) -> (std::net::TcpStream, Vec<u8>) {
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(LONG)).unwrap();
    let mut head = [0; 4];
    stream.read_exact(&mut head).unwrap();
    let mut rest = vec![0; usize::from(u16::from_be_bytes([head[2], head[3]])) - 4];
    stream.read_exact(&mut rest).unwrap();
    // TPKT, X.224 Connection Confirm, RDP_NEG_RSP.
    let answer = [3, 0, 0, 19, 14, 0xD0, 0, 0, 0x12, 0x34, 0, 2, 0, 8, 0, protocol, 0, 0, 0];
    stream.write_all(&answer).unwrap();
    (stream, [&head[..], &rest].concat())
}

#[test]
fn a_refused_certificate_sends_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = start_with(options(listener.local_addr().unwrap()), |_| false);
    let (stream, first) = negotiate(&listener, 2);
    assert!(!first.windows(USER.len()).any(|part| part == USER.as_bytes()), "the user name was sent without TLS");
    let mut tls = StreamOwned::new(ServerConnection::new(identity().config).unwrap(), stream);
    let mut received = Vec::new();
    let _ = tls.read_to_end(&mut received);
    assert!(!tls.conn.is_handshaking());
    assert_eq!(received, b"");
    let error = client.closed().unwrap_err();
    assert!(error.contains("refused"), "{error}");
}

#[test]
fn a_server_cannot_choose_less() {
    for (protocol, allow_without_nla) in [(0, false), (1, false), (0, true)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let options = Options { allow_without_nla, ..options(listener.local_addr().unwrap()) };
        let client = start_with(options, |_| panic!("it went on"));
        let (mut stream, _) = negotiate(&listener, protocol);
        let mut received = Vec::new();
        let _ = stream.read_to_end(&mut received);
        assert_eq!(received, b"");
        let error = client.closed().unwrap_err();
        assert!(error.contains("NLA"), "{error}");
    }
}

#[test]
fn unreachable_or_nonsense() {
    let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap(); // Closed again.
    let error = start(options(address)).closed().unwrap_err();
    assert!(error.starts_with("Could not reach 127.0.0.1 (port "), "{error}");
    let error = start(Options { host: "no such host".into(), ..options(address) }).closed().unwrap_err();
    assert!(error.starts_with("Could not reach no such host (port "), "{error}");

    for nonsense in [&b"HTTP/1.1 400 Bad Request\r\n\r\n"[..], b"", &[0xFF; 300], &[3, 0, 0, 0], &[3, 0, 0, 5, 0]] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = start(options(listener.local_addr().unwrap()));
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(nonsense).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let error = client.closed().unwrap_err();
        assert!(error.contains("does not answer like an RDP server"), "{error}");
    }
}

#[test]
fn nonsense_during_the_sign_in() {
    let mut random = 1u32;
    for round in 0..40 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = start(options(listener.local_addr().unwrap()));
        let (stream, _) = negotiate(&listener, if round % 2 == 0 { 2 } else { 8 });
        let mut tls = StreamOwned::new(ServerConnection::new(identity().config).unwrap(), stream);
        let mut buffer = [0; 4096];
        assert!(tls.read(&mut buffer).unwrap() > 0);
        // Starts like a TSRequest, so that the parser gets further.
        let mut data = vec![0x30, 0x81, 0xF0, 0xA0, 0x03, 0x02, 0x01, 0x06];
        data.extend((0..400).map(|_| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 24) as u8
        }));
        data.drain(..round % 9);
        let _ = tls.write_all(&data);
        tls.conn.send_close_notify();
        let _ = tls.flush();
        drop(tls);
        let error = client.closed().unwrap_err();
        assert!(!error.contains("internal error"), "{error}");
    }
}

/// A man in the middle who takes the connection and then changes some of the bytes of the server.
async fn meddle(listener: tokio::net::TcpListener, server: SocketAddr, mut random: u32) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    async fn packet(from: &mut tokio::net::TcpStream, to: &mut tokio::net::TcpStream) -> std::io::Result<()> {
        let mut data = vec![0; 4];
        from.read_exact(&mut data).await?;
        data.resize(usize::from(u16::from_be_bytes([data[2], data[3]])), 0);
        from.read_exact(&mut data[4..]).await?;
        to.write_all(&data).await
    }
    let mut client = listener.accept().await?.0;
    let mut server = tokio::net::TcpStream::connect(server).await?;
    packet(&mut client, &mut server).await?;
    packet(&mut server, &mut client).await?;
    let client = TlsAcceptor::from(identity().config).accept(client).await?;
    let name = "test.invalid".to_owned().try_into().unwrap();
    let server = tokio_rustls::TlsConnector::from(trust_all()).connect(name, server).await?;
    let (mut from_client, mut to_client) = tokio::io::split(client);
    let (mut from_server, mut to_server) = tokio::io::split(server);
    let back = async {
        let mut data = vec![0; 16384];
        let mut passed = 0;
        let clean = random as usize % 12000; // Some rounds break the start, others the picture.
        let rarely = [40, 400, 4000][random as usize % 3];
        loop {
            let length = from_server.read(&mut data).await?;
            if length == 0 {
                return to_client.shutdown().await;
            }
            for byte in &mut data[..length] {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                passed += 1;
                if passed > clean && (random >> 8).is_multiple_of(rarely) {
                    *byte ^= (random >> 24) as u8;
                }
            }
            to_client.write_all(&data[..length]).await?;
            to_client.flush().await?;
        }
    };
    let _ = tokio::try_join!(back, tokio::io::copy(&mut from_client, &mut to_server));
    Ok(())
}

#[test]
fn changed_bytes_never_panic_or_hang() {
    let mut ends = std::collections::BTreeMap::<String, usize>::new();
    for round in 0..60u32 {
        let server = serve(if round % 2 == 0 { Kind::Tls } else { Kind::PlainTls });
        let (sender, address) = channel();
        let target = server.address;
        thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let _ = runtime.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                sender.send(listener.local_addr().unwrap()).unwrap();
                meddle(listener, target, round.wrapping_mul(2_654_435_761)).await
            });
        });
        let client = start(Options { allow_without_nla: true, ..options(address.recv().unwrap()) });
        for _ in 0..3 {
            let _ = server.updates.send(full_bitmap((640, 480)));
        }
        let end = Instant::now() + Duration::from_secs(1);
        let mut result = None;
        while result.is_none() && Instant::now() < end {
            match client.events.recv_timeout(Duration::from_millis(50)) {
                Ok(Event::Closed(closed)) => result = Some(format!("{closed:?}")),
                _ => client.session.picture(|bgra, w, h| assert_eq!(bgra.len(), usize::from(w) * usize::from(h) * 4)),
            }
        }
        let result = result.unwrap_or_else(|| {
            client.session.close();
            let end = Instant::now() + Duration::from_secs(5);
            loop {
                let left = end.saturating_duration_since(Instant::now());
                if let Event::Closed(_) = client.events.recv_timeout(left).expect("the client hangs") {
                    break "still connected".into();
                }
            }
        });
        *ends.entry(result).or_default() += 1;
    }
    println!("{ends:#?}");
    assert!(!ends.keys().any(|end| end.contains("internal error")), "{ends:#?}");
}
