//! Transmitting JS8 and FT8/FT4 through the user's transceiver (rigctld, a PTT command or VOX):
//! the Settings tab (with a rigctld RustSDR starts itself, split and the PTT test), the compose box
//! in the JS8/FT8 decoded window and the red "Transmitting" bar. Desktop only. Every send and the
//! PTT test go through `sdr_rig::transmit`, which refuses anything `sdr_core::tx::check` does not
//! allow; this file only greys out what would be refused.

use super::js8call::MIN_TX_OFFSET_HZ;
use super::settings::SettingsTab;
use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, Color32, RichText};
use sdr_rig::rigctld::{Daemon, Handshake, Launch, PttLine};
use sdr_rig::transmit::{self, Status};
use sdr_rig::{Link, Mode, Operator, Split, ft8, js8};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct TxPrefs {
    pub call: String,
    pub grid: String,
    pub amateur: bool,
    /// No CAT: the rig keys on the audio.
    pub vox: bool,
    /// No CAT: `ptt_command` keys the rig.
    pub command: bool,
    pub ptt_command: String,
    pub rigctld: String,
    /// Start rigctld with `rig` (else connect to one the user started).
    pub launch: bool,
    pub rig: Launch,
    pub split: Split,
    /// Sound output wired to the rig (`None` = system default).
    pub output: Option<String>,
    pub level: f32,
    /// Audio offset of the signal (Hz).
    pub offset_hz: f64,
    pub js8_speed: js8::Submode,
}

impl TxPrefs {
    /// RustSDR sets the rig's dial (CAT on a real rig); else the user confirms it by hand.
    pub(crate) fn sets_dial(&self) -> bool {
        !self.vox && !self.command && !(self.launch && !self.rig.has_cat())
    }

    pub(crate) fn link(&self) -> Link {
        if self.vox {
            Link::Vox
        } else if self.command {
            Link::Command(self.ptt_command.clone())
        } else {
            Link::Cat(self.rigctld.clone())
        }
    }

    /// Split only where RustSDR sets the dial.
    pub(crate) fn split(&self) -> Split {
        if self.sets_dial() { self.split } else { Split::None }
    }
}

impl Default for TxPrefs {
    fn default() -> Self {
        Self {
            call: String::new(),
            grid: String::new(),
            amateur: false,
            vox: false,
            command: false,
            ptt_command: String::new(),
            rigctld: sdr_rig::rigctld::DEFAULT_ADDR.into(),
            launch: false,
            rig: Launch::default(),
            split: Split::None,
            output: None,
            level: 0.3,
            offset_hz: 1500.0,
            js8_speed: js8::Submode::Normal,
        }
    }
}

/// The station picked in the decoded list, to reply to.
#[derive(Clone)]
pub(crate) struct Picked {
    pub call: String,
    /// Their SNR here, sent back as the report.
    pub snr: i32,
    /// Start of the period they sent in (UTC seconds).
    pub utc: f64,
}

#[derive(Default)]
pub(crate) struct Tx {
    pub text: String,
    pub to: Option<Picked>,
    pub(crate) running: Option<Running>,
    /// Result of "Test connection", and the test still running (on its own thread: an address
    /// that does not answer takes up to 2 s).
    test: Option<Result<String, String>>,
    testing: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// VOX (no CAT to set the rig): the dial the user confirmed their rig is on, this session.
    vox_dial: Option<f64>,
    /// Reading the rig's dial through rigctld so the radio follows it, this session.
    follow: Option<sdr_rig::rigctld::Follow>,
    /// The rigctld RustSDR started (stopped when the app closes).
    daemon: Arc<Daemon>,
    /// The JS8 decoder was told we are keyed (it pauses).
    keyed: bool,
    /// Results of background rig jobs (PTT test, QSY), and a PTT test running.
    bg: Option<(Sender<Outcome>, Receiver<Outcome>)>,
    ptt_testing: Arc<AtomicBool>,
}

type Outcome = Result<String, String>;
type Shared = Arc<Mutex<(Option<Status>, Option<Result<String, String>>)>>;

pub(crate) struct Running {
    what: String,
    /// JS8: the transmit box as the sending thread reads it before each slot (typeahead).
    typed: Option<Arc<transmit::Typed>>,
    stop: Arc<AtomicBool>,
    /// Latest status, and the outcome once finished.
    state: Shared,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Running {
    /// Stopping waits for the thread, which releases PTT on its way out.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Tx {
    pub(crate) fn stop(&mut self) {
        self.running = None;
    }

    pub(crate) fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub(crate) fn keyed(&self) -> bool {
        self.keyed
    }
}

impl App {
    pub(crate) fn operator(&self) -> Operator {
        let p = &self.prefs.tx;
        Operator {
            call: p.call.clone(),
            grid: p.grid.clone(),
            amateur: p.amateur,
        }
    }

    /// Dial frequency of the receiver the decoder listens on, and the mode to send in.
    pub(crate) fn tx_target(&self, id: &str) -> Option<(f64, Mode)> {
        let vfo = self
            .rig
            .dec
            .vfo
            .and_then(|v| self.rig.channels.iter().find(|c| c.id == v))?;
        let mode = if id == "js8" {
            Mode::Js8(self.prefs.tx.js8_speed)
        } else {
            let d = super::decoders::def("ft8")?;
            let preset = d
                .bands()
                .get(*self.rig.dec.band.get("ft8").unwrap_or(&0))
                .map_or("", |b| b.3);
            Mode::Ft(if preset == "FT4" {
                ft8::Mode::Ft4
            } else {
                ft8::Mode::Ft8
            })
        };
        Some((self.rig.center_hz + vfo.offset_hz, mode))
    }

