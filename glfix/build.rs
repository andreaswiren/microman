//! Forwards every function of ANGLE's library except the three in lib.rs.
//! ANGLE_EXPORTS is a text file with one function name per line.
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-env-changed=ANGLE_EXPORTS");
    let list = env::var("ANGLE_EXPORTS").expect("ANGLE_EXPORTS is not set");
    println!("cargo:rerun-if-changed={list}");
    for name in fs::read_to_string(list).unwrap().lines() {
        if !["glClientWaitSync", "glReadPixels", "EGL_GetProcAddress"].contains(&name) {
            println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=libGLESv2_angle.{name}");
        }
    }
}
