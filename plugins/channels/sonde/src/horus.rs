//! Horus Binary v1, v2 and v3: amateur high-altitude balloon telemetry (Project Horus), 4FSK at
//! 100 baud with 270 Hz between the tones, usually near 434 MHz. Written from the documented
//! layout of horusdemodlib (LGPL-2.1-only, so no code taken; see THIRD_PARTY.md):
//!
//! - frame: the unique word "$$" (0x24 0x24), then the payload bytes, then 11 Golay (23,12)
//!   parity bits per 12 payload bits (the last group short and shifted up one), packed most
//!   significant bit first. Everything after the unique word is interleaved (bit i moves to
//!   b·i mod n, bits counted least significant first in each byte; b = 337 for v1's 43 bytes, 389
//!   for v2's 63, otherwise the first prime above ⌊n / 1.62⌋) and then scrambled (additive, 15-bit register from 0x4A80, output s0 ⊕ s1).
//! - payload v1 (22 bytes) and v2 (32 bytes), little-endian: payload ID (u8 in v1, u16 in v2),
//!   sequence u16, time h m s, latitude f32, longitude f32, altitude u16 m, speed u8 km/h,
//!   satellites u8, temperature i8 °C, battery u8 (5 V / 255), in v2 nine custom bytes, then a
//!   CRC-16/CCITT (init 0xFFFF) over the rest.
//! - payload v3: 32, 48, 64, 96 or 128 bytes: the CRC first (little-endian, over the rest), then
//!   the ASN.1 unaligned PER `Telemetry` ([`v3`]) padded with zeros. A 32-byte frame is v2 when its
//!   CRC at the end checks, else v3.
//! - modem: symbols are two bits, most significant first, tone 0 the lowest.
//!
//! Demodulator: the four tones are found with a sliding mask over an averaged spectrum, then each
//! tone's energy is summed over a one-symbol window; the symbol clock is the phase within a symbol
//! where the strongest tone peaks highest on average.
//!
//! A v1/v2 payload ID is shown as a number: the ID-to-callsign list is downloaded by the user in the
//! app, and so is the list that says what each payload's nine v2 custom bytes mean (sent on as
//! `custom_hex`). v3 sends its callsign and named values itself.

mod v3;

use crate::{Telemetry, crc16, stamp};
use num_complex::{Complex32, Complex64};
use sdr_dsp::Decimator;
use sdr_dsp::spectrum::{PowerAverager, hann};
use sdr_vocoder::fec::{golay23_decode, golay23_encode};
use std::f64::consts::TAU;

const BAUD: f64 = 100.0;
pub const SPACING: f64 = 270.0;
/// "$$" as bits, most significant first.
const UW: u16 = 0x2424;
/// Payload sizes: v1 22, v2 32, v3 32 to 128.
const SIZES: [usize; 6] = [22, 32, 48, 64, 96, 128];
/// Spectrum size for the tone search, and the symbol-clock phase bins.
const FFT: usize = 1024;
const PHASES: usize = 16;

/// Bits of a byte slice, most significant first (as sent).
fn bits_msb(bytes: &[u8]) -> impl Iterator<Item = bool> + '_ {
    bytes.iter().flat_map(|b| (0..8).rev().map(move |k| b >> k & 1 == 1))
}

fn pack_msb(bits: impl IntoIterator<Item = bool>, n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    for (i, b) in bits.into_iter().enumerate().take(n * 8) {
        out[i / 8] |= (b as u8) << (7 - i % 8);
    }
    out
}

/// Coded bytes after the unique word for a payload size: payload, then 11 parity bits per 12.
fn coded_len(plen: usize) -> usize {
    (plen * 8 + (plen * 8).div_ceil(12) * 11).div_ceil(8)
}

