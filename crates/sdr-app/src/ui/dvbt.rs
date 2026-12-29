//! The DVB-T card's extras: the channel scan and the decoded window's body. The scan borrows the
//! radio (like the activity monitor) on the desktop and in the browser, sweeps the TV bands with `sdr_session::sweep`, and runs the
//! plugin's finder on every channel whose spectrum has the flat top of a multiplex.

use super::theme;
use super::scan;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText};
use sdr_ch_dvbt::ofdm;
use sdr_core::Command;
use serde_json::{Value, json};
use std::collections::BTreeMap;


#[derive(Default)]
pub(crate) struct Dvbt {
    /// Latest `dvbt_channel` per channel number (or rounded MHz off the raster).
    pub(crate) found: BTreeMap<u32, Value>,
    pub(crate) status: Value,
    pub(crate) services: Vec<Value>,
    /// Where Start tunes: a channel clicked in the list (else the band preset).
    pub(crate) tune: Option<f64>,
    pub(crate) recording: Option<(u16, String)>,
    scan: Option<scan::Run>,
    note: String,
    /// A live hardware-demod "watch" session piping TS to an external player.
    #[cfg(not(target_arch = "wasm32"))]
    watch: Option<Watch>,
}

/// A running hardware DVB-T watch: the radio-borrowing job pumps the stick's TS into a video player,
/// and reports through `done` when it ends (stop, player closed, or an error).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Watch {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    done: std::sync::mpsc::Receiver<Option<String>>,
}

/// Starts the first available stdin video player for the live transport stream.
#[cfg(not(target_arch = "wasm32"))]
fn spawn_player() -> Option<std::process::Child> {
    use std::process::{Command as Proc, Stdio};
    for (cmd, args) in [
        ("ffplay", &["-loglevel", "warning", "-i", "-"][..]),
        ("mpv", &["-"][..]),
        ("vlc", &["-"][..]),
    ] {
        if let Ok(c) = Proc::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            return Some(c);
        }
    }
    None
}

impl Dvbt {
    pub(crate) fn on_event(&mut self, kind: &str, p: Value) {
        match kind {
            "dvbt_channel" => {
                let key = p["channel"].as_u64().map_or_else(|| (p["freq_hz"].as_f64().unwrap_or(0.0) / 1e6).round() as u32 + 1000, |c| c as u32);
                if p["kind"] == "none" {
                    // Only keep empty channels the list already shows (so they turn "nothing").
                    if let Some(v) = self.found.get_mut(&key) {
                        *v = p;
                    }
                } else {
                    self.found.insert(key, p);
                }
            }
            "dvbt_status" => self.status = p,
            "dvbt_services" => self.services = p["services"].as_array().cloned().unwrap_or_default(),
            _ => {}
        }
    }
}

/// "ch 30 · 546 MHz · DVB-T · 8k 1/8 · 64-QAM 2/3 · cell 0x2A01 · 24 dB".
pub(crate) fn line(p: &Value) -> String {
    let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
    let mut parts = vec![
        p["channel"].as_u64().map_or("–".into(), |c| format!("ch {c}")),
        format!("{:.1} MHz", p["freq_hz"].as_f64().unwrap_or(0.0) / 1e6),
    ];
    if p["kind"] == "none" {
        parts.push("nothing found".into());
        return parts.join(" · ");
    }
    parts.push(s("kind"));
    if p["mode"].is_string() {
        parts.push(format!("{} {}", s("mode"), s("guard")));
    }
    if p["constellation"].is_string() {
        parts.push(format!("{} {}", s("constellation"), s("code_rate")));
    }
    if let Some(c) = p["cell_id"].as_u64() {
        parts.push(format!("cell 0x{c:04X}"));
    }
    if let Some(snr) = p["snr_db"].as_f64() {
        parts.push(format!("{snr:.0} dB"));
    }
    parts.join(" · ")
}

