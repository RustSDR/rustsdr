//! Opening a source and a radio channel from command-line options; `devices`, `listen`, `record`.

use sdr_ch_radio::{Mode, Settings as RadioSettings};
use sdr_core::iq::IqFormat;
use sdr_core::{Command, Complex32, DeviceInfo, Event};
use sdr_dev_file::FileDevices;
use sdr_plugin_api::Registry;
use sdr_session::{Engine, Session};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub fn registry(files: FileDevices) -> Registry {
    let mut reg = Registry::default();
    sdr_dev_file::register(&mut reg, files);
    sdr_dev_demo::register(&mut reg);
    sdr_dev_rtlsdr::register(&mut reg);
    sdr_dev_hackrf::register(&mut reg);
    sdr_dev_airspy::register(&mut reg);
    sdr_dev_airspyhf::register(&mut reg);
    sdr_dev_msi2500::register(&mut reg);
    sdr_dev_soapy::register(&mut reg);
    sdr_dev_rtltcp::register(&mut reg);
    sdr_dev_node::register(&mut reg);
    sdr_dev_rawiq::register(&mut reg);
    sdr_dev_remote::register(&mut reg);
    if let Ok(code) = std::env::var("RUSTSDR_NODE_CODE") {
        sdr_dev_node::set_key("*", &code);
    }
    channels(&mut reg);
    sdr_ch_flow::register(&mut reg, decoders);
    reg
}

/// Every decoder but the flowgraph: what a flowgraph's Decoder block can run.
fn decoders() -> Registry {
    let mut reg = Registry::default();
    channels(&mut reg);
    reg
}

fn channels(reg: &mut Registry) {
    sdr_ch_radio::register(reg);
    sdr_ch_analyser::register(reg); // the analyze_signal MCP tool
    sdr_ch_adsb::register(reg);
    sdr_ch_ism::register(reg);
    sdr_ch_js8::register(reg);
    sdr_ch_ft8::register(reg);
    sdr_ch_wspr::register(reg);
    sdr_ch_aprs::register(reg);
    sdr_ch_ais::register(reg);
    sdr_ch_lora::register(reg);
    sdr_ch_pager::register(reg);
    sdr_ch_tones::register(reg);
    sdr_ch_dmr::register(reg);
    sdr_ch_acars::register(reg);
    sdr_ch_fsk::register(reg);
    sdr_ch_psk::register(reg);
    sdr_ch_timesig::register(reg);
    sdr_ch_freedv::register(reg);
    sdr_ch_cubesat::register(reg);
    sdr_ch_atv::register(reg);
    sdr_ch_dab::register(reg);
    sdr_ch_wxsat::register(reg);
    sdr_ch_cellscan::register(reg);
    sdr_ch_sstv::register(reg);
    sdr_ch_packets::register(reg);
    sdr_ch_dect::register(reg);
    sdr_ch_dvbt::register(reg);
    sdr_ch_sonde::register(reg);
    sdr_ch_sarsat::register(reg);
    sdr_ch_iridium::register(reg);
    sdr_ch_satdoppler::register(reg);
    sdr_ch_vor::register(reg);
    sdr_ch_gsm::register(reg);
    sdr_ch_drm::register(reg);
    sdr_ch_gnss::register(reg);
    sdr_ch_tetra::register(reg);
    sdr_ch_stdc::register(reg);
}

#[derive(clap::Args, Clone)]
pub struct SourceArgs {
    /// rtlsdr, hackrf, msi2500 (optionally `driver:ID` from `rustsdr devices`), `rtltcp://HOST:PORT`, `rsptcp://HOST:PORT` (rsp_tcp -E), `kiwi://HOST[:PORT]` (a KiwiSDR), `sdrpp://HOST[:PORT]` (an SDR++ Server), `node://HOST[:PORT][/ID]` (a rustsdr-node; pairing code in RUSTSDR_NODE_CODE), a raw IQ stream (`iqtcp://HOST:PORT?fmt=cs16&rate=…&freq=…`, `iqudp://HOST:PORT?…`, `soundiq://[INPUT]?freq=…`, `loopback://NAME`), `demo`, or an IQ file path.
    #[arg(long, short, default_value = "rtlsdr")]
    pub device: String,
    /// Centre frequency, e.g. 100.8M, 433.92e6, 7074k.
    #[arg(long, short, value_parser = parse_hz)]
    pub freq: Option<f64>,
    /// Sample rate, e.g. 2.048M.
    #[arg(long, short, value_parser = parse_hz)]
    pub rate: Option<f64>,
    /// Tuner gain in dB, or `auto`.
    #[arg(long, short)]
    pub gain: Option<String>,
    /// Any device setting as key=value (e.g. ppm=3, bias_tee=true, amp=true, direct_sampling=2).
    #[arg(long = "set", value_name = "KEY=VALUE")]
    pub sets: Vec<String>,
}