/// The interleaver step for `len` coded bytes.
fn step(len: usize) -> u32 {
    match len {
        43 => 337,
        63 => 389,
        _ => {
            let is_prime = |x: u32| (2..x).take_while(|d| d * d <= x).all(|d| !x.is_multiple_of(d));
            let mut b = (len as f64 * 8.0 / 1.62).floor() as u32 + 1;
            while !is_prime(b) {
                b += 1;
            }
            b
        }
    }
}

fn bit(x: &[u8], i: usize) -> u8 {
    x[i / 8] >> (i % 8) & 1
}

/// Interleaves (`back` false) or de-interleaves the bits of `x` (least significant first).
fn interleave(x: &mut [u8], step: u32, back: bool) {
    let n = x.len() * 8;
    let mut out = vec![0u8; x.len()];
    for i in 0..n {
        let j = (step as usize * i) % n;
        let (from, to) = if back { (j, i) } else { (i, j) };
        out[to / 8] |= bit(x, from) << (to % 8);
    }
    x.copy_from_slice(&out);
}

/// The additive scrambler (its own inverse).
fn scramble(x: &mut [u8]) {
    let mut s: u16 = 0x4A80;
    for i in 0..x.len() * 8 {
        let o = ((s >> 1) ^ s) & 1;
        x[i / 8] ^= (o as u8) << (i % 8);
        s = (s >> 1) | (o << 14);
    }
}

/// The 12-bit Golay data groups of a payload: (data word, bits used); the last, short group is
/// shifted up one bit, as the reference encoder does.
fn groups(n_bits: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..n_bits.div_ceil(12)).map(move |g| (g * 12, (n_bits - g * 12).min(12)))
}

/// The whole frame for a payload: unique word, payload, parity, interleaved and scrambled.
pub fn encode(payload: &[u8]) -> Vec<u8> {
    assert!(SIZES.contains(&payload.len()), "a v1, v2 or v3 payload size");
    let len = coded_len(payload.len());
    let bits: Vec<bool> = bits_msb(payload).collect();
    let mut parity = Vec::new();
    for (at, n) in groups(bits.len()) {
        let mut d = bits[at..at + n].iter().fold(0u32, |a, &b| a << 1 | b as u32);
        if n < 12 {
            d <<= 1;
        }
        let p = golay23_encode(d) & 0x7FF;
        parity.extend((0..11).rev().map(|k| p >> k & 1 == 1));
    }
    let mut body = payload.to_vec();
    body.extend(pack_msb(parity, len - payload.len()));
    interleave(&mut body, step(len), false);
    scramble(&mut body);
    let mut f = vec![0x24, 0x24];
    f.extend(body);
    f
}

/// The payload of a received frame body (the coded bytes after the unique word), Golay-corrected.
fn decode(body: &[u8], plen: usize) -> Vec<u8> {
    let mut x = body.to_vec();
    scramble(&mut x);
    interleave(&mut x, step(body.len()), true);
    let data: Vec<bool> = bits_msb(&x[..plen]).collect();
    let mut parity = bits_msb(&x[plen..]);
    let mut out = Vec::with_capacity(data.len());
    for (at, n) in groups(data.len()) {
        let mut d = data[at..at + n].iter().fold(0u32, |a, &b| a << 1 | b as u32);
        if n < 12 {
            d <<= 1;
        }
        let p = (0..11).fold(0u32, |a, _| a << 1 | parity.next().unwrap_or(false) as u32);
        let (mut c, _) = golay23_decode(d << 11 | p);
        if n < 12 {
            c >>= 1;
        }
        out.extend((0..n).rev().map(|k| c >> k & 1 == 1));
    }
    pack_msb(out, plen)
}

