//! RDS (IEC 62106 / EN 50067): a 57 kHz BPSK subcarrier in the FM multiplex carrying
//! differentially encoded, biphase (Manchester) coded data at 1187.5 bit/s.
//!
//! Receive path: mix 57 kHz to 0 Hz → decimate to ~19 kHz → low-pass → Costas loop →
//! integrate-and-dump at the 2375/s chip rate with early-late timing → pair chips into bits →
//! differential decode → block sync on the 10-bit offset words → error correction → groups.
//! Decoded: PI, PTY, TP, TA, PS (0A/0B), RadioText (2A/2B), clock-time (4A).

use crate::{Decimator, Fir};
use num_complex::Complex32;
use std::f64::consts::TAU;

const SUBCARRIER_HZ: f64 = 57_000.0;
const BIT_RATE: f64 = 1187.5;
const CHIP_RATE: f64 = 2.0 * BIT_RATE;
/// g(x) = x^10 + x^8 + x^7 + x^5 + x^4 + x^3 + 1.
const POLY: u32 = 0x5B9;
/// Offset words A, B, C, D and C'.
const OFFSETS: [u16; 5] = [0x0FC, 0x198, 0x168, 0x1B4, 0x350];

/// Remainder of a 26-bit block modulo g(x). For an error-free block it equals the offset word.
fn syndrome(mut r: u32) -> u16 {
    for i in (10..26).rev() {
        if r & (1 << i) != 0 {
            r ^= POLY << (i - 10);
        }
    }
    r as u16
}

/// Builds a 26-bit block: 16 data bits then the checkword (offset index 0..5 = A, B, C, D, C').
pub fn block(data: u16, offset: usize) -> u32 {
    let m = (data as u32) << 10;
    m | (syndrome(m) ^ OFFSETS[offset]) as u32
}

/// Programme type names (RDS, Europe).
// shortcut: RBDS (North America) uses a different PTY table; add it with a region setting.
pub const PTY_NAMES: [&str; 32] = [
    "None",
    "News",
    "Current Affairs",
    "Information",
    "Sport",
    "Education",
    "Drama",
    "Culture",
    "Science",
    "Varied",
    "Pop Music",
    "Rock Music",
    "Easy Listening",
    "Light Classical",
    "Serious Classical",
    "Other Music",
    "Weather",
    "Finance",
    "Children's Programmes",
    "Social Affairs",
    "Religion",
    "Phone-In",
    "Travel",
    "Leisure",
    "Jazz Music",
    "Country Music",
    "National Music",
    "Oldies Music",
    "Folk Music",
    "Documentary",
    "Alarm Test",
    "Alarm",
];

/// What has been decoded so far.
#[derive(Debug, Clone, PartialEq)]
pub struct RdsState {
    pub pi: Option<u16>,
    pub pty: u8,
    pub tp: bool,
    pub ta: bool,
    ps: [u8; 8],
    rt: [u8; 64],
    rt_ab: Option<bool>,
    /// Local time as ISO 8601, e.g. "2026-12-12T11:30+01:00".
    pub ct: Option<String>,
}

/// RDS characters 0x20–0x7E are ASCII-like; anything else becomes '?'.
// shortcut: the full IEC 62106 Annex E code table (accented letters) is not mapped.
fn text(b: &[u8]) -> String {
    b.iter()
        .map(|&c| {
            if (0x20..0x7F).contains(&c) {
                c as char
            } else if c == 0 {
                ' '
            } else {
                '?'
            }
        })
        .collect()
}

impl Default for RdsState {
    fn default() -> Self {
        Self {
            pi: None,
            pty: 0,
            tp: false,
            ta: false,
            ps: [b' '; 8],
            rt: [b' '; 64],
            rt_ab: None,
            ct: None,
        }
    }
}

impl RdsState {
    pub fn ps(&self) -> String {
        text(&self.ps)
    }

    /// RadioText up to the 0x0D end marker, trailing spaces trimmed.
    pub fn rt(&self) -> String {
        let end = self.rt.iter().position(|&c| c == 0x0D).unwrap_or(64);
        text(&self.rt[..end]).trim_end().to_string()
    }

    pub fn pty_name(&self) -> &'static str {
        PTY_NAMES[self.pty as usize & 31]
    }
}

