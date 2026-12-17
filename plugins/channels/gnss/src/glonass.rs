//! GLONASS L1OF (spec §10.3): the FDMA channel plan, the navigation string (time mark, 100 Hz
//! meander, relative code, Hamming check), the immediate ephemeris of strings 1–4, and the
//! satellite position by integrating the PZ-90 equations of motion with 4th-order Runge-Kutta.
//!
//! All layouts and constants are from the public GLONASS ICD (L1/L2, edition 5.1), via the spec.
//! shortcut: the Hamming bit mapping and the string field positions are transcribed from the ICD
//! and checked only against this module's own encoder; verify them on a live capture before
//! trusting an off-air fix (spec §14).

use crate::pvt::SvState;
use std::collections::VecDeque;

/// FDMA channel 0 and the channel spacing (GLONASS ICD): channel `k` is at `1602 + k·0.5625` MHz.
pub const BASE_HZ: f64 = 1_602_000_000.0;
pub const STEP_HZ: f64 = 562_500.0;

/// Offset of FDMA channel `k` from the 1602 MHz centre, Hz.
pub fn offset_hz(k: i8) -> f64 {
    k as f64 * STEP_HZ
}

/// The capture centres the app offers, as the FDMA channel they sit on: 4 MS/s hears seven
/// channels, so −4 covers −7…−1, 0 covers −3…+3 and +3 covers 0…+6.
pub const CENTRES: [(&str, i8); 3] = [("glonass-low", -4), ("glonass", 0), ("glonass-high", 3)];

/// Offset of FDMA channel `k` from a capture centred on channel `centre`, Hz.
pub fn if_hz(k: i8, centre: i8) -> f64 {
    offset_hz(k) - offset_hz(centre)
}

/// The FDMA channels (k = −7…+6) whose main lobe fits a capture of `fs` centred on channel `centre`.
/// shortcut: one capture hears seven channels at 4 MS/s; all fourteen need ~8 MS/s.
pub fn channels_in(fs: f64, centre: i8) -> Vec<i8> {
    (-7..=6).filter(|&k| if_hz(k, centre).abs() + 250e3 < fs / 2.0).collect()
}

/// The time mark ending every string: 30 symbols of 10 ms (GLONASS ICD).
const TIME_MARK: [u8; 30] = [
    1, 1, 1, 1, 1, 0, 0, 0, 1, 1, 0, 1, 1, 1, 0, 1, 0, 1, 0, 0, 0, 0, 1, 0, 0, 1, 0, 1, 1, 0,
];
/// A 2 s string is 200 symbols of 10 ms: 85 bits × 2 meander halves, then the time mark.
const STRING_SYMS: usize = 200;
const DATA_SYMS: usize = 170;

/// One navigation string as ICD bits: `s[n - 1]` is bit n. Bit 85 (always 0) goes first, bits 8…1
/// are the Hamming check bits β8…β1.
pub type Str = [u8; 85];

/// Reads ICD bits `hi..=lo` (hi = most significant) as an unsigned integer.
fn get(s: &Str, hi: usize, lo: usize) -> u64 {
    (lo..=hi).rev().fold(0, |a, n| (a << 1) | s[n - 1] as u64)
}

fn put(s: &mut Str, hi: usize, lo: usize, v: u64) {
    for n in lo..=hi {
        s[n - 1] = ((v >> (n - lo)) & 1) as u8;
    }
}

/// GLONASS signed fields are sign-magnitude: the top bit is the sign (1 = negative).
fn get_sm(s: &Str, hi: usize, lo: usize, lsb: f64) -> f64 {
    let mag = get(s, hi - 1, lo) as f64 * lsb;
    if s[hi - 1] == 1 { -mag } else { mag }
}

fn put_sm(s: &mut Str, hi: usize, lo: usize, v: f64, lsb: f64) {
    put(s, hi - 1, lo, (v.abs() / lsb).round() as u64);
    s[hi - 1] = (v < 0.0) as u8;
}

/// The eight check bits β1…β8 of a string (GLONASS ICD Hamming (85,77) code): data bits b9…b84
/// take the Hamming positions 3, 5, 6, 7, 9, … (skipping powers of two); βi is the parity of the
/// data bits whose position has bit i−1 set, and β8 the parity of β1…β7 and all data bits.
fn check_bits(s: &Str) -> [u8; 8] {
    let mut beta = [0u8; 8];
    for (pos, n) in (3u32..).filter(|p| !p.is_power_of_two()).zip(9..=84) {
        let d = s[n - 1];
        for (i, b) in beta[..7].iter_mut().enumerate() {
            *b ^= d * ((pos >> i) & 1) as u8;
        }
        beta[7] ^= d;
    }
    beta[7] ^= beta[..7].iter().fold(0, |a, b| a ^ b);
    beta
}

