//! A VM on disk: a folder with vm.json, its disk, and what the VM left there.
//! Also where the VM engine and the system images are.
//!
//!     <VM folder>/<name>/vm.json, disk.qcow2, vault.json
//!                        snapshots/  logs/  clipboard/
//!     <system images>/<system>-<id>.qcow2, images.json, engine-<id>/bin, system.json

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::settings::{Settings, data_folder};
use crate::template::{Library, Vm};

/// The size of the image's disk.
pub const IMAGE_GB: u64 = 64;

pub const CATALOG: &str = include_str!("../assets/catalog.json");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Share {
    pub on: bool,
    pub folder: PathBuf,
    pub read_only: bool,
}

impl Default for Share {
    fn default() -> Self {
        Share { on: false, folder: PathBuf::new(), read_only: false }
    }
}

/// A command to run in the VM once, after its apps are there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct First {
    pub root: bool,
    pub run: String,
}

/// The login, address and cloud-init text that the system in the VM has now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Given {
    pub user: String,
    pub ask: bool,
    /// It got a password from here once.
    pub password: bool,
    /// The request that set up its network.
    pub network: String,
    pub cloud_init: String,
    /// The VM went back to an older state, so none of this is sure.
    pub unsure: bool,
    /// What cloud-init complained about.
    pub problems: String,
}

/// Quad9 and Cloudflare. The IPv6 ones are for a PC without IPv4; otherwise
/// the first ones have answered long before they are asked.
fn usual_dns() -> Vec<IpAddr> {
    let six = |a: [u16; 8]| IpAddr::from(Ipv6Addr::from(a));
    vec![
        Ipv4Addr::new(9, 9, 9, 9).into(),
        Ipv4Addr::new(1, 1, 1, 1).into(),
        six([0x2620, 0xfe, 0, 0, 0, 0, 0, 0xfe]),
        six([0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111]),
    ]
}

/// vm.json
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub format: u32,
    pub vm: Vm,
    pub starred: bool,
    /// "se" or "us": the first layout.
    pub keyboard: String,
    pub to_vm: bool,
    pub from_vm: bool,
    pub share: Share,
    pub microphone: bool,
    /// Draw without the graphics card.
    pub plain_graphics: bool,
    /// 3D for programs such as Blender: the VM may use the PC's Vulkan driver.
    pub vulkan: bool,
    pub dns: Vec<IpAddr>,
    /// The apps the VM last said it has. None: not asked yet.
    pub synced: Option<Vec<String>>,
    /// What the apps are, for the VM: entries as in catalog.json.
    pub entries: Vec<Value>,
    pub first: Vec<First>,
    /// A new password that the VM does not have yet (secret.rs).
    pub secret: String,
    /// What the VM was last given.
    pub given: Given,
    /// Seconds since 1970, 0 is never.
    pub updated: i64,
    pub created: i64,
    /// More hard drives.
    pub drives: Vec<crate::drives::Drive>,
    /// USB devices of this PC that were added to it.
    pub usb: Vec<crate::usb::Own>,
    /// Its console shows instead of its screen.
    pub headless: bool,
    /// How far a system is that installs itself (windows.rs).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub auto: String,
    /// What the guest agent said is installed, in a VM made from an ISO file.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub installed: String,
    /// Not a VM of the user: it makes a system (builder.rs).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub job: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            format: 1,
            vm: Vm::default(),
            starred: false,
            keyboard: "se".into(),
            to_vm: true,
            from_vm: true,
            share: Share::default(),
            microphone: false,
            plain_graphics: false,
            vulkan: false,
            dns: usual_dns(),
            synced: None,
            entries: vec![],
            first: vec![],
            secret: String::new(),
            given: Given::default(),
            updated: 0,
            created: 0,
            drives: vec![],
            usb: vec![],
            headless: false,
            auto: String::new(),
            installed: String::new(),
            job: false,
        }
    }
}

impl Saved {
    pub fn has_3d(&self) -> bool {
        self.vulkan && !self.plain_graphics
    }

    pub fn set_3d(&mut self, on: bool) {
        self.vulkan = on;
        self.plain_graphics &= !on;
    }

    pub fn load(folder: &Path) -> Result<Self> {
        let file = folder.join("vm.json");
        let text = fs::read_to_string(&file).with_context(|| format!("{} cannot be read", file.display()))?;
        let saved: Self = serde_json::from_str(&text).with_context(|| format!("{} is damaged", file.display()))?;
        ensure!(saved.format == 1, "{} was made by a newer version", file.display());
        Ok(saved)
    }

