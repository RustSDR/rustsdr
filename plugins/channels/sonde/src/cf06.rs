//! Changfeng (Aerospace Newsky) CF-06, the 600 bit/s wind-only sonde: 2-FSK at about 599 bit/s
//! with a wide shift (tones about ±3.65 kHz), NRZ, bytes MSB first, idling on the low tone between
//! frames. One frame a second: preamble AA AA AA AA, sync 2D D4 2E, a 44-byte payload and a CRC-16
//! (poly 0x1021, init 0, big-endian) over it. Payload, little-endian unless noted: hour (low 5
//! bits of byte 0), minute (low 6 bits of byte 1; its top 2 bits are bits 8-9 of the tenths),
//! tenths of a second (byte 2), longitude and latitude (f32 radians at 4 and 8), height above sea
//! level in dm (u32 at 12), velocity north, east and up in cm/s (i16 at 16, 18, 20), frame counter
//! (seconds since power-on, u16 at 38) and serial (u24 big-endian at 41). No PTU.
//!
//! Ported from airframesio's xng `cf06/mod.rs` (MIT): the frame layout, field scales and its
//! tests' real frames; see THIRD_PARTY.md. Not ported: its 2400 bit/s CF-06AH and HT03G decoder
//! (`cf06/cn2400.rs`), which no recording backs.

use super::{Boxcar, Centre, Slicer, Telemetry, stamp, sync};

pub const BAUD: f64 = 599.0;
/// The last two preamble bytes and the sync, MSB first.
const SYNC: u64 = 0xAA_AA2D_D42E;
const PAYLOAD_LEN: usize = 44;
pub const FRAME_LEN: usize = PAYLOAD_LEN + 2;

/// A frame (payload and CRC) to telemetry, if the CRC holds.
pub fn decode(p: &[u8]) -> Option<Telemetry> {
    let crc = u16::from_be_bytes([*p.get(PAYLOAD_LEN)?, *p.get(PAYLOAD_LEN + 1)?]);
    if sdr_dsp::crc::crc16(&p[..PAYLOAD_LEN], 0x1021, 0) != crc {
        return None;
    }
    let tenths = p[2] as u32 | (p[1] as u32 & 0xC0) << 2;
    let (h, m) = (p[0] as u32 & 0x1F, p[1] as u32 & 0x3F);
    if h > 23 || m > 59 || tenths >= 600 {
        return None;
    }
    let f32le = |o: usize| f32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]).to_degrees() as f64;
    let i16le = |o: usize| i16::from_le_bytes([p[o], p[o + 1]]) as f64 / 100.0;
    let (lat, lon) = (f32le(8), f32le(4));
    let fix = lat.is_finite() && lon.is_finite();
    let mut t = Telemetry {
        model: "CF-06".into(),
        serial: u32::from_be_bytes([0, p[41], p[42], p[43]]).to_string(),
        frame: u16::from_le_bytes([p[38], p[39]]) as u32,
        lat: fix.then_some(lat),
        lon: fix.then_some(lon),
        alt_m: fix.then(|| u32::from_le_bytes([p[12], p[13], p[14], p[15]]) as f64 / 10.0),
        speed_ms: fix.then(|| i16le(16).hypot(i16le(18))),
        climb_ms: fix.then(|| i16le(20)),
        ..Default::default()
    };
    stamp(&mut t, (h * 3600 + m * 60 + tenths / 10) as i64, false);
    Some(t)
}

/// One CF-06 receiver: each bit averaged whole (600 bit/s against a 7 kHz shift leaves little
/// intersymbol interference), sliced at the tones' midpoint, then sync and frame.
pub struct Cf06 {
    boxcar: Boxcar,
    n: f32,
    centre: Centre,
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, bits after the sync).
    bits: Option<(bool, Vec<bool>)>,
}

impl Cf06 {
    pub fn new(rate: f64) -> Self {
        let n = (rate / BAUD).round() as usize;
        // The midpoint relaxes slowly: frames idle on the low tone.
        Self { boxcar: Boxcar::new(n), n: n.max(1) as f32, centre: Centre::new(BAUD, rate, 400.0), slicer: Slicer::new(BAUD, rate), window: 0, bits: None }
    }