/// Converts a Modified Julian Date to (year, month, day) (IEC 62106 Annex G formula).
fn mjd_to_date(mjd: u32) -> (i32, u32, u32) {
    let mjd = mjd as f64;
    let y1 = ((mjd - 15078.2) / 365.25) as i32;
    let m1 = ((mjd - 14956.1 - (y1 as f64 * 365.25).floor()) / 30.6001) as i32;
    let d = mjd as i32 - 14956 - (y1 as f64 * 365.25) as i32 - (m1 as f64 * 30.6001) as i32;
    let k = (m1 == 14 || m1 == 15) as i32;
    (y1 + k + 1900, (m1 - 1 - k * 12) as u32, d as u32)
}

/// Block sync and group decoding from a stream of (differentially decoded) bits.
#[derive(Default)]
pub struct RdsDecoder {
    reg: u32,
    bits: u64,
    synced: bool,
    /// Bits until the next block boundary, and which block (0..4 = A, B, C, D) it is.
    left: u32,
    next: usize,
    /// Last offset seen while hunting: (block index, bit count).
    hunt: Option<(usize, u64)>,
    bad: u32,
    group: [Option<u16>; 4],
    c_prime: bool,
    /// Syndrome → error pattern for bursts of up to 2 bits.
    fixes: Vec<u32>,
    pub state: RdsState,
    changed: bool,
}

impl RdsDecoder {
    pub fn new() -> Self {
        let mut fixes = vec![0u32; 1024];
        for burst in [1u32, 3] {
            for shift in 0..26 {
                let e = (burst << shift) & 0x3FF_FFFF;
                let s = syndrome(e) as usize;
                if fixes[s] == 0 {
                    fixes[s] = e;
                }
            }
        }
        Self {
            fixes,
            ..Default::default()
        }
    }

    pub fn synced(&self) -> bool {
        self.synced
    }

