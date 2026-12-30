//! Wi-Fi beacons from IQ: IEEE 802.11 DSSS (clause 16, "802.11b") at 1 Mbit/s, the rate access
//! points send their beacons at on 2.4 GHz while 11b rates are on. OFDM (11a/g/n/ac/ax) is not
//! received.
//!
//! PHY: 11 Mchip/s, each bit spread by the 11-chip Barker code; DBPSK (1 = phase turned by π, 0 =
//! unchanged); every bit scrambled by the self-synchronising x^7 + x^4 + 1 scrambler. Long PLCP
//! preamble: SYNC 128 scrambled ones, SFD 0xF3A0 (LSB first); header SIGNAL (0x0A = 1 Mbit/s),
//! SERVICE, LENGTH (µs), CRC-16 (x^16 + x^12 + x^5 + 1, preset ones, inverted, sent x^15 first)
//! over the three fields in transmit order. PSDU: the MAC frame, bytes LSB first, FCS CRC-32.
//!
//! Receiver: the IQ resampled to 22 MS/s (2 samples a chip), chip sums correlated with the Barker
//! code; the symbol phase is the one of 22 whose correlation stands out, then followed in half samples by early/late
//! comparison; bits from differential products turned back by the carrier offset (the squared
//! products' mean turn). Short preambles and the 2, 5.5 and 11 Mbit/s rates are not read.
//!
//! Beacons give SSID, channel (DS parameter set) and signal level; the BSSID becomes "access point
//! #N", numbered per session like the other packet decoders' addresses (`Labels`).

use crate::{Labels, bytes_lsb};
use sdr_core::{Complex32, PluginEvent};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};

/// Below one sample a chip the chips are lost.
pub const MIN_RATE: f64 = 11e6;
/// The receiver's rate: 2 samples a chip, 22 a symbol.
const RATE: f64 = 22e6;
const SPS: u64 = 22;
pub const BARKER: [f32; 11] = [1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0];
/// The last 8 SYNC ones and the SFD 0xF3A0 sent LSB first, descrambled, newest bit lowest.
const SFD: u32 = 0xFF_05CF;
/// A symbol phase whose correlation power is this many times the median of all 22 starts a lock.
const LOCK: f32 = 4.0;
/// Symbols after the lock without an SFD: not a long preamble.
const SYNC_MAX: usize = 300;
/// Longest PSDU read (bytes).
const MAX_BYTES: usize = 2400;

/// CRC-16 of the PLCP header's 32 bits (SIGNAL, SERVICE, LENGTH, each LSB first).
pub fn header_crc(bits: &[bool]) -> u16 {
    !sdr_dsp::crc::crc16_bits(bits.iter().copied(), 0x1021, 0xFFFF)
}

/// The MAC frame's FCS (CRC-32, as Ethernet).
pub fn fcs(mpdu: &[u8]) -> u32 {
    !sdr_dsp::crc::crc32_lsb(mpdu, 0xEDB8_8320, !0)
}

fn lsb_value(bits: &[bool]) -> usize {
    bits.iter().rev().fold(0, |a, &b| a << 1 | b as usize)
}

enum State {
    Hunt,
    /// Symbols since the lock and the descrambled bits (newest lowest).
    Sync(usize, u32),
    Header(Vec<bool>),
    /// PSDU bits wanted and read.
    Psdu(usize, Vec<bool>),
}

