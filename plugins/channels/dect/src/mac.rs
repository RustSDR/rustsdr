//! The DECT A-field (EN 300 175-3 §7): header, R-CRC and the tails this decoder reads (NT, QT
//! static system information and fixed part capabilities, MT encryption control). An A-field is a
//! `u64` with a0 (first bit on air) as the most significant bit. See docs/specs/dect.md.

/// The last 24 bits of the S-field: preamble tail and sync word, for base (RFP) and handset (PP).
pub const SYNC_RFP: u32 = 0xAA_E98A;
pub const SYNC_PP: u32 = 0x55_1675;

/// R-CRC: g(x) = x^16+x^10+x^8+x^7+x^3+1 over a0–a47 (register preset 0), last check bit inverted.
pub fn rcrc(data48: u64) -> u16 {
    let mut r = 0u16;
    for i in (0..48).rev() {
        let fb = ((data48 >> i) & 1 == 1) ^ (r & 0x8000 != 0);
        r <<= 1;
        if fb {
            r ^= 0x0589;
        }
    }
    r ^ 1
}

/// What the tail carries, as far as this decoder reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tail {
    /// NT: the 40-bit RFPI (kept only long enough to hash it).
    Identity(u64),
    /// QT static system information: NR, slot pair number, RF carriers available (bit c = carrier c), carrier number.
    System {
        nr: bool,
        sn: u8,
        carriers: u16,
        cn: u8,
    },
    /// QT fixed part capabilities: a12–a31 (physical and MAC layer), a32–a47 (higher layer).
    Capabilities {
        mac: u32,
        higher: u16,
    },
    /// MT encryption control: start (true) or stop.
    Encryption(bool),
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AField {
    pub ta: u8,
    pub ba: u8,
    pub tail: Tail,
}

impl AField {
    /// BA = 111: no B-field (a dummy bearer or one without traffic).
    pub fn traffic(&self) -> bool {
        self.ba != 0b111
    }
}

/// Bits ax..=ay (x ≥ 8) of the A-field `a`, ax most significant.
pub fn bits(a: u64, x: u32, y: u32) -> u64 {
    (a >> (63 - y)) & ((1 << (y - x + 1)) - 1)
}

/// The A-field if its R-CRC holds. `pp`: sent by a handset (the TA 111 code differs).
pub fn parse(a: u64, pp: bool) -> Option<AField> {
    if rcrc(a >> 16) != a as u16 {
        return None;
    }
    let (ta, ba) = (bits(a, 0, 2) as u8, bits(a, 4, 6) as u8);
    let tail = match ta {
        0b010 | 0b011 => Tail::Identity(bits(a, 8, 47)),
        0b100 => match bits(a, 8, 11) {
            0 | 1 => Tail::System {
                nr: bits(a, 11, 11) == 1,
                sn: bits(a, 12, 15) as u8,
                carriers: (0..10).fold(0, |m, c| m | (bits(a, 22 + c, 22 + c) as u16) << c),
                cn: bits(a, 34, 39) as u8,
            },
            3 => Tail::Capabilities {
                mac: bits(a, 12, 31) as u32,
                higher: bits(a, 32, 47) as u16,
            },
            _ => Tail::Other,
        },
        // MT; TA 111 is MT only on a handset's first transmission (a base's is paging).
        0b110 | 0b111 if ta == 0b110 || pp => match (bits(a, 8, 11), bits(a, 12, 13)) {
            (0b0101, 0b00 | 0b10) => Tail::Encryption(true),
            (0b0101, 0b01) => Tail::Encryption(false),
            _ => Tail::Other,
        },
        // CT (signalling: dialled numbers and the like), PT (paging) and escape are not read.
        _ => Tail::Other,
    };
    Some(AField { ta, ba, tail })
}

/// Higher-layer capabilities a32–a46 (EN 300 175-5 table F.1).
pub const HIGHER: [&str; 15] = [
    "ADPCM/G.726 voice",
    "GAP basic speech",
    "non-voice circuit switched",
    "non-voice packet switched",
    "authentication required (DSAA)",
    "cipher supported (DSC)",
    "location registration",
    "SIM services",
    "non-static fixed part",
    "CISS",
    "CLMS",
    "COMS",
    "access rights requests",
    "external handover",
    "connection handover",
];

/// Physical and MAC layer capabilities a12–a31 (EN 300 175-3 table 7.14); "" = reserved.
pub const MAC: [&str; 20] = [
    "extended FP info",
    "double duplex bearers",
    "",
    "double slot",
    "half slot",
    "full slot",
    "frequency control",
    "page repetition",
    "C/O set-up on dummy",
    "C/L uplink",
    "C/L downlink",
    "basic A-field set-up",
    "advanced A-field set-up",
    "B-field set-up",
    "CF messages",
    "IN minimum delay",
    "IN normal delay",
    "IP error detection",
    "IP error correction",
    "multibearer",
];

/// a33 "GAP basic speech" set.
pub fn gap(higher: u16) -> bool {
    higher >> 14 & 1 == 1
}

/// a37 "DSC cipher supported" set.
pub fn cipher(higher: u16) -> bool {
    higher >> 10 & 1 == 1
}

/// Names of the capabilities set, higher layer first.
pub fn capabilities(mac: u32, higher: u16) -> Vec<&'static str> {
    let hi = HIGHER
        .iter()
        .enumerate()
        .filter(|(i, _)| higher >> (15 - i) & 1 == 1);
    let lo = MAC
        .iter()
        .enumerate()
        .filter(|(i, n)| !n.is_empty() && mac >> (19 - i) & 1 == 1);
    hi.chain(lo).map(|(_, n)| *n).collect()
}