    /// True once after anything in `state` changed.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn push_bit(&mut self, bit: bool) {
        self.reg = ((self.reg << 1) | bit as u32) & 0x3FF_FFFF;
        self.bits += 1;
        if !self.synced {
            let s = syndrome(self.reg);
            let Some(kind) = OFFSETS.iter().position(|&o| o == s) else {
                return;
            };
            let kind = if kind == 4 { 2 } else { kind };
            if let Some((k0, b0)) = self.hunt {
                let gap = self.bits - b0;
                if gap.is_multiple_of(26) && gap <= 26 * 8 && (gap / 26) as usize % 4 == (kind + 4 - k0) % 4
                {
                    self.synced = true;
                    self.bad = 0;
                    self.left = 26;
                    self.next = (kind + 1) % 4;
                    self.group = [None; 4];
                    self.store(kind, (self.reg >> 10) as u16, s == OFFSETS[4]);
                }
            }
            self.hunt = Some((kind, self.bits));
            return;
        }
        self.left -= 1;
        if self.left > 0 {
            return;
        }
        self.left = 26;
        let kind = self.next;
        self.next = (kind + 1) % 4;
        let s = syndrome(self.reg);
        let candidates: &[usize] = if kind == 2 { &[2, 4] } else { &[kind] };
        // Exact matches first, so a C' block is never "corrected" into a C block.
        let found = candidates
            .iter()
            .find(|&&o| s == OFFSETS[o])
            .map(|&o| (self.reg >> 10, o == 4))
            .or_else(|| {
                candidates.iter().find_map(|&o| {
                    let e = self.fixes[(s ^ OFFSETS[o]) as usize];
                    (e != 0).then_some(((self.reg ^ e) >> 10, o == 4))
                })
            });
        match found {
            Some((data, cp)) => {
                self.bad = self.bad.saturating_sub(1);
                self.store(kind, data as u16, cp);
            }
            None => {
                self.bad += 2;
                self.group[kind] = None;
                if self.bad > 20 {
                    self.synced = false;
                    self.hunt = None;
                }
            }
        }
        if kind == 3 {
            self.decode_group();
            self.group = [None; 4];
        }
    }

    fn store(&mut self, kind: usize, data: u16, c_prime: bool) {
        self.group[kind] = Some(data);
        if kind == 2 {
            self.c_prime = c_prime;
        }
    }

    fn set<T: PartialEq>(field: &mut T, v: T, changed: &mut bool) {
        if *field != v {
            *field = v;
            *changed = true;
        }
    }

    fn decode_group(&mut self) {
        let [a, b, c, d] = self.group;
        let ch = &mut self.changed;
        let st = &mut self.state;
        if let Some(pi) = a.or(c.filter(|_| self.c_prime)) {
            Self::set(&mut st.pi, Some(pi), ch);
        }
        let Some(b) = b else { return };
        let (gtype, version_b) = (b >> 12, b >> 11 & 1 == 1);
        Self::set(&mut st.tp, b >> 10 & 1 == 1, ch);
        Self::set(&mut st.pty, (b >> 5 & 31) as u8, ch);
        match gtype {
            0 => {
                Self::set(&mut st.ta, b >> 4 & 1 == 1, ch);
                if let Some(d) = d {
                    let i = (b & 3) as usize * 2;
                    Self::set(&mut st.ps[i], (d >> 8) as u8, ch);
                    Self::set(&mut st.ps[i + 1], d as u8, ch);
                }
            }
            2 => {
                let ab = b >> 4 & 1 == 1;
                if st.rt_ab != Some(ab) {
                    st.rt_ab = Some(ab);
                    st.rt = [b' '; 64];
                    *ch = true;
                }
                let seg = (b & 15) as usize;
                let words: [(usize, Option<u16>); 2] = if version_b {
                    [(seg * 2, d), (64, None)]
                } else {
                    [(seg * 4, c), (seg * 4 + 2, d)]
                };
                for (i, w) in words {
                    if let (Some(w), true) = (w, i < 64) {
                        Self::set(&mut st.rt[i], (w >> 8) as u8, ch);
                        Self::set(&mut st.rt[i + 1], w as u8, ch);
                    }
                }
            }
            4 if !version_b => {
                if let (Some(c), Some(d)) = (c, d) {
                    let mjd = ((b as u32 & 3) << 15) | (c as u32 >> 1);
                    let utc_min = ((((c & 1) << 4) | (d >> 12)) as i32) * 60 + (d >> 6 & 63) as i32;
                    let offset = (d & 31) as i32 * 30 * if d >> 5 & 1 == 1 { -1 } else { 1 };
                    let local = utc_min + offset;
                    let day = mjd as i32 + local.div_euclid(1440);
                    let (y, m, dd) = mjd_to_date(day.max(0) as u32);
                    let local = local.rem_euclid(1440);
                    let ct = format!(
                        "{y:04}-{m:02}-{dd:02}T{:02}:{:02}{}{:02}:{:02}",
                        local / 60,
                        local % 60,
                        if offset < 0 { '-' } else { '+' },
                        offset.abs() / 60,
                        offset.abs() % 60
                    );
                    Self::set(&mut st.ct, Some(ct), ch);
                }
            }
            _ => {}
        }
    }
}

/// Recovers RDS bits from the FM multiplex and feeds them to an `RdsDecoder`.
pub struct Rds {
    nco_phase: f64,
    nco_step: f64,
    mixed: Vec<Complex32>,
    decim: Decimator,
    lpf: Fir,
    base: Vec<Complex32>,
    // Costas loop.
    phase: f32,
    freq: f32,
    alpha: f32,
    beta: f32,
    power: f32,
    power_k: f32,
    // Chip timing: real baseband history, end of the next chip window, chip length.
    hist: Vec<f32>,
    t_next: f64,
    sps: f64,
    // Chip pairing and differential decoding.
    prev_chip: f32,
    chip_index: u64,
    pair_score: [f32; 2],
    prev_bit: bool,
    pub decoder: RdsDecoder,
}

