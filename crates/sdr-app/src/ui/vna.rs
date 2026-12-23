//! 📉 Antenna analyser (Tools): sweeps an antenna with a NanoVNA (USB serial on the desktop,
//! WebSerial in the browser) or the demo analyser, and shows SWR, return loss, R and X, a Smith
//! chart and the cable in time domain, with markers, a kept reference trace, the analyser's own
//! calibration or one made here (short, open, load per span), and Touchstone and CSV files.
//! The analyser sends a weak test signal, so it sweeps only on a click; a continuous sweep ends
//! when the tab closes. Nothing here is offered to MCP or the API.

use super::theme;
use crate::app::App;
use crate::platform::Store;
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, pos2, vec2};
use sdr_vna::sim::{Load, Sim};
use sdr_vna::{C64, Device, Link, Point, Reply, Span, rf};
use std::sync::Arc;
use std::sync::atomic::AtomicU8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Chart {
    Swr,
    ReturnLoss,
    Impedance,
    Smith,
    Tdr,
}

const STANDARDS: [&str; 3] = ["Short", "Open", "Load"];
const MARKER_COLOURS: [Color32; 3] = [Color32::from_rgb(240, 200, 60), Color32::from_rgb(90, 200, 240), Color32::from_rgb(230, 120, 220)];

pub(crate) struct Vna {
    pub(crate) open: bool,
    link: Option<Link>,
    /// The connected analyser, or why not.
    about: Option<Result<String, String>>,
    /// The demo's switch: what is on its port.
    demo: Option<Arc<AtomicU8>>,
    #[cfg(not(target_arch = "wasm32"))]
    ports: Vec<String>,
    pub(crate) start_mhz: f64,
    pub(crate) stop_mhz: f64,
    points: usize,
    s21: bool,
    continuous: bool,
    /// The span asked for, and the last sweep as the analyser sent it, on `span`.
    asked: Option<Span>,
    span: Option<Span>,
    raw: Vec<Point>,
    error: Option<String>,
    reference: Vec<Point>,
    chart: Chart,
    /// Marker frequencies (Hz); clicks on a chart move `marker`.
    markers: [Option<f64>; 3],
    marker: usize,
    vf: f64,
    /// The TDR chart shows the cable up to this far (m).
    tdr_m: f64,
    /// Correct with the calibration made here instead of only the analyser's own.
    app_cal: bool,
    cal: Option<rf::Sol>,
    /// Standards measured so far for a new calibration (short, open, load) and their span.
    draft: [Option<Vec<C64>>; 3],
    draft_span: Option<Span>,
    measuring: Option<usize>,
    /// Calibrations and the reference trace (None in tests: kept in memory only).
    store: Option<Store>,
}

impl Vna {
    pub(crate) fn new(keep: bool) -> Self {
        let store = keep.then(|| Store::user().sub("vna"));
        let reference = store.as_ref().and_then(|s| s.read("reference.json")).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self {
            open: false,
            link: None,
            about: None,
            demo: None,
            #[cfg(not(target_arch = "wasm32"))]
            ports: Vec::new(),
            start_mhz: 13.9,
            stop_mhz: 14.5,
            points: 201,
            s21: false,
            continuous: false,
            asked: None,
            span: None,
            raw: Vec::new(),
            error: None,
            reference,
            chart: Chart::Swr,
            markers: [None; 3],
            marker: 0,
            vf: 0.66,
            tdr_m: 50.0,
            app_cal: false,
            cal: None,
            draft: [None, None, None],
            draft_span: None,
            measuring: None,
            store,
        }
    }

    fn wanted(&self) -> Span {
        let (a, b) = (self.start_mhz.min(self.stop_mhz), self.start_mhz.max(self.stop_mhz));
        Span { start_hz: (a * 1e6).round() as u64, stop_hz: (b * 1e6).round() as u64, points: self.points }
    }

    fn sweep(&mut self) {
        let span = self.wanted();
        if let Some(l) = &mut self.link
            && l.sweep(span, self.s21)
        {
            self.asked = Some(span);
        }
    }

