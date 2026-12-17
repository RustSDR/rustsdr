//! Reed-Solomon (255, 249) over GF(256) as VDL Mode 2 uses it: field polynomial
//! x^8 + x^7 + x^2 + x + 1, generator roots α^120 … α^125. Codewords are 255 octets, the first
//! one the highest-degree coefficient; the six check octets come last.

pub const N: usize = 255;
pub const K: usize = 249;
pub const NPAR: usize = 6;
const FCR: usize = 120;

const fn tables() -> ([u8; 512], [u8; 256]) {
    let mut exp = [0u8; 512];
    let mut log = [0u8; 256];
    let mut x: u16 = 1;
    let mut i = 0;
    while i < 255 {
        exp[i] = x as u8;
        exp[i + 255] = x as u8;
        log[x as usize] = i as u8;
        x <<= 1;
        if x & 0x100 != 0 {
            x ^= 0x187;
        }
        i += 1;
    }
    (exp, log)
}

const TABLES: ([u8; 512], [u8; 256]) = tables();
const EXP: [u8; 512] = TABLES.0;
const LOG: [u8; 256] = TABLES.1;

fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 { 0 } else { EXP[LOG[a as usize] as usize + LOG[b as usize] as usize] }
}

fn inv(a: u8) -> u8 {
    EXP[255 - LOG[a as usize] as usize]
}

fn alpha(e: usize) -> u8 {
    EXP[e % 255]
}

/// Generator polynomial, highest degree first (monic).
fn generator() -> [u8; NPAR + 1] {
    let mut g = [0u8; NPAR + 1];
    g[0] = 1;
    for (n, i) in (FCR..FCR + NPAR).enumerate() {
        // g ← g · (x + α^i)
        for j in (1..=n + 1).rev() {
            g[j] ^= mul(g[j - 1], alpha(i));
        }
    }
    g
}

/// The six check octets for 249 data octets.
pub fn parity(data: &[u8; K]) -> [u8; NPAR] {
    let g = generator();
    let mut p = [0u8; NPAR];
    for &b in data {
        let fb = b ^ p[0];
        for j in 0..NPAR - 1 {
            p[j] = p[j + 1] ^ mul(fb, g[j + 1]);
        }
        p[NPAR - 1] = mul(fb, g[NPAR]);
    }
    p
}

/// Polynomial (lowest degree first) evaluated at `x`.
fn eval(p: &[u8], x: u8) -> u8 {
    p.iter().rev().fold(0, |acc, &c| mul(acc, x) ^ c)
}

