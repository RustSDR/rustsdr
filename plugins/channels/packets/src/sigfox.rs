//! Sigfox uplink, zone RC1 (868.034–868.226 MHz): 100 bit/s D-BPSK bursts about 100 Hz wide,
//! anywhere in the 192 kHz band, each message sent as up to three copies on different frequencies.
//!
//! Frame (public Sigfox radio specification): preamble 19 bits 1010…, frame type 13 bits (container
//! size and copy number), then container + CRC-16 under the copy's convolution code. Container: LI
//! (2 bits), BF (1, asks for a downlink), REP (1), sequence number (12), device ID (32, bytes in
//! reverse order), payload, MAC. The MAC needs the device's secret key: shown, never checked.
//! Payloads are never decrypted. See docs/specs/sigfox.md.
//!
//! Receiver: a spectrogram finds narrow carriers; when one ends, its samples (kept in a ring of the
//! last few seconds) are mixed down, summed to 20 samples a symbol, the fine frequency taken from
//! the squared signal, and the bits from differential products of neighbouring symbols.

use crate::hex;
use rustfft::{Fft, FftPlanner};
use sdr_core::{Complex32, PluginEvent};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};
use std::f64::consts::TAU;
use std::sync::Arc;

/// The 192 kHz band with room for the decimator's skirts.
pub const MIN_RATE: f64 = 250e3;
pub const BAUD: f64 = 100.0;
const PREAMBLE: usize = 19;
const FT_BITS: usize = 13;
/// Half the watched span around the channel centre.
const SPAN_HZ: f64 = 98e3;
/// Spectrogram frames averaged; a carrier is a peak this many times the median bin.
const AVG: usize = 8;
const THRESHOLD: f32 = 3.1;
/// Peaks this close belong to one track.
const TRACK_HZ: f64 = 350.0;
/// A track gone this long has ended; seen for at least `MIN_S`, at most `MAX_S`, it is a burst.
const GAP_S: f64 = 0.15;
const MIN_S: f64 = 0.3;
const MAX_S: f64 = 2.6;
/// IQ kept for cutting out bursts (the longest frame is 2.08 s).
const RING_S: f64 = 3.5;
const SPS: usize = 20;
/// Copies of a message come within seconds of each other.
const REPEAT_S: f64 = 20.0;

/// (frame type, container bytes, copy 1–3, control frame).
pub const FRAME_TYPES: [(u16, usize, u8, bool); 18] = [
    (0x006B, 8, 1, false),
    (0x06E0, 8, 2, false),
    (0x0034, 8, 3, false),
    (0x008D, 9, 1, false),
    (0x00D2, 9, 2, false),
    (0x0302, 9, 3, false),
    (0x035F, 12, 1, false),
    (0x0598, 12, 2, false),
    (0x05A3, 12, 3, false),
    (0x0611, 16, 1, false),
    (0x06BF, 16, 2, false),
    (0x072C, 16, 3, false),
    (0x094C, 20, 1, false),
    (0x0971, 20, 2, false),
    (0x0997, 20, 3, false),
    (0x0F67, 16, 1, true),
    (0x0FC9, 16, 2, true),
    (0x11BE, 16, 3, true),
];

/// The table entry within one bit error of `ft`, when only one is that close.
fn frame_type(ft: u16) -> Option<(u16, usize, u8, bool)> {
    let d = |e: &(u16, usize, u8, bool)| ((e.0 ^ ft) & 0x1FFF).count_ones();
    let best = FRAME_TYPES.iter().min_by_key(|e| d(e))?;
    (d(best) <= 1 && FRAME_TYPES.iter().filter(|e| d(e) == d(best)).count() == 1).then_some(*best)
}

/// Payload bytes for a container size and length indicator, and the bit of a one-bit message.
fn payload_len(container: usize, li: u8) -> Option<(usize, Option<bool>)> {
    match (container, li) {
        (8, 0) => Some((0, None)),
        (8, 2 | 3) => Some((0, Some(li == 3))),
        (9, 0) => Some((1, None)),
        (12, 0..=2) => Some((4 - li as usize, None)),
        (16, _) => Some((8 - li as usize, None)),
        (20, _) => Some((12 - li as usize, None)),
        _ => None,
    }
}

