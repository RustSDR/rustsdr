//! Iridium Ring Alert (IRA) frame: the bits after the unique word.
//!
//! The frame is a run of 32-bit blocks, each BCH(31,21) with generator x^10+x^7+x^5+x^4+x^2+x+1
//! (1207) plus an even-parity bit. The first 96 bits interleave three blocks (the 63-bit header),
//! every 64 bits after that interleave two (one 42-bit page). Header: satellite ID (7 bits), spot
//! beam (6), position x, y, z (12-bit two's complement each, units of 4 km, Earth-centred), ring
//! alert interval (7), two flags, broadcast sub-band (5). A page is a paging identity (TMSI, 32
//! bits), zeros and the switching centre ID; an all-ones page ends the list. The identities are
//! never kept: only their number is.
//!
//! Layout and the BCH code from iridium-toolkit (BSD-2-Clause, © Sec & schneider) `bitsparser.py`
//! (`IridiumRAMessage`, `de_interleave`, `de_interleave3`) and `bch.py`; the code here is our own.

use serde::Serialize;

/// The downlink unique word after differential decoding (12 symbols, 2 bits each).
pub const UW_BITS: [u8; 24] = [
    0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1,
];
const POLY: u32 = 1207;
/// Header altitude offset (km) after the 4 km units: puts spot beams near 0 km and satellites
/// near their 780 km orbit (iridium-toolkit's rough geocentric conversion).
const EARTH_KM: f64 = 6378.0 - 23.0;

/// One decoded ring alert.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RingAlert {
    /// Iridium's internal satellite number (0-127), not the catalogue name.
    pub sat: u8,
    pub beam: u8,
    /// Geocentric latitude, longitude and height above the Earth (km). Alternating frames carry the
    /// satellite's own position (height near 780 km) and the centre of the spot beam on the ground.
    pub lat: f64,
    pub lon: f64,
    pub alt_km: f64,
    /// True for the satellite's position, false for a spot beam's.
    pub satellite: bool,
    /// Broadcast channel sub-band of the beam.
    pub bc_subband: u8,
    /// How many phones were paged. Their identities are dropped.
    pub pages: usize,
    /// Blocks that needed error correction.
    pub corrected: usize,
}

fn rem(mut v: u32) -> u32 {
    for i in (10..31).rev() {
        if v >> i & 1 == 1 {
            v ^= POLY << (i - 10);
        }
    }
    v
}

/// Syndrome → error pattern for every 1- and 2-bit error in 31 bits.
fn fixes() -> &'static [u32; 1024] {
    static T: std::sync::OnceLock<[u32; 1024]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 1024];
        for a in 0..31 {
            t[rem(1 << a) as usize] = 1 << a;
            for b in a + 1..31 {
                let e = 1 << a | 1 << b;
                t[rem(e) as usize] = e;
            }
        }
        t
    })
}

/// A 32-bit block (MSB first) → its 21 data bits and the bits corrected, or None.
fn check(block: u32) -> Option<(u32, u32)> {
    let cw = block >> 1;
    let s = rem(cw);
    let e = if s == 0 { 0 } else { fixes()[s as usize] };
    if s != 0 && e == 0 {
        return None;
    }
    let cw = cw ^ e;
    // The parity bit must agree once anything was corrected (iridium-toolkit's rule).
    if e != 0 && (cw.count_ones() + (block & 1)) % 2 == 1 {
        return None;
    }
    Some((cw >> 10, e.count_ones()))
}

/// 21 data bits → the 32-bit block.
pub fn encode(data: u32) -> u32 {
    let cw = (data & 0x1F_FFFF) << 10;
    let cw = cw | rem(cw);
    (cw << 1) | (cw.count_ones() % 2)
}

/// Splits `bits` (2·16·n) into n blocks: symbol pairs taken from the end, every n-th, bits swapped.
fn deinterleave(bits: &[u8], n: usize) -> Vec<u32> {
    let syms = bits.len() / 2;
    (0..n)
        .map(|j| {
            (0..syms / n).fold(0u32, |v, k| {
                let s = syms - 1 - j - n * k;
                (v << 2) | (bits[2 * s + 1] as u32) << 1 | bits[2 * s] as u32
            })
        })
        .collect()
}

/// The inverse of [`deinterleave`].
pub fn interleave(blocks: &[u32]) -> Vec<u8> {
    let n = blocks.len();
    let syms = 16 * n;
    let mut bits = vec![0u8; 2 * syms];
    for (j, b) in blocks.iter().enumerate() {
        for k in 0..16 {
            let s = syms - 1 - j - n * k;
            bits[2 * s + 1] = (b >> (31 - 2 * k) & 1) as u8;
            bits[2 * s] = (b >> (30 - 2 * k) & 1) as u8;
        }
    }
    bits
}

/// Position from the header's x, y, z (4 km units): (lat, lon, height km).
pub fn position(x: i32, y: i32, z: i32) -> (f64, f64, f64) {
    let (x, y, z) = (x as f64, y as f64, z as f64);
    let r = (x * x + y * y + z * z).sqrt();
    (z.atan2(x.hypot(y)).to_degrees(), y.atan2(x).to_degrees(), r * 4.0 - EARTH_KM)
}

