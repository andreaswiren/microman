//! The other end of a VM's network cable.
//!
//! The VM engine has no network of its own: it writes raw Ethernet frames to a
//! private socket, and this code answers them. Each connection of the VM
//! becomes an ordinary outgoing Windows socket, after `policy` agreed. There
//! is no code path for incoming connections.

pub mod dhcp;
pub mod ping;
pub mod policy;
pub mod stats;
pub mod wire;

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufReader, BufWriter, Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium};
use smoltcp::socket::tcp;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpSocket, TcpStream, UdpSocket};
use tokio::sync::{Notify, Semaphore, mpsc};
use uds_windows::UnixStream;
use windows_sys::Win32::Networking::WinSock::{IP_UNICAST_IF, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, setsockopt};

use crate::firewall::{Protocol, Rule, Target};
use crate::template::Home;
use policy::Lookup;
use wire::{Packet, Trouble};

const MAC: [u8; 6] = [0x52, 0x55, 0x0a, 0x4d, 0x4d, 0x01];
const MAX_FRAME: usize = 65536;
/// Connections at once, of all kinds.
const MAX_FLOWS: usize = 2048;
const MAX_PINGS: usize = 128;
const DIAL: Duration = Duration::from_secs(15);
const UDP_IDLE: Duration = Duration::from_secs(90);
/// What may be under way to the VM and back, per connection.
const TO_VM: usize = 512 << 10;
const FROM_VM: usize = 256 << 10;
const CHUNK: usize = 64 << 10;
/// Frames waiting for the engine before connections have to wait.
const WAITING: usize = 4096;

/// A line of the traffic log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Seconds since 1970.
    pub time: i64,
    pub kind: String,
    pub target: String,
    pub detail: String,
    pub blocked: bool,
}

/// Bytes to and from the VM.
#[derive(Default)]
pub struct Traffic {
    pub down: AtomicU64,
    pub up: AtomicU64,
}

#[derive(Clone)]
pub struct Options {
    /// The VM's address, and ours as its gateway.
    pub home: Home,
    pub dns: Vec<IpAddr>,
    pub lookup: Lookup,
    /// One for all adapters of the VM.
    pub log: Arc<Log>,
    pub traffic: Arc<Traffic>,
    /// Hand out the addresses over the cable, with this search domain.
    pub dhcp: Option<Arc<str>>,
}

/// Carries the traffic of one adapter until it hangs up.
pub fn serve(engine: UnixStream, options: Options) -> Result<()> {
    let (frames, from_engine) = mpsc::channel(256);
    let (to_engine, out) = mpsc::unbounded_channel::<Vec<u8>>();
    let waiting = Arc::new(AtomicU64::new(0));
    let wake = Arc::new(Notify::new());
    let reader = engine.try_clone()?;
    let writer = engine.try_clone()?;
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(MAX_PINGS).enable_all().build()?;
    let (left, told, down) = (waiting.clone(), wake.clone(), options.traffic.clone());
    let write = std::thread::spawn(move || write_frames(writer, out, &left, &told, &down));
    let up = options.traffic.clone();
    let read = std::thread::spawn(move || read_frames(reader, &frames, &up));
    runtime.block_on(Net::new(options, to_engine, waiting, wake).run(from_engine));
    let _ = engine.shutdown(std::net::Shutdown::Both);
    runtime.shutdown_background();
    let _ = (read.join(), write.join());
    Ok(())
}

/// Each frame comes after its length.
fn read_frames(engine: UnixStream, frames: &mpsc::Sender<Vec<u8>>, up: &Traffic) {
    let mut engine = BufReader::with_capacity(256 << 10, engine);
    let mut len = [0; 4];
    while engine.read_exact(&mut len).is_ok() {
        let len = u32::from_be_bytes(len) as usize;
        let mut frame = vec![0; len.min(MAX_FRAME)];
        if len > MAX_FRAME || engine.read_exact(&mut frame).is_err() || frames.blocking_send(frame).is_err() {
            break;
        }
        up.up.fetch_add(len as u64, Relaxed);
    }
}

fn write_frames(engine: UnixStream, mut out: mpsc::UnboundedReceiver<Vec<u8>>, waiting: &AtomicU64, wake: &Notify, down: &Traffic) {
    let mut engine = BufWriter::with_capacity(256 << 10, engine);
    while let Some(frame) = out.blocking_recv() {
        let left = waiting.fetch_sub(1, Relaxed) - 1;
        down.down.fetch_add(frame.len() as u64, Relaxed);
        let sent = engine.write_all(&(frame.len() as u32).to_be_bytes()).and_then(|()| engine.write_all(&frame));
        if sent.is_err() || left == 0 && engine.flush().is_err() {
            break;
        }
        if left == WAITING as u64 / 2 {
            wake.notify_one();
        }
    }
}

// ---- the TCP/IP stack's network card

struct Card {
    arrived: VecDeque<Vec<u8>>,
    out: Out,
}

/// The way to the VM.
#[derive(Clone)]
struct Out {
    home: Home,
    frames: mpsc::UnboundedSender<Vec<u8>>,
    waiting: Arc<AtomicU64>,
    /// The VM's own address, learnt when it asks for ours.
    mac: Arc<Mutex<[u8; 6]>>,
}

