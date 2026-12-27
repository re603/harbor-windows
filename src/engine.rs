//! Finds paired phones, keeps a link to each, and moves files both ways.
//!
//! The PC never listens: every connection is opened from here.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::proto::{self, HsError, Opener, Sealer, Session, CHUNK, PORT, T_DATA, T_JSON};
use crate::store::{self, Config, Device};

const CONFIG_FILE: &str = "settings.json";
const HISTORY_FILE: &str = "history.json";
const HISTORY_MAX: usize = 50;
const NEARBY_TTL: Duration = Duration::from_secs(6);
/// A device that was declined is not allowed to ask again for this long.
const ASK_MUTE: Duration = Duration::from_secs(5);
/// The target that means "every paired device".
pub const ALL: &str = "all";
const REDIAL_STEPS: [u64; 5] = [2, 5, 10, 20, 30];
const REDIAL_REFUSED: Duration = Duration::from_secs(300);

pub enum Event {
    /// Something the window shows has changed.
    State,
    /// The list of paired devices (or a name) changed.
    Devices,
    Received { name: String, from: String, items: u64, path: Option<String> },
    /// A phone or tablet asks to pair: the question must be put in front of the user.
    PairRequest,
}

/// "phone" unless the device says it is a tablet.
fn kind_of(v: &Value) -> String {
    if v.as_str() == Some("tablet") { "tablet" } else { "phone" }.to_string()
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TransferView {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    /// "out" or "in"
    pub dir: String,
    pub name: String,
    /// How many things were picked (a folder counts as one).
    #[serde(default)]
    pub items: u64,
    pub files: u64,
    pub bytes: i64,
    pub done: u64,
    /// waiting | active | done | failed | cancelled
    pub state: String,
    #[serde(default)]
    pub skipped: u64,
    pub path: Option<String>,
    pub time: u64,
}

#[derive(Serialize)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub online: bool,
    /// "phone" or "tablet"
    pub kind: String,
}

#[derive(Serialize)]
pub struct NearbyView {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Serialize)]
pub struct PairingView {
    pub id: String,
    pub name: String,
    pub kind: String,
    /// asked (the device asks us) | connecting | waiting | done | declined | failed
    pub state: String,
}

#[derive(Serialize)]
pub struct Snapshot {
    pub name: String,
    pub devices: Vec<DeviceView>,
    pub target: Option<String>,
    pub nearby: Vec<NearbyView>,
    pub pairing: Option<PairingView>,
    pub transfers: Vec<TransferView>,
    pub download_dir: String,
}

struct Transfer {
    view: TransferView,
    cancel: Arc<AtomicBool>,
    sock: Option<TcpStream>,
}

struct LinkWriter {
    stream: TcpStream,
    tx: Sealer,
}

impl LinkWriter {
    fn send(&mut self, v: &Value) -> io::Result<()> {
        self.tx.send_json(&mut &self.stream, v)
    }
}

struct Link {
    gen: u64,
    addr: SocketAddr,
    writer: Arc<Mutex<LinkWriter>>,
    /// When the phone was last heard on this link (see `tick_ms`).
    heard: Arc<AtomicU64>,
}

struct Nearby {
    name: String,
    kind: String,
    addr: SocketAddr,
    /// Where its discovery answers come from; a "declined" goes back there.
    udp: Option<SocketAddr>,
    /// When it last asked to pair with this PC.
    asked: Option<Instant>,
    /// Whether the phone says it has this PC paired.
    paired: bool,
    seen: Instant,
}

struct Redial {
    step: usize,
    next: Instant,
}

struct Pairing {
    gen: u64,
    id: String,
    name: String,
    kind: String,
    state: &'static str,
    sock: Option<TcpStream>,
}

struct State {
    cfg: Config,
    links: HashMap<String, Link>,
    dialing: HashSet<String>,
    nearby: HashMap<String, Nearby>,
    redial: HashMap<String, Redial>,
    pairing_mode: bool,
    pairing: Option<Pairing>,
    /// Devices whose request was declined, and until when they are ignored.
    muted: HashMap<String, Instant>,
    transfers: Vec<Transfer>,
    offers: HashSet<String>,
    gen: u64,
}

pub struct Engine {
    st: Mutex<State>,
    changed: Condvar,
    kick: (Mutex<bool>, Condvar),
    on_event: Box<dyn Fn(Event) + Send + Sync>,
    /// Extra addresses to look at, for testing without a shared network.
    extra_peers: Vec<SocketAddr>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Milliseconds on a clock that only runs forward.
fn tick_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

fn psk_of(d: &Device) -> Option<[u8; 32]> {
    proto::unhex(&d.psk)?.try_into().ok()
}

fn default_name() -> String {
    std::env::var("COMPUTERNAME").ok().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "PC".into())
}

