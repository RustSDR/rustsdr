//! `rustsdr-node`: run it on a Raspberry Pi (or any computer) with radios plugged in, and RustSDR on
//! another machine can use them as if they were local. Several nodes can be open at once, one tab each.
//! Wire format: docs/specs/node-protocol.md (`sdr_dev_node::proto`).

use clap::Parser;
use sdr_core::{Command, Complex32, Device, DeviceInfo, Event};
use sdr_dev_node::proto::{self, Auth, Cmd, Format, Hello, NodeDevice, Reply, State, Status};
use sdr_plugin_api::Registry;
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufWriter, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(
    name = "rustsdr-node",
    version,
    about = "Share this computer's radios (RTL-SDR, HackRF, Mini SDR) with RustSDR over the network.",
    // The setup file's options come first; the same option on the command line wins.
    args_override_self = true
)]
struct Args {
    /// Name shown in RustSDR (default: this computer's host name).
    #[arg(long)]
    name: Option<String>,
    /// TCP port for RustSDR.
    #[arg(long, default_value_t = proto::DEFAULT_PORT)]
    port: u16,
    /// Address to listen on. 0.0.0.0 = every network (a pairing code is always required).
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,
    /// Also share one radio as a plain rtl_tcp server on this port, for SDR++, gqrx or SDR#.
    /// rtl_tcp has no password: anyone who can reach the port can use that radio.
    #[arg(long)]
    rtl_tcp: Option<u16>,
    /// Which radio the rtl_tcp port shares (an id from --devices; default: the first).
    #[arg(long)]
    rtl_tcp_device: Option<String>,
    /// Also speak the node protocol over WebSocket on this port, for a reverse proxy with HTTPS in
    /// front of the node or a client that can only use HTTP. Same pairing code as the TCP port.
    #[arg(long, value_name = "PORT")]
    ws: Option<u16>,
    /// Highest sample rate offered, e.g. 1.2M on a Pi 3 or over Wi-Fi.
    #[arg(long, value_parser = parse_hz)]
    max_rate: Option<f64>,
    /// Where the pairing code is kept (default: ~/.config/rustsdr-node/key).
    #[arg(long)]
    key_file: Option<PathBuf>,
    /// Do not announce this node on the local network (mDNS).
    #[arg(long)]
    no_mdns: bool,
    /// Also offer the virtual demo radio (for trying things out without hardware).
    #[arg(long)]
    demo: bool,
    /// Run a decoder on this node by itself, e.g. adsb@1090M, ais@162M, ism@433.92M, pager@…,
    /// aprs@144.8M, digital@…, tones@…, lora@…; repeatable (all on one radio, so within 2 MHz of each
    /// other). What they find goes to the log as JSON lines and to every paired RustSDR.
    #[arg(long, value_name = "PLUGIN@FREQ", value_parser = parse_decode)]
    decode: Vec<(String, f64)>,
    /// With --decode: once a minute, publish a `presence` event with how many distinct devices
    /// (433/868 MHz sensors and remotes, ships, aircraft) the decoders heard. Counts only: IDs are
    /// hashed in memory with a salt that changes at UTC midnight and never sent, stored or logged.
    #[arg(long, requires = "decode")]
    presence: bool,
    /// The radio the decoders use (an id from --devices; default: the first one free).
    #[arg(long)]
    decode_device: Option<String>,
    /// With --decode adsb@1090M: serve each Mode S frame in the Beast binary format on this TCP port,
    /// as dump1090 does on 30005, for feeders and tar1090/readsb clients. A port is this computer
    /// only; HOST:PORT (e.g. 0.0.0.0:30005) lets other computers in.
    #[arg(long, num_args = 0..=1, default_missing_value = "30005", value_name = "[HOST:]PORT", requires = "decode")]
    beast: Option<String>,
    /// With --decode adsb@1090M: serve BaseStation (SBS) text lines on this TCP port, as dump1090
    /// does on 30003, for Virtual Radar Server, PlanePlotter and the like. Same addresses as --beast.
    #[arg(long, num_args = 0..=1, default_missing_value = "30003", value_name = "[HOST:]PORT", requires = "decode")]
    sbs: Option<String>,
    /// List the radios and exit.
    #[arg(long)]
    devices: bool,
    /// Print the pairing code and exit.
    #[arg(long)]
    show_code: bool,
}

fn parse_hz(s: &str) -> Result<f64, String> {
    let s = s.trim();
    let (num, mul) = match s.chars().last() {
        Some('k' | 'K') => (&s[..s.len() - 1], 1e3),
        Some('M') => (&s[..s.len() - 1], 1e6),
        Some('G') => (&s[..s.len() - 1], 1e9),
        _ => (s, 1.0),
    };
    num.parse::<f64>()
        .map(|v| v * mul)
        .map_err(|_| format!("not a frequency: {s}"))
}

/// `adsb@1090M` → ("adsb", 1.09e9).
fn parse_decode(s: &str) -> Result<(String, f64), String> {
    let (plugin, f) = s
        .split_once('@')
        .ok_or(format!("use PLUGIN@FREQ, e.g. adsb@1090M (got {s})"))?;
    Ok((plugin.trim().to_string(), parse_hz(f)?))
}

/// The setup file on the boot partition, which a card reader can write before the Pi's first
/// start: Raspberry Pi OS mounts it at /boot/firmware, older releases at /boot.
const SETUP_FILES: [&str; 2] = ["/boot/firmware/rustsdr-node.txt", "/boot/rustsdr-node.txt"];
/// What it may set: the long options, without their dashes.
const SETUP_KEYS: &[&str] = &["name", "port", "bind", "ws", "rtl-tcp", "rtl-tcp-device", "max-rate", "no-mdns", "demo", "decode", "presence", "decode-device", "beast", "sbs"];
const SETUP_FLAGS: &[&str] = &["no-mdns", "demo", "presence"];

/// `key = value` lines (`#` starts a comment) as command-line options: `name = Roof Pi` gives
/// `--name "Roof Pi"`, `presence = yes` gives `--presence`; `decode` may come more than once.
fn setup_args(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (k, v) = line.split_once('=').map_or((line, ""), |(k, v)| (k.trim(), v.trim()));
        let (key, v) = (k.to_lowercase().replace('_', "-"), v.trim_matches('"'));
        if !SETUP_KEYS.contains(&key.as_str()) {
            return Err(format!("line {}: unknown setting \"{k}\" (known: {})", n + 1, SETUP_KEYS.join(", ")));
        }
        if SETUP_FLAGS.contains(&key.as_str()) {
            match v.to_lowercase().as_str() {
                "" | "yes" | "true" | "on" | "1" => out.push(format!("--{key}")),
                "no" | "false" | "off" | "0" => {}
                _ => return Err(format!("line {}: {key} is yes or no", n + 1)),
            }
        } else if v.is_empty() {
            return Err(format!("line {}: {key} needs a value", n + 1));
        } else {
            out.extend([format!("--{key}"), v.to_string()]);
        }
    }
    Ok(out)
}

