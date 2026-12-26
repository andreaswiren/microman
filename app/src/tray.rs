//! The tray icon, starting with Windows, and there being only one of us.
//!
//! A hidden window on a thread of its own owns the icon. It also hears when
//! Windows locks, and when the app is started a second time.

use std::{ffi::OsStr, os::windows::ffi::OsStrExt as _, ptr::null_mut, sync::OnceLock};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use sha2::{Digest as _, Sha256};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Registry::*, RemoteDesktop::*, Threading::*},
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        Shell::*,
        WindowsAndMessaging::*,
    },
};

use crate::brand;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Show,
    /// The main window was minimised.
    Minimized,
    LockAll,
    WindowsLocked,
    Quit,
}

/// Started by Windows, so nothing opens on the screen.
pub const QUIET: &str = "--tray";
/// Followed by the number of the program to wait for: the version before this one.
pub const AFTER: &str = "--after";

const FROM_ICON: u32 = WM_APP + 1;
const SHOW: u32 = WM_APP + 2;
const OPEN: usize = 1;
const LOCK: usize = 2;
const QUIT: usize = 3;

static EVENTS: OnceLock<UnboundedSender<Event>> = OnceLock::new();

fn send(event: Event) {
    EVENTS.get().map(|e| e.unbounded_send(event));
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Different for each settings folder, so a test never meets the real app.
fn own_name() -> String {
    let folder = crate::settings::data_folder().to_string_lossy().to_lowercase();
    let sum: String = Sha256::digest(folder)[..6].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{sum}", brand::ID)
}

/// False when the app already runs for this Windows user. That one then shows itself.
pub fn only_one() -> bool {
    let name = wide(own_name());
    // SAFETY: the names end with a zero. The mutex is kept until the program ends.
    unsafe {
        for _ in 0..50 {
            let mutex = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return true;
            }
            CloseHandle(mutex);
            let window = FindWindowW(name.as_ptr(), std::ptr::null());
            if !window.is_null() {
                AllowSetForegroundWindow(ASFW_ANY);
                // Fails if it is just ending. Then this one takes over.
                if PostMessageW(window, SHOW, 0, 0) != 0 {
                    return false;
                }
            }
            // Just started, or just ending.
            Sleep(100);
        }
    }
    false
}

/// Waits until the version before this one has ended.
pub fn wait_for(process: u32) {
    // SAFETY: the handle is checked and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, process);
        if !handle.is_null() {
            WaitForSingleObject(handle, 30_000);
            CloseHandle(handle);
        }
    }
}

/// Listens to Windows. The icon is there only with `icon`.
pub fn start(icon: bool) -> UnboundedReceiver<Event> {
    let (tell, events) = unbounded();
    let _ = EVENTS.set(tell);
    std::thread::spawn(move || unsafe {
        // SAFETY: an ordinary window and message loop, all on this thread.
        let (name, module) = (wide(own_name()), GetModuleHandleW(std::ptr::null()));
        let class = WNDCLASSW { lpfnWndProc: Some(on_message), hInstance: module, lpszClassName: name.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&class);
        // Not a message-only window: those do not hear that the taskbar was restarted.
        let window = CreateWindowExW(0, name.as_ptr(), name.as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), module, std::ptr::null());
        if window.is_null() {
            return;
        }
        WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION);
        show_icon(icon);
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
    });
    events
}

/// Our hidden window. None if it does not exist yet.
fn window() -> Option<HWND> {
    let name = wide(own_name());
    // SAFETY: the name ends with a zero.
    Some(unsafe { FindWindowW(name.as_ptr(), std::ptr::null()) }).filter(|w| !w.is_null())
}