/// CRC-16 x^16 + x^12 + x^5 + 1 over the container, start 0, inverted.
pub fn crc16(container: &[u8]) -> u16 {
    !sdr_dsp::crc::crc16(container, 0x1021, 0)
}

/// The convolution code of copy 2 (1 + X + X²) or 3 (1 + X²), one output bit per input bit, or its
/// inverse (`decode`); copy 1 is sent as is.
fn conv(bits: &mut [bool], copy: u8, decode: bool) {
    let (mut p1, mut p2) = (false, false);
    for b in bits.iter_mut().filter(|_| copy > 1) {
        let out = *b ^ (copy == 2 && p1) ^ p2;
        (p1, p2) = (if decode { out } else { *b }, p1);
        *b = out;
    }
}

/// One frame's content.
#[derive(Debug, Clone, PartialEq)]
pub struct Uplink {
    pub frame_type: u16,
    pub copy: u8,
    pub control: bool,
    pub downlink: bool,
    pub seq: u16,
    pub id: u32,
    pub payload: Vec<u8>,
    pub bit: Option<bool>,
    pub mac: Vec<u8>,
}

/// Reads a frame from the bits after its preamble; `None` unless the CRC and the LI fit.
pub fn parse(bits: &[bool]) -> Option<Uplink> {
    let ft = bits.get(..FT_BITS)?.iter().fold(0u16, |a, &b| a << 1 | b as u16);
    let (frame_type, container, copy, control) = frame_type(ft)?;
    let mut d = bits.get(FT_BITS..FT_BITS + 8 * container + 16)?.to_vec();
    conv(&mut d, copy, true);
    let c = crate::bytes_msb(&d);
    if crc16(&c[..container]) != u16::from_be_bytes([c[container], c[container + 1]]) {
        return None;
    }
    let (n, bit) = payload_len(container, c[0] >> 6)?;
    Some(Uplink {
        frame_type,
        copy,
        control,
        downlink: c[0] & 0x20 != 0,
        seq: u16::from_be_bytes([c[0] & 0x0F, c[1]]),
        id: u32::from_le_bytes([c[2], c[3], c[4], c[5]]),
        payload: c[6..6 + n].to_vec(),
        bit,
        mac: c[6 + n..container].to_vec(),
    })
}

struct Track {
    f: f64,
    peak: f32,
    first: u64,
    last: u64,
}

