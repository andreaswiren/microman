//! A small RDP client on top of IronRDP, for a desktop app that draws the picture itself.
//!
//! [`connect`] returns at once. One thread with its own tokio runtime does the network and the decoding, and reports
//! through a callback. The picture is kept in a buffer that [`Session::picture`] lends out.
//!
//! The server must offer NLA, unless [`Options::allow_without_nla`] is set. TLS is always used. The certificate is
//! shown to the caller before the user name or the password is sent.

mod clip;
mod net;
pub mod webauthn;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::input::fast_path::{FastPathInputEvent, KeyboardFlags};
use ironrdp_pdu::input::mouse::PointerFlags;
use ironrdp_pdu::input::mouse_x::PointerXFlags;
use ironrdp_pdu::input::{MousePdu, MouseXPdu};
use ironrdp_rdpewa::RdpewaResponse;
use ironrdp_session::image::DecodedImage;
use tokio::sync::{mpsc, oneshot};
use webauthn::{Authenticator, PasskeyUse};
pub use zeroize::Zeroizing;

#[derive(Clone)]
pub struct Options {
    /// A name, an IPv4 address or an IPv6 address (with or without brackets).
    pub host: String,
    pub port: u16,
    /// `user`, `DOMAIN\user` or `user@domain`.
    pub user: String,
    /// Empty for none.
    pub domain: String,
    pub password: Zeroizing<String>,
    /// The wanted size of the desktop. The server decides: see [`Event::Connected`].
    pub width: u16,
    pub height: u16,
    /// A Windows keyboard layout, such as 0x041D for Swedish and 0x0409 for US.
    pub keyboard_layout: u32,
    /// The scale of the desktop in percent, 100 to 500.
    pub scale: u32,
    /// Also connect to servers that only offer TLS. The password is then sent to the server itself, so whoever holds
    /// the certificate can read it.
    pub allow_without_nla: bool,
    /// Offer the newer graphics pipeline (EGFX), without H.264. Windows does not need it, GNOME Remote Desktop does.
    pub graphics_pipeline: bool,
    /// Lets programs in the session use the passkeys and security keys of this computer, after [`Event::Passkey`].
    /// Off by default (`None`). See [`webauthn::system`].
    pub passkeys: Option<Arc<dyn Authenticator>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 3389,
            user: String::new(),
            domain: String::new(),
            password: Zeroizing::default(),
            width: 1280,
            height: 800,
            keyboard_layout: 0x0409,
            scale: 100,
            allow_without_nla: false,
            graphics_pipeline: false,
            passkeys: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Certificate {
    /// SHA-256 of the whole certificate, as 64 lower case hex digits.
    pub fingerprint: String,
    /// Written by the server: do not trust it, only show it.
    pub subject: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pointer {
    Default,
    Hidden,
    /// 4 bytes per pixel in the order blue, green, red, alpha. The alpha is not premultiplied.
    Bitmap { width: u16, height: u16, hotspot_x: u16, hotspot_y: u16, bgra: Vec<u8> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Connected, or the desktop has a new size. The picture is empty until the next [`Event::Changed`].
    Connected { width: u16, height: u16 },
    /// This part of the picture is new.
    Changed(Rect),
    Pointer(Pointer),
    /// Text was copied on the server.
    Clipboard(String),
    /// The server wants to use a passkey or a security key of this computer, or to create one, for this web site (the
    /// relying party, which the server chose: letters and signs in ASCII only). Nothing happens before
    /// [`Session::answer_passkey`]. There is only one such question at a time.
    Passkey { id: u64, relying_party: String, use_: PasskeyUse },
    /// Follows each [`Event::Passkey`], unless the connection ends first: used, refused, cancelled or too late. Take
    /// the question away if it is still there.
    PasskeyOver { id: u64 },
    /// Always sent once, as the last event. The error is a sentence for the user.
    Closed(Result<(), String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Button {
    Left,
    Middle,
    Right,
    /// Often "back" in a browser.
    X1,
    /// Often "forward" in a browser.
    X2,
}

/// A connection. Dropping it closes it. The methods never wait for the network.
pub struct Session {
    picture: Arc<Mutex<DecodedImage>>,
    commands: mpsc::UnboundedSender<Command>,
    gate: Option<Arc<webauthn::Gate>>,
    held: Mutex<Held>,
    /// The connection ends when this is used or dropped.
    stop: Mutex<Option<oneshot::Sender<()>>>,
}

enum Command {
    Input(Vec<FastPathInputEvent>),
    Resize(u16, u16),
    Clipboard(clip::Message),
    Event(Event),
    /// An answer for a channel, if that is still open.
    Passkey { channel: u32, open: Arc<AtomicBool>, response: RdpewaResponse },
}

/// What is pressed, and where the pointer is.
#[derive(Default)]
struct Held {
    keys: BTreeSet<(u8, bool)>,
    buttons: BTreeSet<Button>,
    x: u16,
    y: u16,
}

/// Starts to connect.
///
/// `trust` is asked about the certificate of the server before the user name or the password is sent. It has a thread
/// of its own and may block for as long as the user thinks. (A thread that is blocked there when the session is closed
/// ends when `trust` returns.) `events` is called on the thread of the connection and should return soon. It must not
/// be called from [`Session::picture`], which holds a lock.
pub fn connect(
    options: Options,
    trust: impl Fn(&Certificate) -> bool + Send + 'static,
    events: impl Fn(Event) + Send + 'static,
) -> Session {
    let picture = Arc::new(Mutex::new(empty_picture(0, 0)));
    let (commands, receiver) = mpsc::unbounded_channel();
    let (stop, stopped) = oneshot::channel();
    let gate = options.passkeys.clone().map(|authenticator| webauthn::Gate::new(authenticator, commands.clone()));
    let link = net::Link { gate: gate.clone(), picture: picture.clone(), commands: commands.clone(), receiver };
    let events = Arc::new(Mutex::new(events));
    let on_event = events.clone();
    let work = move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("Could not start the connection: {e}"))?;
        let send = |event| lock(&on_event)(event);
        let result = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = stopped => Ok(()),
                result = net::run(options, trust, &send, link) => result,
            }
        });
        // Do not wait for a blocked `trust` or a slow name lookup.
        runtime.shutdown_background();
        result
    };
    let last = events.clone();
    let thread = std::thread::Builder::new().name("rdp".into()).stack_size(8 << 20).spawn(move || {
        // Some of the decoders can panic on bad data from the server. (This does not help with `panic = "abort"`.)
        let result = catch_unwind(AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err("The connection ended because of an internal error.".into()));
        lock(&last)(Event::Closed(result));
    });
    if let Err(e) = thread {
        lock(&events)(Event::Closed(Err(format!("Could not start the connection: {e}"))));
    }
    Session { picture, commands, gate, held: Mutex::default(), stop: Mutex::new(Some(stop)) }
}