/// Shows or removes the icon.
pub fn show_icon(on: bool) {
    let Some(window) = window() else { return };
    // SAFETY: the structure is filled in as Windows asks, and copied by the call.
    unsafe {
        let mut about: NOTIFYICONDATAW = std::mem::zeroed();
        about.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        (about.hWnd, about.uID) = (window, 1);
        if !on {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            Shell_NotifyIconW(NIM_DELETE, &about);
            return;
        }
        SetWindowLongPtrW(window, GWLP_USERDATA, 1);
        about.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        about.uCallbackMessage = FROM_ICON;
        let side = GetSystemMetrics(SM_CXSMICON);
        about.hIcon = LoadImageW(GetModuleHandleW(std::ptr::null()), 1 as _, IMAGE_ICON, side, side, LR_SHARED) as HICON;
        for (to, from) in about.szTip.iter_mut().zip(wide(brand::NAME)) {
            *to = from;
        }
        if Shell_NotifyIconW(NIM_ADD, &about) == 0 {
            Shell_NotifyIconW(NIM_MODIFY, &about);
        }
    }
}

unsafe extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    static TASKBAR: OnceLock<u32> = OnceLock::new();
    // SAFETY: the name ends with a zero.
    let taskbar = *TASKBAR.get_or_init(|| unsafe { RegisterWindowMessageW(windows_sys::core::w!("TaskbarCreated")) });
    match message {
        SHOW => send(Event::Show),
        FROM_ICON => match l as u32 {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => send(Event::Show),
            WM_RBUTTONUP => menu(window),
            _ => {}
        },
        WM_WTSSESSION_CHANGE if matches!(w as u32, WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT) => {
            send(Event::WindowsLocked)
        }
        // Explorer was restarted, and forgot every icon.
        // SAFETY: our own window.
        m if m == taskbar && unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } == 1 => show_icon(true),
        // SAFETY: the arguments Windows gave us.
        _ => return unsafe { DefWindowProcW(window, message, w, l) },
    }
    0
}

fn menu(window: HWND) {
    // SAFETY: the menu is made, shown and destroyed here, on the window's thread.
    unsafe {
        let menu = CreatePopupMenu();
        let open = wide(concat!("Open ", env!("BRAND_NAME")));
        AppendMenuW(menu, MF_STRING, OPEN, open.as_ptr());
        AppendMenuW(menu, MF_STRING, LOCK, windows_sys::core::w!("Lock all VMs"));
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, QUIT, windows_sys::core::w!("Quit"));
        SetMenuDefaultItem(menu, OPEN as u32, 0);
        let mut at = POINT::default();
        GetCursorPos(&mut at);
        // Without this the menu stays when the user clicks somewhere else.
        SetForegroundWindow(window);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, 0, window, std::ptr::null());
        DestroyMenu(menu);
        match chosen as usize {
            OPEN => send(Event::Show),
            LOCK => send(Event::LockAll),
            QUIT => send(Event::Quit),
            _ => {}
        }
    }
}

// ---- the main window

/// Tells when this window is minimised.
pub fn follow(window: isize) {
    // SAFETY: called on the window's own thread. The procedure lives as long as the program.
    unsafe { SetWindowSubclass(window as HWND, Some(on_main), 2, 0) };
}

unsafe extern "system" fn on_main(window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    if message == WM_SIZE && w as u32 == SIZE_MINIMIZED {
        send(Event::Minimized);
    }
    // SAFETY: the arguments Windows gave us.
    unsafe { DefSubclassProc(window, message, w, l) }
}

pub fn hide(window: isize) {
    // SAFETY: a window that no longer exists is refused by Windows.
    unsafe { ShowWindow(window as HWND, SW_HIDE) };
}

pub fn show(window: isize) {
    let window = window as HWND;
    // SAFETY: as above. A maximised window comes back maximised.
    unsafe {
        ShowWindow(window, if IsIconic(window) != 0 { SW_RESTORE } else { SW_SHOW });
        // A test must not take the keyboard from the user.
        if !cfg!(feature = "driver") {
            SetForegroundWindow(window);
        }
    }
}

/// Minutes since someone last used the keyboard or mouse of this PC.
pub fn idle_minutes() -> u32 {
    let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: the structure is ours. The clock starts over after 49 days, hence wrapping_sub.
    unsafe {
        if GetLastInputInfo(&mut last) == 0 {
            return 0;
        }
        windows_sys::Win32::System::SystemInformation::GetTickCount().wrapping_sub(last.dwTime) / 60_000
    }
}

// ---- Windows being shut down

static LAST: OnceLock<(Vec<u16>, Box<dyn Fn() + Send + Sync>)> = OnceLock::new();

