//! Amounts of memory and disk: typed exactly, in MB, GB or TB.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize as _, Deserializer, Serializer};

use serde_json::json;

use crate::template::Vm;
use crate::{Microman, Page, named, store};

/// The system disk has a partition table that ends here.
const MOST_DISK: u64 = 2 << 20;
const LEAST_MEMORY: u64 = 2048;

/// Least memory, and least and most disk. An installer knows itself what it needs.
pub fn limits(system: &str) -> (u64, u64, u64) {
    match system {
        crate::template::ISO => (256, 1024, 16 << 20),
        crate::builder::ALPINE => (512, 16 << 10, MOST_DISK),
        _ => (LEAST_MEMORY, store::IMAGE_GB << 10, MOST_DISK),
    }
}

/// 1 GB is 1024 MB, as Windows counts.
const UNITS: [(&str, u64); 3] = [("MB", 1), ("GB", 1 << 10), ("TB", 1 << 20)];
const NAMES: [&str; 3] = ["Memory", "Disk", "New drive"];

/// MB in a text such as "1536", "1.5 GB" or "2TB". `unit` is for a bare number.
pub fn read(text: &str, unit: u64) -> Result<u64, String> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_alphabetic()).unwrap_or(text.len());
    let (number, name) = text.split_at(split);
    let unit = match name.trim() {
        "" => unit,
        name => UNITS.iter().find(|u| u.0.eq_ignore_ascii_case(name)).ok_or("Use MB, GB or TB")?.1,
    };
    let number = number.trim().replace(',', ".");
    let plain = !number.is_empty() && number.chars().all(|c| c.is_ascii_digit() || c == '.');
    let mb = number.parse::<f64>().ok().filter(|_| plain).ok_or("Type a number, such as 12 or 1.5")? * unit as f64;
    if mb > (1u64 << 40) as f64 {
        return Err("That is too much".into());
    }
    Ok(mb.round() as u64)
}

/// The number and unit that say exactly this many MB.
fn parts(mb: u64) -> (String, u64) {
    UNITS
        .iter()
        .rev()
        .filter(|u| mb >= u.1)
        .map(|u| (format!("{}", mb as f64 / u.1 as f64), u.1))
        .find(|(n, _)| n.split('.').nth(1).is_none_or(|d| d.len() <= 2))
        .unwrap_or((mb.to_string(), 1))
}

pub fn amount(mb: u64) -> String {
    let (number, unit) = parts(mb);
    format!("{number} {}", UNITS.iter().find(|u| u.1 == unit).expect("one of them").0)
}

/// How a VM's file holds a disk's size: in GB as ever, or as "1500 MB".
pub mod disk {
    use super::*;

    pub fn serialize<S: Serializer>(mb: &u64, s: S) -> Result<S::Ok, S::Error> {
        if mb % 1024 == 0 { s.serialize_u64(mb / 1024) } else { s.serialize_str(&format!("{mb} MB")) }
    }

    pub fn deserialize<'d, D: Deserializer<'d>>(d: D) -> Result<u64, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
        read(&text, 1024).map_err(serde::de::Error::custom)
    }
}

/// The fields, the last for one more drive. One set is enough, as only one VM's hardware shows at a time.
pub struct Form {
    /// The VM whose amounts are in the fields, "" for the new one.
    of: Option<String>,
    fields: [Entity<InputState>; 3],
    units: [u64; 3],
    /// What the VM had when they were filled in.
    seen: [u64; 2],
    /// The drive that is made larger with the last field.
    pub drive: Option<u32>,
}

impl Form {
    pub fn new(window: &mut Window, cx: &mut Context<Microman>) -> (Self, Vec<Subscription>) {
        let fields = ["", "", "64"].map(|n| cx.new(|cx| InputState::new(window, cx).default_value(n)));
        let follow = [0, 1, 2].map(|n| {
            cx.subscribe(&fields[n], move |this: &mut Microman, _, e: &InputEvent, cx| {
                match e {
                    InputEvent::PressEnter { .. } => this.save_size(n, cx),
                    InputEvent::Change => this.draft_size(n, cx),
                    _ => {}
                }
                cx.notify();
            })
        });
        (Form { of: None, fields, units: [1024; 3], seen: [0; 2], drive: None }, follow.into())
    }

