//! "What is this antenna for?": one wide sweep read out in plain words: where it is tuned, how
//! well, which common bands that covers, and what kind of antenna the pattern suggests.

use crate::{Point, Span, rf};
use serde::Serialize;

/// SWR at or below this counts as tuned: three quarters of the power goes into the antenna.
const USABLE: f64 = 3.0;
/// SWR at or below this is good: nine tenths of the power goes in.
const GOOD: f64 = 2.0;

/// Common uses an antenna is made for, by frequency (Hz).
const USES: &[(&str, f64, f64)] = &[
    ("long-wave broadcast radio", 148.5e3, 283.5e3),
    ("medium-wave (AM) broadcast radio", 526.5e3, 1606.5e3),
    ("the 160 m amateur band", 1.81e6, 2.0e6),
    ("the 80 m amateur band", 3.5e6, 4.0e6),
    ("the 40 m amateur band", 7.0e6, 7.3e6),
    ("the 30 m amateur band", 10.1e6, 10.15e6),
    ("the 20 m amateur band", 14.0e6, 14.35e6),
    ("the 17 m amateur band", 18.068e6, 18.168e6),
    ("the 15 m amateur band", 21.0e6, 21.45e6),
    ("the 12 m amateur band", 24.89e6, 24.99e6),
    ("CB radio (27 MHz)", 26.965e6, 27.405e6),
    ("the 10 m amateur band", 28.0e6, 29.7e6),
    ("the 6 m amateur band", 50.0e6, 54.0e6),
    ("the 4 m amateur band", 70.0e6, 70.5e6),
    ("FM broadcast radio", 87.5e6, 108.0e6),
    ("aircraft radio (airband)", 118.0e6, 137.0e6),
    ("weather satellites (137 MHz)", 137.0e6, 138.0e6),
    ("the 2 m amateur band", 144.0e6, 148.0e6),
    ("marine VHF radio", 156.0e6, 162.6e6),
    ("DAB digital radio", 174.0e6, 240.0e6),
    ("the 70 cm amateur band", 420.0e6, 450.0e6),
    ("433 MHz devices (weather stations, remotes, sensors)", 433.05e6, 434.79e6),
    ("PMR446 walkie-talkies", 446.0e6, 446.2e6),
    ("digital TV (UHF)", 470.0e6, 694.0e6),
    ("4G mobile (800 MHz)", 791.0e6, 862.0e6),
    ("868 MHz devices (smart home, meters, LoRa)", 863.0e6, 870.0e6),
    ("915 MHz devices (Americas: meters, LoRa)", 902.0e6, 928.0e6),
    ("2G/4G mobile (900 MHz)", 880.0e6, 960.0e6),
    ("ADS-B aircraft tracking (1090 MHz)", 1089.0e6, 1091.0e6),
    ("the 23 cm amateur band", 1240.0e6, 1300.0e6),
];

/// The sweeps one analysis takes, from 50 kHz up to `max_hz`: finer steps where antennas are
/// narrower (shortwave), coarser above.
pub fn plan(max_hz: u64) -> Vec<Span> {
    let mut v = vec![Span { start_hz: 50_000, stop_hz: 30_000_000, points: 601 }];
    if max_hz > 30_000_000 {
        let top = max_hz.min(300_000_000);
        v.push(Span { start_hz: 30_000_000, stop_hz: top, points: ((top - 30_000_000) / 500_000 + 1) as usize });
    }
    if max_hz > 300_000_000 {
        v.push(Span { start_hz: 300_000_000, stop_hz: max_hz, points: ((max_hz - 300_000_000) / 2_000_000 + 1) as usize });
    }
    v
}

/// The highest frequency an analyser measures, from its `about` line: the -H4 and NanoVNA-X reach
/// 1.5 GHz, a -H (and anything unknown) 900 MHz.
pub fn max_hz(about: &str) -> u64 {
    let a = about.to_ascii_uppercase().replace([' ', '-'], "");
    if a.contains("NANOVNAH4") || a.contains("NANOVNAX") { 1_500_000_000 } else { 900_000_000 }
}

