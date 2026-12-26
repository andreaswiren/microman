//! Keyboard and mouse pointer for a live VM screen.
//!
//! While a VM has the keyboard, a Windows keyboard hook passes on the position
//! of each key, so the VM's own layout decides what it types and keys such as
//! the Windows key and Alt+Tab reach the VM. The hook exists only during that
//! time, acts only while our window is in front, and nothing is stored.

use std::{
    ffi::c_void,
    sync::{Arc, Mutex, atomic::{AtomicIsize, Ordering}},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::*,
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

use crate::screen::{Pointer, Screen};

// ---- keyboard

const CTRL: u32 = 0x1d;
const ALT: u32 = 0x38;
const ENTER: u32 = 0x1c;

/// Which keys the VM believes are down.
#[derive(Default)]
struct Keys {
    down: Vec<u32>,
    /// Ctrl and Alt are being pressed with nothing else.
    leaving: bool,
}

#[derive(Debug, PartialEq)]
enum Act {
    /// Windows gets the key as usual.
    Pass,
    /// Nobody gets it.
    Drop,
    Send(u32, bool),
    /// Ctrl+Alt was pressed and let go: the keyboard goes back to Windows.
    Leave,
    /// Ctrl+Alt+Enter: into fullscreen or out of it.
    Full,
}

/// The engine's number for a key: its scan code, plus 0x80 for extended keys.
fn code(vk: u16, scan: u32, extended: bool) -> Option<u32> {
    Some(match vk {
        VK_PAUSE => 0xc6,
        VK_NUMLOCK => 0x45,
        VK_RSHIFT => 0x36, // Windows calls it extended. Keyboards do not.
        // Windows adds a made-up Ctrl in front of AltGr. The VM must not see it.
        VK_LCONTROL if scan == 0x21d => return None,
        _ => match scan & 0x7f {
            0 => return None,
            scan => scan | if extended { 0x80 } else { 0 },
        },
    })
}

impl Keys {
    fn press(&mut self, code: Option<u32>, down: bool) -> Act {
        let Some(code) = code else { return Act::Drop };
        if down && code == ENTER && self.down.len() == 2 && self.down.iter().all(|&k| k == CTRL || k == ALT) {
            return Act::Full;
        }
        if down {
            self.leaving = (code == CTRL || code == ALT) && self.down.iter().all(|&k| k == CTRL || k == ALT);
            if !self.down.contains(&code) {
                self.down.push(code);
            }
            return Act::Send(code, true);
        }
        // A key that went down before the VM had the keyboard goes up in Windows.
        let Some(at) = self.down.iter().position(|&k| k == code) else { return Act::Pass };
        if self.leaving && self.down.len() == 2 {
            return Act::Leave;
        }
        self.leaving = false;
        self.down.remove(at);
        Act::Send(code, false)
    }
}

struct Holder {
    screen: Arc<Screen>,
    window: isize,
    keys: Keys,
    thread: u32,
}

static HOLDER: Mutex<Option<Holder>> = Mutex::new(None);

/// Hears when the keyboard goes into or out of a VM.
static CHANGES: Mutex<Option<futures::channel::mpsc::UnboundedSender<()>>> = Mutex::new(None);

pub fn tell(who: futures::channel::mpsc::UnboundedSender<()>) {
    *CHANGES.lock().unwrap() = Some(who);
}

/// Hears Ctrl+Alt+Enter pressed in a VM.
static FULL: Mutex<Option<futures::channel::mpsc::UnboundedSender<()>>> = Mutex::new(None);

pub fn tell_full(who: futures::channel::mpsc::UnboundedSender<()>) {
    *FULL.lock().unwrap() = Some(who);
}

fn changed() {
    if let Some(who) = &*CHANGES.lock().unwrap() {
        let _ = who.unbounded_send(());
    }
}

/// Gives the keyboard to a VM shown in `window`.
pub fn capture(window: isize, screen: Arc<Screen>) {
    if has_keyboard(&screen) {
        return;
    }
    release();
    // A thread of its own: Windows waits for the hook at every key press, so
    // it must answer at once however busy the window is.
    std::thread::spawn(move || unsafe {
        // SAFETY: standard hook and message loop. The hook is removed by the
        // thread that made it.
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), GetModuleHandleW(std::ptr::null()), 0);
        if hook.is_null() {
            return;
        }
        let mut message: MSG = std::mem::zeroed();
        // Makes the message queue, so that `release` can reach this thread.
        PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
        let thread = GetCurrentThreadId();
        let old = HOLDER.lock().unwrap().replace(Holder { screen, window, keys: Keys::default(), thread });
        old.inspect(let_go);
        changed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {}
        UnhookWindowsHookEx(hook);
    });
}

