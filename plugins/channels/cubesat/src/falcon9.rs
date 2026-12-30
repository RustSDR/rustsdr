//! Falcon 9 second-stage telemetry on 2232.5 MHz, read as SDR++'s falcon9 decoder reads it:
//! 2-FSK at 3.5714 Mbit/s through an FM discriminator, frames (CADUs) of the CCSDS sync
//! 0x1ACFFC1D and 1275 bytes: five interleaved CCSDS Reed–Solomon (255,239) codewords in the
//! dual basis, the data randomised with the CCSDS sequence. A frame's 4-byte header holds a
//! 19-bit counter and where its first packet starts (2047: none starts in it); packets (12-bit
//! length, 64-bit id) run on across frames. GPS packets carry a line of text, shown as a
//! `falcon9` event `{ type: "gps", text }`; video packets carry 940 bytes (five 188-byte
//! MPEG-TS packets), appended to a `.ts` file in `ts_dir` when that is set (`{ type: "video",
//! file }` when the file is started). The video itself is not decoded.
//!
//! Ported from SDR++ `decoder_modules/falcon9_decoder` (GPL-3.0, © Alexandre Rouma).

use num_complex::Complex32;
use sdr_ch_wxsat::fec::{Rs, from_dual_table, pn_sequence, to_dual};
use sdr_core::{PluginEvent, Result};
use sdr_dsp::Fir;
use sdr_dsp::audio::FmDiscriminator;
use sdr_dsp::sync::{SymbolSync, Ted};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};
use std::io::Write;

pub const BAUD: f64 = 3_571_400.0;
pub const MIN_RATE: f64 = 6e6;
pub const SYNC: u32 = 0x1ACF_FC1D;
const CADU: usize = 1275;
/// Data bytes after the 4-byte header.
const DATA: usize = 1191;
const NO_PACKET: usize = 2047;
const GPS: [u64; 2] = [0x0117_FE08_0032_0303, 0x0112_FA08_0032_0303];
const VIDEO: u64 = 0x0112_3201_042E_1403;
const TS_BYTES: usize = 940;
const MAX_PACKET: usize = 0x4008;

/// One CADU after its sync, corrected and derandomised: the header and the data bytes, or `None`
/// when a codeword is beyond repair.
fn frame(air: &[u8], rs: &Rs, from_dual: &[u8; 256], pn: &[u8]) -> Option<Vec<u8>> {
    let mut cws = [[0u8; 255]; 5];
    for (i, &b) in air.iter().enumerate().take(CADU) {
        cws[i % 5][i / 5] = from_dual[b as usize];
    }
    for cw in &mut cws {
        rs.decode(cw)?;
    }
    Some((0..4 + DATA).map(|i| to_dual(cws[i % 5][i / 5]) ^ pn[i % 255]).collect())
}

/// Packets out of consecutive frames.
#[derive(Default)]
struct Packets {
    last: Option<u32>,
    partial: Option<Vec<u8>>,
}

impl Packets {
    fn push(&mut self, f: &[u8], out: &mut Vec<Vec<u8>>) {
        let pointer = f[3] as usize | (f[2] as usize & 7) << 8;
        let counter = (f[2] as u32) >> 3 | (f[1] as u32) << 5 | (f[0] as u32 & 0x3F) << 13;
        let data = &f[4..4 + DATA];
        // A missed frame loses the packet it was carrying.
        if self.last.map(|l| (l + 1) & 0x7FFFF) != Some(counter) {
            self.partial = None;
        }
        self.last = Some(counter);
        if pointer == NO_PACKET {
            if let Some(p) = &mut self.partial {
                p.extend_from_slice(data);
                if p.len() > MAX_PACKET {
                    self.partial = None;
                }
            }
            return;
        }
        if let Some(mut p) = self.partial.take() {
            p.extend_from_slice(&data[..pointer.min(DATA)]);
            out.push(p);
        }
        let mut i = pointer;
        while i < DATA {
            if DATA - i < 4 {
                self.partial = Some(data[i..].to_vec());
                break;
            }
            let len = ((data[i] as usize & 0xF) << 8 | data[i + 1] as usize) + 2;
            if len <= 2 {
                break;
            }
            if DATA - i < len {
                self.partial = Some(data[i..].to_vec());
                break;
            }
            out.push(data[i..i + len].to_vec());
            i += len;
        }
    }
}

/// Discriminator to frames: the bytes after a sync, in either polarity.
pub struct Falcon9 {
    filter: Fir,
    fm: FmDiscriminator,
    clock: SymbolSync,
    iq: Vec<Complex32>,
    fmout: Vec<f32>,
    x: Vec<Complex32>,
    syms: Vec<Complex32>,
    reg: u32,
    /// While collecting a frame: inverted, bits in the current byte, the bytes so far.
    collect: Option<(bool, u32, Vec<u8>)>,
    rs: Rs,
    from_dual: [u8; 256],
    pn: Vec<u8>,
    packets: Packets,
    ts_dir: Option<String>,
    ts: Option<std::fs::File>,
}