    pub fn save(&self, folder: &Path) -> Result<()> {
        fs::create_dir_all(folder)?;
        let new = folder.join("vm.json.new");
        fs::write(&new, serde_json::to_vec_pretty(self)?)?;
        Ok(fs::rename(new, folder.join("vm.json"))?)
    }

    /// Reads, changes and writes it. The window and the VM's own process both
    /// do that, so each changes only what it means to.
    pub fn change(folder: &Path, f: impl FnOnce(&mut Self)) -> Result<Self> {
        let name = format!("{}-{}", crate::brand::ID, id_of(folder));
        let _turn = Turn::new(&name)?;
        let mut saved = Self::load(folder)?;
        f(&mut saved);
        saved.save(folder)?;
        Ok(saved)
    }
}

/// Held while vm.json changes.
struct Turn(windows_sys::Win32::Foundation::HANDLE);

impl Turn {
    fn new(name: &str) -> Result<Self> {
        use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name ends with a zero, and the handle is checked.
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            ensure!(!handle.is_null(), "vm.json is not available");
            WaitForSingleObject(handle, 10_000);
            Ok(Turn(handle))
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // SAFETY: made by `new`, on this thread.
        unsafe {
            windows_sys::Win32::System::Threading::ReleaseMutex(self.0);
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// The same for every way to write the folder's name.
fn id_of(folder: &Path) -> String {
    let full = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_owned());
    Sha256::digest(full.to_string_lossy().to_lowercase())[..6].iter().map(|b| format!("{b:02x}")).collect()
}

/// Where a running VM can be reached. A short path: sockets allow 107 letters.
pub fn run_folder(vm: &Path) -> PathBuf {
    data_folder().join("run").join(id_of(vm))
}

/// Whoever has this may use the VM's disk: its process, or work on a stopped VM.
pub fn hold(folder: &Path) -> Result<File> {
    let file = OpenOptions::new().create(true).truncate(false).write(true).share_mode(0).open(folder.join("in-use"));
    file.map_err(|e| match e.raw_os_error() {
        Some(32) => anyhow::anyhow!("the VM is running, or something else is being done to it"),
        _ => anyhow::Error::from(e).context("the VM's folder cannot be used"),
    })
}

/// The folders of all VMs: those in the usual place, and those elsewhere.
pub fn folders(settings: &Settings) -> Vec<PathBuf> {
    let usual = fs::read_dir(&settings.vm_folder).into_iter().flatten().filter_map(|e| Some(e.ok()?.path()));
    let mut all: Vec<_> = usual.chain(settings.other_vms.iter().cloned()).filter(|f| f.join("vm.json").exists()).collect();
    all.sort();
    all.dedup();
    all
}

/// Keeps people from handing a VM their whole profile or drive.
pub fn check_share(folder: &Path) -> Result<()> {
    let within = |parent: &Path, child: &Path| {
        let low = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase().replace('/', "\\"));
        low(child).starts_with(low(parent))
    };
    let plain = !folder.components().any(|c| matches!(c, std::path::Component::ParentDir));
    ensure!(folder.is_absolute() && plain && !folder.starts_with(r"\\"), "the shared folder must be on this PC, with a full path");
    let known = |name: &str| std::env::var_os(name).map(PathBuf::from).unwrap_or_default();
    let (home, windows, data) = (known("USERPROFILE"), known("SystemRoot"), known("USERPROFILE").join("AppData"));
    let wrong = folder.parent().is_none()
        || within(folder, &home)
        || within(folder, &windows)
        || within(&windows, folder)
        || within(&data, folder)
        || within(&data_folder(), folder)
        || within(folder, &data_folder());
    ensure!(!wrong, "choose a folder of its own to share, not a drive, your whole profile or a part of Windows");
    Ok(())
}

// ---- apps

/// The catalog's name for an app of the templates.
fn catalog_id(app: &str) -> &str {
    if app == "chrome" { "google-chrome" } else { app }
}

/// An app that came along, as the VM's package manager is told about it.
pub fn known(app: &str) -> Option<Value> {
    static ALL: std::sync::LazyLock<Vec<Value>> = std::sync::LazyLock::new(|| serde_json::from_str(CATALOG).expect("tested"));
    ALL.iter().find(|e| e["id"] == catalog_id(app)).cloned()
}

pub fn entry(app: &crate::template::App) -> Option<Value> {
    let known = || known(&app.id).unwrap_or_else(|| json!({ "id": app.id, "name": app.name, "packages": app.packages }));
    app.entry.clone().or_else(|| Some(known()))
}

/// What the VM is told about each app it can have. One that only has commands
/// is nothing for its package manager.
pub fn entries(library: &Library, system: &str) -> Vec<Value> {
    let all = library.apps.iter().filter_map(entry).filter_map(|e| fitting(e, system));
    all.filter(|e| e["packages"].as_array().is_some_and(|p| !p.is_empty()) || unpacked(e)).collect()
}

/// The entry as this system needs it, if it can have the app.
fn fitting(mut entry: Value, system: &str) -> Option<Value> {
    if crate::builder::pacman(system) {
        return from_arch(&entry);
    }
    if system == crate::builder::UBUNTU {
        // What is not as in Debian there, or `false` where it does not work.
        match entry.get("ubuntu").cloned() {
            Some(Value::Object(other)) => entry.as_object_mut()?.extend(other),
            Some(_) => return None,
            None => {}
        }
    }
    Some(entry)
}

/// The entry for a system with Arch's package manager, if that has the app.
fn from_arch(entry: &Value) -> Option<Value> {
    let packages = entry["arch"].as_array()?;
    let mut e = json!({ "id": entry["id"], "name": entry["name"], "packages": packages });
    if entry["builtin"] == true {
        e["builtin"] = true.into();
    }
    Some(e)
}

/// Whether a VM with a ready-made system can have the app.
pub fn has_app(app: &crate::template::App, system: &str) -> bool {
    if system == crate::builder::UBUNTU {
        return entry(app).is_some_and(|e| fitting(e, system).is_some());
    }
    // One that only has commands may do anything anywhere.
    !crate::builder::pacman(system) || entry(app).is_some_and(|e| from_arch(&e).is_some() || e["packages"].as_array().is_none_or(|p| p.is_empty()) && !unpacked(&e))
}

/// It comes as an archive or an AppImage, not as a Debian package.
pub fn unpacked(entry: &Value) -> bool {
    entry.get("archive").or(entry.get("appimage")).is_some()
}

/// What a VM of its own runs after its apps were installed.
pub fn first(library: &Library, vm: &Vm, has: &[String]) -> Result<Vec<First>> {
    let mut out = vec![];
    for app in vm.apps.iter().filter(|a| !has.contains(a)).filter_map(|id| library.app(id)) {
        let values = vm.options.get(&app.id).cloned().unwrap_or_default();
        out.extend(app.steps(&values)?.into_iter().map(|s| First { root: s.root, run: s.run }));
    }
    out.extend(vm.bootstrap.iter().map(|run| First { root: true, run: run.clone() }));
    Ok(out)
}

/// The request that makes the VM's apps match. None: they do.
pub fn sync(saved: &Saved) -> Option<Value> {
    let mut want = saved.vm.apps.clone();
    want.sort();
    if saved.synced.as_ref() == Some(&want) {
        return None;
    }
    let (want, drop): (Vec<_>, Vec<_>) =
        saved.entries.iter().partition(|e| saved.vm.apps.iter().any(|a| e["id"] == catalog_id(a)));
    Some(json!({ "op": "sync", "want": want, "drop": drop }))
}

// ---- the engine and the system images

/// system.json: the engine in the folder for system images.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct System {
    pub engine: String,
    /// The Debian image that came with older versions of this program.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    image: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    built: String,
    /// Every file of the engine with its SHA-256.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

impl System {
    fn read(folder: &Path) -> Option<Self> {
        serde_json::from_slice(&fs::read(folder.join("system.json")).ok()?).ok()
    }
    pub fn installed(folder: &Path) -> Option<Self> {
        Self::read(folder).filter(|s| s.program(folder, "qemu-system-x86_64").exists())
    }
    fn engine(&self, folder: &Path) -> PathBuf {
        folder.join(format!("engine-{}", self.engine))
    }
    /// `name` without .exe.
    pub fn program(&self, folder: &Path, name: &str) -> PathBuf {
        self.engine(folder).join("bin").join(format!("{name}.exe"))
    }
}

/// A ready-made system that new VMs start from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Image {
    pub file: String,
    /// The day.
    pub made: String,
    /// The ISO file it was made with.
    pub from: String,
}