    /// Opens the last field for a drive that exists, or for a new one.
    pub fn grow(&mut self, drive: Option<(u32, u64)>, window: &mut Window, cx: &mut App) {
        self.drive = drive.map(|d| d.0);
        let (number, unit) = parts(drive.map_or(64 << 10, |d| d.1));
        self.units[2] = unit;
        self.fields[2].update(cx, |f, cx| f.set_value(number, window, cx));
    }

    fn put(&mut self, n: usize, mb: u64, window: &mut Window, cx: &mut App) {
        let (number, unit) = parts(mb);
        (self.units[n], self.seen[n]) = (unit, mb);
        self.fields[n].update(cx, |f, cx| f.set_value(number, window, cx));
    }
}

fn sizes(vm: &mut Vm) -> [&mut u64; 2] {
    [&mut vm.memory, &mut vm.disk]
}

impl Microman {
    /// The VM whose hardware shows, None for the new one.
    fn sized(&self) -> Option<Option<usize>> {
        match self.page {
            Page::New => Some(None),
            Page::Vm(i) if i < self.machines.len() => Some(Some(i)),
            _ => None,
        }
    }

    fn sized_name(&self) -> Option<String> {
        self.sized().map(|i| i.map_or(String::new(), |i| self.machines[i].vm.name.clone()))
    }

    /// Making a disk smaller would cut off files.
    fn smallest_disk(&self, i: Option<usize>) -> u64 {
        match i {
            Some(i) => self.machines[i].vm.disk,
            None => self.machine(&self.draft.clone_of).map_or(limits(&self.draft.system).1, |m| m.vm.disk),
        }
    }

    /// Fills the fields when another VM shows, or when its amounts were changed elsewhere.
    pub fn fill_sizes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.sized() else {
            self.sizes.of = None;
            return;
        };
        if i.is_none() {
            self.draft.disk = self.draft.disk.max(self.smallest_disk(None));
        }
        let name = self.sized_name();
        let vm = i.map_or(&self.draft, |i| &self.machines[i].vm);
        for (n, now) in [vm.memory, vm.disk].into_iter().enumerate() {
            if self.sizes.of != name || self.sizes.seen[n] != now {
                self.sizes.put(n, now, window, cx);
            }
        }
        if self.sizes.of != name {
            self.sizes.drive = None;
        }
        self.sizes.of = name;
    }

    /// What a field says in MB, if the VM can have it.
    pub fn typed_size(&self, n: usize, cx: &App) -> Result<u64, String> {
        let mb = read(&self.sizes.fields[n].read(cx).value(), self.sizes.units[n])?;
        let i = self.sized().ok_or("No VM")?;
        if n == 2 {
            return match mb {
                0 => Err("At least 1 MB".into()),
                m if m > 16 << 20 => Err(format!("At most {}", amount(16 << 20))),
                m => Ok(m),
            };
        }
        let old = i.map(|i| [self.machines[i].vm.memory, self.machines[i].vm.disk][n]);
        if old == Some(mb) {
            return Ok(mb);
        }
        let pc = self.host.memory_gb << 10;
        let (least, _, most) = limits(i.map_or(&self.draft.system, |i| &self.machines[i].vm.system));
        let least = if n == 0 { least } else { self.smallest_disk(i) };
        match n {
            0 if mb >= pc => Err(format!("This PC has {}, and Windows needs some of it", amount(pc))),
            0 if mb < least => Err(format!("At least {}", amount(least))),
            1 if mb > most => Err(format!("At most {}", amount(most))),
            1 if mb < least && i.is_some() => Err(format!("It has {} now, and a disk cannot be made smaller", amount(least))),
            1 if mb < least => Err(format!("At least {}, the size of what it starts from", amount(least))),
            _ => Ok(mb),
        }
    }

    /// A new VM has at once what is typed.
    fn draft_size(&mut self, n: usize, cx: &mut Context<Self>) {
        if n == 2 || self.sized() != Some(None) || self.sizes.of.as_deref() != Some("") {
            return;
        }
        if let Ok(mb) = self.typed_size(n, cx) {
            *sizes(&mut self.draft)[n] = mb;
            self.sizes.seen[n] = mb;
        }
    }

    /// An existing one gets it when asked: a disk that has grown stays so.
    fn save_size(&mut self, n: usize, cx: &mut Context<Self>) {
        let Some(Some(i)) = self.sized().filter(|_| n < 2 && self.sizes.of == self.sized_name()) else { return };
        let m = &self.machines[i];
        if m.running && n == 0 && m.vm.is_iso() || m.vm.master || !m.busy.is_empty() || self.locked(&m.vm.name) {
            return;
        }
        if let Ok(mb) = self.typed_size(n, cx) {
            if m.running && n == 1 {
                let name = m.vm.name.clone();
                return if mb > m.vm.disk { self.ask_vm(&name, json!({ "op": "grow", "drive": 0, "mb": mb }), cx) };
            }
            *sizes(&mut self.machines[i].vm)[n] = mb;
            self.check(cx);
        }
    }

    /// The field, its units and what is wrong with it.
    pub fn size_field(&self, n: usize, i: Option<usize>, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let typed = self.typed_size(n, cx);
        let units = UNITS.into_iter().map(|(name, unit)| {
            named(format!("{} in {name}", NAMES[n]).into(), name, None, &t, self.sizes.units[n] == unit).on_click(cx.listener(move |this, _, _, cx| {
                this.sizes.units[n] = unit;
                this.draft_size(n, cx);
                cx.notify();
            }))
        });
        let units: Vec<_> = units.collect();
        let changed = n < 2 && i.is_some_and(|i| typed != Ok([self.machines[i].vm.memory, self.machines[i].vm.disk][n]));
        let save = Button::new(("save-size", n))
            .label("Save")
            .primary()
            .small()
            .disabled(typed.is_err())
            .accessibility_label(format!("Save {}", NAMES[n].to_lowercase()))
            .on_click(cx.listener(move |this, _, _, cx| this.save_size(n, cx)));
        v_flex()
            .flex_none()
            .items_end()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .when(changed, |d| d.child(save))
                    .child(div().w(px(110.)).child(Input::new(&self.sizes.fields[n]).aria_label(format!("{} amount", NAMES[n]))))
                    .children(units),
            )
            .children(typed.err().map(|e| div().max_w(px(330.)).text_xs().text_right().text_color(t.danger).child(e)))
    }
}

