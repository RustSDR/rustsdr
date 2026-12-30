//! Forward error correction: K=32 r=1/2 convolutional code, bit-reversal interleaver, sync vector,
//! channel tones, and a Fano sequential decoder (a Viterbi decoder for K=32 would need 2³¹ states).

/// Generator polynomials; each input bit gives one output bit per polynomial, in this order.
pub const POLY: [u32; 2] = [0xF2D0_5351, 0xE461_3C47];
/// Message bits and the zero tail that flushes the encoder.
pub const MSG_BITS: usize = 50;
pub const NBITS: usize = MSG_BITS + 31;
pub const NSYM: usize = 2 * NBITS;

/// The sync vector: the LSB of each channel symbol.
#[rustfmt::skip]
pub const SYNC: [u8; NSYM] = [
    1,1,0,0,0,0,0,0,1,0,0,0,1,1,1,0,0,0,1,0,
    0,1,0,1,1,1,1,0,0,0,0,0,0,0,1,0,0,1,0,1,
    0,0,0,0,0,0,1,0,1,1,0,0,1,1,0,1,0,0,0,1,
    1,0,1,0,0,0,0,1,1,0,1,0,1,0,1,0,1,0,0,1,
    0,0,1,0,1,1,0,0,0,1,1,0,1,0,1,0,0,0,1,0,
    0,0,0,0,1,0,0,1,0,0,1,1,1,0,1,1,0,0,1,1,
    0,1,0,0,0,1,1,1,0,0,0,0,0,1,0,1,0,0,1,1,
    0,0,0,0,0,0,0,1,1,0,1,0,1,1,0,0,0,1,1,0,
    0,0,
];

fn parity(x: u32) -> u8 {
    (x.count_ones() & 1) as u8
}

/// The two output bits for encoder register `reg` (newest bit in the LSB).
fn outputs(reg: u32) -> (u8, u8) {
    (parity(reg & POLY[0]), parity(reg & POLY[1]))
}

/// Encodes message bits (one per byte, first sent first) and the 31-bit zero tail: two bits per
/// input bit, in encoder order. The same code carries JT9's 72-bit messages.
pub fn encode_bits(msg: &[u8]) -> Vec<u8> {
    let mut reg = 0u32;
    msg.iter()
        .chain(&[0; 31])
        .flat_map(|&bit| {
            reg = reg << 1 | bit as u32;
            let (a, b) = outputs(reg);
            [a, b]
        })
        .collect()
}

/// Encodes 50 message bits (MSB first) and the tail: 162 bits in encoder order.
pub fn encode(msg: u64) -> [u8; NSYM] {
    let bits: Vec<u8> = (0..MSG_BITS).map(|i| (msg >> (MSG_BITS - 1 - i) & 1) as u8).collect();
    encode_bits(&bits).try_into().expect("162 bits")
}

/// `order_n(n)[k]` is the channel position of encoder bit `k`: positions are the 8-bit reversals
/// of 0, 1, 2, … that are below `n` (≤ 256), in that order.
pub fn order_n(n: usize) -> Vec<usize> {
    (0..=255u8).map(|i| i.reverse_bits() as usize).filter(|j| *j < n).collect()
}

/// [`order_n`] for WSPR's 162 bits.
pub fn order() -> [usize; NSYM] {
    order_n(NSYM).try_into().expect("162 positions")
}

/// The 162 channel tones (0–3) for 50 message bits: sync bit + 2 × data bit.
pub fn tones(msg: u64) -> [u8; NSYM] {
    let bits = encode(msg);
    let mut t = SYNC;
    for (k, &j) in order().iter().enumerate() {
        t[j] += 2 * bits[k];
    }
    t
}

/// Fano metric scale (integer units per bit) and threshold step.
const SCALE: f64 = 16.0;
const DELTA: i64 = 40;

#[derive(Clone, Copy, Default)]
struct Node {
    /// Encoder register with this node's bit in the LSB.
    state: u32,
    /// Path metric up to (not including) this node's branch.
    gamma: i64,
    /// Branch metrics, best first; `state & 1` is the bit of branch `tried`.
    tm: [i64; 2],
    tried: usize,
}

/// Sequential (Fano) decoding. `llr[k]` is the log-likelihood ratio ln P(1)/P(0) of encoder bit
/// `k` (encoder order, after deinterleaving). Returns the 50 message bits, or `None` when no path
/// is found within `max_cycles` steps.
pub fn fano(llr: &[f32; NSYM], max_cycles: usize) -> Option<u64> {
    fano_bits(llr, MSG_BITS, max_cycles).map(|b| b.iter().fold(0u64, |acc, x| acc << 1 | *x as u64))
}

