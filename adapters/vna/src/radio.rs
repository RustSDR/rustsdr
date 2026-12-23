//! The radio itself as the antenna analyser, without a NanoVNA: a wideband noise source into a
//! return-loss bridge, the antenna on the bridge's DUT port, its reflected port into the SDR.
//!
//! - **Scalar** (one radio): the reflected noise power per frequency, against the power with an
//!   OPEN or a SHORT on the port (|Γ| = 1), gives |Γ|. A 50 Ω LOAD shows the bridge's own leak
//!   (its directivity), the floor below which nothing can be read; the noise source switched off
//!   shows the radio's own noise, which is taken off in linear power.
//! - **Vector** (two coherent receivers on the bridge's forward and reflected ports): the
//!   cross-spectrum per bin (sdr-dev-coherent's `transfer`) gives complex Γ up to the bridge's
//!   error terms, which [`crate::rf::Sol`] corrects.
//!
//! The app never transmits for this: the noise source is a separate part the user switches on.

use super::{C64, Point, Span, rf};
use serde::{Deserialize, Serialize};

/// Below this OPEN-to-LOAD margin the bridge cannot tell a 2:1 SWR (9.5 dB return loss) from a match.
pub const MIN_MARGIN_DB: f64 = 10.0;

/// The frequencies of a span's points.
pub fn freqs(s: &Span) -> Vec<f64> {
    let n = s.points.max(2);
    let step = s.stop_hz.saturating_sub(s.start_hz) as f64 / (n - 1) as f64;
    (0..s.points).map(|i| s.start_hz as f64 + step * i as f64).collect()
}

/// Per-bin values of a sweep's tuning steps, (Hz, value) in any order, onto the span's points: the
/// mean of the bins within half a point spacing of each point, or else the nearest bin if it is
/// within `bin_hz`. A point with neither was not measured (the radio did not get there).
pub fn stitch<T>(bins: &[(f64, T)], span: &Span, bin_hz: f64) -> Result<Vec<T>, String>
where
    T: Copy + Default + std::ops::Add<Output = T> + std::ops::Div<f64, Output = T>,
{
    let mut b = bins.to_vec();
    b.sort_by(|x, y| x.0.total_cmp(&y.0));
    let half = span.stop_hz.saturating_sub(span.start_hz) as f64 / (span.points.max(2) - 1) as f64 / 2.0;
    freqs(span)
        .into_iter()
        .map(|f| {
            let (lo, hi) = (b.partition_point(|x| x.0 < f - half), b.partition_point(|x| x.0 <= f + half));
            if hi > lo {
                return Ok(b[lo..hi].iter().fold(T::default(), |a, x| a + x.1) / (hi - lo) as f64);
            }
            let near = [lo.checked_sub(1), Some(lo).filter(|&i| i < b.len())].into_iter().flatten().min_by(|&i, &j| (b[i].0 - f).abs().total_cmp(&(b[j].0 - f).abs()));
            match near {
                Some(i) if (b[i].0 - f).abs() <= bin_hz => Ok(b[i].1),
                _ => Err(format!("Nothing was measured at {:.4} MHz: the radio did not get there", f / 1e6)),
            }
        })
        .collect()
}

/// Whether the radio tunes the whole span: `ranges` are what it receives (empty: not known).
pub fn tunable(span: &Span, ranges: &[(f64, f64)]) -> Result<(), String> {
    let (a, b) = (span.start_hz as f64, span.stop_hz as f64);
    if ranges.is_empty() || ranges.iter().any(|&(lo, hi)| lo <= a && b <= hi) {
        return Ok(());
    }
    let has: Vec<String> = ranges.iter().map(|(lo, hi)| format!("{:.3}–{:.3} MHz", lo / 1e6, hi / 1e6)).collect();
    Err(format!("{:.3}–{:.3} MHz is not possible on this radio: it receives {}", a / 1e6, b / 1e6, has.join(", ")))
}

/// What changed in the radio's gain since the calibration (`cal` and `now` as the app writes them).
pub fn gain_changed(cal: &str, now: &str) -> Option<String> {
    (cal != now).then(|| {
        let show = |g: &str| if g.is_empty() { "none".to_string() } else { g.to_string() };
        format!("The radio's gain changed since the calibration ({} then, {} now): set it back, or calibrate again", show(cal), show(now))
    })
}

/// A scalar calibration for one radio and one span: linear power per point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScalarCal {
    pub span: Span,
    /// The radio it was measured on ("driver:id"), and its gain then.
    pub radio: String,
    pub gain: String,
    /// OPEN or SHORT on the bridge's port: everything comes back.
    pub full: Option<Vec<f64>>,
    /// 50 Ω LOAD: what the bridge leaks by itself.
    pub load: Option<Vec<f64>>,
    /// The noise source off: the radio's own noise.
    pub off: Option<Vec<f64>>,
}

