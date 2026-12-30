//! Antenna tab: from a frequency range and the element thickness, the cut lengths of a simple
//! receiving antenna (dipole, quarter-wave ground plane, or V-dipole for weather satellites), the
//! common-mode choke for its coax, a dimensioned drawing and a build spec to copy or save. Live:
//! everything is recomputed as you type.
//!
//! Formulas: wavelength λ = c / f at the geometric centre of the range; resonant element length =
//! K · λ/2 (or λ/4) with the thickness factor K = 1 − 0.2257 / ln(λ/d), a fit of the classic
//! length-to-diameter chart (0.95 at λ/d = 100, 0.98 at 100 000). Coax coil choke: inductance
//! for 500 Ω reactance at the lowest frequency, turns from Wheeler's single-layer coil formula.
//!
//! Material: RF flows in a skin δ = 1/√(π f µ σ) deep, so the loss per metre is R' = Rs/(π d) with
//! Rs = √(π f µ0 µr / σ). Loss at the current maximum is R'·ℓ/2 (sinusoidal current), efficiency
//! = Rr / (Rr + loss). The same skin adds internal reactance X' ≈ R', which slows the wave a little:
//! length factor 1/√(1 + X'/X'ext) with X'ext = ω µ0/(2π) ln(λ/d). That is tiny for copper and
//! aluminium and a few tenths of a percent for magnetic iron and nickel; insulation matters more.

use super::antenna_calc::{dipole_za, swr_at, swr_halfwidth};
use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, RichText, Stroke, pos2, vec2};

const C: f64 = 299.792_458; // m · MHz
/// Common-mode reactance a choke should reach at the lowest frequency (Ω).
const CHOKE_OHMS: f64 = 500.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Dipole,
    GroundPlane,
    VDipole,
    JPole,
}

impl Kind {
    const ALL: [Kind; 4] = [Kind::Dipole, Kind::GroundPlane, Kind::VDipole, Kind::JPole];
    fn name(self) -> &'static str {
        match self {
            Kind::Dipole => "Half-wave dipole",
            Kind::GroundPlane => "Quarter-wave ground plane",
            Kind::VDipole => "V-dipole (weather satellites)",
            Kind::JPole => "J-pole",
        }
    }
    fn about(self) -> &'static str {
        match self {
            Kind::Dipole => "Two equal arms fed in the middle. Mount vertical for FM, voice and most VHF/UHF; horizontal for TV and shortwave.",
            Kind::GroundPlane => "One vertical radiator over four radials sloping down at 45°. Hears all around; good for airband, marine, ADS-B and 433/868 MHz.",
            Kind::VDipole => "A dipole with its arms opened to 120°, lying flat. Hears overhead passes of weather satellites (NOAA, Meteor) at 137 MHz well.",
            Kind::JPole => "An end-fed half-wave on top of a quarter-wave matching stub: no radials, one slim vertical of tube or ladder line. Popular for 2 m and 70 cm on a mast top.",
        }
    }
}

/// What an antenna type is for: uses, the frequency range it suits (MHz) and why, its pattern,
/// strengths and weaknesses.
pub(crate) struct Guide {
    pub good_for: &'static str,
    pub best: (f64, f64),
    pub best_why: &'static str,
    pub pattern: &'static str,
    pub strengths: &'static str,
    pub weaknesses: &'static str,
}

impl Kind {
    pub(crate) fn guide(self) -> Guide {
        match self {
            Kind::Dipole => Guide {
                good_for: "FM and DAB broadcast, shortwave listening, the 2 m and 70 cm amateur bands, airband and marine VHF, TV. A good first antenna and a reference to compare others with.",
                best: (3.0, 1000.0),
                best_why: "3–1000 MHz. Below that the arms get long (2 × 10 m at 7 MHz, so a wire between trees); above 1 GHz it is only a few centimetres and the feed and choke start to matter as much as the arms.",
                pattern: "A doughnut around the wire: strongest broadside, nothing off the ends. Vertical: hears all around and matches vertically polarised FM, voice and airband. Horizontal: a figure eight, matching TV and most shortwave.",
                strengths: "Simple, needs no ground or radials, predictable, works on any coax with a choke.",
                weaknesses: "Covers only about ±5 % around its centre; horizontal it is deaf in two directions; balanced, so without a choke the coax becomes part of the antenna.",
            },
            Kind::GroundPlane => Guide {
                good_for: "Airband (118–137 MHz), marine VHF (156–162 MHz), PMR446, 433 and 868 MHz sensors, ADS-B at 1090 MHz, the 2 m and 70 cm bands: anything vertical from all directions.",
                best: (25.0, 2000.0),
                best_why: "25–2000 MHz. Below that the radiator and radials get long and need room (2.5 m each at 28 MHz); up to about 2 GHz it is easy to make from a chassis connector and stiff wire.",
                pattern: "All around (omnidirectional), low towards the horizon, vertically polarised: the best shape for ground stations, aircraft and ships.",
                strengths: "Hears equally in every direction, fits coax directly (unbalanced), 50 Ω with the radials sloping at 45°, easy to build for one exact frequency.",
                weaknesses: "Needs the radials (or a metal roof); narrow, about ±5 %; it hears little straight overhead, so it is a poor satellite antenna.",
            },
            Kind::VDipole => Guide {
                good_for: "Weather satellites at 137 MHz: NOAA APT pictures and Meteor-M LRPT. It also does for other low satellites near 137 MHz.",
                best: (130.0, 150.0),
                best_why: "Built for 137 MHz (130–150 MHz). The same idea works at other frequencies, but it is only worth it for satellites passing overhead.",
                pattern: "Lying flat with 120° between the arms it hears the whole sky, overhead and down to about 20–30° above the horizon. Point the open side of the V north or south so passes run along it.",
                strengths: "Very cheap and quick (two rods on a block), good pictures from horizon to horizon on decent passes.",
                weaknesses: "Linear polarisation against the satellites' circular, so about 3 dB is lost against a QFH or turnstile; weak towards the horizon and for ground stations.",
            },
            Kind::JPole => Guide {
                good_for: "2 m (144–146 MHz) and 70 cm (430–440 MHz) amateur bands, marine VHF, airband, PMR and 433 MHz: a slim, sturdy vertical for a mast top or balcony.",
                best: (50.0, 500.0),
                best_why: "50–500 MHz. Below that it gets tall (3/4 λ is 8 m at 28 MHz); above 500 MHz the gap and the feed tap become a few millimetres and hard to set.",
                pattern: "All around, low towards the horizon, vertically polarised, like a dipole standing up.",
                strengths: "No radials; one piece of copper pipe or 300 Ω ladder line; the whole antenna is at DC ground through the stub (good against static).",
                weaknesses: "Narrow, about ±3 %; the feed tap needs setting for the best match; without a choke the coax radiates and lifts the pattern.",
            },
        }
    }
}

