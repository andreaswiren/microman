//! Templates: the same HCL syntax as Terraform, read by Microman itself.
//!
//! `system`, `network` and `app` blocks describe building blocks; `vm` blocks
//! say what should exist. `plan` compares that with the VMs there are.

use crate::sizes::amount;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Context as _, Result, anyhow, bail};
use hcl::eval::{Context, Evaluate};
use crate::firewall::Rule;
use hcl::{Block, Body, Expression, Map, Value};
use serde::{Deserialize, Serialize};

pub const SYSTEMS: &[&str] = &[
    include_str!("../templates/systems/debian.hcl"),
    include_str!("../templates/systems/alpine.hcl"),
    include_str!("../templates/systems/fedora.hcl"),
    include_str!("../templates/systems/ubuntu.hcl"),
    include_str!("../templates/systems/arch.hcl"),
    include_str!("../templates/systems/other.hcl"),
];
pub const NETWORKS: &str = include_str!("../templates/networks.hcl");

pub const APPS: &str = include_str!("../templates/apps.hcl");

/// Name and text of each example.
pub const EXAMPLES: &[(&str, &str)] = &[
    ("PAW per customer", include_str!("../templates/examples/paw.hcl")),
    ("Clones of a master", include_str!("../templates/examples/masters.hcl")),
    ("Answer file", include_str!("../templates/examples/kickstart.hcl")),
    ("Standard ISO", include_str!("../templates/examples/iso.hcl")),
];

/// The apps that the Debian image has already.
pub const INCLUDED: [&str; 7] = ["firefox", "chromium", "chrome", "libreoffice", "vscode", "claude-code", "gh"];

/// Answer files, by the installer that reads them.
pub const ANSWER_FILES: &[&str] = &["kickstart", "preseed", "autoinstall", "cloud-init"];

#[derive(Clone, Debug, Default)]
pub struct App {
    pub id: String,
    pub name: String,
    /// One of ours or of Lucide's. See assets/apps/README.md.
    pub icon: String,
    pub source: String,
    pub packages: Vec<String>,
    /// Name, label and default.
    pub options: Vec<(String, String, Value)>,
    pub as_user: bool,
    pub setup: Vec<Expression>,
    pub about: String,
    pub category: String,
    /// What the VM's package manager is told, if not what came along.
    pub entry: Option<serde_json::Value>,
    /// Install and setup commands as lines, instead of `setup`.
    pub text: Option<(String, String)>,
}

/// A command that is run once after the apps were installed.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub root: bool,
    pub run: String,
}

#[derive(Clone, Debug)]
pub struct Desktop {
    pub id: String,
    pub name: String,
    pub version: String,
    pub experimental: bool,
}

#[derive(Clone, Debug)]
pub struct System {
    pub id: String,
    pub name: String,
    pub about: String,
    pub updates: String,
    pub source: String,
    pub family: String,
    pub download_mib: u64,
    pub desktops: Vec<Desktop>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Limited,
    Nat,
    Bridged,
    Private,
}

#[derive(Clone, Debug)]
pub struct Network {
    pub id: String,
    pub name: String,
    pub about: String,
    pub mode: Mode,
    /// 0 is none.
    pub vlan: u16,
    pub ipv4: String,
    pub ipv6: String,
    pub dns_proxy: bool,
    pub log: bool,
    pub internet: bool,
    pub dhcp: Vec<(String, String)>,
}

pub const MAX_ADAPTERS: usize = 8;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Vm {
    pub name: String,
    pub system: String,
    pub desktop: String,
    /// One per network adapter. None means no network at all.
    pub networks: Vec<String>,
    pub apps: Vec<String>,
    pub cpus: u64,
    /// In MB, both.
    pub memory: u64,
    #[serde(with = "crate::sizes::disk")]
    pub disk: u64,
    pub uefi: bool,
    /// Only with UEFI.
    pub secure_boot: bool,
    /// A TPM 2.0 of its own.
    pub tpm: bool,
    pub dvd: String,
    /// "disk" and "dvd", first to try first.
    pub boot: Vec<String>,
    pub answer_file: String,
    /// Option values per app, where they differ from the defaults.
    pub options: BTreeMap<String, Object>,
    pub bootstrap: Vec<String>,
    /// The only places it may reach. Without a list the network decides.
    pub allow: Option<Vec<Rule>>,
    /// The name to log in with. Empty: the one that the system came with.
    pub user: String,
    /// Whether the VM asks for the password when it starts, and for sudo.
    pub ask: bool,
    /// One per network adapter, as far as they were chosen.
    pub addresses: Vec<Address>,
    /// Asked by Microman's DNS proxy, so they have to be on the internet.
    /// Empty: the usual ones.
    pub dns: Vec<IpAddr>,
    pub search: String,
    /// Installed from an ISO file: what it is, for the instructions afterwards.
    pub os: String,
    /// Fast virtual hardware, which Windows needs drivers for.
    pub virtio: bool,
    /// Whether devices of this PC can be plugged into it.
    pub usb: bool,
    /// A second DVD, for the drivers.
    pub dvd2: String,
    /// What cloud-init is given as user-data. Empty: it is not used.
    pub cloud_init: String,
    /// Where it is kept. Empty means the VM folder from the settings.
    pub folder: String,
    /// The VM whose disk this one builds on.
    pub clone_of: String,
    /// Frozen, so that clones can build on it. It cannot run.
    pub master: bool,
}

impl Vm {
    /// Installed by the user from a DVD, so nothing of ours is in it.
    /// The ready-made system on this PC that it is built on.
    pub fn image(&self) -> &str {
        crate::builder::KINDS.iter().find(|k| k.system == self.system && k.desktop == self.desktop).map_or(&self.system, |k| k.id)
    }

    pub fn is_iso(&self) -> bool {
        self.system == ISO
    }
}

/// The system that stands for any ISO file.
pub const ISO: &str = "iso";
/// What an ISO file can hold, and its name.
pub const KINDS: [(&str, &str); 8] = [
    ("apt", "Debian, Ubuntu or similar"),
    ("dnf", "Fedora or similar"),
    ("pacman", "Arch or similar"),
    ("zypper", "openSUSE"),
    ("apk", "Alpine"),
    ("windows", "Windows"),
    ("drivers", "Drivers for Windows"),
    ("", "Something else"),
];

/// The name the system came with.
pub const USER: &str = "lxqt";

/// The addresses of one network adapter. Empty fields: Microman chooses.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Address {
    /// With its network, such as 10.0.5.20/24.
    pub ip: String,
    pub gateway: String,
    /// Such as fd12:3456:789a::20/64.
    pub ip6: String,
    pub gateway6: String,
}

/// An `Address` with nothing left open.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Home {
    pub ip: Ipv4Addr,
    pub prefix: u8,
    pub gateway: Ipv4Addr,
    pub ip6: Ipv6Addr,
    pub prefix6: u8,
    pub gateway6: Ipv6Addr,
}

impl Default for Home {
    fn default() -> Self {
        Home::usual(0)
    }
}