    /// Feeds one discriminator sample, without DC removal.
    pub fn push(&mut self, r: f32) -> Option<Telemetry> {
        let x = self.centre.push(self.boxcar.push(r) / self.n);
        let b = self.slicer.push(x)? > 0.0;
        self.window = (self.window << 1) | b as u64;
        if let Some((inv, bits)) = &mut self.bits {
            bits.push(b ^ *inv);
            if bits.len() < 8 * FRAME_LEN {
                return None;
            }
            let (_, bits) = self.bits.take()?;
            let f: Vec<u8> = bits.chunks(8).map(|c| c.iter().fold(0, |a, &b| a << 1 | b as u8)).collect();
            return decode(&f);
        }
        if let Some(inv) = sync(self.window, SYNC, 40, 2) {
            self.bits = Some((inv, Vec::with_capacity(8 * FRAME_LEN)));
        }
        None
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;
    use crate::synth::Fix;

    /// A frame at `fix` (time of day from it).
    pub fn frame(fix: &Fix, serial: u32, counter: u16) -> [u8; FRAME_LEN] {
        let mut p = [0u8; FRAME_LEN];
        let tenths = fix.time[5] * 10;
        (p[0], p[1], p[2]) = (fix.time[3] as u8, fix.time[4] as u8 | ((tenths >> 8) << 6) as u8, tenths as u8);
        p[4..8].copy_from_slice(&(fix.lon.to_radians() as f32).to_le_bytes());
        p[8..12].copy_from_slice(&(fix.lat.to_radians() as f32).to_le_bytes());
        p[12..16].copy_from_slice(&((fix.alt * 10.0).round() as u32).to_le_bytes());
        for (k, v) in [fix.vel[1], fix.vel[0], fix.vel[2]].iter().enumerate() {
            p[16 + 2 * k..18 + 2 * k].copy_from_slice(&((v * 100.0).round() as i16).to_le_bytes());
        }
        p[38..40].copy_from_slice(&counter.to_le_bytes());
        p[41..44].copy_from_slice(&serial.to_be_bytes()[1..]);
        let c = sdr_dsp::crc::crc16(&p[..PAYLOAD_LEN], 0x1021, 0);
        p[PAYLOAD_LEN..].copy_from_slice(&c.to_be_bytes());
        p
    }

    /// On-air bits of one second: preamble, sync, frame, then the low tone.
    pub fn bits(f: &[u8; FRAME_LEN]) -> Vec<bool> {
        let bytes: Vec<u8> = [0xAA, 0xAA, 0xAA, 0xAA, 0x2D, 0xD4, 0x2E].into_iter().chain(f.iter().copied()).collect();
        let mut b: Vec<bool> = bytes.iter().flat_map(|&x| (0..8).rev().map(move |k| x >> k & 1 == 1)).collect();
        b.resize(599, false);
        b
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::synth::Fix;

    /// Three frames of CF06-203049 descending after burst from Brest (Belarus), from xng's
    /// `tests/data/cf06_frames.txt` (MIT), from a published off-air IQ recording.
    const REAL: [&str; 3] = [
        "0D46AE01F2FCD13E423D6B3F30C302000901E9FFDCF91C0908D2574763051317E219FFFFFFFFB1218A03192956C0",
        "0D46B801F2FCD13E483D6B3F9AC20200D300F3FF7CFA1C0908CF57C55B051317E319FFFFFFFFB2218A031929CFAE",
        "0D46C201F1FCD13E4E3D6B3F07C20200FE00D9FF11FA1C0908D5570556051317E219FFFFFFFFB3218A0319292FDD",
    ];

    #[test]
    fn real_frames_match_the_published_telemetry() {
        let got: Vec<Telemetry> = REAL
            .iter()
            .map(|h| decode(&(0..h.len()).step_by(2).map(|k| u8::from_str_radix(&h[k..k + 2], 16).unwrap()).collect::<Vec<_>>()).unwrap())
            .collect();
        // As the decoder published with the recording gives it: 13:06:43, 52.64929 N 23.49889 E,
        // 18104 m, 2.66 m/s, -15.72 m/s.
        let t = &got[0];
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("CF-06", "203049", 8625));
        assert_eq!(t.extra["time_utc"], "13:06:43");
        assert!((t.lat.unwrap() - 52.64929).abs() < 1e-5 && (t.lon.unwrap() - 23.49889).abs() < 1e-5);
        assert_eq!((t.alt_m, t.climb_ms), (Some(18_104.0), Some(-15.72)));
        assert!((t.speed_ms.unwrap() - 2.66).abs() < 0.01);
        for w in got.windows(2) {
            assert_eq!(w[1].frame, w[0].frame + 1);
            assert!(w[1].alt_m < w[0].alt_m, "descending");
        }
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let fix = |s| Fix { lat: 52.6, lon: 23.5, alt: 18_104.0, vel: [-0.23, 2.65, -15.72], time: [0, 0, 0, 13, 6, s], sats: 0 };
        let air: Vec<bool> = (0..3).flat_map(|k| bits(&frame(&fix(43 + k), 203_049, 8625 + k as u16))).collect();
        // Rectangular FSK, ±3.65 kHz.
        let freq: Vec<f32> = (0..(air.len() as f64 * rate / BAUD) as usize).map(|i| if air[(i as f64 * BAUD / rate) as usize] { 3_650.0 } else { -3_650.0 }).collect();
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, 1_000.0), rate, serde_json::Value::Null);
        assert!(got.iter().all(|t| t.model == "CF-06"), "no other type: {got:?}");
        assert_eq!(got.iter().map(|t| t.frame).collect::<Vec<_>>(), [8625, 8626, 8627], "{got:?}");
        assert_eq!(got[2].extra["time_utc"], "13:06:45");
    }
}
