//! Aviation SELCAL: a ground station calls one aircraft with two pairs of simultaneous tones, about
//! 1 s each with 0.2 s between, from 16 tones (A-S without I, N and O). The code is written AB-CD,
//! each pair in alphabetical order, no letter twice. Tones and timing as published for ARINC 714.
//!
//! The audio is cut into 100 ms blocks (10 Hz Goertzel bins; the closest tones are 34 Hz apart). A
//! block holds a pair when its two strongest tones carry most of the power and the third is weak.
//! A pair lasting 0.6-1.4 s, then another within 0.5 s, makes a call.

use sdr_dsp::tone::{ac_power, goertzel, goertzel_coef};

pub const TONES: [(char, f64); 16] = [
    ('A', 312.6),
    ('B', 346.7),
    ('C', 384.6),
    ('D', 426.6),
    ('E', 473.2),
    ('F', 524.8),
    ('G', 582.1),
    ('H', 645.7),
    ('J', 716.1),
    ('K', 794.3),
    ('L', 881.0),
    ('M', 977.2),
    ('P', 1083.9),
    ('Q', 1202.3),
    ('R', 1333.5),
    ('S', 1479.1),
];

const BLOCK_S: f64 = 0.1;
const MIN_BLOCKS: usize = 6;
const MAX_BLOCKS: usize = 14;
const MAX_GAP_BLOCKS: usize = 5;

type Pair = (usize, usize);

/// Audio in, codes ("AB-CD") out.
pub struct Selcal {
    coefs: [f32; 16],
    len: usize,
    buf: Vec<f32>,
    block: usize,
    /// The pair being heard: which, first block, blocks.
    cur: Option<(Pair, usize, usize)>,
    /// The last whole pair and the block after it ended.
    first: Option<(Pair, usize)>,
}

impl Selcal {
    pub fn new(rate: f64) -> Self {
        Self {
            coefs: TONES.map(|t| goertzel_coef(t.1, rate)),
            len: (BLOCK_S * rate) as usize,
            buf: Vec::new(),
            block: 0,
            cur: None,
            first: None,
        }
    }

    /// True while a pair is sounding.
    pub fn busy(&self) -> bool {
        self.cur.is_some()
    }

    fn pair(&self, x: &[f32]) -> Option<Pair> {
        let total = 2.0 * ac_power(x);
        let mut p: Vec<(f32, usize)> = self
            .coefs
            .iter()
            .enumerate()
            .map(|(i, &c)| (goertzel(x, c), i))
            .collect();
        p.sort_by(|a, b| b.0.total_cmp(&a.0));
        let ok = p[0].0 + p[1].0 > 0.6 * total && p[1].0 > 0.1 * p[0].0 && p[2].0 < 0.2 * p[1].0;
        ok.then(|| (p[0].1.min(p[1].1), p[0].1.max(p[1].1)))
    }

    pub fn process(&mut self, audio: &[f32], out: &mut Vec<String>) {
        self.buf.extend_from_slice(audio);
        let mut at = 0;
        while at + self.len <= self.buf.len() {
            let pair = self.pair(&self.buf[at..at + self.len]);
            at += self.len;
            match self.cur {
                Some((p, start, n)) if Some(p) == pair => self.cur = Some((p, start, n + 1)),
                cur => {
                    if let Some((p, start, n)) = cur
                        && (MIN_BLOCKS..=MAX_BLOCKS).contains(&n)
                    {
                        self.first = match self.first.take() {
                            Some((a, end))
                                if start - end <= MAX_GAP_BLOCKS
                                    && ![a.0, a.1].contains(&p.0)
                                    && ![a.0, a.1].contains(&p.1) =>
                            {
                                let l = |i: usize| TONES[i].0;
                                out.push(format!("{}{}-{}{}", l(a.0), l(a.1), l(p.0), l(p.1)));
                                None
                            }
                            _ => Some((p, self.block)),
                        };
                    }
                    self.cur = pair.map(|p| (p, self.block, 1));
                }
            }
            self.block += 1;
        }
        self.buf.drain(..at);
    }
}

/// The two pairs of `code` ("AB-CD") as tone frequencies, if it is a valid code.
pub fn tones(code: &str) -> Option<[(f64, f64); 2]> {
    let f = |c: char| TONES.iter().find(|t| t.0 == c).map(|t| t.1);
    let c: Vec<char> = code.chars().filter(|&c| c != '-').collect();
    let distinct = c.iter().enumerate().all(|(i, x)| !c[..i].contains(x));
    (c.len() == 4 && distinct && c[0] < c[1] && c[2] < c[3]).then_some(())?;
    Some([(f(c[0])?, f(c[1])?), (f(c[2])?, f(c[3])?)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        assert_eq!(tones("AB-CD"), Some([(312.6, 346.7), (384.6, 426.6)]));
        assert_eq!(tones("BA-CD"), None);
        assert_eq!(tones("AB-BD"), None);
        assert_eq!(tones("AI-CD"), None);
    }
}