impl Home {
    /// The addresses of the first, second and so on adapter when none are chosen.
    pub fn usual(adapter: usize) -> Self {
        let n = 77 - adapter as u16;
        let part = 0x70 + n - 70; // reads as 77, 76 and so on
        let (four, six) = (|last| Ipv4Addr::new(10, 77, n as u8, last), |last| Ipv6Addr::new(0xfd77, 0x77, part, 0, 0, 0, 0, last));
        Home { ip: four(2), prefix: 24, gateway: four(1), ip6: six(2), prefix6: 64, gateway6: six(1) }
    }

    /// The VM's address of the same kind as `like`.
    pub fn ip_for(&self, like: IpAddr) -> IpAddr {
        if like.is_ipv6() { self.ip6.into() } else { self.ip.into() }
    }

    pub fn gateway_for(&self, like: IpAddr) -> IpAddr {
        if like.is_ipv6() { self.gateway6.into() } else { self.gateway.into() }
    }

    fn overlaps(&self, o: &Home) -> bool {
        let (four, six) = (self.prefix.min(o.prefix), self.prefix6.min(o.prefix6));
        (u32::from(self.ip) ^ u32::from(o.ip)) >> (32 - four) == 0 || (u128::from(self.ip6) ^ u128::from(o.ip6)) >> (128 - six) == 0
    }
}

/// Address, length and gateway as numbers. The gateway is the first address
/// of the network when it is not given.
fn network_of(ip: u128, len: u8, bits: u8, gateway: Option<u128>) -> Result<u128> {
    let hosts = (1u128 << (bits - len)) - 1;
    let first = ip & !hosts;
    let gateway = gateway.unwrap_or(first + 1);
    // The last one is for everybody, which only IPv4 has.
    let usable = |a: u128| a & !hosts == first && a != first && (bits == 128 || a != first | hosts);
    if !usable(ip) || !usable(gateway) || ip == gateway {
        bail!("the address and the gateway must be two different ones in the same network");
    }
    Ok(gateway)
}

fn parts<A: std::str::FromStr>(text: &str, usual: &str, example: &str) -> Result<(A, u8)> {
    let wrong = || anyhow!("\"{text}\" is not an address such as {example}");
    let (ip, len) = text.split_once('/').unwrap_or((text, usual));
    Ok((ip.trim().parse().map_err(|_| wrong())?, len.trim().parse().map_err(|_| wrong())?))
}

impl Address {
    pub fn home(&self, adapter: usize) -> Result<Home> {
        let mut home = Home::usual(adapter);
        let given = |g: &str| g.trim().to_owned();
        let (ip, gateway, ip6, gateway6) = (given(&self.ip), given(&self.gateway), given(&self.ip6), given(&self.gateway6));
        if ip.is_empty() && !gateway.is_empty() || ip6.is_empty() && !gateway6.is_empty() {
            bail!("a gateway needs an address too");
        }
        if !ip.is_empty() {
            let (ip, prefix): (Ipv4Addr, u8) = parts(&ip, "24", "10.0.5.20/24")?;
            if !(8..=30).contains(&prefix) || !ip.is_private() {
                bail!("use a private address, such as 10.0.5.20/24, with a network from /8 to /30");
            }
            let gateway = Some(gateway).filter(|g| !g.is_empty()).map(|g| g.parse::<Ipv4Addr>().map_err(|_| anyhow!("\"{g}\" is not an IPv4 address"))).transpose()?;
            let gateway = network_of(u32::from(ip).into(), prefix, 32, gateway.map(|g| u32::from(g).into()))?;
            (home.ip, home.prefix, home.gateway) = (ip, prefix, Ipv4Addr::from(gateway as u32));
        }
        if !ip6.is_empty() {
            let (ip, prefix): (Ipv6Addr, u8) = parts(&ip6, "64", "fd12:3456:789a::20/64")?;
            if !(48..=126).contains(&prefix) || !ip.is_unique_local() {
                bail!("use a private IPv6 address, such as fd12:3456:789a::20/64, with a network from /48 to /126");
            }
            let gateway = Some(gateway6).filter(|g| !g.is_empty()).map(|g| g.parse::<Ipv6Addr>().map_err(|_| anyhow!("\"{g}\" is not an IPv6 address"))).transpose()?;
            let gateway = network_of(ip.into(), prefix, 128, gateway.map(u128::from))?;
            (home.ip6, home.prefix6, home.gateway6) = (ip, prefix, gateway.into());
        }
        Ok(home)
    }
}

impl Vm {
    pub fn address(&self, adapter: usize) -> Address {
        self.addresses.get(adapter).cloned().unwrap_or_default()
    }

    /// The addresses of every adapter.
    pub fn homes(&self) -> Result<Vec<Home>> {
        let one = self.networks.len() == 1;
        let home = |n| self.address(n).home(n).map_err(|e| if one { e } else { anyhow!("adapter {}: {e}", n + 1) });
        let homes = (0..self.networks.len().min(MAX_ADAPTERS)).map(home).collect::<Result<Vec<_>>>()?;
        for (b, home) in homes.iter().enumerate() {
            if let Some(a) = homes[..b].iter().position(|h| h.overlaps(home)) {
                bail!("adapters {} and {} need addresses in different networks", a + 1, b + 1);
            }
        }
        Ok(homes)
    }

    pub fn remove_adapter(&mut self, adapter: usize) {
        self.networks.remove(adapter);
        if adapter < self.addresses.len() {
            self.addresses.remove(adapter);
        }
        self.addresses = trimmed(std::mem::take(&mut self.addresses));
    }
}

/// Without the automatic ones at the end, so that equal ones look equal.
pub fn trimmed(mut addresses: Vec<Address>) -> Vec<Address> {
    while addresses.last().is_some_and(|a| *a == Address::default()) {
        addresses.pop();
    }
    addresses
}

pub fn check_names(dns: &[IpAddr], search: &str) -> Result<()> {
    if let Some(ip) = dns.iter().find(|ip| crate::net::policy::is_local(**ip)) {
        bail!("the DNS server {ip} is not on the internet, so it cannot be used");
    }
    if !search.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ' ')) {
        bail!("\"{search}\" is not a search domain");
    }
    Ok(())
}

/// The same rule as in the VM.
pub fn check_user(name: &str) -> Result<()> {
    let first = name.chars().next().is_none_or(|c| c.is_ascii_lowercase() || c == '_');
    if !first || name.len() > 32 || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_')) {
        bail!("a user name has small letters a-z, digits, - and _, and starts with a letter");
    }
    Ok(())
}

pub fn check_cloud_init(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.starts_with("#cloud-config") || text.starts_with("#!") {
        return Ok(());
    }
    bail!("cloud-init text starts with #cloud-config, or with #! if it is a script")
}

impl Vm {
    /// What Windows 11 asks for.
    pub fn for_windows(self) -> Self {
        Vm { uefi: true, secure_boot: true, tpm: true, cpus: self.cpus.max(2), ..self }
    }
}