/// How well the centre frequency suits the type: `Ok(text)` inside its best range, `Err(text)` outside.
pub(crate) fn fit(kind: Kind, centre_mhz: f64) -> Result<String, String> {
    let (lo, hi) = kind.guide().best;
    if centre_mhz < lo {
        Err(format!("{centre_mhz:.3} MHz is below where a {} works best ({lo:.0}–{hi:.0} MHz): it gets large. Consider a long wire or a dipole.", kind.name()))
    } else if centre_mhz > hi {
        Err(format!("{centre_mhz:.3} MHz is above where a {} works best ({lo:.0}–{hi:.0} MHz): it gets small and fiddly. Consider a ground plane or a dipole.", kind.name()))
    } else {
        Ok(format!("{centre_mhz:.3} MHz suits a {} ({lo:.0}–{hi:.0} MHz).", kind.name()))
    }
}

/// Element material: name, conductivity σ (S/m), relative permeability µr at RF.
// shortcut: µr of iron and nickel at RF is a rough typical value (it falls with frequency and
// varies with the alloy and its treatment); good enough to show the loss, not for precise lengths.
const MATERIALS: &[(&str, f64, f64)] = &[
    ("Copper", 5.8e7, 1.0),
    ("Aluminium", 3.5e7, 1.0),
    ("Brass", 1.5e7, 1.0),
    ("Stainless steel", 1.4e6, 1.0),
    ("Iron / plain steel", 1.0e7, 100.0),
    ("Nickel", 1.4e7, 50.0),
];

/// Thin PVC insulation slows the wave: a typical length factor (0.95–0.98 by thickness).
const INSULATION: f64 = 0.97;

/// Coax: name, outer diameter (mm), velocity factor, impedance (Ω).
const COAX: &[(&str, f64, f64, f64)] = &[
    ("RG-174", 2.8, 0.66, 50.0),
    ("RG-58", 5.0, 0.66, 50.0),
    ("RG-8X", 6.1, 0.78, 50.0),
    ("RG-6 (TV)", 6.9, 0.82, 75.0),
    ("LMR-400", 10.3, 0.85, 50.0),
];

pub(crate) struct Antenna {
    pub(crate) open: bool,
    pub(crate) lo_mhz: f64,
    pub(crate) hi_mhz: f64,
    /// Element (wire or rod) diameter, mm.
    pub(crate) dia_mm: f64,
    pub(crate) kind: Kind,
    pub(crate) coax: usize,
    /// Coil-choke former (pipe) outer diameter, mm.
    pub(crate) former_mm: f64,
    /// Index into `MATERIALS`.
    pub(crate) material: usize,
    /// Insulated (PVC-jacketed) wire.
    pub(crate) insulated: bool,
    /// Yagi, discone, QFH and dish.
    pub(crate) more: super::antenna_calc::More,
}

impl Default for Antenna {
    fn default() -> Self {
        Self { open: false, lo_mhz: 144.0, hi_mhz: 146.0, dia_mm: 2.0, kind: Kind::Dipole, coax: 1, former_mm: 40.0, material: 0, insulated: false, more: Default::default() }
    }
}