impl Out {
    fn frame(&self, frame: Vec<u8>) {
        self.waiting.fetch_add(1, Relaxed);
        let _ = self.frames.send(frame);
    }
    fn packet(&self, packet: &[u8]) {
        let mut f = Vec::with_capacity(14 + packet.len());
        f.extend(*self.mac.lock().unwrap());
        f.extend(MAC);
        f.extend(if packet[0] >> 4 == 6 { [0x86, 0xdd] } else { [8, 0] });
        f.extend(packet);
        self.frame(f);
    }
    /// Datagrams are dropped when too many wait, as on any network.
    fn datagram(&self, protocol: u8, from: IpAddr, body: &[u8]) {
        static ID: AtomicU64 = AtomicU64::new(1);
        if self.waiting.load(Relaxed) < 2 * WAITING as u64 {
            for p in wire::ip(protocol, from, self.home.ip_for(from), ID.fetch_add(1, Relaxed) as u16, body) {
                self.packet(&p);
            }
        }
    }
}

impl Out {
    fn icmp(&self, from: IpAddr, message: &[u8]) {
        self.datagram(wire::icmp_for(from), from, message);
    }
    fn trouble(&self, trouble: Trouble, about: &Packet) {
        let gateway = self.home.gateway_for(about.to());
        self.icmp(gateway, &wire::icmp_error(trouble, gateway, about));
    }
}

struct Received(Vec<u8>);
struct Sending<'a>(&'a Out);

impl smoltcp::phy::RxToken for Received {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl smoltcp::phy::TxToken for Sending<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut packet = vec![0; len];
        let r = f(&mut packet);
        self.0.packet(&packet);
        r
    }
}

impl Device for Card {
    type RxToken<'a> = Received;
    type TxToken<'a> = Sending<'a>;

    fn receive(&mut self, _: smoltcp::time::Instant) -> Option<(Received, Sending<'_>)> {
        self.arrived.pop_front().map(|p| (Received(p), Sending(&self.out)))
    }
    fn transmit(&mut self, _: smoltcp::time::Instant) -> Option<Sending<'_>> {
        (self.out.waiting.load(Relaxed) < WAITING as u64).then_some(Sending(&self.out))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ip;
        c.max_transmission_unit = wire::MTU;
        c
    }
}

// ---- connections

/// The VM's port, and where it wants to go.
type Key = (u16, SocketAddr);

/// A connection between the VM and a Windows socket.
struct Flow {
    socket: SocketHandle,
    /// Closed when the VM has sent everything.
    to_remote: Option<mpsc::Sender<Vec<u8>>>,
    from_remote: mpsc::Receiver<Vec<u8>>,
    /// Received, but not yet taken by the VM.
    rest: Vec<u8>,
    sent: usize,
    /// The other side has sent everything.
    ended: bool,
    failed: Arc<std::sync::atomic::AtomicBool>,
}

enum News {
    /// With the packet that asked for it.
    Connected(Key, Vec<u8>, Result<TcpStream>),
    UdpEnded(Key),
}

struct Net {
    options: Options,
    out: Out,
    card: Card,
    interface: Interface,
    sockets: SocketSet<'static>,
    started: Instant,
    flows: HashMap<Key, Flow>,
    dialing: HashSet<Key>,
    udp: HashMap<Key, mpsc::Sender<Vec<u8>>>,
    news: mpsc::UnboundedSender<News>,
    heard: Option<mpsc::UnboundedReceiver<News>>,
    wake: Arc<Notify>,
    pings: Arc<Semaphore>,
    lookups: Arc<Semaphore>,
    log: Arc<Log>,
    /// When the VM was last told who its router is. None: it never asked.
    told: Option<Instant>,
}

/// Says each thing at most once a minute, knows the names of addresses, and
/// keeps to the allow-list.
pub struct Log {
    tell: Arc<dyn Fn(Event) + Send + Sync>,
    said: Mutex<HashMap<String, Instant>>,
    names: Mutex<HashMap<IpAddr, String>>,
    allow: Arc<Mutex<Option<Vec<Rule>>>>,
    /// The names on the list that led to an address. Several sites can share one.
    listed: Mutex<HashMap<IpAddr, HashSet<String>>>,
    book: Arc<stats::Book>,
    watch: Mutex<stats::Watch>,
}

/// Starts the details of what the allow-list blocked.
pub const ALERT: &str = "Alert";
pub const UNLISTED: &str = "Not on the allow-list";

impl Log {
    /// With a list, the VM reaches nothing else. It can change while the VM runs.
    pub fn new(tell: impl Fn(Event) + Send + Sync + 'static, allow: Arc<Mutex<Option<Vec<Rule>>>>, book: Arc<stats::Book>) -> Arc<Self> {
        Arc::new(Log { tell: Arc::new(tell), said: Mutex::default(), names: Mutex::default(), allow, listed: Mutex::default(), book, watch: Mutex::default() })
    }