/// One frequency range the antenna is tuned to.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Dip {
    pub best_hz: f64,
    pub swr: f64,
    /// Where the SWR stays at or below 3.
    pub usable: (f64, f64),
    /// Where it stays at or below 2, when it gets that low.
    pub good: Option<(f64, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Tuned nowhere in the sweep.
    Untuned,
    SingleBand,
    /// Tuned at a frequency and near its odd (or all) multiples: a plain wire or whip.
    Harmonics,
    MultiBand,
    /// One range wider than 40 % of its centre.
    Wideband,
    /// Best in the top tenth of the sweep and still usable at its end: tuned near or above what the analyser reaches.
    AboveRange,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub from_hz: f64,
    pub to_hz: f64,
    pub dips: Vec<Dip>,
    pub kind: Kind,
    /// A clearly tuned antenna whose SWR also stays low from here to the top of the sweep: the
    /// cable's loss hiding the antenna at high frequencies, not a tuned range.
    pub lossy_above: Option<f64>,
    /// Impedance at the lowest frequency, when it is nearly a short circuit (ohms).
    pub dc_short_ohms: Option<f64>,
    /// The headline, then one paragraph per range, then a note.
    pub text: Vec<String>,
}

/// Reads a wide sweep (any order, any spacing; several spans may be joined).
pub fn analyse(points: &[Point]) -> Report {
    let mut p = points.to_vec();
    p.sort_by(|a, b| a.hz.total_cmp(&b.hz));
    p.dedup_by(|a, b| a.hz == b.hz);
    let (from_hz, to_hz) = (p.first().map_or(0.0, |x| x.hz), p.last().map_or(0.0, |x| x.hz));
    let mut dips = dips(&p);
    let wide = |d: &Dip| d.usable.1 - d.usable.0 > 0.4 * d.best_hz;
    let mut lossy_above = None;
    if dips.iter().any(|d| !wide(d)) && dips.last().is_some_and(|d| wide(d) && d.usable.1 >= to_hz) {
        lossy_above = dips.pop().map(|d| d.usable.0);
    }
    let kind = kind(&dips, to_hz);
    let mut text = words(&dips, kind, from_hz, to_hz);
    let dc_short_ohms = p.first().map(|x| rf::z(x.s11).norm()).filter(|z| *z < 10.0);
    if let Some(z) = dc_short_ohms {
        let at = text.len() - 1;
        text.insert(at, format!("At {} it is nearly a short circuit ({z:.1} Ω): the antenna is DC-grounded (a folded, loop or grounded design, or one with a coil across its feed), or the cable is shorted.", freq(from_hz)));
    }
    if let Some(f) = lossy_above {
        let at = text.len() - 1;
        text.insert(at, format!("Above {} the SWR stays low all the way up: that is the cable's loss hiding the antenna there (it swallows the reflection), not a tuned range. A shorter or better cable shows the antenna as it is.", freq(f)));
    }
    Report { from_hz, to_hz, dips, kind, lossy_above, dc_short_ohms, text }
}

fn dips(p: &[Point]) -> Vec<Dip> {
    // Runs of points at or below SWR 3, as (first, past-the-end) indices.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (i, x) in p.iter().enumerate() {
        if rf::swr(x.s11) > USABLE {
            continue;
        }
        match runs.last_mut() {
            // A gap under 3 % of the frequency is noise around the limit: one range.
            Some(r) if p[i].hz - p[r.1 - 1].hz < 0.03 * p[i].hz => r.1 = i + 1,
            _ => runs.push((i, i + 1)),
        }
    }
    runs.into_iter()
        .map(|(a, b)| {
            // The run with one point either side, so its edges are interpolated to SWR 3.
            let run = &p[a.saturating_sub(1)..(b + 1).min(p.len())];
            let best = rf::min_swr(run).map_or(p[a], |k| run[k]);
            let usable = rf::swr_band(run, USABLE).filter(|u| u.1 - u.0 >= p[b - 1].hz - p[a].hz).unwrap_or((p[a].hz, p[b - 1].hz));
            Dip { best_hz: best.hz, swr: rf::swr(best.s11), usable, good: rf::swr_band(run, GOOD) }
        })
        .collect()
}

