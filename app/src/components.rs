//! The ready-made systems on this PC: making them, once a VM needs one or the
//! user asks for it, and where they come from.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::sure::sure;
use crate::builder::{self, ALPINE, Build, DEBIAN, KINDS};
use crate::look::{card, row};
use crate::machines::size;
use crate::template::Vm;
use crate::term::Terminal;
use crate::{Microman, icon, iso, store};

/// A system that is being made.
struct Work {
    id: &'static str,
    build: Arc<Build>,
    /// What its VM says, and whether that shows.
    console: Entity<Terminal>,
    open: bool,
}

#[derive(Default)]
pub struct Components {
    working: Vec<Work>,
    /// What went wrong last.
    failed: Vec<(&'static str, String)>,
    servers: Vec<Entity<InputState>>,
    /// "Not now" was chosen, until the next start.
    later: bool,
}

impl Components {
    pub fn new(settings: &crate::settings::Settings, window: &mut Window, cx: &mut Context<Microman>) -> (Self, Vec<Subscription>) {
        let mut follow = vec![];
        let servers = KINDS.iter().map(|k| {
            let now = settings.servers.get(k.id).cloned().unwrap_or_default();
            let field = cx.new(|cx| InputState::new(window, cx).default_value(now).placeholder(k.server));
            follow.push(cx.subscribe(&field, move |this: &mut Microman, field, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    let text = field.read(cx).value().trim().to_owned();
                    match text.as_str() {
                        "" => drop(this.settings.servers.remove(k.id)),
                        text if builder::check_server(text).is_ok() => drop(this.settings.servers.insert(k.id.into(), text.into())),
                        _ => {}
                    }
                    this.save_settings(cx);
                    cx.notify();
                }
            }));
            field
        });
        let servers = servers.collect();
        (Components { servers, ..Self::default() }, follow)
    }

    pub fn working(&self, system: &str) -> bool {
        self.working.iter().any(|w| w.id == system)
    }
}

/// "Installing Debian", or how much of the ISO file is here.
fn progress(b: &Build) -> String {
    let (done, all) = (b.download.done.load(Relaxed), b.download.size.load(Relaxed));
    if all > 0 && done < all { format!("Downloading Alpine: {} of {}", size(done), size(all)) } else {
        let step = b.step.lock().unwrap().clone();
        match b.number.load(Relaxed) {
            0 => step,
            n => format!("Step {n} of {}: {step}", b.steps()),
        }
    }
}

/// How much of the bar is full, in percent. The download comes before the steps.
fn share(b: &Build) -> f32 {
    let (done, all) = (b.download.done.load(Relaxed), b.download.size.load(Relaxed));
    match b.number.load(Relaxed) {
        0 if all > 0 => 100. * done as f32 / all as f32,
        _ => 100. * b.progress().0,
    }
}

fn lasted(b: &Build) -> String {
    let s = b.began.elapsed().as_secs();
    let spent = format!("{}:{:02}", s / 60, s % 60);
    if b.number.load(Relaxed) == 0 {
        return format!("{:.0} % of the download, {spent}", share(b));
    }
    let left = match b.progress().1 {
        s if s < 50. => "less than a minute left".to_owned(),
        s => format!("about {:.0} min left", (s / 60.).ceil()),
    };
    format!("{:.0} %, {left}, {spent} so far", share(b))
}

impl Microman {
    fn server(&self, system: &str) -> String {
        let usual = builder::kind(system).map_or("", |k| k.server);
        self.settings.servers.get(system).cloned().unwrap_or_else(|| usual.to_owned())
    }

    /// Whether a VM has to wait until its system is on this PC.
    pub fn system_missing(&self, vm: &Vm) -> bool {
        !vm.is_iso() && vm.clone_of.is_empty() && !store::images(&self.settings.image_folder).contains_key(vm.image())
    }