pub struct Rx {
    /// Input samples per 22 MS/s sample, the position between the last two inputs, the last input.
    step: f64,
    frac: f64,
    last: Complex32,
    n: u64,
    /// The last 64 samples, chip sums and correlations (index n % 64).
    raw: [Complex32; 64],
    chips: [Complex32; 64],
    corr: [Complex32; 64],
    /// Per symbol phase: the mean correlation power.
    acc: [f32; SPS as usize],
    /// Symbols the means have had since they were cleared: too few say nothing.
    hunted: u32,
    state: State,
    /// The next symbol's time in half samples; early, on-time and late power means.
    at: u64,
    eol: [f32; 3],
    /// The previous symbol, the mean squared differential product (twice the carrier turn), the
    /// scrambler's last 7 received bits and the frame's summed symbol power.
    prev: Complex32,
    turn: Complex32,
    scr: u8,
    power: (f32, u32),
    labels: Labels,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        let z = Complex32::default();
        Self {
            step: rate / RATE,
            frac: 0.0,
            last: z,
            n: 0,
            raw: [z; 64],
            chips: [z; 64],
            corr: [z; 64],
            acc: [0.0; SPS as usize],
            hunted: 0,
            state: State::Hunt,
            at: 0,
            eol: [0.0; 3],
            prev: z,
            turn: z,
            scr: 0,
            power: (0.0, 0),
            labels: Labels::default(),
        }
    }

    /// The correlation at half-sample time `h` (between two samples: their mean), for a timing
    /// finer than half a chip.
    fn c(&self, h: u64) -> Complex32 {
        let at = |n: u64| self.corr[(n % 64) as usize];
        if h.is_multiple_of(2) { at(h / 2) } else { (at(h / 2) + at(h / 2 + 1)) * 0.5 }
    }

    /// One sample at 22 MS/s.
    fn sample(&mut self, y: Complex32, out: &mut ChannelOutput) {
        let n = self.n;
        let i = (n % 64) as usize;
        self.raw[i] = y;
        self.chips[i] = y + self.raw[(i + 63) % 64];
        // The symbol whose last chip ends here.
        let c: Complex32 = (0..11).map(|k| self.chips[(i + 64 - 2 * (10 - k)) % 64] * BARKER[k]).sum();
        self.corr[i] = c;
        self.n += 1;
        if let State::Hunt = self.state {
            let a = &mut self.acc[(n % SPS) as usize];
            *a += (c.norm_sqr() - *a) / 16.0;
            if n % SPS == SPS - 1 {
                self.hunted += 1;
                // Against the median: the peak and its neighbours stay out of the noise estimate.
                let mut sorted = self.acc;
                let median = *sorted.select_nth_unstable_by(SPS as usize / 2, f32::total_cmp).1;
                let (m, &best) = self.acc.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
                if self.hunted >= 16 && median > 0.0 && best > LOCK * median {
                    self.at = 2 * (n + 1 + m as u64);
                    self.eol = [0.0; 3];
                    (self.prev, self.turn, self.scr, self.power) = (Complex32::default(), Complex32::default(), 0, (0.0, 0));
                    self.state = State::Sync(0, 0);
                }
            }
        } else if n == self.at / 2 + 1 {
            // Read one sample late, for the late neighbour.
            self.symbol(out);
        }
    }

    fn symbol(&mut self, out: &mut ChannelOutput) {
        let t = self.at;
        let s = self.c(t);
        for k in 0..3 {
            self.eol[k] += (self.c(t + k as u64 - 1).norm_sqr() - self.eol[k]) / 8.0;
        }
        // Early/late: move half a sample towards the stronger side.
        self.at = t + 2 * SPS;
        if self.eol[2] > self.eol[1] {
            self.at += 1;
            self.eol = [self.eol[1], self.eol[2], self.eol[2]];
        } else if self.eol[0] > self.eol[1] {
            self.at -= 1;
            self.eol = [self.eol[0], self.eol[0], self.eol[1]];
        }
        let d = s * self.prev.conj();
        self.prev = s;
        self.turn += (d * d / (d.norm() + 1e-30) - self.turn) / 16.0;
        let bit = (d * sdr_dsp::cis(-0.5 * self.turn.arg() as f64)).re < 0.0;
        let data = bit ^ (self.scr >> 3 & 1 == 1) ^ (self.scr >> 6 & 1 == 1);
        self.scr = (self.scr << 1 | bit as u8) & 0x7F;
        self.power = (self.power.0 + s.norm_sqr(), self.power.1 + 1);
        match &mut self.state {
            State::Sync(k, reg) => {
                *reg = (*reg << 1 | data as u32) & 0xFF_FFFF;
                *k += 1;
                if *reg == SFD {
                    self.power = (0.0, 0);
                    self.state = State::Header(Vec::new());
                } else if *k > SYNC_MAX {
                    self.unlock();
                }
            }
            State::Header(b) => {
                b.push(data);
                if b.len() == 48 {
                    let crc = b[32..].iter().fold(0u16, |a, &x| a << 1 | x as u16);
                    let (signal, len_us) = (lsb_value(&b[..8]), lsb_value(&b[16..32]));
                    // shortcut: only 1 Mbit/s PSDUs (beacons); 2, 5.5 and 11 Mbit/s frames are skipped.
                    if crc != header_crc(&b[..32]) || signal != 0x0A || !(8 * 28..=8 * MAX_BYTES).contains(&len_us) {
                        self.unlock();
                    } else {
                        self.state = State::Psdu(len_us / 8 * 8, Vec::new());
                    }
                }
            }
            State::Psdu(need, b) => {
                b.push(data);
                if b.len() == *need {
                    let mpdu = bytes_lsb(b);
                    let rssi = 10.0 * (self.power.0 / self.power.1.max(1) as f32 / (SPS * SPS) as f32).max(1e-12).log10();
                    if let Some(p) = beacon(&mpdu, rssi, &mut self.labels) {
                        out.events.push(PluginEvent { source: 0, kind: "wifi_beacon".into(), payload: p });
                    }
                    self.unlock();
                }
            }
            State::Hunt => {}
        }
    }

    fn unlock(&mut self) {
        self.acc = [0.0; SPS as usize];
        self.hunted = 0;
        self.state = State::Hunt;
    }
}

