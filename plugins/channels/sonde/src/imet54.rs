//! InterMet iMet-54, from docs/specs/sonde.md §6 (reverse-engineered there, less certain): GFSK
//! at 4800 bit/s, async 8N1, preamble 00 AA…, sync 24 24 24 24 42, then 27 blocks of 64 data bits,
//! each an 8×8 transpose of Hamming codewords, giving 108 bytes. There is no trusted CRC: a frame
//! counts only if every codeword of bytes 00-33 is exact and the status bits agree.

use super::{Slicer, Telemetry, be, stamp, sync};

pub const BAUD: f64 = 4800.0;
const BLOCKS: usize = 27;
pub const FRAME_LEN: usize = 4 * BLOCKS;
/// Codewords (c0 as the LSB); the index is the nibble.
pub const CODEWORDS: [u8; 16] = [
    0x00, 0x87, 0x99, 0x1E, 0xAA, 0x2D, 0x33, 0xB4, 0x4B, 0xCC, 0xD2, 0x55, 0xE1, 0x66, 0x78, 0xFF,
];
/// f32 bits meaning "no sensor" (1e9).
const NO_SENSOR: u32 = 0x4E6E_6B28;

/// The 8N1 bits of bytes, LSB first, oldest in the most significant position.
const fn uart(bytes: &[u8]) -> u64 {
    let mut w = 0u64;
    let mut i = 0;
    while i < bytes.len() {
        w = w << 1; // start
        let mut k = 0;
        while k < 8 {
            w = w << 1 | ((bytes[i] >> k) & 1) as u64;
            k += 1;
        }
        w = w << 1 | 1; // stop
        i += 1;
    }
    w
}

const SYNC: u64 = uart(&[0x00, 0xAA, 0x24, 0x24]);
/// Bits after the sync before the data: `24 24 42`.
const SKIP: usize = 30;

/// Decodes 1728 data bits (start/stop removed) to the frame bytes, with, per byte, whether both
/// its codewords were exact. `None` if a codeword is uncorrectable.
fn deinterleave(bits: &[bool]) -> Option<(Vec<u8>, Vec<bool>)> {
    let mut nib = Vec::with_capacity(8 * BLOCKS);
    for b in bits.chunks(64) {
        for j in 0..8 {
            let cw = (0..8).fold(0u8, |a, i| a | (b[8 * i + j] as u8) << i);
            let n = CODEWORDS.iter().position(|&c| (c ^ cw).count_ones() <= 1)?;
            nib.push((n as u8, CODEWORDS[n] == cw));
        }
    }
    Some(nib.chunks(2).map(|p| (p[0].0 << 4 | p[1].0, p[0].1 && p[1].1)).unzip())
}

/// Saturation vapour pressure over water (Hyland-Wexler 1983), `t` in kelvin; only ratios are used.
fn es(t: f64) -> f64 {
    (-5800.2206 / t + 1.3914993 + 6.5459673 * t.ln() - 4.8640239e-2 * t + 4.1764768e-5 * t * t - 1.4452093e-8 * t * t * t).exp()
}

/// DD.MMmmmm × 1e6 to degrees.
fn degrees(v: i32) -> f64 {
    let a = v.unsigned_abs();
    let d = (a / 1_000_000) as f64 + (a % 1_000_000) as f64 / 1e4 / 60.0;
    if v < 0 { -d } else { d }
}

/// A frame's bytes (with per-byte exactness) to telemetry, if it passes the integrity rule.
pub fn decode(f: &[u8], exact: &[bool]) -> Option<Telemetry> {
    if !exact.get(..0x34)?.iter().all(|&e| e) || be(f, 0x2A, 2)? & 0x30 != 0x30 {
        return None;
    }
    let i32b = |o| be(f, o, 4).map(|v| v as u32 as i32);
    let f32b = |o| be(f, o, 4).map(|v| v as u32).filter(|&v| v != NO_SENSOR).map(|v| f32::from_bits(v) as f64);
    let time = i32b(0x04)? / 1000; // HHMMSS
    let (t, raw, t_rh) = (f32b(0x1C), f32b(0x20), f32b(0x24));
    let mut tm = Telemetry {
        model: "iMet-54".into(),
        serial: be(f, 0, 4)?.to_string(),
        frame: (time / 10_000 * 3600 + time / 100 % 100 * 60 + time % 100) as u32,
        lat: Some(degrees(i32b(0x08)?)),
        lon: Some(degrees(i32b(0x0C)?)),
        // Above mean sea level.
        alt_m: Some(i32b(0x10)? as f64 * 0.1),
        temperature_c: t,
        humidity_pct: t.zip(raw).zip(t_rh).map(|((t, raw), trh)| (raw * es(trh + 273.15) / es(t + 273.15)).clamp(0.0, 100.0)),
        ..Default::default()
    };
    let secs = tm.frame as i64;
    stamp(&mut tm, secs, false);
    Some(tm)
}

/// One iMet-54 receiver.
pub struct Imet54 {
    /// Peak envelopes of the discriminator: their midpoint is the slicing level. The 8N1 data is
    /// mostly zeros (and 00 codewords), so a DC block would drag the level off.
    env: [f32; 2],
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, bits after the sync).
    bits: Option<(bool, Vec<bool>)>,
}

impl Imet54 {
    pub fn new(rate: f64) -> Self {
        Self { env: [0.0; 2], slicer: Slicer::new(BAUD, rate), window: 0, bits: None }
    }

