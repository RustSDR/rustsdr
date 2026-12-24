//! Related signals: harmonics, third-order mixing products, images and the radio's own spurs (its
//! DC spike, and combs of evenly spaced carriers), from each signal's centre, width and level only.
//! A related signal (the child) is folded under the signal it comes from (the parent), so a busy
//! list shows each transmitter once. A spur's parent is the strongest spur of its kind (itself, for
//! that one and for the DC spike).

/// How a child relates to its parent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Relation {
    /// The n-th harmonic (n = 2..=5) of the parent.
    Harmonic(u8),
    /// 2·f_a − f_b of signals `a` (the parent) and `b`.
    Mixing { a: usize, b: usize },
    /// The parent's mirror around the radio's centre (live spectrum only).
    Image,
    /// The radio's own spur, and what kind ("DC": its centre spike).
    Spur(&'static str),
    /// One of a comb of evenly spaced carriers this many Hz apart (a crystal's harmonics).
    Comb(f64),
}

/// Per signal: its parent and how it relates, or `None`.
pub type Related = Vec<Option<(usize, Relation)>>;

/// The label of a comb spaced like the sweep's tuning steps.
pub const STEP_SPUR: &str = "same offset in every tuning step: the radio's own";

/// The label of a spur on [`GRID_HZ`].
pub const GRID_SPUR: &str = "on a 625 kHz grid";

/// A comb's members are narrow (a spur is a carrier).
const NARROW_HZ: f64 = 200e3;

/// A HackRF leaves narrow spurs on whole multiples of 625 kHz (seen in real sweeps at 3.5 and 5.8 GHz),
/// a few at a time and unevenly spaced, so no comb finds them.
const GRID_HZ: f64 = 625e3;

impl Relation {
    /// "harmonic", "mixing product", "image" or "spur", for counts like "2 harmonics".
    pub fn kind(&self) -> &'static str {
        match self {
            Relation::Harmonic(_) => "harmonic",
            Relation::Mixing { .. } => "mixing product",
            Relation::Image => "image",
            Relation::Spur(_) | Relation::Comb(_) => "spur",
        }
    }

    /// "2nd harmonic of 142.3500 MHz"; `hz` are the signals' centres.
    pub fn text(&self, hz: impl Fn(usize) -> f64, parent: usize) -> String {
        let mhz = |i: usize| format!("{:.4} MHz", hz(i) / 1e6);
        match *self {
            Relation::Harmonic(n) => format!("{n}{} harmonic of {}", if n == 2 { "nd" } else if n == 3 { "rd" } else { "th" }, mhz(parent)),
            Relation::Mixing { a, b } => format!("mixing product of {} and {}", mhz(a), mhz(b)),
            Relation::Image => format!("image of {}", mhz(parent)),
            Relation::Spur(what) => format!("the radio's own spur ({what})"),
            Relation::Comb(every) => format!("the radio's own spur (comb every {:.1} MHz)", every / 1e6),
        }
    }
}

/// "2 harmonics, 1 mixing product" for a parent's children.
pub fn summary(kids: &[Relation]) -> String {
    let mut parts: Vec<(&str, usize)> = Vec::new();
    for k in kids {
        match parts.iter_mut().find(|p| p.0 == k.kind()) {
            Some(p) => p.1 += 1,
            None => parts.push((k.kind(), 1)),
        }
    }
    parts.iter().map(|(k, n)| format!("{n} {k}{}", if *n > 1 { "s" } else { "" })).collect::<Vec<_>>().join(", ")
}

