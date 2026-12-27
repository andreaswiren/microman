//! A running VM's screen, drawn in the window and used with keyboard and mouse.

use gpui_kit::component::v_flex;
use gpui_kit::*;
use raw_window_handle::RawWindowHandle;
use std::{path::PathBuf, sync::Arc, time::Duration};

use crate::input::{self, Shape};
use crate::screen::{MAX_SIDE, Screen};

/// After the last change of size, before the VM is told.
const SETTLE: Duration = Duration::from_millis(300);
/// The smallest screen a desktop is usable on.
const SMALLEST: (f32, f32) = (640., 400.);

pub struct Live {
    screen: Option<Arc<Screen>>,
    /// Said while there is no screen.
    waiting: &'static str,
    image: Option<Arc<RenderImage>>,
    /// While it lasts, the image shows the VM's texture and not its own bytes.
    offer: Option<gpui_renderer_d3d11::shared::Offer>,
    seen: u64,
    shape: Option<Shape>,
    shape_seen: u64,
    /// Buttons held down in the VM.
    buttons: Vec<u32>,
    /// Wheel movement that is not yet a whole step.
    wheel: f32,
    /// The VM follows the size it is shown at.
    pub follow: bool,
    asked: (u32, u32),
    /// Pictures drawn since the last report, for tests.
    #[cfg(feature = "driver")]
    drawn: (u32, f32, std::time::Instant),
    _settle: Option<Task<()>>,
    _watch: Task<()>,
}

fn button(b: MouseButton) -> u32 {
    match b {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::Navigate(NavigationDirection::Back) => 5,
        MouseButton::Navigate(NavigationDirection::Forward) => 6,
    }
}

/// Where a picture of size `of` goes in `space`: as large as fits, in the middle.
fn fit(space: Bounds<Pixels>, of: Size<f32>) -> Bounds<Pixels> {
    let (w, h) = (f32::from(space.size.width), f32::from(space.size.height));
    let scale = (w / of.width).min(h / of.height);
    let shown = size(px(of.width * scale), px(of.height * scale));
    Bounds::new(space.origin + point((space.size.width - shown.width) / 2., (space.size.height - shown.height) / 2.), shown)
}

/// The screen size to ask a VM for: the pixels it is shown on, or the same
/// shape larger where a desktop would not fit. Always even numbers.
fn screen_size(space: Size<Pixels>, scale: f32) -> (u32, u32) {
    let (w, h) = ((f32::from(space.width) * scale).max(1.), (f32::from(space.height) * scale).max(1.));
    let grow = (SMALLEST.0 / w).max(SMALLEST.1 / h).max(1.);
    let even = |v: f32| ((v * grow).round() as u32).min(MAX_SIDE / 2) & !1;
    (even(w), even(h))
}

/// A place in the window as one of the VM's pixels.
fn to_vm(at: Point<Pixels>, shown: Bounds<Pixels>, of: Size<f32>) -> (u32, u32) {
    let part = |at: Pixels, from: Pixels, long: Pixels, all: f32| {
        ((f32::from(at - from) / f32::from(long)).clamp(0., 1.) * all).min(all - 1.) as u32
    };
    (
        part(at.x, shown.origin.x, shown.size.width, of.width),
        part(at.y, shown.origin.y, shown.size.height, of.height),
    )
}

pub fn handle(window: &Window) -> Option<isize> {
    match window.platform_handle()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

trait PlatformHandle {
    fn platform_handle(&self) -> Option<raw_window_handle::WindowHandle<'_>>;
}

impl PlatformHandle for Window {
    // `Window` has a method of its own with the same name.
    fn platform_handle(&self) -> Option<raw_window_handle::WindowHandle<'_>> {
        raw_window_handle::HasWindowHandle::window_handle(self).ok()
    }
}

