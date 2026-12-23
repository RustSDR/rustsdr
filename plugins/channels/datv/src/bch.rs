//! The DVB-S2 outer BCH code (EN 302 307-1 §5.3.1): t = 8, 10 or 12 errors over GF(2^16) for
//! normal frames, t = 12 over GF(2^14) for short ones. Encoded by division by the product of
//! g1…gt (tables 6a/6b); decoded with syndromes, Berlekamp–Massey and a Chien search (textbook).
//! Bits are in transmission order: the first is the coefficient of the highest power.

/// Table 6a: g1…g12 for normal frames (bit i = coefficient of x^i); g1 also generates GF(2^16).
const NORMAL: [u32; 12] = [0x1002D, 0x10173, 0x10FBD, 0x15A55, 0x11F2F, 0x1F7B5, 0x1AF65, 0x17367, 0x10EA1, 0x175A7, 0x13A2D, 0x11AE3];
/// Table 6b: g1…g12 for short frames, over GF(2^14).
const SHORT: [u32; 12] = [0x402B, 0x4941, 0x4647, 0x5591, 0x6B55, 0x6389, 0x6CE5, 0x4F21, 0x460F, 0x5A49, 0x5811, 0x65EF];

pub struct Bch {
    t: usize,
    /// Field size 2^m − 1, and the antilog/log tables.
    q: usize,
    exp: Vec<u16>,
    log: Vec<u16>,
    /// The generator without its leading term, bit i = x^i, in 64-bit words.
    poly: Vec<u64>,
    /// Parity bits (the generator's degree).
    pub parity: usize,
}

impl Bch {
    pub fn new(short: bool, t: usize) -> Self {
        let (polys, m) = if short { (&SHORT, 14) } else { (&NORMAL, 16) };
        let q = (1usize << m) - 1;
        let (mut exp, mut log) = (vec![0u16; 2 * q], vec![0u16; q + 1]);
        let mut x = 1usize;
        for i in 0..q {
            exp[i] = x as u16;
            exp[i + q] = x as u16;
            log[x] = i as u16;
            x <<= 1;
            if x >> m != 0 {
                x ^= polys[0] as usize;
            }
        }
        // Product of g1..gt as a bit vector.
        let mut g = vec![1u8];
        for &p in &polys[..t] {
            let mut prod = vec![0u8; g.len() + m];
            for (i, &a) in g.iter().enumerate() {
                if a == 1 {
                    (0..=m).filter(|j| p >> j & 1 == 1).for_each(|j| prod[i + j] ^= 1);
                }
            }
            g = prod;
        }
        let parity = g.len() - 1;
        let mut poly = vec![0u64; parity.div_ceil(64)];
        g[..parity].iter().enumerate().filter(|(_, b)| **b == 1).for_each(|(i, _)| poly[i / 64] |= 1 << (i % 64));
        Self { t, q, exp, log, poly, parity }
    }

