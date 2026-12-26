//! A server and a client for the tests, on this computer and with a made-up user.

#![allow(dead_code)] // Not every test file uses everything.

use std::net::SocketAddr;
use std::num::{NonZeroU16, NonZeroUsize};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ironrdp_cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp_cliprdr::pdu::*;
use ironrdp_displaycontrol::pdu::DisplayControlMonitorLayout;
use ironrdp_egfx::pdu::{CapabilitiesAdvertisePdu, CapabilitySet};
use ironrdp_egfx::server::GraphicsPipelineHandler;
use ironrdp_pdu::rdp::capability_sets::BitmapCodecs;
use ironrdp_server::*;
use microman_rdp::{Certificate, Event, Options, Rect, Session, Zeroizing, connect};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use tokio_rustls::rustls::crypto::CryptoProvider;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use tokio_rustls::rustls::{ClientConfig, DigitallySignedStruct, Error, ServerConfig, SignatureScheme};

pub const USER: &str = "test-user";
pub const PASSWORD: &str = "made-up-Pässword";
pub const LONG: Duration = Duration::from_secs(30);

// ---- The server ----

pub struct Identity {
    pub config: Arc<ServerConfig>,
    pub public_key: Vec<u8>,
    pub fingerprint: String,
}

#[allow(deprecated)] // ring
pub fn identity() -> Identity {
    let made = rcgen::generate_simple_self_signed(["test.invalid".to_owned()]).unwrap();
    let der = made.cert.der().clone();
    let digest = ring::digest::digest(&ring::digest::SHA256, &der);
    let key = PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()).into();
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der], key)
        .unwrap();
    Identity {
        config: Arc::new(config),
        public_key: rcgen::PublicKeyData::der_bytes(&made.signing_key).to_vec(),
        fingerprint: digest.as_ref().iter().map(|b| format!("{b:02x}")).collect(),
    }
}

#[allow(deprecated)] // ring
pub fn trust_all() -> Arc<ClientConfig> {
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().unwrap();
    Arc::new(config.dangerous().with_custom_certificate_verifier(Arc::new(TrustAll(provider))).with_no_client_auth())
}

#[derive(Debug)]
pub struct TrustAll(Arc<CryptoProvider>);

impl ServerCertVerifier for TrustAll {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Red and green above blue and white.
pub fn colour(x: usize, y: usize, (width, height): (u16, u16)) -> [u8; 3] {
    match (x < usize::from(width) / 2, y < usize::from(height) / 2) {
        (true, true) => [255, 0, 0],
        (false, true) => [0, 255, 0],
        (true, false) => [0, 0, 255],
        (false, false) => [255, 255, 255],
    }
}

pub fn pattern(size: (u16, u16)) -> Vec<u8> {
    let (width, height) = (usize::from(size.0), usize::from(size.1));
    (0..width * height)
        .flat_map(|i| {
            let [r, g, b] = colour(i % width, i / width, size);
            [b, g, r, 255]
        })
        .collect()
}

pub fn full_bitmap(size: (u16, u16)) -> DisplayUpdate {
    DisplayUpdate::Bitmap(BitmapUpdate {
        x: 0,
        y: 0,
        width: NonZeroU16::new(size.0).unwrap(),
        height: NonZeroU16::new(size.1).unwrap(),
        format: PixelFormat::BgrA32,
        data: pattern(size).into(),
        stride: NonZeroUsize::new(usize::from(size.0) * 4).unwrap(),
    })
}

pub struct Display {
    size: (u16, u16),
    draw: bool,
    sender: UnboundedSender<DisplayUpdate>,
    receiver: Arc<tokio::sync::Mutex<UnboundedReceiver<DisplayUpdate>>>,
}

#[async_trait::async_trait]
impl RdpServerDisplay for Display {
    async fn size(&mut self) -> DesktopSize {
        DesktopSize { width: self.size.0, height: self.size.1 }
    }

    async fn updates(&mut self, _: DisplayContext) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        if self.draw {
            let _ = self.sender.send(full_bitmap(self.size));
        }
        Ok(Box::new(Updates(self.receiver.clone())))
    }

    fn request_layout(&mut self, layout: DisplayControlMonitorLayout) {
        let (width, height) = layout.monitors()[0].dimensions();
        self.size = (width as u16, height as u16);
        let _ = self.sender.send(DisplayUpdate::Resize(DesktopSize { width: self.size.0, height: self.size.1 }));
    }
}

pub struct Updates(Arc<tokio::sync::Mutex<UnboundedReceiver<DisplayUpdate>>>);

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Updates {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        Ok(self.0.lock().await.recv().await)
    }
}

pub struct Input(Sender<String>);

