//! More hard drives of a VM, besides the one its system is on.
//!
//! Each is a file `drive-2.qcow2` and so on in the VM's folder, encrypted when
//! the VM is. Backups hold them. Snapshots and clones do not: a drive for data
//! stays as it is when the system goes back.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::disk::Tool;
use crate::look::{card, row, value};
use crate::sizes::amount;
use crate::store::{First, Saved};
use crate::sure::sure;
use crate::template::Vm;
use crate::{Microman, icon};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Drive {
    /// 2 and up. The system's own is the first.
    pub number: u32,
    /// In MB.
    pub size: u64,
}

/// Where a VM has room for them.
pub const SLOTS: std::ops::RangeInclusive<u32> = 2..=9;

/// What the VM sees as its serial number, and the folder it is found in.
pub fn id(number: u32) -> String {
    format!("drive-{number}")
}

impl Drive {
    pub fn id(&self) -> String {
        id(self.number)
    }

    pub fn file(&self) -> String {
        self.id() + ".qcow2"
    }
}

/// Whether it is the file name of a drive, and nothing else.
pub fn is_drive(name: &str) -> bool {
    let number = name.strip_prefix("drive-").and_then(|n| n.strip_suffix(".qcow2")).unwrap_or_default();
    !number.is_empty() && number.len() < 4 && number.bytes().all(|b| b.is_ascii_digit())
}

/// The files in a VM's folder.
pub fn files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return vec![] };
    let mut files: Vec<_> = entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.file_name().is_some_and(|n| is_drive(&n.to_string_lossy()))).collect();
    files.sort();
    files
}

/// How many fit. The hardware that works with anything has six places, of
/// which the system's disk and the DVDs take three.
pub fn most(vm: &Vm) -> usize {
    if vm.is_iso() && !vm.virtio { 3 } else { 8 }
}

/// Makes the file of one more drive. A number whose file is still there is not
/// used again.
pub fn make(tool: &Tool, folder: &Path, size: u64) -> Result<Drive> {
    let saved = Saved::load(folder)?;
    ensure!(saved.drives.len() < most(&saved.vm), "it has as many drives as fit");
    let free = |n: &u32| !folder.join(id(*n) + ".qcow2").exists() && saved.drives.iter().all(|d| d.number != *n);
    let number = SLOTS.into_iter().find(free).context("files of old drives are in the way in the VM's folder")?;
    let drive = Drive { number, size };
    let file = folder.join(drive.file());
    tool.blank(&file, size).inspect_err(|_| drop(std::fs::remove_file(&file)))?;
    Ok(drive)
}

/// Writes it down.
pub fn has(saved: &mut Saved, drive: &Drive) {
    if !saved.vm.is_iso() {
        saved.first.push(mount(drive, true));
    }
    saved.drives.push(drive.clone());
}

/// The way to a drive in the VM, as `$d`. A new one needs a moment to show.
fn find(number: u32) -> String {
    let look = "for s in /sys/block/sd*; do [ \"$(tail -c +5 $s/device/vpd_pg80 2>/dev/null)\" = ID ] && d=${s##*/}; done";
    // A small Linux may not have the part for such drives in use yet.
    format!("modprobe -q sd_mod; d=; for i in $(seq 50); do {}; [ -z \"$d\" ] || break; sleep 0.1; done; ", look.replace("ID", &id(number)))
}

/// Uses all of a disk that was made larger. 0 is the system's own.
pub fn fill(number: u32) -> String {
    if number == 0 {
        "echo ', +' | sfdisk -q --no-reread --force -N 1 /dev/vda && partx -u /dev/vda && r=/dev/vda1 && if [ -e /dev/mapper/system-root ]; then r=/dev/mapper/system-root; pvresize -q /dev/vda1 && lvextend -q -l +100%FREE $r; fi && resize2fs $r".into()
    } else {
        // Without a file system of ours there is nothing to do.
        format!("{}[ \"$(blkid -s LABEL -o value /dev/$d)\" = {} ] || exit 0; mountpoint -q /mnt/{1} || e2fsck -fp /dev/$d; resize2fs /dev/$d", find(number), id(number))
    }
}

/// Before a drive is taken out of a running VM.
pub fn let_go(number: u32) -> String {
    let id = id(number);
    format!("if mountpoint -q /mnt/{id}; then umount /mnt/{id} 2>/dev/null || {{ echo 'a program in the VM still uses the drive. Close it first'; exit 1; }}; fi; sync; {}", forget(number).run)
}

