//! Radios on other machines: a Raspberry Pi (or any computer) running `rustsdr-node` shares its
//! RTL-SDR/HackRF over the network, and this plugin makes it look like a local device. Nodes on the
//! local network are found over mDNS; others (Tailscale, another subnet) by address.
//! Device id: `node://host:port/<device id on the node>`; `node://ws://host:port/…` reaches the
//! node through its WebSocket port (`rustsdr-node --ws PORT`, 7374 if not given) instead, and
//! `node://udp://host:port/…` takes the samples as UDP datagrams beside the TCP connection.
//!
//! Pairing: each node has a code it prints on first start. The app hands codes to [`set_key`]; the
//! code never crosses the network (see [`proto::mac`]). Opening a node without a known code fails
//! with an error starting with [`PAIRING`] so the app can ask for it.

#![cfg_attr(target_arch = "wasm32", allow(unused))]

pub mod proto;
#[cfg(not(target_arch = "wasm32"))]
pub mod ws;

use sdr_core::{Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};
use std::collections::BTreeMap;
use std::sync::Mutex;

pub const DRIVER: &str = "node";
/// Error prefix when the node's pairing code is unknown; followed by `<node id>\t<node name>`.
pub const PAIRING: &str = "pairing code needed for rustsdr-node ";
/// Error prefix when the node refused the code; followed by `<node id>\t<node name>`.
pub const WRONG_CODE: &str = "wrong pairing code for rustsdr-node ";

static KEYS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
static MANUAL: Mutex<Vec<String>> = Mutex::new(Vec::new());
static HEALTH: Mutex<BTreeMap<String, Health>> = Mutex::new(BTreeMap::new());
/// (node name, message) from decoders running on nodes, oldest first.
static DECODED: Mutex<std::collections::VecDeque<(String, proto::Decoded)>> =
    Mutex::new(std::collections::VecDeque::new());
const MAX_DECODED: usize = 500;

/// What the decoders on paired nodes have found so far (nodes found on the network, or typed in,
/// that run decoders are followed by themselves), oldest first.
pub fn decoded() -> Vec<(String, proto::Decoded)> {
    DECODED.lock().unwrap().iter().cloned().collect()
}

/// How many messages [`decoded`] would return (cheap, for every frame).
pub fn decoded_len() -> usize {
    DECODED.lock().unwrap().len()
}

/// Remember the pairing code for a node (by its node id; `*` = for any node, as the CLI uses).
pub fn set_key(node_id: &str, code: &str) {
    KEYS.lock().unwrap().insert(node_id.into(), code.into());
}

/// Also look for nodes at this address when listing devices (for nodes mDNS cannot see).
pub fn remember(addr: &str) {
    let a = address(addr);
    let mut m = MANUAL.lock().unwrap();
    if !m.contains(&a) {
        m.push(a);
    }
}

/// `(node id, node name)` from a [`PAIRING`] or [`WRONG_CODE`] error.
pub fn pairing_request(err: &str) -> Option<(String, String, bool)> {
    let (rest, wrong) = match (err.find(PAIRING), err.find(WRONG_CODE)) {
        (Some(i), _) => (&err[i + PAIRING.len()..], false),
        (_, Some(i)) => (&err[i + WRONG_CODE.len()..], true),
        _ => return None,
    };
    let (id, name) = rest.split_once('\t')?;
    Some((id.into(), name.into(), wrong))
}

/// Connection health of an open node device, for the tab's status dot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Health {
    pub connected: bool,
    pub status: proto::Status,
    /// IQ frames that never arrived (dropped by the node or lost on the way).
    pub lost: u64,
    /// Over UDP: samples lost on the way, filled with silence.
    pub lost_samples: u64,
    /// Network use per offered rate, Mbit/s, for labelling the rate menu.
    pub rates_mbps: Vec<(f64, f64)>,
}

