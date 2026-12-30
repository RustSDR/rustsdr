//! More antennas for the Antenna tab, from textbook rules: a Yagi, a discone, a QFH for weather
//! satellites, a dish and an axial-mode helix, plus the SWR and bandwidth of the simple antennas.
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
//! - Axial-mode helix (Kraus's empirical design, as given in the Wikipedia article on helical
//!   antennas and on Microwaves101): circumference C = λ at the centre, usable from 3/4 to 4/3 λ
//!   (a 1.78 : 1 band; Microwaves101 finds about 1.8 in simulation); spacing S = C·tan α with the
//!   pitch α 12–14° (13° gives S ≈ 0.23 C ≈ λ/4); length N·S, wire per turn √(C² + S²). Gain
//!   15·(C/λ)²·N·S/λ (Wikipedia: about 3.45 N at 13°, and it overestimates by several dB),
//!   half-power beam 52°/((C/λ)·√(N·S/λ)), axial ratio (2N + 1)/(2N), terminal impedance
//!   140·C/λ Ω (Microwaves101: about 140 Ω, almost real), matched to 50 Ω by a quarter-wave
//!   transformer of √(50·Z) Ω between the helix and the reflector (both sources). Kraus's
//!   textbook rules for the rest: a reflector 3/4 λ across (no less than 1/2 λ), a conductor 0.006–0.05 λ
//!   thick, formulas valid for more than 3 turns; a right-handed winding (like a screw thread)
//!   gives right-hand circular polarisation (IEEE), and a reflection reverses the sense.

use super::theme;
use eframe::egui::{self, RichText, Stroke, pos2, vec2};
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

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Helix {
    pub centre_mhz: f64,
    pub lambda: f64,
    pub turns: u32,
    pub pitch_deg: f64,
    /// Metres: circumference, diameter (C/π), turn spacing, length N·S, wire per turn and in all.
    pub circumference: f64,
    pub diameter: f64,
    pub spacing: f64,
    pub length: f64,
    pub turn_wire: f64,
    pub total_wire: f64,
    /// Kraus's gain (dBi, optimistic), half-power beam (°), axial ratio (linear).
    pub gain_dbi: f64,
    pub beam_deg: f64,
    pub axial_ratio: f64,
    /// Terminal impedance (Ω), the quarter-wave transformer to 50 Ω (Ω, metres in air).
    pub z_ohm: f64,
    pub match_ohm: f64,
    pub match_len: f64,
    /// Reflector across (m, 3/4 λ), the conductor range (mm), the usable band (MHz).
    pub reflector: f64,
    pub wire_mm: (f64, f64),
    pub band_mhz: (f64, f64),
    /// Warnings that do not stop the design (conductor thickness, size).
    pub notes: Vec<String>,
}

/// The usable circumference, in wavelengths (Kraus): the band a helix covers.
const HELIX_C: (f64, f64) = (0.75, 4.0 / 3.0);
/// Turns and pitch angles the calculator takes (Kraus's formulas hold for N > 3, 12–14°).
const HELIX_TURNS: (u32, u32) = (3, 40);
const HELIX_PITCH: (f64, f64) = (12.0, 14.0);

/// Kraus's gain (linear) of a helix with C = λ: 15·N·tan α.
fn helix_gain(turns: f64, pitch_deg: f64) -> f64 {
    15.0 * turns * pitch_deg.to_radians().tan()
}

