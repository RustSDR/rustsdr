//! First-generation 406 MHz beacon message (C/S T.001): BCH checks, protocol, 15-hex ID, position.
//! Bits are numbered as in T.001: `b[0]` is bit 1, the first bit-sync bit.

use serde::Serialize;

pub const SHORT_BITS: usize = 112;
pub const LONG_BITS: usize = 144;
pub const FRAME_SYNC_NORMAL: u16 = 0b000101111;
pub const FRAME_SYNC_SELF_TEST: u16 = 0b011010000;
/// BCH(82,61) over PDF-1 (bits 25-85) and BCH-1 (bits 86-106).
const G1: u64 = 0b1001101101100111100011;
/// BCH(38,26) over PDF-2 (bits 107-132) and BCH-2 (bits 133-144).
const G2: u64 = 0b1010100111001;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Beacon {
    /// The whole message after BCH correction, sync bits included (28 or 36 hex characters).
    pub message_hex: String,
    /// 15 hex characters: bits 26-85 with the position bits set to their defaults.
    pub hex_id: String,
    /// Maritime Identification Digits of the country the beacon is registered in.
    pub country: u16,
    pub protocol: &'static str,
    pub self_test: bool,
    pub long: bool,
    /// PDF-1 is valid after error correction.
    pub bch1_ok: bool,
    /// PDF-2 is valid after error correction; long messages only (orbitography beacons carry no
    /// PDF-2 check).
    pub bch2_ok: Option<bool>,
    /// Bits fixed in each checked field (0 for a field that could not be corrected).
    pub corrected: Vec<usize>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

/// `bits` MSB first, `first` counted from 1 as in T.001.
pub fn get(b: &[u8], first: usize, len: usize) -> u64 {
    b[first - 1..first - 1 + len]
        .iter()
        .fold(0, |v, &x| v << 1 | x as u64)
}

/// Remainder of `bits` divided by the generator `g` of degree `deg`.
pub fn bch_rem(bits: &[u8], g: u64, deg: u32) -> u64 {
    bits.iter().fold(0, |r, &x| {
        let r = r << 1 | x as u64;
        if r >> deg & 1 == 1 { r ^ g } else { r }
    })
}

/// Binary BCH decoder over GF(2^m) with primitive polynomial `poly` and roots α^1..α^2t (syndromes,
/// Berlekamp-Massey, Chien search). Corrects `cw` (`cw[0]` the coefficient of the highest power; a
/// shortened code is fine) in place: the number of bits fixed, or `None` when there are more
/// errors than the code can find.
pub fn bch_correct(cw: &mut [u8], m: u32, poly: u16, t: usize) -> Option<usize> {
    let n = (1usize << m) - 1;
    let (mut exp, mut log, mut x) = (vec![0u8; 2 * n], vec![0usize; n + 1], 1u16);
    for i in 0..n {
        (exp[i], exp[i + n], log[x as usize]) = (x as u8, x as u8, i);
        x <<= 1;
        if x >> m & 1 == 1 {
            x ^= poly;
        }
    }
    let mul = |a: u8, b: u8| {
        if a == 0 || b == 0 { 0 } else { exp[log[a as usize] + log[b as usize]] }
    };
    let top = cw.len() - 1;
    let mut s = vec![0u8; 2 * t];
    for (i, _) in cw.iter().enumerate().filter(|b| *b.1 == 1) {
        for (j, sj) in s.iter_mut().enumerate() {
            *sj ^= exp[(top - i) * (j + 1) % n];
        }
    }
    if s.iter().all(|&x| x == 0) {
        return Some(0);
    }
    // Berlekamp-Massey.
    let (mut c, mut b) = (vec![0u8; 2 * t + 1], vec![0u8; 2 * t + 1]);
    let (mut l, mut gap, mut bb) = (0usize, 1usize, 1u8);
    (c[0], b[0]) = (1, 1);
    for k in 0..2 * t {
        let mut d = s[k];
        for i in 1..=l {
            d ^= mul(c[i], s[k - i]);
        }
        if d == 0 {
            gap += 1;
            continue;
        }
        let coef = exp[(log[d as usize] + n - log[bb as usize]) % n];
        let prev = c.clone();
        for i in gap..=2 * t {
            c[i] ^= mul(coef, b[i - gap]);
        }
        if 2 * l <= k {
            (l, b, bb, gap) = (k + 1 - l, prev, d, 1);
        } else {
            gap += 1;
        }
    }
    if l > t {
        return None;
    }
    // Chien search over the positions the (shortened) code has.
    let pos: Vec<usize> = (0..cw.len())
        .filter(|&i| {
            let x = exp[(n - (top - i) % n) % n];
            let (mut v, mut xp) = (0u8, 1u8);
            for &ck in &c[..=l] {
                v ^= mul(ck, xp);
                xp = mul(xp, x);
            }
            v == 0
        })
        .collect();
    if pos.len() != l {
        return None;
    }
    for &p in &pos {
        cw[p] ^= 1;
    }
    Some(l)
}

/// Fills BCH-1 and, for a long message, BCH-2 (for tests and the demo radio).
pub fn add_bch(b: &mut [u8]) {
    fn fill(b: &mut [u8], from: usize, to: usize, g: u64, deg: u32) {
        let mut data = b[from - 1..to].to_vec();
        data.extend(std::iter::repeat_n(0, deg as usize));
        let r = bch_rem(&data, g, deg);
        for i in 0..deg as usize {
            b[to + i] = (r >> (deg as usize - 1 - i) & 1) as u8;
        }
    }
    fill(b, 25, 85, G1, 21);
    if b.len() == LONG_BITS {
        fill(b, 107, 132, G2, 12);
    }
}

fn protocol(user: bool, code: u64) -> &'static str {
    match (user, code) {
        (true, 0) => "orbitography",
        (true, 1) => "ELT aviation user",
        (true, 2) => "maritime user",
        (true, 3) => "serial user",
        (true, 4) => "national user",
        (true, 6) => "radio call sign user",
        (true, 7) => "test user",
        (false, 2) => "standard location EPIRB (MMSI)",
        (false, 3) => "standard location ELT (aircraft address)",
        (false, 4) => "standard location ELT (serial)",
        (false, 5) => "standard location ELT (operator)",
        (false, 6) => "standard location EPIRB (serial)",
        (false, 7) => "standard location PLB (serial)",
        (false, 8) => "national location ELT",
        (false, 9) => "ELT(DT) location",
        (false, 10) => "national location EPIRB",
        (false, 11) => "national location PLB",
        (false, 12) => "ship security (SSAS)",
        (false, 13) => "return link service location",
        (false, 14) => "standard location test",
        (false, 15) => "national location test",
        _ => "spare",
    }
}

