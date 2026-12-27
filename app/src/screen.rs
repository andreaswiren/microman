//! The live screen of a running VM.
//!
//! The engine shares the picture through memory and is told about keys and
//! mouse over D-Bus, on private sockets that only it and this program hold.
//! Nothing listens on the network.

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use serde_json::{Value, json};
use std::{
    ffi::c_void,
    io::{BufRead as _, BufReader, Write as _},
    os::windows::io::AsRawSocket as _,
    path::Path,
    sync::{Arc, Mutex, mpsc::{Receiver, Sender, channel}},
    time::Duration,
};
use uds_windows::UnixStream;

use crate::texture::Texture;
use microman_rdp::{Button, Session};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    Networking::WinSock::{SOCKET, WSADuplicateSocketW, WSAIoctl, WSAPROTOCOL_INFOW},
    System::Memory::{FILE_MAP_READ, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile, VirtualQuery},
};
use zbus::{Connection, Proxy, block_on, connection::{AuthMechanism, Builder}};

const CONSOLE: &str = "/org/qemu/Display1/Console_0";
const LISTENER: &str = "/org/qemu/Display1/Listener";
/// Larger than any screen the engine offers. Keeps a bad size from the engine
/// from becoming a huge allocation.
pub const MAX_SIDE: u32 = 16384;

/// Pixels as blue, green, red, unused: one row after the other, no gaps.
#[derive(Default, Clone)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// The VM's mouse pointer, in the same colour order as `Picture`.
#[derive(Clone, Default)]
pub struct Pointer {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub pixels: Vec<u8>,
    pub visible: bool,
    /// Goes up with every change; 0 is "never set".
    pub changes: u64,
}

/// The engine's own picture memory, mapped read-only.
struct Shared {
    handle: HANDLE,
    view: *mut c_void,
    offset: usize,
    width: u32,
    height: u32,
    stride: usize,
}

// SAFETY: the view is only read, and only while the lock around it is held.
unsafe impl Send for Shared {}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: both were made by `Shared::new` and are used nowhere else.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view });
            CloseHandle(self.handle);
        }
    }
}