    fn say(&self, kind: &str, target: String, detail: String, blocked: bool) {
        let mut said = self.said.lock().unwrap();
        if said.len() > 1000 {
            said.clear();
        }
        let key = format!("{kind} {target} {detail}");
        if said.get(&key).is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return;
        }
        said.insert(key, Instant::now());
        drop(said);
        (self.tell)(Event { time: chrono::Utc::now().timestamp(), kind: kind.into(), target, detail, blocked });
    }

    fn alert(&self, alert: Option<stats::Alert>, blocked: bool) {
        if let Some((target, detail)) = alert {
            let time = chrono::Utc::now().timestamp();
            self.book.alert(stats::Noted { time, target: target.clone(), detail: detail.clone(), blocked });
            (self.tell)(Event { time, kind: ALERT.into(), target, detail, blocked });
        }
    }

    fn name_of(&self, ip: &IpAddr) -> String {
        self.names.lock().unwrap().get(ip).cloned().unwrap_or_else(|| ip.to_string())
    }

    fn carried(&self, target: &str, down: usize, up: usize) {
        self.book.add(target, stats::Count { down: down as u64, up: up as u64, ..Default::default() });
        if up > 0 {
            let alert = self.watch.lock().unwrap().upload(target, self.book.sent(target));
            self.alert(alert, false);
        }
    }

    /// Looks for scans. Also called before anybody has answered, because most
    /// of what a scan tries never answers. Twice for one try does no harm.
    fn tried(&self, to: SocketAddr, blocked: bool) {
        let alert = self.watch.lock().unwrap().connection(Instant::now(), to.ip(), to.port(), blocked);
        self.alert(alert, blocked);
    }

    fn connection(&self, kind: &str, to: SocketAddr, refused: Option<String>) {
        let blocked = refused.is_some();
        self.book.add(&self.name_of(&to.ip()), stats::Count { connections: u64::from(!blocked), blocked: u64::from(blocked), ..Default::default() });
        self.tried(to, blocked);
        let name = self.names.lock().unwrap().get(&to.ip()).cloned();
        let (target, address) = match name {
            Some(name) => (format!("{name}:{}", to.port()), to.ip().to_string()),
            None => (to.to_string(), String::new()),
        };
        let detail = [refused.as_deref().unwrap_or_default(), &address].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
        self.say(kind, target, detail, refused.is_some());
    }

    /// Whether the allow-list has it. No protocol: a ping.
    fn allows(&self, to: SocketAddr, protocol: Option<Protocol>) -> bool {
        let allow = self.allow.lock().unwrap();
        let Some(rules) = &*allow else { return true };
        let listed = self.listed.lock().unwrap();
        let names = listed.get(&to.ip()).into_iter().flatten().map(|n| Some(n.as_str())).chain([None]);
        let covers = |rule: &Rule, name| match protocol {
            Some(protocol) => rule.covers(&Target { name, ip: to.ip(), port: to.port(), protocol }),
            None => rule.covers_host(name, to.ip()),
        };
        names.into_iter().any(|name| rules.iter().any(|r| covers(r, name)))
    }

    /// Looking a name up already tells its owner something, so that needs the list too.
    fn may_ask(&self, question: &[u8]) -> bool {
        let allow = self.allow.lock().unwrap();
        let Some(rules) = &*allow else { return true };
        let name = wire::dns(question).map(|(name, ..)| name);
        let known = name.as_ref().is_some_and(|n| rules.iter().any(|r| r.covers_name(n)));
        drop(allow);
        if !known {
            self.book.add(name.as_deref().unwrap_or("Unreadable question"), stats::Count { blocked: 1, ..Default::default() });
            self.say("DNS", name.unwrap_or("Unreadable question".into()), UNLISTED.into(), true);
        }
        known
    }

    fn lookup(&self, answer: &[u8]) {
        let Some((name, kind, found)) = wire::dns(answer) else { return };
        let alert = self.watch.lock().unwrap().name(Instant::now(), &name);
        self.alert(alert, false);
        let kind = match kind {
            1 => "A".to_owned(),
            28 => "AAAA".to_owned(),
            65 => "HTTPS".to_owned(),
            n => format!("Type {n}"),
        };
        let mut names = self.names.lock().unwrap();
        if names.len() > 20_000 {
            names.clear();
        }
        names.extend(found.iter().map(|ip| (*ip, name.clone())));
        drop(names);
        // Kept without a list too, for when one is added while the VM runs.
        let mut listed = self.listed.lock().unwrap();
        if listed.len() > 20_000 {
            listed.clear();
        }
        for ip in &found {
            listed.entry(*ip).or_default().insert(name.clone());
        }
        drop(listed);
        let detail = found.first().map_or_else(|| kind.clone(), |ip| format!("{kind} {ip}"));
        self.say("DNS", name, detail, false);
    }
}

/// Makes Windows send through the interface the policy looked at, even if the
/// routing table changes in between.
fn bind(socket: &impl std::os::windows::io::AsRawSocket, v6: bool, interface: u32) -> Result<()> {
    // Windows wants the number the other way round for IPv4.
    let (level, option, value) = if v6 { (IPPROTO_IPV6, IPV6_UNICAST_IF, interface) } else { (IPPROTO_IP, IP_UNICAST_IF, interface.to_be()) };
    // SAFETY: the socket is open, and the value has the size that is given.
    let failed = unsafe { setsockopt(socket.as_raw_socket() as usize, level, option, (&raw const value).cast(), 4) };
    if failed != 0 {
        bail!("the network interface cannot be chosen");
    }
    Ok(())
}

async fn dial_tcp(to: SocketAddr, lookup: Lookup) -> Result<TcpStream> {
    let interface = policy::check(to.ip(), lookup)?;
    let socket = if to.is_ipv6() { TcpSocket::new_v6() } else { TcpSocket::new_v4() }?;
    bind(&socket, to.is_ipv6(), interface)?;
    let stream = tokio::time::timeout(DIAL, socket.connect(to)).await.context("No answer")?.context("No connection")?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

async fn dial_udp(to: SocketAddr, lookup: Lookup) -> Result<UdpSocket> {
    let interface = policy::check(to.ip(), lookup)?;
    let socket = UdpSocket::bind(if to.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }).await?;
    bind(&socket, to.is_ipv6(), interface)?;
    socket.connect(to).await?;
    Ok(socket)
}

/// The PC's own resolver is not used: it is often the router and knows local names.
/// A server that does not answer soon gets help from the next one.
async fn ask_dns(question: &[u8], options: &Options) -> Option<Vec<u8>> {
    let ask = |i: usize, server: IpAddr| async move {
        tokio::time::sleep(Duration::from_millis(300) * i as u32).await;
        let socket = dial_udp(SocketAddr::new(server, 53), options.lookup).await.ok()?;
        let mut answer = vec![0; 65535];
        // Asked twice, because datagrams get lost.
        for _ in 0..2 {
            socket.send(question).await.ok()?;
            let end = tokio::time::Instant::now() + Duration::from_millis(1500);
            while let Ok(got) = tokio::time::timeout_at(end, socket.recv(&mut answer)).await {
                let n = got.ok()?;
                if n >= 12 && answer[..2] == question[..2] {
                    answer.truncate(n);
                    return Some(answer);
                }
            }
        }
        None
    };
    let mut asked: futures::stream::FuturesUnordered<_> = options.dns.iter().enumerate().map(|(i, s)| ask(i, *s)).collect();
    while let Some(answer) = futures::StreamExt::next(&mut asked).await {
        if answer.is_some() {
            return answer;
        }
    }
    None
}