    /// Starts the rigctld of Settings › Transmit if the user asked for one (blocks up to 3 s, so call
    /// it from a worker thread or a click).
    pub(crate) fn rigctld_starter(&self) -> impl FnOnce() -> Result<(), String> + Send + 'static {
        let p = &self.prefs.tx;
        let want = (p.launch && !p.vox && !p.command).then(|| p.rig.args(&p.rigctld));
        let (daemon, addr) = (self.tx.daemon.clone(), p.rigctld.clone());
        move || match want {
            Some(args) => daemon.ensure("rigctld", &args?, &addr),
            None => Ok(()),
        }
    }

    /// Runs `job` on its own thread; its result shows as a toast or an error.
    pub(crate) fn tx_background(&mut self, job: impl FnOnce() -> Result<String, String> + Send + 'static) {
        let (tx, _) = self.tx.bg.get_or_insert_with(std::sync::mpsc::channel);
        let (tx, ctx) = (tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        });
    }

    /// QSY with CAT: the rig's dial follows the receiver's (JS8Call moves the rig on QSY).
    pub(crate) fn rig_follow(&mut self, dial: f64) {
        let p = &self.prefs.tx;
        if !(p.amateur && !p.call.trim().is_empty() && p.sets_dial()) {
            return;
        }
        let (start, addr) = (self.rigctld_starter(), p.rigctld.clone());
        self.tx_background(move || {
            start()?;
            sdr_rig::Rigctld::connect(&addr)?.set_frequency(dial)?;
            Ok(format!("Rig dial moved to {}", fmt_hz(dial)))
        });
    }

    /// Dial and mode to send JS8 on, when transmitting is set up and allowed there.
    pub(crate) fn tx_ready(&self) -> Option<(f64, Mode)> {
        let (dial, mode) = self.tx_target("js8")?;
        self.tx_check(dial, mode).ok()?;
        Some((dial, mode))
    }

    /// [`transmit::check`] (band plan, callsign), and with VOX the user's word that the rig is on
    /// `dial`: the band check uses the receiver's dial, and without CAT nothing sets the rig's.
    pub(crate) fn tx_check(&self, dial: f64, mode: Mode) -> Result<String, String> {
        let band = transmit::check(&self.operator(), dial, self.prefs.tx.offset_hz, mode.bandwidth())?;
        if !self.prefs.tx.sets_dial() && self.tx.vox_dial != Some(dial) {
            return Err(format!("without CAT, tick that your rig's dial is on {}", fmt_hz(dial)));
        }
        // JS8Call's own holds.
        if let Mode::Js8(_) = mode {
            if self.prefs.tx.offset_hz < MIN_TX_OFFSET_HZ {
                return Err(format!("JS8 does not transmit below {MIN_TX_OFFSET_HZ:.0} Hz audio offset"));
            }
            if self.js8_receiving_for_me() {
                return Err("a message to you is still arriving".into());
            }
        }
        Ok(band)
    }

    /// A clicked row of the JS8/FT8 list: reply to that station.
    pub(crate) fn tx_pick(&mut self, p: &Value) {
        let call = p["from"]
            .as_str()
            .or(p["call_de"].as_str())
            .unwrap_or("")
            .trim_matches(['<', '>']);
        if call.is_empty() {
            return;
        }
        let snr = p["snr"].as_f64().or(p["snr_db"].as_f64()).unwrap_or(0.0) as i32;
        self.tx.to = Some(Picked {
            call: call.to_string(),
            snr,
            utc: p["utc"].as_f64().unwrap_or(0.0),
        });
        self.resend_ft8();
    }

    /// The FT8 decoder's a-priori calls: the user's, the picked station's, and where the user transmits.
    pub(crate) fn ft8_calls(&self) -> Value {
        let dx = self.tx.to.as_ref().map_or(String::new(), |t| t.call.clone());
        serde_json::json!({ "my_call": self.prefs.tx.call.trim().to_uppercase(), "dx_call": dx, "tx_hz": self.prefs.tx.offset_hz })
    }

    /// Sends them to the running FT8 decoder.
    fn resend_ft8(&mut self) {
        if let Some(id) = self.rig.dec.channel.filter(|_| self.rig.dec.running == Some("ft8")) {
            let settings = self.ft8_calls();
            self.rig.engine.send(sdr_core::Command::SetChannelSettings { id, settings });
        }
    }

    pub(crate) fn start_tx(&mut self, mode: Mode, text: String, dial: f64, parity: Option<u64>) {
        let p = self.prefs.tx.clone();
        let op = self.operator();
        let (link, split, start) = (p.link(), p.split(), self.rigctld_starter());
        let to = matches!(mode, Mode::Js8(_))
            .then(|| self.tx.to.as_ref().map(|t| t.call.clone()))
            .flatten();
        let (stop, state): (Arc<AtomicBool>, Shared) = Default::default();
        let (s2, st2, ctx) = (stop.clone(), state.clone(), self.ctx.clone());
        // JS8: what is typed while the message goes out joins it (JS8Call's typeahead).
        let typed = matches!(mode, Mode::Js8(_)).then(|| Arc::new(transmit::Typed { text: Mutex::new(text.clone()), ..Default::default() }));
        let typed2 = typed.clone();
        let thread = std::thread::spawn(move || {
            let r = start().and_then(|_| sdr_rig::Job::new_split(mode, &text, &op, to.as_deref(), dial, p.offset_hz, split)).and_then(
                |mut job| {
                    job.parity = parity;
                    job.typed = typed2;
                    transmit::transmit(&job, &op, &link, p.output.as_deref(), p.level, &s2, |s| {
                        st2.lock().unwrap().0 = Some(s);
                        ctx.request_repaint();
                    })
                },
            );
            st2.lock().unwrap().1 = Some(r);
            ctx.request_repaint();
        });
        let what = match &self.tx.to {
            Some(t) if matches!(mode, Mode::Js8(_)) => {
                format!("{} {}", t.call, self.tx.text.trim())
            }
            _ => self.tx.text.trim().to_string(),
        };
        self.tx.running = Some(Running {
            what,
            typed,
            stop,
            state,
            thread: Some(thread),
        });
    }

    /// The bar across the top while a transmission is pending or on the air; Stop and Escape end it.
    pub(crate) fn tx_bar(&mut self, ui: &mut egui::Ui) {
        let done: Vec<_> = self.tx.bg.as_ref().map(|(_, rx)| rx.try_iter().collect()).unwrap_or_default();
        for r in done {
            match r {
                Ok(m) => self.toast(m, false),
                Err(e) => self.error(format!("Rig: {e}")),
            }
        }
        // Spec 5.5: the JS8 decoder pauses while we are keyed.
        let keyed = self.tx.running.as_ref().is_some_and(|r| matches!(r.state.lock().unwrap().0, Some(Status::Keyed { .. })));
        if keyed != self.tx.keyed {
            self.tx.keyed = keyed;
            self.resend_js8();
        }
        let Some(r) = &self.tx.running else { return };
        let what = r.what.clone();
        let (status, done) = r.state.lock().unwrap().clone();
        let typed = r.typed.clone();
        if let Some(t) = typed.as_ref().filter(|t| done.is_none() && !t.locked.load(Ordering::Relaxed)) {
            t.text.lock().unwrap().clone_from(&self.tx.text);
        }
        if let Some(res) = done {
            self.tx.running = None;
            match res {
                Ok(band) => {
                    // The box keeps only what was typed too late for the message.
                    if let Some(t) = typed {
                        self.tx.text = t.unsent.lock().unwrap().clone();
                    }
                    self.toast(format!("Sent on {band}"), false)
                }
                Err(e) if e == "stopped" => self.toast("Transmission stopped", false),
                Err(e) => self.error(format!("Transmit: {e}")),
            }
            return;
        }
        let keyed = matches!(status, Some(Status::Keyed { .. }));
        let text = match status {
            Some(Status::Keyed { slot, of }) => {
                format!("Transmitting…  {slot}/{of}", slot = slot + 1)
            }
            Some(Status::Waiting { at, slot, of }) => format!(
                "Transmitting in {:.0} s  ({}/{of})",
                (at - transmit::now()).max(0.0),
                slot + 1
            ),
            None => "Preparing to transmit…".into(),
        };
        let mut stop = ui.input(|i| i.key_pressed(egui::Key::Escape));
        egui::Panel::top("transmitting")
            .exact_size(40.0)
            .frame(
                egui::Frame::new()
                    .fill(if keyed {
                        *theme::BAD
                    } else {
                        Color32::from_rgb(150, 50, 50)
                    })
                    .inner_margin(egui::Margin::symmetric(12, 0)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        RichText::new(text)
                            .size(17.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.label(RichText::new(what).monospace().color(Color32::WHITE));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        stop |= ui
                            .add(
                                egui::Button::new(
                                    RichText::new("■  Stop transmitting")
                                        .strong()
                                        .color(theme::BAD),
                                )
                                .fill(Color32::WHITE),
                            )
                            .on_hover_text("Release PTT now (Esc)")
                            .clicked();
                    });
                });
            });
        if stop && let Some(r) = &self.tx.running {
            r.stop.store(true, Ordering::Relaxed);
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(200));
    }

    /// Compose box above the JS8 / FT8 decoded list.
    pub(crate) fn tx_compose(&mut self, ui: &mut egui::Ui, id: &str) {
        let Some((dial, mode)) = self.tx_target(id) else {
            return;
        };
        let gate = self.tx_check(dial, mode);
        let busy = self.tx.running.is_some();
        let can = gate.is_ok() && !busy;
        let why = match (&gate, busy) {
            (_, true) => "Already transmitting".to_string(),
            (Err(e), _) => format!("Cannot transmit: {e}"),
            _ => String::new(),
        };
        let mut send: Option<(String, Option<u64>)> = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Transmit").strong());
            ui.label(RichText::new(format!("dial {}", fmt_hz(dial))).monospace())
                .on_hover_text(if self.prefs.tx.sets_dial() { "rigctld sets your rig to this dial frequency in its data mode (USB if it has none)" } else { "No CAT: set your rig to this dial frequency in USB (or DATA-U) by hand" });
            if !self.prefs.tx.sets_dial() {
                let mut on = self.tx.vox_dial == Some(dial);
                if ui
                    .checkbox(&mut on, format!("My rig's dial is on {}", fmt_hz(dial)))
                    .on_hover_text("No CAT: RustSDR cannot see or set your rig. Asked again when the dial changes.")
                    .changed()
                {
                    self.tx.vox_dial = on.then_some(dial);
                }
            }
            // JS8Call never transmits below 500 Hz.
            let lowest = if let Mode::Js8(_) = mode { MIN_TX_OFFSET_HZ } else { 200.0 };
            if ui
                .add(egui::DragValue::new(&mut self.prefs.tx.offset_hz).range(lowest..=2800.0).speed(10.0).prefix("audio ").suffix(" Hz"))
                .on_hover_text(format!("Where in the passband your signal goes. Pick a quiet spot in the waterfall. Not below {lowest:.0} Hz{}.", if lowest > 200.0 { ", as in JS8Call" } else { "" }))
                .changed()
            {
                self.resend_ft8();
            }
            if let Mode::Js8(_) = mode {
                egui::ComboBox::from_id_salt("js8speed")
                    .selected_text(self.prefs.tx.js8_speed.name())
                    .show_ui(ui, |ui| {
                        for s in js8::Submode::ALL {
                            ui.selectable_value(&mut self.prefs.tx.js8_speed, s, s.name());
                        }
                    })
                    .response
                    .on_hover_text("JS8 speed. Others only hear you at the speed they listen to; Normal is the usual one.");
            }
            match &self.tx.to {
                Some(t) => {
                    ui.label(format!("to {}", t.call));
                    if ui.small_button("🗙").on_hover_text("Reply to nobody (general call)").clicked() {
                        self.tx.to = None;
                        self.resend_ft8();
                    }
                }
                None => {
                    ui.label(RichText::new("pick a station in the Table to reply to it").small().color(theme::TEXT_DIM));
                }
            }
        });
        let me = self.prefs.tx.call.trim().to_uppercase();
        let grid: String = self
            .prefs
            .tx
            .grid
            .trim()
            .to_uppercase()
            .chars()
            .take(4)
            .collect();
        // JS8: the user's CQ, HB and reply texts and saved messages, macros filled in.
        let st = self.prefs.js8.station.clone();
        let ctx = self.js8_context();
        let expand = |t: &str| sdr_ch_js8::js8::directed::expand(t, &me, &self.prefs.tx.grid, &st, &ctx).0;
        let mut fill: Option<String> = None;
        ui.horizontal(|ui| {
            if let Mode::Js8(_) = mode {
                let them = self.tx.to.as_ref().map(|t| t.call.clone());
                let hb = expand(&st.hb);
                for (label, text, tip, needs_to) in [
                    ("CQ", expand(&st.cq), "Call anyone: your CQ text", false),
                    ("HB", hb, "Heartbeat: tells listeners you are on the air", false),
                    ("Reply", them.as_ref().map_or(String::new(), |t| format!("{t} {}", expand(&st.reply))), "Your reply text to the picked station", true),
                    ("HW CPY?", them.as_ref().map_or(String::new(), |t| format!("{t} HW CPY?")), "Ask the picked station how they copy you", true),
                ] {
                    let ok = can && (!needs_to || them.is_some());
                    if ui
                        .add_enabled(ok, egui::Button::new(label))
                        .on_hover_text(format!("{tip}: {text}"))
                        .on_disabled_hover_text(if can { "Click a station in the list below first" } else { &why })
                        .clicked()
                    {
                        send = Some((text, None));
                    }
                }
                if !self.prefs.js8.saved.is_empty() {
                    ui.separator();
                }
                let mut drop = None;
                for (i, t) in self.prefs.js8.saved.iter().enumerate() {
                    let short: String = t.chars().take(16).collect();
                    let b = ui.small_button(short).on_hover_text(format!("Put in the box: {}\nRight-click to forget it", expand(t)));
                    if b.clicked() {
                        fill = Some(expand(t));
                    }
                    if b.secondary_clicked() {
                        drop = Some(i);
                    }
                }
                if let Some(i) = drop {
                    self.prefs.js8.saved.remove(i);
                }
            } else {
                let to = self.tx.to.clone();
                let period = mode.period_s();
                // Reply in the other half of the minute from the station.
                let parity = to
                    .as_ref()
                    .map(|t| ((t.utc / period).round() as u64 + 1) % 2);
                let them = to.as_ref().map_or(String::new(), |t| t.call.clone());
                let rep = to.as_ref().map_or(0, |t| t.snr.clamp(-30, 30));
                for (label, text, tip, needs_to) in [
                    ("CQ", format!("CQ {me} {grid}"), "Call anyone", false),
                    (
                        "Call",
                        format!("{them} {me} {grid}"),
                        "Answer the picked station's CQ",
                        true,
                    ),
                    (
                        "Report",
                        format!("{them} {me} {rep:+03}"),
                        "Send their signal report",
                        true,
                    ),
                    (
                        "R+report",
                        format!("{them} {me} R{rep:+03}"),
                        "Confirm their report and send theirs",
                        true,
                    ),
                    (
                        "RR73",
                        format!("{them} {me} RR73"),
                        "Confirm and sign off",
                        true,
                    ),
                    ("73", format!("{them} {me} 73"), "Final goodbye", true),
                ] {
                    let ok = can && (!needs_to || to.is_some());
                    let tip = format!("{tip}: {text}");
                    if ui
                        .add_enabled(ok, egui::Button::new(label))
                        .on_hover_text(&tip)
                        .on_disabled_hover_text(if can {
                            "Click a station in the list below first"
                        } else {
                            &why
                        })
                        .clicked()
                    {
                        send = Some((text, if needs_to { parity } else { None }));
                    }
                }
            }
        });
        // JS8: the addressee, relay path and command as pills, as JS8Call shows them.
        let pills = matches!(mode, Mode::Js8(_)) && self.prefs.js8.pills;
        let my_call = self.prefs.tx.call.clone();
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
            let text = buf.as_str();
            let font = egui::TextStyle::Body.resolve(ui.style());
            let plain = egui::TextFormat::simple(font.clone(), ui.visuals().text_color());
            let mut job = egui::text::LayoutJob::default();
            let mut at = 0;
            for (r, kind) in if pills { js8::message::pills(text, &my_call) } else { Vec::new() } {
                let bg = match kind {
                    js8::message::Pill::Call => *theme::ACCENT,
                    js8::message::Pill::Group => *theme::GOOD,
                    js8::message::Pill::Relay => *theme::WARN,
                    js8::message::Pill::Command => *theme::TEXT_DIM,
                };
                job.append(&text[at..r.start], 0.0, plain.clone());
                job.append(&text[r.clone()], 0.0, egui::TextFormat { background: bg.gamma_multiply(0.45), ..plain.clone() });
                at = r.end;
            }
            job.append(&text[at..], 0.0, plain);
            job.wrap.max_width = wrap;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        // JS8 typeahead: while the message goes out the box stays open for more, unless locked.
        let typed = self.tx.running.as_ref().and_then(|r| r.typed.clone());
        let locked = typed.as_ref().is_some_and(|t| t.locked.load(Ordering::Relaxed));
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.tx.text)
                    .interactive(!locked)
                    .hint_text(if let Mode::Js8(_) = mode {
                        "message (goes to the picked station, or to everyone)"
                    } else {
                        "free text, e.g. a standard message with your callsign"
                    })
                    .layouter(&mut layouter)
                    .desired_width(380.0),
            );
            // Enter never transmits (only a click on Send does): the box keeps the focus.
            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                edit.request_focus();
            }
            if edit.changed() {
                self.js8.last_typed = super::decoders::unix_now();
            }
            if let Mode::Js8(_) = mode
                && !self.tx.text.trim().is_empty()
                && !self.prefs.js8.saved.contains(&self.tx.text.trim().to_string())
                && ui.small_button("Save").on_hover_text("Keep this text as a button (macros like <MYGRID4> and <CALL> are filled in when used)").clicked()
            {
                self.prefs.js8.saved.push(self.tx.text.trim().to_string());
            }
            if ui
                .add_enabled(
                    can && !self.tx.text.trim().is_empty(),
                    egui::Button::new("Send"),
                )
                .on_hover_text("Send in the next time slot")
                .on_disabled_hover_text(&why)
                .clicked()
            {
                let parity = self
                    .tx
                    .to
                    .as_ref()
                    .filter(|_| matches!(mode, Mode::Ft(_)))
                    .map(|t| ((t.utc / mode.period_s()).round() as u64 + 1) % 2);
                send = Some((self.tx.text.trim().to_string(), parity));
            }
        });
        if let Some(t) = fill.filter(|_| typed.is_none()) {
            self.tx.text = t;
        }
        if let Some(t) = &typed {
            let sent = t.sent.lock().unwrap().clone();
            if !sent.is_empty() {
                ui.label(RichText::new(format!("On the air so far: {sent}")).small().monospace());
            }
            let hint = if locked {
                "A command with a checksum goes out as it was typed: the box is locked until it has been sent."
            } else {
                "Type more at the end to add it to this message, until its last frame goes out."
            };
            ui.label(RichText::new(hint).small().color(theme::TEXT_DIM));
        }
        if let Mode::Js8(_) = mode {
            // Word suggestion: dictionary words go out as one code word each; others in pieces.
            let (odd, last) = word_hints(&self.tx.text);
            ui.horizontal_wrapped(|ui| {
                if !odd.is_empty() {
                    ui.label(RichText::new(format!("Not in the dictionary (sent in pieces, longer): {}", odd.join(" "))).small().color(theme::TEXT_DIM));
                }
                for w in js8::complete(&last, 5) {
                    if ui.small_button(w).on_hover_text("Complete the word").clicked() {
                        let keep = self.tx.text.len() - last.len();
                        self.tx.text.truncate(keep);
                        self.tx.text.push_str(w);
                        self.tx.text.push(' ');
                    }
                }
            });
            let bad = sdr_ch_js8::js8::message::unsendable(&self.tx.text);
            if !bad.is_empty() {
                let list: String = bad.iter().map(|c| format!("“{c}” ")).collect();
                ui.label(RichText::new(format!("JS8 cannot send {list}: these characters are dropped")).small().color(theme::WARN));
            }
        }
        if let Err(e) = &gate {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Cannot transmit: {e}"))
                        .small()
                        .color(theme::WARN),
                );
                if ui.link("Transmit settings…").clicked() {
                    self.show_settings = true;
                    self.settings_tab = SettingsTab::Transmit;
                }
            });
        }
        if let Some((text, parity)) = send {
            self.tx.text = text.clone();
            self.start_tx(mode, text, dial, parity);
        }
        ui.separator();
    }

    /// While "Follow the rig's dial" is on: the radio goes where the rig is tuned and the selected
    /// receiver to the middle (SDR++'s rigctl client as a panadapter).
    pub(crate) fn follow_rig_poll(&mut self) {
        let Some(hz) = self.tx.follow.as_ref().and_then(|f| f.changed()) else { return };
        if self.rig.device.as_ref().is_none_or(|d| d.driver == "file") || !self.reachable(hz) {
            return;
        }
        self.rig.engine.send(sdr_core::Command::SetFrequency { hz });
        if let Some(id) = self.rig.selected {
            self.set_offset(id, 0.0);
        }
        self.rig.view.center = 0.0;
    }

    pub(crate) fn transmit_settings(&mut self, ui: &mut egui::Ui) {
        let p = &mut self.prefs.tx;
        if theme::fold(ui, "Your station", "You are responsible for following your licence. Sending stays inside the amateur bands, with the whole signal (dial + audio offset ± its width) checked.") {
        egui::Grid::new("txstation")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Callsign");
                ui.add(
                    egui::TextEdit::singleline(&mut p.call)
                        .hint_text("OZ1ABC")
                        .desired_width(120.0),
                )
                .on_hover_text("Your licensed callsign. Nothing is sent without it.");
                ui.end_row();
                ui.label("Locator");
                ui.add(
                    egui::TextEdit::singleline(&mut p.grid)
                        .hint_text("JO65")
                        .desired_width(120.0),
                )
                .on_hover_text("Your Maidenhead grid square, sent in CQs and heartbeats");
                ui.end_row();
                ui.label("Licence");
                ui.vertical(|ui| {
                    ui.radio_value(&mut p.amateur, true, "Radio amateur")
                        .on_hover_text("Allows the amateur bands of the IARU Region 1 band plan");
                    ui.radio_value(&mut p.amateur, false, "None (receive only)")
                        .on_hover_text("No shortwave transmitting");
                });
                ui.end_row();
            });
        }
        self.radio_control_settings(ui);
        let p = &mut self.prefs.tx;

        if theme::fold(ui, "Sound to the radio", "The rig's USB sound card carries the audio RustSDR sends.") {
        egui::ComboBox::from_id_salt("txout")
            .selected_text(p.output.clone().unwrap_or("System default".into()))
            .width(300.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut p.output, None, "System default");
                for name in sdr_audio::outputs() {
                    ui.selectable_value(&mut p.output, Some(name.clone()), name);
                }
            })
            .response
            .on_hover_text("The rig's USB sound card (often “USB Audio CODEC”)");
        ui.add(egui::Slider::new(&mut p.level, 0.01..=1.0).text("level"))
            .on_hover_text("Audio level sent to the rig");
        ui.label(RichText::new("⚠ Start low; keep the rig's ALC meter near zero.").small().color(theme::WARN))
            .on_hover_text("Raise the level until the rig gives the power you want with the ALC meter showing little or nothing: overdriving makes the signal splatter over other stations.");
        }

        theme::more(ui, "station settings: packet gateway and JS8", |ui| {
            if theme::fold(ui, "Packet BBS gateway", "Packet callers reach a telnet BBS through your rig (the Packet BBS tool under Tools). It transmits by itself only while this is ticked: off by default and again at every start.") {
                self.packet_arm_switch(ui);
            }
            self.js8_station_settings(ui);
        });
    }
}