impl Health {
    /// Anything the user should look at: drops, heat or a weak power supply.
    pub fn warning(&self) -> Option<String> {
        let s = &self.status;
        if !self.connected {
            Some("Disconnected: reconnecting…".into())
        } else if s.under_voltage {
            Some("The Pi's power supply is too weak right now: use the official supply or a powered USB hub.".into())
        } else if s.temp_c.is_some_and(|t| t >= 80.0) {
            Some(format!(
                "The Pi is hot ({:.0} °C) and will slow down: add cooling.",
                s.temp_c.unwrap_or_default()
            ))
        } else if self.lost_samples > 0 {
            Some(format!(
                "{} samples lost on the way over UDP and filled with silence: the network drops packets. Pick a lower sample rate or use TCP.",
                self.lost_samples
            ))
        } else if self.lost > 0 || s.dropped > 0 {
            Some(format!(
                "{} blocks lost: the network cannot keep up. Pick a lower sample rate.",
                self.lost.max(s.dropped)
            ))
        } else {
            None
        }
    }

    pub fn mbps(&self, rate: f64) -> Option<f64> {
        self.rates_mbps
            .iter()
            .find(|(r, _)| (r - rate).abs() < 1.0)
            .map(|(_, m)| *m)
    }
}

pub fn health(device_id: &str) -> Option<Health> {
    HEALTH.lock().unwrap().get(device_id).cloned()
}

/// The WebSocket port a `ws://` address without one goes to.
const DEFAULT_WS_PORT: u16 = 7374;

/// `node://host:port/dev` → (`host:port`, `dev`). The port defaults to 7373; `ws://host` keeps its
/// prefix and defaults to 7374; `udp://host` keeps its prefix and the TCP port 7373.
pub fn parse_id(id: &str) -> (String, String) {
    let rest = id.strip_prefix("node://").unwrap_or(id);
    let (ws, rest) = scheme(rest);
    // An IPv6 host is bracketed, so the first '/' after it ends the address.
    let end = rest.find(']').unwrap_or(0);
    match rest[end..].find('/') {
        Some(i) => (address(&format!("{ws}{}", &rest[..end + i])), rest[end + i + 1..].to_string()),
        None => (address(&format!("{ws}{rest}")), String::new()),
    }
}

const WS: &str = "ws://";
const UDP: &str = "udp://";

/// The `ws://` or `udp://` prefix of an address (or none), and the rest.
fn scheme(a: &str) -> (&'static str, &str) {
    [WS, UDP].into_iter().find_map(|p| a.strip_prefix(p).map(|r| (p, r))).unwrap_or(("", a))
}

fn address(a: &str) -> String {
    let a = a.trim().trim_end_matches('/');
    let (ws, a) = scheme(a);
    let has_port = a
        .rsplit_once(':')
        .is_some_and(|(h, p)| p.parse::<u16>().is_ok() && (!h.contains(':') || h.ends_with(']')));
    if has_port {
        format!("{ws}{a}")
    } else {
        format!("{ws}{a}:{}", if ws == WS { DEFAULT_WS_PORT } else { proto::DEFAULT_PORT })
    }
}

pub fn register(reg: &mut Registry) {
    #[cfg(not(target_arch = "wasm32"))]
    native::discovery::start();
    reg.add_device(NodePlugin);
}

pub struct NodePlugin;

impl DevicePlugin for NodePlugin {
    fn id(&self) -> &'static str {
        DRIVER
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn enumerate(&self) -> Vec<DeviceInfo> {
        native::enumerate()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        let (addr, dev) = parse_id(&info.id);
        Ok(Box::new(native::NodeClient::open(&addr, &dev)?))
    }

    // shortcut: browsers cannot open TCP sockets; the node serves WebSocket (`--ws`), but this client has no WebSocket transport yet (web parity).
    #[cfg(target_arch = "wasm32")]
    fn enumerate(&self) -> Vec<DeviceInfo> {
        Vec::new()
    }

