//! Weather-satellite pictures. `apt`: NOAA APT (FM, 2400 Hz AM subcarrier, 2 lines/s).
//! `lrpt`: Meteor-M LRPT (72 ksym/s QPSK or OQPSK, CCSDS coding, NRZ-M or not, MSU-MR JPEG-like
//! segments). `lrpt80`: the 80 ksym/s interleaved mode of Meteor-M N2-3 and N2-4.
//!
//! Events:
//! - `wxsat_line` `{ mode, line, width, channel, pixels_b64 }`: one 8-bit grey row. APT sends
//!   the full 2080-word line (sync A, space, image A, telemetry A, then the same for B) with
//!   `channel: "AB"`; LRPT sends 1568-px rows per MSU-MR channel with `channel` = the APID
//!   ("64".."69"), eight rows at a time when a strip completes.
//! - `wxsat_status` `{ mode, locked, snr_db, lines, stage, frames_ok, frames_bad, rs_errors,
//!   packets, scid, vcid }` about once a second.

mod apt;
/// NOAA APT transmitter side, for tests and the demo radio.
pub use apt::synth as apt_synth;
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
    /// "apt", "lrpt" or "lrpt80".
    pub mode: String,
    pub lrpt_symbol_rate: u32,
    /// Offset QPSK (Meteor-M N2-3, N2-4); false for plain QPSK.
    pub lrpt_oqpsk: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: "apt".into(),
            lrpt_symbol_rate: 72_000,
            lrpt_oqpsk: true,
        }
    }
}

struct WxsatPlugin;

impl RxChannelPlugin for WxsatPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "wxsat",
            name: "Weather satellite (NOAA APT, Meteor LRPT)",
            min_sample_rate: 250_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Wxsat::new(s, input_rate)?))
    }
}

enum Decoder {
    Apt(Box<apt::Apt>),
    Lrpt(Box<lrpt::Lrpt>),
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
}

impl Wxsat {
    fn new(settings: Settings, rate: f64) -> Result<Self> {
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
            _ => {
                return Err(Error::InvalidArgument(format!(
                    "bad wxsat settings {settings:?}"
                )));
            }
        };
        Ok(Self {
            settings,
            rate,
            dec,
            lines: 0,
            since_status: 0.0,
            was_locked: false,
            apt_lines: Vec::new(),
            rows: Vec::new(),
        })
    }

    fn line_event(&self, line: u64, channel: &str, pixels: &[u8]) -> PluginEvent {
        PluginEvent {
            source: 0,
            kind: "wxsat_line".into(),
            payload: json!({
                "mode": self.settings.mode,
                "line": line,
                "width": pixels.len(),
                "channel": channel,
                "pixels_b64": base64::engine::general_purpose::STANDARD.encode(pixels),
            }),
        }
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
            Decoder::Lrpt(l) => {
                l.process(iq, &mut self.rows);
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
            out.events
                .push(self.line_event(r.line as u64, &r.apid.to_string(), &r.pixels));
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
                }),
            });
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings =
            serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if s != self.settings {
            *self = Wxsat::new(s, self.rate)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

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
        let rs = fec::Rs::default();
        let pn = fec::pn_sequence(1020);
        let zone = 882;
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
            f[1] = 5;
            f[2..5].copy_from_slice(&counter.to_be_bytes()[1..]);
            counter += 1;
            let fhp = starts
                .iter()
                .find(|&&s| s >= k * zone && s < (k + 1) * zone)
                .map_or(0x7FF, |s| s - k * zone);
            f[8..10].copy_from_slice(&(fhp as u16).to_be_bytes());
            f[10..10 + chunk.len()].copy_from_slice(chunk);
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
                let msg: Vec<u8> = (0..223).map(|j| f[j * 4 + i]).collect();
                let par = rs.encode(&msg);
                for j in 0..255 {
                    cadu[j * 4 + i] = if j < 223 { msg[j] } else { par[j - 223] };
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
        let sps = rate as f32 / 72_000.0;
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
                let ph = TAU * offset_hz * k as f32 / rate as f32;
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

    /// A real pass: RTL-SDR cu8 I/Q, e.g. the 2.4 s Meteor-M N2-4 cut in RodeanAzari's
    /// ccsds-meteor-lrpt-receiver (`data/samples`, MIT; 1.024 MS/s, signal 150 kHz above centre):
    /// `RUSTSDR_LRPT_IQ=path cargo test -p sdr-ch-wxsat real_lrpt_recording -- --ignored --nocapture`,
    /// with `RUSTSDR_LRPT_RATE` and `RUSTSDR_LRPT_OFFSET_HZ` for other recordings;
    /// `RUSTSDR_LRPT_MIN=n` asks for at least n good frames (testdata/golden.sh).
    #[test]
    #[ignore]
    fn real_lrpt_recording() {
        let env = |k: &str, d: f64| std::env::var(k).map_or(d, |v| v.parse().unwrap());
        let raw =
            std::fs::read(std::env::var("RUSTSDR_LRPT_IQ").expect("RUSTSDR_LRPT_IQ")).unwrap();
        let rate = env("RUSTSDR_LRPT_RATE", 1_024_000.0);
        let w = -std::f64::consts::TAU * env("RUSTSDR_LRPT_OFFSET_HZ", 150_000.0) / rate;
        let mut iq: Vec<Complex32> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .enumerate()
            .map(|(n, p)| {
                let x = Complex32::new(p[0] as f32 - 127.5, p[1] as f32 - 127.5) / 128.0;
                x * Complex32::from_polar(1.0, ((w * n as f64) % std::f64::consts::TAU) as f32)
            })
            .collect();
        iq.extend(vec![Complex32::default(); rate as usize]);
        let mut ch = WxsatPlugin.create(json!({ "mode": "lrpt" }), rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(16_384) {
            ch.process(c, &mut out);
        }
        let status = out
            .events
            .iter()
            .rev()
            .find(|e| e.kind == "wxsat_status")
            .unwrap();
        let rows = out.events.iter().filter(|e| e.kind == "wxsat_line").count();
        println!("{} image rows, {}", rows, status.payload);
        let min = env("RUSTSDR_LRPT_MIN", 1.0) as u64;
        assert!(status.payload["frames_ok"].as_u64().unwrap() >= min);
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
        assert!(ch.set_settings(json!({ "mode": "hrpt" })).is_err());
    }
}