    /// Downloads and builds a system, or rebuilds it.
    pub fn get_system(&mut self, system: &str, cx: &mut Context<Self>) {
        let Some(kind) = builder::kind(system) else { return };
        if self.components.working(kind.id) {
            return;
        }
        self.components.failed.retain(|f| f.0 != kind.id);
        let build = Arc::new(Build::new(kind, &self.settings.image_folder));
        let file = builder::console(&self.settings.image_folder, kind.id);
        let console = cx.new(|cx| Terminal::new(crate::console::follow(file, None), cx));
        self.components.working.push(Work { id: kind.id, build: build.clone(), console, open: true });
        let (images, folder, kept) = (self.settings.image_folder.clone(), self.settings.iso_folder.clone(), self.kept_iso(iso::ALPINE));
        let source = self.iso_sources().into_iter().find(|s| s.id == iso::ALPINE);
        let servers = [self.server(ALPINE), self.server(DEBIAN)];
        let b = build.clone();
        let work = cx.background_executor().spawn(async move {
            let (found, file) = match kept {
                Some(file) => (None, file),
                None => {
                    b.say("Looking for Alpine");
                    let source = source.ok_or_else(|| anyhow::anyhow!("Alpine is not among the ISO files"))?;
                    let (found, file) = iso::fetch(&source, &folder, &b.download, true)?;
                    (Some(found), file)
                }
            };
            let made = builder::make(kind, &images, &file, [&servers[0], &servers[1]], &b);
            anyhow::Ok((found, file, made))
        });
        cx.spawn(async move |this, cx| {
            let mut work = std::pin::pin!(work);
            let result = loop {
                let tick = std::pin::pin!(cx.background_executor().timer(Duration::from_millis(500)));
                match futures::future::select(work.as_mut(), tick).await {
                    futures::future::Either::Left((result, _)) => break result,
                    futures::future::Either::Right(_) => drop(this.update(cx, |_, cx| cx.notify())),
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.components.working.retain(|w| w.id != kind.id);
                let result = result.and_then(|(found, file, made)| {
                    if let Some(found) = found {
                        this.keep_iso(iso::ALPINE, found, file);
                    }
                    made
                });
                match result {
                    Ok(()) => this.say(format!("{} is ready", kind.name), cx),
                    Err(e) => {
                        let stopped = build.stop.load(Relaxed) || build.download.stop.load(Relaxed);
                        // The VMs that waited for it would only try again.
                        this.to_make.retain(|vm| vm.image() != kind.id || !vm.clone_of.is_empty());
                        if !stopped {
                            this.components.failed.push((kind.id, format!("{e:#}")));
                            this.say(format!("{} was not made: {e:#}", kind.name), cx);
                        }
                    }
                }
                this.make_next(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn drop_system(&mut self, system: &str, cx: &mut Context<Self>) {
        if self.machines.iter().any(|m| !m.vm.is_iso() && m.vm.image() == system) || self.making {
            return self.say("VMs are built on it. Delete those first", cx);
        }
        if let Err(e) = store::drop_images(&self.settings.image_folder, system) {
            self.say(format!("It was not removed: {e:#}"), cx);
        }
        cx.notify();
    }

    /// What is being made now, above a page.
    pub fn making_lines(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let t = cx.theme().clone();
        let line = |w: &Work| {
            let (id, b, open) = (w.id, &w.build, w.open);
            let name = builder::kind(id).map_or(id, |k| k.name);
            let stop = b.clone();
            let begun = b.number.load(Relaxed) > 0;
            let top = h_flex()
                .gap_3()
                .child(spinner::Spinner::new())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).child(format!("Making {name}")))
                        .child(div().relative().truncate().text_sm().text_color(t.muted_foreground).children(crate::seen(format!("Making: {}", progress(b)))).child(progress(b))),
                )
                .child(div().relative().flex_none().text_sm().text_color(t.muted_foreground).children(crate::seen(format!("Time: {}", lasted(b)))).child(lasted(b)))
                .when(begun, |d| {
                    let label = if open { "Hide output" } else { "Show output" };
                    d.child(Button::new(SharedString::from(format!("output-{id}"))).label(label).icon(icon("square-terminal")).small().ghost().accessibility_label(label).on_click(cx.listener(move |this, _, _, cx| {
                        this.components.working.iter_mut().filter(|w| w.id == id).for_each(|w| w.open = !w.open);
                        cx.notify();
                    })))
                })
                .child(Button::new(SharedString::from(format!("stop-making-{id}"))).label("Stop").small().accessibility_label(format!("Stop making {name}")).on_click(move |_, _, _| {
                    stop.stop.store(true, Relaxed);
                    stop.download.stop.store(true, Relaxed);
                }));
            v_flex()
                .p_3()
                .gap_3()
                .rounded(t.radius)
                .border_1()
                .border_color(t.border)
                .child(top)
                .child(Progress::new(SharedString::from(format!("made-{id}"))).value(share(b)).accessibility_label(format!("How far {name} is")))
                .when(begun && open, |d| d.child(div().h(px(280.)).p_2().rounded(t.radius).overflow_hidden().bg(crate::termtheme::palette(cx).back).child(w.console.clone())))
        };
        self.components.working.iter().map(line).collect()
    }

    /// Offers the Linux for terminals at each start, as long as it is missing.
    pub fn terminal_offer(&self, cx: &mut Context<Self>) -> Option<Div> {
        let wanted = !self.settings.no_terminal_offer && !self.components.later && matches!(self.engine, crate::machines::Engine::Ready);
        if !wanted || self.components.working(ALPINE) || store::images(&self.settings.image_folder).contains_key(ALPINE) {
            return None;
        }
        let t = cx.theme().clone();
        let failed = self.components.failed.iter().find(|f| f.0 == ALPINE).map(|f| format!("Not installed: {}", f.1));
        let about = failed.unwrap_or_else(|| "A small Alpine Linux in a VM of its own. Downloads about 150 MB.".into());
        let line = row("square-terminal", "Install Linux for the terminals?", about, &t)
            .rounded(t.radius_lg)
            .border_1()
            .border_color(t.border)
            .child(Button::new("offer-install").label("Install").primary().small().accessibility_label("Install Linux for the terminals").on_click(cx.listener(|this, _, _, cx| this.get_system(ALPINE, cx))))
            .child(Button::new("offer-later").label("Not now").small().on_click(cx.listener(|this, _, _, cx| {
                this.components.later = true;
                cx.notify();
            })))
            .child(Button::new("offer-never").label("Don't ask again").small().ghost().tooltip("It stays in Settings, under Ready-made systems").on_click(cx.listener(|this, _, _, cx| {
                this.settings.no_terminal_offer = true;
                this.save_settings(cx);
                cx.notify();
            })));
        Some(line)
    }

    /// The card in the settings.
    pub fn components_card(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let have = store::images(&self.settings.image_folder);
        let mut rows = vec![];
        for (k, field) in KINDS.iter().zip(&self.components.servers) {
            let here = have.get(k.id);
            let working = self.components.working.iter().find(|w| w.id == k.id);
            let failed = self.components.failed.iter().find(|f| f.0 == k.id);
            let state = match (working, failed, here) {
                (Some(w), ..) => progress(&w.build),
                (_, Some((_, why)), _) => format!("Failed: {why}"),
                (.., Some(i)) => {
                    let bytes = self.settings.image_folder.join(&i.file).metadata().map_or(0, |m| m.len());
                    format!("{}{}", size(bytes), if i.made.is_empty() { String::new() } else { format!(", built {}", i.made) })
                }
                _ => "Not on this PC yet".into(),
            };
            let button = |what: &str| Button::new(SharedString::from(format!("{what}-{}", k.id))).small().disabled(working.is_some());
            let label = if here.is_some() { "Rebuild" } else { "Install" };
            rows.push(
                row(k.icon, k.name, state, &t)
                    .child(button("get-system").label(label).accessibility_label(format!("{label} {}", k.name)).on_click(cx.listener(|this, _, _, cx| this.get_system(k.id, cx))))
                    .children(here.map(|_| button("drop-system").icon(icon("trash")).tooltip("Remove").accessibility_label(format!("Remove {}", k.name)).on_click(cx.listener(|_, _, window, cx| {
                        sure(cx.entity(), format!("Remove {}?", k.name), "It is downloaded or built again when a new VM needs it.", "Remove system", window, cx, |this, _, cx| this.drop_system(k.id, cx));
                    })))),
            );
            let typed = field.read(cx).value().trim().to_owned();
            let wrong = if typed.is_empty() { None } else { builder::check_server(&typed).err() };
            if k.id == builder::PLASMA {
                continue; // from the same server as the other Debian
            }
            rows.push(row("link", "Package server", wrong.map(|e| e.to_string()).unwrap_or_default(), &t).child(div().w(px(320.)).child(Input::new(field).aria_label(format!("Package server of {}", k.name)))));
        }
        card("Ready-made systems", &t, rows)
    }
}