impl Shared {
    /// Takes over `handle`, also when it fails.
    fn new(handle: u64, offset: u32, width: u32, height: u32, stride: u32) -> Result<Self> {
        // SAFETY: the engine made this handle for this process. The size is
        // checked below before anything is read.
        let view = unsafe { MapViewOfFile(handle as HANDLE, FILE_MAP_READ, 0, 0, 0) }.Value;
        if view.is_null() {
            unsafe { CloseHandle(handle as HANDLE) };
            bail!("The screen's memory could not be opened: {}", std::io::Error::last_os_error());
        }
        let shared = Shared { handle: handle as HANDLE, view, offset: offset as usize, width, height, stride: stride as usize };
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        unsafe { VirtualQuery(view, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        if !fits(width, height, shared.stride) || shared.offset + shared.stride * height as usize > info.RegionSize {
            bail!("The engine sent a screen size that does not fit its memory");
        }
        Ok(shared)
    }
}

fn fits(width: u32, height: u32, stride: usize) -> bool {
    (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height) && stride >= width as usize * 4 && stride <= MAX_SIDE as usize * 8
}

#[derive(Default)]
struct State {
    shared: Option<Shared>,
    texture: Option<Texture>,
    /// The picture, when the engine sends it instead of sharing it.
    copy: Picture,
    /// A new texture that has no picture yet.
    next: Option<Texture>,
    pointer: Pointer,
    /// Goes up with every change.
    changes: u64,
    lost: bool,
    /// How the picture arrives, for tests and error reports.
    route: &'static str,
}

/// Called on another thread after every change.
type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct Sink {
    state: Arc<Mutex<State>>,
    notify: Notify,
}

impl Sink {
    fn change(&self, f: impl FnOnce(&mut State)) {
        {
            let mut state = self.state.lock().unwrap();
            f(&mut state);
            state.changes += 1;
        }
        (self.notify)();
    }

    /// A remote desktop has a new size.
    pub fn clear(&self, width: u32, height: u32) {
        self.change(|s| {
            s.route = "remote desktop";
            s.copy = Picture { width, height, pixels: vec![0; width as usize * height as usize * 4] };
        });
    }

    /// Takes over a part (x, y, width, height) of a remote desktop's picture.
    pub fn copy(&self, from: &[u8], (w, h): (u32, u32), (x, y, wide, high): (u32, u32, u32, u32)) {
        self.change(|s| {
            if (s.copy.width, s.copy.height) != (w, h) {
                s.copy = Picture { width: w, height: h, pixels: vec![0; w as usize * h as usize * 4] };
            }
            let (left, right) = (x.min(w) as usize * 4, (x + wide).min(w) as usize * 4);
            for y in y.min(h)..(y + high).min(h) {
                let row = y as usize * w as usize * 4;
                s.copy.pixels[row + left..row + right].copy_from_slice(&from[row + left..row + right]);
            }
        });
    }

    pub fn point(&self, to: microman_rdp::Pointer) {
        use microman_rdp::Pointer as New;
        let new = match to {
            New::Default => arrow(),
            New::Hidden => Pointer::default(),
            New::Bitmap { width, height, hotspot_x, hotspot_y, mut bgra } => {
                // The colours are multiplied by the opacity, as Linux does it.
                bgra.chunks_exact_mut(4).for_each(|p| (0..3).for_each(|i| p[i] = (p[i] as u16 * p[3] as u16 / 255) as u8));
                Pointer { width: width.into(), height: height.into(), hot_x: hotspot_x.into(), hot_y: hotspot_y.into(), pixels: bgra, visible: true, changes: 0 }
            }
        };
        self.change(|s| s.pointer = Pointer { changes: s.pointer.changes + 1, ..new });
    }

    pub fn end(&self) {
        self.change(|s| s.lost = true);
    }

    fn part(&self, (x, y, w, h): (i32, i32, i32, i32), stride: u32, data: &[u8]) {
        self.change(|s| {
            if x < 0 || y < 0 || w <= 0 || h <= 0 {
                return;
            }
            let (x, y, w, h, stride) = (x as usize, y as usize, w as usize, h as usize, stride as usize);
            let (width, height) = (s.copy.width as usize, s.copy.height as usize);
            if x + w > width || y + h > height || stride < w * 4 || data.len() < stride * (h - 1) + w * 4 {
                return;
            }
            for row in 0..h {
                let to = ((y + row) * width + x) * 4;
                s.copy.pixels[to..to + w * 4].copy_from_slice(&data[row * stride..row * stride + w * 4]);
            }
        });
    }
}

/// The calls the engine makes when the picture changes.
struct Copied(Sink);

#[zbus::interface(name = "org.qemu.Display1.Listener", spawn = false)]
impl Copied {
    fn scanout(&mut self, width: u32, height: u32, stride: u32, _format: u32, data: serde_bytes::ByteBuf) {
        if !fits(width, height, stride as usize) {
            return;
        }
        self.0.change(|s| {
            (s.shared, s.texture, s.next) = (None, None, None);
            s.route = "copied";
            s.copy = Picture { width, height, pixels: vec![0; width as usize * height as usize * 4] };
        });
        self.0.part((0, 0, width as i32, height as i32), stride, &data);
    }

    #[allow(clippy::too_many_arguments)]
    fn update(&mut self, x: i32, y: i32, w: i32, h: i32, stride: u32, _format: u32, data: serde_bytes::ByteBuf) {
        self.0.part((x, y, w, h), stride, &data);
    }

    #[zbus(name = "ScanoutDMABUF")]
    #[allow(clippy::too_many_arguments)]
    fn scanout_dmabuf(&mut self, _fd: Vec<u8>, _w: u32, _h: u32, _s: u32, _f: u32, _m: u64, _y: bool) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::NotSupported("Linux only".into()))
    }

