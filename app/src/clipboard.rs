//! Reading and writing the Windows clipboard.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use image::{ImageFormat, ImageReader, RgbaImage};
use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

use crate::bridge::Item;

const MAX_PIXELS: u64 = 100_000_000;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn format(name: &str) -> u32 {
    // SAFETY: the name ends with a zero.
    unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) }
}

/// Changes with every copy.
pub fn sequence() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetClipboardSequenceNumber() }
}

/// A test build has no business with the user's clipboard: it only uses one of
/// a window station made for the test, and none without.
#[cfg(any(feature = "driver", test))]
fn private_station() -> Result<()> {
    use windows_sys::Win32::System::StationsAndDesktops::{OpenDesktopW, OpenWindowStationW, SetProcessWindowStation, SetThreadDesktop};
    let name = std::env::var("MICROMAN_TEST_STATION").ok().filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("WinSta0"));
    let name = wide(&name.context("test builds leave the clipboard alone")?);
    // SAFETY: the names end with a zero, and the handles are checked.
    unsafe {
        let station = OpenWindowStationW(name.as_ptr(), 0, 0x37f);
        ensure!(!station.is_null() && SetProcessWindowStation(station) != 0, "the test's window station cannot be used");
        let desktop = OpenDesktopW(wide("Default").as_ptr(), 0, 0, 0x1ff);
        ensure!(!desktop.is_null() && SetThreadDesktop(desktop) != 0, "the test's desktop cannot be used");
    }
    Ok(())
}

/// Windows wants a window for each owner of the clipboard. For one thread.
pub struct Clipboard(HWND);

/// Closes it again.
struct Open;
impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: only made after it was opened.
        unsafe { CloseClipboard() };
    }
}

fn data(format: u32) -> Vec<u8> {
    // SAFETY: the clipboard is open, so the memory stays while it is copied.
    unsafe {
        let handle = GetClipboardData(format);
        if handle.is_null() {
            return vec![];
        }
        let start = GlobalLock(handle).cast::<u8>();
        if start.is_null() {
            return vec![];
        }
        let copy = std::slice::from_raw_parts(start, GlobalSize(handle)).to_vec();
        GlobalUnlock(handle);
        copy
    }
}

fn text(data: &[u8]) -> String {
    let units = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0);
    String::from_utf16_lossy(&units.collect::<Vec<_>>())
}

fn bytes(text: &str) -> Vec<u8> {
    wide(text).into_iter().flat_map(u16::to_le_bytes).collect()
}

/// A DROPFILES structure: offset, point, flags, then the names.
fn dropped(data: &[u8]) -> Vec<PathBuf> {
    let number = |at: usize| data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let (mut at, mut files) = (number(0), vec![]);
    if at < 20 || number(16) == 0 {
        return files;
    }
    while let Some(rest) = data.get(at..) {
        let name = text(rest);
        if name.is_empty() {
            break;
        }
        at += (name.encode_utf16().count() + 1) * 2;
        files.push(name.into());
    }
    files
}

/// Something copied in Windows. The slow part is done by `item`.
pub enum Copied {
    Item(Item),
    Dib(Vec<u8>),
}

impl Copied {
    pub fn item(self) -> Result<Item> {
        match self {
            Copied::Item(i) => Ok(i),
            Copied::Dib(d) => Ok(Item::Image(png(&from_dib(&d)?)?)),
        }
    }
}

impl Clipboard {
    pub fn new() -> Result<Self> {
        #[cfg(any(feature = "driver", test))]
        private_station()?;
        let class = wide("STATIC");
        // SAFETY: a window of a class that every process has, never shown.
        let window = unsafe {
            CreateWindowExW(0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null())
        };
        ensure!(!window.is_null(), "the clipboard is not available");
        Ok(Clipboard(window))
    }

