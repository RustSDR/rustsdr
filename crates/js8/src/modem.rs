//! Physical layer and channel coding (spec sections 1 and 2).

use serde::{Deserialize, Serialize};

/// The JS8 speeds. Ultra ("JS8 60") is experimental in JS8Call 2.6 and later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Submode {
    #[default]
    Normal,
    Fast,
    Turbo,
    Slow,
    Ultra,
}

const ORIGINAL: [[u8; 7]; 3] = [
    [4, 2, 5, 6, 1, 3, 0],
    [4, 2, 5, 6, 1, 3, 0],
    [4, 2, 5, 6, 1, 3, 0],
];
const MODIFIED: [[u8; 7]; 3] = [
    [0, 6, 2, 3, 5, 4, 1],
    [1, 5, 0, 2, 3, 6, 4],
    [2, 5, 0, 6, 4, 1, 3],
];

impl Submode {
    pub const ALL: [Submode; 5] = [
        Submode::Normal,
        Submode::Fast,
        Submode::Turbo,
        Submode::Slow,
        Submode::Ultra,
    ];

    /// Samples per symbol at 12 kHz.
    pub fn nsps(self) -> usize {
        match self {
            Submode::Normal => 1920,
            Submode::Fast => 1200,
            Submode::Turbo => 600,
            Submode::Slow => 3840,
            Submode::Ultra => 384,
        }
    }
    /// Transmit period (s), aligned to UTC.
    pub fn period_s(self) -> u32 {
        match self {
            Submode::Normal => 15,
            Submode::Fast => 10,
            Submode::Turbo => 6,
            Submode::Slow => 30,
            Submode::Ultra => 4,
        }
    }
    /// Delay from the period start to the first symbol (s).
    pub fn start_s(self) -> f64 {
        match self {
            Submode::Normal | Submode::Slow => 0.5,
            Submode::Fast => 0.2,
            Submode::Turbo | Submode::Ultra => 0.1,
        }
    }
    /// Symbol rate = tone spacing (Hz).
    pub fn baud(self) -> f64 {
        12_000.0 / self.nsps() as f64
    }
    /// Occupied bandwidth (Hz), 8 tones.
    pub fn bandwidth(self) -> f64 {
        8.0 * self.baud()
    }
    /// Transmission length (s).
    pub fn tx_s(self) -> f64 {
        79.0 * self.nsps() as f64 / 12_000.0
    }
    pub fn costas(self) -> &'static [[u8; 7]; 3] {
        if self == Submode::Normal {
            &ORIGINAL
        } else {
            &MODIFIED
        }
    }
    /// How far apart (Hz) two frames may be and still belong to the same message.
    pub fn rx_threshold(self) -> f64 {
        match self {
            Submode::Normal | Submode::Slow => 10.0,
            Submode::Fast => 16.0,
            Submode::Turbo => 32.0,
            Submode::Ultra => 50.0,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Submode::Normal => "Normal",
            Submode::Fast => "Fast",
            Submode::Turbo => "JS8 40",
            Submode::Slow => "Slow",
            Submode::Ultra => "JS8 60",
        }
    }
}

/// One transmission: 12 characters of the FRAME64 alphabet (72 bits) plus the 3 frame flags.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Frame {
    pub text: String,
    pub i3: u8,
}

pub const FIRST: u8 = 1;
pub const LAST: u8 = 2;
pub const DATA: u8 = 4;

pub const FRAME64: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz-+";

impl Frame {
    pub fn new(text: impl Into<String>, i3: u8) -> Self {
        Self {
            text: text.into(),
            i3,
        }
    }

    /// The 72 payload bits, MSB first.
    pub fn payload_bits(&self) -> Vec<u8> {
        self.text
            .bytes()
            .flat_map(|c| {
                let v = FRAME64.iter().position(|f| *f == c).unwrap_or(0) as u8;
                (0..6).rev().map(move |b| (v >> b) & 1)
            })
            .collect()
    }