    #[zbus(name = "UpdateDMABUF")]
    fn update_dmabuf(&mut self, _x: i32, _y: i32, _w: i32, _h: i32) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::NotSupported("Linux only".into()))
    }

    fn disable(&mut self) {
        self.0.change(|s| {
            (s.shared, s.texture, s.next) = (None, None, None);
            s.copy = Picture::default();
        });
    }

    fn mouse_set(&mut self, _x: i32, _y: i32, on: i32) {
        let mut state = self.0.state.lock().unwrap();
        // It is called at every move. Only a real change is worth a redraw.
        if state.pointer.changes > 0 && state.pointer.visible != (on != 0) {
            state.pointer.visible = on != 0;
            state.pointer.changes += 1;
            drop(state);
            (self.0.notify)();
        }
    }

    fn cursor_define(&mut self, width: i32, height: i32, hot_x: i32, hot_y: i32, data: serde_bytes::ByteBuf) {
        let side = 1..=512;
        if !side.contains(&width) || !side.contains(&height) || data.len() != (width * height * 4) as usize {
            return;
        }
        let mut state = self.0.state.lock().unwrap();
        let changes = state.pointer.changes + 1;
        let hot = |at: i32, size: i32| at.clamp(0, size - 1) as u32;
        state.pointer = Pointer {
            width: width as u32,
            height: height as u32,
            hot_x: hot(hot_x, width),
            hot_y: hot(hot_y, height),
            pixels: data.into_vec(),
            visible: true,
            changes,
        };
        drop(state);
        (self.0.notify)();
    }

    #[zbus(property)]
    fn interfaces(&self) -> Vec<String> {
        ["Map", "D3d11"].map(|n| format!("org.qemu.Display1.Listener.Win32.{n}")).into()
    }
}

struct Mapped(Sink);

#[zbus::interface(name = "org.qemu.Display1.Listener.Win32.Map", spawn = false)]
impl Mapped {
    fn scanout_map(&mut self, handle: u64, offset: u32, width: u32, height: u32, stride: u32, _format: u32) -> zbus::fdo::Result<()> {
        // An error makes the engine send copies instead.
        let shared = Shared::new(handle, offset, width, height, stride).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        self.0.change(|s| {
            // Before every new texture comes an empty picture like this. The
            // old texture stays until something is drawn in it.
            (s.shared, s.next) = (Some(shared), None);
        });
        Ok(())
    }

    fn update_map(&mut self, _x: i32, _y: i32, _w: i32, _h: i32) {
        self.0.change(|s| {
            if s.shared.is_some() {
                (s.texture, s.next, s.route) = (None, None, "shared");
            }
        });
    }
}

struct Textured(Sink);

#[zbus::interface(name = "org.qemu.Display1.Listener.Win32.D3d11", spawn = false)]
impl Textured {
    #[zbus(name = "ScanoutTexture2d")]
    #[allow(clippy::too_many_arguments)]
    fn scanout(&mut self, handle: u64, _width: u32, _height: u32, bottom_first: bool, x: u32, y: u32, w: u32, h: u32) -> zbus::fdo::Result<()> {
        let texture = Texture::open(handle, bottom_first, (x, y, w, h)).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        // The engine lets go of it only for an update, so the old picture stays
        // until the first one.
        self.0.change(|s| (s.shared, s.next) = (None, Some(texture)));
        Ok(())
    }

    #[zbus(name = "UpdateTexture2d")]
    fn update(&mut self, _x: i32, _y: i32, _w: i32, _h: i32) -> zbus::fdo::Result<()> {
        let mut result = Ok(());
        self.0.change(|s| {
            if let Some(next) = s.next.take() {
                (s.shared, s.texture, s.route) = (None, Some(next), "texture");
            }
            result = s.texture.as_ref().map_or(Ok(()), Texture::take);
        });
        result.map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }
}

/// A socket the engine can open with `WSASocketW`.
fn for_engine(socket: &UnixStream, engine: u32) -> Result<Vec<u8>> {
    let mut info: WSAPROTOCOL_INFOW = unsafe { std::mem::zeroed() };
    // SAFETY: a live socket and a buffer of the right type.
    if unsafe { WSADuplicateSocketW(socket.as_raw_socket() as SOCKET, engine, &mut info) } != 0 {
        bail!("The engine could not be given a socket: {}", std::io::Error::last_os_error());
    }
    // SAFETY: plain data without references.
    Ok(unsafe { std::slice::from_raw_parts(&raw const info as *const u8, size_of::<WSAPROTOCOL_INFOW>()) }.to_vec())
}