impl App {
    /// The rate the card asks the radio for: a whole multiplex if it can, else 2.4 MS/s.
    fn dvbt_rate(&mut self) {
        if let Some(r) = sdr_ch_dvbt::best_rate(&self.rig.sample_rates, 8e6)
            && r != self.rig.rate
        {
            self.rig.engine.send(Command::SetSampleRate { hz: r });
        }
    }

    /// Start: tune the radio's centre onto the channel and run the plugin there.
    pub(crate) fn dvbt_start(&mut self, hz: f64) -> Value {
        self.dvbt_rate();
        self.rig.engine.send(Command::SetFrequency { hz });
        if let Some(id) = self.rig.selected {
            self.set_offset(id, 0.0);
        }
        self.rig.view.center = 0.0;
        let bw = ofdm::channel_of(hz).and_then(ofdm::channel_hz).map_or(8e6, |c| c.1);
        let st = &mut self.rig.dec.dvbt;
        (st.status, st.services, st.recording) = (Value::Null, Vec::new(), None);
        json!({ "freq_hz": hz, "bw_hz": bw })
    }

    /// Scan button, explanation and the channels found, under the card's band picker.
    pub(crate) fn dvbt_card(&mut self, ui: &mut egui::Ui, hw: bool) {
        let full = sdr_ch_dvbt::best_rate(&self.rig.sample_rates, 8e6).is_some_and(|r| sdr_ch_dvbt::full_capable(r, 8e6));
        let why = if full {
            "This radio sees a whole channel: Start lists its programmes and can record one."
        } else {
            "This radio sees about 2 MHz of a 7.6 MHz channel: enough to find multiplexes and read their settings. Watching or recording a programme needs a wideband radio such as a HackRF (9.2 MS/s or more)."
        };
        ui.add(egui::Label::new(RichText::new(why).small().color(theme::TEXT_DIM)).wrap());
        #[cfg(not(target_arch = "wasm32"))]
        if hw && self.rig.dev_settings["tuner"] == "Fc0013" {
            self.dvbt_watch_controls(ui);
        }
        let scanning = self.rig.dec.dvbt.scan.is_some();
        ui.horizontal(|ui| {
            if scanning {
                if ui.button("■  Stop scan").clicked() {
                    self.dvbt_stop_scan();
                }
                ui.spinner();
            } else if ui
                .add_enabled(hw && self.narrow().is_none(), egui::Button::new("🔍  Scan channels"))
                .on_hover_text("Sweeps VHF 5–12 and UHF 21–48, then looks at every channel that looks like a multiplex. The radio is busy for 10–60 s.")
                .on_disabled_hover_text(self.no_scan_why())
                .clicked()
            {
                self.dvbt_scan();
            }
            ui.label(RichText::new(&self.rig.dec.dvbt.note).small().color(theme::TEXT_DIM));
        });
        let rows: Vec<(u32, Value)> = self.rig.dec.dvbt.found.iter().map(|(k, v)| (*k, v.clone())).collect();
        for (_, p) in rows {
            let colour = if p["kind"] == "none" { theme::TEXT_DIM } else { theme::GOOD };
            let resp = ui.add(egui::Label::new(RichText::new(line(&p)).monospace().color(colour)).sense(egui::Sense::click()));
            if resp.on_hover_text("Click to tune there").clicked()
                && let Some(hz) = p["freq_hz"].as_f64()
            {
                self.rig.dec.dvbt.tune = Some(hz);
                self.start_decoder("dvbt");
            }
        }
    }

