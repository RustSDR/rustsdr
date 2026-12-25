//! Emissions in a recording's spectrogram: where (frequency) and when (time) something rose above
//! the noise. The noise floor of each bin is its median over time, so a busy band does not raise
//! it; cells above it are joined into 2-D regions by hysteresis (a strong seed, grown through
//! weaker neighbours), regions are split where the frequency hops and merged across short gaps.
//! A bin whose median itself stands above its neighbours is on nearly all the time (a carrier, the
//! DC spike of a direct-conversion radio): it is reported once as a continuous emission instead of
//! as hundreds of bursts.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Emission {
    /// From the recording's start.
    pub t0_s: f64,
    pub t1_s: f64,
    /// Absolute RF (centre + offset).
    pub f_lo_hz: f64,
    pub f_hi_hz: f64,
    pub peak_db: f32,
    pub snr_db: f32,
    /// On for (nearly) the whole recording: a carrier, a broadcast, the DC spike.
    #[serde(default)]
    pub continuous: bool,
}

/// Columns of the empty part past a file's end hold this or less.
const EMPTY_DB: f32 = -150.0;
/// Seeds stand this far above the median cell, in units of the noise's one-in-a-million tail;
/// regions grow through cells above `LO` of it.
const HI: f32 = 1.15;
const LO: f32 = 0.75;
/// A region this much (dB) weaker than one it lies within in time is that one's splatter.
const SPLATTER_DB: f32 = 25.0;
/// A bin's floor this far (dB) above the floor around it: on all the time.
const CONTINUOUS_DB: f32 = 6.0;

struct Region {
    c0: usize,
    c1: usize,
    b0: usize,
    b1: usize,
    peak: f32,
    snr: f32,
}

