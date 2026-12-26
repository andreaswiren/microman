//! PIN codes for VMs: an alternative to passkeys, for PCs without them.
//!
//! A PIN of a few digits is easy to try out, so every wrong one makes the next
//! wait longer, also after a restart. The PC's security chip holds part of the
//! key and counts too, so copying the file does not help.

use std::num::NonZeroU32;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use anyhow::{Context as _, Result};
use ring::pbkdf2;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::Microman;
use crate::chip::{self, Sealed, Secret};
use crate::disk::{Key, derive};
use crate::locks::{Slot, Then};
use crate::vault::{unwrap, wrap};

pub const SHORTEST: usize = 4;
pub const LONGEST: usize = 8;
const ROUNDS: NonZeroU32 = NonZeroU32::new(1_000_000).unwrap();
/// Wrong PINs before the first wait.
const FREE: u32 = 3;
const LONGEST_WAIT: i64 = 3600;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    salt: String,
    chip: Sealed,
    wrapped: String,
    /// Wrong ones since the last right one.
    wrong: u32,
    /// No new try before this, in seconds since 1970.
    again: i64,
}

fn is_pin(text: &str) -> bool {
    (SHORTEST..=LONGEST).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

fn slow(pin: &str, salt: &[u8]) -> Secret {
    let mut out = Zeroizing::new([0; 32]);
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, salt, pin.as_bytes(), &mut out[..]);
    out
}

/// Needs both the PIN and the chip.
fn both(slow: &Secret, chip: &Secret) -> Secret {
    derive(&Zeroizing::new([&slow[..], &chip[..]].concat()), b"", "pin")
}

fn delay(wrong: u32) -> i64 {
    if wrong < FREE { 0 } else { (30 << (wrong - FREE).min(10)).min(LONGEST_WAIT) }
}

impl Pin {
    /// Takes a good part of a second, on purpose.
    pub fn new(pin: &str, key: &Key) -> Result<Self> {
        let salt = crate::passkey::random::<16>();
        let slow = slow(pin, &salt);
        let (chip, secret) = chip::seal(&derive(&slow[..], &salt, "chip"))?;
        Ok(Pin { salt: BASE64.encode(salt), chip, wrapped: wrap(key, &both(&slow, &secret), "pin"), wrong: 0, again: 0 })
    }

    /// None: it is wrong.
    pub fn open(&self, pin: &str) -> Result<Option<Key>> {
        if !is_pin(pin) {
            return Ok(None);
        }
        let salt = BASE64.decode(&self.salt)?;
        let slow = slow(pin, &salt);
        let Some(secret) = chip::open(&self.chip, &derive(&slow[..], &salt, "chip"))? else { return Ok(None) };
        unwrap(&self.wrapped, &both(&slow, &secret), "pin").context("the VM's keys are damaged").map(Some)
    }

    /// Seconds until the next try. Setting the clock back does not make it longer.
    pub fn wait(&self, now: i64) -> i64 {
        (self.again - now).clamp(0, delay(self.wrong))
    }

    /// Every try counts as wrong until it turns out right, so that ending the
    /// app halfway gains nothing.
    pub fn count(&mut self, now: i64) {
        self.wrong = self.wrong.saturating_add(1);
        self.again = now + delay(self.wrong);
    }

    pub fn right(&mut self) {
        (self.wrong, self.again) = (0, 0);
    }
}

fn wait_text(seconds: i64) -> String {
    match seconds {
        0 => String::new(),
        1..=90 => format!("Try again in {seconds} seconds."),
        s => format!("Try again in {} minutes.", (s + 59) / 60),
    }
}

/// The dialog that asks for a PIN, or for a new one.
pub struct PinBox {
    app: Entity<Microman>,
    vm: String,
    /// What the PIN is for. None: choose a new one.
    then: Option<Then>,
    first: Entity<InputState>,
    second: Entity<InputState>,
    error: String,
    busy: bool,
    _changes: Vec<Subscription>,
}

