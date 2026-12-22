//! LDPC(174,87): systematic encoder (table T3) and sum-product decoder (table T4).
//! Codeword order: 87 parity bits, then the 87 message bits.

use std::sync::OnceLock;

struct Tables {
    generator: Vec<[u8; 87]>,
    /// Check r → its codeword bits and, for each, which of the bit's three checks r is.
    checks: Vec<Vec<(usize, usize)>>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let generator = include_str!("../data/ldpc_gen.txt")
            .lines()
            .map(|hex| {
                let mut row = [0u8; 87];
                for (j, r) in row.iter_mut().enumerate() {
                    let nib = u8::from_str_radix(&hex[j / 4..j / 4 + 1], 16).unwrap();
                    *r = (nib >> (3 - j % 4)) & 1;
                }
                row
            })
            .collect();
        let checks: Vec<Vec<usize>> = include_str!("../data/ldpc_check.txt")
            .lines()
            .map(|l| l.split(' ').map(|x| x.parse().unwrap()).collect())
            .collect();
        let mut lists = vec![Vec::new(); 174];
        for (r, row) in checks.iter().enumerate() {
            for (k, &n) in row.iter().enumerate() {
                lists[n].push((r, k));
            }
        }
        let bit_checks: Vec<[(usize, usize); 3]> = lists
            .into_iter()
            .map(|l| <[_; 3]>::try_from(l).expect("each bit is in 3 checks"))
            .collect();
        let checks = checks
            .iter()
            .enumerate()
            .map(|(r, row)| {
                row.iter()
                    .map(|&n| (n, bit_checks[n].iter().position(|(c, _)| *c == r).unwrap()))
                    .collect()
            })
            .collect();
        Tables { generator, checks }
    })
}

/// The 87 parity bits for an 87-bit message.
pub fn encode(msg: &[u8]) -> [u8; 87] {
    let mut p = [0u8; 87];
    for (pi, row) in p.iter_mut().zip(&tables().generator) {
        *pi = row.iter().zip(msg).fold(0, |a, (g, m)| a ^ (g & m));
    }
    p
}

/// Belief propagation. `llr` > 0 means bit 1. Returns the codeword and the number of
/// hard errors (decoded bits that disagree with the sign of their LLR).
pub fn decode(llr: &[f32; 174], max_iter: usize) -> Option<([u8; 174], usize)> {
    sdr_dsp::ldpc::decode(&tables().checks, llr, max_iter)
}

/// Ordered-statistics decoding (Fossorier and Lin's OSD, textbook): the codeword re-encoded from
/// the hard decisions on the 87 most reliable independent bits, then with every one of those bits
/// flipped (order 1) and every pair among the `pairs` least reliable of them (order 2). Returns
/// the candidate closest to `llr` (smallest sum of |LLR| where it disagrees) and its hard errors.
/// It always returns a codeword: the caller must check the CRC and how far it is.
pub fn osd(llr: &[f32; 174], pairs: usize) -> ([u8; 174], usize) {
    type Row = [u64; 3];
    let get = |r: &Row, i: usize| (r[i / 64] >> (i % 64)) & 1 == 1;
    let flip = |r: &mut Row, i: usize| r[i / 64] ^= 1 << (i % 64);
    let xor = |a: &mut Row, b: &Row| (0..3).for_each(|k| a[k] ^= b[k]);
    // Generator rows: message bit j is codeword bit 87 + j plus its parity column.
    let g = &tables().generator;
    let mut rows: Vec<Row> = (0..87)
        .map(|j| {
            let mut r = [0u64; 3];
            flip(&mut r, 87 + j);
            (0..87).filter(|i| g[*i][j] == 1).for_each(|i| flip(&mut r, i));
            r
        })
        .collect();
    let mut order: Vec<usize> = (0..174).collect();
    order.sort_by(|a, b| llr[*b].abs().total_cmp(&llr[*a].abs()));
    // Gauss-Jordan on the columns in order of reliability: row k gets pivot column `pivots[k]`.
    let mut pivots = Vec::with_capacity(87);
    for &col in &order {
        let k = pivots.len();
        if k == 87 {
            break;
        }
        let Some(p) = (k..87).find(|r| get(&rows[*r], col)) else { continue };
        rows.swap(k, p);
        let pivot = rows[k];
        for (r, row) in rows.iter_mut().enumerate() {
            if r != k && get(row, col) {
                xor(row, &pivot);
            }
        }
        pivots.push(col);
    }
    let mut hard = [0u64; 3];
    (0..174).filter(|i| llr[*i] > 0.0).for_each(|i| flip(&mut hard, i));
    let cost = |c: &Row| {
        (0..174).filter(|i| get(c, *i) != get(&hard, *i)).map(|i| llr[i].abs()).sum::<f32>()
    };
    let mut base = [0u64; 3];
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
    let cw: [u8; 174] = std::array::from_fn(|i| get(&best.1, i) as u8);
    let nh = (0..174).filter(|i| (cw[*i] == 1) != (llr[*i] > 0.0)).count();
    (cw, nh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrects_errors() {
        let msg: Vec<u8> = (0..87).map(|i| ((i * 7 + 3) % 5 == 0) as u8).collect();
        let parity = encode(&msg);
        let cw: Vec<u8> = parity.iter().chain(&msg).copied().collect();
        let mut llr = [0f32; 174];
        for i in 0..174 {
            llr[i] = if cw[i] == 1 { 2.0 } else { -2.0 };
        }
        // Flip 12 bits with weak confidence.
        for i in (0..174).step_by(15) {
            llr[i] = -llr[i] * 0.4;
        }
        let (out, nh) = decode(&llr, 30).expect("decodes");
        assert_eq!(out.to_vec(), cw);
        assert_eq!(nh, 12);
    }

    #[test]
    fn osd_finds_the_codeword_belief_propagation_misses() {
        let msg: Vec<u8> = (0..87).map(|i| ((i * 11 + 5) % 3 == 0) as u8).collect();
        let cw: Vec<u8> = encode(&msg).iter().chain(&msg).copied().collect();
        let mut llr: [f32; 174] = std::array::from_fn(|i| if cw[i] == 1 { 3.0 } else { -3.0 });
        // 29 wrong bits, nearly as sure as the right ones: too many for BP, but none among the most reliable.
        for i in (1..174).step_by(6) {
            llr[i] = -llr[i] * 0.9;
        }
        assert!(decode(&llr, 30).is_none_or(|(c, _)| c.to_vec() != cw));
        let (out, nh) = osd(&llr, 12);
        assert_eq!(out.to_vec(), cw);
        assert_eq!(nh, 29);
        // Random LLRs: some codeword comes back, far from the input.
        let mut x = 7u32;
        let noise: [f32; 174] = std::array::from_fn(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        });
        let (cw, nh) = osd(&noise, 12);
        assert!(nh > 30, "{nh}");
        assert_eq!(cw[..87], encode(&cw[87..]));
    }
}
