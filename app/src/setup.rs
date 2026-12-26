//! The first start: where things are kept, and a few defaults.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::pages::choose;
use crate::settings::{Appearance, Settings, data_folder};
use crate::{Microman, Page, folder, icon, look, note, option};

/// The working folders: name, what is in it, and whether it holds disks.
pub const FOLDERS: [(&str, &str, bool); 5] = [
    ("VMs", "The disks of your VMs, master templates and snapshots", true),
    ("System images", "Shared by VMs with the same system", true),
    ("ISO files", "Installers of other systems, several GB each", false),
    ("Templates", "Your own systems, apps and VM descriptions", false),
    ("Backups", "Best on another drive", false),
];

impl Settings {
    pub fn folders(&self) -> [&PathBuf; 5] {
        [&self.vm_folder, &self.image_folder, &self.iso_folder, &self.template_folder, &self.backup_folder]
    }

    pub fn set_folder(&mut self, i: usize, path: PathBuf) {
        let slot = [&mut self.vm_folder, &mut self.image_folder, &mut self.iso_folder, &mut self.template_folder, &mut self.backup_folder];
        *slot.into_iter().nth(i).expect("one of them") = path;
    }

    pub fn use_main_folder(&mut self, main: PathBuf) {
        for (i, (name, ..)) in FOLDERS.iter().enumerate() {
            self.set_folder(i, main.join(name));
        }
        self.main_folder = main;
    }
}

/// Free space, and anything wrong with the folder.
pub fn verdict(path: &Path, disks: bool, t: &Theme) -> Div {
    let r = folder::check(path, disks);
    h_flex()
        .gap_3()
        .text_sm()
        .children(r.free_gb.map(|gb| div().flex_none().text_color(t.muted_foreground).child(format!("{gb} GB free"))))
        .children(r.problem.map(|p| div().text_color(t.danger).child(p)))
        .children(r.warning.map(|w| div().text_color(t.warning).child(w)))
}