fn kind(d: &[Dip], to_hz: f64) -> Kind {
    let Some(first) = d.first() else { return Kind::Untuned };
    if d.last().is_some_and(|x| x.best_hz >= 0.9 * to_hz && x.usable.1 >= to_hz) {
        return Kind::AboveRange;
    }
    if d.iter().any(|x| (x.usable.1 - x.usable.0) > 0.4 * x.best_hz) {
        return Kind::Wideband;
    }
    if d.len() == 1 {
        return Kind::SingleBand;
    }
    let f0 = first.best_hz;
    let multiple = |x: &Dip| {
        let n = (x.best_hz / f0).round();
        n >= 2.0 && (x.best_hz / (n * f0) - 1.0).abs() < 0.05
    };
    if d[1..].iter().all(multiple) { Kind::Harmonics } else { Kind::MultiBand }
}

/// Frequency in words: "472 kHz", "7.05 MHz", "28.4 MHz", "145 MHz", "1.09 GHz".
pub fn freq(hz: f64) -> String {
    let m = hz / 1e6;
    match m {
        m if m < 1.0 => format!("{:.0} kHz", hz / 1e3),
        m if m < 10.0 => format!("{m:.2} MHz"),
        m if m < 100.0 => format!("{m:.1} MHz"),
        m if m < 1000.0 => format!("{m:.0} MHz"),
        m => format!("{:.2} GHz", m / 1000.0),
    }
}

fn range(r: (f64, f64)) -> String {
    format!("{} to {}", freq(r.0), freq(r.1))
}

fn length(m: f64) -> String {
    if m < 1.0 { format!("{:.0} cm", m * 100.0) } else { format!("{m:.1} m") }
}

/// The common uses a range covers: all of them first, then those it covers part of.
fn uses(r: (f64, f64)) -> Vec<String> {
    let mut all: Vec<String> = USES.iter().filter(|u| u.1 >= r.0 && u.2 <= r.1).map(|u| u.0.to_string()).collect();
    all.extend(USES.iter().filter(|u| u.1 < r.1 && u.2 > r.0 && !(u.1 >= r.0 && u.2 <= r.1)).map(|u| format!("part of {}", u.0)));
    all.truncate(5);
    all
}