    /// FC0013 hardware-demod watch: tune to a multiplex, then play it in an external video player.
    #[cfg(not(target_arch = "wasm32"))]
    fn dvbt_watch_controls(&mut self, ui: &mut egui::Ui) {
        let here = self.rig.center_hz;
        // The job reports once when it ends (stop pressed, player closed, or an error).
        if let Some(Ok(end)) = self.rig.dec.dvbt.watch.as_ref().map(|w| w.done.try_recv()) {
            self.rig.dec.dvbt.watch = None;
            if let Some(msg) = end {
                self.toast(msg, true);
            }
        }
        if self.rig.dec.dvbt.watch.is_some() {
            let mut stop = false;
            ui.horizontal(|ui| {
                stop = ui.button("■  Stop watching").clicked();
                ui.label(RichText::new("Watching — the picture is in your video player.").small().color(theme::TEXT_DIM));
            });
            ui.ctx().request_repaint();
            if stop && let Some(w) = &self.rig.dec.dvbt.watch {
                w.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        } else {
            // The RTL2832U's built-in demodulator decodes DVB-T only. A DVB-T2 multiplex (its P1
            // preamble names it in the scan) can never lock, so don't offer to watch it.
            let is_t2 = self
                .rig
                .dec
                .dvbt
                .found
                .values()
                .find(|p| (p["freq_hz"].as_f64().unwrap_or(0.0) - here).abs() < 1e6)
                .is_some_and(|p| p["kind"] == "DVB-T2");
            if is_t2 {
                ui.label(RichText::new("This multiplex is DVB-T2, which the RTL-SDR's hardware demodulator cannot decode — it does DVB-T only.").small().color(theme::WARN));
            }
            if ui
                .add_enabled(here > 40e6 && !is_t2, egui::Button::new("Watch on the hardware demod"))
                .on_hover_text("Puts the stick's own DVB-T demodulator on this channel and plays it in your video player (VLC, mpv or ffplay). DVB-T only (not DVB-T2). The SDR pauses while watching and resumes when you stop.")
                .clicked()
            {
                let bw_mhz = match ofdm::channel_of(here).and_then(ofdm::channel_hz).map(|c| c.1 as u32) {
                    Some(6_000_000) => 6,
                    Some(7_000_000) => 7,
                    _ => 8,
                };
                self.dvbt_watch_start(here, bw_mhz);
            }
        }
    }

    /// Borrows the radio (like a scan) and pumps its hardware-demod transport stream to a player.
    #[cfg(not(target_arch = "wasm32"))]
    fn dvbt_watch_start(&mut self, hz: f64, bw_mhz: u8) {
        use std::io::Write;
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let mut player: Option<(std::process::Child, std::process::ChildStdin)> = None;
        let (mut configured, mut buf, mut lock_waits) = (false, Vec::new(), 0u32);
        let (done, job) = crate::engine::tool(self.ctx.clone(), Some, move |dev, _budget, _| {
            if flag.load(Ordering::Relaxed) {
                if let Some((mut c, _)) = player.take() {
                    let _ = c.kill();
                }
                return Some(None);
            }
            if !configured {
                if let Err(e) = dev.dvbt_configure(hz, bw_mhz) {
                    return Some(Some(e.to_string()));
                }
                configured = true;
            }
            let stdin = match &mut player {
                Some((_, stdin)) => stdin,
                None => match spawn_player() {
                    Some(mut c) => {
                        let stdin = c.stdin.take().expect("piped stdin");
                        &mut player.insert((c, stdin)).1
                    }
                    None => return Some(Some("No video player found — install VLC, mpv or ffmpeg.".into())),
                },
            };
            // Pump about a quarter-megabyte of transport stream per step; the player buffers the rest.
            let mut moved = 0;
            while moved < 256 * 1024 {
                buf.clear();
                match dev.read_ts(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if stdin.write_all(&buf).is_err() {
                            return Some(Some("The video player window was closed.".into()));
                        }
                        moved += n;
                        lock_waits = 0;
                    }
                    // No bytes yet. The hardware demod streams only once it locks to a transmitter,
                    // which takes a second or two — keep waiting a while before giving up.
                    Err(e) if e.to_string().contains("stopped sending") => {
                        lock_waits += 1;
                        if lock_waits < 6 {
                            return None;
                        }
                        return Some(Some("No DVB-T signal locked on this channel. Connect an antenna and tune to a channel that actually carries a broadcast — the hardware demodulator only streams once it locks onto a transmitter.".into()));
                    }
                    Err(e) => return Some(Some(e.to_string())),
                }
            }
            None
        });
        self.rig.engine.run_job(job);
        self.rig.dec.dvbt.watch = Some(Watch { stop, done });
    }

