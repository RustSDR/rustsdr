//! Spectrum and waterfall display options (Settings › Display) and the pure parts behind them:
//! level units and scales, colour maps, peak finding, channel measurements, waterfall row pacing.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, RichText};
use sdr_core::{Command, FftWindow, FrameCombine};

#[derive(Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub(crate) enum TraceStyle {
    /// A line with a fading fill under it.
    #[default]
    Gradient,
    Line,
    Fill,
    /// Where the line has been lately, brighter where it often was (a persistence display).
    Histogram,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub(crate) enum Unit {
    #[default]
    DbFs,
    Dbm,
    Dbv,
}

impl Unit {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Unit::DbFs => "dB",
            Unit::Dbm => "dBm",
            Unit::Dbv => "dBV",
        }
    }

    /// Add to a dBFS level to get this unit; `cal_db` is what 0 dBFS is in dBm.
    pub(crate) fn offset(self, cal_db: f32) -> f32 {
        match self {
            Unit::DbFs => 0.0,
            Unit::Dbm => cal_db,
            // 50 Ω: P = V²/50, so dBV = dBm − 10·log10(1000/50).
            Unit::Dbv => cal_db - 13.010_3,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub(crate) enum Palette {
    #[default]
    Classic,
    Turbo,
    Viridis,
    Heat,
    Grey,
}

impl Palette {
    pub(crate) const ALL: [(Palette, &'static str); 5] =
        [(Palette::Classic, "Classic"), (Palette::Turbo, "Rainbow"), (Palette::Viridis, "Viridis"), (Palette::Heat, "Heat"), (Palette::Grey, "Grey")];

    /// Colour of `t` (0 = weakest, 1 = strongest).
    pub(crate) fn colour(self, t: f32) -> Color32 {
        match self {
            Palette::Classic => theme::colormap(t),
            Palette::Turbo => theme::gradient(&[(0.0, [0.19, 0.07, 0.23]), (0.25, [0.27, 0.68, 0.99]), (0.5, [0.64, 0.99, 0.24]), (0.75, [0.98, 0.6, 0.13]), (1.0, [0.48, 0.02, 0.01])], t),
            Palette::Viridis => theme::gradient(&[(0.0, [0.267, 0.005, 0.329]), (0.25, [0.229, 0.322, 0.546]), (0.5, [0.128, 0.567, 0.551]), (0.75, [0.369, 0.789, 0.383]), (1.0, [0.993, 0.906, 0.144])], t),
            Palette::Heat => theme::gradient(&[(0.0, [0.0, 0.0, 0.0]), (0.4, [0.75, 0.05, 0.0]), (0.75, [1.0, 0.8, 0.0]), (1.0, [1.0, 1.0, 1.0])], t),
            Palette::Grey => theme::gradient(&[(0.0, [0.0, 0.0, 0.0]), (1.0, [1.0, 1.0, 1.0])], t),
        }
    }
}

/// How waterfall rows are made from spectrum frames.
#[derive(Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub(crate) enum RowMode {
    /// One row per frame.
    #[default]
    Sync,
    /// One row per `row_s`, the highest level of the frames in it.
    Max,
    /// One row per `row_s`, the mean level of the frames in it.
    Avg,
}

/// Spectrum and waterfall options; the defaults are the look the app always had.
#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct SpectrumPrefs {
    pub(crate) fft: sdr_core::SpectrumOptions,
    pub(crate) style: TraceStyle,
    pub(crate) min_hold: bool,
    /// How fast the peak-hold line falls back, dB per second (0 = held until cleared).
    pub(crate) peak_fall_db_s: f32,
    pub(crate) unit: Unit,
    /// What 0 dBFS is in dBm, from a signal of known power.
    pub(crate) cal_db: f32,
    /// Power on a linear scale instead of dB.
    pub(crate) linear: bool,
    /// Grid brightness, 1 = the usual.
    pub(crate) grid: f32,
    pub(crate) peak_labels: bool,
    pub(crate) measure: bool,
    /// THD, SINAD and SFDR of the strongest tone in view.
    pub(crate) distortion: bool,
    /// How far above the stored trace the mask test's line goes, dB.
    pub(crate) mask_margin_db: f32,
    pub(crate) status: bool,
    pub(crate) palette: Palette,
    pub(crate) wf_hidden: bool,
    pub(crate) wf_on_top: bool,
    pub(crate) wf_times: bool,
    pub(crate) wf_mode: RowMode,
    pub(crate) wf_row_s: f32,
}

impl Default for SpectrumPrefs {
    fn default() -> Self {
        Self {
            fft: Default::default(),
            style: TraceStyle::Gradient,
            min_hold: false,
            peak_fall_db_s: 0.0,
            unit: Unit::DbFs,
            cal_db: 0.0,
            linear: false,
            grid: 1.0,
            peak_labels: false,
            measure: false,
            distortion: false,
            mask_margin_db: 6.0,
            status: false,
            palette: Palette::Classic,
            wf_hidden: false,
            wf_on_top: false,
            wf_times: false,
            wf_mode: RowMode::Sync,
            wf_row_s: 0.2,
        }
    }
}

/// Height of `db` in a plot from `lo` (0) to `hi` (1), on a dB or a linear power scale.
pub(crate) fn y_frac(db: f32, (lo, hi): (f32, f32), linear: bool) -> f32 {
    let f = if linear {
        let p = |d: f32| 10f32.powf(d / 10.0);
        (p(db) - p(lo)) / (p(hi) - p(lo))
    } else {
        (db - lo) / (hi - lo)
    };
    f.clamp(0.0, 1.0)
}

/// A level in `unit` (already offset) as linear power or voltage with an SI prefix.
pub(crate) fn linear_label(db: f32, unit: Unit) -> String {
    let (v, u) = match unit {
        Unit::DbFs => return format!("{:.1e}", 10f64.powf(db as f64 / 10.0)),
        Unit::Dbm => (10f64.powf((db as f64 - 30.0) / 10.0), "W"),
        Unit::Dbv => (10f64.powf(db as f64 / 20.0), "V"),
    };
    let (scale, p) = [(1.0, ""), (1e-3, "m"), (1e-6, "µ"), (1e-9, "n"), (1e-12, "p"), (1e-15, "f")]
        .into_iter()
        .find(|(s, _)| v >= *s * 0.9995)
        .unwrap_or((1e-15, "f"));
    format!("{:.3} {p}{u}", v / scale)
}

/// Noise bandwidth of a window in bins, from its cosine terms: (a0² + ½·Σ ak²) / a0².
pub(crate) fn enbw_bins(w: FftWindow) -> f64 {
    let t = w.cosine_terms();
    (t[0] * t[0] + t[1..].iter().map(|a| a * a / 2.0).sum::<f64>()) / (t[0] * t[0])
}

/// The `N` highest peaks in `data[range]`, highest first: local maxima standing at least
/// `prominence` dB above the level `gap` bins to either side, and `gap` bins from a higher one.
pub(crate) fn peaks<const N: usize>(data: &[f32], range: std::ops::Range<usize>, gap: usize, prominence: f32) -> [Option<usize>; N] {
    let mut top = [None; N];
    let n = data.len();
    let gap = gap.max(1);
    for i in range.start.max(1)..range.end.min(n.saturating_sub(1)) {
        let v = data[i];
        if v < data[i - 1] || v <= data[i + 1] || v - data[i.saturating_sub(gap)].max(data[(i + gap).min(n - 1)]) < prominence {
            continue;
        }
        // A higher peak nearby wins; a lower one nearby is replaced.
        if let Some(k) = top.iter().position(|t| t.is_some_and(|t: usize| t.abs_diff(i) < gap)) {
            if data[top[k].unwrap()] >= v {
                continue;
            }
            top[k..].rotate_left(1);
            top[N - 1] = None;
        }
        if let Some(k) = top.iter().position(|t| t.is_none_or(|t| data[t] < v)) {
            top[k..].rotate_right(1);
            top[k] = Some(i);
        }
    }
    top
}

/// Levels of a receiver's band in a spectrum frame.
#[derive(Debug, PartialEq)]
pub(crate) struct Measure {
    /// Power in the band, dBFS (a full-scale tone = 0).
    pub(crate) power_db: f32,
    /// Band power over the noise in the same width, from the quieter neighbour channel.
    pub(crate) snr_db: Option<f32>,
    /// Width holding 99 % of the band's power.
    pub(crate) obw_hz: f64,
    /// Power in the channels just below and above, relative to the band (dBc).
    pub(crate) acp_db: (Option<f32>, Option<f32>),
}

/// Measures bins `a..b` of a dB frame (`bin_hz` apart, window noise bandwidth `enbw` bins).
pub(crate) fn measure(db: &[f32], (a, b): (usize, usize), bin_hz: f64, enbw: f64) -> Option<Measure> {
    let n = db.len();
    let b = b.min(n);
    if a >= b {
        return None;
    }
    let p = |i: usize| 10f64.powf(db[i] as f64 / 10.0);
    let sum = |r: std::ops::Range<usize>| r.map(p).sum::<f64>();
    let w = b - a;
    let total = sum(a..b);
    let lower = (a >= w).then(|| sum(a - w..a));
    let upper = (b + w <= n).then(|| sum(b..b + w));
    let dbc = |x: f64| (10.0 * (x / total).log10()) as f32;
    let noise = lower.into_iter().chain(upper).reduce(f64::min);
    let (mut cum, mut first, mut last) = (0.0, a, a);
    for i in a..b {
        cum += p(i);
        if cum < 0.005 * total {
            first = i + 1;
        }
        if cum <= 0.995 * total {
            last = i + 1;
        }
    }
    Some(Measure {
        power_db: (10.0 * (total / enbw).log10()) as f32,
        snr_db: noise.map(|nz| (10.0 * ((total - nz).max(nz * 1e-3) / nz).log10()) as f32),
        obw_hz: (last.min(b - 1) + 1 - first.min(last)) as f64 * bin_hz,
        acp_db: (lower.map(dbc), upper.map(dbc)),
    })
}

/// A tone's distortion: harmonics against the tone (THD, dB; `None` when no harmonic is in view),
/// the tone against everything else (SINAD, dB) and against the strongest other bin (SFDR, dBc).
#[derive(Debug, PartialEq)]
pub(crate) struct Distortion {
    pub(crate) tone_hz: f64,
    pub(crate) thd_db: Option<f32>,
    pub(crate) sinad_db: f32,
    pub(crate) sfdr_db: f32,
}

/// Bins either side of a peak that belong to it (the window's main lobe).
const LOBE: usize = 4;

/// [`Distortion`] of the strongest bin in `a..b` of a dB frame whose bin 0 is at `start_hz`,
/// `bin_hz` apart. Harmonics are at whole multiples of the tone's own frequency, so on a radio's
/// spectrum they show only when the view reaches that far.
pub(crate) fn distortion(db: &[f32], (a, b): (usize, usize), start_hz: f64, bin_hz: f64) -> Option<Distortion> {
    let b = b.min(db.len());
    if b < a + 2 * LOBE + 2 || bin_hz <= 0.0 {
        return None;
    }
    let k = (a..b).max_by(|&x, &y| db[x].total_cmp(&db[y]))?;
    let p = |i: usize| 10f64.powf(db[i] as f64 / 10.0);
    let lobe = |c: usize| c.saturating_sub(LOBE).max(a)..(c + LOBE + 1).min(b);
    let tone: f64 = lobe(k).map(p).sum();
    let total: f64 = (a..b).map(p).sum();
    let tone_hz = start_hz + k as f64 * bin_hz;
    let spur = (a..b).filter(|i| !lobe(k).contains(i)).map(|i| db[i]).fold(f32::MIN, f32::max);
    let harmonics: Vec<f64> = (2..=5)
        .map(|h| ((h as f64 * tone_hz - start_hz) / bin_hz).round())
        .filter(|&i| i >= a as f64 && i < b as f64)
        .map(|i| lobe(i as usize).map(p).sum())
        .collect();
    let db10 = |x: f64| (10.0 * x.log10()) as f32;
    Some(Distortion {
        tone_hz,
        thd_db: (!harmonics.is_empty()).then(|| db10(harmonics.iter().sum::<f64>() / tone)),
        sinad_db: db10(total / (total - tone).max(total * 1e-12)),
        sfdr_db: db[k] - spur,
    })
}

/// A limit line for the spectrum: made from a trace plus a margin, then every frame is checked
/// against it, bin by bin, at the same tuning.
pub(crate) struct Mask {
    /// The tuning it was made at (centre, rate), Hz.
    pub(crate) at: (f64, f64),
    pub(crate) limit: Vec<f32>,
    /// Frames checked and frames over the line.
    pub(crate) frames: u32,
    pub(crate) fails: u32,
}

impl Mask {
    /// `margin_db` above the highest level within `spread` bins either side, so a signal that
    /// drifts a little stays under it.
    pub(crate) fn from_trace(at: (f64, f64), db: &[f32], margin_db: f32, spread: usize) -> Self {
        let n = db.len();
        let limit = (0..n).map(|i| db[i.saturating_sub(spread)..(i + spread + 1).min(n)].iter().copied().fold(f32::MIN, f32::max) + margin_db).collect();
        Self { at, limit, frames: 0, fails: 0 }
    }

    /// Bins over the line and the most any is over (dB); `None` when the frame is at another
    /// tuning or size.
    pub(crate) fn check(&self, at: (f64, f64), db: &[f32]) -> Option<(usize, f32)> {
        (at == self.at && db.len() == self.limit.len()).then(|| {
            db.iter().zip(&self.limit).filter(|(d, l)| d > l).fold((0, 0.0), |(n, worst), (d, l)| (n + 1, f32::max(worst, d - l)))
        })
    }

    /// Counts a frame in the pass/fail tally.
    pub(crate) fn feed(&mut self, at: (f64, f64), db: &[f32]) {
        if let Some((over, _)) = self.check(at, db) {
            self.frames += 1;
            self.fails += (over > 0) as u32;
        }
    }
}

/// Makes waterfall rows from spectrum frames: every frame, or one row per time step of the
/// highest or mean levels in it.
#[derive(Default)]
pub(crate) struct RowPacer {
    acc: Vec<f32>,
    frames: u32,
    since: f64,
}

impl RowPacer {
    /// Adds a frame at `now` (s); the row to draw when one is due.
    pub(crate) fn feed<'a>(&'a mut self, db: &'a [f32], mode: RowMode, now: f64, row_s: f64) -> Option<&'a [f32]> {
        if mode == RowMode::Sync {
            self.frames = 0;
            return Some(db);
        }
        if self.frames == 0 || self.acc.len() != db.len() {
            self.acc.clear();
            self.acc.extend_from_slice(db);
            (self.frames, self.since) = (1, now);
        } else {
            for (a, d) in self.acc.iter_mut().zip(db) {
                *a = if mode == RowMode::Max { a.max(*d) } else { *a + d };
            }
            self.frames += 1;
        }
        if now - self.since < row_s {
            return None;
        }
        if mode == RowMode::Avg {
            let k = self.frames as f32;
            self.acc.iter_mut().for_each(|a| *a /= k);
        }
        self.frames = 0;
        Some(&self.acc)
    }
}

/// `frequency_hz,level` lines of a spectrum frame, DC in the middle.
pub(crate) fn spectrum_csv(centre_hz: f64, rate: f64, db: &[f32], offset: f32, unit: Unit) -> String {
    let n = db.len().max(1) as f64;
    let mut out = format!("frequency_hz,level_{}\n", unit.label().to_lowercase());
    for (i, d) in db.iter().enumerate() {
        out += &format!("{:.1},{:.2}\n", centre_hz + (i as f64 / n - 0.5) * rate, d + offset);
    }
    out
}

/// The spectrum line as an RGBA picture `w`×`h`: dark background, a grid line every 10 dB of
/// `range` and every tenth of the width, the line in green (each column spans the levels it covers).
pub(crate) fn spectrum_rgba(db: &[f32], (lo, hi): (f32, f32), w: usize, h: usize) -> Vec<u8> {
    let mut px = vec![[16u8, 18, 24, 255]; w * h];
    let y_of = |v: f32| ((1.0 - ((v - lo) / (hi - lo).max(1e-3)).clamp(0.0, 1.0)) * (h - 1) as f32).round() as usize;
    let mut g = (lo / 10.0).ceil() * 10.0;
    while g <= hi {
        px[y_of(g) * w..][..w].fill([50, 56, 68, 255]);
        g += 10.0;
    }
    for x in (0..w).step_by(w.div_ceil(10).max(1)) {
        (0..h).for_each(|y| px[y * w + x] = [50, 56, 68, 255]);
    }
    let n = db.len();
    let mut prev = None;
    for x in (0..w).filter(|_| n > 0) {
        // Max-pool the bins under this column so narrow peaks stay.
        let a = (x * n / w).min(n - 1);
        let y = y_of(db[a..((x + 1) * n / w).clamp(a + 1, n)].iter().copied().fold(f32::MIN, f32::max));
        let p = prev.unwrap_or(y);
        (y.min(p)..=y.max(p)).for_each(|r| px[r * w + x] = [90, 220, 120, 255]);
        prev = Some(y);
    }
    px.concat()
}

const WINDOWS: [(FftWindow, &str); 6] = [
    (FftWindow::BlackmanHarris, "Blackman-Harris"),
    (FftWindow::Hann, "Hann"),
    (FftWindow::Hamming, "Hamming"),
    (FftWindow::Blackman, "Blackman"),
    (FftWindow::FlatTop, "Flat top"),
    (FftWindow::Rectangular, "Rectangular"),
];

/// Most stored traces drawn at once.
const MEMORIES: usize = 3;

impl App {
    /// Spectrum and waterfall options in Settings › Display.
    pub(crate) fn spectrum_settings(&mut self, ui: &mut egui::Ui) {
        let before = self.prefs.spec.fft;
        let dim = |ui: &mut egui::Ui, t: &str| ui.label(RichText::new(t).small().color(theme::TEXT_DIM));
        if theme::fold(ui, "Spectrum", "How the spectrum line is measured and drawn.") {
        egui::Grid::new("spectrum-opts").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            let s = &mut self.prefs.spec;
            ui.label("FFT window");
            egui::ComboBox::from_id_salt("fft-window")
                .selected_text(WINDOWS.iter().find(|w| w.0 == s.fft.window).map_or("", |w| w.1))
                .show_ui(ui, |ui| {
                    for (w, name) in WINDOWS {
                        ui.selectable_value(&mut s.fft.window, w, name);
                    }
                })
                .response
                .on_hover_text("Blackman-Harris keeps strong signals from spilling over weak neighbours. Hann and Hamming are sharper but spill more; flat top reads a tone's level exactly but is wide; rectangular is the sharpest and spills the most.")
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "FFT window"));
            ui.end_row();
            ui.label("Overlap");
            ui.add(egui::Slider::new(&mut s.fft.overlap, 0.0..=0.9).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)))
                .on_hover_text("How much each FFT shares with the one before. More overlap gives more frames when the radio is slow or the resolution high, and uses every sample when combining FFTs. Costs CPU.");
            ui.end_row();
            ui.label("FFTs per frame");
            egui::ComboBox::from_id_salt("fft-combine")
                .selected_text(match s.fft.combine {
                    FrameCombine::Latest => "Newest only",
                    FrameCombine::Mean => "Mean of all",
                    FrameCombine::Max => "Highest of all",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.fft.combine, FrameCombine::Latest, "Newest only");
                    ui.selectable_value(&mut s.fft.combine, FrameCombine::Mean, "Mean of all");
                    ui.selectable_value(&mut s.fft.combine, FrameCombine::Max, "Highest of all");
                })
                .response
                .on_hover_text("Between two frames the radio delivers many FFTs' worth of samples. Newest only: the least work. Mean: smoother noise. Highest: a short burst between frames still shows.")
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "FFTs per frame"));
            ui.end_row();
            ui.label("Frame rate");
            ui.add(egui::Slider::new(&mut s.fft.fps, 1.0..=60.0).suffix(" fps").fixed_decimals(0))
                .on_hover_text("Spectrum frames (and waterfall rows) per second. Lower saves CPU.");
            ui.end_row();
            ui.label("Line");
            egui::ComboBox::from_id_salt("trace-style")
                .selected_text(match s.style {
                    TraceStyle::Gradient => "Line with fade",
                    TraceStyle::Line => "Line",
                    TraceStyle::Fill => "Filled",
                    TraceStyle::Histogram => "Histogram",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.style, TraceStyle::Gradient, "Line with fade");
                    ui.selectable_value(&mut s.style, TraceStyle::Line, "Line");
                    ui.selectable_value(&mut s.style, TraceStyle::Fill, "Filled");
                    ui.selectable_value(&mut s.style, TraceStyle::Histogram, "Histogram")
                        .on_hover_text("Shows where the line has been over the last second or so, brighter where it often was: a signal that comes and goes shows as a faint trace above the noise.");
                })
                .response
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Line style"));
            ui.end_row();
            ui.label("Hold");
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.min_hold, "Min hold").on_hover_text("A blue line keeps the lowest level each frequency has had: the noise floor under passing signals");
                ui.add(egui::Slider::new(&mut s.peak_fall_db_s, 0.0..=30.0).text("peak falls").suffix(" dB/s").fixed_decimals(0))
                    .on_hover_text("How fast the peak-hold line falls back. 0 keeps peaks until you clear them.");
            });
            ui.end_row();
            ui.label("Units");
            ui.horizontal(|ui| {
                for (u, name) in [(Unit::DbFs, "dBFS"), (Unit::Dbm, "dBm"), (Unit::Dbv, "dBV")] {
                    ui.radio_value(&mut s.unit, u, name);
                }
                ui.checkbox(&mut s.linear, "Linear scale").on_hover_text("Power on a linear axis instead of dB: strong signals stand out, weak ones flatten into the floor");
            });
            ui.end_row();
            if s.unit != Unit::DbFs {
                ui.label("Calibration");
                ui.add(egui::DragValue::new(&mut s.cal_db).range(-200.0..=200.0).speed(0.1).suffix(" dBm at 0 dBFS"))
                    .on_hover_text("Feed in a signal of known power (a signal generator), then set this so the spectrum reads that power. Holds for this gain and frequency only. dBV assumes 50 Ω.");
                ui.end_row();
            }
            ui.label("Grid");
            ui.add(egui::Slider::new(&mut s.grid, 0.0..=4.0).text("brightness").fixed_decimals(1));
            ui.end_row();
            ui.label("Show");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut s.peak_labels, "Peak labels").on_hover_text("Labels the five strongest signals in view with their frequency");
                ui.checkbox(&mut s.measure, "Measurements").on_hover_text("The selected receiver's band: channel power, signal to noise, the width holding 99 % of the power, and the power in the channels either side (adjacent channel power)");
                ui.checkbox(&mut s.status, "Status line").on_hover_text("Resolution bandwidth (RBW), frame rate and the level under the pointer, at the bottom of the spectrum");
                ui.checkbox(&mut s.distortion, "Distortion").on_hover_text("The strongest tone in view: total harmonic distortion (THD, its 2nd to 5th harmonics when they are in view), SINAD (the tone against noise and distortion) and SFDR (the tone against the strongest other signal), for testing a transmitter or signal generator into the radio");
                let mut saved = !self.prefs.hide_saved_channels;
                if ui.checkbox(&mut saved, "Saved channels").on_hover_text("Your own channels (Channels tab) at their frequencies, with their tags and colours").changed() {
                    self.prefs.hide_saved_channels = !saved;
                }
            });
            ui.end_row();
            ui.label("Band plan");
            egui::ComboBox::from_id_salt("band-plan")
                .selected_text(self.prefs.band_plan.as_deref().unwrap_or("Off"))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.prefs.band_plan, None, "Off");
                    for p in super::overlays::plans() {
                        ui.selectable_value(&mut self.prefs.band_plan, Some(p.name.clone()), &p.name).on_hover_text(&p.about);
                    }
                })
                .response
                .on_hover_text("Draws the bands of a region or country along the bottom of the spectrum: amateur (green), broadcast (blue), aviation (orange), marine (teal), military (red), satellite (purple), mobile (pink) and other (grey). The country plans come from SDR++. Add your own plan as band-plans.json in the settings folder.")
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Band plan"));
            ui.end_row();
        });
        let mut own = self.rig.plot_range.is_some();
        if ui.checkbox(&mut own, "The line has its own level range").on_hover_text("Off: the line follows the waterfall's colour range. On: set it here, or scroll over the level labels at the right of the spectrum.").changed() {
            self.rig.plot_range = own.then_some(self.rig.db_range);
        }
        let off = self.prefs.spec.unit.offset(self.prefs.spec.cal_db);
        if let Some((lo, hi)) = &mut self.rig.plot_range {
            let f = move |v: f64, _: std::ops::RangeInclusive<usize>| format!("{:.0}", v + off as f64);
            ui.add(egui::Slider::new(hi, -150.0..=30.0).text("top").custom_formatter(f));
            ui.add(egui::Slider::new(lo, -200.0..=0.0).text("bottom").custom_formatter(f));
            *lo = lo.min(*hi - 5.0);
        }
        ui.horizontal(|ui| {
            if ui.button("Store trace").on_hover_text("Keeps the line as it is now, drawn grey, to compare with later (up to three)").clicked() && !self.rig.spectrum.is_empty() {
                let at = (self.rig.center_hz, self.rig.rate);
                let trace = self.rig.traces.shown(&self.rig.spectrum, self.prefs.averaging).to_vec();
                if self.rig.memories.len() == MEMORIES {
                    self.rig.memories.remove(0);
                }
                self.rig.memories.push((at, trace));
            }
            if !self.rig.memories.is_empty() && ui.button(format!("Clear {} stored", self.rig.memories.len())).clicked() {
                self.rig.memories.clear();
            }
            if self.rig.mask.is_none() {
                if ui.button("Mask test").on_hover_text("Makes a limit line from the line as it is now, plus the margin, and checks every frame against it: anything new or stronger fails (at this tuning only)").clicked() && !self.rig.spectrum.is_empty() {
                    let trace = self.rig.traces.shown(&self.rig.spectrum, self.prefs.averaging);
                    self.rig.mask = Some(Mask::from_trace((self.rig.center_hz, self.rig.rate), trace, self.prefs.spec.mask_margin_db, 2));
                }
                ui.add(egui::DragValue::new(&mut self.prefs.spec.mask_margin_db).range(0.0..=40.0).speed(0.5).suffix(" dB margin"));
            } else if ui.button("Clear mask").clicked() {
                self.rig.mask = None;
            }
            if ui.button("Save as CSV…").on_hover_text("The line as frequency and level, one row per point").clicked() && !self.rig.spectrum.is_empty() {
                let s = self.prefs.spec;
                let csv = spectrum_csv(self.rig.center_hz, self.rig.rate, self.rig.traces.shown(&self.rig.spectrum, self.prefs.averaging), s.unit.offset(s.cal_db), s.unit);
                self.save_as("rustsdr-spectrum.csv", csv.as_bytes());
            }
            if ui.button("Save as image…").on_hover_text("The line as a PNG picture, 1600 × 500, over its level range, with a grid line every 10 dB and every tenth of the width").clicked() && !self.rig.spectrum.is_empty() {
                self.save_spectrum_png();
            }
        });
        }

        if theme::fold(ui, "Waterfall", "How the waterfall scrolls and which colours it uses.") {
        egui::Grid::new("waterfall-opts").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            let s = &mut self.prefs.spec;
            ui.label("Colours");
            egui::ComboBox::from_id_salt("palette")
                .selected_text(Palette::ALL.iter().find(|p| p.0 == s.palette).map_or("", |p| p.1))
                .show_ui(ui, |ui| {
                    for (p, name) in Palette::ALL {
                        ui.selectable_value(&mut s.palette, p, name);
                    }
                })
                .response
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Colour map"));
            ui.end_row();
            ui.label("Show");
            ui.horizontal(|ui| {
                let mut show = !s.wf_hidden;
                if ui.checkbox(&mut show, "Waterfall").changed() {
                    s.wf_hidden = !show;
                }
                ui.checkbox(&mut s.wf_on_top, "Above the spectrum");
                ui.checkbox(&mut s.wf_times, "Times").on_hover_text("When each part of the waterfall was received (UTC), down its left side");
            });
            ui.end_row();
            ui.label("Rows");
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.wf_mode, RowMode::Sync, "Every frame").on_hover_text("One row per spectrum frame (Sync)");
                ui.radio_value(&mut s.wf_mode, RowMode::Max, "Highest").on_hover_text("One row per time step: the highest level of the frames in it, so short bursts stay");
                ui.radio_value(&mut s.wf_mode, RowMode::Avg, "Average").on_hover_text("One row per time step: the mean of the frames in it, so the noise is smoother");
            });
            ui.end_row();
            let row_s = if s.wf_mode == RowMode::Sync {
                1.0 / s.fft.fps
            } else {
                ui.label("Time step");
                ui.add(egui::Slider::new(&mut s.wf_row_s, 0.05..=10.0).logarithmic(true).suffix(" s per row"));
                ui.end_row();
                s.wf_row_s.max(1.0 / s.fft.fps)
            };
            ui.label("Time span");
            dim(ui, &format!("{} rows: about {}. Scroll over the left edge of the waterfall to zoom in time.", super::spectrum::Waterfall::ROWS, fmt_secs(row_s * super::spectrum::Waterfall::ROWS as f32 / self.rig.wf_zoom)));
            ui.end_row();
        });
        ui.horizontal(|ui| {
            if ui.button("Clear waterfall").clicked() {
                self.rig.waterfall.clear();
            }
            if ui.button("Save as image…").on_hover_text("The waterfall in view as a PNG picture, newest row on top").clicked() {
                self.save_waterfall();
            }
        });
        }
        if self.prefs.spec.fft != before {
            self.rig.engine.send(Command::SetSpectrumOptions(self.prefs.spec.fft));
        }
    }

    fn save_spectrum_png(&mut self) {
        let (vc, vs, rate) = (self.rig.view.center, self.rig.view.span, self.rig.rate);
        let db = self.rig.traces.shown(&self.rig.spectrum, self.prefs.averaging);
        let n = db.len() as f64;
        // Only the part in view, like the waterfall picture.
        let a = (((vc - vs / 2.0) / rate + 0.5) * n).clamp(0.0, n) as usize;
        let b = (((vc + vs / 2.0) / rate + 0.5) * n).clamp(0.0, n) as usize;
        let (w, h) = (1600, 500);
        let rgba = spectrum_rgba(&db[a..b.max(a)], self.rig.plot_range.unwrap_or(self.rig.db_range), w, h);
        let mut png = Vec::new();
        match image::ImageEncoder::write_image(image::codecs::png::PngEncoder::new(&mut png), &rgba, w as u32, h as u32, image::ExtendedColorType::Rgba8) {
            Ok(()) => _ = self.save_as(&format!("rustsdr-spectrum-{:.3}MHz.png", (self.rig.center_hz + vc) / 1e6), &png),
            Err(e) => self.error(e.to_string()),
        }
    }

    fn save_waterfall(&mut self) {
        let (vc, vs, rate) = (self.rig.view.center, self.rig.view.span, self.rig.rate);
        if rate <= 0.0 {
            return;
        }
        let Some((rgba, w, h)) = self.rig.waterfall.crop_rgba((vc - vs / 2.0) / rate + 0.5, (vc + vs / 2.0) / rate + 0.5) else {
            return self.error("The waterfall is empty");
        };
        let mut png = Vec::new();
        match image::ImageEncoder::write_image(image::codecs::png::PngEncoder::new(&mut png), &rgba, w, h, image::ExtendedColorType::Rgba8) {
            Ok(()) => _ = self.save_as("rustsdr-waterfall.png", &png),
            Err(e) => self.error(e.to_string()),
        }
    }
}

