//! GPS LNAV (IS-GPS-200): word parity (spec §5.1), subframe framing (§5) and the clock/ephemeris
//! parameters at their IS-GPS-200 word and bit positions (§6).
//!
//! shortcut: checked against the standard's tables, not yet against an off-air capture; the tests
//! encode with the same tables they decode with.

/// LNAV preamble (first 8 bits of every subframe's TLM word), IS-GPS-200.
pub const PREAMBLE: u8 = 0x8B;

/// The six parity bits for a word, from its 24 source data bits (already corrected for the
/// previous word's D30*) and the previous word's last two transmitted bits. Spec §5.1.
pub fn parity(d: &[u8; 24], d29: u8, d30: u8) -> [u8; 6] {
    // 1-based masks over d1..d24, each with its leading D29* (0) or D30* (1) term.
    const M: [(u8, &[usize]); 6] = [
        (0, &[1, 2, 3, 5, 6, 10, 11, 12, 13, 14, 17, 18, 20, 23]),   // p25
        (1, &[2, 3, 4, 6, 7, 11, 12, 13, 14, 15, 18, 19, 21, 24]),   // p26
        (0, &[1, 3, 4, 5, 7, 8, 12, 13, 14, 15, 16, 19, 20, 22]),    // p27
        (1, &[2, 4, 5, 6, 8, 9, 13, 14, 15, 16, 17, 20, 21, 23]),    // p28
        (1, &[1, 3, 5, 6, 7, 9, 10, 14, 15, 16, 17, 18, 21, 22, 24]), // p29
        (0, &[3, 5, 6, 8, 9, 10, 11, 13, 15, 19, 22, 23, 24]),       // p30
    ];
    let mut out = [0u8; 6];
    for (k, (lead, idx)) in M.iter().enumerate() {
        let mut p = if *lead == 0 { d29 } else { d30 };
        for &i in *idx {
            p ^= d[i - 1];
        }
        out[k] = p;
    }
    out
}

/// Encodes 24 source bits into a 30-bit word: d1..d24 go out inverted when the previous word's D30
/// is 1; the parity is computed over the source bits (spec §5.1).
pub fn encode_word(data: &[u8; 24], d29: u8, d30: u8) -> [u8; 30] {
    let mut word = [0u8; 30];
    for (w, &b) in word.iter_mut().zip(data) {
        *w = b ^ d30;
    }
    word[24..].copy_from_slice(&parity(data, d29, d30));
    word
}

/// Checks a received 30-bit word against the previous word's last two bits. Returns the 24 source
/// data bits if the parity holds, else `None`.
pub fn decode_word(word: &[u8; 30], d29: u8, d30: u8) -> Option<[u8; 24]> {
    let mut d = [0u8; 24];
    for (o, &b) in d.iter_mut().zip(&word[..24]) {
        *o = b ^ d30;
    }
    (parity(&d, d29, d30) == word[24..]).then_some(d)
}

/// Clock and ephemeris parameters, scaled to SI units and radians (angles already × π).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ephemeris {
    pub prn: u8,
    pub week: u32,
    /// Issue of data (LNAV IODE), which SBAS long-term corrections name.
    pub iode: u8,
    /// A Galileo ephemeris (I/NAV): its own gravitational constant; `tgd` holds BGD(E1,E5b).
    pub galileo: bool,
    /// A BeiDou ephemeris (D1): CGCS2000's gravitational constant and Earth rotation rate, times in
    /// BDT; `tgd` holds TGD1 (B1I).
    pub beidou: bool,
    // Clock (subframe 1).
    pub toc: f64,
    pub af0: f64,
    pub af1: f64,
    pub af2: f64,
    pub tgd: f64,
    // Ephemeris (subframes 2, 3).
    pub toe: f64,
    pub sqrt_a: f64,
    pub e: f64,
    pub m0: f64,
    pub delta_n: f64,
    pub omega0: f64,
    pub omega: f64,
    pub omega_dot: f64,
    pub i0: f64,
    pub idot: f64,
    pub cuc: f64,
    pub cus: f64,
    pub crc: f64,
    pub crs: f64,
    pub cic: f64,
    pub cis: f64,
}