/// Moves the data of one connection until both sides have sent everything.
async fn carry(log: Arc<Log>, target: String, mut stream: TcpStream, mut from_vm: mpsc::Receiver<Vec<u8>>, to_vm: mpsc::Sender<Vec<u8>>, wake: Arc<Notify>, failed: Arc<std::sync::atomic::AtomicBool>) {
    let (mut read, mut write) = stream.split();
    let told = wake.clone();
    let up = async {
        while let Some(data) = from_vm.recv().await {
            told.notify_one(); // there is room again
            write.write_all(&data).await?;
            log.carried(&target, 0, data.len());
        }
        write.shutdown().await
    };
    let down = async {
        loop {
            // Room first, so that no memory waits for data.
            let Ok(room) = to_vm.reserve().await else { return Ok(()) };
            let mut data = Vec::with_capacity(CHUNK);
            if read.read_buf(&mut data).await? == 0 {
                break;
            }
            log.carried(&target, data.len(), 0);
            room.send(data);
            wake.notify_one();
        }
        drop(to_vm);
        wake.notify_one();
        std::io::Result::Ok(())
    };
    if let Err(e) = tokio::try_join!(up, down) {
        log.say("TCP", target.clone(), format!("Broken off: {e}"), false);
        failed.store(true, Relaxed);
    }
    wake.notify_one();
}

async fn carry_udp(log: Arc<Log>, to: SocketAddr, port: u16, mut from_vm: mpsc::Receiver<Vec<u8>>, out: Out, lookup: Lookup) {
    let Ok(socket) = dial_udp(to, lookup).await else { return };
    let (mut buffer, target) = (vec![0; 65535], log.name_of(&to.ip()));
    loop {
        tokio::select! {
            data = from_vm.recv() => match data {
                Some(data) => {
                    log.carried(&target, 0, data.len());
                    drop(socket.send(&data).await);
                }
                None => return,
            },
            // An error here is "nobody listens there"; the VM finds out by itself.
            got = socket.recv(&mut buffer) => if let Ok(n) = got {
                log.carried(&target, n, 0);
                out.datagram(wire::UDP, to.ip(), &wire::udp((to.ip(), to.port()), (out.home.ip_for(to.ip()), port), &buffer[..n]));
            },
            () = tokio::time::sleep(UDP_IDLE) => return,
        }
    }
}

impl Net {
    fn new(options: Options, frames: mpsc::UnboundedSender<Vec<u8>>, waiting: Arc<AtomicU64>, wake: Arc<Notify>) -> Self {
        let out = Out { home: options.home, frames, waiting, mac: Arc::new(Mutex::new([0xff; 6])) };
        let mut card = Card { arrived: VecDeque::new(), out: out.clone() };
        let mut config = Config::new(HardwareAddress::Ip);
        config.random_seed = u64::from_ne_bytes(crate::passkey::random());
        let mut interface = Interface::new(config, &mut card, smoltcp::time::Instant::ZERO);
        interface.update_ip_addrs(|a| {
            a.push(IpCidr::new(options.home.gateway.into(), options.home.prefix)).expect("room for both");
            a.push(IpCidr::new(options.home.gateway6.into(), options.home.prefix6)).expect("room for both");
        });
        // Answers for any address the VM may talk to.
        interface.routes_mut().add_default_ipv4_route(options.home.gateway).expect("room for both");
        interface.routes_mut().add_default_ipv6_route(options.home.gateway6).expect("room for both");
        interface.set_any_ip(true);
        let (news, heard) = mpsc::unbounded_channel();
        let log = options.log.clone();
        Net {
            options,
            out,
            card,
            interface,
            sockets: SocketSet::new(vec![]),
            started: Instant::now(),
            flows: HashMap::new(),
            dialing: HashSet::new(),
            udp: HashMap::new(),
            news,
            heard: Some(heard),
            wake,
            pings: Arc::new(Semaphore::new(MAX_PINGS)),
            lookups: Arc::new(Semaphore::new(256)),
            log,
            told: None,
        }
    }

    fn now(&self) -> smoltcp::time::Instant {
        smoltcp::time::Instant::from_micros(self.started.elapsed().as_micros() as i64)
    }

    async fn run(mut self, mut frames: mpsc::Receiver<Vec<u8>>) {
        let mut heard = self.heard.take().expect("runs once");
        let wake = self.wake.clone();
        loop {
            let now = self.now();
            let pause = self.interface.poll_delay(now, &self.sockets).map_or(Duration::from_secs(1), Duration::from);
            tokio::select! {
                frame = frames.recv() => {
                    let Some(frame) = frame else { return };
                    self.frame(&frame);
                    for _ in 0..255 {
                        let Ok(frame) = frames.try_recv() else { break };
                        self.frame(&frame);
                    }
                }
                Some(news) = heard.recv() => self.hear(news),
                () = wake.notified() => {}
                // Zero means "now", but not when the engine is behind.
                () = tokio::time::sleep(pause.max(Duration::from_millis(1))) => {}
            }
            // It forgets the router after a while.
            if self.told.is_some_and(|t| t.elapsed() > Duration::from_secs(600)) {
                self.told = Some(Instant::now());
                self.out.packet(&dhcp::advertisement(&self.options.home, MAC));
            }
            let now = self.now();
            self.interface.poll(now, &mut self.card, &mut self.sockets);
            self.move_data();
            self.interface.poll(now, &mut self.card, &mut self.sockets);
        }
    }

