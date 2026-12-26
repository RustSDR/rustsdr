//! Weathex WxR-301D: wide 2-FSK (about 64 kHz occupied), NRZ, bytes MSB first. The plain variant
//! runs at 4800 bit/s and starts a frame with AA AA AA 2D D4; the PN9 variant runs at 5000 bit/s,
//! starts with AA AA AA C1 94 and XORs every byte from offset 6 on with the CC1101 PN9 sequence
//! (x^9 + x^5 + 1, all ones at the start). A frame is 69 bytes from the preamble; its data starts at
//! 6 (plain) or 8 (PN9), little-endian: serial (u32), frame counter (u16 at 4), frame id (6; id 2
//! carries GPS: UTC time hhmmss in the low 18 bits at 7, height above sea level in dm in bits 4-23
//! at 13, latitude and longitude in degrees × 1e5 in bits 7-31 at 15 and the low 26 bits at 19),
//! then the XOR and the sum of the 53 data bytes. The checks are weak (16 bits, no CRC), so a GPS
//! frame counts only after its id 1 frame (same serial and counter) checked too, or once its serial
//! has been confirmed that way.
//!
//! Ported from airframesio's xng `wxr/mod.rs` (MIT): both variants' layout, the whitening, the
//! checks and the confirmation rule, and its tests' real frames; see THIRD_PARTY.md.

use super::{Boxcar, Centre, Slicer, Telemetry, le, stamp, sync};

pub const FRAME_LEN: usize = 69;
const CHECKED: usize = 53;

/// The PN9 whitening bytes, each the generator's byte bit-reversed (bytes go out MSB first).
fn pn9() -> [u8; FRAME_LEN] {
    let mut reg: u16 = 0x1FF;
    std::array::from_fn(|_| {
        let byte = (reg as u8).reverse_bits();
        for _ in 0..8 {
            reg = (reg >> 1) | ((reg ^ (reg >> 5)) & 1) << 8;
        }
        byte
    })
}

/// Whether a (de-whitened) frame's check bytes hold, for data at `o`.
fn frame_ok(f: &[u8], o: usize) -> bool {
    let Some(d) = f.get(o..o + CHECKED + 2) else { return false };
    let (x, s) = d[..CHECKED].iter().fold((0u8, 0u8), |(x, s), &b| (x ^ b, s.wrapping_add(b)));
    [x, s] == d[CHECKED..]
}

/// A checked GPS frame (id 2), data at `o`, to telemetry.
fn decode(f: &[u8], o: usize) -> Option<Telemetry> {
    let d = &f[o..];
    let hms = le(d, 7, 3)? & 0x3FFFF;
    let (lat, lon, alt) = ((le(d, 15, 4)? >> 7) & 0x1FF_FFFF, le(d, 19, 4)? & 0x3FF_FFFF, (le(d, 13, 3)? >> 4) & 0xF_FFFF);
    if d[6] != 2 || hms / 10_000 > 23 || hms / 100 % 100 > 59 || hms % 100 > 59 {
        return None;
    }
    let fix = (lat, lon, alt) != (0, 0, 0);
    let mut t = Telemetry {
        model: "WxR-301D".into(),
        serial: le(d, 0, 4)?.to_string(),
        frame: le(d, 4, 2)? as u32,
        lat: fix.then_some(lat as f64 / 1e5),
        lon: fix.then_some(lon as f64 / 1e5),
        alt_m: fix.then_some(alt as f64 / 10.0),
        ..Default::default()
    };
    stamp(&mut t, (hms / 10_000 * 3600 + hms / 100 % 100 * 60 + hms % 100) as i64, false);
    Some(t)
}

