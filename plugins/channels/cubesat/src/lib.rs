//! Amateur satellite (cubesat) packet telemetry, receive only. FM → audio, then receivers side by side:
//! - AX.25 at 1200 Bd AFSK (Bell 202), on the APRS demodulator;
//! - AX.25 at 9600 and 4800 Bd FSK with the G3RUH scrambler (x^17 + x^12 + 1) and NRZI, written
//!   from the public AX.25 2.2 and G3RUH modem descriptions;
//! - GOMspace AX100 "ASM+Golay" frames on the same FSK bits: sync word, a Golay (24,12) length
//!   field, the CCSDS randomiser and Reed-Solomon (255,223). Ported from gr-satellites
//!   `lib/u482c_decode_impl.cc`, `lib/golay24.c` and `python/components/deframers/ax100_deframer.py`
//!   (GPL-3.0-or-later, © Daniel Estevez).
//!
//! Doppler is not followed: the user (or a satellite tracker) keeps the satellite tuned.
//! Emits `cubesat` events `{ mode, from, to, path, len, hex, text }`: the calls from the AX.25 header
//! (empty for AX100), then the payload as hex and as text (printable ASCII, `.` otherwise).

use num_complex::Complex32;
use sdr_core::{PluginEvent, Result};
use sdr_dsp::Decimator;
use sdr_dsp::audio::{DcBlock, FmDiscriminator};
use sdr_dsp::packet::{HdlcDeframer, Nrzi, ZeroCrossingClock};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};
use std::collections::VecDeque;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(CubesatPlugin);
}

struct CubesatPlugin;

impl RxChannelPlugin for CubesatPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "cubesat", name: "Amateur satellite packets", min_sample_rate: 48_000.0 }
    }

    fn create(&self, _settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Cubesat::new(input_rate)))
    }
}

/// A decoded frame: which receiver, and its bytes (AX.25 without the CRC, or the AX100 payload).
pub type Frame = (String, Vec<u8>);

/// The audio-domain receivers; usable on their own for FM-demodulated recordings.
pub struct Audio {
    afsk: sdr_ch_aprs::Afsk,
    fsk: Vec<Fsk>,
}

impl Audio {
    pub fn new(rate: f64) -> Self {
        Self { afsk: sdr_ch_aprs::Afsk::new(rate), fsk: [9600.0, 4800.0].map(|b| Fsk::new(rate, b)).into() }
    }

    pub fn process(&mut self, audio: &[f32]) -> Vec<Frame> {
        let mut out: Vec<Frame> = self.afsk.process(audio).into_iter().map(|f| ("AFSK 1200".into(), f)).collect();
        for f in &mut self.fsk {
            f.process(audio, &mut out);
        }
        out
    }
}

/// FSK: DC removal (a frequency offset is a DC level after FM), a one-symbol matched filter, clock,
/// then G3RUH + NRZI + HDLC and the AX100 deframer on the same bits.
struct Fsk {
    baud: u32,
    dc: DcBlock,
    taps: VecDeque<f32>,
    sum: f32,
    clock: ZeroCrossingClock,
    scr: u32,
    nrzi: Nrzi,
    hdlc: HdlcDeframer,
    ax100: Ax100,
    buf: Vec<f32>,
    syms: Vec<f32>,
}

impl Fsk {
    fn new(rate: f64, baud: f64) -> Self {
        Self {
            baud: baud as u32,
            dc: DcBlock::new(rate, baud / 500.0),
            taps: VecDeque::from(vec![0.0; (rate / baud).round().max(1.0) as usize]),
            sum: 0.0,
            clock: ZeroCrossingClock::new(rate, baud),
            scr: 0,
            nrzi: Nrzi::default(),
            hdlc: HdlcDeframer::default(),
            ax100: Ax100::default(),
            buf: Vec::new(),
            syms: Vec::new(),
        }
    }

