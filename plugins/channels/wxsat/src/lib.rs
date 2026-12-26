//! Weather-satellite pictures. `apt`: NOAA APT (FM, 2400 Hz AM subcarrier, 2 lines/s).
//! `lrpt`: Meteor-M LRPT (72 ksym/s QPSK or OQPSK, CCSDS coding, NRZ-M or not, MSU-MR JPEG-like
//! segments). `lrpt80`: the 80 ksym/s interleaved mode of Meteor-M N2-3 and N2-4. The L-band
//! links need a dish and a fast radio: `hrpt` NOAA HRPT (665.4 kbit/s split-phase on PM, from
//! 2 MS/s), `ahrpt` MetOp AHRPT (2.33 Msym/s QPSK, CCSDS, from 4.7 MS/s), `hrit` GOES HRIT
//! (927 ksym/s BPSK, CCSDS, xRIT files, from 1.9 MS/s).
//!
//! Events:
//! - `wxsat_line` `{ mode, line, width, channel, pixels_b64 }`: one 8-bit grey row. APT sends
//!   the full 2080-word line (sync A, space, image A, telemetry A, then the same for B) with
//!   `channel: "AB"`; LRPT sends 1568-px rows per MSU-MR channel with `channel` = the APID
//!   ("64".."69"), eight rows at a time when a strip completes, `line` counted from the first
//!   strip of any channel so the channels line up, and `time` (Unix seconds, when the row was
//!   scanned) from the satellites that send the day; HRPT and AHRPT send 2048-px AVHRR rows with
//!   `channel` "1".."5".
//! - `wxsat_file` `{ mode, name, file_type, size, width, height, pixels_b64 }`: an xRIT file (HRIT);
//!   the picture fields only for 8-bit images.
//! - `wxsat_soft` `{ mode, data_b64 }`: LRPT only, while `soft_out` is set: the demodulator's
//!   soft symbols as signed bytes, I and Q in turn (an `.s` file for SatDump), about 64 KiB at a time.
//! - `wxsat_status` `{ mode, locked, snr_db, lines, stage, frames_ok, frames_bad, rs_errors,
//!   packets, scid, vcid, files, last_file }` about once a second.

mod apt;
mod avhrr;
mod hrpt;
mod rice;
mod xrit;
/// NOAA APT transmitter side, for tests and the demo radio.
pub use apt::synth as apt_synth;
pub use apt::{Apt, Line as AptLine, WORD_RATE as APT_WORD_RATE};
/// CCSDS coding; the cubesat decoder reuses the Reed-Solomon (255,223) code and the randomiser.
pub mod fec;
mod jpeg;
mod lrpt;

use base64::Engine;
use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(WxsatPlugin);
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// "apt", "lrpt", "lrpt80", "hrpt", "ahrpt" or "hrit".
    pub mode: String,
    pub lrpt_symbol_rate: u32,
    /// Offset QPSK (Meteor-M N2-3, N2-4); false for plain QPSK.
    pub lrpt_oqpsk: bool,
    /// LRPT: send the soft symbols out (`wxsat_soft`) to be saved.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub soft_out: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: "apt".into(),
            lrpt_symbol_rate: 72_000,
            lrpt_oqpsk: true,
            soft_out: false,
        }
    }
}

struct WxsatPlugin;

impl RxChannelPlugin for WxsatPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "wxsat",
            name: "Weather satellite (NOAA APT and HRPT, Meteor LRPT, MetOp AHRPT, GOES HRIT)",
            min_sample_rate: 250_000.0,
        }
    }

    /// The L-band modes need the radio's whole rate; APT and LRPT decimate for themselves.
    fn max_sample_rate(&self) -> Option<f64> {
        Some(10e6)
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Wxsat::new(s, input_rate)?))
    }
}

enum Decoder {
    Apt(Box<apt::Apt>),
    Lrpt(Box<lrpt::Lrpt>),
    Hrpt(Box<hrpt::Hrpt>),
}

/// Soft-symbol bytes per `wxsat_soft` event.
const SOFT_CHUNK: usize = 65_536;

/// The lowest input rate of each L-band mode: about two samples per symbol (HRPT: the
/// Manchester subcarrier and its data sidebands, mostly).
fn min_rate(mode: &str) -> f64 {
    match mode {
        "hrpt" => 2.0e6,
        "ahrpt" => 4.7e6,
        "hrit" => 1.9e6,
        _ => 0.0,
    }
}

struct Wxsat {
    settings: Settings,
    rate: f64,
    dec: Decoder,
    lines: u64,
    since_status: f64,
    was_locked: bool,
    apt_lines: Vec<apt::Line>,
    rows: Vec<lrpt::Row>,
    files: u64,
    last_file: String,
}

