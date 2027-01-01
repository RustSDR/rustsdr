//! The Transmit tab: test signals from a HackRF for learning (TRANSMISSION.md, "HackRF transmit for
//! learning"). Everything goes through the engine's gate (`sdr_session::transmit`): Enable is never
//! saved, the verdict shows live, Send is a click only, and while it sends a red ON AIR bar with
//! Stop runs across the app. The transmission runs on its own thread; the radio's receiver lets go
//! of it and takes it back after. Desktop only for now (the browser build has no HackRF transmit).

use crate::app::App;
use eframe::egui;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use desktop::Sending;

/// Where the signal goes (the gate's [`sdr_session::transmit::Mode`] without its details).
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Default)]
pub(crate) enum Kind {
    #[default]
    Conducted,
    Srd,
    Amateur,
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) struct SdrTx {
    pub open: bool,
    /// Enable transmit: never saved, off at every start.
    pub enabled: bool,
    pub kind: Kind,
    pub antenna_dbi: f64,
    /// The demo radio (sends nowhere) instead of the HackRF.
    pub demo: bool,
    pub freq_hz: f64,
    pub rate: f64,
    pub gain_db: u32,
    pub amp: bool,
    pub seconds: f64,
    pub timeout_s: f64,
    /// What `sdr_txmodes::parse` takes, or file:PATH.
    pub signal: String,
    pub dry_run: bool,
    /// The dry run's file (empty: transmit-dry-run.cs8 in the settings folder).
    pub out: String,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) sending: Option<Sending>,
    /// Dry runs, which use a gate of their own: they are not on air, so not in its duty cycle.
    #[cfg(not(target_arch = "wasm32"))]
    dry_log: Vec<sdr_session::transmit::TxLog>,
    /// The signal text and rate last measured, and its width and length (a message's own; None
    /// for the endless test signals): parsing reads files and builds whole messages.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) measured: Option<((String, f64), Measured)>,
    /// The Log tab is in front (else Send).
    #[cfg(not(target_arch = "wasm32"))]
    log_tab: bool,
}

/// A signal's width, Hz, a message's own length, s, and the over-the-air modes that may not send
/// it; or why it cannot be sent.
#[cfg(not(target_arch = "wasm32"))]
type Measured = Result<(f64, Option<f64>, sdr_session::transmit::Refused), String>;

impl Default for SdrTx {
    fn default() -> Self {
        Self {
            open: false,
            enabled: false,
            kind: Kind::Conducted,
            antenna_dbi: 0.0,
            demo: false,
            freq_hz: 433.92e6,
            rate: 2e6,
            gain_db: 0,
            amp: false,
            seconds: 1.0,
            timeout_s: sdr_session::transmit::TIMEOUT_S,
            signal: "carrier".into(),
            dry_run: false,
            out: String::new(),
            #[cfg(not(target_arch = "wasm32"))]
            sending: None,
            #[cfg(not(target_arch = "wasm32"))]
            dry_log: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            measured: None,
            #[cfg(not(target_arch = "wasm32"))]
            log_tab: false,
        }
    }
}