/// One WxR-301D receiver for one variant: the middle half of each bit, sliced at the tones'
/// midpoint (the frames are mostly zero bytes, so a DC block would drift), then sync, the checks
/// and the confirmation.
pub struct Wxr {
    pn9: Option<[u8; FRAME_LEN]>,
    boxcar: Boxcar,
    n: f32,
    centre: Centre,
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, bits after the sync).
    bits: Option<(bool, Vec<bool>)>,
    /// Serial and counter of the last checked id 1 frame, and of the last report.
    last_id1: Option<(u64, u64)>,
    last: Option<(u64, u64)>,
    confirmed: Vec<u64>,
}

impl Wxr {
    /// The plain variant, or with `pn9` the whitened one.
    pub fn new(rate: f64, pn9: bool) -> Self {
        let baud = if pn9 { 5000.0 } else { 4800.0 };
        let n = (rate / baud / 2.0).round().max(1.0);
        Self {
            pn9: pn9.then(self::pn9),
            boxcar: Boxcar::new(n as usize),
            n: n as f32,
            centre: Centre::new(baud, rate, 2000.0),
            slicer: Slicer::new(baud, rate),
            window: 0,
            bits: None,
            last_id1: None,
            last: None,
            confirmed: Vec::new(),
        }
    }

    fn sync_word(&self) -> u64 {
        if self.pn9.is_some() { 0xAA_AAAA_C194 } else { 0xAA_AAAA_2DD4 }
    }

    /// Feeds one sample of the wide discriminator, without DC removal.
    pub fn push(&mut self, x: f32) -> Option<Telemetry> {
        let b = self.slicer.push(self.centre.push(self.boxcar.push(x) / self.n))? > 0.0;
        self.window = (self.window << 1) | b as u64;
        if let Some((inv, bits)) = &mut self.bits {
            bits.push(b ^ *inv);
            if bits.len() < 8 * (FRAME_LEN - 5) {
                return None;
            }
            let (_, bits) = self.bits.take()?;
            let head = self.sync_word().to_be_bytes();
            let f: Vec<u8> = head[3..].iter().copied().chain(bits.chunks(8).map(|c| c.iter().fold(0, |a, &b| a << 1 | b as u8))).collect();
            return self.frame(f);
        }
        if let Some(inv) = sync(self.window, self.sync_word(), 40, 2) {
            self.bits = Some((inv, Vec::with_capacity(8 * FRAME_LEN)));
        }
        None
    }