impl Wxsat {
    fn new(settings: Settings, rate: f64) -> Result<Self> {
        if rate < min_rate(&settings.mode) * 0.999 {
            return Err(Error::InvalidArgument(format!(
                "{} needs at least {:.1} MS/s; the radio gives {:.2}",
                settings.mode.to_uppercase(),
                min_rate(&settings.mode) / 1e6,
                rate / 1e6
            )));
        }
        let dec = match settings.mode.as_str() {
            "apt" => Decoder::Apt(Box::new(apt::Apt::new(rate))),
            "lrpt" if (10_000..=200_000).contains(&settings.lrpt_symbol_rate) => {
                Decoder::Lrpt(Box::new(lrpt::Lrpt::new(
                    rate,
                    settings.lrpt_symbol_rate as f64,
                    settings.lrpt_oqpsk,
                    false,
                )))
            }
            "lrpt80" => Decoder::Lrpt(Box::new(lrpt::Lrpt::new(
                rate,
                80_000.0,
                settings.lrpt_oqpsk,
                true,
            ))),
            "hrpt" => Decoder::Hrpt(Box::new(hrpt::Hrpt::new(rate))),
            "ahrpt" => Decoder::Lrpt(Box::new(lrpt::Lrpt::metop(rate))),
            "hrit" => Decoder::Lrpt(Box::new(lrpt::Lrpt::goes(rate))),
            _ => {
                return Err(Error::InvalidArgument(format!(
                    "bad wxsat settings {settings:?}"
                )));
            }
        };
        let mut w = Self {
            settings,
            rate,
            dec,
            lines: 0,
            since_status: 0.0,
            was_locked: false,
            apt_lines: Vec::new(),
            rows: Vec::new(),
            files: 0,
            last_file: String::new(),
        };
        w.apply_soft_out();
        Ok(w)
    }

    /// Meteor LRPT only: the L-band links are too fast to save this way.
    fn apply_soft_out(&mut self) {
        if let Decoder::Lrpt(l) = &mut self.dec {
            let on = self.settings.soft_out && matches!(self.settings.mode.as_str(), "lrpt" | "lrpt80");
            if on != l.soft_out.is_some() {
                l.soft_out = on.then(Vec::new);
            }
        }
    }

    fn line_event(&self, line: u64, channel: &str, pixels: &[u8]) -> PluginEvent {
        line_event(&self.settings.mode, line, channel, pixels)
    }
}

/// A `wxsat_line` event: picture line `line` of `mode` ("apt", "lrpt" …), channel "AB" for APT.
pub fn line_event(mode: &str, line: u64, channel: &str, pixels: &[u8]) -> PluginEvent {
    PluginEvent {
        source: 0,
        kind: "wxsat_line".into(),
        payload: json!({
            "mode": mode,
            "line": line,
            "width": pixels.len(),
            "channel": channel,
            "pixels_b64": base64::engine::general_purpose::STANDARD.encode(pixels),
        }),
    }
}

