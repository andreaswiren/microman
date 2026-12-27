//! The icons of apps and systems, on top of the ones GPUI Kit brings.

use std::borrow::Cow;

use gpui_kit::assets::AllAssets;
use gpui_kit::component::Icon;
use gpui_kit::{AssetSource, Result, SharedString};

macro_rules! logos {
    ($($name:literal)+) => { &[$(($name, include_bytes!(concat!("../assets/apps/", $name, ".svg")))),+] };
}

/// See assets/apps/README.md.
const LOGOS: &[(&str, &[u8])] = logos!("googlechrome" "visualstudiocode" "claude" "openai" "fortinet" "nodedotjs" "rust"
    "firefoxbrowser" "libreoffice" "github" "githubcopilot" "gitea" "openvpn" "wireguard" "filezilla" "keepassxc" "1password" "powershell" "ansible"
    "wireshark" "thunderbird" "debian" "ubuntu" "fedora" "archlinux" "zorin" "windows");

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let logo = path.strip_prefix("apps/").and_then(|p| p.strip_suffix(".svg"));
        match logo.and_then(|name| LOGOS.iter().find(|(n, _)| *n == name)) {
            Some((_, data)) => Ok(Some(Cow::Borrowed(*data))),
            None => AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        AllAssets.list(path)
    }
}

/// Where the icon with this name is, if there is one.
fn path(name: &str) -> Option<String> {
    if LOGOS.iter().any(|(n, _)| *n == name) {
        return Some(format!("apps/{name}.svg"));
    }
    let path = format!("icons/{name}.svg");
    (!name.is_empty() && matches!(AllAssets.load(&path), Ok(Some(_)))).then_some(path)
}

/// An icon that a template names.
pub fn named(name: &str) -> Icon {
    Icon::empty().path(path(name).unwrap_or_else(|| "icons/package.svg".into()))
}

/// The icon of a system, from its id.
pub fn system(id: &str) -> Icon {
    let logo = [("arch", "archlinux"), ("debian", "debian"), ("ubuntu", "ubuntu"), ("fedora", "fedora"), ("zorin", "zorin"), ("windows", "windows")];
    named(logo.iter().find(|(start, _)| id.starts_with(start)).map_or("monitor", |(_, logo)| logo))
}

#[cfg(test)]
mod tests {
    use super::{LOGOS, path};

    #[test]
    fn every_included_app_has_an_icon() {
        let library = crate::template::Library::builtin().unwrap();
        for app in &library.apps {
            assert!(path(&app.icon).is_some(), "{}: \"{}\"", app.name, app.icon);
        }
        for (name, data) in LOGOS {
            assert!(data.starts_with(b"<svg") && path(name).is_some());
        }
        assert!(path("").is_none() && path("no-such-icon").is_none() && path("../x").is_none());
    }
}
