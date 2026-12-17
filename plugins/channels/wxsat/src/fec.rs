//! CCSDS channel coding (TM Synchronization and Channel Coding, CCSDS 131.0-B):
//! r=1/2 k=7 convolutional code with a soft-decision Viterbi decoder, attached sync marker,
//! pseudo-randomiser, and Reed–Solomon (255,223) with Berlekamp dual-basis symbols.

/// Attached sync marker that starts every CADU.
pub const ASM: u32 = 0x1ACF_FC1D;
/// Generator taps on a register whose bit 0 is the newest input:
/// G1 = 1+D+D²+D³+D⁶ (171 octal), G2 = 1+D²+D³+D⁵+D⁶ (133 octal).
const G1: u8 = 0x4F;
const G2: u8 = 0x6D;

fn parity(x: u8) -> u8 {
    (x.count_ones() & 1) as u8
}

/// Convolutional encoder; `state` holds the last six input bits. Two output bits per input bit.
pub fn conv_encode(bits: &[u8], state: &mut u8, out: &mut Vec<u8>) {
    for &b in bits {
        let sr = (*state << 1) | (b & 1);
        out.push(parity(sr & G1));
        out.push(parity(sr & G2));
        *state = sr & 0x3F;
    }
}

/// Encoded ASM bits 6..32 (the first six depend on the previous frame), as ±1 for correlation.
pub fn asm_template() -> Vec<f32> {
    let bits: Vec<u8> = (0..32).map(|i| ((ASM >> (31 - i)) & 1) as u8).collect();
    let mut enc = Vec::new();
    conv_encode(&bits, &mut 0, &mut enc);
    enc[12..]
        .iter()
        .map(|&b| if b == 1 { 1.0 } else { -1.0 })
        .collect()
}

/// Streaming soft-decision Viterbi decoder (the shared one with CCSDS taps). Soft inputs:
/// positive means bit 1.
pub struct Viterbi(sdr_dsp::viterbi::Viterbi);

/// Survivor depth before bits are released (≥ 5 constraint lengths).
const TRACEBACK: usize = 96;

impl Default for Viterbi {
    fn default() -> Self {
        Self(sdr_dsp::viterbi::Viterbi::new(G1, G2))
    }
}

impl Viterbi {
    pub fn push(&mut self, a: f32, b: f32) {
        self.0.push(a, b);
    }

    /// Appends every decided bit except the last `TRACEBACK` (still uncertain).
    pub fn take(&mut self, out: &mut Vec<u8>) {
        if self.0.pending() < TRACEBACK + 1024 {
            return;
        }
        let m = self.0.metric();
        let state = (0..64).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap_or(0);
        self.0.traceback(state, TRACEBACK, out);
    }
}

/// CCSDS pseudo-randomiser h(x) = x⁸+x⁷+x⁵+x³+1, all ones at the first bit after the ASM.
pub fn pn_sequence(len: usize) -> Vec<u8> {
    let mut a = [1u8; 8];
    (0..len)
        .map(|_| {
            let mut byte = 0;
            for _ in 0..8 {
                byte = (byte << 1) | a[0];
                let nb = a[7] ^ a[5] ^ a[3] ^ a[0];
                a.rotate_left(1);
                a[7] = nb;
            }
            byte
        })
        .collect()
}

/// Reed–Solomon (255,223) over GF(2⁸) with F(x) = x⁸+x⁷+x²+x+1, generator roots α^(11j),
/// j = 112..=143. Codeword byte 0 is the coefficient of x²⁵⁴.
pub struct Rs {
    exp: [u8; 510],
    log: [u16; 256],
    /// Generator polynomial, highest degree first (monic, 33 coefficients).
    generator: Vec<u8>,
    /// Conventional ↔ Berlekamp dual-basis byte representation.
    pub to_dual: [u8; 256],
    pub from_dual: [u8; 256],
}

pub const RS_N: usize = 255;
#[cfg(test)]
pub const RS_K: usize = 223;
const NROOTS: usize = 32;
const FCR: usize = 112;
const PRIM: usize = 11;

