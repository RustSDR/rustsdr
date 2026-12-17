//! Transmission Parameter Signalling (EN 300 744 §4.6): the 68-bit block carried one bit per
//! OFDM symbol, protected by a shortened BCH(67,53, t = 2) code.

/// s1–s16 of frames 1 and 3; frames 2 and 4 send it inverted.
const SYNC: u16 = 0b0011_0101_1110_1110;
/// h(x) = x^14 + x^9 + x^8 + x^6 + x^5 + x^4 + x^2 + x + 1, without the x^14 term.
const POLY: u16 = 0x0377;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Tps {
    /// 0–3 = frame 1–4 of the super-frame.
    pub frame: u8,
    pub constellation: u8,
    pub hierarchy: u8,
    pub hp_rate: u8,
    pub lp_rate: u8,
    pub guard: u8,
    pub mode: u8,
    /// s40–s47: the cell_id's high byte in frames 1 and 3, its low byte in frames 2 and 4, when
    /// the length indicator says it is sent.
    pub cell_byte: Option<u8>,
}

/// BCH parity (s54–s67) of s1–s53.
fn parity(msg: &[u8]) -> u16 {
    let mut reg = 0u16;
    for &b in msg {
        let fb = (b as u16 ^ (reg >> 13)) & 1;
        reg = (reg << 1) & 0x3FFF;
        if fb == 1 {
            reg ^= POLY;
        }
    }
    reg
}

fn push(bits: &mut Vec<u8>, v: u32, n: usize) {
    bits.extend((0..n).rev().map(|i| (v >> i & 1) as u8));
}

fn take(bits: &[u8], at: usize, n: usize) -> u32 {
    bits[at..at + n].iter().fold(0, |a, &b| a << 1 | b as u32)
}

impl Tps {
    /// s1–s67 (s0, the differential reference, is not a data bit).
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(67);
        let sync = if self.frame.is_multiple_of(2) { SYNC } else { !SYNC };
        push(&mut b, sync as u32, 16);
        push(&mut b, if self.cell_byte.is_some() { 0b011111 } else { 0b010111 }, 6);
        push(&mut b, self.frame as u32, 2);
        push(&mut b, self.constellation as u32, 2);
        push(&mut b, self.hierarchy as u32, 3);
        push(&mut b, self.hp_rate as u32, 3);
        push(&mut b, self.lp_rate as u32, 3);
        push(&mut b, self.guard as u32, 2);
        push(&mut b, self.mode as u32, 2);
        push(&mut b, self.cell_byte.unwrap_or(0) as u32, 8);
        push(&mut b, 0, 6);
        let p = parity(&b);
        push(&mut b, p as u32, 14);
        b
    }

    /// s1–s67 → TPS, correcting up to two bit errors. `None` if uncorrectable or no sync word.
    pub fn decode(bits: &[u8]) -> Option<Self> {
        if bits.len() < 67 {
            return None;
        }
        let mut b = bits[..67].to_vec();
        let syndrome = |b: &[u8]| parity(&b[..53]) ^ take(b, 53, 14) as u16;
        let s = syndrome(&b);
        if s != 0 {
            // Syndromes are linear: find one or two single-bit error syndromes that make up s.
            let single: Vec<u16> = (0..67)
                .map(|i| {
                    let mut e = vec![0u8; 67];
                    e[i] = 1;
                    syndrome(&e)
                })
                .collect();
            let fix = single.iter().position(|&x| x == s).map(|i| vec![i]).or_else(|| {
                (0..67).find_map(|i| (i + 1..67).find(|&j| single[i] ^ single[j] == s).map(|j| vec![i, j]))
            })?;
            fix.iter().for_each(|&i| b[i] ^= 1);
        }
        let sync = take(&b, 0, 16) as u16;
        let frame = take(&b, 22, 2) as u8;
        if sync != if frame.is_multiple_of(2) { SYNC } else { !SYNC } {
            return None;
        }
        let len = take(&b, 16, 6);
        Some(Tps {
            frame,
            constellation: take(&b, 24, 2) as u8,
            hierarchy: take(&b, 26, 3) as u8,
            hp_rate: take(&b, 29, 3) as u8,
            lp_rate: take(&b, 32, 3) as u8,
            guard: take(&b, 35, 2) as u8,
            mode: take(&b, 37, 2) as u8,
            cell_byte: (len == 0b011111).then(|| take(&b, 39, 8) as u8),
        })
    }

    /// Whether s1–s16 of `bits` look like either sync word (within `tol` bit errors).
    pub fn sync_at(bits: &[u8], tol: u32) -> bool {
        bits.len() >= 16 && {
            let w = take(bits, 0, 16) as u16;
            (w ^ SYNC).count_ones() <= tol || (w ^ !SYNC).count_ones() <= tol
        }
    }
}

/// Finds TPS blocks in a run of differential bits (`d[l]` = s of symbol l, `d[0]` unused) and
/// returns (symbol index of each block's s0, decoded TPS).
pub fn find_blocks(d: &[u8]) -> Vec<(usize, Tps)> {
    let mut out = Vec::new();
    let mut j = 0;
    while j + 68 <= d.len() {
        if Tps::sync_at(&d[j + 1..], 2)
            && let Some(t) = Tps::decode(&d[j + 1..j + 68])
        {
            out.push((j, t));
            j += 68;
        } else {
            j += 1;
        }
    }
    out
}

/// The 16-bit cell_id from consecutive blocks (high byte in frames 1/3, low byte in 2/4).
pub fn cell_id(blocks: &[(usize, Tps)]) -> Option<u16> {
    blocks.windows(2).find_map(|w| {
        let (a, b) = (w[0].1, w[1].1);
        (w[1].0 == w[0].0 + 68 && a.frame % 2 == 0 && b.frame == (a.frame + 1) % 4).then_some(())?;
        Some((a.cell_byte? as u16) << 8 | b.cell_byte? as u16)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_with_two_errors() {
        let t = Tps { frame: 2, constellation: 2, hierarchy: 0, hp_rate: 2, lp_rate: 0, guard: 3, mode: 1, cell_byte: Some(0xA5) };
        let mut b = t.encode();
        assert_eq!(b.len(), 67);
        assert_eq!(&b[16..22], &[0, 1, 1, 1, 1, 1]);
        assert_eq!(Tps::decode(&b), Some(t));
        b[3] ^= 1;
        b[60] ^= 1;
        assert_eq!(Tps::decode(&b), Some(t));
        b[30] ^= 1;
        b[40] ^= 1;
        assert_ne!(Tps::decode(&b), Some(t));
        // Frame 2 carries the inverted sync word; no cell id → length 010111.
        let t2 = Tps { frame: 1, cell_byte: None, ..t };
        let b2 = t2.encode();
        assert_eq!(&b2[..16], &[1, 1, 0, 0, 1, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 1]);
        assert_eq!(Tps::decode(&b2), Some(t2));
    }

    #[test]
    fn blocks_and_cell_id_from_a_bit_run() {
        let mut d = vec![1u8; 30];
        for f in 0..4u8 {
            let t = Tps { frame: f, mode: 1, cell_byte: Some(if f % 2 == 0 { 0x12 } else { 0x34 }), ..Default::default() };
            d.push(0);
            d.extend(t.encode());
        }
        let blocks = find_blocks(&d);
        assert_eq!(blocks.iter().map(|b| b.0).collect::<Vec<_>>(), [30, 98, 166, 234]);
        assert_eq!(cell_id(&blocks), Some(0x1234));
    }
}