/// For each signal (centre Hz, width Hz, level dB), its parent and how it relates, or `None`.
/// `radio` (centre Hz, sample rate) is given for a live spectrum only: images and the DC spike
/// exist only there. `steps` are a sweep's tuning steps (from Hz, to Hz, step Hz), empty when live.
/// Each child takes the strongest matching parent; a parent is never a child of another, so there
/// are no chains or cycles.
pub fn relate(sigs: &[(f64, f64, f32)], radio: Option<(f64, f64)>, steps: &[(f64, f64, f64)]) -> Related {
    let n = sigs.len();
    let mut out: Vec<Option<(usize, Relation)>> = vec![None; n];
    let tol = |w: f64| (w / 2.0).max(5e3);
    let mut by_hz: Vec<usize> = (0..n).collect();
    by_hz.sort_by(|&a, &b| sigs[a].0.total_cmp(&sigs[b].0));
    // Strongest first: a signal's possible parents are all decided before it is.
    let mut by_db = by_hz.clone();
    by_db.sort_by(|&a, &b| sigs[b].2.total_cmp(&sigs[a].2));
    // shortcut: parents and comb members are looked for among the 300 strongest only (O(n · 300 · log n)); widen if weak parents matter.
    let top: Vec<usize> = by_db.iter().copied().take(300).collect();
    combs(sigs, &by_hz, &top, steps, &mut out);
    grid(sigs, &top, steps, &mut out);
    for &c in &by_db {
        let (f, w, l) = sigs[c];
        if out[c].is_some() {
            continue;
        }
        // Spur: the radio's centre ±1 bin (5 kHz) is its own DC spike.
        if radio.is_some_and(|(centre, _)| (f - centre).abs() <= 5e3) {
            out[c] = Some((c, Relation::Spur("DC")));
            continue;
        }
        let mut best: Option<(usize, Relation)> = None;
        let mut take = |p: usize, r: Relation| {
            if best.is_none_or(|(q, _)| sigs[p].2 > sigs[q].2) {
                best = Some((p, r));
            }
        };
        for &p in top.iter().filter(|&&p| p != c && out[p].is_none()) {
            let (fp, wp, lp) = sigs[p];
            // A product is at most about as wide as what makes it: a wider signal is a transmitter of its own.
            let fits = |made: f64| w <= 1.5 * made + 10e3;
            // Harmonic: within max(n × the parent's width / 2, 5 kHz) of n × its centre, and 6 dB or more weaker.
            if lp - l >= 6.0
                && let Some(h) = (2..=5u8).find(|&h| (f - h as f64 * fp).abs() <= (h as f64 * wp / 2.0).max(5e3) && fits(h as f64 * wp))
            {
                take(p, Relation::Harmonic(h));
            }
            if lp - l < 10.0 {
                continue;
            }
            // Image: at the mirror 2·centre − f of a signal 10 dB or more stronger.
            if radio.is_some_and(|(centre, _)| (2.0 * centre - fp - f).abs() <= tol(wp)) {
                take(p, Relation::Image);
            }
            // Mixing: within max(its width / 2, 5 kHz) of 2·f_a − f_b, with a (the parent) and b both 10 dB or more stronger.
            let fb = 2.0 * fp - f;
            let from = by_hz.partition_point(|&k| sigs[k].0 < fb - tol(w));
            if let Some(&b) = by_hz[from..].iter().take_while(|&&k| sigs[k].0 <= fb + tol(w)).find(|&&b| b != p && b != c && sigs[b].2 - l >= 10.0 && fits(2.0 * wp + sigs[b].1)) {
                take(p, Relation::Mixing { a: p, b });
            }
        }
        out[c] = best;
    }
    out
}

