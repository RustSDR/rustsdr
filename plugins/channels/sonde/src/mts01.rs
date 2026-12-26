//! Meteosis MTS01: 2-FSK at 1200 bit/s (tones about ±550 Hz), NRZ, bytes MSB first, a frame every
//! two seconds: preamble AA AA, sync B4 2B, a byte 80, 128 bytes of comma-separated ASCII padded
//! with NULs, and a CRC-16 over the text (poly 0x8005, init 0xFFFF, MSB first, the result
//! bit-reversed, sent little-endian). Fields: id, (unknown), frame counter, YYMMDDhhmmss UTC,
//! battery mV, latitude, longitude, height above sea level, heading, speed, satellites, two
//! thermistor readings (kΩ), raw humidity, satellites per GNSS system (three), inner temperature.
//!
//! The padding (about 300 bits of NULs before the CRC) is long enough for a tracking symbol clock
//! to slip and a running DC removal to drift, so each frame is sliced again from its raw samples:
//! the tone midpoint from their levels, the symbol period and phase from a fit to all of its
//! transitions.
//!
//! Ported from airframesio's xng `mts01/mod.rs` (MIT): the frame layout, the field list, the
//! thermistor formula (R0 = 15 kΩ at 0 °C, B = 3000 K, as auto_rx uses), the re-slicing, and its
//! tests' real frames; see THIRD_PARTY.md. Not ported: its CRC repair from the known bits and its
//! header search on the waveform.

use super::{Boxcar, Slicer, Telemetry, gps_epoch_secs, stamp, sync};
use std::collections::VecDeque;

pub const BAUD: f64 = 1200.0;
/// AA AA B4 2B.
const SYNC: u64 = 0xAAAA_B42B;
const HEADER_BITS: usize = 32;
const TEXT_LEN: usize = 128;
/// After the sync: the 80 byte, the text and the CRC.
pub const FRAME_LEN: usize = 1 + TEXT_LEN + 2;

/// Air temperature (°C) from the thermistor's resistance in kΩ, by the beta equation; an estimate,
/// as the sonde's own calibration is not published.
fn thermistor_c(r_kohm: f64) -> Option<f64> {
    let t = 1.0 / (1.0 / 273.15 + (r_kohm / 15.0).ln() / 3000.0) - 273.15;
    (r_kohm > 0.0 && (-100.0..=60.0).contains(&t)).then_some(t)
}

/// A frame from the byte after the sync to telemetry, if the CRC holds.
pub fn decode(f: &[u8]) -> Option<Telemetry> {
    let text = f.get(1..1 + TEXT_LEN)?;
    let crc = sdr_dsp::crc::crc16(text, 0x8005, 0xFFFF).reverse_bits();
    if crc != u16::from_le_bytes([*f.get(1 + TEXT_LEN)?, *f.get(2 + TEXT_LEN)?]) {
        return None;
    }
    let end = text.iter().position(|&b| b == 0).unwrap_or(TEXT_LEN);
    let fields: Vec<&str> = std::str::from_utf8(&text[..end]).ok()?.split(',').map(str::trim).collect();
    let num = |i: usize| fields.get(i).and_then(|s| s.parse::<f64>().ok());
    let id = fields.first().filter(|s| !s.is_empty())?;
    let dt = fields.get(3).filter(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_digit()))?;
    let n = |a: usize| dt[a..a + 2].parse::<i64>().unwrap_or(0);
    let secs = gps_epoch_secs(2000 + n(0), n(2), n(4), n(6), n(8), n(10))?;
    let mut t = Telemetry {
        model: "MTS01".into(),
        serial: id.to_string(),
        frame: num(2)? as u32,
        battery_v: num(4).map(|mv| mv / 1000.0).filter(|v| (0.5..20.0).contains(v)),
        lat: num(5),
        lon: num(6),
        alt_m: num(7),
        speed_ms: num(9),
        sats: num(10).filter(|&s| (0.0..64.0).contains(&s)).map(|s| s as u8),
        temperature_c: num(11).or(num(12)).and_then(thermistor_c),
        ..Default::default()
    };
    if let Some(h) = num(13) {
        t.extra.insert("raw_humidity".into(), h.into());
    }
    stamp(&mut t, secs as i64, true);
    Some(t)
}

