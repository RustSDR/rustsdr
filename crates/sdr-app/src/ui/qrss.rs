//! 📈 QRSS slow waterfall (Tools): a waterfall whose every row integrates the spectrum over
//! seconds to minutes, over a narrow span around the tuned frequency, so very slow CW (QRSS),
//! dual-frequency CW (DFCW) and slow Hellschreiber beacons on the grabber frequencies draw out as
//! readable patterns. Receive/display only; it reuses the spectrum's FFT, colour map and the
//! waterfall image, adding only the span crop and the long dwell.

use super::spectrum::Waterfall;
use super::spectrum_opts::{RowMode, RowPacer};
use super::theme;
use crate::app::App;
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Sense, Vec2};

/// Common QRSS grabber dial frequencies, Hz: the preset buttons just tune there.
const GRABBERS: &[(&str, f64)] = &[
    ("160 m", 1_843_200.0),
    ("80 m", 3_594_000.0),
    ("40 m", 7_040_000.0),
    ("30 m", 10_140_000.0),
    ("20 m", 14_097_000.0),
    ("17 m", 18_106_000.0),
    ("10 m", 28_126_000.0),
];

/// The bins of `db` (spanning `rate` Hz around the centre, DC in the middle) within ±`half_hz` of
/// the centre. At least one bin, even when the span is finer than a bin.
pub(crate) fn crop(db: &[f32], rate: f64, half_hz: f64) -> &[f32] {
    let n = db.len();
    if n == 0 || rate <= 0.0 {
        return db;
    }
    let half_bins = ((half_hz / rate) * n as f64).round() as usize;
    let mid = n / 2;
    let lo = mid.saturating_sub(half_bins);
    let hi = (mid + half_bins + 1).min(n).max(lo + 1);
    &db[lo..hi]
}

pub(crate) struct Qrss {
    pub(crate) open: bool,
    wf: Waterfall,
    /// Integrates the frames of one row over the dwell.
    pacer: RowPacer,
    /// Half the span shown, Hz (so ±`span_hz`).
    span_hz: f32,
    /// Seconds integrated per row (per pixel of time).
    dwell_s: f32,
    /// Max-hold instead of average over the dwell.
    max_hold: bool,
    /// The tuning the rows show; a retune starts afresh.
    at: (f64, f64),
}

impl Default for Qrss {
    fn default() -> Self {
        Self { open: false, wf: Waterfall::default(), pacer: RowPacer::default(), span_hz: 100.0, dwell_s: 10.0, max_hold: false, at: (0.0, 0.0) }
    }
}

impl Qrss {
    /// Adds a spectrum frame at (centre, rate), taken at `now` (s); integrates it and, when a dwell
    /// has passed, pushes one slow waterfall row coloured over `range`.
    pub(crate) fn feed(&mut self, at: (f64, f64), db: &[f32], now: f64, range: (f32, f32), palette: super::spectrum_opts::Palette) {
        if !self.open || db.is_empty() {
            return;
        }
        if at != self.at {
            self.wf.clear();
            self.pacer = RowPacer::default();
            self.at = at;
        }
        self.wf.palette = palette;
        // shortcut: resolution is the main spectrum's bin width (the user narrows the radio's span
        // for finer lines); add a dedicated fine FFT over a decimated span when sub-Hz is wanted.
        let narrow = crop(db, at.1, self.span_hz as f64);
        let mode = if self.max_hold { RowMode::Max } else { RowMode::Avg };
        if let Some(row) = self.pacer.feed(narrow, mode, now, self.dwell_s as f64) {
            self.wf.push_row(row, range, 4096);
            self.wf.stamp(at.0, 2.0 * self.span_hz as f64);
        }
    }
}

