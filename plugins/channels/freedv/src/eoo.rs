//! FreeDV 2's end-of-over callsign (RADE V1): the data a station sends in its end-of-over frame,
//! which the FreeDV Reporter shows. Up to 8 characters (A–Z, 0–9, '/' and ASCII 38–46) in 6 bits
//! each after a CRC-8 (polynomial 0x1D), LDPC(112, 56) coded, the 56 bit pairs interleaved (step
//! 37) on QPSK symbols (00 → 1, 01 → j, 10 → −j, 11 → −1); the rest of the frame is the symbol 1,
//! which gives the noise. Decoded by sum-product belief propagation (30 iterations) from
//! linear-log-MAP bit LLRs.
//!
//! RADE V2 sends no end-of-over data. Ported from freedv-backend `src/pipeline/rade_text.cpp`,
//! `ldpc_decode.cpp`, `ldpc_encode.cpp` and `HRA_56_56.h` at commit 28bf1cca; the parity check
//! matrix is codec2's HRA_56_56. Their licence:
//!
//! Copyright (c) 2026, Mooneer Salem. All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without modification, are permitted
//! provided that the following conditions are met:
//! - Redistributions of source code must retain the above copyright notice, this list of
//!   conditions and the following disclaimer.
//! - Redistributions in binary form must reproduce the above copyright notice, this list of
//!   conditions and the following disclaimer in the documentation and/or other materials provided
//!   with the distribution.
//!
//! THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR
//! IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND
//! FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR
//! CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
//! DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
//! DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
//! WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN
//! ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

/// Ones in each parity check row of the matrix's left (data) half; the right half is the
/// accumulator, ones at columns 56 + i and 56 + i − 1.
const H_A: [[u8; 3]; 56] = [
    [3, 13, 40], [32, 45, 54], [21, 38, 46], [1, 26, 43], [6, 42, 55], [11, 21, 45], [14, 18, 19],
    [40, 44, 54], [5, 15, 20], [1, 22, 39], [7, 30, 36], [3, 51, 52], [0, 2, 12], [6, 7, 31],
    [19, 50, 51], [9, 12, 21], [1, 30, 31], [0, 10, 23], [27, 30, 43], [6, 35, 41], [2, 10, 48],
    [24, 27, 37], [17, 29, 47], [18, 20, 23], [16, 37, 55], [14, 25, 47], [7, 41, 49], [12, 28, 38],
    [8, 22, 25], [11, 32, 49], [38, 44, 53], [5, 18, 25], [16, 27, 36], [31, 39, 55], [2, 9, 13],
    [5, 22, 26], [9, 40, 45], [17, 24, 43], [3, 28, 44], [33, 35, 42], [0, 28, 52], [13, 48, 51],
    [8, 37, 39], [4, 10, 20], [14, 29, 50], [11, 41, 46], [4, 15, 29], [34, 36, 49], [4, 48, 50],
    [16, 34, 42], [15, 17, 26], [35, 46, 53], [19, 23, 52], [8, 24, 47], [33, 53, 54], [32, 33, 34],
];

const LLR_MAX: f32 = 10_000.0;
const B: usize = 37;

/// Each check row's variable nodes (0..112).
fn row(i: usize) -> impl Iterator<Item = usize> {
    H_A[i].iter().map(|&j| j as usize).chain((i.saturating_sub(1)..=i).map(|j| 56 + j))
}

/// ln((eˣ + 1)/(eˣ − 1)).
fn phi(x: f32) -> f32 {
    if x < 1e-10 { LLR_MAX } else { (2.0 / ((x as f64).exp() - 1.0)).ln_1p() as f32 }
}

/// Linear-log-MAP max*.
fn max_star(x: f32, y: f32) -> f32 {
    let d = (x - y).abs();
    x.max(y) + if d <= 2.45 { 0.596 - 0.24 * d } else if d <= 3.5 { 0.048 } else { 0.0 }
}