    #[cfg(target_arch = "wasm32")]
    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Err(Error::Device(
            "rustsdr-node radios are not available in the browser yet".into(),
        ))
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use proto::{Auth, Cmd, Hello, Reply, State};
    use sdr_core::Complex32;
    use serde_json::Value;
    use std::io::{self, BufReader};
    use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
    use std::time::{Duration, Instant};

    pub mod discovery {
        use mdns_sd::{ServiceDaemon, ServiceEvent};
        use std::collections::BTreeMap;
        use std::sync::{Mutex, OnceLock};

        /// mDNS instance name → `ip:port`.
        static FOUND: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

        /// Browse in the background for the whole run (started once, however many tabs).
        pub fn start() {
            static STARTED: OnceLock<()> = OnceLock::new();
            STARTED.get_or_init(|| {
                let Ok(daemon) = ServiceDaemon::new() else {
                    return;
                };
                let Ok(events) = daemon.browse(super::proto::SERVICE) else {
                    return;
                };
                std::thread::spawn(move || {
                    let _keep = daemon;
                    while let Ok(e) = events.recv() {
                        match e {
                            ServiceEvent::ServiceResolved(s) => {
                                let ip = s
                                    .get_addresses_v4()
                                    .into_iter()
                                    .next()
                                    .map(|a| a.to_string())
                                    .or_else(|| {
                                        s.get_addresses().iter().next().map(|a| format!("[{a}]"))
                                    });
                                if let Some(ip) = ip {
                                    FOUND.lock().unwrap().insert(
                                        s.get_fullname().to_string(),
                                        format!("{ip}:{}", s.get_port()),
                                    );
                                }
                            }
                            ServiceEvent::ServiceRemoved(_, name) => {
                                FOUND.lock().unwrap().remove(&name);
                            }
                            _ => {}
                        }
                    }
                });
            });
        }

        pub fn found() -> Vec<String> {
            FOUND.lock().unwrap().values().cloned().collect()
        }
    }