#[cfg(test)]
mod tests {
    use super::{amount, read};
    use crate::template::Vm;

    #[test]
    fn amounts_are_exact() {
        for (text, unit, mb) in [("3333", 1, 3333), ("1.5", 1024, 1536), ("1,5 tb", 1, 1536 << 10), ("2TB", 1, 2 << 20), (" 70000 MB ", 1024, 70000)] {
            assert_eq!(read(text, unit), Ok(mb), "{text}");
        }
        for wrong in ["", "GB", "-1", "1e3", "12 KB", "1.2.3", "inf", "99999999999 TB"] {
            assert!(read(wrong, 1024).is_err(), "{wrong}");
        }
        for (mb, text) in [(0, "0 MB"), (512, "512 MB"), (1536, "1.5 GB"), (3333, "3333 MB"), (65536, "64 GB"), (1536 << 10, "1.5 TB"), (70000, "70000 MB"), (2 << 20, "2 TB")] {
            assert_eq!(amount(mb), text);
            assert_eq!(read(text, 1), Ok(mb));
        }
        assert!((0..300_000).all(|mb| read(&amount(mb), 1) == Ok(mb)));
    }

    #[test]
    fn older_files_are_read() {
        let vm: Vm = serde_json::from_str(r#"{"name":"a","memory":2048,"disk":128}"#).unwrap();
        assert_eq!((vm.memory, vm.disk), (2048, 128 << 10));
        assert!(serde_json::to_string(&vm).unwrap().contains(r#""disk":128,"#));
        let odd = Vm { disk: 70001, ..vm };
        let text = serde_json::to_string(&odd).unwrap();
        assert!(text.contains(r#""disk":"70001 MB""#));
        assert_eq!(serde_json::from_str::<Vm>(&text).unwrap(), odd);
    }
}