impl Default for Vm {
    fn default() -> Self {
        Vm {
            name: "New VM".into(),
            system: "debian-13".into(),
            desktop: "lxqt".into(),
            networks: vec!["limited".into()],
            apps: vec![],
            cpus: 4,
            memory: 8192,
            disk: 64 << 10,
            uefi: false,
            secure_boot: false,
            tpm: false,
            dvd: String::new(),
            boot: vec!["disk".into(), "dvd".into()],
            answer_file: String::new(),
            options: BTreeMap::new(),
            bootstrap: vec![],
            allow: None,
            user: String::new(),
            ask: false,
            addresses: vec![],
            dns: vec![],
            search: String::new(),
            os: String::new(),
            virtio: true,
            usb: false,
            dvd2: String::new(),
            cloud_init: String::new(),
            folder: String::new(),
            clone_of: String::new(),
            master: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Library {
    pub systems: Vec<System>,
    pub networks: Vec<Network>,
    pub apps: Vec<App>,
    pub vms: Vec<Vm>,
}

pub type Object = Map<String, Value>;

fn text(o: &Object, key: &str) -> String {
    o.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}
fn number(o: &Object, key: &str, default: u64) -> Result<u64> {
    match o.get(key) {
        None => Ok(default),
        Some(v) => v.as_u64().ok_or_else(|| anyhow!("{key} must be a whole number")),
    }
}
/// An amount in MB. A number without a unit is in `unit`.
fn size(o: &Object, key: &str, default: u64, unit: u64) -> Result<u64> {
    let Some(v) = o.get(key) else { return Ok(default) };
    let text = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    crate::sizes::read(&text, unit).map_err(|_| anyhow!("{key} must be an amount such as \"1500 MB\", \"64 GB\" or \"1.5 TB\""))
}
fn flag(o: &Object, key: &str, default: bool) -> bool {
    o.get(key).and_then(Value::as_bool).unwrap_or(default)
}
fn list(o: &Object, key: &str) -> Vec<String> {
    let items = o.get(key).and_then(Value::as_array);
    items.into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

/// The attributes directly in a block, evaluated. Unknown names are errors, so
/// that a misspelled setting is not silently ignored.
fn attributes(block: &Block, ctx: &Context, allowed: &[&str]) -> Result<Object> {
    let mut out = Object::new();
    for a in block.body.attributes() {
        let key = a.key.as_str();
        if !allowed.contains(&key) {
            bail!("{}: unknown setting \"{key}\"", title(block));
        }
        let value = a.expr.evaluate(ctx).map_err(|e| {
            let message = e.to_string();
            anyhow!("{}: {key}: {}", title(block), message.lines().next().unwrap_or_default())
        })?;
        out.insert(key.to_owned(), value);
    }
    Ok(out)
}

fn title(b: &Block) -> String {
    let labels: Vec<_> = b.labels.iter().map(|l| format!("\"{}\"", l.as_str())).collect();
    format!("{} {}", b.identifier.as_str(), labels.join(" ")).trim().to_owned()
}
fn label(b: &Block) -> Result<String> {
    let l = b.labels.first().with_context(|| format!("{} needs a name", title(b)))?;
    Ok(l.as_str().to_owned())
}
fn children<'a>(b: &'a Block, kind: &'a str) -> impl Iterator<Item = &'a Block> {
    b.body.blocks().filter(move |c| c.identifier.as_str() == kind)
}

/// `system.fedora-45` evaluates to "fedora-45".
fn names<'a>(ids: impl Iterator<Item = &'a String>) -> Value {
    Value::Object(ids.map(|id| (id.clone(), Value::from(id.clone()))).collect())
}

impl Library {
    pub fn builtin() -> Result<Self> {
        let mut lib = Library::default();
        for source in SYSTEMS.iter().chain([&NETWORKS, &APPS]) {
            lib.add(source)?;
        }
        Ok(lib)
    }

    /// Reads one template file on top of what is already known.
    pub fn add(&mut self, source: &str) -> Result<()> {
        let body: Body = hcl::parse(source).map_err(|e| anyhow!("{e}"))?;
        if let Some(a) = body.attributes().next() {
            bail!("\"{}\" must be inside a block", a.key.as_str());
        }
        let mut ctx = Context::new();
        let mut vars = Object::new();
        for b in body.blocks() {
            match b.identifier.as_str() {
                "variable" => {
                    let o = attributes(b, &ctx, &["default", "description"])?;
                    vars.insert(label(b)?, o.get("default").cloned().unwrap_or(Value::Null));
                }
                "system" => {
                    let s = system(b, &ctx)?;
                    self.systems.retain(|old| old.id != s.id);
                    self.systems.push(s);
                }
                "network" => {
                    let n = network(b, &ctx)?;
                    self.networks.retain(|old| old.id != n.id);
                    self.networks.push(n);
                }
                "app" | "vm" => {}
                other => bail!("unknown block \"{other}\""),
            }
        }
        ctx.declare_var("var", Value::Object(vars));
        for b in body.blocks().filter(|b| b.identifier.as_str() == "app") {
            let app = app(b, &ctx)?;
            self.apps.retain(|old| old.id != app.id);
            self.apps.push(app);
        }
        ctx.declare_var("system", names(self.systems.iter().map(|s| &s.id)));
        ctx.declare_var("network", names(self.networks.iter().map(|n| &n.id)));
        ctx.declare_var("app", names(self.apps.iter().map(|a| &a.id)));
        for b in body.blocks().filter(|b| b.identifier.as_str() == "vm") {
            self.vm(b, &ctx)?;
        }
        Ok(())
    }

    fn vm(&mut self, b: &Block, ctx: &Context) -> Result<()> {
        const KEYS: &[&str] = &[
            "for_each", "name", "system", "desktop", "network", "apps", "cpus", "memory", "disk", "keyboard", "clipboard",
            "firmware", "dvd", "boot", "folder", "clone_of", "cloud_init", "dns", "search", "os", "virtio", "usb", "drivers", "secure_boot", "tpm",
        ];
        let each = match b.body.attributes().find(|a| a.key.as_str() == "for_each") {
            None => vec![Value::Null],
            Some(a) => {
                let v = a.expr.evaluate(ctx).map_err(|e| anyhow!("{}: for_each: {e}", title(b)))?;
                v.as_array().cloned().with_context(|| format!("{}: for_each must be a list", title(b)))?
            }
        };
        for item in each {
            let mut ctx = ctx.clone();
            ctx.declare_var("each", Value::Object([("value".to_owned(), item)].into_iter().collect()));
            let o = attributes(b, &ctx, KEYS)?;
            let at = |e: anyhow::Error| anyhow!("{}: {e}", title(b));
            let mut vm = Vm {
                name: Some(text(&o, "name")).filter(|n| !n.is_empty()).unwrap_or(label(b)?),
                system: text(&o, "system"),
                desktop: text(&o, "desktop"),
                networks: match o.get("network") {
                    None => Vm::default().networks,
                    Some(Value::String(one)) => vec![one.clone()],
                    Some(_) => list(&o, "network"),
                },
                apps: list(&o, "apps"),
                cpus: number(&o, "cpus", 4).map_err(at)?,
                memory: size(&o, "memory", 8192, 1).map_err(at)?,
                disk: size(&o, "disk", 64 << 10, 1024).map_err(at)?,
                uefi: match text(&o, "firmware").as_str() {
                    "" | "bios" => false,
                    "uefi" => true,
                    f => return Err(at(anyhow!("firmware must be bios or uefi, not \"{f}\""))),
                },
                secure_boot: flag(&o, "secure_boot", false),
                tpm: flag(&o, "tpm", false),
                dvd: text(&o, "dvd"),
                boot: if o.contains_key("boot") { list(&o, "boot") } else { Vm::default().boot },
                folder: text(&o, "folder"),
                clone_of: text(&o, "clone_of"),
                cloud_init: text(&o, "cloud_init"),
                dns: list(&o, "dns").iter().map(|d| d.parse().map_err(|_| at(anyhow!("dns: \"{d}\" is not an address")))).collect::<Result<_>>()?,
                search: text(&o, "search"),
                os: text(&o, "os"),
                // Windows Setup knows only ordinary hardware.
                virtio: flag(&o, "virtio", text(&o, "os") != "windows"),
                usb: flag(&o, "usb", false),
                dvd2: text(&o, "drivers"),
                ..Vm::default()
            };
            for a in children(b, "answer_file") {
                let kind = label(a)?;
                if !ANSWER_FILES.contains(&kind.as_str()) {
                    bail!("{}: use {}", title(a), ANSWER_FILES.join(", "));
                }
                if text(&attributes(a, &ctx, &["text"])?, "text").trim().is_empty() {
                    bail!("{}: the text is missing", title(a));
                }
                vm.answer_file = kind;
            }
            for a in children(b, "login") {
                if a.body.attributes().any(|a| a.key.as_str() == "password") {
                    bail!("{}: a password does not belong in a template. Set it on the VM's page", title(a));
                }
                let o = attributes(a, &ctx, &["user", "ask_password"])?;
                (vm.user, vm.ask) = (text(&o, "user"), o.get("ask_password") == Some(&Value::Bool(true)));
            }
            for a in children(b, "address") {
                let o = attributes(a, &ctx, &["ip", "gateway", "ip6", "gateway6"])?;
                vm.addresses.push(Address { ip: text(&o, "ip"), gateway: text(&o, "gateway"), ip6: text(&o, "ip6"), gateway6: text(&o, "gateway6") });
            }
            for a in children(b, "firewall") {
                let o = attributes(a, &ctx, &["allow"])?;
                let entries = o.get("allow").and_then(Value::as_array);
                let entries = entries.with_context(|| format!("{}: allow must be a list", title(a)))?;
                let read = |v: &Value| v.as_str().context("an entry must be text")?.parse::<Rule>();
                let rules = entries.iter().map(read).collect::<Result<_>>().map_err(|e| anyhow!("{}: {e}", title(a)))?;
                vm.allow = Some(rules);
            }
            for a in children(b, "bootstrap") {
                vm.bootstrap = commands(attributes(a, &ctx, &["run"])?.get("run"), &title(a))?;
            }
            for a in children(b, "options") {
                let id = label(a)?;
                let app = self.app(&id).filter(|_| vm.apps.contains(&id));
                let app = app.with_context(|| format!("{}: this VM does not have that app", title(a)))?;
                let known: Vec<_> = app.options.iter().map(|(name, ..)| name.as_str()).collect();
                let values = attributes(a, &ctx, &known)?;
                app.commands(&values)?;
                vm.options.insert(id, values);
            }
            self.check(&vm).map_err(at)?;
            if self.vms.iter().any(|v| v.name == vm.name) {
                bail!("{}: two VMs are named \"{}\"", title(b), vm.name);
            }
            self.vms.push(vm);
        }
        Ok(())
    }

    fn check(&self, vm: &Vm) -> Result<()> {
        if !vm.folder.is_empty() && !std::path::Path::new(&vm.folder).is_absolute() {
            bail!("folder must be a full path, such as \"D:/VMs\"");
        }
        check_user(&vm.user)?;
        vm.homes()?;
        check_names(&vm.dns, &vm.search)?;
        if vm.addresses.len() > vm.networks.len() {
            bail!("there are more address blocks than network adapters");
        }
        check_cloud_init(&vm.cloud_init)?;
        if vm.secure_boot && !vm.uefi {
            bail!("secure_boot needs firmware = \"uefi\"");
        }
        if vm.clone_of.is_empty() {
            self.check_system(vm)?;
        } else if !vm.system.is_empty() || !vm.desktop.is_empty() || !vm.dvd.is_empty() || !vm.answer_file.is_empty() {
            bail!("a clone gets its system and desktop from \"{}\"; remove those settings", vm.clone_of);
        }
        if let Some(n) = vm.networks.iter().find(|n| self.network(n).is_none()) {
            bail!("unknown network \"{n}\"");
        }
        if vm.networks.len() > MAX_ADAPTERS {
            bail!("a VM can have at most {MAX_ADAPTERS} network adapters");
        }
        if vm.cpus == 0 {
            bail!("cpus must be at least 1");
        }
        if let Some(a) = vm.apps.iter().find(|a| self.app(a).is_none()) {
            bail!("unknown app \"{a}\"");
        }
        if vm.boot.is_empty() || vm.boot.iter().any(|b| b != "disk" && b != "dvd") {
            bail!("boot must list \"disk\", \"dvd\" or both");
        }
        if vm.allow.is_some() && vm.networks.iter().any(|n| self.network(n).is_some_and(|n| n.mode == Mode::Bridged)) {
            bail!("a bridged VM cannot have an allow-list");
        }
        let (least_memory, least, most) = crate::sizes::limits(&vm.system);
        if vm.memory < least_memory {
            bail!("memory must be at least {}", amount(least_memory));
        }
        if !KINDS.iter().any(|k| k.0 == vm.os) {
            bail!("os must be one of {}", KINDS.map(|k| k.0).join(", "));
        }
        if !(least..=most).contains(&vm.disk) {
            bail!("disk must be from {} to {}", amount(least), amount(most));
        }
        Ok(())
    }

    fn check_system(&self, vm: &Vm) -> Result<()> {
        let system = self.systems.iter().find(|s| s.id == vm.system);
        let system = system.with_context(|| format!("unknown system \"{}\"", vm.system))?;
        if !system.desktops.iter().any(|d| d.id == vm.desktop) {
            let known: Vec<_> = system.desktops.iter().map(|d| d.id.as_str()).collect();
            bail!("{} has no desktop \"{}\"; it has {}", system.name, vm.desktop, known.join(", "));
        }
        if system.family == "none" && !vm.apps.is_empty() {
            bail!("{} cannot install apps from {}", system.name, crate::brand::NAME);
        }
        if system.source == "dvd" && vm.dvd.is_empty() {
            bail!("choose an ISO file with the dvd setting");
        }
        Ok(())
    }

    pub fn system(&self, id: &str) -> Option<&System> {
        self.systems.iter().find(|s| s.id == id)
    }
    pub fn app(&self, id: &str) -> Option<&App> {
        self.apps.iter().find(|a| a.id == id)
    }
    pub fn network(&self, id: &str) -> Option<&Network> {
        self.networks.iter().find(|n| n.id == id)
    }
}

/// Commands are lists of words, never one line for a shell to take apart. That
/// way an option value cannot turn into another command.
fn commands(value: Option<&Value>, at: &str) -> Result<Vec<String>> {
    let wrong = || anyhow!("{at}: run must be a list of commands, each a list of words");
    let list = value.and_then(Value::as_array).ok_or_else(wrong)?;
    let word = |w: &Value| {
        let w = w.as_str().map(str::to_owned).or_else(|| w.as_number().map(|n| n.to_string())).ok_or_else(wrong)?;
        let plain = !w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || "-_./:=@+,%".contains(c));
        Ok(if plain { w } else { format!("'{}'", w.replace('\'', "'\\''")) })
    };
    let line = |c: &Value| -> Result<String> {
        let words = c.as_array().filter(|w| !w.is_empty()).ok_or_else(wrong)?;
        Ok(words.iter().map(word).collect::<Result<Vec<_>>>()?.join(" "))
    };
    list.iter().map(line).collect()
}

impl App {
    /// The commands run after installing, for these option values.
    pub fn commands(&self, values: &Object) -> Result<Vec<String>> {
        Ok(self.steps(values)?.into_iter().map(|s| s.run).collect())
    }

    /// Its install and setup commands as lines, with the options as `{name}`.
    pub fn lines(&self) -> (String, String) {
        if let Some(text) = &self.text {
            return text.clone();
        }
        let marks = self.options.iter().map(|(name, _, default)| {
            let mark = Value::from(format!("{{{name}}}"));
            (name.clone(), if default.is_array() { Value::Array(vec![mark]) } else { mark })
        });
        let lines = self.commands(&marks.collect()).unwrap_or_default();
        // Its quotes were only for the braces.
        let bare = |line: String| {
            let word = |w: &str| w.strip_prefix('\'').and_then(|w| w.strip_suffix('\'')).filter(|w| w.contains('{') && w.chars().all(|c| c.is_alphanumeric() || "{}-_./:=@+,%".contains(c))).unwrap_or(w).to_owned();
            line.split(' ').map(word).collect::<Vec<_>>().join(" ")
        };
        let lines = lines.into_iter().map(bare).collect::<Vec<_>>().join("\n");
        // Install commands are the ones that root runs.
        if self.as_user { (String::new(), lines) } else { (lines, String::new()) }
    }

    pub fn steps(&self, values: &Object) -> Result<Vec<Command>> {
        let mut options = Object::new();
        for (name, _, default) in &self.options {
            let value = values.get(name).unwrap_or(default);
            if value.is_array() != default.is_array() {
                let kind = if default.is_array() { "a list" } else { "one value" };
                bail!("{}: {name} must be {kind}", self.name);
            }
            options.insert(name.clone(), value.clone());
        }
        if let Some((install, setup)) = &self.text {
            let run = |text: &str| crate::apps::expand(text, &options).map_err(|e| anyhow!("{}: {e}", self.name));
            let install = run(install)?.into_iter().map(|run| Command { root: true, run });
            return Ok(install.chain(run(setup)?.into_iter().map(|run| Command { root: !self.as_user, run })).collect());
        }
        let mut ctx = Context::new();
        ctx.declare_var("option", Value::Object(options));
        let mut out = Vec::new();
        for run in &self.setup {
            let value = run.evaluate(&ctx).map_err(|e| anyhow!("{}: setup: {e}", self.name))?;
            out.extend(commands(Some(&value), &self.name)?.into_iter().map(|run| Command { root: !self.as_user, run }));
        }
        Ok(out)
    }
}

fn app(b: &Block, ctx: &Context) -> Result<App> {
    let o = attributes(b, ctx, &["name", "about", "category", "icon", "source", "packages"])?;
    let mut options = Vec::new();
    for c in children(b, "option") {
        let a = attributes(c, ctx, &["label", "default"])?;
        options.push((label(c)?, text(&a, "label"), a.get("default").cloned().unwrap_or(Value::from(""))));
    }
    let (mut setup, mut as_user) = (Vec::new(), false);
    for c in children(b, "setup") {
        for a in c.body.attributes() {
            match a.key.as_str() {
                "run" => setup.push(a.expr.clone()),
                "as" => as_user = a.expr.evaluate(ctx).is_ok_and(|v| v.as_str() == Some("user")),
                other => bail!("{}: unknown setting \"{other}\" in setup", title(b)),
            }
        }
    }
    let app = App {
        id: label(b)?,
        name: text(&o, "name"),
        icon: text(&o, "icon"),
        source: text(&o, "source"),
        packages: list(&o, "packages"),
        options,
        as_user,
        setup,
        about: text(&o, "about"),
        category: text(&o, "category"),
        entry: None,
        text: None,
    };
    let known = crate::store::known(&app.id).unwrap_or_default();
    let or = |has: String, key: &str, other: &str| if has.is_empty() { known[key].as_str().unwrap_or(other).to_owned() } else { has };
    let app = App { about: or(app.about.clone(), "description", ""), category: or(app.category.clone(), "category", crate::apps::OTHER), ..app };
    app.commands(&Object::new())?;
    Ok(app)
}

fn system(b: &Block, ctx: &Context) -> Result<System> {
    let o = attributes(b, ctx, &["name", "about", "family", "updates"])?;
    let source = children(b, "source").next().with_context(|| format!("{}: a source block is missing", title(b)))?;
    let s = attributes(source, ctx, &["kind", "url", "verify", "download"])?;
    let kind = text(&s, "kind");
    let url = text(&s, "url");
    match kind.as_str() {
        "bundled" | "dvd" => {}
        "image" | "iso" if url.starts_with("https://") && !text(&s, "verify").is_empty() => {}
        "image" | "iso" => bail!("{}: a download needs an https url and a verify setting", title(b)),
        _ => bail!("{}: source kind must be bundled, image, iso or dvd", title(b)),
    }
    let mut desktops = Vec::new();
    for d in children(b, "desktop") {
        let a = attributes(d, ctx, &["name", "version", "status", "packages", "download"])?;
        for r in children(d, "repo") {
            let r = attributes(r, ctx, &["url", "suite", "key"])?;
            if text(&r, "key").len() != 40 {
                bail!("{}: the repo needs the full 40-character key fingerprint", title(d));
            }
        }
        desktops.push(Desktop {
            id: label(d)?,
            name: text(&a, "name"),
            version: text(&a, "version"),
            experimental: text(&a, "status") == "experimental",
        });
    }
    Ok(System {
        id: label(b)?,
        name: text(&o, "name"),
        about: text(&o, "about"),
        updates: text(&o, "updates"),
        family: text(&o, "family"),
        download_mib: number(&s, "download", 0)?,
        source: kind,
        desktops,
    })
}

fn network(b: &Block, ctx: &Context) -> Result<Network> {
    let o = attributes(b, ctx, &["name", "about", "mode", "vlan", "ipv4", "ipv6", "dns_proxy", "log", "internet"])?;
    let mode = match text(&o, "mode").as_str() {
        "limited" => Mode::Limited,
        "nat" => Mode::Nat,
        "bridged" => Mode::Bridged,
        "private" => Mode::Private,
        m => bail!("{}: unknown mode \"{m}\"; use limited, nat, bridged or private", title(b)),
    };
    for key in ["ipv4", "ipv6"] {
        let net = text(&o, key);
        let Some((ip, len)) = net.split_once('/') else {
            if net.is_empty() { continue } else { bail!("{}: {key} must look like address/length", title(b)) }
        };
        let ip: std::net::IpAddr = ip.parse().map_err(|_| anyhow!("{}: {key}: \"{net}\" is not a network", title(b)))?;
        let max = if ip.is_ipv4() { 32 } else { 128 };
        if ip.is_ipv4() != (key == "ipv4") || !len.parse::<u8>().is_ok_and(|n| n <= max) {
            bail!("{}: {key}: \"{net}\" is not a network", title(b));
        }
    }
    let vlan = number(&o, "vlan", 0)?;
    if vlan > crate::networks::MAX_VLAN || o.contains_key("vlan") && vlan == 0 {
        bail!("{}: vlan must be 1 to {}", title(b), crate::networks::MAX_VLAN);
    }
    if vlan > 0 && mode != Mode::Bridged {
        bail!("{}: only a bridged network can have a vlan", title(b));
    }
    let mut dhcp = Vec::new();
    for d in children(b, "dhcp") {
        let a = attributes(d, ctx, &["range4", "range6", "lease", "domain"])?;
        for (key, name) in [("range4", "IPv4 range"), ("range6", "IPv6 range"), ("lease", "Lease time"), ("domain", "Domain")] {
            if !text(&a, key).is_empty() {
                dhcp.push((name.to_owned(), text(&a, key)));
            }
        }
        for r in children(d, "reserve") {
            let a = attributes(r, ctx, &["ipv4", "ipv6"])?;
            dhcp.push((format!("Reserved for {}", label(r)?), format!("{}  {}", text(&a, "ipv4"), text(&a, "ipv6"))));
        }
    }
    Ok(Network {
        id: label(b)?,
        name: text(&o, "name"),
        about: text(&o, "about"),
        internet: flag(&o, "internet", mode != Mode::Private),
        mode,
        vlan: vlan as u16,
        ipv4: text(&o, "ipv4"),
        ipv6: text(&o, "ipv6"),
        dns_proxy: flag(&o, "dns_proxy", false),
        log: flag(&o, "log", false),
        dhcp,
    })
}

pub fn allow_text(vm: &Vm) -> String {
    match &vm.allow {
        None => "everything the network allows".into(),
        Some(rules) => rules.iter().map(Rule::to_string).collect::<Vec<_>>().join(", "),
    }
}

pub fn firmware(uefi: bool) -> &'static str {
    if uefi { "UEFI" } else { "BIOS" }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Create(Vm),
    Change(String, Vec<String>),
    Keep(String),
}

/// Fills in what a clone gets from its master, and what a template does not
/// say about a VM that exists.
pub fn resolve(wanted: Vec<Vm>, existing: &[Vm]) -> Result<Vec<Vm>> {
    let find = |name: &str| existing.iter().find(|v| v.name == name);
    let one = |mut w: Vm| {
        let have = find(&w.name);
        if !w.clone_of.is_empty() {
            let master = find(&w.clone_of).filter(|m| m.master).with_context(|| {
                format!("{}: there is no master named \"{}\". Right-click a VM and choose Make master", w.name, w.clone_of)
            })?;
            if have.is_some_and(|h| h.clone_of != w.clone_of) {
                bail!("{} already exists and is not a clone of {}", w.name, w.clone_of);
            }
            let extra = std::mem::take(&mut w.apps);
            w = from_master(master, w);
            w.apps.extend(extra.into_iter().filter(|a| !master.apps.contains(a)));
        }
        if let Some(have) = have {
            if have.master && have.apps != w.apps {
                bail!("{} is a master and cannot change. Make a new version of it", w.name);
            }
            w.clone_of = have.clone_of.clone();
            w.master = have.master;
            if w.user.is_empty() {
                (w.user, w.ask) = (have.user.clone(), w.ask || have.ask);
            }
            if w.addresses.is_empty() && w.networks.len() == have.networks.len() {
                w.addresses = have.addresses.clone();
            }
            if w.dns.is_empty() {
                w.dns = have.dns.clone();
            }
            if w.search.is_empty() {
                w.search = have.search.clone();
            }
            if w.cloud_init.is_empty() {
                w.cloud_init = have.cloud_init.clone();
            }
        }
        Ok(w)
    };
    wanted.into_iter().map(one).collect()
}

/// `vm` as a clone of `master`: the same system and apps, on a disk no smaller.
pub fn from_master(master: &Vm, vm: Vm) -> Vm {
    Vm {
        system: master.system.clone(),
        desktop: master.desktop.clone(),
        apps: master.apps.clone(),
        uefi: master.uefi,
        secure_boot: master.secure_boot,
        tpm: master.tpm,
        os: master.os.clone(),
        virtio: master.virtio,
        usb: master.usb,
        disk: vm.disk.max(master.disk),
        clone_of: master.name.clone(),
        master: false,
        ..vm
    }
}

/// What applying a template would do. VMs it does not mention are left alone:
/// a template never deletes a VM.
pub fn plan(wanted: &[Vm], existing: &[Vm]) -> Vec<Step> {
    let step = |w: &Vm| {
        let Some(have) = existing.iter().find(|v| v.name == w.name) else {
            return Step::Create(w.clone());
        };
        let mut changes = Vec::new();
        let mut diff = |what: &str, a: String, b: String| {
            if a != b {
                changes.push(format!("{what}: {a} → {b}"));
            }
        };
        diff("system", have.system.clone(), w.system.clone());
        diff("desktop", have.desktop.clone(), w.desktop.clone());
        diff("network", have.networks.join(", "), w.networks.join(", "));
        diff("allow-list", allow_text(have), allow_text(w));
        let folder = |v: &Vm| if v.folder.is_empty() { "the VM folder".to_owned() } else { v.folder.clone() };
        diff("folder", folder(have), folder(w));
        diff("apps", have.apps.join(", "), w.apps.join(", "));
        diff("firmware", firmware(have.uefi).into(), firmware(w.uefi).into());
        diff("Secure Boot", have.secure_boot.to_string(), w.secure_boot.to_string());
        diff("TPM", have.tpm.to_string(), w.tpm.to_string());
        diff("DVD", have.dvd.clone(), w.dvd.clone());
        diff("driver DVD", have.dvd2.clone(), w.dvd2.clone());
        diff("fast virtual hardware", have.virtio.to_string(), w.virtio.to_string());
        diff("USB devices", have.usb.to_string(), w.usb.to_string());
        diff("boot order", have.boot.join(", "), w.boot.join(", "));
        let user = |v: &Vm| if v.user.is_empty() { USER.to_owned() } else { v.user.clone() };
        diff("user name", user(have), user(w));
        let asks = |v: &Vm| if v.ask { "yes" } else { "no" }.to_owned();
        diff("asks for a password", asks(have), asks(w));
        let at = |v: &Vm| {
            let one = |a: &Address| [&a.ip, &a.ip6].into_iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" and ");
            let all: Vec<_> = v.addresses.iter().map(one).map(|a| if a.is_empty() { "automatic".to_owned() } else { a }).collect();
            if all.is_empty() { "automatic".to_owned() } else { all.join(", ") }
        };
        diff("addresses", at(have), at(w));
        if at(have) == at(w) && have.addresses != w.addresses || have.dns != w.dns || have.search != w.search {
            changes.push("gateway, DNS or search domain".into());
        }
        let mut diff = |what: &str, a: String, b: String| {
            if a != b {
                changes.push(format!("{what}: {a} → {b}"));
            }
        };
        diff("processors", have.cpus.to_string(), w.cpus.to_string());
        diff("memory", amount(have.memory), amount(w.memory));
        diff("disk", amount(have.disk), amount(w.disk));
        if have.options != w.options || have.bootstrap != w.bootstrap || have.answer_file != w.answer_file {
            changes.push("install options or commands".into());
        }
        if have.cloud_init != w.cloud_init {
            changes.push(if w.cloud_init.is_empty() { "cloud-init: no longer used" } else { "cloud-init: runs with the new text" }.into());
        }
        if changes.is_empty() { Step::Keep(w.name.clone()) } else { Step::Change(w.name.clone(), changes) }
    };
    wanted.iter().map(step).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(source: &str) -> Result<Library> {
        let mut lib = Library::builtin()?;
        lib.add(source)?;
        Ok(lib)
    }