    pub fn from_payload_bits(bits: &[u8], i3: u8) -> Self {
        let text = bits
            .chunks(6)
            .map(|c| FRAME64[c.iter().fold(0usize, |a, b| a * 2 + *b as usize)] as char)
            .collect();
        Self { text, i3 }
    }

    /// payload + i3 + CRC-12 (87 bits).
    pub fn message_bits(&self) -> Vec<u8> {
        let mut m = self.payload_bits();
        m.extend((0..3).rev().map(|b| (self.i3 >> b) & 1));
        let crc = crc12(&m);
        m.extend((0..12).rev().map(|b| ((crc >> b) & 1) as u8));
        m
    }

    /// The 79 channel symbols (tone numbers 0–7).
    pub fn tones(&self, mode: Submode) -> [u8; 79] {
        let msg = self.message_bits();
        let parity = crate::ldpc::encode(&msg);
        let costas = mode.costas();
        let mut t = [0u8; 79];
        for p in 0..3 {
            t[36 * p..36 * p + 7].copy_from_slice(&costas[p]);
        }
        for k in 0..29 {
            t[7 + k] = parity[3 * k] * 4 + parity[3 * k + 1] * 2 + parity[3 * k + 2];
            t[43 + k] = msg[3 * k] * 4 + msg[3 * k + 1] * 2 + msg[3 * k + 2];
        }
        t
    }
}

/// CRC-12 of the 75 payload+flag bits (poly 0xC06, 13 zero bits appended, XOR 42).
pub fn crc12(bits75: &[u8]) -> u16 {
    let mut r: u16 = 0;
    for b in bits75.iter().copied().chain(std::iter::repeat_n(0, 13)) {
        let top = (r >> 11) & 1;
        r = ((r << 1) | b as u16) & 0xFFF;
        if top == 1 {
            r ^= 0xC06;
        }
    }
    r ^ 42
}

