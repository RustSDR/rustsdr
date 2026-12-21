//! Error control codes, written from the standards: DMR (ETSI TS 102 361-1 annex B), dPMR
//! (ETSI TS 102 490 clause 7), NXDN (NXDN TS 1-A clauses 4.5 and 4.6), the Yaesu System Fusion
//! description (4.5, appendices A and B), the M17 specification (appendices) and TIA-102.BAAA
//! (Reed-Solomon over GF(2^6)). Bits are MSB first.

/// Bits → integer, first bit most significant.
pub fn val(bits: &[bool]) -> u64 {
    bits.iter().fold(0, |a, &b| a << 1 | b as u64)
}

/// The low `n` bits of `v`, most significant first.
pub fn bits(v: u64, n: usize) -> Vec<bool> {
    (0..n).rev().map(|i| v >> i & 1 == 1).collect()
}

pub fn bytes_to_bits(b: &[u8]) -> Vec<bool> {
    b.iter().flat_map(|&x| bits(x as u64, 8)).collect()
}

pub fn bits_to_bytes(b: &[bool]) -> Vec<u8> {
    b.chunks(8).map(|c| val(c) as u8).collect()
}

/// A systematic binary block code given by its generator matrix: `parity[i]` is the parity of
/// data bit i (i = 0 is the first, most significant data bit). Codeword = data ‖ parity.
pub struct Code {
    pub k: usize,
    pub r: usize,
    pub parity: &'static [u32],
}

impl Code {
    pub fn parity_of(&self, d: u32) -> u32 {
        (0..self.k)
            .filter(|i| d >> (self.k - 1 - i) & 1 == 1)
            .fold(0, |p, i| p ^ self.parity[i])
    }

    pub fn encode(&self, d: u32) -> u32 {
        d << self.r | self.parity_of(d)
    }

    /// Corrects one bit error; `None` when the syndrome matches no single error.
    pub fn correct(&self, w: u32) -> Option<u32> {
        let s = (w & ((1 << self.r) - 1)) ^ self.parity_of(w >> self.r);
        if s == 0 {
            Some(w)
        } else if s.count_ones() == 1 {
            Some(w ^ s)
        } else {
            let i = self.parity.iter().position(|&p| p == s)?;
            Some(w ^ 1 << (self.r + self.k - 1 - i))
        }
    }

    /// Golay (24,12) or a shortened form of it (20,8), (18,6): the data bits of the codeword within
    /// 3 bit errors, by the syndrome decoder of the vocoder crate.
    pub fn golay(&self, w: u32) -> Option<u32> {
        let (d, e) = sdr_vocoder::fec::golay24_decode(w);
        (e <= 3 && d >> self.k == 0).then_some(d)
    }

    /// Nearest codeword within `t` bit errors (exhaustive: small codes only); its data bits.
    pub fn nearest(&self, w: u32, t: u32) -> Option<u32> {
        (0..1u32 << self.k)
            .map(|d| (d, (self.encode(d) ^ w).count_ones()))
            .filter(|&(_, e)| e <= t)
            .min_by_key(|&(_, e)| e)
            .map(|(d, _)| d)
    }
}

/// DMR slot type: Golay (20,8), table B.11.
pub const GOLAY_20_8: Code = Code {
    k: 8,
    r: 12,
    parity: &[0x3DA, 0xD99, 0x6CD, 0x367, 0xDC6, 0xA97, 0x93E, 0x8EB],
};
/// Extended Golay (24,12,8), generator x^11+x^10+x^6+x^5+x^4+x^2+1 plus even parity: the matrix
/// of the M17 specification and of System Fusion appendix A. DMR's (20,8) is its last 8 rows.
const GOLAY_24: [u32; 12] = [
    0xC75, 0x63B, 0xF68, 0x7B4, 0x3DA, 0xD99, 0x6CD, 0x367, 0xDC6, 0xA97, 0x93E, 0x8EB,
];
pub const GOLAY_24_12: Code = Code {
    k: 12,
    r: 12,
    parity: &GOLAY_24,
};
/// Golay (18,6,8): the (24,12) code shortened by 6 (P25 header words).
pub const GOLAY_18_6: Code = Code {
    k: 6,
    r: 12,
    parity: GOLAY_24.split_at(6).1,
};
/// DMR EMB: quadratic residue (16,7,6), table B.12.
pub const QR_16_7: Code = Code {
    k: 7,
    r: 9,
    parity: &[0x04F, 0x11E, 0x1B7, 0x1E2, 0x1C9, 0x0E5, 0x073],
};
/// BPTC rows, table B.15.
pub const HAMMING_15_11: Code = Code {
    k: 11,
    r: 4,
    parity: &[
        0b1001, 0b1101, 0b1111, 0b1110, 0b0111, 0b1010, 0b0101, 0b1011, 0b1100, 0b0110, 0b0011,
    ],
};
/// BPTC columns, table B.14.
pub const HAMMING_13_9: Code = Code {
    k: 9,
    r: 4,
    parity: &[
        0b1111, 0b1110, 0b0111, 0b1010, 0b0101, 0b1011, 0b1100, 0b0110, 0b0011,
    ],
};
/// Embedded LC rows, table B.16.
pub const HAMMING_16_11: Code = Code {
    k: 11,
    r: 5,
    parity: &[
        0b10011, 0b11010, 0b11111, 0b11100, 0b01110, 0b10101, 0b01011, 0b10110, 0b11001, 0b01101,
        0b00111,
    ],
};
/// CACH TACT, table B.17.
pub const HAMMING_7_4: Code = Code {
    k: 4,
    r: 3,
    parity: &[0b101, 0b111, 0b110, 0b011],
};
/// dPMR shortened Hamming (12,8), TS 102 490 table 7.1.
pub const HAMMING_12_8: Code = Code {
    k: 8,
    r: 4,
    parity: &[
        0b1110, 0b0111, 0b1010, 0b0101, 0b1011, 0b1100, 0b0110, 0b0011,
    ],
};