/// The process at the other end.
pub fn peer(socket: &UnixStream) -> Result<u32> {
    const SIO_AF_UNIX_GETPEERPID: u32 = 0x5800_0100;
    let (mut pid, mut size) = (0u32, 0u32);
    // SAFETY: writes four bytes to `pid`.
    let failed = unsafe {
        WSAIoctl(socket.as_raw_socket() as SOCKET, SIO_AF_UNIX_GETPEERPID, std::ptr::null(), 0, &raw mut pid as _, 4, &mut size, std::ptr::null_mut(), None)
    };
    if failed != 0 { Err(std::io::Error::last_os_error().into()) } else { Ok(pid) }
}

fn ask(control: &mut BufReader<UnixStream>, command: Value) -> Result<Value> {
    control.get_mut().write_all(format!("{command}\n").as_bytes())?;
    loop {
        let mut line = String::new();
        if control.read_line(&mut line)? == 0 {
            bail!("The engine closed the connection");
        }
        let mut answer: Value = serde_json::from_str(&line)?;
        if let Some(e) = answer.get("error") {
            bail!("The engine refused {}: {}", command["execute"], e["desc"]);
        }
        if answer.get("return").is_some() {
            return Ok(answer["return"].take());
        }
    }
}

enum Input {
    Key(u32, bool),
    Move(u32, u32),
    Button(u32, bool),
    Size(u32, u32),
    /// A size for a moment only.
    Nudge(u32, u32),
    /// Back to the size that was asked for, or else this one.
    Back(u32, u32),
}

/// Sends input in order, on a thread of its own, so that a slow VM never makes
/// the window slow. Ends with the `Screen`.
fn send(connection: Connection, queue: Receiver<Input>) {
    let call = |interface: &str, method: &str, body: &dyn Fn(&Proxy, &str) -> zbus::Result<()>| {
        block_on(Proxy::new(&connection, "org.qemu", CONSOLE, format!("org.qemu.Display1.{interface}"))).and_then(|p| body(&p, method))
    };
    let press = |down| if down { "Press" } else { "Release" };
    let size = |w: u32, h: u32| call("Console", "SetUIInfo", &|p, m| block_on(p.call_noreply(m, &(0u16, 0u16, 0i32, 0i32, w, h))));
    let (mut next, mut asked) = (None, None);
    while let Some(input) = next.take().or_else(|| queue.recv().ok()) {
        // A failure means that the VM has stopped, which `lost` tells.
        let _ = match input {
            Input::Key(code, down) => call("Keyboard", press(down), &|p, m| block_on(p.call_noreply(m, &(code,)))),
            Input::Button(button, down) => call("Mouse", press(down), &|p, m| block_on(p.call_noreply(m, &(button,)))),
            Input::Move(mut x, mut y) => {
                // Only the newest place matters.
                next = queue.try_iter().find(|n| if let Input::Move(a, b) = n { (x, y) = (*a, *b); false } else { true });
                call("Mouse", "SetAbsPosition", &|p, m| block_on(p.call_noreply(m, &(x, y))))
            }
            Input::Size(w, h) => {
                asked = Some((w, h));
                size(w, h)
            }
            Input::Nudge(w, h) => size(w, h),
            Input::Back(w, h) => {
                let (w, h) = asked.unwrap_or((w, h));
                size(w, h)
            }
        };
    }
}

/// A still desktop draws nothing, and the engine shares its first picture only
/// when something is drawn. A slightly smaller screen for a moment makes it.
fn wake(state: &Mutex<State>, input: &Sender<Input>) {
    let still = || state.lock().unwrap().next.as_ref().map(Texture::size);
    std::thread::sleep(Duration::from_secs(1));
    if let Some((w, h)) = still().filter(|&(_, h)| h > 200) {
        let _ = input.send(Input::Nudge(w, h - 2));
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(100));
            if still().is_none() {
                break;
            }
        }
        let _ = input.send(Input::Back(w, h));
    }
}