/// Everything the spec and drawing show, in metres unless named otherwise.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Design {
    pub centre_mhz: f64,
    pub lambda: f64,
    /// Thickness (end-effect) factor.
    pub k: f64,
    /// Range as a share of the centre frequency.
    pub span: f64,
    /// Each dipole arm / the radiator.
    pub element: f64,
    /// Ground-plane radials (0 for dipoles).
    pub radial: f64,
    /// J-pole: the quarter-wave stub, the gap between stub and radiator, and the feed tap height
    /// above the shorted base (all 0 for other types). The long element is `3 · element`.
    pub stub: f64,
    pub gap: f64,
    pub tap: f64,
    /// Length factor from the material (skin reactance) and from insulation.
    pub material_factor: f64,
    pub insulation_factor: f64,
    /// Conductor loss at the current maximum (Ω) and the share of power radiated.
    pub loss_ohm: f64,
    pub efficiency: f64,
    pub impedance: &'static str,
    /// SWR on the chosen coax at the low end, the centre and the high end of the range, and the
    /// range (MHz) where it stays at or below 2, if anywhere.
    pub swr: [f64; 3],
    pub swr2: Option<(f64, f64)>,
    pub choke: Choke,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Choke {
    /// Inductance for `CHOKE_OHMS` at the lowest frequency, µH.
    pub l_uh: f64,
    /// Close-wound coax turns on the former, and the coax that takes (m).
    pub turns: u32,
    pub coil_coax: f64,
    /// Quarter-wave sleeve at the centre: free-space length and over a PVC jacket (~0.95).
    pub sleeve: f64,
    /// What to build, best first.
    pub advice: &'static str,
}

/// Thickness factor K for a half-wave element `lambda` long and `d` thick (same unit).
pub(crate) fn k_factor(lambda: f64, d: f64) -> f64 {
    1.0 - 0.2257 / (lambda / d).max(10.0).ln()
}

/// Close-wound turns of coax (outer diameter `od_mm`) on a former (`former_mm`) for `l_uh`:
/// Wheeler, L = r²N² / (9r + 10ℓ) in inches, r to the coax centre, ℓ = N · od.
pub(crate) fn coil_turns(l_uh: f64, former_mm: f64, od_mm: f64) -> u32 {
    let r = (former_mm + od_mm) / 2.0 / 25.4;
    let od = od_mm / 25.4;
    let b = 10.0 * od * l_uh;
    ((b + (b * b + 36.0 * r.powi(3) * l_uh).sqrt()) / (2.0 * r * r)).ceil() as u32
}

/// Loss per metre (Ω/m) of a round conductor `d` m thick at `f_hz`, and the length factor its
/// internal reactance gives for a wavelength `lambda`.
pub(crate) fn skin(f_hz: f64, d: f64, lambda: f64, sigma: f64, mu_r: f64) -> (f64, f64) {
    use std::f64::consts::PI;
    let mu0 = 4e-7 * PI;
    let rs = (PI * f_hz * mu0 * mu_r / sigma).sqrt();
    let r_per_m = rs / (PI * d);
    let x_ext = 2.0 * PI * f_hz * mu0 / (2.0 * PI) * (lambda / d).max(10.0).ln();
    (r_per_m, 1.0 / (1.0 + r_per_m / x_ext).sqrt())
}

impl Antenna {
    pub(crate) fn design(&self) -> Design {
        let (lo, hi) = (self.lo_mhz.min(self.hi_mhz).max(0.1), self.lo_mhz.max(self.hi_mhz).max(0.1));
        let centre_mhz = (lo * hi).sqrt();
        let lambda = C / centre_mhz;
        let dia = self.dia_mm.max(0.1) / 1000.0;
        let k = k_factor(lambda, dia);
        let (_, sigma, mu_r) = MATERIALS[self.material.min(MATERIALS.len() - 1)];
        let (r_per_m, material_factor) = skin(centre_mhz * 1e6, dia, lambda, sigma, mu_r);
        let insulation_factor = if self.insulated { INSULATION } else { 1.0 };
        let element = k * material_factor * insulation_factor * lambda / 4.0;
        let (radial, impedance, rr, radiating) = match self.kind {
            Kind::Dipole => (0.0, "about 73 Ω (fine on 50 or 75 Ω coax for receiving)", 73.0, 2.0 * element),
            // shortcut: radials 5 % longer than the radiator is common practice, not computed.
            Kind::GroundPlane => (element * 1.05, "about 50 Ω with radials at 45°", 50.0, 2.0 * element),
            Kind::VDipole => (0.0, "about 50 Ω at 120°", 50.0, 2.0 * element),
            Kind::JPole => (0.0, "about 50 Ω at the tap (slide it for the best match)", 73.0, 2.0 * element),
        };
        // shortcut: ground-plane radial and J-pole stub losses are left out (radials share the
        // current; the stub's currents largely cancel), so their efficiency is a little optimistic.
        let loss_ohm = r_per_m * radiating / 2.0;
        let (stub, gap, tap) = if self.kind == Kind::JPole {
            // Starting values: gap ≈ λ/50 (25–50 mm on 2 m), tap ≈ λ/40 above the short.
            (element, lambda / 50.0, lambda / 40.0)
        } else {
            (0.0, 0.0, 0.0)
        };
        // Feed resistance and the reactance slope (a monopole has half a dipole's).
        let (r_feed, za) = match self.kind {
            Kind::Dipole => (73.0, dipole_za(2.0 * element, dia)),
            Kind::GroundPlane => (50.0, dipole_za(2.0 * element, dia) / 2.0),
            Kind::VDipole | Kind::JPole => (50.0, dipole_za(2.0 * element, dia)),
        };
        let z0 = COAX[self.coax].3;
        let swr = [lo, centre_mhz, hi].map(|f| swr_at(r_feed, za, z0, f, centre_mhz));
        let swr2 = swr_halfwidth(r_feed, za, z0, 2.0).map(|h| (centre_mhz * (1.0 - h), centre_mhz * (1.0 + h)));
        let od = COAX[self.coax].1;
        let l_uh = CHOKE_OHMS / (2.0 * std::f64::consts::PI * lo); // X = 2πfL, f in MHz → µH
        let turns = coil_turns(l_uh, self.former_mm, od);
        let coil_coax = turns as f64 * std::f64::consts::PI * (self.former_mm + od) / 1000.0;
        let advice = if lo < 30.0 {
            "Coax coil on a pipe (below), or 6–10 turns through a large mix-31 ferrite toroid."
        } else if lo < 300.0 {
            "5–8 clip-on ferrite beads (mix 31 or 43, sized for your coax) at the feedpoint, or the small coax coil below."
        } else {
            "A quarter-wave sleeve over the coax at the feedpoint (below); coils and most ferrites stop working up here."
        };
        Design {
            centre_mhz,
            lambda,
            k,
            span: (hi - lo) / centre_mhz,
            element,
            radial,
            stub,
            gap,
            tap,
            material_factor,
            insulation_factor,
            loss_ohm,
            efficiency: rr / (rr + loss_ohm),
            impedance,
            swr,
            swr2,
            choke: Choke { l_uh, turns, coil_coax, sleeve: lambda / 4.0, advice },
        }
    }