/// images.json, by the name of the system. Only those whose file is there.
pub fn images(folder: &Path) -> BTreeMap<String, Image> {
    let mut all: BTreeMap<String, Image> = fs::read(folder.join("images.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if let Some(old) = System::read(folder).filter(|s| !s.image.is_empty() && !all.contains_key(crate::builder::DEBIAN)) {
        all.insert(crate::builder::DEBIAN.into(), Image { file: format!("debian-13-{}.qcow2", old.image), made: old.built, from: String::new() });
    }
    all.retain(|_, i| !i.file.contains(['/', '\\']) && folder.join(&i.file).is_file());
    all
}

fn save_images(folder: &Path, all: &BTreeMap<String, Image>) -> Result<()> {
    let new = folder.join("images.json.new");
    fs::write(&new, serde_json::to_vec_pretty(all)?)?;
    Ok(fs::rename(new, folder.join("images.json"))?)
}

/// New VMs start from this one. The others keep the file they were made from.
pub fn keep_image(folder: &Path, system: &str, image: Image) -> Result<()> {
    let mut all = images(folder);
    all.insert(system.to_owned(), image);
    save_images(folder, &all)
}

/// Every file of a system. Only when no VM is built on them.
pub fn drop_images(folder: &Path, system: &str) -> Result<()> {
    let known = images(folder).get(system).map(|i| i.file.clone());
    for file in fs::read_dir(folder)?.flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        let dated = name.strip_prefix(system).and_then(|n| n.strip_prefix('-')?.strip_suffix(".qcow2")).is_some();
        if dated || known.as_ref() == Some(&name) {
            crate::clone::protect(&file.path(), false)?;
            fs::remove_file(file.path())?;
        }
    }
    let mut all = images(folder);
    all.remove(system);
    save_images(folder, &all)
}

