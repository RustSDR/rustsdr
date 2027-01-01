//! `rustsdr serve`: a web receiver. The engine runs on its own thread; browsers connect over a
//! WebSocket that carries JSON events, binary spectrum frames and binary PCM audio, and sends back
//! `Command`s (filtered: remote users can tune and listen, not open devices or files).

use crate::source::{self, InteropArgs, RadioArgs, SourceArgs};
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use sdr_ch_radio::presets::{self, Entry};
use sdr_core::{Command, Event};
use sdr_dev_file::FileDevices;
use sdr_session::{Engine, Session};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

const PAGE: &str = include_str!("../web/index.html");
const OPENAPI: &str = include_str!("../web/openapi.json");
const API_PAGE: &str = include_str!("../web/api.html");
/// Spectrum frames sent to browsers: at most this many bins (max-pooled) and frames per second.
const NET_BINS: usize = 1024;
const NET_FPS: f64 = 15.0;
/// Audio is sent in 50 ms chunks at the channel audio rate, IMA ADPCM coded (4 bits a sample,
/// ~192 kbit/s per listener).
const AUDIO_CHUNK: usize = sdr_ch_radio::AUDIO_RATE as usize / 20;
const MAX_CHANNELS: usize = 8;
/// Most channels a PUT /channels list may hold, and the longest name, group or note.
const MAX_LIST: usize = 10_000;
const MAX_TEXT: usize = 200;

#[derive(clap::Args, Clone)]
pub struct WebArgs {
    /// Address to listen on. Use 0.0.0.0:8073 to allow other machines (then a token is required).
    #[arg(long, default_value = "127.0.0.1:8073")]
    pub listen: SocketAddr,
    /// Password token for browsers and `rustsdr remote`. Generated if listening beyond this machine.
    #[arg(long, env = "RUSTSDR_TOKEN")]
    pub token: Option<String>,
    /// Listeners may only listen: no tuning or settings changes.
    #[arg(long)]
    pub read_only: bool,
    /// Your own presets (JSON Lines, as the app's preset lists) shown to browsers with the built-in ones.
    #[arg(long, value_name = "FILE", alias = "channels")]
    pub presets: Option<std::path::PathBuf>,
    /// Let browsers that may tune replace that list (PUT /channels).
    #[arg(long, requires = "presets", alias = "edit-channels")]
    pub edit_presets: bool,
    /// Serve HTTPS with a self-signed certificate, made on the first start and kept in the settings folder.
    #[arg(long)]
    pub tls: bool,
    /// Serve HTTPS with your own certificate instead (PEM, the chain from your certificate up).
    #[arg(long, value_name = "FILE", requires = "tls_key")]
    pub tls_cert: Option<std::path::PathBuf>,
    /// The private key (PEM) for --tls-cert.
    #[arg(long, value_name = "FILE", requires = "tls_cert")]
    pub tls_key: Option<std::path::PathBuf>,
    /// Map tiles for the aircraft map, as https://tiles.example/{z}/{x}/{y}.png. Every listener's
    /// browser fetches them from there. None by default: the map is a plain grid.
    #[arg(long, value_name = "URL", value_parser = tile_url)]
    pub map_tiles: Option<String>,
    /// A downloaded cell export (OpenCelliD CSV) to place a GSM tracker's pings. Enables
    /// POST /api/ping (your tracker reports its serving cell) and GET /api/track.gpx. The export is
    /// yours to download; it is never bundled.
    #[arg(long, value_name = "FILE")]
    pub cells: Option<std::path::PathBuf>,
    /// Publish to an MQTT broker (host or host:port): each GSM-tracker ping (with --cells) on
    /// rustsdr/tracker, and the GNSS interference cells of each closed hour and day on
    /// rustsdr/interference.
    #[arg(long, value_name = "BROKER")]
    pub mqtt: Option<String>,
    /// MQTT username, if the broker needs one.
    #[arg(long, value_name = "USER", requires = "mqtt")]
    pub mqtt_user: Option<String>,
    /// MQTT password, if the broker needs one.
    #[arg(long, value_name = "PASS", requires = "mqtt")]
    pub mqtt_pass: Option<String>,
    /// Reverse API: POST each change (tuning, receivers, decoder messages; no meters) as JSON to this
    /// URL, the same JSON the WebSocket carries. Nothing is sent without it.
    #[arg(long, value_name = "URL", value_parser = crate::reverse::url)]
    pub reverse_api: Option<String>,
    /// Send only these to the reverse API: event names (FrequencyChanged, ChannelSettings, …) or
    /// decoder kinds (ism, aprs, …), comma-separated.
    #[arg(long, value_name = "LIST", value_delimiter = ',', requires = "reverse_api")]
    pub reverse_api_events: Vec<String>,
    /// Days of GNSS interference cells (from --decode adsb, ais or gnss) kept in the settings folder
    /// for GET /api/interference; 0 keeps only the open hour and day in memory.
    #[arg(long, value_name = "DAYS", default_value_t = 30)]
    pub interference_days: u32,
}

/// A slippy-map tile URL template: http(s), with {z}, {x} and {y}, and nothing that could break out of a URL.
fn tile_url(s: &str) -> Result<String, String> {
    let ok = (s.starts_with("https://") || s.starts_with("http://")) && ["{z}", "{x}", "{y}"].iter().all(|p| s.contains(p)) && !s.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>' | '\\'));
    if ok { Ok(s.to_string()) } else { Err("give a URL such as https://tiles.example/{z}/{x}/{y}.png".into()) }
}

/// What a newly connected browser needs to draw the current state.
#[derive(Default)]
struct Snapshot {
    device: Option<Value>,
    caps: Option<Value>,
    frequency: f64,
    rate: f64,
    running: bool,
    channels: BTreeMap<u32, (String, f64, Value)>,
}

impl Snapshot {
    fn update(&mut self, e: &Event) {
        match e {
            Event::DeviceOpened(d) => self.device = serde_json::to_value(d).ok(),
            Event::DeviceCaps { .. } => self.caps = serde_json::to_value(e).ok(),
            Event::FrequencyChanged { hz } => self.frequency = *hz,
            Event::SampleRateChanged { hz } => self.rate = *hz,
            Event::Running(on) => self.running = *on,
            Event::ChannelAdded { id, plugin, offset_hz, settings } => _ = self.channels.insert(*id, (plugin.clone(), *offset_hz, settings.clone())),
            Event::ChannelOffset { id, offset_hz } => _ = self.channels.get_mut(id).map(|c| c.1 = *offset_hz),
            Event::ChannelSettings { id, settings } => _ = self.channels.get_mut(id).map(|c| c.2 = settings.clone()),
            Event::ChannelRemoved { id } => _ = self.channels.remove(id),
            _ => {}
        }
    }

    /// The events that rebuild this state, in order.
    fn replay(&self) -> Vec<Value> {
        let mut out = Vec::new();
        if let Some(d) = &self.device {
            out.push(json!({ "DeviceOpened": d }));
        }
        out.extend(self.caps.clone());
        out.push(json!({ "SampleRateChanged": { "hz": self.rate } }));
        out.push(json!({ "FrequencyChanged": { "hz": self.frequency } }));
        out.push(json!({ "Running": self.running }));
        for (id, (plugin, offset_hz, settings)) in &self.channels {
            out.push(json!({ "ChannelAdded": { "id": id, "plugin": plugin, "offset_hz": offset_hz, "settings": settings } }));
        }
        out
    }
}