#[derive(clap::Args, Clone)]
pub struct RadioArgs {
    /// wfm, nfm, am, dsb, usb, lsb or cw. Default wfm; with --decode and no mode, only the
    /// decoders' own sound is heard.
    #[arg(long, short, value_parser = parse_mode)]
    pub mode: Option<Mode>,
    /// Channel bandwidth (default depends on the mode).
    #[arg(long, value_parser = parse_hz)]
    pub bandwidth: Option<f64>,
    /// Listen this far from the centre frequency (moves the station off the receiver's DC spike).
    #[arg(long, value_parser = parse_hz, allow_negative_numbers = true)]
    pub offset: Option<f64>,
    /// Mute below this level, dBFS (e.g. -60).
    #[arg(long, allow_negative_numbers = true)]
    pub squelch: Option<f32>,
    /// 0–2.
    #[arg(long, default_value_t = 1.0)]
    pub volume: f32,
    /// Also run this decoder on the station (tones, pager, aprs, ism, ais, …); repeatable. Decoded messages are printed as JSON lines on stdout.
    /// Settings follow a colon as JSON, e.g. `acars:{"mode":"vdl2"}`.
    #[arg(long, value_name = "PLUGIN")]
    pub decode: Vec<String>,
}

/// Ways other programs can drive or hear the receiver (gqrx-compatible).
#[derive(clap::Args, Clone, Default)]
pub struct InteropArgs {
    /// Run a gqrx-compatible rigctl server (gpredict, Hamlib clients, scripts) on this local TCP port.
    #[arg(long, num_args = 0..=1, default_missing_value = "7356", value_name = "PORT")]
    pub rigctl: Option<u16>,
    /// Also stream audio over UDP as gqrx does (S16LE mono 48 kHz), e.g. 127.0.0.1:7355.
    #[arg(long, value_name = "HOST:PORT")]
    pub udp: Option<String>,
    /// With --decode adsb: serve each Mode S frame in the Beast binary format on this TCP port, as
    /// dump1090 does on 30005, for feeders and tar1090/readsb clients. A port is this computer only;
    /// HOST:PORT (e.g. 0.0.0.0:30005) lets other computers in.
    #[arg(long, num_args = 0..=1, default_missing_value = "30005", value_name = "[HOST:]PORT")]
    pub beast: Option<String>,
    /// With --decode adsb: serve BaseStation (SBS) text lines on this TCP port, as dump1090 does on
    /// 30003, for Virtual Radar Server, PlanePlotter and the like. Same addresses as --beast.
    #[arg(long, num_args = 0..=1, default_missing_value = "30003", value_name = "[HOST:]PORT")]
    pub sbs: Option<String>,
}

/// A running rigctl server and the rig state to feed events into; keep both alive.
pub type Rigctl = (Arc<Mutex<sdr_rigctl::Rig>>, sdr_rigctl::net::Server);

impl InteropArgs {
    /// Starts the rigctl server (on loopback: it can retune the radio) primed with `seen` events.
    pub fn start_rigctl(&self, seen: &[Event], commands: mpsc::Sender<Command>) -> Result<Option<Rigctl>, String> {
        let Some(port) = self.rigctl else { return Ok(None) };
        let rig = Arc::new(Mutex::new(sdr_rigctl::Rig::new()));
        seen.iter().for_each(|e| rig.lock().unwrap().update(e));
        let server = sdr_rigctl::net::spawn(("127.0.0.1", port), rig.clone(), move |c| _ = commands.send(c)).map_err(|e| format!("rigctl port {port}: {e}"))?;
        eprintln!("rigctl (gqrx-compatible) on {}", server.addr());
        Ok(Some((rig, server)))
    }

