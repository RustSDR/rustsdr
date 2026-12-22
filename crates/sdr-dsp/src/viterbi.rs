//! Soft-decision Viterbi decoding of convolutional codes. [`Trellis`] is the add-compare-select
//! core for any code of constraint length up to 7 and rate 1/n (DAB, DRM, DVB-T); [`Viterbi`] is
//! the K=7 rate-1/2 decoder on it, used both streaming (Meteor LRPT) and on whole blocks (Inmarsat
//! STD-C). A hard-decision caller feeds ±1.

/// Path metrics and decisions for a code of constraint length `k` (≤ 7). A state is the last
/// `k − 1` input bits, the newest in the top bit: the predecessors of `ns` are `ns << 1` (masked)
/// and that `| 1`, and `ns`'s top bit is the input that led to it. Metrics are correlations
/// (higher is better), renormalised to a maximum of 0 every step; ties keep the predecessor whose
/// oldest bit is 0.
pub struct Trellis {
    k: u32,
    /// The code word (an index into the branch metrics) per (next state, predecessor's low bit).
    words: [[u8; 2]; 64],
    metric: [f32; 64],
    decisions: Vec<u64>,
}

impl Trellis {
    /// `word(state, input)`: the code word sent on leaving `state` with `input`, bit `b` being
    /// the code's `b`th output. Every start state is equally likely.
    pub fn new(k: u32, word: impl Fn(usize, usize) -> u8) -> Self {
        assert!((2..=7).contains(&k), "constraint length 2..=7");
        let mask = (1 << (k - 1)) - 1;
        let words = std::array::from_fn(|ns| std::array::from_fn(|x| word(((ns << 1) & mask) | x, ns >> (k - 2))));
        Self { k, words, metric: [0.0; 64], decisions: Vec::new() }
    }

    /// Like `new`, with `word` taking the state numbered the other way round: the newest bit at
    /// the bottom (`state << 1 | input` is the encoder register).
    pub fn newest_low(k: u32, word: impl Fn(usize, usize) -> u8) -> Self {
        Self::new(k, |s, x| word(reverse(s, k), x))
    }

    fn states(&self) -> usize {
        1 << (self.k - 1)
    }

    /// The encoder is known to start in `state`.
    pub fn start_at(&mut self, state: usize) {
        self.metric = [f32::NEG_INFINITY; 64];
        self.metric[state] = 0.0;
    }

    /// Branch metrics per code word from the soft values of one step (positive means bit 0; a
    /// punctured bit is 0.0): `bm[w]` adds each value whose bit in `w` is 0 and subtracts the rest.
    pub fn branch_metrics(soft: &[f32], bm: &mut [f32]) {
        for (w, m) in bm.iter_mut().enumerate() {
            *m = soft.iter().enumerate().map(|(b, &v)| if w >> b & 1 == 0 { v } else { -v }).sum();
        }
    }

    /// One add-compare-select step; `bm` holds a metric per code word.
    #[inline]
    pub fn step(&mut self, bm: &[f32]) {
        let n = self.states();
        let mask = n - 1;
        let mut next = [f32::NEG_INFINITY; 64];
        let mut dec = 0u64;
        for (ns, nm) in next[..n].iter_mut().enumerate() {
            let s0 = (ns << 1) & mask;
            let [w0, w1] = self.words[ns];
            let (m0, m1) = (self.metric[s0] + bm[w0 as usize], self.metric[s0 | 1] + bm[w1 as usize]);
            if m1 > m0 {
                *nm = m1;
                dec |= 1 << ns;
            } else {
                *nm = m0;
            }
        }
        let top = next[..n].iter().copied().fold(f32::NEG_INFINITY, f32::max);
        for (m, x) in self.metric[..n].iter_mut().zip(&next[..n]) {
            *m = x - top;
        }
        self.decisions.push(dec);
    }

    /// Current path metrics per state.
    pub fn metric(&self) -> &[f32] {
        &self.metric[..self.states()]
    }

    /// The state with the best metric.
    pub fn best(&self) -> usize {
        (0..self.states()).max_by(|&a, &b| self.metric[a].total_cmp(&self.metric[b])).unwrap_or(0)
    }

    /// Steps taken but not yet released by `traceback`.
    pub fn pending(&self) -> usize {
        self.decisions.len()
    }

    /// Traces back from `state` and appends every decided bit except the last `hold`, which stay
    /// for the next call.
    pub fn traceback(&mut self, mut state: usize, hold: usize, out: &mut Vec<u8>) {
        let (n, top, mask) = (self.decisions.len(), self.k - 2, self.states() - 1);
        let keep = n.saturating_sub(hold);
        let start = out.len();
        out.resize(start + keep, 0);
        for i in (0..n).rev() {
            if i < keep {
                out[start + i] = (state >> top) as u8;
            }
            state = ((state << 1) & mask) | (self.decisions[i] >> state & 1) as usize;
        }
        self.decisions.drain(..keep);
    }
}

/// The `k − 1` state bits of `s` in reverse order: between [`Trellis::newest_low`] numbering and
/// [`Trellis`]'s.
pub fn reverse(s: usize, k: u32) -> usize {
    (s as u8).reverse_bits() as usize >> (9 - k)
}

/// K=7 rate-1/2 decoder whose state numbering has the newest bit at the bottom (the reverse of
/// [`Trellis`]'s). Soft inputs: positive means coded bit 1.
pub struct Viterbi(Trellis);

fn rev6(s: usize) -> usize {
    reverse(s, 7)
}

impl Viterbi {
    /// `g1`, `g2`: generator taps on the 7-bit register whose bit 0 is the newest input; each
    /// pushed pair is (g1 output, g2 output). Every start state is equally likely.
    pub fn new(g1: u8, g2: u8) -> Self {
        Self(Trellis::newest_low(7, |s, x| {
            let sr = (s << 1 | x) as u8;
            ((sr & g1).count_ones() & 1) as u8 | (((sr & g2).count_ones() & 1) as u8) << 1
        }))
    }

    /// Like `new`, but the encoder is known to start in `state` (the last six input bits).
    pub fn starting_at(g1: u8, g2: u8, state: usize) -> Self {
        let mut v = Self::new(g1, g2);
        v.0.start_at(rev6(state));
        v
    }

    /// One add-compare-select step for a received symbol pair.
    #[inline]
    pub fn push(&mut self, a: f32, b: f32) {
        // Code word bit set means coded bit 1, which positive soft values favour.
        self.0.step(&[-a - b, a - b, b - a, a + b]);
    }

    /// Current path metrics per state, for the caller to pick the traceback state.
    pub fn metric(&self) -> [f32; 64] {
        let m = self.0.metric();
        std::array::from_fn(|s| m[rev6(s)])
    }

    /// Steps pushed but not yet released by `traceback`.
    pub fn pending(&self) -> usize {
        self.0.pending()
    }

    /// Traces back from `state` and appends every decided bit except the last `hold`, which stay
    /// for the next call.
    pub fn traceback(&mut self, state: usize, hold: usize, out: &mut Vec<u8>) {
        self.0.traceback(rev6(state), hold, out);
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