impl Falcon9 {
    pub fn new(rate: f64) -> Self {
        Self {
            filter: Fir::lowpass(31, (2.6e6 / rate).min(0.45)),
            fm: FmDiscriminator::new(rate, BAUD / 4.0),
            clock: SymbolSync::new((rate / BAUD) as f32, Ted::MuellerMuller, 0.01),
            iq: Vec::new(),
            fmout: Vec::new(),
            x: Vec::new(),
            syms: Vec::new(),
            reg: 0,
            collect: None,
            rs: Rs::new(16, 120, 11),
            from_dual: from_dual_table(),
            pn: pn_sequence(255),
            packets: Packets::default(),
            ts_dir: None,
            ts: None,
        }
    }

    fn packet(&mut self, p: &[u8], out: &mut ChannelOutput) {
        if p.len() < 27 {
            return;
        }
        let id = u64::from_be_bytes(p[2..10].try_into().unwrap_or_default());
        let body = &p[25..p.len() - 2];
        let mut event = |v: Value| out.events.push(PluginEvent { source: 0, kind: "falcon9".into(), payload: v });
        if GPS.contains(&id) {
            let end = body.iter().position(|&b| b == 0).unwrap_or(body.len());
            let text = String::from_utf8_lossy(&body[..end]).trim().to_string();
            if !text.is_empty() {
                event(json!({ "type": "gps", "text": text }));
            }
        } else if id == VIDEO && body.len() >= TS_BYTES {
            let Some(dir) = &self.ts_dir else { return };
            if self.ts.is_none() {
                let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let path = std::path::Path::new(dir).join(format!("falcon9-{secs}.ts"));
                // A folder that cannot be written loses the video, not the telemetry.
                if let Ok(f) = std::fs::create_dir_all(dir).and_then(|_| std::fs::File::create(&path)) {
                    self.ts = Some(f);
                    event(json!({ "type": "video", "file": path.display().to_string() }));
                }
            }
            if let Some(f) = &mut self.ts
                && f.write_all(&body[..TS_BYTES]).is_err()
            {
                self.ts = None;
            }
        }
    }
}

impl RxChannel for Falcon9 {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.iq.clear();
        self.iq.extend_from_slice(iq);
        self.filter.process(&mut self.iq);
        self.fmout.clear();
        self.fm.process(&self.iq, &mut self.fmout);
        self.x.clear();
        self.x.extend(self.fmout.iter().map(|&v| Complex32::new(v, 0.0)));
        self.syms.clear();
        self.clock.process(&self.x, &mut self.syms);
        let mut packets = Vec::new();
        for s in std::mem::take(&mut self.syms) {
            let bit = s.re > 0.0;
            self.reg = self.reg << 1 | bit as u32;
            if let Some((inv, n, bytes)) = &mut self.collect {
                if *n == 0 {
                    bytes.push(0);
                }
                let last = bytes.len() - 1;
                bytes[last] |= ((bit != *inv) as u8) << (7 - *n);
                *n = (*n + 1) % 8;
                if *n == 0 && bytes.len() == CADU {
                    if let Some(f) = frame(bytes, &self.rs, &self.from_dual, &self.pn) {
                        self.packets.push(&f, &mut packets);
                    }
                    self.collect = None;
                }
            } else if (self.reg ^ SYNC).count_ones() <= 3 {
                self.collect = Some((false, 0, Vec::with_capacity(CADU)));
            } else if (self.reg ^ !SYNC).count_ones() <= 3 {
                self.collect = Some((true, 0, Vec::with_capacity(CADU)));
            }
        }
        for p in packets {
            self.packet(&p, out);
        }
    }

    fn settings(&self) -> Value {
        json!({ "ts_dir": self.ts_dir })
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let dir = settings["ts_dir"].as_str().map(str::to_string);
        if dir != self.ts_dir {
            (self.ts_dir, self.ts) = (dir, None);
        }
        Ok(())
    }
}

pub(crate) struct Falcon9Plugin;

impl RxChannelPlugin for Falcon9Plugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "falcon9", name: "Falcon 9 telemetry (2232.5 MHz)", min_sample_rate: MIN_RATE }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let mut c = Falcon9::new(input_rate);
        c.set_settings(settings)?;
        Ok(Box::new(c))
    }
}