impl App {
    /// Settings › Transmit › Radio control: rigctld (one the user runs, or one RustSDR starts with
    /// the rig's serial settings and PTT line), a PTT command or VOX; split; the PTT test.
    fn radio_control_settings(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "Radio control", "How RustSDR keys your rig and sets its dial: Hamlib's rigctld (CAT), a PTT command of your own, or the rig's VOX.") {
            return;
        }
        let p = &mut self.prefs.tx;
        let mut how = if p.vox { 2 } else if p.command { 1 } else { 0 };
        ui.radio_value(&mut how, 0, "Hamlib rigctld (CAT)").on_hover_text("RustSDR sets the dial and data mode and keys PTT through rigctld");
        let cat = how == 0;
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.add_enabled(cat, egui::TextEdit::singleline(&mut p.rigctld).desired_width(150.0)).on_hover_text("Address of rigctld, normally 127.0.0.1:4532");
            if let Some(r) = self.tx.testing.as_ref().and_then(|rx| rx.try_recv().ok()) {
                (self.tx.test, self.tx.testing) = (Some(r), None);
            }
            if ui.add_enabled(cat && self.tx.testing.is_none(), egui::Button::new("Test")).on_hover_text("Read the rig's frequency and mode").clicked() {
                let (tx, rx) = std::sync::mpsc::channel();
                let (addr, ctx) = (p.rigctld.clone(), ui.ctx().clone());
                let want = p.launch.then(|| p.rig.args(&p.rigctld));
                let daemon = self.tx.daemon.clone();
                std::thread::spawn(move || {
                    let started = match want {
                        Some(args) => args.and_then(|a| daemon.ensure("rigctld", &a, &addr)),
                        None => Ok(()),
                    };
                    let _ = tx.send(started.and_then(|_| sdr_rig::Rigctld::connect(&addr)).and_then(|mut r| Ok(format!("{} · {}", fmt_hz(r.frequency()?), r.mode()?))));
                    ctx.request_repaint();
                });
                (self.tx.test, self.tx.testing) = (None, Some(rx));
            }
            if self.tx.testing.is_some() {
                ui.spinner();
            }
        });
        match &self.tx.test {
            Some(Ok(s)) if cat => ui.label(RichText::new(format!("Connected: {s}")).small().color(theme::GOOD)),
            Some(Err(e)) if cat => ui.label(RichText::new(e).small().color(theme::BAD)),
            _ => ui.label(RichText::new("Run rigctld yourself, or tick Start rigctld for me.").small().color(theme::TEXT_DIM)).on_hover_text("For example  rigctld -m <model> -r /dev/ttyUSB0  (rigctl -l lists the model numbers)"),
        };
        let mut follow = self.tx.follow.is_some();
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            let tip = "Panadapter: whenever the rig's dial moves, this radio tunes there too, with the selected receiver in the middle. Only reads the rig.";
            if ui.add_enabled(cat, egui::Checkbox::new(&mut follow, "Follow the rig's dial")).on_hover_text(tip).changed() {
                self.tx.follow = follow.then(|| sdr_rig::rigctld::Follow::start(&p.rigctld, std::time::Duration::from_millis(250)));
            }
            if let Some(e) = self.tx.follow.as_ref().and_then(|f| f.error()) {
                ui.label(RichText::new(e).small().color(theme::BAD));
            }
        });
        if cat {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.checkbox(&mut p.launch, "Start rigctld for me").on_hover_text("RustSDR starts Hamlib's rigctld (it must be installed) with these settings when it first needs the rig, and stops it when RustSDR closes");
            });
            if p.launch {
                ui.indent("rigctld_launch", |ui| launch_settings(ui, &mut p.rig, &p.rigctld));
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    let running = self.tx.daemon.running();
                    ui.label(RichText::new(if running { "rigctld is running" } else { "rigctld is not running" }).small().color(if running { theme::GOOD } else { theme::TEXT_DIM }));
                    if running && ui.small_button("Stop").on_hover_text("Stop it now (it starts again when needed, with the settings above)").clicked() {
                        self.tx.daemon.stop();
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.label("Split").on_hover_text("Keeps your transmit audio at 1500–2000 Hz, where the rig's filter is flat and audio harmonics fall outside it: the transmit dial moves instead (as in JS8Call). Your signal stays on the same frequency.");
                ui.radio_value(&mut p.split, Split::None, "None");
                ui.radio_value(&mut p.split, Split::Rig, "Rig").on_hover_text("The rig's own split: VFO B transmits");
                ui.radio_value(&mut p.split, Split::FakeIt, "Fake It").on_hover_text("The dial moves while transmitting and comes back after");
            });
        }
        ui.radio_value(&mut how, 1, "PTT command, no CAT").on_hover_text("A program of yours keys the rig (a GPIO, a relay, a script); you set the dial and USB/DATA mode by hand");
        if how == 1 {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.add(egui::TextEdit::singleline(&mut p.ptt_command).hint_text("/usr/local/bin/ptt %1").desired_width(260.0))
                    .on_hover_text("Run with on to key and off to release; %1 is replaced, or on/off is added at the end. Run directly, not through a shell.");
            });
        }
        ui.radio_value(&mut how, 2, "VOX / no CAT").on_hover_text("The rig transmits when it hears audio; you set its dial and USB/DATA mode by hand");
        (p.vox, p.command) = (how == 2, how == 1);

        // The PTT test: a click, the same checks as sending, keyed for 1 s without audio.
        let target = self.tx_target("js8").or_else(|| self.tx_target("ft8"));
        let sets_dial = self.prefs.tx.sets_dial();
        let gate = match target {
            _ if self.prefs.tx.vox => Err("with VOX the rig keys on the audio: there is no PTT to test".to_string()),
            _ if self.tx.busy() => Err("Already transmitting".to_string()),
            _ if self.tx.ptt_testing.load(Ordering::Relaxed) => Err("testing…".to_string()),
            Some((dial, mode)) => self.tx_check(dial, mode).map(|_| (Some(dial), mode.bandwidth())),
            None if sets_dial => Ok((None, js8::Submode::Normal.bandwidth())),
            None => Err("start the JS8 or FT8 decoder first, so the dial is known".to_string()),
        };
        ui.horizontal(|ui| {
            let b = ui.add_enabled(gate.is_ok(), egui::Button::new("Test PTT (1 s)")).on_hover_text("Keys your rig for one second without audio, after the same checks as sending. With CAT and no decoder running, on the rig's own dial.");
            let b = match &gate {
                Err(e) => b.on_disabled_hover_text(e.as_str()),
                Ok(_) => b,
            };
            if b.clicked()
                && let Ok((dial, bw)) = gate
            {
                let (op, link, offset, start, busy) = (self.operator(), self.prefs.tx.link(), self.prefs.tx.offset_hz, self.rigctld_starter(), self.tx.ptt_testing.clone());
                busy.store(true, Ordering::Relaxed);
                self.tx_background(move || {
                    let r = start().and_then(|_| transmit::ptt_test(&op, &link, dial, offset, bw, std::time::Duration::from_secs(1)));
                    busy.store(false, Ordering::Relaxed);
                    r.map(|band| format!("PTT test on {band}: keyed for 1 s and released"))
                });
            }
        });
    }
}