/// Short LC rows (TS 102 361-1 B.3.3): Hamming (17,12,3), g(x) = x^5 + x^2 + 1 shortened.
pub const HAMMING_17_12: Code = Code {
    k: 12,
    r: 5,
    parity: &[
        0b11011, 0b11111, 0b11101, 0b11100, 0b01110, 0b00111, 0b10001, 0b11010, 0b01101, 0b10100,
        0b01010, 0b00101,
    ],
};

/// MSB-first CRC of `width` bits (generator without its top term), starting from `init`.
pub fn crc(bits: &[bool], poly: u64, width: u32, init: u64) -> u64 {
    let mask = (1u64 << width) - 1;
    let mut c = init & mask;
    for &b in bits {
        let fb = (c >> (width - 1) & 1 == 1) ^ b;
        c = c << 1 & mask;
        if fb {
            c ^= poly;
        }
    }
    c
}

/// DMR CRC-CCITT (B.3.8): x^16 + x^12 + x^5 + 1, inverted.
pub fn crc_ccitt(bytes: &[u8]) -> u16 {
    crc(&bytes_to_bits(bytes), 0x1021, 16, 0) as u16 ^ 0xFFFF
}

/// DMR 32-bit message CRC (B.3.9): computed over the octets with each 16-bit word's octets
/// swapped; sent least significant octet first.
pub fn crc32_dmr(bytes: &[u8]) -> u32 {
    let swapped: Vec<u8> = bytes
        .chunks(2)
        .flat_map(|w| w.iter().rev().copied())
        .collect();
    crc(&bytes_to_bits(&swapped), 0x04C1_1DB7, 32, 0) as u32
}

/// DMR CRC-8 (B.3.7): x^8 + x^2 + x + 1, initial 0. Short LC check and hashed addresses.
pub fn crc8(bits: &[bool]) -> u8 {
    crc(bits, 0x07, 8, 0) as u8
}

/// DMR confirmed-data CRC-9 (B.3.10) over the block's data bits then the 7 serial-number bits,
/// inverted, then XOR the data type `mask` (rate ½ 0x0F0, rate ¾ 0x1FF, rate 1 0x10F).
pub fn crc9(data: &[u8], serial: u8, mask: u16) -> u16 {
    let mut b = bytes_to_bits(data);
    b.extend(bits(serial as u64, 7));
    (crc(&b, 0x59, 9, 0) as u16 ^ 0x1FF) ^ mask
}

/// Short LC (28 bits) → CRC-8 → three Hamming (17,12) rows + column parity, sent column by
/// column: 68 bits in four 17-bit CACH payloads (B.2.3).
pub fn slc_encode(slc: u32) -> Vec<bool> {
    let mut info = bits(slc as u64 & 0xFFF_FFFF, 28);
    info.extend(bits(crc8(&info) as u64, 8));
    let rows: Vec<Vec<bool>> = info
        .chunks(12)
        .map(|r| bits(HAMMING_17_12.encode(val(r) as u32) as u64, 17))
        .collect();
    let par: Vec<bool> = (0..17)
        .map(|c| rows[0][c] ^ rows[1][c] ^ rows[2][c])
        .collect();
    (0..68)
        .map(|k| match k % 4 {
            3 => par[k / 4],
            r => rows[r][k / 4],
        })
        .collect()
}

/// Inverse of [`slc_encode`]: one error per row corrected, then the column parity and CRC-8
/// must hold.
pub fn slc_decode(b: &[bool]) -> Option<u32> {
    let mut m = [[false; 17]; 4];
    for (k, &x) in b.iter().take(68).enumerate() {
        m[k % 4][k / 4] = x;
    }
    let mut info = Vec::with_capacity(36);
    for row in m.iter_mut().take(3) {
        let w = HAMMING_17_12.correct(val(row) as u32)?;
        row.copy_from_slice(&bits(w as u64, 17));
        info.extend(bits((w >> 5) as u64, 12));
    }
    if (0..17).any(|c| m[0][c] ^ m[1][c] ^ m[2][c] != m[3][c]) {
        return None;
    }
    (crc8(&info[..28]) as u64 == val(&info[28..])).then(|| val(&info[..28]) as u32)
}

/// DMR embedded LC checksum (B.3.11).
pub fn cs5(lc: &[u8]) -> u8 {
    (lc.iter().map(|&b| b as u32).sum::<u32>() % 31) as u8
}