    fn process(&mut self, audio: &[f32], out: &mut Vec<Frame>) {
        self.buf.clear();
        self.buf.extend_from_slice(audio);
        self.dc.process(&mut self.buf);
        for x in &mut self.buf {
            self.sum += *x - self.taps.pop_front().unwrap_or(0.0);
            self.taps.push_back(*x);
            *x = self.sum;
        }
        self.syms.clear();
        self.clock.process(&self.buf, &mut self.syms);
        for &s in &self.syms {
            let raw = s > 0.0;
            if let Some(p) = self.ax100.push(raw) {
                out.push((format!("AX100 {}", self.baud), p));
            }
            // G3RUH descrambler: y[n] = x[n] ^ x[n-12] ^ x[n-17].
            let bit = raw ^ (self.scr >> 11 & 1 == 1) ^ (self.scr >> 16 & 1 == 1);
            self.scr = self.scr << 1 | raw as u32;
            if let Some(f) = self.hdlc.push(self.nrzi.decode(bit)) {
                out.push((format!("G3RUH {}", self.baud), f));
            }
        }
    }
}

/// AX100 attached sync marker.
const ASM: u32 = 0x930B_51DE;
/// Golay (24,12) parity rows, from gr-satellites `golay24.c`.
const GOLAY_H: [u32; 12] =
    [0x8008ed, 0x4001db, 0x2003b5, 0x100769, 0x80ed1, 0x40da3, 0x20b47, 0x1068f, 0x8d1d, 0x4a3b, 0x2477, 0x1ffe];

/// 12 data bits → 24-bit codeword, parity in the top 12 bits.
pub fn golay24_encode(d: u32) -> u32 {
    let d = d & 0xFFF;
    GOLAY_H.iter().fold(0, |s, h| s << 1 | (h & d).count_ones() & 1) << 12 | d
}

/// The 12 data bits of the nearest codeword, if within 3 bit errors (the code corrects 3).
pub fn golay24_decode(w: u32) -> Option<u32> {
    (0..4096).find(|&d| (golay24_encode(d) ^ w).count_ones() <= 3)
}

/// AX100 "ASM+Golay" deframer on hard bits: sync word (up to 4 bit errors, either polarity), three
/// Golay-coded length bytes, then that many bytes, de-randomised and Reed-Solomon corrected.
#[derive(Default)]
struct Ax100 {
    reg: u32,
    /// Frames being collected: (inverted, bytes, partial byte, bits in it).
    caps: Vec<(bool, Vec<u8>, u8, u32)>,
    rs: sdr_ch_wxsat::fec::Rs,
}

impl Ax100 {
    fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        let mut done = None;
        self.caps.retain_mut(|(inv, bytes, cur, n)| {
            *cur = *cur << 1 | (bit ^ *inv) as u8;
            *n += 1;
            if *n < 8 {
                return true;
            }
            bytes.push(*cur);
            *n = 0;
            if bytes.len() < 3 {
                return true;
            }
            let Some(len) = golay24_decode(u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]])) else {
                return false;
            };
            // Bit 8: convolutionally coded (not supported); the payload follows its 32 RS bytes.
            let n_data = (len & 0xFF) as usize;
            if len & 0x100 != 0 || n_data <= 32 {
                return false;
            }
            if bytes.len() < 3 + n_data {
                return true;
            }
            if done.is_none() {
                done = ax100_frame(&self.rs, &bytes[3..]);
            }
            false
        });
        self.reg = self.reg << 1 | bit as u32;
        for inv in [false, true] {
            if ((self.reg ^ if inv { !ASM } else { ASM }).count_ones()) <= 4 && self.caps.len() < 8 {
                self.caps.push((inv, Vec::new(), 0, 0));
            }
        }
        done
    }
}

/// De-randomises and Reed-Solomon corrects an AX100 block (data then 32 parity bytes).
fn ax100_frame(rs: &sdr_ch_wxsat::fec::Rs, block: &[u8]) -> Option<Vec<u8>> {
    let mut cw = vec![0u8; 255 - block.len()];
    cw.extend(block.iter().zip(sdr_ch_wxsat::fec::pn_sequence(block.len())).map(|(b, p)| b ^ p));
    rs.decode(&mut cw)?;
    Some(cw[255 - block.len()..223].to_vec())
}