/// The command line with the setup file's options in front.
fn command_line() -> Result<Vec<std::ffi::OsString>, String> {
    let mut argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Some((path, text)) = SETUP_FILES.iter().find_map(|p| std::fs::read_to_string(p).ok().map(|t| (p, t))) {
        let extra = setup_args(&text).map_err(|e| format!("{path}: {e}"))?;
        eprintln!("Settings from {path}: {}", extra.join(" "));
        argv.splice(1..1, extra.into_iter().map(Into::into));
    }
    Ok(argv)
}

/// Radios, plus the decoders `--decode` can run.
fn registry(demo: bool) -> Registry {
    let mut r = Registry::default();
    sdr_dev_rtlsdr::register(&mut r);
    sdr_dev_hackrf::register(&mut r);
    sdr_dev_airspy::register(&mut r);
    sdr_dev_airspyhf::register(&mut r);
    sdr_dev_msi2500::register(&mut r);
    if demo {
        sdr_dev_demo::register(&mut r);
    }
    sdr_ch_adsb::register(&mut r);
    sdr_ch_ais::register(&mut r);
    sdr_ch_aprs::register(&mut r);
    sdr_ch_dmr::register(&mut r);
    sdr_ch_ism::register(&mut r);
    sdr_ch_lora::register(&mut r);
    sdr_ch_pager::register(&mut r);
    sdr_ch_tones::register(&mut r);
    r
}

/// Someone listening along to a radio another client tunes: gets its IQ, state and status.
struct Listener {
    out: mpsc::SyncSender<(u8, Vec<u8>)>,
    sock: TcpStream,
    /// Has not had the radio's state yet.
    fresh: bool,
}

/// What the node's own decoders found, for clients that follow them.
#[derive(Default)]
struct Feed {
    /// The latest messages, oldest first, for clients that connect later.
    recent: VecDeque<proto::Decoded>,
    clients: Vec<mpsc::SyncSender<proto::Decoded>>,
}

const RECENT: usize = 200;
/// Most connections served at once, authenticated or not.
const MAX_CONNECTIONS: usize = 32;
static LIVE: AtomicUsize = AtomicUsize::new(0);
/// A connection counted in [`LIVE`] until dropped.
struct Live;

impl Drop for Live {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Reads that must all finish by a deadline: the read timeout alone lets a slow peer trickle bytes forever.
struct Deadline<'a>(&'a TcpStream, Instant);

impl Read for Deadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.1.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.0.set_read_timeout(Some(left))?;
        let mut s = self.0;
        s.read(buf)
    }
}

impl Write for Deadline<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut s = self.0;
        s.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Shared by all connections.
struct Node {
    registry: Registry,
    node_id: String,
    name: String,
    code: String,
    max_rate: Option<f64>,
    /// Device id → who uses it.
    busy: Mutex<BTreeMap<String, String>>,
    /// The decoders running here, e.g. "adsb @ 1090.000 MHz".
    feeds: Vec<String>,
    feed: Mutex<Feed>,
    /// Device id → those listening along, for every radio a client streams now.
    streams: Mutex<BTreeMap<String, Vec<Listener>>>,
    /// Unix seconds of the decoders' last step (the watchdog's sign of life).
    beat: AtomicU64,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Node {
    /// For the watchdog: the shared state is not deadlocked, and the decoders (if any) still step.
    fn alive(&self, now: u64) -> bool {
        drop(self.busy.lock().unwrap());
        drop(self.feed.lock().unwrap());
        drop(self.streams.lock().unwrap());
        self.feeds.is_empty() || now.saturating_sub(self.beat.load(Ordering::Relaxed)) < 120
    }

    /// Hands a frame to everyone listening along to radio `id`; a new listener first gets its state.
    fn fan_out(&self, id: &str, kind: u8, p: &[u8], state: impl Fn() -> State) {
        let mut all = self.streams.lock().unwrap();
        let Some(list) = all.get_mut(id).filter(|l| !l.is_empty()) else { return };
        list.retain_mut(|l| {
            if std::mem::take(&mut l.fresh) {
                let r = Reply { ok: true, error: None, state: Some(state()) };
                _ = l.out.try_send((proto::REPLY, serde_json::to_vec(&r).expect("serializable")));
            }
            // A full queue drops the frame (the listener sees the gap); a gone listener is forgotten.
            !matches!(l.out.try_send((kind, p.to_vec())), Err(TrySendError::Disconnected(_)))
        });
    }
    fn devices(&self) -> Vec<DeviceInfo> {
        self.registry
            .devices()
            .iter()
            .flat_map(|p| p.enumerate())
            .collect()
    }

    fn list(&self) -> Vec<NodeDevice> {
        let busy = self.busy.lock().unwrap();
        self.devices()
            .into_iter()
            .map(|info| NodeDevice {
                busy: busy.contains_key(&info.id),
                info,
            })
            .collect()
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>, String> {
        let plugin = self.registry.device(&info.driver).ok_or("no driver")?;
        plugin.open(info).map_err(|e| e.to_string())
    }

    /// A message from one of the node's decoders: to the log (journal) and to every follower.
    fn publish(&self, d: proto::Decoded) {
        println!("{}", serde_json::json!({ "kind": d.kind, "data": d.data }));
        let mut f = self.feed.lock().unwrap();
        // A follower that falls behind misses messages; one that is gone is forgotten.
        f.clients
            .retain(|c| !matches!(c.try_send(d.clone()), Err(TrySendError::Disconnected(_))));
        f.recent.push_back(d);
        if f.recent.len() > RECENT {
            f.recent.pop_front();
        }
    }
}

/// Releases the device when the connection ends, however it ends.
struct Claim<'a>(&'a Node, String);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.0.busy.lock().unwrap().remove(&self.1);
        // Those listening along lose the radio too.
        for l in self.0.streams.lock().unwrap().remove(&self.1).into_iter().flatten() {
            _ = l.sock.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).expect("no random source");
    proto::hex(&b)
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("rustsdr-node")
}

/// Reads a small secret file, or creates it (mode 0600) with `make()`. Returns (value, created).
fn load_or_create(path: &PathBuf, make: impl FnOnce() -> String) -> io::Result<(String, bool)> {
    if let Ok(s) = std::fs::read_to_string(path) {
        return Ok((s.trim().to_string(), false));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let v = make();
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    opts.open(path)?.write_all(v.as_bytes())?;
    Ok((v, true))
}

fn host_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "rustsdr-node".into())
}

/// Home networks and VPNs (Tailscale uses 100.64.0.0/10). Anything else gets a warning.
fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || (v.octets()[0] == 100 && v.octets()[1] & 0xc0 == 64)
        }
        IpAddr::V6(v) => {
            v.is_loopback()
                || (v.segments()[0] & 0xfe00) == 0xfc00
                || (v.segments()[0] & 0xffc0) == 0xfe80
                || v.to_ipv4_mapped().is_some_and(|m| private(IpAddr::V4(m)))
        }
    }
}