    /// The build spec as Markdown.
    pub(crate) fn spec(&self) -> String {
        let d = self.design();
        let (coax, od, vf, z) = COAX[self.coax];
        let cm = |m: f64| format!("{:.1} cm", m * 100.0);
        let mut s = format!(
            "# {} for {:.3}–{:.3} MHz\n\n{}\n\n## Calculation\n- Centre frequency {:.3} MHz, wavelength λ = {:.3} m\n- Element thickness {:.1} mm: λ/d = {:.0}, thickness factor K = {:.4}\n- {}: length factor {:.4}{}; conductor loss {:.2} Ω, {:.1} % radiated ({:.2} dB)\n- Range is {:.1} % of the centre{}\n- Feed impedance {}\n- {}\n\n## Cut list\n",
            self.kind.name(), self.lo_mhz.min(self.hi_mhz), self.lo_mhz.max(self.hi_mhz), self.kind.about(), d.centre_mhz, d.lambda,
            self.dia_mm, d.lambda * 1000.0 / self.dia_mm, d.k,
            MATERIALS[self.material].0, d.material_factor,
            if self.insulated { format!(", insulated wire × {INSULATION}") } else { String::new() },
            d.loss_ohm, d.efficiency * 100.0, -10.0 * d.efficiency.log10(),
            d.span * 100.0,
            if d.span > 0.2 { ": the ends will be weaker; a discone covers wide ranges better" } else { "" },
            d.impedance,
            swr_text(&d, COAX[self.coax].0),
        );
        let g = self.kind.guide();
        let fits = fit(self.kind, d.centre_mhz).unwrap_or_else(|e| e);
        s = s.replacen(
            "## Calculation",
            &format!("## What it is good for\n- Good for: {}\n- Works best: {}\n- {fits}\n- Pattern: {}\n- Strengths: {}\n- Weaknesses: {}\n\n## Calculation", g.good_for, g.best_why, g.pattern, g.strengths, g.weaknesses),
            1,
        );
        match self.kind {
            Kind::Dipole => s += &format!("- 2 arms of {} each (K·λ/4), measured from the feedpoint; total {}\n", cm(d.element), cm(2.0 * d.element)),
            Kind::GroundPlane => s += &format!("- 1 radiator of {} (K·λ/4)\n- 4 radials of {} (5 % longer), sloping down at 45°\n", cm(d.element), cm(d.radial)),
            Kind::VDipole => s += &format!("- 2 arms of {} each (K·λ/4), opened to 120°, lying flat (horizontal)\n", cm(d.element)),
            Kind::JPole => {
                s += &format!(
                    "- 1 long element of {} (K·3λ/4): its top {} (K·λ/2) radiates\n- 1 stub of {} (K·λ/4) parallel to the bottom of the long element, {} apart (centre to centre), the two shorted together at the base\n- Feed {} above the short: coax centre to the long element, shield to the stub (starting point: slide both clamps together for the best match)\n",
                    cm(3.0 * d.element), cm(2.0 * d.element), cm(d.stub), cm(d.gap), cm(d.tap),
                );
            }
        }
        s += &format!(
            "- Cut each 2–3 % long ({} for an arm/radiator) and trim to tune; keep the feed gap about 1 cm\n\n## Feed line and choke\n- {coax}: {od} mm, velocity factor {vf}, {z:.0} Ω\n- Advice: {}\n- Coil choke: {:.2} µH for {:.0} Ω at {:.3} MHz ➡ {} close-wound turns on a {:.0} mm pipe ({:.2} m of coax)\n- Sleeve choke: a tube λ/4 = {} long over the coax (about {} over a PVC jacket), shorted to the shield at the end away from the antenna\n\n## Steps\n1. Cut the elements to the lengths above (plus the trim margin).\n2. Join the coax centre to one arm/the radiator and the shield to the other arm/the radials.\n3. Fit the choke right at the feedpoint.\n4. Mount it clear of metal and as high as practical.\n5. Trim the ends in small steps while watching a known signal's level.\n\nReceive only: RustSDR does not transmit.\n",
            cm(d.element * 1.03), d.choke.advice, d.choke.l_uh, CHOKE_OHMS, self.lo_mhz.min(self.hi_mhz), d.choke.turns, self.former_mm, d.choke.coil_coax,
            cm(d.choke.sleeve), cm(d.choke.sleeve * 0.95),
        );
        s
    }
}

