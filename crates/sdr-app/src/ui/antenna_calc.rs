//! More antennas for the Antenna tab, from textbook rules: a Yagi, a discone, a QFH for weather
//! satellites and a dish, plus the SWR and bandwidth of the simple antennas.
//!
//! - SWR: Γ = (Z − Z0)/(Z + Z0), SWR = (1 + |Γ|)/(1 − |Γ|). Near resonance a dipole's reactance is
//!   X ≈ Za·(π/2)·(f/f0 − 1), with Schelkunoff's average characteristic impedance
//!   Za = 120·(ln(L/d) − 1); a monopole has half of both.
//! - Yagi: driven element λ/2 with the thickness factor, reflector 5 % longer, first director 4 %
//!   shorter, 0.2 λ apart (the 492/f, 468/f, 450/f feet rules); further directors 0.25 λ apart.
//! - Discone: cone sides λ/4 at the lowest frequency, 60° cone (base as wide as a side), disc 0.7 of
//!   the base, works up to about ten times the lowest frequency.
//! - QFH (Kilgus's resonant quadrifilar helix): a large loop 1.026 and a small loop 0.975 of the
//!   wavelength (lengthened for the conductor), bends corrected, sides from the width/height ratio.
//! - Dish: gain η·(πD/λ)², half-power beam about 70°·λ/D, focus D²/(16·depth).

use super::theme;
use eframe::egui::{self, RichText};
use std::f64::consts::PI;

const C: f64 = 299.792_458; // m · MHz

pub(crate) fn swr(r: f64, x: f64, z0: f64) -> f64 {
    let g = ((r - z0).powi(2) + x * x).sqrt() / ((r + z0).powi(2) + x * x).sqrt();
    if g >= 1.0 { f64::INFINITY } else { (1.0 + g) / (1.0 - g) }
}

/// Average characteristic impedance (Ω) of a dipole `len` long and `d` thick.
pub(crate) fn dipole_za(len: f64, d: f64) -> f64 {
    120.0 * ((len / d).max(3.0).ln() - 1.0)
}

/// SWR at `f` of an antenna resonant at `f0` with resistance `r` and characteristic impedance `za`.
pub(crate) fn swr_at(r: f64, za: f64, z0: f64, f: f64, f0: f64) -> f64 {
    swr(r, za * PI / 2.0 * (f / f0 - 1.0), z0)
}

/// How far off resonance (a share of f0, either side) the SWR stays at or below `s`; `None` when
/// even resonance is worse.
pub(crate) fn swr_halfwidth(r: f64, za: f64, z0: f64, s: f64) -> Option<f64> {
    let g2 = ((s - 1.0) / (s + 1.0)).powi(2);
    let x2 = (g2 * (r + z0).powi(2) - (r - z0).powi(2)) / (1.0 - g2);
    (x2 >= 0.0).then(|| x2.sqrt() / (za * PI / 2.0))
}

#[derive(Debug)]
pub(crate) struct Yagi {
    /// (name, length, distance from the reflector), metres.
    pub elements: Vec<(String, f64, f64)>,
    pub gain_dbi: f64,
}

/// A Yagi of `n` elements (3–6) whose driven element is `driven` long, for wavelength `lambda`.
pub(crate) fn yagi(lambda: f64, driven: f64, n: usize) -> Yagi {
    let n = n.clamp(3, 6);
    let mut e = vec![("Reflector".to_string(), driven * 1.05, 0.0), ("Driven element".to_string(), driven, 0.2 * lambda)];
    let (mut len, mut at) = (driven * 0.96, 0.4 * lambda);
    for i in 1..=n - 2 {
        e.push((format!("Director {i}"), len, at));
        // shortcut: each further director 2 % shorter is a rule of thumb, not an optimised design.
        (len, at) = (len * 0.98, at + 0.25 * lambda);
    }
    // shortcut: typical published gains by element count, not computed from the geometry.
    Yagi { elements: e, gain_dbi: [7.5, 8.5, 9.5, 10.3][n - 3] }
}

#[derive(Debug)]
pub(crate) struct Discone {
    pub side: f64,
    pub base: f64,
    pub disc: f64,
    pub top_mhz: f64,
}