impl RdpServerInputHandler for Input {
    fn keyboard(&mut self, event: KeyboardEvent) {
        let _ = self.0.send(format!("{event:?}"));
    }

    fn mouse(&mut self, event: MouseEvent) {
        let _ = self.0.send(format!("{event:?}"));
    }
}

/// The clipboard of the server: `copy` is what it holds, `pasted` gets what the client offers.
pub struct Clip {
    copy: String,
    pasted: Sender<String>,
    events: Option<UnboundedSender<ServerEvent>>,
}

impl ServerEventSender for Clip {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        self.events = Some(sender);
    }
}

impl CliprdrBackendFactory for Clip {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        Box::new(ClipBackend(self.copy.clone(), self.pasted.clone(), self.events.clone().unwrap()))
    }
}

impl CliprdrServerFactory for Clip {}

#[derive(Debug)]
pub struct ClipBackend(String, Sender<String>, UnboundedSender<ServerEvent>);

ironrdp_core::impl_as_any!(ClipBackend);

impl CliprdrBackend for ClipBackend {
    fn temporary_directory(&self) -> &str {
        ""
    }
    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
    }
    fn on_ready(&mut self) {
        let formats = vec![ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)];
        let _ = self.2.send(ServerEvent::Clipboard(ClipboardMessage::SendInitiateCopy(formats)));
    }
    fn on_request_format_list(&mut self) {}
    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}
    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        for format in formats {
            let _ = self.2.send(ServerEvent::Clipboard(ClipboardMessage::SendInitiatePaste(format.id)));
        }
    }
    fn on_format_data_request(&mut self, _: FormatDataRequest) {
        let data = OwnedFormatDataResponse::new_unicode_string(&self.0);
        let _ = self.2.send(ServerEvent::Clipboard(ClipboardMessage::SendFormatData(data)));
    }
    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let _ = self.1.send(response.to_unicode_string().unwrap());
    }
    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}
    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
}

/// Tells the test when the graphics pipeline is ready.
pub struct Gfx(Sender<()>, Arc<Mutex<Option<GfxServerHandle>>>, Option<UnboundedSender<ServerEvent>>);

impl ServerEventSender for Gfx {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        self.2 = Some(sender);
    }
}

impl GfxServerFactory for Gfx {
    fn build_gfx_handler(&self, _: GfxContext) -> Box<dyn GraphicsPipelineHandler> {
        Box::new(GfxHandler(self.0.clone()))
    }
    fn build_server_with_handle(&self, ctx: GfxContext) -> Option<(GfxDvcBridge, GfxServerHandle)> {
        let server = ironrdp_egfx::server::GraphicsPipelineServer::new(self.build_gfx_handler(ctx));
        let handle = Arc::new(Mutex::new(server));
        *self.1.lock().unwrap() = Some(handle.clone());
        Some((GfxDvcBridge::new(handle.clone()), handle))
    }
}

pub struct GfxHandler(Sender<()>);

impl GraphicsPipelineHandler for GfxHandler {
    fn capabilities_advertise(&mut self, _: &CapabilitiesAdvertisePdu) {}
    fn on_ready(&mut self, _: &CapabilitySet) {
        let _ = self.0.send(());
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Nla,
    /// Without RemoteFX, so that the colours are exact.
    Plain,
    Tls,
    PlainTls,
    Graphics,
}

pub struct Server {
    pub address: SocketAddr,
    pub fingerprint: String,
    pub updates: UnboundedSender<DisplayUpdate>,
    pub input: Receiver<String>,
    pub pasted: Receiver<String>,
    pub gfx_ready: Receiver<()>,
    pub gfx: Arc<Mutex<Option<GfxServerHandle>>>,
    pub events: UnboundedSender<ServerEvent>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.events.send(ServerEvent::Shutdown("done".into()));
    }
}

pub fn serve(kind: Kind) -> Server {
    serve_at(kind, "127.0.0.1:0")
}

