//! A tiny square picture of each desktop, for the list on the left side.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::screen::Picture;
use crate::{Microman, icon};

/// Pixels on each side: sharp also on a screen at 200 %.
const SIDE: usize = 56;
/// Reading a large screen from the graphics card takes a moment, so not often.
const EVERY: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Thumbs {
    made: HashMap<String, Thumb>,
    /// One is being made. Never two at once.
    busy: bool,
}

struct Thumb {
    image: Arc<RenderImage>,
    changes: u64,
    at: Instant,
    /// All black: the desktop was not there yet.
    black: bool,
}

/// The middle of the picture as a square, evenly made smaller.
fn small(p: &Picture) -> Option<Vec<u8>> {
    let (w, h) = (p.width as usize, p.height as usize);
    let side = w.min(h);
    if side < SIDE || p.pixels.len() < w * h * 4 {
        return None;
    }
    let (left, top) = ((w - side) / 2, (h - side) / 2);
    // Not every pixel of a large screen is needed for a fair average.
    let step = (side / SIDE / 12).max(1);
    let mut out = Vec::with_capacity(SIDE * SIDE * 4);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let (mut sum, mut n) = ([0u32; 3], 0);
            for py in (y * side / SIDE..(y + 1) * side / SIDE).step_by(step) {
                for px in (x * side / SIDE..(x + 1) * side / SIDE).step_by(step) {
                    let at = ((top + py) * w + left + px) * 4;
                    (0..3).for_each(|c| sum[c] += p.pixels[at + c] as u32);
                    n += 1;
                }
            }
            out.extend(sum.map(|s| (s / n) as u8));
            out.push(255);
        }
    }
    Some(out)
}

impl Microman {
    /// Called every second: brings the oldest picture up to date.
    pub fn keep_thumbs(&mut self, cx: &mut Context<Self>) {
        let names: Vec<_> = self.live.iter().map(|(n, _)| n.clone()).filter(|n| !self.locked(n)).collect();
        let gone: Vec<_> = self.thumbs.made.keys().filter(|n| !names.contains(n)).cloned().collect();
        for name in gone {
            // Nothing of a locked desktop stays.
            if let Some(old) = self.thumbs.made.remove(&name) {
                cx.drop_image(old.image, None);
                cx.notify();
            }
        }
        if self.thumbs.busy {
            return;
        }
        let next = names.into_iter().filter_map(|name| {
            let screen = self.live(&name)?.read(cx).screen().filter(|s| s.has_picture())?;
            let old = self.thumbs.made.get(&name);
            let due = old.is_none_or(|t| t.at.elapsed() >= (if t.black { EVERY / 10 } else { EVERY }) && t.changes != screen.changes());
            due.then(|| (old.map(|t| t.at), name, screen))
        });
        let Some((_, name, screen)) = next.min_by_key(|n| n.0) else { return };
        self.thumbs.busy = true;
        let made = cx.background_executor().spawn(async move {
            let changes = screen.changes();
            (changes, screen.picture().and_then(|p| small(&p)))
        });
        cx.spawn(async move |this, cx| {
            let (changes, pixels) = made.await;
            let _ = this.update(cx, |this, cx| {
                this.thumbs.busy = false;
                // It may have ended or been locked meanwhile.
                if this.locked(&name) || this.live(&name).is_none() {
                    return;
                }
                let Some(pixels) = pixels.and_then(|p| image::RgbaImage::from_raw(SIDE as u32, SIDE as u32, p)) else { return };
                let empty = pixels.pixels().all(|p| p.0[..3] == [0; 3]);
                let image = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
                if let Some(old) = this.thumbs.made.insert(name, Thumb { image, changes, at: Instant::now(), black: empty }) {
                    cx.drop_image(old.image, None);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The desktop as an icon. `other`: the icon while there is none to show.
    /// `on`: with a dot that tells whether it runs.
    pub fn thumb(&self, name: &str, title: &str, other: &str, on: bool, cx: &App) -> Div {
        let t = cx.theme();
        let picture = self.thumbs.made.get(name).filter(|_| !self.locked(name)).map(|t| t.image.clone());
        div()
            .relative()
            .flex_none()
            .size(px(24.))
            .when(picture.is_some(), |d| d.children(crate::seen(format!("Desktop of {title}"))))
            .child(match picture {
                Some(image) => div().size_full().rounded(px(5.)).overflow_hidden().child(img(image).size_full().rounded(px(5.)).object_fit(ObjectFit::Cover)),
                None => h_flex().size_full().justify_center().rounded(px(5.)).bg(t.muted).text_color(t.muted_foreground).child(icon(other).size_3p5()),
            })
            .when(on, |d| d.child(div().absolute().right(px(-3.)).bottom(px(-3.)).size(px(9.)).rounded_full().border_2().border_color(t.sidebar).bg(t.success)))
    }
}

#[cfg(test)]
mod tests {
    use super::{SIDE, small};
    use crate::screen::Picture;

    #[test]
    fn the_middle_is_kept_and_made_smaller() {
        // Red at the sides, and a blue square in the middle.
        let (w, h) = (1920usize, 1080usize);
        let pixels = (0..w * h).flat_map(|i| if (420..1500).contains(&(i % w)) { [200, 0, 0, 255] } else { [0, 0, 200, 255] }).collect();
        let made = small(&Picture { width: w as u32, height: h as u32, pixels }).unwrap();
        assert_eq!(made.len(), SIDE * SIDE * 4);
        assert!(made.chunks(4).all(|p| p == [200, 0, 0, 255]));
        assert!(small(&Picture { width: 20, height: 900, pixels: vec![0; 72000] }).is_none());
        assert!(small(&Picture { width: 640, height: 480, pixels: vec![0; 5] }).is_none());
    }
}
