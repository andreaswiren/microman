//! Connects, signs in and runs the session.

use std::error::Error;
use std::io;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ironrdp_connector::connection_activation::{ConnectionActivationFactory, ConnectionActivationState};
use ironrdp_connector::credssp::KerberosConfig;
use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::{
    AudioPlaybackMode, BitmapConfig, ClientConnector, ClientConnectorState, Config, ConnectionOutcome, ConnectorError,
    ConnectorErrorExt as _, ConnectorErrorKind, ConnectorResult, Credentials, DesktopSize,
};
use ironrdp_core::WriteBuf;
use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_displaycontrol::pdu::MonitorLayoutEntry;
use ironrdp_dvc::{DrdynvcClient, DvcChannelListener, DvcClientProcessor, encode_dvc_messages};
use ironrdp_egfx::client::{GraphicsPipelineClient, GraphicsPipelineHandler};
use ironrdp_pdu::gcc::{ConnectionType, KeyboardType, RdpVersion};
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_pdu::input::mouse::PointerFlags;
use ironrdp_pdu::nego::{FailureCode, SecurityProtocol};
use ironrdp_pdu::rdp::capability_sets::{MajorPlatformType, RailSupportLevel, client_codecs_capabilities};
use ironrdp_pdu::rdp::client_info::{PerformanceFlags, TimezoneInfo};
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput, GracefulDisconnectReason, SessionError, SessionErrorExt as _, encode_fastpath_input};
use ironrdp_svc::ChannelFlags;
use ironrdp_tokio::{FramedWrite as _, LocalTokioFramed, NetworkClient, ShouldUpgrade, single_sequence_step};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use tokio_rustls::rustls::client::{ClientConfig, Resumption};
use tokio_rustls::rustls::crypto::{CryptoProvider, ring as provider, verify_tls12_signature, verify_tls13_signature};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, DigitallySignedStruct, SignatureScheme};
use x509_cert::der::Decode as _;

use crate::{Certificate, Command, Event, Options, Pointer, Rect, clip, empty_picture, lock, webauthn};

const TIMEOUT: Duration = Duration::from_secs(15);
/// The first sign-in on a server can be slow.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(60);
/// Servers need some time for a new size.
const RESIZE_PAUSE: Duration = Duration::from_millis(300);
/// Nothing the server sends in one piece is larger than this.
const MAX_MESSAGE: usize = 64 << 20;
const MAX_PIXELS: u32 = 8192 * 8192;

type Tls = TlsStream<TcpStream>;

/// The ends of a [`crate::Session`] that belong to the connection.
pub struct Link {
    pub picture: Arc<Mutex<DecodedImage>>,
    pub commands: UnboundedSender<Command>,
    pub gate: Option<Arc<webauthn::Gate>>,
    pub receiver: UnboundedReceiver<Command>,
}