pub(crate) fn discone(lo_mhz: f64) -> Discone {
    let side = C / lo_mhz / 4.0;
    Discone { side, base: side, disc: 0.7 * side, top_mhz: 10.0 * lo_mhz }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct QfhLoop {
    /// Conductor to cut, with the bends.
    pub total: f64,
    /// Width across (centre to centre of the conductor), height, and each helical side.
    pub width: f64,
    pub height: f64,
    pub side: f64,
}

/// Lengthening of a QFH loop by conductor thickness (index: mm at 137.5 MHz), the table of
/// John Coppens' QFH calculator.
const QFH_WIRE: [f64; 17] = [1.045, 1.053, 1.060, 1.064, 1.068, 1.070, 1.070, 1.071, 1.071, 1.070, 1.070, 1.070, 1.070, 1.069, 1.069, 1.068, 1.067];

/// The large and the small loop of a QFH for `mhz`, conductor `dia_mm` thick, `turns` turns,
/// width/height `ratio`, bends of `bend_mm` radius.
pub(crate) fn qfh(mhz: f64, dia_mm: f64, turns: f64, ratio: f64, bend_mm: f64) -> [QfhLoop; 2] {
    let lambda = C / mhz;
    // shortcut: the table was measured on 137 MHz builds; other frequencies use the same λ/d.
    let i = (dia_mm * 2.181_818 / lambda).clamp(0.0, 15.0);
    let k = QFH_WIRE[i as usize] + (QFH_WIRE[i as usize + 1] - QFH_WIRE[i as usize]) * i.fract();
    let bend = (2.0 * bend_mm - PI * bend_mm / 2.0) / 1000.0;
    [1.026, 0.975].map(|f| {
        let total = lambda * k * f + 4.0 * bend;
        let width = 0.5 * total / (1.0 + (1.0 / (ratio * ratio) + (turns * PI).powi(2)).sqrt());
        QfhLoop { total, width, height: width / ratio, side: (total - 2.0 * width) / 2.0 }
    })
}

#[derive(Debug)]
pub(crate) struct Dish {
    pub gain_dbi: f64,
    pub beam_deg: f64,
    pub focus: f64,
}

pub(crate) fn dish(mhz: f64, d: f64, depth: f64, efficiency: f64) -> Dish {
    let lambda = C / mhz;
    Dish { gain_dbi: 10.0 * (efficiency * (PI * d / lambda).powi(2)).log10(), beam_deg: 70.0 * lambda / d, focus: d * d / (16.0 * depth.max(1e-3)) }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Calc {
    Yagi,
    Discone,
    Qfh,
    Dish,
}

pub(crate) struct More {
    /// One of these instead of the Antenna tab's own kinds; None: one of those.
    pub(crate) calc: Option<Calc>,
    yagi_n: usize,
    qfh_turns: f64,
    qfh_ratio: f64,
    bend_mm: f64,
    dish_m: f64,
    depth_m: f64,
    efficiency: f64,
}

impl Default for More {
    fn default() -> Self {
        Self { calc: None, yagi_n: 3, qfh_turns: 0.5, qfh_ratio: 0.44, bend_mm: 15.0, dish_m: 1.0, depth_m: 0.1, efficiency: 0.55 }
    }
}

fn cm(m: f64) -> String {
    format!("{:.1} cm", m * 100.0)
}

fn grid(ui: &mut egui::Ui, id: &str, rows: Vec<(String, String)>) {
    egui::Grid::new(id).num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
        for (k, v) in rows {
            ui.label(RichText::new(k).color(theme::TEXT_DIM));
            ui.label(v);
            ui.end_row();
        }
    });
}

/// The antennas the Antenna tab's picker offers beside its own kinds.
pub(crate) const CALCS: [(Calc, &str); 4] = [(Calc::Yagi, "Yagi"), (Calc::Discone, "Discone"), (Calc::Qfh, "QFH"), (Calc::Dish, "Dish")];