/// Telemetry from a v1, v2 or v3 payload whose CRC checks.
pub fn parse(p: &[u8]) -> Option<Telemetry> {
    let n = p.len();
    let version = match n {
        22 => 1,
        32 if crc16(&p[..n - 2]) == u16::from_le_bytes([p[n - 2], p[n - 1]]) => 2,
        _ if n >= 32 && crc16(&p[2..]) == u16::from_le_bytes([p[0], p[1]]) => return v3::parse(&p[2..]),
        _ => return None,
    };
    if crc16(&p[..n - 2]) != u16::from_le_bytes([p[n - 2], p[n - 1]]) {
        return None;
    }
    let (id, o) = if version == 1 { (p[0] as u16, 1) } else { (u16::from_le_bytes([p[0], p[1]]), 2) };
    let f32_at = |i: usize| f32::from_le_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]) as f64;
    let mut t = Telemetry {
        model: format!("Horus v{version}"),
        serial: id.to_string(),
        frame: u16::from_le_bytes([p[o], p[o + 1]]) as u32,
        lat: Some(f32_at(o + 5)),
        lon: Some(f32_at(o + 9)),
        alt_m: Some(u16::from_le_bytes([p[o + 13], p[o + 14]]) as f64),
        speed_ms: Some(p[o + 15] as f64 / 3.6),
        sats: Some(p[o + 16]),
        temperature_c: Some(p[o + 17] as i8 as f64),
        battery_v: Some(p[o + 18] as f64 * 5.0 / 255.0),
        custom_hex: (version == 2).then(|| p[o + 19..o + 28].iter().map(|b| format!("{b:02X}")).collect()),
        ..Default::default()
    };
    stamp(&mut t, p[o + 2] as i64 * 3600 + p[o + 3] as i64 * 60 + p[o + 4] as i64, false);
    Some(t)
}

/// The 4FSK demodulator and frame finder, fed the sonde channel's narrow-filtered IQ.
pub struct Horus {
    dec: Decimator,
    fs: f64,
    buf: Vec<Complex32>,
    psd: PowerAverager,
    avg: Vec<f32>,
    /// The four tone frequencies, Hz from the channel centre, once found.
    tones: Option<[f64; 4]>,
    phase: [f64; 4],
    /// Each tone's mixed samples over the last symbol, and their sums.
    ring: Vec<[Complex32; 4]>,
    at: usize,
    sums: [Complex64; 4],
    clock: f64,
    energy: [f32; PHASES],
    since: usize,
    bits: Vec<bool>,
    out: Vec<Complex32>,
}

impl Horus {
    pub fn new(rate: f64) -> Self {
        let factor = ((rate / 9_600.0).floor() as usize).max(1);
        let fs = rate / factor as f64;
        Self {
            dec: Decimator::new(factor),
            fs,
            buf: Vec::with_capacity(FFT),
            psd: PowerAverager::new(&hann(FFT)),
            avg: vec![0.0; FFT],
            tones: None,
            phase: [0.0; 4],
            ring: vec![[Complex32::default(); 4]; (fs / BAUD).round() as usize],
            at: 0,
            sums: [Complex64::default(); 4],
            clock: 0.0,
            energy: [0.0; PHASES],
            since: 0,
            bits: Vec::new(),
            out: Vec::new(),
        }
    }

    pub fn process(&mut self, iq: &[Complex32]) -> Vec<Telemetry> {
        let mut out = std::mem::take(&mut self.out);
        out.clear();
        self.dec.process(iq, &mut out);
        let mut got = Vec::new();
        for &x in &out {
            self.buf.push(x);
            if self.buf.len() == FFT {
                self.psd.add(&self.buf);
                self.buf.clear();
                self.find_tones();
            }
            if let Some(sym) = self.demod(x) {
                for k in [1, 0] {
                    got.extend(self.push_bit(sym >> k & 1 == 1));
                }
            }
        }
        self.out = out;
        got
    }

