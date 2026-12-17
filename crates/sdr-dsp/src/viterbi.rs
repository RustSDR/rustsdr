//! Soft-decision Viterbi decoder for K=7 rate-1/2 convolutional codes, used both streaming
//! (Meteor LRPT) and on whole blocks (Inmarsat STD-C). A hard-decision caller feeds ±1.

/// 64-state decoder. Soft inputs: positive means coded bit 1. Path metrics are correlations
/// (higher is better), renormalised to a maximum of 0 every step.
pub struct Viterbi {
    metric: [f32; 64],
    decisions: Vec<u64>,
    out: [(f32, f32); 128],
}

impl Viterbi {
    /// `g1`, `g2`: generator taps on the 7-bit register whose bit 0 is the newest input; each
    /// pushed pair is (g1 output, g2 output). Every start state is equally likely.
    pub fn new(g1: u8, g2: u8) -> Self {
        let mut out = [(0.0, 0.0); 128];
        for (sr, o) in out.iter_mut().enumerate() {
            let s = |p: u8| if (sr as u8 & p).count_ones() & 1 == 1 { 1.0 } else { -1.0 };
            *o = (s(g1), s(g2));
        }
        Self { metric: [0.0; 64], decisions: Vec::new(), out }
    }

    /// Like `new`, but the encoder is known to start in `state` (the last six input bits).
    pub fn starting_at(g1: u8, g2: u8, state: usize) -> Self {
        let mut v = Self::new(g1, g2);
        v.metric = [-1e30; 64];
        v.metric[state] = 0.0;
        v
    }

    /// One add-compare-select step for a received symbol pair; ties keep the predecessor whose
    /// oldest bit is 0.
    #[inline]
    pub fn push(&mut self, a: f32, b: f32) {
        let mut next = [f32::MIN; 64];
        let mut dec = 0u64;
        for (ns, n) in next.iter_mut().enumerate() {
            let bit = ns & 1;
            for x in 0..2 {
                let s = (ns >> 1) | (x << 5);
                let (oa, ob) = self.out[(s << 1) | bit];
                let m = self.metric[s] + oa * a + ob * b;
                if m > *n {
                    *n = m;
                    if x == 1 {
                        dec |= 1 << ns;
                    } else {
                        dec &= !(1 << ns);
                    }
                }
            }
        }
        let max = next.iter().copied().fold(f32::MIN, f32::max);
        for (m, n) in self.metric.iter_mut().zip(next) {
            *m = n - max;
        }
        self.decisions.push(dec);
    }

    /// Current path metrics per state, for the caller to pick the traceback state.
    pub fn metric(&self) -> &[f32; 64] {
        &self.metric
    }

    /// Steps pushed but not yet released by `traceback`.
    pub fn pending(&self) -> usize {
        self.decisions.len()
    }

    /// Traces back from `state` and appends every decided bit except the last `hold`, which stay
    /// for the next call.
    pub fn traceback(&mut self, mut state: usize, hold: usize, out: &mut Vec<u8>) {
        let n = self.decisions.len();
        let keep = n.saturating_sub(hold);
        let start = out.len();
        out.resize(start + keep, 0);
        for i in (0..n).rev() {
            if i < keep {
                out[start + i] = (state & 1) as u8;
            }
            let x = ((self.decisions[i] >> state) & 1) as usize;
            state = (state >> 1) | (x << 5);
        }
        self.decisions.drain(..keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes with taps (g1, g2) from state 0, flips `errors` symbols, and decodes as a block.
    fn round_trip(g1: u8, g2: u8, errors: &[usize]) -> (Vec<u8>, Vec<u8>) {
        let bits: Vec<u8> = (0..400u32).map(|i| (((i * 7919) >> 3) & 1) as u8).collect();
        let mut sr = 0u8;
        let mut coded = Vec::new();
        for &b in &bits {
            sr = ((sr << 1) | b) & 0x7F;
            coded.push((sr & g1).count_ones() as u8 & 1);
            coded.push((sr & g2).count_ones() as u8 & 1);
        }
        for &e in errors {
            coded[e] ^= 1;
        }
        let mut v = Viterbi::starting_at(g1, g2, 0);
        for &[a, b] in coded.as_chunks::<2>().0 {
            let s = |c: u8| if c == 1 { 1.0 } else { -1.0 };
            v.push(s(a), s(b));
        }
        let m = v.metric();
        let best = (0..64).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap();
        let mut out = Vec::new();
        v.traceback(best, 0, &mut out);
        (out, bits)
    }

    #[test]
    fn decodes_both_polynomial_orders_through_bit_errors() {
        let errors = [10, 101, 250, 251, 480, 700];
        for (g1, g2) in [(0x4F, 0x6D), (0x6D, 0x4F)] {
            let (out, bits) = round_trip(g1, g2, &errors);
            assert_eq!(out, bits, "taps {g1:#x}/{g2:#x}");
        }
    }
}