    fn open(&self) -> Result<Open> {
        for _ in 0..10 {
            // SAFETY: our own window.
            if unsafe { OpenClipboard(self.0) } != 0 {
                return Ok(Open);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        bail!("another program is using the clipboard")
    }

    /// None: nothing the VM can use, or something it should not see.
    pub fn read(&self) -> Result<Option<Copied>> {
        let _open = self.open()?;
        // SAFETY: only asks.
        let has = |f: u32| unsafe { IsClipboardFormatAvailable(f) } != 0;
        // Password managers mark their entries with these.
        let kept_out = ["ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore"];
        let history = format("CanIncludeInClipboardHistory");
        if kept_out.iter().any(|n| has(format(n))) || has(history) && data(history).starts_with(&[0; 4]) {
            return Ok(None);
        }
        let png = format("PNG");
        Ok(if has(CF_HDROP.into()) {
            Some(dropped(&data(CF_HDROP.into()))).filter(|f| !f.is_empty()).map(|f| Copied::Item(Item::Files(f)))
        } else if has(CF_UNICODETEXT.into()) {
            let text = text(&data(CF_UNICODETEXT.into())).replace("\r\n", "\n");
            Some(text).filter(|t| !t.is_empty()).map(|t| Copied::Item(Item::Text(t)))
        } else if has(png) {
            Some(Copied::Item(Item::Image(data(png))))
        } else if has(CF_DIB.into()) {
            Some(Copied::Dib(data(CF_DIB.into())))
        } else {
            None
        })
    }

    /// Text that VMs, the clipboard history and other PCs do not get.
    pub fn write_secret(&self, text: &str) -> Result<()> {
        let mut entries = vec![(CF_UNICODETEXT.into(), bytes(text))];
        entries.extend(["ExcludeClipboardContentFromMonitorProcessing", "CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"].map(|n| (format(n), vec![0; 4])));
        self.put(entries)
    }

    pub fn clear(&self) -> Result<()> {
        self.put(vec![])
    }

    /// Puts something from the VM on the clipboard.
    pub fn write(&self, item: &Item) -> Result<()> {
        let entries = match item {
            Item::Text(t) => vec![(CF_UNICODETEXT.into(), bytes(&t.replace("\r\n", "\n").replace('\n', "\r\n")))],
            Item::Image(i) => {
                let image = read_png(i)?;
                // Made again: Windows programs get our PNG, not the VM's bytes.
                vec![(format("PNG"), png(&image)?), (CF_DIB.into(), to_dib(&image))]
            }
            Item::Files(files) => {
                let mut d = vec![0; 20];
                (d[0], d[16]) = (20, 1);
                files.iter().for_each(|f| d.extend(bytes(&f.to_string_lossy())));
                d.extend([0, 0]);
                vec![(CF_HDROP.into(), d), (format("Preferred DropEffect"), vec![1, 0, 0, 0])]
            }
        };
        self.put(entries)
    }

    fn put(&self, entries: Vec<(u32, Vec<u8>)>) -> Result<()> {
        let _open = self.open()?;
        // SAFETY: the clipboard is open. Windows owns the memory it accepts.
        unsafe {
            ensure!(EmptyClipboard() != 0, "the clipboard cannot be changed");
            for (format, data) in entries {
                let memory = GlobalAlloc(GMEM_MOVEABLE, data.len());
                ensure!(!memory.is_null(), "not enough memory");
                let start = GlobalLock(memory).cast::<u8>();
                std::ptr::copy_nonoverlapping(data.as_ptr(), start, data.len());
                GlobalUnlock(memory);
                if SetClipboardData(format, memory).is_null() {
                    GlobalFree(memory);
                    bail!("the clipboard cannot be changed");
                }
            }
        }
        Ok(())
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: made by this thread.
        unsafe { DestroyWindow(self.0) };
    }
}

// ---- images

fn read_png(data: &[u8]) -> Result<RgbaImage> {
    let reader = || ImageReader::with_format(std::io::Cursor::new(data), ImageFormat::Png);
    let (w, h) = reader().into_dimensions().context("the VM sent an unusable image")?;
    ensure!(w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS, "the VM sent an unusable image");
    Ok(reader().decode().context("the VM sent an unusable image")?.into_rgba8())
}

fn png(image: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = std::io::Cursor::new(vec![]);
    let fast = image::codecs::png::PngEncoder::new_with_quality(&mut out, image::codecs::png::CompressionType::Fast, image::codecs::png::FilterType::Adaptive);
    image.write_with_encoder(fast)?;
    Ok(out.into_inner())
}

/// The 24 and 32 bit bitmaps that Windows programs copy.
fn from_dib(b: &[u8]) -> Result<RgbaImage> {
    let number = |at: usize| b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    let (head, w, h) = (number(0) as usize, number(4) as i32, number(8) as i32);
    let (bits, compression) = ((number(12) >> 16) as usize, number(16));
    let (up, h) = (h > 0, h.unsigned_abs());
    ensure!(
        w > 0 && h > 0 && u64::from(h) * w as u64 <= MAX_PIXELS && matches!(bits, 24 | 32) && (40..=b.len()).contains(&head),
        "this kind of image cannot be copied"
    );
    let mut start = head;
    if compression == 3 && bits == 32 {
        // Larger headers hold the colour masks, the small one is followed by them.
        start += if head == 40 { 12 } else { 0 };
        ensure!([number(40), number(44), number(48)] == [0xff0000, 0xff00, 0xff], "this kind of image cannot be copied");
    } else {
        ensure!(compression == 0, "this kind of image cannot be copied");
    }
    let (w, h) = (w as usize, h as usize);
    let line = (w * bits).div_ceil(32) * 4;
    let pixels = b.get(start..start + line * h).context("the copied image is incomplete")?;
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let y = if up { h - 1 - y } else { y };
        out.extend(pixels[y * line..][..w * bits / 8].chunks_exact(bits / 8).flat_map(|p| [p[2], p[1], p[0], 255]));
    }
    RgbaImage::from_raw(w as u32, h as u32, out).context("the copied image is incomplete")
}

fn to_dib(image: &RgbaImage) -> Vec<u8> {
    let (w, h) = image.dimensions();
    let mut b = Vec::with_capacity(40 + image.len());
    for n in [40, w, h, 1 | 32 << 16, 0, w * h * 4, 0, 0, 0, 0] {
        b.extend(n.to_le_bytes());
    }
    for row in image.rows().rev() {
        // This format has no transparency: put it on white.
        b.extend(row.flat_map(|p| {
            let on_white = |c: u8| ((u32::from(c) * u32::from(p[3]) + 255 * (255 - u32::from(p[3]))) / 255) as u8;
            [on_white(p[2]), on_white(p[1]), on_white(p[0]), 255]
        }));
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not the clipboard itself: that is the user's.
    #[test]
    fn images_and_file_lists_survive() {
        let image = RgbaImage::from_fn(5, 3, |x, y| image::Rgba([x as u8 * 40, y as u8 * 80, 7, 255]));
        assert_eq!(from_dib(&to_dib(&image)).unwrap(), image);
        assert_eq!(read_png(&png(&image).unwrap()).unwrap(), image);
        assert!(read_png(b"no").is_err() && from_dib(&to_dib(&image)[..60]).is_err() && from_dib(&[]).is_err());
        let mut d = vec![0; 20];
        (d[0], d[16]) = (20, 1);
        d.extend(bytes(r"C:\å.txt"));
        d.extend(bytes(r"C:\b"));
        d.extend([0, 0]);
        assert_eq!(dropped(&d), [PathBuf::from(r"C:\å.txt"), PathBuf::from(r"C:\b")]);
        assert!(dropped(&d[..19]).is_empty());
    }
}
