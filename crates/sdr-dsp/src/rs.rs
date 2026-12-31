//! Reed-Solomon over GF(2^8) (and GF(64)), shortened from n = 255 (63); the first byte of a codeword is the
//! highest-degree coefficient. [`DVB`]: p(x) = x^8 + x^4 + x^3 + x^2 + 1 (0x11D) with generator
//! roots α^0 … α^(npar−1), for DAB+ RS(120,110) and DVB-T RS(204,188); [`FX25`] the same field
//! with roots from α^1. [`UAT`]:
//! p(x) = x^8 + x^7 + x^2 + x + 1 (0x187) with roots from α^120, for the 978 MHz UAT downlink.
//! [`JT65`]: GF(64), p(x) = x^6 + x + 1 (0x43), roots from α^3 (WSJT-X's RS(63,12)).

/// Exponent and log tables of GF(2^m), m ≤ 8.
pub const fn tables(poly: u16, m: u32) -> ([u8; 512], [u8; 256]) {
    let n = (1 << m) - 1;
    let mut exp = [0u8; 512];
    let mut log = [0u8; 256];
    let mut x: u16 = 1;
    let mut i = 0;
    while i < n {
        exp[i] = x as u8;
        exp[i + n] = x as u8;
        log[x as usize] = i as u8;
        x <<= 1;
        if x & (1 << m) != 0 {
            x ^= poly;
        }
        i += 1;
    }
    (exp, log)
}

/// A code: its field's tables, the first generator root's power and the field's order − 1.
pub struct Rs {
    t: ([u8; 512], [u8; 256]),
    fcr: usize,
    n: usize,
}

pub const DVB: Rs = Rs { t: tables(0x11D, 8), fcr: 0, n: 255 };
pub const UAT: Rs = Rs { t: tables(0x187, 8), fcr: 120, n: 255 };
/// FX.25: the [`DVB`] field with roots from α^1.
pub const FX25: Rs = Rs { t: tables(0x11D, 8), fcr: 1, n: 255 };
/// JT65: symbols of 6 bits.
pub const JT65: Rs = Rs { t: tables(0x43, 6), fcr: 3, n: 63 };

/// The `npar` parity bytes for `data` ([`DVB`]).
pub fn rs_parity(data: &[u8], npar: usize) -> Vec<u8> {
    DVB.parity(data, npar)
}

/// Corrects up to `npar / 2` byte errors in place ([`DVB`]). Returns the number of corrected
/// bytes, or `None` when there are too many errors.
pub fn rs_decode(cw: &mut [u8], npar: usize) -> Option<usize> {
    DVB.decode(cw, npar)
}