pub fn serve_at(kind: Kind, address: &'static str) -> Server {
    let identity = identity();
    let fingerprint = identity.fingerprint.clone();
    let (updates, receiver) = unbounded_channel();
    let display = Display {
        size: (640, 480),
        draw: kind != Kind::Graphics,
        sender: updates.clone(),
        receiver: Arc::new(tokio::sync::Mutex::new(receiver)),
    };
    let (input_sender, input) = channel();
    let (paste_sender, pasted) = channel();
    let (gfx_sender, gfx_ready) = channel();
    let gfx = Arc::new(Mutex::new(None));
    let gfx_factory = Gfx(gfx_sender, gfx.clone(), None);
    let (ready, started) = channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async move {
            let acceptor = TlsAcceptor::from(identity.config);
            let builder = RdpServer::builder().with_addr(address.parse::<SocketAddr>().unwrap());
            let builder = match kind {
                Kind::Tls | Kind::PlainTls => builder.with_tls(acceptor),
                _ => builder.with_hybrid(acceptor, identity.public_key),
            };
            let clip = Clip { copy: "from the server\r\nåäö".into(), pasted: paste_sender, events: None };
            let mut builder = builder
                .with_input_handler(Input(input_sender))
                .with_display_handler(display)
                .with_cliprdr_factory(Some(Box::new(clip)));
            if kind == Kind::Graphics {
                builder = builder.with_gfx_factory(Some(Box::new(gfx_factory)));
            }
            if matches!(kind, Kind::Plain | Kind::PlainTls) {
                builder = builder.with_bitmap_codecs(BitmapCodecs(Vec::new()));
            }
            let mut server = builder.build();
            server.set_credentials(Some(Credentials {
                username: USER.into(),
                password: PASSWORD.into(),
                domain: None,
            }));
            let (handle, events) = (server.handle().clone(), server.event_sender().clone());
            let tell = async move {
                let address = loop {
                    if let Some(address) = handle.local_addr().await.unwrap() {
                        break address;
                    }
                };
                ready.send((address, events)).unwrap();
            };
            let _ = tokio::join!(server.run(), tell);
        });
    });
    let (address, events) = started.recv_timeout(LONG).unwrap();
    Server { address, fingerprint, updates, input, pasted, gfx_ready, gfx, events }
}

// ---- The client ----

pub struct Client {
    pub session: Session,
    pub events: Receiver<Event>,
}

pub fn options(address: SocketAddr) -> Options {
    Options {
        host: address.ip().to_string(),
        port: address.port(),
        user: USER.into(),
        password: Zeroizing::new(PASSWORD.into()),
        width: 640,
        height: 480,
        ..Options::default()
    }
}

pub fn start(options: Options) -> Client {
    start_with(options, |_| true)
}

pub fn start_with(options: Options, trust: impl Fn(&Certificate) -> bool + Send + 'static) -> Client {
    let (sender, events) = channel();
    let session = connect(options, trust, move |event| drop(sender.send(event)));
    Client { session, events }
}

impl Client {
    pub fn wait<T>(&self, what: &str, mut f: impl FnMut(&Event) -> Option<T>) -> T {
        let end = Instant::now() + LONG;
        loop {
            match self.events.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(event) => match f(&event) {
                    Some(found) => return found,
                    None => assert!(!matches!(event, Event::Closed(_)), "{event:?} while waiting for {what}"),
                },
                Err(e) => panic!("{e} while waiting for {what}"),
            }
        }
    }

    pub fn connected(&self) -> (u16, u16) {
        self.wait("the connection", |event| match event {
            Event::Connected { width, height } => Some((*width, *height)),
            _ => None,
        })
    }

    pub fn closed(&self) -> Result<(), String> {
        self.wait("the end", |event| match event {
            Event::Closed(result) => Some(result.clone()),
            _ => None,
        })
    }

    /// Waits until the whole picture shows the pattern.
    pub fn shows_pattern(&self, size: (u16, u16), tolerance: u8) {
        let end = Instant::now() + LONG;
        while let Err(wrong) = self.check(size, tolerance) {
            assert!(Instant::now() < end, "{wrong}");
            match self.events.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::Closed(result)) => panic!("closed: {result:?}"),
                Err(RecvTimeoutError::Disconnected) => panic!("closed"),
                Ok(Event::Changed(Rect { x, y, width, height })) => {
                    assert!(width > 0 && height > 0 && x + width <= size.0 && y + height <= size.1);
                }
                _ => {}
            }
        }
    }

    pub fn check(&self, size: (u16, u16), tolerance: u8) -> Result<(), String> {
        self.session.picture(|bgra, width, height| {
            if (width, height) != size {
                return Err(format!("the picture is {width} x {height}"));
            }
            assert_eq!(bgra.len(), usize::from(width) * usize::from(height) * 4);
            for (i, pixel) in bgra.chunks_exact(4).enumerate() {
                let (x, y) = (i % usize::from(width), i / usize::from(width));
                // RemoteFX blurs the edges between the colours.
                let near = |at: usize, middle: u16| tolerance > 0 && at.abs_diff(usize::from(middle) / 2) < 12;
                if near(x, width) || near(y, height) {
                    continue;
                }
                let [r, g, b] = colour(x, y, size);
                let right = pixel.iter().zip([b, g, r, 255]).all(|(a, b)| a.abs_diff(b) <= tolerance);
                if !right {
                    return Err(format!("wrong colour {pixel:?} at {x}, {y}"));
                }
            }
            Ok(())
        })
    }
}

