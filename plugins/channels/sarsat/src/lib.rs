//! COSPAS-SARSAT 406 MHz distress beacons (ELT, EPIRB, PLB): first generation here, second
//! generation (406.050 MHz spread spectrum) in [`sgb`].
//!
//! A burst is 160 ms of unmodulated carrier, then 112 or 144 bits at 400 bit/s, biphase-L with the
//! phase at ±1.1 rad: 15 bit-sync ones, 9 frame-sync bits (self-test or normal), the message.
//! The carrier is found with an FFT of 85-110 ms blocks; each bit is read by comparing the phase of its
//! two halves, which leaves a small frequency error harmless. Written from the public C/S T.001
//! specification and checked against dec406 (MIT, © Fabrice Morel) `src/dec406_v1g.c`, whose test
//! frames are used in the tests. Emits `sarsat` events: [`message::Beacon`], position rounded to
//! about 1 km, only for messages whose BCH-1 check passes.

pub mod message;
pub mod sgb;

use num_complex::{Complex32, Complex64};
use rustfft::{Fft, FftPlanner};
use sdr_core::{Error, PluginEvent, Result};
use sdr_plugin_api::{
    ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin, round_1km,
};
use serde_json::Value;
use std::f64::consts::TAU;
use std::sync::Arc;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(SarsatPlugin);
}

pub const BIT_RATE: f64 = 400.0;
pub const CARRIER_S: f64 = 0.16;
/// Phase deviation of the biphase-L modulation (rad).
pub const DEVIATION: f64 = 1.1;
/// Carrier detection: peak FFT bin over the mean bin power.
const DETECT: f32 = 25.0;

struct SarsatPlugin;

impl RxChannelPlugin for SarsatPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        // Around 406.031 MHz: every first-generation channel (406.022-406.040 MHz) and the
        // second-generation burst (406.050 MHz, about ±40 kHz) at four samples a chip.
        ChannelDescriptor {
            id: "sarsat",
            name: "406 MHz distress beacons (COSPAS-SARSAT)",
            min_sample_rate: 4.0 * sgb::CHIP_RATE,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let mut ch = Sarsat::new(input_rate);
        ch.set_settings(settings)?;
        Ok(Box::new(ch))
    }
}

pub struct Sarsat {
    rate: f64,
    /// FFT block length (about 85 ms).
    n: usize,
    fft: Arc<dyn Fft<f32>>,
    buf: Vec<Complex32>,
    /// Blocks before this index were searched for a carrier.
    scanned: usize,
    /// Start of the block where a carrier was found, and its frequency (Hz).
    hit: Option<(usize, f64)>,
    /// Each FFT bin's power, averaged over about a second.
    bg: Vec<f32>,
    sgb: sgb::Receiver,
}

impl Sarsat {
    pub fn new(rate: f64) -> Self {
        let n = ((rate * 0.085) as usize).next_power_of_two();
        Self {
            rate,
            n,
            fft: FftPlanner::new().plan_fft_forward(n),
            buf: Vec::new(),
            scanned: 0,
            bg: vec![0.0; n],
            hit: None,
            sgb: sgb::Receiver::new(rate),
        }
    }

    /// Frequency of a new carrier in the block starting at `s`, if any.
    fn carrier(&mut self, s: usize) -> Option<f64> {
        let mut x = self.buf[s..s + self.n].to_vec();
        self.fft.process(&mut x);
        let p: Vec<f32> = x.iter().map(|c| c.norm_sqr()).collect();
        let mean = p.iter().sum::<f32>() / p.len() as f32;
        // Against each bin's recent level, so steady carriers (a radio's own DC spike) never trigger.
        let score = |k: usize| p[k] / (self.bg[k] + mean);
        let k = (0..self.n).max_by(|&a, &b| score(a).total_cmp(&score(b)))?;
        let found = score(k) > DETECT;
        for (b, &q) in self.bg.iter_mut().zip(&p) {
            *b += (q - *b) * 0.1;
        }
        let k = if k > self.n / 2 {
            k as f64 - self.n as f64
        } else {
            k as f64
        };
        found.then_some(k * self.rate / self.n as f64)
    }