/// `2^e` as f64 (e may be negative), for the LSB scale factors.
fn p2(e: i32) -> f64 {
    2f64.powi(e)
}
const SC: f64 = std::f64::consts::PI; // semicircles → radians

/// A subframe's data bits: words 1..10, 24 source bits each, so word `w` bit `b` (both 1-based,
/// b ≤ 24) is index `(w - 1)·24 + b - 1`. A field split as "8 MSBs in bits 17–24, 24 LSBs in the
/// next word" is contiguous here.
type Data = [u8; 240];
const fn at(word: usize, bit: usize) -> usize {
    (word - 1) * 24 + bit - 1
}

/// One clock/ephemeris field: subframe, first data bit, width, signed, LSB exponent, semicircles.
struct Field {
    sf: usize,
    start: usize,
    bits: u32,
    signed: bool,
    exp: i32,
    semi: bool,
    get: fn(&Ephemeris) -> f64,
    set: fn(&mut Ephemeris, f64),
}

macro_rules! field {
    ($sf:expr, $w:expr, $b:expr, $n:expr, $signed:expr, $exp:expr, $semi:expr, $f:ident) => {
        Field { sf: $sf, start: at($w, $b), bits: $n, signed: $signed, exp: $exp, semi: $semi, get: |e| e.$f, set: |e, v| e.$f = v }
    };
}

/// The fields a fix needs, at their IS-GPS-200 positions (spec §6).
const FIELDS: [Field; 21] = [
    field!(1, 7, 17, 8, true, -31, false, tgd),
    field!(1, 8, 9, 16, false, 4, false, toc),
    field!(1, 9, 1, 8, true, -55, false, af2),
    field!(1, 9, 9, 16, true, -43, false, af1),
    field!(1, 10, 1, 22, true, -31, false, af0),
    field!(2, 3, 9, 16, true, -5, false, crs),
    field!(2, 4, 1, 16, true, -43, true, delta_n),
    field!(2, 4, 17, 32, true, -31, true, m0),
    field!(2, 6, 1, 16, true, -29, false, cuc),
    field!(2, 6, 17, 32, false, -33, false, e),
    field!(2, 8, 1, 16, true, -29, false, cus),
    field!(2, 8, 17, 32, false, -19, false, sqrt_a),
    field!(2, 10, 1, 16, false, 4, false, toe),
    field!(3, 3, 1, 16, true, -29, false, cic),
    field!(3, 3, 17, 32, true, -31, true, omega0),
    field!(3, 5, 1, 16, true, -29, false, cis),
    field!(3, 5, 17, 32, true, -31, true, i0),
    field!(3, 7, 1, 16, true, -5, false, crc),
    field!(3, 7, 17, 32, true, -31, true, omega),
    field!(3, 9, 1, 24, true, -43, true, omega_dot),
    field!(3, 10, 9, 14, true, -43, true, idot),
];
const WN: usize = at(3, 1); // subframe 1, 10 bits
const IODC_MSB: usize = at(3, 23); // subframe 1, 2 bits
const IODC_LSB: usize = at(8, 1); // subframe 1, 8 bits
const IODE_SF2: usize = at(3, 1);
const IODE_SF3: usize = at(10, 1);
const TOW: usize = at(2, 1); // HOW, 17 bits
const SF_ID: usize = at(2, 20); // HOW, 3 bits

fn get(d: &[u8], start: usize, n: u32) -> u64 {
    d[start..start + n as usize].iter().fold(0, |a, &b| (a << 1) | b as u64)
}
fn put(d: &mut [u8], start: usize, n: u32, v: u64) {
    for i in 0..n as usize {
        d[start + i] = ((v >> (n as usize - 1 - i)) & 1) as u8;
    }
}
fn unit(f: &Field) -> f64 {
    p2(f.exp) * if f.semi { SC } else { 1.0 }
}

