//! The bar at the bottom of the window: the terminals, and how busy this PC is.

use std::os::windows::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::*;
use gpui_kit::*;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

use crate::{Microman, icon, seen};

/// Every few seconds is enough to look at.
const PAUSE: Duration = Duration::from_secs(2);

/// Idle and all processor time since Windows started.
fn times() -> (u64, u64) {
    let mut t = [FILETIME::default(); 3];
    let [idle, kernel, user] = &mut t;
    // SAFETY: three times to fill in.
    unsafe { GetSystemTimes(idle, kernel, user) };
    let [idle, kernel, user] = t.map(|t| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime));
    // The time in the kernel includes the idle time.
    (idle, kernel + user)
}

/// Used and all, in bytes.
fn memory() -> (u64, u64) {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the length is set as the call requires.
    unsafe { GlobalMemoryStatusEx(&mut m) };
    (m.ullTotalPhys.saturating_sub(m.ullAvailPhys), m.ullTotalPhys)
}

/// Free and all of the drive that a folder is on.
fn drive(folder: &Path) -> Option<(String, u64, u64)> {
    // The folder itself may not have been made yet.
    let there = folder.ancestors().find(|p| p.exists())?;
    let path: Vec<u16> = there.as_os_str().encode_wide().chain([0]).collect();
    let (mut free, mut all) = (0, 0);
    // SAFETY: the path ends with a zero, and the outputs outlive the call.
    let known = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut all, std::ptr::null_mut()) } != 0;
    let name = folder.components().next()?.as_os_str().to_string_lossy().trim_end_matches('\\').to_owned();
    (known && all > 0).then_some((name, free, all))
}

fn gb(bytes: u64) -> String {
    let gb = bytes as f64 / f64::from(1 << 30);
    if gb >= 1000. { format!("{:.1} TB", gb / 1024.) } else { format!("{gb:.0} GB") }
}

/// A name for tests, an icon, the text, what it means, and whether to worry.
type Part = (&'static str, &'static str, String, String, bool);

fn parts(cpu: u64, (used, all): (u64, u64), drive: Option<(String, u64, u64)>) -> Vec<Part> {
    let mut parts = vec![
        ("CPU", "cpu", format!("CPU {cpu} %"), "All processors of this PC together".into(), cpu >= 95),
        ("RAM", "memory-stick", format!("RAM {} of {}", gb(used), gb(all)), "Memory in use on this PC, by Windows, its programs and the VMs".into(), used * 10 >= all * 9),
    ];
    if let Some((name, free, all)) = drive {
        let percent = (all - free.min(all)) * 100 / all;
        parts.push(("Disk", "hard-drive", format!("{name} {percent} % used, {} free", gb(free)), "The drive that your VMs are on".into(), free < 20 << 30));
    }
    parts
}

/// Draws itself again only when something has changed.
pub struct Usage {
    folder: PathBuf,
    parts: Vec<Part>,
}

impl Usage {
    pub fn new(folder: PathBuf, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            let mut before = times();
            loop {
                cx.background_executor().timer(PAUSE).await;
                let now = times();
                let (idle, all) = (now.0.saturating_sub(before.0), now.1.saturating_sub(before.1).max(1));
                before = now;
                let cpu = 100 - (idle * 100 / all).min(100);
                let alive = this.update(cx, |this, cx| {
                    let parts = parts(cpu, memory(), drive(&this.folder));
                    if parts != this.parts {
                        this.parts = parts;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        Usage { parts: parts(0, memory(), drive(&folder)), folder }
    }

    pub fn of(&mut self, folder: &Path) {
        if self.folder != folder {
            self.folder = folder.to_owned();
        }
    }
}

impl Render for Usage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let parts = self.parts.iter().map(|(id, image, text, about, worry)| {
            let color = if *worry { t.warning } else { t.muted_foreground };
            let about = SharedString::from(about.clone());
            h_flex()
                .id(*id)
                .relative()
                .gap_1p5()
                .text_color(color)
                .children(seen(format!("{id} of this PC")))
                .child(icon(image).size_3p5())
                .child(text.clone())
                .tooltip(move |window, cx| tooltip::Tooltip::new(about.clone()).build(window, cx))
        });
        h_flex().gap_5().text_xs().children(parts.collect::<Vec<_>>())
    }
}

impl Microman {
    pub fn status_bar(&self, cx: &mut Context<Self>) -> Div {
        let folder = self.settings.vm_folder.clone();
        self.usage.update(cx, |u, _| u.of(&folder));
        let t = cx.theme();
        let (line, frame) = (t.border, t.sidebar);
        h_flex()
            .flex_none()
            .h(px(28.))
            .px_2()
            .gap_3()
            .justify_between()
            .border_t_1()
            .border_color(line)
            .bg(frame)
            .child(self.terminal_button(cx))
            .child(self.usage.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{drive, gb, memory, parts, times};

    #[test]
    fn this_pc_is_measured() {
        let (idle, all) = times();
        assert!(all > 0 && idle < all);
        let (used, all) = memory();
        assert!(used > 0 && used < all);
        let (name, free, all) = drive(&std::env::temp_dir().join("not/there")).unwrap();
        assert!(name.ends_with(':') && free < all, "{name} {free} {all}");
        assert_eq!([gb(500 << 30), gb(2 << 40)], ["500 GB", "2.0 TB"]);
        let full = parts(99, (95, 100), Some(("D:".into(), 1 << 30, 100 << 30)));
        assert!(full.iter().all(|p| p.4) && full[2].2 == "D: 99 % used, 1 GB free", "{full:?}");
    }
}