/// The event payload for a frame: AX.25 calls when the header reads as one, then hex and text.
pub fn describe(mode: &str, f: &[u8]) -> Value {
    let (mut from, mut to, mut path, mut body) = (String::new(), String::new(), Vec::new(), f);
    if !mode.starts_with("AX100") {
        // Addresses run until one has its end bit set.
        let n = f.as_chunks::<7>().0.iter().take(10).position(|a| a[6] & 1 == 1).map_or(0, |i| i + 1);
        if n >= 2 {
            let call = |i: usize| sdr_ch_aprs::callsign(&f[i * 7..i * 7 + 7]);
            to = call(0).trim_end_matches('*').into();
            from = call(1).trim_end_matches('*').into();
            path = (2..n).map(call).collect();
            body = &f[n * 7..];
            // UI frames: skip control and PID.
            if body.first() == Some(&0x03) && body.len() >= 2 {
                body = &body[2..];
            }
        }
    }
    json!({
        "mode": mode,
        "from": from,
        "to": to,
        "path": path,
        "len": body.len(),
        "hex": body.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "),
        "text": body.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect::<String>(),
    })
}

struct Cubesat {
    dec: Decimator,
    fm: FmDiscriminator,
    rx: Audio,
    iq: Vec<Complex32>,
    audio: Vec<f32>,
}

impl Cubesat {
    fn new(input_rate: f64) -> Self {
        // 48–96 kS/s keeps a 9600 Bd FM signal and some tuning error.
        let factor = ((input_rate / 48_000.0).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        Self {
            dec: Decimator::new(factor),
            fm: FmDiscriminator::new(rate, 3_000.0),
            rx: Audio::new(rate),
            iq: Vec::new(),
            audio: Vec::new(),
        }
    }
}

impl RxChannel for Cubesat {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        self.audio.clear();
        self.fm.process(&self.iq, &mut self.audio);
        for (mode, f) in self.rx.process(&self.audio) {
            out.events.push(PluginEvent { source: 0, kind: "cubesat".into(), payload: describe(&mode, &f) });
        }
    }

    fn settings(&self) -> Value {
        Value::Null
    }

    fn set_settings(&mut self, _settings: Value) -> Result<()> {
        Ok(())
    }
}

/// Transmitter side, for tests and the demo radio: FSK baseband as ±1 per sample.
pub mod synth {
    use super::*;

    /// AX.25 frame (with CRC) → HDLC → NRZI → G3RUH scrambler, `rate / baud` samples per bit.
    pub fn g3ruh(frame: &[u8], baud: f64, rate: f64) -> Vec<f32> {
        let (mut level, mut scr) = (false, 0u32);
        let bits = sdr_ch_aprs::synth::hdlc_bits(frame).into_iter().map(|b| {
            level ^= !b;
            let s = level ^ (scr >> 11 & 1 == 1) ^ (scr >> 16 & 1 == 1);
            scr = scr << 1 | s as u32;
            s
        });
        nrz(bits.collect(), baud, rate)
    }