/// A full week number from the broadcast 10-bit one. shortcut: assumes the era that began at week
/// 2048; past week 3071 take the era from the system clock.
fn full_week(wn: u32) -> u32 {
    2048 + wn
}

/// The ephemeris from subframes 1–3, if they belong to the same issue (IODC's low 8 bits = IODE in
/// both ephemeris subframes).
fn ephemeris(sub: &[Data; 3]) -> Option<(u32, Ephemeris)> {
    let iodc = get(&sub[0], IODC_MSB, 2) << 8 | get(&sub[0], IODC_LSB, 8);
    let (iode2, iode3) = (get(&sub[1], IODE_SF2, 8), get(&sub[2], IODE_SF3, 8));
    if iode2 != iode3 || iodc & 0xff != iode2 {
        return None;
    }
    let week = full_week(get(&sub[0], WN, 10) as u32);
    let mut e = Ephemeris { week, iode: iode2 as u8, ..Default::default() };
    for f in &FIELDS {
        let mut raw = get(&sub[f.sf - 1], f.start, f.bits) as i64;
        if f.signed && raw >> (f.bits - 1) & 1 == 1 {
            raw -= 1i64 << f.bits;
        }
        (f.set)(&mut e, raw as f64 * unit(f));
    }
    Some((week, e))
}

/// Encodes one subframe's data bits into 300 transmitted bits, after `d29`/`d30` (the previous
/// word's last bits; updated). Words 2 and 10 get their bits 23–24 chosen so they end in 0 0, as
/// IS-GPS-200 does, so every TLM goes out with an upright preamble.
fn encode_subframe(data: &Data, d29: &mut u8, d30: &mut u8, out: &mut Vec<u8>) {
    for w in 0..10 {
        let mut d: [u8; 24] = data[w * 24..w * 24 + 24].try_into().unwrap();
        if w == 1 || w == 9 {
            for t in 0..4u8 {
                (d[22], d[23]) = (t >> 1, t & 1);
                let p = parity(&d, *d29, *d30);
                if p[4] == 0 && p[5] == 0 {
                    break;
                }
            }
        }
        let word = encode_word(&d, *d29, *d30);
        (*d29, *d30) = (word[28], word[29]);
        out.extend_from_slice(&word);
    }
}

/// Subframes 1, 2 and 3 as broadcast (IS-GPS-200 layout): TLM preamble, HOW with the TOW count
/// (`tow_count` for subframe 1, then +1 each) and the clock/ephemeris fields. For tests and synthesis.
pub fn build_frame(week: u32, tow_count: u32, eph: &Ephemeris) -> Vec<u8> {
    let mut sub = [[0u8; 240]; 3];
    for (k, d) in sub.iter_mut().enumerate() {
        put(d, 0, 8, PREAMBLE as u64);
        put(d, TOW, 17, (tow_count + k as u32 + 1) as u64);
        put(d, SF_ID, 3, k as u64 + 1);
    }
    put(&mut sub[0], WN, 10, (week % 1024) as u64);
    let iode = 0x2a;
    put(&mut sub[0], IODC_LSB, 8, iode);
    put(&mut sub[1], IODE_SF2, 8, iode);
    put(&mut sub[2], IODE_SF3, 8, iode);
    for f in &FIELDS {
        let raw = ((f.get)(eph) / unit(f)).round() as i64;
        put(&mut sub[f.sf - 1], f.start, f.bits, (raw as u64) & ((1u64 << f.bits) - 1));
    }
    let (mut d29, mut d30, mut bits) = (0, 0, Vec::new());
    for d in &sub {
        encode_subframe(d, &mut d29, &mut d30, &mut bits);
    }
    bits
}