/// BPTC (196,96) (B.1.1): 96 information bits (I(95) first) → 196 bits in transmit order.
pub fn bptc196_encode(info: &[bool]) -> Vec<bool> {
    let mut m = [[false; 15]; 13];
    let mut it = info.iter();
    for (r, row) in m.iter_mut().enumerate().take(9) {
        for (c, b) in row.iter_mut().enumerate().take(11) {
            if r > 0 || c >= 3 {
                *b = *it.next().unwrap_or(&false);
            }
        }
        let p = HAMMING_15_11.parity_of(val(&row[..11]) as u32);
        row[11..].copy_from_slice(&bits(p as u64, 4));
    }
    #[allow(clippy::needless_range_loop)] // column-wise over a row-major matrix
    for c in 0..15 {
        let d = val(&(0..9).map(|r| m[r][c]).collect::<Vec<_>>()) as u32;
        for (i, b) in bits(HAMMING_13_9.parity_of(d) as u64, 4)
            .into_iter()
            .enumerate()
        {
            m[9 + i][c] = b;
        }
    }
    let flat: Vec<bool> = std::iter::once(false)
        .chain(m.iter().flatten().copied())
        .collect();
    let mut tx = vec![false; 196];
    for (i, &b) in flat.iter().enumerate() {
        tx[i * 181 % 196] = b;
    }
    tx
}

/// Decodes BPTC (196,96) with iterated row/column single-error correction; `None` when parity
/// errors remain.
pub fn bptc196_decode(tx: &[bool]) -> Option<Vec<bool>> {
    let mut m = [[false; 15]; 13];
    for (r, row) in m.iter_mut().enumerate() {
        for (c, b) in row.iter_mut().enumerate() {
            *b = tx[(1 + r * 15 + c) * 181 % 196];
        }
    }
    let col = |m: &[[bool; 15]; 13], c: usize| val(&(0..13).map(|r| m[r][c]).collect::<Vec<_>>());
    for _ in 0..4 {
        let mut clean = true;
        for c in 0..15 {
            let w = col(&m, c) as u32;
            if let Some(f) = HAMMING_13_9.correct(w) {
                if f != w {
                    clean = false;
                    for (r, b) in bits(f as u64, 13).into_iter().enumerate() {
                        m[r][c] = b;
                    }
                }
            } else {
                clean = false;
            }
        }
        for row in m.iter_mut().take(9) {
            let w = val(row) as u32;
            if let Some(f) = HAMMING_15_11.correct(w) {
                if f != w {
                    clean = false;
                    row.copy_from_slice(&bits(f as u64, 15));
                }
            } else {
                clean = false;
            }
        }
        if clean {
            let mut out = Vec::with_capacity(96);
            for (r, row) in m.iter().enumerate().take(9) {
                out.extend(row[if r == 0 { 3 } else { 0 }..11].iter().copied());
            }
            return Some(out);
        }
    }
    None
}

/// Embedded LC BPTC (B.2.1): 9 LC octets → 128 bits, 32 per voice burst B–E.
pub fn embedded_encode(lc: &[u8; 9]) -> Vec<bool> {
    let b = bytes_to_bits(lc);
    let cs = bits(cs5(lc) as u64, 5);
    let mut m = [[false; 16]; 8];
    let mut k = 0;
    for (r, row) in m.iter_mut().enumerate().take(7) {
        let n = if r < 2 { 11 } else { 10 };
        row[..n].copy_from_slice(&b[k..k + n]);
        k += n;
        if r >= 2 {
            row[10] = cs[r - 2];
        }
        let p = HAMMING_16_11.parity_of(val(&row[..11]) as u32);
        row[11..].copy_from_slice(&bits(p as u64, 5));
    }
    // Row 7: even parity of each column.
    m[7] = std::array::from_fn(|c| (0..7).filter(|&r| m[r][c]).count() % 2 == 1);
    (0..128).map(|k| m[k % 8][k / 8]).collect()
}

pub fn embedded_decode(tx: &[bool]) -> Option<[u8; 9]> {
    let mut m = [[false; 16]; 8];
    for (k, &b) in tx.iter().enumerate().take(128) {
        m[k % 8][k / 8] = b;
    }
    for row in m.iter_mut().take(7) {
        let f = HAMMING_16_11.correct(val(row) as u32)?;
        row.copy_from_slice(&bits(f as u64, 16));
    }
    if (0..16).any(|c| (0..8).filter(|&r| m[r][c]).count() % 2 == 1) {
        return None;
    }
    let mut b = Vec::with_capacity(72);
    let mut cs = Vec::new();
    for (r, row) in m.iter().enumerate().take(7) {
        b.extend_from_slice(&row[..if r < 2 { 11 } else { 10 }]);
        if r >= 2 {
            cs.push(row[10]);
        }
    }
    let lc: [u8; 9] = bits_to_bytes(&b).try_into().ok()?;
    (cs5(&lc) as u64 == val(&cs)).then_some(lc)
}

// ---------- Reed-Solomon (12,9) over GF(2^8), B.3.6 ----------

fn gf_mul(a: u8, b: u8) -> u8 {
    let (mut a, mut b, mut p) = (a as u16, b, 0u16);
    while b != 0 {
        if b & 1 == 1 {
            p ^= a;
        }
        a <<= 1;
        if a & 0x100 != 0 {
            a ^= 0x11D;
        }
        b >>= 1;
    }
    p as u8
}