/// Re-slices one frame's raw samples (from a little before its header) and decodes it.
fn slice(buf: &[f32], sps: f64, inv: bool) -> Option<Telemetry> {
    // A quarter-symbol average for the transition search.
    let w = ((sps / 4.0) as usize).max(1);
    let mut acc = 0.0;
    let sm: Vec<f32> = (0..buf.len())
        .map(|i| {
            acc += buf[i] - if i >= w { buf[i - w] } else { 0.0 };
            acc / w.min(i + 1) as f32
        })
        .collect();
    // The midpoint of the tone levels; percentiles leave the NULs out.
    let mut sorted = sm.clone();
    sorted.sort_by(f32::total_cmp);
    let centre = (sorted[sorted.len() / 20] + sorted[sorted.len() * 19 / 20]) / 2.0;
    let delay = (w as f64 - 1.0) / 2.0;
    let trans: Vec<f64> = (1..sm.len()).filter(|&i| (sm[i] >= centre) != (sm[i - 1] >= centre)).map(|i| i as f64 - 0.5 - delay).collect();
    if trans.len() < 100 {
        return None;
    }
    // The symbol period (within ±0.5 %) and phase that the transitions agree with best.
    let (mut best, mut p, mut ph) = (0.0, sps, 0.0);
    for k in 0..=200 {
        let period = sps * (0.995 + 0.01 * k as f64 / 200.0);
        let (re, im) = trans.iter().fold((0.0, 0.0), |(re, im), &t| {
            let (s, c) = (std::f64::consts::TAU * t / period).sin_cos();
            (re + c, im + s)
        });
        if re.hypot(im) > best {
            (best, p, ph) = (re.hypot(im), period, im.atan2(re));
        }
    }
    // Symbol centres half a period after the transitions.
    let t0 = (ph / std::f64::consts::TAU * p + p / 2.0).rem_euclid(p);
    let level = |t: f64| {
        let (a, b) = ((t - p * 0.3).max(0.0) as usize, ((t + p * 0.3) as usize).min(buf.len() - 1));
        if a >= b { 0.0 } else { buf[a..=b].iter().sum::<f32>() / (b - a + 1) as f32 - centre }
    };
    let bits: Vec<bool> = (0..((buf.len() as f64 - t0) / p) as usize).map(|k| (level(t0 + k as f64 * p) >= 0.0) ^ inv).collect();
    let word = |s: usize| bits[s..s + HEADER_BITS].iter().fold(0u64, |a, &b| a << 1 | b as u64);
    let start = (0..bits.len().saturating_sub(HEADER_BITS).min(3 * HEADER_BITS)).find(|&s| (word(s) ^ SYNC).count_ones() <= 2)?;
    let f: Vec<u8> = bits.get(start + HEADER_BITS..start + HEADER_BITS + 8 * FRAME_LEN)?.chunks(8).map(|c| c.iter().fold(0, |a, &b| a << 1 | b as u8)).collect();
    decode(&f)
}

/// One MTS01 receiver: a symbol slicer to find the sync, then the frame's raw samples re-sliced.
pub struct Mts01 {
    boxcar: Boxcar,
    slicer: Slicer,
    sps: f64,
    window: u64,
    /// Recent raw samples, enough to reach back over a header.
    history: VecDeque<f32>,
    /// When armed: (inverted, raw samples from before the header).
    capture: Option<(bool, Vec<f32>)>,
}

impl Mts01 {
    pub fn new(rate: f64) -> Self {
        let sps = rate / BAUD;
        Self { boxcar: Boxcar::new(sps.round() as usize), slicer: Slicer::new(BAUD, rate), sps, window: 0, history: VecDeque::new(), capture: None }
    }