pub async fn run(
    mut options: Options,
    mut trust: impl Fn(&Certificate) -> bool + Send + 'static,
    events: &impl Fn(Event),
    mut link: Link,
) -> Result<(), String> {
    options.host = options.host.trim().trim_start_matches('[').trim_end_matches(']').to_owned();
    let mut trusted = None;
    let (mut framed, outcome) = loop {
        let Server { mut connector, upgrade, tls, certificate, public_key } = Box::pin(reach(&options, &link)).await?;
        if trusted.as_ref() != Some(&certificate) {
            let asked = Instant::now();
            let (question, used) = (certificate.clone(), trust);
            let answer = tokio::task::spawn_blocking(move || (used(&question), used)).await;
            let (yes, used) = answer.map_err(|_| "The certificate could not be checked.")?;
            if !yes {
                return Err("The certificate of the server was refused. Nothing was sent to it.".into());
            }
            trust = used;
            trusted = Some(certificate);
            // The server does not wait for long. Start again if the user took some time.
            if asked.elapsed() > Duration::from_secs(5) {
                continue;
            }
        }
        // The user name and the password are not even known to the connector before this.
        connector.config.credentials =
            Credentials::UsernamePassword { username: options.user.clone(), password: options.password.to_string() };
        let upgraded = ironrdp_tokio::mark_as_upgraded(upgrade, &mut connector);
        let mut framed = LocalTokioFramed::new(tls);
        let (host, mut no_network) = (options.host.clone().into(), NoNetwork);
        let sign_in = ironrdp_tokio::connect_finalize(
            upgraded, connector, &mut framed, &mut no_network, host, public_key, None::<KerberosConfig>,
        );
        let outcome = timeout(SIGN_IN_TIMEOUT, Box::pin(sign_in))
            .await
            .map_err(|_| "The server did not finish the sign-in in time.")?
            .map_err(|e| sign_in_error(&e))?;
        break (framed, outcome);
    };
    let result = match outcome {
        ConnectionOutcome::Connected(result) => result,
        ConnectionOutcome::Redirected(_) => return Err(REDIRECTED.into()),
    };
    drop(options);

    let size = result.desktop_size;
    let stage = ActiveStageBuilder {
        static_channels: result.static_channels,
        user_channel_id: result.user_channel_id,
        io_channel_id: result.io_channel_id,
        message_channel_id: result.message_channel_id,
        share_id: result.share_id,
        compression_type: result.compression_type,
        enable_server_pointer: result.enable_server_pointer,
        pointer_software_rendering: result.pointer_software_rendering,
    }
    .build();
    let mut active = Active { stage, factory: result.activation_factory, events, picture: &link.picture };
    active.resized(size)?;
    Box::pin(active.run(&mut framed, &mut link.receiver)).await
}

const REDIRECTED: &str = "The server sends the user on to another server, which is not supported.";

/// A server after the TLS handshake. It knows nothing about the user yet.
struct Server {
    connector: ClientConnector,
    upgrade: ShouldUpgrade,
    tls: Tls,
    certificate: Certificate,
    public_key: Vec<u8>,
}

async fn reach(options: &Options, link: &Link) -> Result<Server, String> {
    let at = format!("{} (port {})", options.host, options.port);
    let tcp = timeout(TIMEOUT, TcpStream::connect((options.host.as_str(), options.port)))
        .await
        .map_err(|_| format!("Could not reach {at}: no answer."))?
        .map_err(|e| format!("Could not reach {at}: {e}"))?;
    let _ = tcp.set_nodelay(true);
    let alive = socket2::TcpKeepalive::new().with_time(Duration::from_secs(30)).with_interval(Duration::from_secs(10));
    let _ = socket2::SockRef::from(&tcp).set_tcp_keepalive(&alive);
    let address = tcp.local_addr().map_err(|e| format!("Could not reach {at}: {e}"))?;

    let mut dynamic = DrdynvcClient::new()
        .with_max_message_size(MAX_MESSAGE)
        .with_dynamic_channel(DisplayControlClient::new(|_| Ok(Vec::new())));
    if options.graphics_pipeline {
        dynamic = dynamic.with_dynamic_channel(GraphicsPipelineClient::new(Box::new(Graphics), None));
    }
    if let Some(gate) = link.gate.clone() {
        // Windows opens a new channel for each request.
        dynamic = dynamic.with_listener(PasskeyChannels(gate));
    }
    let mut connector = ClientConnector::new(config(options)?, address)
        .with_static_channel(dynamic)
        .with_static_channel(clip::channel(link.commands.clone()));
    connector.static_channels.set_max_message_size(MAX_MESSAGE);

    let mut framed = LocalTokioFramed::new(tcp);
    let upgrade = timeout(TIMEOUT, ironrdp_tokio::connect_begin(&mut framed, &mut connector))
        .await
        .map_err(|_| format!("{at} does not answer like an RDP server."))?
        .map_err(|e| begin_error(&e, &at))?;
    // The connector should have checked this, but the rest depends on it.
    let nla = SecurityProtocol::HYBRID | SecurityProtocol::HYBRID_EX;
    match connector.state {
        ClientConnectorState::EnhancedSecurityUpgrade { selected_protocol } if selected_protocol.intersects(nla) => {}
        ClientConnectorState::EnhancedSecurityUpgrade { selected_protocol }
            if options.allow_without_nla && selected_protocol == SecurityProtocol::SSL => {}
        _ => return Err(NO_NLA.into()),
    }
    let (tcp, early) = framed.into_inner();
    if !early.is_empty() {
        return Err(format!("{at} does not answer like an RDP server."));
    }

    // An address instead of a strange name, as this is only used to tell the server which name we asked for.
    let name = ServerName::try_from(options.host.clone()).unwrap_or(ServerName::from(std::net::IpAddr::from([127, 0, 0, 1])));
    let tls = timeout(TIMEOUT, tokio_rustls::TlsConnector::from(tls_config()?).connect(name, tcp))
        .await
        .map_err(|_| format!("{at} did not answer when encryption was to start."))?
        .map_err(|e| format!("Could not start an encrypted connection to {at}: {e}"))?;
    let der = tls.get_ref().1.peer_certificates().and_then(|all| all.first()).ok_or("The server has no certificate.")?;
    let x509 = x509_cert::Certificate::from_der(der).map_err(|e| format!("The server has a broken certificate: {e}"))?;
    let info = x509.tbs_certificate();
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    let certificate = Certificate {
        fingerprint: digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect(),
        subject: info.subject().to_string(),
    };
    let public_key = info.subject_public_key_info().subject_public_key.as_bytes();
    let public_key = public_key.ok_or("The server has a broken certificate.")?.to_vec();
    Ok(Server { connector, upgrade, tls, certificate, public_key })
}

