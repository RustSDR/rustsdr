//! Workbench tab, Analyse page, Measure panel: the manual tools for an IQ recording of any size,
//! read in pieces as it is looked at.
//! Its spectrogram with zoom and pan, FFT size, colour range, a time scale and SigMF annotations;
//! a channel dragged over a signal gives its amplitude, frequency, phase and I/Q traces and a
//! slicer; cursors spanning N symbols give the period and symbol rate; the selected span exports
//! as raw IQ, the filtered channel or a trace; a level trigger captures a receiver's channel each
//! time a burst starts. Receive only. The logic is in `sdr_dev_file::view`.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, Color32, RichText, Stroke, pos2, vec2};
use sdr_core::Complex32;
use sdr_dev_file::view::{self, Capture, Channel, Trace, Trigger};
use sdr_dev_file::{FileDevices, Recording};
use std::sync::{Arc, Mutex};

const FFTS: [usize; 6] = [128, 256, 512, 1024, 2048, 4096];
/// Traces are worked out for at most this many samples on screen; zoom in for more.
// shortcut: traces are worked out on the UI thread; move them to a thread if a wide zoom stutters.
const MAX_TRACE: u64 = 2_000_000;
/// Samples an export holds at most.
// shortcut: an export is built in memory before it is saved; stream it to the file for longer spans.
const MAX_EXPORT: u64 = 16_000_000;
const MAX_CAPTURES: usize = 50;
const SPEC_H: f32 = 300.0;
const TRACE_H: f32 = 56.0;

/// (first sample, samples per column, columns, FFT size) a spectrogram is for.
type ViewKey = (u64, u64, usize, usize);

/// How the symbols between the cursors become bits.
#[derive(Clone, Copy, PartialEq)]
enum SymbolsAs {
    /// The sliced trace's value, in this many levels.
    Levels(usize),
    /// The channel's phase, M-PSK.
    Psk(usize),
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Drag {
    #[default]
    Pan,
    Channel,
    Cursors,
}

/// The channel's traces for the samples on screen.
struct Traces {
    /// (first sample, samples, channel) they are for.
    key: (u64, u64, Channel),
    rate: f64,
    /// One per [`Trace::ALL`], with its (lowest, highest) value and its slicing level.
    v: Vec<Vec<f32>>,
    range: Vec<(f32, f32)>,
    auto: Vec<f32>,
}

/// The level trigger while armed: filled on the radio's thread.
pub(crate) struct Armed {
    trigger: Trigger,
    captures: Vec<Capture>,
}

pub(crate) struct IqView {
    pub(crate) path: String,
    pub(crate) rec: Option<Recording>,
    /// Files held in memory: browser uploads, captures and the demo signal.
    pub(crate) mem: FileDevices,
    start: u64,
    /// Samples per column; 0: the whole file.
    step: u64,
    fft: usize,
    /// Colour range (dB).
    db: (f32, f32),
    drag: Drag,
    drag_from: Option<egui::Pos2>,
    cols: Option<(ViewKey, Vec<Vec<f32>>)>,
    /// The picture, and the view and colour range it shows.
    tex: Option<(egui::TextureHandle, ViewKey, (f32, f32))>,
    channel: Option<Channel>,
    traces: Option<Traces>,
    slice_on: Trace,
    /// None: found by itself.
    level: Option<f32>,
    /// Seconds from the start of the file.
    cursors: Option<(f64, f64)>,
    symbols: usize,
    symbols_as: SymbolsAs,
    pub(crate) armed: Option<Arc<Mutex<Armed>>>,
    trig_db: f32,
    pre_ms: f64,
    post_ms: f64,
    /// Each capture with what the 433/868 MHz identifier made of it (ISM bands only).
    captures: Vec<(Capture, String)>,
    /// The last ISM capture's pulses, to compare the next press with (in memory only, never shown).
    last_press: Option<Vec<u32>>,
    pub(crate) error: String,
}

impl Default for IqView {
    fn default() -> Self {
        Self {
            path: String::new(),
            rec: None,
            mem: FileDevices::default(),
            start: 0,
            step: 0,
            fft: 1024,
            db: (-110.0, -20.0),
            drag: Drag::Pan,
            drag_from: None,
            cols: None,
            tex: None,
            channel: None,
            traces: None,
            slice_on: Trace::Amplitude,
            level: None,
            cursors: None,
            symbols: 8,
            symbols_as: SymbolsAs::Levels(2),
            armed: None,
            trig_db: -40.0,
            pre_ms: 2.0,
            post_ms: 50.0,
            captures: Vec::new(),
            last_press: None,
            error: String::new(),
        }
    }
}

/// What the page asks the app to do once drawn.
enum Act {
    Export(u8),
    ToBench,
    /// Demodulated bits and the symbol period (µs).
    SymbolsToBench(Vec<bool>, u32),
    Arm,
    Disarm,
    OpenCapture(usize),
    CaptureToBench(usize),
}

/// A tick spacing near a sixth of `span` (1, 2 or 5 × a power of ten).
fn tick(span: f64) -> f64 {
    let raw = (span / 6.0).max(1e-12);
    let p = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * p).find(|&t| t >= raw).unwrap_or(10.0 * p)
}