/// Seconds of week at the end of the subframe `Lnav::push` just decoded: the HOW's TOW count is the
/// time at the start of the next subframe (IS-GPS-200).
pub fn tow_at_frame_end(tow_count: u32) -> f64 {
    tow_count as f64 * 6.0
}

/// Collects demodulated 50 bps bits (either polarity), finds parity-valid subframes and keeps the
/// latest subframes 1–3 (spec §5).
#[derive(Default)]
pub struct Lnav {
    /// The last 300 bits. The word before each TLM ends in D29 = D30 = 0 (word 10 is parity-solved
    /// for that), so a subframe decodes on its own.
    bits: std::collections::VecDeque<u8>,
    sub: [Option<Data>; 3],
    eph: Option<(u32, Ephemeris)>,
}

impl Lnav {
    /// Feeds one data bit. Once subframes 1–3 of one issue are in, returns `(week, tow_count,
    /// ephemeris)` at the end of every decoded subframe, so the satellite time refreshes every 6 s.
    pub fn push(&mut self, bit: u8) -> Option<(u32, u32, Ephemeris)> {
        self.bits.push_back(bit & 1);
        if self.bits.len() > 300 {
            self.bits.pop_front();
        }
        if self.bits.len() < 300 {
            return None;
        }
        let b = |i: usize| self.bits[i];
        // Tracking leaves the sign open: try both polarities, preamble first as a cheap filter.
        let (tow, id, data) = [0u8, 1].into_iter().find_map(|inv| {
            if (0..8).fold(0u8, |a, i| (a << 1) | (b(i) ^ inv)) != PREAMBLE {
                return None;
            }
            let (mut d29, mut d30) = (0, 0);
            let mut data = [0u8; 240];
            for w in 0..10 {
                let word: [u8; 30] = std::array::from_fn(|k| b(w * 30 + k) ^ inv);
                data[w * 24..w * 24 + 24].copy_from_slice(&decode_word(&word, d29, d30)?);
                (d29, d30) = (word[28], word[29]);
            }
            Some((get(&data, TOW, 17) as u32, get(&data, SF_ID, 3) as usize, data))
        })?;
        if (1..=3).contains(&id) {
            self.sub[id - 1] = Some(data);
            if let [Some(a), Some(b), Some(c)] = &self.sub
                && let Some(e) = ephemeris(&[*a, *b, *c])
            {
                self.eph = Some(e);
            }
        }
        let (week, eph) = self.eph.clone()?;
        Some((week, tow, eph))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Ephemeris {
        Ephemeris {
            week: 2448,
            toc: 230_400.0,
            af0: 1.2e-4,
            af1: -3.4e-12,
            tgd: -5.1e-9,
            toe: 230_400.0,
            sqrt_a: 5153.6,
            e: 0.0045,
            m0: 0.8,
            delta_n: 4.3e-9,
            omega0: -1.1,
            omega: 0.7,
            omega_dot: -8.1e-9,
            i0: 0.95,
            idot: 1.2e-10,
            cuc: 1.0e-6,
            cus: 8.0e-6,
            crc: 230.0,
            crs: -15.0,
            cic: 1.0e-7,
            cis: -2.0e-7,
            ..Default::default()
        }
    }

    #[test]
    fn frame_round_trip_both_polarities() {
        let eph = sample();
        for inv in [false, true] {
            let mut frame = build_frame(2448, 38_400, &eph);
            if inv {
                frame.iter_mut().for_each(|b| *b ^= 1);
            }
            let mut lnav = Lnav::default();
            // Junk first, so the collector must find the subframe boundary itself.
            let got = [1u8, 0, 1, 1, 0].iter().chain(&frame).filter_map(|&b| lnav.push(b)).last();
            let (week, tow, back) = got.expect("frame decoded");
            assert_eq!((week, tow), (2448, 38_403), "inv {inv}");
            assert!((back.sqrt_a - eph.sqrt_a).abs() < p2(-19) * 2.0);
            assert!((back.e - eph.e).abs() < p2(-33) * 2.0);
            assert!((back.m0 - eph.m0).abs() < p2(-31) * SC * 2.0);
            assert!((back.af0 - eph.af0).abs() < p2(-31) * 2.0);
            assert!((back.crs - eph.crs).abs() < p2(-5) * 2.0);
            assert!((back.idot - eph.idot).abs() < p2(-43) * SC * 2.0);
            assert!((back.omega_dot - eph.omega_dot).abs() < p2(-43) * SC * 2.0);
        }
    }

    /// The parity is over the source bits: with D30* = 1 the data goes out inverted but p25..p30
    /// are those of the source word, as IS-GPS-200 Table 20-XIV defines.
    #[test]
    fn parity_is_over_source_bits() {
        let data = [1u8, 0, 1, 1, 0, 0, 1, 0, 1, 1, 1, 0, 0, 0, 1, 1, 0, 1, 0, 0, 1, 1, 0, 1];
        let w = encode_word(&data, 1, 1);
        assert!(w[..24].iter().zip(&data).all(|(a, b)| a ^ b == 1), "data not inverted");
        assert_eq!(w[24..], parity(&data, 1, 1));
        for (d29, d30) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let w = encode_word(&data, d29, d30);
            assert_eq!(decode_word(&w, d29, d30), Some(data));
            let mut bad = w;
            bad[7] ^= 1;
            assert_eq!(decode_word(&bad, d29, d30), None);
        }
    }