    pub fn process(&mut self, iq: &[Complex32]) -> Vec<message::Beacon> {
        self.buf.extend_from_slice(iq);
        let mut found = self.sgb.process(iq);
        loop {
            if let Some((start, f)) = self.hit {
                // The carrier may have begun up to a block earlier; the message ends within 0.52 s of it.
                let from = start.saturating_sub(self.n);
                let to = start + self.n + ((CARRIER_S + 0.4) * self.rate) as usize;
                if self.buf.len() < to {
                    break;
                }
                self.hit = None;
                self.scanned = start + self.n;
                if let Some((bits, end)) = demod(&self.buf[from..to], self.rate, f) {
                    found.push(bits);
                    self.scanned = self.scanned.max(from + end);
                }
            } else {
                if self.scanned + self.n > self.buf.len() {
                    break;
                }
                let s = self.scanned;
                self.hit = self.carrier(s).map(|f| (s, f));
                self.scanned += self.n;
            }
        }
        // Keep one block before what is still needed.
        let keep = self
            .hit
            .map_or(self.scanned, |h| h.0)
            .saturating_sub(self.n);
        self.buf.drain(..keep);
        self.scanned -= keep;
        if let Some(h) = &mut self.hit {
            h.0 -= keep;
        }
        found
    }
}

/// Finds the bit and frame sync in `w` (carrier at `f` Hz) and reads the message. Returns it and
/// the sample index where it ends. Both phase conventions are tried (a real recording reads with
/// the second, or its I and Q are swapped); the BCH-1 check decides.
fn demod(w: &[Complex32], rate: f64, f: f64) -> Option<(message::Beacon, usize)> {
    // Prefix sums of the signal mixed to 0 Hz: any half-bit sum is one subtraction.
    let mut p = vec![Complex64::default(); w.len() + 1];
    for (k, z) in w.iter().enumerate() {
        p[k + 1] = p[k]
            + Complex64::new(z.re as f64, z.im as f64) * Complex64::cis(-TAU * f * k as f64 / rate);
    }
    let h0 = rate / (2.0 * BIT_RATE);
    // Bit `i` of a message starting at `t` with half-bit length `h`: positive for 1 (phase +1.1 rad
    // then -1.1 rad).
    let soft = |t: f64, i: usize, h: f64| {
        let a = t + i as f64 * 2.0 * h;
        let sum = |a: f64| p[(a + h).round() as usize] - p[a.round() as usize];
        -(sum(a + h) * sum(a).conj()).im
    };
    // Room for the longest message at the slowest bit rate tried below.
    let last = w.len() as f64 - message::LONG_BITS as f64 * 2.0 * h0 * 1.013 - h0;
    let pattern = |sync: u16, i: usize| {
        if i < 15 || sync >> (23 - i) & 1 == 1 {
            1.0
        } else {
            -1.0
        }
    };
    for sign in [1.0, -1.0] {
        let mut best = (0.0, 0.0);
        let mut t = h0 / 2.0;
        while t <= last {
            for sync in [message::FRAME_SYNC_NORMAL, message::FRAME_SYNC_SELF_TEST] {
                let score: f64 = (0..24)
                    .map(|i| sign * soft(t, i, h0) * pattern(sync, i))
                    .sum();
                if score > best.0 {
                    best = (score, t);
                }
            }
            t += (h0 / 8.0).max(1.0);
        }
        if best.0 <= 0.0 {
            continue;
        }
        // T.001 allows the bit rate 1 % off: over 144 bits that is more than a bit, so fit the rate
        // (and the start) that makes the bits clearest.
        let (mut t, mut h, mut clear) = (best.1, h0, 0.0);
        for r in -12..=12 {
            for dt in -2..=2 {
                let (t1, h1) = (best.1 + dt as f64 * h0 / 8.0, h0 * (1.0 + r as f64 * 1e-3));
                let c: f64 = (0..message::LONG_BITS).map(|i| soft(t1, i, h1).abs()).sum();
                if c > clear {
                    (t, h, clear) = (t1, h1, c);
                }
            }
        }
        let mut bits: Vec<u8> = (0..message::LONG_BITS)
            .map(|i| (sign * soft(t, i, h) > 0.0) as u8)
            .collect();
        if bits[24] == 0 {
            bits.truncate(message::SHORT_BITS);
        }
        // With up to 3 bits corrected, one block of noise in 20 passes BCH-1: the 15-bit bit sync
        // must hold too.
        let sync_ok = (message::get(&bits, 1, 15) ^ 0x7FFF).count_ones() <= 2;
        if let Some(b) = message::parse(&bits).filter(|b| b.bch1_ok && sync_ok) {
            return Some((b, (t + bits.len() as f64 * 2.0 * h) as usize));
        }
    }
    None
}