impl Live {
    /// Shows the VM behind this control socket, and finds it again after a restart.
    pub fn new(control: PathBuf, cx: &mut Context<Self>) -> Self {
        let _watch = cx.spawn(async move |this, cx| {
            loop {
                // At most one message waits, so a fast VM never builds a queue.
                let (tell, mut changed) = futures::channel::mpsc::channel::<()>(0);
                let tell = std::sync::Mutex::new(tell);
                let path = control.clone();
                let connect = move || Screen::connect(&path, move || drop(tell.lock().unwrap().try_send(())));
                if let Ok(screen) = cx.background_executor().spawn(async move { connect() }).await {
                    let screen = Arc::new(screen);
                    let shown = this.update(cx, |live, cx| {
                        (live.screen, live.seen, live.asked) = (Some(screen.clone()), 0, (0, 0));
                        cx.notify();
                    });
                    if shown.is_err() {
                        return;
                    }
                    while !screen.lost() && futures::StreamExt::next(&mut changed).await.is_some() {
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                    let _ = this.update(cx, |live, cx| {
                        live.stop();
                        cx.notify();
                    });
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.upgrade().is_none() {
                    return;
                }
            }
        });
        Self::with(None, "Waiting for the VM", _watch)
    }

    /// Shows a remote desktop, until that ends.
    pub fn remote(screen: Arc<Screen>, mut changed: futures::channel::mpsc::Receiver<()>, cx: &mut Context<Self>) -> Self {
        let _watch = cx.spawn(async move |this, cx| {
            while futures::StreamExt::next(&mut changed).await.is_some() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        Self::with(Some(screen), "", _watch)
    }

    fn with(screen: Option<Arc<Screen>>, waiting: &'static str, _watch: Task<()>) -> Self {
        Live {
            screen,
            waiting,
            image: None,
            offer: None,
            seen: 0,
            shape: None,
            shape_seen: 0,
            buttons: vec![],
            wheel: 0.,
            follow: true,
            asked: (0, 0),
            #[cfg(feature = "driver")]
            drawn: (0, 0., std::time::Instant::now()),
            _settle: None,
            _watch,
        }
    }

    fn stop(&mut self) {
        if let Some(screen) = self.screen.take().filter(input::has_keyboard) {
            drop(screen);
            input::release();
        }
        self.shape = None;
        self.shape_seen = 0;
        self.buttons.clear();
    }

    /// Gives the keyboard and mouse back to Windows.
    pub fn let_go(&mut self) {
        for b in std::mem::take(&mut self.buttons) {
            self.screen.iter().for_each(|s| s.button(b, false));
        }
        if self.has_keyboard() {
            input::point(None);
            input::release();
        }
    }

    pub fn screen(&self) -> Option<Arc<Screen>> {
        self.screen.clone()
    }

    pub fn has_keyboard(&self) -> bool {
        self.screen.as_ref().is_some_and(input::has_keyboard)
    }

    /// The newest picture that was drawn, for a small preview.
    pub fn image(&self) -> Option<Arc<RenderImage>> {
        self.image.clone()
    }

    /// Presses keys together and lets go of them.
    pub fn send_keys(&self, codes: &[u32]) {
        let Some(screen) = &self.screen else { return };
        codes.iter().for_each(|&c| screen.key(c, true));
        codes.iter().rev().for_each(|&c| screen.key(c, false));
    }

    /// Types a text, for a VM that Windows' clipboard does not reach.
    pub fn type_text(&self, text: &str, keyboard: &str) -> anyhow::Result<()> {
        let screen = self.screen.clone().ok_or_else(|| anyhow::anyhow!("The VM shows no screen"))?;
        let strokes = crate::typing::text(text, keyboard)?;
        std::thread::spawn(move || strokes.iter().for_each(|keys| crate::mcp::press(&screen, keys)));
        Ok(())
    }

    fn size(&self) -> Option<Size<f32>> {
        let s = self.image.as_ref()?.size(0);
        Some(size(s.width.0 as f32, s.height.0 as f32))
    }

    /// Tells how fast it is, for the tests.
    #[cfg(feature = "driver")]
    fn count(&mut self, route: &str, width: u32, height: u32, started: std::time::Instant) {
        self.drawn.0 += 1;
        self.drawn.1 += started.elapsed().as_secs_f32();
        let time = self.drawn.2.elapsed().as_secs_f32();
        if time > 2. {
            let each = self.drawn.1 / self.drawn.0 as f32 * 1000.;
            eprintln!("{route} {width}x{height}: {:.0} pictures/s, {each:.1} ms each", self.drawn.0 as f32 / time);
            self.drawn = (0, 0., std::time::Instant::now());
        }
    }

    /// Brings the picture and the pointer up to date.
    pub fn refresh(&mut self, window: Option<&mut Window>, cx: &mut App) {
        let Some(screen) = self.screen.clone() else { return };
        #[cfg(feature = "driver")]
        let started = std::time::Instant::now();
        let now = screen.changes();
        let shared = screen.shared();
        if now != self.seen && let Some((picture, (width, height))) = &shared {
            self.seen = now;
            // The system gives such a large block of zeroes without touching
            // it, and nobody reads it, so it costs nothing.
            let blank = image::RgbaImage::from_raw(*width, *height, vec![0; *width as usize * *height as usize * 4]).unwrap();
            let new = Arc::new(RenderImage::new(vec![image::Frame::new(blank)]));
            self.offer = Some(gpui_renderer_d3d11::shared::offer(new.id, picture));
            if let Some(old) = self.image.replace(new) {
                cx.drop_image(old, window);
            }
            #[cfg(feature = "driver")]
            self.count("card", *width, *height, started);
        } else if now != self.seen && !screen.has_picture() {
            self.seen = now;
            if let Some(old) = self.image.take() {
                cx.drop_image(old, window);
            }
        } else if now != self.seen
            && let Some(p) = screen.picture()
            && let Some(pixels) = image::RgbaImage::from_raw(p.width, p.height, p.pixels)
        {
            self.seen = now;
            self.offer = None;
            let new = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
            if let Some(old) = self.image.replace(new) {
                cx.drop_image(old, window);
            }
            #[cfg(feature = "driver")]
            self.count(screen.route(), p.width, p.height, started);
        }
        if let Some(pointer) = screen.pointer(self.shape_seen) {
            self.shape_seen = pointer.changes;
            let shown = self.shape.take().is_some();
            self.shape = Shape::new(&pointer);
            if shown && self.has_keyboard() {
                input::point(self.shape.as_ref());
            }
        }
    }

    /// Asks the VM for the size it is shown at, once that has settled.
    fn ask(&mut self, space: Size<Pixels>, scale: f32, cx: &mut Context<Self>) {
        let want = screen_size(space, scale);
        if !self.follow || want == self.asked || self.screen.is_none() {
            return;
        }
        self.asked = want;
        self._settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            // A desktop that is just starting may miss it. The engine passes on
            // only a size that is new, so it hears of another one in between.
            for again in 0..6 {
                let ask = |height: u32| move |live: &mut Live, _: &mut Context<Live>| live.screen.iter().for_each(|s| s.resize(want.0, height));
                // The first time without looking: the picture may still be
                // from before a change that is on its way.
                if again > 0 {
                    let there = |live: &mut Live, _: &mut Context<Live>| live.size().is_some_and(|s| (s.width as u32, s.height as u32) == want);
                    if this.update(cx, there).unwrap_or(true) || this.update(cx, ask(want.1 - 2)).is_err() {
                        return;
                    }
                    // Apart, or the VM may stay at the one in between.
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                }
                if this.update(cx, ask(want.1)).is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        }));
    }

    /// Gives this window's keyboard to the VM.
    pub fn take_keyboard(&self, window: &mut Window, cx: &mut App) {
        if let (Some(screen), Some(handle)) = (&self.screen, handle(window)) {
            window.blur(cx);
            input::attach(handle);
            input::capture(handle, screen.clone());
        }
    }

    fn mouse_down(&mut self, b: MouseButton, at: (u32, u32), window: &mut Window, cx: &mut App) {
        let Some(screen) = self.screen.clone() else { return };
        if !input::has_keyboard(&screen) {
            // The first click only chooses the VM, so it cannot press anything by accident.
            if let Some(handle) = handle(window) {
                window.blur(cx);
                input::attach(handle);
                input::capture(handle, screen.clone());
                input::point(self.shape.as_ref());
            }
            screen.move_to(at.0, at.1);
            return;
        }
        let b = button(b);
        screen.move_to(at.0, at.1);
        screen.button(b, true);
        self.buttons.push(b);
    }

    fn mouse_up(&mut self, b: MouseButton) {
        let b = button(b);
        if let Some(at) = self.buttons.iter().position(|&x| x == b) {
            self.buttons.remove(at);
            self.screen.iter().for_each(|s| s.button(b, false));
        }
    }

    fn turn(&mut self, delta: ScrollDelta) {
        self.wheel += match delta {
            ScrollDelta::Lines(l) => l.y / 3.,
            ScrollDelta::Pixels(p) => f32::from(p.y) / 60.,
        };
        let steps = self.wheel.trunc();
        self.wheel -= steps;
        for _ in 0..steps.abs().min(20.) as u32 {
            for down in [true, false] {
                self.screen.iter().for_each(|s| s.button(if steps > 0. { 3 } else { 4 }, down));
            }
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Render for Live {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(Some(window), cx);
        let live = cx.entity();
        let (image, of) = (self.image.clone(), self.size());
        let state = match (&self.screen, &self.image) {
            (None, _) => Some(self.waiting),
            (_, None) if self.waiting.is_empty() => Some("Connecting"),
            (_, None) => Some("No picture yet"),
            _ => None,
        };
        let view = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, cx| {
                live.update(cx, |live, cx| live.ask(bounds.size, window.scale_factor(), cx));
                let (Some(image), Some(of)) = (image, of) else { return };
                let shown = fit(bounds, of);
                let _ = window.paint_image(shown, shown, Corners::default(), image, 0, false);
                window.set_cursor_style(CursorStyle::Arrow, &hitbox);

                let (l, h) = (live.clone(), hitbox.clone());
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let live = l.read(cx);
                    // A drag that started in the VM goes on outside it.
                    let over = live.has_keyboard() && (h.is_hovered(window) || !live.buttons.is_empty());
                    if over {
                        let (x, y) = to_vm(e.position, shown, of);
                        live.screen.iter().for_each(|s| s.move_to(x, y));
                        input::point(live.shape.as_ref());
                    } else if live.has_keyboard() {
                        input::point(None);
                    }
                });
                let (l, h) = (live.clone(), hitbox.clone());
                window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if h.is_hovered(window) {
                        l.update(cx, |live, cx| live.mouse_down(e.button, to_vm(e.position, shown, of), window, cx));
                    } else if l.read(cx).has_keyboard() {
                        input::point(None);
                        input::release();
                    }
                });
                let l = live.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        l.update(cx, |live, _| live.mouse_up(e.button));
                    }
                });
                window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
                        live.update(cx, |live, _| if live.has_keyboard() { live.turn(e.delta) });
                    }
                });
            },
        );
        div().relative().size_full().bg(rgb(0x000000)).child(view.size_full()).children(state.map(|text| {
            v_flex()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .items_center()
                .justify_center()
                // The last picture may still be behind it.
                .bg(rgba(0x000000b0))
                .text_color(rgb(0xe0e0e0))
                .child(text)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{fit, screen_size, to_vm};
    use gpui_kit::{Bounds, point, px, size};

    #[test]
    fn a_click_lands_on_the_pixel_under_it() {
        // 1920x1080 in a wide space: bars left and right.
        let of = size(1920., 1080.);
        let shown = fit(Bounds::new(point(px(100.), px(50.)), size(px(1160.), px(540.))), of);
        assert_eq!(shown, Bounds::new(point(px(200.), px(50.)), size(px(960.), px(540.))));
        assert_eq!(to_vm(point(px(200.), px(50.)), shown, of), (0, 0));
        assert_eq!(to_vm(point(px(680.), px(320.)), shown, of), (960, 540));
        // Outside, as in a drag: the nearest edge, never past it.
        assert_eq!(to_vm(point(px(5000.), px(5000.)), shown, of), (1919, 1079));
        assert_eq!(to_vm(point(px(0.), px(0.)), shown, of), (0, 0));
    }

    #[test]
    fn the_vm_gets_the_shape_of_its_tile() {
        assert_eq!(screen_size(size(px(960.), px(540.)), 2.), (1920, 1080));
        assert_eq!(screen_size(size(px(1001.), px(701.)), 1.), (1000, 700));
        assert_eq!(screen_size(size(px(320.), px(480.)), 1.), (640, 960));
        assert_eq!(screen_size(size(px(0.), px(0.)), 1.).0 % 2, 0);
    }
}