    /// Lets through questions about where the gateway is, and packets from the
    /// VM's own two addresses. Everything else ends here.
    fn frame(&mut self, f: &[u8]) {
        match f.get(12..14) {
            Some([8, 6]) => {
                if let Some(reply) = wire::arp_reply(f, self.options.home.gateway, MAC) {
                    self.out.mac.lock().unwrap().copy_from_slice(&f[6..12]);
                    self.out.frame(reply);
                }
            }
            Some([8, 0] | [0x86, 0xdd]) => {
                let Some(p) = Packet::read(&f[14..]) else { return };
                let home = self.options.home;
                if let Some(reply) = wire::neighbour_reply(&p, home.gateway6, MAC) {
                    self.out.mac.lock().unwrap().copy_from_slice(&f[6..12]);
                    return self.out.packet(&reply);
                }
                if let Some(search) = &self.options.dhcp {
                    if let Some(packets) = dhcp::answer(&p, &home, MAC, search) {
                        if p.is_icmp() {
                            self.told = Some(Instant::now());
                        }
                        self.out.mac.lock().unwrap().copy_from_slice(&f[6..12]);
                        return packets.iter().for_each(|p| self.out.packet(p));
                    }
                    if let Some(reply) = wire::neighbour_reply(&p, dhcp::LINK, MAC) {
                        self.out.mac.lock().unwrap().copy_from_slice(&f[6..12]);
                        return self.out.packet(&reply);
                    }
                }
                if p.from() != home.ip_for(p.to()) {
                    return;
                }
                let gateway = home.gateway_for(p.to());
                match p.protocol() {
                    // Pieces of packets are not put together again.
                    _ if p.is_part() => {}
                    _ if p.to() == gateway && ping::is_ping(&p) => self.out.icmp(gateway, &ping::pong(&p)),
                    // Talk between neighbours, not meant to go further.
                    _ if p.is_icmp() && !ping::is_ping(&p) && (p.is_v6() || p.to() == gateway) => {}
                    wire::TCP => self.tcp(&p),
                    _ if p.to() != gateway && ping::is_probe(&p) => self.probe(&p),
                    wire::UDP => self.datagram(&p),
                    n => self.log.say("IP", p.to().to_string(), format!("Protocol {n} is not carried"), true),
                }
            }
            _ => {}
        }
    }

    fn tcp(&mut self, p: &Packet) {
        let (Some((from, to)), Some(flags)) = (p.ports(), p.body().get(13)) else { return };
        let key = (from, SocketAddr::new(p.to(), to));
        // Only the start of a connection needs a decision.
        if flags & 0b1_0010 != 0b10 {
            return self.card.arrived.push_back(p.bytes().to_vec());
        }
        if let Some(flow) = self.flows.get(&key) {
            // A finished connection makes room for a new one from the same port.
            if self.sockets.get::<tcp::Socket>(flow.socket).state() != tcp::State::TimeWait {
                return self.card.arrived.push_back(p.bytes().to_vec());
            }
            let old = self.flows.remove(&key).expect("just seen");
            self.sockets.remove(old.socket);
        }
        if self.dialing.contains(&key) {
            return; // asked again while we connect
        }
        let gateway = self.options.home.gateway_for(p.to());
        let dns = p.to() == gateway && to == 53;
        let checked = match dns {
            // Questions in here are not looked at, so not with a list. Programs use UDP.
            true if self.log.allow.lock().unwrap().is_some() => Err(anyhow::anyhow!(UNLISTED)),
            true => Ok(0),
            false if p.to() == gateway => Err(anyhow::anyhow!("The gateway only answers DNS")),
            false => policy::check(p.to(), self.options.lookup)
                .and_then(|i| if self.log.allows(key.1, Some(Protocol::Tcp)) { Ok(i) } else { bail!(UNLISTED) }),
        };
        let full = self.flows.len() + self.dialing.len() >= MAX_FLOWS;
        if checked.is_err() || full {
            let why = checked.err().map_or("Too many connections".into(), |e| e.to_string());
            self.log.connection("TCP", key.1, Some(why));
            return self.refuse(p);
        }
        self.dialing.insert(key);
        if !dns {
            self.log.tried(key.1, false);
        }
        let (news, options, syn) = (self.news.clone(), self.options.clone(), p.bytes().to_vec());
        tokio::spawn(async move {
            let mut result = Err(anyhow::anyhow!("No DNS server"));
            if dns {
                for server in &options.dns {
                    result = dial_tcp(SocketAddr::new(*server, 53), options.lookup).await;
                    if result.is_ok() {
                        break;
                    }
                }
            } else {
                result = dial_tcp(key.1, options.lookup).await;
            }
            let _ = news.send(News::Connected(key, syn, result));
        });
    }

    fn refuse(&self, syn: &Packet) {
        if let Some(reset) = wire::reset(syn) {
            self.out.datagram(wire::TCP, syn.to(), &reset);
        }
    }