    /// Feeds one discriminator sample, without DC removal.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        // Each envelope jumps to a new peak and relaxes towards the signal over ~20 bits.
        let a = self.slicer.step as f32 / 20.0;
        let [hi, lo] = &mut self.env;
        *hi = if d > *hi { d } else { *hi + (d - *hi) * a };
        *lo = if d < *lo { d } else { *lo + (d - *lo) * a };
        let b = self.slicer.push(d - (*hi + *lo) / 2.0)? > 0.0;
        self.window = (self.window << 1) | b as u64;
        if let Some((inv, bits)) = &mut self.bits {
            bits.push(b ^ *inv);
            if bits.len() < SKIP + 10 * FRAME_LEN * 2 {
                return None;
            }
            let (_, bits) = self.bits.take()?;
            // Drop each 8N1 byte's start and stop bit; the data bits stay in on-air order.
            let data: Vec<bool> = bits[SKIP..].chunks(10).flat_map(|c| c[1..9].to_vec()).collect();
            let (f, exact) = deinterleave(&data)?;
            return decode(&f, &exact);
        }
        if let Some(inv) = sync(self.window, SYNC, 40, 2) {
            self.bits = Some((inv, Vec::with_capacity(SKIP + 20 * FRAME_LEN)));
        }
        None
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;

    /// The data bits of a frame (before 8N1 framing): each 4 bytes as 8 codewords, transposed.
    pub fn data_bits(f: &[u8; FRAME_LEN]) -> Vec<bool> {
        let mut out = Vec::new();
        for block in f.chunks(4) {
            let cw: Vec<u8> = block.iter().flat_map(|&b| [CODEWORDS[(b >> 4) as usize], CODEWORDS[(b & 0xF) as usize]]).collect();
            out.extend((0..64).map(|k| (cw[k % 8] >> (k / 8)) & 1 == 1));
        }
        out
    }

    /// On-air bits: preamble 10 × (00 AA), sync 24 24 24 24 42, then the data bits 8N1 framed.
    pub fn on_air_bits(f: &[u8; FRAME_LEN]) -> Vec<bool> {
        let head: Vec<u8> = [0x00, 0xAA].repeat(10).into_iter().chain([0x24, 0x24, 0x24, 0x24, 0x42]).collect();
        let mut bits: Vec<bool> = head.iter().flat_map(|&b| (0..10).rev().map(move |k| (uart(&[b]) >> k) & 1 == 1)).collect();
        for byte in data_bits(f).chunks(8) {
            bits.push(false);
            bits.extend(byte);
            bits.push(true);
        }
        bits
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    /// The real frame from the iMet-54 field notes (spec §6.4), zero-padded.
    pub(super) fn example() -> [u8; FRAME_LEN] {
        let s = "03 48 37 BA 06 C4 25 B0 FE 7A 2B F6 01 AD 29 71 00 00 66 A1 00 00 00 00 00 00 00 00 \
                 41 6E 81 4E 42 8B 74 18 41 78 83 80 62 10 00 3E";
        let mut f = [0u8; FRAME_LEN];
        for (i, h) in s.split_whitespace().enumerate() {
            f[i] = u8::from_str_radix(h, 16).unwrap();
        }
        f
    }

    #[test]
    fn interleave_vector() {
        let bits = data_bits(&example());
        let packed: Vec<u8> = bits[..64].chunks(8).map(|c| c.iter().fold(0, |a, &b| a << 1 | b as u8)).collect();
        assert_eq!(packed, [0x12, 0x79, 0x4E, 0x78, 0x4F, 0x24, 0x13, 0x25]);
    }

    #[test]
    fn worked_example() {
        let (f, exact) = deinterleave(&data_bits(&example())).unwrap();
        assert_eq!(f, example());
        let t = decode(&f, &exact).unwrap();
        assert_eq!((t.model.as_str(), t.serial.as_str()), ("iMet-54", "55064506"));
        assert_eq!(t.frame, 11 * 3600 + 35 * 60 + 18);
        assert_eq!(t.extra["time_utc"], "11:35:18");
        assert!(!t.extra.contains_key("date_utc"), "the iMet-54 sends no date");
        assert!((t.lat.unwrap() + 25.91298).abs() < 1e-5 && (t.lon.unwrap() - 28.20926).abs() < 1e-5, "{t:?}");
        assert!((t.alt_m.unwrap() - 2627.3).abs() < 1e-9);
        assert!((t.temperature_c.unwrap() - 14.907).abs() < 1e-3);
        assert!((t.humidity_pct.unwrap() - 72.6).abs() < 0.1, "{t:?}");
        // One corrected codeword in bytes 00-33 rejects the frame.
        let mut bits = data_bits(&example());
        bits[3] ^= true;
        let (f, exact) = deinterleave(&bits).unwrap();
        assert!(decode(&f, &exact).is_none());
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let mut air = on_air_bits(&example());
        air.extend(vec![true; 50]);
        let freq = crate::synth::gfsk_freq_at(&air, BAUD, rate, 2_400.0);
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, -800.0), rate, serde_json::Value::Null);
        assert_eq!(got.len(), 1, "{got:?}");
        let t = got.iter().find(|t| t.model == "iMet-54").expect("iMet-54 decoded off air");
        assert_eq!(t.serial, "55064506");
        assert!((t.lat.unwrap() + 25.91298).abs() < 1e-5);
    }
}