impl Microman {
    fn folder_row(&self, name: &'static str, about: &'static str, path: PathBuf, disks: bool, slot: Option<usize>, cx: &mut Context<Self>) -> Div {
        let t = cx.theme().clone();
        let image = match name {
            "VMs" => "monitor",
            "Templates" => "braces",
            "Backups" => "archive",
            "ISO files" => "disc-3",
            "System images" => "disc",
            _ => "folder",
        };
        h_flex()
            .px_4()
            .py_3()
            .gap_4()
            .text_sm()
            .child(icon(image).size_4().flex_none().text_color(t.muted_foreground))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(name)
                    .child(div().text_xs().text_color(t.muted_foreground).child(about))
                    .child(div().truncate().child(path.display().to_string().replace('/', "\\")))
                    .child(verdict(&path, disks, &t).text_xs()),
            )
            .child(Button::new(SharedString::from(format!("change-{name}"))).label("Change").accessibility_label(format!("Change {name}")).on_click(
                cx.listener(move |_, _, _, cx| {
                    choose(false, cx, move |this, path, cx| {
                        // During setup nothing is saved before Finish.
                        this.change_folders(cx, |s| match slot {
                            Some(i) => {
                                s.one_folder = false;
                                s.set_folder(i, path.into());
                            }
                            None => s.use_main_folder(path.into()),
                        });
                    })
                }),
            ))
    }

    /// One row per folder. Also used in Settings.
    pub fn folder_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let paths = self.settings.folders().map(PathBuf::clone);
        let rows = FOLDERS.into_iter().zip(paths).enumerate();
        rows.map(|(i, ((name, about, disks), path))| self.folder_row(name, about, path, disks, Some(i), cx)).collect()
    }

    pub fn setup_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        if self.settings.one_folder {
            self.settings.use_main_folder(self.settings.main_folder.clone());
        }
        let s = &self.settings;
        let first = self.setup_step == 0;
        let blocked = FOLDERS.iter().zip(s.folders()).any(|((_, _, disks), p)| folder::check(p, *disks).problem.is_some());
        let card = |rows: Vec<Div>| look::card("", &t, rows);
        let body = if first {
            let modes = [("One main folder", true), ("Separate folders", false)].map(|(name, one)| {
                option(name, &t, s.one_folder == one).on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.one_folder = one;
                    if one {
                        let main = this.settings.main_folder.clone();
                        this.settings.use_main_folder(main);
                    }
                    cx.notify();
                }))
            });
            let rows = if s.one_folder {
                vec![self.folder_row("Main folder", "Holds VMs, system images, templates and backups", s.main_folder.clone(), true, None, cx)]
            } else {
                self.folder_rows(cx)
            };
            v_flex()
                .gap_4()
                .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(concat!("Where should ", env!("BRAND_NAME"), " keep things?")))
                .child(h_flex().gap_1().children(modes))
                .child(card(rows))
                .child(note("You can change this later in Settings || You can change this later in Settings, and choose another folder for any single VM.".into(), &t))
        } else {
            let looks = [("Dark", Appearance::Dark), ("Light", Appearance::Light), ("Same as Windows", Appearance::System)];
            let looks = looks.map(|(name, look)| {
                option(name, &t, s.appearance == look).on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.appearance = look;
                    this.show_appearance(window, cx);
                    cx.notify();
                }))
            });
            let keys = [("Swedish", "se"), ("English (US)", "us")].map(|(name, id)| {
                option(name, &t, s.keyboard == id).on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.keyboard = id.into();
                    cx.notify();
                }))
            });
            let networks = self.library.networks.iter().map(|n| {
                let id = n.id.clone();
                option(&n.name, &t, s.network == n.id).when(n.mode != crate::template::Mode::Limited, |d| d.hidden()).on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.network = id.clone();
                    cx.notify();
                }))
            });
            let about = self.library.network(&s.network).map(|n| n.about.clone()).unwrap_or_default();
            v_flex()
                .gap_4()
                .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("Choose a look, and defaults for new VMs"))
                .child(card(vec![
                    look::row("sun-moon", concat!("Look of ", env!("BRAND_NAME")), "", &t).children(looks),
                    look::row("keyboard", "First keyboard layout", "", &t).children(keys),
                    look::row("network", "Network", about, &t).children(networks),
                ]))
        };
        let buttons = h_flex()
            .gap_2()
            .justify_end()
            .when(!first, |d| {
                d.child(Button::new("back").label("Back").on_click(cx.listener(|this, _, _, cx| {
                    this.setup_step = 0;
                    cx.notify();
                })))
            })
            .child(
                Button::new("next").label(if first { "Next" } else { "Finish" }).primary().disabled(blocked).on_click(cx.listener(
                    move |this, _, window, cx| {
                        if first {
                            this.setup_step = 1;
                            cx.notify();
                            return;
                        }
                        this.settings.set_up = true;
                        if let Err(e) = this.settings.save(&data_folder()) {
                            this.settings.set_up = false;
                            window.push_notification(format!("The settings could not be saved: {e}"), cx);
                            return;
                        }
                        this.remember_places(cx);
                        this.read_machines(cx);
                        this.prepare(cx);
                        this.draft = this.new_vm();
                        this.go(Page::Overview, cx);
                    },
                )),
            );
        // Centred when it fits, scrolled when it does not.
        div()
            .id("setup")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex().min_h_full().w_full().items_center().justify_center().child(v_flex()
                    .w(px(720.))
                    .py_6()
                    .gap_6()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(h_flex().gap_2().child(crate::brand::logo(32.)).child(concat!("Welcome to ", env!("BRAND_NAME"))))
                            .child(div().text_sm().text_color(t.muted_foreground).child(format!("Step {} of 2", self.setup_step + 1))),
                    )
                    .child(body)
                    .child(buttons)),
            )
            .into_any_element()
    }
}