    /// The decoded window: this channel's parameters, reception, programmes and recording.
    pub(crate) fn dvbt_body(&mut self, ui: &mut egui::Ui) {
        let here = self.rig.center_hz;
        let st = &self.rig.dec.dvbt;
        let cur = st.found.values().find(|p| (p["freq_hz"].as_f64().unwrap_or(0.0) - here).abs() < 1e6).cloned();
        match &cur {
            Some(p) => ui.label(RichText::new(line(p)).strong()),
            None => ui.label(RichText::new(format!("Looking at {}… a report comes every 0.3 s.", fmt_hz(here))).color(theme::TEXT_DIM)),
        };
        let s = &st.status;
        if s["full"] != true {
            ui.add(egui::Label::new(RichText::new("Finder only: this radio's view is narrower than the channel. A HackRF or another radio running at 9.2 MS/s or more receives the programmes.").color(theme::TEXT_DIM)).wrap());
            return;
        }
        let state = if s["locked"] == true {
            format!(
                "Receiving · {} packets · {} damaged{}",
                s["packets"].as_u64().unwrap_or(0),
                s["errors"].as_u64().unwrap_or(0),
                s["mer_db"].as_f64().map(|m| format!(" · MER {m:.1} dB")).unwrap_or_default()
            )
        } else if cur.as_ref().is_some_and(|p| p["kind"] == "DVB-T2") {
            "DVB-T2: found, but only DVB-T is decoded.".into()
        } else {
            "Synchronising…".into()
        };
        ui.label(RichText::new(state).color(theme::TEXT_DIM)).on_hover_text("Packets after error correction; damaged ones could not be repaired. MER is the signal quality: 64-QAM needs about 20 dB.");
        if let Some(e) = s["error"].as_str() {
            ui.label(RichText::new(e).color(theme::BAD));
        }
        if !theme::fold(ui, "Programmes", "") {
            return;
        }
        if st.services.is_empty() {
            ui.label(RichText::new("The list appears once the service tables have been received (a few seconds).").color(theme::TEXT_DIM));
        }
        let services = st.services.clone();
        let recording = st.recording.clone();
        let mut record: Option<Option<u16>> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("dvbt_services").striped(true).num_columns(4).spacing([12.0, 4.0]).show(ui, |ui| {
                for sv in &services {
                    let id = sv["id"].as_u64().unwrap_or(0) as u16;
                    ui.label(RichText::new(sv["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("(no name)")).strong());
                    ui.label(sv["type"].as_str().unwrap_or(""));
                    let codecs: Vec<String> = sv["streams"].as_array().into_iter().flatten().map(|x| {
                        let c = x["codec"].as_str().unwrap_or("?");
                        x["lang"].as_str().map_or(c.to_string(), |l| format!("{c} ({l})"))
                    }).collect();
                    ui.label(RichText::new(codecs.join(", ")).small());
                    if cfg!(target_arch = "wasm32") {
                        ui.label("");
                    } else if recording.as_ref().is_some_and(|r| r.0 == id) {
                        if ui.button("■ Stop").clicked() {
                            record = Some(None);
                        }
                    } else if ui.button("⏺ Record TS").on_hover_text("Write this programme to a .ts file in Movies/RustSDR (VLC and ffmpeg play it). Pictures and sound are not decoded in RustSDR itself.").clicked() {
                        record = Some(Some(id));
                    }
                    ui.end_row();
                }
            });
            if let Some((_, path)) = &recording {
                ui.label(RichText::new(format!("Recording to {path} · {:.1} MB", s["recorded_bytes"].as_f64().unwrap_or(0.0) / 1e6)).small());
            }
        });
        if let Some(r) = record {
            self.dvbt_record(r);
        }
    }

    fn dvbt_record(&mut self, service: Option<u16>) {
        let Some(ch) = self.rig.dec.channel else { return };
        let path: Option<(u16, String)> = service.and_then(|id| {
            #[cfg(not(target_arch = "wasm32"))]
            {
                let dir = std::env::home_dir()?.join("Movies").join("RustSDR");
                std::fs::create_dir_all(&dir).ok()?;
                let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                Some((id, dir.join(format!("dvbt-{id}-{secs}.ts")).to_string_lossy().into_owned()))
            }
            #[cfg(target_arch = "wasm32")]
            {
                let _ = id;
                None
            }
        });
        let hz = self.rig.center_hz;
        let bw = ofdm::channel_of(hz).and_then(ofdm::channel_hz).map_or(8e6, |c| c.1);
        let settings = json!({ "freq_hz": hz, "bw_hz": bw, "service": path.as_ref().map(|p| p.0), "record": path.as_ref().map(|p| &p.1) });
        self.rig.engine.send(Command::SetChannelSettings { id: ch, settings });
        if let Some((_, p)) = &path {
            self.toast(format!("Recording to {p}"), false);
        }
        self.rig.dec.dvbt.recording = path;
    }

    /// Polled every frame: scan progress, and the radio coming back.
    pub(crate) fn dvbt_poll(&mut self) {
        let Some(run) = &self.rig.dec.dvbt.scan else { return };
        let msgs: Vec<scan::Msg> = run.rx.try_iter().collect();
        for msg in msgs {
            let st = &mut self.rig.dec.dvbt;
            match msg {
                scan::Msg::Note(n) | scan::Msg::Skipped(n) => st.note = n,
                scan::Msg::Found(p) => st.on_event("dvbt_channel", p),
                scan::Msg::Done(err) => {
                    st.scan = None;
                    let n = st.found.values().filter(|p| p["kind"] != "none").count();
                    st.note = err.unwrap_or_else(|| format!("Scan done: {n} multiplexes"));
                }
            }
        }
    }

    fn dvbt_scan(&mut self) {
        self.claim_radio("dvbt");
        self.dvbt_rate();
        let run = self.start_scan(scan::ScanSpec::Dvbt);
        let st = &mut self.rig.dec.dvbt;
        st.found.clear();
        st.note = "Sweeping…".into();
        st.scan = Some(run);
    }

    fn dvbt_stop_scan(&mut self) {
        if let Some(run) = &self.rig.dec.dvbt.scan {
            run.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// The flag that stops the channel scan, while it runs (`ui::radio_use`).
impl Dvbt {
    pub(super) fn scan_stop(&self) -> Option<&std::sync::Arc<std::sync::atomic::AtomicBool>> {
        self.scan.as_ref().map(|r| &r.stop)
    }
}

/// The DVB-T scan on the shared engine: VHF band III (channels 5–12) and UHF 21–48, each swept as
/// its own segment so a radio that cannot reach VHF skips just that band.
pub(super) fn scan_plan() -> scan::Plan {
    let band = |first: u32, last: u32, note: &str| {
        let channels: Vec<scan::Channel> = (first..=last)
            .filter_map(|ch| ofdm::channel_hz(ch).map(|(fc, bw)| scan::Channel { label: format!("channel {ch}"), fc, bw }))
            .collect();
        scan::Segment::new(note, channels)
    };
    let plan = vec![band(5, 12, "Sweeping channels 5–12…"), band(21, 48, "Sweeping channels 21–48…")];
    let detect = scan::whole(|iq, rate, ch| {
        let f = sdr_ch_dvbt::find(iq, rate, ch.bw);
        let mut e = f.event(ch.fc);
        if f.kind == sdr_ch_dvbt::finder::Kind::None {
            e["kind"] = "none".into();
        }
        Some(e) // list every flat channel, even an empty one
    });
    scan::Plan::new(plan, scan::Gate::FlatTop, sdr_ch_dvbt::BLOCK_S + 0.02, detect)
}