/// Gives the keyboard back to Windows.
pub fn release() {
    let holder = HOLDER.lock().unwrap().take();
    if let Some(h) = &holder {
        let_go(h);
        changed();
    }
}

/// Lets go of every key in the VM and ends the hook.
fn let_go(holder: &Holder) {
    for &key in &holder.keys.down {
        holder.screen.key(key, false);
    }
    // SAFETY: the thread runs until it gets this message.
    unsafe { PostThreadMessageW(holder.thread, WM_QUIT, 0, 0) };
    holder.screen.redraw();
}

pub fn has_keyboard(screen: &Arc<Screen>) -> bool {
    HOLDER.lock().unwrap().as_ref().is_some_and(|h| Arc::ptr_eq(&h.screen, screen))
}

unsafe extern "system" fn on_key(what: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if what == HC_ACTION as i32 {
        // SAFETY: Windows passes this structure for this code.
        let key = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        let act = {
            let mut holder = HOLDER.lock().unwrap();
            match holder.as_mut() {
                // SAFETY: no arguments.
                Some(h) if unsafe { GetForegroundWindow() } as isize == h.window => {
                    let vk = key.vkCode as u16;
                    let scan = match key.scanCode {
                        // Made by a program, such as the on-screen keyboard.
                        0 => unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) },
                        scan => scan,
                    };
                    let act = h.keys.press(code(vk, scan, key.flags & LLKHF_EXTENDED != 0), key.flags & LLKHF_UP == 0);
                    if let Act::Send(code, down) = act {
                        h.screen.key(code, down);
                    }
                    act
                }
                Some(_) => Act::Leave,
                None => Act::Pass,
            }
        };
        match act {
            Act::Pass => {}
            Act::Leave => release(),
            Act::Full => {
                // The window it moves to takes the keyboard again.
                release();
                if let Some(who) = &*FULL.lock().unwrap() {
                    let _ = who.unbounded_send(());
                }
                return 1;
            }
            Act::Send(..) | Act::Drop => return 1,
        }
    }
    // SAFETY: the arguments Windows gave us.
    unsafe { CallNextHookEx(std::ptr::null_mut(), what, w, l) }
}

// ---- pointer

/// The pointer over a live screen; 0 is Windows' own arrow.
static POINTER: AtomicIsize = AtomicIsize::new(0);
/// Pointer value for "none".
const HIDDEN: isize = -1;

/// Lets a window show the VM's pointer. Can be called again for the same window.
pub fn attach(window: isize) {
    // SAFETY: called on the window's own thread. The procedure lives as long as the program.
    unsafe { SetWindowSubclass(window as HWND, Some(on_message), 1, 0) };
}

unsafe extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    if message == WM_SETCURSOR && (l & 0xffff) as u32 == HTCLIENT {
        let pointer = POINTER.load(Ordering::Relaxed);
        if pointer != 0 {
            show(pointer);
            return 1;
        }
    }
    // Another program is in front now, so nothing goes to the VM any more.
    if message == WM_ACTIVATE && (w & 0xffff) as u32 == WA_INACTIVE {
        release();
    }
    // SAFETY: the arguments Windows gave us.
    unsafe { DefSubclassProc(window, message, w, l) }
}

fn show(pointer: isize) {
    // SAFETY: a pointer made by `Shape`, or none.
    unsafe { SetCursor(if pointer == HIDDEN { std::ptr::null_mut() } else { pointer as HCURSOR }) };
}

/// A Windows pointer that looks like the VM's.
pub struct Shape(isize);

