//! Modes, CRC-14, channel symbols and the GFSK waveform (QEX paper sections 3–5); FST4 and
//! FST4W framing from WSJT-X `lib/fst4/genfst4.f90` and `fst4_decode.f90`.

use crate::{fst4, ldpc};
use num_complex::Complex32;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::f64::consts::{PI, TAU};

/// FST4 and FST4W carry their T/R period (s): FST4 15–1800, FST4W 120–1800.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    #[default]
    Ft8,
    Ft4,
    Fst4(u16),
    Fst4w(u16),
}

/// Every mode by name, as settings and events spell it.
const NAMES: [(Mode, &str); 13] = [
    (Mode::Ft8, "FT8"),
    (Mode::Ft4, "FT4"),
    (Mode::Fst4(15), "FST4-15"),
    (Mode::Fst4(30), "FST4-30"),
    (Mode::Fst4(60), "FST4-60"),
    (Mode::Fst4(120), "FST4-120"),
    (Mode::Fst4(300), "FST4-300"),
    (Mode::Fst4(900), "FST4-900"),
    (Mode::Fst4(1800), "FST4-1800"),
    (Mode::Fst4w(120), "FST4W-120"),
    (Mode::Fst4w(300), "FST4W-300"),
    (Mode::Fst4w(900), "FST4W-900"),
    (Mode::Fst4w(1800), "FST4W-1800"),
];

impl Serialize for Mode {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for Mode {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Mode::from_name(&s).ok_or_else(|| serde::de::Error::custom(format!("unknown mode {s}")))
    }
}

const FT8_COSTAS: [u8; 7] = [3, 1, 4, 0, 6, 5, 2];
const FT8_SYNC: [(usize, &[u8]); 3] = [(0, &FT8_COSTAS), (36, &FT8_COSTAS), (72, &FT8_COSTAS)];
const FT4_SYNC: [(usize, &[u8]); 4] = [
    (1, &[0, 1, 3, 2]),
    (34, &[1, 0, 2, 3]),
    (67, &[2, 3, 1, 0]),
    (100, &[3, 2, 0, 1]),
];
/// Table 3: tone → the bits it carries.
const FT8_GRAY: [u8; 8] = [0b000, 0b001, 0b011, 0b010, 0b110, 0b100, 0b101, 0b111];
const FT4_GRAY: [u8; 4] = [0b00, 0b01, 0b11, 0b10];
/// FST4: five 8-symbol sync words, alternating, with 30 data symbols between them.
const FST4_SW1: [u8; 8] = [0, 1, 3, 2, 1, 0, 2, 3];
const FST4_SW2: [u8; 8] = [2, 3, 1, 0, 3, 2, 0, 1];
const FST4_SYNC: [(usize, &[u8]); 5] =
    [(0, &FST4_SW1), (38, &FST4_SW2), (76, &FST4_SW1), (114, &FST4_SW2), (152, &FST4_SW1)];
/// FT4 and FST4: XORed into the 77 message bits before CRC and FEC (Appendix A; `rvec` in WSJT-X).
const FT4_XOR: &str =
    "01001010010111101000100110110100101100001000101001111001010101011011111000101";

impl Mode {
    pub const ALL: [Mode; 2] = [Mode::Ft8, Mode::Ft4];

    /// The FST4 and FST4W modes, shortest period first.
    pub const FST4: [Mode; 11] = [
        Mode::Fst4(15),
        Mode::Fst4(30),
        Mode::Fst4(60),
        Mode::Fst4(120),
        Mode::Fst4(300),
        Mode::Fst4(900),
        Mode::Fst4(1800),
        Mode::Fst4w(120),
        Mode::Fst4w(300),
        Mode::Fst4w(900),
        Mode::Fst4w(1800),
    ];