impl Session {
    /// Lends out the picture: 4 bytes per pixel in the order blue, green, red, alpha, without gaps between the rows.
    /// The connection waits meanwhile. Parts that the server has not drawn yet are all zero.
    pub fn picture<R>(&self, f: impl FnOnce(&[u8], u16, u16) -> R) -> R {
        let picture = lock(&self.picture);
        f(picture.data(), picture.width(), picture.height())
    }

    pub fn mouse_move(&self, x: u16, y: u16) {
        let mut held = lock(&self.held);
        (held.x, held.y) = (x, y);
        self.input(vec![held.mouse(PointerFlags::MOVE, 0)]);
    }

    pub fn mouse_button(&self, button: Button, down: bool) {
        let mut held = lock(&self.held);
        let changed = if down { held.buttons.insert(button) } else { held.buttons.remove(&button) };
        if changed {
            self.input(vec![held.button(button, down)]);
        }
    }

    /// 120 is one step. Positive is up and to the right.
    pub fn wheel(&self, vertical: i32, horizontal: i32) {
        let held = lock(&self.held);
        let mut events = Vec::new();
        for (flag, amount) in [(PointerFlags::VERTICAL_WHEEL, vertical), (PointerFlags::HORIZONTAL_WHEEL, horizontal)] {
            let mut left = amount.clamp(-2400, 2400);
            while left != 0 {
                let part = left.clamp(-240, 240); // One event has room for -256 to 255.
                events.push(held.mouse(flag, part as i16));
                left -= part;
            }
        }
        self.input(events);
    }

