//! Is the winner of a search a location, or just the best of a bad lot?
//!
//! A search scores many flight pairs, at most one of which is right; the rest are wrong by
//! construction and scored against the same audio, so their scores are the null distribution for
//! this recording. Above a high threshold the wrong-pair scores are taken to have an exponential
//! tail with mean excess m, fitted on the k best wrong pairs; the gap between the two largest values
//! of such a tail is itself exponential with mean m, so the chance that a wrong winner would lead
//! the best other wrong pair by the observed gap is p = exp(−gap / m). Pairs sharing a flight with
//! the winner are left out of the null, since they carry part of its signal.
// Ported from dopplertrack (verdict.py), Copyright (c) 2026 MacCallister Higgins, MIT License (notice in lib.rs).

use crate::search::ResultRow;
use std::collections::BTreeSet;

pub const LOCATED_P: f64 = 0.1;
pub const AMBIGUOUS_P: f64 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Located,
    Ambiguous,
    NoMatch,
    /// Too few wrong pairs to judge the winner against.
    Insufficient,
}

impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Outcome::Located => "located",
            Outcome::Ambiguous => "ambiguous",
            Outcome::NoMatch => "no match",
            Outcome::Insufficient => "insufficient",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Verdict {
    pub outcome: Outcome,
    /// Chance a wrong winner would lead the next wrong pair by this gap.
    pub p: f64,
    /// Winner score − best wrong pair score.
    pub gap: f64,
    /// Mean excess of the k best wrong pairs over the threshold.
    pub tail_width: f64,
    pub threshold: f64,
    pub k: usize,
    pub n_pairs: usize,
    pub n_null: usize,
    pub winner: Option<ResultRow>,
}

impl std::fmt::Display for Verdict {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match (&self.winner, self.outcome) {
            (None, _) => write!(f, "verdict: no match (no flight pair fits the recording)"),
            (Some(_), Outcome::Insufficient) => write!(f, "verdict: insufficient ({} wrong pairs is too few to judge the winner against)", self.n_null),
            (Some(w), o) => write!(
                f,
                "verdict: {} (p = {:.2}): {}/{} scores {:.2}, {:.2} above the best other pair; the {} best wrong pairs of {} spread {:.2} above {:.2}",
                o.label(),
                self.p,
                w.icao1,
                w.icao2,
                w.score,
                self.gap,
                self.k,
                self.n_null,
                self.tail_width,
                self.threshold
            ),
        }
    }
}

/// Judges the top pair of a search result: located (p < 0.1), ambiguous (p < 0.5) or no match;
/// no rows at all is no match.
pub fn verdict(rows: &[ResultRow]) -> Verdict {
    let mut seen = BTreeSet::new();
    let mut best: Vec<&ResultRow> = rows.iter().collect();
    best.sort_by(|a, b| b.score.total_cmp(&a.score));
    best.retain(|r| seen.insert((r.icao1.clone(), r.icao2.clone())));
    let empty = |outcome, k, n_null, winner| Verdict { outcome, p: f64::NAN, gap: f64::NAN, tail_width: f64::NAN, threshold: f64::NAN, k, n_pairs: best.len(), n_null, winner };
    let Some(&w) = best.first() else {
        return empty(Outcome::NoMatch, 0, 0, None);
    };
    let null: Vec<f64> = best.iter().filter(|r| r.icao1 != w.icao1 && r.icao2 != w.icao2).map(|r| r.score).collect();
    let k = ((0.05 * null.len() as f64).round_ties_even() as usize).clamp(15, 100);
    if null.len() < k + 5 {
        return empty(Outcome::Insufficient, k, null.len(), Some(w.clone()));
    }
    let u = null[k];
    let m = null[..k].iter().map(|s| s - u).sum::<f64>() / k as f64;
    let gap = w.score - null[0];
    let p = if m > 0.0 {
        (-gap.max(0.0) / m).exp()
    } else if gap > 0.0 {
        0.0
    } else {
        1.0
    };
    let outcome = if p < LOCATED_P {
        Outcome::Located
    } else if p < AMBIGUOUS_P {
        Outcome::Ambiguous
    } else {
        Outcome::NoMatch
    };
    Verdict { outcome, p, gap, tail_width: m, threshold: u, k, n_pairs: best.len(), n_null: null.len(), winner: Some(w.clone()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(icao1: String, icao2: String, score: f64) -> ResultRow {
        ResultRow {
            lat: 0.0,
            lon: 0.0,
            elev: 0.0,
            seg1: 0,
            seg2: Some(1),
            icao1,
            icao2,
            t_heard1: 0.0,
            d1: 0.0,
            v1: 0.0,
            d2: 0.0,
            v2: 0.0,
            score,
            s1: score,
            s2: 0.0,
            shift: 0.0,
            score12: None,
            extra: Vec::new(),
            extra_icao: Vec::new(),
        }
    }

    /// Wrong pairs with an exponential tail of width 0.5 above 10 (deterministic quantiles), and a winner.
    fn table(n: usize, winner: Option<f64>) -> Vec<ResultRow> {
        let mut rows: Vec<ResultRow> = (0..n).map(|i| row(format!("a{i:05x}"), format!("b{i:05x}"), 10.0 - 0.5 * (1.0 - (i as f64 + 0.5) / n as f64).ln())).collect();
        if let Some(s) = winner {
            rows.push(row("ffffff".into(), "eeeeee".into(), s));
        }
        rows
    }

    #[test]
    fn exponential_null_located_versus_lost_in_the_crowd() {
        let null_max = table(5000, None).iter().map(|r| r.score).fold(0.0, f64::max);
        let far = verdict(&table(5000, Some(null_max + 3.0)));
        assert!(far.outcome == Outcome::Located && far.p < 0.01 && (far.tail_width - 0.5).abs() < 0.15, "{far}");
        let near = verdict(&table(5000, Some(null_max + 0.05)));
        assert!(near.outcome == Outcome::NoMatch && near.p > 0.8, "{near}");
        let mid = verdict(&table(5000, Some(null_max + 0.6)));
        assert_eq!(mid.outcome, Outcome::Ambiguous, "{mid}");
    }

    #[test]
    fn sharers_leave_the_null_and_small_tables_are_insufficient() {
        let mut t = table(2000, Some(16.0));
        let v = verdict(&t);
        t.push(row("ffffff".into(), "b00001".into(), 15.9));
        let v2 = verdict(&t);
        assert_eq!((v2.n_null, v2.outcome), (v.n_null, Outcome::Located));
        assert_eq!(verdict(&table(12, Some(10.0))).outcome, Outcome::Insufficient);
        assert_eq!(verdict(&[]).outcome, Outcome::NoMatch);
        // a second, worse point of every pair counts once
        let mut dup = table(1000, Some(16.0));
        dup.extend(table(1000, None).into_iter().map(|mut r| {
            r.score -= 0.1;
            r
        }));
        assert_eq!(verdict(&dup).n_null, 1000);
    }
}