/// Lets a ready-made system use the drive from its next start. Only a new one
/// is formatted, and only if nothing at all is on it.
pub fn mount(drive: &Drive, new: bool) -> First {
    let id = drive.id();
    let format = if new { format!("[ -n \"$(blkid /dev/$d)\" ] || mkfs.ext4 -q -L {id} /dev/$d; ") } else { String::new() };
    let run = format!(
        "{}[ -n \"$d\" ] || exit 0; {format}mkdir -p /mnt/{id}; \
         grep -q ' /mnt/{id} ' /etc/fstab || echo 'LABEL={id} /mnt/{id} ext4 defaults,nofail 0 2' >> /etc/fstab; \
         mountpoint -q /mnt/{id} || mount /mnt/{id}; {}",
        find(drive.number),
        if new { format!("chown 1000:1000 /mnt/{id}") } else { "true".into() }
    );
    First { root: true, run }
}

fn forget(number: u32) -> First {
    let id = id(number);
    First { root: true, run: format!("sed -i '\\, /mnt/{id} ,d' /etc/fstab; rmdir /mnt/{id} 2>/dev/null; true") }
}

impl Microman {
    fn add_drive(&mut self, name: &str, size: u64, cx: &mut Context<Self>) {
        if self.machine(name).is_some_and(|m| m.running) {
            return self.ask_vm(name, json!({ "op": "add-drive", "mb": size }), cx);
        }
        self.work(name, "Making the drive", cx, move |w| {
            let drive = make(&w.tool(), &w.place, size)?;
            Saved::change(&w.place, |s| has(s, &drive)).inspect_err(|_| drop(std::fs::remove_file(w.place.join(drive.file()))))
        }, |_, _, _, _| ());
    }

    fn enlarge_drive(&mut self, name: &str, number: u32, size: u64, cx: &mut Context<Self>) {
        self.sizes.drive = None;
        if self.machine(name).is_some_and(|m| m.running) {
            return self.ask_vm(name, json!({ "op": "grow", "drive": number, "mb": size }), cx);
        }
        self.work(name, "Making the drive larger", cx, move |w| {
            w.tool().grow(&w.place.join(id(number) + ".qcow2"), size)?;
            Saved::change(&w.place, |s| {
                if let Some(d) = s.drives.iter_mut().find(|d| d.number == number) {
                    d.size = size;
                    if !s.vm.is_iso() {
                        s.first.push(First { root: true, run: fill(number) });
                    }
                }
            })
        }, |_, _, _, _| ());
    }

