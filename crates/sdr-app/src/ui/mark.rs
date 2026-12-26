//! Mark a signal in the waterfall after it was sent: ⌥/Alt + drag draws a box, and the samples
//! under it come from the last minute of raw IQ each tab keeps (`sdr_session::history`).

use crate::app::{App, fmt_hz};
use crate::engine::EngineHandle;
use eframe::egui::{self, RichText};
use sdr_ch_radio::Settings as RadioSettings;
use sdr_session::history::{IqHistory, Slice};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Raw IQ kept per tab: a minute, at most 320 MB (the full minute up to about 2.8 MS/s).
const KEEP_S: f64 = 60.0;
const KEEP_BYTES: usize = 320 << 20;
/// Most samples taken out of one box (128 MB as f32).
const MAX_SAMPLES: usize = 16 << 20;
/// The key to hold while dragging a box (Option on a Mac).
pub(crate) const MARK_KEY: &str = if cfg!(target_os = "macos") { "Option + drag" } else { "Alt + drag" };

/// How the in-memory recordings of marked boxes are named.
pub(crate) const MARKED: &str = "Marked";

pub(crate) struct RigMark {
    pub(crate) history: Arc<Mutex<IqHistory>>,
    /// The receiver to put on a recording opened from a box, once its sample rate is known.
    pub(crate) first_vfo: Option<(f64, RadioSettings)>,
    marked: Option<Marked>,
    /// A box being mixed down off the UI thread, and the result to come.
    mixing: Option<(Marked, std::sync::mpsc::Receiver<crate::engine::Mixed>)>,
    /// Whether the engine is filling `history` (off unless Settings or the one-radio radar ask).
    kept: bool,
}

impl RigMark {
    pub(crate) fn new(_engine: &mut EngineHandle) -> Self {
        let history = Arc::new(Mutex::new(IqHistory::new(KEEP_S, KEEP_BYTES)));
        Self { history, first_vfo: None, marked: None, mixing: None, kept: false }
    }
}

impl App {
    /// Settings › Display › Keep the last minute of radio.
    pub fn set_keep_last_minute(&mut self, on: bool) {
        self.prefs.keep_iq = on;
    }

    /// Each frame: keep the last minute of radio only while Settings asks for it or the one-radio
    /// radar reads it. Off by default: it packs every block of samples on the radio's thread.
    pub(crate) fn mark_sync(&mut self) {
        self.mark_measured();
        #[cfg(not(target_arch = "wasm32"))]
        let radar = self.radar.uses_history;
        #[cfg(target_arch = "wasm32")]
        let radar = false;
        let want = self.prefs.keep_iq || radar;
        let m = &mut self.rig.mark;
        if want != m.kept {
            m.kept = want;
            if !want {
                *m.history.lock().unwrap() = IqHistory::new(KEEP_S, KEEP_BYTES);
            }
            self.rig.engine.set_history(want.then(|| m.history.clone()));
        }
    }
}

struct Marked {
    slice: Slice,
    lo_hz: f64,
    hi_hz: f64,
    /// Where its menu shows.
    at: egui::Pos2,
}

impl Marked {
    fn centre(&self) -> f64 {
        (self.lo_hz + self.hi_hz) / 2.0
    }
    fn width(&self) -> f64 {
        self.hi_hz - self.lo_hz
    }
}

impl App {
    /// A box over the waterfall rows at `rows` (fractions of its height, top = newest) and the
    /// offsets `offs` (Hz from the current centre): takes what was received there out of the
    /// history and offers what to do with it at `at`.
    pub fn mark(&mut self, rows: (f32, f32), offs: (f64, f64), at: egui::Pos2) {
        if !self.rig.mark.kept {
            return self.toast("Turn on \"Keep the last minute of radio\" in Settings › Display to mark signals that have already gone", true);
        }
        let wf = &self.rig.waterfall;
        let (Some(new), Some(old)) = (wf.row_at(rows.0.min(rows.1)), wf.row_at(rows.0.max(rows.1))) else {
            return self.toast("Nothing in the waterfall there yet", true);
        };
        let (newest, centre, rate) = new;
        // A row shows the 40 ms before it was drawn, and drawing lags reading by a frame or two.
        let pad = Duration::from_millis(100);
        let from = old.0.checked_sub(pad + Duration::from_millis(40)).unwrap_or(old.0);
        // The columns in that row's own tuning (the radio may have been retuned since).
        let hz = |off: f64| centre + off / self.rig.rate * rate;
        let (lo, hi) = (hz(offs.0.min(offs.1)), hz(offs.0.max(offs.1)));
        let taken = self.rig.mark.history.lock().unwrap().take(from, newest + pad);
        match taken.slice(MAX_SAMPLES) {
            Some(slice) if slice.centre_hz == centre && slice.rate == rate && !slice.iq.is_empty() => {
                self.rig.mark.marked = Some(Marked { slice, lo_hz: lo, hi_hz: hi.max(lo + 100.0), at });
            }
            _ => {
                let kept = self.rig.mark.history.lock().unwrap().capacity_secs(rate);
                self.toast(format!("That is older than the last {kept:.0} s of radio kept"), true);
            }
        }
    }