fn list(v: &[String]) -> String {
    match v {
        [] => String::new(),
        [a] => a.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn words(d: &[Dip], kind: Kind, from: f64, to: f64) -> Vec<String> {
    let all = format!("{} to {}", freq(from), freq(to));
    let mut t = vec![match kind {
        Kind::Untuned => format!("This antenna is not tuned anywhere from {all}: little of a transmitter's power would go into it in that range."),
        Kind::SingleBand => format!("A single-band antenna, tuned to {}.", freq(d[0].best_hz)),
        Kind::Harmonics => format!(
            "Tuned to {} and near multiples of it ({}): a plain wire or whip, which works like that, or an antenna made for both.",
            freq(d[0].best_hz),
            list(&d[1..].iter().map(|x| freq(x.best_hz)).collect::<Vec<_>>())
        ),
        Kind::MultiBand => format!("A multi-band antenna, tuned to {} ranges: {}.", d.len(), list(&d.iter().map(|x| freq(x.best_hz)).collect::<Vec<_>>())),
        Kind::AboveRange => {
            let x = d.last().unwrap();
            let above: Vec<String> = [("ADS-B aircraft tracking (1090 MHz)", 1.09e9), ("GPS and other satellite navigation (1.575 GHz)", 1.575e9), ("mobile phones (1.7–2.7 GHz)", 1.7e9), ("Wi-Fi and Bluetooth (2.4 GHz)", 2.4e9)]
                .iter()
                .filter(|u| u.1 > to)
                .map(|u| u.0.to_string())
                .collect();
            format!(
                "Tuned near or above {}, the top of what this analyser measures: it is best close to the top (SWR {:.1} at {}) and still good at the edge, so its real band may lie higher. Antennas made for up there include {}.",
                freq(to),
                x.swr,
                freq(x.best_hz),
                list(&above)
            )
        }
        Kind::Wideband => {
            let w = d.iter().max_by(|a, b| (a.usable.1 - a.usable.0).total_cmp(&(b.usable.1 - b.usable.0))).unwrap();
            format!("A wideband antenna: usable from {}. (A long or lossy cable, or an attenuator, can look like this too.)", range(w.usable))
        }
    }];
    if kind == Kind::Untuned {
        t.push(format!(
            "It may be made for frequencies above {} (Wi-Fi, GPS, 5G), be an active (powered) antenna that needs its power to work, or its cable or plug may be broken.",
            freq(to)
        ));
    }
    for x in d {
        let quality = match x.swr {
            s if s <= 1.5 => "excellent",
            s if s <= GOOD => "good",
            _ => "fair",
        };
        let power = 100.0 * (1.0 - ((x.swr - 1.0) / (x.swr + 1.0)).powi(2));
        let mut s = format!("Best at {}: {quality} (SWR {:.1}, {power:.0} % of the power goes into the antenna). ", freq(x.best_hz), x.swr);
        s += &match x.good {
            Some(g) => format!("Good from {}, usable from {}. ", range(g), range(x.usable)),
            None => format!("Usable from {}. ", range(x.usable)),
        };
        let u = uses(x.usable);
        s += &if u.is_empty() { "No common band falls in this range.".to_string() } else { format!("That covers {}.", list(&u)) };
        t.push(s);
    }
    if let Some(x) = d.first().filter(|_| !matches!(kind, Kind::Wideband | Kind::AboveRange)) {
        // Physical lengths are a little shorter than the free-space wavelength: 95 %.
        let quarter = 0.95 * 299.792_458 / (x.best_hz / 1e6) / 4.0;
        t.push(format!(
            "For {} a quarter-wave whip is about {} long and a half-wave dipole about {} end to end; an antenna of about that size has this as its main band.",
            freq(x.best_hz),
            length(quarter),
            length(2.0 * quarter)
        ));
    }
    t.push("For listening, an antenna still picks up signals outside its tuned ranges, only weaker. For transmitting, stay where it is good.".into());
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::C64;

    /// A sweep where `swr(hz)` gives the SWR (a resistive load, so the reflection is real).
    fn sweep(from: f64, to: f64, n: usize, swr: impl Fn(f64) -> f64) -> Vec<Point> {
        (0..n)
            .map(|i| {
                let hz = from + (to - from) * i as f64 / (n - 1) as f64;
                let s = swr(hz);
                Point { hz, s11: C64::new((s - 1.0) / (s + 1.0), 0.0), s21: None }
            })
            .collect()
    }

    /// A dip to `min` at `f0`, rising by `slope` per relative step off it.
    fn dip(hz: f64, f0: f64, min: f64, slope: f64) -> f64 {
        min + slope * (hz / f0 - 1.0).abs()
    }

    #[test]
    fn a_2m_whip_is_a_single_band_antenna_for_2m() {
        let p = sweep(30e6, 300e6, 541, |hz| dip(hz, 145e6, 1.2, 40.0).min(20.0));
        let r = analyse(&p);
        assert_eq!(r.kind, Kind::SingleBand);
        assert_eq!(r.dips.len(), 1);
        assert!((r.dips[0].best_hz - 145e6).abs() < 1e6);
        let (lo, hi) = r.dips[0].usable;
        assert!((lo - 138.475e6).abs() < 0.5e6 && (hi - 151.525e6).abs() < 0.5e6, "{lo} {hi}");
        let all = r.text.join(" ");
        assert!(all.contains("single-band") && all.contains("the 2 m amateur band") && all.contains("excellent"), "{all}");
        assert!(all.contains("49 cm"), "a quarter wave at 145 MHz: {all}");
    }

    #[test]
    fn a_wire_with_odd_harmonics_is_named_a_wire() {
        let p = sweep(1e6, 30e6, 601, |hz| [7.1e6, 21.3e6].iter().map(|&f| dip(hz, f, 1.4, 60.0)).fold(20.0, f64::min));
        let r = analyse(&p);
        assert_eq!(r.kind, Kind::Harmonics, "{:?}", r.dips);
        assert!(r.text[0].contains("plain wire") && r.text[0].contains("21.3 MHz"), "{}", r.text[0]);
        assert!(r.text.join(" ").contains("the 40 m amateur band"));
    }

    #[test]
    fn two_unrelated_bands_are_a_dual_band_antenna() {
        let p = sweep(100e6, 900e6, 401, |hz| [145e6, 435e6 * 1.07].iter().map(|&f| dip(hz, f, 1.5, 50.0)).fold(20.0, f64::min));
        assert_eq!(analyse(&p).kind, Kind::MultiBand);
    }

    #[test]
    fn a_discone_is_wideband_and_nothing_is_untuned() {
        let wide = analyse(&sweep(30e6, 1500e6, 601, |hz| if hz > 100e6 { 1.8 } else { 6.0 }));
        assert_eq!(wide.kind, Kind::Wideband);
        assert!(wide.text[0].contains("100 MHz to 1.50 GHz"), "{}", wide.text[0]);
        let none = analyse(&sweep(50e3, 900e6, 601, |_| 15.0));
        assert_eq!((none.kind, none.dips.len()), (Kind::Untuned, 0));
        assert!(none.text[1].contains("active"));
    }

    #[test]
    fn a_lossy_cable_at_the_top_is_not_called_a_wideband_antenna() {
        let p = sweep(50e3, 900e6, 1201, |hz| if hz > 400e6 { 2.5 } else { dip(hz, 14.2e6, 1.2, 40.0).min(20.0) });
        let r = analyse(&p);
        assert_eq!((r.kind, r.dips.len()), (Kind::SingleBand, 1), "{:?}", r.dips);
        assert!(r.lossy_above.is_some_and(|f| (f - 400e6).abs() < 2e6));
        assert!(r.text.join(" ").contains("cable's loss"));
    }

    /// As measured on a grounded antenna: 3.5 Ω at the bottom, the SWR falling all the way to 1.5 GHz.
    #[test]
    fn tuned_above_the_top_and_dc_grounded() {
        let mut p = sweep(50e3, 1500e6, 1201, |hz| if hz > 1400e6 { 1.4 } else { 14.5 - 13.0 * hz / 1400e6 });
        p[0].s11 = rf::gamma(C64::new(3.5, 0.0));
        let r = analyse(&p);
        assert_eq!(r.kind, Kind::AboveRange, "{:?}", r.dips);
        assert!(r.text[0].contains("GPS") && r.text[0].contains("1.50 GHz"), "{}", r.text[0]);
        assert!(r.dc_short_ohms.is_some_and(|z| (z - 3.5).abs() < 0.1));
        assert!(r.text.join(" ").contains("DC-grounded"));
    }

    /// Noise around SWR 3 where the SWR drifts across it is one range, not several.
    #[test]
    fn noise_at_the_limit_is_one_range() {
        let p = sweep(300e6, 1500e6, 601, |hz| 4.0 - 2.6 * (hz - 300e6) / 1200e6 + if (hz / 2e6) as i64 % 2 == 0 { 0.05 } else { -0.05 });
        let r = analyse(&p);
        assert_eq!(r.dips.len(), 1, "{:?}", r.dips);
        assert_eq!(r.kind, Kind::AboveRange);
    }

    #[test]
    fn the_plan_covers_the_analyser() {
        let p = plan(1_500_000_000);
        assert_eq!((p[0].start_hz, p.last().unwrap().stop_hz), (50_000, 1_500_000_000));
        assert_eq!(p[2].points, 601);
        assert_eq!(plan(900_000_000).last().unwrap().stop_hz, 900_000_000);
        assert_eq!(max_hz("NanoVNA-H 4, firmware 1.2.52"), 1_500_000_000);
        assert_eq!(max_hz("NanoVNA-H, firmware 1.2.52"), 900_000_000);
        assert_eq!((freq(472e3), freq(7.05e6), freq(145.2e6), freq(1.09e9)), ("472 kHz".into(), "7.05 MHz".into(), "145 MHz".into(), "1.09 GHz".into()));
    }
}