/// "14 s", "2.5 min".
fn fmt_secs(s: f32) -> String {
    if s < 90.0 { format!("{s:.0} s") } else { format!("{:.1} min", s / 60.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_and_scales() {
        assert_eq!(Unit::DbFs.offset(-30.0), 0.0);
        assert_eq!(Unit::Dbm.offset(-30.0), -30.0);
        assert!((Unit::Dbv.offset(0.0) + 13.01).abs() < 0.01);
        assert_eq!(y_frac(-60.0, (-100.0, -20.0), false), 0.5);
        assert_eq!(y_frac(-200.0, (-100.0, -20.0), false), 0.0);
        // Linear: 3 dB under the top is half the power.
        assert!((y_frac(-23.0103, (-200.0, -20.0), true) - 0.5).abs() < 1e-3);
        assert_eq!(linear_label(0.0, Unit::Dbm), "1.000 mW");
        assert_eq!(linear_label(-60.0, Unit::Dbv), "1.000 mV");
        assert_eq!(linear_label(-20.0, Unit::DbFs), "1.0e-2");
    }

    #[test]
    fn analytic_noise_bandwidth_matches_the_window() {
        for w in FftWindow::ALL {
            let measured = sdr_dsp::enbw(&sdr_dsp::cosine_window(w.cosine_terms(), 8192));
            assert!((enbw_bins(w) - measured).abs() < 0.01, "{w:?}: {} vs {measured}", enbw_bins(w));
        }
    }

    #[test]
    fn palettes_run_dark_to_bright() {
        for (p, _) in Palette::ALL {
            let luma = |t: f32| {
                let c = p.colour(t);
                c.r() as u32 + c.g() as u32 + c.b() as u32
            };
            assert!(luma(0.0) < luma(0.5), "{}", Palette::ALL.iter().find(|x| x.0 == p).unwrap().1);
        }
        assert_eq!(Palette::Classic.colour(0.3), theme::colormap(0.3));
    }

    #[test]
    fn peaks_are_the_highest_apart_and_prominent() {
        let mut d = vec![-100.0f32; 200];
        d[50] = -40.0;
        d[52] = -45.0; // same signal as 50
        d[120] = -60.0;
        d[180] = -98.0; // not prominent
        let p = peaks::<3>(&d, 0..200, 5, 6.0);
        assert_eq!(p, [Some(50), Some(120), None]);
        assert_eq!(peaks::<2>(&d, 100..200, 5, 6.0), [Some(120), None]);
        assert_eq!(peaks::<2>(&[-100.0; 10], 0..10, 2, 6.0), [None, None]);
    }

    #[test]
    fn channel_measurements() {
        // Noise at -100 dB per bin, a 10-bin signal at -70 dB per bin in bins 100..110.
        let mut d = vec![-100.0f32; 300];
        d[100..110].iter_mut().for_each(|v| *v = -70.0);
        let m = measure(&d, (100, 110), 1000.0, 1.0).unwrap();
        assert!((m.power_db + 60.0).abs() < 0.01, "{m:?}");
        assert!((m.snr_db.unwrap() - 30.0).abs() < 0.01, "{m:?}");
        assert_eq!(m.obw_hz, 10_000.0);
        assert!((m.acp_db.0.unwrap() + 30.0).abs() < 0.01 && (m.acp_db.1.unwrap() + 30.0).abs() < 0.01, "{m:?}");
        // At the edge there is no channel below.
        assert_eq!(measure(&d, (2, 12), 1000.0, 1.0).unwrap().acp_db.0, None);
        assert_eq!(measure(&d, (5, 5), 1000.0, 1.0), None);
    }

    #[test]
    fn thd_sinad_and_sfdr_of_a_tone() {
        // A 0 dB tone at 100 kHz, its 2nd harmonic at -40 dB and 3rd at -50 dB, a -60 dB spur, noise at -120 dB.
        let mut db = vec![-120.0f32; 1000];
        db[100] = 0.0;
        db[200] = -40.0;
        db[300] = -50.0;
        db[450] = -60.0;
        let d = distortion(&db, (0, 1000), 0.0, 1e3).unwrap();
        assert_eq!(d.tone_hz, 100e3);
        assert!((d.thd_db.unwrap() - -39.6).abs() < 0.1, "{d:?}");
        assert!((d.sinad_db - 39.6).abs() < 0.2, "{d:?}");
        assert_eq!(d.sfdr_db, 40.0);
        // On a radio's spectrum (100 MHz, 2 MHz wide) no harmonic is in view.
        let d = distortion(&db, (0, 1000), 100e6, 2e3).unwrap();
        assert_eq!(d.thd_db, None);
        assert!(distortion(&db, (5, 8), 0.0, 1e3).is_none(), "too few bins");
    }

    #[test]
    fn mask_passes_its_own_trace_and_fails_a_new_signal() {
        let mut db = vec![-100.0f32; 64];
        db[20] = -40.0;
        let at = (100e6, 2e6);
        let mut m = Mask::from_trace(at, &db, 6.0, 1);
        assert_eq!(m.limit[21], -34.0, "spread to the neighbours");
        assert_eq!(m.check(at, &db), Some((0, 0.0)));
        let mut new = db.clone();
        new[40] = -80.0;
        assert_eq!(m.check(at, &new), Some((1, 14.0)));
        assert_eq!(m.check((101e6, 2e6), &new), None, "another tuning");
        m.feed(at, &db);
        m.feed(at, &new);
        m.feed((101e6, 2e6), &new);
        assert_eq!((m.frames, m.fails), (2, 1));
    }

    #[test]
    fn waterfall_rows_sync_max_and_average() {
        let mut r = RowPacer::default();
        assert_eq!(r.feed(&[1.0], RowMode::Sync, 0.0, 1.0), Some(&[1.0][..]));
        assert_eq!(r.feed(&[1.0, 4.0], RowMode::Max, 0.0, 1.0), None);
        assert_eq!(r.feed(&[3.0, 2.0], RowMode::Max, 0.5, 1.0), None);
        assert_eq!(r.feed(&[2.0, 2.0], RowMode::Max, 1.0, 1.0), Some(&[3.0, 4.0][..]));
        assert_eq!(r.feed(&[1.0, 4.0], RowMode::Avg, 2.0, 1.0), None);
        assert_eq!(r.feed(&[3.0, 2.0], RowMode::Avg, 3.0, 1.0), Some(&[2.0, 3.0][..]));
    }

    #[test]
    fn spectrum_picture_draws_the_line_and_grid() {
        let (w, h) = (20, 11);
        let px = |p: &[u8], x: usize, y: usize| [p[(y * w + x) * 4], p[(y * w + x) * 4 + 1], p[(y * w + x) * 4 + 2]];
        // -100 dB everywhere but a -50 dB peak in bin 30 of 40: column 15, top row.
        let mut db = vec![-100.0f32; 40];
        db[30] = -50.0;
        let p = spectrum_rgba(&db, (-100.0, -50.0), w, h);
        assert_eq!(p.len(), w * h * 4);
        let green = [90, 220, 120];
        assert_eq!(px(&p, 3, 10), green, "the floor sits on the bottom row");
        assert_eq!(px(&p, 15, 0), green, "the narrow peak survives pooling");
        assert_eq!(px(&p, 3, 4), [50, 56, 68], "-70 dB grid line");
        assert_eq!(px(&p, 3, 5), [16, 18, 24]);
        // Nothing to draw: the grid only, no panic.
        assert!(!spectrum_rgba(&[], (-100.0, -50.0), w, h).chunks(4).any(|c| c[..3] == green));
    }

    #[test]
    fn csv_has_one_row_per_point() {
        let csv = spectrum_csv(100e6, 4e3, &[-50.0, -60.0, -70.0, -80.0], -30.0, Unit::Dbm);
        assert_eq!(csv, "frequency_hz,level_dbm\n99998000.0,-80.00\n99999000.0,-90.00\n100000000.0,-100.00\n100001000.0,-110.00\n");
    }
}