/// A plain arrow, for servers that leave it to us.
fn arrow() -> Pointer {
    const SIDE: usize = 20;
    let mut pixels = vec![0; SIDE * SIDE * 4];
    for y in 0..17 {
        // The right edge goes down and out, then back in to the stem.
        let end = if y < 12 { y } else { 16 - y };
        for x in 0..=end {
            let edge = x == 0 || x == end || y == 16;
            let at = (y * SIDE + x) * 4;
            pixels[at..at + 4].copy_from_slice(&if edge { [0, 0, 0, 255] } else { [255; 4] });
        }
    }
    Pointer { width: SIDE as u32, height: SIDE as u32, hot_x: 0, hot_y: 0, pixels, visible: true, changes: 0 }
}

fn to_remote(to: &Session, input: Input) {
    let small = |v: u32| v.min(u16::MAX.into()) as u16;
    match input {
        Input::Key(code, down) => to.key((code & 0x7f) as u16, code & 0x80 != 0, down),
        Input::Move(x, y) => to.mouse_move(small(x), small(y)),
        Input::Button(3 | 4, false) => {}
        Input::Button(3, true) => to.wheel(120, 0),
        Input::Button(4, true) => to.wheel(-120, 0),
        Input::Button(button, down) => {
            let button = match button {
                0 => Button::Left,
                1 => Button::Middle,
                2 => Button::Right,
                5 => Button::X1,
                _ => Button::X2,
            };
            to.mouse_button(button, down);
        }
        Input::Size(w, h) => to.resize(small(w), small(h)),
        Input::Nudge(..) | Input::Back(..) => {}
    }
}

pub struct Screen {
    state: Arc<Mutex<State>>,
    input: Sender<Input>,
    notify: Notify,
    end: End,
}

/// What is closed with the screen.
enum End {
    Vm(Connection),
    Remote(Option<Arc<Session>>),
}

impl Drop for Screen {
    fn drop(&mut self) {
        // The watching thread holds the connection too, so it is closed here.
        match &self.end {
            End::Vm(listener) => drop(block_on(listener.clone().close())),
            End::Remote(session) => session.iter().for_each(|s| s.close()),
        }
    }
}

impl Screen {
    /// Connects to a running engine through its control socket.
    pub fn connect(control: &Path, notify: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let control = UnixStream::connect(control).context("The VM is not running")?;
        control.set_read_timeout(Some(Duration::from_secs(10)))?;
        let engine = peer(&control)?;
        let mut control = BufReader::new(control);
        control.read_line(&mut String::new())?;
        ask(&mut control, json!({"execute": "qmp_capabilities"}))?;
        let (theirs, ours) = UnixStream::pair()?;
        let info = base64::prelude::BASE64_STANDARD.encode(for_engine(&theirs, engine)?);
        ask(&mut control, json!({"execute": "get-win32-socket", "arguments": {"info": info, "fdname": "screen"}}))?;
        ask(&mut control, json!({"execute": "add_client", "arguments": {"protocol": "@dbus-display", "fdname": "screen"}}))?;
        // The socket is private to the two processes, so no further login.
        let input = block_on(Builder::unix_stream(ours).p2p().auth_mechanism(AuthMechanism::Anonymous).build())?;

        let sink = Sink { state: Arc::default(), notify: Arc::new(notify) };
        let (theirs, ours) = UnixStream::pair()?;
        let info = for_engine(&theirs, engine)?;
        block_on(async { Proxy::new(&input, "org.qemu", CONSOLE, "org.qemu.Display1.Console").await?.call::<_, _, ()>("RegisterListener", &(info,)).await })?;
        let listener = Builder::unix_stream(ours)
            .p2p()
            .auth_mechanism(AuthMechanism::Anonymous)
            .serve_at(LISTENER, Copied(sink.clone()))
            .serve_at(LISTENER, Mapped(sink.clone()))
            .serve_at(LISTENER, Textured(sink.clone()));
        let listener = block_on(listener.build())?;
        let watched = listener.clone();
        let (state, notify) = (sink.state.clone(), sink.notify.clone());
        std::thread::spawn(move || {
            // Ends when the engine closes the connection.
            block_on(watched.closed());
            sink.change(|s| s.lost = true);
        });
        let (to_vm, queue) = channel();
        std::thread::spawn(move || send(input, queue));
        let (waiting, nudge) = (state.clone(), to_vm.clone());
        std::thread::spawn(move || wake(&waiting, &nudge));
        Ok(Screen { state, input: to_vm, notify, end: End::Vm(listener) })
    }