    #[test]
    fn addresses_on_several_adapters() {
        let vm = |networks: usize, addresses: &[(&str, &str)]| Vm {
            networks: vec!["limited".into(); networks],
            addresses: addresses.iter().map(|(ip, ip6)| Address { ip: (*ip).into(), ip6: (*ip6).into(), ..Address::default() }).collect(),
            ..Vm::default()
        };
        let all = vm(MAX_ADAPTERS, &[]).homes().unwrap();
        assert_eq!((all[0].ip.to_string(), all[0].gateway6.to_string()), ("10.77.77.2".into(), "fd77:77:77::1".into()));
        assert_eq!((all[7].ip.to_string(), all[7].ip6.to_string()), ("10.77.70.2".into(), "fd77:77:70::2".into()));
        let some = vm(3, &[("", ""), ("10.0.5.20/24", "fd12::20"), ("", "fd13::5/120")]).homes().unwrap();
        assert_eq!((some[1].gateway.to_string(), some[1].prefix6, some[1].gateway6.to_string()), ("10.0.5.1".into(), 64, "fd12::1".into()));
        assert_eq!((some[2].ip.to_string(), some[2].prefix6), ("10.77.75.2".into(), 120));
        // The same network twice, also as part of a larger one, or as the usual one of another.
        for wrong in [[("10.0.5.20/24", ""), ("10.0.5.21/24", "")], [("10.0.0.20/8", ""), ("", "")], [("", "fd12::5/48"), ("", "fd12:0:0:9::5/64")], [("", "fd77:77:76::9"), ("", "")]] {
            let e = vm(2, &wrong).homes().unwrap_err().to_string();
            assert!(e.contains("adapters 1 and 2"), "{wrong:?}: {e}");
        }
        for wrong in ["2001:db8::1/64", "fe80::2/64", "10.0.0.1", "fd12::20/40", "fd12::20/127", "fd12::/64", "fd12::1/64", "::1"] {
            assert!(vm(1, &[("", wrong)]).homes().is_err(), "{wrong}");
        }
        let mut two = vm(2, &[("10.0.5.20/24", ""), ("10.0.6.20/24", "")]);
        two.remove_adapter(0);
        assert_eq!((two.networks.len(), &*two.addresses), (1, &vm(1, &[("10.0.6.20/24", "")]).addresses[..]));
        two.remove_adapter(0);
        assert!(two.homes().unwrap().is_empty() && two.addresses.is_empty());
    }