/// The files inside this program, or next to it as system.zip.
fn package() -> Result<zip::ZipArchive<File>> {
    let exe = std::env::current_exe()?;
    let beside = std::env::var_os("MICROMAN_PACKAGE").map_or_else(|| exe.with_file_name("system.zip"), PathBuf::from);
    [exe, beside]
        .iter()
        .find_map(|f| zip::ZipArchive::new(File::open(f).ok()?).ok())
        .context("this copy of the program has no VM engine in it")
}

fn packed(zip: &mut zip::ZipArchive<File>) -> Result<System> {
    Ok(serde_json::from_reader(zip.by_name("system.json").context("this copy of the program is damaged")?)?)
}

/// Whether this program brings something that is not installed.
pub fn needs_install(folder: &Path) -> Result<bool> {
    let have = System::installed(folder);
    match package().and_then(|mut zip| packed(&mut zip)) {
        Ok(new) => Ok(have.is_none_or(|h| h.engine != new.engine)),
        Err(_) if have.is_some() => Ok(false),
        Err(e) => Err(e),
    }
}

/// Unpacks the engine.
pub fn install(folder: &Path, progress: &dyn Fn(u64, u64)) -> Result<System> {
    let mut zip = package()?;
    let new = packed(&mut zip)?;
    let part = |p: &Path| p.with_extension("part");
    fs::create_dir_all(folder)?;
    let all: u64 = (0..zip.len()).map(|i| zip.by_index_raw(i).map_or(0, |f| f.size())).sum();
    let free = crate::folder::check(folder, false).free_gb.unwrap_or(u64::MAX);
    ensure!(free > (all >> 30) + 2, "{} needs {} GB of free space", folder.display(), (all >> 30) + 3);
    let mut done = 0;
    let engine = part(&new.engine(folder));
    let _ = fs::remove_dir_all(&engine);
    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;
        let name = file.name()?.into_owned();
        let Some(inside) = name.strip_prefix("engine/").filter(|n| !n.ends_with('/')) else { continue };
        let sum = new.files.get(inside).with_context(|| format!("{name} is not on the list"))?.clone();
        let plain = inside.split('/').all(|p| !p.is_empty() && p != ".." && !p.contains([':', '\\']));
        ensure!(plain, "{name} leaves the folder");
        let target = engine.join(inside);
        fs::create_dir_all(target.parent().context("no folder")?)?;
        let (mut out, mut hash, mut buffer) = (File::create(&target)?, Sha256::new(), vec![0; 4 << 20]);
        loop {
            let n = std::io::Read::read(&mut file, &mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            std::io::Write::write_all(&mut out, &buffer[..n])?;
            done += n as u64;
            progress(done, all);
        }
        out.sync_all()?;
        drop(out);
        if format!("{:x}", hash.finalize()) != sum {
            let _ = fs::remove_file(&target);
            bail!("{name} is damaged. Copy or download the program again");
        }
    }
    if new.engine(folder).exists() {
        let _ = fs::remove_dir_all(&engine);
    } else {
        fs::rename(&engine, new.engine(folder))?;
    }
    // One that an older version of this program brought is only named there.
    save_images(folder, &images(folder))?;
    fs::write(folder.join("system.json"), serde_json::to_vec_pretty(&new)?)?;
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vm_is_the_same_after_saving() {
        let d = std::env::temp_dir().join(format!("microman-store-{}", std::process::id()));
        let mut saved = Saved::default();
        saved.vm.name = "PAW ö".into();
        saved.vm.allow = Some(vec!["*.debian.org:443/tcp".parse().unwrap()]);
        saved.vm.options.insert("vscode".into(), hcl::from_str("extensions = [\"a.b\", 7]").unwrap());
        saved.share.folder = r"D:\x".into();
        saved.save(&d).unwrap();
        assert_eq!(Saved::load(&d).unwrap(), saved);
        // Both sides change it at the same time, and nothing gets lost.
        std::thread::scope(|s| {
            s.spawn(|| (0..50).for_each(|_| drop(Saved::change(&d, |s| s.updated += 1).unwrap())));
            s.spawn(|| (0..50).for_each(|_| drop(Saved::change(&d, |s| s.created += 1).unwrap())));
        });
        let now = Saved::load(&d).unwrap();
        assert_eq!((now.updated, now.created), (50, 50));
        fs::write(d.join("vm.json"), "{}").unwrap();
        assert_eq!(Saved::load(&d).unwrap(), Saved::default());
        fs::write(d.join("vm.json"), "{").unwrap();
        assert!(Saved::load(&d).is_err());
        let one = hold(&d).unwrap();
        assert!(hold(&d).unwrap_err().to_string().contains("running"));
        drop(one);
        hold(&d).unwrap();
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn only_a_folder_of_its_own_is_shared() {
        let home = PathBuf::from(std::env::var("USERPROFILE").unwrap());
        for bad in ["C:\\", "c:/", r"C:\Windows\Temp", r"\\nas\share", "relative", r"C:\Users"].map(PathBuf::from).into_iter().chain([
            home.clone(), home.join("AppData"), home.join("x").join("..").join(".ssh").join(".."), home.join("AppData/Roaming/x"), home.join("AppData/Local/Google"), data_folder(),
        ]) {
            assert!(check_share(&bad).is_err(), "{bad:?}");
        }
        check_share(&home.join("Microman").join("Shared").join("PAW")).unwrap();
        check_share(Path::new(r"D:\Shared")).unwrap();
    }

    #[test]
    fn every_app_has_an_entry_the_vm_understands() {
        let library = Library::builtin().unwrap();
        let entries = super::entries(&library, "debian-13");
        let catalog: Vec<Value> = serde_json::from_str(CATALOG).unwrap();
        for (app, entry) in library.apps.iter().zip(&entries) {
            assert!(catalog.contains(entry), "{} is not in the catalog", app.id);
        }
        // And the other way: nothing of the catalog is left out.
        assert_eq!(entries.len(), catalog.len());
        // CachyOS gets the names that its own package manager knows.
        let arch = super::entries(&library, "cachyos");
        assert!(arch.len() > 15 && arch.len() < catalog.len() && arch.iter().all(|e| !e["packages"].as_array().unwrap().is_empty() && e.get("repo").is_none()));
        assert!(has_app(library.app("firefox").unwrap(), "cachyos") && !has_app(library.app("forticlient").unwrap(), "cachyos"));
        // Ubuntu has most of Debian's, some under other names.
        let ubuntu = super::entries(&library, crate::builder::UBUNTU);
        assert!(ubuntu.iter().any(|e| e["id"] == "firefox" && e["packages"][0] == "firefox"));
        assert!(!has_app(library.app("android-apps").unwrap(), crate::builder::UBUNTU) && has_app(library.app("forticlient").unwrap(), crate::builder::UBUNTU));
        let mut saved = Saved { entries, ..Saved::default() };
        saved.vm.apps = vec!["chrome".into(), "rust".into()];
        let request = sync(&saved).unwrap();
        assert_eq!(request["want"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect::<Vec<_>>(), ["google-chrome", "rust"]);
        assert_eq!(request["drop"].as_array().unwrap().len(), catalog.len() - 2);
        saved.synced = Some(vec!["chrome".into(), "rust".into()]);
        assert!(sync(&saved).is_none());
        assert_eq!(first(&library, &saved.vm, &[]).unwrap(), [First { root: false, run: "rustup default stable".into() }]);
        assert!(first(&library, &saved.vm, &saved.vm.apps).unwrap().is_empty());
    }
}