    fn disconnect(&mut self) {
        (self.link, self.about, self.demo, self.continuous, self.measuring) = (None, None, None, false, None);
    }

    fn connect(&mut self, ctx: &egui::Context, device: impl std::future::Future<Output = Result<Device, String>> + sdr_vna::MaybeSend + 'static) {
        let ctx = ctx.clone();
        self.link = Some(Link::open(device, move || ctx.request_repaint()));
        (self.about, self.error) = (None, None);
    }

    /// The last sweep, corrected by the calibration made here when it is on and fits.
    fn shown(&self) -> Vec<Point> {
        match (&self.cal, self.span) {
            (Some(c), Some(s)) if self.app_cal && c.fits(&s) => {
                self.raw.iter().enumerate().map(|(i, p)| Point { s11: c.correct(i, p.s11), ..*p }).collect()
            }
            _ => self.raw.clone(),
        }
    }

    fn cal_name(s: &Span) -> String {
        format!("cal-{}-{}-{}.json", s.start_hz, s.stop_hz, s.points)
    }

    fn poll(&mut self) {
        while let Some(r) = self.link.as_mut().and_then(Link::poll) {
            match r {
                Reply::Ready(about) => self.about = Some(Ok(about)),
                Reply::Failed(e) => {
                    self.link = None;
                    self.about = Some(Err(e));
                }
                Reply::Swept(Err(e)) => {
                    (self.error, self.continuous, self.measuring) = (Some(e), false, None);
                }
                Reply::Swept(Ok(p)) => {
                    self.error = None;
                    let span = self.asked.unwrap_or_else(|| self.wanted());
                    if self.span != Some(span) && !self.cal.as_ref().is_some_and(|c| c.fits(&span)) {
                        self.cal = self.store.as_ref().and_then(|s| s.read(&Self::cal_name(&span))).and_then(|t| serde_json::from_str(&t).ok());
                    }
                    (self.span, self.raw) = (Some(span), p);
                    if let Some(k) = self.measuring.take() {
                        self.standard_measured(k, span);
                    } else if self.continuous {
                        self.sweep();
                    }
                }
            }
        }
    }

    /// A standard was swept: keep it, and once all three are in on one span, make the calibration.
    fn standard_measured(&mut self, k: usize, span: Span) {
        if self.draft_span != Some(span) {
            (self.draft, self.draft_span) = ([None, None, None], Some(span));
        }
        self.draft[k] = Some(self.raw.iter().map(|p| p.s11).collect());
        if let [Some(s), Some(o), Some(l)] = &self.draft {
            let cal = rf::Sol { span, short: s.clone(), open: o.clone(), load: l.clone() };
            if let Some(st) = &self.store
                && let Err(e) = serde_json::to_string(&cal).map_err(|e| e.to_string()).and_then(|t| st.write(&Self::cal_name(&span), &t, false))
            {
                self.error = Some(e);
            }
            (self.cal, self.app_cal, self.draft, self.draft_span) = (Some(cal), true, [None, None, None], None);
        }
    }
}

fn mhz(hz: f64) -> String {
    format!("{:.4} MHz", hz / 1e6)
}

fn si(v: f64, unit: &str) -> String {
    let a = v.abs();
    let (k, p) = if a >= 1e-3 { (1e3, "m") } else if a >= 1e-6 { (1e6, "µ") } else if a >= 1e-9 { (1e9, "n") } else { (1e12, "p") };
    format!("{:.3} {p}{unit}", v * k)
}

/// The nearest point to `hz`.
fn at(p: &[Point], hz: f64) -> Option<&Point> {
    p.iter().min_by(|a, b| (a.hz - hz).abs().total_cmp(&(b.hz - hz).abs()))
}

