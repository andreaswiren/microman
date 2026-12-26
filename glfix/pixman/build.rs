//! Forwards every function of the engine's pixman library except the one in
//! lib.rs. PIXMAN_EXPORTS is a text file with one function name per line.
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-env-changed=PIXMAN_EXPORTS");
    let list = env::var("PIXMAN_EXPORTS").expect("PIXMAN_EXPORTS is not set");
    println!("cargo:rerun-if-changed={list}");
    for name in fs::read_to_string(list).unwrap().lines() {
        if name != "pixman_region32_union" {
            println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=pixman_real.{name}");
        }
    }
}