/// The rigctld RustSDR starts: model, CAT port and its serial settings, the PTT line.
fn launch_settings(ui: &mut egui::Ui, l: &mut Launch, addr: &str) {
    egui::Grid::new("rigctld_args").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label("Model");
        ui.add(egui::DragValue::new(&mut l.model).range(1..=99_999)).on_hover_text("Hamlib's number for your rig (rigctl -l lists them). 1 = no CAT: only a PTT line keys the rig, and you set the dial by hand.");
        ui.end_row();
        ui.label("CAT port");
        ui.add(egui::TextEdit::singleline(&mut l.port).hint_text(if cfg!(windows) { "COM3" } else { "/dev/ttyUSB0" }).desired_width(160.0));
        ui.end_row();
        ui.label("Speed");
        egui::ComboBox::from_id_salt("rig_baud").selected_text(if l.baud == 0 { "Rig's default".to_string() } else { format!("{} baud", l.baud) }).show_ui(ui, |ui| {
            for b in [0, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 115_200] {
                ui.selectable_value(&mut l.baud, b, if b == 0 { "Rig's default".to_string() } else { format!("{b} baud") });
            }
        });
        ui.end_row();
        ui.label("Data bits");
        ui.horizontal(|ui| {
            for (v, t) in [(0, "Default"), (7, "7"), (8, "8")] {
                ui.radio_value(&mut l.data_bits, v, t);
            }
        });
        ui.end_row();
        ui.label("Stop bits");
        ui.horizontal(|ui| {
            for (v, t) in [(0, "Default"), (1, "1"), (2, "2")] {
                ui.radio_value(&mut l.stop_bits, v, t);
            }
        });
        ui.end_row();
        ui.label("Handshake");
        ui.horizontal(|ui| {
            for (v, t) in [(Handshake::Default, "Default"), (Handshake::None, "None"), (Handshake::XonXoff, "XON/XOFF"), (Handshake::Hardware, "Hardware")] {
                ui.radio_value(&mut l.handshake, v, t);
            }
        });
        ui.end_row();
        ui.label("PTT");
        ui.horizontal(|ui| {
            ui.radio_value(&mut l.ptt, PttLine::Cat, "CAT").on_hover_text("The rig's CAT command keys it");
            ui.radio_value(&mut l.ptt, PttLine::Dtr, "DTR").on_hover_text("The DTR line of a serial port keys it (a USB interface or a PTT cable)");
            ui.radio_value(&mut l.ptt, PttLine::Rts, "RTS").on_hover_text("The RTS line of a serial port keys it");
            if l.ptt != PttLine::Cat {
                ui.add(egui::TextEdit::singleline(&mut l.ptt_port).hint_text("same as CAT port").desired_width(140.0));
            }
        });
        ui.end_row();
    });
    if let Err(e) = l.args(addr) {
        ui.label(RichText::new(e).small().color(theme::WARN));
    }
}