/// The three RS(12,9) parity octets (p2, p1, p0) of 9 message octets (m8 first).
pub fn rs129_parity(msg: &[u8]) -> [u8; 3] {
    const G: [u8; 3] = [0x0E, 0x38, 0x40];
    let mut r = [0u8; 3];
    for &m in msg.iter().take(9) {
        let fb = m ^ r[0];
        r = [
            r[1] ^ gf_mul(fb, G[0]),
            r[2] ^ gf_mul(fb, G[1]),
            gf_mul(fb, G[2]),
        ];
    }
    r
}

// ---------- Reed-Solomon over GF(2^6) (P25: x^6 + x + 1, roots α^1 … α^(n−k)) ----------

const GF64: ([u8; 126], [u8; 64]) = {
    let (mut exp, mut log) = ([0u8; 126], [0u8; 64]);
    let (mut x, mut i) = (1u8, 0);
    while i < 63 {
        exp[i] = x;
        exp[i + 63] = x;
        log[x as usize] = i as u8;
        x <<= 1;
        if x & 0x40 != 0 {
            x ^= 0x43;
        }
        i += 1;
    }
    (exp, log)
};

fn g64_mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        0
    } else {
        GF64.0[GF64.1[a as usize] as usize + GF64.1[b as usize] as usize]
    }
}

fn g64_inv(a: u8) -> u8 {
    GF64.0[(63 - GF64.1[a as usize] as usize) % 63]
}

fn g64_pow(i: usize) -> u8 {
    GF64.0[i % 63]
}

/// Polynomial (first entry highest degree) at `x`.
fn g64_eval(p: &[u8], x: u8) -> u8 {
    p.iter().fold(0, |a, &c| g64_mul(a, x) ^ c)
}

/// Systematic shortened RS codeword: `msg` hex symbols ‖ `np` parity symbols.
pub fn rs64_encode(msg: &[u8], np: usize) -> Vec<u8> {
    let mut g = vec![1u8]; // highest degree first
    for i in 1..=np {
        let r = g64_pow(i);
        let mut n = g.clone();
        n.push(0);
        for (j, &c) in g.iter().enumerate() {
            n[j + 1] ^= g64_mul(c, r);
        }
        g = n;
    }
    let mut rem = vec![0u8; np];
    for &m in msg {
        let fb = m ^ rem[0];
        rem.rotate_left(1);
        rem[np - 1] = 0;
        for j in 0..np {
            rem[j] ^= g64_mul(fb, g[j + 1]);
        }
    }
    [msg, &rem].concat()
}

/// Corrects up to `np`/2 symbol errors in place (Berlekamp–Massey, Chien, Forney); false when
/// the word is not correctable.
pub fn rs64_decode(w: &mut [u8], np: usize) -> bool {
    let s: Vec<u8> = (1..=np).map(|j| g64_eval(w, g64_pow(j))).collect();
    if s.iter().all(|&x| x == 0) {
        return true;
    }
    // Error locator Λ (lowest degree first).
    let (mut lam, mut b) = (vec![1u8], vec![1u8]);
    let (mut l, mut m, mut bb) = (0usize, 1usize, 1u8);
    for n in 0..np {
        let d = (1..=l.min(n)).fold(s[n], |d, i| {
            d ^ g64_mul(*lam.get(i).unwrap_or(&0), s[n - i])
        });
        if d == 0 {
            m += 1;
            continue;
        }
        let coef = g64_mul(d, g64_inv(bb));
        let old = lam.clone();
        lam.resize(lam.len().max(b.len() + m), 0);
        for (i, &x) in b.iter().enumerate() {
            lam[i + m] ^= g64_mul(coef, x);
        }
        if 2 * l <= n {
            (l, b, bb, m) = (n + 1 - l, old, d, 1);
        } else {
            m += 1;
        }
    }
    lam.truncate(l + 1);
    // Ω = S·Λ mod x^np.
    let omega: Vec<u8> = (0..np)
        .map(|k| (0..=k.min(l)).fold(0, |a, i| a ^ g64_mul(lam[i], s[k - i])))
        .collect();
    let ev = |p: &[u8], x: u8| p.iter().rev().fold(0, |a, &c| g64_mul(a, x) ^ c);
    let n = w.len();
    let mut found = 0;
    for (pos, sym) in w.iter_mut().enumerate() {
        let xinv = g64_inv(g64_pow(n - 1 - pos));
        if ev(&lam, xinv) != 0 {
            continue;
        }
        let dlam: Vec<u8> = (0..lam.len())
            .map(|i| if i % 2 == 1 { lam[i] } else { 0 })
            .skip(1)
            .collect();
        let den = ev(&dlam, xinv);
        if den == 0 {
            return false;
        }
        *sym ^= g64_mul(ev(&omega, xinv), g64_inv(den));
        found += 1;
    }
    found == l && (1..=np).all(|j| g64_eval(w, g64_pow(j)) == 0)
}

// ---------- dPMR: scrambler (x^9 + x^5 + 1, preset to ones) ----------

/// XORs `bits` with the dPMR scrambling sequence (the scrambler restarts for each block).
pub fn dpmr_scramble(bits: &mut [bool]) {
    let mut s = 0x1FFu16;
    for b in bits {
        let fb = (s >> 8 ^ s >> 4) & 1 == 1;
        *b ^= fb;
        s = (s << 1 | fb as u16) & 0x1FF;
    }
}