/// A line chart: `lines` of (x, y) in their colours, x and y ranges, axis labels by `xf` and `yf`,
/// vertical markers. Returns the x of a click.
#[allow(clippy::too_many_arguments)]
fn chart(ui: &mut egui::Ui, lines: &[(Vec<[f64; 2]>, Color32)], x: (f64, f64), y: (f64, f64), xf: &dyn Fn(f64) -> String, yf: &dyn Fn(f64) -> String, marks: &[(f64, Color32)], name: &str) -> Option<f64> {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(300.0), 300.0), Sense::click());
    let resp = theme::named(resp, name);
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, *theme::RAISED);
    let plot = Rect::from_min_max(rect.min + vec2(56.0, 10.0), rect.max - vec2(12.0, 24.0));
    let px = |v: f64| plot.left() + ((v - x.0) / (x.1 - x.0).max(1e-12)) as f32 * plot.width();
    let py = |v: f64| plot.bottom() - ((v.clamp(y.0, y.1) - y.0) / (y.1 - y.0).max(1e-12)) as f32 * plot.height();
    let grid = Stroke::new(1.0, theme::BORDER);
    let font = egui::FontId::proportional(11.0);
    for i in 0..=5 {
        let (vx, vy) = (x.0 + (x.1 - x.0) * i as f64 / 5.0, y.0 + (y.1 - y.0) * i as f64 / 5.0);
        p.line_segment([pos2(px(vx), plot.top()), pos2(px(vx), plot.bottom())], grid);
        p.line_segment([pos2(plot.left(), py(vy)), pos2(plot.right(), py(vy))], grid);
        p.text(pos2(px(vx), plot.bottom() + 4.0), egui::Align2::CENTER_TOP, xf(vx), font.clone(), *theme::TEXT_DIM);
        p.text(pos2(plot.left() - 4.0, py(vy)), egui::Align2::RIGHT_CENTER, yf(vy), font.clone(), *theme::TEXT_DIM);
    }
    for (pts, col) in lines {
        p.line(pts.iter().map(|v| pos2(px(v[0]), py(v[1]))).collect(), Stroke::new(1.6, *col));
    }
    for (i, &(mx, col)) in marks.iter().enumerate() {
        p.line_segment([pos2(px(mx), plot.top()), pos2(px(mx), plot.bottom())], Stroke::new(1.0, col));
        p.text(pos2(px(mx) + 3.0, plot.top() + 2.0), egui::Align2::LEFT_TOP, if i == 0 { "min".to_string() } else { format!("{i}") }, font.clone(), col);
    }
    let pos = resp.interact_pointer_pos().filter(|_| resp.clicked())?;
    Some(x.0 + f64::from((pos.x - plot.left()) / plot.width()).clamp(0.0, 1.0) * (x.1 - x.0))
}

/// The Smith chart: circles of constant resistance and arcs of constant reactance, the traces as Γ.
fn smith(ui: &mut egui::Ui, lines: &[(Vec<C64>, Color32)], marks: &[(C64, Color32)]) {
    let side = ui.available_width().clamp(300.0, 420.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().max(300.0), side), Sense::hover());
    let p = ui.painter_at(rect);
    let (c, r) = (rect.center(), side / 2.0 - 8.0);
    let at = |g: C64| -> Pos2 { pos2(c.x + g.re as f32 * r, c.y - g.im as f32 * r) };
    let grid = Stroke::new(1.0, theme::BORDER);
    p.circle_filled(c, r, *theme::RAISED);
    p.circle_stroke(c, r, Stroke::new(1.0, theme::TEXT_DIM));
    p.line_segment([pos2(c.x - r, c.y), pos2(c.x + r, c.y)], grid);
    let curve = |pts: Vec<C64>| p.line(pts.into_iter().map(|z| at(rf::gamma(z * rf::Z0))).collect(), grid);
    let ts: Vec<f64> = (0..=120).map(|i| (i as f64 / 120.0 * std::f64::consts::PI - std::f64::consts::FRAC_PI_2).tan().clamp(-1e4, 1e4)).collect();
    for rr in [0.2, 0.5, 1.0, 2.0, 5.0] {
        curve(ts.iter().map(|&t| C64::new(rr, t)).collect());
    }
    for xx in [0.2, 0.5, 1.0, 2.0, 5.0, -0.2, -0.5, -1.0, -2.0, -5.0] {
        curve(ts.iter().filter(|t| **t >= 0.0).map(|&t| C64::new(t, xx)).collect());
    }
    let font = egui::FontId::proportional(10.0);
    for rr in [0.2f64, 0.5, 1.0, 2.0, 5.0] {
        p.text(at(rf::gamma(C64::new(rr * rf::Z0, 0.0))) + vec2(2.0, 2.0), egui::Align2::LEFT_TOP, format!("{:.0}", rr * rf::Z0), font.clone(), *theme::TEXT_DIM);
    }
    for (g, col) in lines {
        p.line(g.iter().map(|&g| at(g)).collect(), Stroke::new(1.6, *col));
    }
    for (i, &(g, col)) in marks.iter().enumerate() {
        p.circle_filled(at(g), 4.0, col);
        p.text(at(g) + vec2(5.0, -5.0), egui::Align2::LEFT_BOTTOM, if i == 0 { "min".to_string() } else { format!("{i}") }, font.clone(), col);
    }
}