/// The SWR estimate in words.
fn swr_text(d: &Design, coax: &str) -> String {
    let band = match d.swr2 {
        Some((a, b)) => format!("SWR 2 or less from {a:.2} to {b:.2} MHz"),
        None => "SWR stays above 2 even at resonance".into(),
    };
    format!("SWR on {coax}: {:.2} at the low end, {:.2} at the centre, {:.2} at the high end; {band} (estimate from the element's thickness)", d.swr[0], d.swr[1], d.swr[2])
}

/// Draws the antenna with its dimensions.
fn drawing(ui: &mut egui::Ui, a: &Antenna, d: &Design) {
    let w = ui.available_width().min(560.0);
    let (resp, p) = ui.allocate_painter(vec2(w, 300.0), egui::Sense::hover());
    let r = resp.rect;
    p.rect_filled(r, 0.0, theme::PANEL);
    let wire = Stroke::new(3.0, theme::ACCENT);
    let coax = Stroke::new(4.0, Color32::from_gray(90));
    let dim = Stroke::new(1.0, theme::TEXT_DIM);
    let font = egui::FontId::proportional(13.0);
    let cm = |m: f64| format!("{:.1} cm", m * 100.0);
    let label = |at: egui::Pos2, t: String| {
        p.text(at, egui::Align2::CENTER_CENTER, t, font.clone(), *theme::TEXT);
    };
    let feed = match a.kind {
        Kind::GroundPlane => pos2(r.center().x, r.top() + 150.0),
        Kind::JPole => pos2(r.center().x, r.top() + 196.0),
        _ => pos2(r.center().x, r.top() + 70.0),
    };
    let arm = w * 0.38;
    match a.kind {
        Kind::Dipole => {
            let (l, rr) = (feed - vec2(arm, 0.0), feed + vec2(arm, 0.0));
            p.line_segment([l, feed - vec2(4.0, 0.0)], wire);
            p.line_segment([feed + vec2(4.0, 0.0), rr], wire);
            for (a0, a1) in [(l, feed), (feed, rr)] {
                p.line_segment([a0 - vec2(0.0, 22.0), a1 - vec2(0.0, 22.0)], dim);
                label(pos2((a0.x + a1.x) / 2.0, a0.y - 34.0), cm(d.element));
            }
        }
        Kind::VDipole => {
            let ang = 30f32.to_radians(); // arms 120° apart, each 30° from the horizontal, seen from above
            let l = feed + vec2(-arm * ang.cos() * 0.8, arm * ang.sin() * 0.8);
            let rr = feed + vec2(arm * ang.cos() * 0.8, arm * ang.sin() * 0.8);
            p.line_segment([feed, l], wire);
            p.line_segment([feed, rr], wire);
            label(pos2((feed.x + l.x) / 2.0 - 30.0, (feed.y + l.y) / 2.0 - 4.0), cm(d.element));
            label(pos2((feed.x + rr.x) / 2.0 + 30.0, (feed.y + rr.y) / 2.0 - 4.0), cm(d.element));
            label(feed - vec2(0.0, 36.0), "120° between the arms, seen from above".into());
        }
        Kind::GroundPlane => {
            let top = feed - vec2(0.0, 120.0);
            p.line_segment([top, feed], wire);
            p.line_segment([top + vec2(24.0, 0.0), feed + vec2(24.0, 0.0)], dim);
            label(pos2(feed.x + 62.0, feed.y - 60.0), cm(d.element));
            for s in [-1.0f32, -0.35, 0.35, 1.0] {
                let end = feed + vec2(s * arm * 0.7, arm * 0.7 * 0.45);
                p.line_segment([feed, end], Stroke::new(2.0, theme::ACCENT));
            }
            label(feed + vec2(arm * 0.7, 18.0), format!("4 × {} at 45°", cm(d.radial)));
        }
        Kind::JPole => {
            // Long element on the left, stub on the right, shorted at the base; 60 px per λ/4.
            let (lx, sx, base) = (feed.x - 14.0, feed.x + 14.0, feed.y + 14.0);
            p.line_segment([pos2(lx, base - 180.0), pos2(lx, base)], wire);
            p.line_segment([pos2(sx, base - 60.0), pos2(sx, base)], wire);
            p.line_segment([pos2(lx, base), pos2(sx, base)], wire);
            p.line_segment([pos2(lx, feed.y), pos2(sx, feed.y)], Stroke::new(1.5, theme::WARN));
            p.line_segment([pos2(lx - 22.0, base - 180.0), pos2(lx - 22.0, base - 60.0)], dim);
            p.text(pos2(lx - 30.0, base - 120.0), egui::Align2::RIGHT_CENTER, format!("radiator {}", cm(2.0 * d.element)), font.clone(), *theme::TEXT);
            p.text(pos2(lx - 30.0, base - 30.0), egui::Align2::RIGHT_CENTER, format!("long element {}", cm(3.0 * d.element)), font.clone(), *theme::TEXT);
            p.line_segment([pos2(sx + 22.0, base - 60.0), pos2(sx + 22.0, base)], dim);
            p.text(pos2(sx + 30.0, base - 40.0), egui::Align2::LEFT_CENTER, format!("stub {}, {} apart", cm(d.stub), cm(d.gap)), font.clone(), *theme::TEXT);
            p.text(pos2(sx + 30.0, base - 20.0), egui::Align2::LEFT_CENTER, format!("feed {} above the short", cm(d.tap)), egui::FontId::proportional(11.0), *theme::TEXT_DIM);
        }
    }
    // Feed: coax down to the choke.
    let choke_top = feed + vec2(0.0, match a.kind {
        Kind::GroundPlane => 95.0,
        Kind::JPole => 40.0,
        _ => 70.0,
    });
    p.line_segment([feed, pos2(feed.x, r.bottom() - 16.0)], coax);
    p.circle_filled(feed, 5.0, theme::WARN);
    let chk = egui::Rect::from_center_size(choke_top + vec2(0.0, 18.0), vec2(34.0, 36.0));
    p.rect_stroke(chk, 0.0, Stroke::new(2.0, theme::WARN), egui::StrokeKind::Middle);
    let what = if d.centre_mhz >= 300.0 { "sleeve".to_string() } else if d.centre_mhz >= 30.0 { "ferrite beads".to_string() } else { format!("{} turns", d.choke.turns) };
    p.text(chk.right_center() + vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, format!("choke: {what}"), font.clone(), *theme::WARN);
    if a.kind != Kind::JPole {
        p.text(feed + vec2(-10.0, -6.0), egui::Align2::RIGHT_BOTTOM, "feedpoint", egui::FontId::proportional(11.0), *theme::TEXT_DIM);
    }
    p.text(pos2(feed.x - 10.0, r.bottom() - 8.0), egui::Align2::RIGHT_BOTTOM, format!("{} to the radio", COAX[a.coax].0), egui::FontId::proportional(11.0), *theme::TEXT_DIM);
}