/// Sliced pulse widths of a channel for the burst table.
fn to_pulses(ch: &[Complex32], rate: f64, t: Trace, level: Option<f32>) -> Vec<u32> {
    let v = view::trace(ch, rate, t);
    let level = level.unwrap_or_else(|| view::threshold(&v));
    view::pulses_us(&view::slice(&v, level), rate, sdr_ch_ism::bench::import::MAX_GAP_US)
}

impl IqView {
    /// Shows `t0_s` to `t1_s` with the channel `offset_hz` from the centre, `bw_hz` wide (an emission picked on the Analyse page).
    pub(crate) fn focus(&mut self, t0_s: f64, t1_s: f64, offset_hz: f64, bw_hz: f64, rate: f64) {
        let pad = (t1_s - t0_s) * 0.25;
        self.start = ((t0_s - pad).max(0.0) * rate) as u64;
        self.step = (((t1_s - t0_s + 2.0 * pad) * rate / 1000.0) as u64).max(1);
        self.channel = Some(Channel { offset_hz, bandwidth_hz: (bw_hz * 1.5).max(1.0) });
        (self.cursors, self.traces) = (None, None);
    }

    /// The channel dragged in the viewer, if any.
    pub(crate) fn marked(&self) -> Option<Channel> {
        self.channel
    }
}

impl App {
    /// Opens a recording (a path, or a device id with `?rate=` and `fmt=`) on the Workbench tab's
    /// Analyse page.
    pub fn open_in_workbench(&mut self, id: &str) {
        self.workbench.open = true;
        self.workbench.page = super::workbench::Page::Analyse;
        self.go_to("workbench");
        self.an_open(id, false);
    }

    /// Opens a recording in the viewer (the Analyse page calls it for every file it opens).
    pub(crate) fn iq_open(&mut self, id: &str) {
        let iq = &mut self.workbench.iq;
        iq.path = id.to_string();
        match iq.mem.recording(id) {
            Ok(r) => {
                // A new picture, channel and cursors; FFT size, colours, slicer and trigger stay.
                (iq.rec, iq.start, iq.step, iq.cols, iq.channel, iq.traces, iq.cursors, iq.level) = (Some(r), 0, 0, None, None, None, None, None);
                iq.error.clear();
            }
            Err(e) => {
                iq.rec = None;
                iq.error = e.to_string();
            }
        }
    }

    /// The Measure panel: the open recording's spectrogram with a channel, cursors, a slicer and exports.
    pub(crate) fn iq_measure(&mut self, ui: &mut egui::Ui) {
        let mut acts = Vec::new();
        let iq = &mut self.workbench.iq;
        if !iq.error.is_empty() {
            ui.label(RichText::new(&iq.error).color(theme::BAD));
        }
        if iq.rec.is_some() {
            recording(ui, iq, &mut acts);
        }
        for a in acts {
            self.iq_act(a);
        }
    }

    /// Capture from the receiver on a level trigger; the captures open on the Analyse page.
    pub(crate) fn iq_capture(&mut self, ui: &mut egui::Ui) {
        let mut acts = Vec::new();
        trigger(ui, &mut self.workbench.iq, &mut acts);
        for a in acts {
            self.iq_act(a);
        }
    }

    fn iq_to_bench(&mut self, name: String, pulses: Vec<u32>) {
        if pulses.is_empty() {
            return self.toast("Nothing above the slicing level", true);
        }
        self.workbench_pulses(name, vec![pulses], Vec::new());
    }