/// The chosen antenna of [`CALCS`]: uses the tab's range (`lo`–`hi`, centre), thickness and the
/// driven-element length the main calculation gives.
pub(crate) fn more_ui(ui: &mut egui::Ui, m: &mut More, lo: f64, centre: f64, dia_mm: f64, driven: f64) {
    let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
    let Some(calc) = m.calc else { return };
    let lambda = C / centre;
    match calc {
        Calc::Yagi => {
            super::catalogue::summary_label(ui, "A beam: hears well in one direction and little behind. Point it at a repeater, a TV or FM transmitter for passive radar, or a satellite (with a rotator). For the centre frequency above, elements of the thickness above.");
            ui.horizontal(|ui| {
                ui.label("Elements");
                ui.add(egui::DragValue::new(&mut m.yagi_n).range(3..=6));
            });
            let y = yagi(lambda, driven, m.yagi_n);
            let mut rows: Vec<(String, String)> = y.elements.iter().map(|(n, l, at)| (n.clone(), format!("{} long, {} from the reflector", cm(*l), cm(*at)))).collect();
            rows.push(("Boom".into(), format!("{} plus mounting room", cm(y.elements.last().map_or(0.0, |e| e.2)))));
            rows.push(("Gain".into(), format!("about {:.1} dBi, front to back 15–20 dB", y.gain_dbi)));
            rows.push(("Feed".into(), "about 20–30 Ω at the driven element: a folded dipole, hairpin or gamma match brings it to 50 Ω".into()));
            grid(ui, "yagi", rows);
        }
        Calc::Discone => {
            super::catalogue::summary_label(ui, "A wideband vertical for scanning: one antenna from the lowest frequency of the range above to about ten times that. Hears all around.");
            let d = discone(lo);
            grid(ui, "discone", vec![
                ("Cone".into(), format!("sides {} (λ/4 at {lo:.1} MHz), 60° cone, base {} across", cm(d.side), cm(d.base))),
                ("Disc".into(), format!("{} across (0.7 of the cone's base), on top", cm(d.disc))),
                ("Gap".into(), "0.3 × the cone's top diameter between disc and cone (6 mm on a 20 mm hub)".into()),
                ("Range".into(), format!("{lo:.1} to about {:.0} MHz", d.top_mhz)),
                ("Build".into(), "8 or more rods or wires make the cone and the disc; coax centre to the disc, shield to the cone".into()),
            ]);
        }
        Calc::Qfh => {
            super::catalogue::summary_label(ui, "A quadrifilar helix: two loops twisted into a helix, for weather and other satellites at 137 MHz. Circularly polarised and hears the whole sky. For the centre frequency and conductor thickness above.");
            ui.horizontal_wrapped(|ui| {
                ui.label("Turns");
                ui.add(egui::DragValue::new(&mut m.qfh_turns).range(0.5..=1.0).speed(0.5));
                ui.label("Width/height");
                ui.add(egui::DragValue::new(&mut m.qfh_ratio).range(0.3..=0.6).speed(0.01)).on_hover_text("0.44 is usual; 0.3–0.4 hears better towards the horizon");
                ui.label("Bend radius");
                ui.add(egui::DragValue::new(&mut m.bend_mm).range(0.0..=50.0).suffix(" mm"));
            });
            let [big, small] = qfh(centre, dia_mm, m.qfh_turns, m.qfh_ratio, m.bend_mm);
            let row = |l: QfhLoop| format!("{} conductor · {} across · {} high · sides {}", cm(l.total), cm(l.width), cm(l.height), cm(l.side));
            grid(ui, "qfh", vec![
                ("Large loop".into(), row(big)),
                ("Small loop".into(), row(small)),
                ("Feed".into(), "coax down the mast inside; at the top, the large loop's two ends to centre and shield, the small loop the same, at right angles".into()),
            ]);
        }
        Calc::Dish => {
            ui.label(dim("A parabolic dish at the centre frequency above: for L-band (HRPT, Inmarsat), weather satellites at 1.7 GHz and radio astronomy at 1420 MHz."));
            ui.horizontal_wrapped(|ui| {
                ui.label("Diameter");
                ui.add(egui::DragValue::new(&mut m.dish_m).range(0.1..=20.0).speed(0.01).suffix(" m"));
                ui.label("Depth");
                ui.add(egui::DragValue::new(&mut m.depth_m).range(0.01..=5.0).speed(0.005).suffix(" m")).on_hover_text("From the rim's plane to the centre of the dish");
                ui.label("Efficiency");
                ui.add(egui::DragValue::new(&mut m.efficiency).range(0.3..=0.8).speed(0.01)).on_hover_text("0.5–0.6 for a typical feed");
            });
            let d = dish(centre, m.dish_m, m.depth_m, m.efficiency);
            grid(ui, "dish", vec![
                ("Gain".into(), format!("{:.1} dBi", d.gain_dbi)),
                ("Beam".into(), format!("{:.1}° wide at half power", d.beam_deg)),
                ("Focus".into(), format!("{} from the centre (f/D = {:.2})", cm(d.focus), d.focus / m.dish_m)),
            ]);
            if m.dish_m < 3.0 * lambda {
                ui.label(RichText::new(format!("A {:.2} m dish is small for {centre:.0} MHz: it works as a dish from about {:.0} MHz.", m.dish_m, 3.0 * C / m.dish_m)).small().color(theme::WARN));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64, tol: f64) {
        assert!((a - b).abs() < tol, "{a} vs {b}");
    }

    #[test]
    fn swr_worked_examples() {
        near(swr(50.0, 0.0, 50.0), 1.0, 1e-9);
        near(swr(100.0, 0.0, 50.0), 2.0, 1e-9);
        near(swr(25.0, 0.0, 50.0), 2.0, 1e-9);
        // 50 + j50 on 50 Ω: |Γ| = 1/√5, SWR 2.618.
        near(swr(50.0, 50.0, 50.0), 2.618, 1e-3);
        assert!(swr(0.0, 0.0, 50.0).is_infinite());
    }

    #[test]
    fn dipole_bandwidth() {
        // 2 m dipole, 1.0 m of 2 mm wire: Za = 120 (ln 500 − 1) = 625.8 Ω. On 50 Ω coax with
        // R = 73 Ω, SWR 2 is reached at X = 36 Ω, ±3.66 % (about 139.7–150.3 MHz at 145 MHz).
        let za = dipole_za(1.0, 0.002);
        near(za, 625.8, 0.2);
        let h = swr_halfwidth(73.0, za, 50.0, 2.0).unwrap();
        near(h, 0.0366, 0.0005);
        near(swr_at(73.0, za, 50.0, 145.0 * (1.0 + h), 145.0), 2.0, 1e-6);
        near(swr_at(73.0, za, 50.0, 145.0, 145.0), 1.46, 1e-6);
        // 150 Ω at resonance never gets to 2.
        assert!(swr_halfwidth(150.0, za, 50.0, 2.0).is_none());
    }

    #[test]
    fn three_element_yagi() {
        // 145 MHz: the classic feet rules 492/f, 468/f, 450/f give 103.4, 98.4 and 94.6 cm;
        // 0.2 λ spacing is 41.3 cm.
        let lambda = C / 145.0;
        let y = yagi(lambda, 0.984, 3);
        let lens: Vec<f64> = y.elements.iter().map(|e| e.1).collect();
        near(lens[0], 1.034, 0.005);
        near(lens[1], 0.984, 1e-9);
        near(lens[2], 0.946, 0.005);
        near(y.elements[1].2, 0.4135, 0.001);
        near(y.elements[2].2, 0.827, 0.001);
        assert_eq!(yagi(lambda, 0.984, 5).elements.len(), 5);
        assert_eq!(yagi(lambda, 0.984, 9).elements.len(), 6);
    }

    #[test]
    fn discone_for_25_mhz() {
        let d = discone(25.0);
        near(d.side, 2.998, 0.001);
        near(d.disc, 2.099, 0.001);
        near(d.top_mhz, 250.0, 1e-9);
    }

    #[test]
    fn qfh_for_137_mhz() {
        // Worked example of the QFH calculator: 137.5 MHz, 1 turn, ratio 0.44, 3 mm conductor,
        // 15 mm bends: large loop 2.4076 m, 24.68 cm across, 56.09 cm high, sides 95.70 cm;
        // small loop 2.2892 m, 23.47 cm, 53.33 cm (it takes c = 300 m·MHz, 0.07 % more).
        let [big, small] = qfh(137.5, 3.0, 1.0, 0.44, 15.0);
        near(big.total, 2.4076, 0.004);
        near(big.width, 0.2468, 0.0005);
        near(big.height, 0.5609, 0.001);
        near(big.side, 0.9570, 0.002);
        near(small.total, 2.2892, 0.004);
        near(small.width, 0.2347, 0.0005);
        near(small.height, 0.5333, 0.001);
    }

    #[test]
    fn dish_for_hrpt() {
        // 1 m dish at 1.7 GHz, 55 %: 22.4 dBi, 12.3° beam; 10 cm deep: focus 62.5 cm.
        let d = dish(1700.0, 1.0, 0.1, 0.55);
        near(d.gain_dbi, 22.4, 0.05);
        near(d.beam_deg, 12.35, 0.05);
        near(d.focus, 0.625, 1e-9);
    }
}