/// Combs: narrow carriers evenly spaced 1 MHz or more apart, at any offset. Found among the
/// strongest (`top`): 5 or more in a row, each the only one near its place; or 3 or more on whole
/// tuning steps of a sweep (within step/250, steps may be skipped where the spur is too weak), each
/// with nothing else within step/8, since a spur at a fixed offset from the tuner shows up in every
/// step. A comb then takes every narrow signal on its spacing (gaps allowed; within the sweep for a
/// step comb). Each member's parent is the comb's strongest.
fn combs(sigs: &[(f64, f64, f32)], by_hz: &[usize], top: &[usize], steps: &[(f64, f64, f64)], out: &mut [Option<(usize, Relation)>]) {
    let mut cand: Vec<usize> = top.iter().copied().filter(|&i| sigs[i].1 <= NARROW_HZ).collect();
    cand.sort_by(|&a, &b| sigs[a].0.total_cmp(&sigs[b].0));
    // The free narrow signals of `list` (by frequency) within `t` of `hz`.
    let near = |list: &[usize], hz: f64, t: f64, out: &[Option<(usize, Relation)>]| -> Vec<usize> {
        let k = list.partition_point(|&i| sigs[i].0 < hz - t);
        list[k..].iter().copied().take_while(|&i| sigs[i].0 <= hz + t).filter(|&i| out[i].is_none() && sigs[i].1 <= NARROW_HZ).collect()
    };
    let closest = |v: Vec<usize>, hz: f64| v.into_iter().min_by(|&a, &b| (sigs[a].0 - hz).abs().total_cmp(&(sigs[b].0 - hz).abs()));
    let (lowest, highest) = (by_hz.first().map_or(0.0, |&i| sigs[i].0), by_hz.last().map_or(0.0, |&i| sigs[i].0));
    for x in 0..cand.len() {
        for y in x + 1..cand.len() {
            let (i, j) = (cand[x], cand[y]);
            if out[i].is_some() {
                break;
            }
            let d = sigs[j].0 - sigs[i].0;
            if out[j].is_some() || d < 1e6 {
                continue;
            }
            let step = steps.iter().find(|s| (s.0..=s.1).contains(&sigs[i].0) && (d - (d / s.2).round() * s.2).abs() <= s.2 / 250.0);
            // Tolerance for members and when taking more: a step spur repeats within a bin or two (step/250);
            // a crystal comb's wider carriers wander more (d/100 and d/200, at most 150 and 75 kHz).
            let (t, wide, need, lo, hi) = match step {
                Some(s) => (s.2 / 250.0, s.2 / 250.0, 3, s.0, s.1),
                None => ((d / 100.0).min(150e3), (d / 200.0).min(75e3), 5, lowest, highest),
            };
            // A plain comb's members in a row are each the strongest within d/8: no comb out of a busy band.
            // A step comb's are alone within step/8, so pieces of a wide signal never line up by chance.
            let r = step.map_or(d, |s| s.2) / 8.0;
            let alone = |k: usize| by_hz[by_hz.partition_point(|&o| sigs[o].0 < sigs[k].0 - r)..].iter().take_while(|&&o| sigs[o].0 <= sigs[k].0 + r).all(|&o| o == k || (step.is_none() && sigs[o].2 <= sigs[k].2));
            if !alone(i) || !alone(j) {
                continue;
            }
            let mut m = vec![i, j];
            match step {
                // On whole steps from the first, among the strongest.
                Some(s) => {
                    for k in 1..=((hi - sigs[i].0) / s.2).floor() as i64 {
                        let want = sigs[i].0 + k as f64 * s.2;
                        if let Some(c) = closest(near(&cand, want, t, out), want).filter(|c| !m.contains(c) && alone(*c)) {
                            m.push(c);
                        }
                    }
                }
                // In a row, among the strongest.
                None => loop {
                    let (first, last) = (sigs[m[0]].0, sigs[m[m.len() - 1]].0);
                    let want = last + (last - first) / (m.len() - 1) as f64;
                    match closest(near(&cand, want, t, out), want).filter(|&k| sigs[k].0 <= hi && alone(k)) {
                        Some(k) => m.push(k),
                        None => break,
                    }
                },
            }
            if m.len() < need {
                continue;
            }
            // Every narrow signal on the comb's spacing, weak ones too.
            let (f0, every) = (sigs[m[0]].0, step.map_or((sigs[m[m.len() - 1]].0 - sigs[m[0]].0) / (m.len() - 1) as f64, |s| s.2));
            for k in ((lo - t - f0) / every).ceil() as i64..=((hi + t - f0) / every).floor() as i64 {
                let want = f0 + k as f64 * every;
                if let Some(s) = closest(near(by_hz, want, wide, out), want).filter(|s| !m.contains(s)) {
                    m.push(s);
                }
            }
            let parent = m.iter().copied().max_by(|&a, &b| sigs[a].2.total_cmp(&sigs[b].2)).unwrap_or(i);
            let rel = if step.is_some() { Relation::Spur(STEP_SPUR) } else { Relation::Comb(every) };
            for &k in &m {
                out[k] = Some((parent, rel));
            }
            break;
        }
    }
}