impl Engine {
    pub fn new(on_event: Box<dyn Fn(Event) + Send + Sync>) -> Arc<Engine> {
        let mut cfg: Config = store::load(CONFIG_FILE);
        if cfg.id.len() != 32 {
            cfg.id = proto::new_id();
            cfg.name = default_name();
            store::save(CONFIG_FILE, &cfg);
        }
        if cfg.name.trim().is_empty() {
            cfg.name = default_name();
        }
        let history: Vec<TransferView> = store::load(HISTORY_FILE);
        let transfers = history
            .into_iter()
            .map(|view| Transfer { view, cancel: Arc::new(AtomicBool::new(false)), sock: None })
            .collect();
        let extra_peers = std::env::var("HARBOR_PEERS")
            .unwrap_or_default()
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        Arc::new(Engine {
            st: Mutex::new(State {
                cfg,
                links: HashMap::new(),
                dialing: HashSet::new(),
                nearby: HashMap::new(),
                redial: HashMap::new(),
                pairing_mode: false,
                pairing: None,
                muted: HashMap::new(),
                transfers,
                offers: HashSet::new(),
                gen: 0,
            }),
            changed: Condvar::new(),
            kick: (Mutex::new(false), Condvar::new()),
            on_event,
            extra_peers,
        })
    }

    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        thread::spawn(move || me.discovery_loop());
    }

    fn st(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn notify(&self) {
        self.changed.notify_all();
        (self.on_event)(Event::State);
    }

    fn kick(&self) {
        *self.kick.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.kick.1.notify_all();
    }

    fn wait_kick(&self, max: Duration) {
        let guard = self.kick.0.lock().unwrap_or_else(|e| e.into_inner());
        let (mut guard, _) = self
            .kick
            .1
            .wait_timeout_while(guard, max, |kicked| !*kicked)
            .unwrap_or_else(|e| e.into_inner());
        *guard = false;
    }

    fn save_cfg(st: &State) {
        store::save(CONFIG_FILE, &st.cfg);
    }

    fn save_history(st: &State) {
        let done: Vec<&TransferView> = st
            .transfers
            .iter()
            .map(|t| &t.view)
            .filter(|v| v.state != "waiting" && v.state != "active")
            .take(HISTORY_MAX)
            .collect();
        store::save(HISTORY_FILE, &done);
    }

    // ------------------------------------------------------------ snapshot

    pub fn download_dir(&self) -> PathBuf {
        let st = self.st();
        Self::download_dir_of(&st.cfg)
    }

    fn download_dir_of(cfg: &Config) -> PathBuf {
        match &cfg.download_dir {
            Some(d) if !d.is_empty() => PathBuf::from(d),
            // Straight into Downloads, where people look first; no folder of our own.
            _ => dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let st = self.st();
        let devices: Vec<DeviceView> = st
            .cfg
            .devices
            .iter()
            .map(|d| DeviceView {
                id: d.id.clone(),
                name: d.name.clone(),
                online: st.links.contains_key(&d.id),
                kind: if d.kind == "tablet" { "tablet" } else { "phone" }.to_string(),
            })
            .collect();
        let target = st
            .cfg
            .target
            .clone()
            .filter(|t| devices.iter().any(|d| &d.id == t) || (t == ALL && devices.len() > 1))
            .or_else(|| devices.first().map(|d| d.id.clone()));
        let mut nearby: Vec<NearbyView> = if st.pairing_mode {
            st.nearby
                .iter()
                .filter(|(id, n)| {
                    n.seen.elapsed() < NEARBY_TTL && !(n.paired && st.cfg.devices.iter().any(|d| &d.id == *id))
                })
                .map(|(id, n)| NearbyView { id: id.clone(), name: n.name.clone(), kind: n.kind.clone() })
                .collect()
        } else {
            Vec::new()
        };
        nearby.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Snapshot {
            name: st.cfg.name.clone(),
            devices,
            target,
            nearby,
            pairing: st.pairing.as_ref().map(|p| PairingView {
                id: p.id.clone(),
                name: p.name.clone(),
                kind: p.kind.clone(),
                state: p.state.to_string(),
            }),
            transfers: st.transfers.iter().map(|t| t.view.clone()).collect(),
            download_dir: Self::download_dir_of(&st.cfg).to_string_lossy().into_owned(),
        }
    }

    pub fn devices(&self) -> Vec<(String, String)> {
        self.st().cfg.devices.iter().map(|d| (d.id.clone(), d.name.clone())).collect()
    }

    pub fn autostart_decided(&self) -> bool {
        let mut st = self.st();
        let was = st.cfg.autostart_decided;
        if !was {
            st.cfg.autostart_decided = true;
            Self::save_cfg(&st);
        }
        was
    }

    // ------------------------------------------------------------ settings

    pub fn set_name(&self, name: &str) {
        let name: String = name.trim().chars().take(64).collect();
        if name.is_empty() {
            return;
        }
        let writers: Vec<Arc<Mutex<LinkWriter>>> = {
            let mut st = self.st();
            if st.cfg.name == name {
                return;
            }
            st.cfg.name = name.clone();
            Self::save_cfg(&st);
            st.links.values().map(|l| l.writer.clone()).collect()
        };
        for w in writers {
            let _ = w.lock().unwrap_or_else(|e| e.into_inner()).send(&json!({"type": "name", "name": name}));
        }
        self.notify();
    }

    pub fn set_download_dir(&self, dir: Option<String>) {
        let mut st = self.st();
        st.cfg.download_dir = dir;
        Self::save_cfg(&st);
        drop(st);
        self.notify();
    }

    pub fn set_target(&self, id: &str) {
        let mut st = self.st();
        let valid = st.cfg.devices.iter().any(|d| d.id == id) || (id == ALL && st.cfg.devices.len() > 1);
        if valid && st.cfg.target.as_deref() != Some(id) {
            st.cfg.target = Some(id.to_string());
            Self::save_cfg(&st);
            drop(st);
            self.notify();
        }
    }

    pub fn remove_device(&self, id: &str) {
        let link = {
            let mut st = self.st();
            let Some(pos) = st.cfg.devices.iter().position(|d| d.id == id) else { return };
            let dev = st.cfg.devices.remove(pos);
            let link = st.links.remove(id);
            if link.is_none() {
                st.cfg.removed.retain(|d| d.id != dev.id);
                st.cfg.removed.push(dev);
            }
            st.redial.remove(id);
            st.nearby.remove(id);
            for t in st.transfers.iter().filter(|t| t.view.device_id == id) {
                t.cancel.store(true, Ordering::SeqCst);
                if let Some(s) = &t.sock {
                    let _ = s.shutdown(Shutdown::Both);
                }
            }
            Self::save_cfg(&st);
            link
        };
        if let Some(link) = link {
            let mut w = link.writer.lock().unwrap_or_else(|e| e.into_inner());
            let _ = w.send(&json!({"type": "unpair"}));
            let _ = w.stream.shutdown(Shutdown::Both);
        }
        (self.on_event)(Event::Devices);
        self.notify();
    }

    /// Someone is looking (the window opened) or wants to send: make sure what we show
    /// is true right now. Linked phones are asked "still there?" and dropped if they do
    /// not answer within two seconds; phones that are not linked are looked for at once.
    pub fn refresh(self: &Arc<Self>) {
        let links: Vec<(Arc<Mutex<LinkWriter>>, Arc<AtomicU64>)> = {
            let mut st = self.st();
            st.redial.clear();
            st.links.values().map(|l| (l.writer.clone(), l.heard.clone())).collect()
        };
        self.kick();
        if links.is_empty() {
            return;
        }
        thread::spawn(move || {
            let asked = tick_ms();
            for (writer, _) in &links {
                let mut w = writer.lock().unwrap_or_else(|e| e.into_inner());
                if w.send(&json!({"type": "ping"})).is_err() {
                    let _ = w.stream.shutdown(Shutdown::Both);
                }
            }
            thread::sleep(Duration::from_secs(2));
            for (writer, heard) in &links {
                if heard.load(Ordering::SeqCst) < asked {
                    // Closing it ends the link's reader, which starts the search again.
                    let _ = writer.lock().unwrap_or_else(|e| e.into_inner()).stream.shutdown(Shutdown::Both);
                }
            }
        });
    }

    pub fn clear_history(&self) {
        let mut st = self.st();
        st.transfers.retain(|t| t.view.state == "waiting" || t.view.state == "active");
        Self::save_history(&st);
        drop(st);
        self.notify();
    }

    pub fn transfer_path(&self, id: &str) -> Option<PathBuf> {
        let st = self.st();
        st.transfers.iter().find(|t| t.view.id == id).and_then(|t| t.view.path.clone()).map(PathBuf::from)
    }

    /// Closes every link politely (the phone sees "Offline" at once).
    pub fn shutdown(&self) {
        let mut st = self.st();
        for (_, link) in st.links.drain() {
            let _ = link.writer.lock().unwrap_or_else(|e| e.into_inner()).stream.shutdown(Shutdown::Both);
        }
    }

    // ----------------------------------------------------------- discovery

    fn discovery_loop(self: Arc<Self>) {
        loop {
            let started = Instant::now();
            let (need, pairing, unicast) = {
                let st = self.st();
                let unlinked: Vec<&Device> =
                    st.cfg.devices.iter().filter(|d| !st.links.contains_key(&d.id)).collect();
                let mut unicast: Vec<SocketAddr> = unlinked
                    .iter()
                    .chain(st.cfg.removed.iter().collect::<Vec<_>>().iter())
                    .filter_map(|d| d.addr.as_ref()?.parse::<SocketAddr>().ok())
                    .map(|a| SocketAddr::new(a.ip(), PORT))
                    .collect();
                unicast.dedup();
                let asked = st.pairing.as_ref().is_some_and(|p| p.state == "asked");
                (st.pairing_mode || asked || !unlinked.is_empty(), st.pairing_mode, unicast)
            };
            // The PC cannot be called, so it calls out all the time: that is how a phone
            // or tablet finds it and can ask to pair. Slower while nothing is needed.
            self.probe_round(pairing, &unicast, !need);
            self.extra_round(pairing);
            self.redial_round();
            self.expire_nearby();
            let cycle = Duration::from_secs(if need { 2 } else { 3 });
            self.wait_kick(cycle.saturating_sub(started.elapsed()).max(Duration::from_millis(100)));
        }
    }

    fn probe_round(self: &Arc<Self>, pairing: bool, unicast: &[SocketAddr], idle: bool) {
        let (id, name) = {
            let st = self.st();
            (st.cfg.id.clone(), st.cfg.name.clone())
        };
        let msg = serde_json::to_vec(&json!({
            "harbor": 1, "type": "probe", "id": id, "name": name, "kind": "pc", "pairing": pairing
        }))
        .unwrap_or_default();

        let mut socks = Vec::new();
        for ifa in if_addrs::get_if_addrs().unwrap_or_default() {
            if ifa.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = &ifa.addr {
                if let Ok(s) = UdpSocket::bind((v4.ip, 0)) {
                    let _ = s.set_broadcast(true);
                    let _ = s.set_nonblocking(true);
                    let _ = s.send_to(&msg, (Ipv4Addr::BROADCAST, PORT));
                    let directed = u32::from(v4.ip) | !u32::from(v4.netmask);
                    let _ = s.send_to(&msg, (Ipv4Addr::from(directed), PORT));
                    socks.push(s);
                }
            }
        }
        if let Ok(s) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
            let _ = s.set_nonblocking(true);
            for a in unicast {
                let _ = s.send_to(&msg, a);
            }
            socks.push(s);
        }

        let end = Instant::now() + Duration::from_millis(1200);
        let mut buf = [0u8; 2048];
        while Instant::now() < end {
            for s in &socks {
                while let Ok((n, from)) = s.recv_from(&mut buf) {
                    if let Ok(v) = serde_json::from_slice::<Value>(&buf[..n]) {
                        let port = v["port"].as_u64().unwrap_or(PORT as u64) as u16;
                        self.on_here(&v, SocketAddr::new(from.ip(), port), Some(from));
                    }
                }
            }
            thread::sleep(Duration::from_millis(if idle { 120 } else { 40 }));
        }
    }

    /// Asks the extra test addresses over TCP who they are.
    fn extra_round(self: &Arc<Self>, pairing: bool) {
        for addr in self.extra_peers.clone() {
            let (id, name, linked) = {
                let st = self.st();
                (st.cfg.id.clone(), st.cfg.name.clone(), st.links.values().any(|l| l.addr == addr))
            };
            if linked {
                continue;
            }
            let Ok(mut s) = proto::connect(addr, Duration::from_millis(800)) else { continue };
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let mut hello = proto::hello("info", &id, &name);
            hello["pairing"] = json!(pairing);
            if proto::write_plain(&mut s, &hello).is_err() {
                continue;
            }
            if let Ok(v) = proto::read_plain(&mut s) {
                self.on_here(&v, addr, None);
            }
        }
    }

    fn on_here(self: &Arc<Self>, v: &Value, addr: SocketAddr, udp: Option<SocketAddr>) {
        if v["type"] != "here" {
            return;
        }
        let (Some(id), Some(name)) = (v["id"].as_str(), v["name"].as_str()) else { return };
        if id.len() != 32 {
            return;
        }
        let name: String = name.chars().take(64).collect();
        let kind = kind_of(&v["kind"]);
        let paired = v["paired"].as_bool().unwrap_or(false);
        let asks = v["ask"].as_bool().unwrap_or(false) && !paired;
        let (dial, changed, request) = {
            let mut st = self.st();
            let now = Instant::now();
            st.muted.retain(|_, until| *until > now);
            let before = st.nearby.get(id);
            let known = before.map(|n| n.name == name && n.paired == paired).unwrap_or(false);
            let asked = if asks { Some(now) } else { before.and_then(|n| n.asked) };
            st.nearby.insert(
                id.to_string(),
                Nearby { name: name.clone(), kind: kind.clone(), addr, udp, paired, asked, seen: now },
            );
            // The device asks to pair: put the question up, unless something else is going on.
            let request = asks && st.pairing.is_none() && !st.muted.contains_key(id);
            if request {
                st.gen += 1;
                let gen = st.gen;
                st.pairing = Some(Pairing { gen, id: id.to_string(), name, kind, state: "asked", sock: None });
            }
            let is_device = st.cfg.devices.iter().any(|d| d.id == id);
            let is_removed = st.cfg.removed.iter().any(|d| d.id == id);
            let dial = paired && ((is_device && !st.links.contains_key(id)) || is_removed);
            (dial, (st.pairing_mode && !known) || request, request)
        };
        if dial {
            self.dial(id.to_string(), addr);
        }
        if changed {
            self.notify();
        }
        if request {
            (self.on_event)(Event::PairRequest);
        }
    }

    fn expire_nearby(&self) {
        let mut st = self.st();
        let before = st.nearby.len();
        st.nearby.retain(|_, n| n.seen.elapsed() < NEARBY_TTL);
        let mut changed = st.nearby.len() != before && st.pairing_mode;
        // A question whose device stopped asking (it gave up or went away) is taken down.
        let stale = st.pairing.as_ref().is_some_and(|p| {
            p.state == "asked"
                && !st.nearby.get(&p.id).and_then(|n| n.asked).is_some_and(|t| t.elapsed() < NEARBY_TTL)
        });
        if stale {
            st.pairing = None;
            changed = true;
        }
        drop(st);
        if changed {
            self.notify();
        }
    }

    /// Dials the last known address of paired phones that are not linked.
    fn redial_round(self: &Arc<Self>) {
        let now = Instant::now();
        let mut due = Vec::new();
        {
            let mut st = self.st();
            let candidates: Vec<(String, SocketAddr)> = st
                .cfg
                .devices
                .iter()
                .filter(|d| !st.links.contains_key(&d.id) && !st.dialing.contains(&d.id))
                .filter_map(|d| Some((d.id.clone(), d.addr.as_ref()?.parse().ok()?)))
                .collect();
            for (id, addr) in candidates {
                let rd = st.redial.entry(id.clone()).or_insert(Redial { step: 0, next: now });
                if now >= rd.next {
                    let wait = REDIAL_STEPS[rd.step.min(REDIAL_STEPS.len() - 1)];
                    rd.step += 1;
                    rd.next = now + Duration::from_secs(wait);
                    due.push((id, addr));
                }
            }
        }
        for (id, addr) in due {
            self.dial(id, addr);
        }
    }

    // --------------------------------------------------------------- links

    fn dial(self: &Arc<Self>, key: String, addr: SocketAddr) {
        if !self.st().dialing.insert(key.clone()) {
            return;
        }
        let me = self.clone();
        thread::spawn(move || {
            let result = me.link_once(addr);
            let mut st = me.st();
            st.dialing.remove(&key);
            if let Err(true) = result {
                // The phone is there but the app is not running (or forgot us):
                // leave it alone, discovery will notice when the app opens.
                if let Some(rd) = st.redial.get_mut(&key) {
                    rd.next = Instant::now() + REDIAL_REFUSED;
                }
            }
        });
    }

    fn psks(&self) -> (String, String, HashMap<String, [u8; 32]>) {
        let st = self.st();
        let map = st
            .cfg
            .devices
            .iter()
            .chain(st.cfg.removed.iter())
            .filter_map(|d| Some((d.id.clone(), psk_of(d)?)))
            .collect();
        (st.cfg.id.clone(), st.cfg.name.clone(), map)
    }

    fn open_session(&self, addr: SocketAddr, timeout: Duration) -> Result<Session, HsError> {
        let stream = proto::connect(addr, timeout)?;
        let (id, name, psks) = self.psks();
        proto::session(stream, &id, &name, &|peer| psks.get(peer).copied())
    }

    /// One attempt to bring a link up. `Err(true)` means "do not hurry back".
    fn link_once(self: &Arc<Self>, addr: SocketAddr) -> Result<(), bool> {
        let mut s = self.open_session(addr, Duration::from_millis(1500)).map_err(|e| match e {
            HsError::Io(e) => e.kind() == io::ErrorKind::ConnectionRefused,
            HsError::Unpaired => true,
            _ => false,
        })?;
        let peer = s.peer_id.clone();

        // A device we removed while it was away: tell it, then forget it.
        let removed = self.st().cfg.removed.iter().any(|d| d.id == peer);
        if removed {
            let _ = s.send_json(&json!({"type": "unpair"}));
            s.close();
            let mut st = self.st();
            st.cfg.removed.retain(|d| d.id != peer);
            Self::save_cfg(&st);
            return Ok(());
        }
        if self.st().links.contains_key(&peer) {
            s.close();
            return Ok(());
        }

        let my_name = self.st().cfg.name.clone();
        s.send_json(&json!({"type": "link", "name": my_name})).map_err(|_| false)?;
        let ok = s.recv_json().map_err(|_| false)?;
        if ok["type"] != "link_ok" {
            return Err(false);
        }

        let _ = s.stream.set_read_timeout(None);
        // A phone that walks out of Wi-Fi range says nothing. Ask the connection every
        // 10 seconds; three unanswered tries mean it is gone (about 20 seconds in all).
        let keepalive = socket2::TcpKeepalive::new()
            .with_time(Duration::from_secs(10))
            .with_interval(Duration::from_secs(3))
            .with_retries(3);
        let _ = socket2::SockRef::from(&s.stream).set_tcp_keepalive(&keepalive);

        let Session { stream, tx, rx, .. } = s;
        let reader = stream.try_clone().map_err(|_| false)?;
        let writer = Arc::new(Mutex::new(LinkWriter { stream, tx }));
        let heard = Arc::new(AtomicU64::new(tick_ms()));
        let (gen, names_changed) = {
            let mut st = self.st();
            let Some(dev) = st.cfg.devices.iter_mut().find(|d| d.id == peer) else {
                return Err(false);
            };
            let addr_text = addr.to_string();
            let mut dirty = dev.addr.as_deref() != Some(addr_text.as_str());
            dev.addr = Some(addr_text);
            let mut names_changed = false;
            if let Some(n) = ok["name"].as_str().map(|n| n.chars().take(64).collect::<String>()) {
                if !n.is_empty() && n != dev.name {
                    dev.name = n;
                    dirty = true;
                    names_changed = true;
                }
            }
            if dirty {
                Self::save_cfg(&st);
            }
            st.gen += 1;
            let gen = st.gen;
            let link = Link { gen, addr, writer: writer.clone(), heard: heard.clone() };
            if let Some(old) = st.links.insert(peer.clone(), link) {
                let _ = old.writer.lock().unwrap_or_else(|e| e.into_inner()).stream.shutdown(Shutdown::Both);
            }
            st.redial.remove(&peer);
            (gen, names_changed)
        };
        if names_changed {
            (self.on_event)(Event::Devices);
        }
        self.notify();

        let me = self.clone();
        thread::spawn(move || me.link_reader(peer, gen, reader, rx, writer, heard));
        Ok(())
    }

    fn link_reader(
        self: Arc<Self>,
        dev: String,
        gen: u64,
        stream: TcpStream,
        mut rx: Opener,
        writer: Arc<Mutex<LinkWriter>>,
        heard: Arc<AtomicU64>,
    ) {
        loop {
            let Ok(msg) = rx.recv_json(&mut &stream) else { break };
            heard.store(tick_ms(), Ordering::SeqCst);
            match msg["type"].as_str().unwrap_or("") {
                "ping" => {
                    let sent = writer.lock().unwrap_or_else(|e| e.into_inner()).send(&json!({"type": "pong"}));
                    if sent.is_err() {
                        break;
                    }
                }
                "name" => {
                    if let Some(n) = msg["name"].as_str() {
                        let n: String = n.chars().take(64).collect();
                        let mut st = self.st();
                        if let Some(d) = st.cfg.devices.iter_mut().find(|d| d.id == dev) {
                            if !n.is_empty() && d.name != n {
                                d.name = n;
                                Self::save_cfg(&st);
                                drop(st);
                                (self.on_event)(Event::Devices);
                                self.notify();
                            }
                        }
                    }
                }
                "unpair" => {
                    let mut st = self.st();
                    st.cfg.devices.retain(|d| d.id != dev);
                    st.redial.remove(&dev);
                    st.nearby.remove(&dev);
                    Self::save_cfg(&st);
                    drop(st);
                    (self.on_event)(Event::Devices);
                    break;
                }
                "offer" => {
                    if let Some(t) = msg["transfer"].as_str() {
                        self.pull(dev.clone(), t.to_string());
                    }
                }
                "cancel" => {
                    // Cancelled on the phone: stop our side and show it as cancelled.
                    if let Some(id) = msg["transfer"].as_str() {
                        let st = self.st();
                        if let Some(t) = st.transfers.iter().find(|t| t.view.id == id && t.view.device_id == dev) {
                            t.cancel.store(true, Ordering::SeqCst);
                            if let Some(s) = &t.sock {
                                let _ = s.shutdown(Shutdown::Both);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let _ = stream.shutdown(Shutdown::Both);
        let mut st = self.st();
        if st.links.get(&dev).map(|l| l.gen) == Some(gen) {
            st.links.remove(&dev);
            st.redial.insert(dev, Redial { step: 0, next: Instant::now() });
        }
        drop(st);
        self.notify();
        self.kick();
    }

    // ------------------------------------------------------------- pairing

    /// The "Add device" screen is open (or closed).
    pub fn set_pairing_mode(self: &Arc<Self>, on: bool) {
        if !on && self.st().pairing.as_ref().is_some_and(|p| p.state == "asked") {
            // The window was closed on the question: that is a "no".
            self.answer_pairing(false);
        }
        {
            let mut st = self.st();
            st.pairing_mode = on;
            if !on {
                if let Some(p) = st.pairing.take() {
                    if let Some(s) = p.sock {
                        let _ = s.shutdown(Shutdown::Both);
                    }
                }
            }
        }
        self.kick();
        self.notify();
    }

    /// The user's answer to "Pair with <device>?" when a phone or tablet asked.
    pub fn answer_pairing(self: &Arc<Self>, accept: bool) {
        let target = {
            let mut st = self.st();
            let Some(p) = st.pairing.as_ref().filter(|p| p.state == "asked") else { return };
            let id = p.id.clone();
            if accept {
                (id, None)
            } else {
                st.pairing = None;
                st.muted.insert(id.clone(), Instant::now() + ASK_MUTE);
                let udp = st.nearby.get(&id).and_then(|n| n.udp);
                let me = st.cfg.id.clone();
                (id, Some((udp, me)))
            }
        };
        match target {
            // Accepting is the ordinary pairing, started from here; the device that
            // asked accepts it without a question of its own.
            (id, None) => self.start_pairing(&id),
            (_, Some((udp, me))) => {
                self.notify();
                let Some(to) = udp else { return };
                let msg = serde_json::to_vec(&json!({"harbor": 1, "type": "declined", "id": me})).unwrap_or_default();
                if let Ok(s) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
                    for _ in 0..3 {
                        let _ = s.send_to(&msg, to);
                        thread::sleep(Duration::from_millis(60));
                    }
                }
            }
        }
    }

    pub fn cancel_pairing(self: &Arc<Self>) {
        if self.st().pairing.as_ref().is_some_and(|p| p.state == "asked") {
            // Walking away from the question is a "no".
            self.answer_pairing(false);
            return;
        }
        let mut st = self.st();
        if let Some(p) = st.pairing.take() {
            if let Some(s) = p.sock {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
        drop(st);
        self.notify();
    }

    pub fn start_pairing(self: &Arc<Self>, phone_id: &str) {
        let (gen, addr) = {
            let mut st = self.st();
            let Some(n) = st.nearby.get(phone_id) else { return };
            let (addr, name, kind) = (n.addr, n.name.clone(), n.kind.clone());
            if let Some(old) = st.pairing.take() {
                if let Some(s) = old.sock {
                    let _ = s.shutdown(Shutdown::Both);
                }
            }
            st.gen += 1;
            let gen = st.gen;
            st.pairing = Some(Pairing { gen, id: phone_id.to_string(), name, kind, state: "connecting", sock: None });
            (gen, addr)
        };
        self.notify();
        let me = self.clone();
        thread::spawn(move || {
            let outcome = me.run_pairing(gen, addr).unwrap_or("failed");
            let mut st = me.st();
            if let Some(p) = st.pairing.as_mut().filter(|p| p.gen == gen) {
                p.sock = None;
                p.state = outcome;
            }
            drop(st);
            me.notify();
            me.kick();
        });
    }

    fn pairing_state(&self, gen: u64, state: &'static str) -> bool {
        let mut st = self.st();
        match st.pairing.as_mut().filter(|p| p.gen == gen) {
            Some(p) => {
                p.state = state;
                drop(st);
                self.notify();
                true
            }
            None => false,
        }
    }

    /// Asks the phone to pair and waits for Accept. Returns the final state.
    fn run_pairing(self: &Arc<Self>, gen: u64, addr: SocketAddr) -> io::Result<&'static str> {
        let mut stream = proto::connect(addr, Duration::from_secs(3))?;
        let (my_id, my_name) = {
            let mut st = self.st();
            let (id, name) = (st.cfg.id.clone(), st.cfg.name.clone());
            let Some(p) = st.pairing.as_mut().filter(|p| p.gen == gen) else { return Ok("failed") };
            p.sock = stream.try_clone().ok();
            (id, name)
        };
        let key = proto::pair_start();
        let mut hello = proto::hello("pair", &my_id, &my_name);
        hello["eph"] = json!(proto::b64(&key.public));
        proto::write_plain(&mut stream, &hello)?;
        if !self.pairing_state(gen, "waiting") {
            return Ok("failed");
        }
        // The phone shows its question for a minute.
        stream.set_read_timeout(Some(Duration::from_secs(75)))?;
        let msg = proto::read_plain(&mut stream)?;
        match msg["type"].as_str() {
            Some("pair_ok") => {}
            Some("pair_no") => return Ok("declined"),
            _ => return Ok("failed"),
        }
        let (Some(phone_id), Some(eph)) = (msg["id"].as_str(), proto::unb64(&msg["eph"])) else {
            return Ok("failed");
        };
        if phone_id.len() != 32 {
            return Ok("failed");
        }
        let phone_name: String = msg["name"].as_str().unwrap_or("Phone").chars().take(64).collect();
        let Some((psk, mac)) = proto::pair_finish(&key, &my_id, phone_id, &eph) else {
            return Ok("failed");
        };
        proto::write_plain(&mut stream, &json!({"type": "pair_done", "mac": proto::b64(&mac)}))?;

        let mut st = self.st();
        if st.pairing.as_ref().map(|p| p.gen) != Some(gen) {
            return Ok("failed");
        }
        st.cfg.devices.retain(|d| d.id != phone_id);
        st.cfg.removed.retain(|d| d.id != phone_id);
        st.cfg.devices.push(Device {
            id: phone_id.to_string(),
            name: phone_name,
            psk: proto::hex(&psk),
            addr: Some(addr.to_string()),
            kind: kind_of(&msg["kind"]),
        });
        st.cfg.target = Some(phone_id.to_string());
        st.redial.remove(phone_id);
        st.nearby.remove(phone_id);
        Self::save_cfg(&st);
        drop(st);
        (self.on_event)(Event::Devices);
        self.dial(phone_id.to_string(), addr);
        Ok("done")
    }

    // ------------------------------------------------------------ transfers

    fn update<R>(&self, id: &str, f: impl FnOnce(&mut Transfer) -> R) -> Option<R> {
        let mut st = self.st();
        let r = st.transfers.iter_mut().find(|t| t.view.id == id).map(f);
        drop(st);
        (self.on_event)(Event::State);
        r
    }

    fn finish(&self, id: &str, state: &str) {
        let mut st = self.st();
        if let Some(t) = st.transfers.iter_mut().find(|t| t.view.id == id) {
            t.view.state = state.to_string();
            t.sock = None;
        }
        Self::save_history(&st);
        if st.transfers.len() > HISTORY_MAX + 20 {
            let mut kept = 0;
            st.transfers.retain(|t| {
                let live = t.view.state == "waiting" || t.view.state == "active";
                kept += 1;
                live || kept <= HISTORY_MAX
            });
        }
        drop(st);
        self.notify();
    }

    pub fn cancel_transfer(&self, id: &str) {
        let st = self.st();
        let mut tell = None;
        if let Some(t) = st.transfers.iter().find(|t| t.view.id == id) {
            t.cancel.store(true, Ordering::SeqCst);
            if t.view.state == "active" {
                tell = st.links.get(&t.view.device_id).map(|l| l.writer.clone());
            }
            if let Some(s) = &t.sock {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
        drop(st);
        if let Some(writer) = tell {
            // So the phone shows "Cancelled" rather than a failure.
            let _ = writer.lock().unwrap_or_else(|e| e.into_inner()).send(&json!({"type": "cancel", "transfer": id}));
        }
        self.changed.notify_all();
    }

    /// A transfer broke. If the phone cancelled it, its word arrives over the link at
    /// about the same moment: give it a little time before calling this a failure.
    fn was_cancelled(&self, dev: &str, cancel: &AtomicBool) -> bool {
        for _ in 0..20 {
            if cancel.load(Ordering::SeqCst) {
                return true;
            }
            if !self.st().links.contains_key(dev) {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        cancel.load(Ordering::SeqCst)
    }

    /// Sends files and folders to a paired device. Returns at once.
    /// Sends to one device, or with [`ALL`] to every paired device (one transfer each).
    pub fn send(self: &Arc<Self>, device_id: &str, paths: Vec<PathBuf>) {
        if device_id != ALL {
            return self.send_to(device_id, paths, true);
        }
        let ids: Vec<String> = self.st().cfg.devices.iter().map(|d| d.id.clone()).collect();
        // The last one ends up on top of the list, so go backwards to keep their order.
        for id in ids.iter().rev() {
            self.send_to(id, paths.clone(), false);
        }
    }

    fn send_to(self: &Arc<Self>, device_id: &str, paths: Vec<PathBuf>, choose: bool) {
        if paths.is_empty() {
            return;
        }
        let id = proto::new_id();
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut st = self.st();
            let Some(dev) = st.cfg.devices.iter().find(|d| d.id == device_id) else { return };
            let name = paths[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Files".into());
            let view = TransferView {
                id: id.clone(),
                device_id: device_id.to_string(),
                device_name: dev.name.clone(),
                dir: "out".into(),
                name,
                items: paths.len() as u64,
                files: paths.len() as u64,
                bytes: -1,
                done: 0,
                state: if st.links.contains_key(device_id) { "active".into() } else { "waiting".into() },
                skipped: 0,
                path: Some(paths[0].to_string_lossy().into_owned()),
                time: now_ms(),
            };
            st.transfers.insert(0, Transfer { view, cancel: cancel.clone(), sock: None });
            // A send to one device chooses it; "All devices" stays chosen.
            let current = st.cfg.target.as_deref();
            if choose && current != Some(device_id) && current != Some(ALL) {
                st.cfg.target = Some(device_id.to_string());
                Self::save_cfg(&st);
            }
            // Someone wants this phone now: look for it right away.
            if !st.links.contains_key(device_id) {
                st.redial.insert(device_id.to_string(), Redial { step: 0, next: Instant::now() });
            }
        }
        self.notify();
        // Sending to a phone that silently left would otherwise wait for the next check.
        self.refresh();
        let me = self.clone();
        let dev = device_id.to_string();
        thread::spawn(move || {
            let state = me.run_send(&id, &dev, paths, &cancel);
            me.finish(&id, state);
        });
    }

    fn run_send(self: &Arc<Self>, id: &str, dev: &str, paths: Vec<PathBuf>, cancel: &AtomicBool) -> &'static str {
        let entries = list_entries(&paths, cancel);
        let files = entries.iter().filter(|e| !e.is_dir).count() as u64;
        let total: u64 = entries.iter().map(|e| e.size).sum();
        self.update(id, |t| {
            t.view.files = files.max(1);
            t.view.bytes = total as i64;
        });

        // Wait until the phone is linked, then open a connection for this transfer.
        let mut session = loop {
            if cancel.load(Ordering::SeqCst) {
                return "cancelled";
            }
            let (addr, paired) = {
                let st = self.st();
                (st.links.get(dev).map(|l| l.addr), st.cfg.devices.iter().any(|d| d.id == dev))
            };
            if !paired {
                return "failed";
            }
            if let Some(addr) = addr {
                if let Ok(s) = self.open_session(addr, Duration::from_secs(3)) {
                    if s.peer_id == dev {
                        break s;
                    }
                }
            }
            self.update(id, |t| t.view.state = "waiting".into());
            let st = self.st();
            let _ = self.changed.wait_timeout(st, Duration::from_secs(1));
        };
        self.update(id, |t| {
            t.view.state = "active".into();
            t.sock = session.stream.try_clone().ok();
        });

        let name = self.update(id, |t| t.view.name.clone()).unwrap_or_default();
        let result = self.stream_out(&mut session, id, &name, paths.len(), &entries, files, total, cancel);
        session.close();
        match result {
            Ok(()) => "done",
            Err(_) if self.was_cancelled(dev, cancel) => "cancelled",
            Err(_) => "failed",
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stream_out(
        &self,
        s: &mut Session,
        id: &str,
        name: &str,
        items: usize,
        entries: &[Entry],
        files: u64,
        total: u64,
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        s.send_json(&json!({
            "type": "send", "transfer": id, "items": items, "files": files, "bytes": total, "name": name
        }))?;
        let mut buf = vec![0u8; CHUNK];
        let mut done = 0u64;
        let mut skipped = 0u64;
        let mut last = Instant::now();
        for e in entries {
            if e.is_dir {
                s.send_json(&json!({"type": "dir", "path": e.rel}))?;
                continue;
            }
            let Ok(mut f) = File::open(&e.abs) else {
                skipped += 1;
                continue;
            };
            s.send_json(&json!({"type": "file", "path": e.rel, "size": e.size, "mtime": e.mtime}))?;
            loop {
                let n = read_full(&mut f, &mut buf)?;
                if n == 0 {
                    break;
                }
                s.send_data(&buf[..n])?;
                done += n as u64;
                if cancel.load(Ordering::SeqCst) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                if last.elapsed() >= Duration::from_millis(80) {
                    last = Instant::now();
                    self.update(id, |t| t.view.done = done);
                }
            }
        }
        s.send_json(&json!({"type": "done"}))?;
        s.stream.set_read_timeout(Some(Duration::from_secs(60)))?;
        let reply = s.recv_json()?;
        if reply["type"] != "done_ok" {
            return Err(io::ErrorKind::Other.into());
        }
        self.update(id, |t| {
            t.view.done = done;
            t.view.bytes = done as i64;
            t.view.skipped = skipped;
        });
        Ok(())
    }

    /// The phone said "I have files for you": fetch them.
    fn pull(self: &Arc<Self>, dev: String, transfer: String) {
        if !self.st().offers.insert(transfer.clone()) {
            return;
        }
        let me = self.clone();
        thread::spawn(move || {
            if !me.run_pull(&dev, &transfer) {
                // Never started: the phone may offer it again.
                me.st().offers.remove(&transfer);
            }
        });
    }

    /// Returns false when the transfer never started.
    fn run_pull(self: &Arc<Self>, dev: &str, transfer: &str) -> bool {
        let (addr, dev_name, root) = {
            let st = self.st();
            let Some(link) = st.links.get(dev) else { return false };
            let name = st.cfg.devices.iter().find(|d| d.id == dev).map(|d| d.name.clone()).unwrap_or_default();
            (link.addr, name, Self::download_dir_of(&st.cfg))
        };
        let Ok(mut s) = self.open_session(addr, Duration::from_secs(3)) else { return false };
        if s.peer_id != dev || s.send_json(&json!({"type": "pull", "transfer": transfer})).is_err() {
            return false;
        }
        let Ok(head) = s.recv_json() else { return false };
        if head["type"] != "send" {
            // The phone no longer has it; nothing to retry.
            return true;
        }
        let name: String = head["name"].as_str().unwrap_or("Files").chars().take(200).collect();
        let cancel = Arc::new(AtomicBool::new(false));
        let view = TransferView {
            id: transfer.to_string(),
            device_id: dev.to_string(),
            device_name: dev_name.clone(),
            dir: "in".into(),
            name: name.clone(),
            items: head["items"].as_u64().unwrap_or(0),
            files: head["files"].as_u64().unwrap_or(1).max(1),
            bytes: head["bytes"].as_i64().unwrap_or(-1),
            done: 0,
            state: "active".into(),
            skipped: 0,
            path: None,
            time: now_ms(),
        };
        {
            let mut st = self.st();
            st.transfers.retain(|t| t.view.id != transfer);
            st.transfers.insert(0, Transfer { view, cancel: cancel.clone(), sock: s.stream.try_clone().ok() });
        }
        self.notify();

        let _ = s.stream.set_read_timeout(Some(Duration::from_secs(30)));
        let mut sink = Sink::new(root);
        let result = self.stream_in(&mut s, transfer, &mut sink);
        if result.is_err() {
            sink.abort();
        }
        s.close();
        let path = sink.first.as_ref().map(|p| p.to_string_lossy().into_owned());
        let count = sink.count;
        let items = sink.top.len() as u64;
        self.update(transfer, |t| {
            t.view.path = path.clone();
            if result.is_ok() {
                t.view.bytes = t.view.done as i64;
                t.view.files = count.max(1);
                t.view.items = items.max(1);
            }
        });
        match result {
            Ok(()) => {
                self.finish(transfer, "done");
                (self.on_event)(Event::Received { name, from: dev_name, items: items.max(1), path });
            }
            Err(_) if self.was_cancelled(dev, &cancel) => self.finish(transfer, "cancelled"),
            Err(_) => self.finish(transfer, "failed"),
        }
        true
    }

    fn stream_in(&self, s: &mut Session, id: &str, sink: &mut Sink) -> io::Result<()> {
        let mut done = 0u64;
        let mut last = Instant::now();
        loop {
            let (kind, body) = s.rx.recv(&mut &s.stream)?;
            if kind == T_DATA {
                sink.write(body)?;
                done += body.len() as u64;
                if last.elapsed() >= Duration::from_millis(80) {
                    last = Instant::now();
                    self.update(id, |t| t.view.done = done);
                }
                continue;
            }
            if kind != T_JSON {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let msg: Value = serde_json::from_slice(body).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            sink.end()?;
            match msg["type"].as_str().unwrap_or("") {
                "file" => {
                    let path = msg["path"].as_str().unwrap_or("");
                    sink.begin(path, msg["mtime"].as_u64().unwrap_or(0))?;
                }
                "dir" => sink.dir(msg["path"].as_str().unwrap_or(""))?,
                "done" => {
                    self.update(id, |t| t.view.done = done);
                    s.tx.send_json(&mut &s.stream, &json!({"type": "done_ok"}))?;
                    return Ok(());
                }
                _ => return Err(io::ErrorKind::Other.into()),
            }
        }
    }
}

// ------------------------------------------------------------- file helpers

struct Entry {
    abs: PathBuf,
    rel: String,
    size: u64,
    mtime: u64,
    is_dir: bool,
}

fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Everything to send, with paths relative to what the user picked.
fn list_entries(paths: &[PathBuf], cancel: &AtomicBool) -> Vec<Entry> {
    let mut out = Vec::new();
    for p in paths {
        let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        let Ok(meta) = fs::metadata(p) else { continue };
        if meta.is_file() {
            out.push(Entry { abs: p.clone(), rel: name, size: meta.len(), mtime: mtime_ms(&meta), is_dir: false });
        } else if meta.is_dir() {
            let mut stack = vec![(p.clone(), name)];
            while let Some((dir, rel)) = stack.pop() {
                if cancel.load(Ordering::SeqCst) {
                    return out;
                }
                let mut children: Vec<fs::DirEntry> = match fs::read_dir(&dir) {
                    Ok(rd) => rd.filter_map(Result::ok).collect(),
                    Err(_) => continue,
                };
                if children.is_empty() {
                    out.push(Entry { abs: dir, rel, size: 0, mtime: 0, is_dir: true });
                    continue;
                }
                children.sort_by_key(|c| c.file_name());
                let mut subdirs = Vec::new();
                for c in children {
                    let child_rel = format!("{rel}/{}", c.file_name().to_string_lossy());
                    let Ok(meta) = fs::metadata(c.path()) else { continue };
                    if meta.is_dir() {
                        subdirs.push((c.path(), child_rel));
                    } else if meta.is_file() {
                        out.push(Entry {
                            abs: c.path(),
                            rel: child_rel,
                            size: meta.len(),
                            mtime: mtime_ms(&meta),
                            is_dir: false,
                        });
                    }
                }
                stack.extend(subdirs.into_iter().rev());
            }
        }
    }
    out
}

fn read_full(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1",
    "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Makes one path component safe for Windows.
fn safe_component(c: &str) -> String {
    let mut s: String = c
        .chars()
        .map(|ch| if ch < ' ' || "<>:\"/\\|?*".contains(ch) { '_' } else { ch })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    let s = s.trim_start().to_string();
    let mut s: String = s.chars().take(200).collect();
    if s.is_empty() {
        s = "_".into();
    }
    let stem = s.split('.').next().unwrap_or("").to_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        s.insert(0, '_');
    }
    s
}

/// Splits a relative path from the wire; None when it tries to escape.
fn safe_parts(rel: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for c in rel.split('/') {
        if c.is_empty() || c == "." {
            continue;
        }
        if c == ".." {
            return None;
        }
        parts.push(safe_component(c));
    }
    if parts.is_empty() || parts.len() > 64 {
        None
    } else {
        Some(parts)
    }
}

fn unique_name(root: &Path, name: &str, is_file: bool) -> String {
    let taken = |n: &str| root.join(n).exists() || root.join(format!("{n}.part")).exists();
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if is_file && i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for i in 1.. {
        let candidate = format!("{stem} ({i}){ext}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Writes an incoming transfer into the download folder.
struct Sink {
    root: PathBuf,
    top: HashMap<String, String>,
    current: Option<(File, PathBuf, PathBuf, u64)>,
    first: Option<PathBuf>,
    count: u64,
}

impl Sink {
    fn new(root: PathBuf) -> Self {
        Sink { root, top: HashMap::new(), current: None, first: None, count: 0 }
    }

    fn resolve(&mut self, rel: &str, is_file: bool) -> io::Result<PathBuf> {
        let parts = safe_parts(rel).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        fs::create_dir_all(&self.root)?;
        let single = parts.len() == 1 && is_file;
        let top = match self.top.get(&parts[0]) {
            Some(t) => t.clone(),
            None => {
                let t = unique_name(&self.root, &parts[0], single);
                self.top.insert(parts[0].clone(), t.clone());
                t
            }
        };
        let mut path = self.root.join(&top);
        if self.first.is_none() {
            self.first = Some(path.clone());
        }
        for p in &parts[1..] {
            path.push(p);
        }
        Ok(path)
    }

    fn begin(&mut self, rel: &str, mtime: u64) -> io::Result<()> {
        let path = self.resolve(rel, true)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut part = path.clone().into_os_string();
        part.push(".part");
        let part = PathBuf::from(part);
        let file = File::create(&part)?;
        self.current = Some((file, part, path, mtime));
        Ok(())
    }

    fn dir(&mut self, rel: &str) -> io::Result<()> {
        let path = self.resolve(rel, false)?;
        fs::create_dir_all(path)
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        match &mut self.current {
            Some((f, ..)) => f.write_all(data),
            None => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    /// Finishes the file being written, if any.
    fn end(&mut self) -> io::Result<()> {
        if let Some((file, part, path, mtime)) = self.current.take() {
            if mtime > 0 {
                let _ = file.set_modified(UNIX_EPOCH + Duration::from_millis(mtime));
            }
            drop(file);
            if path.exists() {
                let _ = fs::remove_file(&path);
            }
            fs::rename(&part, &path)?;
            self.count += 1;
        }
        Ok(())
    }

    /// Throws away the unfinished file; finished ones stay.
    fn abort(&mut self) {
        if let Some((file, part, ..)) = self.current.take() {
            drop(file);
            let _ = fs::remove_file(part);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_cannot_escape() {
        assert!(safe_parts("../a").is_none());
        assert!(safe_parts("a/../../b").is_none());
        assert_eq!(safe_parts("/a//b").unwrap(), vec!["a", "b"]);
        assert_eq!(safe_parts("C:/x").unwrap(), vec!["C_", "x"]);
        assert_eq!(safe_component("con.txt"), "_con.txt");
        assert_eq!(safe_component("a?b. "), "a_b");
    }
}