    fn hear(&mut self, news: News) {
        match news {
            News::UdpEnded(key) => {
                // Unless the VM has already started again.
                if self.udp.get(&key).is_some_and(|u| u.is_closed()) {
                    self.udp.remove(&key);
                }
            }
            News::Connected(key, syn, result) => {
                self.dialing.remove(&key);
                let packet = Packet::read(&syn).expect("read before");
                let stream = match result {
                    Ok(stream) => stream,
                    Err(e) => {
                        // Refused by the policy, or nobody answered there.
                        let refused = policy::check(key.1.ip(), self.options.lookup).is_err();
                        if refused {
                            self.log.connection("TCP", key.1, Some(e.to_string()));
                        } else {
                            self.log.say("TCP", key.1.to_string(), e.to_string(), false);
                        }
                        return self.refuse(&packet);
                    }
                };
                self.log.connection("TCP", key.1, None);
                let buffer = |n: usize| tcp::SocketBuffer::new(vec![0; n]);
                let mut socket = tcp::Socket::new(buffer(FROM_VM), buffer(TO_VM));
                socket.set_nagle_enabled(false);
                socket.set_ack_delay(Some(smoltcp::time::Duration::from_millis(5)));
                socket.set_keep_alive(Some(smoltcp::time::Duration::from_secs(60)));
                if socket.listen((IpAddress::from(key.1.ip()), key.1.port())).is_err() {
                    return self.refuse(&packet);
                }
                let (to_remote, from_vm) = mpsc::channel(4);
                let (to_vm, from_remote) = mpsc::channel(8);
                let failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let target = self.log.name_of(&key.1.ip());
                tokio::spawn(carry(self.log.clone(), target, stream, from_vm, to_vm, self.wake.clone(), failed.clone()));
                let flow = Flow { socket: self.sockets.add(socket), to_remote: Some(to_remote), from_remote, rest: vec![], sent: 0, ended: false, failed };
                self.flows.insert(key, flow);
                // Now the VM's request finds somebody listening. It is the only
                // new one at this address, because nothing else is let in.
                self.card.arrived.push_back(syn);
                let now = self.now();
                self.interface.poll(now, &mut self.card, &mut self.sockets);
            }
        }
    }

    fn move_data(&mut self) {
        let sockets = &mut self.sockets;
        self.flows.retain(|_, flow| {
            let socket = sockets.get_mut::<tcp::Socket>(flow.socket);
            if flow.failed.load(Relaxed) && socket.state() != tcp::State::Closed {
                socket.abort();
            }
            // From the VM.
            if let Some(to) = &flow.to_remote {
                while socket.can_recv()
                    && let Ok(room) = to.try_reserve()
                {
                    let data = socket.recv(|b| (b.len().min(CHUNK), b[..b.len().min(CHUNK)].to_vec()));
                    room.send(data.unwrap_or_default());
                }
                let begun = !matches!(socket.state(), tcp::State::Listen | tcp::State::SynReceived);
                if begun && !socket.may_recv() && !socket.can_recv() {
                    flow.to_remote = None;
                }
            }
            // To the VM.
            while socket.can_send() {
                if flow.sent == flow.rest.len() {
                    match flow.from_remote.try_recv() {
                        Ok(data) => (flow.rest, flow.sent) = (data, 0),
                        Err(mpsc::error::TryRecvError::Empty) => break,
                        Err(mpsc::error::TryRecvError::Disconnected) => {
                            if !flow.ended {
                                flow.ended = true;
                                socket.close();
                            }
                            break;
                        }
                    }
                }
                flow.sent += socket.send_slice(&flow.rest[flow.sent..]).unwrap_or(0);
            }
            // Listening again means that the VM gave up right away.
            let over = matches!(socket.state(), tcp::State::Closed | tcp::State::Listen);
            if over {
                // An abort has to tell the VM first; one poll does that.
                if socket.state() == tcp::State::Closed && socket.remote_endpoint().is_some() {
                    return true;
                }
                sockets.remove(flow.socket);
            }
            !over
        });
    }

    fn datagram(&mut self, p: &Packet) {
        let (Some((from, to)), body) = (p.ports(), p.body()) else { return };
        let len = usize::from(u16::from_be_bytes([body[4], body[5]]));
        if len < 8 || len > body.len() {
            return;
        }
        let (data, key) = (body[8..len].to_vec(), (from, SocketAddr::new(p.to(), to)));
        let gateway = self.options.home.gateway_for(p.to());
        if p.to() == gateway {
            if to != 53 || data.len() < 12 {
                return self.out.trouble(Trouble::NoPort, p);
            }
            let Ok(turn) = self.lookups.clone().try_acquire_owned() else { return };
            let (out, options, log) = (self.out.clone(), self.options.clone(), self.log.clone());
            if !log.may_ask(&data) {
                return out.datagram(wire::UDP, gateway, &wire::udp((gateway, 53), (out.home.ip_for(gateway), from), &wire::dns_refused(&data)));
            }
            tokio::spawn(async move {
                if let Some(answer) = ask_dns(&data, &options).await {
                    log.lookup(&answer);
                    out.datagram(wire::UDP, gateway, &wire::udp((gateway, 53), (out.home.ip_for(gateway), from), &answer));
                }
                drop(turn);
            });
            return;
        }
        // A list that was changed counts for what is under way too.
        if let Some(flow) = self.udp.get(&key).filter(|f| !f.is_closed() && self.log.allows(key.1, Some(Protocol::Udp))) {
            let _ = flow.try_send(data);
            return;
        }
        let listed = self.log.allows(key.1, Some(Protocol::Udp));
        if let Err(e) = policy::check(p.to(), self.options.lookup).and_then(|_| if listed { Ok(()) } else { bail!(UNLISTED) }) {
            self.log.connection("UDP", key.1, Some(e.to_string()));
            return self.out.trouble(Trouble::NoPort, p);
        }
        if self.udp.len() >= MAX_FLOWS {
            return;
        }
        self.log.connection("UDP", key.1, None);
        let (flow, from_vm) = mpsc::channel(256);
        let _ = flow.try_send(data);
        self.udp.insert(key, flow);
        let (out, news, lookup, log) = (self.out.clone(), self.news.clone(), self.options.lookup, self.log.clone());
        tokio::spawn(async move {
            carry_udp(log, key.1, from, from_vm, out, lookup).await;
            let _ = news.send(News::UdpEnded(key));
        });
    }