/// An axial-mode helix for `lo_mhz`–`hi_mhz` (circumference one wavelength at the geometric
/// centre), `turns` turns at `pitch_deg`, of `wire_mm` conductor. Refuses what the rules do not
/// cover, with the reason.
pub(crate) fn helix(lo_mhz: f64, hi_mhz: f64, turns: u32, pitch_deg: f64, wire_mm: f64) -> Result<Helix, String> {
    let (lo, hi) = (lo_mhz.min(hi_mhz), lo_mhz.max(hi_mhz));
    if !(lo > 0.0 && hi.is_finite()) {
        return Err("Type a frequency range above 0 MHz.".into());
    }
    if !(HELIX_TURNS.0..=HELIX_TURNS.1).contains(&turns) {
        return Err(format!("{turns} turns: this calculator takes {}–{} turns (Kraus's formulas need more than 3).", HELIX_TURNS.0, HELIX_TURNS.1));
    }
    if !(HELIX_PITCH.0..=HELIX_PITCH.1).contains(&pitch_deg) {
        return Err(format!("A pitch of {pitch_deg:.1}°: Kraus's formulas hold for {:.0}–{:.0}° (13° is usual).", HELIX_PITCH.0, HELIX_PITCH.1));
    }
    let ratio = HELIX_C.1 / HELIX_C.0;
    if hi / lo > ratio + 1e-9 {
        return Err(format!(
            "{lo:.1}–{hi:.1} MHz is too wide for one helix: it works while its circumference is 3/4 to 4/3 of a wavelength, a range of {ratio:.2} : 1, and this one is {:.2} : 1. Split the range or use a discone.",
            hi / lo
        ));
    }
    if wire_mm.is_nan() || wire_mm <= 0.0 {
        return Err("Type the conductor's thickness.".into());
    }
    let centre_mhz = (lo * hi).sqrt();
    let lambda = C / centre_mhz;
    let circumference = lambda;
    let spacing = circumference * pitch_deg.to_radians().tan();
    let n = turns as f64;
    let turn_wire = circumference.hypot(spacing);
    let z_ohm = 140.0 * circumference / lambda;
    let wire_range = (0.006 * lambda * 1000.0, 0.05 * lambda * 1000.0);
    let mut notes = Vec::new();
    if wire_mm < wire_range.0 || wire_mm > wire_range.1 {
        notes.push(format!("A {wire_mm:.1} mm conductor is outside the usual {:.1}–{:.1} mm (0.006–0.05 λ): the pattern and impedance drift from the formulas.", wire_range.0, wire_range.1));
    }
    if centre_mhz < 400.0 {
        notes.push(format!("At {centre_mhz:.0} MHz the helix is {:.2} m long and {:.2} m across: large and heavy; helices are mostly built from 400 MHz up.", n * spacing, circumference / PI));
    }
    Ok(Helix {
        centre_mhz,
        lambda,
        turns,
        pitch_deg,
        circumference,
        diameter: circumference / PI,
        spacing,
        length: n * spacing,
        turn_wire,
        total_wire: n * turn_wire,
        gain_dbi: 10.0 * (15.0 * (circumference / lambda).powi(2) * n * spacing / lambda).log10(),
        beam_deg: 52.0 / (circumference / lambda * (n * spacing / lambda).sqrt()),
        axial_ratio: (2.0 * n + 1.0) / (2.0 * n),
        z_ohm,
        match_ohm: (50.0 * z_ohm).sqrt(),
        match_len: lambda / 4.0,
        reflector: 0.75 * lambda,
        wire_mm: wire_range,
        band_mhz: (centre_mhz * HELIX_C.0, centre_mhz * HELIX_C.1),
        notes,
    })
}

/// The fewest turns that reach `gain_dbi` (Kraus's gain) at `pitch_deg`.
pub(crate) fn helix_turns_for_gain(gain_dbi: f64, pitch_deg: f64) -> Result<u32, String> {
    let (a, b) = (helix_gain(HELIX_TURNS.0 as f64, pitch_deg), helix_gain(HELIX_TURNS.1 as f64, pitch_deg));
    let g = 10f64.powf(gain_dbi / 10.0);
    if !(a * (1.0 - 1e-9)..=b * (1.0 + 1e-9)).contains(&g) {
        return Err(format!("{gain_dbi:.1} dBi is out of reach at {pitch_deg:.1}°: {}–{} turns give {:.1}–{:.1} dBi.", HELIX_TURNS.0, HELIX_TURNS.1, 10.0 * a.log10(), 10.0 * b.log10()));
    }
    Ok((g / helix_gain(1.0, pitch_deg) - 1e-9).ceil() as u32)
}