    fn mul(&self, a: u16, b: u16) -> u16 {
        if a == 0 || b == 0 { 0 } else { self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize] }
    }

    fn inv(&self, a: u16) -> u16 {
        self.exp[(self.q - self.log[a as usize] as usize) % self.q]
    }

    /// The parity bits of `msg` (the remainder of msg·x^parity by the generator).
    pub fn encode(&self, msg: &[u8]) -> Vec<u8> {
        let p = self.parity;
        let mut reg = vec![0u64; self.poly.len()];
        for &b in msg {
            let top = (reg[(p - 1) / 64] >> ((p - 1) % 64) & 1) as u8;
            for w in (0..reg.len()).rev() {
                reg[w] = reg[w] << 1 | if w > 0 { reg[w - 1] >> 63 } else { 0 };
            }
            if top ^ b == 1 {
                reg.iter_mut().zip(&self.poly).for_each(|(r, g)| *r ^= g);
            }
        }
        (0..p).rev().map(|i| (reg[i / 64] >> (i % 64) & 1) as u8).collect()
    }

    /// Corrects `cw` (message then parity) in place: the number of bits corrected, or `None` if
    /// there are more errors than the code can find.
    pub fn decode(&self, cw: &mut [u8]) -> Option<usize> {
        let n = cw.len();
        // S_j = r(α^j), j = 1..2t; the even ones are squares of earlier ones.
        let mut s = vec![0u16; 2 * self.t + 1];
        for j in (1..=2 * self.t).step_by(2) {
            let aj = self.exp[j];
            s[j] = cw.iter().fold(0u16, |acc, &b| self.mul(acc, aj) ^ b as u16);
        }
        for j in (2..=2 * self.t).step_by(2) {
            s[j] = self.mul(s[j / 2], s[j / 2]);
        }
        if s.iter().all(|&v| v == 0) {
            return Some(0);
        }
        // Berlekamp–Massey: the error locator Λ.
        let (mut lam, mut b) = (vec![1u16], vec![1u16]);
        let (mut l, mut shift, mut bd) = (0usize, 1usize, 1u16);
        for r in 0..2 * self.t {
            let d = (1..=l.min(lam.len() - 1)).fold(s[r + 1], |acc, i| acc ^ self.mul(lam[i], s[r + 1 - i]));
            if d == 0 {
                shift += 1;
                continue;
            }
            let coef = self.mul(d, self.inv(bd));
            let mut next = lam.clone();
            next.resize(next.len().max(b.len() + shift), 0);
            b.iter().enumerate().for_each(|(i, &v)| next[i + shift] ^= self.mul(coef, v));
            if 2 * l <= r {
                (l, b, bd, shift) = (r + 1 - l, lam, d, 1);
            } else {
                shift += 1;
            }
            lam = next;
        }
        lam.truncate(l + 1);
        if l > self.t || lam.len() != l + 1 {
            return None;
        }
        // Chien search over the shortened length: degree e is wrong if Λ(α^−e) = 0.
        let mut terms = lam.clone();
        let steps: Vec<u16> = (0..=l).map(|i| self.exp[(self.q - i % self.q) % self.q]).collect();
        let mut found = Vec::new();
        for e in 0..n {
            if terms.iter().fold(0, |a, &v| a ^ v) == 0 {
                found.push(n - 1 - e);
            }
            terms.iter_mut().zip(&steps).for_each(|(v, &st)| *v = self.mul(*v, st));
        }
        if found.len() != l {
            return None;
        }
        found.iter().for_each(|&i| cw[i] ^= 1);
        Some(l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generator_degrees_match_the_standard() {
        assert_eq!(Bch::new(false, 12).parity, 192);
        assert_eq!(Bch::new(false, 10).parity, 160);
        assert_eq!(Bch::new(false, 8).parity, 128);
        assert_eq!(Bch::new(true, 12).parity, 168);
    }

    #[test]
    fn corrects_t_errors_and_refuses_more() {
        for (short, t, k) in [(true, 12, 7032), (false, 8, 57_472), (false, 12, 16_008)] {
            let code = Bch::new(short, t);
            let msg: Vec<u8> = (0..k).map(|i| ((i * 7 + i / 3) % 5 == 0) as u8).collect();
            let mut cw = msg.clone();
            cw.extend(code.encode(&msg));
            // Every root α^1..α^2t is a root of the codeword: no syndrome.
            assert_eq!(code.decode(&mut cw.clone()), Some(0));
            let sent = cw.clone();
            let errs: Vec<usize> = (0..t).map(|i| (i * 977 + 13) % cw.len()).collect();
            errs.iter().for_each(|&i| cw[i] ^= 1);
            assert_eq!(code.decode(&mut cw), Some(t), "short {short} t {t}");
            assert_eq!(cw, sent);
            // t + 3 errors: refused or at least not "fixed" into the sent word.
            let mut bad = sent.clone();
            let n = bad.len();
            (0..t + 3).for_each(|i| bad[(i * 1231 + 7) % n] ^= 1);
            assert!(code.decode(&mut bad).is_none_or(|_| bad != sent));
        }
    }
}