fn main() {
    let args = match command_line() {
        Ok(argv) => Args::parse_from(argv),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = run(args) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run(args: Args) -> Result<(), String> {
    let registry = registry(args.demo);
    for (p, _) in &args.decode {
        if registry.rx_channel(p).is_none() {
            let have: Vec<_> = registry
                .rx_channels()
                .iter()
                .map(|c| c.descriptor().id)
                .collect();
            return Err(format!(
                "no decoder {p}; this node has: {}",
                have.join(", ")
            ));
        }
    }
    let (lo, hi) = args
        .decode
        .iter()
        .fold((f64::MAX, f64::MIN), |(l, h), (_, f)| {
            (l.min(*f), h.max(*f))
        });
    if hi - lo > 2e6 {
        return Err("the decoders share one radio, so their frequencies must lie within 2 MHz of each other".into());
    }
    let key_file = args
        .key_file
        .clone()
        .unwrap_or_else(|| config_dir().join("key"));
    let (code, created) = load_or_create(&key_file, || {
        let mut r = [0u8; 13];
        getrandom::fill(&mut r).expect("no random source");
        proto::new_code(&r)
    })
    .map_err(|e| {
        format!(
            "cannot read or create the pairing code at {}: {e}",
            key_file.display()
        )
    })?;
    // An empty or cut-short file (say the disk filled on the first start) would let anyone in.
    if proto::normalize(&code).len() < 16 {
        return Err(format!("the pairing code in {} is too short: delete the file and start again for a new one", key_file.display()));
    }
    let id_file = key_file.with_file_name("id");
    let (node_id, _) = load_or_create(&id_file, || random_hex(8))
        .map_err(|e| format!("{}: {e}", id_file.display()))?;
    if args.show_code {
        println!("{code}");
        return Ok(());
    }
    let node = Arc::new(Node {
        registry,
        node_id,
        name: args.name.clone().unwrap_or_else(host_name),
        code,
        max_rate: args.max_rate,
        busy: Mutex::new(BTreeMap::new()),
        feeds: args
            .decode
            .iter()
            .map(|(p, f)| format!("{p} @ {:.3} MHz", f / 1e6))
            .collect(),
        feed: Mutex::default(),
        streams: Mutex::default(),
        beat: AtomicU64::new(unix_now()),
    });
    let devices = node.devices();
    if args.devices {
        if devices.is_empty() {
            println!(
                "No radio found. Plug one in (and see docs/raspberry-pi.md for the udev rules)."
            );
        }
        for d in &devices {
            println!("{:<10} {:<24} {}", d.driver, d.id, d.label);
        }
        return Ok(());
    }

    let addr = SocketAddr::new(args.bind, args.port);
    let listener = TcpListener::bind(addr)
        .map_err(|e| format!("cannot listen on {addr}: {e} (is another rustsdr-node running?)"))?;
    eprintln!(
        "rustsdr-node \"{}\" on port {} with {} radio(s):",
        node.name,
        args.port,
        devices.len()
    );
    for d in &devices {
        eprintln!("  {} ({})", d.label, d.id);
    }
    if created {
        eprintln!(
            "\nPairing code (RustSDR asks for it once): {}\nShow it again later with: rustsdr-node --show-code\n",
            node.code
        );
    }

    let _mdns = (!args.no_mdns)
        .then(|| announce(&node, args.port))
        .flatten();
    if let Some(port) = args.rtl_tcp {
        share_rtl_tcp(
            &node,
            &devices,
            args.rtl_tcp_device.as_deref(),
            SocketAddr::new(args.bind, port),
        )?;
    }
    if !args.decode.is_empty() {
        let info = {
            let busy = node.busy.lock().unwrap();
            devices
                .iter()
                .find(|d| {
                    args.decode_device
                        .as_ref()
                        .map_or(!busy.contains_key(&d.id), |w| d.id == *w)
                })
                .ok_or("no free radio for the decoders")?
                .clone()
        };
        eprintln!("Decoding on {}: {}", info.label, node.feeds.join(", "));
        let feed = sdr_ch_adsb::feed::Feed::start(args.beast.as_deref(), args.sbs.as_deref())?;
        start_decoders(&node, info, args.decode.clone(), args.demo, args.presence, Arc::new(feed));
    }
    if let Some(port) = args.ws {
        let ws = TcpListener::bind(SocketAddr::new(args.bind, port)).map_err(|e| format!("cannot listen on WebSocket port {port}: {e}"))?;
        // The bridge goes to the TCP port on this machine.
        let ip = match args.bind {
            IpAddr::V4(v) if v.is_unspecified() => IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            IpAddr::V6(v) if v.is_unspecified() => IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        let to = SocketAddr::new(ip, args.port);
        std::thread::spawn(move || ws_bridge(ws, to));
        eprintln!("WebSocket on port {port}");
    }
    notify("READY=1");
    watchdog(node.clone());

    for conn in listener.incoming() {
        let Ok(s) = conn else { continue };
        // Each connection gets a thread before it authenticates, so cap them; the extra one is closed.
        if LIVE.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
            LIVE.fetch_sub(1, Ordering::Relaxed);
            continue;
        }
        let live = Live;
        let node = node.clone();
        let _ = std::thread::Builder::new().spawn(move || {
            let _live = live;
            let peer = s.peer_addr().map(|p| p.to_string()).unwrap_or_default();
            if let Err(e) = serve_client(&node, s) {
                eprintln!("{peer}: {e}");
            }
        });
    }
    Ok(())
}

/// Each WebSocket connection, after the upgrade, joined to the node's own TCP port: the same
/// handshake, pairing and limits as a TCP client.
fn ws_bridge(listener: TcpListener, to: SocketAddr) {
    for conn in listener.incoming() {
        let Ok(s) = conn else { continue };
        if LIVE.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
            LIVE.fetch_sub(1, Ordering::Relaxed);
            continue;
        }
        let live = Live;
        let _ = std::thread::Builder::new().spawn(move || {
            let _live = live;
            let peer = s.peer_addr().map(|p| p.to_string()).unwrap_or_default();
            if let Err(e) = bridge(s, to) {
                eprintln!("{peer} (WebSocket): {e}");
            }
        });
    }
}

fn bridge(s: TcpStream, to: SocketAddr) -> io::Result<()> {
    let peer = s.peer_addr()?;
    s.set_write_timeout(Some(Duration::from_secs(10)))?;
    sdr_dev_node::ws::accept(&mut Deadline(&s, Instant::now() + Duration::from_secs(10)))?;
    s.set_read_timeout(None)?;
    if !private(peer.ip()) {
        eprintln!("warning: {peer} is on the public internet (WebSocket). Use HTTPS in front of the node, Tailscale or WireGuard.");
    }
    let inner = TcpStream::connect(to)?;
    inner.set_nodelay(true)?;
    s.set_nodelay(true)?;
    let (from_node, to_client) = (inner.try_clone()?, s.try_clone()?);
    let up = std::thread::spawn(move || {
        let mut node = inner;
        _ = io::copy(&mut sdr_dev_node::ws::Reader::new(&s), &mut node);
        _ = node.shutdown(std::net::Shutdown::Both);
        _ = s.shutdown(std::net::Shutdown::Both);
    });
    let mut from_node = from_node;
    _ = io::copy(&mut from_node, &mut sdr_dev_node::ws::Writer::new(&to_client, false));
    _ = to_client.shutdown(std::net::Shutdown::Both);
    _ = from_node.shutdown(std::net::Shutdown::Both);
    _ = up.join();
    Ok(())
}

/// Tells systemd how the node is (`Type=notify`): READY=1 once it listens, WATCHDOG=1 while well.
fn notify(msg: &str) {
    if let Some(socket) = std::env::var_os("NOTIFY_SOCKET") {
        notify_to(&socket.to_string_lossy(), msg);
    }
}

fn notify_to(socket: &str, msg: &str) {
    #[cfg(unix)]
    {
        let Ok(sock) = std::os::unix::net::UnixDatagram::unbound() else { return };
        // An abstract socket name starts with '@'.
        #[cfg(target_os = "linux")]
        if let Some(name) = socket.strip_prefix('@') {
            use std::os::linux::net::SocketAddrExt;
            if let Ok(a) = std::os::unix::net::SocketAddr::from_abstract_name(name) {
                _ = sock.send_to_addr(msg.as_bytes(), &a);
            }
            return;
        }
        _ = sock.send_to(msg.as_bytes(), socket);
    }
    #[cfg(not(unix))]
    {
        _ = (socket, msg);
    }
}

/// With systemd's `WatchdogSec`, pings it at half that interval while [`Node::alive`]; when the
/// pings stop (a deadlock, or decoders stuck on a hung radio) systemd restarts the node.
fn watchdog(node: Arc<Node>) {
    let Some(us) = std::env::var("WATCHDOG_USEC").ok().and_then(|v| v.parse::<u64>().ok()).filter(|us| *us > 0) else { return };
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_micros(us / 2));
            if node.alive(unix_now()) {
                notify("WATCHDOG=1");
            }
        }
    });
}