/// Where the helix is used, for the picker's hover.
pub(crate) const HELIX_USES: &str = "An axial-mode helix: a coil of about one wavelength around, in front of a reflector. A circularly polarised beam for satellites (L-band and S-band downlinks, GPS, the QO-100 2.4 GHz uplink as a dish feed) and for Wi-Fi links at 2.4 GHz.";

/// The helix build spec as Markdown.
pub(crate) fn helix_spec(h: &Helix, lo: f64, hi: f64, wire_mm: f64) -> String {
    let mut s = format!(
        "# Axial-mode helix for {lo:.3}–{hi:.3} MHz\n\n{HELIX_USES}\n\n## Calculation\n- Centre {:.3} MHz, λ = {}; works from about {:.0} to {:.0} MHz (circumference 3/4 to 4/3 λ)\n- {} turns at a {:.1}° pitch\n- Gain about {:.1} dBi by Kraus's formula 15·(C/λ)²·N·S/λ; real builds measure several dB less\n- Half-power beam about {:.0}°, axial ratio {:.2} ({:.2} dB)\n- Terminal impedance about {:.0} Ω: needs a match to 50 Ω\n\n## Cut list\n- Circumference {} (diameter {} to the conductor's centre)\n- Turn spacing {}, length {}\n- Conductor {wire_mm:.1} mm thick (usual {:.1}–{:.1} mm): {} per turn, {} in all, plus a few centimetres to the feed\n- Reflector {} across (3/4 λ; no less than 1/2 λ), a round or square plate or mesh at the feed end\n- Match: a quarter-wave transformer of about {:.0} Ω, {} long: a copper strip soldered along the first quarter turn, close above the reflector; bend it nearer the plate to lower its impedance\n\n## Steps\n1. Wind the conductor on a former (plastic pipe or foam) {} across, {} per turn.\n2. Wind it like a screw thread (right-handed) for right-hand circular polarisation, the other way for left-hand. A dish or other reflector reverses the sense: a helix feeding a dish is wound the opposite way to the signal.\n3. Fit an N or SMA socket through the reflector on the helix's circle, not its centre, and join the first turn to its pin.\n4. Solder the matching strip along the first quarter turn and set its height above the plate for the best SWR.\n5. Support the coil with non-metal spacers only.\n",
        h.centre_mhz, cm(h.lambda), h.band_mhz.0, h.band_mhz.1,
        h.turns, h.pitch_deg,
        h.gain_dbi,
        h.beam_deg, h.axial_ratio, 20.0 * h.axial_ratio.log10(),
        h.z_ohm,
        cm(h.circumference), cm(h.diameter),
        cm(h.spacing), cm(h.length),
        h.wire_mm.0, h.wire_mm.1, cm(h.turn_wire), cm(h.total_wire),
        cm(h.reflector),
        h.match_ohm, cm(h.match_len),
        cm(h.diameter), cm(h.spacing),
    );
    for n in &h.notes {
        s += &format!("\nNote: {n}\n");
    }
    s
}

