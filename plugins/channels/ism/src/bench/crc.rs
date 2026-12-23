//! Checksum finder: which check sits at the end of a group's frames. First the common CRCs, sums
//! and XORs, then a search of every CRC-8/16 polynomial (with init and final XOR) that fits.
//!
//! The search uses the CRC's linearity: for two frames of one length, CRC(a) ⊕ CRC(b) is the CRC
//! of a ⊕ b with init and final XOR 0, so the polynomial is found first and init and final XOR after.

use serde::Serialize;

/// A CRC in the usual parameter model (width, polynomial without its top bit, init, reflected
/// input and output, final XOR).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Crc {
    pub width: u8,
    pub poly: u32,
    pub init: u32,
    pub reflect: bool,
    pub xorout: u32,
}

impl Crc {
    pub fn compute(&self, data: &[u8]) -> u32 {
        let w = self.width as u32;
        let mask = if w == 32 { u32::MAX } else { (1 << w) - 1 };
        let top = 1u32 << (w - 1);
        let mut c = self.init & mask;
        for &byte in data {
            let b = if self.reflect { byte.reverse_bits() } else { byte } as u32;
            c ^= if w >= 8 { b << (w - 8) } else { b >> (8 - w) };
            for _ in 0..8 {
                c = if c & top != 0 { (c << 1) ^ self.poly } else { c << 1 } & mask;
            }
        }
        if self.reflect {
            c = c.reverse_bits() >> (32 - w);
        }
        (c ^ self.xorout) & mask
    }
}

/// Named checks: (name, CRC); sums and XORs are handled apart.
pub const CATALOGUE: &[(&str, Crc)] = &[
    ("CRC-8", Crc { width: 8, poly: 0x07, init: 0, reflect: false, xorout: 0 }),
    ("CRC-8/MAXIM", Crc { width: 8, poly: 0x31, init: 0, reflect: true, xorout: 0 }),
    ("CRC-8/CDMA2000", Crc { width: 8, poly: 0x9B, init: 0xFF, reflect: false, xorout: 0 }),
    ("CRC-8/SAE-J1850", Crc { width: 8, poly: 0x1D, init: 0xFF, reflect: false, xorout: 0xFF }),
    ("CRC-16/XMODEM", Crc { width: 16, poly: 0x1021, init: 0, reflect: false, xorout: 0 }),
    ("CRC-16/CCITT-FALSE", Crc { width: 16, poly: 0x1021, init: 0xFFFF, reflect: false, xorout: 0 }),
    ("CRC-16/KERMIT", Crc { width: 16, poly: 0x1021, init: 0, reflect: true, xorout: 0 }),
    ("CRC-16/MODBUS", Crc { width: 16, poly: 0x8005, init: 0xFFFF, reflect: true, xorout: 0 }),
    ("CRC-16/ARC", Crc { width: 16, poly: 0x8005, init: 0, reflect: true, xorout: 0 }),
    ("CRC-16/EN-13757", Crc { width: 16, poly: 0x3D65, init: 0, reflect: false, xorout: 0xFFFF }),
    ("CRC-16/DNP", Crc { width: 16, poly: 0x3D65, init: 0, reflect: true, xorout: 0xFFFF }),
    ("CRC-32", Crc { width: 32, poly: 0x04C1_1DB7, init: u32::MAX, reflect: true, xorout: u32::MAX }),
    ("CRC-32/MPEG-2", Crc { width: 32, poly: 0x04C1_1DB7, init: u32::MAX, reflect: false, xorout: 0 }),
];

/// A check that fits every frame.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Found {
    /// e.g. `CRC-16/XMODEM`, `sum8`, or `CRC-16 poly 0x8005 init 0x0000 xorout 0x0000 reflected`.
    pub name: String,
    /// The CRC, if it is one.
    pub crc: Option<Crc>,
    /// Bytes `start..end` of each frame are checked; the check follows at `end`, `width` bits.
    pub start: usize,
    /// Counted back from each frame's end: the check ends this many bytes before it.
    pub trailing: usize,
    pub width: u8,
    pub little_endian: bool,
}

impl Found {
    /// Where the check sits in a frame `len` bytes long: (covered bytes end, check end).
    pub fn span(&self, len: usize) -> (usize, usize) {
        let end = len - self.trailing;
        (end - self.width as usize / 8, end)
    }
}