/// Grid spurs: in each band of a sweep (all signals when live), the free narrow carriers among the
/// strongest on a multiple of [`GRID_HZ`] (within half their width, 5 to 20 kHz), when there are 4
/// or more and they are at least half of the free narrow carriers there. Real channels line up with
/// the grid one time in 15 or less, so a band of real signals rarely gets there.
fn grid(sigs: &[(f64, f64, f32)], top: &[usize], steps: &[(f64, f64, f64)], out: &mut [Option<(usize, Relation)>]) {
    let bands: Vec<(f64, f64)> = if steps.is_empty() { vec![(f64::MIN, f64::MAX)] } else { steps.iter().map(|s| (s.0, s.1)).collect() };
    for (lo, hi) in bands {
        let free: Vec<usize> = top.iter().copied().filter(|&k| out[k].is_none() && sigs[k].1 <= NARROW_HZ && (lo..=hi).contains(&sigs[k].0)).collect();
        let on: Vec<usize> = free.iter().copied().filter(|&k| (sigs[k].0 - (sigs[k].0 / GRID_HZ).round() * GRID_HZ).abs() <= (sigs[k].1 / 2.0).clamp(5e3, 20e3)).collect();
        if on.len() < 4 || 2 * on.len() < free.len() {
            continue;
        }
        let parent = on.iter().copied().max_by(|&a, &b| sigs[a].2.total_cmp(&sigs[b].2)).unwrap_or(on[0]);
        for &k in &on {
            out[k] = Some((parent, Relation::Spur(GRID_SPUR)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harmonics() {
        let s = [(100e6, 10e3, -20.0), (200e6, 10e3, -40.0), (300.004e6, 10e3, -50.0), (137.1e6, 10e3, -60.0)];
        let r = relate(&s, None, &[]);
        assert_eq!(r, vec![None, Some((0, Relation::Harmonic(2))), Some((0, Relation::Harmonic(3))), None]);
        assert_eq!(summary(&[Relation::Harmonic(2), Relation::Harmonic(3)]), "2 harmonics");
        assert_eq!(Relation::Harmonic(2).text(|i| s[i].0, 0), "2nd harmonic of 100.0000 MHz");
        // Not 6 dB weaker, or far wider than twice the parent: not a harmonic.
        assert_eq!(relate(&[(100e6, 10e3, -20.0), (200e6, 10e3, -23.0)], None, &[]), vec![None, None]);
        assert_eq!(relate(&[(100e6, 10e3, -20.0), (200e6, 1.5e6, -40.0)], None, &[]), vec![None, None]);
    }

    #[test]
    fn mixing_and_image() {
        let s = [(100e6, 10e3, -20.0), (101e6, 10e3, -20.0), (99e6, 10e3, -50.0)];
        assert_eq!(relate(&s, None, &[])[2], Some((0, Relation::Mixing { a: 0, b: 1 })));
        // A DAB block (1.5 MHz wide) where two narrow carriers' product would be is a transmitter.
        assert_eq!(relate(&[s[0], s[1], (99e6, 1.5e6, -50.0)], None, &[])[2], None);
        assert_eq!(summary(&[Relation::Mixing { a: 0, b: 1 }, Relation::Harmonic(2)]), "1 mixing product, 1 harmonic");
        // A mirror pair around the radio's centre: an image live, nothing when swept.
        let s = [(100.5e6, 10e3, -20.0), (99.5e6, 10e3, -50.0), (100e6, 1e3, -30.0)];
        let r = relate(&s, Some((100e6, 2e6)), &[]);
        assert_eq!(r, vec![None, Some((0, Relation::Image)), Some((2, Relation::Spur("DC")))]);
        assert_eq!(relate(&s[..2], None, &[]), vec![None; 2]);
    }

    #[test]
    fn no_cycles() {
        // A comb of carriers every 1 MHz, each 3 dB weaker: harmonics and mixing everywhere.
        let s: Vec<(f64, f64, f32)> = (1..=40).map(|k| (k as f64 * 1e6, 10e3, -3.0 * k as f32)).collect();
        let r = relate(&s, None, &[]);
        assert!(r.iter().any(Option::is_some));
        for (c, x) in r.iter().enumerate() {
            if let Some((p, _)) = x {
                assert!(r[*p].is_none() || *p == c || matches!(r[*p], Some((q, _)) if q == *p), "parent {p} of {c} is a child itself");
                assert!(s[*p].2 >= s[c].2, "parent {p} not stronger than {c}");
            }
        }
    }

    /// Small xorshift for the dense-band fixtures.
    fn rng(seed: u32) -> impl FnMut() -> f64 {
        let mut x = seed;
        move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f64 / u32::MAX as f64
        }
    }

    /// An RTL-SDR's crystal combs (n × 14.4 MHz, and n × 14.4 − 3.2 MHz) from a real room sweep,
    /// among dense ordinary signals: both combs are found whole, two parents, and nothing else.
    #[test]
    fn crystal_combs() {
        let a = [316.762, 331.181, 345.55, 359.975, 374.35];
        let b = [313.553, 327.981, 342.359, 356.775, 371.153, 385.569, 399.934, 414.375, 428.778, 443.175, 457.547];
        let mut s: Vec<(f64, f64, f32)> = a.iter().chain(&b).map(|&mhz| (mhz * 1e6, 90e3, 53.0)).collect();
        // A weak member far off (n = 13): taken too.
        s.push((187.2e6 + 8e3, 20e3, 5.0));
        // A GSM uplink's worth of ordinary signals, tens of kHz apart, 5–30 dB.
        let mut r = rng(7);
        let gsm: Vec<(f64, f64, f32)> = (0..300).map(|_| (880e6 + r() * 15e6, 6e3 + r() * 20e3, 5.0 + 25.0 * r() as f32)).collect();
        s.extend(&gsm);
        let rel = relate(&s, None, &[]);
        for (k, r) in rel[..17].iter().enumerate() {
            assert!(matches!(r, Some((_, Relation::Comb(e))) if (e - 14.4e6).abs() < 50e3), "{k}: {r:?}");
        }
        let parents: std::collections::BTreeSet<usize> = rel[..17].iter().map(|x| x.unwrap().0).collect();
        assert_eq!(parents.len(), 2, "{parents:?}");
        assert_eq!(Relation::Comb(14.4e6).text(|_| 0.0, 0), "the radio's own spur (comb every 14.4 MHz)");
        // The dense band makes no comb of its own (a member or two may fall on the 14.4 MHz comb).
        let spurs = rel[17..].iter().filter(|x| matches!(x, Some((_, Relation::Comb(_) | Relation::Spur(_))))).count();
        assert!(spurs <= 3, "{spurs} dense-band signals taken for spurs");
    }

    /// Spurs at the same offset in every tuning step of a sweep (3.125 MHz steps at 1.2 GHz): three
    /// in a row are enough when the spacing is the step's; the same three off the step are not.
    #[test]
    fn tuning_step_combs() {
        let s = [(1202.51e6, 20e3, 40.0), (1205.64e6, 20e3, 38.0), (1208.77e6, 20e3, 41.0), (1203.9e6, 20e3, 20.0)];
        let steps = [(1200e6, 1300e6, 3.125e6)];
        let rel = relate(&s, None, &steps);
        assert_eq!(rel[..3], [Some((2, Relation::Spur(STEP_SPUR))); 3]);
        assert_eq!(rel[3], None);
        assert_eq!(relate(&s, None, &[(1200e6, 1300e6, 2.5e6)]), vec![None; 4]);
    }

    /// Peaks from real HackRF sweeps in 4 MHz steps: spurs 1 MHz from the hop centre, seen in only
    /// some steps, and spurs on the 625 kHz grid are the radio's own; GSM carriers and pieces of DAB
    /// blocks (three of them 4.03 MHz apart) are not.
    #[test]
    fn hackrf_spurs() {
        let step = [(3469.0, 20.0, -59.6), (3485.0, 40.0, -44.8), (3605.0, 20.0, -54.0), (932.0, 11.4, -44.4), (948.0, 11.4, -42.8), (956.0, 11.4, -45.6), (959.9971, 5.7, -44.2)];
        let grid = [(3592.5, 20.0, -50.2), (3597.5, 40.0, -47.0), (3598.75, 20.0, -52.1), (3646.875, 30.0, -50.1), (3653.125, 30.0, -50.1)];
        let real = [
            (935.7829, 125.7, -38.3),
            (938.9829, 114.3, -46.0),
            (943.5914, 120.0, -45.2),
            (953.9629, 1125.7, -45.4),
            (175.5212, 12.1, -47.8),
            (175.9939, 60.6, -41.4),
            (176.4182, 12.1, -48.2),
            (179.5515, 24.2, -45.6),
            (179.6242, 24.2, -45.2),
            (183.1394, 24.2, -46.2),
            (183.5879, 24.2, -45.6),
            (184.0182, 60.6, -45.5),
        ];
        let s: Vec<(f64, f64, f32)> = step.iter().chain(&grid).chain(&real).map(|&(mhz, khz, db)| (mhz * 1e6, khz * 1e3, db)).collect();
        let rel = relate(&s, None, &[(174e6, 240e6, 4e6), (925e6, 961e6, 4e6), (3400e6, 3800e6, 4e6)]);
        let (a, b) = (step.len(), step.len() + grid.len());
        assert!(rel[..a].iter().all(|r| matches!(r, Some((_, Relation::Spur(STEP_SPUR))))), "{:?}", &rel[..a]);
        assert!(rel[a..b].iter().all(|r| matches!(r, Some((_, Relation::Spur(GRID_SPUR))))), "{:?}", &rel[a..b]);
        assert_eq!(rel[b..], vec![None; real.len()]);
        // Three on the grid are not enough: round numbers happen.
        assert_eq!(relate(&s[a..a + 3], None, &[]), vec![None; 3]);
    }

    /// A real sweep in rtl_power CSV (one pass): `RELATE_CSV=sweep.csv cargo test -p sdr-session
    /// --release relate_csv -- --ignored --nocapture` prints each signal the room sweep would find
    /// (10 dB over its hop's floor) and what relate makes of it, with the hops' spacing as the step.
    #[test]
    #[ignore]
    fn relate_csv() {
        let text = std::fs::read_to_string(std::env::var("RELATE_CSV").expect("RELATE_CSV")).expect("read RELATE_CSV");
        let now = web_time::SystemTime::now();
        let rows: Vec<crate::sweep::Row> = text
            .lines()
            .map(|l| {
                let f: Vec<f64> = l.split(',').skip(2).map(|x| x.trim().parse().expect("number")).collect();
                crate::sweep::Row { start_hz: f[0] + f[2] / 2.0, step_hz: f[2], values: f[4..].iter().map(|&v| v as f32).collect(), samples: 0, started: now, ended: now }
            })
            .collect();
        let step = (rows[rows.len() - 1].start_hz - rows[0].start_hz) / (rows.len() - 1).max(1) as f64;
        let last = &rows[rows.len() - 1];
        let steps = [(rows[0].start_hz, last.start_hz + last.values.len() as f64 * last.step_hz, step)];
        let d = crate::activity::detect(&rows, 10.0, 0.0);
        let sigs: Vec<(f64, f64, f32)> = d.iter().map(|s| (s.center_hz(), s.width_hz(), s.peak_db)).collect();
        for (k, r) in relate(&sigs, None, &steps).iter().enumerate() {
            let (f, w, l) = sigs[k];
            let what = r.map_or(String::new(), |(p, rel)| rel.text(|i| sigs[i].0, p));
            println!("{:10.4} MHz {:7.1} kHz {:6.1} dB  {what}", f / 1e6, w / 1e3, l);
        }
    }
}