#[derive(Clone)]
struct App {
    commands: Arc<Mutex<mpsc::Sender<Command>>>,
    out: broadcast::Sender<Message>,
    /// Receivers' IQ frames ([`iq_frame`]) for /api/iq; nothing is made while no one listens.
    iq: broadcast::Sender<Message>,
    snapshot: Arc<Mutex<Snapshot>>,
    token: Option<Arc<str>>,
    read_only: bool,
    channels: Option<Arc<std::path::Path>>,
    edit_channels: bool,
    map_tiles: Option<Arc<str>>,
    /// GSM tracker: the downloaded cell export and the track built from pings (when --cells is given).
    tracker: Option<Arc<Tracker>>,
    /// Where each tracker ping is also forwarded, when --mqtt is given.
    mqtt: Option<Arc<sdr_mqtt::Link>>,
    /// GNSS interference detectors and cells, fed from the decoders (GET /api/interference).
    interference: Arc<Mutex<crate::interference::Interference>>,
}

/// A GSM tracker's cell export and the path built from its reported serving cells.
struct Tracker {
    cells: sdr_session::cell_track::Cells,
    track: Mutex<sdr_session::cell_track::Track>,
}

pub async fn serve(src: SourceArgs, radio: RadioArgs, interop: InteropArgs, args: WebArgs, stop: Arc<AtomicBool>) -> Result<(), String> {
    let token = match args.token.clone() {
        Some(t) if t.len() < 12 => return Err("the token must be at least 12 characters".into()),
        Some(t) => Some(t),
        None if !args.listen.ip().is_loopback() => Some(random_token()?),
        None => None,
    };
    // Before the radio starts: a bad certificate stops here.
    let tls = match (&args.tls_cert, &args.tls_key) {
        (Some(cert), Some(key)) => Some((crate::tls::server_config(cert, key)?, cert.clone())),
        _ if args.tls => {
            let dir = sdr_core::config_dir(None).ok_or("no settings folder for the certificate: give --tls-cert and --tls-key")?.join("tls");
            let (cert, key) = crate::tls::self_signed(&dir)?;
            Some((crate::tls::server_config(&cert, &key)?, cert))
        }
        _ => None,
    };
    let mut session = Session::new(source::registry(FileDevices::default()));
    // Off-centre by default so the station is clear of the receiver's DC spike.
    let mut radio = radio;
    let demo = src.device == "demo";
    radio.offset = radio.offset.or(Some(if demo { 200e3 } else { 0.0 }));
    let opened = source::open(&mut session, &src, Some(&radio))?;
    session.handle(Command::SetFftSize(2048));

    let (out, _) = broadcast::channel::<Message>(256);
    let (iq, _) = broadcast::channel::<Message>(64);
    let snapshot = Arc::new(Mutex::new(Snapshot::default()));
    for e in &opened {
        snapshot.lock().unwrap().update(e);
    }
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let rigctl = interop.start_rigctl(&opened, cmd_tx.clone())?;
    let rig = rigctl.as_ref().map(|(rig, _)| rig.clone());
    let feed = interop.start_feed()?;
    let mqtt = match &args.mqtt {
        Some(broker) => {
            let conn = sdr_mqtt::Conn { broker, user: args.mqtt_user.as_deref().unwrap_or(""), password: args.mqtt_pass.as_deref().unwrap_or(""), tls: None };
            let link = sdr_mqtt::Link::start(conn, "rustsdr-web", "rustsdr/web/status", vec![], || {}).map_err(|e| format!("MQTT: {e}"))?;
            eprintln!("MQTT: publishing to {broker} (rustsdr/interference{})", if args.cells.is_some() { ", rustsdr/tracker" } else { "" });
            Some(Arc::new(link))
        }
        None => None,
    };
    let dir = sdr_core::config_dir(None).filter(|_| args.interference_days > 0).map(|d| d.join("serve-interference"));
    let interference = Arc::new(Mutex::new(crate::interference::Interference::new(dir, args.interference_days)));
    let (gi, gi_mqtt) = (interference.clone(), mqtt.clone());
    let reverse = match &args.reverse_api {
        Some(url) => {
            eprintln!("Reverse API: changes are POSTed to {url}");
            Some(crate::reverse::Reverse::start(url.clone(), args.reverse_api_events.clone())?)
        }
        None => None,
    };
    let tick = move |e: &Event| {
        if let Some(r) = &reverse {
            r.send(e);
        }
        if let Some(rig) = &rig {
            rig.lock().unwrap().update(e);
        }
        if let Event::Plugin(p) = e {
            feed.send(&p.kind, &p.payload);
            let mut gi = gi.lock().unwrap();
            let closed = gi.on_event(&p.kind, &p.payload, now_secs());
            if let Some(link) = gi_mqtt.as_ref().filter(|_| !closed.is_empty()) {
                let payload = crate::interference::geojson(&closed, &gi.active()).to_string();
                link.send(vec![sdr_mqtt::ha::Msg { topic: "rustsdr/interference".into(), payload, retain: false }]);
            }
        }
    };
    let mut engine = Engine::from_session(session);
    // Browsers get each receiver's own audio (taps); the mix only feeds `--udp`.
    engine.set_audio(interop.with_udp(Box::new(|_| {}))?);
    spawn_engine(engine, cmd_rx, out.clone(), iq.clone(), snapshot.clone(), tick, stop.clone());

    let tracker = match &args.cells {
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read cell export {}: {e}", path.display()))?;
            let cells = sdr_session::cell_track::Cells::load_csv(&text);
            eprintln!("GSM tracker on: {} cells loaded from {}; POST /api/ping, GET /api/track.gpx", cells.len(), path.display());
            Some(Arc::new(Tracker { cells, track: Mutex::new(Default::default()) }))
        }
        None => None,
    };
    let app = App { commands: Arc::new(Mutex::new(cmd_tx)), out, iq, snapshot, token: token.clone().map(Into::into), read_only: args.read_only, channels: args.presets.map(Into::into), edit_channels: args.edit_presets, map_tiles: args.map_tiles.map(Into::into), tracker, mqtt, interference };
    let listener = tokio::net::TcpListener::bind(args.listen).await.map_err(|e| format!("cannot listen on {}: {e}", args.listen))?;
    let host = if args.listen.ip().is_unspecified() { "<this-machine>".to_string() } else { args.listen.ip().to_string() };
    let query = token.as_ref().map(|t| format!("/?token={t}")).unwrap_or_default();
    let scheme = if tls.is_some() { "https" } else { "http" };
    eprintln!("RustSDR web receiver on {scheme}://{host}:{}{query}", args.listen.port());
    eprintln!("API: {scheme}://{host}:{}/api/docs{}", args.listen.port(), query.trim_start_matches('/'));
    if token.is_some() {
        eprintln!("Share that link only with people you trust: it grants listening{}.", if args.read_only { "" } else { " and tuning" });
    }
    if let Some((_, cert)) = &tls {
        eprintln!("Certificate: {}. Browsers warn about a self-signed one once; `rustsdr remote --cert` with that file trusts exactly it.", cert.display());
    } else if token.is_some() {
        eprintln!("Plain HTTP is unencrypted. Add --tls for HTTPS, or use a VPN such as Tailscale/WireGuard.");
    }
    let stopped = async move {
        while !stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let served = match tls {
        Some((config, _)) => axum::serve(crate::tls::TlsListener::new(listener, config).map_err(|e| e.to_string())?, router(app)).with_graceful_shutdown(stopped).await,
        None => axum::serve(listener, router(app)).with_graceful_shutdown(stopped).await,
    };
    served.map_err(|e| e.to_string())?;
    drop(rigctl);
    Ok(())
}

