//! Reed-Solomon over GF(2^8) with p(x) = x^8 + x^4 + x^3 + x^2 + 1 (0x11D) and generator roots
//! α^0 … α^(npar−1), shortened from n = 255: DAB+ RS(120,110) and DVB-T RS(204,188). The first
//! byte of a codeword is the highest-degree coefficient.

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
            x ^= 0x11D;
        }
        i += 1;
    }
    (exp, log)
}
const T: ([u8; 512], [u8; 256]) = tables();

fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        0
    } else {
        T.0[T.1[a as usize] as usize + T.1[b as usize] as usize]
    }
}
fn alpha(e: usize) -> u8 {
    T.0[e % 255]
}
fn inv(a: u8) -> u8 {
    T.0[255 - T.1[a as usize] as usize]
}

/// The `npar` parity bytes for `data`.
pub fn rs_parity(data: &[u8], npar: usize) -> Vec<u8> {
    let mut g = vec![0u8; npar + 1];
    g[0] = 1;
    for i in 0..npar {
        for j in (1..=i + 1).rev() {
            g[j] ^= mul(g[j - 1], alpha(i));
        }
    }
    let mut p = vec![0u8; npar];
    for &d in data {
        let f = d ^ p[0];
        p.rotate_left(1);
        p[npar - 1] = 0;
        for j in 0..npar {
            p[j] ^= mul(f, g[j + 1]);
        }
    }
    p
}

/// Corrects up to `npar / 2` byte errors in place. Returns the number of corrected bytes, or
/// `None` when there are too many errors.
pub fn rs_decode(cw: &mut [u8], npar: usize) -> Option<usize> {
    let n = cw.len();
    // Syndromes S_i = c(α^i).
    let s: Vec<u8> = (0..npar).map(|i| cw.iter().fold(0u8, |acc, &c| mul(acc, alpha(i)) ^ c)).collect();
    if s.iter().all(|&x| x == 0) {
        return Some(0);
    }
    // Berlekamp–Massey: error locator Λ (lowest degree first).
    let (mut lam, mut b) = (vec![1u8], vec![1u8]);
    let (mut l, mut m, mut bb) = (0usize, 1usize, 1u8);
    for k in 0..npar {
        let mut d = s[k];
        for i in 1..=l.min(lam.len() - 1) {
            d ^= mul(lam[i], s[k - i]);
        }
        if d == 0 {
            m += 1;
            continue;
        }
        let coef = mul(d, inv(bb));
        let mut t = lam.clone();
        if t.len() < b.len() + m {
            t.resize(b.len() + m, 0);
        }
        for (i, &bi) in b.iter().enumerate() {
            t[i + m] ^= mul(coef, bi);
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
            omega[i] ^= mul(lam[j], s[i - j]);
        }
    }
    // Chien search over the positions of the (shortened) codeword: position p has degree n-1-p.
    let mut found = 0;
    for (p, c) in cw.iter_mut().enumerate() {
        let deg = n - 1 - p;
        let xinv = alpha(255 - deg % 255); // X⁻¹ = α^(−deg)
        let v = lam.iter().rev().fold(0u8, |acc, &c| mul(acc, xinv) ^ c);
        if v != 0 {
            continue;
        }
        // Forney (first consecutive root 0): e = X · Ω(X⁻¹) / Λ'(X⁻¹).
        let om = omega.iter().rev().fold(0u8, |acc, &c| mul(acc, xinv) ^ c);
        // Λ'(X⁻¹) = Σ over odd i of λ_i·X^(−(i−1)).
        let (mut dl, mut xp) = (0u8, 1u8);
        for (i, &c) in lam.iter().enumerate().skip(1) {
            if i % 2 == 1 {
                dl ^= mul(c, xp);
            }
            xp = mul(xp, xinv);
        }
        if dl == 0 {
            return None;
        }
        *c ^= mul(alpha(deg), mul(om, inv(dl)));
        found += 1;
    }
    (found == l).then_some(found)
}