/// The event for a beacon frame (FCS checked), or `None` for other frames.
fn beacon(mpdu: &[u8], rssi_db: f32, labels: &mut Labels) -> Option<Value> {
    let (frame, tail) = mpdu.split_last_chunk::<4>()?;
    // Management frame, subtype 8 (beacon); fixed fields after the 24-byte header: timestamp,
    // interval, capability.
    if fcs(frame) != u32::from_le_bytes(*tail) || frame.len() < 36 || frame[0] & 0xFC != 0x80 {
        return None;
    }
    let (mut ssid, mut channel) = (None, None);
    let mut ie = &frame[36..];
    while let [tag, len, rest @ ..] = ie {
        let Some((body, next)) = rest.split_at_checked(*len as usize) else { break };
        match tag {
            0 => ssid = Some(body),
            3 if body.len() == 1 => channel = Some(body[0]),
            _ => {}
        }
        ie = next;
    }
    let name = match ssid {
        Some(s) if !s.iter().all(|&b| b == 0) => String::from_utf8_lossy(s).into_owned(),
        _ => "(hidden)".into(),
    };
    let ap = format!("access point #{}", labels.number(&frame[16..22]));
    let rssi = (rssi_db as f64 * 10.0).round() / 10.0;
    let mut p = json!({
        "protocol": "Wi-Fi",
        "id": format!("{name} · {ap}"),
        "crc_ok": true,
        "ssid": name,
        "bssid": ap,
        "interval_tu": u16::from_le_bytes([frame[32], frame[33]]),
        "rssi_db": rssi,
    });
    let mut summary = format!("beacon \"{name}\"");
    if let Some(c) = channel {
        p["channel"] = json!(c);
        summary.push_str(&format!(" · channel {c}"));
    }
    p["summary"] = json!(format!("{summary} · {rssi} dB"));
    Some(p)
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        // Linear interpolation to 22 MS/s.
        for &x in iq {
            let x = if x.is_finite() { x } else { Complex32::default() };
            while self.frac < 1.0 {
                let y = self.last + (x - self.last) * self.frac as f32;
                self.sample(y, out);
                self.frac += self.step;
            }
            self.frac -= 1.0;
            self.last = x;
        }
    }

    fn settings(&self) -> Value {
        crate::no_settings()
    }

    fn set_settings(&mut self, v: Value) -> sdr_core::Result<()> {
        crate::check_settings(&v)
    }
}

/// Transmitter side, for tests and the demo radio (nothing is sent on air).
pub mod synth {
    use super::*;

    /// A beacon MPDU with its FCS: broadcast, from `bssid`, with the SSID and DS parameter set.
    pub fn beacon(bssid: [u8; 6], ssid: &str, channel: u8) -> Vec<u8> {
        let mut f = vec![0x80, 0x00, 0x00, 0x00];
        f.extend([0xFF; 6]);
        f.extend(bssid);
        f.extend(bssid);
        f.extend([0x10, 0x00]);
        f.extend([0; 8]);
        f.extend([0x64, 0x00, 0x01, 0x04]);
        f.extend([0, ssid.len() as u8]);
        f.extend(ssid.as_bytes());
        f.extend([1, 4, 0x82, 0x84, 0x8B, 0x96, 3, 1, channel]);
        f.extend(fcs(&f).to_le_bytes());
        f
    }