    fn iq_act(&mut self, a: Act) {
        match a {
            Act::Export(kind) => match span_channel(&mut self.workbench.iq, kind > 0) {
                Ok((stem, freq, raw, rate, ch)) => {
                    let t = self.workbench.iq.slice_on;
                    let (name, bytes) = match (kind, ch) {
                        (1, Some((c, r))) => (format!("{stem}_{freq:.0}Hz_channel.wav"), view::wav(2, r, view::interleave(&c))),
                        (2, Some((c, r))) => (format!("{stem}_{}.wav", t.name().to_lowercase()), view::wav(1, r, view::trace(&c, r, t))),
                        _ => (format!("{stem}_{freq:.0}Hz_iq.wav"), view::wav(2, rate, view::interleave(&raw))),
                    };
                    self.save_as(&name, &bytes);
                }
                Err(e) => self.toast(e, true),
            },
            Act::ToBench => match span_channel(&mut self.workbench.iq, true) {
                Ok((stem, _, _, _, Some((c, r)))) => {
                    let p = to_pulses(&c, r, self.workbench.iq.slice_on, self.workbench.iq.level);
                    self.iq_to_bench(stem, p);
                }
                Ok(_) => {}
                Err(e) => self.toast(e, true),
            },
            Act::SymbolsToBench(bits, us) => {
                let p = sdr_ch_ism::bench::import::nrz_pulses(&bits, us);
                self.workbench_pulses("symbols between the cursors".into(), vec![p], vec![bits]);
            }
            Act::Arm => {
                let Some(ch) = self.selected_channel().map(|c| Channel { offset_hz: c.offset_hz, bandwidth_hz: c.settings.bandwidth_hz }) else {
                    return self.toast("Choose a receiver first: the trigger watches its channel", true);
                };
                let iq = &mut self.workbench.iq;
                let armed = Arc::new(Mutex::new(Armed { trigger: Trigger::new(ch, iq.trig_db, iq.pre_ms / 1e3, iq.post_ms / 1e3), captures: Vec::new() }));
                let a = armed.clone();
                iq.armed = Some(armed);
                self.rig.engine.set_iq_tap("trigger", Some(Box::new(move |f, r, block: &[Complex32]| {
                    let mut a = a.lock().unwrap();
                    let got = a.trigger.push(f, r, block);
                    a.captures.extend(got);
                    let over = a.captures.len().saturating_sub(MAX_CAPTURES);
                    a.captures.drain(..over);
                })));
            }
            Act::Disarm => {
                self.workbench.iq.armed = None;
                self.rig.engine.set_iq_tap("trigger", None);
            }
            Act::OpenCapture(i) => {
                let iq = &mut self.workbench.iq;
                let Some((c, _)) = iq.captures.get(i) else { return };
                let name = format!("capture_{}_{:.0}Hz.wav", i + 1, c.freq);
                let bytes = view::wav(2, c.rate, view::interleave(&c.iq));
                for n in iq.mem.names() {
                    iq.mem.remove(&n);
                }
                iq.mem.add_bytes(&name, bytes);
                self.an_open(&name, true);
            }
            Act::CaptureToBench(i) => {
                let Some((c, _)) = self.workbench.iq.captures.get(i) else { return };
                let p = to_pulses(&c.iq, c.rate, Trace::Amplitude, None);
                self.iq_to_bench(format!("capture {}", i + 1), p);
            }
        }
    }
}

/// The selected span (between the cursors, else on screen, at most [`MAX_EXPORT`] samples): the
/// file's stem, the frequency (the channel's when asked for), its raw IQ and rate, and its channel.
#[allow(clippy::type_complexity)]
fn span_channel(iq: &mut IqView, want_channel: bool) -> Result<(String, f64, Vec<Complex32>, f64, Option<(Vec<Complex32>, f64)>), String> {
    let rec = iq.rec.as_mut().ok_or("Open a recording first")?;
    let (a, b) = match iq.cursors {
        Some((a, b)) => (((a.min(b)) * rec.rate) as u64, ((a.max(b)) * rec.rate) as u64),
        None => (iq.start, iq.start + iq.step * iq.cols.as_ref().map_or(0, |c| c.0.2) as u64),
    };
    let n = b.min(rec.len).saturating_sub(a).min(MAX_EXPORT) as usize;
    if n == 0 {
        return Err("Nothing selected: the span is empty".into());
    }
    let mut raw = vec![Complex32::default(); n];
    let got = rec.read_at(a, &mut raw).map_err(|e| e.to_string())?;
    raw.truncate(got);
    let stem = format!("{}_{:.3}s", rec.name.rsplit_once('.').map_or(rec.name.as_str(), |s| s.0), a as f64 / rec.rate);
    let ch = match (want_channel, iq.channel) {
        (true, Some(c)) => Some(view::channel(&raw, rec.rate, c)),
        (true, None) => return Err("Drag a channel over a signal first".into()),
        _ => None,
    };
    let freq = rec.freq + iq.channel.filter(|_| want_channel).map_or(0.0, |c| c.offset_hz);
    Ok((stem, freq, raw, rec.rate, ch))
}

/// The spectrogram, annotations, channel traces, cursors and exports of the open recording.
fn recording(ui: &mut egui::Ui, iq: &mut IqView, acts: &mut Vec<Act>) {
    let Some(mut rec) = iq.rec.take() else { return };
    recording_in(ui, iq, &mut rec, acts);
    iq.rec = Some(rec);
}