impl Rs {
    fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 { 0 } else { self.t.0[self.t.1[a as usize] as usize + self.t.1[b as usize] as usize] }
    }
    fn alpha(&self, e: usize) -> u8 {
        self.t.0[e % self.n]
    }
    fn inv(&self, a: u8) -> u8 {
        self.t.0[self.n - self.t.1[a as usize] as usize]
    }

    /// The `npar` parity bytes for `data`.
    pub fn parity(&self, data: &[u8], npar: usize) -> Vec<u8> {
        let mut g = vec![0u8; npar + 1];
        g[0] = 1;
        for i in 0..npar {
            for j in (1..=i + 1).rev() {
                g[j] ^= self.mul(g[j - 1], self.alpha(self.fcr + i));
            }
        }
        let mut p = vec![0u8; npar];
        for &d in data {
            let f = d ^ p[0];
            p.rotate_left(1);
            p[npar - 1] = 0;
            for j in 0..npar {
                p[j] ^= self.mul(f, g[j + 1]);
            }
        }
        p
    }

    /// Corrects up to `npar / 2` byte errors in place. Returns the number of corrected bytes, or
    /// `None` when there are too many errors.
    pub fn decode(&self, cw: &mut [u8], npar: usize) -> Option<usize> {
        let n = cw.len();
        // Syndromes S_i = c(α^(fcr+i)).
        let s: Vec<u8> = (0..npar).map(|i| cw.iter().fold(0u8, |acc, &c| self.mul(acc, self.alpha(self.fcr + i)) ^ c)).collect();
        if s.iter().all(|&x| x == 0) {
            return Some(0);
        }
        // Berlekamp–Massey: error locator Λ (lowest degree first).
        let (mut lam, mut b) = (vec![1u8], vec![1u8]);
        let (mut l, mut m, mut bb) = (0usize, 1usize, 1u8);
        for k in 0..npar {
            let mut d = s[k];
            for i in 1..=l.min(lam.len() - 1) {
                d ^= self.mul(lam[i], s[k - i]);
            }
            if d == 0 {
                m += 1;
                continue;
            }
            let coef = self.mul(d, self.inv(bb));
            let mut t = lam.clone();
            if t.len() < b.len() + m {
                t.resize(b.len() + m, 0);
            }
            for (i, &bi) in b.iter().enumerate() {
                t[i + m] ^= self.mul(coef, bi);
            }
            if 2 * l <= k {
                l = k + 1 - l;
                b = lam;
                bb = d;
                m = 1;
            } else {
                m += 1;
            }
            lam = t;
        }
        if l > npar / 2 {
            return None;
        }
        // Ω = S·Λ mod x^npar.
        let mut omega = vec![0u8; npar];
        for i in 0..npar {
            for j in 0..=i.min(lam.len() - 1) {
                omega[i] ^= self.mul(lam[j], s[i - j]);
            }
        }
        // Chien search over the positions of the (shortened) codeword: position p has degree n-1-p.
        let mut found = 0;
        for (p, c) in cw.iter_mut().enumerate() {
            let deg = n - 1 - p;
            let xinv = self.alpha(self.n - deg % self.n); // X⁻¹ = α^(−deg)
            let v = lam.iter().rev().fold(0u8, |acc, &c| self.mul(acc, xinv) ^ c);
            if v != 0 {
                continue;
            }
            // Forney: e = X^(1−fcr) · Ω(X⁻¹) / Λ'(X⁻¹).
            let om = omega.iter().rev().fold(0u8, |acc, &c| self.mul(acc, xinv) ^ c);
            // Λ'(X⁻¹) = Σ over odd i of λ_i·X^(−(i−1)).
            let (mut dl, mut xp) = (0u8, 1u8);
            for (i, &c) in lam.iter().enumerate().skip(1) {
                if i % 2 == 1 {
                    dl ^= self.mul(c, xp);
                }
                xp = self.mul(xp, xinv);
            }
            if dl == 0 {
                return None;
            }
            *c ^= self.mul(self.alpha(deg * ((self.n + 1 - self.fcr) % self.n)), self.mul(om, self.inv(dl)));
            found += 1;
        }
        (found == l).then_some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jt65_code_corrects_25_symbol_errors() {
        let data: Vec<u8> = (0..12u32).map(|i| ((i * 37 + 5) % 64) as u8).collect();
        let mut cw = data.clone();
        cw.extend(JT65.parity(&data, 51));
        assert!(cw.iter().all(|s| *s < 64));
        assert_eq!(JT65.decode(&mut cw.clone(), 51), Some(0));
        let mut bad = cw.clone();
        for i in 0..25 {
            bad[i * 2 + 1] ^= (i as u8 % 63) + 1;
        }
        assert_eq!(JT65.decode(&mut bad, 51), Some(25));
        assert_eq!(bad, cw);
        // DVB's field is unchanged: 8 bytes corrected in RS(204,188).
        let d: Vec<u8> = (0..188).map(|i| i as u8).collect();
        let mut c = d.clone();
        c.extend(rs_parity(&d, 16));
        let good = c.clone();
        for i in 0..8 {
            c[i * 20] ^= 0x5A;
        }
        assert_eq!(rs_decode(&mut c, 16), Some(8));
        assert_eq!(c, good);
    }
}