fn announce(node: &Node, port: u16) -> Option<mdns_sd::ServiceDaemon> {
    let daemon = mdns_sd::ServiceDaemon::new()
        .map_err(|e| eprintln!("mDNS off: {e}"))
        .ok()?;
    let host: String = node
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let props = [("id", node.node_id.as_str()), ("v", "1")];
    let info = mdns_sd::ServiceInfo::new(
        proto::SERVICE,
        &node.name,
        &format!(
            "{host}-{}.local.",
            &node.node_id[..4.min(node.node_id.len())]
        ),
        "",
        port,
        &props[..],
    )
    .map_err(|e| eprintln!("mDNS off: {e}"))
    .ok()?
    .enable_addr_auto();
    daemon
        .register(info)
        .map_err(|e| eprintln!("mDNS off: {e}"))
        .ok()?;
    Some(daemon)
}

fn share_rtl_tcp(
    node: &Arc<Node>,
    devices: &[DeviceInfo],
    want: Option<&str>,
    addr: SocketAddr,
) -> Result<(), String> {
    let info = devices
        .iter()
        .find(|d| want.is_none_or(|w| d.id == w))
        .ok_or("no radio to share over rtl_tcp")?
        .clone();
    node.busy
        .lock()
        .unwrap()
        .insert(info.id.clone(), "rtl_tcp".into());
    let mut dev = node.open(&info)?;
    std::thread::spawn(move || {
        static NEVER: AtomicBool = AtomicBool::new(false);
        if let Err(e) = sdr_dev_rtltcp::server::serve(&mut *dev, addr, &NEVER) {
            eprintln!("rtl_tcp: {e}");
        }
    });
    Ok(())
}

/// Runs the `--decode` decoders on one radio for good: after an error (say the radio was
/// unplugged) it starts again.
fn start_decoders(
    node: &Arc<Node>,
    info: DeviceInfo,
    list: Vec<(String, f64)>,
    demo: bool,
    presence: bool,
    feed: Arc<sdr_ch_adsb::feed::Feed>,
) {
    node.busy
        .lock()
        .unwrap()
        .insert(info.id.clone(), "decoders on this node".into());
    let node = node.clone();
    std::thread::spawn(move || {
        loop {
            node.beat.store(unix_now(), Ordering::Relaxed);
            if let Err(e) = run_decoders(&node, &info, &list, demo, presence, &feed) {
                eprintln!("decoders: {e}; starting again in 10 s");
            }
            std::thread::sleep(Duration::from_secs(10));
        }
    });
}

fn run_decoders(
    node: &Node,
    info: &DeviceInfo,
    list: &[(String, f64)],
    demo: bool,
    presence: bool,
    feed: &sdr_ch_adsb::feed::Feed,
) -> Result<(), String> {
    let error = |ev: &[Event]| {
        ev.iter()
            .find_map(|e| {
                if let Event::Error(m) = e {
                    Some(m.clone())
                } else {
                    None
                }
            })
            .map_or(Ok(()), Err)
    };
    let mut session = sdr_session::Session::new(registry(demo));
    session.handle(Command::OpenDevice {
        driver: info.driver.clone(),
        id: info.id.clone(),
    });
    let ev = session.drain_events();
    error(&ev)?;
    let rates = ev.iter().find_map(|e| match e {
        Event::DeviceCaps { sample_rates, .. } => Some(sample_rates.clone()),
        _ => None,
    });
    if let Some(hz) = rates.as_deref().and_then(proto::base_rate) {
        session.handle(Command::SetSampleRate { hz });
    }
    let (lo, hi) = list.iter().fold((f64::MAX, f64::MIN), |(l, h), (_, f)| {
        (l.min(*f), h.max(*f))
    });
    let center = (lo + hi) / 2.0;
    session.handle(Command::SetFrequency { hz: center });
    for (plugin, f) in list {
        session.handle(Command::AddChannel {
            plugin: plugin.clone(),
            offset_hz: f - center,
            settings: serde_json::Value::Null,
        });
    }
    session.handle(Command::SetRunning(true));
    error(&session.drain_events())?;
    let mut engine = sdr_session::Engine::from_session(session);
    let mut last = Instant::now();
    // Each aircraft updates several times a second; one line per aircraft every 10 s is plenty here.
    let mut heard: BTreeMap<String, Instant> = BTreeMap::new();
    let unix = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64())
    };
    let mut counter = presence.then(|| {
        let salt = || {
            let mut s = [0; 32];
            getrandom::fill(&mut s).expect("no random source");
            s
        };
        sdr_session::presence::Presence::new(unix() as u64, Box::new(salt))
    });
    let mut minute = unix() as u64 / 60;
    loop {
        std::thread::sleep(Duration::from_millis(20));
        node.beat.store(unix_now(), Ordering::Relaxed);
        let now = Instant::now();
        let events = engine.step((now - last).as_secs_f64());
        last = now;
        let t = unix();
        if let Some(c) = &mut counter
            && t as u64 / 60 != minute
        {
            minute = t as u64 / 60;
            node.publish(proto::Decoded {
                time: t,
                kind: "presence".into(),
                data: c.minute_report(t as u64),
            });
        }
        for e in events {
            if let (Some(c), Event::Plugin(p)) = (&mut counter, &e) {
                c.observe(t as u64, &p.kind, &p.payload);
            }
            if let Event::Plugin(p) = &e {
                feed.send(&p.kind, &p.payload);
            }
            match e {
                Event::Error(m) => return Err(m),
                Event::Plugin(p)
                    if p.kind == "aircraft" && p.payload["gone"] != true && {
                        let id = p.payload["icao"].to_string();
                        let recent = heard
                            .get(&id)
                            .is_some_and(|t| t.elapsed() < Duration::from_secs(10));
                        if !recent {
                            heard.retain(|_, t| t.elapsed() < Duration::from_secs(60));
                            heard.insert(id, now);
                        }
                        recent
                    } => {}
                Event::Plugin(p) if proto::is_message(&p.kind) => node.publish(proto::Decoded {
                    time: t,
                    kind: p.kind,
                    data: p.payload,
                }),
                _ => {}
            }
        }
    }
}