impl App {
    pub(crate) fn qrss_frame(&mut self, ctx: &egui::Context) {
        if !self.qrss.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "qrss", "📈  QRSS slow waterfall", &mut open, [720.0, 620.0], |app, ui| app.qrss_body(ui));
        self.qrss.open = open;
    }

    fn qrss_body(&mut self, ui: &mut egui::Ui) {
        let dial = self.rig.center_hz;
        theme::page(
            ui,
            "QRSS slow waterfall",
            &format!("±{:.0} Hz around {}, {:.0} s per row", self.qrss.span_hz, crate::app::fmt_hz(dial), self.qrss.dwell_s),
            "A waterfall that integrates each row over seconds so very slow CW (QRSS), dual-frequency CW (DFCW) and slow Hellschreiber beacons stand out of the noise, the way an online QRSS grabber shows them. Tune to a grabber frequency (upper sideband), pick the span and dwell, and let it build. Average smooths the noise; Highest keeps brief marks. Resolution is the spectrum's own bins — narrow the radio's span (scroll the spectrum) for finer lines.",
        );
        let s = &mut self.qrss;
        ui.horizontal_wrapped(|ui| {
            ui.label("Span");
            for hz in [50.0f32, 100.0, 250.0, 500.0] {
                ui.selectable_value(&mut s.span_hz, hz, format!("±{hz:.0} Hz"));
            }
            ui.separator();
            ui.label("Dwell");
            for secs in [3.0f32, 10.0, 30.0, 60.0] {
                ui.selectable_value(&mut s.dwell_s, secs, format!("{secs:.0} s"));
            }
            ui.separator();
            ui.selectable_value(&mut s.max_hold, false, "Average").on_hover_text("The mean of the frames in each row: the noise gets smoother");
            ui.selectable_value(&mut s.max_hold, true, "Highest").on_hover_text("The highest level in each row: brief marks stay");
        });
        let tune: Option<f64> = ui
            .horizontal_wrapped(|ui| {
                ui.label("Grabbers");
                GRABBERS.iter().find_map(|&(band, hz)| {
                    ui.button(band)
                        .on_hover_text(format!("Tune to {}", crate::app::fmt_hz(hz)))
                        .clicked()
                        .then_some(hz)
                })
            })
            .inner;
        if let Some(hz) = tune {
            self.tune_centred(hz);
        }
        ui.add_space(4.0);
        let area = ui.available_rect_before_wrap();
        let (resp, painter) = ui.allocate_painter(area.size(), Sense::hover());
        painter.rect_filled(resp.rect, 0.0, theme::SHADE);
        if self.qrss.wf.is_empty() {
            painter.text(resp.rect.center(), Align2::CENTER_CENTER, "Integrating… (start the radio and wait a dwell)", FontId::proportional(14.0), *theme::TEXT_DIM);
        } else {
            self.qrss.wf.paint(&painter, resp.rect, Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)));
            // Elapsed time down the left edge, newest at the top.
            let now = super::decoders::unix_now();
            let mut y = resp.rect.top() + 12.0;
            while y < resp.rect.bottom() - 6.0 {
                if let Some((t, ..)) = self.qrss.wf.row_at((y - resp.rect.top()) / resp.rect.height()) {
                    let ago = t.elapsed().as_secs_f64();
                    let secs = (now - ago) as i64;
                    let text = format!("{:02}:{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60, secs % 60);
                    let g = painter.layout_no_wrap(text, FontId::monospace(10.0), *theme::TEXT_DIM);
                    let r = Rect::from_min_size(Pos2::new(resp.rect.left() + 2.0, y - g.size().y / 2.0), g.size()).expand(1.0);
                    painter.rect_filled(r, 0.0, theme::SHADE);
                    painter.galley(r.min + Vec2::splat(1.0), g, *theme::TEXT_DIM);
                }
                y += 60.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_keeps_the_span_around_the_centre() {
        // 10 bins over 1000 Hz: 100 Hz a bin, DC at bin 5. ±150 Hz is bins 4..=6 (round to ±2 bins → 3..=7).
        let db: Vec<f32> = (0..10).map(|i| i as f32).collect();
        assert_eq!(crop(&db, 1000.0, 150.0), &[3.0, 4.0, 5.0, 6.0, 7.0]);
        // A span finer than a bin still yields the centre bin.
        assert_eq!(crop(&db, 1000.0, 10.0), &[5.0]);
        assert_eq!(crop(&db, 0.0, 100.0), &db[..]);
    }

    #[test]
    fn frames_integrate_into_one_column_at_the_dwell() {
        // Five frames at 1 s apart collapse to one row at a 4 s dwell; the narrow span is the middle bin.
        let mut p = RowPacer::default();
        let frame = |peak: f32| vec![-100.0, -100.0, peak, -100.0, -100.0];
        let dwell = 4.0;
        let span = |db: &[f32]| crop(db, 50.0, 4.0).to_vec(); // 50 Hz / 5 bins = 10 Hz a bin; ±4 Hz is the centre bin only.
        let f0 = frame(-40.0);
        assert_eq!(p.feed(&span(&f0), RowMode::Avg, 0.0, dwell), None);
        for (t, peak) in [(1.0, -60.0), (2.0, -20.0), (3.0, -80.0)] {
            let f = frame(peak);
            assert_eq!(p.feed(&span(&f), RowMode::Avg, t, dwell), None, "still integrating at {t} s");
        }
        // Fifth frame crosses the dwell: one column, the mean of the five centre levels.
        let f4 = frame(-50.0);
        let mean = (-40.0 + -60.0 + -20.0 + -80.0 + -50.0) / 5.0;
        assert_eq!(p.feed(&span(&f4), RowMode::Avg, 4.0, dwell), Some(&[mean][..]));

        // Max-hold over the same dwell keeps the strongest frame instead of averaging.
        let mut p = RowPacer::default();
        for (t, peak) in [(0.0, -40.0), (1.0, -60.0), (2.0, -20.0), (3.0, -80.0)] {
            let f = frame(peak);
            assert_eq!(p.feed(&span(&f), RowMode::Max, t, dwell), None);
        }
        let f4 = frame(-50.0);
        assert_eq!(p.feed(&span(&f4), RowMode::Max, 4.0, dwell), Some(&[-20.0][..]));
    }
}