    /// The four tones: where a mask of four bins, [`SPACING`] apart, catches the most power.
    fn find_tones(&mut self) {
        for (a, p) in self.avg.iter_mut().zip(self.psd.take_mean()) {
            *a += 0.3 * (p - *a);
        }
        let bin = self.fs / FFT as f64;
        let near = |i: f64| {
            let i = i.round() as usize;
            self.avg[i.saturating_sub(1)..(i + 2).min(FFT)].iter().sum::<f32>()
        };
        let span = 3.0 * SPACING / bin;
        let best = (1..FFT - span.ceil() as usize - 2)
            .map(|b| (b, (0..4).map(|k| near(b as f64 + k as f64 * SPACING / bin)).sum::<f32>()))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((b, _)) = best {
            let f0 = (b as f64 - (FFT / 2) as f64) * bin;
            self.tones = Some([0, 1, 2, 3].map(|k| f0 + k as f64 * SPACING));
        }
    }

    /// One sample through the tone filters; the strongest tone's index when a symbol is due.
    fn demod(&mut self, x: Complex32) -> Option<u8> {
        let tones = self.tones?;
        let slot = &mut self.ring[self.at];
        for k in 0..4 {
            let p = x * Complex32::from_polar(1.0, -self.phase[k] as f32);
            self.phase[k] = (self.phase[k] + TAU * tones[k] / self.fs) % TAU;
            let wide = |z: Complex32| Complex64::new(z.re as f64, z.im as f64);
            self.sums[k] += wide(p) - wide(slot[k]);
            slot[k] = p;
        }
        self.at = (self.at + 1) % self.ring.len();
        let mags = self.sums.map(|s| s.norm_sqr() as f32);
        let (sym, &top) = mags.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
        self.clock = (self.clock + BAUD / self.fs).fract();
        let ph = (self.clock * PHASES as f64) as usize % PHASES;
        self.energy[ph] += 0.05 * (top - self.energy[ph]);
        self.since += 1;
        let best = (0..PHASES).max_by(|&a, &b| self.energy[a].total_cmp(&self.energy[b]))?;
        (ph == best && self.since * 2 >= self.ring.len()).then(|| {
            self.since = 0;
            sym as u8
        })
    }