    /// The menu next to a marked box.
    pub(crate) fn mark_menu(&mut self, ctx: &egui::Context) {
        let Some(m) = &self.rig.mark.marked else { return };
        let secs = m.slice.iq.len() as f64 / m.slice.rate;
        let mut act = None;
        egui::Area::new(egui::Id::unique("mark-menu")).fixed_pos(m.at).order(egui::Order::Foreground).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.label(RichText::new(format!("{}  ·  {} wide  ·  {secs:.1} s", fmt_hz(m.centre()), sdr_core::format_hz(m.width()))).strong());
                ui.horizontal(|ui| {
                    if ui.add(super::analysis::primary("🔬  What is this?")).on_hover_text("Measure what you marked and look it up in your own signals, the signal database and (if set up) an AI model. The selected receiver moves onto it.").clicked() {
                        act = Some(1);
                    }
                    if ui.button("📼  Open as recording").on_hover_text("Open what you marked in a new tab as a recording that repeats, with a receiver on it, to listen or start any decoder").clicked() {
                        act = Some(2);
                    }
                    if ui.button("🔀  Run the flowgraph").on_hover_text("Run the Flowgraph tab's graph on what you marked, as fast as it goes, centred on the box; its probes and text show in the tab, and it can run again after a change").clicked() {
                        act = Some(3);
                    }
                    if ui.button("✖").on_hover_text("Close (Esc)").clicked() {
                        act = Some(0);
                    }
                });
            });
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            act = Some(0);
        }
        match act {
            Some(1) => self.mark_analyse(),
            Some(2) => self.mark_open(),
            Some(3) => self.mark_flow(),
            Some(_) => self.rig.mark.marked = None,
            None => {}
        }
    }

    /// Measures the box (like the analyser channel does live) off the UI thread (up to ~0.3 s for
    /// the longest box); [`App::mark_measured`] shows it in What is this signal?.
    fn mark_analyse(&mut self) {
        let Some(mut m) = self.rig.mark.marked.take() else { return };
        let iq = std::mem::take(&mut m.slice.iq);
        let rx = self.rig.engine.mix(&self.ctx, iq, m.centre() - m.slice.centre_hz, m.slice.rate, m.width());
        self.rig.mark.mixing = Some((m, rx));
    }

    /// Each frame: a mixed box goes to What is this signal?.
    fn mark_measured(&mut self) {
        let Some((m, rx)) = &self.rig.mark.mixing else { return };
        let crate::engine::Mixed { iq: narrow, rate: nrate, meas } = match rx.try_recv() {
            Ok(mixed) => mixed,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.rig.mark.mixing = None; // the radio worker went away
                return;
            }
        };
        let (centre, bw, rate, at) = (m.centre(), m.width(), m.slice.rate, m.slice.centre_hz);
        self.rig.mark.mixing = None;
        // The receiver follows, so what is saved or heard next is this signal.
        if at == self.rig.center_hz
            && let Some(c) = self.selected_channel()
        {
            let (id, mut s) = (c.id, c.settings.clone());
            s.bandwidth_hz = bw.clamp(100.0, rate);
            self.tune_to(centre);
            self.send_settings(id, s);
        }
        use base64::Engine;
        let bytes: Vec<u8> = narrow.iter().flat_map(|z| [z.re.to_le_bytes(), z.im.to_le_bytes()]).flatten().collect();
        let iq = (nrate, base64::engine::general_purpose::STANDARD.encode(bytes));
        self.show_measured(centre, meas, Some(iq));
    }

    /// Keeps the box for the Flowgraph tab, centred on it at the rate a receiver would give the
    /// graph (at most 2.5 MS/s), and runs the graph on it.
    fn mark_flow(&mut self) {
        let Some(m) = self.rig.mark.marked.take() else { return };
        let (centre, rate, width) = (m.centre(), m.slice.rate, m.width());
        let factor = (rate / 2.5e6).ceil().max(1.0) as usize;
        let mut iq = m.slice.iq;
        sdr_dsp::Nco::new(centre - m.slice.centre_hz, rate).mix(&mut iq);
        let mut narrow = Vec::with_capacity(iq.len() / factor + 1);
        sdr_dsp::Decimator::new(factor).process(&iq, &mut narrow);
        let what = format!("{} · {} wide · {:.1} s", fmt_hz(centre), sdr_core::format_hz(width), iq.len() as f64 / rate);
        self.flow.marked = Some((rate / factor as f64, narrow, what));
        self.flow.open = true;
        self.go_to("flow");
        self.flow_run_marked();
    }

    /// Opens the box in a new tab as a repeating recording (the whole band, so any decoder can
    /// run on it) with a receiver on the marked signal.
    // Its bytes are freed when its tab closes (`free_marked`).
    fn mark_open(&mut self) {
        let Some(m) = self.rig.mark.marked.take() else { return };
        // 16-bit I/Q: half the size of f32 and finer than the 8 bits kept. At the radio's own level
        // (full scale 1.0): scaled up to full scale, every box looked like an overloaded radio.
        let k = 32767.0;
        let bytes: Vec<u8> = m.slice.iq.iter().flat_map(|z| [((z.re * k) as i16).to_le_bytes(), ((z.im * k) as i16).to_le_bytes()]).flatten().collect();
        let name = format!("{MARKED} {} at {}", fmt_hz(m.centre()), crate::platform::local(crate::ui::decoders::unix_now()).format("%H:%M:%S"));
        self.files.add_bytes(&name, bytes);
        let mut s = self.selected_channel().map(|c| c.settings.clone()).unwrap_or_default();
        s.bandwidth_hz = m.width();
        let id = format!("{name}?rate={}&freq={}&fmt=cs16", m.slice.rate, m.slice.centre_hz);
        self.add_rig();
        self.rig.mark.first_vfo = Some((m.centre() - m.slice.centre_hz, s));
        self.open_device("file", id);
    }
}
