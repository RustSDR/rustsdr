//! `rustsdr packet-bbs`: a radio BBS gateway. Packet callers connect over the air (AX.25, 1200
//! baud AFSK or 9600 baud G3RUH) to your callsign-SSID and are bridged to a telnet BBS such as OxideBBS; a KISS TNC
//! listens on 127.0.0.1:8001 for other packet software. Receive from the rig's sound card or an
//! SDR receiver in NFM; transmit only through your own rig (rigctld CAT or VOX), and only with
//! `--arm`. `--dry-run` writes the outgoing audio to a WAV file instead of keying anything.

use crate::source::{SourceArgs, parse_hz};
use sdr_packet::ax25::Address;
use sdr_packet::{Config, Input, Limits, Output};
use sdr_rig::{Link, Operator};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

#[derive(clap::Args)]
pub struct PacketBbsArgs {
    /// The BBS's telnet listener (OxideBBS listens on 127.0.0.1:2323 by default).
    #[arg(long, default_value = "127.0.0.1:2323")]
    pub bbs: String,
    /// Your callsign and the gateway's SSID, e.g. OZ1ABC-1 (without an SSID: -1).
    #[arg(long, env = "RUSTSDR_CALL")]
    pub call: String,
    /// Your licence: `amateur` (needed to transmit), or `none` (listen only).
    #[arg(long, env = "RUSTSDR_LICENCE")]
    pub licence: String,
    /// The packet channel, e.g. 144.6625M. Not 144.800 (APRS): use your band plan's packet segment.
    #[arg(long, value_parser = parse_hz)]
    pub dial: f64,
    /// rigctld address (`rigctld -m <model> -r <port>` must be running); `rigctld://` may prefix it.
    #[arg(long, default_value = sdr_rig::rigctld::DEFAULT_ADDR, conflicts_with = "vox")]
    pub rig: String,
    /// No CAT: the rig keys on the audio (VOX); set its dial and FM mode by hand.
    #[arg(long)]
    pub vox: bool,
    /// Receive from `soundcard` (the rig's audio out) or `sdr` (a receiver in NFM; see --device).
    #[arg(long, default_value = "soundcard")]
    pub input: String,
    /// Sound input wired to the rig (see `rustsdr devices`); default: system default.
    #[arg(long)]
    pub audio_in: Option<String>,
    /// Sound output wired to the rig; default: system default.
    #[arg(long)]
    pub audio_out: Option<String>,
    /// Audio level 0–1 to the rig. Start low; too much overdeviates the FM signal.
    #[arg(long, default_value_t = 0.3)]
    pub level: f32,
    /// Answer callers automatically. Without it the station only listens.
    #[arg(long)]
    pub arm: bool,
    /// Write the outgoing audio to --out instead of keying (checks still apply).
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long, default_value = "packet-bbs.wav")]
    pub out: PathBuf,
    /// KISS TNC address; `off` to disable. Loopback only unless --kiss-any.
    #[arg(long, default_value = "127.0.0.1:8001")]
    pub kiss: String,
    /// Allow a KISS address other computers can reach (they could then key your rig).
    #[arg(long)]
    pub kiss_any: bool,
    /// Callers at once.
    #[arg(long, default_value_t = 2)]
    pub max_sessions: usize,
    /// Close a session after this many seconds without traffic.
    #[arg(long, default_value_t = 600.0)]
    pub idle: f64,
    /// Pass the BBS's ANSI colours and CP437 through (default: plain ASCII, which radio prefers).
    #[arg(long)]
    pub raw: bool,
    /// Only these callsigns (comma-separated, no SSID) may connect.
    #[arg(long, value_delimiter = ',')]
    pub allow: Vec<String>,
    /// These callsigns may not connect.
    #[arg(long, value_delimiter = ',')]
    pub deny: Vec<String>,
    /// Most of every 10 minutes the transmitter may be keyed, percent.
    #[arg(long, default_value_t = 50.0)]
    pub duty: f64,
    /// 1200 (AFSK) or 9600 (G3RUH, through the rig's 9600 data port; a 25 kHz channel, 2 m and up).
    #[arg(long, default_value_t = 1200)]
    pub baud: u32,
    /// Accept and use AX.25 2.2 modulo 128 links (SABME, XID): wider windows for fast links.
    #[arg(long)]
    pub mod128: bool,
    /// Repeat frames whose next digipeater is the gateway's callsign-SSID (only with --arm).
    #[arg(long)]
    pub digipeat: bool,
    /// Send a UI beacon with your callsign every this many minutes (only with --arm; at least 10).
    #[arg(long)]
    pub beacon: Option<f64>,
    /// The beacon's text after your callsign.
    #[arg(long, default_value = "packet gateway to a BBS")]
    pub beacon_text: String,
    #[command(flatten)]
    pub source: SourceArgs,
}