fn recording_in(ui: &mut egui::Ui, iq: &mut IqView, rec: &mut Recording, acts: &mut Vec<Act>) {
    let (rate, len) = (rec.rate, rec.len.max(1));
    ui.horizontal_wrapped(|ui| {
        if iq.channel.is_none() {
            if ui.add(super::analysis::primary("Mark a channel")).on_hover_text("Then drag up or down over a signal in the picture: its band becomes the channel and its traces show below").clicked() {
                iq.drag = Drag::Channel;
            }
            ui.separator();
        }
        ui.label("Drag to");
        ui.radio_value(&mut iq.drag, Drag::Pan, "move").on_hover_text("Drag the spectrogram sideways through the recording; Ctrl + scroll or a pinch zooms");
        ui.radio_value(&mut iq.drag, Drag::Channel, "mark a channel").on_hover_text("Drag up or down over a signal: its band becomes the channel");
        ui.radio_value(&mut iq.drag, Drag::Cursors, "set cursors").on_hover_text("Drag sideways over a number of symbols, then say how many");
        ui.separator();
        let zoom = |iq: &mut IqView, f: f64| iq.step = ((iq.step as f64 * f).round() as u64).max(1);
        if ui.button("Zoom in").clicked() {
            zoom(iq, 0.5);
        }
        if ui.button("Zoom out").clicked() {
            zoom(iq, 2.0);
        }
        if ui.button("Whole").clicked() {
            (iq.start, iq.step) = (0, 0);
        }
    });
    theme::more(ui, "picture settings", |ui| {
        ui.horizontal_wrapped(|ui| {
        ui.label("FFT");
        egui::ComboBox::from_id_salt("iq_fft").selected_text(iq.fft.to_string()).show_ui(ui, |ui| {
            for f in FFTS {
                ui.selectable_value(&mut iq.fft, f, f.to_string());
            }
        });
        ui.label("Colours from");
        ui.add(egui::DragValue::new(&mut iq.db.0).range(-200.0..=iq.db.1 - 1.0).suffix(" dB"));
        ui.label("to");
        ui.add(egui::DragValue::new(&mut iq.db.1).range(iq.db.0 + 1.0..=20.0).suffix(" dB"));
        });
    });

    // Spectrogram: time across, frequency up.
    let width = ui.available_width().max(100.0);
    let cols = (width as usize).min(2048);
    let whole = len.div_ceil(cols as u64).max(1);
    if iq.step == 0 {
        iq.step = whole;
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(width, SPEC_H), egui::Sense::click_and_drag());
    let zoom = if resp.hovered() { ui.input(|i| i.zoom_delta()) } else { 1.0 };
    if zoom != 1.0
        && let Some(p) = resp.hover_pos()
    {
        let frac = ((p.x - rect.left()) / rect.width()) as f64;
        let at = iq.start as f64 + frac * (iq.step * cols as u64) as f64;
        iq.step = ((iq.step as f64 / zoom as f64).round() as u64).clamp(1, whole);
        iq.start = (at - frac * (iq.step * cols as u64) as f64).max(0.0) as u64;
    }
    iq.step = iq.step.min(whole);
    let span = iq.step * cols as u64;
    let shown = iq.start;
    let s_of = |x: f32| shown as f64 + ((x - rect.left()) / rect.width()) as f64 * span as f64;
    let y_of = |off: f64| rect.top() + (0.5 - off / rate) as f32 * rect.height();
    let off_of = |y: f32| rate * (0.5 - ((y - rect.top()) / rect.height()) as f64);
    if resp.drag_started() {
        iq.drag_from = resp.interact_pointer_pos();
    }
    if resp.dragged()
        && let (Some(from), Some(now)) = (iq.drag_from, resp.interact_pointer_pos())
    {
        match iq.drag {
            Drag::Pan => iq.start = (iq.start as f64 - resp.drag_delta().x as f64 / rect.width() as f64 * span as f64).clamp(0.0, len as f64 - 1.0) as u64,
            Drag::Channel => {
                let (a, b) = (off_of(from.y), off_of(now.y));
                iq.channel = Some(Channel { offset_hz: (a + b) / 2.0, bandwidth_hz: (a - b).abs().max(rate / iq.fft as f64) });
            }
            Drag::Cursors => iq.cursors = Some((s_of(from.x) / rate, s_of(now.x) / rate)),
        }
    }
    if resp.drag_stopped() {
        iq.drag_from = None;
    }
    let start = iq.start;
    let x_of = |s: f64| rect.left() + ((s - start as f64) / span as f64) as f32 * rect.width();
    let key = (iq.start, iq.step, cols, iq.fft);
    // shortcut: the whole picture is worked out again on each pan or zoom; keep columns by sample if a huge file stutters.
    if iq.cols.as_ref().is_none_or(|c| c.0 != key) {
        match view::spectrogram(rec, key.0, key.1, key.2, key.3) {
            Ok(c) => iq.cols = Some((key, c)),
            Err(e) => {
                iq.error = e.to_string();
                return;
            }
        }
    }
    let Some((_, data)) = &iq.cols else { return };
    if iq.tex.as_ref().is_none_or(|t| t.1 != key || t.2 != iq.db) {
        let fft = iq.fft;
        let mut px = vec![Color32::BLACK; cols * fft];
        for (c, col) in data.iter().enumerate() {
            for (bin, d) in col.iter().enumerate() {
                px[(fft - 1 - bin) * cols + c] = theme::colormap(((d - iq.db.0) / (iq.db.1 - iq.db.0)).clamp(0.0, 1.0));
            }
        }
        let img = egui::ColorImage::new([cols, fft], px);
        match &mut iq.tex {
            Some(t) => t.0.set(img, egui::TextureOptions::LINEAR),
            None => iq.tex = Some((ui.ctx().load_texture("iq_spectrogram", img, egui::TextureOptions::LINEAR), key, iq.db)),
        }
        if let Some(t) = &mut iq.tex {
            (t.1, t.2) = (key, iq.db);
        }
    }
    let painter = ui.painter_at(rect);
    if let Some(t) = &iq.tex {
        painter.image(t.0.id(), rect, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
    let font = egui::FontId::proportional(11.0);
    for a in &rec.annotations {
        let (top, bottom) = match (a.lo_hz, a.hi_hz) {
            (Some(lo), Some(hi)) => (y_of(hi - rec.freq), y_of(lo - rec.freq)),
            _ => (rect.top(), rect.bottom()),
        };
        let r = egui::Rect::from_min_max(pos2(x_of(a.start as f64), top), pos2(x_of((a.start + a.count) as f64).max(x_of(a.start as f64) + 2.0), bottom));
        painter.rect_stroke(r, 0.0, Stroke::new(1.0, theme::WARN), egui::StrokeKind::Inside);
        painter.text(r.left_top() + vec2(2.0, 1.0), egui::Align2::LEFT_TOP, &a.label, font.clone(), *theme::WARN);
    }
    if let Some(c) = iq.channel {
        let r = egui::Rect::from_x_y_ranges(rect.x_range(), y_of(c.offset_hz + c.bandwidth_hz / 2.0)..=y_of(c.offset_hz - c.bandwidth_hz / 2.0));
        painter.rect(r, 0.0, theme::ACCENT.gamma_multiply(0.15), Stroke::new(1.0, theme::ACCENT), egui::StrokeKind::Inside);
    }
    if let Some((a, b)) = iq.cursors {
        let n = iq.symbols.max(1);
        for k in 0..=n {
            let x = x_of((a + (b - a) * k as f64 / n as f64) * rate);
            let strong = k == 0 || k == n;
            painter.vline(x, rect.y_range(), Stroke::new(if strong { 1.5 } else { 0.5 }, theme::GOOD.gamma_multiply(if strong { 1.0 } else { 0.6 })));
        }
    }
    painter.text(rect.left_top() + vec2(4.0, 2.0), egui::Align2::LEFT_TOP, fmt_hz(rec.freq + rate / 2.0), font.clone(), *theme::TEXT);
    painter.text(rect.left_bottom() + vec2(4.0, -2.0), egui::Align2::LEFT_BOTTOM, fmt_hz(rec.freq - rate / 2.0), font.clone(), *theme::TEXT);

    // Time scale.
    let (scale, _) = ui.allocate_exact_size(vec2(width, 16.0), egui::Sense::hover());
    let (t0, t1) = (start as f64 / rate, (start + span) as f64 / rate);
    let step = tick(t1 - t0);
    let decimals = (-step.log10().floor()).max(0.0) as usize;
    let mut t = (t0 / step).ceil() * step;
    while t <= t1 {
        let x = x_of(t * rate);
        ui.painter().vline(x, scale.top()..=scale.top() + 4.0, Stroke::new(1.0, theme::TEXT_DIM));
        ui.painter().text(pos2(x, scale.top() + 4.0), egui::Align2::CENTER_TOP, format!("{t:.decimals$} s"), font.clone(), *theme::TEXT_DIM);
        t += step;
    }

    if !rec.annotations.is_empty() && theme::fold(ui, "Annotations", "From the recording's SigMF file. Click one to zoom to it; one with a band also becomes the channel.") {
        ui.horizontal_wrapped(|ui| {
            for a in &rec.annotations {
                let label = if a.label.is_empty() { "(no label)" } else { a.label.as_str() };
                if ui.button(label).on_hover_text(format!("{:.6} s, {:.6} s long", a.start as f64 / rate, a.count as f64 / rate)).clicked() {
                    let pad = (a.count / 4).max(1);
                    iq.start = a.start.saturating_sub(pad);
                    iq.step = (a.count + 2 * pad).div_ceil(cols as u64).max(1);
                    if let (Some(lo), Some(hi)) = (a.lo_hz, a.hi_hz) {
                        iq.channel = Some(Channel { offset_hz: (lo + hi) / 2.0 - rec.freq, bandwidth_hz: (hi - lo).abs().max(1.0) });
                    }
                }
            }
        });
    }

    // The channel's traces and the slicer.
    let Some(ch) = iq.channel else {
        ui.label(RichText::new("Choose \"mark a channel\" and drag over a signal for its traces.").color(theme::TEXT_DIM));
        return export(ui, iq, acts);
    };
    if !theme::fold(ui, "Channel", "The marked band, mixed to 0 Hz and filtered to its width, over the time on screen.") {
        return export(ui, iq, acts);
    }
    let n = span.min(len.saturating_sub(iq.start));
    if n > MAX_TRACE {
        ui.label(RichText::new(format!("Zoom in to {:.3} s or less to see the channel's traces.", MAX_TRACE as f64 / rate)).color(theme::TEXT_DIM));
        return export(ui, iq, acts);
    }
    let tkey = (iq.start, n, ch);
    if iq.traces.as_ref().is_none_or(|t| t.key != tkey) {
        let mut raw = vec![Complex32::default(); n as usize];
        let got = rec.read_at(iq.start, &mut raw).unwrap_or(0);
        raw.truncate(got);
        let (c, r) = view::channel(&raw, rate, ch);
        let v: Vec<Vec<f32>> = Trace::ALL.iter().map(|&t| view::trace(&c, r, t)).collect();
        let range = v.iter().map(|v| v.iter().fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)))).collect();
        let auto = v.iter().map(|v| view::threshold(v)).collect();
        iq.traces = Some(Traces { key: tkey, rate: r, v, range, auto });
    }
    let Some(tr) = &iq.traces else { return };
    ui.label(format!("Channel at {}, {:.1} kHz wide (traces at {:.1} kS/s)", fmt_hz(rec.freq + ch.offset_hz), ch.bandwidth_hz / 1e3, tr.rate / 1e3));
    let si = Trace::ALL.iter().position(|&t| t == iq.slice_on).unwrap_or(0);
    let level = iq.level.unwrap_or(tr.auto[si]);
    let per = iq.step as f64 * tr.rate / rate;
    let f = |i: usize| move |k: usize| tr.v[i][k];
    let (amp, freq, phase, i, q) = (f(0), f(1), f(2), f(3), f(4));
    let colour = |i: usize| theme::VFO_COLORS[i % theme::VFO_COLORS.len()];
    let at = |is: &[usize]| is.contains(&si).then_some(level);
    let n = tr.v[0].len();
    strip(ui, "Amplitude", n, &[(&amp, colour(0))], tr.range[0], per, at(&[0]));
    strip(ui, "Frequency (Hz)", n, &[(&freq, colour(1))], tr.range[1], per, at(&[1]));
    strip(ui, "Phase", n, &[(&phase, colour(2))], tr.range[2], per, at(&[2]));
    let iq_range = (tr.range[3].0.min(tr.range[4].0), tr.range[3].1.max(tr.range[4].1));
    strip(ui, "I and Q", n, &[(&i, colour(3)), (&q, colour(4))], iq_range, per, at(&[3, 4]));
    let sliced = |k: usize| if tr.v[si][k] > level { 1.0 } else { 0.0 };
    strip(ui, "Sliced", n, &[(&sliced, *theme::GOOD)], (0.0, 1.0), per, None);
    ui.horizontal_wrapped(|ui| {
        ui.label("Slice the");
        egui::ComboBox::from_id_salt("iq_slice").selected_text(iq.slice_on.name()).show_ui(ui, |ui| {
            for t in Trace::ALL {
                ui.selectable_value(&mut iq.slice_on, t, t.name());
            }
        });
        let mut auto = iq.level.is_none();
        if ui.checkbox(&mut auto, "level found by itself").changed() {
            iq.level = if auto { None } else { Some(level) };
        }
        if let Some(l) = &mut iq.level {
            ui.add(egui::DragValue::new(l).speed(0.001 * (tr.range[si].1 - tr.range[si].0).max(1e-6)).max_decimals(4));
        } else {
            ui.label(RichText::new(format!("{level:.4}")).monospace());
        }
        if ui.button("To the Protocol page").on_hover_text("The sliced pulses of the selected span (between the cursors, else on screen) go to the Protocol page, through the 433/868 MHz decoders").clicked() {
            acts.push(Act::ToBench);
        }
    });

    // Cursors.
    let mut symbols = None;
    if theme::fold(ui, "Cursors", "Drag over a whole number of symbols with \"set cursors\" and say how many: the period and symbol rate follow, and the trace's value in the middle of each symbol can be copied.") {
    ui.horizontal_wrapped(|ui| {
        ui.label("Symbols between the cursors");
        ui.add(egui::DragValue::new(&mut iq.symbols).range(1..=100_000));
        match iq.cursors.and_then(|(a, b)| view::symbol_rate(a, b, iq.symbols).map(|r| (a, b, r))) {
            Some((a, b, (period, baud))) => {
                ui.label(RichText::new(format!("period {:.3} µs, {:.2} symbols/s", period * 1e6, baud)).strong());
                if ui.button("Clear").clicked() {
                    iq.cursors = None;
                }
                symbols = Some((a, b, period));
            }
            None => _ = ui.label(RichText::new("no cursors set").color(theme::TEXT_DIM)),
        }
    });
    if let Some((a, b, period)) = symbols {
        demodulate(ui, &mut iq.symbols_as, iq.slice_on, iq.symbols, tr, rate, (a, b, period), level, acts);
    }
    }
    export(ui, iq, acts);
}