/// Access rights class of an RFPI (a9–a11).
pub fn class(rfpi: u64) -> &'static str {
    match rfpi >> 36 & 7 {
        0 => "A (residential)",
        1 => "B (private multi-cell)",
        2 => "C (public)",
        3 => "D (public GSM/UMTS)",
        4 => "E (PP to PP)",
        _ => "reserved",
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// A-field from header codes and a 40-bit tail, with its R-CRC.
    pub fn afield(ta: u8, ba: u8, tail: u64) -> u64 {
        let d = (ta as u64) << 45 | (ba as u64 & 7) << 41 | (tail & ((1 << 40) - 1));
        d << 16 | rcrc(d) as u64
    }

    /// `v` into tail bits ax..=ay (x ≥ 8).
    fn put(x: u32, y: u32, v: u64) -> u64 {
        v << (47 - y) & (((1u64 << (y - x + 1)) - 1) << (47 - y))
    }

    /// QT static system information (normal RFP half frame).
    pub fn system(sn: u8, cn: u8, carriers: u16) -> u64 {
        put(8, 11, 0)
            | put(12, 15, sn as u64)
            | (0..10).fold(0, |m, c| {
                m | put(22 + c, 22 + c, (carriers >> c & 1) as u64)
            })
            | put(34, 39, cn as u64)
    }

    /// QT fixed part capabilities.
    pub fn capabilities(mac: u32, higher: u16) -> u64 {
        put(8, 11, 3) | put(12, 31, mac as u64) | put(32, 47, higher as u64)
    }

    /// MT encryption control: `cmd` 0000 start request, 0001 start confirm, 0010 start grant, 01xx stop.
    pub fn encryption(cmd: u8) -> u64 {
        put(8, 11, 0b0101) | put(12, 15, cmd as u64)
    }

    /// A full-slot burst: S-field, A-field, then 324 B- and X-field bits from `fill` (no content).
    pub fn burst(pp: bool, a: u64, mut fill: impl FnMut() -> bool) -> Vec<bool> {
        let s = if pp { 0x5555_1675u64 } else { 0xAAAA_E98A };
        let head = (0..32).rev().map(|i| s >> i & 1 == 1);
        let af = (0..64).rev().map(|i| a >> i & 1 == 1);
        head.chain(af).chain((0..324).map(|_| fill())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    #[test]
    fn crc_round_trip_and_single_errors() {
        let a = afield(0b011, 0b111, 0x00_1234_5678);
        assert!(parse(a, false).is_some());
        for bit in 0..64 {
            assert!(parse(a ^ 1 << bit, false).is_none(), "bit {bit}");
        }
        // The inverted last check bit: an all-zero A-field is not a codeword.
        assert!(parse(0, false).is_none());
        assert_eq!(rcrc(0), 1);
    }

    #[test]
    fn header_and_identity() {
        let f = parse(afield(0b011, 0b111, 0x0A_BCDE_F012), false).unwrap();
        assert_eq!(
            (f.ta, f.traffic(), f.tail),
            (3, false, Tail::Identity(0x0A_BCDE_F012))
        );
        assert!(parse(afield(0b011, 0b000, 1), false).unwrap().traffic());
        assert_eq!(class(0x0A_BCDE_F012), "A (residential)");
        assert_eq!(class(0x2A_BCDE_F012), "C (public)");
    }

    #[test]
    fn system_information() {
        let f = parse(afield(0b100, 0b111, system(7, 5, 0x3FF)), false).unwrap();
        assert_eq!(
            f.tail,
            Tail::System {
                nr: false,
                sn: 7,
                carriers: 0x3FF,
                cn: 5
            }
        );
        // Carrier 0 is a22, the first of the ten bits.
        let t = system(0, 0, 1);
        assert_eq!(bits(afield(4, 7, t), 22, 22), 1);
    }

    #[test]
    fn capabilities_and_gap() {
        // a33 GAP, a37 DSC, a17 full slot.
        let higher = 1 << 14 | 1 << 10;
        let mac = 1 << (19 - 5);
        let f = parse(
            afield(0b100, 0b111, synth::capabilities(mac, higher)),
            false,
        )
        .unwrap();
        assert_eq!(f.tail, Tail::Capabilities { mac, higher });
        assert!(gap(higher) && cipher(higher) && !gap(1 << 15));
        assert_eq!(
            super::capabilities(mac, higher),
            ["GAP basic speech", "cipher supported (DSC)", "full slot"]
        );
    }

    #[test]
    fn encryption_control() {
        for (cmd, start) in [
            (0b0000, true),
            (0b0010, true),
            (0b1001, true),
            (0b0100, false),
        ] {
            let f = parse(afield(0b110, 0, encryption(cmd)), false).unwrap();
            assert_eq!(f.tail, Tail::Encryption(start), "{cmd:04b}");
        }
        // TA 111 is paging from a base, MT from a handset.
        assert_eq!(
            parse(afield(0b111, 0, encryption(0)), false).unwrap().tail,
            Tail::Other
        );
        assert_eq!(
            parse(afield(0b111, 0, encryption(0)), true).unwrap().tail,
            Tail::Encryption(true)
        );
        // C-channel data is never read.
        assert_eq!(
            parse(afield(0b000, 0, encryption(0)), false).unwrap().tail,
            Tail::Other
        );
    }
}