pub fn run(a: &PacketBbsArgs, stop: &AtomicBool) -> Result<(), String> {
    let amateur = match a.licence.to_ascii_lowercase().as_str() {
        "amateur" => true,
        "none" => false,
        _ => return Err("--licence must be amateur or none".into()),
    };
    let mut call = Address::parse(&a.call)?;
    if !a.call.contains('-') {
        call.ssid = 1;
    }
    let op = Operator { call: call.call.clone(), grid: String::new(), amateur };
    let mut cfg = Config::new(call.clone(), &a.bbs);
    cfg.plain = !a.raw;
    cfg.max_sessions = a.max_sessions;
    cfg.idle_s = a.idle;
    cfg.allow = a.allow.clone();
    cfg.deny = a.deny.clone();
    cfg.kiss = (a.kiss != "off").then(|| a.kiss.clone());
    cfg.baud = a.baud;
    cfg.link.modulo128 = a.mod128;
    cfg.digipeat = a.digipeat;
    cfg.beacon_min = a.beacon.unwrap_or(0.0);
    cfg.beacon_text = a.beacon_text.clone();
    if cfg.beacon_min > 0.0 && cfg.beacon_min < 10.0 {
        eprintln!("Beacon every 10 minutes (the shortest allowed).");
    }
    let limits = Limits { duty: (a.duty / 100.0).clamp(0.0, 1.0), ..Limits::default() };
    let output = if a.dry_run {
        Output::DryRun { path: a.out.clone(), level: a.level }
    } else if a.vox {
        eprintln!("VOX: set the rig to {:.4} MHz FM yourself.", a.dial / 1e6);
        Output::Rig { link: Link::Vox, audio_out: a.audio_out.clone(), level: a.level }
    } else {
        Output::Rig { link: Link::Cat(a.rig.trim_start_matches("rigctld://").to_string()), audio_out: a.audio_out.clone(), level: a.level }
    };
    let (input, feed) = match a.input.as_str() {
        "soundcard" => (Input::SoundCard(a.audio_in.clone()), None),
        "sdr" => {
            let (tx, rx) = mpsc::channel();
            (Input::Feed(rx), Some(tx))
        }
        other => return Err(format!("--input {other}: use soundcard or sdr")),
    };
    let h = sdr_packet::start(cfg, op, a.dial, limits, input, output, a.kiss_any, || {})?;
    h.set_armed(a.arm || a.dry_run);
    let s = h.status();
    if let Some(k) = &s.kiss {
        eprintln!("KISS TNC on {k}");
    }
    if let Some(e) = &s.error {
        eprintln!("Listening only, cannot transmit: {e}");
    }
    eprintln!("Gateway {call} → BBS {}{}. Ctrl-C to stop.", a.bbs, if a.arm || a.dry_run { "" } else { " (listening only: add --arm to answer callers)" });
    // The SDR receiver runs here; the station takes its audio.
    let sdr = feed.map(|tx| {
        let mut src = a.source.clone();
        let centre = src.freq.unwrap_or(a.dial - 250e3);
        src.freq = Some(centre);
        let radio = crate::source::RadioArgs { mode: Some(sdr_ch_radio::Mode::Nfm), bandwidth: Some(if a.baud == 9600 { 25e3 } else { 12.5e3 }), offset: Some(a.dial - centre), squelch: None, volume: 1.0, decode: Vec::new() };
        (src, radio, tx)
    });
    let printer = |seen: &mut u64| {
        let s = h.status();
        let new = (s.monitor_total - *seen).min(s.monitor.len() as u64) as usize;
        for line in &s.monitor[s.monitor.len() - new..] {
            println!("{line}");
        }
        *seen = s.monitor_total;
        s
    };
    let mut seen = 0;
    match sdr {
        Some((src, radio, tx)) => {
            let mut session = sdr_session::Session::new(crate::source::registry(Default::default()));
            crate::source::open(&mut session, &src, Some(&radio))?;
            let mut engine = sdr_session::Engine::from_session(session);
            let rate = sdr_ch_radio::AUDIO_RATE;
            engine.set_audio(Box::new(move |mix| {
                let mono: Vec<f32> = mix.as_chunks::<2>().0.iter().map(|[l, r]| (l + r) / 2.0).collect();
                let _ = tx.send((rate, mono));
            }));
            let (_cmd, cmds) = mpsc::channel();
            let mut last = std::time::Instant::now();
            crate::source::run_engine(engine, &cmds, None, stop, |_| {
                if last.elapsed() > Duration::from_millis(200) {
                    last = std::time::Instant::now();
                    printer(&mut seen);
                }
            })?;
        }
        None => {
            while !stop.load(Ordering::Relaxed) {
                if !printer(&mut seen).running {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    let s = h.status();
    drop(h);
    if let Some(e) = s.error.filter(|_| !s.running) {
        return Err(e);
    }
    if a.dry_run {
        eprintln!("{} burst(s) written to {} (nothing transmitted)", s.log.len(), a.out.display());
    }
    Ok(())
}