    pub fn name(self) -> &'static str {
        NAMES.iter().find(|(m, _)| *m == self).map_or("?", |(_, n)| n)
    }
    pub fn from_name(s: &str) -> Option<Mode> {
        NAMES.iter().find(|(_, n)| *n == s).map(|(m, _)| *m)
    }
    pub fn is_fst4(self) -> bool {
        matches!(self, Mode::Fst4(_) | Mode::Fst4w(_))
    }
    /// Samples per symbol at 12 kHz.
    pub fn nsps(self) -> usize {
        match self {
            Mode::Ft8 => 1920,
            Mode::Ft4 => 576,
            Mode::Fst4(p) | Mode::Fst4w(p) => match p {
                15 => 720,
                30 => 1680,
                60 => 3888,
                120 => 8200,
                300 => 21504,
                900 => 66560,
                _ => 134400,
            },
        }
    }
    /// UTC-aligned T/R period (s).
    pub fn period_s(self) -> f64 {
        match self {
            Mode::Ft8 => 15.0,
            Mode::Ft4 => 7.5,
            Mode::Fst4(p) | Mode::Fst4w(p) => p as f64,
        }
    }
    /// Nominal start of the first symbol after the period boundary (s); DT is relative to it.
    pub fn start_s(self) -> f64 {
        match self {
            Mode::Fst4(p) | Mode::Fst4w(p) if p > 15 => 1.0,
            _ => 0.5,
        }
    }
    /// Number of tones (= tone spacing / baud apart).
    pub fn tones(self) -> usize {
        match self {
            Mode::Ft8 => 8,
            _ => 4,
        }
    }
    pub fn bits_per_symbol(self) -> usize {
        match self {
            Mode::Ft8 => 3,
            _ => 2,
        }
    }
    /// Channel symbols per transmission.
    pub fn nsym(self) -> usize {
        match self {
            Mode::Ft8 => 79,
            Mode::Ft4 => 105,
            _ => 160,
        }
    }
    /// LDPC codeword length.
    pub fn codeword_bits(self) -> usize {
        if self.is_fst4() { fst4::N } else { ldpc::N }
    }
    /// Symbol rate = tone spacing (Hz).
    pub fn baud(self) -> f64 {
        12_000.0 / self.nsps() as f64
    }
    pub fn bandwidth(self) -> f64 {
        self.tones() as f64 * self.baud()
    }
    /// Sync blocks: (first symbol, tone pattern).
    pub fn sync(self) -> &'static [(usize, &'static [u8])] {
        match self {
            Mode::Ft8 => &FT8_SYNC,
            Mode::Ft4 => &FT4_SYNC,
            _ => &FST4_SYNC,
        }
    }
    /// Tone → bits (Gray code).
    pub fn gray(self) -> &'static [u8] {
        match self {
            Mode::Ft8 => &FT8_GRAY,
            _ => &FT4_GRAY,
        }
    }
    /// Positions of the data symbols, in codeword order.
    pub fn data_symbols(self) -> Vec<usize> {
        match self {
            Mode::Ft8 => (7..36).chain(43..72).collect(),
            Mode::Ft4 => (5..34).chain(38..67).chain(71..100).collect(),
            _ => (8..38).chain(46..76).chain(84..114).chain(122..152).collect(),
        }
    }
    /// Gaussian filter bandwidth × symbol time.
    fn bt(self) -> f64 {
        match self {
            Mode::Ft4 => 1.0,
            _ => 2.0,
        }
    }
    /// The 77 message bits as sent (FT4 and FST4 scramble them; applying this twice restores them).
    pub fn scramble(self, msg: &[u8; 77]) -> [u8; 77] {
        match self {
            Mode::Ft4 | Mode::Fst4(_) => std::array::from_fn(|i| msg[i] ^ (FT4_XOR.as_bytes()[i] - b'0')),
            _ => *msg,
        }
    }

    /// The LDPC codeword for a 77-bit message (FST4W sends only its first 50 bits: a type 0.6
    /// WSPR message, see [`crate::message::pack_wspr`]).
    pub fn codeword(self, msg: &[u8; 77]) -> Vec<u8> {
        let m = self.scramble(msg);
        match self {
            Mode::Fst4(_) => fst4::code101().encode(&m).to_vec(),
            Mode::Fst4w(_) => fst4::code74().encode(&m[..50]).to_vec(),
            _ => {
                let crc = crc14(&m);
                let a91: [u8; ldpc::K] =
                    std::array::from_fn(|i| if i < 77 { m[i] } else { ((crc >> (90 - i)) & 1) as u8 });
                ldpc::encode(&a91).to_vec()
            }
        }
    }

    /// The 77 message bits (unscrambled) of a decoded codeword, if its CRC holds.
    pub fn payload(self, cw: &[u8]) -> Option<[u8; 77]> {
        let sent: [u8; 77] = match self {
            Mode::Fst4(_) => fst4::code101().check(cw)?.try_into().ok()?,
            Mode::Fst4w(_) => {
                // The 50 bits are a type 0.6 message: n3 = 6, i3 = 0.
                let m = fst4::code74().check(cw)?;
                std::array::from_fn(|i| if i < 50 { m[i] } else { (i == 71 || i == 72) as u8 })
            }
            _ => {
                let crc = cw[77..91].iter().fold(0u16, |a, b| a * 2 + *b as u16);
                if crc14(&cw[..77]) != crc {
                    return None;
                }
                cw[..77].try_into().ok()?
            }
        };
        Some(self.scramble(&sent))
    }

    /// The channel symbols (tone numbers) for a 77-bit message.
    pub fn encode(self, msg: &[u8; 77]) -> Vec<u8> {
        let cw = self.codeword(msg);
        let mut t = vec![0u8; self.nsym()];
        for (pos, pattern) in self.sync() {
            t[*pos..pos + pattern.len()].copy_from_slice(pattern);
        }
        let bps = self.bits_per_symbol();
        let gray = self.gray();
        for (k, pos) in self.data_symbols().into_iter().enumerate() {
            let v = cw[bps * k..bps * (k + 1)]
                .iter()
                .fold(0u8, |a, b| a * 2 + b);
            t[pos] = gray.iter().position(|g| *g == v).unwrap() as u8;
        }
        t
    }
}