#[expect(deprecated, reason = "all fields must be given")]
fn config(options: &Options) -> Result<Config, String> {
    let (width, height) = MonitorLayoutEntry::adjust_display_size(options.width.into(), options.height.into());
    let scale = options.scale.clamp(100, 500);
    Ok(Config {
        desktop_size: DesktopSize { width: width as u16, height: height as u16 }, // At most 8192.
        monitor_layout: None,
        desktop_scale_factor: scale,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: Some(match scale {
            ..140 => 100,
            140..180 => 140,
            _ => 180,
        }),
        monitor_extended_layout: None,
        relative_mouse_input: false,
        // Without this flag the connector asks for NLA only, so that a server cannot choose less.
        enable_tls: options.allow_without_nla,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        // Empty until the certificate is trusted: the first message, before TLS, would hold the user name.
        credentials: Credentials::UsernamePassword { username: String::new(), password: String::new() },
        domain: Some(options.domain.clone()).filter(|domain| !domain.is_empty()),
        client_build: 0,
        client_name: "microman".into(),
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: options.keyboard_layout,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig {
            lossy_compression: true,
            color_depth: 32,
            codecs: client_codecs_capabilities(&[])?,
            drawing_orders: false,
        }),
        dig_product_id: String::new(),
        client_dir: String::new(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        platform: MajorPlatformType::UNSPECIFIED,
        hardware_id: None,
        request_data: None,
        autologon: !options.password.is_empty(),
        enable_audio_playback: false,
        enable_audio_capture: false,
        redirect_multiple_audio_devices: false,
        audio_playback_mode: Some(AudioPlaybackMode::Disabled),
        performance_flags: PerformanceFlags::default(),
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        dynamic_time_zone: None,
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: false,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: options.graphics_pipeline,
        rdp_version: RdpVersion::V5_PLUS,
    })
}

struct PasskeyChannels(Arc<webauthn::Gate>);
impl DvcChannelListener for PasskeyChannels {
    fn channel_name(&self) -> &str {
        webauthn::CHANNEL
    }

    fn create(&mut self, _: u32) -> Option<Box<dyn DvcClientProcessor>> {
        Some(Box::new(webauthn::Channel::new(self.0.clone())))
    }
}

struct Graphics;
impl GraphicsPipelineHandler for Graphics {}

/// Kerberos would need to ask a domain controller. Only NTLM is used, which needs nobody.
struct NoNetwork;
impl NetworkClient for NoNetwork {
    async fn send(&mut self, _: &NetworkRequest) -> ConnectorResult<Vec<u8>> {
        Err(ConnectorError::general("no network for the sign-in"))
    }
}