    /// The PPDU's bits before scrambling: SYNC, SFD, header (1 Mbit/s) and PSDU, each LSB first.
    pub fn ppdu_bits(mpdu: &[u8]) -> Vec<bool> {
        let lsb = |v: usize, n: usize| (0..n).map(move |i| v >> i & 1 == 1);
        let mut b: Vec<bool> = vec![true; 128];
        b.extend(lsb(0xF3A0, 16));
        let start = b.len();
        b.extend(lsb(0x0A, 8).chain(lsb(0, 8)).chain(lsb(8 * mpdu.len(), 16)));
        let crc = header_crc(&b[start..]);
        b.extend((0..16).rev().map(|i| crc >> i & 1 == 1));
        b.extend(mpdu.iter().flat_map(|&x| lsb(x as usize, 8)));
        b
    }

    /// Scrambled, DBPSK, Barker-spread chips with raised-cosine pulses (roll-off 1, as a
    /// transmitter's filter leaves them) sampled at `rate`, `offset` Hz from the centre, amplitude 1.
    pub fn iq(bits: &[bool], rate: f64, offset: f64) -> Vec<Complex32> {
        use std::f64::consts::PI;
        let mut scr = 0b1101100u8;
        let mut phase = 1.0;
        let chips: Vec<f64> = bits
            .iter()
            .flat_map(|&d| {
                let s = d ^ (scr >> 3 & 1 == 1) ^ (scr >> 6 & 1 == 1);
                scr = (scr << 1 | s as u8) & 0x7F;
                if s {
                    phase = -phase;
                }
                BARKER.map(|c| phase * c as f64)
            })
            .collect();
        // Raised cosine, roll-off 1: sinc(x) cos(πx) / (1 − 4x²), 0.5 at x = ±½; 3 chips each side.
        let rc = |x: f64| {
            if (x.abs() - 0.5).abs() < 1e-9 {
                0.5
            } else {
                let s = if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) };
                s * (PI * x).cos() / (1.0 - 4.0 * x * x)
            }
        };
        let n = (chips.len() as f64 / 11e6 * rate) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / rate * 11e6;
                let k0 = (t - 3.0).ceil().max(0.0) as usize;
                let k1 = ((t + 3.0).floor() as usize).min(chips.len() - 1);
                let v: f64 = (k0..=k1).map(|k| chips[k] * rc(t - k as f64)).sum();
                sdr_dsp::cis(std::f64::consts::TAU * offset * i as f64 / rate) * v as f32
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    /// The example in the DSSS PHY clause: SIGNAL 0x0A, SERVICE 0, LENGTH 192 µs gives CRC
    /// 0101 1011 0101 0111.
    #[test]
    fn header_crc_check_value() {
        let bits: Vec<bool> = "01010000000000000000001100000000".chars().map(|c| c == '1').collect();
        assert_eq!(header_crc(&bits), 0b0101_1011_0101_0111);
    }

    /// A beacon with noise and a carrier offset, at the HackRF's 20 MS/s and the demo's 15.36 MS/s.
    #[test]
    fn beacon_round_trip_with_noise() {
        let mpdu = synth::beacon([0x02, 0x11, 0x22, 0x33, 0x44, 0x55], "RustSDR test", 6);
        for (rate, off) in [(20e6, 45e3), (15.36e6, -70e3)] {
            let sig = iq(&ppdu_bits(&mpdu), rate, off);
            let x = crate::phy::synth::noisy(&sig, 20_000, 1.2, 5);
            let mut rx = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks(8192) {
                rx.process(c, &mut out);
            }
            assert_eq!(out.events.len(), 1, "{rate}: {:?}", out.events);
            let p = &out.events[0].payload;
            assert_eq!(p["summary"], format!("beacon \"RustSDR test\" · channel 6 · {} dB", p["rssi_db"]), "{p}");
            assert_eq!(p["id"], "RustSDR test · access point #1");
            assert!(p["rssi_db"].as_f64().unwrap().abs() < 3.0, "{p}");
        }
    }
}