/// `cols[c][b]`: power in dB of column c (time), bin b (frequency, lowest first, FFT-shifted).
/// `col_s`: seconds per column; `bin_hz`: Hz per bin; `f_lo_hz`: RF of bin 0.
/// Noise floor per bin estimated robustly (median over time); 2-D connected regions above it
/// (hysteresis), merged across short gaps, split where frequency jumps; strongest first.
pub fn detect(cols: &[Vec<f32>], col_s: f64, bin_hz: f64, f_lo_hz: f64) -> Vec<Emission> {
    let nb = cols.first().map_or(0, Vec::len);
    let nc = cols
        .iter()
        .take_while(|c| c.len() == nb && c.iter().any(|&v| v > EMPTY_DB))
        .count();
    if nc < 3 || nb < 8 {
        return Vec::new();
    }
    // Smoothed over 3 bins (a mean of dB values): steadier cells, edges move by at most one bin.
    let mut s = vec![0f32; nc * nb];
    for (c, col) in cols[..nc].iter().enumerate() {
        let row = &mut s[c * nb..(c + 1) * nb];
        for b in 0..nb {
            let (l, r) = (col[b.saturating_sub(1)], col[(b + 1).min(nb - 1)]);
            row[b] = (l + col[b] + r) / 3.0;
        }
    }
    let mut tmp = vec![0f32; nc];
    let floor: Vec<f32> = (0..nb)
        .map(|b| {
            tmp.iter_mut()
                .enumerate()
                .for_each(|(c, v)| *v = s[c * nb + b]);
            quantile(&mut tmp, 0.5)
        })
        .collect();

    // Continuous: a bin's floor above the median floor of the bins around it.
    let w = (nb / 4).max(8);
    let mut win = Vec::with_capacity(2 * w + 1);
    let lift: Vec<f32> = (0..nb)
        .map(|b| {
            win.clear();
            win.extend_from_slice(&floor[b.saturating_sub(w)..(b + w + 1).min(nb)]);
            floor[b] - quantile(&mut win, 0.5)
        })
        .collect();
    let mut out = Vec::new();
    let mut b = 0;
    while b < nb {
        if lift[b] <= CONTINUOUS_DB / 2.0 {
            b += 1;
            continue;
        }
        let e = (b..nb)
            .find(|&k| lift[k] <= CONTINUOUS_DB / 2.0)
            .unwrap_or(nb);
        let top = lift[b..e].iter().copied().fold(f32::MIN, f32::max);
        if top > CONTINUOUS_DB {
            let peak = (b..e).map(|k| floor[k]).fold(f32::MIN, f32::max);
            out.push(Emission {
                t0_s: 0.0,
                t1_s: nc as f64 * col_s,
                f_lo_hz: f_lo_hz + (b as f64 - 0.5) * bin_hz,
                f_hi_hz: f_lo_hz + (e as f64 - 0.5) * bin_hz,
                peak_db: peak,
                snr_db: top,
                continuous: true,
            });
        }
        b = e;
    }

    // The noise spread from a sample of the cells (the lower half is noise even in a busy band).
    let step = (nc * nb / 200_000).max(1);
    let mut d: Vec<f32> = (0..nc * nb)
        .step_by(step)
        .map(|i| s[i] - floor[i % nb])
        .collect();
    let med = quantile(&mut d, 0.5);
    let (down, up) = (
        (med - quantile(&mut d, 0.1)).max(0.1),
        (quantile(&mut d, 0.9) - med).max(0.1),
    );
    // How far a one-in-a-million noise cell reaches above the median, from both spreads: this fits
    // one FFT bin (a light upper tail), the strongest of several, and averaged (Gaussian) cells.
    let tail = (7.1 * up - 3.4 * down).max(1.5 * down);
    let (hi, lo) = (med + HI * tail, med + LO * tail);
    // A continuous bin's own fluctuations are not bursts: it needs a margin on top.
    let extra: Vec<f32> = lift
        .iter()
        .map(|&l| {
            if l > CONTINUOUS_DB / 2.0 {
                l.max(CONTINUOUS_DB)
            } else {
                0.0
            }
        })
        .collect();
    // 0 below, 1 above the low level, 2 a seed; 3 visited.
    let mut m: Vec<u8> = s
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = v - floor[i % nb] - extra[i % nb];
            if x > hi {
                2
            } else if x > lo {
                1
            } else {
                0
            }
        })
        .collect();

    let mut regions = Vec::new();
    let mut stack = Vec::new();
    let mut cells: Vec<(usize, usize)> = Vec::new();
    for start in 0..m.len() {
        if m[start] != 2 {
            continue;
        }
        cells.clear();
        m[start] = 3;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (c, b) = (i / nb, i % nb);
            cells.push((c, b));
            for dc in -1i32..=1 {
                for db in -1i32..=1 {
                    let (cc, bb) = (c as i32 + dc, b as i32 + db);
                    if cc < 0 || bb < 0 || cc >= nc as i32 || bb >= nb as i32 {
                        continue;
                    }
                    let j = cc as usize * nb + bb as usize;
                    if m[j] == 1 || m[j] == 2 {
                        m[j] = 3;
                        stack.push(j);
                    }
                }
            }
        }
        if cells.len() < 3 {
            continue;
        }
        split_hops(&mut cells, cols, &s, &floor, nb, &mut regions);
    }

    // Merge pieces of one transmission: the same channel across a short gap, or side by side at
    // the same time (split by a continuous bin's margin).
    let gap = ((0.01 / col_s).ceil() as usize).max(2);
    regions.sort_by_key(|r| r.c0);
    loop {
        let mut merged = false;
        'outer: for i in 0..regions.len() {
            for j in i + 1..regions.len() {
                let (a, b) = (&regions[i], &regions[j]);
                let width = |r: &Region| r.b1 - r.b0 + 1;
                let len = |r: &Region| r.c1 - r.c0 + 1;
                let f_ov = a.b1.min(b.b1) as i64 - a.b0.max(b.b0) as i64 + 1;
                let t_ov = a.c1.min(b.c1) as i64 - a.c0.max(b.c0) as i64 + 1;
                let same_channel = f_ov * 2 >= width(a).min(width(b)) as i64 && -t_ov <= gap as i64;
                let side_by_side = t_ov * 2 >= len(a).min(len(b)) as i64 && -f_ov <= 2;
                if same_channel || side_by_side {
                    let b = regions.remove(j);
                    let a = &mut regions[i];
                    (a.c0, a.c1, a.b0, a.b1) = (
                        a.c0.min(b.c0),
                        a.c1.max(b.c1),
                        a.b0.min(b.b0),
                        a.b1.max(b.b1),
                    );
                    (a.peak, a.snr) = (a.peak.max(b.peak), a.snr.max(b.snr));
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            break;
        }
    }
    // A strong burst's edges splatter across the band: a much weaker region that lies within one's
    // time span is that splatter, not another sender.
    let splatter = |r: &Region| {
        regions
            .iter()
            .any(|a| a.c0 <= r.c0 + 1 && r.c1 <= a.c1 + 1 && a.peak - r.peak >= SPLATTER_DB)
    };
    let keep: Vec<bool> = regions.iter().map(|r| !splatter(r)).collect();
    out.extend(
        regions
            .iter()
            .zip(keep)
            .filter(|(_, k)| *k)
            .map(|(r, _)| r)
            .map(|r| Emission {
                t0_s: r.c0 as f64 * col_s,
                t1_s: (r.c1 + 1) as f64 * col_s,
                f_lo_hz: f_lo_hz + (r.b0 as f64 - 0.5) * bin_hz,
                f_hi_hz: f_lo_hz + (r.b1 as f64 + 0.5) * bin_hz,
                peak_db: r.peak,
                snr_db: r.snr,
                continuous: false,
            }),
    );
    out.sort_by(|a, b| b.peak_db.total_cmp(&a.peak_db));
    out
}