/// A Falcon 9 downlink made from scratch, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// A packet: 12-bit length, 64-bit id, the body from byte 25, two closing bytes.
    pub fn packet(id: u64, body: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; 25 + body.len() + 2];
        let l = p.len() - 2;
        (p[0], p[1]) = ((l >> 8) as u8 & 0xF, l as u8);
        p[2..10].copy_from_slice(&id.to_be_bytes());
        p[25..25 + body.len()].copy_from_slice(body);
        p
    }

    pub fn gps(text: &str) -> Vec<u8> {
        packet(GPS[0], text.as_bytes())
    }

    pub fn video(ts: &[u8]) -> Vec<u8> {
        packet(VIDEO, &ts[..TS_BYTES])
    }

    /// CADUs (sync and 1275 bytes) carrying `packets` back to back from frame counter `first`.
    pub fn cadus(packets: &[Vec<u8>], first: u32) -> Vec<Vec<u8>> {
        let starts: Vec<usize> = packets.iter().scan(0, |at, p| Some(std::mem::replace(at, *at + p.len()))).collect();
        let stream = packets.concat();
        let (rs, from_dual, pn) = (Rs::new(16, 120, 11), from_dual_table(), pn_sequence(255));
        (0..stream.len().div_ceil(DATA))
            .map(|k| {
                let pointer = starts.iter().find(|&&s| s / DATA == k).map_or(NO_PACKET, |s| s - k * DATA);
                let c = first + k as u32;
                let mut f = vec![(c >> 13) as u8 & 0x3F, (c >> 5) as u8, ((c & 0x1F) << 3) as u8 | (pointer >> 8) as u8 & 7, pointer as u8];
                f.extend(stream.iter().skip(k * DATA).take(DATA));
                f.resize(4 + DATA, 0);
                let mut air = [0u8; CADU];
                for (i, a) in air.iter_mut().enumerate().take(4 + DATA) {
                    *a = f[i] ^ pn[i % 255];
                }
                for c in 0..5 {
                    let msg: Vec<u8> = (0..239).map(|j| from_dual[air[j * 5 + c] as usize]).collect();
                    for (j, p) in rs.encode(&msg).into_iter().enumerate() {
                        air[(239 + j) * 5 + c] = to_dual(p);
                    }
                }
                SYNC.to_be_bytes().into_iter().chain(air).collect()
            })
            .collect()
    }

    /// The CADUs as 2-FSK (±BAUD/4) at `rate`, between some idle dotting.
    pub fn iq(cadus: &[Vec<u8>], rate: f64) -> Vec<Complex32> {
        let dots = || (0..256).map(|i| i % 2 == 0);
        let bits: Vec<bool> = dots().chain(cadus.iter().flatten().flat_map(|&b| (0..8).rev().map(move |k| b >> k & 1 == 1))).chain(dots()).collect();
        let n = (bits.len() as f64 * rate / BAUD) as usize;
        let step = std::f64::consts::TAU * BAUD / 4.0 / rate;
        let mut ph = 0.0f64;
        (0..n)
            .map(|i| {
                ph += if bits[(i as f64 * BAUD / rate) as usize] { step } else { -step };
                Complex32::from_polar(1.0, ph as f32)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_and_video_come_out_of_noisy_frames() {
        let ts: Vec<u8> = (0..TS_BYTES).map(|i| if i % 188 == 0 { 0x47 } else { i as u8 }).collect();
        // A video packet runs over into the next frame; the second line comes after it.
        let packets = [synth::gps("GPS 28.5618 -80.5772 ALT 1203"), synth::video(&ts), synth::video(&ts), synth::gps("GPS 28.5602 -80.5701 ALT 1490")];
        let mut iq = synth::iq(&synth::cadus(&packets, 41), MIN_RATE);
        let mut x = 0x1234_5678u32;
        for s in &mut iq {
            let mut r = || {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as f32 / u32::MAX as f32 - 0.5
            };
            *s += Complex32::new(r(), r()) * 0.3;
        }
        let dir = std::env::temp_dir().join(format!("rustsdr-falcon9-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&dir);
        let mut rx = Falcon9Plugin.create(json!({ "ts_dir": dir }), MIN_RATE).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(65_536) {
            rx.process(c, &mut out);
        }
        let ev: Vec<&Value> = out.events.iter().map(|e| &e.payload).collect();
        let gps: Vec<&str> = ev.iter().filter(|e| e["type"] == "gps").filter_map(|e| e["text"].as_str()).collect();
        assert_eq!(gps, ["GPS 28.5618 -80.5772 ALT 1203", "GPS 28.5602 -80.5701 ALT 1490"], "{ev:?}");
        let file = ev.iter().find(|e| e["type"] == "video").and_then(|e| e["file"].as_str()).expect("video file");
        drop(rx);
        assert_eq!(std::fs::read(file).unwrap(), [ts.clone(), ts].concat());
        _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_frame_with_byte_errors_is_corrected() {
        let cadu = &synth::cadus(&[synth::gps("HELLO")], 7)[0];
        let mut air = cadu[4..].to_vec();
        for k in 0..30 {
            air[k * 41] ^= 0x5A;
        }
        let f = frame(&air, &Rs::new(16, 120, 11), &from_dual_table(), &pn_sequence(255)).expect("corrected");
        let mut p = Vec::new();
        Packets::default().push(&f, &mut p);
        assert_eq!(p, [synth::gps("HELLO")]);
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&Falcon9Plugin);
    }
}