    /// Starts the ADS-B Beast and SBS servers asked for; feed it every event.
    pub fn start_feed(&self) -> Result<sdr_ch_adsb::feed::Feed, String> {
        sdr_ch_adsb::feed::Feed::start(self.beast.as_deref(), self.sbs.as_deref())
    }

    /// Wraps `sink` so the same audio also goes out over UDP when `--udp` is given.
    pub fn with_udp(&self, mut sink: sdr_session::AudioSink) -> Result<sdr_session::AudioSink, String> {
        let Some(target) = &self.udp else { return Ok(sink) };
        let mut udp = sdr_audio::UdpAudio::new(target.as_str()).map_err(|e| format!("UDP audio to {target}: {e}"))?;
        eprintln!("UDP audio (S16LE mono 48 kHz) → {target}");
        Ok(Box::new(move |mix| {
            udp.send_stereo(mix);
            sink(mix);
        }))
    }
}

/// "100.8M", "433.92e6", "7074k", "1.2G", "2048000".
pub fn parse_hz(s: &str) -> Result<f64, String> {
    let t = s.trim().trim_end_matches(['H', 'h', 'z', 'Z']).trim();
    let (num, mult) = match t.chars().last() {
        Some('k' | 'K') => (&t[..t.len() - 1], 1e3),
        Some('M' | 'm') => (&t[..t.len() - 1], 1e6),
        Some('G' | 'g') => (&t[..t.len() - 1], 1e9),
        _ => (t, 1.0),
    };
    num.trim().parse::<f64>().map(|v| v * mult).map_err(|_| format!("not a frequency: {s} (try 100.8M or 433.92e6)"))
}

pub fn parse_mode(s: &str) -> Result<Mode, String> {
    Mode::ALL.into_iter().find(|m| format!("{m:?}").eq_ignore_ascii_case(s)).ok_or(format!("unknown mode {s}; use wfm, nfm, am, dsb, usb, lsb or cw"))
}

/// (driver, id) for a `--device` value.
fn resolve(device: &str) -> (String, String) {
    match device.split_once(':') {
        _ if device == "demo" => ("demo".into(), "demo".into()),
        _ if device.starts_with("rtltcp://") => ("rtltcp".into(), device.into()),
        _ if device.starts_with("rsptcp://") => ("rsptcp".into(), device.into()),
        Some((d, _)) if sdr_dev_remote::DRIVERS.iter().any(|(r, _)| *r == d) => (d.into(), device.into()),
        _ if device.starts_with("node://") => ("node".into(), device.into()),
        Some((d, _)) if sdr_dev_rawiq::DRIVERS.contains(&d) => (d.into(), device.into()),
        Some((d @ ("rtlsdr" | "hackrf" | "msi2500" | "demo"), id)) => (d.into(), id.into()),
        _ if ["rtlsdr", "hackrf", "msi2500"].contains(&device) => (device.into(), String::new()),
        _ => ("file".into(), device.into()),
    }
}

/// Device settings after applying `--gain` and `--set` to the device's current ones; `None` if unchanged.
fn merged_settings(current: &Value, args: &SourceArgs) -> Result<Option<Value>, String> {
    if args.gain.is_none() && args.sets.is_empty() {
        return Ok(None);
    }
    let mut s = current.clone();
    if !s.is_object() {
        return Err("this source has no settings".into());
    }
    if let Some(g) = &args.gain {
        let auto = g.eq_ignore_ascii_case("auto");
        let db: Option<f64> = if auto { None } else { Some(g.parse().map_err(|_| format!("gain must be a number of dB or `auto`, not {g}"))?) };
        if s.get("gain_db").is_some() {
            s["gain_db"] = db.map_or(Value::Null, Value::from);
        } else if s.get("lna_db").is_some() {
            // HackRF: give the RF stage up to 40 dB in 8 dB steps, the rest to the IF stage.
            let g = db.ok_or("this device has no automatic gain")?;
            let lna = ((g * 0.4).clamp(0.0, 40.0) as u64) / 8 * 8;
            s["lna_db"] = lna.into();
            s["vga_db"] = ((g - lna as f64).clamp(0.0, 62.0) as u64 / 2 * 2).into();
        } else {
            return Err("this device has no gain setting".into());
        }
    }
    for kv in &args.sets {
        let (k, v) = kv.split_once('=').ok_or(format!("--set needs KEY=VALUE, got {kv}"))?;
        if s.get(k).is_none() {
            return Err(format!("unknown setting {k}; this device has: {}", s.as_object().unwrap().keys().cloned().collect::<Vec<_>>().join(", ")));
        }
        s[k] = serde_json::from_str(v).unwrap_or(Value::String(v.into()));
    }
    Ok(Some(s))
}

