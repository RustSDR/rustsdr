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
    snapshot: Arc<Mutex<Snapshot>>,
    token: Option<Arc<str>>,
    read_only: bool,
    channels: Option<Arc<std::path::Path>>,
    edit_channels: bool,
}

pub async fn serve(src: SourceArgs, radio: RadioArgs, interop: InteropArgs, args: WebArgs, stop: Arc<AtomicBool>) -> Result<(), String> {
    let token = match args.token.clone() {
        Some(t) if t.len() < 12 => return Err("the token must be at least 12 characters".into()),
        Some(t) => Some(t),
        None if !args.listen.ip().is_loopback() => Some(random_token()?),
        None => None,
    };
    let mut session = Session::new(source::registry(FileDevices::default()));
    // Off-centre by default so the station is clear of the receiver's DC spike.
    let mut radio = radio;
    let demo = src.device == "demo";
    radio.offset = radio.offset.or(Some(if demo { 200e3 } else { 0.0 }));
    let opened = source::open(&mut session, &src, Some(&radio))?;
    session.handle(Command::SetFftSize(2048));

    let (out, _) = broadcast::channel::<Message>(256);
    let snapshot = Arc::new(Mutex::new(Snapshot::default()));
    for e in &opened {
        snapshot.lock().unwrap().update(e);
    }
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let rigctl = interop.start_rigctl(&opened, cmd_tx.clone())?;
    let rig = rigctl.as_ref().map(|(rig, _)| rig.clone());
    let mut engine = Engine::from_session(session);
    // Browsers get each receiver's own audio (taps); the mix only feeds `--udp`.
    engine.set_audio(interop.with_udp(Box::new(|_| {}))?);
    spawn_engine(engine, cmd_rx, out.clone(), snapshot.clone(), rig, stop.clone());

    let app = App { commands: Arc::new(Mutex::new(cmd_tx)), out, snapshot, token: token.clone().map(Into::into), read_only: args.read_only, channels: args.presets.map(Into::into), edit_channels: args.edit_presets };
    let router = Router::new()
        .route("/", get(page))
        .route("/ws", get(ws))
        .route("/api/state", get(state))
        .route("/api/command", post(command))
        .route("/channels", get(get_channels).put(put_channels))
        .with_state(app);
    let listener = tokio::net::TcpListener::bind(args.listen).await.map_err(|e| format!("cannot listen on {}: {e}", args.listen))?;
    let host = if args.listen.ip().is_unspecified() { "<this-machine>".to_string() } else { args.listen.ip().to_string() };
    let query = token.as_ref().map(|t| format!("/?token={t}")).unwrap_or_default();
    eprintln!("RustSDR web receiver on http://{host}:{}{query}", args.listen.port());
    if token.is_some() {
        eprintln!("Share that link only with people you trust: it grants listening{}.", if args.read_only { "" } else { " and tuning" });
        eprintln!("Plain HTTP is unencrypted. Over the internet, put it behind HTTPS (e.g. a Caddy reverse proxy) or a VPN such as Tailscale/WireGuard.");
    }
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            while !stop.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(|e| e.to_string())?;
    drop(rigctl);
    Ok(())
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

/// Runs the engine on its own thread, fanning events out to every browser (and the rigctl state).
fn spawn_engine(mut engine: Engine, commands: mpsc::Receiver<Command>, out: broadcast::Sender<Message>, snapshot: Arc<Mutex<Snapshot>>, rig: Option<Arc<Mutex<sdr_rigctl::Rig>>>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("dsp".into())
        .spawn(move || {
            let radios: Vec<u32> = snapshot.lock().unwrap().channels.iter().filter(|(_, c)| c.0 == "radio").map(|(id, _)| *id).collect();
            for id in radios {
                engine.set_channel_tap(id, Some(vfo_audio(out.clone(), id)));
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
                    if let Some(rig) = &rig {
                        rig.lock().unwrap().update(&e);
                    }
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
                    match &e {
                        Event::Spectrum { .. } => {}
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
    let hello = json!({ "Hello": { "read_only": app.read_only } }).to_string();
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
        App { commands: Arc::new(Mutex::new(tx)), out: broadcast::channel(4).0, snapshot: Default::default(), token: token.map(Into::into), read_only, channels: None, edit_channels: false }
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
    }

    #[test]
    fn spectrum_frames_are_pooled_and_quantized() {
        let f = spectrum_frame(1e8, 2e6, &vec![-160.0; 4096]);
        assert_eq!(f.len(), 1 + 16 + NET_BINS);
        let f = spectrum_frame(1e8, 2e6, &[0.0, -80.0]);
        assert_eq!(&f[17..], &[255, 127]);
    }
}
