//! Stands in front of ANGLE's libGLESv2.dll and changes two things.
//!
//! 1. The engine asks "is this finished?" without asking for the work to be sent
//! to the graphics card. On Direct3D the answer then takes about 360 ms instead
//! of 1 ms, and the VM's screen crawls. Here the request to send it is added.
//!
//! 2. When the VM changes its screen size while the engine still waits for a
//! viewer, the engine reads from its own framebuffer before anything is attached
//! to it. The error that leaves behind is then blamed on the VM's next command,
//! and the VM's desktop loses its graphics for good: a black screen until it is
//! restarted. There is nothing to read, so here that read does nothing.
//!
//! Every other function is forwarded by Windows itself (see build.rs).

#![allow(non_snake_case)] // The file name is ANGLE's.

use std::{
    ffi::{CStr, c_char, c_void},
    sync::OnceLock,
};

const FLUSH: u32 = 1; // GL_SYNC_FLUSH_COMMANDS_BIT

type Wait = extern "system" fn(*mut c_void, u32, u64) -> u32;
type Read = extern "system" fn(i32, i32, i32, i32, u32, u32, *mut c_void);
type Get = extern "system" fn(u32, *mut i32);
type GetAttachment = extern "system" fn(u32, u32, u32, *mut i32);
type Lookup = extern "system" fn(*const c_char) -> *const c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
}

fn real(name: &CStr) -> *const c_void {
    let file: Vec<u16> = "libGLESv2_angle.dll\0".encode_utf16().collect();
    // SAFETY: both names end with a zero. The library is already loaded,
    // because this one forwards to it.
    let found = unsafe { GetProcAddress(LoadLibraryW(file.as_ptr()), name.as_ptr()) };
    assert!(!found.is_null(), "{name:?} is missing from ANGLE");
    found
}

#[unsafe(no_mangle)]
pub extern "system" fn glClientWaitSync(sync: *mut c_void, flags: u32, timeout: u64) -> u32 {
    static REAL: OnceLock<Wait> = OnceLock::new();
    // SAFETY: the type is the one OpenGL ES 3.0 defines for this name.
    REAL.get_or_init(|| unsafe { std::mem::transmute(real(c"glClientWaitSync")) })(sync, flags | FLUSH, timeout)
}

/// True if a framebuffer of the program's own is being read and it is empty. The
/// VM's reads always attach a texture first, so they are never skipped.
fn nothing_attached() -> bool {
    const READ_FRAMEBUFFER: u32 = 0x8CA8;
    const READ_FRAMEBUFFER_BINDING: u32 = 0x8CAA;
    const COLOR_ATTACHMENT0: u32 = 0x8CE0;
    const ATTACHMENT_OBJECT_TYPE: u32 = 0x8CD0;
    static GET: OnceLock<(Get, GetAttachment)> = OnceLock::new();
    // SAFETY: the types are the ones OpenGL ES 3.0 defines for these names.
    let (get, attachment) = GET.get_or_init(|| unsafe {
        (std::mem::transmute(real(c"glGetIntegerv")), std::mem::transmute(real(c"glGetFramebufferAttachmentParameteriv")))
    });
    let (mut bound, mut kind) = (0, 1);
    get(READ_FRAMEBUFFER_BINDING, &mut bound);
    if bound != 0 {
        attachment(READ_FRAMEBUFFER, COLOR_ATTACHMENT0, ATTACHMENT_OBJECT_TYPE, &mut kind);
    }
    kind == 0
}

#[unsafe(no_mangle)]
pub extern "system" fn glReadPixels(x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, to: *mut c_void) {
    static REAL: OnceLock<Read> = OnceLock::new();
    if !nothing_attached() {
        // SAFETY: the type is the one OpenGL ES 2.0 defines for this name.
        REAL.get_or_init(|| unsafe { std::mem::transmute(real(c"glReadPixels")) })(x, y, w, h, format, kind, to)
    }
}

/// Programs also look functions up by name.
#[unsafe(no_mangle)]
pub extern "system" fn EGL_GetProcAddress(name: *const c_char) -> *const c_void {
    static REAL: OnceLock<Lookup> = OnceLock::new();
    if !name.is_null() {
        // SAFETY: EGL requires a string that ends with a zero.
        match unsafe { CStr::from_ptr(name) }.to_bytes() {
            b"glClientWaitSync" => return glClientWaitSync as *const c_void,
            b"glReadPixels" => return glReadPixels as *const c_void,
            _ => (),
        }
    }
    // SAFETY: the type is the one ANGLE defines for this name.
    REAL.get_or_init(|| unsafe { std::mem::transmute(real(c"EGL_GetProcAddress")) })(name)
}