    fn io_err(addr: &str) -> impl Fn(io::Error) -> Error + '_ {
        move |e| Error::Device(format!("rustsdr-node {addr}: {e}"))
    }

    /// A connection to a node: the socket (for timeouts) and the protocol's byte stream both ways,
    /// plain TCP or, for a `ws://` address, inside WebSocket messages.
    struct Link {
        s: TcpStream,
        r: Box<dyn io::Read + Send>,
        w: Box<dyn io::Write + Send>,
        /// For a `udp://` address, the socket the samples come to.
        udp: Option<UdpSocket>,
    }

    fn connect_stream(addr: &str, timeout: Duration) -> Result<Link> {
        let (ws, host) = addr.strip_prefix(WS).map_or((false, addr.strip_prefix(UDP).unwrap_or(addr)), |h| (true, h));
        let mut s = host
            .to_socket_addrs()
            .map_err(io_err(addr))?
            .find_map(|a| TcpStream::connect_timeout(&a, timeout).ok())
            .ok_or_else(|| Error::Device(format!("cannot reach rustsdr-node at {addr}")))?;
        s.set_nodelay(true).map_err(io_err(addr))?;
        s.set_read_timeout(Some(timeout.max(Duration::from_secs(5))))
            .map_err(io_err(addr))?;
        if ws {
            crate::ws::connect(&mut s, host).map_err(io_err(addr))?;
        }
        let clone = || s.try_clone().map_err(io_err(addr));
        if !ws {
            return Ok(Link { r: Box::new(clone()?), w: Box::new(clone()?), s, udp: None });
        }
        Ok(Link { r: Box::new(crate::ws::Reader::new(clone()?)), w: Box::new(crate::ws::Writer::new(clone()?, true)), s, udp: None })
    }

    fn hello(s: &mut impl io::Read, addr: &str) -> Result<Hello> {
        let (kind, p) = proto::read_frame(s).map_err(io_err(addr))?;
        let h: Hello = proto::parse(&p).map_err(io_err(addr))?;
        if kind != proto::HELLO || h.version != proto::VERSION {
            return Err(Error::Device(format!(
                "{addr} speaks another rustsdr-node version; update both to the same release"
            )));
        }
        Ok(h)
    }

    /// Connects, proves the pairing code and asks for `dev` (a radio id, or [`proto::FEED`]).
    fn handshake(addr: &str, dev: &str) -> Result<(Link, Hello, Reply)> {
        let mut s = connect_stream(addr, Duration::from_secs(3))?;
        let h = hello(&mut s.r, addr)?;
        let who = format!("{}\t{}", h.node_id, h.name);
        let code = {
            let keys = KEYS.lock().unwrap();
            keys.get(&h.node_id).or(keys.get("*")).cloned()
        }
        .ok_or_else(|| Error::Device(format!("{PAIRING}{who}")))?;
        if addr.starts_with(UDP) && dev != proto::FEED {
            let local = s.s.local_addr().map_err(io_err(addr))?;
            s.udp = Some(UdpSocket::bind((local.ip(), 0)).map_err(io_err(addr))?);
        }
        let udp_port = s.udp.as_ref().and_then(|u| u.local_addr().ok()).map(|a| a.port());
        proto::write_json(
            &mut s.w,
            proto::AUTH,
            &Auth {
                mac: proto::mac(&code, &h.nonce),
                device: dev.into(),
                udp_port,
            },
        )
        .map_err(io_err(addr))?;
        let (_, p) = proto::read_frame(&mut s.r).map_err(io_err(addr))?;
        let r: Reply = proto::parse(&p).map_err(io_err(addr))?;
        if r.error.as_deref() == Some("wrong pairing code") {
            return Err(Error::Device(format!("{WRONG_CODE}{who}")));
        }
        Ok((s, h, r))
    }

    /// Receives what the decoders on the node at `addr` find, in the background, for the whole run.
    pub fn follow(addr: String) {
        static FOLLOWING: Mutex<Vec<String>> = Mutex::new(Vec::new());
        {
            let mut f = FOLLOWING.lock().unwrap();
            if f.contains(&addr) {
                return;
            }
            f.push(addr.clone());
        }
        std::thread::spawn(move || {
            // Until it is paired, or after a hiccup, try again every half minute.
            while feed(&addr).is_err() {
                std::thread::sleep(Duration::from_secs(30));
            }
            // It runs no decoders (any more): the next probe that sees some starts again.
            FOLLOWING.lock().unwrap().retain(|a| *a != addr);
        });
    }

    /// One feed connection, until it breaks. Ok: the node runs no decoders.
    fn feed(addr: &str) -> Result<()> {
        let (s, h, r) = handshake(addr, proto::FEED)?;
        if !r.ok {
            return Ok(());
        }
        // The node sends a status frame every few seconds, so silence means the link is gone.
        s.s.set_read_timeout(Some(Duration::from_secs(60)))
            .map_err(io_err(addr))?;
        let mut r = BufReader::new(s.r);
        loop {
            let (kind, p) = proto::read_frame(&mut r).map_err(io_err(addr))?;
            if kind == proto::EVENT
                && let Ok(d) = proto::parse::<proto::Decoded>(&p)
            {
                let mut q = DECODED.lock().unwrap();
                q.push_back((h.name.clone(), d));
                if q.len() > MAX_DECODED {
                    q.pop_front();
                }
            }
        }
    }

    /// Every device on every node we know of (mDNS + typed addresses), asked in parallel.
    pub fn enumerate() -> Vec<DeviceInfo> {
        let mut addrs = discovery::found();
        addrs.extend(MANUAL.lock().unwrap().iter().cloned());
        addrs.sort();
        addrs.dedup();
        let probes: Vec<_> = addrs
            .into_iter()
            .map(|addr| {
                std::thread::spawn(move || {
                    let mut s = connect_stream(&addr, Duration::from_millis(700)).ok()?;
                    let h = hello(&mut s.r, &addr).ok()?;
                    if !h.feeds.is_empty() {
                        follow(addr.clone());
                    }
                    Some(
                        h.devices
                            .into_iter()
                            .map(|d| DeviceInfo {
                                driver: DRIVER.into(),
                                id: format!("node://{addr}/{}", d.info.id),
                                label: format!(
                                    "{} · {}{}",
                                    h.name,
                                    d.info.label,
                                    if d.busy { " (in use)" } else { "" }
                                ),
                            })
                            .collect::<Vec<_>>(),
                    )
                })
            })
            .collect();
        probes
            .into_iter()
            .filter_map(|p| p.join().ok().flatten())
            .flatten()
            .collect()
    }

    enum Incoming {
        Reply(Reply),
        Iq(u32, Vec<Complex32>),
        Closed(String),
    }

    struct Conn {
        writer: Box<dyn io::Write + Send>,
        frames: Receiver<Incoming>,
    }

    pub struct NodeClient {
        info: DeviceInfo,
        addr: String,
        dev: String,
        conn: Option<Conn>,
        /// Last state the node confirmed (or what to restore after a reconnect).
        state: State,
        pending: Vec<Complex32>,
        pos: usize,
        retry_at: Instant,
        backoff: Duration,
    }

    impl NodeClient {
        pub fn open(addr: &str, dev: &str) -> Result<Self> {
            let (conn, state, name) = Self::connect(addr, dev)?;
            let info = DeviceInfo {
                driver: DRIVER.into(),
                id: format!("node://{addr}/{}", state.info.id),
                label: format!("{name} · {}", state.info.label),
            };
            let me = Self {
                info,
                addr: addr.into(),
                dev: state.info.id.clone(),
                conn: Some(conn),
                state,
                pending: Vec::new(),
                pos: 0,
                retry_at: Instant::now(),
                backoff: Duration::from_secs(1),
            };
            me.publish(true);
            Ok(me)
        }

        fn connect(addr: &str, dev: &str) -> Result<(Conn, State, String)> {
            let (s, h, r) = handshake(addr, dev)?;
            let (true, Some(state)) = (r.ok, r.state) else {
                return Err(Error::Device(format!(
                    "{}: {}",
                    h.name,
                    r.error.unwrap_or_else(|| "refused".into())
                )));
            };
            let (writer, reader) = (s.w, s.r);
            // Bounded: if the app falls behind, TCP pushes back and the node drops (and counts) blocks.
            let (tx, frames) = mpsc::sync_channel(64);
            let key = format!("node://{addr}/{}", state.info.id);
            let tcp_done = Arc::new(AtomicBool::new(false));
            if let Some(udp) = s.udp {
                let (node, tx, key, done) = (s.s.peer_addr().map_err(io_err(addr))?.ip(), tx.clone(), key.clone(), tcp_done.clone());
                udp.set_read_timeout(Some(Duration::from_secs(1))).map_err(io_err(addr))?;
                std::thread::spawn(move || {
                    let (mut buf, mut gaps) = (vec![0u8; 65536], proto::Gaps::default());
                    while !done.load(Ordering::Relaxed) {
                        // Only datagrams from the node's own address count.
                        let Ok((n, from)) = udp.recv_from(&mut buf) else { continue };
                        let Some((g, samples)) = gaps.put(&buf[..n]).filter(|_| from.ip() == node) else { continue };
                        if let Some(h) = HEALTH.lock().unwrap().get_mut(&key) {
                            h.lost_samples = gaps.lost;
                        }
                        if tx.send(Incoming::Iq(g, samples)).is_err() {
                            return;
                        }
                    }
                });
            }
            std::thread::spawn(move || {
                // Ends the UDP reader with this one.
                struct Done(Arc<AtomicBool>);
                impl Drop for Done {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::Relaxed);
                    }
                }
                let _done = Done(tcp_done);
                let mut r = BufReader::with_capacity(1 << 20, reader);
                // Every frame passes here in order, so this is where gaps in `seq` are counted.
                let mut next_seq = None;
                let why = loop {
                    let (kind, p) = match proto::read_frame(&mut r) {
                        Ok(f) => f,
                        Err(e) => break e.to_string(),
                    };
                    let msg = match kind {
                        proto::IQ => {
                            let mut out = Vec::new();
                            match proto::decode_iq(&p, &mut out) {
                                Some((g, seq)) => {
                                    if let Some(gap) =
                                        next_seq.filter(|w| seq > *w).map(|w| seq - w)
                                        && let Some(h) = HEALTH.lock().unwrap().get_mut(&key)
                                    {
                                        h.lost += gap;
                                    }
                                    next_seq = Some(seq + 1);
                                    Incoming::Iq(g, out)
                                }
                                None => continue,
                            }
                        }
                        proto::REPLY => match proto::parse(&p) {
                            Ok(r) => Incoming::Reply(r),
                            Err(e) => break e.to_string(),
                        },
                        proto::STATUS => {
                            if let (Ok(st), Some(h)) =
                                (proto::parse(&p), HEALTH.lock().unwrap().get_mut(&key))
                            {
                                h.status = st;
                            }
                            continue;
                        }
                        _ => continue,
                    };
                    if tx.send(msg).is_err() {
                        return;
                    }
                };
                let _ = tx.send(Incoming::Closed(why));
            });
            Ok((Conn { writer, frames }, state, h.name))
        }

        fn publish(&self, connected: bool) {
            let mut all = HEALTH.lock().unwrap();
            let h = all.entry(self.info.id.clone()).or_default();
            h.connected = connected;
            h.rates_mbps = self
                .state
                .rates
                .iter()
                .copied()
                .zip(self.state.rates_mbps.iter().copied())
                .collect();
        }

        fn drop_conn(&mut self) {
            self.conn = None;
            self.retry_at = Instant::now();
            self.publish(false);
        }

        /// Sends a command and waits for the node's answer. While disconnected the wish is only
        /// remembered, and restored on reconnect.
        fn request(&mut self, cmd: Cmd) -> Result<()> {
            let Some(c) = self.conn.as_mut() else {
                match cmd {
                    Cmd::SetFrequency { hz } => self.state.freq = hz,
                    Cmd::SetRate { hz } => self.state.rate = hz,
                    Cmd::SetSettings { settings } => self.state.settings = settings,
                }
                return Ok(());
            };
            if let Err(e) = proto::write_json(&mut c.writer, proto::CMD, &cmd) {
                self.drop_conn();
                return Err(Error::Device(format!("rustsdr-node {}: {e}", self.addr)));
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match c
                    .frames
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                {
                    Ok(Incoming::Reply(r)) => {
                        return match (r.ok, r.state) {
                            (true, Some(st)) => {
                                self.state = st;
                                self.pending.clear();
                                self.publish(true);
                                Ok(())
                            }
                            _ => Err(Error::InvalidArgument(
                                r.error.unwrap_or_else(|| "refused by the node".into()),
                            )),
                        };
                    }
                    // Samples from before the change: no longer wanted.
                    Ok(Incoming::Iq(..)) => {}
                    Ok(Incoming::Closed(e)) => {
                        self.drop_conn();
                        return Err(Error::Device(format!("rustsdr-node {}: {e}", self.addr)));
                    }
                    Err(_) => {
                        self.drop_conn();
                        return Err(Error::Device(format!(
                            "rustsdr-node {} did not answer",
                            self.addr
                        )));
                    }
                }
            }
        }

        /// One reconnect attempt (with back-off); restores frequency, rate and settings.
        fn reconnect(&mut self) -> Result<()> {
            if Instant::now() < self.retry_at {
                std::thread::sleep(Duration::from_millis(100));
                return Ok(());
            }
            match Self::connect(&self.addr, &self.dev) {
                Ok((conn, fresh, _)) => {
                    let want = std::mem::replace(&mut self.state, fresh);
                    self.conn = Some(conn);
                    self.backoff = Duration::from_secs(1);
                    self.publish(true);
                    if want.rate != self.state.rate {
                        self.request(Cmd::SetRate { hz: want.rate })?;
                    }
                    if want.freq != self.state.freq {
                        self.request(Cmd::SetFrequency { hz: want.freq })?;
                    }
                    if want.settings != self.state.settings && !want.settings.is_null() {
                        self.request(Cmd::SetSettings {
                            settings: want.settings,
                        })?;
                    }
                    Ok(())
                }
                // A pairing problem will not fix itself by retrying.
                Err(e) if pairing_request(&e.to_string()).is_some() => Err(e),
                Err(_) => {
                    self.retry_at = Instant::now() + self.backoff;
                    self.backoff = (self.backoff * 2).min(Duration::from_secs(15));
                    Ok(())
                }
            }
        }
    }

    impl Drop for NodeClient {
        fn drop(&mut self) {
            HEALTH.lock().unwrap().remove(&self.info.id);
        }
    }

    impl Device for NodeClient {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.state.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            self.request(Cmd::SetRate { hz })
        }
        fn frequency(&self) -> f64 {
            self.state.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            self.request(Cmd::SetFrequency { hz })
        }
        fn sample_rates(&self) -> Vec<f64> {
            self.state.rates.clone()
        }
        fn settings(&self) -> Value {
            self.state.settings.clone()
        }
        fn set_settings(&mut self, settings: Value) -> Result<()> {
            self.request(Cmd::SetSettings { settings })
        }

        /// While the link is down this returns 0 samples every ~100 ms and keeps reconnecting, so the
        /// tab stays open and picks up where it was.
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            loop {
                if self.pos < self.pending.len() {
                    let n = buf.len().min(self.pending.len() - self.pos);
                    buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
                    self.pos += n;
                    return Ok(n);
                }
                let Some(c) = &self.conn else {
                    self.reconnect()?;
                    if self.conn.is_none() {
                        return Ok(0);
                    }
                    continue;
                };
                match c.frames.recv_timeout(Duration::from_secs(5)) {
                    Ok(Incoming::Iq(g, s)) if g == self.state.generation => {
                        self.pending = s;
                        self.pos = 0;
                    }
                    // Listening along: the node says when the client that tunes moved the radio.
                    Ok(Incoming::Reply(Reply { ok: true, state: Some(st), .. })) => {
                        self.state = st;
                        self.publish(true);
                    }
                    Ok(Incoming::Iq(..) | Incoming::Reply(_)) => {}
                    Ok(Incoming::Closed(_))
                    | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                        self.drop_conn();
                        return Ok(0);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_addresses() {
        assert_eq!(
            parse_id("node://pi.local:7000/usb1-1.2"),
            ("pi.local:7000".into(), "usb1-1.2".into())
        );
        assert_eq!(
            parse_id("node://pi.local"),
            ("pi.local:7373".into(), String::new())
        );
        assert_eq!(
            parse_id("node://[fd7a::1]/00000001"),
            ("[fd7a::1]:7373".into(), "00000001".into())
        );
        assert_eq!(
            parse_id("100.64.0.7:7373/demo"),
            ("100.64.0.7:7373".into(), "demo".into())
        );
        assert_eq!(
            parse_id("node://ws://pi.local/demo"),
            ("ws://pi.local:7374".into(), "demo".into())
        );
        assert_eq!(
            parse_id("node://ws://[fd7a::1]:8080"),
            ("ws://[fd7a::1]:8080".into(), String::new())
        );
        assert_eq!(parse_id("node://udp://pi.local/demo"), ("udp://pi.local:7373".into(), "demo".into()));
    }

    #[test]
    fn pairing_errors_round_trip() {
        let e = format!("device error: {PAIRING}abc123\tRoof Pi");
        assert_eq!(
            pairing_request(&e),
            Some(("abc123".into(), "Roof Pi".into(), false))
        );
        let e = format!("{WRONG_CODE}abc123\tRoof Pi");
        assert_eq!(
            pairing_request(&e),
            Some(("abc123".into(), "Roof Pi".into(), true))
        );
        assert_eq!(pairing_request("cannot reach"), None);
    }
}