/// The words of a typed JS8 line that are not in the JSC dictionary, and the word being typed
/// (upper case; empty when the line ends in a space or the word has other than letters).
fn word_hints(text: &str) -> (Vec<String>, String) {
    let up = text.to_uppercase();
    let letters = |w: &str| w.len() > 1 && w.chars().all(|c| c.is_ascii_alphabetic());
    let last = up.rsplit(' ').next().filter(|w| letters(w)).unwrap_or("").to_string();
    // The word being typed is not judged until it is finished.
    let done = &up[..up.len() - last.len()];
    let odd = done.split_whitespace().filter(|w| letters(w) && !js8::is_word(w)).map(str::to_string).collect();
    (odd, last)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 60 m and 160 m are in the JS8 band list, and every JS8 dial lets a signal anywhere in the
    /// usual offsets through the transmit lock.
    #[test]
    fn every_js8_band_is_inside_a_transmit_segment() {
        let op = Operator { call: "OZ1ABC".into(), grid: "JO65".into(), amateur: true };
        let bands = crate::ui::decoders::def("js8").unwrap().bands();
        for (want, name) in [(1_843_500.0, "160 m"), (5_353_000.0, "60 m")] {
            let dial = bands.iter().find(|b| b.1 == want).expect("in the band list").1;
            assert_eq!(transmit::check(&op, dial, 1500.0, 50.0).unwrap(), name);
        }
        for b in bands {
            for offset in [500.0, 1500.0, 2500.0] {
                assert!(transmit::check(&op, b.1, offset, 50.0).is_ok(), "{} at {offset} Hz", b.0);
            }
        }
    }

    /// Which link the settings make, whether RustSDR sets the dial, and when split applies.
    #[test]
    fn link_dial_and_split_from_the_settings() {
        let mut p = TxPrefs { split: Split::FakeIt, ..Default::default() };
        assert_eq!((p.link(), p.sets_dial(), p.split()), (Link::Cat(sdr_rig::rigctld::DEFAULT_ADDR.into()), true, Split::FakeIt));
        // A started rigctld with the dummy rig only keys a PTT line: the dial is set by hand.
        p.launch = true;
        assert_eq!((p.sets_dial(), p.split()), (false, Split::None));
        p.rig.model = 3073;
        assert!(p.sets_dial());
        (p.command, p.ptt_command) = (true, "ptt %1".into());
        assert_eq!((p.link(), p.sets_dial(), p.split()), (Link::Command("ptt %1".into()), false, Split::None));
        p.vox = true;
        assert_eq!(p.link(), Link::Vox);
    }

    #[test]
    fn word_hints_flag_odd_words_and_the_word_being_typed() {
        let (odd, last) = word_hints("w9xyz hello qzxv hel");
        assert_eq!((odd, last.as_str()), (vec!["QZXV".to_string()], "HEL"));
        assert_eq!(word_hints("HELLO ").1, "");
        assert_eq!(word_hints("SNR?").1, "");
    }
}