/// Every route; /api/openapi.json documents them.
fn router(app: App) -> Router {
    Router::new()
        .route("/", get(page))
        .route("/ws", get(ws))
        .route("/api/state", get(state))
        .route("/api/command", post(command))
        .route("/api/spectrum", get(spectrum_ws))
        .route("/api/iq", get(iq_ws))
        .route("/api/openapi.json", get(openapi))
        .route("/api/docs", get(api_page))
        .route("/channels", get(get_channels).put(put_channels))
        .route("/api/ping", post(ping))
        .route("/api/track.gpx", get(track_gpx))
        .route("/api/track.json", get(track_json))
        .route("/api/track", get(track_page))
        .route("/api/interference", get(interference))
        .with_state(app)
}

fn random_token() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("no random source: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// IMA ADPCM (the public IMA/DVI algorithm): 4 bits a sample, a quarter of 16-bit PCM.
#[derive(Clone, Copy, Default)]
struct Adpcm {
    pred: i32,
    index: i32,
}

impl Adpcm {
    const STEPS: [i32; 89] = [
        7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552,
        1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
    ];
    const INDEX: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

    /// One 4-bit code → the next sample; the encoder runs it too, so both sides stay in step.
    fn decode(&mut self, code: u8) -> i16 {
        let step = Self::STEPS[self.index as usize];
        let mut d = step >> 3;
        if code & 4 != 0 {
            d += step;
        }
        if code & 2 != 0 {
            d += step >> 1;
        }
        if code & 1 != 0 {
            d += step >> 2;
        }
        self.pred = (if code & 8 != 0 { self.pred - d } else { self.pred + d }).clamp(-32768, 32767);
        self.index = (self.index + Self::INDEX[(code & 7) as usize]).clamp(0, 88);
        self.pred as i16
    }

    fn encode(&mut self, s: i16) -> u8 {
        let step = Self::STEPS[self.index as usize];
        let mut d = s as i32 - self.pred;
        let mut code = 0;
        if d < 0 {
            code = 8;
            d = -d;
        }
        for (bit, part) in [(4, step), (2, step >> 1), (1, step >> 2)] {
            if d >= part {
                code |= bit;
                d -= part;
            }
        }
        self.decode(code);
        code
    }
}

/// One 50 ms audio frame: [4][id u32][predictor i16][step index u8][codes, low nibble first].
/// Each frame starts from the state in its header, so a dropped frame spoils nothing after it.
fn adpcm_frame(id: u32, state: &mut Adpcm, samples: &[i16]) -> Vec<u8> {
    let mut f = vec![4];
    f.extend(id.to_le_bytes());
    f.extend((state.pred as i16).to_le_bytes());
    f.push(state.index as u8);
    f.extend(samples.chunks(2).map(|p| state.encode(p[0]) | p.get(1).map_or(0, |&b| state.encode(b)) << 4));
    f
}

/// One receiver's audio for browsers: 50 ms ADPCM frames ([`adpcm_frame`]), so each browser
/// mixes the receivers itself, with its own volume per receiver.
fn vfo_audio(audio_out: broadcast::Sender<Message>, id: u32) -> sdr_session::ChannelTap {
    let mut pcm: Vec<i16> = Vec::with_capacity(AUDIO_CHUNK);
    let mut state = Adpcm::default();
    Box::new(move |ch| {
        // No browser connected: nothing to encode.
        if audio_out.receiver_count() == 0 {
            pcm.clear();
            return;
        }
        // shortcut: browsers get mono (L+R)/2 to halve bandwidth; send stereo if users ask for it.
        let mono: Vec<f32> = if ch.stereo { ch.samples.as_chunks::<2>().0.iter().map(|[l, r]| (l + r) / 2.0).collect() } else { ch.samples };
        for s in mono {
            pcm.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
            if pcm.len() == AUDIO_CHUNK {
                // No listeners is fine: send fails and the chunk is dropped.
                let _ = audio_out.send(Message::Binary(adpcm_frame(id, &mut state, &pcm).into()));
                pcm.clear();
            }
        }
    })
}

/// One block of a receiver's IQ: [3][receiver id u32][block number u64][centre Hz f64][sample rate f64]
/// [I f32, Q f32…], little-endian. Block numbers count up per receiver, so a gap shows dropped blocks.
fn iq_frame(id: u32, seq: u64, hz: f64, rate: f64, block: &[sdr_core::Complex32]) -> Vec<u8> {
    let mut f = Vec::with_capacity(29 + block.len() * 8);
    f.push(3);
    f.extend(id.to_le_bytes());
    f.extend(seq.to_le_bytes());
    f.extend(hz.to_le_bytes());
    f.extend(rate.to_le_bytes());
    sdr_core::iq::encode(sdr_core::iq::IqFormat::Cf32, block, &mut f);
    f
}

/// One receiver's IQ for /api/iq clients.
fn vfo_iq(iq_out: broadcast::Sender<Message>, id: u32) -> sdr_session::IqTap {
    let mut seq = 0u64;
    Box::new(move |hz, rate, block| {
        seq += 1;
        if iq_out.receiver_count() > 0 {
            let _ = iq_out.send(Message::Binary(iq_frame(id, seq - 1, hz, rate, block).into()));
        }
    })
}

/// Runs the engine on its own thread, fanning events out to every browser (and `tick`: rigctl, ADS-B outputs).
fn spawn_engine(mut engine: Engine, commands: mpsc::Receiver<Command>, out: broadcast::Sender<Message>, iq: broadcast::Sender<Message>, snapshot: Arc<Mutex<Snapshot>>, mut tick: impl FnMut(&Event) + Send + 'static, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("dsp".into())
        .spawn(move || {
            let radios: Vec<u32> = snapshot.lock().unwrap().channels.iter().filter(|(_, c)| c.0 == "radio").map(|(id, _)| *id).collect();
            for id in radios {
                engine.set_channel_tap(id, Some(vfo_audio(out.clone(), id)));
            }
            let all: Vec<u32> = snapshot.lock().unwrap().channels.keys().copied().collect();
            for id in all {
                _ = engine.session_mut().set_channel_iq_tap(id, "ws", Some(vfo_iq(iq.clone(), id)));
            }
            // Live channel count, kept here because the snapshot `allowed` checks lags a burst of AddChannel.
            let mut channels = snapshot.lock().unwrap().channels.len();
            let (mut last, mut last_frame) = (Instant::now(), Instant::now());
            while !stop.load(Ordering::Relaxed) {
                let mut adding = 0;
                while let Ok(cmd) = commands.try_recv() {
                    if matches!(cmd, Command::AddChannel { .. }) {
                        if channels + adding >= MAX_CHANNELS {
                            continue;
                        }
                        adding += 1;
                    }
                    engine.handle(cmd);
                }
                let now = Instant::now();
                let events = engine.step((now - last).as_secs_f64());
                last = now;
                for e in events {
                    match &e {
                        Event::ChannelAdded { .. } => channels += 1,
                        Event::ChannelRemoved { .. } => channels = channels.saturating_sub(1),
                        _ => {}
                    }
                    tick(&e);
                    match &e {
                        Event::Spectrum { center_hz, sample_rate, db } => {
                            if last_frame.elapsed().as_secs_f64() >= 1.0 / NET_FPS {
                                last_frame = Instant::now();
                                let _ = out.send(Message::Binary(spectrum_frame(*center_hz, *sample_rate, db).into()));
                            }
                        }
                        Event::ChannelAdded { id, plugin, .. } if plugin == "radio" => engine.set_channel_tap(*id, Some(vfo_audio(out.clone(), *id))),
                        Event::ChannelRemoved { id } => engine.set_channel_tap(*id, None),
                        _ => {}
                    }
                    if let Event::ChannelAdded { id, .. } = &e {
                        _ = engine.session_mut().set_channel_iq_tap(*id, "ws", Some(vfo_iq(iq.clone(), *id)));
                    }
                    match &e {
                        Event::Spectrum { .. } => {}
                        // One per aircraft frame: for the Beast/SBS ports only.
                        Event::Plugin(p) if p.kind == sdr_ch_adsb::FRAME_KIND => {}
                        // The same plain-language title and advice as the desktop app's error banner.
                        Event::Error(raw) => {
                            let (title, fix) = sdr_diagnose::explain(raw);
                            let _ = out.send(Message::Text(json!({ "Explain": { "raw": raw, "title": title, "fix": fix } }).to_string().into()));
                        }
                        _ => {
                            snapshot.lock().unwrap().update(&e);
                            // The snapshot keeps the state for browsers that connect later; encode only for one connected now.
                            if out.receiver_count() > 0
                                && let Ok(text) = serde_json::to_string(&e)
                            {
                                let _ = out.send(Message::Text(text.into()));
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
        .expect("spawn dsp thread");
}

/// [1][center f64][rate f64][bins u8…]: dB −160…0 mapped to 0…255, max-pooled to `NET_BINS`.
fn spectrum_frame(center: f64, rate: f64, db: &[f32]) -> Vec<u8> {
    let mut f = vec![1u8];
    f.extend(center.to_le_bytes());
    f.extend(rate.to_le_bytes());
    let group = db.len().div_ceil(NET_BINS).max(1);
    f.extend(db.chunks(group).map(|c| ((c.iter().copied().fold(f32::MIN, f32::max) + 160.0) / 160.0 * 255.0).clamp(0.0, 255.0) as u8));
    f
}

fn authorized(app: &App, query: &HashMap<String, String>, headers: &HeaderMap) -> bool {
    let Some(want) = &app.token else { return local_only(headers) };
    let given = query.get("token").map(String::as_str).or_else(|| headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Bearer ")));
    // Constant-time comparison.
    given.is_some_and(|g| g.len() == want.len() && g.bytes().zip(want.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0)
}

/// Without a token only this machine may connect: other websites (Origin) and DNS rebinding (Host) are refused.
fn local_only(headers: &HeaderMap) -> bool {
    let get = |h| headers.get(h).map(|v| v.to_str().unwrap_or(""));
    get(header::HOST).is_none_or(loopback) && get(header::ORIGIN).is_none_or(|o| o.split_once("://").is_some_and(|(_, a)| loopback(a)))
}

/// `localhost`, `127.0.0.1` or `[::1]`, with an optional port.
fn loopback(authority: &str) -> bool {
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next(),
        None => authority.split(':').next(),
    };
    host.is_some_and(|h| h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "::1")
}

fn denied() -> Response {
    (StatusCode::UNAUTHORIZED, "Missing or wrong token. Use the link printed by `rustsdr serve`.").into_response()
}

/// Remote users may tune and listen; devices, files and hardware power stay with the operator.
fn allowed(app: &App, cmd: &Command) -> Result<(), &'static str> {
    if app.read_only {
        return Err("this receiver is listen-only");
    }
    if let Command::AddChannel { settings, .. } | Command::SetChannelSettings { settings, .. } = cmd
        && sdr_mcp::writes_files(settings)
    {
        return Err("files and folders to write are set by the operator");
    }
    let snap = app.snapshot.lock().unwrap();
    match cmd {
        Command::SetFrequency { .. } | Command::SetSampleRate { .. } | Command::SetRunning(_) | Command::SetChannelOffset { .. } | Command::SetChannelSettings { .. } | Command::RemoveChannel { .. } => Ok(()),
        Command::AddChannel { .. } if snap.channels.len() < MAX_CHANNELS => Ok(()),
        Command::AddChannel { .. } => Err("too many channels"),
        Command::SetFftSize(n) if (256..=16384).contains(n) => Ok(()),
        Command::SetDeviceSettings(new) => {
            let current = snap.caps.as_ref().map(|c| c["DeviceCaps"]["settings"]["bias_tee"].clone()).unwrap_or(Value::Null);
            if new["bias_tee"] != current { Err("antenna power can only be changed by the operator") } else { Ok(()) }
        }
        _ => Err("not allowed remotely"),
    }
}

async fn page(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    Html(PAGE).into_response()
}

async fn openapi(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    ([(header::CONTENT_TYPE, "application/json")], OPENAPI).into_response()
}

async fn api_page(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    Html(API_PAGE).into_response()
}

/// Spectrum frames only, for programs that draw or log the band.
async fn spectrum_ws(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    upgrade.on_upgrade(move |mut socket| async move {
        let mut rx = app.out.subscribe();
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    Ok(Message::Binary(b)) if b.first() == Some(&1) => if socket.send(Message::Binary(b)).await.is_err() { return },
                    Err(broadcast::error::RecvError::Closed) => return,
                    _ => {}
                },
                incoming = socket.recv() => if !matches!(incoming, Some(Ok(_))) { return },
            }
        }
    })
}

/// Receivers' IQ for GNU Radio, scripts or another app: every receiver's, or with `vfo=<id>` one.
async fn iq_ws(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    let vfo = match q.get("vfo").map(|v| v.parse::<u32>()) {
        None => None,
        Some(Ok(v)) => Some(v),
        Some(Err(_)) => return (StatusCode::BAD_REQUEST, "vfo must be a receiver id, as in /api/state").into_response(),
    };
    upgrade.on_upgrade(move |mut socket| async move {
        let mut rx = app.iq.subscribe();
        loop {
            tokio::select! {
                // A client slower than the radio misses blocks (Lagged); the block numbers show where.
                msg = rx.recv() => match msg {
                    Ok(Message::Binary(b)) if vfo.is_none_or(|v| b.get(1..5) == Some(&v.to_le_bytes()[..])) => if socket.send(Message::Binary(b)).await.is_err() { return },
                    Err(broadcast::error::RecvError::Closed) => return,
                    _ => {}
                },
                incoming = socket.recv() => if !matches!(incoming, Some(Ok(_))) { return },
            }
        }
    })
}

async fn state(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    let s = app.snapshot.lock().unwrap();
    axum::Json(json!({
        "device": s.device, "frequency_hz": s.frequency, "sample_rate": s.rate, "running": s.running,
        "device_settings": s.caps.as_ref().map(|c| c["DeviceCaps"]["settings"].clone()),
        "channels": s.channels.iter().map(|(id, (_, off, set))| json!({"id": id, "offset_hz": off, "frequency_hz": s.frequency + off, "settings": set})).collect::<Vec<_>>(),
        "read_only": app.read_only,
    }))
    .into_response()
}

async fn command(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, body: String) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    let cmd: Command = match serde_json::from_str(&body) {
        Ok(c) => c,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("not a command: {e}")).into_response(),
    };
    if let Err(why) = allowed(&app, &cmd) {
        return (StatusCode::FORBIDDEN, why).into_response();
    }
    let _ = app.commands.lock().unwrap().send(cmd);
    StatusCode::NO_CONTENT.into_response()
}

/// One report from a GSM tracker: its serving cell and, optionally, signal (dBm) and battery (%).
#[derive(serde::Deserialize)]
struct Ping {
    mcc: u16,
    mnc: u16,
    lac: u32,
    cid: u64,
    signal: Option<i64>,
    battery: Option<f64>,
}

fn now_secs() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// A GSM tracker reports its serving cell; the cell becomes a position from the loaded export and a
/// track point is kept. 204 when placed, 200 when the cell is not in the export, 404 when no export
/// was loaded (`--cells`).
async fn ping(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, body: String) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    let Some(tr) = &app.tracker else {
        return (StatusCode::NOT_FOUND, "tracker off: start the web server with --cells <export.csv>").into_response();
    };
    let p: Ping = match serde_json::from_str(&body) {
        Ok(p) => p,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("not a ping: {e}")).into_response(),
    };
    match tr.cells.at(p.mcc, p.mnc, p.lac, p.cid) {
        Some((lat, lon)) => {
            tr.track.lock().unwrap().push(sdr_session::cell_track::Point { lat, lon, t: now_secs(), signal: p.signal, battery: p.battery });
            if let Some(link) = &app.mqtt {
                let payload = serde_json::json!({ "lat": lat, "lon": lon, "signal": p.signal, "battery": p.battery, "mcc": p.mcc, "mnc": p.mnc, "lac": p.lac, "cid": p.cid }).to_string();
                link.send(vec![sdr_mqtt::ha::Msg { topic: "rustsdr/tracker".into(), payload, retain: false }]);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        None => (StatusCode::OK, "cell not in the export").into_response(),
    }
}

/// GNSS interference cells and episodes as GeoJSON: `from` and `to` in Unix seconds (the last day by
/// default), `bbox` as west,south,east,north.
async fn interference(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    let time = |k: &str| q.get(k).map(|v| v.parse::<i64>().map_err(|_| format!("{k} must be Unix seconds"))).transpose();
    let (to, from, bbox) = match (time("to"), time("from"), q.get("bbox").map(|b| crate::interference::bbox(b)).transpose()) {
        (Ok(to), Ok(from), Ok(bbox)) => {
            let to = to.unwrap_or(now_secs() as i64 + 1);
            (to, from.unwrap_or(to - 86_400), bbox)
        }
        (Err(e), ..) | (_, Err(e), _) | (.., Err(e)) => return (StatusCode::BAD_REQUEST, e).into_response(),
    };
    let body = app.interference.lock().unwrap().query(from, to, bbox);
    ([(header::CONTENT_TYPE, "application/geo+json")], body.to_string()).into_response()
}

/// The tracker's path so far as a GPX file.
async fn track_gpx(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    let Some(tr) = &app.tracker else {
        return (StatusCode::NOT_FOUND, "tracker off: start the web server with --cells <export.csv>").into_response();
    };
    let gpx = tr.track.lock().unwrap().gpx();
    ([(header::CONTENT_TYPE, "application/gpx+xml")], gpx).into_response()
}

/// The tracker's points as JSON, for the track page (and any tool).
async fn track_json(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    let Some(tr) = &app.tracker else {
        return (StatusCode::NOT_FOUND, "tracker off: start the web server with --cells <export.csv>").into_response();
    };
    let points: Vec<Value> = tr.track.lock().unwrap().points().iter().map(|p| serde_json::json!({ "lat": p.lat, "lon": p.lon, "t": p.t, "signal": p.signal, "battery": p.battery })).collect();
    axum::Json(serde_json::json!({ "points": points })).into_response()
}

/// A small self-contained page that draws the tracker's path and its battery over time.
async fn track_page(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    if app.tracker.is_none() {
        return (StatusCode::NOT_FOUND, "tracker off: start the web server with --cells <export.csv>").into_response();
    }
    Html(TRACK_PAGE).into_response()
}

/// The track page. Self-contained, no dependencies; it fetches `/api/track.json` (carrying the same
/// query string, so the token rides along) and draws the path and battery as SVG. Only numbers from
/// the JSON reach the document, as SVG coordinates — nothing is interpolated as markup.
const TRACK_PAGE: &str = r#"<!doctype html><meta charset=utf-8><title>GSM tracker</title>
<style>body{font-family:sans-serif;margin:1rem;background:#111;color:#eee}svg{background:#000;border:1px solid #333;display:block}h3{margin:1rem 0 .3rem}</style>
<h2>GSM tracker</h2><div id=info>Loading…</div>
<h3>Path</h3><svg id=map width=480 height=360></svg>
<h3>Battery (%)</h3><svg id=batt width=480 height=120></svg>
<script>
fetch('/api/track.json'+location.search).then(r=>r.json()).then(d=>{
  const p=(d.points||[]).filter(x=>typeof x.lat=='number'&&typeof x.lon=='number');
  info.textContent=p.length+' points';
  if(!p.length)return;
  const la=p.map(x=>x.lat),lo=p.map(x=>x.lon);
  const [laN,laX,loN,loX]=[Math.min(...la),Math.max(...la),Math.min(...lo),Math.max(...lo)];
  const X=v=>20+440*((v-loN)/((loX-loN)||1)), Y=v=>340-320*((v-laN)/((laX-laN)||1));
  map.innerHTML='<path d="'+p.map((x,i)=>(i?'L':'M')+X(x.lon).toFixed(1)+' '+Y(x.lat).toFixed(1)).join(' ')+'" fill=none stroke=#4af stroke-width=2/>'+p.map(x=>'<circle cx='+X(x.lon).toFixed(1)+' cy='+Y(x.lat).toFixed(1)+' r=2 fill=#fa4/>').join('');
  const b=p.filter(x=>typeof x.battery=='number');
  if(b.length>1)batt.innerHTML='<path d="'+b.map((x,i)=>(i?'L':'M')+(20+440*i/(b.length-1)).toFixed(1)+' '+(110-100*Math.max(0,Math.min(100,x.battery))/100).toFixed(1)).join(' ')+'" fill=none stroke=#6c6 stroke-width=2/>';
}).catch(e=>{info.textContent='error: '+e;});
</script>"#;

/// Built-in presets plus the operator's `--presets` list, for the browser's preset picker.
async fn get_channels(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    let user = app.channels.as_deref().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let list: Vec<Entry> = presets::merge(presets::all(), &presets::parse_jsonl(&user).0).iter().map(presets::entry).collect();
    axum::Json(json!({ "channels": list, "editable": app.edit_channels && !app.read_only })).into_response()
}

/// Replaces the `--presets` list with a JSON array of preset entries (only with `--edit-presets`).
async fn put_channels(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, body: String) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    let Some(path) = app.channels.clone().filter(|_| app.edit_channels && !app.read_only) else {
        return (StatusCode::FORBIDDEN, "preset editing is off (the operator starts `rustsdr serve` with --presets FILE --edit-presets)").into_response();
    };
    let text = match channel_list(&body) {
        Ok(t) => t,
        Err(why) => return (StatusCode::BAD_REQUEST, why).into_response(),
    };
    // Write then rename, so a reader never sees half a list.
    let tmp = path.with_extension("jsonl.tmp");
    match std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("could not save the channel list: {e}")).into_response(),
    }
}

/// Checks a PUT /channels body and returns it as a channel list file.
fn channel_list(body: &str) -> Result<String, String> {
    let entries: Vec<Entry> = serde_json::from_str(body).map_err(|e| format!("not a JSON list of channels: {e}"))?;
    if entries.len() > MAX_LIST {
        return Err(format!("at most {MAX_LIST} channels"));
    }
    let mut text = String::new();
    for (i, e) in entries.iter().enumerate() {
        let texts = [&e.group, &e.name, &e.note].into_iter().chain(e.decoder.as_ref());
        if texts.clone().any(|t| t.chars().count() > MAX_TEXT || t.chars().any(char::is_control)) {
            return Err(format!("channel {}: texts must be under {MAX_TEXT} characters, without control characters", i + 1));
        }
        let line = serde_json::to_string(e).map_err(|e| e.to_string())?;
        if let Some(why) = presets::parse_jsonl(&line).1.first() {
            return Err(format!("channel {}: {}", i + 1, why.trim_start_matches("line 1: ")));
        }
        text.push_str(&line);
        text.push('\n');
    }
    Ok(text)
}

async fn ws(State(app): State<App>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    if !authorized(&app, &q, &headers) {
        return denied();
    }
    upgrade.on_upgrade(move |socket| client(app, socket))
}

async fn client(app: App, mut socket: WebSocket) {
    let mut rx = app.out.subscribe();
    let hello = json!({ "Hello": { "read_only": app.read_only, "map_tiles": app.map_tiles.as_deref() } }).to_string();
    let replay = app.snapshot.lock().unwrap().replay();
    if socket.send(Message::Text(hello.into())).await.is_err() {
        return;
    }
    for e in replay {
        if socket.send(Message::Text(e.to_string().into())).await.is_err() {
            return;
        }
    }
    loop {
        tokio::select! {
            msg = rx.recv() => match msg {
                Ok(m) => if socket.send(m).await.is_err() { return },
                // A slow listener skips what it missed rather than slowing everyone down.
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Text(t))) => {
                    let reply = match serde_json::from_str::<Command>(&t) {
                        Ok(cmd) => match allowed(&app, &cmd) {
                            Ok(()) => { let _ = app.commands.lock().unwrap().send(cmd); None }
                            Err(why) => Some(why.to_string()),
                        },
                        Err(e) => Some(format!("not a command: {e}")),
                    };
                    if let Some(why) = reply {
                        let _ = socket.send(Message::Text(json!({ "Error": why }).to_string().into())).await;
                    }
                }
                Some(Ok(_)) => {}
                _ => return,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(token: Option<&str>, read_only: bool) -> App {
        let (tx, _rx) = mpsc::channel();
        App { commands: Arc::new(Mutex::new(tx)), out: broadcast::channel(4).0, iq: broadcast::channel(4).0, snapshot: Default::default(), token: token.map(Into::into), read_only, channels: None, edit_channels: false, map_tiles: None, tracker: None, mqtt: None, interference: Arc::new(Mutex::new(crate::interference::Interference::new(None, 30))) }
    }

    async fn body(r: Response) -> (StatusCode, String) {
        let status = r.status();
        (status, String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 24).await.unwrap().to_vec()).unwrap())
    }

    #[tokio::test]
    async fn channels_are_served_and_edited_only_when_allowed() {
        let file = std::env::temp_dir().join(format!("rustsdr-web-test-{}.jsonl", std::process::id()));
        std::fs::write(&file, "{\"group\":\"Mine\",\"name\":\"Repeater\",\"mhz\":145.6}\n").unwrap();
        let mut a = app(Some("secret-token-123"), false);
        a.channels = Some(file.as_path().into());
        let (q, h) = (HashMap::from([("token".to_string(), "secret-token-123".to_string())]), HeaderMap::new());
        let get = |a: &App| get_channels(State(a.clone()), Query(q.clone()), h.clone());

        let (status, text) = body(get(&a).await).await;
        assert_eq!(status, StatusCode::OK);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert!(v["channels"].as_array().unwrap().iter().any(|c| c["name"] == "Repeater"));
        assert!(v["channels"].as_array().unwrap().len() > 100, "built-ins are included");
        assert_eq!(v["editable"], false);
        assert_eq!(body(get_channels(State(a.clone()), Query(HashMap::new()), h.clone()).await).await.0, StatusCode::UNAUTHORIZED);

        let new = r#"[{"group":"Mine","name":"Tower","mhz":118.105,"mode":"AM"}]"#.to_string();
        let put = |a: &App, b: &str| put_channels(State(a.clone()), Query(q.clone()), h.clone(), b.to_string());
        assert_eq!(put(&a, &new).await.status(), StatusCode::FORBIDDEN, "needs --edit-presets");
        a.edit_channels = true;
        a.read_only = true;
        assert_eq!(put(&a, &new).await.status(), StatusCode::FORBIDDEN, "listen-only servers stay read-only");
        a.read_only = false;
        for bad in ["{}", r#"[{"group":"g","name":"n","mhz":-1}]"#, r#"[{"group":"g","name":"n","mhz":1,"mode":"FT8"}]"#, r#"[{"group":"g","name":"a\nb","mhz":1}]"#, r#"[{"group":"g","name":"n","mhz":1,"to_mhz":6000,"step_khz":0.0001}]"#] {
            assert_eq!(put(&a, bad).await.status(), StatusCode::BAD_REQUEST, "{bad}");
        }
        assert_eq!(put(&a, &new).await.status(), StatusCode::NO_CONTENT);
        let v: Value = serde_json::from_str(&body(get(&a).await).await.1).unwrap();
        let names: Vec<_> = v["channels"].as_array().unwrap().iter().filter(|c| c["group"] == "Mine").map(|c| c["name"].clone()).collect();
        assert_eq!(names, ["Tower"]);
        assert_eq!(v["editable"], true);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn adpcm_audio_is_a_quarter_size_and_sounds_the_same() {
        let tone: Vec<i16> = (0..AUDIO_CHUNK).map(|n| (12000.0 * (n as f32 * 0.07).sin()) as i16).collect();
        let mut enc = Adpcm::default();
        let f = adpcm_frame(7, &mut enc, &tone);
        assert_eq!((f[0], u32::from_le_bytes(f[1..5].try_into().unwrap()), f.len()), (4, 7, 8 + AUDIO_CHUNK / 2));
        // Decode as the browser does, from the header's state.
        let mut dec = Adpcm { pred: i16::from_le_bytes([f[5], f[6]]) as i32, index: f[7] as i32 };
        let out: Vec<i16> = f[8..].iter().flat_map(|b| [b & 15, b >> 4]).map(|c| dec.decode(c)).collect();
        let err: f64 = tone.iter().zip(&out).skip(100).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum();
        let sig: f64 = tone.iter().skip(100).map(|a| (*a as f64).powi(2)).sum();
        assert!(10.0 * (sig / err).log10() > 20.0, "SNR {:.1} dB", 10.0 * (sig / err).log10());
        // The next frame's header carries the state the first one ended in.
        let g = adpcm_frame(7, &mut enc, &tone);
        assert_eq!(i16::from_le_bytes([g[5], g[6]]) as i32, dec.pred);
    }

    #[test]
    fn token_is_required_when_set() {
        let (a, h) = (app(Some("secret-token-123"), false), HeaderMap::new());
        let q = |t: &str| HashMap::from([("token".to_string(), t.to_string())]);
        assert!(authorized(&a, &q("secret-token-123"), &h));
        assert!(!authorized(&a, &q("secret-token-124"), &h));
        assert!(!authorized(&a, &HashMap::new(), &h));
        let mut bearer = HeaderMap::new();
        bearer.insert(header::AUTHORIZATION, "Bearer secret-token-123".parse().unwrap());
        assert!(authorized(&a, &HashMap::new(), &bearer));
        assert!(authorized(&app(None, false), &HashMap::new(), &h));
    }

    #[test]
    fn without_a_token_only_local_pages_get_in() {
        let a = app(None, false);
        let with = |pairs: &[(header::HeaderName, &str)]| pairs.iter().map(|(k, v)| (k.clone(), v.parse().unwrap())).collect::<HeaderMap>();
        for host in ["localhost:8073", "127.0.0.1", "[::1]:8073", "LOCALHOST"] {
            assert!(authorized(&a, &HashMap::new(), &with(&[(header::HOST, host)])), "{host}");
        }
        assert!(authorized(&a, &HashMap::new(), &with(&[(header::HOST, "127.0.0.1:8073"), (header::ORIGIN, "http://localhost:8073")])));
        assert!(authorized(&a, &HashMap::new(), &with(&[(header::ORIGIN, "http://[::1]:8073")])));
        // DNS rebinding: a website's own name pointed at 127.0.0.1.
        assert!(!authorized(&a, &HashMap::new(), &with(&[(header::HOST, "evil.example:8073")])));
        assert!(!authorized(&a, &HashMap::new(), &with(&[(header::HOST, "127.0.0.1.evil.example")])));
        // Another website opening ws://127.0.0.1:8073/ws.
        for origin in ["https://evil.example", "http://localhost.evil.example", "null"] {
            assert!(!authorized(&a, &HashMap::new(), &with(&[(header::HOST, "127.0.0.1:8073"), (header::ORIGIN, origin)])), "{origin}");
        }
        // A token holder may come from anywhere.
        let mut q = HashMap::new();
        q.insert("token".to_string(), "secret-token-123".to_string());
        assert!(authorized(&app(Some("secret-token-123"), false), &q, &with(&[(header::HOST, "radio.example"), (header::ORIGIN, "https://radio.example")])));
    }

    #[test]
    fn remote_commands_are_limited() {
        let a = app(None, false);
        assert!(allowed(&a, &Command::SetFrequency { hz: 1e8 }).is_ok());
        assert!(allowed(&a, &Command::OpenDevice { driver: "file".into(), id: "/etc/passwd".into() }).is_err());
        assert!(allowed(&a, &Command::SetFftSize(1 << 24)).is_err());
        assert!(allowed(&a, &Command::SetDeviceSettings(json!({"bias_tee": true}))).is_err());
        assert!(allowed(&a, &Command::SetDeviceSettings(json!({"gain_db": 30}))).is_ok());
        assert!(allowed(&app(None, true), &Command::SetFrequency { hz: 1e8 }).is_err());
        // Decoder settings that write files stay with the operator, at any depth.
        assert!(allowed(&a, &Command::AddChannel { plugin: "datv".into(), offset_hz: 0.0, settings: json!({"record": "/home/pi/.bashrc"}) }).is_err());
        assert!(allowed(&a, &Command::SetChannelSettings { id: 1, settings: json!({"graph": {"blocks": [{"params": {"path": "/tmp/x"}}]}}) }).is_err());
        assert!(allowed(&a, &Command::SetChannelSettings { id: 1, settings: json!({"record": null, "isi": 0}) }).is_ok());
    }

    #[test]
    fn map_tiles_must_be_a_tile_url() {
        assert!(tile_url("https://tiles.example/{z}/{x}/{y}.png").is_ok());
        for bad in ["tiles.example/{z}/{x}/{y}.png", "https://tiles.example/{z}/{x}.png", "javascript:{z}{x}{y}", "https://t.example/{z}/{x}/{y}\"onerror=x", "https://t.example/{z}/{x}/{y} .png"] {
            assert!(tile_url(bad).is_err(), "{bad}");
        }
    }

    async fn call(a: &App, method: &str, uri: &str, auth: Option<&str>, text: &str) -> (StatusCode, String) {
        use tower::ServiceExt;
        let mut req = axum::http::Request::builder().method(method).uri(uri);
        if let Some(t) = auth {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        body(router(a.clone()).oneshot(req.body(axum::body::Body::from(text.to_string())).unwrap()).await.unwrap()).await
    }

    #[tokio::test]
    async fn api_routes_answer_and_refuse_without_the_token() {
        let t = "secret-token-123";
        let a = app(Some(t), false);
        let (status, text) = call(&a, "GET", "/api/state", Some(t), "").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["read_only"], false);
        assert_eq!(call(&a, "POST", "/api/command", Some(t), r#"{"SetFrequency":{"hz":1e8}}"#).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&a, "POST", "/api/command", Some(t), "tune please").await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&a, "POST", "/api/command", Some(t), r#"{"OpenDevice":{"driver":"file","id":"/etc/passwd"}}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&app(Some(t), true), "POST", "/api/command", Some(t), r#"{"SetFrequency":{"hz":1e8}}"#).await.0, StatusCode::FORBIDDEN);
        // Every documented route exists, and every one refuses a wrong token.
        let (status, doc) = call(&a, "GET", "/api/openapi.json?token=secret-token-123", None, "").await;
        assert_eq!(status, StatusCode::OK);
        let doc: Value = serde_json::from_str(&doc).unwrap();
        assert_eq!(call(&a, "GET", "/api/docs", Some(t), "").await.0, StatusCode::OK);
        for (path, ops) in doc["paths"].as_object().unwrap() {
            for method in ops.as_object().unwrap().keys() {
                let m = method.to_uppercase();
                let (status, _) = call(&a, &m, path, Some(t), "").await;
                assert!(![StatusCode::NOT_FOUND, StatusCode::METHOD_NOT_ALLOWED, StatusCode::UNAUTHORIZED].contains(&status), "{m} {path}: {status}");
                if !path.ends_with("ws") && path != "/api/spectrum" && path != "/api/iq" {
                    assert_eq!(call(&a, &m, path, Some("wrong-token-1234"), "").await.0, StatusCode::UNAUTHORIZED, "{m} {path}");
                    assert_eq!(call(&a, &m, path, None, "").await.0, StatusCode::UNAUTHORIZED, "{m} {path}");
                }
            }
        }
    }

    #[tokio::test]
    async fn interference_answers_geojson_and_checks_its_query() {
        let a = app(Some("secret-token-123"), false);
        a.interference.lock().unwrap().on_event("ais", &json!({ "mmsi": 211000000u32, "lat": 54.0, "lon": 10.0 }), now_secs());
        let (status, text) = call(&a, "GET", "/api/interference?bbox=9,53,11,55", Some("secret-token-123"), "").await;
        assert_eq!(status, StatusCode::OK);
        let g: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(g["features"].as_array().unwrap().len(), 2, "the ship's open hour and day");
        assert_eq!(serde_json::from_str::<Value>(&call(&a, "GET", "/api/interference?bbox=0,0,1,1", Some("secret-token-123"), "").await.1).unwrap()["features"], json!([]));
        for bad in ["bbox=1,2,3", "from=yesterday", "to=1.5"] {
            assert_eq!(call(&a, "GET", &format!("/api/interference?{bad}"), Some("secret-token-123"), "").await.0, StatusCode::BAD_REQUEST, "{bad}");
        }
    }

    #[tokio::test]
    async fn the_tracker_places_a_ping_and_serves_gpx() {
        let csv = "LTE,238,1,3841,19088743,0,12.5,55.7,1000\n";
        let mut a = app(Some("secret"), false);
        a.tracker = Some(Arc::new(Tracker { cells: sdr_session::cell_track::Cells::load_csv(csv), track: Mutex::new(Default::default()) }));
        let known = r#"{"mcc":238,"mnc":1,"lac":3841,"cid":19088743,"signal":-91,"battery":80}"#;
        // Without the token it is refused.
        assert_eq!(call(&a, "POST", "/api/ping", None, known).await.0, StatusCode::UNAUTHORIZED);
        // A known cell is placed; an unknown one is accepted but not placed.
        assert_eq!(call(&a, "POST", "/api/ping", Some("secret"), known).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&a, "POST", "/api/ping", Some("secret"), r#"{"mcc":238,"mnc":1,"lac":3841,"cid":1}"#).await.0, StatusCode::OK);
        // The GPX carries the one placed point.
        let (code, body) = call(&a, "GET", "/api/track.gpx", Some("secret"), "").await;
        assert_eq!(code, StatusCode::OK);
        assert!(body.contains("lat=\"55.700000\" lon=\"12.500000\""), "{body}");
        // The JSON feed carries it too, with the battery.
        let (code, body) = call(&a, "GET", "/api/track.json", Some("secret"), "").await;
        assert_eq!(code, StatusCode::OK);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["points"][0]["battery"], 80.0);
        assert_eq!(v["points"][0]["lat"], 55.7);
        // The page is served (HTML) and refused without the token.
        assert_eq!(call(&a, "GET", "/api/track", Some("secret"), "").await.0, StatusCode::OK);
        assert_eq!(call(&a, "GET", "/api/track", None, "").await.0, StatusCode::UNAUTHORIZED);
        // With no export loaded the endpoint is off.
        assert_eq!(call(&app(Some("secret"), false), "POST", "/api/ping", Some("secret"), known).await.0, StatusCode::NOT_FOUND);
    }

    /// A real server on a free local port: plain, or HTTPS with `tls`.
    async fn start(a: App, tls: Option<Arc<rustls::ServerConfig>>) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        match tls {
            Some(c) => _ = tokio::spawn(async move { axum::serve(crate::tls::TlsListener::new(listener, c).unwrap(), router(a)).await }),
            None => _ = tokio::spawn(async move { axum::serve(listener, router(a)).await }),
        }
        addr
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn spectrum_websocket_needs_the_token() {
        let addr = start(app(Some("secret-token-123"), false), None).await;
        let upgrade = |token: &'static str| {
            tokio::task::spawn_blocking(move || {
                use std::io::{Read, Write};
                let mut s = std::net::TcpStream::connect(addr).unwrap();
                write!(s, "GET /api/spectrum{token} HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").unwrap();
                let mut head = [0u8; 12];
                s.read_exact(&mut head).unwrap();
                String::from_utf8_lossy(&head).into_owned()
            })
        };
        assert_eq!(upgrade("").await.unwrap(), "HTTP/1.1 401");
        assert_eq!(upgrade("?token=secret-token-123").await.unwrap(), "HTTP/1.1 101");
    }

    /// /api/iq: the token is checked, and a client asking for one receiver gets only its blocks.
    #[tokio::test(flavor = "multi_thread")]
    async fn iq_websocket_sends_one_receivers_blocks() {
        let a = app(Some("secret-token-123"), false);
        let iq = a.iq.clone();
        let addr = start(a, None).await;
        let client = tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            let mut s = std::net::TcpStream::connect(addr).unwrap();
            write!(s, "GET /api/iq?vfo=2&token=secret-token-123 HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut b = [0u8];
                s.read_exact(&mut b).unwrap();
                head.push(b[0]);
            }
            assert!(head.starts_with(b"HTTP/1.1 101"));
            // One unmasked binary frame from the server: [0x82][126][len u16 BE][payload].
            let mut h = [0u8; 4];
            s.read_exact(&mut h).unwrap();
            assert_eq!(h[..2], [0x82, 126]);
            let mut p = vec![0u8; u16::from_be_bytes([h[2], h[3]]) as usize];
            s.read_exact(&mut p).unwrap();
            p
        });
        let block = [sdr_core::Complex32::new(0.5, -0.25); 16];
        let (mut one, mut two) = (vfo_iq(iq.clone(), 1), vfo_iq(iq, 2));
        while !client.is_finished() {
            one(100e6, 48e3, &block);
            two(100.1e6, 48e3, &block);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let p = client.await.unwrap();
        assert_eq!(p.len(), 29 + 16 * 8);
        assert_eq!((p[0], u32::from_le_bytes(p[1..5].try_into().unwrap())), (3, 2), "receiver 2 only");
        assert_eq!(f64::from_le_bytes(p[13..21].try_into().unwrap()), 100.1e6);
        assert_eq!(f64::from_le_bytes(p[21..29].try_into().unwrap()), 48e3);
        assert_eq!(f32::from_le_bytes(p[29..33].try_into().unwrap()), 0.5);
        assert_eq!(f32::from_le_bytes(p[33..37].try_into().unwrap()), -0.25);
        // Refused without the token, and for a receiver id that is not a number.
        let a = app(Some("secret-token-123"), false);
        assert_eq!(call(&a, "GET", "/api/iq", None, "").await.0, StatusCode::BAD_REQUEST, "no upgrade headers");
        let addr = start(a, None).await;
        let status = |q: &'static str| tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            let mut s = std::net::TcpStream::connect(addr).unwrap();
            write!(s, "GET /api/iq{q} HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").unwrap();
            let mut head = [0u8; 12];
            s.read_exact(&mut head).unwrap();
            String::from_utf8_lossy(&head).into_owned()
        });
        assert_eq!(status("?vfo=1").await.unwrap(), "HTTP/1.1 401");
        assert_eq!(status("?vfo=x&token=secret-token-123").await.unwrap(), "HTTP/1.1 400");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn https_handshake_with_a_self_signed_certificate() {
        let dir = std::env::temp_dir().join(format!("rustsdr-tls-test-{}", std::process::id()));
        let (cert, key) = crate::tls::self_signed(&dir.join("a")).unwrap();
        let first = std::fs::read(&cert).unwrap();
        assert_eq!(crate::tls::self_signed(&dir.join("a")).unwrap().0, cert);
        assert_eq!(std::fs::read(&cert).unwrap(), first, "kept, not made again");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&key).unwrap().permissions()) & 0o777, 0o600);
        let (other, _) = crate::tls::self_signed(&dir.join("b")).unwrap();
        assert!(crate::tls::server_config(&dir.join("missing.pem"), &key).is_err());

        let addr = start(app(Some("secret-token-123"), false), Some(crate::tls::server_config(&cert, &key).unwrap())).await;
        let url = format!("https://{addr}");
        let get = move |pin: std::path::PathBuf, token: Option<&'static str>, url: String| tokio::task::spawn_blocking(move || crate::remote::request(&url, Some(&pin), token, "GET", "/api/state", ""));
        let state = get(cert.clone(), Some("secret-token-123"), url.clone()).await.unwrap().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&state).unwrap()["read_only"], false);
        let refused = get(cert.clone(), None, url.clone()).await.unwrap().unwrap_err();
        assert!(refused.contains("401"), "{refused}");
        let wrong = get(other, Some("secret-token-123"), url.clone()).await.unwrap().unwrap_err();
        assert!(wrong.contains("not the one given"), "{wrong}");
        // Not a certificate from a known authority, and not pinned: refused too.
        let unknown = tokio::task::spawn_blocking(move || crate::remote::request(&url, None, Some("secret-token-123"), "GET", "/api/state", "")).await.unwrap().unwrap_err();
        assert!(!unknown.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn spectrum_frames_are_pooled_and_quantized() {
        let f = spectrum_frame(1e8, 2e6, &vec![-160.0; 4096]);
        assert_eq!(f.len(), 1 + 16 + NET_BINS);
        let f = spectrum_frame(1e8, 2e6, &[0.0, -80.0]);
        assert_eq!(&f[17..], &[255, 127]);
    }
}