// ---------- Trellis codes: DMR rate ¾ data (B.2.4), P25 TSBK rate ½ ----------
// The rate ¾ table and the point order match SDRTrunk's `DMR_3_4_Node` and its
// `DataBlock3_4RateTrellisTest` (test `trellis34_matches_sdrtrunk`).

/// Constellation point → its two dibits (table B.7, the same as P25).
pub const POINTS: [u8; 16] = [
    0x2, 0xA, 0x7, 0xF, 0xE, 0x6, 0xB, 0x3, 0xD, 0x5, 0x8, 0x0, 0x1, 0x9, 0x4, 0xC,
];

/// Rate ¾ constellation point by (state = last input tribit, input tribit).
const TRELLIS34: [[u8; 8]; 8] = [
    [0, 8, 4, 12, 2, 10, 6, 14],
    [4, 12, 2, 10, 6, 14, 0, 8],
    [1, 9, 5, 13, 3, 11, 7, 15],
    [5, 13, 3, 11, 7, 15, 1, 9],
    [3, 11, 7, 15, 1, 9, 5, 13],
    [7, 15, 1, 9, 5, 13, 3, 11],
    [2, 10, 6, 14, 0, 8, 4, 12],
    [6, 14, 0, 8, 4, 12, 2, 10],
];

/// Transmit order of the 49 points: r, r + 4, … for r = 0..3.
pub fn point_order() -> impl Iterator<Item = usize> {
    (0..4).flat_map(|r| (r..49).step_by(4))
}

/// 18 octets → 48 tribits + a flush tribit → 49 points → 196 bits.
pub fn trellis34_encode(data: &[u8; 18]) -> Vec<bool> {
    let b = bytes_to_bits(data);
    let mut state = 0usize;
    let pts: Vec<u8> = b
        .chunks(3)
        .map(|c| val(c) as usize)
        .chain([0])
        .map(|t| {
            let p = POINTS[TRELLIS34[state][t] as usize];
            state = t;
            p
        })
        .collect();
    point_order().flat_map(|i| bits(pts[i] as u64, 4)).collect()
}

/// 196 received bits → 18 octets (hard-decision Viterbi over the 8 states).
pub fn trellis34_decode(b: &[bool]) -> [u8; 18] {
    let mut rx = [0u8; 49];
    for (k, i) in point_order().enumerate() {
        rx[i] = val(&b[4 * k..4 * k + 4]) as u8;
    }
    let mut cost = [u32::MAX / 2; 8];
    cost[0] = 0;
    let mut hist = Vec::with_capacity(49);
    for &r in &rx {
        let mut next = [u32::MAX; 8];
        let mut from = [0u8; 8];
        for (s, &c) in cost.iter().enumerate() {
            for (u, n) in next.iter_mut().enumerate() {
                let m = c + (POINTS[TRELLIS34[s][u] as usize] ^ r).count_ones();
                if m < *n {
                    *n = m;
                    from[u] = s as u8;
                }
            }
        }
        cost = next;
        hist.push(from);
    }
    let (mut s, mut t) = (0usize, [0u8; 49]);
    for i in (0..49).rev() {
        t[i] = s as u8;
        s = hist[i][s] as usize;
    }
    let b: Vec<bool> = t[..48].iter().flat_map(|&x| bits(x as u64, 3)).collect();
    bits_to_bytes(&b).try_into().unwrap()
}

// ---------- NXDN: convolutional code (K = 5, R = 1/2), puncturing, scrambler ----------

/// Rate ½ convolutional code with constraint length `k`; `g` are the two generators with bit j
/// the tap on the input j steps ago. Output G1, G2 per input bit.
pub fn conv_encode_k(input: &[bool], k: u32, g: [u32; 2]) -> Vec<bool> {
    let mut reg = 0u32; // bit j = input j steps ago
    let mut out = Vec::with_capacity(input.len() * 2);
    for &u in input {
        reg = (reg << 1 | u as u32) & ((1 << k) - 1);
        out.extend(g.map(|g| (reg & g).count_ones() % 2 == 1));
    }
    out
}

/// Hard-decision Viterbi for [`conv_encode_k`]; `None` entries are punctured (erased) bits. The
/// encoder starts and ends in state 0 (tail bits).
pub fn viterbi_k(coded: &[Option<bool>], k: u32, g: [u32; 2]) -> Vec<bool> {
    let n = coded.len() / 2;
    let states = 1usize << (k - 1);
    let mut cost = vec![u32::MAX / 2; states];
    cost[0] = 0;
    // One allocation for the whole trellis: step i's survivors are hist[i * states..][..states].
    let mut hist = vec![0u16; n * states];
    let mut next = vec![0u32; states];
    for i in 0..n {
        next.fill(u32::MAX / 2);
        let from = &mut hist[i * states..][..states];
        for (s, &c) in cost.iter().enumerate() {
            for u in 0..2 {
                let reg = (s << 1 | u) as u32;
                let m = (0..2)
                    .filter(|&j| {
                        coded[2 * i + j].is_some_and(|b| b != ((reg & g[j]).count_ones() % 2 == 1))
                    })
                    .count() as u32;
                let ns = (s << 1 | u) & (states - 1);
                if c + m < next[ns] {
                    next[ns] = c + m;
                    from[ns] = s as u16;
                }
            }
        }
        std::mem::swap(&mut cost, &mut next);
    }
    let mut s = 0usize;
    let mut out = vec![false; n];
    for i in (0..n).rev() {
        out[i] = s & 1 == 1;
        s = hist[i * states + s] as usize;
    }
    out
}