impl Default for Rs {
    fn default() -> Self {
        let mut exp = [0u8; 510];
        let mut log = [0u16; 256];
        let mut x = 1u16;
        for i in 0..255 {
            exp[i] = x as u8;
            exp[i + 255] = x as u8;
            log[x as usize] = i as u16;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x187;
            }
        }
        let mut rs = Self {
            exp,
            log,
            generator: vec![1],
            to_dual: [0; 256],
            from_dual: [0; 256],
        };
        for j in 0..NROOTS {
            let root = rs.alpha(PRIM * (FCR + j));
            // generator *= (x + root)
            let mut g = rs.generator.clone();
            g.push(0);
            for (gi, &prev) in g[1..].iter_mut().zip(&rs.generator) {
                *gi ^= rs.mul(prev, root);
            }
            rs.generator = g;
        }
        // Dual basis: bit k (MSB first) of the dual form of z is Tr(β^k · z), β = α^117.
        let trace = |z: u8| {
            let (mut t, mut p) = (0u8, z);
            for _ in 0..8 {
                t ^= p;
                p = rs.mul(p, p);
            }
            t & 1
        };
        let mut to_dual = [0u8; 256];
        for z in 0..=255u8 {
            for k in 0..8 {
                to_dual[z as usize] |= trace(rs.mul(rs.alpha(117 * k), z)) << (7 - k);
            }
        }
        rs.to_dual = to_dual;
        for (z, &d) in to_dual.iter().enumerate() {
            rs.from_dual[d as usize] = z as u8;
        }
        rs
    }
}

impl Rs {
    fn alpha(&self, e: usize) -> u8 {
        self.exp[e % 255]
    }

    fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 {
            0
        } else {
            self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize]
        }
    }

    fn div(&self, a: u8, b: u8) -> u8 {
        if a == 0 {
            0
        } else {
            self.exp[(self.log[a as usize] as usize + 255 - self.log[b as usize] as usize) % 255]
        }
    }

    #[cfg(test)]
    /// Parity bytes for a 223-byte message (conventional representation).
    pub fn encode(&self, msg: &[u8]) -> [u8; NROOTS] {
        let mut par = [0u8; NROOTS];
        for &m in msg {
            let fb = m ^ par[0];
            par.rotate_left(1);
            par[NROOTS - 1] = 0;
            for (p, &g) in par.iter_mut().zip(&self.generator[1..]) {
                *p ^= self.mul(fb, g);
            }
        }
        par
    }

    /// Corrects a 255-byte codeword in place; returns the number of corrected bytes, or
    /// `None` when uncorrectable.
    pub fn decode(&self, cw: &mut [u8]) -> Option<usize> {
        let syn: Vec<u8> = (0..NROOTS)
            .map(|j| {
                let r = self.alpha(PRIM * (FCR + j));
                cw.iter().fold(0u8, |acc, &c| self.mul(acc, r) ^ c)
            })
            .collect();
        if syn.iter().all(|&s| s == 0) {
            return Some(0);
        }
        // Berlekamp–Massey: error locator Λ(x), lowest degree first.
        let (mut lambda, mut b) = (vec![1u8], vec![1u8]);
        let (mut l, mut m, mut bd) = (0usize, 1usize, 1u8);
        for n in 0..NROOTS {
            let mut d = syn[n];
            for i in 1..=l.min(lambda.len() - 1) {
                d ^= self.mul(lambda[i], syn[n - i]);
            }
            if d == 0 {
                m += 1;
                continue;
            }
            let coef = self.div(d, bd);
            let mut t = lambda.clone();
            if t.len() < b.len() + m {
                t.resize(b.len() + m, 0);
            }
            for (i, &bi) in b.iter().enumerate() {
                t[i + m] ^= self.mul(coef, bi);
            }
            if 2 * l <= n {
                l = n + 1 - l;
                b = lambda;
                bd = d;
                m = 1;
            } else {
                m += 1;
            }
            lambda = t;
        }
        lambda.truncate(l + 1);
        if l == 0 || l > NROOTS / 2 {
            return None;
        }
        // Ω(x) = S(x)Λ(x) mod x³²
        let mut omega = vec![0u8; NROOTS];
        for (i, &li) in lambda.iter().enumerate() {
            for j in 0..NROOTS - i {
                omega[i + j] ^= self.mul(li, syn[j]);
            }
        }
        let eval = |p: &[u8], x: u8| p.iter().rev().fold(0u8, |acc, &c| self.mul(acc, x) ^ c);
        let mut found = 0;
        for (pos, c) in cw.iter_mut().enumerate() {
            // Locator X = β^e with β = α¹¹, e the power of x at this byte.
            let e = (PRIM * (RS_N - 1 - pos)) % 255;
            let xinv = self.alpha(255 - e);
            if eval(&lambda, xinv) != 0 {
                continue;
            }
            // Λ'(x): odd-power terms only (characteristic 2).
            let mut dl = 0u8;
            let mut xp = 1u8;
            for &li in lambda.iter().skip(1).step_by(2) {
                dl ^= self.mul(li, xp);
                xp = self.mul(xp, self.mul(xinv, xinv));
            }
            if dl == 0 {
                return None;
            }
            // Forney: Y = X^(1-FCR) Ω(X⁻¹) / Λ'(X⁻¹)
            let xpow = self.alpha((e * (255 + 1 - FCR % 255)) % 255);
            *c ^= self.mul(xpow, self.div(eval(&omega, xinv), dl));
            found += 1;
        }
        (found == l).then_some(found)
    }

    /// Decodes a dual-basis codeword (as transmitted) in place.
    pub fn decode_dual(&self, cw: &mut [u8]) -> Option<usize> {
        let mut conv: Vec<u8> = cw.iter().map(|&b| self.from_dual[b as usize]).collect();
        let n = self.decode(&mut conv)?;
        for (c, v) in cw.iter_mut().zip(conv) {
            *c = self.to_dual[v as usize];
        }
        Some(n)
    }

    #[cfg(test)]
    /// Dual-basis parity for a dual-basis message.
    pub fn encode_dual(&self, msg: &[u8]) -> [u8; NROOTS] {
        let conv: Vec<u8> = msg.iter().map(|&b| self.from_dual[b as usize]).collect();
        self.encode(&conv).map(|p| self.to_dual[p as usize])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng(seed: &mut u32) -> u32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed
    }

    #[test]
    fn randomiser_matches_ccsds_start() {
        assert_eq!(
            pn_sequence(8),
            [0xFF, 0x48, 0x0E, 0xC0, 0x9A, 0x0D, 0x70, 0xBC]
        );
        // Period 255 bytes... in bits: the LFSR has period 255, so byte 255 repeats byte 0 shifted.
        let s = pn_sequence(300);
        assert_eq!(s[255], s[0]);
    }

    #[test]
    fn viterbi_decodes_known_encoder_with_noise() {
        let mut seed = 7;
        let bits: Vec<u8> = (0..5000).map(|_| (rng(&mut seed) & 1) as u8).collect();
        let mut enc = Vec::new();
        conv_encode(&bits, &mut 0, &mut enc);
        let mut v = Viterbi::default();
        for (i, p) in enc.chunks(2).enumerate() {
            let n = |s: &mut u32| (rng(s) as f32 / u32::MAX as f32 - 0.5) * 1.6;
            let mut a = if p[0] == 1 { 1.0 } else { -1.0 } + n(&mut seed);
            let b = if p[1] == 1 { 1.0 } else { -1.0 } + n(&mut seed);
            // A few hard errors as well.
            if i % 97 == 0 {
                a = -a;
            }
            v.push(a, b);
        }
        let mut out = Vec::new();
        v.take(&mut out);
        assert!(out.len() > 3000);
        assert_eq!(out, bits[..out.len()]);
    }

    #[test]
    fn dual_basis_matches_ccsds_table() {
        let rs = Rs::default();
        // CCSDS 131.0-B Annex: conventional → dual basis matrix, rows for α⁷ … α⁰.
        let rows = [0x8D, 0xEF, 0xEC, 0x86, 0xFA, 0x99, 0xAF, 0x7B];
        for (j, &r) in rows.iter().enumerate() {
            assert_eq!(rs.to_dual[1 << (7 - j)], r);
        }
    }

    #[test]
    fn rs_generator_is_palindromic_and_corrects_16() {
        let rs = Rs::default();
        let g = &rs.generator;
        assert_eq!(g.len(), 33);
        // Roots symmetric around 127.5 make g(x) self-reciprocal (a known CCSDS property).
        for i in 0..33 {
            assert_eq!(g[i], g[32 - i]);
        }
        let mut seed = 99;
        let msg: Vec<u8> = (0..RS_K).map(|_| rng(&mut seed) as u8).collect();
        let mut cw = msg.clone();
        cw.extend(rs.encode_dual(&msg));
        let mut c = cw.clone();
        assert_eq!(rs.decode_dual(&mut c), Some(0));
        for k in 0..16 {
            c[(k * 37 + 3) % RS_N] ^= (k as u8).wrapping_mul(29) | 1;
        }
        assert_eq!(rs.decode_dual(&mut c), Some(16));
        assert_eq!(c, cw);
        for k in 0..17 {
            c[(k * 13 + 1) % RS_N] ^= 0x5A;
        }
        let r = rs.decode_dual(&mut c);
        assert!(r.is_none() || c != cw, "17 errors cannot be corrected");
    }

    #[test]
    fn asm_template_has_52_symbols() {
        assert_eq!(asm_template().len(), 52);
    }
}