/// The callsign in a RADE V1 end-of-over frame's soft bits (`rade_rx`'s `eoo_out`: I, Q pairs), if
/// the code converges and the CRC holds.
pub fn decode(eoo: &[f32]) -> Option<String> {
    let n = eoo.len() / 2;
    if n < 56 {
        return None;
    }
    let sym = |k: usize| (eoo[2 * k], eoo[2 * k + 1]);
    // The known symbols after the code give the noise per component.
    let (mut ss, mut cnt) = (0f32, 0f32);
    for k in 56..n {
        let (i, q) = sym(k);
        let a = i.hypot(q);
        if a > 0.0 {
            ss += (1.0 - i / a).powi(2) + (q / a).powi(2);
            cnt += 2.0;
        }
    }
    let var = (ss / (cnt - 1.0)).max(1e-6);
    let (s, amp): (Vec<(f32, f32)>, Vec<f32>) = (0..56)
        .map(|k| {
            let (i, q) = sym(B * k % 56);
            let a = i.hypot(q);
            ((i / a, q / a), a)
        })
        .unzip();
    let mean = amp.iter().sum::<f32>() / 56.0;
    let es_no = 1.0 / (2.0 * var);
    let mut llr = [0f32; 112];
    for k in 0..56 {
        let a = amp[k] / mean;
        let l = [(1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (-1.0, 0.0)].map(|(x, y): (f32, f32)| -es_no * a * a * ((s[k].0 - x).powi(2) + (s[k].1 - y).powi(2)));
        // Bit 0 is 1 for points 2 and 3, bit 1 for points 1 and 3.
        let ms = |a: usize, b: usize| max_star(max_star(-LLR_MAX, l[a]), l[b]);
        llr[2 * k] = -(ms(2, 3) - ms(0, 1)).clamp(-LLR_MAX, LLR_MAX);
        llr[2 * k + 1] = -(ms(1, 3) - ms(0, 2)).clamp(-LLR_MAX, LLR_MAX);
    }
    let bits = belief_propagation(&llr)?;
    let field = |from: usize, n: usize| (0..n).fold(0u8, |v, b| v | bits[from + b] << b);
    let crc = field(0, 8);
    let ota: Vec<u8> = (0..8).map(|c| field(8 + 6 * c, 6)).take_while(|&c| c != 0).collect();
    let call: String = ota.iter().filter_map(|&c| from_ota(c)).collect();
    (crc == crc8(&ota) && !call.is_empty()).then_some(call)
}

/// Sum-product decoding; the codeword once every check holds.
fn belief_propagation(llr: &[f32; 112]) -> Option<[u8; 112]> {
    let edges: Vec<(usize, usize)> = (0..56).flat_map(|i| row(i).map(move |j| (i, j))).collect();
    let mut vc: Vec<f32> = edges.iter().map(|&(_, j)| llr[j]).collect();
    let mut cv = vec![0f32; edges.len()];
    let mut bits = [0u8; 112];
    for _ in 0..30 {
        for i in 0..56 {
            let es: Vec<usize> = (0..edges.len()).filter(|&e| edges[e].0 == i).collect();
            let sign: f32 = es.iter().map(|&e| if vc[e] >= 0.0 { 1.0 } else { -1.0 }).product();
            let sum: f32 = es.iter().map(|&e| phi(vc[e].abs()).max(0.0)).sum();
            for &e in &es {
                let own = if vc[e] >= 0.0 { 1.0 } else { -1.0 };
                cv[e] = (own * sign * phi(sum - phi(vc[e].abs())).max(0.0)).clamp(-LLR_MAX, LLR_MAX);
            }
        }
        let mut total = *llr;
        for (e, &(_, j)) in edges.iter().enumerate() {
            total[j] += cv[e];
        }
        for (e, &(_, j)) in edges.iter().enumerate() {
            vc[e] = (total[j] - cv[e]).clamp(-LLR_MAX, LLR_MAX);
        }
        for j in 0..112 {
            bits[j] = (total[j] < 0.0) as u8;
        }
        if (0..56).all(|i| row(i).map(|j| bits[j]).sum::<u8>() % 2 == 0) {
            return Some(bits);
        }
    }
    None
}

/// The over-the-air character set: 1–9 are ASCII 38–46, 10–19 '0'–'9', 20–45 'A'–'Z', 46 '/'.
fn from_ota(c: u8) -> Option<char> {
    Some(match c {
        1..=9 => (c + 37) as char,
        10..=19 => (b'0' + c - 10) as char,
        20..=45 => (b'A' + c - 20) as char,
        46 => '/',
        _ => return None,
    })
}

fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |crc, &b| (0..8).fold(crc ^ b, |c, _| if c & 0x80 != 0 { c << 1 ^ 0x1D } else { c << 1 }))
}