    /// A PC scan code (set 1), such as 0x1E for A. `extended` is for the keys with an E0 prefix, which may also be given
    /// as 0xE0xx. Repeated presses are sent as such.
    pub fn key(&self, scancode: u16, extended: bool, down: bool) {
        let key = (scancode as u8, extended || scancode >> 8 == 0xE0);
        let mut held = lock(&self.held);
        let known = if down { !held.keys.insert(key) } else { held.keys.remove(&key) };
        if down || known {
            self.input(vec![key_event(key, down)]);
        }
    }

    /// Types a character, whatever the keyboard layout is.
    pub fn unicode(&self, c: char) {
        let mut units = [0; 2];
        let units = c.encode_utf16(&mut units);
        self.input(
            [KeyboardFlags::empty(), KeyboardFlags::RELEASE]
                .iter()
                .flat_map(|flags| units.iter().map(|unit| FastPathInputEvent::UnicodeKeyboardEvent(*flags, *unit)))
                .collect(),
        );
    }

    /// Lets go of all keys and mouse buttons. Call it when the window loses the focus.
    pub fn release_all(&self) {
        let mut held = lock(&self.held);
        let mut events: Vec<_> = std::mem::take(&mut held.keys).into_iter().map(|key| key_event(key, false)).collect();
        let buttons = std::mem::take(&mut held.buttons);
        events.extend(buttons.into_iter().map(|button| held.button(button, false)));
        self.input(events);
    }

    /// Asks for a new size of the desktop. The answer is a new [`Event::Connected`], or nothing if the server cannot.
    pub fn resize(&self, width: u16, height: u16) {
        self.send(Command::Resize(width, height));
    }

    /// Offers text to the server, which reads it when somebody pastes there.
    pub fn set_clipboard(&self, text: &str) {
        self.send(Command::Clipboard(clip::Message::Offer(Some(text.to_owned().into()))));
    }

    /// The user's answer to [`Event::Passkey`]. After a yes, Windows still shows its own dialog.
    pub fn answer_passkey(&self, id: u64, yes: bool) {
        if let Some(gate) = &self.gate {
            gate.answer(id, yes);
        }
    }

    pub fn close(&self) {
        lock(&self.stop).take();
    }

    fn input(&self, events: Vec<FastPathInputEvent>) {
        if !events.is_empty() {
            self.send(Command::Input(events));
        }
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command); // Fails only when the connection has ended.
    }
}

impl Held {
    fn mouse(&self, flags: PointerFlags, wheel: i16) -> FastPathInputEvent {
        FastPathInputEvent::MouseEvent(MousePdu {
            flags,
            number_of_wheel_rotation_units: wheel,
            x_position: self.x,
            y_position: self.y,
        })
    }

    fn button(&self, button: Button, down: bool) -> FastPathInputEvent {
        let extra = |flag| {
            let flags = if down { flag | PointerXFlags::DOWN } else { flag };
            FastPathInputEvent::MouseEventEx(MouseXPdu { flags, x_position: self.x, y_position: self.y })
        };
        let flag = match button {
            Button::Left => PointerFlags::LEFT_BUTTON,
            Button::Middle => PointerFlags::MIDDLE_BUTTON_OR_WHEEL,
            Button::Right => PointerFlags::RIGHT_BUTTON,
            Button::X1 => return extra(PointerXFlags::BUTTON1),
            Button::X2 => return extra(PointerXFlags::BUTTON2),
        };
        self.mouse(if down { flag | PointerFlags::DOWN } else { flag }, 0)
    }
}

fn key_event((code, extended): (u8, bool), down: bool) -> FastPathInputEvent {
    let mut flags = KeyboardFlags::empty();
    flags.set(KeyboardFlags::EXTENDED, extended);
    flags.set(KeyboardFlags::RELEASE, !down);
    FastPathInputEvent::KeyboardEvent(flags, code)
}

fn empty_picture(width: u16, height: u16) -> DecodedImage {
    DecodedImage::new(PixelFormat::BgrA32, width, height)
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