pub struct Rx {
    rate: f64,
    n: usize,
    hop: usize,
    fft: Arc<dyn Fft<f32>>,
    win: Vec<f32>,
    /// FFT index of each watched bin, lowest frequency first, and the frequency of bin 0.
    bins: Vec<usize>,
    lo_hz: f64,
    bin_hz: f64,
    hist: Vec<Vec<f32>>,
    frames: usize,
    ring: Vec<Complex32>,
    total: u64,
    tracks: Vec<Track>,
    /// (device, sequence number, sample) of the messages reported lately.
    recent: Vec<(u32, u16, u64)>,
    buf: Vec<Complex32>,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        let n = (rate / BAUD).ceil().max(2.0) as usize;
        let n = n.next_power_of_two();
        let bin_hz = rate / n as f64;
        let half = (SPAN_HZ.min(0.45 * rate) / bin_hz) as isize;
        Self {
            rate,
            n,
            hop: n / 2,
            fft: FftPlanner::new().plan_fft_forward(n),
            win: (0..n).map(|i| (0.5 - 0.5 * (TAU * (i as f64 + 0.5) / n as f64).cos()) as f32).collect(),
            bins: (-half..=half).map(|k| k.rem_euclid(n as isize) as usize).collect(),
            lo_hz: -half as f64 * bin_hz,
            bin_hz,
            hist: vec![vec![0.0; 2 * half as usize + 1]; AVG],
            frames: 0,
            ring: vec![Complex32::default(); (RING_S * rate) as usize],
            total: 0,
            tracks: Vec::new(),
            recent: Vec::new(),
            buf: vec![Complex32::default(); n],
        }
    }

    fn at(&self, s: u64) -> Complex32 {
        self.ring[(s % self.ring.len() as u64) as usize]
    }

    /// One spectrogram frame over the last `n` samples: peaks feed the tracks, ended tracks are read.
    fn frame(&mut self, out: &mut ChannelOutput) {
        let base = self.total - self.n as u64;
        for i in 0..self.n {
            self.buf[i] = self.at(base + i as u64) * self.win[i];
        }
        self.fft.process(&mut self.buf);
        let h = &mut self.hist[self.frames % AVG];
        for (j, &k) in self.bins.iter().enumerate() {
            h[j] = self.buf[k].norm_sqr();
        }
        self.frames += 1;
        if self.frames < AVG {
            return;
        }
        // Summed afresh each frame: a running sum keeps a strong burst's rounding error after it ends.
        let e: Vec<f32> = (0..self.bins.len()).map(|j| self.hist.iter().map(|h| h[j]).sum()).collect();
        let mut sorted = e.clone();
        let mid = sorted.len() / 2;
        let thr = THRESHOLD * sorted.select_nth_unstable_by(mid, f32::total_cmp).1.max(1e-30);
        let mut peaks: Vec<usize> = (1..e.len().saturating_sub(1)).filter(|&j| e[j] > thr && e[j] >= e[j - 1] && e[j] >= e[j + 1]).collect();
        // Strongest first, so a strong burst's skirts (30 dB down, within 5 kHz) join its track.
        peaks.sort_by(|&a, &b| e[b].total_cmp(&e[a]));
        for j in peaks {
            let (a, b, c) = (e[j - 1].max(1e-30).ln(), e[j].ln(), e[j + 1].max(1e-30).ln());
            let den = a - 2.0 * b + c;
            let d = if den < -1e-9 { (0.5 * (a - c) / den).clamp(-1.0, 1.0) } else { 0.0 };
            let f = self.lo_hz + (j as f64 + d as f64) * self.bin_hz;
            let near = |t: &&mut Track| (t.f - f).abs() <= TRACK_HZ || ((t.f - f).abs() <= 5e3 && e[j] * 1e3 < t.peak);
            match self.tracks.iter_mut().find(near) {
                Some(t) => {
                    if e[j] > t.peak {
                        (t.f, t.peak) = (f, e[j]);
                    }
                    t.last = self.total;
                }
                None => self.tracks.push(Track { f, peak: e[j], first: self.total, last: self.total }),
            }
        }
        let (gap, rate, total) = ((GAP_S * self.rate) as u64, self.rate, self.total);
        let (mut ended, open): (Vec<Track>, Vec<Track>) = std::mem::take(&mut self.tracks).into_iter().partition(|t| total - t.last > gap);
        self.tracks = open;
        ended.sort_by(|a, b| b.peak.total_cmp(&a.peak));
        for t in ended {
            let secs = (t.last - t.first) as f64 / rate;
            if (MIN_S..=MAX_S).contains(&secs) {
                self.burst(&t, out);
            }
        }
    }

    /// Cuts out a track's samples, from before it was first seen to a little after its end, and reads them.
    fn burst(&mut self, t: &Track, out: &mut ChannelOutput) {
        let pad = (0.06 * self.rate) as u64 + (self.n + AVG * self.hop) as u64;
        let oldest = self.total.saturating_sub(self.ring.len() as u64);
        let s0 = t.first.saturating_sub(pad).max(oldest);
        let s1 = (t.last + (0.06 * self.rate) as u64).min(self.total);
        let seg: Vec<Complex32> = (s0..s1).map(|s| self.at(s)).collect();
        let Some((u, df, level)) = demod(&seg, t.f, self.rate) else { return };
        // A tone of power P peaks at AVG·P·(n/2)² in the Hann-windowed sum; a decode much louder than
        // its track's peak is a stronger burst nearby leaking through the skirts of the summing filter.
        if level * (AVG * self.n * self.n / 4) as f32 > 30.0 * t.peak {
            return;
        }
        let now = self.total;
        let window = (REPEAT_S * self.rate) as u64;
        self.recent.retain(|r| now - r.2 < window);
        if self.recent.iter().any(|r| r.0 == u.id && r.1 == u.seq) {
            return;
        }
        self.recent.push((u.id, u.seq, now));
        out.events.push(PluginEvent { source: 0, kind: "sigfox".into(), payload: event(&u, t.f + df, level) });
    }
}