    /// For a remote desktop, whose events go into the second part.
    pub fn remote(notify: impl Fn() + Send + Sync + 'static) -> (Self, Sink) {
        let sink = Sink { state: Arc::default(), notify: Arc::new(notify) };
        (Screen { state: sink.state.clone(), input: channel().0, notify: sink.notify.clone(), end: End::Remote(None) }, sink)
    }

    /// The other half of `remote`: where keys and mouse go.
    pub fn with(mut self, session: Arc<Session>) -> Self {
        let (input, queue) = channel();
        let to = session.clone();
        std::thread::spawn(move || queue.iter().for_each(|i| to_remote(&to, i)));
        (self.input, self.end) = (input, End::Remote(Some(session)));
        self
    }

    /// Goes up with every change of the picture.
    pub fn changes(&self) -> u64 {
        self.state.lock().unwrap().changes
    }

    pub fn lost(&self) -> bool {
        self.state.lock().unwrap().lost
    }

    pub fn route(&self) -> &'static str {
        self.state.lock().unwrap().route
    }

    pub fn has_picture(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.texture.is_some() || s.shared.is_some() || s.copy.width > 0
    }

    /// The picture right now, opaque. None before the first one.
    pub fn picture(&self) -> Option<Picture> {
        let state = self.state.lock().unwrap();
        let mut picture = match &state.shared {
            _ if state.texture.is_some() => state.texture.as_ref()?.picture().ok()?,
            Some(s) => {
                let row = s.width as usize * 4;
                let mut pixels = Vec::with_capacity(row * s.height as usize);
                for y in 0..s.height as usize {
                    // SAFETY: `Shared::new` checked that every row is inside the
                    // view. The VM may be drawing meanwhile, which at worst
                    // shows half of the next picture for a moment.
                    pixels.extend_from_slice(unsafe {
                        std::slice::from_raw_parts((s.view as *const u8).add(s.offset + y * s.stride), row)
                    });
                }
                Picture { width: s.width, height: s.height, pixels }
            }
            None if state.copy.width > 0 => state.copy.clone(),
            None => return None,
        };
        drop(state);
        picture.pixels.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        Some(picture)
    }

    /// The picture on the graphics card and its size, if the window can take it there.
    pub fn shared(&self) -> Option<(Arc<gpui_renderer_d3d11::shared::SharedPicture>, (u32, u32))> {
        let state = self.state.lock().unwrap();
        let texture = state.texture.as_ref()?;
        Some((texture.shared()?, texture.size()))
    }

    /// The VM's pointer, if it is newer than `seen`.
    pub fn pointer(&self, seen: u64) -> Option<Pointer> {
        let state = self.state.lock().unwrap();
        (state.pointer.changes != seen).then(|| state.pointer.clone())
    }

    /// Asks for a redraw, for something else than the picture.
    pub fn redraw(&self) {
        (self.notify)();
    }

    /// A key by its position on the keyboard (PC scan code, 0x80 added for the
    /// extended ones), so the VM's own layout decides what it types.
    pub fn key(&self, code: u32, down: bool) {
        let _ = self.input.send(Input::Key(code, down));
    }

    /// Moves the mouse, in the VM's own pixels.
    pub fn move_to(&self, x: u32, y: u32) {
        let _ = self.input.send(Input::Move(x, y));
    }

    /// 0 left, 1 middle, 2 right, 3 wheel up, 4 wheel down, 5 back, 6 forward.
    pub fn button(&self, button: u32, down: bool) {
        let _ = self.input.send(Input::Button(button, down));
    }

    /// Asks the VM to use this screen size.
    pub fn resize(&self, width: u32, height: u32) {
        let _ = self.input.send(Input::Size(width, height));
    }
}