/// The symbols between the cursors: the trace sliced in 2 or 4 levels, or the channel's phase as
/// M-PSK; their levels, slicing levels and noise, and their bits.
#[allow(clippy::too_many_arguments)]
fn demodulate(ui: &mut egui::Ui, how: &mut SymbolsAs, slice_on: Trace, n: usize, tr: &Traces, rate: f64, (a, b, period): (f64, f64, f64), level: f32, acts: &mut Vec<Act>) {
    let si = Trace::ALL.iter().position(|&t| t == slice_on).unwrap_or(0);
    let t0 = tr.key.0 as f64 / rate;
    let (a, b) = (a - t0, b - t0);
    ui.horizontal_wrapped(|ui| {
        ui.label("Symbols as");
        for (v, name, tip) in [
            (SymbolsAs::Levels(2), "2 levels", "The sliced trace above or below the slicing level: 1 bit a symbol"),
            (SymbolsAs::Levels(4), "4 levels", "The sliced trace in four levels (4-FSK on the frequency trace, 4-ASK on the amplitude): 2 bits a symbol, the lowest level 00"),
            (SymbolsAs::Psk(2), "BPSK", "The channel's phase in 2 steps; the carrier's turn and phase are taken out first"),
            (SymbolsAs::Psk(4), "QPSK", "The channel's phase in 4 steps: 2 bits a symbol, 0° is 00"),
            (SymbolsAs::Psk(8), "8PSK", "The channel's phase in 8 steps: 3 bits a symbol, 0° is 000"),
        ] {
            ui.radio_value(how, v, name).on_hover_text(tip);
        }
    });
    let (sy, unit) = match *how {
        SymbolsAs::Levels(k) => {
            let values = view::symbol_values(&tr.v[si], tr.rate, a, b, n);
            (view::levels(&values, k, Some(level)), "")
        }
        SymbolsAs::Psk(m) => {
            let ch: Vec<Complex32> = tr.v[3].iter().zip(&tr.v[4]).map(|(&i, &q)| Complex32::new(i, q)).collect();
            (view::psk(&ch, tr.rate, a, b, n, m), "°")
        }
    };
    let list = |v: &[f32]| v.iter().map(|x| format!("{x:.4}{unit}")).collect::<Vec<_>>().join(", ");
    let spacing = sy.levels.windows(2).map(|w| w[1] - w[0]).fold(f32::MAX, f32::min);
    let share = if spacing > 0.0 && spacing < f32::MAX { format!(" ({:.0} % of the level spacing)", sy.noise / spacing * 100.0) } else { String::new() };
    ui.label(RichText::new(format!("Levels {} · slicing at {} · noise {:.4}{unit}{share}", list(&sy.levels), list(&sy.slicing), sy.noise)).monospace().small())
        .on_hover_text("Where the symbols sit, where they are cut, and how far (RMS) they stray from their level: noise above about a quarter of the spacing means bit errors");
    ui.horizontal_wrapped(|ui| {
        if ui.button("Copy values").on_hover_text("Each symbol's value: the trace in its middle, or its phase for PSK").clicked() {
            ui.ctx().copy_text(sy.values.iter().map(|v| format!("{v:.5}")).collect::<Vec<_>>().join(" "));
        }
        if ui.button("Copy bits").on_hover_text("Each symbol's level as bits, highest first").clicked() {
            ui.ctx().copy_text(sy.bits.iter().map(|&b| if b { '1' } else { '0' }).collect());
        }
        if ui.button("Bits to the Protocol page").on_hover_text("These bits as one message on the Protocol page, to line up, decode step by step and search for a checksum").clicked() && !sy.bits.is_empty() {
            acts.push(Act::SymbolsToBench(sy.bits.clone(), (period * 1e6).round().max(1.0) as u32));
        }
    });
}

