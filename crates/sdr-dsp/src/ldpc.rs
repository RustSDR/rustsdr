//! Sum-product (belief propagation) LDPC decoder for codes where every bit is in three checks
//! (FT8/FT4 and JS8 LDPC(174,·)). The code is given by its check table.

/// Number of unsatisfied parity checks. `checks[r]` lists check r's bits as (bit, slot).
pub fn failed_checks(checks: &[Vec<(usize, usize)>], cw: &[u8]) -> usize {
    checks.iter().filter(|row| row.iter().fold(0, |a, (n, _)| a ^ cw[*n]) == 1).count()
}

/// Belief propagation. `checks[r]` lists check r's bits as (bit, slot), slot being which of the
/// bit's three checks r is. `llr` > 0 means bit 1. Returns the codeword and the number of hard
/// errors (decoded bits that disagree with the sign of their LLR).
pub fn decode<const N: usize>(checks: &[Vec<(usize, usize)>], llr: &[f32; N], max_iter: usize) -> Option<([u8; N], usize)> {
    // Check → bit messages, in log(P0/P1).
    let mut to_bit = [[0f32; 3]; N];
    let mut cw = [0u8; N];
    let (mut best_fail, mut stale) = (usize::MAX, 0);
    for iter in 0..=max_iter {
        let z: [f32; N] = std::array::from_fn(|n| -llr[n] + to_bit[n].iter().sum::<f32>());
        for n in 0..N {
            cw[n] = (z[n] <= 0.0) as u8;
        }
        let fails = failed_checks(checks, &cw);
        if fails == 0 {
            if cw.iter().all(|b| *b == 0) {
                return None;
            }
            let nh = (0..N).filter(|&n| (llr[n] > 0.0) as u8 != cw[n]).count();
            return Some((cw, nh));
        }
        if fails < best_fail {
            (best_fail, stale) = (fails, 0);
        } else {
            stale += 1;
        }
        if iter >= 10 && stale >= 5 && fails > 15 {
            return None;
        }
        // Check → bit messages from bit → check messages (z minus this check's own contribution).
        let mut next = [[0f32; 3]; N];
        for row in checks {
            let th: Vec<f32> = row.iter().map(|(n, slot)| ((z[*n] - to_bit[*n][*slot]) / 2.0).tanh()).collect();
            for (k, (n, slot)) in row.iter().enumerate() {
                let prod: f32 = th.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, v)| v).product();
                next[*n][*slot] = 2.0 * prod.clamp(-0.999_999, 0.999_999).atanh();
            }
        }
        to_bit = next;
    }
    None
}

/// Normalised min-sum belief propagation for any LDPC code given by its parity checks (the
/// flowgraph's LDPC block, DVB-S2): each check tells each of its bits the sign product and the
/// smallest magnitude of its other bits, times 0.75, until every check holds. The checks are kept
/// as one flat edge list, so a 64 800-bit code costs no allocation per check.
pub struct MinSum {
    n: usize,
    /// Check `c`'s bits are `bits[start[c]..start[c + 1]]`.
    start: Vec<usize>,
    bits: Vec<u32>,
}

impl MinSum {
    /// `n` bits; each check lists its bit positions (all below `n`).
    pub fn new(n: usize, checks: &[Vec<usize>]) -> Self {
        let mut start = Vec::with_capacity(checks.len() + 1);
        start.push(0);
        let mut bits = Vec::with_capacity(checks.iter().map(Vec::len).sum());
        for c in checks {
            bits.extend(c.iter().map(|&b| b as u32));
            start.push(bits.len());
        }
        Self { n, start, bits }
    }

    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Whether every check holds on hard bits `cw`.
    pub fn holds(&self, cw: &[u8]) -> bool {
        self.start.windows(2).all(|w| self.bits[w[0]..w[1]].iter().fold(0, |a, &b| a ^ cw[b as usize]) == 0)
    }

    /// `llr` > 0 means bit 1. The codeword once every check holds, checked before each of up to
    /// `max_iter` rounds; `None` if it never does.
    pub fn decode(&self, llr: &[f32], max_iter: usize) -> Option<Vec<u8>> {
        let mut msg = vec![0f32; self.bits.len()];
        let mut total = vec![0f32; self.n];
        let mut hard = vec![0u8; self.n];
        for _ in 0..=max_iter {
            total.copy_from_slice(&llr[..self.n]);
            for (&b, &m) in self.bits.iter().zip(&msg) {
                total[b as usize] += m;
            }
            hard.iter_mut().zip(&total).for_each(|(h, &v)| *h = u8::from(v > 0.0));
            if self.holds(&hard) {
                return Some(hard);
            }
            for w in self.start.windows(2) {
                let (bits, msg) = (&self.bits[w[0]..w[1]], &mut msg[w[0]..w[1]]);
                // The two smallest incoming magnitudes, where the smallest came from, and the sign
                // product; with > 0 meaning 1, a check of odd degree flips it (its bits sum to 0).
                let (mut m1, mut m2, mut at, mut neg) = (f32::INFINITY, f32::INFINITY, 0, bits.len() % 2 == 1);
                for (e, (&b, &m)) in bits.iter().zip(msg.iter()).enumerate() {
                    let v = total[b as usize] - m;
                    neg ^= v < 0.0;
                    if v.abs() < m1 {
                        (m2, m1, at) = (m1, v.abs(), e);
                    } else if v.abs() < m2 {
                        m2 = v.abs();
                    }
                }
                for (e, (&b, m)) in bits.iter().zip(msg.iter_mut()).enumerate() {
                    let v = total[b as usize] - *m;
                    let mag = 0.75 * if e == at { m2 } else { m1 };
                    *m = if neg ^ (v < 0.0) { -mag } else { mag };
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::MinSum;

    #[test]
    fn min_sum_corrects_one_bit_and_gives_up_on_noise() {
        // Hamming(7,4) as three checks; codeword 1011001 (bits 0..7).
        let checks = vec![vec![0, 1, 2, 4], vec![0, 1, 3, 5], vec![0, 2, 3, 6]];
        let code = MinSum::new(7, &checks);
        let cw = [1u8, 0, 1, 1, 0, 0, 1];
        assert!(code.holds(&cw));
        let mut llr: Vec<f32> = cw.iter().map(|&b| if b == 1 { 2.0 } else { -2.0 }).collect();
        llr[2] = -0.5; // a weak wrong bit
        assert_eq!(code.decode(&llr, 10).as_deref(), Some(&cw[..]));
        // Strong contradictions: no codeword is reached.
        let bad = [3.0, -3.0, 3.0, -3.0, 3.0, 3.0, 3.0];
        assert!(code.decode(&bad, 0).is_none());
        // Checks of odd degree (three bits): codeword 1101.
        let code = MinSum::new(4, &[vec![0, 1, 2], vec![1, 2, 3]]);
        assert_eq!(code.decode(&[2.0, 2.0, 0.5, 2.0], 10).as_deref(), Some(&[1u8, 1, 0, 1][..]));
    }
}
