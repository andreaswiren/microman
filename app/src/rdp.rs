//! A remote desktop (RDP) as a [`Screen`], so that it is shown and used like a VM.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedSender;
use microman_rdp::webauthn::PasskeyUse;
use microman_rdp::{Certificate, Event, Options, Session, connect};

use crate::bridge::Item;
use crate::clipboard::{Clipboard, sequence};
use crate::screen::Screen;

/// Text from the server is taken this long after it had the keyboard.
const JUST_USED: Duration = Duration::from_secs(3);
const MAX_TEXT: usize = 8 << 20;

/// What the window has to do something about.
pub enum Said {
    /// Nobody has accepted this certificate yet.
    Trust(Certificate, Sender<bool>),
    Connected,
    Passkey { id: u64, site: String, create: bool },
    PasskeyOver(u64),
    Closed(Result<(), String>),
}

pub struct Link {
    pub session: Arc<Session>,
    pub screen: Arc<Screen>,
}

/// Starts to connect. `known` is the fingerprint that was accepted before, or empty.
pub fn start(options: Options, known: String, clipboard: bool, say: UnboundedSender<Said>, notify: impl Fn() + Send + Sync + 'static) -> Link {
    let changed = Arc::new(AtomicBool::new(false));
    let (ask, other) = (say.clone(), changed.clone());
    let trust = move |c: &Certificate| {
        if !known.is_empty() {
            other.store(c.fingerprint != known, Relaxed);
            return c.fingerprint == known;
        }
        let (reply, answer) = channel();
        // Dropped when the window or the question is gone.
        ask.unbounded_send(Said::Trust(c.clone(), reply)).is_ok() && answer.recv().unwrap_or(false)
    };
    let (screen, sink) = Screen::remote(notify);
    let (copied, from_server) = channel();
    let known_session = Arc::new(OnceLock::<Weak<Session>>::new());
    let (session, out) = (known_session.clone(), sink.clone());
    let events = move |event| match event {
        Event::Connected { width, height } => {
            out.clear(width.into(), height.into());
            let _ = say.unbounded_send(Said::Connected);
        }
        Event::Changed(r) => {
            if let Some(s) = session.get().and_then(Weak::upgrade) {
                s.picture(|data, w, h| out.copy(data, (w.into(), h.into()), (r.x.into(), r.y.into(), r.width.into(), r.height.into())));
            }
        }
        Event::Pointer(p) => out.point(p),
        Event::Clipboard(text) => drop(copied.send(text)),
        Event::Passkey { id, relying_party, use_ } => drop(say.unbounded_send(Said::Passkey { id, site: relying_party, create: use_ == PasskeyUse::Create })),
        Event::PasskeyOver { id } => drop(say.unbounded_send(Said::PasskeyOver(id))),
        Event::Closed(result) => {
            out.end();
            let result = match changed.load(Relaxed) {
                true => Err("The server has another certificate than before, so nothing was sent to it. Windows makes a new one about twice a year. Check it with the server's owner, then click Forget its certificate.".into()),
                false => result,
            };
            let _ = say.unbounded_send(Said::Closed(result));
        }
    };
    let session = Arc::new(connect(options, trust, events));
    let _ = known_session.set(Arc::downgrade(&session));
    // What was drawn before the line above.
    session.picture(|data, w, h| if w > 0 { sink.copy(data, (w.into(), h.into()), (0, 0, w.into(), h.into())) });
    let screen = Arc::new(screen.with(session.clone()));
    if clipboard {
        let (session, screen) = (Arc::downgrade(&session), Arc::downgrade(&screen));
        std::thread::spawn(move || share(&session, &screen, &from_server));
    }
    Link { session, screen }
}

/// Copied text goes to the server while it has the keyboard, and back while or just after.
fn share(session: &Weak<Session>, screen: &Weak<Screen>, from_server: &Receiver<String>) {
    let Ok(clipboard) = Clipboard::new() else { return };
    let (mut seen, mut used) = (0, None::<Instant>);
    loop {
        let text = match from_server.recv_timeout(Duration::from_millis(100)) {
            Ok(text) => Some(text),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let (Some(session), Some(screen)) = (session.upgrade(), screen.upgrade()) else { return };
        if crate::input::has_keyboard(&screen) {
            used = Some(Instant::now());
        }
        if let Some(text) = text {
            if used.is_some_and(|t| t.elapsed() < JUST_USED) && text.len() <= MAX_TEXT && clipboard.write(&Item::Text(text)).is_ok() {
                seen = sequence();
            }
        } else if used.is_some_and(|t| t.elapsed() < Duration::from_millis(50)) && sequence() != seen {
            seen = sequence();
            // Entries that password managers mark are left out by `read`.
            if let Ok(Some(copied)) = clipboard.read()
                && let Ok(Item::Text(text)) = copied.item()
                && text.len() <= MAX_TEXT
            {
                session.set_clipboard(&text);
            }
        }
    }
}
