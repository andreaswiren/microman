//! Microman's own settings, kept in settings.json in the data folder.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::brand;
use crate::theme::{Pair, THEMES};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Schedule {
    #[default]
    Off,
    Daily,
    Weekly,
}

/// New versions of the app itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Updates {
    Off,
    /// Says so, and installs when the user agrees.
    #[default]
    Ask,
    Automatic,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The first-run questions have been answered.
    pub set_up: bool,
    pub one_folder: bool,
    pub main_folder: PathBuf,
    pub image_folder: PathBuf,
    pub template_folder: PathBuf,
    pub appearance: Appearance,
    /// The left side shows only icons.
    pub narrow: bool,
    /// The overview is a table instead of cards.
    pub overview_table: bool,
    /// Do not offer the Linux for terminals when it is not there.
    pub no_terminal_offer: bool,
    /// A name from THEMES, or "Custom".
    pub theme: String,
    pub custom: Pair,
    /// Colours of the terminals, from termtheme.rs, and the size of their letters.
    pub terminal_theme: String,
    pub terminal_size: u32,
    /// The side of the page that the terminals fold in from.
    pub terminal_dock: crate::terminals::Dock,
    /// Closing or minimising the window leaves the app in the tray.
    pub tray: bool,
    /// Without use of the PC, protected VMs are locked after this. 0 is never.
    pub lock_minutes: u32,
    pub network: String,
    pub networks: Vec<crate::networks::Own>,
    pub apps: Vec<crate::apps::Own>,
    pub keyboard: String,
    pub iso_folder: PathBuf,
    /// Changed and own sources of ISO files.
    pub isos: Vec<crate::iso::Source>,
    /// Look for new releases of the ISO files on this PC.
    pub check_isos: bool,
    /// Package servers of the ready-made systems, where not the usual ones.
    pub servers: std::collections::BTreeMap<String, String>,
    /// Where new versions of the app are, as owner/name on GitHub. Empty: the
    /// place it was built with.
    pub releases: String,
    pub backup_folder: PathBuf,
    pub backup_schedule: Schedule,
    pub backups_kept: u32,
    pub log_days: u32,
    pub updates: Updates,
    pub update_vms: bool,
    pub vm_folder: PathBuf,
    /// Empty until there is a credential store.
    pub credential_folder: PathBuf,
    pub connections: Vec<crate::ssh::Connection>,
    /// Folders on the left side, and which one a VM or connection is in.
    pub folders: Vec<crate::places::Folder>,
    pub placed: std::collections::BTreeMap<String, String>,
    /// Programs may connect, with these credentials.
    pub mcp: bool,
    pub mcp_port: u16,
    pub passes: Vec<crate::access::Pass>,
    /// VMs that are kept in other places.
    pub other_vms: Vec<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
        let main = home.join(brand::NAME);
        Self {
            set_up: false,
            one_folder: true,
            image_folder: main.join("System images"),
            template_folder: main.join("Templates"),
            appearance: Appearance::Dark,
            narrow: false,
            overview_table: false,
            no_terminal_offer: false,
            theme: THEMES[0].0.into(),
            custom: THEMES[0].1,
            terminal_theme: crate::termtheme::SAME.into(),
            terminal_size: crate::termtheme::SIZE,
            terminal_dock: Default::default(),
            tray: true,
            lock_minutes: 15,
            network: "limited".into(),
            networks: vec![],
            apps: vec![],
            keyboard: "se".into(),
            iso_folder: main.join("ISO files"),
            isos: vec![],
            check_isos: true,
            servers: Default::default(),
            releases: String::new(),
            backup_folder: main.join("Backups"),
            backup_schedule: Schedule::Off,
            backups_kept: 5,
            log_days: 30,
            updates: Updates::Ask,
            update_vms: true,
            vm_folder: main.join("VMs"),
            main_folder: main,
            credential_folder: PathBuf::new(),
            connections: vec![],
            folders: vec![],
            placed: Default::default(),
            mcp: false,
            mcp_port: crate::access::PORT,
            passes: vec![],
            other_vms: vec![],
        }
    }
}

pub fn data_folder() -> PathBuf {
    if let Some(p) = std::env::var_os("MICROMAN_DATA") {
        return p.into();
    }
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default().join(brand::ID)
}

impl Settings {
    /// What came along, with the user's networks and apps.
    pub fn library(&self) -> crate::template::Library {
        let lib = crate::template::Library::builtin().expect("built-in templates are tested");
        crate::apps::with_own(crate::networks::with_own(lib, &self.networks), &self.apps)
    }

    /// A missing file means the defaults. A damaged one does too, but is kept
    /// aside so nothing is lost.
    pub fn load(folder: &Path) -> Self {
        let file = folder.join("settings.json");
        let Ok(text) = std::fs::read_to_string(&file) else { return Self::default() };
        let read = serde_json::from_str::<Self>(&text).map(|mut s| {
            // From before there was such a folder.
            if !text.contains("\"iso_folder\"") {
                s.iso_folder = s.main_folder.join("ISO files");
            }
            crate::places::mend(&mut s.folders);
            s
        });
        read.unwrap_or_else(|_| {
            let _ = std::fs::rename(&file, folder.join("settings.damaged.json"));
            Self::default()
        })
    }

    pub fn save(&self, folder: &Path) -> Result<()> {
        std::fs::create_dir_all(folder)?;
        let new = folder.join("settings.json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(self)?)?;
        Ok(std::fs::rename(new, folder.join("settings.json"))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survive_a_restart_a_missing_key_and_damage() {
        let dir = std::env::temp_dir().join(format!("microman-settings-{}", std::process::id()));
        let changed = Settings { appearance: Appearance::System, theme: "Ocean".into(), backups_kept: 9, ..Settings::default() };
        changed.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir), changed);
        std::fs::write(dir.join("settings.json"), r#"{"appearance":"light"}"#).unwrap();
        assert_eq!(Settings::load(&dir), Settings { appearance: Appearance::Light, ..Settings::default() });
        std::fs::write(dir.join("settings.json"), "{").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        assert!(dir.join("settings.damaged.json").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