impl App {
    pub(crate) fn sdr_tx_frame(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        self.sdr_tx_poll();
        if !self.sdr_tx.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "sdr_tx", "📶  Transmit", &mut open, [760.0, 700.0], |app, ui| app.sdr_tx_body(ui));
        if !open {
            self.sdr_tx.open = false;
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn sdr_tx_body(&mut self, ui: &mut egui::Ui) {
        ui.label("HackRF transmit is desktop-only for now: the browser build cannot send to the HackRF yet. Use the desktop app, or rustsdr transmit-sdr.");
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod desktop {
    use super::*;
    use super::super::theme;
    use crate::app::fmt_hz;
    use eframe::egui::{Color32, RichText};
    use sdr_core::iq::{IqFormat, encode};
    use sdr_core::{Complex32, DeviceInfo, Error};
    use sdr_txmodes::Generator;
    use sdr_plugin_api::{TxDevice, TxSettings};
    use sdr_session::transmit::{End, Mode, Plan, Refused, Transmitter, TxLog, Verdict};
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Peak level of generated signals, as the command line: 0.7 of full scale.
    const LEVEL: f32 = 0.7;

    pub(crate) struct Sending {
        done: std::sync::mpsc::Receiver<(Result<TxLog, String>, Option<TxLog>)>,
        stop: Arc<AtomicBool>,
        /// Stop was clicked: kept set until it ends (the gate clears the flag as it starts).
        stopping: bool,
        pub(crate) dry: bool,
        what: String,
    }

    type Source = crate::engine::TxSource;

    /// The signals `sdr_txmodes::parse` takes, read from its own list (so new kinds show up here
    /// without a change), then file:PATH and flow:PATH (a saved flowgraph ending in Radio sink).
    fn signal_kinds() -> Vec<String> {
        sdr_txmodes::HELP.split("; ").flat_map(|p| p.split(", ")).map(str::trim).filter(|p| !p.is_empty() && !p.starts_with("add ")).map(String::from).chain(["file:PATH".to_string(), "flow:PATH".to_string()]).collect()
    }

    /// A saved flowgraph, run to feed a transmission at `rate` (`sdr_ch_flow::TxGraph`).
    fn tx_graph(path: &str, rate: f64) -> Result<sdr_ch_flow::TxGraph, String> {
        let text = std::fs::read_to_string(path.trim()).map_err(|e| format!("{path}: {e}"))?;
        let g = serde_json::from_str(&text).map_err(|e| format!("{path} is not a flowgraph: {e}"))?;
        sdr_ch_flow::TxGraph::new(g, rate)
    }

    /// A picked kind as a start to edit: offsets ±100 kHz in place of HZ, FROM and TO, and the
    /// optional parts left out.
    fn example(kind: &str) -> String {
        let mut k = kind.replacen("FROM", "-100000", 1).replacen("TO", "100000", 1).replacen("HZ", "-100000", 1).replacen("HZ", "100000", 1);
        while let (Some(a), Some(b)) = (k.find('['), k.find(']')) {
            k.replace_range(a..=b.max(a), "");
        }
        k
    }

    /// Kinds that take a file (a WAV, an image, a recording): picked with a file chooser.
    fn takes_file(kind: &str) -> bool {
        ["WAV", "IMAGE", "PATH"].iter().any(|f| kind.contains(&format!(":{f}")))
    }

    /// Longest wait for the microphone before silence fills in.
    const MIC_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

    /// Ends the microphone's thread (and so its stream) when the transmission drops its source.
    struct MicClosed(Arc<AtomicBool>);

    impl Drop for MicClosed {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    /// Voice from the microphone (`am:mic` …): the system's default sound input, opened on a thread
    /// of its own that keeps the stream until the transmission drops the source, modulated as it
    /// comes; silence fills in when the sound card falls behind. Its width too.
    fn mic_source(signal: &str, rate: f64) -> Result<(Source, f64), String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let s = stop.clone();
        std::thread::spawn(move || match sdr_audio::capture(None) {
            Ok((_stream, mic, mic_rate)) => {
                if tx.send(Ok((mic, mic_rate))).is_ok() {
                    while !s.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
            }
            Err(e) => _ = tx.send(Err(format!("microphone: {e}"))),
        });
        let (mut mic, mic_rate) = rx.recv().map_err(|_| "the microphone could not be opened".to_string())??;
        let mut live = sdr_txmodes::live(signal, mic_rate, rate)?;
        let (width, closed) = (2.0 * live.half_width_hz, MicClosed(stop));
        let (mut queue, mut audio, mut iq) = (std::collections::VecDeque::new(), Vec::new(), Vec::new());
        let src = move |b: &mut [Complex32]| {
            let _open = &closed;
            let t = std::time::Instant::now();
            while queue.len() < b.len() {
                audio.clear();
                while let Ok(v) = mic.pop() {
                    audio.push(v);
                }
                if audio.is_empty() {
                    if t.elapsed() > MIC_WAIT {
                        queue.resize(b.len(), Complex32::default());
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    continue;
                }
                live.push(&audio, LEVEL, &mut iq);
                queue.extend(iq.drain(..));
            }
            let n = b.len();
            for (o, s) in b.iter_mut().zip(queue.drain(..n)) {
                *o = s;
            }
            n
        };
        Ok((Box::new(src), width))
    }

    /// The width of voice from the microphone, without opening it (the sound card's rate does not
    /// change it).
    fn mic_width(signal: &str, rate: f64) -> Result<f64, String> {
        let half = sdr_txmodes::live(signal, 48_000.0, rate)?.half_width_hz;
        if half > rate / 2.0 {
            return Err(format!("{signal} does not fit in {rate} Hz of bandwidth (± half the sample rate)"));
        }
        Ok(2.0 * half)
    }

    /// The samples to send (ending with the message), the width they take around the centre, the
    /// seconds to send, and the over-the-air modes that may not send it.
    fn source(signal: &str, rate: f64, seconds: f64) -> Result<(Source, f64, f64, Refused), String> {
        if sdr_txmodes::is_live(signal) {
            mic_width(signal, rate)?;
            let (src, width) = mic_source(signal, rate)?;
            return Ok((src, width, seconds, sdr_txmodes::refused(signal)));
        }
        if let Some(path) = signal.strip_prefix("file:") {
            let mut rec = sdr_dev_file::FileDevices::default().recording(path).map_err(|e| e.to_string())?;
            if (rec.rate - rate).abs() > 0.5 {
                return Err(format!("{path} was recorded at {} S/s: send it at that rate", rec.rate));
            }
            let secs = seconds.min(rec.len as f64 / rate);
            let mut pos = 0;
            // What a recording holds is not known: its whole band counts. A read error ends it.
            let src = move |b: &mut [Complex32]| {
                let n = rec.read_at(pos, b).unwrap_or(0);
                pos += n as u64;
                n
            };
            return Ok((Box::new(src), rate, secs, Refused::default()));
        }
        if let Some(path) = signal.strip_prefix("flow:") {
            let mut g = tx_graph(path, rate)?;
            let (width, secs, refused) = (g.width_hz, g.seconds.unwrap_or(seconds), g.refused);
            return Ok((Box::new(move |b: &mut [Complex32]| g.fill(b)), width, secs, refused));
        }
        let sig = sdr_txmodes::parse(signal)?;
        let (width, refused) = (2.0 * sig.half_width_hz(rate), sig.refused());
        let seconds = sig.fit_s(seconds)?;
        let mut g = Generator::new(sig, rate, LEVEL)?;
        Ok((Box::new(move |b: &mut [Complex32]| g.fill(b)), width, seconds, refused))
    }

    /// The width a signal takes and a message's length (a recording counts its whole band).
    fn measure(signal: &str, rate: f64) -> super::Measured {
        if signal.starts_with("file:") {
            return Ok((rate, None, Refused::default()));
        }
        if sdr_txmodes::is_live(signal) {
            return Ok((mic_width(signal, rate)?, None, sdr_txmodes::refused(signal)));
        }
        if let Some(path) = signal.strip_prefix("flow:") {
            let g = tx_graph(path, rate)?;
            return Ok((g.width_hz, g.seconds, g.refused));
        }
        let sig = sdr_txmodes::parse(signal)?;
        let (w, d, c) = (2.0 * sig.half_width_hz(rate), sig.duration_s(), sig.refused());
        Generator::new(sig, rate, LEVEL)?;
        Ok((w, d, c))
    }

    /// The dry run's radio: the cs8 bytes the HackRF would get, into a file.
    struct DryRun {
        info: DeviceInfo,
        out: std::io::BufWriter<std::fs::File>,
        bytes: Vec<u8>,
    }

    impl DryRun {
        fn create(path: &std::path::Path) -> sdr_core::Result<Self> {
            let f = std::fs::File::create(path).map_err(|e| Error::Device(format!("{}: {e}", path.display())))?;
            Ok(Self { info: DeviceInfo { driver: "dry-run".into(), id: String::new(), label: String::new() }, out: std::io::BufWriter::new(f), bytes: Vec::new() })
        }
    }

    impl TxDevice for DryRun {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn start(&mut self, _: &TxSettings) -> sdr_core::Result<()> {
            Ok(())
        }
        fn write(&mut self, iq: &[Complex32]) -> sdr_core::Result<()> {
            self.bytes.clear();
            encode(IqFormat::Cs8, iq, &mut self.bytes);
            self.out.write_all(&self.bytes).map_err(|e| Error::Device(e.to_string()))
        }
        fn stop(&mut self) -> sdr_core::Result<()> {
            self.out.flush().map_err(|e| Error::Device(e.to_string()))
        }
    }

    fn end_text(e: &End) -> String {
        match e {
            End::Done => "done".into(),
            End::Stopped => "stopped".into(),
            End::Timeout => "timeout".into(),
            End::Failed(e) => format!("failed: {e}"),
        }
    }

    impl App {
        fn sdr_tx_mode(&self) -> Mode {
            match self.sdr_tx.kind {
                Kind::Conducted => Mode::Conducted,
                Kind::Srd => Mode::Srd { antenna_dbi: self.sdr_tx.antenna_dbi },
                Kind::Amateur => Mode::Amateur { callsign: self.prefs.tx.call.trim().to_uppercase() },
            }
        }

        /// Measures the signal again when its text or the rate changed.
        fn sdr_tx_measure(&mut self) -> super::Measured {
            let t = &mut self.sdr_tx;
            let key = (t.signal.clone(), t.rate);
            match &t.measured {
                Some((k, r)) if *k == key => r.clone(),
                _ => {
                    let r = measure(&key.0, key.1);
                    t.measured = Some((key, r.clone()));
                    r
                }
            }
        }

        /// The plan; a message's own length counts, the Length field only for endless signals.
        fn sdr_tx_plan(&self) -> Result<Plan, String> {
            let t = &self.sdr_tx;
            sdr_dev_hackrf::hackrf::actual_rate(t.rate)?;
            sdr_dev_hackrf::hackrf::check_frequency(t.freq_hz)?;
            let (width_hz, len, refused) = t.measured.as_ref().map_or(Err("not measured yet".to_string()), |(_, r)| r.clone())?;
            Ok(Plan { freq_hz: t.freq_hz, rate: t.rate, width_hz, gain_db: t.gain_db, amp: t.amp, seconds: len.unwrap_or(t.seconds), refused })
        }

        /// Keeps the gate's enable, mode and timeout in step with the tab; the gate's verdict on the
        /// plan, its gain cap here, and whether the amplifier may be on. None while the gate is busy
        /// (opening the radio).
        fn sdr_tx_gate(&self) -> Option<(Result<Verdict, String>, u32, bool)> {
            let gate = self.rig.engine.transmitter();
            let mut g = gate.try_lock().ok()?;
            if self.sdr_tx.sending.is_none() {
                g.enable(self.sdr_tx.enabled.then(|| self.sdr_tx_mode()));
                g.timeout_s = self.sdr_tx.timeout_s;
            }
            let plan = match self.sdr_tx_plan() {
                Ok(p) => p,
                Err(e) => return Some((Err(e), sdr_session::transmit::GAIN_MAX_DB, false)),
            };
            let cap = g.check(&Plan { gain_db: 0, ..plan.clone() }).map_or(sdr_session::transmit::GAIN_MAX_DB, |v| v.gain_cap_db);
            let amp_ok = g.check(&Plan { gain_db: 0, amp: true, ..plan.clone() }).is_ok();
            Some((g.check(&plan), cap, amp_ok))
        }

        fn sdr_tx_send(&mut self) -> Result<(), String> {
            let mut plan = self.sdr_tx_plan()?;
            let (mut src, width, seconds, refused) = source(&self.sdr_tx.signal, plan.rate, plan.seconds)?;
            (plan.width_hz, plan.seconds, plan.refused) = (width, seconds, refused);
            let (tx, done) = std::sync::mpsc::channel();
            let ctx = self.ctx.clone();
            let what = format!("{} {} for {seconds:.1} s, gain {} dB", fmt_hz(plan.freq_hz), self.sdr_tx.signal, plan.gain_db);
            let stop = if self.sdr_tx.dry_run {
                let path = match self.sdr_tx.out.trim() {
                    "" => crate::app::config_dir().ok_or("no settings folder for the dry-run file")?.join("transmit-dry-run.cs8"),
                    p => p.into(),
                };
                // Its own gate, with the same mode and timeout: a dry run is not on air.
                let mut gate = Transmitter::new();
                gate.enable(Some(self.sdr_tx_mode()));
                gate.timeout_s = self.sdr_tx.timeout_s;
                let stop = gate.stop_flag();
                std::thread::spawn(move || {
                    let r = gate.transmit(&plan, || Ok(Box::new(DryRun::create(&path)?) as Box<dyn TxDevice>), &mut *src);
                    _ = tx.send((r, gate.log().last().cloned()));
                    ctx.request_repaint();
                });
                stop
            } else {
                let radio = if self.sdr_tx.demo { sdr_dev_demo::info() } else { DeviceInfo { driver: "hackrf".into(), id: String::new(), label: String::new() } };
                let stop = self.rig.engine.transmitter().lock().unwrap_or_else(std::sync::PoisonError::into_inner).stop_flag();
                self.rig.engine.transmit(
                    radio,
                    plan,
                    src,
                    Box::new(move |r| {
                        _ = tx.send((r, None));
                        ctx.request_repaint();
                    }),
                );
                stop
            };
            self.sdr_tx.sending = Some(Sending { done, stop, stopping: false, dry: self.sdr_tx.dry_run, what });
            Ok(())
        }

        pub(crate) fn sdr_tx_stop(&mut self) {
            if let Some(s) = &mut self.sdr_tx.sending {
                s.stopping = true;
                s.stop.store(true, Ordering::Relaxed);
            }
        }

        pub(super) fn sdr_tx_poll(&mut self) {
            let Some(s) = &self.sdr_tx.sending else { return };
            if s.stopping {
                s.stop.store(true, Ordering::Relaxed);
            }
            let (r, dry_row) = match s.done.try_recv() {
                Ok(d) => d,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => (Err("the transmission stopped after an internal error".into()), None),
            };
            let dry = s.dry;
            self.sdr_tx.sending = None;
            self.sdr_tx.dry_log.extend(dry_row);
            match r {
                Ok(l) if dry => self.toast(format!("Dry run {}: nothing transmitted", end_text(&l.end)), false),
                Ok(l) => self.toast(format!("Transmission {} after {:.1} s", end_text(&l.end), l.seconds), false),
                Err(e) => self.error(format!("Transmit: {e}")),
            }
        }

        /// The red bar across the app while a transmission is on air: Stop ends it at once.
        pub(crate) fn sdr_tx_bar(&mut self, ui: &mut egui::Ui) {
            let Some(s) = self.sdr_tx.sending.as_ref().filter(|s| !s.dry) else { return };
            let text = format!("ON AIR  {}", s.what);
            let mut stop = ui.input(|i| i.key_pressed(egui::Key::Escape));
            egui::Panel::top("sdr_on_air")
                .exact_size(40.0)
                .frame(egui::Frame::new().fill(*theme::BAD).inner_margin(egui::Margin::symmetric(12, 0)))
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.label(RichText::new(text).size(17.0).strong().color(Color32::WHITE));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            stop |= ui
                                .add(egui::Button::new(RichText::new("■  Stop transmitting").strong().color(theme::BAD)).fill(Color32::WHITE))
                                .on_hover_text("Turn the transmitter off now (Esc)")
                                .clicked();
                        });
                    });
                });
            if stop {
                self.sdr_tx_stop();
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }

        pub(super) fn sdr_tx_body(&mut self, ui: &mut egui::Ui) {
            let message_s = self.sdr_tx_measure().ok().and_then(|m| m.1);
            let gate = self.sdr_tx_gate();
            let busy = self.sdr_tx.sending.is_some();
            theme::page(ui, "Transmit", "Send a test signal from a HackRF, to learn how transmitting works.", "Into a cable or dummy load, in the licence-free SRD segments, or on the amateur bands with your licence. Nothing is sent without a click; assistants cannot send. Every transmission is checked by the gate below and stops by itself at the timeout.");
            let gate_log = self.rig.engine.transmitter();
            let mut rows: Vec<(TxLog, bool)> = gate_log.try_lock().map(|g| g.log().iter().map(|l| (l.clone(), false)).collect()).unwrap_or_default();
            rows.extend(self.sdr_tx.dry_log.iter().map(|l| (l.clone(), true)));
            let log = if rows.is_empty() { "Log".to_string() } else { format!("Log ({})", rows.len()) };
            theme::tabs(
                ui,
                &mut self.sdr_tx.log_tab,
                &[(false, "Send a signal", "How it is sent, what to send, then Enable and Send"), (true, log.as_str(), "This session's transmissions and dry runs")],
            );
            if self.sdr_tx.log_tab {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| tx_log(ui, rows));
                return;
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.label(RichText::new("⚠ You answer for what you send. Aviation, marine, 406 MHz, GNSS and mobile bands are refused in every mode.").small().color(theme::WARN))
                    .on_hover_text("A wrong frequency or too much power can disturb others. Only send where you may.");

                if theme::fold(ui, "1  How it is sent", "") {
                ui.add_enabled_ui(!busy, |ui| {
                    let t = &mut self.sdr_tx;
                    ui.radio_value(&mut t.kind, Kind::Conducted, "Into a cable or dummy load (conducted)").on_hover_text("A dummy load, a cable with at least 40 dB attenuation, or a shielded box: nothing is radiated");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut t.kind, Kind::Srd, "Over the air, licence-free (SRD)").on_hover_text("The licence-free short-range device segments, with the power kept under their limits");
                        ui.label(RichText::new("antenna gain").small().color(theme::TEXT_DIM));
                        ui.add(egui::DragValue::new(&mut t.antenna_dbi).range(-10.0..=30.0).speed(0.1).suffix(" dBi")).on_hover_text("The power cap keeps the radiated power under the segment's limit for this antenna");
                    });
                    ui.radio_value(&mut t.kind, Kind::Amateur, "On the amateur bands (your licence and callsign)");
                });
                let call = self.prefs.tx.call.trim().to_uppercase();
                let reminder = match self.sdr_tx.kind {
                    Kind::Conducted => "Nothing may be radiated: the amplifier stays off and the gain at most 20 dB. The band plan is lifted, the protected bands are not.".to_string(),
                    Kind::Srd => "433.05–434.79 MHz (10 mW), 868.0–868.6 MHz (25 mW, 1 % duty cycle), 869.4–869.65 MHz (500 mW, 10 %), 2.4 GHz (10 mW); the duty cycle is counted per hour.".to_string(),
                    Kind::Amateur if call.is_empty() => "Set your callsign in Settings › Transmit first.".to_string(),
                    Kind::Amateur => format!("A low-pass or band-pass filter for the band must be on the HackRF's output; identify as {call} as your licence requires."),
                };
                ui.label(RichText::new(reminder).small().color(theme::WARN));
                }

                let (verdict, cap, amp_ok) = gate.unwrap_or((Err("the gate is busy".into()), sdr_session::transmit::GAIN_MAX_DB, false));
                if theme::fold(ui, "2  What to send", "") {
                ui.add_enabled_ui(!busy, |ui| {
                    let t = &mut self.sdr_tx;
                    egui::Grid::new("sdr_tx_form").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                        ui.label("Signal");
                        ui.horizontal(|ui| {
                            theme::named(ui.add(egui::TextEdit::singleline(&mut t.signal).desired_width(280.0)), "Transmit signal").on_hover_text("Offsets in Hz from the centre, negative below it. Add ,id=CALL to end with a CW identification.");
                            egui::ComboBox::from_id_salt("sdr_tx_signal").selected_text("Pick…").show_ui(ui, |ui| {
                                for k in signal_kinds() {
                                    if ui.selectable_label(false, &k).clicked() {
                                        if takes_file(&k) {
                                            if let Some(p) = rfd::FileDialog::new().pick_file() {
                                                t.signal = format!("{}:{}", k.split(':').next().unwrap_or_default(), p.display());
                                            }
                                        } else {
                                            t.signal = example(&k);
                                        }
                                    }
                                }
                            });
                        });
                        ui.end_row();
                        ui.label("Frequency");
                        let mut mhz = t.freq_hz / 1e6;
                        let r = ui.add(egui::DragValue::new(&mut mhz).range(1.0..=6000.0).speed(0.01).max_decimals(6).suffix(" MHz"));
                        if theme::named(r, "Transmit frequency").changed() {
                            t.freq_hz = (mhz * 1e6).round();
                        }
                        ui.end_row();
                        ui.label("Power");
                        ui.horizontal(|ui| {
                            t.gain_db = t.gain_db.min(cap);
                            ui.add(egui::DragValue::new(&mut t.gain_db).range(0..=cap).suffix(" dB")).on_hover_text("The HackRF's transmit gain");
                            ui.label(RichText::new(format!("at most {cap} dB here")).small().color(theme::TEXT_DIM));
                            t.amp &= amp_ok;
                            ui.add_enabled(amp_ok, egui::Checkbox::new(&mut t.amp, "RF amplifier")).on_disabled_hover_text("Not allowed here: off in conducted mode, and where it would go over the segment's limit");
                        });
                        ui.end_row();
                        ui.label("Length");
                        match message_s {
                            Some(m) => ui.label(format!("{m:.1} s (the message's own length)")),
                            None => theme::named(ui.add(egui::DragValue::new(&mut t.seconds).range(0.01..=600.0).speed(0.1).suffix(" s")), "Transmit length"),
                        };
                        ui.end_row();
                        ui.label("Radio");
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut t.demo, false, "HackRF");
                            ui.radio_value(&mut t.demo, true, "Demo radio (sends nowhere)");
                        });
                        ui.end_row();
                    });
                    theme::more(ui, "transmit settings", |ui| {
                        egui::Grid::new("sdr_tx_more").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                            ui.label("Sample rate");
                            let mut ms = t.rate / 1e6;
                            if ui.add(egui::DragValue::new(&mut ms).range(2.0..=20.0).speed(0.1).suffix(" MS/s")).changed() {
                                t.rate = (ms * 1e6).round();
                            }
                            ui.end_row();
                            ui.label("Timeout");
                            ui.add(egui::DragValue::new(&mut t.timeout_s).range(1.0..=600.0).speed(1.0).suffix(" s")).on_hover_text("No transmission runs longer than this (60 s unless you raise it)");
                            ui.end_row();
                            ui.label("Dry run");
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut t.dry_run, "Write the IQ (cs8) to a file instead of sending");
                                theme::named(ui.add_enabled(t.dry_run, egui::TextEdit::singleline(&mut t.out).hint_text("transmit-dry-run.cs8 in the settings folder").desired_width(260.0)), "Dry run file");
                            });
                            ui.end_row();
                        });
                    });
                });

                if let Some(m) = message_s.filter(|m| *m > self.sdr_tx.timeout_s) {
                    ui.label(RichText::new(format!("The message takes {m:.1} s, longer than the {:.0} s timeout: raise the timeout to send it.", self.sdr_tx.timeout_s)).small().color(theme::WARN));
                }
                if sdr_txmodes::is_live(&self.sdr_tx.signal) {
                    ui.label(RichText::new("Sends your default sound input (the microphone) until Stop or the Length; loud sound is clipped, so keep it moderate.").small().color(theme::WARN));
                }
                if self.sdr_tx.signal.starts_with("repeat:0,") {
                    ui.label(RichText::new("Repeats until Stop or the Length, in whole messages (the Length at most the timeout).").small().color(theme::WARN));
                }
                if ["ft8:", "ft4:", "js8:", "wspr:"].iter().any(|k| self.sdr_tx.signal.starts_with(k)) {
                    ui.label(RichText::new("It starts when you click Send, not at the next UTC slot: click on a slot boundary (FT8 and JS8 every 15 s, FT4 every 7.5 s, WSPR at the start of an even minute).").small().color(theme::WARN));
                }
                }

                theme::section(ui, "3  Send");
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.checkbox(&mut self.sdr_tx.enabled, RichText::new("Enable transmit").strong())
                            .on_hover_text("For this session only: never saved, off again at every start");
                    });
                    let can = self.sdr_tx.enabled && verdict.is_ok() && !busy;
                    let label = if self.sdr_tx.dry_run { "▶  Dry run" } else { "▶  Send" };
                    if theme::named(ui.add_enabled(can, super::super::sweep::primary(label, false)), "Send").on_disabled_hover_text("Tick Enable transmit, and the gate must allow it").clicked()
                        && let Err(e) = self.sdr_tx_send()
                    {
                        self.error(format!("Transmit: {e}"));
                    }
                    if busy && ui.button("■  Stop").clicked() {
                        self.sdr_tx_stop();
                    }
                });
                match &verdict {
                    Ok(v) => ui.label(RichText::new(format!("Allowed: {v}")).color(theme::GOOD)),
                    Err(e) => ui.label(RichText::new(format!("Refused: {e}")).color(theme::BAD)),
                };
                if let Some(s) = self.sdr_tx.sending.as_ref().filter(|s| s.dry) {
                    ui.label(RichText::new(format!("Writing the dry run: {}", s.what)).small());
                }
                // The last one, so its end shows without leaving this tab.
                if let Some((l, dry)) = rows.iter().max_by(|a, b| a.0.unix_s.total_cmp(&b.0.unix_s)) {
                    ui.label(RichText::new(format!("Last: {}{} at {}, {:.2} s, {}, {} underflows", l.mode, if *dry { " (dry run)" } else { "" }, fmt_hz(l.freq_hz), l.seconds, end_text(&l.end), l.underflows)).small().color(theme::TEXT_DIM))
                        .on_hover_text("Underflows: times the radio ran out of samples (its USB queue ran empty), each a short gap on air");
                }
            });
        }
    }

    /// This session's transmissions and dry runs, newest first.
    fn tx_log(ui: &mut egui::Ui, mut rows: Vec<(TxLog, bool)>) {
        rows.sort_by(|a, b| b.0.unix_s.total_cmp(&a.0.unix_s));
        if rows.is_empty() {
            ui.label(RichText::new("Nothing sent yet: each transmission and dry run of this session is listed here.").color(theme::TEXT_DIM));
        }
        egui::Grid::new("sdr_tx_log").num_columns(8).striped(true).show(ui, |ui| {
            if !rows.is_empty() {
                for h in ["Time", "Frequency", "Width", "Mode", "Gain", "Length", "End", "Underflows"] {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
            }
            for (l, dry) in rows {
                let t = chrono::DateTime::from_timestamp(l.unix_s as i64, 0).map_or(String::new(), |d| d.format("%H:%M:%S UTC").to_string());
                ui.label(RichText::new(t).monospace());
                ui.label(fmt_hz(l.freq_hz));
                ui.label(fmt_hz(l.width_hz));
                ui.label(if dry { format!("{} (dry run)", l.mode) } else { l.mode.to_string() });
                ui.label(format!("{} dB{}", l.gain_db, if l.amp { " + amp" } else { "" }));
                ui.label(format!("{:.2} s", l.seconds));
                ui.label(end_text(&l.end));
                ui.label(l.underflows.to_string()).on_hover_text("Times the radio ran out of samples (its USB queue ran empty), each a short gap on air");
                ui.end_row();
            }
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn signal_kinds_come_from_the_parser() {
            let k = signal_kinds();
            for want in ["carrier", "tone:HZ", "two-tone:HZ,HZ", "noise", "am:WAV", "cw:TEXT[,WPM]", "aprs:SOURCE>DEST[,PATH]:TEXT", "wspr:CALL,GRID,DBM", "file:PATH", "flow:PATH"] {
                assert!(k.iter().any(|x| x == want), "{want} missing from {k:?}");
            }
            assert!(!k.iter().any(|x| x.starts_with("add ")), "{k:?}");
            assert!(takes_file("am:WAV") && takes_file("sstv:IMAGE[,MODE]") && !takes_file("cw:TEXT[,WPM]"));
            assert_eq!(example("cw:TEXT[,WPM]"), "cw:TEXT");
            for x in ["carrier", "tone:HZ", "two-tone:HZ,HZ", "sweep:FROM,TO", "chirp:FROM,TO", "noise"] {
                assert!(sdr_txmodes::parse(&example(x)).is_ok(), "{x}");
            }
            assert!(measure("bogus", 2e6).is_err());
            assert_eq!(measure("tone:-100000", 2e6), Ok((200e3, None, Refused::default())));
            assert!(measure("tone:3000000", 2e6).is_err(), "outside the rate");
            assert!(measure("cw:TEST", 2e6).unwrap().1.is_some_and(|d| d > 1.0), "a message has a length");
            // A repeat: the message's width, and its length with the gaps, all of it before the gate.
            assert!(k.iter().any(|x| x == "repeat:N,GAP_S,SIGNAL"), "{k:?}");
            let (w, d, _) = measure("cw:TEST", 2e6).unwrap();
            let (rw, rd, _) = measure("repeat:3,0.5,cw:TEST", 2e6).unwrap();
            assert_eq!(rw, w);
            assert!((rd.unwrap() - 3.0 * (d.unwrap() + 0.5)).abs() < 1e-9);
            assert!(measure("repeat:3,0.5,carrier", 2e6).is_err(), "an endless signal is not repeated");
            // A saved graph ending in Radio sink: the message's own width and length.
            let path = std::env::temp_dir().join(format!("rustsdr-tx-graph-{}.json", std::process::id()));
            let g = r#"{"blocks": [{"id": "sig", "kind": "tx_signal", "params": {"signal": "tone:-100000"}}, {"id": "tx", "kind": "radio_sink"}], "edges": [["sig", 0, "tx", 0]]}"#;
            std::fs::write(&path, g).unwrap();
            assert_eq!(measure(&format!("flow:{}", path.display()), 2e6), Ok((200e3, None, Refused::default())));
            // Voice from the microphone: its mode's width without opening the sound card, no length of its own.
            assert!(k.iter().any(|x| x == "nfm:mic[,DEV]"), "{k:?}");
            assert_eq!(measure("usb:mic", 2e6).map(|m| (m.1, m.2)), Ok((None, Refused::default())));
            assert_eq!(measure("wfm:mic", 2e6).map(|m| m.2), Ok(Refused { srd: true, amateur: false }), "wide FM is not for SRD");
            assert!(measure("usb:mic", 2e6).unwrap().0 < 10e3 && measure("am:mic,5", 2e6).is_err());
            // A broadcast test signal is marked, so the gate sends it conducted only.
            assert_eq!(measure("dvbt", 10e6).map(|m| m.2), Ok(Refused::CONDUCTED_ONLY));
            assert!(measure(&format!("flow:{}", path.display()), 4e6).unwrap_err().contains("sample rate"));
            _ = std::fs::remove_file(path);
        }
    }
}