/// G1 = 1 + D^3 + D^4, G2 = 1 + D + D^2 + D^4 (NXDN, System Fusion and M17).
pub const K5: [u32; 2] = [0b11001, 0b10111];

pub fn conv_encode(input: &[bool]) -> Vec<bool> {
    conv_encode_k(input, 5, K5)
}

pub fn viterbi(coded: &[Option<bool>]) -> Vec<bool> {
    viterbi_k(coded, 5, K5)
}

/// Keeps the coded bits whose entry in the repeating linear pattern `pat` is set (M17 P1–P3).
pub fn puncture_seq(coded: &[bool], pat: &[bool]) -> Vec<bool> {
    coded
        .iter()
        .zip(pat.iter().cycle())
        .filter(|(_, p)| **p)
        .map(|(&b, _)| b)
        .collect()
}

/// Inverse of [`puncture_seq`]: `n` coded bits with erasures where bits were removed.
pub fn depuncture_seq(rx: &[bool], n: usize, pat: &[bool]) -> Vec<Option<bool>> {
    let mut it = rx.iter();
    pat.iter()
        .cycle()
        .take(n)
        .map(|&p| if p { it.next().copied() } else { None })
        .collect()
}

/// Removes the bits whose puncturing-matrix entry is 0. `p1`/`p2` are the G1/G2 rows.
pub fn puncture(coded: &[bool], p1: &[bool], p2: &[bool]) -> Vec<bool> {
    let p = p1.len();
    coded
        .iter()
        .enumerate()
        .filter(|(i, _)| if i % 2 == 0 { p1 } else { p2 }[i / 2 % p])
        .map(|(_, &b)| b)
        .collect()
}

/// Puts erasures back where [`puncture`] removed bits; `n` coded bits in total.
pub fn depuncture(rx: &[bool], n: usize, p1: &[bool], p2: &[bool]) -> Vec<Option<bool>> {
    let p = p1.len();
    let mut it = rx.iter();
    (0..n)
        .map(|i| {
            if if i % 2 == 0 { p1 } else { p2 }[i / 2 % p] {
                it.next().copied()
            } else {
                None
            }
        })
        .collect()
}