    #[test]
    fn login_address_and_cloud_init() {
        let source = |inside: &str| format!("vm \"a\" {{\n  system = system.debian-13\n  desktop = \"lxqt\"\n{inside}\n}}\n");
        let lib = read(&source("  login {\n    user = \"anna\"\n    ask_password = true\n  }\n  address {\n    ip = \"10.0.5.20/24\"\n    ip6 = \"fd12::20/64\"\n  }\n  dns = [\"9.9.9.9\", \"2620:fe::fe\"]\n  cloud_init = <<-EOT\n    #cloud-config\n    packages: [htop]\n  EOT")).unwrap();
        let vm = &lib.vms[0];
        assert_eq!((vm.user.as_str(), vm.ask, vm.cloud_init.as_str()), ("anna", true, "#cloud-config\npackages: [htop]\n"));
        let home = Home { ip: [10, 0, 5, 20].into(), prefix: 24, gateway: [10, 0, 5, 1].into(), ip6: "fd12::20".parse().unwrap(), prefix6: 64, gateway6: "fd12::1".parse().unwrap() };
        assert_eq!((vm.homes().unwrap(), vm.dns.len()), (vec![home], 2));
        for wrong in ["login {\n password = \"x\"\n}", "login {\n user = \"Anna\"\n}", "login {\n user = \"a:b\"\n}", "address {\n ip = \"8.8.8.8/24\"\n}", "address {\n ip = \"10.0.5.1/24\"\n}",
            "address {\n ip = \"10.0.5.255/24\"\n}", "address {\n ip = \"10.0.5.2/24\"\n gateway = \"10.0.6.1\"\n}", "dns = [\"192.168.1.1\"]", "dns = [\"fd77:77:77::1\"]", "address {\n}\naddress {\n}", "cloud_init = \"packages: []\""] {
            assert!(read(&source(wrong)).is_err(), "{wrong}");
        }
        // A template that says nothing about them leaves them alone.
        let plain = read(&source("")).unwrap().vms;
        let kept = resolve(plain, std::slice::from_ref(vm)).unwrap();
        assert_eq!(plan(&kept, std::slice::from_ref(vm)), [Step::Keep("a".into())]);
    }