fn export(ui: &mut egui::Ui, iq: &IqView, acts: &mut Vec<Act>) {
    if !theme::fold(ui, "Export", "The span between the cursors, or else the one on screen, saved as a file you pick: raw IQ and the filtered channel as 2-channel float WAV that RustSDR and other SDR programs open, the trace as a 1-channel float WAV.") {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button("Raw IQ…").clicked() {
            acts.push(Act::Export(0));
        }
        let ch = iq.channel.is_some();
        if ui.add_enabled(ch, egui::Button::new("Filtered channel…")).on_disabled_hover_text("Mark a channel first").clicked() {
            acts.push(Act::Export(1));
        }
        if ui.add_enabled(ch, egui::Button::new(format!("{} trace…", iq.slice_on.name()))).on_disabled_hover_text("Mark a channel first").clicked() {
            acts.push(Act::Export(2));
        }
    });
}

/// One trace strip: per column the lowest and highest value of the samples it covers, and the
/// slicing level as a line.
fn strip(ui: &mut egui::Ui, name: &str, n: usize, series: &[(&dyn Fn(usize) -> f32, Color32)], range: (f32, f32), per: f64, level: Option<f32>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), TRACE_H), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, theme::PANEL);
    let (lo, hi) = (range.0.min(range.1), range.1.max(range.0 + 1e-6));
    let y = |v: f32| rect.bottom() - 2.0 - (v - lo) / (hi - lo) * (rect.height() - 4.0);
    for (f, color) in series {
        let mut pts = Vec::new();
        for c in 0..rect.width() as usize {
            let i0 = (c as f64 * per) as usize;
            if i0 >= n {
                break;
            }
            let i1 = (((c + 1) as f64 * per) as usize).clamp(i0 + 1, n);
            let (mn, mx) = (i0..i1).map(f).fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(x), b.max(x)));
            let x = rect.left() + c as f32;
            pts.push(pos2(x, y(mn)));
            if mx != mn {
                pts.push(pos2(x, y(mx)));
            }
        }
        p.add(egui::Shape::line(pts, Stroke::new(1.0, *color)));
    }
    if let Some(l) = level {
        p.hline(rect.x_range(), y(l), Stroke::new(1.0, theme::WARN.gamma_multiply(0.7)));
    }
    p.text(rect.left_top() + vec2(4.0, 2.0), egui::Align2::LEFT_TOP, name, egui::FontId::proportional(11.0), *theme::TEXT_DIM);
}