impl RxChannel for Wxsat {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let (locked, snr, stage, stats) = match &mut self.dec {
            Decoder::Apt(a) => {
                a.process(iq, &mut self.apt_lines);
                (
                    a.locked,
                    a.snr_db,
                    if a.locked { "lines" } else { "searching" },
                    None,
                )
            }
            Decoder::Hrpt(h) => {
                h.process(iq, &mut self.rows);
                let s = h.stats.clone();
                let stage = if s.locked { "frames" } else { "searching" };
                (s.locked, h.snr_db(), stage, Some(s))
            }
            Decoder::Lrpt(l) => {
                l.process(iq, &mut self.rows);
                if let Some(o) = &mut l.soft_out
                    && o.len() >= SOFT_CHUNK
                {
                    let data = base64::engine::general_purpose::STANDARD.encode(o.iter().map(|&x| x as u8).collect::<Vec<u8>>());
                    o.clear();
                    out.events.push(PluginEvent { source: 0, kind: "wxsat_soft".into(), payload: json!({ "mode": self.settings.mode, "data_b64": data }) });
                }
                for f in std::mem::take(&mut l.files) {
                    self.files += 1;
                    self.last_file.clone_from(&f.name);
                    let mut p = json!({
                        "mode": self.settings.mode,
                        "name": f.name,
                        "file_type": f.file_type,
                        "size": f.size,
                    });
                    if let Some((w, h, px)) = f.image {
                        p["width"] = w.into();
                        p["height"] = h.into();
                        p["pixels_b64"] = base64::engine::general_purpose::STANDARD.encode(px).into();
                    }
                    out.events.push(PluginEvent { source: 0, kind: "wxsat_file".into(), payload: p });
                }
                let s = l.stats.clone();
                let stage = match () {
                    _ if !s.locked => "searching",
                    _ if s.packets > 0 => "packets",
                    _ if s.frames_ok > 0 => "frames locked, RS ok",
                    _ => "viterbi locked",
                };
                (s.locked, l.snr_db(), stage, Some(s))
            }
        };
        for l in std::mem::take(&mut self.apt_lines) {
            if l.locked {
                out.events
                    .push(self.line_event(self.lines, "AB", &l.pixels));
                self.lines += 1;
            }
        }
        for r in std::mem::take(&mut self.rows) {
            let mut e = self.line_event(r.line as u64, &r.apid.to_string(), &r.pixels);
            if let Some(t) = r.time {
                e.payload["time"] = t.into();
            }
            out.events.push(e);
            self.lines += 1;
        }
        self.since_status += iq.len() as f64;
        if self.since_status >= self.rate || locked != self.was_locked {
            self.since_status = 0.0;
            self.was_locked = locked;
            let s = stats.unwrap_or_default();
            out.events.push(PluginEvent {
                source: 0,
                kind: "wxsat_status".into(),
                payload: json!({
                    "mode": self.settings.mode,
                    "locked": locked,
                    "snr_db": if snr.is_finite() { (snr * 10.0).round() / 10.0 } else { 0.0 },
                    "lines": self.lines,
                    "stage": stage,
                    "frames_ok": s.frames_ok,
                    "frames_bad": s.frames_bad,
                    "rs_errors": s.rs_errors,
                    "packets": s.packets,
                    "scid": s.scid,
                    "vcid": s.vcid,
                    "files": self.files,
                    "last_file": self.last_file,
                }),
            });
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    /// Fields left out keep their values, so `{"soft_out": true}` alone switches the soft symbols on
    /// without restarting the decoder.
    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let mut merged = serde_json::to_value(&self.settings).unwrap_or_default();
        match (merged.as_object_mut(), settings.as_object()) {
            (Some(m), Some(n)) => m.extend(n.clone()),
            _ => merged = settings,
        }
        let s: Settings = serde_json::from_value(merged).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if (Settings { soft_out: self.settings.soft_out, ..s.clone() }) != self.settings {
            *self = Wxsat::new(s, self.rate)?;
        } else {
            self.settings.soft_out = s.soft_out;
            self.apply_soft_out();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows_of(out: &ChannelOutput, channel: &str) -> Vec<(u64, Vec<u8>)> {
        out.events
            .iter()
            .filter(|e| e.kind == "wxsat_line" && e.payload["channel"] == channel)
            .map(|e| {
                let px = base64::engine::general_purpose::STANDARD
                    .decode(e.payload["pixels_b64"].as_str().unwrap())
                    .unwrap();
                (e.payload["line"].as_u64().unwrap(), px)
            })
            .collect()
    }

    fn mae(a: &[u8], b: &[u8]) -> f32 {
        a.iter()
            .zip(b)
            .map(|(&x, &y)| (x as f32 - y as f32).abs())
            .sum::<f32>()
            / a.len() as f32
    }

    #[test]
    fn apt_decodes_test_image() {
        // 909-px rows: a gradient for A, a checker of 64-px squares for B.
        let n = 12;
        let img_a = |y: usize| {
            (0..909)
                .map(|x| ((x * 255 / 908 + y * 7) % 256) as u8)
                .collect::<Vec<u8>>()
        };
        let img_b = |y: usize| {
            (0..909)
                .map(|x| {
                    if ((x / 64) + y / 4).is_multiple_of(2) {
                        40
                    } else {
                        210
                    }
                })
                .collect::<Vec<u8>>()
        };
        // Start mid-line so the decoder has to find the sync.
        let mut words: Vec<u8> = vec![90; 777];
        let lines: Vec<Vec<u8>> = (0..n)
            .map(|y| apt::tests::line_words(&img_a(y), &img_b(y)))
            .collect();
        lines.iter().for_each(|l| words.extend(l));
        words.extend(vec![90; 2 * apt::LINE]);
        let rate = 250_000.0;
        let iq = apt::tests::modulate(&words, rate, 0.3);
        let mut ch = WxsatPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(8192) {
            ch.process(c, &mut out);
        }
        let got = rows_of(&out, "AB");
        assert!(got.len() >= n - 1, "{} lines", got.len());
        // Each decoded line must match the transmitted line with the same alignment.
        let first = (0..n)
            .min_by(|&a, &b| mae(&got[0].1, &lines[a]).total_cmp(&mae(&got[0].1, &lines[b])))
            .unwrap();
        for (k, (_, px)) in got.iter().enumerate().take(n - first) {
            let want = &lines[first + k];
            let e = mae(&px[86..995], &want[86..995]);
            let eb = mae(&px[1126..2035], &want[1126..2035]);
            assert!(e < 12.0 && eb < 12.0, "line {k}: mae A {e} B {eb}");
            // Sync A sits at the start of the line.
            assert!(
                px[4] > 180 && px[6] < 80 && px[8] > 180,
                "line {k} sync {:?}",
                &px[..12]
            );
        }
        let status: Vec<_> = out
            .events
            .iter()
            .filter(|e| e.kind == "wxsat_status")
            .collect();
        assert!(status.iter().any(|s| s.payload["locked"] == true));
    }

    /// Builds MSU-MR packets for `strips` × 196 blocks of a synthetic image (APID 64).
    pub(crate) fn image_packets(strips: usize, pixel: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let enc = jpeg::Decoder::default();
        let mut stream = Vec::new();
        let mut seq = 0u16;
        for s in 0..strips {
            for mcu in (0..196).step_by(14) {
                let mut strip = [0u8; 8 * 8 * jpeg::BLOCKS];
                for (i, p) in strip.iter_mut().enumerate() {
                    *p = pixel(mcu * 8 + i % 112, s * 8 + i / 112);
                }
                let data = enc.encode(&strip, 80);
                let mut body = vec![0, 0, 0, 0, 0, 0, 0, 0, mcu as u8, 0, 0, 0xFF, 0xF0, 80];
                body.extend(data);
                let len = (body.len() - 1) as u16;
                stream.extend([0x08, 64, 0xC0 | (seq >> 8) as u8, seq as u8]);
                stream.extend(len.to_be_bytes());
                stream.extend(body);
                seq += 1;
            }
        }
        stream
    }

    /// Packet stream → VCDUs → RS → randomise → ASM → convolutional code → soft-free bits.
    pub(crate) fn cadu_bits(stream: &[u8], fill_before: usize, fill_after: usize) -> Vec<u8> {
        cadu_bits_for(stream, fill_before, fill_after, 5, true, false)
    }

    /// The same for virtual channel `vcid`, with or without the 2-byte insert zone (GOES has
    /// none), RS in the dual basis when `dual` (MetOp, GOES).
    pub(crate) fn cadu_bits_for(stream: &[u8], fill_before: usize, fill_after: usize, vcid: u8, insert: bool, dual: bool) -> Vec<u8> {
        let rs = fec::Rs::default();
        let pn = fec::pn_sequence(1020);
        let skip = if insert { 0 } else { 2 };
        let zone = 882 + skip;
        let from_dual = fec::from_dual_table();
        let mut frames: Vec<[u8; 892]> = Vec::new();
        let fill = |counter: u32| {
            let mut f = [0u8; 892];
            f[0] = 0x40;
            f[1] = 63;
            f[2..5].copy_from_slice(&counter.to_be_bytes()[1..]);
            f
        };
        let mut counter = 0;
        for _ in 0..fill_before {
            frames.push(fill(counter));
            counter += 1;
        }
        // Packet start offsets, for the first-header pointers.
        let mut starts = Vec::new();
        let mut i = 0;
        while i < stream.len() {
            starts.push(i);
            i += 7 + u16::from_be_bytes([stream[i + 4], stream[i + 5]]) as usize;
        }
        for (k, chunk) in stream.chunks(zone).enumerate() {
            let mut f = [0u8; 892];
            f[0] = 0x40;
            f[1] = vcid;
            f[2..5].copy_from_slice(&counter.to_be_bytes()[1..]);
            counter += 1;
            let fhp = starts
                .iter()
                .find(|&&s| s >= k * zone && s < (k + 1) * zone)
                .map_or(0x7FF, |s| s - k * zone);
            f[8 - skip..10 - skip].copy_from_slice(&(fhp as u16).to_be_bytes());
            f[10 - skip..10 - skip + chunk.len()].copy_from_slice(chunk);
            frames.push(f);
        }
        for _ in 0..fill_after {
            frames.push(fill(counter));
            counter += 1;
        }
        let mut bits = Vec::new();
        for f in frames {
            let mut cadu = [0u8; 1020];
            for i in 0..4 {
                let basis = |b: u8| if dual { from_dual[b as usize] } else { b };
                let msg: Vec<u8> = (0..223).map(|j| basis(f[j * 4 + i])).collect();
                let par = rs.encode(&msg);
                for j in 0..255 {
                    let c = if j < 223 { msg[j] } else { par[j - 223] };
                    cadu[j * 4 + i] = if dual { fec::to_dual(c) } else { c };
                }
            }
            let mut bytes = fec::ASM.to_be_bytes().to_vec();
            bytes.extend(cadu.iter().zip(&pn).map(|(a, b)| a ^ b));
            for b in bytes {
                bits.extend((0..8).rev().map(|i| (b >> i) & 1));
            }
        }
        bits
    }

    /// RRC-shaped (O)QPSK at `rate` with a carrier offset and noise.
    fn psk_iq(bits: &[u8], rate: f64, oqpsk: bool, offset_hz: f32, noise: f32) -> Vec<Complex32> {
        let mut coded = Vec::new();
        fec::conv_encode(bits, &mut 0, &mut coded);
        let sym: Vec<(f32, f32)> = coded
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| {
                (
                    if p[0] == 1 { 1.0 } else { -1.0 },
                    if p[1] == 1 { 1.0 } else { -1.0 },
                )
            })
            .collect();
        shaped(&sym, rate, 72_000.0, oqpsk, offset_hz, noise)
    }

    /// Bits → convolutional code → RRC-shaped BPSK at `symbol_rate`.
    fn bpsk_iq(bits: &[u8], rate: f64, symbol_rate: f64, offset_hz: f32, noise: f32) -> Vec<Complex32> {
        let mut coded = Vec::new();
        fec::conv_encode(bits, &mut 0, &mut coded);
        let sym: Vec<(f32, f32)> = coded.iter().map(|&c| (if c == 1 { 1.0 } else { -1.0 }, 0.0)).collect();
        shaped(&sym, rate, symbol_rate, false, offset_hz, noise)
    }

    /// RRC-shaped symbols (roll-off 0.6) at `rate`, Q half a symbol late when `oqpsk`.
    fn shaped(sym: &[(f32, f32)], rate: f64, symbol_rate: f64, oqpsk: bool, offset_hz: f32, noise: f32) -> Vec<Complex32> {
        let sps = (rate / symbol_rate) as f32;
        let n = (sym.len() as f32 * sps) as usize;
        let mut x = 777u32;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        let qd = if oqpsk { 0.5 } else { 0.0 };
        (0..n)
            .map(|k| {
                let t = k as f32 / sps;
                let c = t as i64;
                let (mut i, mut q) = (0.0, 0.0);
                for m in (c - 6).max(0)..(c + 7).min(sym.len() as i64) {
                    let s = sym[m as usize];
                    i += s.0 * sdr_dsp::rrc(t - m as f32, 0.6);
                    q += s.1 * sdr_dsp::rrc(t - m as f32 - qd, 0.6);
                }
                let ph = ((std::f64::consts::TAU * offset_hz as f64 * k as f64 / rate) % std::f64::consts::TAU) as f32;
                Complex32::new(i, q) * Complex32::from_polar(1.0, ph)
                    + Complex32::new(rnd(), rnd()) * noise
            })
            .collect()
    }

    const OFFSET_HZ: f32 = 2500.0;
    const NOISE: f32 = 1.5;

    /// NRZ-M: each bit flips the line level, as Meteor-M N2-3 and N2-4 code their data.
    pub(crate) fn nrzm(bits: &[u8]) -> Vec<u8> {
        let mut level = 0;
        bits.iter()
            .map(|b| {
                level ^= b;
                level
            })
            .collect()
    }

    fn lrpt_end_to_end(oqpsk: bool, diff: bool) {
        let pixel = |x: usize, y: usize| {
            (40.0 + 150.0 * x as f32 / 1568.0 + 40.0 * ((x + 3 * y) as f32 / 30.0).sin()) as u8
        };
        let stream = image_packets(2, pixel);
        let mut bits = cadu_bits(&stream, 4, 4);
        if diff {
            bits = nrzm(&bits);
        }
        let rate = 250_000.0;
        let mut iq = psk_iq(&bits, rate, oqpsk, OFFSET_HZ, NOISE);
        // One quiet second so a final status event reports the totals.
        iq.extend(vec![Complex32::default(); rate as usize]);
        let settings = json!({ "mode": "lrpt", "lrpt_oqpsk": oqpsk });
        let mut ch = WxsatPlugin.create(settings, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(10_000) {
            ch.process(c, &mut out);
        }
        let status = out
            .events
            .iter()
            .rev()
            .find(|e| e.kind == "wxsat_status")
            .unwrap();
        let rows = rows_of(&out, "64");
        assert_eq!(rows.len(), 8, "status {}", status.payload);
        for (y, px) in rows {
            let want: Vec<u8> = (0..1568).map(|x| pixel(x, y as usize)).collect();
            let e = mae(&px, &want);
            assert!(e < 4.0, "row {y} mae {e}");
        }
        assert!(
            status.payload["frames_ok"].as_u64().unwrap() >= 6,
            "{}",
            status.payload
        );
    }

    /// Soft symbols on request, without a restart: QPSK pairs near ±64, none for APT.
    #[test]
    fn lrpt_soft_symbols_on_request() {
        let bits = cadu_bits(&image_packets(1, |_, _| 100), 2, 2);
        let rate = 250_000.0;
        let mut iq = psk_iq(&bits, rate, false, OFFSET_HZ, NOISE);
        // At least two seconds, two chunks after the switch.
        while iq.len() < 2 * rate as usize {
            iq.extend_from_within(..);
        }
        let mut ch = WxsatPlugin.create(json!({ "mode": "lrpt", "lrpt_oqpsk": false }), rate).unwrap();
        let mut out = ChannelOutput::default();
        let half = iq.len() / 2;
        ch.process(&iq[..half], &mut out);
        assert!(!out.events.iter().any(|e| e.kind == "wxsat_soft"));
        ch.set_settings(json!({ "soft_out": true })).unwrap();
        assert_eq!((ch.settings()["mode"].as_str(), ch.settings()["soft_out"].as_bool()), (Some("lrpt"), Some(true)));
        for c in iq[half..].chunks(10_000) {
            ch.process(c, &mut out);
        }
        let soft: Vec<i8> = out
            .events
            .iter()
            .filter(|e| e.kind == "wxsat_soft")
            .flat_map(|e| base64::engine::general_purpose::STANDARD.decode(e.payload["data_b64"].as_str().unwrap()).unwrap())
            .map(|b| b as i8)
            .collect();
        // Half the burst at 72 ksym/s, two bytes a symbol, less what waits for the next event.
        let want = (iq.len() - half) as f64 / rate * 72_000.0 * 2.0;
        assert!(soft.len() as f64 > want - SOFT_CHUNK as f64 && soft.len() as f64 <= want + 100.0, "{} of {want}", soft.len());
        let strong = soft.iter().filter(|x| x.unsigned_abs() > 30).count();
        assert!(strong * 10 > soft.len() * 8, "{strong} of {}", soft.len());
        // APT has none, even when asked.
        let mut apt = WxsatPlugin.create(json!({ "mode": "apt", "soft_out": true }), rate).unwrap();
        let mut out = ChannelOutput::default();
        apt.process(&iq[..200_000], &mut out);
        assert!(!out.events.iter().any(|e| e.kind == "wxsat_soft"));
    }

    #[test]
    fn lrpt_oqpsk_end_to_end() {
        lrpt_end_to_end(true, false);
    }

    #[test]
    fn lrpt_qpsk_end_to_end() {
        lrpt_end_to_end(false, false);
    }

    /// Meteor-M N2-3 / N2-4: differentially coded OQPSK.
    #[test]
    fn lrpt_oqpsk_nrzm_end_to_end() {
        lrpt_end_to_end(true, true);
    }

    /// A weak NRZ-M OQPSK signal: once locked, the frequency aid's noise must not slip the
    /// timing (with it on, and a wider timing loop until the lock: 15 of the 26 frames).
    #[test]
    fn lrpt_weak_oqpsk_keeps_its_frames() {
        let bits = nrzm(&cadu_bits(&image_packets(2, |x, y| (x + y) as u8), 12, 12));
        let rate = 256_000.0;
        let mut iq = psk_iq(&bits, rate, true, OFFSET_HZ, 2.8);
        iq.extend(vec![Complex32::default(); rate as usize]);
        let status = last_status(&run("lrpt", rate, &iq));
        assert!(status["frames_ok"].as_u64().unwrap() >= 22, "{status}");
    }

    /// A recording from `RUSTSDR_<NAME>_IQ`, at `RUSTSDR_<NAME>_RATE`, mixed down by
    /// `RUSTSDR_<NAME>_OFFSET_HZ`: `.cs8` (HackRF), `.cs16`, `.cf32`, anything else unsigned 8-bit
    /// (RTL-SDR); one quiet second appended so the last status reports the totals.
    fn recording(name: &str, rate: f64, offset_hz: f64) -> (Vec<Complex32>, f64) {
        let env = |k: &str, d: f64| std::env::var(format!("RUSTSDR_{name}_{k}")).map_or(d, |v| v.parse().unwrap());
        let path = std::env::var(format!("RUSTSDR_{name}_IQ")).expect("the recording's path");
        let raw = std::fs::read(&path).unwrap();
        let rate = env("RATE", rate);
        let w = -std::f64::consts::TAU * env("OFFSET_HZ", offset_hz) / rate;
        let raw: Vec<Complex32> = match path.rsplit('.').next() {
            Some("cs8") => raw.as_chunks::<2>().0.iter().map(|p| Complex32::new(p[0] as i8 as f32, p[1] as i8 as f32) / 128.0).collect(),
            Some("cs16") => raw.as_chunks::<4>().0.iter().map(|p| Complex32::new(i16::from_le_bytes([p[0], p[1]]) as f32, i16::from_le_bytes([p[2], p[3]]) as f32) / 32768.0).collect(),
            Some("cf32") => raw.as_chunks::<8>().0.iter().map(|p| Complex32::new(f32::from_le_bytes([p[0], p[1], p[2], p[3]]), f32::from_le_bytes([p[4], p[5], p[6], p[7]]))).collect(),
            _ => raw.as_chunks::<2>().0.iter().map(|p| Complex32::new(p[0] as f32 - 127.5, p[1] as f32 - 127.5) / 128.0).collect(),
        };
        let mut iq: Vec<Complex32> = raw
            .into_iter()
            .enumerate()
            .map(|(n, x)| x * Complex32::from_polar(1.0, ((w * n as f64) % std::f64::consts::TAU) as f32))
            .collect();
        iq.extend(vec![Complex32::default(); rate as usize]);
        (iq, rate)
    }

    /// Runs `mode` over a recording and prints the totals; `RUSTSDR_<NAME>_MIN=n` asks for at
    /// least n good frames.
    fn real_recording(name: &str, mode: &str, rate: f64, offset_hz: f64) {
        let (iq, rate) = recording(name, rate, offset_hz);
        let mut ch = WxsatPlugin.create(json!({ "mode": mode }), rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(65_536) {
            ch.process(c, &mut out);
        }
        let status = out.events.iter().rev().find(|e| e.kind == "wxsat_status").unwrap();
        let rows = out.events.iter().filter(|e| e.kind == "wxsat_line").count();
        let files: Vec<&str> = out.events.iter().filter(|e| e.kind == "wxsat_file").filter_map(|e| e.payload["name"].as_str()).collect();
        println!("{rows} image rows, files {files:?}, {}", status.payload);
        let min = std::env::var(format!("RUSTSDR_{name}_MIN")).map_or(1, |v| v.parse().unwrap());
        assert!(status.payload["frames_ok"].as_u64().unwrap() >= min);
    }

    /// A real pass: RTL-SDR cu8 I/Q, e.g. the 2.4 s Meteor-M N2-4 cut in RodeanAzari's
    /// ccsds-meteor-lrpt-receiver (`data/samples`, MIT; 1.024 MS/s, signal 150 kHz above centre):
    /// `RUSTSDR_LRPT_IQ=path cargo test -p sdr-ch-wxsat real_lrpt_recording -- --ignored --nocapture`,
    /// with `RUSTSDR_LRPT_RATE` and `RUSTSDR_LRPT_OFFSET_HZ` for other recordings;
    /// `RUSTSDR_LRPT_MIN=n` asks for at least n good frames (testdata/golden.sh).
    #[test]
    #[ignore]
    fn real_lrpt_recording() {
        real_recording("LRPT", "lrpt", 1_024_000.0, 150_000.0);
    }

    /// A NOAA HRPT pass: `RUSTSDR_HRPT_IQ=path` (and `_RATE`, default 3 MS/s, `_OFFSET_HZ`, `_MIN`).
    #[test]
    #[ignore]
    fn real_hrpt_recording() {
        real_recording("HRPT", "hrpt", 3e6, 0.0);
    }

    /// A MetOp AHRPT pass: `RUSTSDR_AHRPT_IQ=path` (and `_RATE`, default 6 MS/s, `_OFFSET_HZ`, `_MIN`).
    #[test]
    #[ignore]
    fn real_ahrpt_recording() {
        real_recording("AHRPT", "ahrpt", 6e6, 0.0);
    }

    /// GOES HRIT: `RUSTSDR_HRIT_IQ=path` (and `_RATE`, default 2.4 MS/s, `_OFFSET_HZ`, `_MIN`).
    #[test]
    #[ignore]
    fn real_hrit_recording() {
        real_recording("HRIT", "hrit", 2.4e6, 0.0);
    }

    fn run(mode: &str, rate: f64, iq: &[Complex32]) -> ChannelOutput {
        let mut ch = WxsatPlugin.create(json!({ "mode": mode }), rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(50_000) {
            ch.process(c, &mut out);
        }
        out
    }

    fn last_status(out: &ChannelOutput) -> Value {
        out.events.iter().rev().find(|e| e.kind == "wxsat_status").unwrap().payload.clone()
    }

    fn noise(n: usize) -> Vec<Complex32> {
        let mut x = 4242u32;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        (0..n).map(|_| Complex32::new(rnd(), rnd())).collect()
    }

    /// NOAA HRPT: 10-bit AVHRR words → minor frames → Manchester → ±67° PM with a carrier offset
    /// and noise → five channels of 2048 px per frame.
    #[test]
    fn hrpt_end_to_end() {
        let px = |x: usize, c: usize, y: usize| ((x / 2 + c * 150 + y * 40) % 1024) as u16;
        let mut x = 77u32;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        // Joining mid-frame: random bits before the first sync. Noise 1.6 is an Eb/N0 of about 9.5 dB.
        let mut bits: Vec<u8> = (0..3000).map(|_| (rnd() > 0.0) as u8).collect();
        bits.extend(hrpt::frame_bits(3, px));
        bits.extend(vec![0u8; 3000]);
        let rate = 3e6;
        let n = (bits.len() as f64 * rate / hrpt::BIT_RATE) as usize;
        let beta = 67f32.to_radians();
        let mut iq: Vec<Complex32> = (0..n)
            .map(|k| {
                let t = k as f64 * hrpt::BIT_RATE / rate;
                let b = bits[t as usize];
                // Split phase: a one is high then low, a zero low then high.
                let m = if (b == 1) == (t.fract() < 0.5) { 1.0 } else { -1.0 };
                let ph = (std::f64::consts::TAU * 3000.0 * k as f64 / rate) % std::f64::consts::TAU;
                Complex32::from_polar(1.0, beta * m + ph as f32) + Complex32::new(rnd(), rnd()) * 1.6
            })
            .collect();
        iq.extend(vec![Complex32::default(); rate as usize]);
        let out = run("hrpt", rate, &iq);
        let status = last_status(&out);
        assert!(status["frames_ok"].as_u64().unwrap() >= 2, "{status}");
        for c in 1..=5u16 {
            let rows = rows_of(&out, &c.to_string());
            assert!(rows.len() >= 2, "channel {c}: {} rows", rows.len());
            for (y, got) in rows {
                // The first frame may be missed while the loops settle: match the line by content.
                let want = |l: usize| (0..2048).map(|x| (px(x, c as usize - 1, l) >> 2) as u8).collect::<Vec<u8>>();
                let e = (0..3).map(|l| mae(&got, &want(l))).fold(f32::MAX, f32::min);
                assert!(e < 1.0, "channel {c} row {y} mae {e}");
            }
        }
        // Noise only: no lock, no rows.
        let out = run("hrpt", rate, &noise(rate as usize));
        assert!(rows_of(&out, "1").is_empty());
        assert_eq!(last_status(&out)["frames_ok"], 0);
    }

    /// MetOp AHRPT: an AVHRR/3 source packet (APID 103, VCID 9) → dual-basis CADUs → QPSK at
    /// 2.33 Msym/s → five 2048-px rows.
    #[test]
    fn ahrpt_end_to_end() {
        let px = |x: usize, c: usize| ((x + c * 200) % 1024) as u16;
        let mut words = vec![0u16; 10_355];
        for x in 0..2048 {
            for c in 0..5 {
                words[55 + 5 * x + c] = px(x, c);
            }
        }
        let wbits: Vec<u8> = words.iter().flat_map(|w| (0..10).rev().map(move |i| (w >> i & 1) as u8)).collect();
        let mut body = vec![0u8; 14];
        body.extend(wbits.as_chunks::<8>().0.iter().map(|b| b.iter().fold(0u8, |a, &x| a << 1 | x)));
        body.resize(12_960, 0);
        let mut stream = vec![0x08, 103, 0xC0, 0];
        stream.extend(((body.len() - 1) as u16).to_be_bytes());
        stream.extend(body);
        // A second packet starts in the last frame, so the first one's end is known.
        stream.extend([0x08, 104, 0xC0, 1, 0, 9]);
        stream.extend([0u8; 10]);
        let bits = cadu_bits_for(&stream, 2, 2, 9, true, true);
        let rate = 7e6;
        let mut coded = Vec::new();
        fec::conv_encode(&bits, &mut 0, &mut coded);
        let sym: Vec<(f32, f32)> = coded.as_chunks::<2>().0.iter().map(|p| (if p[0] == 1 { 1.0 } else { -1.0 }, if p[1] == 1 { 1.0 } else { -1.0 })).collect();
        let mut iq = shaped(&sym, rate, 2_333_333.0, false, 20_000.0, 1.0);
        iq.extend(vec![Complex32::default(); rate as usize]);
        let out = run("ahrpt", rate, &iq);
        let status = last_status(&out);
        for c in 1..=5u16 {
            let rows = rows_of(&out, &c.to_string());
            assert_eq!(rows.len(), 1, "channel {c}, {status}");
            let want: Vec<u8> = (0..2048).map(|x| (px(x, c as usize - 1) >> 2) as u8).collect();
            assert_eq!(rows[0].1, want, "channel {c}");
        }
        assert_eq!(status["vcid"], 9, "{status}");
        // Too slow a radio is refused; noise gives nothing.
        assert!(WxsatPlugin.create(json!({ "mode": "ahrpt" }), 2.4e6).is_err());
        let out = run("ahrpt", rate, &noise(rate as usize / 2));
        assert!(rows_of(&out, "1").is_empty());
    }

    /// GOES HRIT: a Rice-compressed xRIT image → source packets → GOES CADUs (no insert zone,
    /// dual basis, NRZ-M) → BPSK at 927 ksym/s → the image file.
    #[test]
    fn hrit_end_to_end() {
        let (cols, lines) = (120, 10);
        let pic: Vec<Vec<u8>> = (0..lines).map(|y| (0..cols).map(|x| ((x * 2 + y * 9) % 230) as u8 + 10).collect()).collect();
        let coded: Vec<Vec<u8>> = pic.iter().map(|l| rice::encode_line(l, 16)).collect();
        let mut stream = xrit::synth::packets(40, &xrit::synth::image_headers("OR_ABI-L2-CMIPF-M6C13_G19.lrit", cols, lines, true), &coded);
        // An idle packet after it, so the last one is complete within the frames.
        stream.extend([0x07, 0xFF, 0xC0, 0, 0, 9]);
        stream.extend([0u8; 10]);
        let bits = nrzm(&cadu_bits_for(&stream, 2, 2, 1, false, true));
        let rate = 2.8e6;
        let mut iq = bpsk_iq(&bits, rate, 927_000.0, 1500.0, 0.8);
        iq.extend(vec![Complex32::default(); rate as usize]);
        let out = run("hrit", rate, &iq);
        let status = last_status(&out);
        let files: Vec<&Value> = out.events.iter().filter(|e| e.kind == "wxsat_file").map(|e| &e.payload).collect();
        assert_eq!(files.len(), 1, "{status}");
        let f = files[0];
        assert_eq!(f["name"], "OR_ABI-L2-CMIPF-M6C13_G19.lrit");
        assert_eq!((f["width"].as_u64(), f["height"].as_u64()), (Some(cols as u64), Some(lines as u64)));
        let px = base64::engine::general_purpose::STANDARD.decode(f["pixels_b64"].as_str().unwrap()).unwrap();
        assert_eq!(px, pic.concat());
        assert_eq!((status["files"].as_u64(), status["last_file"].as_str()), (Some(1), Some("OR_ABI-L2-CMIPF-M6C13_G19.lrit")));
        // Noise: nothing.
        let out = run("hrit", rate, &noise(rate as usize / 2));
        assert!(!out.events.iter().any(|e| e.kind == "wxsat_file"));
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&WxsatPlugin);
        let lrpt = json!({ "mode": "lrpt", "lrpt_symbol_rate": 72_000, "lrpt_oqpsk": true });
        let mut ch = WxsatPlugin.create(lrpt.clone(), 250_000.0).unwrap();
        assert_eq!(ch.settings(), lrpt);
        let mut out = ChannelOutput::default();
        ch.process(&vec![Complex32::new(0.3, 0.1); 50_000], &mut out);
        ch.set_settings(json!({ "mode": "lrpt80" })).unwrap();
        ch.process(&vec![Complex32::new(0.3, 0.1); 50_000], &mut out);
        ch.set_settings(json!({ "mode": "apt" })).unwrap();
        assert!(ch.set_settings(json!({ "mode": "nothing" })).is_err());
        // The L-band modes need a fast radio.
        assert!(ch.set_settings(json!({ "mode": "hrpt" })).is_err());
        let mut ch = WxsatPlugin.create(json!({ "mode": "hrit" }), 2.4e6).unwrap();
        ch.process(&vec![Complex32::new(0.3, 0.1); 50_000], &mut out);
        ch.set_settings(json!({ "mode": "hrpt" })).unwrap();
        ch.process(&vec![Complex32::new(0.3, 0.1); 50_000], &mut out);
    }
}