    #[test]
    fn builtin_templates_are_valid() {
        let lib = Library::builtin().unwrap();
        assert_eq!(lib.systems.len(), 10);
        assert_eq!(lib.apps.len(), 45);
        assert_eq!(lib.networks.len(), 4);
        assert!(lib.vms.is_empty());
    }

    #[test]
    fn example_makes_one_vm_per_customer() {
        let lib = read(EXAMPLES[0].1).unwrap();
        let names: Vec<_> = lib.vms.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["PAW contoso", "PAW fabrikam"]);
        assert_eq!(lib.vms[0].system, "debian-13");
        let vm = &lib.vms[1];
        let run = |id: &str| lib.app(id).unwrap().commands(&vm.options[id]).unwrap();
        assert_eq!(run("forticlient"), ["forticlient vpn edit work --server vpn.fabrikam.example:443"]);
        assert_eq!(run("vscode")[1], "code --install-extension rust-lang.rust-analyzer");
        assert_eq!(allow_text(vm), "vpn.fabrikam.example:443, deb.debian.org, security.debian.org, dl.google.com, packages.microsoft.com, repo.fortinet.com");
        assert_eq!(vm.bootstrap, ["timedatectl set-timezone Europe/Stockholm"]);
    }

    #[test]
    fn iso_examples_set_firmware_dvd_and_answer_file() {
        let vm = read(EXAMPLES[2].1).unwrap().vms.remove(0);
        assert!(vm.uefi && vm.answer_file == "kickstart" && vm.dvd.ends_with(".iso"));
        let vm = read(EXAMPLES[3].1).unwrap().vms.remove(0);
        assert!(!vm.uefi && vm.boot == ["disk", "dvd"]);
    }

    #[test]
    fn an_option_value_cannot_add_a_command() {
        let lib = Library::builtin().unwrap();
        let values = [("server".to_owned(), Value::from("a; rm -rf / '"))].into_iter().collect();
        let run = lib.app("forticlient").unwrap().commands(&values).unwrap();
        assert_eq!(run, [r"forticlient vpn edit work --server 'a; rm -rf / '\'':443'"]);
    }

    #[test]
    fn mistakes_are_named() {
        for (source, part) in [
            ("vm \"a\" {\n system = system.debian-13\n desktop = \"xfce\"\n}", "no desktop \"xfce\""),
            ("vm \"a\" {\n system = system.debian-13\n desktop = \"lxqt\"\n memroy = 1\n}", "unknown setting \"memroy\""),
            ("vm \"a\" {\n system = system.debian-13\n desktop = \"lxqt\"\n apps = [\"nope\"]\n}", "unknown app \"nope\""),
            ("vm \"a\" {\n system = system.iso\n desktop = \"installer\"\n}", "choose an ISO"),
            ("vm \"a\" {\n system = system.debian-13\n desktop = \"lxqt\"\n firmware = \"x\"\n}", "bios or uefi"),
            ("vm \"a\" {\n system = system.debian-13\n desktop = \"lxqt\"\n options \"vscode\" {}\n}", "does not have that app"),
            ("vm \"a\" {\n system = system.debian-13\n desktop = \"lxqt\"\n firewall {\n allow = [\"nope\"]\n }\n}", "not a name"),
            ("vm \"a\" {\n system = system.debian-13\n desktop = \"lxqt\"\n network = network.bridged\n firewall {\n allow = []\n }\n}", "bridged VM"),
            ("vm \"a\" {\n system = system.debian-13\n desktop = \"lxqt\"\n folder = \"VMs\"\n}", "full path"),
            ("vm \"a\" {\n clone_of = \"m\"\n desktop = \"lxqt\"\n}", "remove those settings"),
            ("vm \"a\" {\n system = system.debian-13\n desktop = \"lxqt\"\n network = [network.limited, \"nope\"]\n}", "unknown network \"nope\""),
            ("vm \"a\" {\n system = system.debian-13\n desktop = \"lxqt\"\n cpus = 0\n}", "at least 1"),
            ("app \"x\" {\n name = \"x\"\n setup {\n run = [\"rm -rf /\"]\n }\n}", "list of words"),
            ("network \"x\" {\n mode = \"open\"\n}", "unknown mode"),
            ("network \"x\" {\n mode = \"private\"\n ipv6 = \"10.0.0.0/8\"\n}", "is not a network"),
            ("system \"x\" {\n source {\n kind = \"iso\"\n url = \"http://a/b\"\n verify = \"sha256\"\n }\n}", "https"),
            ("vm \"a\" {", ""),
        ] {
            let e = read(source).unwrap_err().to_string();
            assert!(e.contains(part), "{source}: {e}");
        }
    }

    #[test]
    fn plan_shows_differences_and_never_deletes() {
        let wanted = read(EXAMPLES[0].1).unwrap().vms;
        let mut have = vec![wanted[0].clone(), Vm { name: "Other".into(), ..wanted[0].clone() }];
        have[0].memory = 4096;
        let steps = plan(&wanted, &have);
        assert_eq!(steps[0], Step::Change("PAW contoso".into(), vec!["memory: 4 GB → 8 GB".into()]));
        assert!(matches!(&steps[1], Step::Create(v) if v.name == "PAW fabrikam"));
        assert_eq!(steps.len(), 2);
    }

    #[test]
    fn clones_take_system_and_apps_from_their_master() {
        let wanted = read(EXAMPLES[1].1).unwrap().vms;
        let mut master = Vm { name: "PAW master".into(), apps: vec!["chrome".into(), "vscode".into()], disk: 100 << 10, ..Vm::default() };
        let missing = resolve(wanted.clone(), &[master.clone()]).unwrap_err().to_string();
        assert!(missing.contains("no master named"), "{missing}");
        master.master = true;
        let vms = resolve(wanted.clone(), &[master.clone()]).unwrap();
        assert_eq!((vms[0].system.as_str(), vms[0].desktop.as_str(), vms[0].disk), ("debian-13", "lxqt", 100 << 10));
        assert_eq!(vms[0].apps, ["chrome", "vscode"]);
        assert!(!vms[0].master && vms[0].clone_of == "PAW master");
        // Applied once, there is nothing left to do.
        let existing = [&[master][..], &vms].concat();
        assert!(plan(&resolve(wanted.clone(), &existing).unwrap(), &existing).iter().all(|s| matches!(s, Step::Keep(_))));
        // A VM of that name that is something else is left alone.
        let other = [existing[0].clone(), Vm { name: "PAW fabrikam".into(), ..Vm::default() }];
        assert!(resolve(wanted, &other).unwrap_err().to_string().contains("not a clone"));
    }

    #[test]
    fn a_vm_has_one_several_or_no_adapters() {
        let vm = |network: &str| {
            let text = format!("vm \"a\" {{\n system = system.debian-13\n desktop = \"lxqt\"\n{network}\n}}");
            read(&text).unwrap().vms.remove(0).networks
        };
        assert_eq!(vm(""), ["limited"]);
        assert_eq!(vm(" network = network.nat"), ["nat"]);
        assert_eq!(vm(" network = [network.nat, network.lab]"), ["nat", "lab"]);
        assert!(vm(" network = []").is_empty());
    }
}