/// The event for one message.
fn event(u: &Uplink, freq_hz: f64, level: f32) -> Value {
    let mut p = json!({
        "protocol": "Sigfox",
        "id": format!("{:08X}", u.id),
        "crc_ok": true,
        "seq": u.seq,
        "frame_type": format!("0x{:03X}", u.frame_type),
        "copy": u.copy,
        "payload": hex(&u.payload),
        "mac": hex(&u.mac),
        "downlink_request": u.downlink,
        "freq_hz": freq_hz.round(),
        "rssi_db": (100.0 * level.max(1e-12).log10() as f64).round() / 10.0,
    });
    let what = match u.bit {
        Some(b) => {
            p["bit"] = json!(b);
            format!("bit {}", b as u8)
        }
        None if u.payload.is_empty() => "no payload".into(),
        None => format!("{} bytes {}", u.payload.len(), hex(&u.payload)),
    };
    let mut summary = format!("seq {} · {what} · MAC {} (not checked)", u.seq, hex(&u.mac));
    if u.control {
        p["control"] = json!(true);
        summary = format!("control · {summary}");
    }
    if u.downlink {
        summary.push_str(" · asks for a downlink");
    }
    p["summary"] = json!(summary);
    p
}

/// Demodulates one burst near `f0` Hz: the frame, the fine frequency offset and the mean power.
fn demod(seg: &[Complex32], f0: f64, rate: f64) -> Option<(Uplink, f64, f32)> {
    // Mix down and sum to 20 samples a symbol.
    let step = rate / (BAUD * SPS as f64);
    let mut y = vec![Complex32::default(); (seg.len() as f64 / step) as usize];
    let mut cnt = vec![0u32; y.len()];
    for (i, &x) in seg.iter().enumerate() {
        let k = (i as f64 / step) as usize;
        if k < y.len() {
            y[k] += x * sdr_dsp::cis(-TAU * f0 * i as f64 / rate);
            cnt[k] += 1;
        }
    }
    y.iter_mut().zip(&cnt).for_each(|(v, &c)| *v /= c.max(1) as f32);
    if y.len() < SPS * (PREAMBLE + FT_BITS + 80) {
        return None;
    }
    // Fine frequency: BPSK squared is a line at twice the carrier.
    let r1 = BAUD * SPS as f64;
    let nf = (4 * y.len()).next_power_of_two();
    let mut z = vec![Complex32::default(); nf];
    for (k, v) in y.iter().enumerate() {
        z[k] = v * v * (0.5 - 0.5 * (TAU * (k as f64 + 0.5) / y.len() as f64).cos()) as f32;
    }
    FftPlanner::new().plan_fft_forward(nf).process(&mut z);
    let df = r1 / nf as f64;
    let kmax = (2.0 * TRACK_HZ / df) as isize;
    let mag = |k: isize| z[k.rem_euclid(nf as isize) as usize].norm_sqr().max(1e-30).ln();
    let kb = (-kmax..=kmax).max_by(|&a, &b| mag(a).total_cmp(&mag(b)))?;
    let den = mag(kb - 1) - 2.0 * mag(kb) + mag(kb + 1);
    let d = if den < -1e-9 { (0.5 * (mag(kb - 1) - mag(kb + 1)) / den).clamp(-1.0, 1.0) } else { 0.0 };
    let fine = (kb as f64 + d as f64) * df / 2.0;
    for (k, v) in y.iter_mut().enumerate() {
        *v *= sdr_dsp::cis(-TAU * fine * k as f64 / r1);
    }
    // Symbol timing: the alignment with the most energy per symbol.
    let sym = |p: usize| -> Vec<Complex32> { y[p..].as_chunks::<SPS>().0.iter().map(|c| c.iter().sum::<Complex32>() / SPS as f32).collect() };
    let energy = |p: usize| sym(p).iter().map(|s| s.norm_sqr()).sum::<f32>();
    let s = sym((0..SPS).max_by(|&a, &b| energy(a).total_cmp(&energy(b)))?);
    // Differential products, turned back by the local drift (the squared products' mean turn over 31 symbols).
    let dp: Vec<Complex32> = s.windows(2).map(|w| w[1] * w[0].conj()).collect();
    let d2: Vec<Complex32> = dp.iter().map(|v| v * v / (v.norm() + 1e-30)).collect();
    let bits: Vec<bool> = (0..dp.len())
        .map(|i| {
            let w: Complex32 = d2[i.saturating_sub(15)..(i + 16).min(d2.len())].iter().sum();
            (dp[i] * sdr_dsp::cis(-0.5 * w.arg() as f64)).re > 0.0
        })
        .collect();
    // Every start that fits the preamble, both polarities: the frame type and the CRC decide.
    for inv in [false, true] {
        let b: Vec<bool> = bits.iter().map(|&x| x ^ inv).collect();
        for st in 0..b.len().saturating_sub(PREAMBLE + FT_BITS) {
            let ok = (0..PREAMBLE).filter(|&j| b[st + j] == (j % 2 == 0)).count();
            if ok < PREAMBLE - 2 {
                continue;
            }
            if let Some(u) = parse(&b[st + PREAMBLE..]) {
                let end = (st + PREAMBLE + FT_BITS + 8 * FRAME_TYPES.iter().find(|e| e.0 == u.frame_type)?.1 + 16).min(s.len());
                let level = s[st..end].iter().map(|v| v.norm_sqr()).sum::<f32>() / (end - st) as f32;
                return Some((u, fine, level));
            }
        }
    }
    None
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let len = self.ring.len() as u64;
        for &x in iq {
            self.ring[(self.total % len) as usize] = if x.is_finite() { x } else { Complex32::default() };
            self.total += 1;
            if self.total.is_multiple_of(self.hop as u64) && self.total >= self.n as u64 {
                self.frame(out);
            }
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

    /// One copy's bits: preamble, frame type, coded container and CRC. `mac` fills the container
    /// after the payload (made up: the real one needs the device key); `payload` 0–12 bytes.
    pub fn frame(id: u32, seq: u16, payload: &[u8], copy: u8, mac: &[u8]) -> Vec<bool> {
        let (container, li) = [8, 9, 12, 16, 20]
            .into_iter()
            .flat_map(|c| (0..4).map(move |li| (c, li)))
            .find(|&(c, li)| payload_len(c, li) == Some((payload.len(), None)))
            .expect("0 to 12 payload bytes");
        let mut c = vec![li << 6 | (seq >> 8) as u8 & 0x0F, seq as u8];
        c.extend(id.to_le_bytes());
        c.extend(payload);
        c.extend((0..container - c.len()).map(|k| mac.get(k).copied().unwrap_or(0x5A ^ k as u8)));
        c.extend(crc16(&c).to_be_bytes());
        let ft = FRAME_TYPES.iter().find(|e| e.1 == container && e.2 == copy && !e.3).expect("copy 1 to 3").0;
        let mut body: Vec<bool> = c.iter().flat_map(|&b| (0..8).rev().map(move |i| b >> i & 1 == 1)).collect();
        conv(&mut body, copy, false);
        let mut bits: Vec<bool> = (0..PREAMBLE).map(|j| j % 2 == 0).collect();
        bits.extend((0..FT_BITS).rev().map(|i| ft >> i & 1 == 1));
        bits.extend(body);
        bits
    }

    /// D-BPSK at 100 bit/s, `offset` Hz from the centre, amplitude 1: a reference symbol, then the
    /// phase inverted for each 0 bit, with the inversions eased over a tenth of a symbol.
    pub fn iq(bits: &[bool], rate: f64, offset: f64) -> Vec<Complex32> {
        let mut s = vec![1.0f32];
        for &b in bits {
            let last = *s.last().unwrap();
            s.push(if b { last } else { -last });
        }
        let sps = rate / BAUD;
        (0..(s.len() as f64 * sps) as usize)
            .map(|i| {
                let pos = i as f64 / sps;
                let (k, fr) = (pos as usize, pos.fract());
                let a = if k > 0 && fr < 0.1 {
                    let q = (0.5 - 0.5 * (std::f64::consts::PI * fr / 0.1).cos()) as f32;
                    s[k - 1] * (1.0 - q) + s[k] * q
                } else {
                    s[k]
                };
                sdr_dsp::cis(TAU * offset * i as f64 / rate) * a
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    #[test]
    fn frame_layer_round_trip() {
        for (payload, copy) in [(&[][..], 1), (&[0x42][..], 2), (&[1, 2, 3, 4][..], 3), (&[9; 7][..], 2), (&[0xAB; 12][..], 1)] {
            let b = frame(0x0012_ABCD, 0x123, payload, copy, &[0xC0, 0xDE]);
            let u = parse(&b[PREAMBLE..]).expect("parses");
            assert_eq!((u.id, u.seq, u.copy, &u.payload[..]), (0x0012_ABCD, 0x123, copy, payload));
            assert_eq!(&u.mac[..2], [0xC0, 0xDE]);
            assert_eq!(u.mac.len(), FRAME_TYPES.iter().find(|e| e.0 == u.frame_type).unwrap().1 - 6 - payload.len());
            // A wrong bit fails the CRC.
            let mut bad = b.clone();
            bad[PREAMBLE + FT_BITS + 20] ^= true;
            assert!(parse(&bad[PREAMBLE..]).is_none());
        }
        // The device ID's bytes go out in reverse order.
        let b = frame(0x0102_0304, 0, &[], 1, &[]);
        assert_eq!(crate::bytes_msb(&b[PREAMBLE + FT_BITS..])[2..6], [4, 3, 2, 1]);
    }

    #[test]
    fn frame_type_survives_one_bit_error() {
        for e in FRAME_TYPES {
            for i in 0..13 {
                assert_eq!(frame_type(e.0 ^ 1 << i).map(|f| f.0), Some(e.0));
            }
        }
    }

    /// Three copies on different frequencies, 16 dB over the noise in 100 Hz and -18 dB over the
    /// whole band, read as one message.
    #[test]
    fn three_copies_in_noise_give_one_message() {
        let rate = MIN_RATE;
        let mut sig = Vec::new();
        for (copy, off) in [(1, -61_234.0), (2, 12_345.6), (3, 87_000.0)] {
            sig.extend(iq(&frame(0x002B_EEF1, 1234, &[0xDE, 0xAD, 0xBE, 0xEF], copy, &[]), rate, off).iter().map(|v| v * 0.05));
            sig.extend(std::iter::repeat_n(Complex32::default(), (0.5 * rate) as usize));
        }
        let x = crate::phy::synth::noisy(&sig, (0.5 * rate) as usize, 0.5, 9);
        let mut rx = Rx::new(rate);
        let mut out = ChannelOutput::default();
        for c in x.chunks(4096) {
            rx.process(c, &mut out);
        }
        rx.process(&vec![Complex32::default(); rate as usize], &mut out);
        assert_eq!(out.events.len(), 1, "{:?}", out.events);
        let p = &out.events[0].payload;
        assert_eq!(p["id"], "002BEEF1");
        assert_eq!(p["seq"], 1234);
        assert_eq!(p["payload"], "DEADBEEF");
        assert_eq!(p["copy"], 1);
        assert!((p["freq_hz"].as_f64().unwrap() + 61_234.0).abs() < 5.0, "{p}");
        assert_eq!(p["summary"], format!("seq 1234 · 4 bytes DEADBEEF · MAC {} (not checked)", p["mac"].as_str().unwrap()));
    }
}
