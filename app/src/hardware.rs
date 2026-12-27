//! Processors, memory, disk and network adapters of a VM.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};

use crate::sure::sure;
use crate::networks::Pick;
use crate::sizes::amount;
use crate::template::{Mode, Vm};
use crate::look::{card, row, tall, value};
use crate::{Microman, Page, icon, note, option};

/// Windows gets slow when it has less than this to itself.
const WINDOWS_GB: u64 = 6;

/// What this PC has.
#[derive(Clone, Copy)]
pub struct Host {
    pub cpus: u64,
    pub memory_gb: u64,
}

pub fn host() -> Host {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the length is set as the call requires.
    let (cpus, found) = unsafe { (GetActiveProcessorCount(ALL_PROCESSOR_GROUPS), GlobalMemoryStatusEx(&mut m)) };
    // Windows reports a little less than is installed.
    let gb = if found == 0 { 0 } else { (m.ullTotalPhys + (1 << 29)) >> 30 };
    Host { cpus: cpus.max(1).into(), memory_gb: gb.max(2) }
}

/// Usual sizes up to `most`, and the current one if it is something else.
fn sizes(usual: &[u64], now: u64, most: u64) -> Vec<u64> {
    let mut all: Vec<_> = usual.iter().copied().filter(|n| *n <= most).chain([now]).collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// Why the VM cannot start with this hardware.
pub fn problem(vm: &Vm, host: Host) -> Option<String> {
    if vm.cpus > host.cpus {
        return Some(format!("This PC has {} processors.", host.cpus));
    }
    (vm.memory >= host.memory_gb << 10).then(|| format!("This PC has {} GB of memory.", host.memory_gb))
}

impl Microman {
    fn vm_at(&mut self, i: Option<usize>) -> &mut Vm {
        match i {
            Some(i) => &mut self.machines[i].vm,
            None => &mut self.draft,
        }
    }

    pub fn open_tab(&mut self, name: &str, tab: usize, cx: &mut Context<Self>) {
        if let Some(i) = self.machines.iter().position(|m| m.vm.name == name) {
            self.vm_tab = tab;
            self.go(Page::Vm(i), cx);
        }
    }

    /// For one VM, or for the one being made.
    pub fn hardware(&self, i: Option<usize>, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let vm = i.map_or(&self.draft, |i| &self.machines[i].vm);
        let running = i.is_some_and(|i| self.machines[i].running);
        let locked = running || vm.master || i.is_some_and(|i| !self.machines[i].busy.is_empty());
        // Disks can also change while it runs.
        let fixed = vm.master || i.is_some_and(|i| !self.machines[i].busy.is_empty() || self.locked(&self.machines[i].vm.name));
        // Ready-made systems take processors and memory while they run.
        let still = fixed || running && vm.is_iso();
        let host = self.host;

        let step = |id: &'static str, image: &'static str, name: &'static str, off: bool, f: fn(&mut Vm)| {
            Button::new(id).icon(icon(image)).small().ghost().disabled(off).accessibility_label(name).on_click(cx.listener(
                move |this, _, _, cx| {
                    f(this.vm_at(i));
                    this.check(cx);
                },
            ))
        };
        let choices = |values: Vec<u64>, now: u64, unit: &'static str, set: fn(&mut Vm, u64)| {
            values.into_iter().map(move |n| {
                let name = format!("{n}{unit}");
                (n, n == now, name, set)
            }).collect::<Vec<_>>()
        };
        let chips = |choices: Vec<(u64, bool, String, fn(&mut Vm, u64))>| {
            let chips = choices.into_iter().map(|(n, chosen, name, set)| {
                option(&name, &t, chosen).on_click(cx.listener(move |this, _, _, cx| {
                    set(this.vm_at(i), n);
                    this.check(cx);
                }))
            });
            h_flex().min_w_0().gap_1().flex_wrap().children(chips.collect::<Vec<_>>())
        };

        // What is fixed shows as text.
        let cpus = {
            let about = format!("This PC has {}. VMs share them, so together they may have more.", host.cpus);
            let usual = sizes(&[1, 2, 4, 6, 8, 12, 16, 24, 32, 48, 64], vm.cpus, host.cpus);
            if still { row("cpu", "Processors", about, &t).child(value(vm.cpus.to_string(), &t)) } else {
                tall("cpu", "Processors", about, &t,
                        h_flex()
                            .items_start()
                            .gap_1()
                            .child(step("fewer-cpus", "minus", "One processor less", vm.cpus <= 1, |vm| vm.cpus -= 1))
                            .child(chips(choices(usual, vm.cpus, "", |vm, n| vm.cpus = n)).id("cpus"))
                            .child(step("more-cpus", "plus", "One processor more", vm.cpus >= host.cpus, |vm| vm.cpus += 1)))
            }
        };

        let others: u64 = self.machines.iter().enumerate().filter(|(n, m)| m.running && Some(*n) != i).map(|(_, m)| m.vm.memory).sum();
        let wanted = self.typed_size(0, cx).unwrap_or(vm.memory);
        let tight = others + wanted + (WINDOWS_GB << 10) > host.memory_gb << 10;
        let used = if others == 0 { "No other VM is running.".to_owned() } else { format!("Other running VMs use {}.", amount(others)) };
        let memory = row("memory-stick", "Memory", format!("This PC has {} GB. {used}", host.memory_gb), &t);
        let memory = if still { memory.child(value(amount(vm.memory), &t)) } else { memory.child(self.size_field(0, i, cx)) };
        let about = "The most it may grow to. It takes only the space it uses, and can be made larger later, not smaller.";
        let disk = row("hard-drive", "Disk", about, &t);
        let disk = if fixed { disk.child(value(amount(vm.disk), &t)) } else { disk.child(self.size_field(1, i, cx)) };
        let tight = (tight && !still).then(|| div().pl_1().text_sm().text_color(t.warning).child("Too much memory together with the VMs running now."));

        let adapters = vm.networks.iter().enumerate().map(|(a, on)| {
            let about = self.library.network(on).map(|n| n.about.clone()).unwrap_or_default();
            // On the New VM page the addresses are typed further down.
            let about = match vm.address(a).home(a) {
                Ok(h) if i.is_some() => format!("{} and {}. {about}", h.ip, h.ip6),
                _ => about,
            };
            let network = self.library.network(on).map_or(on.clone(), |n| if n.vlan > 0 { format!("{}, VLAN {}", n.name, n.vlan) } else { n.name.clone() });
            let open = self.networks.choosing == Some(a) && !locked;
            let line = row("network", format!("Adapter {}", a + 1), about, &t).child(value(network, &t)).child(
                h_flex()
                .id(("adapter", a))
                .gap_1()
                .child(Button::new("change").label(if open { "Done" } else { "Change" }).accessibility_label(format!("Change adapter {}", a + 1)).small().disabled(locked).on_click(cx.listener(move |this, _, _, cx| {
                    this.networks.choosing = if open { None } else { Some(a) };
                    cx.notify();
                })))
                .children(i.map(|_| {
                    Button::new("addresses").label("Addresses").accessibility_label(format!("Addresses of adapter {}", a + 1)).small().on_click(cx.listener(move |this, _, window, cx| {
                        this.vm_login.show(a, window, cx);
                        this.vm_login.of(None);
                        this.vm_tab = 5;
                        cx.notify();
                    }))
                }))
                .child(
                    Button::new("remove")
                        .icon(icon("x"))
                        .ghost()
                        .disabled(locked)
                        .accessibility_label(format!("Remove adapter {}", a + 1))
                        .tooltip("Remove adapter")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            // A VM that is not made yet has nothing to lose.
                            let Some(at) = i else {
                                this.draft.remove_adapter(a);
                                let left = this.draft.networks.len();
                                this.new_login.removed(a, left, window, cx);
                                this.networks.choosing = None;
                                return this.check(cx);
                            };
                            let name = this.machines[at].vm.name.clone();
                            sure(cx.entity(), format!("Remove adapter {} from {name}?", a + 1), "Its network and addresses are lost.", "Remove adapter", window, cx, move |this, _, cx| {
                                // The list of VMs may have changed meanwhile.
                                this.change(&name, cx, |m| {
                                    if a < m.vm.networks.len() {
                                        m.vm.remove_adapter(a);
                                    }
                                });
                                this.vm_login.of(None);
                                this.networks.choosing = None;
                            });
                        })),
                ));
            let list = open.then(|| {
                let pick: Pick = Rc::new(move |this, id, cx| {
                    this.vm_at(i).networks[a] = id;
                    this.networks.choosing = None;
                    this.check(cx);
                });
                div().px_4().pb_4().child(self.network_list("adapter-networks", on, true, pick, cx))
            });
            v_flex().child(line).children(list)
        });
        let mut adapters: Vec<_> = adapters.collect();
        let add = Button::new("add-adapter")
            .label("Add adapter")
            .icon(icon("plus"))
            .small()
            .disabled(locked || vm.networks.len() >= crate::template::MAX_ADAPTERS)
            .tooltip("With addresses of its own")
            .on_click(cx.listener(move |this, _, _, cx| {
                let usual = this.settings.network.clone();
                this.vm_at(i).networks.push(usual);
                this.check(cx);
            }));
        let none = if adapters.is_empty() { "None. This VM has no network at all." } else { "Up to 8, each with its own cable and addresses" };
        adapters.push(row("plus", "Another adapter", none, &t).child(add));
        let bridged = vm.networks.iter().any(|id| self.library.network(id).is_some_and(|n| n.mode == Mode::Bridged));
        let mixed = vm.networks.iter().any(|n| *n != vm.networks[0]);
        v_flex()
            .gap_6()
            .when(locked, |d| {
                d.child(note(
                    if running && vm.is_iso() {
                        "Shut down the VM to change its processors, memory or adapters || Disks can be made larger, and drives added or removed, while it runs."
                    } else if running {
                        "Shut down the VM to change its adapters || Processors, memory and disks change while it runs. Less memory counts from the next start."
                    } else if !vm.master {
                        "Wait until the work on this VM is done."
                    } else {
                        "A master template cannot change || A master template cannot change. Make a new version of it."
                    }
                    .into(),
                    &t,
                ))
            })
            .child(card("Processors, memory and disk", &t, [cpus, memory, disk].into_iter().chain(i.map(|i| self.drive_rows(i, fixed, cx)).unwrap_or_default()).collect()).children(tight).children(problem(vm, host).map(|p| div().pl_1().text_sm().text_color(t.danger).child(p))))
            .when(vm.is_iso(), |d| d.child(self.dvd_card(i, locked, cx)))
            .child(self.security_card(i, locked, cx))
            .children(i.filter(|i| !self.machines[*i].vm.master).map(|i| self.usb_card(i, locked, cx)))
            .children(i.filter(|i| !self.machines[*i].vm.master).map(|i| self.console_card(i, cx)))
            .child(
                card("Network adapters", &t, adapters)
                    .when(mixed, |d| {
                        d.child(warning(
                            "This VM is on several networks, so a program in it can pass data between them. For a PAW, use one.",
                            &t,
                        ))
                    })
                    .when(bridged && vm.allow.is_some(), |d| {
                        d.child(warning("The allow-list does not work on a bridged adapter.", &t))
                    }),
            )
    }
}

