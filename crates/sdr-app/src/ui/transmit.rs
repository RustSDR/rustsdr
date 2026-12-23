//! Transmitting JS8 and FT8/FT4 through the user's transceiver (rigctld or VOX): the Settings tab,
//! the compose box in the JS8/FT8 decoded window and the red "Transmitting" bar. Desktop only.
//! Every send goes through `sdr_rig::transmit::run`, which refuses anything `sdr_core::tx::check`
//! does not allow; this file only greys out what would be refused.

use super::js8call::MIN_TX_OFFSET_HZ;
use super::settings::SettingsTab;
use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, Color32, RichText};
use sdr_rig::transmit::{self, Status};
use sdr_rig::{Link, Mode, Operator, ft8, js8};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct TxPrefs {
    pub call: String,
    pub grid: String,
    pub amateur: bool,
    /// No CAT: the rig keys on the audio.
    pub vox: bool,
    pub rigctld: String,
    /// Sound output wired to the rig (`None` = system default).
    pub output: Option<String>,
    pub level: f32,
    /// Audio offset of the signal (Hz).
    pub offset_hz: f64,
    pub js8_speed: js8::Submode,
}

impl Default for TxPrefs {
    fn default() -> Self {
        Self {
            call: String::new(),
            grid: String::new(),
            amateur: false,
            vox: false,
            rigctld: sdr_rig::rigctld::DEFAULT_ADDR.into(),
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
    running: Option<Running>,
    /// Result of "Test connection", and the test still running (on its own thread: an address
    /// that does not answer takes up to 2 s).
    test: Option<Result<String, String>>,
    testing: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// VOX (no CAT to set the rig): the dial the user confirmed their rig is on, this session.
    vox_dial: Option<f64>,
    /// Reading the rig's dial through rigctld so the radio follows it, this session.
    follow: Option<sdr_rig::rigctld::Follow>,
}

type Shared = Arc<Mutex<(Option<Status>, Option<Result<String, String>>)>>;

struct Running {
    what: String,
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
        if self.prefs.tx.vox && self.tx.vox_dial != Some(dial) {
            return Err(format!("with VOX, tick that your rig's dial is on {}", fmt_hz(dial)));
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
    }

    pub(crate) fn start_tx(&mut self, mode: Mode, text: String, dial: f64, parity: Option<u64>) {
        let p = self.prefs.tx.clone();
        let op = self.operator();
        let link = if p.vox {
            Link::Vox
        } else {
            Link::Cat(p.rigctld.clone())
        };
        let to = matches!(mode, Mode::Js8(_))
            .then(|| self.tx.to.as_ref().map(|t| t.call.clone()))
            .flatten();
        let (stop, state): (Arc<AtomicBool>, Shared) = Default::default();
        let (s2, st2, ctx) = (stop.clone(), state.clone(), self.ctx.clone());
        let thread = std::thread::spawn(move || {
            let r = sdr_rig::Job::new(mode, &text, &op, to.as_deref(), dial, p.offset_hz).and_then(
                |mut job| {
                    job.parity = parity;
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
            stop,
            state,
            thread: Some(thread),
        });
    }

    /// The bar across the top while a transmission is pending or on the air; Stop and Escape end it.
    pub(crate) fn tx_bar(&mut self, ui: &mut egui::Ui) {
        let Some(r) = &self.tx.running else { return };
        let what = r.what.clone();
        let (status, done) = r.state.lock().unwrap().clone();
        if let Some(res) = done {
            self.tx.running = None;
            match res {
                Ok(band) => self.toast(format!("Sent on {band}"), false),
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
                .on_hover_text(if self.prefs.tx.vox { "VOX: set your rig to this dial frequency in USB (or DATA-U) by hand" } else { "rigctld sets your rig to this dial frequency in its data mode (USB if it has none)" });
            if self.prefs.tx.vox {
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
            ui.add(egui::DragValue::new(&mut self.prefs.tx.offset_hz).range(lowest..=2800.0).speed(10.0).prefix("audio ").suffix(" Hz"))
                .on_hover_text(format!("Where in the passband your signal goes. Pick a quiet spot in the waterfall. Not below {lowest:.0} Hz{}.", if lowest > 200.0 { ", as in JS8Call" } else { "" }));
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
                    }
                }
                None => {
                    ui.label(RichText::new("click a line below to reply to that station").small().color(theme::TEXT_DIM));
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
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.tx.text)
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
        if let Some(t) = fill {
            self.tx.text = t;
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
        theme::section(ui, "Your station");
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
        ui.label(RichText::new("You are responsible for following your licence. Sending stays inside the amateur bands, with the whole signal (dial + audio offset ± its width) checked.").small().color(theme::TEXT_DIM));

        theme::section(ui, "Radio control");
        ui.radio_value(&mut p.vox, false, "Hamlib rigctld (CAT)")
            .on_hover_text("RustSDR sets the dial and data mode and keys PTT through rigctld");
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.add_enabled(
                !p.vox,
                egui::TextEdit::singleline(&mut p.rigctld).desired_width(150.0),
            )
            .on_hover_text("Address of rigctld, normally 127.0.0.1:4532");
            if let Some(r) = self.tx.testing.as_ref().and_then(|rx| rx.try_recv().ok()) {
                (self.tx.test, self.tx.testing) = (Some(r), None);
            }
            if ui
                .add_enabled(!p.vox && self.tx.testing.is_none(), egui::Button::new("Test"))
                .on_hover_text("Read the rig's frequency and mode")
                .clicked()
            {
                let (tx, rx) = std::sync::mpsc::channel();
                let (addr, ctx) = (p.rigctld.clone(), ui.ctx().clone());
                std::thread::spawn(move || {
                    let _ = tx.send(sdr_rig::Rigctld::connect(&addr).and_then(|mut r| Ok(format!("{} · {}", fmt_hz(r.frequency()?), r.mode()?))));
                    ctx.request_repaint();
                });
                (self.tx.test, self.tx.testing) = (None, Some(rx));
            }
            if self.tx.testing.is_some() {
                ui.spinner();
            }
        });
        match &self.tx.test {
            Some(Ok(s)) if !p.vox => ui.label(RichText::new(format!("Connected: {s}")).small().color(theme::GOOD)),
            Some(Err(e)) if !p.vox => ui.label(RichText::new(e).small().color(theme::BAD)),
            _ => ui.label(RichText::new("Start rigctld first, e.g.  rigctld -m <model> -r /dev/ttyUSB0  (rigctl -l lists the model numbers).").small().color(theme::TEXT_DIM)),
        };
        let mut follow = self.tx.follow.is_some();
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            let tip = "Panadapter: whenever the rig's dial moves, this radio tunes there too, with the selected receiver in the middle. Only reads the rig.";
            if ui.add_enabled(!p.vox, egui::Checkbox::new(&mut follow, "Follow the rig's dial")).on_hover_text(tip).changed() {
                self.tx.follow = follow.then(|| sdr_rig::rigctld::Follow::start(&p.rigctld, std::time::Duration::from_millis(250)));
            }
            if let Some(e) = self.tx.follow.as_ref().and_then(|f| f.error()) {
                ui.label(RichText::new(e).small().color(theme::BAD));
            }
        });
        ui.radio_value(&mut p.vox, true, "VOX / no CAT")
            .on_hover_text(
                "The rig transmits when it hears audio; you set its dial and USB/DATA mode by hand",
            );

        theme::section(ui, "Sound to the radio");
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
        ui.label(RichText::new("Start low. Raise the level until the rig gives the power you want with the ALC meter showing little or nothing: overdriving makes the signal splatter over other stations.").small().color(theme::WARN));

        theme::section(ui, "Packet BBS gateway");
        ui.label(RichText::new("Packet callers reach a telnet BBS through your rig (the Packet BBS tab under Tools). It transmits by itself only while this is ticked: off by default and again at every start.").small().color(theme::TEXT_DIM));
        self.packet_arm_switch(ui);
        self.js8_station_settings(ui);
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
    #[test]
    fn word_hints_flag_odd_words_and_the_word_being_typed() {
        let (odd, last) = super::word_hints("w9xyz hello qzxv hel");
        assert_eq!((odd, last.as_str()), (vec!["QZXV".to_string()], "HEL"));
        assert_eq!(super::word_hints("HELLO ").1, "");
        assert_eq!(super::word_hints("SNR?").1, "");
    }
}