/// A client following the node's decoders: what they found lately, then each new message as it comes.
fn serve_feed(node: &Node, mut s: TcpStream) -> Result<(), String> {
    if node.feeds.is_empty() {
        let no = Reply {
            ok: false,
            error: Some("no decoders run on this node".into()),
            state: None,
        };
        return proto::write_json(&mut s, proto::REPLY, &no).map_err(|e| e.to_string());
    }
    let (tx, rx) = mpsc::sync_channel(256);
    let recent = {
        let mut f = node.feed.lock().unwrap();
        f.clients.push(tx);
        f.recent.clone()
    };
    let ok = Reply {
        ok: true,
        error: None,
        state: None,
    };
    proto::write_json(&mut s, proto::REPLY, &ok).map_err(|e| e.to_string())?;
    for d in &recent {
        proto::write_json(&mut s, proto::EVENT, d).map_err(|e| e.to_string())?;
    }
    loop {
        let r = match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(d) => proto::write_json(&mut s, proto::EVENT, &d),
            // Keeps the link alive and tells the client the node is well.
            Err(RecvTimeoutError::Timeout) => {
                proto::write_json(&mut s, proto::STATUS, &status(0, 0.0))
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        r.map_err(|e| e.to_string())?;
    }
}

fn reply(out: &mpsc::SyncSender<(u8, Vec<u8>)>, r: &Reply) -> bool {
    out.send((proto::REPLY, serde_json::to_vec(r).expect("serializable")))
        .is_ok()
}

fn serve_client(node: &Node, mut s: TcpStream) -> Result<(), String> {
    let peer = s.peer_addr().map_err(|e| e.to_string())?;
    let handshake = Instant::now() + Duration::from_secs(10);
    s.set_nodelay(true).map_err(|e| e.to_string())?;
    // A stalled reader (a sleeping laptop) must not block the writer and keep the radio claimed.
    s.set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| e.to_string())?;
    let nonce = random_hex(16);
    let hello = Hello {
        version: proto::VERSION,
        node_id: node.node_id.clone(),
        name: node.name.clone(),
        devices: node.list(),
        nonce: nonce.clone(),
        feeds: node.feeds.clone(),
    };
    proto::write_json(&mut s, proto::HELLO, &hello).map_err(|e| e.to_string())?;
    // A client that only looks (device listing) hangs up here.
    let Ok((proto::AUTH, p)) = proto::read_frame_max(&mut Deadline(&s, handshake), 4096) else {
        return Ok(());
    };
    let auth: Auth = proto::parse(&p).map_err(|e| e.to_string())?;
    let refuse = |s: &mut TcpStream, why: &str| {
        let _ = proto::write_json(
            s,
            proto::REPLY,
            &Reply {
                ok: false,
                error: Some(why.into()),
                state: None,
            },
        );
        Err(why.to_string())
    };
    if !proto::same(&auth.mac, &proto::mac(&node.code, &nonce)) {
        return refuse(&mut s, "wrong pairing code");
    }
    if !private(peer.ip()) {
        eprintln!(
            "warning: {peer} is on the public internet. Samples are not encrypted: prefer Tailscale or WireGuard."
        );
    }
    if auth.device == proto::FEED {
        eprintln!("{peer} follows the decoders");
        return serve_feed(node, s);
    }
    let claim = {
        let mut busy = node.busy.lock().unwrap();
        let devices = node.devices();
        let pick = devices.into_iter().find(|d| {
            if auth.device.is_empty() {
                !busy.contains_key(&d.id)
            } else {
                d.id == auth.device
            }
        });
        let Some(info) = pick else {
            drop(busy);
            return refuse(&mut s, "that radio is not plugged in on the node");
        };
        if let Some(who) = busy.get(&info.id) {
            let who = who.clone();
            drop(busy);
            // Another client streams it: listen along. rtl_tcp and the node's decoders keep theirs.
            if node.streams.lock().unwrap().contains_key(&info.id) {
                eprintln!("{peer} listens along to {}", info.label);
                return listen_along(node, &info.id, s, &who);
            }
            return refuse(&mut s, &format!("busy: used by {who}"));
        }
        busy.insert(info.id.clone(), peer.to_string());
        (Claim(node, info.id.clone()), info)
    };
    let (_guard, info) = claim;
    let dev = match node.open(&info) {
        Ok(d) => d,
        Err(e) => return refuse(&mut s, &e),
    };
    eprintln!("{peer} opened {}", info.label);
    node.streams.lock().unwrap().insert(info.id.clone(), Vec::new());
    let r = stream(node, dev, s, auth.udp_port.map(|p| SocketAddr::new(peer.ip(), p)));
    eprintln!(
        "{peer} closed {} ({})",
        info.label,
        r.as_ref().err().map_or("left", String::as_str)
    );
    r
}

/// A second client on a radio someone else tunes: the same IQ, state and status as theirs; its own
/// commands are refused. Ends when either of them leaves.
fn listen_along(node: &Node, id: &str, s: TcpStream, owner: &str) -> Result<(), String> {
    let (out, out_rx) = mpsc::sync_channel::<(u8, Vec<u8>)>(32);
    let mut w = BufWriter::with_capacity(1 << 16, s.try_clone().map_err(|e| e.to_string())?);
    // Ends when a write fails (this client left, or the socket was shut) or the owner is gone.
    std::thread::spawn(move || {
        for (kind, p) in out_rx {
            if proto::write_frame(&mut w, kind, &p).and_then(|_| w.flush()).is_err() {
                return;
            }
        }
    });
    let sock = s.try_clone().map_err(|e| e.to_string())?;
    match node.streams.lock().unwrap().get_mut(id) {
        Some(list) => list.push(Listener { out: out.clone(), sock, fresh: true }),
        None => return Err("the radio was closed meanwhile".into()),
    }
    let why = format!("listening along: {owner} tunes this radio");
    let mut r = s;
    r.set_read_timeout(None).map_err(|e| e.to_string())?;
    while let Ok((proto::CMD, _)) = proto::read_frame(&mut r) {
        let no = Reply { ok: false, error: Some(why.clone()), state: None };
        if out.send((proto::REPLY, serde_json::to_vec(&no).expect("serializable"))).is_err() {
            break;
        }
    }
    _ = r.shutdown(std::net::Shutdown::Both);
    Ok(())
}