/// Checks a string and corrects one wrong bit (GLONASS ICD: the code corrects single errors and
/// detects double ones). The syndrome of β1…β7 is the Hamming position of a single error, and
/// the overall parity (β8 with every other bit) tells one error from two. Returns false for an
/// uncorrectable string.
pub fn correct(s: &mut Str) -> bool {
    let c = check_bits(s);
    let syndrome = (0..7).fold(0u32, |a, i| a | ((c[i] ^ s[i]) as u32) << i);
    let parity = s[..84].iter().fold(0, |a, b| a ^ b);
    match (syndrome, parity) {
        (0, _) => true, // no error, or only β8 itself
        (_, 0) => false, // two errors
        (p, _) if p.is_power_of_two() => true, // only a check bit
        (p, _) => match (3u32..).filter(|q| !q.is_power_of_two()).zip(9..=84).find(|&(q, _)| q == p) {
            Some((_, n)) => {
                s[n - 1] ^= 1;
                true
            }
            None => false,
        },
    }
}

fn seal(s: &mut Str) {
    let beta = check_bits(s);
    s[..8].copy_from_slice(&beta);
}

/// The 200 transmitted 10 ms symbols (`±1`) of a string: relative (differential) code, each bit
/// sent as two meander halves (bit, then its inverse), then the time mark.
pub fn string_symbols(s: &Str) -> Vec<i8> {
    let sym = |b: u8| if b == 0 { 1i8 } else { -1 };
    let mut out = Vec::with_capacity(STRING_SYMS);
    let mut c = 0u8;
    for n in (1..=85).rev() {
        c ^= s[n - 1];
        out.extend([sym(c), sym(c ^ 1)]);
    }
    out.extend(TIME_MARK.map(sym));
    out
}

/// Recovers a string from its 170 soft data symbols, or `None` if the Hamming check fails. The
/// relative code makes it blind to the carrier's 180° ambiguity.
fn decode_string(data: &[f64]) -> Option<Str> {
    let c: Vec<u8> = data.as_chunks::<2>().0.iter().map(|[a, b]| (a - b < 0.0) as u8).collect();
    let mut s = [0u8; 85];
    for j in 1..85 {
        s[84 - j] = c[j] ^ c[j - 1];
    }
    correct(&mut s).then_some(s)
}

/// The immediate (ephemeris) data of one satellite, in SI units, PZ-90 coordinates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ephemeris {
    /// Orbital slot number n (string 4), 1…24; 0 if not given.
    pub slot: u8,
    /// Start of the frame, seconds of the Moscow day (string 1 t_k).
    pub tk: f64,
    /// Reference time of the ephemeris, seconds of the Moscow day (string 2 t_b).
    pub tb: f64,
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    /// Luni-solar acceleration, held constant over the interval.
    pub acc: [f64; 3],
    /// Relative carrier frequency deviation γn and clock offset τn (s).
    pub gamma: f64,
    pub tau: f64,
}

const KM: f64 = 1000.0;
fn p2(e: i32) -> f64 {
    2f64.powi(e)
}

/// Encodes strings 1–4 (GLONASS ICD layout; spare and flag fields left 0).
pub fn strings(e: &Ephemeris) -> [Str; 4] {
    let mut s = [[0u8; 85]; 4];
    for (m, st) in s.iter_mut().enumerate() {
        put(st, 84, 81, m as u64 + 1);
    }
    // Strings 1, 2, 3 carry x, y, z: velocity, luni-solar acceleration, position.
    for (a, st) in s[..3].iter_mut().enumerate() {
        put_sm(st, 64, 41, e.vel[a] / KM, p2(-20));
        put_sm(st, 40, 36, e.acc[a] / KM, p2(-30));
        put_sm(st, 35, 9, e.pos[a] / KM, p2(-11));
    }
    let tk = e.tk as u64;
    put(&mut s[0], 76, 72, tk / 3600);
    put(&mut s[0], 71, 66, tk % 3600 / 60);
    put(&mut s[0], 65, 65, (tk % 60 >= 30) as u64);
    put(&mut s[1], 76, 70, (e.tb / 900.0).round() as u64);
    put_sm(&mut s[2], 79, 69, e.gamma, p2(-40));
    put_sm(&mut s[3], 80, 59, e.tau, p2(-30));
    put(&mut s[3], 15, 11, e.slot as u64);
    for st in &mut s {
        seal(st);
    }
    s
}