/// Transmitter side, for tests: the `floats` soft values (I, Q pairs) of an end-of-over frame
/// carrying `call`.
#[cfg(test)]
pub fn encode(call: &str, floats: usize) -> Vec<f32> {
    let to_ota = |c: char| match c.to_ascii_uppercase() {
        c @ '&'..='.' => Some(c as u8 - 37),
        '/' => Some(46),
        c @ '0'..='9' => Some(c as u8 - b'0' + 10),
        c @ 'A'..='Z' => Some(c as u8 - b'A' + 20),
        _ => None,
    };
    let ota: Vec<u8> = call.chars().take(8).filter_map(to_ota).collect();
    let mut c = [0u8; 112];
    let crc = crc8(&ota);
    for (b, bit) in c[..8].iter_mut().enumerate() {
        *bit = crc >> b & 1;
    }
    for (k, &ch) in ota.iter().enumerate() {
        for b in 0..6 {
            c[8 + 6 * k + b] = ch >> b & 1;
        }
    }
    for i in 0..56 {
        let p = H_A[i].iter().map(|&j| c[j as usize]).sum::<u8>() + if i > 0 { c[56 + i - 1] } else { 0 };
        c[56 + i] = p % 2;
    }
    let mut tx = [0u8; 112];
    for k in 0..56 {
        let m = B * k % 56;
        (tx[2 * m], tx[2 * m + 1]) = (c[2 * k], c[2 * k + 1]);
    }
    let mut out: Vec<f32> = tx.chunks(2).flat_map(|p| match (p[0], p[1]) {
        (0, 0) => [1.0, 0.0],
        (0, _) => [0.0, 1.0],
        (_, 0) => [0.0, -1.0],
        _ => [-1.0, 0.0],
    }).collect();
    out.extend((112..floats).map(|i| if i % 2 == 0 { 1.0 } else { 0.0 }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noisy(x: &[f32], sd: f32, seed: u32) -> Vec<f32> {
        let mut s = seed | 1;
        let mut u = move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            (s as f32 + 1.0) / (u32::MAX as f32 + 2.0)
        };
        x.iter().map(|v| v + sd * (-2.0 * u().ln()).sqrt() * (std::f32::consts::TAU * u()).cos()).collect()
    }

    #[test]
    fn callsign_round_trip_through_noise() {
        for call in ["K1ABC", "VK5DGR/P", "W1AW"] {
            // librade's V1 frame: 180 soft bits.
            let frame = encode(call, 180);
            assert_eq!(decode(&frame).as_deref(), Some(call));
            // Symbol errors the code corrects.
            let rx = noisy(&frame, 0.5, 7);
            let point = |f: &[f32]| f.chunks(2).take(56).map(|p| [p[0], p[1], -p[1], -p[0]].iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0).collect::<Vec<_>>();
            let wrong = point(&rx).iter().zip(point(&frame)).filter(|(a, b)| **a != *b).count();
            assert!(wrong >= 3, "{wrong}");
            assert_eq!(decode(&rx).as_deref(), Some(call), "{call}");
        }
        // Lower case goes up, characters outside the set drop out.
        assert_eq!(decode(&encode("dl1x_y", 180)).as_deref(), Some("DL1XY"));
    }

    #[test]
    fn noise_and_damage_give_nothing() {
        assert_eq!(decode(&noisy(&[0.0; 180], 1.0, 3)), None);
        let mut f = encode("K1ABC", 180);
        // Every other data symbol turned round: no codeword, or a CRC that fails.
        for k in (0..56).step_by(2) {
            f[2 * k] = -f[2 * k];
            f[2 * k + 1] = -f[2 * k + 1];
        }
        assert_eq!(decode(&f), None);
        assert_eq!(decode(&f[..100]), None);
    }
}