impl PinBox {
    pub fn open(app: Entity<Microman>, vm: String, then: Option<Then>, window: &mut Window, cx: &mut App) {
        let title = if then.is_some() { format!("PIN for {vm}") } else { format!("New PIN for {vm}") };
        let form = cx.new(|cx| {
            let field = |window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    let typed = |s: &str, _: &mut App| s.len() <= LONGEST && s.bytes().all(|b| b.is_ascii_digit());
                    InputState::new(window, cx).masked(true).validate(typed)
                })
            };
            let (first, second) = (field(window, cx), field(window, cx));
            let _changes = [&first, &second]
                .map(|f| {
                    cx.subscribe_in(f, window, |this: &mut Self, _, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::PressEnter { .. }) {
                            this.done(window, cx);
                        }
                    })
                })
                .into();
            PinBox { app, vm, then, first, second, error: String::new(), busy: false, _changes }
        });
        let shown = form.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            // Enter is for the form, which closes the dialog itself.
            dialog.title(title.clone()).w(px(400.)).on_ok(|_, _, _| false).child(shown.clone())
        });
        form.read(cx).first.clone().update(cx, |f, cx| f.focus(window, cx));
    }

    fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (pin, again) = (self.first.read(cx).value().to_string(), self.second.read(cx).value().to_string());
        self.error = match self.then {
            _ if !is_pin(&pin) => format!("Use {SHORTEST} to {LONGEST} digits."),
            None if pin != again => "The two PINs are not the same.".into(),
            _ => String::new(),
        };
        cx.notify();
        if !self.error.is_empty() {
            return;
        }
        let (app, vm) = (self.app.clone(), self.vm.clone());
        let Some(then) = self.then else {
            self.busy = true;
            let draft = app.read(cx).draft_vault(&vm);
            let work = cx.background_executor().spawn(async move {
                let draft = draft?;
                Pin::new(&pin, &draft.key).map(|pin| (draft, pin))
            });
            cx.spawn_in(window, async move |this, cx| {
                let made = work.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    // Closed first: the recovery key gets a dialog of its own.
                    let failed = made.as_ref().err().map(|e| format!("{e:#}"));
                    this.finish(failed, window, cx);
                    if let Ok((draft, pin)) = made {
                        app.update(cx, |app, cx| app.keep(&vm, draft, Slot::Pin(pin), window, cx));
                    }
                });
            })
            .detach();
            return;
        };
        let stored = match app.update(cx, |app, _| app.try_pin(&vm)) {
            Ok(Ok(pin)) => pin,
            Ok(Err(seconds)) => return self.error = wait_text(seconds),
            Err(e) => return self.error = format!("{e:#}"),
        };
        self.busy = true;
        let work = cx.background_executor().spawn(async move { stored.open(&pin) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let right = matches!(result, Ok(Some(_)));
                let seconds = app.update(cx, |app, _| app.pin_result(&vm, right));
                let error = match &result {
                    Ok(Some(_)) => None,
                    Ok(None) => Some(format!("Wrong PIN. {}", wait_text(seconds))),
                    Err(e) => Some(format!("{e:#}")),
                };
                this.finish(error, window, cx);
                if let Ok(Some(key)) = result {
                    app.update(cx, |app, cx| app.proceed(vm, then, key, window, cx));
                }
            });
        })
        .detach();
    }

    fn finish(&mut self, error: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = false;
        for field in [&self.first, &self.second] {
            field.update(cx, |f, cx| f.set_value("", window, cx));
        }
        match error {
            Some(error) => {
                self.error = error;
                self.first.update(cx, |f, cx| f.focus(window, cx));
            }
            None => window.close_dialog(cx),
        }
        cx.notify();
    }
}

impl Render for PinBox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let choose = self.then.is_none();
        let passkey = self.then.filter(|_| self.app.read(cx).has_passkey(&self.vm));
        let line = |name: &'static str, field: &Entity<InputState>| {
            v_flex().gap_1().text_sm().child(name).child(Input::new(field).aria_label(name))
        };
        v_flex()
            .gap_3()
            .child(line(if choose { "4 to 8 digits" } else { "PIN" }, &self.first))
            .when(choose, |d| d.child(line("The same again", &self.second)))
            .when(!self.error.is_empty(), |d| d.child(div().text_sm().text_color(t.danger).child(self.error.clone())))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .when_some(self.then, |d, then| {
                        d.child(Button::new("use-recovery").label("Use recovery key").ghost().disabled(self.busy).on_click(cx.listener(
                            move |this, _, window, cx| {
                                window.close_dialog(cx);
                                let (app, vm) = (this.app.clone(), this.vm.clone());
                                window.defer(cx, move |window, cx| crate::recovery::Ask::open(app, vm, then, window, cx));
                            },
                        )))
                    })
                    .when_some(passkey, |d, then| {
                        d.child(Button::new("use-passkey").label("Use passkey").disabled(self.busy).on_click(cx.listener(
                            move |this, _, window, cx| {
                                window.close_dialog(cx);
                                let vm = this.vm.clone();
                                this.app.update(cx, |app, cx| app.ask_passkey(vm, then, window, cx));
                            },
                        )))
                    })
                    .child(
                        Button::new("pin-ok")
                            .label(if choose { "Save PIN" } else { "Continue" })
                            .primary()
                            .loading(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.done(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Pin, is_pin};

    #[test]
    fn four_to_eight_digits() {
        for good in ["0000", "1234", "12345678"] {
            assert!(is_pin(good));
        }
        for bad in ["", "123", "123456789", "12a4", " 1234", "١٢٣٤"] {
            assert!(!is_pin(bad), "{bad}");
        }
    }

    #[test]
    fn wrong_ones_wait_longer_and_longer() {
        let mut pin = Pin { wrong: 0, again: 0, ..Pin::new("1234", &crate::disk::Key::new()).unwrap() };
        let mut waits = vec![];
        for _ in 0..12 {
            pin.count(1000);
            waits.push(pin.wait(1000));
        }
        assert_eq!(waits, [0, 0, 30, 60, 120, 240, 480, 960, 1920, 3600, 3600, 3600]);
        assert_eq!((pin.wait(4000), pin.wait(5000)), (600, 0));
        // The clock was set back a year.
        assert_eq!(pin.wait(-31_000_000), 3600);
        pin.right();
        assert_eq!(pin.wait(0), 0);
        for _ in 0..100 {
            pin.count(0);
        }
        assert_eq!(pin.wait(0), 3600);
    }
}