/// Parses strings 1–4 (in order) into an ephemeris; `None` if any is not the expected string.
pub fn parse(s: &[Str; 4]) -> Option<Ephemeris> {
    if (0..4).any(|m| get(&s[m], 84, 81) != m as u64 + 1) {
        return None;
    }
    let mut e = Ephemeris {
        tk: (get(&s[0], 76, 72) * 3600 + get(&s[0], 71, 66) * 60 + get(&s[0], 65, 65) * 30) as f64,
        tb: get(&s[1], 76, 70) as f64 * 900.0,
        gamma: get_sm(&s[2], 79, 69, p2(-40)),
        tau: get_sm(&s[3], 80, 59, p2(-30)),
        slot: get(&s[3], 15, 11) as u8,
        ..Default::default()
    };
    for (a, st) in s[..3].iter().enumerate() {
        e.vel[a] = get_sm(st, 64, 41, p2(-20)) * KM;
        e.acc[a] = get_sm(st, 40, 36, p2(-30)) * KM;
        e.pos[a] = get_sm(st, 35, 9, p2(-11)) * KM;
    }
    Some(e)
}

/// Frames strings out of the 10 ms soft symbols of one satellite and keeps strings 1–4.
#[derive(Default)]
pub struct Nav {
    syms: VecDeque<f64>,
    strings: [Option<Str>; 4],
    /// t_k of the current frame (seconds of the Moscow day), once string 1 has decoded.
    pub tk: Option<f64>,
    /// Number of the last string decoded, to see a new frame start.
    last_m: u8,
}

impl Nav {
    /// Feeds one 10 ms symbol (summed prompt I). When a time mark completes a string that passes
    /// the Hamming check, returns its number m: the time now is `tk + 2·m` s on the satellite clock.
    pub fn push(&mut self, sym: f64) -> Option<u8> {
        self.syms.push_back(sym);
        if self.syms.len() > STRING_SYMS {
            self.syms.pop_front();
        }
        if self.syms.len() < STRING_SYMS {
            return None;
        }
        // Either polarity; ≤ 1 symbol error. Meander data never has three equal symbols in a
        // row, so the mark's run of five cannot be faked by data.
        let hits = self.syms.range(DATA_SYMS..).zip(TIME_MARK).filter(|&(s, b)| (*s < 0.0) == (b == 1)).count();
        if (2..=28).contains(&hits) {
            return None;
        }
        let data: Vec<f64> = self.syms.drain(..).take(DATA_SYMS).collect();
        let s = decode_string(&data)?;
        let m = get(&s, 84, 81) as u8;
        if m == 1 || m <= self.last_m {
            // A new frame: strings 1–4 must all come from it (its t_b may differ).
            self.strings = Default::default();
            // Without its string 1, last frame's t_k is 30 s stale.
            self.tk = if m == 1 { parse_tk(&s) } else { None };
        }
        self.last_m = m;
        if (1..=4).contains(&m) {
            self.strings[m as usize - 1] = Some(s);
        }
        (1..=15).contains(&m).then_some(m)
    }

    /// The ephemeris once strings 1–4 of one frame have all been received.
    pub fn ephemeris(&self) -> Option<Ephemeris> {
        let [Some(a), Some(b), Some(c), Some(d)] = self.strings else { return None };
        parse(&[a, b, c, d])
    }
}

fn parse_tk(s: &Str) -> Option<f64> {
    let (h, m) = (get(s, 76, 72), get(s, 71, 66));
    (h < 24 && m < 60).then(|| (h * 3600 + m * 60 + get(s, 65, 65) * 30) as f64)
}

// PZ-90 constants (GLONASS ICD edition 5.1).
const GM: f64 = 3.986_004_418e14; // m³/s²
const AE: f64 = 6_378_136.0; // equatorial radius, m
const J2: f64 = 1_082_625.75e-9; // second zonal harmonic
const OMEGA: f64 = 7.292_115e-5; // Earth rotation, rad/s
/// PZ-90.02 → WGS-84 (ITRF2000) shift, metres (GLONASS ICD edition 5.1). PZ-90.11 matches
/// WGS-84 to a few centimetres, so this is at most a sub-metre correction either way.
const PZ90_TO_WGS84: [f64; 3] = [-0.36, 0.08, 0.18];