impl ScalarCal {
    pub fn new(span: Span, radio: &str, gain: &str) -> Self {
        Self { span, radio: radio.into(), gain: gain.into(), full: None, load: None, off: None }
    }

    pub fn fits(&self, span: &Span, radio: &str) -> bool {
        self.span == *span && self.radio == radio && [&self.full, &self.load, &self.off].iter().all(|v| v.as_ref().is_none_or(|v| v.len() == span.points))
    }

    fn noise(&self, i: usize) -> f64 {
        self.off.as_ref().map_or(0.0, |o| o[i])
    }

    /// The usable return-loss range: the smallest gap between OPEN and LOAD over the span, dB
    /// (after taking off the radio's noise). `None` until both are measured.
    pub fn margin_db(&self) -> Option<f64> {
        let (full, load) = (self.full.as_ref()?, self.load.as_ref()?);
        let gap = |i: usize| {
            let f = (full[i] - self.noise(i)).max(1e-30);
            10.0 * (f / (load[i] - self.noise(i)).max(f * 1e-6)).log10()
        };
        (0..full.len()).map(gap).reduce(f64::min)
    }

    /// |Γ| at each point of a sweep `p` on this span; never below the LOAD's floor.
    pub fn gamma(&self, p: &[f64]) -> Result<Vec<f64>, String> {
        let Some(full) = &self.full else { return Err("Not calibrated for this span yet: measure the OPEN (or the SHORT) first.".into()) };
        let Some(load) = &self.load else { return Err("Measure the 50 Ω LOAD too: it shows how deep the bridge can see.".into()) };
        let m = self.margin_db().unwrap_or(0.0);
        if m < MIN_MARGIN_DB {
            return Err(format!(
                "The LOAD reads only {m:.1} dB below the OPEN, so the bridge cannot tell a good antenna from a bad one. Check that the noise source is on, that the radio is on the bridge's reflected port, and that the LOAD is a real 50 Ω load; then calibrate again."
            ));
        }
        if p.len() != full.len() {
            return Err("This sweep does not fit the calibration: calibrate this span again.".into());
        }
        Ok((0..p.len())
            .map(|i| {
                let n = self.noise(i);
                let f = (full[i] - n).max(1e-30);
                let floor = (load[i] - n).max(0.0) / f;
                ((p[i] - n).max(0.0) / f).max(floor).min(1.0).sqrt()
            })
            .collect())
    }
}

/// A scalar sweep as points (|Γ| with phase 0) for the charts.
pub fn points(span: &Span, mags: &[f64]) -> Vec<Point> {
    freqs(span).into_iter().zip(mags).map(|(hz, &m)| Point { hz, s11: C64::new(m, 0.0), s21: None }).collect()
}

/// A Touchstone `.s1p` of a scalar sweep: |S11| with the phase written as 0, said in the header.
pub fn touchstone(p: &[Point]) -> String {
    rf::touchstone(p, false).replacen('\n', "\n! Scalar measurement (noise source and bridge): |S11| only, the phase is not measured and written as 0\n", 1)
}