fn warning(text: &'static str, t: &Theme) -> Div {
    h_flex()
        .items_start()
        .gap_2()
        .text_sm()
        .child(icon("triangle-alert").text_color(t.warning))
        .child(div().flex_1().min_w_0().max_w(px(640.)).child(text))
}

#[cfg(test)]
mod tests {
    use super::{Host, host, problem, sizes};
    use crate::template::Vm;

    #[test]
    fn choices_fit_this_pc_and_keep_the_current_one() {
        assert_eq!(sizes(&[1, 2, 4, 8, 16], 3, 8), [1, 2, 3, 4, 8]);
        // From a template made on a larger PC.
        assert_eq!(sizes(&[1, 2, 4, 8, 16], 16, 4), [1, 2, 4, 16]);
        let small = Host { cpus: 4, memory_gb: 16 };
        assert!(problem(&Vm { cpus: 4, memory: 8192, ..Vm::default() }, small).is_none());
        assert!(problem(&Vm { cpus: 5, memory: 8192, ..Vm::default() }, small).unwrap().contains("4 processors"));
        assert!(problem(&Vm { cpus: 4, memory: 16384, ..Vm::default() }, small).unwrap().contains("16 GB"));
        let here = host();
        assert!(here.cpus >= 1 && here.memory_gb >= 2);
    }
}