/// Frame placements tried: covered data from byte 0–3, the check ending 0–2 bytes before the end.
fn placements(frames: &[Vec<u8>], width: u8) -> Vec<(usize, usize)> {
    let w = width as usize / 8;
    let min = frames.iter().map(Vec::len).min().unwrap_or(0);
    (0..=2usize)
        .flat_map(|t| (0..=3usize).map(move |s| (s, t)))
        .filter(|&(s, t)| s + w + t < min)
        .collect()
}

fn read(b: &[u8], le: bool) -> u32 {
    let it = b.iter().map(|&x| x as u32);
    if le { it.rev().fold(0, |a, x| a << 8 | x) } else { it.fold(0, |a, x| a << 8 | x) }
}

/// (covered data, check value) of each frame for one placement.
fn split(frames: &[Vec<u8>], s: usize, t: usize, width: u8, le: bool) -> Vec<(&[u8], u32)> {
    let w = width as usize / 8;
    frames.iter().map(|f| {
        let end = f.len() - t;
        (&f[s..end - w], read(&f[end - w..end], le))
    }).collect()
}

/// The distinct frames: repeats of one frame prove nothing.
fn distinct(frames: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut d: Vec<Vec<u8>> = frames.iter().filter(|f| !f.is_empty()).cloned().collect();
    d.sort();
    d.dedup();
    d
}

/// The common checks that fit every frame (several can, on few frames).
pub fn known(frames: &[Vec<u8>]) -> Vec<Found> {
    let frames = distinct(frames);
    type Sum = fn(&[u8]) -> u32;
    let sums: [(&str, Sum, u8); 4] = [
        ("sum8", |d| d.iter().fold(0u32, |a, &x| a + x as u32) & 0xFF, 8),
        ("sum8 negated (frame sums to 0)", |d| d.iter().fold(0u32, |a, &x| a + x as u32).wrapping_neg() & 0xFF, 8),
        ("xor8", |d| d.iter().fold(0u32, |a, &x| a ^ x as u32), 8),
        ("sum16", |d| d.iter().fold(0u32, |a, &x| a + x as u32) & 0xFFFF, 16),
    ];
    let mut out = Vec::new();
    let mut try_one = |name: &str, crc: Option<Crc>, f: &dyn Fn(&[u8]) -> u32, width: u8| {
        // A `width`-bit check passes a random frame one time in 2^width: ask for 24 bits of agreement.
        if frames.len() * width as usize >= 24 {
            for le in if width > 8 { vec![false, true] } else { vec![false] } {
                for (s, t) in placements(&frames, width) {
                    if split(&frames, s, t, width, le).iter().all(|(d, c)| f(d) == *c) {
                        out.push(Found { name: name.into(), crc, start: s, trailing: t, width, little_endian: le });
                    }
                }
            }
        }
    };
    for (name, f, w) in sums {
        try_one(name, None, &f, w);
    }
    for (name, c) in CATALOGUE {
        try_one(name, Some(*c), &|d: &[u8]| c.compute(d), c.width);
    }
    out
}

