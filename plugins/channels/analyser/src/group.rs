//! Emissions that look like the same emitter (signal OSINT): the same centre (within a fifth of
//! the bandwidth), class, symbol rate (2 %) and bandwidth (30 %); whether they repeat at a regular
//! interval and whether they all carry the same bits (a fixed beacon or ID).

use crate::detect::Emission;
use crate::report::Report;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Group {
    /// Indices into the emission list.
    pub members: Vec<usize>,
    /// "868.30 MHz · 2-FSK · 38.4 kBd · 12× every 60.0 s".
    pub label: String,
    /// Repetition interval if regular.
    pub period_s: Option<f64>,
    /// All members carry identical bits (a fixed beacon / ID).
    pub same_bits: bool,
}

/// What one emission looks like: centre, bandwidth, class, symbol rate.
fn look(e: &Emission, r: Option<&Report>) -> (f64, f64, String, Option<f64>) {
    let bw_e = e.f_hi_hz - e.f_lo_hz;
    match r {
        Some(r) if r.obw99_hz > 0.0 => (r.centre_hz, r.obw99_hz, r.class.clone(), r.symbol_rate),
        _ => (
            (e.f_lo_hz + e.f_hi_hz) / 2.0,
            bw_e,
            r.map_or_else(String::new, |r| r.class.clone()),
            None,
        ),
    }
}

/// `reports[i]` belongs to `emissions[i]` (missing ones count by their emission alone). Biggest
/// groups first; every emission is in exactly one group.
pub fn group(emissions: &[Emission], reports: &[Report]) -> Vec<Group> {
    let mut order: Vec<usize> = (0..emissions.len()).collect();
    order.sort_by(|&a, &b| emissions[a].t0_s.total_cmp(&emissions[b].t0_s));
    // Each group's first member stands for it.
    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for &i in &order {
        let (c, bw, class, baud) = look(&emissions[i], reports.get(i));
        let fits = |&(j, _): &(usize, Vec<usize>)| {
            let (c2, bw2, class2, baud2) = look(&emissions[j], reports.get(j));
            let rate_ok = match (baud, baud2) {
                (Some(a), Some(b)) => (a / b - 1.0).abs() <= 0.02,
                (None, None) => true,
                _ => false,
            };
            (c - c2).abs() <= 0.2 * bw.max(bw2)
                && class == class2
                && rate_ok
                && bw.min(bw2) >= 0.7 * bw.max(bw2)
        };
        match groups.iter_mut().find(|g| fits(g)) {
            Some(g) => g.1.push(i),
            None => groups.push((i, vec![i])),
        }
    }
    let mut out: Vec<Group> = groups
        .into_iter()
        .map(|(first, members)| {
            let (c, _, class, baud) = look(&emissions[first], reports.get(first));
            let mut t: Vec<f64> = members.iter().map(|&i| emissions[i].t0_s).collect();
            t.sort_by(f64::total_cmp);
            let mut gaps: Vec<f64> = t.windows(2).map(|w| w[1] - w[0]).collect();
            gaps.sort_by(f64::total_cmp);
            // Regular: every interval within 5 % of the median; the period is then their mean.
            let regular = gaps.get(gaps.len() / 2).is_some_and(|&m| {
                m > 0.0 && gaps.len() >= 2 && gaps.iter().all(|g| (g - m).abs() <= 0.05 * m)
            });
            let period_s = regular.then(|| (t[t.len() - 1] - t[0]) / gaps.len() as f64);
            let bits: Vec<&str> = members
                .iter()
                .filter_map(|&i| reports.get(i))
                .map(|r| r.bits.as_str())
                .collect();
            let same_bits = members.len() >= 2
                && bits.len() == members.len()
                && !bits[0].is_empty()
                && bits.iter().all(|b| *b == bits[0]);
            let mut label = format!("{:.2} MHz", c / 1e6);
            if !class.is_empty() {
                label += &format!(" · {class}");
            }
            if let Some(b) = baud {
                label += &if b >= 1000.0 {
                    format!(" · {:.1} kBd", b / 1e3)
                } else {
                    format!(" · {b:.0} Bd")
                };
            }
            label += &format!(" · {}×", members.len());
            if let Some(p) = period_s {
                label += &format!(" every {p:.1} s");
            }
            if same_bits {
                label += " · same bits";
            }
            Group {
                members,
                label,
                period_s,
                same_bits,
            }
        })
        .collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.members.len()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn em(t0: f64, f: f64, bw: f64) -> Emission {
        Emission {
            t0_s: t0,
            t1_s: t0 + 0.01,
            f_lo_hz: f - bw / 2.0,
            f_hi_hz: f + bw / 2.0,
            peak_db: -50.0,
            snr_db: 20.0,
            continuous: false,
        }
    }

    fn rep(f: f64, bw: f64, class: &str, baud: Option<f64>, bits: &str) -> Report {
        Report {
            centre_hz: f,
            obw99_hz: bw,
            class: class.into(),
            symbol_rate: baud,
            bits: bits.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_beacon_every_minute_and_its_neighbours() {
        let mut e = Vec::new();
        let mut r = Vec::new();
        // A meter every 60 s (±0.3 s) with the same bits, 868.30 MHz, 38.4 kBd 2-FSK.
        for k in 0..12 {
            let t = 5.0 + 60.0 * k as f64 + [0.0, 0.3, -0.3][k % 3];
            e.push(em(t, 868.30e6 + (k % 3) as f64 * 2e3, 100e3));
            r.push(rep(
                868.30e6 + (k % 3) as f64 * 2e3,
                98e3 + k as f64 * 100.0,
                "2-FSK",
                Some(38_400.0 * (1.0 + 0.001 * (k % 2) as f64)),
                "1010110011110000",
            ));
        }
        // Another emitter on the same channel at another rate, at random times, with changing bits.
        for (k, t) in [3.0, 17.0, 140.0, 300.0].iter().enumerate() {
            e.push(em(*t, 868.30e6, 100e3));
            r.push(rep(
                868.30e6,
                100e3,
                "2-FSK",
                Some(100_000.0),
                if k % 2 == 0 { "1111" } else { "0000" },
            ));
        }
        // OOK next door.
        e.push(em(50.0, 868.45e6, 20e3));
        r.push(rep(868.45e6, 20e3, "OOK", Some(2_000.0), "1"));
        let g = group(&e, &r);
        assert_eq!(g.len(), 3, "{g:#?}");
        assert_eq!(g[0].members.len(), 12);
        assert!((g[0].period_s.unwrap() - 60.0).abs() < 1.0, "{:?}", g[0]);
        assert!(g[0].same_bits);
        assert_eq!(
            g[0].label,
            "868.30 MHz · 2-FSK · 38.4 kBd · 12× every 60.0 s · same bits"
        );
        assert_eq!(g[1].members.len(), 4);
        assert_eq!((g[1].period_s, g[1].same_bits), (None, false));
        assert_eq!(g[2].members, vec![16]);
        let mut all: Vec<usize> = g.iter().flat_map(|g| g.members.clone()).collect();
        all.sort();
        assert_eq!(all, (0..17).collect::<Vec<_>>());
    }

    #[test]
    fn without_reports_by_frequency_alone() {
        let e = vec![
            em(0.0, 433.92e6, 20e3),
            em(1.0, 433.921e6, 20e3),
            em(2.0, 434.2e6, 20e3),
        ];
        let g = group(&e, &[]);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].members, vec![0, 1]);
        assert_eq!(g[0].period_s, None, "two members are not a pattern");
        assert!(!g[0].same_bits);
    }
}