/// NXDN scrambling sequence for `n` symbols (TS 1-A figure 4.6-1: x^9 + x^4 + 1, S8..S0 preset
/// 0x0E4, output S0, shift right, new S8 = S0 ⊕ S4); `true` inverts.
pub fn nxdn_scramble_seq(n: usize) -> Vec<bool> {
    let mut s = 0x0E4u16;
    (0..n)
        .map(|_| {
            let out = s & 1;
            s = s >> 1 | (out ^ s >> 4 & 1) << 8;
            out == 1
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn min_distance(c: &Code) -> u32 {
        (1..1u32 << c.k)
            .map(|d| c.encode(d).count_ones())
            .min()
            .unwrap()
    }

    /// SDRTrunk `DMR_3_4_Node.DMR_TRANSITION_MATRIX` (GPL-3.0-or-later, © Dennis Sheirer): the
    /// transmitted 4-bit value by [state][input tribit].
    #[test]
    fn trellis34_matches_sdrtrunk() {
        const SDRTRUNK: [[u8; 8]; 8] = [
            [2, 13, 14, 1, 7, 8, 11, 4],
            [14, 1, 7, 8, 11, 4, 2, 13],
            [10, 5, 6, 9, 15, 0, 3, 12],
            [6, 9, 15, 0, 3, 12, 10, 5],
            [15, 0, 3, 12, 10, 5, 6, 9],
            [3, 12, 10, 5, 6, 9, 15, 0],
            [7, 8, 11, 4, 2, 13, 14, 1],
            [11, 4, 2, 13, 14, 1, 7, 8],
        ];
        for s in 0..8 {
            for t in 0..8 {
                assert_eq!(POINTS[TRELLIS34[s][t] as usize], SDRTRUNK[s][t]);
            }
        }
    }

    /// The rate ¾ encoder test of kchmck/p25.rs `coding/trellis.rs` (MIT, © Mick Koch): input
    /// tribits and the two dibits sent for each.
    #[test]
    fn trellis34_vector_from_p25rs() {
        let want = [
            (0, 0b0010), (0, 0b0010), (1, 0b1101), (2, 0b0111), (4, 0b1111),
            (5, 0b0101), (6, 0b1111), (7, 0b0001), (0, 0b1011), (7, 0b0100),
        ];
        let mut state = 0;
        for (u, w) in want {
            assert_eq!(POINTS[TRELLIS34[state][u] as usize], w, "input {u}");
            state = u;
        }
    }

    #[test]
    fn block_codes_have_their_distance() {
        assert_eq!(min_distance(&GOLAY_20_8), 8);
        assert_eq!(min_distance(&QR_16_7), 6);
        assert_eq!(min_distance(&HAMMING_15_11), 3);
        assert_eq!(min_distance(&HAMMING_13_9), 3);
        assert_eq!(min_distance(&HAMMING_16_11), 4);
        assert_eq!(min_distance(&HAMMING_7_4), 3);
        assert_eq!(min_distance(&HAMMING_12_8), 3);
    }

    #[test]
    fn short_lc_vectors_t6_t7_c3() {
        assert_eq!(min_distance(&HAMMING_17_12), 3);
        let payloads = |slc| -> Vec<u64> { slc_encode(slc).chunks(17).map(val).collect() };
        for (slc, crc, want) in [
            (0x2528C64, 0xAF, [0x0A720, 0x1B0E4, 0x1B799, 0x1C6A0]),
            (0x1803F00, 0x27, [0x000B9, 0x11594, 0x0199C, 0x130F5]),
            (0xF100308, 0x77, [0x15332, 0x00DBC, 0x0199C, 0x1FACC]),
        ] {
            assert_eq!(crc8(&bits(slc as u64, 28)), crc);
            assert_eq!(payloads(slc), want, "{slc:07X}");
            let mut b = slc_encode(slc);
            // One error in each Hamming row.
            for i in [0, 5, 66] {
                b[i] ^= true;
            }
            assert_eq!(slc_decode(&b), Some(slc));
        }
        // TG 9 hashes to 0x3F (T7).
        assert_eq!(crc8(&bits(9, 24)), 0x3F);
    }

    #[test]
    fn crc9_and_rate34_trellis_round_trip() {
        let d = [0x45u8, 0, 0, 0x37, 1, 2, 3, 4, 5, 6];
        let c = crc9(&d, 5, 0x0F0);
        assert!(c < 512);
        assert_ne!(c, crc9(&d, 6, 0x0F0));
        assert_ne!(c, crc9(&d, 5, 0x1FF));
        let data: [u8; 18] = core::array::from_fn(|i| (i * 37 + 11) as u8);
        let mut tx = trellis34_encode(&data);
        assert_eq!(tx.len(), 196);
        assert_eq!(trellis34_decode(&tx), data);
        for i in [3, 90, 177] {
            tx[i] ^= true;
        }
        assert_eq!(trellis34_decode(&tx), data);
    }

    #[test]
    fn golay_table_follows_from_its_polynomial() {
        // (23,12) generator x^11+x^10+x^6+x^5+x^4+x^2+1, extended by overall parity.
        for i in 0..12 {
            let m = 1u32 << (11 - i);
            let rem = crc(&bits(m as u64, 12), 0x475, 11, 0) as u32;
            let p = (m.count_ones() + rem.count_ones()) & 1;
            assert_eq!(rem << 1 | p, GOLAY_24_12.parity[i], "row {i}");
        }
        assert_eq!(GOLAY_24_12.parity[4..], *GOLAY_20_8.parity);
        assert_eq!(GOLAY_24_12.parity[6..], *GOLAY_18_6.parity);
        assert_eq!(min_distance(&GOLAY_24_12), 8);
        assert_eq!(min_distance(&GOLAY_18_6), 8);
    }

    #[test]
    fn reed_solomon_gf64_corrects_up_to_half_its_parity() {
        for (n, k) in [(36, 20), (24, 12), (24, 16)] {
            let np = n - k;
            let msg: Vec<u8> = (0..k).map(|i| (i * 13 + 5) as u8 & 63).collect();
            let cw = rs64_encode(&msg, np);
            assert_eq!(cw.len(), n);
            for errs in 0..=np / 2 {
                let mut w = cw.clone();
                for e in 0..errs {
                    w[(e * 7 + 3) % n] ^= (e as u8 * 11 + 1) & 63;
                }
                assert!(rs64_decode(&mut w, np), "({n},{k}) {errs} errors");
                assert_eq!(w, cw, "({n},{k}) {errs} errors");
            }
        }
    }

    #[test]
    fn k3_code_round_trip() {
        let mut info: Vec<bool> = (0..40).map(|i| (i * 3 + 1) % 5 < 2).collect();
        info.extend([false; 2]);
        let mut tx: Vec<Option<bool>> = conv_encode_k(&info, 3, [0b111, 0b101])
            .into_iter()
            .map(Some)
            .collect();
        tx[11] = tx[11].map(|b| !b);
        tx[50] = tx[50].map(|b| !b);
        assert_eq!(viterbi_k(&tx, 3, [0b111, 0b101]), info);
    }

    #[test]
    fn golay_corrects_three_errors() {
        for d in [0u32, 0x5A, 0xFF, 0x13] {
            let cw = GOLAY_20_8.encode(d);
            for e in [0u32, 1, 0x80001, 0x40210] {
                assert_eq!(GOLAY_20_8.golay(cw ^ e), Some(d), "{d:x} {e:x}");
            }
            // Four errors are detected, not mis-corrected.
            assert_eq!(GOLAY_20_8.golay(cw ^ 0xF), None);
        }
        for d in [0u32, 0xABC, 0xFFF] {
            assert_eq!(GOLAY_24_12.golay(GOLAY_24_12.encode(d) ^ 0x800401), Some(d));
        }
        assert_eq!(GOLAY_18_6.golay(GOLAY_18_6.encode(0x2A) ^ 0x20001), Some(0x2A));
    }

    #[test]
    fn hamming_corrects_one_error() {
        for c in [
            &HAMMING_15_11,
            &HAMMING_13_9,
            &HAMMING_16_11,
            &HAMMING_7_4,
            &HAMMING_12_8,
        ] {
            let cw = c.encode(0b101_1010_0110 & ((1 << c.k) - 1));
            for i in 0..c.k + c.r {
                assert_eq!(c.correct(cw ^ 1 << i), Some(cw));
            }
        }
        // Two errors in the extended (16,11,4) code are detected, not miscorrected.
        let cw = HAMMING_16_11.encode(0x2AB);
        assert_eq!(HAMMING_16_11.correct(cw ^ 0b11), None);
    }

    #[test]
    fn bptc196_round_trip_with_errors() {
        let info: Vec<bool> = (0..96).map(|i| (i * 7 + i / 5) % 3 == 0).collect();
        let mut tx = bptc196_encode(&info);
        assert_eq!(tx.len(), 196);
        assert_eq!(bptc196_decode(&tx).unwrap(), info);
        for i in [0, 17, 60, 101, 150, 195] {
            tx[i] ^= true;
        }
        assert_eq!(bptc196_decode(&tx).unwrap(), info);
    }

    #[test]
    fn bptc196_places_bits_as_table_b3() {
        // Table B.3: TX index 136 carries I(95), index 4 carries I(59), index 191 carries I(0).
        for (i, tx_idx) in [(0usize, 136usize), (36, 4), (95, 191)] {
            let mut info = vec![false; 96];
            info[i] = true;
            let tx = bptc196_encode(&info);
            assert!(tx[tx_idx], "I({}) at {tx_idx}", 95 - i);
        }
    }

    #[test]
    fn embedded_lc_round_trip() {
        let lc = [0x00, 0x00, 0x20, 0x00, 0x0C, 0x30, 0x2F, 0x9B, 0xE5];
        let mut tx = embedded_encode(&lc);
        assert_eq!(embedded_decode(&tx), Some(lc));
        // One error in each of two rows (bit k sits in row k % 8).
        tx[5] ^= true;
        tx[78] ^= true;
        assert_eq!(embedded_decode(&tx), Some(lc));
    }

    #[test]
    fn rs129_matches_generator_matrix() {
        // Table B.18: unit messages give the generator's parity columns.
        let rows = [
            [0x1C, 0xBC, 0xFD],
            [0x89, 0x31, 0x08],
            [0xAD, 0x41, 0x36],
            [0x7D, 0x71, 0x16],
            [0xF3, 0xA6, 0x3A],
            [0x08, 0x83, 0x7B],
            [0x3F, 0x6F, 0x02],
            [0x6C, 0x0D, 0xA7],
            [0x0E, 0x38, 0x40],
        ];
        for (i, want) in rows.iter().enumerate() {
            let mut m = [0u8; 9];
            m[i] = 1;
            assert_eq!(&rs129_parity(&m), want, "row {i}");
        }
    }

    #[test]
    fn crcs() {
        // CRC-CCITT of a message plus its (un-inverted) CRC leaves the inversion constant.
        let msg = [0x12u8, 0x34, 0x56, 0x78, 0x9A];
        let c = crc_ccitt(&msg) ^ 0xFFFF;
        let mut all = msg.to_vec();
        all.extend(c.to_be_bytes());
        assert_eq!(crc(&bytes_to_bits(&all), 0x1021, 16, 0), 0);
        // Standard CRC-32/MPEG-2 style register without init: "123456789" with words swapped back.
        assert_eq!(
            crc(&bytes_to_bits(b"123456789"), 0x04C1_1DB7, 32, 0xFFFF_FFFF),
            0x0376_E6E7
        );
        assert_eq!(
            crc32_dmr(b"2143658709"),
            crc(&bytes_to_bits(b"1234567890"), 0x04C1_1DB7, 32, 0) as u32
        );
        assert_eq!(cs5(&[255; 9]), (9 * 255 % 31) as u8);
    }

    #[test]
    fn convolutional_code_round_trip_through_puncturing() {
        let mut info: Vec<bool> = (0..32).map(|i| (i * 5 + 3) % 7 < 3).collect();
        info.extend([false; 4]);
        let (p1, p2) = ([true; 6], [true, true, false, true, true, false]);
        let mut tx = puncture(&conv_encode(&info), &p1, &p2);
        assert_eq!(tx.len(), 60);
        tx[9] ^= true;
        tx[40] ^= true;
        assert_eq!(viterbi(&depuncture(&tx, 72, &p1, &p2)), info);
    }

    #[test]
    fn scramblers_are_periodic_pn() {
        // 9-stage maximal-length LFSRs repeat every 511 steps.
        let s = nxdn_scramble_seq(1022);
        assert_eq!(s[..511], s[511..]);
        // docs/specs/nxdn-cc.md §9.1: the first 182 outputs, MSB first (2 padding bits).
        let mut pn = s[..182].to_vec();
        pn.extend([false; 2]);
        let hex: String = pn.chunks(4).map(|c| format!("{:X}", val(c))).collect();
        assert_eq!(hex, "272AC37A6E450AD3F6496FC9A9980C651A5FD163ACB3C4");
        assert_ne!(s[..255], s[256..511]);
        let mut a = vec![false; 1022];
        dpmr_scramble(&mut a);
        assert_eq!(a[..511], a[511..]);
    }
}