/// Sign from a flag bit (1 = south / west) times degrees.
fn signed(b: &[u8], flag_bit: usize, deg: f64) -> f64 {
    if b[flag_bit - 1] == 1 { -deg } else { deg }
}

/// Decodes a 112- or 144-bit message (bit and frame sync included). `None` if the frame sync is
/// neither pattern (one wrong bit allowed) or the length is wrong.
pub fn parse(rx: &[u8]) -> Option<Beacon> {
    let mut fixed = rx.to_vec();
    let b = &mut fixed[..];
    let long = b.len() == LONG_BITS;
    if !long && b.len() != SHORT_BITS {
        return None;
    }
    let sync = get(b, 16, 9) as u16;
    let self_test = match (
        (sync ^ FRAME_SYNC_NORMAL).count_ones(),
        (sync ^ FRAME_SYNC_SELF_TEST).count_ones(),
    ) {
        (0..=1, _) => false,
        (_, 0..=1) => true,
        _ => return None,
    };
    // BCH(82,61) is BCH(127,106) shortened (3 errors), BCH(38,26) is BCH(63,51) shortened (2).
    let c1 = bch_correct(&mut b[24..106], 7, 0x89, 3);
    let mut corrected = vec![c1.unwrap_or(0)];
    let user = b[25] == 1;
    let code = if user { get(b, 37, 3) } else { get(b, 37, 4) };
    let orbitography = user && code == 0;
    let bch2_ok = (long && !orbitography).then(|| {
        let c2 = bch_correct(&mut b[106..144], 6, 0x43, 2);
        corrected.push(c2.unwrap_or(0));
        c2.is_some()
    });
    let b = &*b;
    let pdf2 = bch2_ok == Some(true);

    // Base position in PDF-1, composite with the PDF-2 offset; (lat, lon) in degrees.
    let offset = |sign_bit: usize, min: u64, sec: u64| {
        let v = min as f64 / 60.0 + sec as f64 * 4.0 / 3600.0;
        if b[sign_bit - 1] == 1 { v } else { -v }
    };
    let mut id = get(b, 26, 60);
    let pos = match (user, code) {
        (true, _) if long && !orbitography && pdf2 => Some((
            signed(
                b,
                108,
                get(b, 109, 7) as f64 + get(b, 116, 4) as f64 * 4.0 / 60.0,
            ),
            signed(
                b,
                120,
                get(b, 121, 8) as f64 + get(b, 129, 4) as f64 * 4.0 / 60.0,
            ),
        )),
        (false, 2..=7 | 12 | 14) => {
            id = id & !0x1F_FFFF | 0x0F_FBFF;
            let (mut lat, mut lon) = (
                signed(b, 65, get(b, 66, 9) as f64 / 4.0),
                signed(b, 75, get(b, 76, 10) as f64 / 4.0),
            );
            // Offsets of up to 30 minutes; bits 107-110 are 1101 when present.
            if pdf2 && get(b, 107, 4) == 0b1101 && get(b, 114, 5) <= 30 && get(b, 124, 5) <= 30 {
                lat += offset(113, get(b, 114, 5), get(b, 119, 4));
                lon += offset(123, get(b, 124, 5), get(b, 129, 4));
            }
            Some((lat, lon))
        }
        (false, 8 | 10 | 11 | 15) => {
            id = id & !0x7FF_FFFF | 0x3F8_1FE0;
            let (mut lat, mut lon) = (
                signed(
                    b,
                    59,
                    get(b, 60, 7) as f64 + get(b, 67, 5) as f64 * 2.0 / 60.0,
                ),
                signed(
                    b,
                    72,
                    get(b, 73, 8) as f64 + get(b, 81, 5) as f64 * 2.0 / 60.0,
                ),
            );
            // Bits 107-109 are 110 and bit 110 says an offset of up to 3 minutes follows.
            if pdf2 && get(b, 107, 4) == 0b1101 {
                lat += offset(113, get(b, 114, 2), get(b, 116, 4));
                lon += offset(120, get(b, 121, 2), get(b, 123, 4));
            }
            Some((lat, lon))
        }
        (false, 9 | 13) => {
            id = id & !0x7_FFFF | 0x3_FDFF;
            None
        }
        _ => None,
    }
    // Default (no fix) values decode out of range.
    .filter(|(lat, lon)| lat.abs() <= 90.0 && lon.abs() <= 180.0);
    Some(Beacon {
        message_hex: b.chunks(4).map(|n| format!("{:X}", get(n, 1, 4))).collect(),
        hex_id: format!("{id:015X}"),
        country: get(b, 27, 10) as u16,
        protocol: protocol(user, code),
        self_test,
        long,
        bch1_ok: c1.is_some(),
        bch2_ok,
        corrected,
        lat: pos.map(|p| p.0),
        lon: pos.map(|p| p.1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn bits(hex: &str) -> Vec<u8> {
        hex.chars()
            .flat_map(|c| {
                let v = c.to_digit(16).unwrap() as u8;
                (0..4).rev().map(move |i| v >> i & 1)
            })
            .collect()
    }

    /// Frames from dec406's tests/test_result.c (MIT, © Fabrice Morel).
    #[test]
    fn dec406_vectors() {
        let b = parse(&bits("FFFED0CE410D3A4975280088A54E5A1EC5B3")).unwrap();
        assert_eq!(b.message_hex, "FFFED0CE410D3A4975280088A54E5A1EC5B3");
        assert_eq!(
            (b.hex_id.as_str(), b.country, b.protocol, b.self_test),
            ("9C821A7492EA500", 228, "orbitography", true)
        );
        assert_eq!((b.bch1_ok, b.bch2_ok, b.lat), (true, None, None));

        let b = parse(&bits("FFFE2FCE3000000000000DBD0E4032053130")).unwrap();
        assert_eq!(
            (b.hex_id.as_str(), b.country, b.self_test),
            ("9C6000000000001", 227, false)
        );

        let b = parse(&bits("FFFED0CE2E0004900001309197C020000582")).unwrap();
        assert_eq!(
            (b.hex_id.as_str(), b.country, b.protocol),
            ("9C5C00092000026", 226, "test user")
        );
        assert_eq!(
            (b.bch1_ok, b.bch2_ok, b.self_test),
            (true, Some(true), true)
        );
        assert_eq!((b.lat, b.lon), (Some(1.0), Some(0.0)));

        let b = parse(&bits("FFFE2F8E3200000030004524F6B5840108C0")).unwrap();
        assert_eq!((b.bch1_ok, b.bch2_ok), (true, Some(true)));
        assert!(
            (b.lat.unwrap() - 48.016_667).abs() < 1e-5 && (b.lon.unwrap() - 1.983_333).abs() < 1e-5,
            "{b:?}"
        );

        // Invalid coordinates: no position.
        assert_eq!(
            parse(&bits("FFFE2F8E390000005FEFF8E9C74040000B04"))
                .unwrap()
                .lat,
            None
        );
        // Short message.
        let b = parse(&bits("FFFE2F4E3600000040002C72E3C0")).unwrap();
        assert_eq!(
            (b.long, b.bch1_ok, b.protocol),
            (false, true, "serial user")
        );

    }

    #[test]
    fn bch_corrects_up_to_three_and_two_errors() {
        let good = bits("FFFE2F8E3200000030004524F6B5840108C0");
        let want = parse(&good).unwrap();
        assert_eq!(want.corrected, [0, 0]);
        // PDF-1/BCH-1 is bits 25-106, PDF-2/BCH-2 bits 107-144.
        for (flips, n) in [
            (&[30][..], [1, 0]),
            (&[24, 105], [2, 0]),
            (&[40, 70, 99], [3, 0]),
            (&[106], [0, 1]),
            (&[110, 143], [0, 2]),
            (&[26, 60, 90, 120, 130], [3, 2]),
        ] {
            let mut x = good.clone();
            flips.iter().for_each(|&i| x[i] ^= 1);
            let b = parse(&x).unwrap();
            assert_eq!(b.corrected, n, "{flips:?}");
            assert_eq!(Beacon { corrected: want.corrected.clone(), ..b }, want, "{flips:?}");
        }
        // Three errors in PDF-2 are past what BCH(38,26) can fix: flagged, no offset used.
        let mut x = good.clone();
        [108, 115, 140].iter().for_each(|&i| x[i] ^= 1);
        let b = parse(&x).unwrap();
        assert_eq!((b.bch1_ok, b.bch2_ok), (true, Some(false)));
    }

    #[test]
    fn four_errors_in_pdf1_are_never_passed_off_as_clean() {
        let good = bits("FFFE2F8E3200000030004524F6B5840108C0");
        let (mut failed, mut patterns) = (0, 0);
        for a in (24..106).step_by(7) {
            for d in [3, 11, 29] {
                let mut x = good.clone();
                for i in [a, a + d, a + 2 * d, a + 3 * d] {
                    x[24 + (i - 24) % 82] ^= 1;
                }
                let b = parse(&x).unwrap();
                patterns += 1;
                // Four errors are at distance 3 or more from any other codeword.
                if b.bch1_ok {
                    assert_eq!(b.corrected[0], 3);
                    assert_ne!(b.hex_id, parse(&good).unwrap().hex_id);
                } else {
                    failed += 1;
                }
            }
        }
        assert!(failed * 2 > patterns, "{failed} of {patterns} rejected");
    }

    #[test]
    fn bch_round_trip() {
        let mut x = bits("FFFE2F8E3200000030004524F6B5840108C0");
        x[85..106].fill(0);
        x[132..].fill(0);
        add_bch(&mut x);
        assert_eq!(x, bits("FFFE2F8E3200000030004524F6B5840108C0"));
    }
}