    /// One bit in; a frame whose unique word starts a frame's length back is decoded.
    fn push_bit(&mut self, b: bool) -> Option<Telemetry> {
        self.bits.push(b);
        // Keeps the longest frame (128-byte v3: 1992 bits).
        if self.bits.len() > 6_000 {
            self.bits.drain(..self.bits.len() - 2_100);
        }
        let n = self.bits.len();
        SIZES.iter().find_map(|&plen| {
            let len = coded_len(plen);
            let start = n.checked_sub(16 + len * 8)?;
            let uw = self.bits[start..start + 16].iter().fold(0u16, |a, &b| a << 1 | b as u16);
            let inv = match (uw ^ UW).count_ones() {
                0 | 1 => false,
                15 | 16 => true,
                _ => return None,
            };
            let body = pack_msb(self.bits[start + 16..].iter().map(|&b| b ^ inv), len);
            parse(&decode(&body, plen))
        })
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// A v1 (`id` < 256, no `custom`) or v2 (with nine `custom` bytes) payload with its CRC.
    #[allow(clippy::too_many_arguments)]
    pub fn payload(id: u16, seq: u16, time: [u8; 3], lat: f32, lon: f32, alt: u16, speed_kmh: u8, sats: u8, temp: i8, batt: u8, custom: Option<[u8; 9]>) -> Vec<u8> {
        let mut p = match custom {
            Some(_) => id.to_le_bytes().to_vec(),
            None => vec![id as u8],
        };
        p.extend(seq.to_le_bytes());
        p.extend(time);
        p.extend(lat.to_le_bytes());
        p.extend(lon.to_le_bytes());
        p.extend(alt.to_le_bytes());
        p.extend([speed_kmh, sats, temp as u8, batt]);
        if let Some(c) = custom {
            p.extend(c);
        }
        let crc = crc16(&p);
        p.extend(crc.to_le_bytes());
        p
    }

    /// The tone track (Hz around 0) of a frame, at `rate`.
    pub fn freq_track(frame: &[u8], rate: f64) -> Vec<f32> {
        let bits: Vec<bool> = bits_msb(frame).collect();
        let syms: Vec<f64> = bits.chunks(2).map(|c| ((c[0] as u8) << 1 | c[1] as u8) as f64).collect();
        let sps = rate / BAUD;
        (0..(syms.len() as f64 * sps) as usize).map(|i| ((syms[(i as f64 / sps) as usize] - 1.5) * SPACING) as f32).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::testutil;
    use serde_json::Value;

    fn v1() -> Vec<u8> {
        payload(42, 1234, [12, 34, 56], -34.95, 138.52, 25_123, 36, 9, -40, 204, None)
    }

    fn v2() -> Vec<u8> {
        payload(1023, 77, [1, 2, 3], 55.67, 12.56, 31_000, 72, 11, -55, 128, Some([1, 2, 3, 4, 5, 6, 7, 8, 9]))
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn crc_matches_the_published_example() {
        let mut p = vec![0x01, 0x12, 0, 0, 0, 0x23];
        p.extend([0; 12]);
        p.extend([0x1C, 0x9A, 0x95, 0x45]);
        assert!(parse(&p).is_some());
        p[11] = 1;
        assert!(parse(&p).is_none());
    }

    /// Frames from the reference encoder (horus_l2 with interleaver and scrambler) for payload
    /// bytes (37i + 11) mod 256 and (53i + 7) mod 256.
    #[test]
    fn layer_two_matches_the_reference_encoder() {
        let p1: Vec<u8> = (0..22).map(|i| (i * 37 + 11) as u8).collect();
        let p2: Vec<u8> = (0..32).map(|i| (i * 53 + 7) as u8).collect();
        assert_eq!(encode(&p1), hex("2424A5C8E5A3215D4079593EADB110A8CB96145F322B43FE4EE3EF9352EE20C1D5F8C7D1C2B8486FA03229709B"));
        assert_eq!(
            encode(&p2),
            hex("242409CF4A8B6876EAD5D5359DE0BC97BB14C1EE584F0E1B291D0410F9C3B0DD7FDE50B33464D241BEFEE036C083E79F8AAC8BE8395AFD7B5C6251A64DFEF508EA")
        );
        for p in [p1, p2] {
            let mut f = encode(&p);
            // Three bit errors in one codeword's data, spread by the interleaver.
            for k in [20, 21, 22] {
                f[k] ^= 0x10;
            }
            assert_eq!(decode(&f[2..], p.len()), p);
        }
    }

    /// All three versions back to back, at two sample rates, and with the tones upside down (a
    /// receiver on the other sideband).
    #[test]
    fn every_version_over_the_air() {
        for (rate, sign) in [(96_000.0, 1.0), (48_000.0, 1.0), (240_000.0, -1.0)] {
            every_version_at(rate, sign);
        }
    }

    fn every_version_at(rate: f64, sign: f32) {
        let mut track = Vec::new();
        let v3 = v3::tests::published();
        for p in [v1(), v2(), v3] {
            // A few idle symbols, then the frame.
            track.extend(freq_track(&[0x1B; 8], rate));
            track.extend(freq_track(&encode(&p), rate));
        }
        track.extend(freq_track(&[0x1B; 20], rate));
        track.iter_mut().for_each(|f| *f *= sign);
        let got: Vec<Telemetry> = testutil::run(&testutil::iq(&track, rate, 1_300.0), rate, Value::Null)
            .into_iter()
            .filter(|t| t.model.starts_with("Horus"))
            .collect();
        assert_eq!(got.len(), 3, "rate {rate} sign {sign}: {got:?}");
        assert_eq!((got[2].model.as_str(), got[2].serial.as_str()), ("Horus v3", "4FSKTEST-V3"));
        let (a, b) = (&got[0], &got[1]);
        assert_eq!((a.model.as_str(), a.serial.as_str(), a.frame), ("Horus v1", "42", 1234));
        assert!((a.lat.unwrap() + 34.95).abs() < 1e-4 && (a.lon.unwrap() - 138.52).abs() < 1e-4, "{a:?}");
        assert_eq!((a.alt_m, a.sats, a.temperature_c), (Some(25_123.0), Some(9), Some(-40.0)));
        assert!((a.speed_ms.unwrap() - 10.0).abs() < 1e-9 && (a.battery_v.unwrap() - 4.0).abs() < 1e-9, "{a:?}");
        assert_eq!((b.model.as_str(), b.serial.as_str(), b.frame, b.alt_m), ("Horus v2", "1023", 77, Some(31_000.0)));
        assert_eq!((&a.extra["time_utc"], &b.extra["time_utc"]), (&"12:34:56".into(), &"01:02:03".into()));
    }

    #[test]
    fn corrupted_crc_is_rejected() {
        let mut p = v1();
        p[5] ^= 0x01;
        assert!(parse(&p).is_none());
        // Past what Golay corrects: four bit errors in the first codeword's data.
        let mut f = encode(&v2());
        let mut body = f[2..].to_vec();
        scramble(&mut body);
        interleave(&mut body, 389, true);
        body[0] ^= 0xF0;
        interleave(&mut body, 389, false);
        scramble(&mut body);
        f.truncate(2);
        f.extend(body);
        assert!(parse(&decode(&f[2..], 32)).is_none());
    }

    /// horusdemodlib's frame sizes for v3 (its `horus_l2_get_num_tx_data_bytes` and interleaver
    /// rule): coded bytes after the unique word and the interleaver step.
    #[test]
    fn v3_frame_sizes() {
        let got: Vec<(usize, u32)> = SIZES.iter().map(|&p| (coded_len(p), step(coded_len(p)))).collect();
        assert_eq!(got, [(43, 337), (63, 389), (92, 457), (124, 613), (184, 911), (247, 1223)]);
    }

    /// The published v3 packet (48 bytes, CRC first) in its own frame and padded to 64 bytes; a
    /// wrong CRC is rejected, and a 32-byte v3 payload is told apart from v2 by where its CRC is.
    #[test]
    fn v3_frames() {
        let p = v3::tests::published();
        let mut padded = p[2..].to_vec();
        padded.resize(62, 0);
        let mut p64 = crc16(&padded).to_le_bytes().to_vec();
        p64.extend(padded);
        for p in [p, p64] {
            let mut f = encode(&p);
            f[30] ^= 0x41;
            let t = parse(&decode(&f[2..], p.len())).expect("v3 decodes");
            assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("Horus v3", "4FSKTEST-V3", 42));
            let mut bad = p.clone();
            bad[0] ^= 1;
            assert!(parse(&bad).is_none());
        }
        let short = [0x00u8, 0x05, 0x64, 0x23, 0x8c, 0x5d, 0x70, 0x00, 0x70, 0x00, 0x02, 0x25, 0x51, 0x01, 0x12, 0xa8, 0x80];
        let mut p32 = short.to_vec();
        p32.resize(30, 0);
        let mut p = crc16(&p32).to_le_bytes().to_vec();
        p.extend(p32);
        assert_eq!(parse(&p).map(|t| t.serial), Some("N0CALL".into()));
        assert_eq!(parse(&v2()).map(|t| t.model), Some("Horus v2".into()));
    }

    /// The v2 custom bytes are passed on: a published ITSWINDY frame (horusdemodlib's
    /// `horusbinaryv3/tests/ITSWINDY.json`).
    #[test]
    fn v2_custom_bytes() {
        let t = parse(&hex("B87A0E00031201FFE10AC25FB10A4364000005214BF3FF00000000000000F617")).expect("decodes");
        assert_eq!((t.serial.as_str(), t.frame, t.alt_m, t.sats, t.temperature_c), ("31416", 14, Some(100.0), Some(5), Some(33.0)));
        assert_eq!(t.custom_hex.as_deref(), Some("F3FF00000000000000"));
        assert!(parse(&v1()).unwrap().custom_hex.is_none());
    }
}