impl Rds {
    pub fn new(mpx_rate: f64) -> Self {
        let factor = ((mpx_rate / 19_000.0).round() as usize).max(1);
        let rate = mpx_rate / factor as f64;
        let wn = TAU * 15.0 / rate;
        let sps = rate / CHIP_RATE;
        Self {
            nco_phase: 0.0,
            nco_step: TAU * SUBCARRIER_HZ / mpx_rate,
            mixed: Vec::new(),
            decim: Decimator::new(factor),
            lpf: Fir::lowpass(((8.0 * rate / 2_400.0) as usize) | 1, 2_400.0 / rate),
            base: Vec::new(),
            phase: 0.0,
            freq: 0.0,
            alpha: (2.0 * 0.707 * wn) as f32,
            beta: (wn * wn) as f32,
            power: 0.0,
            power_k: (1.0 / (rate * 0.05)) as f32,
            hist: Vec::new(),
            t_next: sps + 4.0,
            sps,
            prev_chip: 0.0,
            chip_index: 0,
            pair_score: [0.0; 2],
            prev_bit: false,
            decoder: RdsDecoder::new(),
        }
    }

    pub fn process(&mut self, mpx: &[f32]) {
        self.mixed.clear();
        for &x in mpx {
            let (s, c) = self.nco_phase.sin_cos();
            self.mixed.push(Complex32::new(x * c as f32, -x * s as f32));
            self.nco_phase += self.nco_step;
            if self.nco_phase > TAU {
                self.nco_phase -= TAU;
            }
        }
        self.base.clear();
        self.decim.process(&self.mixed, &mut self.base);
        self.lpf.process(&mut self.base);
        for i in 0..self.base.len() {
            let (s, c) = self.phase.sin_cos();
            let z = self.base[i] * Complex32::new(c, -s);
            let p = z.norm_sqr();
            self.power = if self.power == 0.0 {
                p
            } else {
                self.power + (p - self.power) * self.power_k
            };
            // BPSK Costas detector, normalised by the average power.
            let err = (z.re * z.im / self.power.max(1e-20)).clamp(-1.0, 1.0);
            self.freq = (self.freq + self.beta * err).clamp(-0.05, 0.05);
            self.phase = (self.phase + self.freq + self.alpha * err) % std::f32::consts::TAU;
            self.hist.push(z.re);
        }
        self.chips();
    }

    /// Sum of the `len` samples ending just before position `end` (rounded).
    fn window(&self, end: f64) -> f32 {
        let e = end.round() as usize;
        let len = self.sps.round() as usize;
        self.hist[e - len..e].iter().sum()
    }

    fn chips(&mut self) {
        let d = self.sps / 4.0;
        while self.t_next + d + 1.0 < self.hist.len() as f64 {
            let (early, chip, late) = (
                self.window(self.t_next - d).abs(),
                self.window(self.t_next),
                self.window(self.t_next + d).abs(),
            );
            // Move the window towards where the chip integral is largest.
            let e = (late - early) / (late + early + 1e-20);
            self.t_next += self.sps + 0.5 * e as f64;
            self.on_chip(chip);
            if self.t_next > 4096.0 {
                self.hist.drain(..2048);
                self.t_next -= 2048.0;
            }
        }
    }

    fn on_chip(&mut self, chip: f32) {
        // The two chips of a bit always have opposite signs; across a bit boundary only half the
        // time. The pairing phase with the larger average difference is the bit phase.
        let parity = (self.chip_index & 1) as usize;
        let diff = (chip - self.prev_chip).abs() / (chip.abs() + self.prev_chip.abs() + 1e-20);
        self.pair_score[parity] += (diff - self.pair_score[parity]) * 0.02;
        let bit_phase = (self.pair_score[1] > self.pair_score[0]) as usize;
        if parity == bit_phase {
            let raw = self.prev_chip > chip;
            self.decoder.push_bit(raw != self.prev_bit);
            self.prev_bit = raw;
        }
        self.prev_chip = chip;
        self.chip_index += 1;
    }
}