struct Active<'a, E> {
    stage: ActiveStage,
    factory: ConnectionActivationFactory,
    events: &'a E,
    picture: &'a Mutex<DecodedImage>,
}

impl<E: Fn(Event)> Active<'_, E> {
    async fn run(
        &mut self,
        framed: &mut LocalTokioFramed<Tls>,
        commands: &mut UnboundedReceiver<Command>,
    ) -> Result<(), String> {
        let mut text = None;
        let mut wanted = None;
        let mut next_resize = Instant::now();
        let mut batch = Vec::new();
        loop {
            let can_resize = wanted.is_some() && self.stage.display_control_ready() == Some(true);
            tokio::select! {
                pdu = framed.read_pdu() => {
                    let (action, frame) = pdu.map_err(|e| lost(&e))?;
                    let read_at = framed.last_read_at();
                    let outputs = {
                        let mut picture = lock(self.picture);
                        self.stage.process(&mut picture, action, &frame, read_at)
                    };
                    let outputs = outputs.map_err(|e| format!("The server sent something unexpected: {}", e.report()))?;
                    if self.outputs(framed, outputs).await? {
                        return Ok(());
                    }
                }
                _ = commands.recv_many(&mut batch, 256) => {
                    let mut input = Vec::new();
                    for command in batch.drain(..) {
                        match command {
                            Command::Input(events) => events.into_iter().for_each(|event| push(&mut input, event)),
                            Command::Resize(width, height) => {
                                wanted = Some(MonitorLayoutEntry::adjust_display_size(width.into(), height.into()));
                            }
                            Command::Event(event) => (self.events)(event),
                            Command::Passkey { channel, open, response } if open.load(Ordering::SeqCst) => {
                                let frame = encode_dvc_messages(channel, vec![Box::new(response)], ChannelFlags::empty())
                                    .map_err(SessionError::encode)
                                    .and_then(|messages| self.stage.encode_dvc_messages(messages));
                                send(framed, &frame.map_err(|e| format!("Passkeys failed: {}", e.report()))?).await?;
                            }
                            Command::Passkey { .. } => {}
                            Command::Clipboard(message) => {
                                let frame = clip::handle(&mut self.stage, message, &mut text);
                                send(framed, &frame.map_err(|e| format!("The clipboard failed: {}", e.report()))?).await?;
                            }
                        }
                    }
                    for frame in encode_fastpath_input(&input).map_err(|e| e.report().to_string())? {
                        send(framed, &frame).await?;
                    }
                }
                _ = sleep_until(next_resize), if can_resize => {
                    next_resize = Instant::now() + RESIZE_PAUSE;
                    let (now_width, now_height) = self.size();
                    if let Some((width, height)) = wanted.take()
                        && (width, height) != (now_width.into(), now_height.into())
                        && let Some(Ok(frame)) = self.stage.encode_resize(width, height, None, None)
                    {
                        send(framed, &frame).await?;
                    }
                }
            }
        }
    }

    /// Returns true when the session is over.
    async fn outputs(
        &mut self,
        framed: &mut LocalTokioFramed<Tls>,
        outputs: Vec<ActiveStageOutput>,
    ) -> Result<bool, String> {
        if let Some((width, height)) = self.stage.take_graphics_output_reset() {
            (self.events)(Event::Connected { width, height });
        }
        let mut changed: Option<InclusiveRectangle> = None;
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(frame) => send(framed, &frame).await?,
                ActiveStageOutput::GraphicsUpdate(new) => {
                    changed = Some(match changed {
                        Some(old) => InclusiveRectangle {
                            left: old.left.min(new.left),
                            top: old.top.min(new.top),
                            right: old.right.max(new.right),
                            bottom: old.bottom.max(new.bottom),
                        },
                        None => new,
                    });
                }
                ActiveStageOutput::PointerDefault => (self.events)(Event::Pointer(Pointer::Default)),
                ActiveStageOutput::PointerHidden => (self.events)(Event::Pointer(Pointer::Hidden)),
                ActiveStageOutput::PointerBitmap(pointer) => {
                    let mut bgra = pointer.bitmap_data.clone();
                    bgra.chunks_exact_mut(4).for_each(|pixel| pixel.swap(0, 2));
                    (self.events)(Event::Pointer(match (pointer.width, pointer.height) {
                        (0, _) | (_, 0) => Pointer::Hidden,
                        (width, height) => Pointer::Bitmap {
                            width,
                            height,
                            hotspot_x: pointer.hotspot_x,
                            hotspot_y: pointer.hotspot_y,
                            bgra,
                        },
                    }));
                }
                ActiveStageOutput::DeactivateAll => {
                    changed = None;
                    timeout(TIMEOUT, Box::pin(self.reactivate(framed)))
                        .await
                        .map_err(|_| "The server stopped answering while the desktop changed size.")??;
                }
                ActiveStageOutput::ServerRedirection(_) => return Err(REDIRECTED.into()),
                ActiveStageOutput::Terminate(reason) => return self.ended(reason),
                _ => {}
            }
        }
        if let Some(area) = changed {
            let (width, height) = self.size();
            let (x, y) = (area.left.min(width), area.top.min(height));
            let rect = Rect {
                x,
                y,
                width: area.right.saturating_add(1).min(width).saturating_sub(x),
                height: area.bottom.saturating_add(1).min(height).saturating_sub(y),
            };
            if rect.width > 0 && rect.height > 0 {
                (self.events)(Event::Changed(rect));
            }
        }
        Ok(false)
    }

    fn size(&self) -> (u16, u16) {
        let picture = lock(self.picture);
        (picture.width(), picture.height())
    }

    fn ended(&mut self, reason: GracefulDisconnectReason) -> Result<bool, String> {
        use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode as Code};
        let info = self.stage.take_server_error_info();
        match (info, reason) {
            // The user signed out or disconnected on the server.
            (Some(ErrorInfo::ProtocolIndependentCode(Code::None)), _) => Ok(false),
            (Some(ErrorInfo::ProtocolIndependentCode(Code::RpcInitiatedDisconnectByuser | Code::LogoffByUser)), _)
            | (None, GracefulDisconnectReason::UserInitiated | GracefulDisconnectReason::ServerInitiated) => Ok(true),
            (_, reason) => {
                let text = reason.description();
                let text = text.split_once("] ").map_or(text.as_str(), |(_, text)| text); // "[Kind of error] Text"
                Err(format!("The server ended the session: {}.", text.trim_end_matches('.')))
            }
        }
    }

    /// The server starts the session anew, mostly for a new size of the desktop.
    async fn reactivate(&mut self, framed: &mut LocalTokioFramed<Tls>) -> Result<(), String> {
        let mut sequence = self.factory.create();
        let mut buffer = WriteBuf::new();
        loop {
            single_sequence_step(framed, &mut sequence, &mut buffer).await.map_err(|e| sign_in_error(&e))?;
            match sequence.connection_activation_state() {
                ConnectionActivationState::Finalized {
                    desktop_size,
                    share_id,
                    enable_server_pointer,
                    pointer_software_rendering,
                    static_channel_chunk_size,
                    ..
                } => {
                    let (io, user) = (sequence.io_channel_id(), sequence.user_channel_id());
                    let chunk = static_channel_chunk_size;
                    if !self.stage.reactivate(
                        io, user, share_id, enable_server_pointer, pointer_software_rendering, chunk,
                    ) {
                        return Err("The server sent something unexpected.".into());
                    }
                    return self.resized(desktop_size);
                }
                ConnectionActivationState::Redirected { .. } => return Err(REDIRECTED.into()),
                _ => {}
            }
        }
    }

    fn resized(&self, DesktopSize { width, height }: DesktopSize) -> Result<(), String> {
        if u32::from(width) * u32::from(height) > MAX_PIXELS {
            return Err(format!("The desktop of the server is too large ({width} x {height})."));
        }
        *lock(self.picture) = empty_picture(width, height);
        (self.events)(Event::Connected { width, height });
        Ok(())
    }
}