    /// AX100 ASM+Golay frame: preamble, sync word, length, randomised data + RS parity.
    pub fn ax100(payload: &[u8], baud: f64, rate: f64) -> Vec<f32> {
        let rs = sdr_ch_wxsat::fec::Rs::default();
        let mut msg = vec![0u8; 223 - payload.len()];
        msg.extend(payload);
        let mut block = payload.to_vec();
        block.extend(rs.encode(&msg));
        let pn = sdr_ch_wxsat::fec::pn_sequence(block.len());
        let mut bytes = vec![0xAA; 20];
        bytes.extend(ASM.to_be_bytes());
        // Length with the randomiser and RS flags set, as an AX100 sends it.
        bytes.extend(&golay24_encode(block.len() as u32 | 0x600).to_be_bytes()[1..]);
        bytes.extend(block.iter().zip(pn).map(|(b, p)| b ^ p));
        bytes.extend([0xAA; 4]);
        nrz(bytes.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 == 1)).collect(), baud, rate)
    }

    fn nrz(bits: Vec<bool>, baud: f64, rate: f64) -> Vec<f32> {
        let mut t = 0.0;
        let mut out = Vec::new();
        for b in bits {
            t += rate / baud;
            while t >= 1.0 {
                t -= 1.0;
                out.push(if b { 1.0 } else { -1.0 });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_ch_aprs::synth::{afsk_audio, frame};

    /// FM-modulates `audio` (±1 → ±`dev` Hz) with a carrier offset and noise, and decodes it.
    fn off_air(audio: &[f32], dev: f32, offset: f32, rate: f32) -> Vec<Value> {
        let (mut ph, mut x) = (0f32, 7u32);
        let mut iq: Vec<Complex32> = std::iter::repeat_n(0.0, 4000)
            .chain(audio.iter().copied())
            .chain(std::iter::repeat_n(0.0, 4000))
            .map(|a| {
                ph = (ph + std::f32::consts::TAU * (dev * a + offset) / rate) % std::f32::consts::TAU;
                let mut r = || {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as f32 / u32::MAX as f32 - 0.5
                };
                Complex32::from_polar(1.0, ph) + Complex32::new(r(), r()) * 0.3
            })
            .collect();
        let mut ch = CubesatPlugin.create(Value::Null, rate as f64).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks_mut(4096) {
            ch.process(c, &mut out);
        }
        out.events.into_iter().map(|e| e.payload).collect()
    }

    #[test]
    fn afsk_1200_ax25() {
        let f = frame("OZ1SAT", "CQ", &["VIA"], "Hello from orbit \x01\x02");
        let ev = off_air(&afsk_audio(&f, 96_000.0), 6_000.0, 700.0, 96_000.0);
        assert_eq!(ev.len(), 1, "{ev:?}");
        let p = &ev[0];
        assert_eq!((p["mode"].as_str(), p["from"].as_str(), p["to"].as_str()), (Some("AFSK 1200"), Some("OZ1SAT"), Some("CQ")));
        assert_eq!(p["path"], json!(["VIA"]));
        assert_eq!(p["text"], "Hello from orbit ..");
        assert!(p["hex"].as_str().unwrap().ends_with("74 20 01 02"), "{p}");
    }

    #[test]
    fn g3ruh_9600_and_4800_ax25() {
        for baud in [9600.0, 4800.0] {
            let f = frame("OZ9SAT-1", "TLM", &[], "\x10\x20battery 7.9 V");
            let rate = 192_000.0;
            let ev = off_air(&synth::g3ruh(&f, baud, rate), 3_000.0, 1_200.0, rate as f32);
            assert_eq!(ev.len(), 1, "{baud}: {ev:?}");
            assert_eq!(ev[0]["mode"], format!("G3RUH {baud}"));
            assert_eq!(ev[0]["from"], "OZ9SAT-1");
            assert_eq!(ev[0]["text"], ". battery 7.9 V");
        }
    }

    #[test]
    fn ax100_9600() {
        let payload: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(29)).collect();
        let ev = off_air(&synth::ax100(&payload, 9600.0, 96_000.0), 3_000.0, -900.0, 96_000.0);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0]["mode"], "AX100 9600");
        let hex: Vec<u8> = ev[0]["hex"].as_str().unwrap().split(' ').map(|h| u8::from_str_radix(h, 16).unwrap()).collect();
        assert_eq!(hex, payload);
    }

    #[test]
    fn golay_corrects_three() {
        let w = golay24_encode(0x5A3);
        assert_eq!(golay24_decode(w ^ 0x80_0101), Some(0x5A3));
        assert_ne!(golay24_decode(w ^ 0x80_1111), Some(0x5A3));
    }

    /// FM-demodulated 16-bit mono WAVs from daniestevez/satellite-recordings, e.g. `us01.wav`
    /// (9600 G3RUH), `swiatowid-ax25.wav` (1200 AFSK), `suomi_100.wav` (AX100):
    /// `RUSTSDR_CUBESAT_WAV=path cargo test -p sdr-ch-cubesat real_recording -- --ignored --nocapture`;
    /// `RUSTSDR_CUBESAT_MIN=n` asks for at least n frames (testdata/golden.sh).
    #[test]
    #[ignore]
    fn real_recording() {
        let var = "RUSTSDR_CUBESAT_WAV";
        let wav = std::fs::read(std::env::var(var).unwrap_or_else(|_| panic!("set {var}"))).unwrap();
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
        let audio: Vec<f32> = data.as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b) as f32 / 32768.0).collect();
        let mut rx = Audio::new(rate);
        let got: Vec<Frame> = audio.chunks(4096).flat_map(|c| rx.process(c)).collect();
        for (mode, f) in &got {
            println!("{}", describe(mode, f));
        }
        println!("{} frames", got.len());
        let min = std::env::var("RUSTSDR_CUBESAT_MIN").map_or(1, |v| v.parse().unwrap());
        assert!(got.len() >= min, "{} frames, want {min}", got.len());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&CubesatPlugin);
    }
}