impl RxChannel for Sarsat {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        for mut b in Sarsat::process(self, iq) {
            b.lat = b.lat.map(round_1km);
            b.lon = b.lon.map(round_1km);
            out.events.push(PluginEvent {
                source: 0,
                kind: "sarsat".into(),
                payload: serde_json::to_value(&b).unwrap_or_default(),
            });
        }
    }

    fn settings(&self) -> Value {
        Value::Null
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        match settings {
            Value::Null => Ok(()),
            Value::Object(m) if m.is_empty() => Ok(()),
            _ => Err(Error::InvalidArgument("sarsat has no settings".into())),
        }
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// Phase (rad) of one burst at `rate`: the carrier, then each bit as +1.1 / -1.1 rad halves (1)
    /// or -1.1 / +1.1 (0).
    pub fn phase(bits: &[u8], rate: f64) -> Vec<f64> {
        let n = ((CARRIER_S + bits.len() as f64 / BIT_RATE) * rate) as usize;
        (0..n)
            .map(|k| {
                let t = k as f64 / rate - CARRIER_S;
                if t < 0.0 {
                    return 0.0;
                }
                let half = (t * BIT_RATE * 2.0) as usize;
                let one = bits[half / 2] == 1;
                if one == half.is_multiple_of(2) {
                    DEVIATION
                } else {
                    -DEVIATION
                }
            })
            .collect()
    }

    /// The same burst as an instantaneous frequency track (Hz), for the demo radio.
    pub fn freq(bits: &[u8], rate: f64) -> Vec<f32> {
        let ph = phase(bits, rate);
        (0..ph.len())
            .map(|k| ((ph[k] - if k > 0 { ph[k - 1] } else { 0.0 }) * rate / TAU) as f32)
            .collect()
    }

    /// A self-test message: standard location PLB (serial) from Denmark (MID 219), with a position.
    pub fn self_test_plb(lat: f64, lon: f64) -> Vec<u8> {
        let mut b = vec![0u8; message::LONG_BITS];
        let mut put = |first: usize, len: usize, v: u64| {
            for i in 0..len {
                b[first - 1 + i] = (v >> (len - 1 - i) & 1) as u8;
            }
        };
        put(1, 15, 0x7FFF);
        put(16, 9, message::FRAME_SYNC_SELF_TEST as u64);
        put(25, 2, 0b10); // long message, location protocol
        put(27, 10, 219);
        put(37, 4, 0b0111);
        put(41, 24, 245 << 14 | 1234); // type approval number, serial
        // PDF-1: quarter degrees (rounded down); PDF-2: the rest as offset minutes and 4 s steps.
        let (q_lat, q_lon) = ((lat.abs() * 4.0) as u64, (lon.abs() * 4.0) as u64);
        put(65, 1, (lat < 0.0) as u64);
        put(66, 9, q_lat);
        put(75, 1, (lon < 0.0) as u64);
        put(76, 10, q_lon);
        put(107, 6, 0b110111); // fixed 1101, internal GNSS, 121.5 MHz homing
        let off = |v: f64, q: u64| {
            let s = ((v.abs() - q as f64 / 4.0) * 3600.0).round() as u64;
            (s / 60, s % 60 / 4)
        };
        let ((lat_m, lat_s), (lon_m, lon_s)) = (off(lat, q_lat), off(lon, q_lon));
        // Offsets point away from the equator / meridian: positive for N and E.
        put(113, 1, (lat >= 0.0) as u64);
        put(114, 5, lat_m);
        put(119, 4, lat_s);
        put(123, 1, (lon >= 0.0) as u64);
        put(124, 5, lon_m);
        put(129, 4, lon_s);
        message::add_bch(&mut b);
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One burst with silence around it, a carrier offset and noise; returns the events.
    fn run(bits: &[u8], rate: f64, cfo: f64, conj: bool) -> Vec<PluginEvent> {
        let ph = synth::phase(bits, rate);
        let mut x = 12345u32;
        let mut noise = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * 0.6
        };
        let lead = (0.437 * rate) as usize;
        let iq: Vec<Complex32> = (0..lead + ph.len() + rate as usize)
            .map(|k| {
                let s = k.checked_sub(lead).and_then(|i| ph.get(i)).map_or(
                    Complex32::default(),
                    |&p| {
                        let c = Complex64::cis(p + TAU * cfo * k as f64 / rate);
                        Complex32::new(c.re as f32, c.im as f32)
                    },
                );
                let s = if conj { s.conj() } else { s };
                s + Complex32::new(noise(), noise())
            })
            .collect();
        let mut ch = SarsatPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(4_321) {
            ch.process(c, &mut out);
        }
        out.events
    }

    #[test]
    fn self_test_burst_end_to_end() {
        let bits = synth::self_test_plb(55.6761, 12.5683);
        for (rate, cfo, conj) in [(48_000.0, 7_300.0, false), (62_500.0, -11_000.0, true)] {
            let ev = run(&bits, rate, cfo, conj);
            assert_eq!(ev.len(), 1, "{rate} {cfo}: {ev:?}");
            let p = &ev[0].payload;
            assert_eq!(
                (
                    p["self_test"].as_bool(),
                    p["country"].as_u64(),
                    p["bch2_ok"].as_bool()
                ),
                (Some(true), Some(219), Some(true)),
                "{p}"
            );
            assert_eq!(p["protocol"], "standard location PLB (serial)");
            assert_eq!(p["hex_id"].as_str().unwrap().len(), 15);
            assert_eq!(
                (p["lat"].as_f64(), p["lon"].as_f64()),
                (Some(55.68), Some(12.57)),
                "{p}"
            );
        }
    }

    #[test]
    fn short_message_and_silence() {
        let mut bits = synth::self_test_plb(10.0, 20.0);
        bits[24] = 0; // short message: PDF-1 only
        bits.truncate(message::SHORT_BITS);
        message::add_bch(&mut bits);
        let ev = run(&bits, 48_000.0, 0.0, false);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(
            (
                ev[0].payload["long"].as_bool(),
                ev[0].payload["lat"].as_f64()
            ),
            (Some(false), Some(10.0))
        );
        assert!(run(&[], 48_000.0, 0.0, false).is_empty());
    }

    /// A second-generation burst with `flips` bits inverted, 700 Hz off 406.050 MHz, with noise.
    fn run_sgb(bits: &[u8], self_test: bool, flips: &[usize], rate: f64) -> Vec<PluginEvent> {
        let mut bits = bits.to_vec();
        for &i in flips {
            bits[i] ^= 1;
        }
        let burst = sgb::synth::burst(&bits, self_test, rate);
        let mut x = 777u32;
        let mut noise = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * 1.5
        };
        let lead = (0.6 * rate) as usize;
        let f = sgb::OFFSET_HZ + 700.0;
        let iq: Vec<Complex32> = (0..lead + burst.len() + lead)
            .map(|k| {
                let s = k.checked_sub(lead).and_then(|i| burst.get(i)).map_or(Complex32::default(), |&z| {
                    z * Complex32::from_polar(1.0, (TAU * f * k as f64 / rate) as f32 + 0.4)
                });
                s + Complex32::new(noise(), noise())
            })
            .collect();
        let mut ch = SarsatPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(8_192) {
            ch.process(c, &mut out);
        }
        out.events
    }

    #[test]
    fn second_generation_burst_end_to_end() {
        let bits = sgb::synth::message(219, 230, 573, 2, 55.6761, 12.5683);
        // Four channel errors are corrected; at 2.048 MS/s the receiver decimates by itself.
        for (rate, self_test) in [(250_000.0, true), (160_000.0, true), (2_048_000.0, false)] {
            let ev = run_sgb(&bits, self_test, &[3, 90, 141, 222], rate);
            assert_eq!(ev.len(), 1, "{rate}: {ev:?}");
            let p = &ev[0].payload;
            assert_eq!((p["protocol"].as_str(), p["country"].as_u64(), p["self_test"].as_bool()), (Some("second-generation PLB"), Some(219), Some(self_test)), "{p}");
            assert_eq!((p["lat"].as_f64(), p["lon"].as_f64()), (Some(55.68), Some(12.57)), "{p}");
            assert_eq!(p["hex_id"].as_str().map(str::len), Some(23));
        }
        // Seven errors are too many: nothing is shown.
        assert!(run_sgb(&bits, false, &[3, 30, 90, 141, 180, 222, 240], 160_000.0).is_empty());
    }

    /// A 16-bit stereo IQ WAV at any rate, run as the app would: shifted by RUSTSDR_SARSAT_SHIFT_HZ
    /// (channel centre minus the recording's centre, default 0) and decimated to about 48 kS/s.
    /// Silence is added around it, as some recordings hold a single burst. SarsatSDR's samples are
    /// centred on 406.050 MHz: the band's 406.031 MHz is a shift of -19000.
    /// `RUSTSDR_SARSAT_EXPECT=text`: some message line must contain that text (testdata/golden.sh).
    #[test]
    #[ignore]
    fn real_recording() {
        let path = std::env::var("RUSTSDR_SARSAT_WAV").expect("RUSTSDR_SARSAT_WAV");
        let shift: f64 =
            std::env::var("RUSTSDR_SARSAT_SHIFT_HZ").map_or(0.0, |s| s.parse().unwrap());
        let wav = std::fs::read(path).unwrap();
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        let mut iq: Vec<Complex32> = wav[data..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| {
                Complex32::new(
                    i16::from_le_bytes([c[0], c[1]]) as f32,
                    i16::from_le_bytes([c[2], c[3]]) as f32,
                ) / 32768.0
            })
            .collect();
        let pad = vec![Complex32::default(); rate as usize];
        iq = [&pad[..], &iq, &pad].concat();
        sdr_dsp::Nco::new(shift, rate).mix(&mut iq);
        let mut dec = sdr_dsp::Decimator::new(((rate / 48_000.0) as usize).max(1));
        let mut ch = Sarsat::new(rate / dec.factor() as f64);
        let mut got = Vec::new();
        for c in iq.chunks(65_536) {
            let mut out = Vec::new();
            dec.process(c, &mut out);
            got.extend(ch.process(&out));
        }
        let lines: Vec<String> = got
            .iter()
            .map(|b| {
                format!(
                    "{} {} MID {} {} self-test {} BCH-2 {:?} {:?} {:?}",
                    b.message_hex,
                    b.hex_id,
                    b.country,
                    b.protocol,
                    b.self_test,
                    b.bch2_ok,
                    b.lat,
                    b.lon
                )
            })
            .collect();
        for l in &lines {
            println!("{l}");
        }
        println!("{} messages", got.len());
        assert!(!got.is_empty());
        if let Ok(want) = std::env::var("RUSTSDR_SARSAT_EXPECT") {
            assert!(lines.iter().any(|l| l.contains(&want)), "no message with {want}");
        }
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&SarsatPlugin);
    }
}