/// Errors from the events, as one message.
fn check(events: &[Event]) -> Result<(), String> {
    let errors: Vec<&str> = events.iter().filter_map(|e| if let Event::Error(e) = e { Some(e.as_str()) } else { None }).collect();
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

/// Opens the source in a session, adds one radio channel and starts it. Returns the events seen.
pub fn open(session: &mut Session, src: &SourceArgs, radio: Option<&RadioArgs>) -> Result<Vec<Event>, String> {
    let (driver, id) = resolve(&src.device);
    session.handle(Command::OpenDevice { driver, id });
    let mut seen = session.drain_events();
    check(&seen)?;
    if let Some(r) = src.rate {
        session.handle(Command::SetSampleRate { hz: r });
    }
    if let Some(f) = src.freq {
        session.handle(Command::SetFrequency { hz: f });
    }
    let current = seen.iter().rev().find_map(|e| if let Event::DeviceCaps { settings, .. } = e { Some(settings.clone()) } else { None }).unwrap_or(Value::Null);
    if let Some(s) = merged_settings(&current, src)? {
        session.handle(Command::SetDeviceSettings(s));
    }
    // ADS-B: a tuner's own AGC buries the short replies; without --gain, the top gain as dump1090 uses.
    if src.gain.is_none()
        && radio.is_some_and(|r| r.decode.iter().any(|d| d == "adsb"))
        && current.get("gain_db").is_some_and(Value::is_null)
        && let Some(top) = current["gains_db"].as_array().and_then(|g| g.iter().filter_map(Value::as_f64).reduce(f64::max))
    {
        let mut s = current.clone();
        s["gain_db"] = top.into();
        session.handle(Command::SetDeviceSettings(s));
    }
    if let Some(r) = radio {
        // A radio beside a decoder mixed its noise into the decoder's sound (DAB+ seemed to play).
        if let Some(mode) = r.mode.or(r.decode.is_empty().then_some(Mode::Wfm)) {
            let settings = RadioSettings { mode, bandwidth_hz: r.bandwidth.unwrap_or(mode.default_bandwidth()), volume: r.volume, squelch_db: r.squelch, ..Default::default() };
            session.handle(Command::AddChannel { plugin: "radio".into(), offset_hz: r.offset.unwrap_or(0.0), settings: serde_json::to_value(settings).expect("radio settings") });
        }
        for d in &r.decode {
            let (plugin, settings) = match d.split_once(':') {
                Some((p, json)) => (p, serde_json::from_str(json).map_err(|e| format!("--decode {p}: settings are not JSON ({e})"))?),
                None => (d.as_str(), Value::Null),
            };
            session.handle(Command::AddChannel { plugin: plugin.into(), offset_hz: r.offset.unwrap_or(0.0), settings });
        }
    }
    session.handle(Command::SetRunning(true));
    let more = session.drain_events();
    check(&more)?;
    seen.extend(more);
    Ok(seen)
}

pub fn list_devices() -> Result<(), String> {
    let reg = registry(FileDevices::default());
    println!("SDR devices:");
    let mut any = false;
    for p in reg.devices() {
        for d in p.enumerate() {
            any = true;
            println!("  {}:{}  {}", d.driver, d.id, d.label);
        }
    }
    if !any {
        println!("  (none found; `--device demo` works without hardware)");
    }
    println!("Sound outputs:");
    for o in sdr_audio::outputs() {
        println!("  {o}");
    }
    Ok(())
}

/// Runs an engine in real time until `stop`, `seconds`, or an error, applying `commands` as they
/// arrive. `tick` sees every event.
pub fn run_engine(mut engine: Engine, commands: &mpsc::Receiver<Command>, seconds: Option<f64>, stop: &AtomicBool, mut tick: impl FnMut(&Event)) -> Result<(), String> {
    let start = Instant::now();
    let mut last = start;
    while !stop.load(Ordering::Relaxed) && seconds.is_none_or(|s| start.elapsed().as_secs_f64() < s) {
        while let Ok(cmd) = commands.try_recv() {
            engine.handle(cmd);
        }
        let now = Instant::now();
        let events = engine.step((now - last).as_secs_f64());
        last = now;
        for e in &events {
            if let Event::Error(msg) = e {
                return Err(msg.clone());
            }
            tick(e);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn listen(src: &SourceArgs, radio: &RadioArgs, interop: &InteropArgs, out: Option<PathBuf>, seconds: Option<f64>, output: Option<String>, scan: &[f64], stop: &AtomicBool) -> Result<(), String> {
    let mut session = Session::new(registry(FileDevices::default()));
    let seen = open(&mut session, src, Some(radio))?;
    let mut engine = Engine::from_session(session);
    let (tx, rx) = mpsc::channel();
    let retune = tx.clone();
    let rigctl = interop.start_rigctl(&seen, tx)?;
    let feed = interop.start_feed()?;
    // --scan: the shared scanner, fed the squelch; the level counts 0.3 s after a retune.
    let list: Vec<(f64, bool)> = scan.iter().map(|&hz| (hz, false)).collect();
    let mut scanner = sdr_session::scan::Scanner::new(0.6, 3.0);
    let (began, mut tuned_at, mut open_now) = (Instant::now(), 0.0, false);
    let rate = sdr_ch_radio::AUDIO_RATE as u32;
    // The sound card stream must stay alive on this thread.
    let mut _sound = None;
    match &out {
        Some(path) => {
            let spec = hound::WavSpec { channels: 2, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(path, spec).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
            engine.set_audio(interop.with_udp(Box::new(move |mix| mix.iter().for_each(|s| _ = w.write_sample((s * 32767.0) as i16))))?);
        }
        None => {
            let (sound, mut producer) = sdr_audio::start(rate, 0.5, output.as_deref())?;
            _sound = Some(sound);
            engine.set_audio(interop.with_udp(Box::new(move |mix| mix.iter().take(producer.slots() & !1).for_each(|&s| _ = producer.push(s))))?);
        }
    }
    eprintln!("Listening{}. Ctrl-C to stop.", out.as_ref().map(|p| format!(" → {}", p.display())).unwrap_or_default());
    let (mut center, mut offset) = (src.freq.unwrap_or(0.0), radio.offset.unwrap_or(0.0));
    let mut last_print = Instant::now();
    let names = crate::radioid::annotator();
    run_engine(engine, &rx, seconds, stop, |e| {
        if let Some((rig, _)) = &rigctl {
            rig.lock().unwrap().update(e);
        }
        if let Event::Plugin(p) = e {
            feed.send(&p.kind, &p.payload);
        }
        // Decoded messages (from --decode) go to stdout as JSON lines; status stays on stderr.
        if let Event::Plugin(p) = e
            && sdr_dev_node::proto::is_message(&p.kind)
        {
            eprintln!();
            let mut data = p.payload.clone();
            if p.kind == "remote_id" {
                sdr_remoteid::coarse_operator(&mut data); // a drone pilot's position is personal data
            }
            if let Some(f) = names.as_ref().filter(|_| p.kind == "digital") {
                f(&mut data);
            }
            println!("{}", serde_json::json!({ "kind": p.kind, "t": crate::radar::now_unix(), "data": data }));
        }
        if !list.is_empty()
            && let Event::Plugin(p) = e
            && p.kind == "level"
        {
            let now = began.elapsed().as_secs_f64();
            let open = p.payload["open"].as_bool() == Some(true);
            if now - tuned_at > 0.3 && open != open_now {
                open_now = open;
                scanner.heard(now, open);
            }
            if let Some((_, hz)) = scanner.tick(now, &list) {
                (tuned_at, open_now) = (now, false);
                _ = retune.send(Command::SetFrequency { hz: hz - offset });
            }
        }
        match e {
            Event::FrequencyChanged { hz } => center = *hz,
            Event::ChannelAdded { offset_hz, .. } => offset = *offset_hz,
            Event::Plugin(p) if p.kind == "level" && last_print.elapsed() > Duration::from_millis(250) => {
                last_print = Instant::now();
                let db = p.payload["db"].as_f64().unwrap_or(-120.0);
                let bar = "█".repeat(((db + 100.0) / 5.0).clamp(0.0, 20.0) as usize);
                eprint!("\r{:.4} MHz  {:>6.1} dBFS  {bar:<20}{}", (center + offset) / 1e6, db, if p.payload["open"].as_bool() == Some(false) { "  (squelched)" } else { "" });
                let _ = std::io::stderr().flush();
            }
            _ => {}
        }
    })?;
    eprintln!();
    Ok(())
}

/// Opens the device alone (no session) with the rate, frequency and settings asked for.
pub fn open_device(src: &SourceArgs) -> Result<Box<dyn sdr_core::Device>, String> {
    let reg = registry(FileDevices::default());
    let (driver, id) = resolve(&src.device);
    let plugin = reg.device(&driver).ok_or(format!("no driver {driver}"))?;
    let inner = plugin.open(&DeviceInfo { driver, id, label: String::new() }).map_err(|e| e.to_string())?;
    // Same wrapper as the session's: `--set converter_hz=…` shifts tuning for an LNB or up-converter.
    let mut dev: Box<dyn sdr_core::Device> = Box::new(sdr_session::converter::Converter::new(inner));
    if let Some(r) = src.rate {
        dev.set_sample_rate(r).map_err(|e| e.to_string())?;
    }
    // Settings before the frequency, so a converter offset applies to it.
    if let Some(s) = merged_settings(&dev.settings(), src)? {
        dev.set_settings(s).map_err(|e| e.to_string())?;
    }
    if let Some(f) = src.freq {
        dev.set_frequency(f).map_err(|e| e.to_string())?;
    }
    Ok(dev)
}

/// Raw IQ to a file. The format follows the extension; the name keeps rate and frequency for playback.
pub fn record(src: &SourceArgs, out: &Path, seconds: f64, stop: &AtomicBool) -> Result<(), String> {
    let mut dev = open_device(src)?;
    let (rate, freq) = (dev.sample_rate(), dev.frequency());
    let ext = out.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mut wav = None;
    let mut raw = None;
    match ext.as_str() {
        "wav" => {
            let spec = hound::WavSpec { channels: 2, sample_rate: rate as u32, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            wav = Some(hound::WavWriter::create(out, spec).map_err(|e| e.to_string())?);
        }
        "cu8" | "cs8" | "cs16" | "cf32" | "raw" => raw = Some(std::io::BufWriter::new(std::fs::File::create(out).map_err(|e| format!("cannot write {}: {e}", out.display()))?)),
        _ => return Err("use .cu8, .cs8, .cs16, .cf32 or .wav".into()),
    }
    eprintln!("Recording {:.3} MHz at {:.3} MS/s for {seconds} s → {}", freq / 1e6, rate / 1e6, out.display());
    let mut buf = vec![Complex32::default(); (rate / 20.0) as usize];
    let total = (seconds * rate) as usize;
    let mut done = 0;
    let mut bytes = Vec::new();
    while done < total && !stop.load(Ordering::Relaxed) {
        let n = dev.read(&mut buf).map_err(|e| e.to_string())?.min(total - done);
        if let Some(w) = &mut wav {
            for s in &buf[..n] {
                w.write_sample((s.re.clamp(-1.0, 1.0) * 32767.0) as i16).map_err(|e| e.to_string())?;
                w.write_sample((s.im.clamp(-1.0, 1.0) * 32767.0) as i16).map_err(|e| e.to_string())?;
            }
        }
        if let Some(f) = &mut raw {
            bytes.clear();
            // .raw is cf32.
            sdr_core::iq::encode(IqFormat::parse(&ext).unwrap_or(IqFormat::Cf32), &buf[..n], &mut bytes);
            f.write_all(&bytes).map_err(|e| e.to_string())?;
        }
        done += n;
        eprint!("\r{:.1} / {seconds} s", done as f64 / rate);
    }
    if let Some(w) = wav {
        w.finalize().map_err(|e| e.to_string())?;
    }
    if let Some(mut f) = raw {
        f.flush().map_err(|e| e.to_string())?;
    }
    eprintln!("\nPlay it back with: rustsdr listen --device \"{}?rate={rate}&freq={freq}&fmt={ext}\" --mode …", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequencies_parse() {
        assert_eq!(parse_hz("100.8M"), Ok(100.8e6));
        assert_eq!(parse_hz("433.92e6"), Ok(433.92e6));
        assert_eq!(parse_hz("7074k"), Ok(7.074e6));
        assert_eq!(parse_hz("1.2 GHz"), Ok(1.2e9));
        assert_eq!(parse_hz("2048000"), Ok(2.048e6));
        assert!(parse_hz("fm").is_err());
        assert_eq!(parse_mode("USB"), Ok(Mode::Usb));
        let id = "iqudp://127.0.0.1:5000?rate=1e6";
        assert_eq!(resolve(id), ("iqudp".into(), id.into()));
        assert_eq!(resolve("capture.cu8"), ("file".into(), "capture.cu8".into()));
        assert_eq!(resolve("kiwi://sdr.example.org"), ("kiwi".into(), "kiwi://sdr.example.org".into()));
        assert_eq!(resolve("rsptcp://pi:1234").0, "rsptcp");
    }

    #[test]
    fn gain_maps_to_each_device() {
        let args = |g: &str, sets: &[&str]| SourceArgs { device: String::new(), freq: None, rate: None, gain: Some(g.into()), sets: sets.iter().map(|s| s.to_string()).collect() };
        let rtl = serde_json::json!({"gain_db": null, "ppm": 0});
        assert_eq!(merged_settings(&rtl, &args("30", &["ppm=3"])).unwrap().unwrap(), serde_json::json!({"gain_db": 30.0, "ppm": 3}));
        assert_eq!(merged_settings(&rtl, &args("auto", &[])).unwrap().unwrap()["gain_db"], Value::Null);
        let hackrf = serde_json::json!({"lna_db": 16, "vga_db": 20});
        assert_eq!(merged_settings(&hackrf, &args("50", &[])).unwrap().unwrap(), serde_json::json!({"lna_db": 16, "vga_db": 34}));
        assert!(merged_settings(&rtl, &args("30", &["nope=1"])).is_err());
    }

    #[test]
    fn demo_listens_to_wav() {
        let dir = std::env::temp_dir().join("rustsdr_cli_test.wav");
        let src = SourceArgs { device: "demo".into(), freq: None, rate: None, gain: None, sets: vec![] };
        let radio = RadioArgs { mode: Some(Mode::Wfm), bandwidth: None, offset: Some(200e3), squelch: None, volume: 1.0, decode: vec![] };
        listen(&src, &radio, &InteropArgs::default(), Some(dir.clone()), Some(3.0), None, &[], &AtomicBool::new(false)).unwrap();
        let r = hound::WavReader::open(&dir).unwrap();
        // ~144k expected; start-up latency eats some of the real-time seconds (much more on a slow CI machine).
        assert!(r.duration() > 20_000, "{} samples", r.duration());
    }

    /// `listen --scan` with the squelch shut: it hops between the listed frequencies (rigctl's `f`
    /// shows where it is).
    #[test]
    fn scan_hops_while_squelched() {
        use std::io::{BufRead, BufReader};
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let interop = InteropArgs { rigctl: Some(port), ..Default::default() };
        let wav = std::env::temp_dir().join("rustsdr_scan_test.wav");
        // Runs until the test has seen both frequencies (a slow machine takes a while to start).
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let listener = std::thread::spawn(move || {
            let src = SourceArgs { device: "demo".into(), freq: None, rate: None, gain: None, sets: vec![] };
            let radio = RadioArgs { mode: Some(Mode::Nfm), bandwidth: None, offset: Some(200e3), squelch: Some(0.0), volume: 1.0, decode: vec![] };
            listen(&src, &radio, &interop, Some(wav), Some(60.0), None, &[100.0e6, 100.5e6], &stop2)
        });
        let stream = (0..50).find_map(|_| {
            std::thread::sleep(Duration::from_millis(50));
            std::net::TcpStream::connect(("127.0.0.1", port)).ok()
        }).expect("rigctl did not start");
        let mut out = stream.try_clone().unwrap();
        let mut lines = BufReader::new(stream).lines();
        let mut seen = std::collections::BTreeSet::new();
        let until = Instant::now() + Duration::from_secs(20);
        while !(seen.contains("100000000") && seen.contains("100500000")) && Instant::now() < until {
            out.write_all(b"f\n").unwrap();
            seen.insert(lines.next().expect("rigctl closed").unwrap());
            std::thread::sleep(Duration::from_millis(100));
        }
        stop.store(true, Ordering::Relaxed);
        assert!(seen.contains("100000000") && seen.contains("100500000"), "{seen:?}");
        listener.join().unwrap().unwrap();
    }

    /// `listen --rigctl --udp` on the demo: a TCP client tunes it, and audio arrives over UDP.
    #[test]
    fn rigctl_and_udp_drive_demo() {
        use std::io::{BufRead, BufReader};
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let interop = InteropArgs { rigctl: Some(port), udp: Some(udp.local_addr().unwrap().to_string()), ..Default::default() };
        let wav = std::env::temp_dir().join("rustsdr_rigctl_test.wav");
        let listener = std::thread::spawn(move || {
            let src = SourceArgs { device: "demo".into(), freq: None, rate: None, gain: None, sets: vec![] };
            let radio = RadioArgs { mode: Some(Mode::Wfm), bandwidth: None, offset: Some(200e3), squelch: None, volume: 1.0, decode: vec![] };
            listen(&src, &radio, &interop, Some(wav), Some(3.0), None, &[], &AtomicBool::new(false))
        });
        let mut buf = [0u8; 2048];
        assert!(udp.recv(&mut buf).unwrap() > 0, "no UDP audio");
        let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut out = stream.try_clone().unwrap();
        let mut lines = BufReader::new(stream).lines();
        let mut ask = |cmd: &str, n: usize| -> Vec<String> {
            out.write_all(format!("{cmd}\n").as_bytes()).unwrap();
            (0..n).map(|_| lines.next().unwrap().unwrap()).collect()
        };
        let f: f64 = ask("f", 1)[0].parse().unwrap();
        assert_eq!(ask("m", 2), ["WFM", "200000"]);
        assert_eq!(ask(&format!("F {}", f + 100e3), 1), ["RPRT 0"]);
        assert_eq!(ask("M AM 8000", 1), ["RPRT 0"]);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(ask("f", 1)[0].parse::<f64>().unwrap(), f + 100e3);
        assert_eq!(ask("m", 2), ["AM", "8000"]);
        assert!(ask("l STRENGTH", 1)[0].parse::<f64>().unwrap() > -150.0);
        listener.join().unwrap().unwrap();
    }

    /// `listen --decode adsb --beast --sbs` on the demo's aircraft: both ports send what it decodes.
    #[test]
    fn adsb_outputs_serve_demo_aircraft() {
        use std::io::{BufRead, BufReader, Read};
        let free = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (beast, sbs) = (free(), free());
        let interop = InteropArgs { beast: Some(beast.to_string()), sbs: Some(sbs.to_string()), ..Default::default() };
        let wav = std::env::temp_dir().join("rustsdr_adsb_feed_test.wav");
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let listener = std::thread::spawn(move || {
            let src = SourceArgs { device: "demo".into(), freq: Some(1090e6), rate: Some(2.4e6), gain: None, sets: vec![] };
            let radio = RadioArgs { mode: None, bandwidth: None, offset: None, squelch: None, volume: 1.0, decode: vec!["adsb".into()] };
            listen(&src, &radio, &interop, Some(wav), Some(60.0), None, &[], &stop2)
        });
        let connect = |port: u16| {
            let s = (0..100).find_map(|_| {
                std::thread::sleep(Duration::from_millis(50));
                std::net::TcpStream::connect(("127.0.0.1", port)).ok()
            }).expect("ADS-B output did not start");
            s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
            s
        };
        let (mut b, s) = (connect(beast), connect(sbs));
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        let mut head = [0u8; 2];
        b.read_exact(&mut head).unwrap();
        stop.store(true, Ordering::Relaxed);
        assert!(line.starts_with("MSG,") && line.ends_with("\r\n"), "{line:?}");
        assert_eq!(head[0], 0x1a);
        assert!(matches!(head[1], b'2' | b'3'), "{head:?}");
        listener.join().unwrap().unwrap();
    }
}
