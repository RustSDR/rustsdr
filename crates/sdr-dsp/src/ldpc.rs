//! Sum-product (belief propagation) LDPC decoder for codes where every bit is in three checks
//! (FT8/FT4 and JS8 LDPC(174,·), FST4 LDPC(240,·)). The code is given by its check table.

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

/// A codeword of up to 256 bits, bit i at `[i / 64] >> (i % 64)`.
pub type Row = [u64; 4];

/// Ordered-statistics decoding (Fossorier and Lin's OSD, textbook) for a code given by its
/// generator `rows` (one codeword per message bit): the codeword re-encoded from the hard decisions
/// on the most reliable independent bits, then with every one of those bits flipped (order 1) and
/// every pair among the `pairs` least reliable of them (order 2). Returns the candidate closest to
/// `llr` (smallest sum of |LLR| where it disagrees) and its hard errors. It always returns a
/// codeword: the caller must check the CRC and how far it is.
pub fn osd<const N: usize>(rows: &[Row], llr: &[f32; N], pairs: usize) -> ([u8; N], usize) {
    assert!(N <= 256);
    let get = |r: &Row, i: usize| (r[i / 64] >> (i % 64)) & 1 == 1;
    let flip = |r: &mut Row, i: usize| r[i / 64] ^= 1 << (i % 64);
    let xor = |a: &mut Row, b: &Row| (0..4).for_each(|k| a[k] ^= b[k]);
    let mut rows = rows.to_vec();
    let k_max = rows.len();
    let mut order: Vec<usize> = (0..N).collect();
    order.sort_by(|a, b| llr[*b].abs().total_cmp(&llr[*a].abs()));
    // Gauss-Jordan on the columns in order of reliability: row k gets pivot column `pivots[k]`.
    let mut pivots = Vec::with_capacity(k_max);
    for &col in &order {
        let k = pivots.len();
        if k == k_max {
            break;
        }
        let Some(p) = (k..k_max).find(|r| get(&rows[*r], col)) else { continue };
        rows.swap(k, p);
        let pivot = rows[k];
        for (r, row) in rows.iter_mut().enumerate() {
            if r != k && get(row, col) {
                xor(row, &pivot);
            }
        }
        pivots.push(col);
    }
    let mut hard = Row::default();
    (0..N).filter(|i| llr[*i] > 0.0).for_each(|i| flip(&mut hard, i));
    let cost = |c: &Row| (0..N).filter(|i| get(c, *i) != get(&hard, *i)).map(|i| llr[i].abs()).sum::<f32>();
    let mut base = Row::default();
    for (k, &col) in pivots.iter().enumerate() {
        if get(&hard, col) {
            xor(&mut base, &rows[k]);
        }
    }
    let mut best = (cost(&base), base);
    let mut consider = |c: Row| {
        let d = cost(&c);
        if d < best.0 {
            best = (d, c);
        }
    };
    for row in &rows[..pivots.len()] {
        let mut c = base;
        xor(&mut c, row);
        consider(c);
    }
    let weak = pivots.len().saturating_sub(pairs)..pivots.len();
    for a in weak.clone() {
        for b in a + 1..weak.end {
            let mut c = base;
            xor(&mut c, &rows[a]);
            xor(&mut c, &rows[b]);
            consider(c);
        }
    }
    let cw: [u8; N] = std::array::from_fn(|i| get(&best.1, i) as u8);
    let nh = (0..N).filter(|i| (cw[*i] == 1) != (llr[*i] > 0.0)).count();
    (cw, nh)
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
