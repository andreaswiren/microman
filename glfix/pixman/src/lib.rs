//! Stands in front of the engine's libpixman-1-0.dll and changes one thing.
//!
//! The engine collects what has changed on the screen as a set of rectangles
//! and hands the picture to the viewer once for each. It may do that only once
//! at a time, so two rectangles freeze the VM's screen for good. That happens
//! when the screen changes to another shape twice in a moment. Here the set
//! always becomes the one rectangle around all of it, which only means that a
//! little more is drawn again. Nothing else in the engine uses this function.

use std::{
    ffi::{CStr, c_char, c_void},
    sync::OnceLock,
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rectangle {
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
}

/// `pixman_region32_t`. It starts with the rectangle around everything.
#[repr(C)]
pub struct Region {
    around: Rectangle,
    parts: *mut c_void,
}

struct Pixman {
    union: extern "C" fn(*mut Region, *const Region, *const Region) -> i32,
    count: extern "C" fn(*const Region) -> i32,
    reset: extern "C" fn(*mut Region, *const Rectangle),
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
}

fn real(name: &CStr) -> *const c_void {
    let file: Vec<u16> = "pixman_real.dll\0".encode_utf16().collect();
    // SAFETY: both names end with a zero. The library is already loaded,
    // because this one forwards to it.
    let found = unsafe { GetProcAddress(LoadLibraryW(file.as_ptr()), name.as_ptr()) };
    assert!(!found.is_null(), "{name:?} is missing from pixman");
    found
}

/// # Safety
/// As for pixman's own function: three valid regions.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pixman_region32_union(to: *mut Region, a: *const Region, b: *const Region) -> i32 {
    static REAL: OnceLock<Pixman> = OnceLock::new();
    // SAFETY: the types are the ones pixman.h declares for these names.
    let pixman = REAL.get_or_init(|| unsafe {
        Pixman {
            union: std::mem::transmute(real(c"pixman_region32_union")),
            count: std::mem::transmute(real(c"pixman_region32_n_rects")),
            reset: std::mem::transmute(real(c"pixman_region32_reset")),
        }
    });
    let done = (pixman.union)(to, a, b);
    if done != 0 && (pixman.count)(to) > 1 {
        // SAFETY: `to` is valid. The copy is needed because it is replaced.
        let around = unsafe { (*to).around };
        (pixman.reset)(to, &around);
    }
    done
}