    fn probe(&self, p: &Packet) {
        let say = |refused: Option<String>| {
            let blocked = refused.is_some();
            if policy::is_local(p.to()) {
                let alert = self.log.watch.lock().unwrap().connection(Instant::now(), p.to(), 0, blocked);
                self.log.alert(alert, blocked);
            }
            self.log.say("ICMP", p.to().to_string(), refused.unwrap_or("Ping or trace".into()), blocked);
        };
        let listed = self.log.allows(SocketAddr::new(p.to(), 0), None);
        if let Err(e) = policy::check(p.to(), self.options.lookup).and_then(|_| if listed { Ok(()) } else { bail!(UNLISTED) }) {
            say(Some(e.to_string()));
            return self.out.trouble(Trouble::Refused, p);
        }
        if p.ttl() < 2 {
            return self.out.trouble(Trouble::Expired, p);
        }
        if p.is_icmp() && !ping::is_ping(p) {
            return;
        }
        say(None);
        let Ok(turn) = self.pings.clone().try_acquire_owned() else { return };
        let (out, packet, lookup) = (self.out.clone(), p.bytes().to_vec(), self.options.lookup);
        tokio::task::spawn_blocking(move || {
            if let Some((from, message)) = ping::answer(&packet, lookup) {
                out.icmp(from, &message);
            }
            drop(turn);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use uds_windows::UnixListener;

    const GUEST: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 77, 77, 2));
    const GATEWAY: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 77, 77, 1));

    fn guest6() -> IpAddr {
        Home::default().ip6.into()
    }

    /// The engine's side of the cable, with a TCP/IP stack as the VM's.
    struct Vm {
        engine: UnixStream,
        events: Arc<Mutex<Vec<Event>>>,
    }

    fn vm(lookup: Lookup) -> Vm {
        let path = std::env::temp_dir().join(format!("net-{}.sock", crate::passkey::random::<6>().map(|b| format!("{b:02x}")).concat()));
        let listener = UnixListener::bind(&path).unwrap();
        let engine = UnixStream::connect(&path).unwrap();
        let (other, _) = listener.accept().unwrap();
        let _ = std::fs::remove_file(&path);
        let events = Arc::new(Mutex::new(vec![]));
        let log = events.clone();
        let log = Log::new(move |e| log.lock().unwrap().push(e), ALLOW.with(Clone::clone), Arc::default());
        let options = Options { home: Home::default(), dns: vec![], lookup, log, traffic: Arc::default(), dhcp: None };
        std::thread::spawn(move || serve(other, options));
        engine.set_read_timeout(Some(Duration::from_millis(600))).unwrap();
        let mut vm = Vm { engine, events };
        let mut arp = vec![0xff; 6];
        arp.extend([2, 0, 0, 0, 0, 1, 8, 6, 0, 1, 8, 0, 6, 4, 0, 1, 2, 0, 0, 0, 0, 1]);
        arp.extend([10, 77, 77, 2]);
        arp.extend([0; 6]);
        arp.extend([10, 77, 77, 1]);
        vm.send(&arp);
        assert_eq!(&vm.receive().unwrap()[..6], [2, 0, 0, 0, 0, 1]);
        vm
    }

    impl Vm {
        fn send(&mut self, frame: &[u8]) {
            self.engine.write_all(&[&(frame.len() as u32).to_be_bytes(), frame].concat()).unwrap();
        }
        fn packet(&mut self, protocol: u8, from: IpAddr, to: IpAddr, body: &[u8]) {
            for p in wire::ip(protocol, from, to, 7, body) {
                self.send(&[&[0; 12][..], if from.is_ipv6() { &[0x86, 0xdd] } else { &[8, 0] }, &p].concat());
            }
        }
        fn receive(&mut self) -> Option<Vec<u8>> {
            let mut len = [0; 4];
            self.engine.read_exact(&mut len).ok()?;
            let mut f = vec![0; u32::from_be_bytes(len) as usize];
            self.engine.read_exact(&mut f).ok()?;
            Some(f)
        }
        fn syn(&mut self, from: IpAddr, to: IpAddr, port: u16) -> Option<Vec<u8>> {
            let mut b = vec![0x9c, 0x40];
            b.extend(port.to_be_bytes());
            b.extend([0, 0, 0, 5, 0, 0, 0, 0, 0x50, 2, 0xff, 0xff, 0, 0, 0, 0]);
            let check = wire::sum(&[&wire::pseudo(wire::TCP, from, to, 20), &b]);
            b[16..18].copy_from_slice(&check.to_be_bytes());
            self.packet(wire::TCP, from, to, &b);
            self.receive()
        }
    }

    thread_local!(static ALLOW: Arc<Mutex<Option<Vec<Rule>>>> = Arc::default());

    #[test]
    fn with_a_list_nothing_else_is_asked_for_or_reached() {
        ALLOW.with(|a| *a.lock().unwrap() = Some(vec!["*.debian.org".parse().unwrap(), "9.9.9.9:443".parse().unwrap()]));
        let mut vm = vm(gateway);
        for (to, port) in [("1.1.1.1", 443), ("9.9.9.9", 80), ("10.77.77.1", 53)] {
            assert_eq!(vm.syn(GUEST, to.parse().unwrap(), port).unwrap()[14 + 20 + 13] & 4, 4, "{to}:{port}");
        }
        let mut question = b"\0\x09\x01\0\0\x01\0\0\0\0\0\0".to_vec();
        question.extend(b"\x04evil\x07example\0\0\x01\0\x01");
        vm.packet(wire::UDP, GUEST, GATEWAY, &wire::udp((GUEST, 4000), (GATEWAY, 53), &question));
        assert_eq!(vm.receive().unwrap()[14 + 20 + 8 + 3] & 15, 5);
        vm.packet(wire::UDP, GUEST, "1.1.1.1".parse().unwrap(), &wire::udp((GUEST, 4000), ("1.1.1.1".parse().unwrap(), 53), &question));
        assert_eq!(vm.receive().unwrap()[14 + 20], 3);
        let events = vm.events.lock().unwrap().clone();
        assert!(events.len() == 5 && events.iter().all(|e| e.blocked && e.detail.contains(UNLISTED)), "{events:?}");
    }

    /// As if everything were reached through the gateway: only the address counts.
    fn gateway(_: IpAddr) -> Result<policy::Route> {
        Ok(policy::Route { prefix: 0, interface: 0, loopback: false, near: false })
    }

    #[test]
    fn local_addresses_are_refused_and_logged() {
        // A real service on this PC that must stay out of reach.
        let service = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        service.set_nonblocking(true).unwrap();
        let port = service.local_addr().unwrap().port();
        let mut vm = vm(gateway);
        for to in ["127.0.0.1", "10.77.77.1", "192.168.1.1", "169.254.169.254", "172.17.0.1", "100.64.1.1"] {
            let answer = vm.syn(GUEST, to.parse().unwrap(), port).unwrap();
            assert_eq!(answer[14 + 20 + 13] & 4, 4, "{to} was not reset");
        }
        assert!(service.accept().is_err(), "somebody connected");
        let events = vm.events.lock().unwrap().clone();
        assert!(events.iter().filter(|e| e.kind == "TCP").count() == 6 && events.iter().filter(|e| e.kind == ALERT).count() == 1 && events.iter().all(|e| e.blocked), "{events:?}");
    }

    #[test]
    fn nothing_but_the_vms_own_addresses_get_an_answer() {
        let mut vm = vm(gateway);
        // Another sender, then nonsense as IPv6, then a protocol that is not carried.
        assert!(vm.syn("10.77.77.9".parse().unwrap(), "1.1.1.1".parse().unwrap(), 443).is_none());
        vm.send(&[&[0; 12][..], &[0x86, 0xdd], &[0x60; 60]].concat());
        assert!(vm.receive().is_none());
        vm.packet(47, GUEST, "1.1.1.1".parse().unwrap(), &[0; 20]);
        assert!(vm.receive().is_none());
        // Broken frames do not end the connection.
        for n in [0, 1, 13, 14, 20, 33] {
            vm.send(&[&[0; 12][..], &[8, 0], &[0x45; 40]].concat()[..n.max(1)]);
        }
        assert!(vm.syn(GUEST, "192.168.1.1".parse().unwrap(), 80).is_some());
    }

    #[test]
    fn datagrams_to_local_addresses_are_refused() {
        let mut vm = vm(gateway);
        for to in ["192.168.1.1", "224.0.0.251", "255.255.255.255", "10.77.77.1"] {
            let to = to.parse().unwrap();
            vm.packet(wire::UDP, GUEST, to, &wire::udp((GUEST, 4000), (to, 5353), b"hello"));
            let f = vm.receive().unwrap();
            assert_eq!((f[14 + 9], f[14 + 20], f[14 + 21]), (wire::ICMP, 3, 3), "{to}");
        }
    }

    #[test]
    fn local_ipv6_is_refused_and_logged() {
        let service = std::net::TcpListener::bind("[::]:0").unwrap();
        service.set_nonblocking(true).unwrap();
        let port = service.local_addr().unwrap().port();
        let mut vm = vm(gateway);
        for to in ["::1", "fd77:77:77::1", "fe80::1", "fd12::1", "::ffff:127.0.0.1", "2002:7f00:1::1"] {
            let answer = vm.syn(guest6(), to.parse().unwrap(), port).unwrap();
            assert_eq!((&answer[12..14], answer[14 + 40 + 13] & 4), (&[0x86, 0xdd][..], 4), "{to} was not reset");
        }
        assert!(service.accept().is_err(), "somebody connected");
        for to in ["fe80::1", "ff02::fb", "fd77:77:77::1"] {
            let to = to.parse().unwrap();
            vm.packet(wire::UDP, guest6(), to, &wire::udp((guest6(), 4000), (to, 5353), b"hello"));
            let f = vm.receive().unwrap();
            assert_eq!((f[14 + 6], f[14 + 40], f[14 + 41]), (wire::ICMP6, 1, 4), "{to}");
        }
        let events = vm.events.lock().unwrap().clone();
        assert!(events.iter().filter(|e| e.kind == "TCP").count() == 6 && events.iter().all(|e| e.blocked), "{events:?}");
        // Another sender.
        assert!(vm.syn("fd77:77:77::9".parse().unwrap(), "2606:4700:4700::1111".parse().unwrap(), 443).is_none());
    }

    #[test]
    fn the_gateway_answers_pings() {
        let mut vm = vm(gateway);
        for (from, to, ask, answer) in [(GUEST, GATEWAY, 8, 0), (guest6(), Home::default().gateway6.into(), 128, 129)] {
            let echo = wire::icmp(vec![ask, 0, 0, 0, 1, 2, 3, 4, 5], from, to);
            vm.packet(wire::icmp_for(to), from, to, &echo);
            let f = vm.receive().unwrap();
            let p = Packet::read(&f[14..]).unwrap();
            assert_eq!((p.from(), p.to(), p.body()[0], &p.body()[4..]), (to, from, answer, &[1, 2, 3, 4, 5][..]));
        }
    }
}