/// A CSV of a scalar sweep: no phase, so no impedance.
pub fn csv(p: &[Point]) -> String {
    let mut s = String::from("frequency_hz,gamma_magnitude,swr,return_loss_db\n");
    for pt in p {
        s += &format!("{},{:.5},{:.4},{:.3}\n", pt.hz, pt.s11.norm(), rf::swr(pt.s11), rf::return_loss_db(pt.s11));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPAN: Span = Span { start_hz: 14_000_000, stop_hz: 14_100_000, points: 11 };

    #[test]
    fn stitching_averages_bins_and_finds_gaps() {
        // Two tuning steps of 1 kHz bins, sharing a bin; power rises with frequency.
        let hop = |a: f64, n: usize| (0..n).map(move |k| (a + k as f64 * 1e3, (a + k as f64 * 1e3 - 14e6) / 1e3));
        let bins: Vec<(f64, f64)> = hop(14_050_000.0, 61).chain(hop(13_990_000.0, 61)).collect();
        let p = stitch(&bins, &SPAN, 1e3).unwrap();
        assert_eq!(p.len(), 11);
        // Point i at 14 MHz + 10 kHz·i averages the bins within ±5 kHz: their mean is 10·i.
        for (i, v) in p.iter().enumerate() {
            assert!((v - 10.0 * i as f64).abs() < 1e-9, "{i}: {v}");
        }
        // Complex values stitch the same way.
        let c: Vec<(f64, C64)> = bins.iter().map(|&(f, v)| (f, C64::new(v, -v))).collect();
        assert!((stitch(&c, &SPAN, 1e3).unwrap()[3] - C64::new(30.0, -30.0)).norm() < 1e-9);
        // A span point far from every bin: not measured.
        let gap: Vec<(f64, f64)> = bins.iter().copied().filter(|b| b.0 < 14_040_000.0 || b.0 > 14_060_000.0).collect();
        assert!(stitch(&gap, &SPAN, 1e3).unwrap_err().contains("14.0500 MHz"));
        // Bins coarser than the points: each point takes the nearest bin.
        let coarse = [(14_000_000.0, 1.0), (14_100_000.0, 2.0)];
        assert!(stitch(&coarse, &SPAN, 50e3).is_ok());
        assert!(stitch(&coarse, &SPAN, 10e3).is_err());
    }

    fn cal(full: f64, load: f64, off: Option<f64>) -> ScalarCal {
        let v = |x: f64| Some(vec![x; SPAN.points]);
        ScalarCal { full: v(full), load: v(load), off: off.and_then(v), ..ScalarCal::new(SPAN, "demo:demo", "") }
    }

    #[test]
    fn known_loads_from_synthetic_spectra() {
        // 100 Ω reflects a third of the voltage: SWR 2.0, return loss 9.54 dB.
        let g = rf::gamma(C64::new(100.0, 0.0)).norm();
        let (src, leak) = (1000.0, 1e-4);
        let sweep = |noise: f64| vec![src * (g * g + leak) + noise; SPAN.points];
        // Without the radio's noise in play: straight from the OPEN.
        let c = cal(src, src * leak, None);
        assert!((c.margin_db().unwrap() - 40.0).abs() < 1e-9);
        let m = c.gamma(&sweep(0.0)).unwrap();
        let pts = points(&SPAN, &m);
        assert!((rf::swr(pts[0].s11) - 2.0).abs() < 0.01, "{}", rf::swr(pts[0].s11));
        assert!((rf::return_loss_db(pts[0].s11) - 9.54).abs() < 0.05);
        // The radio's own noise (10 % of the OPEN) reads high unless taken off.
        let noisy = cal(src + 100.0, src * leak + 100.0, None);
        assert!(rf::swr(C64::new(noisy.gamma(&sweep(100.0)).unwrap()[0], 0.0)) > 2.3, "the noise reads as reflection");
        let fixed = cal(src + 100.0, src * leak + 100.0, Some(100.0));
        let m = fixed.gamma(&sweep(100.0)).unwrap();
        assert!((rf::swr(C64::new(m[0], 0.0)) - 2.0).abs() < 0.01);
        // A perfect match reads at the bridge's floor, not below; an open reads |Γ| = 1.
        assert!((c.gamma(&[0.0; 11]).unwrap()[0] - leak.sqrt()).abs() < 1e-12);
        assert_eq!(c.gamma(&[2.0 * src; 11]).unwrap()[0], 1.0);
    }

    #[test]
    fn bad_calibrations_are_refused() {
        let mut c = ScalarCal::new(SPAN, "demo:demo", "");
        assert!(c.gamma(&[1.0; 11]).unwrap_err().contains("OPEN"));
        c.full = Some(vec![1.0; 11]);
        assert!(c.gamma(&[1.0; 11]).unwrap_err().contains("LOAD"));
        // The LOAD only 6 dB below the OPEN: a bridge on the wrong port, or no noise source.
        c.load = Some(vec![0.25; 11]);
        let e = c.gamma(&[1.0; 11]).unwrap_err();
        assert!(e.contains("6.0 dB below"), "{e}");
        c.load = Some(vec![1e-3; 11]);
        assert!(c.gamma(&[1.0; 5]).unwrap_err().contains("does not fit"));
        assert!(c.fits(&SPAN, "demo:demo") && !c.fits(&SPAN, "rtlsdr:1") && !c.fits(&Span { points: 12, ..SPAN }, "demo:demo"));
    }

    #[test]
    fn span_and_gain_checks() {
        let rtl = [(24e6, 1766e6)];
        assert!(tunable(&SPAN, &[]).is_ok());
        assert!(tunable(&Span { start_hz: 144_000_000, stop_hz: 146_000_000, points: 11 }, &rtl).is_ok());
        let e = tunable(&SPAN, &rtl).unwrap_err();
        assert!(e.contains("14.000–14.100 MHz is not possible") && e.contains("24.000–1766.000 MHz"), "{e}");
        assert_eq!(gain_changed("gain_db=30", "gain_db=30"), None);
        let w = gain_changed("gain_db=30", "gain_db=40").unwrap();
        assert!(w.contains("30 then, gain_db=40 now"), "{w}");
    }

    #[test]
    fn scalar_files_say_there_is_no_phase() {
        let p = points(&SPAN, &[1.0 / 3.0; 11]);
        let t = touchstone(&p);
        assert!(t.starts_with("! RustSDR antenna analyser\n! Scalar measurement"), "{t}");
        assert!(t.lines().nth(3).unwrap().ends_with(" 0"), "{t}");
        let c = csv(&p);
        assert_eq!(c.lines().nth(1).unwrap(), "14000000,0.33333,2.0000,9.542");
    }
}