/// [`fano`] for `nmsg` message bits (then the 31-bit tail): `llr` holds 2 × (`nmsg` + 31) values.
pub fn fano_bits(llr: &[f32], nmsg: usize, max_cycles: usize) -> Option<Vec<u8>> {
    let nbits = nmsg + 31;
    assert_eq!(llr.len(), 2 * nbits);
    // Fano metric per bit: log2 P(b | r) + 1 − R, with R = 1/2.
    let met = |l: f32, bit: u8| -> i64 {
        let x = if bit == 1 { l as f64 } else { -l as f64 };
        // log2 of the logistic function, stable for large |x|.
        let log2p = -(x.max(0.0) - x + (-x.abs()).exp().ln_1p()) / std::f64::consts::LN_2;
        (SCALE * (log2p.max(-12.0) + 0.5)).round() as i64
    };
    let branch = |i: usize, (a, b): (u8, u8)| met(llr[2 * i], a) + met(llr[2 * i + 1], b);
    let mut nodes = vec![Node::default(); nbits + 1];
    let setup = |n: &mut Node, i: usize| {
        let (a, b) = outputs(n.state);
        // Both polynomials tap the newest bit, so a 1 flips both outputs.
        let (m0, m1) = (branch(i, (a, b)), branch(i, (a ^ 1, b ^ 1)));
        n.tried = 0;
        if i >= nmsg {
            n.tm = [m0, i64::MIN / 4];
        } else if m0 >= m1 {
            n.tm = [m0, m1];
        } else {
            n.tm = [m1, m0];
            n.state |= 1;
        }
    };
    setup(&mut nodes[0], 0);
    let (mut k, mut t) = (0usize, 0i64);
    for _ in 0..max_cycles {
        let ng = nodes[k].gamma + nodes[k].tm[nodes[k].tried];
        if ng >= t {
            // Forward. On a first visit, tighten the threshold as far as the path allows.
            if nodes[k].gamma < t + DELTA {
                while ng >= t + DELTA {
                    t += DELTA;
                }
            }
            nodes[k + 1].gamma = ng;
            nodes[k + 1].state = nodes[k].state << 1;
            k += 1;
            if k == nbits {
                return Some((0..nmsg).map(|i| (nodes[i].state & 1) as u8).collect());
            }
            setup(&mut nodes[k], k);
            continue;
        }
        // Back: look for an untried branch on a node whose metric stays above the threshold.
        loop {
            if k == 0 || nodes[k - 1].gamma < t {
                t -= DELTA;
                if nodes[k].tried != 0 {
                    nodes[k].tried = 0;
                    nodes[k].state ^= 1;
                }
                break;
            }
            k -= 1;
            if k < nmsg && nodes[k].tried == 0 {
                nodes[k].tried = 1;
                nodes[k].state ^= 1;
                break;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_and_interleaver() {
        let mut seen = [false; NSYM];
        for j in order() {
            assert!(!seen[j]);
            seen[j] = true;
        }
        assert_eq!(&order()[..6], &[0, 128, 64, 32, 160, 96]);
    }

    #[test]
    fn encoder_is_linear_and_flushes() {
        // Bit 0 alone: the outputs are the polynomials' taps, MSB of the register last.
        let e = encode(1 << 49);
        for i in 0..32 {
            assert_eq!(e[2 * i], (POLY[0] >> i & 1) as u8, "{i}");
            assert_eq!(e[2 * i + 1], (POLY[1] >> i & 1) as u8, "{i}");
        }
        assert!(e[64..].iter().all(|&b| b == 0));
        let (a, b) = (0x2_1234_5678_9ABC, 0x1_FEDC_BA98_7654);
        let (ea, eb, ex) = (encode(a), encode(b), encode(a ^ b));
        assert!((0..NSYM).all(|k| ea[k] ^ eb[k] == ex[k]));
    }

    fn noise(seed: &mut u64) -> f32 {
        // Box–Muller from xorshift.
        let mut u = || {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            (*seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let (a, b) = (u().max(1e-300), u());
        ((-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()) as f32
    }

    #[test]
    fn fano_decodes_through_errors() {
        let mut seed = 0x1234_5678_9abc_def1u64;
        let (mut ok, mut wrong) = (0, 0);
        for trial in 0..20u64 {
            let msg = (0x2_A5A5_1234_5678 ^ trial.wrapping_mul(0x9E37_79B9_7F4A)) & ((1 << 50) - 1);
            let bits = encode(msg);
            // BPSK over AWGN at Es/N0 ≈ 1.4 dB: ~5% of the hard decisions are wrong.
            let sigma = 0.6f32;
            let mut llr = [0f32; NSYM];
            for k in 0..NSYM {
                let r = if bits[k] == 1 { 1.0 } else { -1.0 } + sigma * noise(&mut seed);
                wrong += ((r > 0.0) != (bits[k] == 1)) as usize;
                llr[k] = 2.0 * r / (sigma * sigma);
            }
            if fano(&llr, 200_000) == Some(msg) {
                ok += 1;
            }
        }
        assert!(wrong > 20 * 5, "{wrong} hard errors");
        assert!(ok >= 18, "{ok}/20");
        // Hard errors at known places, confident elsewhere.
        let msg = 0x3_0F0F_F0F0_1234;
        let bits = encode(msg);
        let mut llr = bits.map(|b| if b == 1 { 4.0 } else { -4.0 });
        for k in [3, 17, 40, 41, 77, 100, 130, 161] {
            llr[k] = -llr[k];
        }
        assert_eq!(fano(&llr, 100_000), Some(msg));
    }
}