/// The 315, 433 and 868 MHz ISM bands.
pub(crate) fn in_ism_band(hz: f64) -> bool {
    [(313e6, 316e6), (433.05e6, 434.79e6), (863e6, 870e6)].iter().any(|&(lo, hi)| (lo..=hi).contains(&hz))
}

/// What the 433/868 MHz identifier makes of a burst's pulses: a protocol's name only (decoded, or
/// "close to" one), and how sure it is (0..1).
fn ism_name(p: &[u32]) -> Option<(String, f32)> {
    let o = sdr_ch_ism::bench::import::decode(p, &sdr_ch_ism::tpms::Key::new());
    match (o.decoded.first(), o.guess.first()) {
        (Some(d), _) => Some((d.protocol.to_string(), 0.9)),
        (None, Some(g)) if g.score >= 50 => Some((format!("close to {}", g.protocol), g.score as f32 / 125.0)),
        _ => None,
    }
}

/// [`ism_name`] of the bursts in `iq` (at `rate`, centred on them). A capture may start inside a
/// frame, so each burst after a long gap is tried on its own too.
pub(crate) fn ism_name_iq(iq: &[Complex32], rate: f64) -> Option<(String, f32)> {
    let p = to_pulses(iq, rate, Trace::Amplitude, None);
    let bursts = p.split_inclusive(|&us| us >= sdr_ch_ism::bench::import::MAX_GAP_US).skip(1).filter(|b| b.len() > 8);
    // A decode (0.9) beats a guess.
    std::iter::once(&p[..]).chain(bursts).filter_map(ism_name).max_by(|a, b| a.1.total_cmp(&b.1))
}