/// Calls `f` before Windows ends this program, and shows `why` it has to wait.
/// Does not return.
pub fn when_windows_ends(why: &str, f: impl Fn() + Send + Sync + 'static) {
    let _ = LAST.set((wide(why), Box::new(f)));
    // SAFETY: an ordinary hidden window and message loop on this thread.
    unsafe {
        let (name, module) = (wide(format!("{}-vm", brand::ID)), GetModuleHandleW(std::ptr::null()));
        let class = WNDCLASSW { lpfnWndProc: Some(on_end), hInstance: module, lpszClassName: name.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&class);
        // After most programs: 0x280 is the usual place, higher goes first.
        SetProcessShutdownParameters(0x200, 0);
        CreateWindowExW(0, name.as_ptr(), name.as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), module, std::ptr::null());
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn on_end(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    use windows_sys::Win32::System::Shutdown::ShutdownBlockReasonCreate;
    match (message, LAST.get()) {
        (WM_QUERYENDSESSION, Some((why, _))) => {
            // SAFETY: our own window, and a text that ends with a zero.
            unsafe { ShutdownBlockReasonCreate(window, why.as_ptr()) };
            1
        }
        (WM_ENDSESSION, Some((_, f))) if w != 0 => {
            f();
            0
        }
        // SAFETY: the arguments Windows gave us.
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

// ---- starting with Windows

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager and Windows' own settings keep what the user turned off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Startup {
    Off,
    On,
    /// We asked for it, but the user turned it off in Windows.
    TurnedOff,
}

/// The real app has its name there. One with its own settings folder has another.
fn entry() -> String {
    if std::env::var_os("MICROMAN_DATA").is_some() { own_name() } else { brand::ID.into() }
}

fn command() -> std::io::Result<String> {
    Ok(format!("\"{}\" {QUIET}", std::env::current_exe()?.display()))
}

fn read(key: &str, name: &str, kind: u32) -> Option<Vec<u8>> {
    let (key, name) = (wide(key), wide(name));
    let mut data = vec![0u8; 4096];
    let mut size = data.len() as u32;
    // SAFETY: the names end with a zero, and `size` is the length of `data`.
    let result = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), kind, null_mut(), data.as_mut_ptr().cast(), &mut size)
    };
    data.truncate(size as usize);
    (result == ERROR_SUCCESS).then_some(data)
}

pub fn startup() -> Startup {
    if read(RUN, &entry(), RRF_RT_REG_SZ).is_none() {
        return Startup::Off;
    }
    // Odd first byte: turned off.
    match read(APPROVED, &entry(), RRF_RT_REG_BINARY) {
        Some(b) if b.first().is_some_and(|b| b & 1 == 1) => Startup::TurnedOff,
        _ => Startup::On,
    }
}

pub fn set_startup(on: bool) -> std::io::Result<()> {
    let (key, name) = (wide(RUN), wide(entry()));
    // SAFETY: the names end with a zero, and the length is that of the data.
    let result = unsafe {
        if on {
            let command = wide(command()?);
            RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, command.as_ptr().cast(), command.len() as u32 * 2)
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) {
                ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
                other => other,
            }
        }
    };
    if result == ERROR_SUCCESS { Ok(()) } else { Err(std::io::Error::from_raw_os_error(result as i32)) }
}

/// For the uninstaller: Windows must not start what is gone. Another copy of the
/// program may be the one that starts, and keeps its entry.
pub const FORGET: &str = "--forget-startup";
pub fn forget_startup() {
    let ours = command().map(|c| wide(c).iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<_>>());
    if ours.is_ok_and(|ours| read(RUN, &entry(), RRF_RT_REG_SZ).is_some_and(|now| now.eq_ignore_ascii_case(&ours))) {
        let _ = set_startup(false);
    }
}

/// The exe may have been moved since. Windows would then start nothing.
pub fn mend_startup() {
    let Some(now) = read(RUN, &entry(), RRF_RT_REG_SZ) else { return };
    let now: Vec<u16> = now.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    if command().is_ok_and(|c| wide(c) != now) {
        let _ = set_startup(true);
    }
}