impl Shape {
    pub fn new(pointer: &Pointer) -> Option<Self> {
        if !pointer.visible {
            return Some(Shape(HIDDEN));
        }
        let (w, h) = (pointer.width as i32, pointer.height as i32);
        // SAFETY: the bitmap has exactly `w * h * 4` bytes, which `Pointer`
        // guarantees for `pixels` too. Windows copies both bitmaps.
        unsafe {
            let mut about: BITMAPINFO = std::mem::zeroed();
            about.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // First row at the top.
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let color = CreateDIBSection(std::ptr::null_mut(), &about, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if color.is_null() {
                return None;
            }
            let out = std::slice::from_raw_parts_mut(bits as *mut u8, pointer.pixels.len());
            for (to, from) in out.chunks_exact_mut(4).zip(pointer.pixels.chunks_exact(4)) {
                // Linux has already multiplied the colours by the opacity.
                let alpha = from[3] as u32;
                for i in 0..3 {
                    to[i] = (from[i] as u32 * 255).checked_div(alpha).unwrap_or(0).min(255) as u8;
                }
                to[3] = from[3];
            }
            let mask = CreateBitmap(w, h, 1, 1, std::ptr::null());
            let icon = ICONINFO { fIcon: 0, xHotspot: pointer.hot_x, yHotspot: pointer.hot_y, hbmMask: mask, hbmColor: color };
            let made = CreateIconIndirect(&icon);
            DeleteObject(mask);
            DeleteObject(color);
            (!made.is_null()).then_some(Shape(made as isize))
        }
    }
}

impl Drop for Shape {
    fn drop(&mut self) {
        if self.0 != HIDDEN {
            let _ = POINTER.compare_exchange(self.0, 0, Ordering::Relaxed, Ordering::Relaxed);
            // SAFETY: made by `new`, and no longer shown.
            unsafe { DestroyIcon(self.0 as HICON) };
        }
    }
}

/// The pointer to use from now on. None is Windows' own.
pub fn point(shape: Option<&Shape>) {
    let new = shape.map_or(0, |s| s.0);
    if POINTER.swap(new, Ordering::Relaxed) != new && new != 0 {
        show(new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_by_position() {
        // Å, Ä, Ö on a Swedish keyboard are the keys [ ' ; on a US one.
        for (vk, scan) in [(VK_OEM_6, 0x1a), (VK_OEM_7, 0x28), (VK_OEM_3, 0x27)] {
            assert_eq!(code(vk, scan, false), Some(scan));
        }
        assert_eq!(code(VK_RMENU, 0x38, true), Some(0xb8)); // AltGr
        assert_eq!(code(VK_LCONTROL, 0x21d, false), None); // Its made-up Ctrl
        assert_eq!(code(VK_LCONTROL, 0x1d, false), Some(0x1d));
        assert_eq!(code(VK_OEM_102, 0x56, false), Some(0x56)); // < > |
        assert_eq!(code(VK_LWIN, 0x5b, true), Some(0xdb));
        assert_eq!(code(VK_DELETE, 0x53, true), Some(0xd3));
        assert_eq!(code(VK_RSHIFT, 0x36, true), Some(0x36));
        assert_eq!(code(VK_PAUSE, 0x45, false), Some(0xc6));
        assert_eq!(code(VK_NUMLOCK, 0x45, true), Some(0x45));
    }

    #[test]
    fn altgr_reaches_the_vm_alone() {
        let mut keys = Keys::default();
        assert_eq!(keys.press(code(VK_LCONTROL, 0x21d, false), true), Act::Drop);
        assert_eq!(keys.press(Some(0xb8), true), Act::Send(0xb8, true));
        assert_eq!(keys.press(Some(3), true), Act::Send(3, true)); // AltGr+2 is @
        assert_eq!(keys.press(Some(3), false), Act::Send(3, false));
        assert_eq!(keys.press(code(VK_LCONTROL, 0x21d, false), false), Act::Drop);
        assert_eq!(keys.press(Some(0xb8), false), Act::Send(0xb8, false));
        assert!(keys.down.is_empty());
    }

    #[test]
    fn ctrl_alt_enter_is_fullscreen() {
        let mut keys = Keys::default();
        assert_eq!(keys.press(Some(ENTER), true), Act::Send(ENTER, true));
        keys.press(Some(ENTER), false);
        keys.press(Some(CTRL), true);
        assert_eq!(keys.press(Some(ENTER), true), Act::Send(ENTER, true));
        keys.press(Some(ENTER), false);
        keys.press(Some(ALT), true);
        assert_eq!(keys.press(Some(ENTER), true), Act::Full);
    }

    #[test]
    fn ctrl_alt_leaves_but_ctrl_alt_t_does_not() {
        let mut keys = Keys::default();
        keys.press(Some(CTRL), true);
        keys.press(Some(ALT), true);
        assert_eq!(keys.press(Some(ALT), true), Act::Send(ALT, true)); // Repeated while held
        assert_eq!(keys.press(Some(CTRL), false), Act::Leave);

        let mut keys = Keys::default();
        for key in [CTRL, ALT, 0x14] {
            keys.press(Some(key), true);
        }
        for key in [0x14, ALT, CTRL] {
            assert_eq!(keys.press(Some(key), false), Act::Send(key, false));
        }
        // Ctrl or Alt alone stays in the VM.
        keys.press(Some(ALT), true);
        assert_eq!(keys.press(Some(ALT), false), Act::Send(ALT, false));
    }

    #[test]
    fn a_key_held_from_before_goes_up_in_windows() {
        assert_eq!(Keys::default().press(Some(0x1e), false), Act::Pass);
    }
}