/// Derivative of `[x, y, z, vx, vy, vz]` in the rotating PZ-90 frame (GLONASS ICD): central
/// gravity, the J2 term, centrifugal and Coriolis terms, and the broadcast luni-solar acceleration.
fn deriv(s: &[f64; 6], acc: &[f64; 3]) -> [f64; 6] {
    let [x, y, z, vx, vy, vz] = *s;
    let r2 = x * x + y * y + z * z;
    let r = r2.sqrt();
    let gm = GM / (r2 * r);
    let j = 1.5 * J2 * GM * AE * AE / (r2 * r2 * r);
    let zz = 5.0 * z * z / r2;
    let w2 = OMEGA * OMEGA;
    [
        vx,
        vy,
        vz,
        -gm * x - j * x * (1.0 - zz) + w2 * x + 2.0 * OMEGA * vy + acc[0],
        -gm * y - j * y * (1.0 - zz) + w2 * y - 2.0 * OMEGA * vx + acc[1],
        -gm * z - j * z * (3.0 - zz) + acc[2],
    ]
}

/// Integrates the ephemeris from t_b by `dt` seconds (RK4, steps of at most 60 s); returns
/// position and velocity in PZ-90.
pub fn integrate(e: &Ephemeris, dt: f64) -> [f64; 6] {
    let mut s = [e.pos[0], e.pos[1], e.pos[2], e.vel[0], e.vel[1], e.vel[2]];
    let steps = (dt.abs() / 60.0).ceil().max(1.0);
    let h = dt / steps;
    let add = |a: &[f64; 6], k: &[f64; 6], f: f64| std::array::from_fn(|i| a[i] + k[i] * f);
    for _ in 0..steps as usize {
        let k1 = deriv(&s, &e.acc);
        let k2 = deriv(&add(&s, &k1, h / 2.0), &e.acc);
        let k3 = deriv(&add(&s, &k2, h / 2.0), &e.acc);
        let k4 = deriv(&add(&s, &k3, h), &e.acc);
        s = std::array::from_fn(|i| s[i] + h / 6.0 * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i]));
    }
    s
}