/// Phase-continuous 8-FSK audio for `tones` with tone 0 at `f0` Hz, at `fs` samples/s,
/// amplitude 1, with 5 ms raised-cosine edges so the spectrum stays clean.
pub fn synthesize(tones: &[u8], mode: Submode, f0: f64, fs: f64) -> Vec<f32> {
    let ns = (mode.nsps() as f64 * fs / 12_000.0).round() as usize;
    let n = tones.len() * ns;
    let ramp = (0.005 * fs) as usize;
    let mut phase = 0.0f64;
    (0..n)
        .map(|i| {
            phase += std::f64::consts::TAU * (f0 + tones[i / ns] as f64 * mode.baud()) / fs;
            if phase > std::f64::consts::TAU {
                phase -= std::f64::consts::TAU;
            }
            let edge = i.min(n - 1 - i);
            let gain = if edge < ramp {
                0.5 - 0.5 * (std::f64::consts::PI * edge as f64 / ramp as f64).cos()
            } else {
                1.0
            };
            (gain * phase.sin()) as f32
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn bits(s: &str) -> Vec<u8> {
        s.bytes().map(|c| c - b'0').collect()
    }
    pub fn tones(s: &str) -> Vec<u8> {
        bits(s)
    }

    /// (frame, i3, submode, crc12, parity87, tones) from the spec's test vectors TV1–TV8.
    pub const TV: &[(&str, u8, Submode, u16, &str, &str)] = &[
        (
            "2URtg4DOOiD0",
            3,
            Submode::Normal,
            0x174,
            "010110011001000101000110000000101100011101100111110100110000000101111000011110010100111",
            "4256130263105060054354764600570362474256130023633675204153030541500305644256130",
        ),
        (
            "Vk64SVBkzs00",
            3,
            Submode::Normal,
            0x188,
            "110101010100111110010000111110100100010001111100100100110000001000000011000001110110011",
            "4256130652476207644217444601003016634256130375606043437135675660000306104256130",
        ),
        (
            "v9O7ZdLQNYuM",
            1,
            Submode::Normal,
            0x0be,
            "011110010111100111010100000110111010001111101110101101010110110000000111011111000100100",
            "4256130362747240672175655266007370444256130711130074347253227427026102764256130",
        ),
        (
            "tkKF++++++++",
            2,
            Submode::Normal,
            0x924,
            "111111110000110010011010110101001111101011100011011101011111101110110011001001100011001",
            "4256130776062326517534335375663114314256130675624177777777777777777244444256130",
        ),
        (
            "abWUETLfUBXR",
            5,
            Submode::Fast,
            0xa9a,
            "011010110011011111110010001101111011010100110101010010010110010110110111001011111110101",
            "0623541326337621573246522262667137651502364444540361635255136134133552322506413",
        ),
        (
            "UvG+++++++++",
            6,
            Submode::Fast,
            0xc92,
            "000111110101101100101100101111100010110000101101101010000000010000111101010001111010010",
            "0623541076554545742605552002075217221502364367120777777777777777777662222506413",
        ),
        (
            "Vk64SVBkzsa0",
            1,
            Submode::Turbo,
            0xd06,
            "101100111101010000011110010001111100011000101011110011100011110100101000011000001100111",
            "0623541547520362174305363436450301471502364375606043437135675664400164062506413",
        ),
        (
            "UBXVqUcOQ1F+",
            6,
            Submode::Turbo,
            0x1ca,
            "101110010101000010010001000010000111010110110101000011111011111111010100001001100010100",
            "0623541562502210207266503737724114241502364361341376436463032011777607122506413",
        ),
        (
            "2URtg4DOPiD0",
            3,
            Submode::Slow,
            0x2ac,
            "110000110101000011111000110010001111000010111011100111001001101111100011101101100111111",
            "0623541606503706217027347115743554771502364023633675204153031541500312542506413",
        ),
        (
            "VoxlT-uOHnaO",
            3,
            Submode::Normal,
            0xf6a,
            "010000011010001001011011000110001100100101110110001101010111011010100001100101111111100",
            "4256130203211330614456615273241457744256130376273573576703021614430375524256130",
        ),
        (
            "2URtg4urWiD0",
            3,
            Submode::Normal,
            0xf0e,
            "100111010110010110001111000100101101000100111110111010100101100001110100001001111010011",
            "4256130472626170455047672454164117234256130023633675204706540541500374164256130",
        ),
    ];

    #[test]
    fn spec_vectors_crc_parity_tones() {
        for (frame, i3, mode, crc, parity, tones) in TV {
            let f = Frame::new(*frame, *i3);
            let msg = f.message_bits();
            assert_eq!(crc12(&msg[..75]), *crc, "{frame} crc");
            assert_eq!(
                crate::ldpc::encode(&msg).to_vec(),
                bits(parity),
                "{frame} parity"
            );
            assert_eq!(f.tones(*mode).to_vec(), self::tones(tones), "{frame} tones");
            assert_eq!(Frame::from_payload_bits(&msg[..72], *i3), f);
        }
    }

    #[test]
    fn waveform_matches_tv1_start() {
        // Spec TV1: f0 = 1500 Hz at 48 kHz, full-scale 16-bit; our ramp only affects the first 5 ms,
        // so compare a sample just after it against the ideal phase-continuous sine.
        let t = Frame::new("2URtg4DOOiD0", 3).tones(Submode::Normal);
        let w = synthesize(&t, Submode::Normal, 1500.0, 48_000.0);
        assert_eq!(w.len(), 606_720);
        let f = 1500.0 + 4.0 * 6.25;
        let i = 1000;
        let ideal = (std::f64::consts::TAU * f * (i + 1) as f64 / 48_000.0).sin() as f32;
        assert!((w[i] - ideal).abs() < 1e-4);
    }
}