/// RDS subcarrier for test signals and a future FM transmitter: `groups` (blocks A, B, C/C', D;
/// C' is used when the B-block says version B) differentially and biphase coded on 57 kHz.
// shortcut: rectangular chips, no IEC 62106 spectrum shaping; shape before using it on air.
pub fn modulate(groups: &[[u16; 4]], rate: f64, amplitude: f32) -> Vec<f32> {
    let mut bits = Vec::new();
    for g in groups {
        let version_b = g[1] >> 11 & 1 == 1;
        for (i, &data) in g.iter().enumerate() {
            let b = block(data, if i == 2 && version_b { 4 } else { i });
            bits.extend((0..26).rev().map(|k| b >> k & 1 == 1));
        }
    }
    let mut e = false;
    let chips: Vec<f32> = bits
        .iter()
        .flat_map(|&d| {
            e ^= d;
            let v = if e { 1.0 } else { -1.0 };
            [v, -v]
        })
        .collect();
    let n = (chips.len() as f64 * rate / CHIP_RATE) as usize;
    (0..n)
        .map(|i| {
            amplitude
                * chips[(i as f64 * CHIP_RATE / rate) as usize]
                * (TAU * SUBCARRIER_HZ * i as f64 / rate).cos() as f32
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// PI 0x9201, PTY 10, TP, PS "RUSTSDR!", RT "HELLO WORLD", CT 2023-02-25 10:30 UTC +01:00.
    pub fn sample_groups() -> Vec<[u16; 4]> {
        let pi = 0x9201;
        let b0 = (10 << 5) | (1 << 10);
        let ps = b"RUSTSDR!";
        let mut g: Vec<[u16; 4]> = (0..4)
            .map(|s| {
                [
                    pi,
                    b0 | s,
                    0xE0CD,
                    u16::from_be_bytes([ps[s as usize * 2], ps[s as usize * 2 + 1]]),
                ]
            })
            .collect();
        let rt = b"HELLO WORLD\r    ";
        g.extend((0..4).map(|s: usize| {
            let w = |o: usize| u16::from_be_bytes([rt[s * 4 + o], rt[s * 4 + o + 1]]);
            [pi, (2 << 12) | b0 | s as u16, w(0), w(2)]
        }));
        let mjd: u32 = 60000;
        let (h, m, off) = (10u16, 30u16, 2u16);
        g.push([
            pi,
            (4 << 12) | b0 | (mjd >> 15) as u16,
            ((mjd & 0x7FFF) << 1) as u16 | (h >> 4),
            ((h & 15) << 12) | (m << 6) | off,
        ]);
        g
    }

    fn check(st: &RdsState) {
        assert_eq!(st.pi, Some(0x9201));
        assert_eq!(st.ps(), "RUSTSDR!");
        assert_eq!(st.rt(), "HELLO WORLD");
        assert_eq!((st.pty, st.pty_name(), st.tp), (10, "Pop Music", true));
        assert_eq!(st.ct.as_deref(), Some("2023-02-25T11:30+01:00"));
    }

    #[test]
    fn mjd_matches_the_standard_example() {
        assert_eq!(mjd_to_date(60000), (2023, 2, 25));
        assert_eq!(mjd_to_date(45218), (1982, 9, 6));
    }

    #[test]
    fn decoder_syncs_and_corrects_bit_errors() {
        let mut dec = RdsDecoder::new();
        let mut n = 0;
        for _ in 0..3 {
            for g in sample_groups() {
                let version_b = g[1] >> 11 & 1 == 1;
                for (i, &data) in g.iter().enumerate() {
                    // Flip one bit in every 7th block once in sync, and two adjacent bits in another.
                    let mut b = block(data, if i == 2 && version_b { 4 } else { i });
                    n += 1;
                    if n > 12 && n % 7 == 0 {
                        b ^= 1 << (n % 26);
                    } else if n > 12 && n % 11 == 0 {
                        b ^= 3 << (n % 25);
                    }
                    (0..26).rev().for_each(|k| dec.push_bit(b >> k & 1 == 1));
                }
            }
        }
        assert!(dec.synced());
        check(&dec.state);
    }

    #[test]
    fn demodulates_the_subcarrier() {
        let rate = 250_000.0;
        let groups: Vec<[u16; 4]> = sample_groups().into_iter().cycle().take(36).collect();
        // Add a mono programme and pilot so the demodulator has to reject them.
        let mut x = 0x2468_ace1u32;
        let mpx: Vec<f32> = modulate(&groups, rate, 0.04)
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                let t = i as f64 / rate;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                s + 0.4 * (TAU * 1000.0 * t).sin() as f32
                    + 0.09 * (TAU * 19_000.0 * t).sin() as f32
                    + 0.02 * (x as f32 / u32::MAX as f32 - 0.5)
            })
            .collect();
        let mut rds = Rds::new(rate);
        for c in mpx.chunks(5000) {
            rds.process(c);
        }
        assert!(rds.decoder.synced());
        check(&rds.decoder.state);
    }
}