/// Only the last of many mouse moves matters.
fn push(input: &mut Vec<FastPathInputEvent>, event: FastPathInputEvent) {
    let is_move = |event: &FastPathInputEvent| matches!(event, FastPathInputEvent::MouseEvent(m) if m.flags == PointerFlags::MOVE);
    match input.last_mut() {
        Some(last) if is_move(last) && is_move(&event) => *last = event,
        _ => input.push(event),
    }
}

async fn send(framed: &mut LocalTokioFramed<Tls>, frame: &[u8]) -> Result<(), String> {
    if frame.is_empty() { Ok(()) } else { framed.write_all(frame).await.map_err(|e| lost(&e)) }
}

fn lost(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::UnexpectedEof => "The server closed the connection.".into(),
        io::ErrorKind::Other => format!("The server sent something unexpected: {e}"),
        _ => format!("The connection was lost: {e}"),
    }
}

const NO_NLA: &str = "The server does not offer Network Level Authentication (NLA), which is required.";

fn begin_error(e: &ConnectorError, at: &str) -> String {
    match e.kind() {
        ConnectorErrorKind::Negotiation(failure) => match failure.code() {
            FailureCode::SSL_REQUIRED_BY_SERVER => NO_NLA.into(),
            FailureCode::SSL_NOT_ALLOWED_BY_SERVER => {
                "The server only offers the old RDP encryption, which is not safe and not supported.".into()
            }
            FailureCode::SSL_CERT_NOT_ON_SERVER => "The server has no certificate and cannot encrypt.".into(),
            _ => format!("The server refused the connection: {failure}."),
        },
        // An older server answers without choosing any security at all.
        ConnectorErrorKind::Reason(_) => NO_NLA.into(),
        _ => format!("{at} does not answer like an RDP server: {}", e.report()),
    }
}