    /// A whole frame from the preamble: de-whitened, checked, and an id 2 frame reported once
    /// confirmed.
    fn frame(&mut self, mut f: Vec<u8>) -> Option<Telemetry> {
        if let Some(w) = &self.pn9 {
            f.iter_mut().skip(6).zip(w).for_each(|(b, w)| *b ^= w);
        }
        let o = if self.pn9.is_some() { 8 } else { 6 };
        if !frame_ok(&f, o) {
            return None;
        }
        let key = (le(&f, o, 4)?, le(&f, o + 4, 2)?);
        match f[o + 6] {
            1 => self.last_id1 = Some(key),
            2 if self.last != Some(key) => {
                if self.last_id1 == Some(key) && !self.confirmed.contains(&key.0) {
                    if self.confirmed.len() == 8 {
                        self.confirmed.remove(0);
                    }
                    self.confirmed.push(key.0);
                }
                if self.confirmed.contains(&key.0) {
                    self.last = Some(key);
                    return decode(&f, o);
                }
            }
            _ => {}
        }
        None
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;

    /// A plain frame (from the preamble) in the PN9 layout and whitened.
    pub fn to_pn9(plain: &[u8]) -> Vec<u8> {
        let mut f = vec![0xAA, 0xAA, 0xAA, 0xC1, 0x94, 0xC1, 0xC6, 0x00];
        f.extend(&plain[6..6 + CHECKED + 2]);
        f.resize(FRAME_LEN, 0);
        f.iter_mut().skip(6).zip(pn9()).for_each(|(b, w)| *b ^= w);
        f
    }

    /// The id 1 frame that confirms GPS frame `gps` (plain).
    pub fn id1_of(gps: &[u8]) -> Vec<u8> {
        let mut f = gps.to_vec();
        f[12] = 1;
        f[13..59].fill(0);
        let (x, s) = f[6..59].iter().fold((0u8, 0u8), |(x, s), &b| (x ^ b, s.wrapping_add(b)));
        (f[59], f[60]) = (x, s);
        f
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    fn hex(h: &str) -> Vec<u8> {
        (0..h.len()).step_by(2).map(|k| u8::from_str_radix(&h[k..k + 2], 16).unwrap()).collect()
    }

    /// A GPS frame of 2302105653 in Malaysia (401.1 MHz), from xng's `wxr/mod.rs` tests (MIT).
    const GPS: &str = "AAAAAA2DD4AA35583789E70C023799B7DF60B0E016143D1802B4269B88AD4700000000000000000000000000000000000000000000000000000000820A0070000000000000";
    /// Four frames of the same flight, id 2 and id 1 in turn, from xng's `tests/data/wxr301d_frames.txt`
    /// (MIT), FM audio recordings shared in rs1729/RS issue #55.
    const REAL: [&str; 4] = [
        "AAAAAA2DD4AA35583789190D029299B7DF60B0B0BF948C1802C7249B202A2D0000000000000000000000000000000000000000000000000000000024EC0070000000000000",
        "AAAAAA2DD455355837891A0D01000000009DBD380000000000000000000000000000000000000000000000000000002800690A00000008000000009EAA0070000000000000",
        "AAAAAA2DD4AA355837891A0D029399B7DF60B020C3148D1802C0249BFCAA23000000000000000000000000000000000000000000000000000000001E2E0070000000000000",
        "AAAAAA2DD455355837891B0D0100000000CF0A3900000000000000000000000000000000000000000000000000000028006A0A0000000800000000782C0070000000000000",
    ];

    #[test]
    fn real_frames_after_their_id1_frame() {
        let t = decode(&hex(GPS), 6).unwrap();
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("WxR-301D", "2302105653", 3303));
        assert!((t.lat.unwrap() - 2.74554).abs() < 1e-6 && (t.lon.unwrap() - 101.67988).abs() < 1e-6, "{t:?}");
        assert!((t.alt_m.unwrap() - 8228.6).abs() < 0.01);
        assert_eq!(t.extra["time_utc"], "23:58:31");
        let mut bad = hex(GPS);
        bad[20] ^= 0x10;
        assert!(!frame_ok(&bad, 6));
        // The first GPS frame has no id 1 frame before it; the second does.
        let mut w = Wxr::new(96_000.0, false);
        let got: Vec<Telemetry> = REAL.iter().filter_map(|h| w.frame(hex(h))).collect();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].serial.as_str(), got[0].frame), ("2302105653", 0x0D1A));
        assert!((2.0..4.0).contains(&got[0].lat.unwrap()) && (101.0..102.0).contains(&got[0].lon.unwrap()));
    }

    #[test]
    fn pn9_is_the_cc1101_whitening() {
        assert_eq!(pn9()[..8], [0xFF, 0x87, 0xB8, 0x59, 0xB7, 0xA1, 0xCC, 0x24]);
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let gps = hex(GPS);
        for (pn9, baud, frames) in [(false, 4800.0, [id1_of(&gps), gps.clone()]), (true, 5000.0, [to_pn9(&id1_of(&gps)), to_pn9(&gps)])] {
            let mut air: Vec<bool> = vec![false; 50];
            for f in &frames {
                air.extend(f.iter().flat_map(|&x| (0..8).rev().map(move |k| x >> k & 1 == 1)));
                air.extend([false; 100]);
            }
            let freq = crate::synth::gfsk_freq_at(&air, baud, rate, 28_000.0);
            let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, 2_000.0), rate, serde_json::Value::Null);
            assert!(got.iter().all(|t| t.model == "WxR-301D"), "no other type: {got:?}");
            assert_eq!(got.iter().map(|t| t.frame).collect::<Vec<_>>(), [3303], "pn9 {pn9}: {got:?}");
        }
    }
}