/// CRC-14 (polynomial 0x6757, initial value 0) of the 77 message bits zero-extended to 82.
pub fn crc14(msg77: &[u8]) -> u16 {
    let mut r: u16 = 0;
    for b in msg77
        .iter()
        .copied()
        .chain(std::iter::repeat_n(0, 82 - msg77.len() + 14))
    {
        let top = (r >> 13) & 1;
        r = ((r << 1) | b as u16) & 0x3FFF;
        if top == 1 {
            r ^= 0x2757;
        }
    }
    r
}

/// erf(x), Abramowitz & Stegun 7.1.26 (|error| < 1.5e-7).
fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let y = 1.0
        - t * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))))
            * (-x * x).exp();
    y.copysign(x)
}

/// Unit-amplitude complex GFSK signal for `tones`, tone 0 at `f0` Hz, `fs` samples/s
/// (paper section 5: Gaussian-smoothed frequency pulses, raised-cosine ramps).
pub fn waveform(tones: &[u8], mode: Mode, f0: f64, fs: f64) -> Vec<Complex32> {
    let ns = (mode.nsps() as f64 * fs / 12_000.0).round() as usize;
    let n = tones.len() * ns;
    let c = PI * (2.0 / 2f64.ln()).sqrt() * mode.bt();
    // Pulse for one symbol, in symbol units, centred on its symbol.
    let pulse = |x: f64| 0.5 * (erf(c * (x + 0.5)) - erf(c * (x - 0.5)));
    let tone_at = |k: isize| tones[k.clamp(0, tones.len() as isize - 1) as usize] as f64;
    let ramp = match mode {
        Mode::Ft8 => ns / 8,
        Mode::Ft4 => ns,
        _ => ns / 4,
    };
    let mut phase = 0f64;
    (0..n)
        .map(|i| {
            let u = (i as f64 + 0.5) / ns as f64;
            let k = (u.floor()) as isize;
            let dev: f64 = (k - 1..=k + 1)
                .map(|j| tone_at(j) * pulse(u - j as f64 - 0.5))
                .sum();
            let s = Complex32::from_polar(1.0, phase as f32);
            phase = (phase + TAU * (f0 + dev * mode.baud()) / fs) % TAU;
            let edge = i.min(n - 1 - i);
            if edge < ramp {
                s * (0.5 - 0.5 * (PI * edge as f64 / ramp as f64).cos()) as f32
            } else {
                s
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc14_divides_message_plus_crc() {
        // Appending the CRC gives a word the polynomial divides exactly, whatever the message.
        let m: Vec<u8> =
            "00000000000000000000000000100000010011011111110011011100100010100001010000001"
                .bytes()
                .map(|c| c - b'0')
                .collect();
        let crc = crc14(&m);
        let mut r: u16 = 0;
        let word = m
            .iter()
            .copied()
            .chain([0; 5])
            .chain((0..14).rev().map(|b| ((crc >> b) & 1) as u8));
        for b in word {
            let top = (r >> 13) & 1;
            r = ((r << 1) | b as u16) & 0x3FFF;
            if top == 1 {
                r ^= 0x2757;
            }
        }
        assert_eq!(r, 0);
        assert_eq!(crc14(&[0; 77]), 0);
        assert_ne!(crc, 0);
    }

    #[test]
    fn symbols_hold_sync_and_codeword() {
        let msg: [u8; 77] = std::array::from_fn(|i| (i % 3 == 0) as u8);
        for mode in Mode::ALL.into_iter().chain(Mode::FST4) {
            let t = mode.encode(&msg);
            assert_eq!(t.len(), mode.nsym());
            for (pos, p) in mode.sync() {
                assert_eq!(&t[*pos..pos + p.len()], *p);
            }
            assert!(t.iter().all(|x| (*x as usize) < mode.tones()));
            assert_eq!(mode.data_symbols().len() * mode.bits_per_symbol(), mode.codeword_bits());
            assert_eq!(mode.scramble(&mode.scramble(&msg)), msg);
            assert_eq!(Mode::from_name(mode.name()), Some(mode));
            // The transmission ends inside its period.
            assert!(mode.start_s() + (mode.nsym() * mode.nsps()) as f64 / 12_000.0 < mode.period_s());
        }
        // The CRC holds on what was encoded; FST4W keeps 50 bits and marks them type 0.6.
        let wspr = crate::message::pack_wspr("K1ABC FN42 37").unwrap();
        for (mode, m) in [(Mode::Ft8, msg), (Mode::Ft4, msg), (Mode::Fst4(60), msg), (Mode::Fst4w(120), wspr)] {
            assert_eq!(mode.payload(&mode.codeword(&m)), Some(m), "{mode:?}");
        }
        assert_eq!(serde_json::to_string(&Mode::Fst4w(300)).unwrap(), "\"FST4W-300\"");
        assert!(serde_json::from_str::<Mode>("\"FST4-45\"").is_err());
        assert_eq!(Mode::Ft4.encode(&msg)[0], 0);
        assert_eq!(Mode::Ft4.encode(&msg)[104], 0);
    }

    #[test]
    fn waveform_settles_on_each_tone() {
        let tones = [0u8, 3, 7, 7, 7, 1];
        let w = waveform(&tones, Mode::Ft8, 1000.0, 12_000.0);
        assert_eq!(w.len(), 6 * 1920);
        // Mid-symbol 3 (tone 7): instantaneous frequency is 1000 + 7 × 6.25 Hz.
        let i = 3 * 1920 + 960;
        let f = (w[i + 1] * w[i].conj()).arg() as f64 * 12_000.0 / TAU;
        assert!((f - 1043.75).abs() < 0.05, "{f}");
        assert!(w[0].norm() < 1e-3 && (w[i].norm() - 1.0).abs() < 1e-5);
    }
}