impl App {
    pub(crate) fn antenna_frame(&mut self, ctx: &egui::Context) {
        if !self.antenna.open {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "antenna", "📐  Antenna", &mut open, [760.0, 760.0], |app, ui| app.antenna_body(ui));
        if !open {
            self.antenna.open = false;
        }
    }

    fn antenna_body(&mut self, ui: &mut egui::Ui) {
        let tuned = self.selected_channel().map(|c| self.rig.center_hz + c.offset_hz);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let a = &mut self.antenna;
            theme::page(ui, "Antenna calculator", "Pick what you want to hear and an antenna: get the lengths to cut.", "Type the frequencies you want to hear and the thickness of your wire or rod; the lengths, choke and build spec update as you type. Material, coax and choke settings are under More.");
            if theme::fold(ui, "1  What do you want to hear?", "") {
            ui.horizontal_wrapped(|ui| {
                ui.label("From");
                ui.add(egui::DragValue::new(&mut a.lo_mhz).range(0.1..=6000.0).speed(0.1).suffix(" MHz").max_decimals(3));
                ui.label("to");
                ui.add(egui::DragValue::new(&mut a.hi_mhz).range(0.1..=6000.0).speed(0.1).suffix(" MHz").max_decimals(3));
                if let Some(hz) = tuned
                    && ui.button("Use the tuned frequency").on_hover_text("Design for the selected receiver's frequency (±0.5 %).").clicked()
                {
                    let f = hz / 1e6;
                    (a.lo_mhz, a.hi_mhz) = (f / 1.005, f * 1.005); // centred (geometric mean) on f
                }
                ui.add_space(12.0);
                ui.label("Wire or rod");
                ui.add(egui::DragValue::new(&mut a.dia_mm).range(0.1..=50.0).speed(0.05).suffix(" mm").max_decimals(2))
                    .on_hover_text("Diameter of the wire, rod or tube. Thicker elements are cut a little shorter and cover a wider range.");
                ui.checkbox(&mut a.insulated, "Insulated wire")
                    .on_hover_text("A plastic jacket slows the wave: cut about 3 % shorter (0.95–0.98 depending on the jacket).");
            });
            theme::more(ui, "build settings: material, coax and choke", |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Material");
                    egui::ComboBox::from_id_salt("ant-material").selected_text(MATERIALS[a.material].0).show_ui(ui, |ui| {
                        for (i, m) in MATERIALS.iter().enumerate() {
                            ui.selectable_value(&mut a.material, i, m.0);
                        }
                    })
                    .response
                    .on_hover_text("The metal barely changes the length; it changes how much is lost as heat. Iron and nickel are magnetic, so RF crowds into a much thinner skin and loses far more.");
                    ui.label("Coax");
                    egui::ComboBox::from_id_salt("ant-coax").selected_text(COAX[a.coax].0).show_ui(ui, |ui| {
                        for (i, c) in COAX.iter().enumerate() {
                            ui.selectable_value(&mut a.coax, i, c.0);
                        }
                    });
                    ui.label("Choke pipe");
                    ui.add(egui::DragValue::new(&mut a.former_mm).range(10.0..=200.0).speed(1.0).suffix(" mm"))
                        .on_hover_text("Outer diameter of the pipe the coax is wound on for a coil choke.");
                });
            });
            }
            let which = theme::fold(ui, "2  Which antenna?", "");
            if which {
            ui.horizontal_wrapped(|ui| {
                for k in Kind::ALL {
                    if ui.selectable_label(a.more.calc.is_none() && a.kind == k, k.name()).clicked() {
                        (a.kind, a.more.calc) = (k, None);
                    }
                }
                for (c, name) in super::antenna_calc::CALCS {
                    let mut r = ui.selectable_label(a.more.calc == Some(c), name);
                    if c == super::antenna_calc::Calc::Helix {
                        r = r.on_hover_text(super::antenna_calc::HELIX_USES);
                    }
                    if r.clicked() {
                        a.more.calc = Some(c);
                    }
                }
            });
            }
            let d = a.design();
            if a.more.calc.is_some() {
                let (lo, hi) = (a.lo_mhz.min(a.hi_mhz).max(0.1), a.lo_mhz.max(a.hi_mhz).max(0.1));
                super::antenna_calc::more_ui(ui, &mut a.more, lo, hi, d.centre_mhz, a.dia_mm, 2.0 * d.element);
                return;
            }
            let g = a.kind.guide();
            if which {
            ui.label(RichText::new(a.kind.about()).small().color(theme::TEXT_DIM)).on_hover_text(format!("Good for: {}", g.good_for));
            match fit(a.kind, d.centre_mhz) {
                Ok(t) => ui.label(RichText::new(format!("✔ {t}")).color(theme::GOOD)),
                Err(t) => ui.label(RichText::new(format!("⚠ {t}")).color(theme::WARN)),
            };
            }

            let row = |ui: &mut egui::Ui, k: &str, v: String| {
                ui.label(RichText::new(k).color(theme::TEXT_DIM));
                ui.label(v);
                ui.end_row();
            };
            if theme::fold(ui, "3  What to cut", "") {
            drawing(ui, a, &d);
            ui.add_space(6.0);
            egui::Grid::new("ant-calc").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                if a.kind == Kind::JPole {
                    row(ui, "Long element", format!("{:.1} cm, of which the top {:.1} cm radiates", d.element * 300.0, d.element * 200.0));
                    row(ui, "Stub", format!("{:.1} cm, {:.1} cm from the long element (centre to centre)", d.stub * 100.0, d.gap * 100.0));
                    row(ui, "Feed tap", format!("{:.1} cm above the shorted base (slide to tune)", d.tap * 100.0));
                } else {
                    let what = if a.kind == Kind::GroundPlane { "Radiator" } else { "Each arm" };
                    row(ui, what, format!("{:.1} cm  (cut {:.1} cm, then trim)", d.element * 100.0, d.element * 103.0));
                }
                if d.radial > 0.0 {
                    row(ui, "Radials", format!("4 × {:.1} cm at 45°", d.radial * 100.0));
                }
                row(ui, "Feed impedance", d.impedance.to_string());
                row(ui, "SWR and bandwidth", swr_text(&d, COAX[a.coax].0));
                row(ui, "Choke", d.choke.advice.to_string());
            });
            if d.span > 0.2 {
                ui.label(RichText::new("This range is wide for one resonant antenna: the ends will be weaker. A discone suits wide ranges.").small().color(theme::WARN));
            }
            }
            ui.add_space(6.0);
            let spec = a.spec();
            ui.horizontal(|ui| {
                if ui.button("📋  Copy build spec").on_hover_text("Copy the build spec (Markdown) to paste anywhere.").clicked() {
                    ui.ctx().copy_text(spec.clone());
                }
                if ui.button("💾  Save build spec…").clicked() {
                    self.save_as(&format!("antenna-{:.0}MHz.md", d.centre_mhz), spec.as_bytes());
                }
                if ui.button("📉  Measure it with an analyser").on_hover_text("Open the Antenna analyser on this range: SWR, impedance and resonance with a NanoVNA").clicked() {
                    let pad = (self.antenna.hi_mhz - self.antenna.lo_mhz).abs().max(d.centre_mhz * 0.02);
                    let v = &mut self.vna;
                    (v.start_mhz, v.stop_mhz) = ((self.antenna.lo_mhz.min(self.antenna.hi_mhz) - pad).max(0.05), self.antenna.lo_mhz.max(self.antenna.hi_mhz) + pad);
                    self.go_to("vna");
                }
            });
            let a = &self.antenna;
            theme::more(ui, "details: what it is good for, losses, chokes and the build spec", |ui| {
                if theme::fold(ui, "What it is good for", "") {
                egui::Grid::new("ant-guide").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                    for (k, v) in [("Good for", g.good_for), ("Works best", g.best_why), ("Pattern", g.pattern), ("Strengths", g.strengths), ("Weaknesses", g.weaknesses)] {
                        ui.label(RichText::new(k).color(theme::TEXT_DIM));
                        ui.add(egui::Label::new(v).wrap());
                        ui.end_row();
                    }
                });
                }
                if !theme::fold(ui, "Details", "") {
                    return;
                }
                egui::Grid::new("ant-detail").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                    row(ui, "Centre", format!("{:.3} MHz · λ = {:.3} m", d.centre_mhz, d.lambda));
                    row(ui, "Thickness factor K", format!("{:.4}  (λ/d = {:.0})", d.k, d.lambda * 1000.0 / a.dia_mm));
                    row(
                        ui,
                        "Material",
                        format!(
                            "{} · length factor {:.4}{} · loss {:.2} Ω · {:.1} % radiated ({:.2} dB)",
                            MATERIALS[a.material].0, d.material_factor,
                            if a.insulated { format!(" · insulation × {INSULATION}") } else { String::new() },
                            d.loss_ohm, d.efficiency * 100.0, -10.0 * d.efficiency.log10()
                        ),
                    );
                    row(ui, "Coil choke", format!("{} turns on a {:.0} mm pipe · {:.2} µH · {:.2} m of coax", d.choke.turns, a.former_mm, d.choke.l_uh, d.choke.coil_coax));
                    row(ui, "Sleeve choke", format!("{:.1} cm (≈ {:.1} cm over a PVC jacket)", d.choke.sleeve * 100.0, d.choke.sleeve * 95.0));
                });
                ui.add_space(4.0);
                ui.collapsing("Build spec", |ui| {
                    ui.add(egui::Label::new(RichText::new(a.spec()).monospace().size(12.0)).wrap());
                });
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thickness_factor_follows_the_chart() {
        assert!((k_factor(100.0, 1.0) - 0.951).abs() < 0.005);
        assert!((k_factor(100_000.0, 1.0) - 0.980).abs() < 0.005);
    }

    #[test]
    fn known_designs() {
        // 2 m dipole of 2 mm wire (λ/d ≈ 1000, K ≈ 0.967): arms about 50 cm. The "468/f" HF rule
        // (K = 0.95) would give 49 cm; thin VHF elements are a little longer.
        let a = Antenna::default();
        let d = a.design();
        assert!((d.element - 0.50).abs() < 0.005, "{d:?}");
        // The classic 137 MHz V-dipole is about 53 cm per arm.
        let v = Antenna { lo_mhz: 137.0, hi_mhz: 138.0, dia_mm: 3.0, kind: Kind::VDipole, ..Default::default() };
        assert!((v.design().element - 0.53).abs() < 0.01);
        // 1090 MHz ground plane: radiator about 6.6 cm; above 300 MHz the advice is a sleeve.
        let g = Antenna { lo_mhz: 1090.0, hi_mhz: 1090.0, dia_mm: 1.5, kind: Kind::GroundPlane, ..Default::default() };
        let d = g.design();
        assert!((d.element - 0.066).abs() < 0.003 && d.radial > d.element && d.choke.advice.contains("sleeve"));
        assert!(g.spec().contains("4 radials"));
    }

    #[test]
    fn material_and_insulation() {
        let at = |material, insulated| Antenna { material, insulated, ..Default::default() }.design();
        let (cu, al, fe) = (at(0, false), at(1, false), at(4, false));
        // Copper on 2 m: almost lossless and practically no length change.
        assert!(cu.efficiency > 0.995 && cu.material_factor > 0.999, "{cu:?}");
        // Aluminium a little more loss; iron far more, and a few tenths of a percent shorter.
        assert!(al.loss_ohm > cu.loss_ohm && fe.loss_ohm > 10.0 * cu.loss_ohm);
        assert!(fe.efficiency < 0.97 && fe.material_factor < 0.998 && fe.material_factor > 0.98, "{fe:?}");
        // Insulation: 3 % shorter.
        assert!((at(0, true).element / cu.element - INSULATION).abs() < 1e-9);
        // Skin loss per metre: copper 2 mm at 145 MHz ≈ 0.5 Ω/m.
        let (r, _) = skin(145e6, 0.002, 2.07, 5.8e7, 1.0);
        assert!((r - 0.5).abs() < 0.03, "{r}");
    }

    #[test]
    fn j_pole_for_two_metres() {
        // 2 m J-pole of 6 mm tube: long element ≈ 1.49 m, stub ≈ 0.50 m (published 2 m designs:
        // 1.47–1.49 m and 48–50 cm), gap ≈ 4 cm, tap ≈ 5 cm.
        let j = Antenna { kind: Kind::JPole, dia_mm: 6.0, ..Default::default() };
        let d = j.design();
        assert!((3.0 * d.element - 1.49).abs() < 0.02, "{d:?}");
        assert!((d.stub - 0.497).abs() < 0.01 && (d.gap - 0.041).abs() < 0.002 && (d.tap - 0.052).abs() < 0.002);
        assert!(j.spec().contains("1 stub of"));
    }

    #[test]
    fn guide_and_fit() {
        assert!(fit(Kind::JPole, 145.0).is_ok());
        assert!(fit(Kind::JPole, 7.0).unwrap_err().contains("below"));
        assert!(fit(Kind::VDipole, 1090.0).unwrap_err().contains("above"));
        assert!(fit(Kind::GroundPlane, 1090.0).is_ok());
        let spec = Antenna { kind: Kind::VDipole, lo_mhz: 137.0, hi_mhz: 138.0, ..Default::default() }.spec();
        assert!(spec.contains("## What it is good for") && spec.contains("NOAA") && spec.contains("suits a V-dipole"));
    }

    #[test]
    fn coil_choke_turns() {
        // 7 MHz: 500 Ω needs 11.4 µH; RG-58 on a 110 mm pipe takes about 8–9 turns.
        let l = CHOKE_OHMS / (2.0 * std::f64::consts::PI * 7.0);
        assert!((l - 11.37).abs() < 0.05);
        let n = coil_turns(l, 110.0, 5.0);
        assert!((7..=10).contains(&n), "{n}");
        // Check by putting N back into Wheeler.
        let (r, len) = ((115.0 / 2.0) / 25.4, n as f64 * 5.0 / 25.4);
        assert!(r * r * (n * n) as f64 / (9.0 * r + 10.0 * len) >= l);
    }
}