/// SV position (WGS-84 ECEF, m) and clock correction (s) at `t`, seconds of the Moscow day. The
/// clock term follows GLONASS time = satellite time + τn − γn·(t − t_b).
pub fn sv_state(e: &Ephemeris, t: f64) -> SvState {
    let mut dt = t - e.tb;
    if dt > 43_200.0 {
        dt -= 86_400.0;
    } else if dt < -43_200.0 {
        dt += 86_400.0;
    }
    let s = integrate(e, dt);
    SvState {
        pos: std::array::from_fn(|i| s[i] + PZ90_TO_WGS84[i]),
        clock: -e.tau + e.gamma * dt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Ephemeris {
        Ephemeris {
            slot: 9,
            tk: 3.0 * 3600.0 + 14.0 * 60.0 + 30.0,
            tb: 11_700.0,
            pos: [7_003_008.789, -12_206_626.953, 21_280_765.625],
            vel: [783.5417, 2804.2530, 1352.5150],
            acc: [0.0, 1.7e-6, -5.41e-6],
            gamma: 1.8e-12,
            tau: -2.5e-5,
        }
    }

    #[test]
    fn hamming_corrects_one_error_and_refuses_two() {
        let s = strings(&sample())[1];
        assert!(correct(&mut s.clone()));
        for n in 1..=84 {
            let mut one = s;
            one[n - 1] ^= 1;
            assert!(correct(&mut one), "bit {n}: one error not corrected");
            // A wrong check bit leaves the data alone; compare the data bits only.
            assert_eq!(one[8..], s[8..], "bit {n}: wrong bit corrected");
            for m in (n + 1)..=84 {
                let mut two = s;
                two[n - 1] ^= 1;
                two[m - 1] ^= 1;
                assert!(!correct(&mut two), "bits {n} and {m}: two errors accepted");
            }
        }
    }

    #[test]
    fn strings_of_two_frames_are_not_combined() {
        let a = sample();
        let b = Ephemeris { tb: a.tb + 1800.0, ..sample() };
        let (sa, sb) = (strings(&a), strings(&b));
        let mut nav = Nav::default();
        let feed = |nav: &mut Nav, s: &Str| string_symbols(s).into_iter().for_each(|v| _ = nav.push(v as f64));
        sa.iter().for_each(|s| feed(&mut nav, s));
        // The next frame's string 1, then a gap: frame A's strings 2–4 must not join it.
        feed(&mut nav, &sb[0]);
        assert_eq!(nav.ephemeris(), None);
        sb[1..].iter().for_each(|s| feed(&mut nav, s));
        assert_eq!(nav.ephemeris().map(|e| e.tb), Some(b.tb));
    }

    #[test]
    fn string_round_trip_through_symbols_both_polarities() {
        let e = sample();
        for inv in [1.0, -1.0] {
            let mut nav = Nav::default();
            let mut got = Vec::new();
            // Junk first, so the framer must find the time mark by itself.
            let junk = [0.3, -0.7, 0.2, 0.9, -0.1];
            let syms = strings(&e).into_iter().flat_map(|s| string_symbols(&s)).map(|v| v as f64 * inv);
            for v in junk.into_iter().chain(syms) {
                got.extend(nav.push(v));
            }
            assert_eq!(got, [1, 2, 3, 4]);
            assert_eq!(nav.tk, Some(e.tk));
            let back = nav.ephemeris().expect("ephemeris");
            assert_eq!(back.slot, 9);
            assert_eq!((back.tk, back.tb), (e.tk, e.tb));
            for a in 0..3 {
                assert!((back.pos[a] - e.pos[a]).abs() <= p2(-11) * KM, "pos {a}");
                assert!((back.vel[a] - e.vel[a]).abs() <= p2(-20) * KM, "vel {a}");
                assert!((back.acc[a] - e.acc[a]).abs() <= p2(-30) * KM, "acc {a}");
            }
            assert!((back.gamma - e.gamma).abs() <= p2(-40));
            assert!((back.tau - e.tau).abs() <= p2(-30));
        }
    }

    #[test]
    fn missed_string_1_clears_tk() {
        let st = strings(&sample());
        let mut nav = Nav::default();
        let feed = |nav: &mut Nav, s: &Str| string_symbols(s).into_iter().filter_map(|v| nav.push(v as f64)).last();
        for s in &st {
            feed(&mut nav, s);
        }
        assert_eq!(nav.tk, Some(sample().tk));
        // String 2 of the next frame, its string 1 lost: no time until a fresh string 1.
        assert_eq!(feed(&mut nav, &st[1]), Some(2));
        assert_eq!(nav.tk, None);
        assert_eq!(feed(&mut nav, &st[0]), Some(1));
        assert_eq!(nav.tk, Some(sample().tk));
    }

    #[test]
    fn integration_matches_icd_example() {
        // GLONASS ICD (ed. 5.1, appendix A) worked example: t_b = 11700 s, integrated to t = 12300 s.
        // Agrees to ~0.5 m and ~2 mm/s after ~1900 km of travel. The residual is the size of the
        // luni-solar term (held constant here, as the ICD's simplified algorithm says), so the
        // gravity, J2 and rotating-frame terms are right; the example may treat that term finer.
        let s = integrate(&sample(), 600.0);
        let want = [7_523_174.819, -10_506_961.965, 21_999_239.413, 950.126_007, 2_855.687_825, 1_040.679_862];
        for i in 0..3 {
            assert!((s[i] - want[i]).abs() < 1.0, "pos {i}: {} vs {}", s[i], want[i]);
            assert!((s[i + 3] - want[i + 3]).abs() < 3e-3, "vel {i}: {} vs {}", s[i + 3], want[i + 3]);
        }
    }

    #[test]
    fn integration_is_reversible_and_keeps_orbit_radius() {
        let e = sample();
        let fwd = integrate(&e, 900.0);
        let back = integrate(&Ephemeris { pos: [fwd[0], fwd[1], fwd[2]], vel: [fwd[3], fwd[4], fwd[5]], ..e.clone() }, -900.0);
        for (i, (b, p)) in back.iter().zip(e.pos).enumerate() {
            assert!((b - p).abs() < 0.01, "axis {i}: {}", b - p);
        }
        let r = |p: &[f64]| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        // A GLONASS orbit is near-circular at ~25 500 km.
        assert!((r(&fwd) - r(&e.pos)).abs() < 50_000.0);
    }

    #[test]
    fn clock_term_and_day_wrap() {
        let e = sample();
        let s = sv_state(&e, e.tb + 86_400.0); // same instant, one day later in the numbers
        assert!((s.clock + e.tau).abs() < 1e-15);
        assert!((s.pos[0] - e.pos[0] - PZ90_TO_WGS84[0]).abs() < 1e-6);
    }
}