/// Searches every polynomial of an 8- or 16-bit CRC, both bit orders and both byte orders, at
/// each placement. Needs three or more distinct frames of one length (only their differences
/// fix the polynomial); init stays 0 unless frames of other lengths pin it.
pub fn search(frames: &[Vec<u8>], width: u8) -> Vec<Found> {
    let frames = distinct(frames);
    // The frames of the most common length.
    let len = (0..=frames.iter().map(Vec::len).max().unwrap_or(0)).max_by_key(|&n| frames.iter().filter(|f| f.len() == n).count()).unwrap_or(0);
    let same: Vec<Vec<u8>> = frames.iter().filter(|f| f.len() == len).cloned().collect();
    if same.len() < 3 || !matches!(width, 8 | 16) {
        return Vec::new();
    }
    let mask = (1u32 << width) - 1;
    let mut out = Vec::new();
    for reflect in [false, true] {
        for le in if width > 8 { vec![false, true] } else { vec![false] } {
            for (s, t) in placements(&same, width) {
                let parts = split(&same, s, t, width, le);
                // Differences against the first frame.
                let diffs: Vec<(Vec<u8>, u32)> = parts[1..]
                    .iter()
                    .map(|(d, c)| (d.iter().zip(parts[0].0).map(|(a, b)| a ^ b).collect(), c ^ parts[0].1))
                    .collect();
                for poly in (1..=mask).step_by(2) {
                    let raw = Crc { width, poly, init: 0, reflect, xorout: 0 };
                    if !diffs.iter().all(|(d, c)| raw.compute(d) == *c) {
                        continue;
                    }
                    // Init and final XOR: with one length only, any init works with its own final XOR.
                    let others: Vec<(&[u8], u32)> = split(&frames, s, t, width, le).into_iter().filter(|(d, _)| d.len() != parts[0].0.len()).collect();
                    let fit = (0..=if others.is_empty() { 0 } else { mask }).find_map(|init| {
                        let c = Crc { init, ..raw };
                        let xorout = c.compute(parts[0].0) ^ parts[0].1;
                        let c = Crc { xorout, ..c };
                        others.iter().all(|(d, v)| c.compute(d) == *v).then_some(c)
                    });
                    if let Some(c) = fit {
                        let name = format!("CRC-{width} poly 0x{:0w$X} init 0x{:0w$X} xorout 0x{:0w$X}{}", c.poly, c.init, c.xorout, if reflect { " reflected" } else { "" }, w = width as usize / 4);
                        out.push(Found { name, crc: Some(c), start: s, trailing: t, width, little_endian: le });
                        if out.len() >= 16 {
                            return out;
                        }
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_check_values() {
        // The standard check value: the CRC of "123456789".
        let want = [0xF4, 0xA1, 0xDA, 0x4B, 0x31C3, 0x29B1, 0x2189, 0x4B37, 0xBB3D, 0xC2B7, 0xEA82, 0xCBF4_3926, 0x0376_E6E7];
        for ((name, c), w) in CATALOGUE.iter().zip(want) {
            assert_eq!(c.compute(b"123456789"), w, "{name}");
        }
    }

    fn frames(c: &Crc, le: bool) -> Vec<Vec<u8>> {
        [[0xA5u8, 0x01, 0x10, 0x22], [0xA5, 0x02, 0x10, 0x27], [0xA5, 0x03, 0x11, 0x20], [0xA5, 0x04, 0x0F, 0x33]]
            .iter()
            .map(|d| {
                let v = c.compute(d);
                let mut f = d.to_vec();
                let n = c.width as usize / 8;
                let mut b: Vec<u8> = (0..n).rev().map(|i| (v >> (8 * i)) as u8).collect();
                if le {
                    b.reverse();
                }
                f.extend(b);
                f
            })
            .collect()
    }

    #[test]
    fn finds_a_known_check_and_its_place() {
        let modbus = CATALOGUE.iter().find(|c| c.0 == "CRC-16/MODBUS").unwrap().1;
        let mut f = frames(&modbus, true);
        f.iter_mut().for_each(|f| f.push(0x00)); // a trailing byte after the check
        let found = known(&f);
        // (A reflected CRC also fits over its own low byte, so more than one place can match.)
        let m = found.iter().find(|x| x.name == "CRC-16/MODBUS" && x.trailing == 1).expect("found");
        assert_eq!((m.start, m.little_endian), (0, true));
        assert_eq!(m.span(7), (4, 6));
        // Frames with no check: nothing found; one frame alone proves nothing.
        assert!(known(&[vec![1, 2, 3, 4, 5], vec![9, 8, 7, 6, 5]]).iter().all(|x| x.width < 16));
        assert!(known(&f[..1]).iter().all(|x| x.width > 8));
    }

    #[test]
    fn searches_an_unknown_crc() {
        let odd = Crc { width: 8, poly: 0x2F, init: 0x00, reflect: false, xorout: 0x5A };
        let found = search(&frames(&odd, false), 8);
        let c = found.iter().filter_map(|f| f.crc).find(|c| c.poly == 0x2F && !c.reflect).expect("poly 0x2F");
        assert_eq!(c.xorout, 0x5A);
        let c16 = Crc { width: 16, poly: 0x8BB7, init: 0, reflect: false, xorout: 0x1234 };
        assert!(search(&frames(&c16, false), 16).iter().any(|f| f.crc.is_some_and(|c| c.poly == 0x8BB7) && f.start == 0 && f.trailing == 0));
        assert!(search(&frames(&odd, false)[..2], 8).is_empty(), "two frames are not enough");
    }
}