impl App {
    pub(crate) fn vna_frame(&mut self, ctx: &egui::Context) {
        if !self.vna.open {
            return;
        }
        self.vna.poll();
        let mut open = true;
        self.managed_window(ctx, "vna", "📉  Antenna analyser", &mut open, [960.0, 860.0], |app, ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| app.vna_body(ui));
        });
        if !open {
            // Closing the tab ends a continuous sweep and lets go of the analyser.
            self.vna.open = false;
            self.vna.disconnect();
        }
    }

    fn vna_body(&mut self, ui: &mut egui::Ui) {
        let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
        let ctx = ui.ctx().clone();
        let plan = self.band_plan().or(super::overlays::plans().first());
        let v = &mut self.vna;
        theme::section(ui, "Analyser");
        ui.label(dim("A NanoVNA (NanoVNA-H, -H4 or NanoVNA-X) on USB measures what an antenna reflects at each frequency. Connect the antenna's cable to port 1 (CH0)."));
        match (&v.link, &v.about) {
            (None, about) => {
                if let Some(Err(e)) = about {
                    ui.label(RichText::new(e).color(theme::BAD));
                }
                ui.horizontal_wrapped(|ui| {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        if v.ports.is_empty() {
                            v.ports = sdr_vna::serial::find();
                        }
                        for name in v.ports.clone() {
                            if ui.button(format!("🔌  Connect {name}")).clicked() {
                                v.connect(&ctx, async move { sdr_vna::serial::open(&name).map(Device::Serial) });
                            }
                        }
                        if v.ports.is_empty() {
                            ui.label(RichText::new("No NanoVNA found (USB 0483:5740).").color(theme::TEXT_DIM));
                        }
                        if ui.button("Look again").clicked() {
                            v.ports = sdr_vna::serial::find();
                        }
                    }
                    #[cfg(target_arch = "wasm32")]
                    if ui.button("🔌  Connect a NanoVNA…").on_hover_text("Chrome or Edge: pick the analyser in the browser's list (WebSerial)").clicked() {
                        v.connect(&ctx, sdr_vna::web::request());
                    }
                    if ui.button("Try the demo analyser").on_hover_text("A simulated NanoVNA with a dipole, an open, a short and a 50 Ω load to switch between").clicked() {
                        let load = Load::Dipole.shared();
                        let sim = Sim::new(load.clone());
                        v.demo = Some(load);
                        v.connect(&ctx, async move { Ok(Device::Sim(sim)) });
                    }
                });
            }
            (Some(_), None) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Connecting…");
                });
            }
            (Some(_), Some(about)) => {
                let about = match about {
                    Ok(a) => a.clone(),
                    Err(e) => e.clone(),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("✔ {about}")).color(theme::GOOD));
                    if ui.button("Disconnect").clicked() {
                        v.disconnect();
                    }
                });
                if let Some(load) = v.demo.clone() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("On the demo's port:");
                        let now = Load::get(&load);
                        for l in Load::ALL {
                            if ui.selectable_label(now == l, l.name()).clicked() {
                                l.set(&load);
                            }
                        }
                    });
                }
            }
        }

        theme::section(ui, "Sweep");
        ui.horizontal_wrapped(|ui| {
            ui.label("Band");
            egui::ComboBox::from_id_salt("vna-band").selected_text("Amateur band…").show_ui(ui, |ui| {
                for b in plan.iter().flat_map(|p| p.bands.iter()).filter(|b| b.kind == "amateur" && b.lo_hz >= 50e3 && b.hi_hz <= 2.7e9) {
                    if ui.selectable_label(false, &b.name).clicked() {
                        let pad = (b.hi_hz - b.lo_hz) * 0.1;
                        (v.start_mhz, v.stop_mhz) = (((b.lo_hz - pad).max(50e3)) / 1e6, (b.hi_hz + pad) / 1e6);
                    }
                }
            })
            .response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Amateur band"));
            ui.label("From");
            ui.add(egui::DragValue::new(&mut v.start_mhz).range(0.05..=2700.0).speed(0.01).suffix(" MHz").max_decimals(4));
            ui.label("to");
            ui.add(egui::DragValue::new(&mut v.stop_mhz).range(0.05..=2700.0).speed(0.01).suffix(" MHz").max_decimals(4));
            ui.label("Points");
            ui.add(egui::DragValue::new(&mut v.points).range(11..=1001)).on_hover_text("More than 101 points are measured as several sweeps of up to 101 and joined");
            ui.checkbox(&mut v.s21, "S21 too").on_hover_text("Also measure what comes out at port 2 (CH1), for filters and cables between the two ports");
        });
        let ready = matches!(v.about, Some(Ok(_))) && v.link.as_ref().is_some_and(|l| !l.busy());
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(ready && !v.continuous, egui::Button::new("▶  Sweep once")).clicked() {
                v.sweep();
            }
            if ui.add_enabled(matches!(v.about, Some(Ok(_))), egui::Checkbox::new(&mut v.continuous, "Sweep continuously")).changed() && v.continuous && ready {
                v.sweep();
            }
            if v.link.as_ref().is_some_and(Link::busy) && v.about.is_some() {
                ui.spinner();
            }
        });
        ui.label(RichText::new("⚠ The analyser sends a weak test signal into the antenna (a few µW): it sweeps only when you click, and a continuous sweep stops when this tab closes.").small().color(theme::WARN));
        if let Some(e) = &v.error {
            ui.label(RichText::new(e).color(theme::BAD));
        }

        theme::section_help(ui, "Calibration", "The analyser's own calibration is used by default (calibrate it on its screen for the band you measure). For a calibration at the end of your cable, measure a short, an open and a 50 Ω load here, one after the other, on the span above: it is kept for that span.");
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut v.app_cal, false, "The analyser's own");
            ui.radio_value(&mut v.app_cal, true, "Made here (short, open, load)");
        });
        if v.app_cal {
            let span = v.wanted();
            let fits = v.cal.as_ref().is_some_and(|c| c.fits(&span));
            ui.horizontal_wrapped(|ui| {
                for (k, name) in STANDARDS.iter().enumerate() {
                    let done = v.draft_span == Some(span) && v.draft[k].is_some();
                    let label = format!("{}Measure the {}", if done { "✔ " } else { "" }, name.to_lowercase());
                    if ui.add_enabled(ready && !v.continuous, egui::Button::new(label)).on_hover_text(format!("Put the {} standard where the antenna goes, then click", name.to_lowercase())).clicked() {
                        v.measuring = Some(k);
                        v.sweep();
                    }
                }
            });
            ui.label(dim(&if fits {
                format!("Calibrated for this span ({} to {}, {} points).", mhz(span.start_hz as f64), mhz(span.stop_hz as f64), span.points)
            } else {
                "Not calibrated for this span yet: measure the three standards. Until then the analyser's own calibration is used.".into()
            }));
        }

        let shown = v.shown();
        if shown.is_empty() {
            ui.add_space(8.0);
            ui.label(dim("Connect the analyser (or the demo), pick a band and click Sweep once."));
            return;
        }
        theme::section(ui, "Result");
        let best = rf::min_swr(&shown).map(|i| shown[i]);
        let mut summary = Vec::new();
        if let Some(b) = best {
            summary.push(format!("Lowest SWR {:.2} at {}", rf::swr(b.s11), mhz(b.hz)));
        }
        if let Some(r) = rf::resonance(&shown) {
            summary.push(format!("resonance (X = 0) at {}", mhz(r)));
        }
        for lim in [2.0, 1.5] {
            match rf::swr_band(&shown, lim) {
                Some((lo, hi)) => summary.push(format!("SWR {lim}:1 from {} to {} ({:.0} kHz)", mhz(lo), mhz(hi), (hi - lo) / 1e3)),
                None => summary.push(format!("never {lim}:1 or better")),
            }
        }
        ui.label(summary.join(" · "));
        ui.horizontal_wrapped(|ui| {
            for (c, name) in [(Chart::Swr, "SWR"), (Chart::ReturnLoss, "Return loss"), (Chart::Impedance, "R and X"), (Chart::Smith, "Smith"), (Chart::Tdr, "Cable (TDR)")] {
                ui.selectable_value(&mut v.chart, c, name);
            }
        });
        let (cur, refc) = (*theme::ACCENT, Color32::from_gray(140));
        let x = (shown[0].hz / 1e6, shown[shown.len() - 1].hz / 1e6);
        let xf = |m: f64| format!("{m:.3}");
        let mut marks: Vec<(f64, Color32)> = best.map(|b| vec![(b.hz, *theme::GOOD)]).unwrap_or_default();
        marks.extend(v.markers.iter().zip(MARKER_COLOURS).filter_map(|(m, c)| m.map(|hz| (hz, c))));
        let mhz_marks: Vec<(f64, Color32)> = marks.iter().map(|&(hz, c)| (hz / 1e6, c)).collect();
        let series = |f: &dyn Fn(&Point) -> f64| -> Vec<(Vec<[f64; 2]>, Color32)> {
            let mut l = Vec::new();
            if !v.reference.is_empty() {
                l.push((v.reference.iter().map(|p| [p.hz / 1e6, f(p)]).collect(), refc));
            }
            l.push((shown.iter().map(|p| [p.hz / 1e6, f(p)]).collect(), cur));
            l
        };
        let clicked = match v.chart {
            Chart::Swr => {
                let top = shown.iter().map(|p| rf::swr(p.s11)).fold(2.0f64, f64::max).min(10.0).ceil();
                chart(ui, &series(&|p| rf::swr(p.s11).min(99.0)), x, (1.0, top), &xf, &|s| format!("{s:.1}"), &mhz_marks, "SWR chart")
            }
            Chart::ReturnLoss => {
                let top = shown.iter().map(|p| rf::return_loss_db(p.s11)).filter(|r| r.is_finite()).fold(10.0f64, f64::max).min(60.0);
                let top = (top / 10.0).ceil() * 10.0;
                chart(ui, &series(&|p| -rf::return_loss_db(p.s11).min(99.0)), x, (-top, 0.0), &xf, &|d| format!("{:.0} dB", -d), &mhz_marks, "Return loss chart")
            }
            Chart::Impedance => {
                let zs: Vec<C64> = shown.iter().map(|p| rf::z(p.s11)).collect();
                let hi = zs.iter().flat_map(|z| [z.re, z.im]).fold(50.0f64, f64::max).min(1000.0);
                let lo = zs.iter().map(|z| z.im).fold(0.0f64, f64::min).max(-1000.0);
                let mut l = series(&|p| rf::z(p.s11).re);
                l.push((shown.iter().map(|p| [p.hz / 1e6, rf::z(p.s11).im]).collect(), *theme::WARN));
                let c = chart(ui, &l, x, (lo, hi), &xf, &|o| format!("{o:.0} Ω"), &mhz_marks, "R and X chart");
                ui.label(dim("R (resistance) in the trace colour, X (reactance) in orange; X above 0 is inductive, below 0 capacitive."));
                c
            }
            Chart::Smith => {
                let mut l = Vec::new();
                if !v.reference.is_empty() {
                    l.push((v.reference.iter().map(|p| p.s11).collect(), refc));
                }
                l.push((shown.iter().map(|p| p.s11).collect(), cur));
                let m: Vec<(C64, Color32)> = marks.iter().filter_map(|&(hz, c)| at(&shown, hz).map(|p| (p.s11, c))).collect();
                smith(ui, &l, &m);
                None
            }
            Chart::Tdr => {
                let t = rf::tdr(&shown, v.vf, v.tdr_m, 512);
                let repeat = rf::tdr_repeat_m(&shown, v.vf);
                let peaks = rf::tdr_peaks(&t);
                let xm = (0.0, t.metres.last().copied().unwrap_or(1.0));
                let span_hz = shown[shown.len() - 1].hz - shown[0].hz;
                let line: Vec<[f64; 2]> = t.metres.iter().zip(&t.level).map(|(m, l)| [*m, *l]).collect();
                let pm: Vec<(f64, Color32)> = peaks.first().map(|p| vec![(p.0, *theme::GOOD)]).unwrap_or_default();
                chart(ui, &[(line, cur)], xm, (0.0, 1.0), &|m| format!("{m:.1} m"), &|l| format!("{l:.1}"), &pm, "TDR chart");
                ui.horizontal_wrapped(|ui| {
                    ui.label("Velocity factor");
                    ui.add(egui::DragValue::new(&mut v.vf).range(0.5..=1.0).speed(0.005).max_decimals(3))
                        .on_hover_text("0.66 for solid PE coax (RG-58, RG-213), 0.78–0.85 for foam (RG-8X, Aircell, H155), 0.95 for ladder line");
                    ui.label("Show up to");
                    ui.add(egui::DragValue::new(&mut v.tdr_m).range(1.0..=10_000.0).speed(1.0).suffix(" m"));
                });
                ui.label(match peaks.split_first() {
                    Some((first, rest)) => {
                        let mut s = format!("Strongest reflection {:.2} m along the cable (level {:.2}): the far end, or the antenna", first.0, first.1);
                        if !rest.is_empty() {
                            s += &format!("; also at {}", rest.iter().map(|p| format!("{:.2} m ({:.2})", p.0, p.1)).collect::<Vec<_>>().join(", "));
                        }
                        s
                    }
                    None => "No reflection: a matched load or an endless cable".into(),
                });
                let res = rf::C0 * v.vf / (2.0 * span_hz.max(1.0));
                ui.label(dim(&format!("Resolution about {res:.2} m; distances repeat after {repeat:.0} m. A wide span sees finer (for a cable sweep 1 MHz to the analyser's top), more points see further. Faults such as a crushed or wet spot show as reflections before the end.")));
                if res > v.tdr_m / 10.0 {
                    ui.label(RichText::new("This span is too narrow to see along the cable: sweep a wider span.").small().color(theme::WARN));
                }
                None
            }
        };
        if let Some(mx) = clicked {
            v.markers[v.marker] = Some(mx * 1e6);
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("A click on the chart places");
            for (i, c) in MARKER_COLOURS.into_iter().enumerate() {
                ui.selectable_value(&mut v.marker, i, RichText::new(format!("marker {}", i + 1)).color(c));
            }
            if ui.button("Clear markers").clicked() {
                v.markers = [None; 3];
            }
        });
        egui::Grid::new("vna-markers").num_columns(8).spacing([14.0, 4.0]).striped(true).show(ui, |ui| {
            for h in ["", "Frequency", "SWR", "Return loss", "Reflection", "Impedance", "Series L or C, Q", "Cable loss, open end"] {
                ui.label(RichText::new(h).color(theme::TEXT_DIM));
            }
            ui.end_row();
            let rows = best.map(|b| ("Lowest SWR".to_string(), b.hz)).into_iter().chain(v.markers.iter().enumerate().filter_map(|(i, m)| m.map(|hz| (format!("Marker {}", i + 1), hz))));
            for (name, hz) in rows {
                let Some(p) = at(&shown, hz) else { continue };
                let (g, z) = (p.s11, rf::z(p.s11));
                let lc = rf::series_lc(z, p.hz);
                ui.label(name);
                ui.label(mhz(p.hz));
                ui.label(format!("{:.2}", rf::swr(g)));
                ui.label(format!("{:.1} dB", rf::return_loss_db(g)));
                ui.label(format!("{:.3} at {:.1}°", g.norm(), g.arg().to_degrees()));
                ui.label(format!("{:.1} {} j{:.1} Ω", z.re, if z.im < 0.0 { "−" } else { "+" }, z.im.abs()));
                ui.label(format!("{}, Q {:.1}", if lc >= 0.0 { si(lc, "H") } else { si(-lc, "F") }, rf::q(z)));
                ui.label(format!("{:.2} dB", rf::cable_loss_db(g)));
                ui.end_row();
            }
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button("📌  Keep as reference").on_hover_text("Keep this sweep (grey) to compare the antenna before and after a change").clicked() {
                v.reference = shown.clone();
                if let Some(st) = &v.store {
                    _ = st.write("reference.json", &serde_json::to_string(&v.reference).unwrap_or_default(), false);
                }
            }
            if !v.reference.is_empty() && ui.button("Clear the reference").clicked() {
                v.reference.clear();
                if let Some(st) = &v.store {
                    _ = st.write("reference.json", "[]", false);
                }
            }
        });
        let name = format!("antenna-{:.3}-{:.3}MHz", shown[0].hz / 1e6, shown[shown.len() - 1].hz / 1e6);
        let two = shown.iter().all(|p| p.s21.is_some());
        let mut save: Option<(String, String)> = None;
        ui.horizontal_wrapped(|ui| {
            if ui.button("💾  Touchstone .s1p").clicked() {
                save = Some((format!("{name}.s1p"), rf::touchstone(&shown, false)));
            }
            if two && ui.button("💾  Touchstone .s2p").clicked() {
                save = Some((format!("{name}.s2p"), rf::touchstone(&shown, true)));
            }
            if ui.button("💾  CSV").clicked() {
                save = Some((format!("{name}.csv"), rf::csv(&shown)));
            }
        });
        if let Some((n, text)) = save {
            self.save_as(&n, text.as_bytes());
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn calibration_is_kept_per_span() {
        let dir = std::env::temp_dir().join(format!("rustsdr-vna-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&dir);
        let mut v = Vna::new(false);
        v.store = Some(Store::at(dir.clone()).sub("vna"));
        let span = Span { start_hz: 14_000_000, stop_hz: 14_350_000, points: 3 };
        // An analyser that reads everything at half and rotated: the three standards fix it.
        let err = |g: C64| g * C64::from_polar(0.5, 1.0) + C64::new(0.05, 0.0);
        for (k, g) in [-1.0, 1.0, 0.0].into_iter().enumerate() {
            v.raw = (0..3).map(|i| Point { hz: 14e6 + i as f64, s11: err(C64::new(g, 0.0)), s21: None }).collect();
            v.standard_measured(k, span);
        }
        assert!(v.app_cal && v.cal.as_ref().is_some_and(|c| c.fits(&span)));
        assert!(dir.join("vna").join(Vna::cal_name(&span)).exists(), "saved in the settings folder");
        v.span = Some(span);
        v.raw = (0..3).map(|i| Point { hz: 14e6 + i as f64, s11: err(rf::gamma(C64::new(100.0, 0.0))), s21: None }).collect();
        assert!((rf::z(v.shown()[1].s11).re - 100.0).abs() < 1e-9);
        // A new tab finds it again for the same span, and not for another.
        let mut w = Vna::new(false);
        w.store = Some(Store::at(dir.clone()).sub("vna"));
        let read = |s: &Span| w.store.as_ref().unwrap().read(&Vna::cal_name(s)).and_then(|t| serde_json::from_str::<rf::Sol>(&t).ok());
        assert!(read(&span).is_some_and(|c| c.fits(&span)));
        assert!(read(&Span { points: 5, ..span }).is_none());
        _ = std::fs::remove_dir_all(&dir);
    }
}