/// Corrects `cw` in place, with the octets at `erasures` unknown. Returns how many octets were
/// changed, or `None` when there are too many errors (2·errors + erasures > 6).
pub fn decode(cw: &mut [u8; N], erasures: &[usize]) -> Option<usize> {
    let synd: Vec<u8> = (0..NPAR).map(|j| cw.iter().fold(0, |s, &c| mul(s, alpha(FCR + j)) ^ c)).collect();
    if synd.iter().all(|&s| s == 0) {
        return Some(0);
    }
    if erasures.len() > NPAR {
        return None;
    }
    // Locators are lowest degree first; position i has degree 254 - i, X = α^(254 - i).
    let loc = |i: usize| alpha(N - 1 - i);
    let mut gamma = vec![1u8];
    for &i in erasures {
        gamma.push(0);
        for j in (1..gamma.len()).rev() {
            gamma[j] ^= mul(gamma[j - 1], loc(i));
        }
    }
    // Berlekamp-Massey, started from the erasure locator.
    let rho = erasures.len();
    let (mut c, mut b, mut l, mut m, mut bd) = (gamma.clone(), gamma, rho, 1usize, 1u8);
    for n in rho..NPAR {
        let d = (0..c.len().min(n + 1)).fold(0, |acc, i| acc ^ mul(c[i], synd[n - i]));
        if d == 0 {
            m += 1;
            continue;
        }
        let coef = mul(d, inv(bd));
        let mut t = c.clone();
        t.resize(t.len().max(b.len() + m), 0);
        for (i, &bi) in b.iter().enumerate() {
            t[i + m] ^= mul(coef, bi);
        }
        if 2 * l <= n + rho {
            l = n + 1 + rho - l;
            b = c;
            bd = d;
            m = 1;
        } else {
            m += 1;
        }
        c = t;
    }
    while c.len() > 1 && *c.last()? == 0 {
        c.pop();
    }
    let deg = c.len() - 1;
    if deg != l || deg > NPAR {
        return None;
    }
    // Errata evaluator Ω = S·Λ mod x^6, and the formal derivative Λ'.
    let mut omega = vec![0u8; NPAR];
    for (i, &ci) in c.iter().enumerate() {
        for (j, &sj) in synd.iter().enumerate() {
            if i + j < NPAR {
                omega[i + j] ^= mul(ci, sj);
            }
        }
    }
    let dc: Vec<u8> = (1..c.len()).map(|i| if i % 2 == 1 { c[i] } else { 0 }).collect();
    let mut fixed = 0;
    for (i, v) in cw.iter_mut().enumerate() {
        let p = N - 1 - i;
        let xinv = alpha(255 - p % 255);
        if eval(&c, xinv) != 0 {
            continue;
        }
        let den = eval(&dc, xinv);
        if den == 0 {
            return None;
        }
        // e = X^(1 - FCR) · Ω(X⁻¹) / Λ'(X⁻¹)
        let xpow = alpha((p * (255 + 1 - FCR % 255)) % 255);
        *v ^= mul(xpow, mul(eval(&omega, xinv), inv(den)));
        fixed += 1;
    }
    if fixed != deg {
        return None;
    }
    let clean = (0..NPAR).all(|j| cw.iter().fold(0, |s, &c| mul(s, alpha(FCR + j)) ^ c) == 0);
    clean.then_some(fixed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codeword(seed: u32) -> [u8; N] {
        let mut x = seed;
        let mut data = [0u8; K];
        for d in &mut data {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *d = x as u8;
        }
        let mut cw = [0u8; N];
        cw[..K].copy_from_slice(&data);
        cw[K..].copy_from_slice(&parity(&data));
        cw
    }

    #[test]
    fn field_is_primitive() {
        let mut seen = [false; 256];
        for e in 0..255 {
            assert!(!seen[alpha(e) as usize]);
            seen[alpha(e) as usize] = true;
        }
        assert_eq!(mul(alpha(200), inv(alpha(200))), 1);
    }

    #[test]
    fn corrects_errors_and_erasures() {
        let good = codeword(7);
        let mut cw = good;
        assert_eq!(decode(&mut cw, &[]), Some(0));
        // Up to three errors anywhere.
        for (k, pos) in [&[0usize][..], &[5, 200], &[1, 128, 254]].iter().enumerate() {
            let mut cw = good;
            for &p in *pos {
                cw[p] ^= 0x5A + k as u8;
            }
            assert_eq!(decode(&mut cw, &[]), Some(pos.len()));
            assert_eq!(cw, good);
        }
        // Erasures (the untransmitted check octets of short blocks) plus errors: 2e + f ≤ 6.
        for (errs, eras) in [(&[3usize][..], &[251usize, 252, 253, 254][..]), (&[10, 40][..], &[253, 254][..]), (&[][..], &[0, 9, 99, 249, 250, 254][..])] {
            let mut cw = good;
            for &p in errs.iter().chain(eras) {
                cw[p] = cw[p].wrapping_add(0x33);
            }
            assert!(decode(&mut cw, eras).is_some(), "{errs:?} {eras:?}");
            assert_eq!(cw, good);
        }
        // Four errors are too many: reported as uncorrectable.
        let mut cw = good;
        for p in [2, 50, 100, 150] {
            cw[p] ^= 0xFF;
        }
        assert!(decode(&mut cw, &[]).is_none());
    }
}
