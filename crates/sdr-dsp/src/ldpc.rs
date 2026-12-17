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