/// The device side of one connection: commands in, IQ and status out. The device is read on this
/// thread and never waits for the network: when the link is slower than the radio, blocks are
/// dropped and counted (the client sees the sequence gap). With `udp` the samples go there as
/// datagrams instead, numbered by sample so the client can fill what is lost.
fn stream(node: &Node, mut dev: Box<dyn Device>, s: TcpStream, udp: Option<SocketAddr>) -> Result<(), String> {
    let id = dev.info().id.clone();
    let native = Some(dev.sample_rates())
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| vec![dev.sample_rate()]);
    let rates = proto::offered_rates(&native, node.max_rate);
    let rates_mbps = rates
        .iter()
        .map(|r| {
            proto::plan_rate(&native, node.max_rate, *r)
                .map_or(0.0, |(_, f)| proto::mbps(*r, Format::for_decimation(f)))
        })
        .collect();
    if !rates.iter().any(|r| (r - dev.sample_rate()).abs() < 1.0)
        && let Some(top) = native
            .iter()
            .copied()
            .filter(|r| rates.contains(r))
            .reduce(f64::max)
    {
        dev.set_sample_rate(top).map_err(|e| e.to_string())?;
    }
    let mut factor = 1usize;
    let mut decim = sdr_dsp::Decimator::new(1);
    let mut generation = 0u32;
    let state = |dev: &dyn Device, factor: usize, generation: u32| State {
        info: dev.info().clone(),
        freq: dev.frequency(),
        rate: dev.sample_rate() / factor as f64,
        rates: rates.clone(),
        rates_mbps: Vec::clone(&rates_mbps),
        settings: dev.settings(),
        generation,
    };

    let sent = Arc::new(AtomicU64::new(0));
    // Non-blocking: a full send buffer drops the datagram rather than stall the radio.
    let udp = match udp {
        Some(to) => {
            let u = UdpSocket::bind(SocketAddr::new(s.local_addr().map_err(|e| e.to_string())?.ip(), 0)).map_err(|e| e.to_string())?;
            u.set_nonblocking(true).map_err(|e| e.to_string())?;
            Some((u, to))
        }
        None => None,
    };
    let (mut sample_no, mut dgram) = (0u64, Vec::new());
    let (out, out_rx) = mpsc::sync_channel::<(u8, Vec<u8>)>(32);
    let mut w = BufWriter::with_capacity(1 << 16, s.try_clone().map_err(|e| e.to_string())?);
    let counter = sent.clone();
    let writer = std::thread::spawn(move || {
        for (kind, p) in out_rx {
            if proto::write_frame(&mut w, kind, &p)
                .and_then(|_| w.flush())
                .is_err()
            {
                return;
            }
            counter.fetch_add(p.len() as u64 + 5, Ordering::Relaxed);
        }
    });
    let (cmd_tx, cmds) = mpsc::channel();
    let closer = s.try_clone().map_err(|e| e.to_string())?;
    let mut r = s;
    r.set_read_timeout(None).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        while let Ok((proto::CMD, p)) = proto::read_frame(&mut r) {
            let Ok(c) = proto::parse::<Cmd>(&p) else {
                return;
            };
            if cmd_tx.send(c).is_err() {
                return;
            }
        }
    });

    if !reply(
        &out,
        &Reply {
            ok: true,
            error: None,
            state: Some(state(&*dev, factor, generation)),
        },
    ) {
        return Err("client left".into());
    }
    let (mut buf, mut narrow, mut payload) = (Vec::new(), Vec::new(), Vec::new());
    let (mut seq, mut dropped) = (0u64, 0u64);
    let mut last_status = (Instant::now(), 0u64);
    // Radios deliver in real time by themselves; the demo radio and files would flood the link.
    let mut pace = (Instant::now(), 0.0f64);
    loop {
        match cmds.try_recv() {
            Ok(cmd) => {
                let res = match cmd {
                    Cmd::SetFrequency { hz } => dev.set_frequency(hz).map_err(|e| e.to_string()),
                    Cmd::SetRate { hz } => match proto::plan_rate(&native, node.max_rate, hz) {
                        Some((dr, f)) => {
                            let r = if (dev.sample_rate() - dr).abs() < 1.0 {
                                Ok(())
                            } else {
                                dev.set_sample_rate(dr).map_err(|e| e.to_string())
                            };
                            if r.is_ok() {
                                factor = f;
                                decim = sdr_dsp::Decimator::new(f);
                            }
                            r
                        }
                        None => Err(format!("{hz} S/s is not offered by this node")),
                    },
                    Cmd::SetSettings { settings } => {
                        dev.set_settings(settings).map_err(|e| e.to_string())
                    }
                };
                generation += 1;
                let r = Reply {
                    ok: res.is_ok(),
                    error: res.err(),
                    state: Some(state(&*dev, factor, generation)),
                };
                let now = Reply { ok: true, error: None, state: r.state.clone() };
                node.fan_out(&id, proto::REPLY, &serde_json::to_vec(&now).expect("serializable"), || state(&*dev, factor, generation));
                if !reply(&out, &r) {
                    break;
                }
                continue;
            }
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => {}
        }
        // ~20 ms per block keeps commands snappy.
        buf.resize(
            (dev.sample_rate() / 50.0).max(1024.0) as usize,
            Complex32::default(),
        );
        let n = dev.read(&mut buf).map_err(|e| e.to_string())?;
        pace.1 += n as f64 / dev.sample_rate();
        let ahead = pace.1 - pace.0.elapsed().as_secs_f64();
        if ahead > 0.02 {
            std::thread::sleep(Duration::from_secs_f64(ahead));
        } else if ahead < -1.0 {
            // Fell far behind (a stall): start counting afresh instead of racing to catch up.
            pace = (Instant::now(), 0.0);
        }
        let samples = if factor > 1 {
            narrow.clear();
            decim.process(&buf[..n], &mut narrow);
            &narrow[..]
        } else {
            &buf[..n]
        };
        proto::encode_iq(
            generation,
            seq,
            Format::for_decimation(factor),
            samples,
            &mut payload,
        );
        seq += 1;
        node.fan_out(&id, proto::IQ, &payload, || state(&*dev, factor, generation));
        if let Some((u, to)) = &udp {
            let format = Format::for_decimation(factor);
            for c in samples.chunks((proto::DATAGRAM - 13) / format.bytes()) {
                proto::encode_iq(generation, sample_no, format, c, &mut dgram);
                sample_no += c.len() as u64;
                match u.send_to(&dgram, to) {
                    Ok(n) => _ = sent.fetch_add(n as u64, Ordering::Relaxed),
                    Err(_) => dropped += 1,
                }
            }
        } else {
            match out.try_send((proto::IQ, std::mem::take(&mut payload))) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => dropped += 1,
                Err(TrySendError::Disconnected(_)) => break,
            }
        }
        if last_status.0.elapsed() >= Duration::from_secs(2) {
            let total = sent.load(Ordering::Relaxed);
            let secs = last_status.0.elapsed().as_secs_f64();
            let st = status(
                dropped,
                ((total - last_status.1) as f64 * 8.0 / secs / 1e6) as f32,
            );
            last_status = (Instant::now(), total);
            let st = serde_json::to_vec(&st).expect("serializable");
            node.fan_out(&id, proto::STATUS, &st, || state(&*dev, factor, generation));
            // A full queue skips this status rather than wait on a stalled client.
            if let Err(TrySendError::Disconnected(_)) = out.try_send((proto::STATUS, st)) {
                break;
            }
        }
    }
    drop(out);
    let _ = writer.join();
    // Wakes the command reader, which would otherwise wait on a vanished peer forever.
    let _ = closer.shutdown(std::net::Shutdown::Both);
    Ok(())
}

