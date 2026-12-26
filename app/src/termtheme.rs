//! The colours and letter size of terminals, apart from the app's own theme.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

/// Follows the app's theme.
pub const SAME: &str = "Same as the app";
pub const SIZES: std::ops::RangeInclusive<u32> = 8..=32;
pub const SIZE: u32 = 13;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub back: u32,
    pub front: u32,
    pub cursor: u32,
    pub selected: u32,
    /// Black, red, green, yellow, blue, magenta, cyan, white; then the bright ones.
    pub sixteen: [u32; 16],
}

const fn colors(back: u32, front: u32, cursor: u32, selected: u32, sixteen: [u32; 16]) -> Colors {
    Colors { back, front, cursor, selected, sixteen }
}

pub const THEMES: [(&str, Colors); 14] = [
    ("Black", colors(0x000000, 0xe6e6e6, 0xffffff, 0x3a3a3a, [
        0x4d4d4d, 0xff5555, 0x50fa7b, 0xf1e05a, 0x5c9dff, 0xff79c6, 0x5ee7f0, 0xd0d0d0, 0x808080, 0xff7b7b, 0x86ffa6, 0xfff08a, 0x8ab8ff, 0xffa3da, 0x98f4fa, 0xffffff,
    ])),
    ("Dracula", colors(0x282a36, 0xf8f8f2, 0xf8f8f2, 0x44475a, [
        0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2, 0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff,
    ])),
    ("VS Code Dark", colors(0x1e1e1e, 0xcccccc, 0xaeafad, 0x264f78, [
        0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x666666, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5,
    ])),
    ("VS Code Light", colors(0xffffff, 0x333333, 0x000000, 0xadd6ff, [
        0x000000, 0xcd3131, 0x00a34d, 0x949800, 0x0451a5, 0xbc05bc, 0x0598bc, 0x555555, 0x666666, 0xcd3131, 0x14a34d, 0x8a8d00, 0x0451a5, 0xbc05bc, 0x0598bc, 0x7a7a7a,
    ])),
    ("One Dark", colors(0x282c34, 0xabb2bf, 0x528bff, 0x3e4451, [
        0x3f4451, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf, 0x5c6370, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xffffff,
    ])),
    ("Nord", colors(0x2e3440, 0xd8dee9, 0xd8dee9, 0x434c5e, [
        0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0, 0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
    ])),
    ("Gruvbox Dark", colors(0x282828, 0xebdbb2, 0xebdbb2, 0x504945, [
        0x282828, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984, 0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
    ])),
    ("Monokai", colors(0x272822, 0xf8f8f2, 0xf8f8f0, 0x49483e, [
        0x272822, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf8f8f2, 0x75715e, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf9f8f5,
    ])),
    ("Tokyo Night", colors(0x1a1b26, 0xc0caf5, 0xc0caf5, 0x283457, [
        0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6, 0x414868, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xc0caf5,
    ])),
    ("Catppuccin Mocha", colors(0x1e1e2e, 0xcdd6f4, 0xf5e0dc, 0x45475a, [
        0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de, 0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
    ])),
    ("Solarized Dark", colors(0x002b36, 0x839496, 0x93a1a1, 0x0a4a5a, [
        0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5, 0x586e75, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
    ])),
    ("Solarized Light", colors(0xfdf6e3, 0x586e75, 0x586e75, 0xe0d9c2, [
        0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0x93a1a1, 0x002b36, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0x586e75,
    ])),
    ("Windows Terminal", colors(0x0c0c0c, 0xcccccc, 0xffffff, 0x3a4a5e, [
        0x0c0c0c, 0xc50f1f, 0x13a10e, 0xc19c00, 0x0037da, 0x881798, 0x3a96dd, 0xcccccc, 0x767676, 0xe74856, 0x16c60c, 0xf9f1a5, 0x3b78ff, 0xb4009e, 0x61d6d6, 0xf2f2f2,
    ])),
    ("Green on black", colors(0x000000, 0x33ff66, 0x33ff66, 0x0f4d1f, [
        0x1a5c2a, 0xff6b5e, 0x33ff66, 0xd7ff5e, 0x4dd0ff, 0xd99bff, 0x5effd7, 0xb8ffc9, 0x2f8f48, 0xff948a, 0x7dff9f, 0xe6ff96, 0x8ce2ff, 0xe8c2ff, 0x9cffe8, 0xeafff0,
    ])),
];

const DARK: [u32; 16] = [
    0x3b4048, 0xf07178, 0x8fd18a, 0xe6c06a, 0x7aa8f0, 0xc792ea, 0x6fcbd6, 0xc8ccd4, 0x7c828d, 0xff8b92, 0xa6e3a1, 0xf5d58a, 0x96bdfa, 0xd8abf5, 0x8fdfe8, 0xffffff,
];
const LIGHT: [u32; 16] = [
    0x24292f, 0xb3261e, 0x1a7a35, 0x7d5a00, 0x1f5fbf, 0x8636a8, 0x0f6d78, 0x5c6470, 0x4a515c, 0xc8372d, 0x23893f, 0x8a6500, 0x2f70d6, 0x9a47be, 0x177f8c, 0x3a4049,
];

/// As the terminals are drawn now.
#[derive(Clone, Copy)]
pub struct Chosen {
    pub size: Pixels,
    colors: Option<Colors>,
}

impl Global for Chosen {}

pub struct Palette {
    pub back: Hsla,
    pub front: Hsla,
    pub cursor: Hsla,
    pub selected: Hsla,
    pub sixteen: [u32; 16],
}

pub fn known(name: &str) -> Option<Colors> {
    THEMES.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

pub fn choose(name: &str, size: u32, cx: &mut App) {
    cx.set_global(Chosen { size: px(size.clamp(*SIZES.start(), *SIZES.end()) as f32), colors: known(name) });
}

pub fn size(cx: &App) -> Pixels {
    cx.try_global::<Chosen>().map_or(px(SIZE as f32), |c| c.size)
}

pub fn palette(cx: &App) -> Palette {
    let t = cx.theme();
    match cx.try_global::<Chosen>().and_then(|c| c.colors) {
        Some(c) => Palette { back: rgb(c.back).into(), front: rgb(c.front).into(), cursor: rgb(c.cursor).into(), selected: rgb(c.selected).into(), sixteen: c.sixteen },
        None => Palette { back: t.background, front: t.foreground, cursor: t.primary, selected: t.selection, sixteen: if t.mode.is_dark() { DARK } else { LIGHT } },
    }
}

#[cfg(test)]
mod tests {
    use super::{THEMES, known};

    fn light(c: u32) -> f64 {
        let part = |n: u32| {
            let v = f64::from(c >> n & 255) / 255.;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
    }

    #[test]
    fn text_can_be_read_in_every_theme() {
        let ratio = |a, b| {
            let (a, b) = (light(a), light(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        for (name, c) in THEMES {
            assert!(ratio(c.front, c.back) >= 4., "{name}: {:.1}", ratio(c.front, c.back));
            assert!(ratio(c.front, c.selected) >= 2.5, "{name} selected: {:.1}", ratio(c.front, c.selected));
        }
        assert_eq!(known("Black").unwrap().back, 0);
        assert!(known("Same as the app").is_none());
    }
}
