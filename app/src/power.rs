//! Shutting down, restarting and switching off a running VM.

use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use serde_json::json;

use crate::runner::State;
use crate::sure::sure;
use crate::{Microman, icon};

/// What to do, an icon, what it means, and the request to the VM's process.
struct Way {
    name: &'static str,
    image: &'static str,
    about: &'static str,
    ask: &'static str,
    /// What is not saved in the VM is lost.
    hard: bool,
}

const WAYS: [Way; 4] = [
    Way { name: "Shut down", image: "power", about: "Asks the system in the VM", ask: "shutdown", hard: false },
    Way { name: "Reboot", image: "rotate-cw", about: "Asks the system in the VM to shut down, and starts it again", ask: "reboot", hard: false },
    Way { name: "Reset", image: "zap", about: "At once, like the reset button of a PC", ask: "reset", hard: true },
    Way { name: "Power off", image: "power-off", about: "At once, like pulling the plug", ask: "kill", hard: true },
];

fn run(way: &'static Way, name: &str, app: &Entity<Microman>, window: &mut Window, cx: &mut App) {
    let (name, op) = (name.to_owned(), json!({ "op": way.ask }));
    if !way.hard {
        return app.update(cx, |this, cx| this.ask_vm(&name, op, cx));
    }
    let text = format!("{}: what is not saved in it is lost. Use this only if it no longer answers.", way.about);
    sure(app.clone(), format!("{} {name}?", way.name), text, way.name, window, cx, move |this, _, cx| this.ask_vm(&name, op, cx));
}

/// The four of them, in a menu.
pub fn items(menu: PopupMenu, app: &Entity<Microman>, name: &str) -> PopupMenu {
    WAYS.iter().fold(menu, |menu, way| {
        let (app, name) = (app.clone(), name.to_owned());
        menu.item(PopupMenuItem::new(way.name).icon(icon(way.image)).on_click(move |_, window, cx| run(way, &name, &app, window, cx)))
    })
}

/// Start, and the four of them, for all VMs that are selected.
impl Microman {
    pub fn power_many(&self, names: &[String], cx: &Context<Self>) -> Vec<Button> {
        let (on, off): (Vec<_>, Vec<_>) = names.iter().cloned().partition(|n| self.machines.iter().any(|m| m.vm.name == *n && m.running));
        let none = on.is_empty();
        let start = Button::new("start-many").label("Start").icon(icon("play")).small().accessibility_label("Start the selected VMs").disabled(off.is_empty()).on_click(cx.listener(move |this, _, _, cx| {
            for name in &off {
                this.start(name, cx);
            }
        }));
        let ways = WAYS.iter().map(|way| {
            let (app, on) = (cx.entity(), on.clone());
            Button::new(SharedString::from(format!("{}-many", way.ask))).label(way.name).icon(icon(way.image)).small().tooltip(way.about).accessibility_label(format!("{} the selected VMs", way.name)).disabled(none).on_click(move |_, window, cx| {
                let names = on.clone();
                let ask = move |this: &mut Self, cx: &mut Context<Self>| names.iter().for_each(|n| this.ask_vm(n, json!({ "op": way.ask }), cx));
                if !way.hard {
                    return app.update(cx, |this, cx| ask(this, cx));
                }
                let text = format!("{}: {}. What is not saved in them is lost. Use this only if they no longer answer.", way.about, on.join(", "));
                let title = format!("{} {} {}?", way.name, on.len(), if on.len() == 1 { "VM" } else { "VMs" });
                sure(app.clone(), title, text, way.name, window, cx, move |this, _, cx| ask(this, cx));
            })
        });
        std::iter::once(start).chain(ways).collect()
    }

    /// All but "Shut down", which has a button that is also "Start".
    pub fn power_buttons(&self, name: &str, cx: &Context<Self>) -> Vec<Button> {
        let state = self.machines.iter().find(|m| m.vm.name == name).map(|m| m.status.state);
        let going = matches!(state, Some(State::Stopping | State::Restarting));
        let button = |way: &'static Way| {
            let (app, name) = (cx.entity(), name.to_owned());
            let button = Button::new(way.ask).icon(icon(way.image)).accessibility_label(way.name).tooltip(if self.slim { format!("{}: {}", way.name, way.about) } else { way.about.to_owned() });
            let button = if self.slim { button } else { button.label(way.name) };
            button.disabled(!way.hard && (going || state == Some(State::Paused))).on_click(move |_, window, cx| run(way, &name, &app, window, cx))
        };
        WAYS[1..].iter().map(button).collect()
    }

    /// Only while there is a DVD in the VM.
    pub fn eject_button(&self, name: &str, place: &str, cx: &Context<Self>) -> Option<Button> {
        let vm = &self.machines.iter().find(|m| m.vm.name == name)?.vm;
        let dvds: Vec<_> = [&vm.dvd, &vm.dvd2].into_iter().filter(|d| !d.is_empty()).map(|d| self.iso_name(d)).collect();
        let (app, name) = (cx.entity(), name.to_owned());
        let button = Button::new(SharedString::from(format!("eject-{place}-{name}"))).icon(icon("eject")).accessibility_label(format!("Eject the DVD of {name}")).tooltip(format!("Eject {}", dvds.join(" and ")));
        let button = if place == "tile" { button::ButtonVariants::ghost(button).xsmall() } else { button };
        (!dvds.is_empty()).then(|| button.on_click(move |_, _, cx| app.update(cx, |this, cx| this.eject(&name, cx))))
    }
}