    /// Feeds one discriminator sample: `d` DC-blocked (for the sync), `r` raw (for the frame).
    pub fn push(&mut self, d: f32, r: f32) -> Option<Telemetry> {
        let back = ((HEADER_BITS + 8) as f64 * self.sps) as usize;
        if self.history.len() == back {
            self.history.pop_front();
        }
        self.history.push_back(r);
        if let Some((_, buf)) = &mut self.capture {
            buf.push(r);
            // Room for a sonde clock up to 0.5 % slow.
            if buf.len() < ((HEADER_BITS + 8 * FRAME_LEN + 16) as f64 * self.sps * 1.005) as usize {
                return None;
            }
            let (inv, buf) = self.capture.take()?;
            return slice(&buf, self.sps, inv);
        }
        let b = self.slicer.push(self.boxcar.push(d))? > 0.0;
        self.window = (self.window << 1) | b as u64;
        if let Some(inv) = sync(self.window, SYNC, 32, 2) {
            self.capture = Some((inv, self.history.iter().copied().collect()));
        }
        None
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;

    /// A frame (from the byte after the sync) carrying `text`.
    pub fn frame(text: &str) -> Vec<u8> {
        let mut f = vec![0x80];
        f.extend(text.bytes());
        f.resize(1 + TEXT_LEN, 0);
        let c = sdr_dsp::crc::crc16(&f[1..], 0x8005, 0xFFFF).reverse_bits();
        f.extend(c.to_le_bytes());
        f
    }

    /// On-air bits: preamble and sync, the frame, a little of the low tone.
    pub fn bits(f: &[u8]) -> Vec<bool> {
        [0xAA, 0xAA, 0xAA, 0xAA, 0xB4, 0x2B].iter().chain(f).chain(&[0; 4]).flat_map(|&x| (0..8).rev().map(move |k| x >> k & 1 == 1)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    /// Three frames of MTS01 10010365 on the ground near Istanbul, from xng's
    /// `tests/data/mts01_frames.txt` (MIT), from the radiosonde_auto_rx sample `mts01_96k_float.bin`.
    const REAL: [&str; 3] = [
        "8031303031303336352C332C313235312C3232313131303230313232372C343830302C34302E3932333138332C32392E3330323132382C3132352C302E302C302E302C392C372E32352C372E32352C3234322E39332C352C332C312C300030000000000000000000000000000000000000000000000000000000000000000000009589",
        "8031303031303336352C332C313235322C3232313131303230313232392C343830302C34302E3932333138372C32392E3330323132382C3132352C302E302C302E302C382C372E32352C372E32352C3234322E38342C342C322C322C300030000000000000000000000000000000000000000000000000000000000000000000002610",
        "8031303031303336352C332C313235332C3232313131303230313233312C343830302C34302E3932333138372C32392E3330323132382C3132352C302E302C302E302C382C372E32362C372E32362C3234322E39352C342C322C322C30003000000000000000000000000000000000000000000000000000000000000000000000FB99",
    ];

    fn hex(h: &str) -> Vec<u8> {
        (0..h.len()).step_by(2).map(|k| u8::from_str_radix(&h[k..k + 2], 16).unwrap()).collect()
    }

    #[test]
    fn real_frames_of_a_sonde_on_the_ground() {
        for (i, h) in REAL.iter().enumerate() {
            let f = hex(h);
            let t = decode(&f).unwrap();
            assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("MTS01", "10010365", 1251 + i as u32));
            assert_eq!(t.extra["date_utc"], "2022-11-10");
            assert_eq!(t.extra["time_utc"], format!("20:12:{}", 27 + 2 * i));
            assert!((t.lat.unwrap() - 40.9232).abs() < 1e-4 && (t.lon.unwrap() - 29.302128).abs() < 1e-6, "{t:?}");
            assert_eq!((t.alt_m, t.battery_v), (Some(125.0), Some(4.8)));
            // auto_rx reports 19.4 °C for the raw 7.25 kΩ of the first.
            assert!((t.temperature_c.unwrap() - 19.4).abs() < 0.1, "{t:?}");
            for pos in [1, 20, 60, 120, 129] {
                let mut g = f.clone();
                g[pos] ^= 0x02;
                assert!(decode(&g).is_none());
            }
        }
        assert_eq!(decode(&hex(REAL[0])).unwrap().sats, Some(9));
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let texts = [
            "10010365,3,1251,221110201227,4800,40.923183,29.302128,125,0.0,0.0,9,7.25,7.25,242.93,5,3,1,0",
            "10010365,3,1252,221110201229,4800,40.923187,29.302128,125,0.0,0.0,8,7.25,7.25,242.84,4,2,2,0",
        ];
        let air: Vec<bool> = texts.iter().flat_map(|t| bits(&frame(t))).collect();
        // 0.2 % slow, ±550 Hz, so the padding would slip a tracking clock.
        let baud = BAUD * 0.998;
        let freq: Vec<f32> = (0..(air.len() as f64 * rate / baud) as usize).map(|i| if air[(i as f64 * baud / rate) as usize] { 550.0 } else { -550.0 }).collect();
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, 300.0), rate, serde_json::Value::Null);
        assert!(got.iter().all(|t| t.model == "MTS01"), "no other type: {got:?}");
        assert_eq!(got.iter().map(|t| t.frame).collect::<Vec<_>>(), [1251, 1252], "{got:?}");
    }
}