/// Board health from Linux sysfs; fields stay empty elsewhere.
fn status(dropped: u64, mbps: f32) -> Status {
    let read = |p: &str| {
        std::fs::read_to_string(p)
            .ok()
            .map(|s| s.trim().to_string())
    };
    let temp_c = read("/sys/class/thermal/thermal_zone0/temp")
        .and_then(|s| s.parse::<f32>().ok())
        .map(|m| m / 1000.0);
    // Raspberry Pi firmware: bit 0 = under-voltage now, bit 16 = under-voltage since boot.
    let throttled = read("/sys/devices/platform/soc/soc:firmware/get_throttled")
        .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0);
    Status {
        temp_c,
        under_voltage: throttled & 1 != 0,
        under_voltage_seen: throttled & (1 << 16) != 0,
        dropped,
        mbps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_plugin_api::DevicePlugin;

    #[test]
    fn handshake_has_a_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut slow = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (s, _) = listener.accept().unwrap();
        let start = Instant::now();
        let trickle = std::thread::spawn(move || {
            // One byte every 100 ms: each read is quick, but the 5-byte header takes 400 ms.
            for _ in 0..20 {
                if slow.write_all(&[0]).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        assert!(proto::read_frame_max(&mut Deadline(&s, start + Duration::from_millis(300)), 4096).is_err());
        assert!(start.elapsed() < Duration::from_secs(1));
        drop(s);
        trickle.join().unwrap();
    }

    #[test]
    fn private_addresses() {
        for ip in [
            "192.168.1.9",
            "10.0.0.1",
            "100.101.102.103",
            "127.0.0.1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "::ffff:192.168.0.2",
        ] {
            assert!(private(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "100.128.0.1", "2001:db8::1"] {
            assert!(!private(ip.parse().unwrap()), "{ip}");
        }
    }

    fn node(id: &str, name: &str, code: &str, feeds: &[&str]) -> Arc<Node> {
        let mut registry = Registry::default();
        sdr_dev_demo::register(&mut registry);
        Arc::new(Node {
            registry,
            node_id: id.into(),
            name: name.into(),
            code: code.into(),
            max_rate: None,
            busy: Mutex::new(BTreeMap::new()),
            feeds: feeds.iter().map(|f| f.to_string()).collect(),
            feed: Mutex::default(),
            streams: Mutex::default(),
            beat: AtomicU64::new(unix_now()),
        })
    }

    fn start(code: &str) -> SocketAddr {
        serve(node("n1", "Test Pi", code, &[]))
    }

    fn serve(node: Arc<Node>) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let node = node.clone();
                std::thread::spawn(move || serve_client(&node, s));
            }
        });
        addr
    }

    fn open(addr: SocketAddr) -> sdr_core::Result<Box<dyn Device>> {
        sdr_dev_node::NodePlugin.open(&DeviceInfo {
            driver: "node".into(),
            id: format!("node://{addr}/demo"),
            label: String::new(),
        })
    }

    /// The whole path: pairing, tuning, node-side decimation and samples arriving, over loopback.
    #[test]
    fn client_streams_from_node() {
        let addr = start("AAAA-BBBB");
        let err = open(addr).err().expect("unpaired").to_string();
        assert_eq!(
            sdr_dev_node::pairing_request(&err),
            Some(("n1".into(), "Test Pi".into(), false))
        );
        sdr_dev_node::set_key("n1", "wrong");
        let err = open(addr).err().expect("wrong code").to_string();
        assert_eq!(sdr_dev_node::pairing_request(&err).map(|p| p.2), Some(true));
        sdr_dev_node::set_key("n1", "aaaabbbb");
        let mut dev = open(addr).expect("paired");
        assert!(dev.info().label.starts_with("Test Pi · "));
        // A second client listens along: the same samples, but it cannot tune.
        let mut along = open(addr).expect("listens along");
        assert!(along.set_frequency(90e6).unwrap_err().to_string().contains("listening along"));

        dev.set_sample_rate(300_000.0).unwrap();
        assert_eq!(dev.sample_rate(), 300_000.0);
        dev.set_frequency(100.0e6).unwrap();
        let mut buf = vec![Complex32::default(); 30_000];
        let mut got = 0;
        let t = Instant::now();
        while got < buf.len() && t.elapsed() < Duration::from_secs(10) {
            got += dev.read(&mut buf[got..]).unwrap();
        }
        assert_eq!(got, buf.len());
        let power = buf.iter().map(|s| s.norm_sqr()).sum::<f32>() / buf.len() as f32;
        assert!(power > 1e-5, "silent: {power}");
        // The listener follows the owner's tuning and gets samples too.
        let mut got = 0;
        let t = Instant::now();
        while (got < buf.len() || along.sample_rate() != 300_000.0) && t.elapsed() < Duration::from_secs(10) {
            let at = got.min(buf.len() - 1);
            got += along.read(&mut buf[at..]).unwrap();
        }
        assert_eq!((along.frequency(), along.sample_rate()), (100.0e6, 300_000.0));
        assert!(got >= buf.len());
        let id = dev.info().id.clone();
        assert!(
            sdr_dev_node::health(&id).is_some_and(|h| h.connected && h.mbps(300_000.0).is_some())
        );
        drop(along);
        drop(dev);
        // Released: it can be opened again.
        std::thread::sleep(Duration::from_millis(300));
        assert!(open(addr).is_ok());
    }

    #[test]
    fn setup_file_becomes_options() {
        let text = "# Roof Pi\nname = \"Roof Pi\"\nmax_rate=1.2M\ndecode = adsb@1090M\ndecode = ism@1089M\npresence = yes\ndemo = no\n\n";
        let a = setup_args(text).unwrap();
        assert_eq!(a, ["--name", "Roof Pi", "--max-rate", "1.2M", "--decode", "adsb@1090M", "--decode", "ism@1089M", "--presence"]);
        // The command line, after the file's options, wins.
        let argv = std::iter::once("rustsdr-node".to_string()).chain(a).chain(["--name".into(), "Attic".into()]);
        let args = Args::try_parse_from(argv).unwrap();
        assert_eq!((args.name.as_deref(), args.max_rate, args.decode.len(), args.presence), (Some("Attic"), Some(1.2e6), 2, true));
        assert!(setup_args("wifi_password = x").unwrap_err().contains("line 1: unknown setting"));
        assert!(setup_args("\nport =").unwrap_err().contains("line 2: port needs a value"));
        assert!(setup_args("demo = maybe").unwrap_err().contains("yes or no"));
        assert!(Args::try_parse_from(["rustsdr-node", "--port", "seventy"]).is_err());
    }

    #[test]
    fn watchdog_needs_a_live_node() {
        let n = node("n3", "Pi", "EEEE-FFFF", &[]);
        assert!(n.alive(unix_now() + 1000), "no decoders: only the locks count");
        let n = node("n4", "Pi", "EEEE-FFFF", &["adsb @ 1090.000 MHz"]);
        assert!(n.alive(unix_now()));
        assert!(!n.alive(unix_now() + 121), "decoders stuck for two minutes");
        #[cfg(unix)]
        {
            let path = std::env::temp_dir().join(format!("rustsdr-notify-{}", std::process::id()));
            _ = std::fs::remove_file(&path);
            let sock = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
            notify_to(&path.to_string_lossy(), "WATCHDOG=1");
            let mut b = [0u8; 32];
            let n = sock.recv(&mut b).unwrap();
            assert_eq!(&b[..n], b"WATCHDOG=1");
            _ = std::fs::remove_file(&path);
        }
    }

    /// The node over WebSocket: upgrade, HELLO, pairing and IQ, through the bridge to the TCP port.
    #[test]
    fn websocket_clients_reach_the_node() {
        let addr = serve(node("n5", "WS Pi", "GGGG-HHHH", &[]));
        let ws = TcpListener::bind("127.0.0.1:0").unwrap();
        let ws_addr = ws.local_addr().unwrap();
        std::thread::spawn(move || ws_bridge(ws, addr));
        let mut s = TcpStream::connect(ws_addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        sdr_dev_node::ws::connect(&mut s, &ws_addr.to_string()).unwrap();
        let (mut r, mut w) = (sdr_dev_node::ws::Reader::new(&s), sdr_dev_node::ws::Writer::new(&s, true));
        let (kind, p) = proto::read_frame(&mut r).unwrap();
        let hello: Hello = proto::parse(&p).unwrap();
        assert_eq!((kind, hello.name.as_str()), (proto::HELLO, "WS Pi"));
        let auth = Auth { mac: proto::mac("GGGGHHHH", &hello.nonce), device: String::new(), udp_port: None };
        proto::write_json(&mut w, proto::AUTH, &auth).unwrap();
        let (kind, p) = proto::read_frame(&mut r).unwrap();
        let reply: Reply = proto::parse(&p).unwrap();
        assert!(kind == proto::REPLY && reply.ok, "{:?}", reply.error);
        let iq = (0..20).map(|_| proto::read_frame(&mut r).unwrap()).find(|f| f.0 == proto::IQ).expect("IQ over the WebSocket");
        let mut out = Vec::new();
        assert!(proto::decode_iq(&iq.1, &mut out).is_some() && !out.is_empty());
        // A plain HTTP request is refused.
        let mut plain = TcpStream::connect(ws_addr).unwrap();
        plain.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut head = [0u8; 12];
        plain.read_exact(&mut head).unwrap();
        assert_eq!(&head, b"HTTP/1.1 400");
    }

    /// Samples as UDP datagrams beside the TCP connection: tuned over TCP, streaming over UDP with
    /// nothing lost on loopback, and the radio freed when the client leaves.
    #[test]
    fn app_takes_samples_over_udp() {
        let addr = serve(node("n7", "Shed Pi", "LLLL-MMMM", &[]));
        sdr_dev_node::set_key("n7", "llllmmmm");
        let id = format!("node://udp://{addr}/demo");
        let mut dev = sdr_dev_node::NodePlugin.open(&DeviceInfo { driver: "node".into(), id: id.clone(), label: String::new() }).expect("opens over UDP");
        dev.set_sample_rate(300_000.0).unwrap();
        dev.set_frequency(102.0e6).unwrap();
        let mut buf = vec![Complex32::default(); 30_000];
        let (mut got, t) = (0, Instant::now());
        while got < buf.len() && t.elapsed() < Duration::from_secs(10) {
            got += dev.read(&mut buf[got..]).unwrap();
        }
        assert_eq!(got, buf.len());
        assert!(buf.iter().map(|s| s.norm_sqr()).sum::<f32>() > 1e-3, "silent");
        let h = sdr_dev_node::health(&dev.info().id).unwrap();
        assert!(h.connected && h.lost_samples == 0 && h.warning().is_none(), "{h:?}");
        drop(dev);
        std::thread::sleep(Duration::from_millis(300));
        assert!(open(addr).is_ok(), "released");
    }

    /// The app's own client through the WebSocket bridge: listed, paired, tuned and streaming.
    #[test]
    fn app_opens_a_node_over_its_websocket_port() {
        let addr = serve(node("n6", "Attic Pi", "JJJJ-KKKK", &[]));
        let ws = TcpListener::bind("127.0.0.1:0").unwrap();
        let ws_addr = ws.local_addr().unwrap();
        std::thread::spawn(move || ws_bridge(ws, addr));
        sdr_dev_node::set_key("n6", "jjjjkkkk");
        sdr_dev_node::remember(&format!("ws://{ws_addr}"));
        let id = format!("node://ws://{ws_addr}/demo");
        assert!(sdr_dev_node::NodePlugin.enumerate().iter().any(|d| d.id == id && d.label.starts_with("Attic Pi · ")));
        let mut dev = sdr_dev_node::NodePlugin.open(&DeviceInfo { driver: "node".into(), id: id.clone(), label: String::new() }).expect("opens over WebSocket");
        assert_eq!(dev.info().id, id);
        dev.set_frequency(101.0e6).unwrap();
        assert_eq!(dev.frequency(), 101.0e6);
        let mut buf = vec![Complex32::default(); 10_000];
        let (mut got, t) = (0, Instant::now());
        while got < buf.len() && t.elapsed() < Duration::from_secs(10) {
            got += dev.read(&mut buf[got..]).unwrap();
        }
        assert_eq!(got, buf.len());
    }

    /// Decoders on the node, and a paired app that finds the node following what they decode.
    #[test]
    fn app_follows_decoders_on_the_node() {
        let node = node("n2", "Roof Pi", "CCCC-DDDD", &["adsb @ 1090.000 MHz"]);
        let demo = node
            .devices()
            .into_iter()
            .find(|d| d.driver == "demo")
            .unwrap();
        start_decoders(&node, demo, vec![("adsb".into(), 1090e6)], true, false, Default::default());
        let addr = serve(node).to_string();
        sdr_dev_node::set_key("n2", "ccccdddd");
        sdr_dev_node::remember(&addr);
        let listed = sdr_dev_node::NodePlugin.enumerate();
        assert!(
            listed
                .iter()
                .any(|d| d.label == "Roof Pi · Demo radio (in use)"),
            "{listed:?}"
        );
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(20)
            && !sdr_dev_node::decoded()
                .iter()
                .any(|(n, d)| n == "Roof Pi" && d.kind == "aircraft")
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        let got = sdr_dev_node::decoded();
        assert!(
            got.iter()
                .any(|(n, d)| n == "Roof Pi" && d.kind == "aircraft"),
            "{got:?}"
        );
    }
}