/// Side view of the helix with its dimensions.
fn helix_drawing(ui: &mut egui::Ui, h: &Helix) {
    let w = ui.available_width().min(560.0);
    let (resp, p) = ui.allocate_painter(vec2(w, 280.0), egui::Sense::hover());
    let r = resp.rect;
    p.rect_filled(r, 0.0, theme::PANEL);
    let dim = Stroke::new(1.0, theme::TEXT_DIM);
    let font = egui::FontId::proportional(13.0);
    let small = egui::FontId::proportional(11.0);
    let tall = h.reflector.max(h.diameter);
    let s = ((w as f64 - 170.0) / h.length).min(170.0 / tall) as f32;
    let (x0, cy) = (r.left() + 60.0, r.top() + 120.0);
    let (rad, plate) = ((h.diameter / 2.0) as f32 * s, (h.reflector / 2.0) as f32 * s);
    let px = |t: f64| pos2(x0 + (t * h.spacing) as f32 * s, cy - rad * (2.0 * PI * t).cos() as f32);
    // Reflector seen edge on.
    p.line_segment([pos2(x0, cy - plate), pos2(x0, cy + plate)], Stroke::new(4.0, egui::Color32::from_gray(150)));
    // The coil: the near half bright, the far half dim.
    let steps = h.turns as usize * 32;
    for i in 0..steps {
        let (t0, t1) = (i as f64 / 32.0, (i + 1) as f64 / 32.0);
        let near = (2.0 * PI * (t0 + t1) / 2.0).sin() > 0.0;
        p.line_segment([px(t0), px(t1)], if near { Stroke::new(2.5, theme::ACCENT) } else { Stroke::new(1.5, *theme::TEXT_DIM) });
    }
    let end = px(h.turns as f64);
    // Feed through the reflector at the coil's circle, with the matching strip.
    p.line_segment([pos2(x0 - 40.0, cy - rad), pos2(x0, cy - rad)], Stroke::new(4.0, egui::Color32::from_gray(90)));
    p.circle_filled(pos2(x0, cy - rad), 5.0, theme::WARN);
    p.text(pos2(x0 - 6.0, cy - rad - 8.0), egui::Align2::RIGHT_BOTTOM, "feed", small.clone(), *theme::TEXT_DIM);
    // Length along the bottom.
    let by = cy + plate.max(rad) + 18.0;
    p.line_segment([pos2(x0, by), pos2(end.x, by)], dim);
    p.text(pos2((x0 + end.x) / 2.0, by + 12.0), egui::Align2::CENTER_CENTER, format!("{} turns, {} long", h.turns, cm(h.length)), font.clone(), *theme::TEXT);
    // Diameter at the far end.
    let dx = end.x + 18.0;
    p.line_segment([pos2(dx, cy - rad), pos2(dx, cy + rad)], dim);
    p.text(pos2(dx + 6.0, cy), egui::Align2::LEFT_CENTER, format!("{} across", cm(h.diameter)), font.clone(), *theme::TEXT);
    // One turn's spacing over the top, between the last two crests.
    let (a, b) = (px(h.turns as f64 - 1.0), end);
    p.line_segment([a - vec2(0.0, 10.0), b - vec2(0.0, 10.0)], dim);
    p.text(pos2((a.x + b.x) / 2.0, a.y - 20.0), egui::Align2::CENTER_CENTER, format!("spacing {}", cm(h.spacing)), font.clone(), *theme::TEXT);
    p.text(pos2(x0 + 8.0, cy - plate - 4.0), egui::Align2::LEFT_BOTTOM, format!("reflector {} across", cm(h.reflector)), small.clone(), *theme::TEXT_DIM);
    p.text(pos2(r.left() + 8.0, r.bottom() - 8.0), egui::Align2::LEFT_BOTTOM, format!("λ/4 match strip of {:.0} Ω on the first quarter turn · wound like a screw thread: right-hand circular", h.match_ohm), small, *theme::TEXT_DIM);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Calc {
    Yagi,
    Discone,
    Qfh,
    Dish,
    Helix,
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
    helix_turns: u32,
    helix_pitch: f64,
    /// Design the helix for a wanted gain (`helix_gain_dbi`) instead of a number of turns.
    helix_by_gain: bool,
    helix_gain_dbi: f64,
}

impl Default for More {
    fn default() -> Self {
        Self { calc: None, yagi_n: 3, qfh_turns: 0.5, qfh_ratio: 0.44, bend_mm: 15.0, dish_m: 1.0, depth_m: 0.1, efficiency: 0.55, helix_turns: 10, helix_pitch: 13.0, helix_by_gain: false, helix_gain_dbi: 15.0 }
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
pub(crate) const CALCS: [(Calc, &str); 5] = [(Calc::Yagi, "Yagi"), (Calc::Discone, "Discone"), (Calc::Qfh, "QFH"), (Calc::Dish, "Dish"), (Calc::Helix, "Helix")];

/// The chosen antenna of [`CALCS`]: uses the tab's range (`lo`–`hi`, centre), thickness and the
/// driven-element length the main calculation gives.
pub(crate) fn more_ui(ui: &mut egui::Ui, m: &mut More, lo: f64, hi: f64, centre: f64, dia_mm: f64, driven: f64) {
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
        Calc::Helix => {
            super::catalogue::summary_label(ui, &format!("{HELIX_USES} For the frequency range and conductor thickness above."));
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(&mut m.helix_by_gain, false, "Turns");
                ui.add_enabled(!m.helix_by_gain, egui::DragValue::new(&mut m.helix_turns).range(HELIX_TURNS.0..=HELIX_TURNS.1));
                ui.radio_value(&mut m.helix_by_gain, true, "Wanted gain");
                ui.add_enabled(m.helix_by_gain, egui::DragValue::new(&mut m.helix_gain_dbi).range(5.0..=25.0).speed(0.1).suffix(" dBi"))
                    .on_hover_text("By Kraus's formula, which real builds fall several dB short of");
                ui.label("Pitch");
                ui.add(egui::DragValue::new(&mut m.helix_pitch).range(HELIX_PITCH.0..=HELIX_PITCH.1).speed(0.1).suffix("°"))
                    .on_hover_text("Angle of the winding: 13° makes the turn spacing about a quarter wavelength");
            });
            let turns = if m.helix_by_gain { helix_turns_for_gain(m.helix_gain_dbi, m.helix_pitch) } else { Ok(m.helix_turns) };
            let h = match turns.and_then(|n| helix(lo, hi, n, m.helix_pitch, dia_mm)) {
                Ok(h) => h,
                Err(e) => {
                    ui.label(RichText::new(format!("⚠ {e}")).color(theme::WARN));
                    return;
                }
            };
            m.helix_turns = h.turns;
            helix_drawing(ui, &h);
            grid(ui, "helix", vec![
                ("Coil".into(), format!("{} turns, {} across ({} around), spacing {}, {} long", h.turns, cm(h.diameter), cm(h.circumference), cm(h.spacing), cm(h.length))),
                ("Conductor".into(), format!("{} per turn, {} in all; {:.1}–{:.1} mm thick is usual", cm(h.turn_wire), cm(h.total_wire), h.wire_mm.0, h.wire_mm.1)),
                ("Reflector".into(), format!("{} across (3/4 λ; no less than 1/2 λ) at the feed end", cm(h.reflector))),
                ("Gain".into(), format!("about {:.1} dBi by Kraus's formula; real builds measure several dB less", h.gain_dbi)),
                ("Beam".into(), format!("{:.0}° wide at half power; axial ratio {:.2} ({:.2} dB)", h.beam_deg, h.axial_ratio, 20.0 * h.axial_ratio.log10())),
                ("Works from".into(), format!("{:.0} to {:.0} MHz", h.band_mhz.0, h.band_mhz.1)),
                ("Feed impedance".into(), format!("about {:.0} Ω: a quarter-wave strip of {:.0} Ω, {} long, along the first quarter turn just above the reflector matches it to 50 Ω", h.z_ohm, h.match_ohm, cm(h.match_len))),
                ("Polarisation".into(), "wound like a screw thread: right-hand circular; the other way: left-hand. A dish reverses it, so a dish feed is wound the opposite way to the signal".into()),
            ]);
            for n in &h.notes {
                ui.label(RichText::new(format!("⚠ {n}")).small().color(theme::WARN));
            }
            let spec = helix_spec(&h, lo, hi, dia_mm);
            if ui.button("📋  Copy build spec").on_hover_text("Copy the build spec (Markdown) to paste anywhere.").clicked() {
                ui.ctx().copy_text(spec.clone());
            }
            ui.collapsing("Build spec", |ui| {
                ui.add(egui::Label::new(RichText::new(spec).monospace().size(12.0)).wrap());
            });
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
    fn helix_for_1700_mhz() {
        // 1.7 GHz, 10 turns, 13°: λ = 17.635 cm = C, diameter 5.613 cm, S = C·tan 13° = 4.071 cm,
        // length 40.71 cm, wire per turn λ/cos 13° = 18.099 cm (181.0 cm in all). Gain
        // 15·10·tan 13° = 34.63 (15.39 dBi; Wikipedia's 3.45 N), beam 52/√2.3087 = 34.22°,
        // axial ratio 21/20, 140 Ω matched by √(50·140) = 83.67 Ω, λ/4 = 4.409 cm.
        let h = helix(1700.0, 1700.0, 10, 13.0, 2.0).unwrap();
        near(h.lambda, 0.176348, 1e-6);
        near(h.circumference, 0.176348, 1e-6);
        near(h.diameter, 0.056133, 1e-6);
        near(h.spacing, 0.040713, 1e-6);
        near(h.length, 0.40713, 1e-5);
        near(h.turn_wire, 0.180987, 1e-6);
        near(h.total_wire, 1.80987, 1e-5);
        near(h.gain_dbi, 15.394, 0.005);
        near(h.beam_deg, 34.224, 0.005);
        near(h.axial_ratio, 1.05, 1e-12);
        near(h.z_ohm, 140.0, 1e-9);
        near(h.match_ohm, 83.666, 0.001);
        near(h.match_len, 0.044087, 1e-6);
        near(h.reflector, 0.132261, 1e-6);
        near(h.wire_mm.0, 1.058, 0.001);
        near(h.wire_mm.1, 8.817, 0.001);
        near(h.band_mhz.0, 1275.0, 1e-6);
        near(h.band_mhz.1, 2266.667, 0.001);
        assert!(h.notes.is_empty(), "{:?}", h.notes);
        let spec = helix_spec(&h, 1700.0, 1700.0, 2.0);
        assert!(spec.contains("10 turns at a 13.0° pitch") && spec.contains("84 Ω") && spec.contains("reverses"), "{spec}");
        // Geometric centre of a range: 1.6–1.8 GHz designs at √(1600·1800) = 1697.06 MHz.
        near(helix(1600.0, 1800.0, 10, 13.0, 2.0).unwrap().centre_mhz, 1697.056, 0.001);
    }

    #[test]
    fn helix_limits() {
        // The usable band is 3/4 to 4/3 λ, a 1.78 : 1 range: 1000–1777 MHz fits, 1000–1800 does not.
        assert!(helix(1000.0, 1777.0, 10, 13.0, 2.0).is_ok());
        assert!(helix(1000.0, 1800.0, 10, 13.0, 2.0).unwrap_err().contains("too wide for one helix"));
        assert!(helix(1700.0, 1700.0, 2, 13.0, 2.0).unwrap_err().contains("3–40 turns"));
        assert!(helix(1700.0, 1700.0, 41, 13.0, 2.0).is_err());
        assert!(helix(1700.0, 1700.0, 10, 20.0, 2.0).unwrap_err().contains("12–14°"));
        assert!(helix(1700.0, 1700.0, 10, f64::NAN, 2.0).is_err());
        assert!(helix(0.0, 1700.0, 10, 13.0, 2.0).unwrap_err().contains("above 0 MHz"));
        assert!(helix(1700.0, 1700.0, 10, 13.0, 0.0).unwrap_err().contains("thickness"));
        // Too thin a conductor or a VHF helix still designs, with a note.
        assert!(helix(1700.0, 1700.0, 10, 13.0, 0.5).unwrap().notes[0].contains("0.006–0.05 λ"));
        assert!(helix(145.0, 145.0, 10, 13.0, 10.0).unwrap().notes.iter().any(|n| n.contains("large")));
    }

    #[test]
    fn helix_turns_from_gain() {
        // 13°: 3.463 per turn; 15 dBi = 31.62 needs 9.13, so 10 turns; exactly 10 turns' gain is 10.
        assert_eq!(helix_turns_for_gain(15.0, 13.0), Ok(10));
        assert_eq!(helix_turns_for_gain(10.0 * helix_gain(10.0, 13.0).log10(), 13.0), Ok(10));
        assert_eq!(helix_turns_for_gain(10.0 * helix_gain(3.0, 13.0).log10(), 13.0), Ok(3));
        assert!(helix_turns_for_gain(25.0, 13.0).unwrap_err().contains("out of reach"));
        assert!(helix_turns_for_gain(5.0, 13.0).is_err());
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