fn sign_in_error(e: &ConnectorError) -> String {
    use ironrdp_connector::sspi::ErrorKind;
    const WRONG: &str = "The user name or the password is wrong.";
    const DENIED: &str = "The user is not allowed to connect to this server with Remote Desktop.";
    match e.kind() {
        ConnectorErrorKind::AccessDenied => return DENIED.into(),
        ConnectorErrorKind::Credssp(e) => {
            let text = match e.nstatus.as_ref().map_or(0, |status| status.0) {
                0xC000_006D | 0xC000_006A | 0xC000_0064 => WRONG,
                0xC000_006E => "The account is not allowed to sign in, for example because its password is empty.",
                0xC000_006F | 0xC000_0070 => "The user may not sign in at this time or from this computer.",
                0xC000_0071 | 0xC000_0224 => "The password has expired and must be changed on the server first.",
                0xC000_0072 => "The account is disabled.",
                0xC000_0193 => "The account has expired.",
                0xC000_0234 => "The account is locked, probably after too many wrong passwords.",
                0xC000_015B | 0xC000_0022 => DENIED,
                _ if e.error_type == ErrorKind::LogonDenied => WRONG,
                _ => return format!("The sign-in failed: {e}"),
            };
            return text.into();
        }
        _ => {}
    }
    let mut cause = e.source();
    while let Some(inner) = cause {
        if let Some(io) = inner.downcast_ref::<io::Error>()
            && io.kind() != io::ErrorKind::Other
        {
            return "The server closed the connection during the sign-in. The user name or the password may be wrong, or \
                    the user may not be allowed to connect."
                .into();
        }
        cause = inner.source();
    }
    format!("The sign-in failed: {}", e.report())
}

#[expect(deprecated, reason = "ring needs no NASM or CMake to build; it only lacks post-quantum key exchange")]
fn tls_config() -> Result<Arc<ClientConfig>, String> {
    let provider = Arc::new(provider::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    config.resumption = Resumption::disabled();
    Ok(Arc::new(config))
}

/// Takes any certificate, as the caller decides after the handshake. That the server owns the key is still checked.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
