//! Puts the brand (brand/README.md) into the program.

use std::{env, fs, path::PathBuf};

use image::{ExtendedColorType, codecs::ico::{IcoEncoder, IcoFrame}, imageops::FilterType};

/// What Alpine's installation system gets on top, so that it makes our systems
/// (image/live). image/build.py does the same.
fn overlay(out: &std::path::Path) {
    let image = PathBuf::from("../image");
    let gz = flate2::write::GzEncoder::new(fs::File::create(out.join("overlay.tar.gz")).unwrap(), flate2::Compression::best());
    let mut tar = tar::Builder::new(gz);
    let header = |size: usize, mode: u32| {
        let mut h = tar::Header::new_gnu();
        h.set_size(size as u64);
        h.set_mode(mode);
        h
    };
    tar.append_data(&mut header(0, 0o644), "etc/.default_boot_services", &[][..]).unwrap();
    let mut link = header(0, 0o777);
    link.set_entry_type(tar::EntryType::Symlink);
    tar.append_link(&mut link, "etc/runlevels/default/local", "/etc/init.d/local").unwrap();
    for (top, under) in [("live", ""), ("alpine", "usr/share/microman/alpine/"), ("debian", "usr/share/microman/debian/"), ("arch", "usr/share/microman/arch/"), ("wayland", "usr/share/microman/wayland/"), ("cosmic", "usr/share/microman/cosmic/"), ("ubuntu", "usr/share/microman/ubuntu/"), ("files", "usr/share/microman/files/")] {
        println!("cargo:rerun-if-changed={}", image.join(top).display());
        let mut todo = vec![image.join(top)];
        while let Some(folder) = todo.pop() {
            let mut all: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().path()).collect();
            all.sort();
            for path in all {
                if path.is_dir() {
                    if path.file_name().is_some_and(|n| n != "__pycache__") {
                        todo.push(path);
                    }
                    continue;
                }
                let inside = path.strip_prefix(image.join(top)).unwrap().to_string_lossy().replace('\\', "/");
                let mut bytes = fs::read(&path).unwrap();
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    bytes = text.replace("\r\n", "\n").into_bytes();
                }
                tar.append_data(&mut header(bytes.len(), 0o755), format!("{under}{inside}"), &bytes[..]).unwrap();
            }
        }
    }
    tar.into_inner().unwrap().finish().unwrap();
}

fn main() {
    println!("cargo:rerun-if-env-changed=MICROMAN_BRAND");
    let folder = env::var_os("MICROMAN_BRAND").map_or_else(|| PathBuf::from("brand"), PathBuf::from);
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    overlay(&out);
    for file in ["brand.json", "icon.png", "logo.png"] {
        println!("cargo:rerun-if-changed={}", folder.join(file).display());
    }
    let text = fs::read_to_string(folder.join("brand.json")).unwrap_or_else(|e| panic!("{}: {e}", folder.join("brand.json").display()));
    let brand: serde_json::Value = serde_json::from_str(&text).expect("brand.json is not valid JSON");
    let get = |key: &str| brand[key].as_str().unwrap_or_else(|| panic!("brand.json: \"{key}\" is missing")).trim().to_owned();

    let (name, id, publisher, releases) = (get("name"), get("id"), get("publisher"), get("releases"));
    // The name is also the name of a folder.
    assert!(
        !name.is_empty() && name.chars().count() <= 40 && !name.ends_with('.') && !name.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)),
        "brand.json: \"name\" must be 1 to 40 characters, without < > : \" / \\ | ? * or a dot at the end"
    );
    assert!(!publisher.chars().any(char::is_control), "brand.json: \"publisher\" must be one line");
    let plain = |s: &str, more: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
    assert!(plain(&id, "-") && id == id.to_lowercase() && !id.starts_with('-') && !id.ends_with('-'), "brand.json: \"id\" may have small letters, digits and -");
    let repository = releases.split_once('/').is_some_and(|(a, b)| plain(a, "-") && plain(b, "-_."));
    assert!(releases.is_empty() || repository, "brand.json: \"releases\" must be a GitHub repository, as owner/name");
    let colour = |mode: &str, which: &str| {
        let text = brand["colors"][mode][which].as_str().and_then(|c| c.strip_prefix('#')).filter(|c| c.len() == 6);
        text.and_then(|c| u32::from_str_radix(c, 16).ok()).unwrap_or_else(|| panic!("brand.json: colors.{mode}.{which} must be like \"#8fe3a0\""))
    };
    let [a, b, c, d] = [("dark", "background"), ("dark", "accent"), ("light", "background"), ("light", "accent")].map(|(m, w)| colour(m, w));
    fs::write(out.join("colours.rs"), format!("pair({a:#08x}, {b:#08x}, {c:#08x}, {d:#08x})")).unwrap();
    for (key, value) in [("NAME", &name), ("ID", &id), ("PUBLISHER", &publisher), ("RELEASES", &releases)] {
        println!("cargo:rustc-env=BRAND_{key}={value}");
    }

    let picture = |file: &str| {
        let bytes = fs::read(folder.join(file)).unwrap_or_else(|e| panic!("{}: {e}", folder.join(file).display()));
        let p = image::load_from_memory(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert!(p.width() == p.height() && p.width() >= 256, "{file} must be square and at least 256 pixels");
        p
    };
    picture("logo.png").resize(128, 128, FilterType::Lanczos3).save(out.join("logo.png")).unwrap();
    let icon = picture("icon.png");
    let frames: Vec<_> = [16, 20, 24, 32, 40, 48, 64, 256]
        .map(|side| {
            let small = icon.resize(side, side, FilterType::Lanczos3).to_rgba8();
            IcoFrame::as_png(&small, side, side, ExtendedColorType::Rgba8).unwrap()
        })
        .into();
    let ico = out.join("icon.ico");
    IcoEncoder::new(fs::File::create(&ico).unwrap()).encode_images(&frames).unwrap();

    // Number 1 is the one the window looks for.
    let mut about = winresource::WindowsResource::new();
    about.set_icon_with_id(ico.to_str().unwrap(), "1");
    for (key, value) in [("ProductName", &name), ("FileDescription", &name), ("CompanyName", &publisher)] {
        about.set(key, value);
    }
    about.set("OriginalFilename", &format!("{id}.exe"));
    about.compile().expect("the icon could not be added");
}