    fn remove_drive(&mut self, name: &str, number: u32, cx: &mut Context<Self>) {
        if self.machine(name).is_some_and(|m| m.running) {
            return self.ask_vm(name, json!({ "op": "remove-drive", "drive": number }), cx);
        }
        self.work(name, "Removing the drive", cx, move |w| {
            let saved = Saved::load(&w.place)?;
            let Some(drive) = saved.drives.iter().find(|d| d.number == number) else { return Ok(saved) };
            let changed = Saved::change(&w.place, |s| {
                s.drives.retain(|d| d.number != number);
                if !s.vm.is_iso() {
                    s.first.push(forget(number));
                }
            })?;
            match std::fs::remove_file(w.place.join(drive.file())) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(changed),
            }
        }, |_, _, _, _| ());
    }

    /// One row for each, and one to add another.
    pub fn drive_rows(&self, i: usize, locked: bool, cx: &mut Context<Self>) -> Vec<Div> {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let locked = locked || self.locked(&m.vm.name);
        let place = self.place(&m.vm);
        let mut rows: Vec<_> = m.saved.drives.iter().map(|d| {
            let taken = place.join(d.file()).metadata().map_or(0, |f| f.len());
            let where_ = if m.vm.is_iso() { "Format it in the VM".to_owned() } else { format!("In the VM as /mnt/{}", d.id()) };
            let (name, number, had) = (m.vm.name.clone(), d.number, d.size);
            let growing = self.sizes.drive == Some(number) && !locked;
            let typed = self.typed_size(2, cx);
            let larger = growing.then(|| {
                let name = name.clone();
                h_flex().items_start().gap_1().child(self.size_field(2, Some(i), cx)).child(
                    Button::new(("enlarge-drive", number as usize)).label("Enlarge").primary().small().disabled(!matches!(&typed, Ok(mb) if *mb > had)).on_click(cx.listener(move |this, _, _, cx| {
                        if let Ok(size) = this.typed_size(2, cx) {
                            this.enlarge_drive(&name, number, size, cx);
                        }
                    })),
                )
            });
            let show = (!growing).then(|| value(amount(d.size), &t));
            let pencil = Button::new(("grow-drive", number as usize)).icon(icon("pencil")).ghost().disabled(locked).accessibility_label(format!("Enlarge hard drive {number}")).tooltip("Make it larger").on_click(cx.listener(move |this, _, window, cx| {
                this.sizes.grow(if growing { None } else { Some((number, had)) }, window, cx);
                cx.notify();
            }));
            row("hard-drive", format!("Hard drive {number}"), format!("{where_}. Takes {} on this PC now", crate::machines::size(taken)), &t).children(show).children(larger).child(pencil).child(
                Button::new(("remove-drive", number as usize))
                    .icon(icon("x"))
                    .ghost()
                    .disabled(locked)
                    .accessibility_label(format!("Remove hard drive {number}"))
                    .tooltip("Remove the drive")
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let name = name.clone();
                        sure(cx.entity(), format!("Remove hard drive {number} from {name}?"), "Everything on it is deleted for good.", "Remove drive", window, cx, move |this, _, cx| this.remove_drive(&name, number, cx));
                    })),
            )
        }).collect();
        let full = rows.len() >= most(&m.vm);
        let about = if full { "It has as many as fit" } else { "For data || For data. It is in backups, but a snapshot does not bring it back, and clones do not get it. It can be made larger later, not smaller. A ready-made system formats it and opens it at once, or at its next start" };
        let more = row("plus", "Another hard drive", about, &t);
        rows.push(if locked || full || self.sizes.drive.is_some() { more } else {
            let typed = self.typed_size(2, cx);
            let name = m.vm.name.clone();
            more.child(self.size_field(2, Some(i), cx)).child(
                Button::new("add-drive").label("Add").accessibility_label("Add hard drive").icon(icon("plus")).small().disabled(typed.is_err()).on_click(cx.listener(move |this, _, _, cx| {
                    if let Ok(size) = this.typed_size(2, cx) {
                        this.add_drive(&name, size, cx);
                    }
                })),
            )
        });
        rows
    }

    /// The serial console, for a VM that is used without a screen.
    pub fn console_card(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let m = &self.machines[i];
        let about = if m.vm.is_iso() {
            "Text only, such as for a server || Its first serial port: COM1 in Windows, ttyS0 in Linux. A Linux from an ISO file uses it with console=ttyS0 on its kernel line, and systemctl enable --now serial-getty@ttyS0"
        } else {
            "Text only, such as for a server || Its first serial port. It shows how the VM starts, and then a login to type in. It needs no network"
        };
        let (open, first) = (m.vm.name.clone(), m.vm.name.clone());
        card("Serial console", &t, vec![
            row("square-terminal", "Console", about, &t).child(
                Button::new("open-console").label("Open").accessibility_label("Open the console").small().disabled(!m.running).on_click(cx.listener(move |this, _, _, cx| {
                    this.show_console(&open, true, cx);
                    this.open_tiles(vec![open.clone()], cx);
                })),
            ),
            row("monitor", "Show it instead of the screen", "The screen is still there, with a button", &t).child(
                Switch::new("headless").accessibility_label("Show the console instead of the screen").checked(m.saved.headless).disabled(m.vm.master).on_click(cx.listener(move |this, on: &bool, _, cx| {
                    let on = *on;
                    this.adjust(&first, cx, |s| s.headless = on);
                })),
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::{Drive, is_drive, most, mount};
    use crate::template::Vm;

    #[test]
    fn only_drives_are_drives() {
        for good in ["drive-2.qcow2", "drive-12.qcow2"] {
            assert!(is_drive(good));
        }
        for bad in ["disk.qcow2", "drive-.qcow2", "drive-2.qcow2.part", "../drive-2.qcow2", "drive-2/../a.qcow2", "drive-99999.qcow2", ""] {
            assert!(!is_drive(bad), "{bad}");
        }
        let d = Drive { number: 3, size: 1024 };
        assert!(is_drive(&d.file()));
        assert!(mount(&d, true).run.contains("mkfs") && !mount(&d, false).run.contains("mkfs"));
        let (iso, fast) = (Vm { system: crate::template::ISO.into(), virtio: false, ..Vm::default() }, Vm::default());
        assert_eq!((most(&iso), most(&fast)), (3, 8));
    }
}