/// Decodes the bits after the unique word. None unless the header's three blocks check and the
/// position is on the ground or in orbit.
pub fn parse(bits: &[u8]) -> Option<RingAlert> {
    if bits.len() < 96 {
        return None;
    }
    let (mut fixed, mut blocks) = (0, 0);
    let mut data = Vec::new();
    for b in deinterleave(&bits[..96], 3) {
        let (d, e) = check(b)?;
        data.push(d);
        fixed += e;
        blocks += (e > 0) as usize;
    }
    // Two bit errors per block are correctable, but a random block passes that often: noise
    // reads as a header unless it needed few fixes.
    if fixed > 2 {
        return None;
    }
    let h = data.iter().fold(0u64, |v, &d| v << 21 | d as u64);
    let f = |first: u32, len: u32| (h >> (63 - first - len) & ((1 << len) - 1)) as i32;
    let signed = |first| f(first + 1, 11) - (f(first, 1) << 11);
    let (x, y, z) = (signed(13), signed(25), signed(37));
    let (lat, lon, alt_km) = position(x, y, z);
    if !(-100.0..1500.0).contains(&alt_km) {
        return None;
    }
    let mut ra = RingAlert {
        sat: f(0, 7) as u8,
        beam: f(7, 6) as u8,
        lat,
        lon,
        alt_km,
        satellite: alt_km > 100.0,
        bc_subband: f(58, 5) as u8,
        pages: 0,
        corrected: blocks,
    };
    for chunk in bits[96..].as_chunks::<64>().0 {
        let mut page = 0u64;
        for b in deinterleave(chunk, 2) {
            let Some((d, e)) = check(b) else { return Some(ra) };
            ra.corrected += (e > 0) as usize;
            page = page << 21 | d as u64;
        }
        // The identity in `page` goes no further than this test.
        if page == (1 << 42) - 1 {
            break;
        }
        ra.pages += 1;
    }
    Some(ra)
}

/// A whole ring alert as bits after the unique word: header, `tmsis` pages, the end page.
pub fn build(sat: u8, beam: u8, xyz: [i32; 3], bc_subband: u8, tmsis: &[u32]) -> Vec<u8> {
    let mut h = (sat as u64 & 0x7F) << 56 | (beam as u64 & 0x3F) << 50;
    for (i, v) in xyz.iter().enumerate() {
        h |= (*v as u64 & 0xFFF) << (38 - 12 * i);
    }
    h |= 48 << 7 | 1 << 6 | (bc_subband as u64 & 0x1F);
    let mut bits = interleave(&[(h >> 42) as u32, (h >> 21) as u32 & 0x1F_FFFF, h as u32 & 0x1F_FFFF].map(encode));
    let pages = tmsis.iter().map(|&t| (t as u64) << 10 | 2 << 3).chain([(1u64 << 42) - 1]);
    for p in pages {
        bits.extend(interleave(&[encode((p >> 21) as u32), encode(p as u32 & 0x1F_FFFF)]));
    }
    bits
}

/// ECEF in 4 km units for a point at `lat`, `lon` (degrees) and height `alt_km` (as [`position`]).
pub fn xyz(lat: f64, lon: f64, alt_km: f64) -> [i32; 3] {
    let r = (alt_km + EARTH_KM) / 4.0;
    let (la, lo) = (lat.to_radians(), lon.to_radians());
    [r * la.cos() * lo.cos(), r * la.cos() * lo.sin(), r * la.sin()].map(|v| v.round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// iridium-toolkit's FORMAT.md example: xyz=(+1396,+0711,+0862) pos=(+28.82/+026.99) alt=797.
    #[test]
    fn published_position() {
        let (lat, lon, alt) = position(1396, 711, 862);
        assert_eq!(((lat * 100.0).round(), (lon * 100.0).round(), alt.round()), (2882.0, 2699.0, 797.0));
    }

    #[test]
    fn bch_corrects_two_bits_and_refuses_three() {
        let b = encode(0x12_3456);
        assert_eq!(check(b), Some((0x12_3456, 0)));
        assert_eq!(check(b ^ 1 << 7 ^ 1 << 20), Some((0x12_3456, 2)));
        assert_ne!(check(b ^ 0b1110 << 9).map(|c| c.0), Some(0x12_3456));
    }

    #[test]
    fn round_trip_without_identities() {
        let tmsi = 0x113D_BAF8u32;
        let bits = build(16, 37, [1396, 711, -862], 7, &[tmsi, 0x0600_0001]);
        let ra = parse(&bits).unwrap();
        assert_eq!((ra.sat, ra.beam, ra.bc_subband, ra.pages, ra.satellite), (16, 37, 7, 2, true));
        assert!((ra.lat + 28.82).abs() < 0.01, "{ra:?}");
        let json = serde_json::to_string(&ra).unwrap();
        for t in [tmsi.to_string(), format!("{tmsi:08x}"), format!("{tmsi:08X}")] {
            assert!(!json.contains(&t), "{json}");
        }
        // A damaged header block is not read as a ring alert.
        let mut bad = bits.clone();
        for i in [0, 3, 6, 9, 12, 15, 18] {
            bad[i] ^= 1;
        }
        assert_eq!(parse(&bad), None);
    }

    #[test]
    fn beam_position_on_the_ground() {
        let ra = parse(&build(5, 12, xyz(55.7, 12.6, 0.0), 3, &[])).unwrap();
        assert!(!ra.satellite && ra.alt_km.abs() < 5.0 && (ra.lat - 55.7).abs() < 0.2, "{ra:?}");
        assert_eq!(ra.pages, 0);
    }
}