/// One connected region's cells as regions, split where the band of one column hardly overlaps
/// the next (a frequency hop).
fn split_hops(
    cells: &mut [(usize, usize)],
    cols: &[Vec<f32>],
    s: &[f32],
    floor: &[f32],
    nb: usize,
    out: &mut Vec<Region>,
) {
    cells.sort_unstable();
    // Per column: (column, lowest bin, highest bin, peak dB, best SNR, cells).
    let mut per: Vec<(usize, usize, usize, f32, f32, usize)> = Vec::new();
    for &(c, b) in cells.iter() {
        let (p, x) = (cols[c][b], s[c * nb + b] - floor[b]);
        match per.last_mut() {
            Some(e) if e.0 == c => {
                (e.1, e.2, e.3, e.4, e.5) =
                    (e.1.min(b), e.2.max(b), e.3.max(p), e.4.max(x), e.5 + 1);
            }
            _ => per.push((c, b, b, p, x, 1)),
        }
    }
    // A lone noise cell touching the start or end is not part of it.
    while per.len() > 2 && per[0].5 == 1 && per[1].5 > 2 {
        per.remove(0);
    }
    while per.len() > 2 && per[per.len() - 1].5 == 1 && per[per.len() - 2].5 > 2 {
        per.pop();
    }
    let mut cur: Option<Region> = None;
    for &(c, b0, b1, p, x, _) in &per {
        if cur.is_some() {
            let (q0, q1) = prev_band(&per, c);
            let ov = q1.min(b1) as i64 - q0.max(b0) as i64 + 1;
            if ov * 2 < (q1 - q0 + 1).min(b1 - b0 + 1) as i64 {
                out.push(cur.take().unwrap());
            }
        }
        match &mut cur {
            Some(r) => {
                (r.c1, r.b0, r.b1, r.peak, r.snr) =
                    (c, r.b0.min(b0), r.b1.max(b1), r.peak.max(p), r.snr.max(x));
            }
            None => {
                cur = Some(Region {
                    c0: c,
                    c1: c,
                    b0,
                    b1,
                    peak: p,
                    snr: x,
                })
            }
        }
    }
    out.extend(cur);
}

