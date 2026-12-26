//! Microman's colours. A theme is two colours for dark and two for light, a
//! background and an accent; everything else is worked out from those. The
//! layout and restraint follow Arke's design; no code or values are from it.

use std::rc::Rc;

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::{Theme, ThemeConfig, ThemeMode};
use gpui_kit::{App, Rgba, Window, WindowAppearance, rgb};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::settings::{Appearance, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Rgb(pub u32);

impl From<Rgb> for String {
    fn from(c: Rgb) -> String {
        format!("#{:06x}", c.0)
    }
}
impl TryFrom<String> for Rgb {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        let hex = s.strip_prefix('#').filter(|h| h.len() == 6);
        hex.and_then(|h| u32::from_str_radix(h, 16).ok()).map(Rgb).ok_or(format!("{s} is not a colour like #8fe3a0"))
    }
}
impl From<Rgba> for Rgb {
    fn from(c: Rgba) -> Self {
        let part = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
        Rgb(part(c.r) << 16 | part(c.g) << 8 | part(c.b))
    }
}

impl Rgb {
    fn parts(self) -> [f32; 3] {
        [16, 8, 0].map(|s| (self.0 >> s & 255) as f32)
    }
    /// `amount` of `other` mixed in, from 0 to 1.
    fn mix(self, other: Rgb, amount: f32) -> Rgb {
        let (a, b) = (self.parts(), other.parts());
        (0..3).fold(Rgb(0), |out, i| Rgb(out.0 << 8 | (a[i] + (b[i] - a[i]) * amount).round() as u32))
    }
    fn luminance(self) -> f32 {
        let [r, g, b] = self.parts().map(|v| {
            let v = v / 255.;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }
    /// WCAG contrast, from 1 to 21.
    pub fn contrast(self, other: Rgb) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    /// Moved towards `to` until it can be read on `on`.
    fn readable(self, on: Rgb, to: Rgb, contrast: f32) -> Rgb {
        let steps = (0..=20).map(|i| self.mix(to, i as f32 / 20.));
        steps.into_iter().find(|c| c.contrast(on) >= contrast).unwrap_or(to)
    }
    fn text_on(self) -> Rgb {
        if WHITE.contrast(self) >= BLACK.contrast(self) { WHITE } else { BLACK }
    }
}

const WHITE: Rgb = Rgb(0xffffff);
const BLACK: Rgb = Rgb(0x101112);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Colors {
    pub background: Rgb,
    pub accent: Rgb,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pair {
    pub dark: Colors,
    pub light: Colors,
}

const fn pair(db: u32, da: u32, lb: u32, la: u32) -> Pair {
    Pair {
        dark: Colors { background: Rgb(db), accent: Rgb(da) },
        light: Colors { background: Rgb(lb), accent: Rgb(la) },
    }
}

/// The first one is the brand's own, and the default.
pub const THEMES: [(&str, Pair); 12] = [
    (crate::brand::NAME, include!(concat!(env!("OUT_DIR"), "/colours.rs"))),
    ("Midnight", pair(0x151923, 0x86aaff, 0xf4f6fc, 0x2c5ac8)),
    ("Ocean", pair(0x13242c, 0x55d0da, 0xf1f8f9, 0x0a6f7a)),
    ("Frost", pair(0x28313d, 0x93d2ea, 0xf0f5f9, 0x1a688c)),
    ("Slate", pair(0x20262e, 0xa6bdd6, 0xf3f5f7, 0x3e5c79)),
    ("Forest", pair(0x1b241d, 0xb8d870, 0xf4f7ef, 0x46701c)),
    ("Sand", pair(0x2a2722, 0xe8cc8e, 0xf9f5eb, 0x785a14)),
    ("Ember", pair(0x29201a, 0xffa968, 0xfcf6f0, 0xa84a0c)),
    ("Crimson", pair(0x271b1c, 0xff938a, 0xfcf5f4, 0xab2d27)),
    ("Rose", pair(0x2a1f24, 0xffa3c0, 0xfcf5f8, 0xad2d5b)),
    ("Violet", pair(0x221e2d, 0xbca4ff, 0xf7f5fc, 0x6541c0)),
    ("Contrast", pair(0x000000, 0xffffff, 0xffffff, 0x000000)),
];
pub const CUSTOM: &str = "Custom";

pub struct Palette {
    pub frame: Rgb,
    pub sheet: Rgb,
    pub raised: Rgb,
    pub line: Rgb,
    pub hover: Rgb,
    pub chosen: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub on_accent: Rgb,
}

pub fn palette(c: Colors) -> Palette {
    let ink = c.background.text_on();
    let dark = ink == WHITE;
    let sheet = c.background;
    let shade = |amount| sheet.mix(ink, amount);
    let accent = c.accent.readable(sheet, ink, 3.);
    let hover = shade(if dark { 0.08 } else { 0.06 });
    Palette {
        frame: if dark { sheet.mix(Rgb(0), 0.22) } else { shade(0.045) },
        sheet,
        raised: if dark { shade(0.045) } else { sheet.mix(WHITE, 0.7) },
        line: shade(if dark { 0.14 } else { 0.13 }),
        hover,
        chosen: sheet.mix(accent, 0.18),
        text: ink.mix(sheet, 0.08),
        muted: shade(0.58).readable(hover, ink, 4.5),
        accent,
        on_accent: Some(accent.text_on()).filter(|c| c.contrast(accent) >= 4.5).unwrap_or(Rgb(0)),
    }
}

fn config(name: &str, c: Colors) -> ThemeConfig {
    let mut config = colors(name, c);
    // The code editor has colours of its own; only its paper follows the theme.
    let base = if config.mode.is_dark() { HighlightTheme::default_dark() } else { HighlightTheme::default_light() };
    let p = palette(c);
    let mut style = base.style.clone();
    style.editor_background = Some(rgb(p.sheet.0).into());
    style.editor_foreground = Some(rgb(p.text.0).into());
    style.editor_active_line = Some(rgb(p.hover.0).into());
    style.editor_line_number = Some(rgb(p.muted.0).into());
    config.highlight = Some(style);
    config
}

fn colors(name: &str, c: Colors) -> ThemeConfig {
    let p = palette(c);
    let dark = c.background.text_on() == WHITE;
    let s = |c: Rgb| String::from(c);
    // Red, amber and green keep their meaning in every theme.
    let sign = |on_dark, on_light| s(Rgb(if dark { on_dark } else { on_light }).readable(p.hover, p.text, 4.5));
    let (red, amber, green) = (sign(0xff8d85, 0xb42318), sign(0xf2c14e, 0x8a5a00), sign(0x5fd38a, 0x1a7a42));
    let pressed = p.accent.mix(p.text, 0.2);
    let accent_hover = p.accent.mix(p.text, 0.1);
    serde_json::from_value(json!({
        "name": name,
        "mode": if dark { "dark" } else { "light" },
        "radius": 8,
        "radius.lg": 12,
        "shadow": false,
        "colors": {
            "background": s(p.sheet), "foreground": s(p.text), "border": s(p.line), "input.border": s(p.line),
            "muted.background": s(p.raised), "muted.foreground": s(p.muted),
            "accent.background": s(p.hover), "accent.foreground": s(p.text),
            "primary.background": s(p.accent), "primary.foreground": s(p.on_accent),
            "primary.hover.background": s(accent_hover), "primary.active.background": s(pressed),
            "button.primary.background": s(p.accent), "button.primary.foreground": s(p.on_accent),
            "button.primary.hover.background": s(accent_hover), "button.primary.active.background": s(pressed),
            "button.background": s(p.raised), "button.foreground": s(p.text),
            "button.hover.background": s(p.hover), "button.active.background": s(p.line),
            "secondary.background": s(p.raised), "secondary.foreground": s(p.text),
            "secondary.hover.background": s(p.hover), "secondary.active.background": s(p.line),
            "popover.background": s(p.raised), "popover.foreground": s(p.text),
            "list.active.background": s(p.chosen), "list.active.border": s(p.accent), "list.hover.background": s(p.hover),
            "sidebar.background": s(p.frame), "sidebar.foreground": s(p.text), "sidebar.border": s(p.line),
            "sidebar.accent.background": s(p.hover), "sidebar.accent.foreground": s(p.text),
            "title_bar.background": s(p.frame), "title_bar.border": s(p.frame),
            "switch.background": s(p.line), "switch.thumb.background": s(if dark { p.text } else { WHITE }),
            "progress.bar.background": s(p.accent), "ring": s(p.accent), "caret": s(p.accent),
            "selection.background": s(p.sheet.mix(p.accent, 0.35)),
            "link": s(p.accent), "link.hover": s(p.accent), "link.active": s(p.accent),
            "danger.background": red, "warning.background": amber, "success.background": green,
        }
    }))
    .expect("fixed keys and valid colours")
}

impl Settings {
    pub fn colors(&self) -> Pair {
        THEMES.iter().find(|(name, _)| *name == self.theme).map_or(self.custom, |(_, pair)| *pair)
    }
}

/// Whether the dark half of the theme is showing.
pub fn is_dark(settings: &Settings, window: &Window) -> bool {
    match settings.appearance {
        Appearance::Dark => true,
        Appearance::Light => false,
        Appearance::System => matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark),
    }
}

pub fn show(settings: &Settings, window: &mut Window, cx: &mut App) {
    let pair = settings.colors();
    let colors = if is_dark(settings, window) { pair.dark } else { pair.light };
    let config = Rc::new(config(&settings.theme, colors));
    // A custom "dark" background may be light, so its own brightness decides.
    let mode = config.mode;
    let theme = Theme::global_mut(cx);
    // Not over the buttons of a page.
    theme.notification.placement = gpui_kit::Anchor::BottomRight;
    if mode == ThemeMode::Dark { theme.dark_theme = config } else { theme.light_theme = config }
    Theme::change(mode, Some(window), cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, c: Colors) {
        let p = palette(c);
        for (what, a, b, least) in [
            ("text", p.text, p.sheet, 7.),
            ("text on frame", p.text, p.frame, 7.),
            ("text on chosen", p.text, p.chosen, 4.5),
            ("quiet text", p.muted, p.sheet, 4.5),
            ("quiet text on frame", p.muted, p.frame, 4.5),
            ("quiet text on hover", p.muted, p.hover, 4.5),
            ("accent", p.accent, p.sheet, 3.),
            ("button text", p.on_accent, p.accent, 4.5),
        ] {
            assert!(a.contrast(b) >= least, "{name}: {what} {:.1}", a.contrast(b));
        }
        config(name, c);
    }

    #[test]
    fn every_theme_is_readable() {
        for (name, pair) in THEMES {
            check(name, pair.dark);
            check(name, pair.light);
        }
    }

    #[test]
    fn poor_custom_colours_are_corrected() {
        for (background, accent) in [(0x262728, 0x262728), (0xffffff, 0xffff00), (0x202060, 0x000080), (0xff0000, 0xff0000)] {
            let p = palette(Colors { background: Rgb(background), accent: Rgb(accent) });
            assert!(p.accent.contrast(p.sheet) >= 3. && p.on_accent.contrast(p.accent) >= 4.5, "{background:x}");
            assert!(p.text.contrast(p.sheet) >= 4., "{background:x} {}", p.text.contrast(p.sheet));
        }
    }

    #[test]
    fn colours_are_read_and_written() {
        assert_eq!(String::from(Rgb::try_from("#8fe3a0".to_owned()).unwrap()), "#8fe3a0");
        assert!(Rgb::try_from("green".to_owned()).is_err());
        assert_eq!(Rgb(0).mix(WHITE, 1.), WHITE);
    }
}