    /// Fields sit at the IS-GPS-200 positions: the HOW's subframe ID in bits 20–22, the week in
    /// subframe 1 word 3 bits 1–10, √A's 8 MSBs in subframe 2 word 8 bits 17–24.
    #[test]
    fn standard_bit_positions() {
        let bits = build_frame(2448, 100, &sample());
        let mut lnav = Lnav::default();
        bits.iter().for_each(|&b| _ = lnav.push(b));
        let [Some(s1), Some(s2), Some(s3)] = lnav.sub else { panic!("subframes missing") };
        assert_eq!(get(&s1, 24 + 19, 3), 1);
        assert_eq!(get(&s3, 24 + 19, 3), 3);
        assert_eq!(get(&s1, 48, 10), 2448 % 1024);
        let raw = (sample().sqrt_a / p2(-19)).round() as u64;
        assert_eq!(get(&s2, 7 * 24 + 16, 8), raw >> 24);
        assert_eq!(get(&s2, 8 * 24, 24), raw & 0xff_ffff);
        // Words 2 and 10 end in 0 0, so every subframe's preamble goes out upright.
        assert!(bits.chunks(300).all(|sf| sf[..8] == [1, 0, 0, 0, 1, 0, 1, 1]));
    }

    /// The time at the end of each subframe is its HOW TOW count × 6 s.
    #[test]
    fn frame_end_time_tagging() {
        let t0 = 200_004.0; // start of subframe 1
        let frame = build_frame(2448, (t0 / 6.0) as u32, &sample());
        let mut lnav = Lnav::default();
        let (n, (_, tow, _)) = frame.iter().enumerate().find_map(|(n, &b)| Some((n, lnav.push(b)?))).unwrap();
        assert!((tow_at_frame_end(tow) - (t0 + (n + 1) as f64 * 0.02)).abs() < 1e-9);
    }

    /// A different IODE in subframe 3 (an ephemeris change mid-frame) is not mixed into one set.
    #[test]
    fn mixed_issues_are_not_combined() {
        let bits = build_frame(2448, 100, &sample());
        let mut lnav = Lnav::default();
        bits.iter().for_each(|&b| _ = lnav.push(b));
        let mut sub = lnav.sub.map(Option::unwrap);
        assert!(ephemeris(&sub).is_some());
        put(&mut sub[2], IODE_SF3, 8, 0x2b);
        assert!(ephemeris(&sub).is_none());
    }
}
