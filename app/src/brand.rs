//! The app's name, logo and addresses. They come from the brand folder
//! (brand/README.md) and are fixed when the app is built.

use std::sync::{Arc, LazyLock};

use gpui_kit::{Image, ImageFormat, ImageSource, Img, Styled as _, img, px};

pub const NAME: &str = env!("BRAND_NAME");
/// Names folders, passkeys and release files.
pub const ID: &str = env!("BRAND_ID");
pub const PUBLISHER: &str = env!("BRAND_PUBLISHER");
/// The GitHub repository with the releases, as owner/name. May be empty.
pub const RELEASES: &str = env!("BRAND_RELEASES");

pub fn logo(side: f32) -> Img {
    static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!(concat!(env!("OUT_DIR"), "/logo.png")).to_vec()))
    });
    img(ImageSource::Image(LOGO.clone())).size(px(side)).flex_none()
}

/// Help is written with {app} where the name goes.
pub fn fill(text: &str) -> String {
    text.replace("{app}", NAME)
}