/// The band of the column before `c` in `per`.
fn prev_band(per: &[(usize, usize, usize, f32, f32, usize)], c: usize) -> (usize, usize) {
    let i = per.partition_point(|e| e.0 < c);
    per.get(i.saturating_sub(1)).map_or((0, 0), |e| (e.1, e.2))
}

/// The `q` quantile (0..1) of `v`, reordering it.
pub(crate) fn quantile(v: &mut [f32], q: f64) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let k = ((v.len() - 1) as f64 * q).round() as usize;
    *v.select_nth_unstable_by(k, f32::total_cmp).1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spectrogram of noise: each cell the dB of an exponential power (one FFT bin), or the
    /// strongest of `max_of` such cells, around -100 dB; plus `add` (column, bin, linear power).
    fn spectrogram(
        nc: usize,
        nb: usize,
        max_of: usize,
        seed: u64,
        add: impl Fn(usize, usize) -> f32,
    ) -> Vec<Vec<f32>> {
        let mut x = seed.max(1);
        let mut u = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            ((x >> 11) as f64 + 1.0) / (1u64 << 53) as f64
        };
        (0..nc)
            .map(|c| {
                (0..nb)
                    .map(|b| {
                        let n = (0..max_of).map(|_| -u().ln()).fold(0.0, f64::max) as f32 * 1e-10;
                        10.0 * (n + add(c, b) * 1e-10).log10()
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn noise_alone_gives_nothing() {
        for (max_of, seed) in [(1, 1), (4, 2), (16, 3), (1, 4), (36, 5), (64, 6)] {
            let s = spectrogram(1500, 256, max_of, seed, |_, _| 0.0);
            let e = detect(&s, 0.01, 1000.0, 0.0);
            assert!(e.is_empty(), "max of {max_of}: {e:?}");
        }
    }

    #[test]
    fn bursts_at_known_times_and_frequencies() {
        // (first column, columns, first bin, bins, power over noise)
        let bursts = [
            (100, 20, 40, 12, 30.0),
            (400, 5, 150, 6, 10.0),
            (700, 60, 200, 30, 100.0),
            (1200, 2, 90, 4, 50.0),
        ];
        for max_of in [1, 4] {
            let s = spectrogram(1500, 256, max_of, 7, |c, b| {
                bursts
                    .iter()
                    .filter(|&&(c0, n, b0, w, _)| {
                        (c0..c0 + n).contains(&c) && (b0..b0 + w).contains(&b)
                    })
                    .map(|t| t.4)
                    .sum()
            });
            let (col_s, bin_hz, f0) = (0.01, 1000.0, 868e6);
            let e = detect(&s, col_s, bin_hz, f0);
            assert_eq!(e.len(), bursts.len(), "{e:#?}");
            for &(c0, n, b0, w, _) in &bursts {
                let t0 = c0 as f64 * col_s;
                let f_lo = f0 + (b0 as f64 - 0.5) * bin_hz;
                let f_hi = f0 + ((b0 + w) as f64 - 0.5) * bin_hz;
                let hit = e
                    .iter()
                    .find(|x| (x.t0_s - t0).abs() < col_s * 0.99)
                    .unwrap_or_else(|| panic!("no burst at {t0}: {e:#?}"));
                assert!(
                    (hit.t1_s - (c0 + n) as f64 * col_s).abs() < col_s * 0.99,
                    "{hit:?}"
                );
                assert!(
                    (hit.f_lo_hz - f_lo).abs() < 2.0 * bin_hz
                        && (hit.f_hi_hz - f_hi).abs() < 2.0 * bin_hz,
                    "{hit:?} vs {f_lo}..{f_hi}"
                );
                assert!(!hit.continuous);
            }
            // Strongest first.
            assert!(e.windows(2).all(|w| w[0].peak_db >= w[1].peak_db));
        }
    }

    #[test]
    fn a_hop_gives_separate_emissions() {
        // 10 columns in one channel, then 10 in the channel right next to it.
        let s = spectrogram(400, 256, 1, 11, |c, b| {
            if ((100..110).contains(&c) && (100..112).contains(&b))
                || ((110..120).contains(&c) && (112..124).contains(&b))
            {
                100.0
            } else {
                0.0
            }
        });
        let e = detect(&s, 0.01, 1000.0, 0.0);
        assert_eq!(e.len(), 2, "{e:#?}");
        let mut e = e;
        e.sort_by(|a, b| a.t0_s.total_cmp(&b.t0_s));
        assert!(
            (e[0].t1_s - 1.1).abs() < 0.0099 && (e[1].t0_s - 1.1).abs() < 0.0099,
            "{e:#?}"
        );
    }

    #[test]
    fn short_gaps_merge_and_long_ones_do_not() {
        // Pulses 3 columns on, 1 off (one transmission), then a second one 50 columns later.
        let s = spectrogram(400, 128, 1, 5, |c, b| {
            if (50..58).contains(&b)
                && (((100..140).contains(&c) && c % 4 != 3) || (190..200).contains(&c))
            {
                50.0
            } else {
                0.0
            }
        });
        let e = detect(&s, 0.001, 1000.0, 0.0);
        assert_eq!(e.len(), 2, "{e:#?}");
    }

    #[test]
    fn a_strong_bursts_splatter_is_not_a_sender() {
        // A burst 50 dB up, with splatter 20 dB up elsewhere during it, and a weak burst on its own.
        let s = spectrogram(400, 256, 1, 21, |c, b| match (c, b) {
            (100..110, 100..120) => 100_000.0,
            (100..110, 200..204) => 100.0,
            (300..310, 200..204) => 100.0,
            _ => 0.0,
        });
        let e = detect(&s, 0.01, 1000.0, 0.0);
        assert_eq!(e.len(), 2, "{e:#?}");
        assert!(e.iter().any(|x| (x.t0_s - 3.0).abs() < 0.02));
    }

    #[test]
    fn the_dc_spike_and_a_steady_line_are_reported_once() {
        // A single-bin spike at DC and a 3-bin line, both on the whole time, and one burst.
        let s = spectrogram(2000, 256, 1, 13, |c, b| match b {
            128 => 200.0,
            40..=42 => 30.0,
            _ if (500..520).contains(&c) && (180..190).contains(&b) => 100.0,
            _ => 0.0,
        });
        let e = detect(&s, 0.01, 1000.0, 0.0);
        let cont: Vec<&Emission> = e.iter().filter(|x| x.continuous).collect();
        assert_eq!(cont.len(), 2, "{e:#?}");
        assert!(
            cont.iter()
                .any(|x| x.f_lo_hz <= 128_000.0 && x.f_hi_hz >= 128_000.0)
        );
        assert!(
            cont.iter()
                .all(|x| x.t0_s == 0.0 && (x.t1_s - 20.0).abs() < 1e-9)
        );
        assert_eq!(e.iter().filter(|x| !x.continuous).count(), 1, "{e:#?}");
    }

    /// A 33 s, 2 MS/s recording's spectrogram as the command line makes it (512 bins, 8 ms columns).
    #[test]
    fn fast_enough() {
        let s = spectrogram(4125, 512, 16, 17, |c, b| {
            if c % 500 < 20 && (100..140).contains(&b) {
                100.0
            } else {
                0.0
            }
        });
        let t = std::time::Instant::now();
        let e = detect(&s, 0.008, 3906.25, 0.0);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!(e.len(), 9, "{e:#?}");
        eprintln!("detect: {ms:.1} ms");
        if !cfg!(debug_assertions) {
            assert!(ms < 100.0, "{ms:.1} ms");
        }
    }
}