/// On the 315, 433 and 868 MHz ISM bands: what the 433/868 MHz identifier makes of a capture (a
/// protocol's name only), and against the capture before whether the code is fixed or rolling.
fn ism_label(c: &Capture, last: &mut Option<Vec<u32>>) -> String {
    if !in_ism_band(c.freq) {
        return String::new();
    }
    let p = to_pulses(&c.iq, c.rate, Trace::Amplitude, None);
    let name = ism_name(&p).map_or("no known pattern".into(), |n| n.0);
    let kind = last.as_deref().map_or(String::new(), |prev| format!(" · against the capture before: {}", sdr_ch_ism::bench::code_kind(prev, &p).text()));
    *last = Some(p);
    format!("{name}{kind}")
}

/// The level trigger: arm it on the selected receiver's channel; its captures open on the Analyse
/// page or go to the Protocol page.
fn trigger(ui: &mut egui::Ui, iq: &mut IqView, acts: &mut Vec<Act>) {
    let now = iq.armed.as_ref().map(|a| {
        let mut a = a.lock().unwrap();
        for c in a.captures.drain(..) {
            let what = ism_label(&c, &mut iq.last_press);
            iq.captures.push((c, what));
        }
        a.trigger.now_db()
    });
    let over = iq.captures.len().saturating_sub(MAX_CAPTURES);
    iq.captures.drain(..over);
    if !theme::fold(ui, "Capture from the receiver", "Watches the selected receiver's channel on the running radio and keeps a time window of it each time its level rises above the trigger level: a little before, the rest after. The last 50 are kept here, to analyse here or send to the Protocol page. On the 315, 433 and 868 MHz ISM bands each one also says what the 433/868 MHz identifier makes of it, by name only (the bits are never shown).") {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let armed = now.is_some();
        ui.add_enabled_ui(!armed, |ui| {
            ui.label("Level");
            ui.add(egui::DragValue::new(&mut iq.trig_db).range(-150.0..=0.0).suffix(" dBFS"));
            ui.label("Before");
            ui.add(egui::DragValue::new(&mut iq.pre_ms).range(0.0..=1000.0).suffix(" ms"));
            ui.label("After");
            ui.add(egui::DragValue::new(&mut iq.post_ms).range(1.0..=10_000.0).suffix(" ms"));
        });
        if armed {
            if ui.button("Stop").clicked() {
                acts.push(Act::Disarm);
            }
        } else if ui.add(super::analysis::primary("Arm")).on_hover_text("Uses the selected receiver's frequency and bandwidth; the radio must be running").clicked() {
            acts.push(Act::Arm);
        }
        if let Some(db) = now {
            ui.label(RichText::new(format!("armed, level now {db:.1} dBFS")).color(if db >= iq.trig_db { theme::GOOD } else { theme::TEXT_DIM }));
        }
    });
    for (i, (c, what)) in iq.captures.iter().enumerate().rev() {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{}. at {:.3} s, {}, peak {:.1} dBFS, {:.1} ms", i + 1, c.at_s, fmt_hz(c.freq), c.peak_db, c.iq.len() as f64 / c.rate * 1e3)).monospace());
            if !what.is_empty() {
                ui.label(RichText::new(what).small().color(theme::TEXT_DIM)).on_hover_text("What the 433/868 MHz identifier makes of it, by name only. The bits are never shown or kept.");
            }
            if ui.small_button("Analyse").on_hover_text("Open this capture on the Analyse page").clicked() {
                acts.push(Act::OpenCapture(i));
            }
            if ui.small_button("To the Protocol page").on_hover_text("Its pulses as a message on the Protocol page").clicked() {
                acts.push(Act::CaptureToBench(i));
            }
        });
    }
}
