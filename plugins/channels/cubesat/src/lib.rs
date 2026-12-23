//! Amateur satellite (cubesat) packet telemetry, receive only. Two front ends side by side on the
//! same IQ:
//! - FM → audio: AX.25 at 1200 Bd AFSK (Bell 202, on the APRS demodulator); 9600 and 4800 Bd FSK
//!   (the shared `sdr_dsp::packet::G3ruhDemod`) carrying AX.25 with the G3RUH scrambler, the
//!   GOMspace AX100 framings (`ax100`), "CCSDS Reed-Solomon" and "CCSDS Concatenated" (`ccsds`);
//!   GOMspace U482C at 4800 Bd AFSK (2400/4800 Hz tones);
//! - BPSK at 1200, 2400, 4800 and 9600 Bd (the shared `sdr_dsp::psk::Psk` in BPSK mode): AX.25 with
//!   or without the G3RUH scrambler, "CCSDS Concatenated", and at 1200 Bd differential BPSK with
//!   AO-40 FEC (`ao40`, FUNcube).
//!
//! The framings follow gr-satellites (GPL-3.0-or-later, © Daniel Estevez); each module names the
//! files it is ported from. Doppler is not followed: the user (or a satellite tracker) keeps the
//! satellite tuned. Emits `cubesat` events `{ mode, from, to, path, len, hex, text, frame }`: the
//! calls from the AX.25 header (empty for the other framings), then the payload as hex and as text
//! (printable ASCII, `.` otherwise), and for AX.25 the whole frame as hex. `kaitai` decodes
//! telemetry values from a SatNOGS layout the user downloaded.

pub mod ao40;
pub mod ax100;
pub mod ccsds;
pub mod kaitai;

use num_complex::Complex32;
use sdr_core::{PluginEvent, Result};
use sdr_dsp::Decimator;
use sdr_dsp::audio::FmDiscriminator;
use sdr_dsp::packet::{G3ruhDemod, G3ruhScrambler, HdlcDeframer, Nrzi, ToneDiscriminator, ZeroCrossingClock};
use sdr_dsp::psk::Psk;
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};

pub use ax100::{golay24_decode, golay24_encode};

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

/// A decoded frame: which receiver, and its bytes (AX.25 without the CRC, or the payload).
pub type Frame = (String, Vec<u8>);

/// What a framing's check says about the bytes collected after a sync word.
pub enum Step {
    More,
    Stop(Option<Vec<u8>>),
}

/// Finds a 32-bit sync word in hard bits (up to 4 wrong bits, either polarity) and collects the
/// bytes after it, up to 8 candidates at once, until the framing's check stops each.
pub struct SyncFrames {
    sync: u32,
    reg: u32,
    /// (inverted, bytes, partial byte, bits in it).
    caps: Vec<(bool, Vec<u8>, u8, u32)>,
}

impl SyncFrames {
    pub fn new(sync: u32) -> Self {
        Self { sync, reg: 0, caps: Vec::new() }
    }

    pub fn push(&mut self, bit: bool, mut check: impl FnMut(&[u8]) -> Step) -> Option<Vec<u8>> {
        let mut done = None;
        self.caps.retain_mut(|(inv, bytes, cur, n)| {
            *cur = *cur << 1 | (bit ^ *inv) as u8;
            *n += 1;
            if *n < 8 {
                return true;
            }
            bytes.push(*cur);
            *n = 0;
            match check(bytes) {
                Step::More => true,
                Step::Stop(f) => {
                    done = done.take().or(f);
                    false
                }
            }
        });
        self.reg = self.reg << 1 | bit as u32;
        for inv in [false, true] {
            if (self.reg ^ if inv { !self.sync } else { self.sync }).count_ones() <= 4 && self.caps.len() < 8 {
                self.caps.push((inv, Vec::new(), 0, 0));
            }
        }
        done
    }
}

/// MSB-first bits of a byte.
pub fn bits(b: u8) -> impl Iterator<Item = bool> {
    (0..8).rev().map(move |i| b >> i & 1 == 1)
}

/// Bits (0/1, MSB first) → bytes; a partial last byte is dropped.
pub fn pack(bits: &[u8]) -> Vec<u8> {
    bits.as_chunks::<8>().0.iter().map(|c| c.iter().fold(0, |a, &b| a << 1 | b)).collect()
}

/// XORs the CCSDS randomiser onto `b` (it undoes itself).
pub fn randomise(b: &mut [u8]) {
    let pn = sdr_ch_wxsat::fec::pn_sequence(b.len());
    b.iter_mut().zip(pn).for_each(|(b, p)| *b ^= p);
}

/// r=1/2 k=7 convolutional encoder from state 0: taps `g` on a register whose bit 0 is the newest
/// input, output `k` inverted when `inv[k]`.
pub fn conv_encode(bits: &[u8], g: [u8; 2], inv: [bool; 2]) -> Vec<u8> {
    let mut sr = 0u8;
    bits.iter()
        .flat_map(|&b| {
            sr = (sr << 1 | b) & 0x7F;
            [0, 1].map(|k| ((sr & g[k]).count_ones() & 1) as u8 ^ inv[k] as u8)
        })
        .collect()
}

/// The audio-domain receivers; usable on their own for FM-demodulated recordings.
pub struct Audio {
    afsk: sdr_ch_aprs::Afsk,
    fsk: Vec<Fsk>,
    u482c: U482c,
}

impl Audio {
    pub fn new(rate: f64) -> Self {
        Self { afsk: sdr_ch_aprs::Afsk::new(rate), fsk: [9600.0, 4800.0].map(|b| Fsk::new(rate, b)).into(), u482c: U482c::new(rate) }
    }

    pub fn process(&mut self, audio: &[f32]) -> Vec<Frame> {
        let mut out: Vec<Frame> = self.afsk.process(audio).into_iter().map(|f| ("AFSK 1200".into(), f)).collect();
        for f in &mut self.fsk {
            f.process(audio, &mut out);
        }
        self.u482c.process(audio, &mut out);
        out
    }
}

/// FSK: the shared G3RUH demodulator, and the other framings on the same line bits.
struct Fsk {
    baud: u32,
    demod: G3ruhDemod,
    ax100: ax100::Golay,
    ax100_rs: ax100::RsMode,
    ccsds_rs: ccsds::RsFrames,
    ccsds: ccsds::Concatenated,
    soft: Vec<f32>,
}

impl Fsk {
    fn new(rate: f64, baud: f64) -> Self {
        Self {
            baud: baud as u32,
            demod: G3ruhDemod::new(rate, baud),
            ax100: ax100::Golay::new(ax100::AX100_SYNC),
            ax100_rs: ax100::RsMode::default(),
            ccsds_rs: ccsds::RsFrames::default(),
            ccsds: ccsds::Concatenated::default(),
            soft: Vec::new(),
        }
    }

    fn process(&mut self, audio: &[f32], out: &mut Vec<Frame>) {
        let b = self.baud;
        for f in self.demod.process(audio) {
            out.push((format!("G3RUH {b}"), f));
        }
        self.soft.clear();
        for &bit in self.demod.line_bits() {
            self.soft.push(if bit { 1.0 } else { -1.0 });
            if let Some(p) = self.ax100.push(bit) {
                out.push((format!("AX100 {b}"), p));
            }
            if let Some(p) = self.ax100_rs.push(bit) {
                out.push((format!("AX100 RS {b}"), p));
            }
            if let Some(p) = self.ccsds_rs.push(bit) {
                out.push((format!("CCSDS RS {b}"), p));
            }
        }
        out.extend(self.ccsds.process(&self.soft).into_iter().map(|p| (format!("CCSDS {b}"), p)));
    }
}

/// U482C tones: 2400 Hz is a 1, 4800 Hz a 0 (gr-satellites: carrier 3600 Hz, deviation −1200 Hz).
pub const U482C_TONES: (f64, f64) = (2400.0, 4800.0);

/// GOMspace U482C: 4800 Bd AFSK, then the "ASM+Golay" framing with its own sync word.
struct U482c {
    tones: ToneDiscriminator,
    clock: ZeroCrossingClock,
    golay: ax100::Golay,
    soft: Vec<f32>,
    syms: Vec<f32>,
}

impl U482c {
    fn new(rate: f64) -> Self {
        Self {
            tones: ToneDiscriminator::new(rate, U482C_TONES.0, U482C_TONES.1, 4800.0),
            clock: ZeroCrossingClock::new(rate, 4800.0),
            golay: ax100::Golay::new(ax100::U482C_SYNC),
            soft: Vec::new(),
            syms: Vec::new(),
        }
    }

    fn process(&mut self, audio: &[f32], out: &mut Vec<Frame>) {
        self.soft.clear();
        self.tones.process(audio, &mut self.soft);
        self.syms.clear();
        self.clock.process(&self.soft, &mut self.syms);
        for &s in &self.syms {
            if let Some(p) = self.golay.push(s > 0.0) {
                out.push(("U482C 4800".into(), p));
            }
        }
    }
}

/// BPSK receiver at one baud rate: its own decimation to about 8 samples per symbol, then the
/// framings that BPSK satellites use.
struct Bpsk {
    baud: u32,
    dec: Decimator,
    psk: Psk,
    iq: Vec<Complex32>,
    syms: Vec<f32>,
    prev: Complex32,
    /// AX.25 with the G3RUH scrambler, and plain (both NRZI).
    g3ruh: (G3ruhScrambler, Nrzi, HdlcDeframer),
    plain: (Nrzi, HdlcDeframer),
    ccsds: ccsds::Concatenated,
    /// Differential BPSK with AO-40 FEC, at 1200 Bd only.
    ao40: Option<ao40::Ao40>,
    soft: Vec<f32>,
    diff: Vec<f32>,
}

impl Bpsk {
    fn new(rate: f64, baud: f64) -> Self {
        let factor = ((rate / (baud * 8.0)).floor() as usize).max(1);
        Self {
            baud: baud as u32,
            dec: Decimator::new(factor),
            psk: Psk::bpsk(rate / factor as f64, baud),
            iq: Vec::new(),
            syms: Vec::new(),
            prev: Complex32::default(),
            g3ruh: Default::default(),
            plain: Default::default(),
            ccsds: ccsds::Concatenated::default(),
            ao40: (baud == 1200.0).then(ao40::Ao40::default),
            soft: Vec::new(),
            diff: Vec::new(),
        }
    }

    fn process(&mut self, iq: &[Complex32], out: &mut Vec<Frame>) {
        let b = self.baud;
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        self.syms.clear();
        self.psk.process(&self.iq, &mut self.syms);
        self.soft.clear();
        self.diff.clear();
        for p in self.syms.as_chunks::<2>().0 {
            let y = Complex32::new(p[0], p[1]);
            self.soft.push(y.re);
            self.diff.push((y * self.prev.conj()).re);
            self.prev = y;
            let (scr, nrzi, hdlc) = &mut self.g3ruh;
            if let Some(f) = hdlc.push(nrzi.decode(scr.descramble(y.re > 0.0))) {
                out.push((format!("BPSK {b} G3RUH"), f));
            }
            let (nrzi, hdlc) = &mut self.plain;
            if let Some(f) = hdlc.push(nrzi.decode(y.re > 0.0)) {
                out.push((format!("BPSK {b} AX.25"), f));
            }
        }
        out.extend(self.ccsds.process(&self.soft).into_iter().map(|p| (format!("BPSK {b} CCSDS"), p)));
        if let Some(a) = &mut self.ao40 {
            out.extend(a.process(&self.diff).into_iter().map(|p| (format!("BPSK {b} AO-40"), p)));
        }
    }
}

/// The event payload for a frame: AX.25 calls when the header reads as one, then hex and text.
pub fn describe(mode: &str, f: &[u8]) -> Value {
    let (mut from, mut to, mut path, mut body) = (String::new(), String::new(), Vec::new(), f);
    if mode == "AFSK 1200" || mode.contains("G3RUH") || mode.contains("AX.25") {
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
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
    let mut v = json!({
        "mode": mode,
        "from": from,
        "to": to,
        "path": path,
        "len": body.len(),
        "hex": hex(body),
        "text": body.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect::<String>(),
    });
    // The whole AX.25 frame too: telemetry layouts (`kaitai`) start at its header.
    if body.len() != f.len() {
        v["frame"] = hex(f).into();
    }
    v
}

struct Cubesat {
    dec: Decimator,
    fm: FmDiscriminator,
    rx: Audio,
    bpsk: Vec<Bpsk>,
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
            bpsk: [1200.0, 2400.0, 4800.0, 9600.0].map(|b| Bpsk::new(rate, b)).into(),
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
        let mut frames = self.rx.process(&self.audio);
        for b in &mut self.bpsk {
            b.process(&self.iq, &mut frames);
        }
        for (mode, f) in frames {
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
        nrz(sdr_dsp::packet::g3ruh_bits(&sdr_ch_aprs::synth::hdlc_bits(frame)), baud, rate)
    }

    /// AX100 ASM+Golay frame: preamble, sync word, length, randomised data + RS parity.
    pub fn ax100(payload: &[u8], baud: f64, rate: f64) -> Vec<f32> {
        nrz(with_preamble(&ax100::synth::golay(ax100::AX100_SYNC, payload, false)).collect(), baud, rate)
    }

    /// AX100 Reed-Solomon mode: the whole bit stream through the G3RUH scrambler.
    pub fn ax100_rs(payload: &[u8], baud: f64, rate: f64) -> Vec<f32> {
        let mut scr = G3ruhScrambler::default();
        nrz(with_preamble(&ax100::synth::rs_mode(payload)).map(|b| scr.scramble(b)).collect(), baud, rate)
    }

    /// U482C: "ASM+Golay" with the convolutional code, as 4800 Bd AFSK audio (peak 1).
    pub fn u482c(payload: &[u8], rate: f64) -> Vec<f32> {
        let (mut ph, mut t, mut out) = (0f64, 0f64, Vec::new());
        for b in with_preamble(&ax100::synth::golay(ax100::U482C_SYNC, payload, true)) {
            let f = if b { U482C_TONES.0 } else { U482C_TONES.1 };
            t += rate / 4800.0;
            while (out.len() as f64) < t {
                ph = (ph + std::f64::consts::TAU * f / rate) % std::f64::consts::TAU;
                out.push(ph.sin() as f32);
            }
        }
        out
    }

    /// BPSK baseband at `rate` (RRC, roll-off 0.35, `rate / baud` rounded) for symbols ±1.
    pub fn bpsk(symbols: &[f32], baud: f64, rate: f64) -> Vec<Complex32> {
        let sps = (rate / baud).round() as usize;
        let mut fir = sdr_dsp::Fir::new(sdr_dsp::rrc_taps(sps as f32, 0.35, 5.0).into_iter().map(|t| Complex32::new(t * sps as f32, 0.0)).collect());
        let mut x: Vec<Complex32> = symbols.iter().chain(&[0.0; 12]).flat_map(|&s| std::iter::once(Complex32::new(s, 0.0)).chain(std::iter::repeat_n(Complex32::default(), sps - 1))).collect();
        fir.process(&mut x);
        x
    }

    /// AX.25 frame (with CRC) → HDLC → NRZI → G3RUH scrambler → BPSK.
    pub fn bpsk_ax25(frame: &[u8], baud: f64, rate: f64) -> Vec<Complex32> {
        let line = sdr_dsp::packet::g3ruh_bits(&sdr_ch_aprs::synth::hdlc_bits(frame));
        bpsk(&line.iter().map(|&b| if b { 1.0 } else { -1.0 }).collect::<Vec<_>>(), baud, rate)
    }

    /// One "CCSDS Concatenated" frame (`data` of 114, 128, 223, 892 or 1115 bytes) as BPSK with the
    /// CCSDS code convention, conventional basis, NRZ-M precoded (as LilacSat-2 sends).
    pub fn bpsk_ccsds(data: &[u8], baud: f64, rate: f64) -> Vec<Complex32> {
        let coded = ccsds::synth::concatenated(&ccsds::synth::rs_frame(data, false), 0, true, 24);
        bpsk(&coded.iter().map(|&b| if b == 1 { 1.0 } else { -1.0 }).collect::<Vec<_>>(), baud, rate)
    }

    /// One AO-40 FEC block (FUNcube) as differential BPSK at 1200 Bd: a 1 keeps the phase.
    pub fn dbpsk_ao40(data: &[u8; 256], rate: f64) -> Vec<Complex32> {
        let mut level = 1.0;
        let syms: Vec<f32> = std::iter::repeat_n(1u8, 200)
            .chain(ao40::encode(data))
            .chain(std::iter::repeat_n(1, 100))
            .map(|b| {
                if b == 0 {
                    level = -level;
                }
                level
            })
            .collect();
        bpsk(&syms, 1200.0, rate)
    }

    fn with_preamble(bytes: &[u8]) -> impl Iterator<Item = bool> + '_ {
        [0xAA; 20].iter().chain(bytes).chain(&[0xAA; 4]).flat_map(|&b| bits(b))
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

    fn noise(x: &mut u32) -> f32 {
        *x ^= *x << 13;
        *x ^= *x >> 17;
        *x ^= *x << 5;
        *x as f32 / u32::MAX as f32 - 0.5
    }

    /// Runs IQ through the channel, with silence (and noise) around it, a carrier offset and
    /// complex noise of `amp` per component.
    fn run(iq: &[Complex32], offset: f32, amp: f32, rate: f32) -> Vec<Value> {
        let mut x = 7u32;
        let mut ph = 0f32;
        let mut iq: Vec<Complex32> = std::iter::repeat_n(Complex32::default(), 4000)
            .chain(iq.iter().copied())
            .chain(std::iter::repeat_n(Complex32::default(), 30_000))
            .map(|s| {
                ph = (ph + std::f32::consts::TAU * offset / rate) % std::f32::consts::TAU;
                s * Complex32::from_polar(1.0, ph) + Complex32::new(noise(&mut x), noise(&mut x)) * amp
            })
            .collect();
        let mut ch = CubesatPlugin.create(Value::Null, rate as f64).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks_mut(4096) {
            ch.process(c, &mut out);
        }
        out.events.into_iter().map(|e| e.payload).collect()
    }

    /// FM-modulates `audio` (±1 → ±`dev` Hz) with a carrier offset and noise, and decodes it.
    fn off_air(audio: &[f32], dev: f32, offset: f32, rate: f32) -> Vec<Value> {
        let mut ph = 0f32;
        let iq: Vec<Complex32> = audio
            .iter()
            .map(|a| {
                ph = (ph + std::f32::consts::TAU * dev * a / rate) % std::f32::consts::TAU;
                Complex32::from_polar(1.0, ph)
            })
            .collect();
        run(&iq, offset, 0.3, rate)
    }

    fn hex(p: &Value) -> Vec<u8> {
        p["hex"].as_str().unwrap().split(' ').map(|h| u8::from_str_radix(h, 16).unwrap()).collect()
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
        assert_eq!(hex(&ev[0]), payload);
    }

    #[test]
    fn ax100_reed_solomon_mode_4800() {
        let payload: Vec<u8> = (0..40u8).map(|i| i ^ 0x3C).collect();
        let ev = off_air(&synth::ax100_rs(&payload, 4800.0, 96_000.0), 3_000.0, 500.0, 96_000.0);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0]["mode"], "AX100 RS 4800");
        assert_eq!(hex(&ev[0]), payload);
    }

    #[test]
    fn u482c_afsk_4800() {
        let payload = b"\x01\x02GOMX-1 style beacon".to_vec();
        let ev = off_air(&synth::u482c(&payload, 48_000.0), 3_000.0, 300.0, 48_000.0);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0]["mode"], "U482C 4800");
        assert_eq!(hex(&ev[0]), payload);
    }

    #[test]
    fn bpsk_ax25_9600_and_1200() {
        for baud in [9600.0, 1200.0] {
            let f = frame("OZ7SAT", "CQ", &[], "BPSK beacon");
            let ev = run(&synth::bpsk_ax25(&f, baud, 48_000.0), 150.0, 0.15, 48_000.0);
            assert_eq!(ev.len(), 1, "{baud}: {ev:?}");
            assert_eq!(ev[0]["mode"], format!("BPSK {baud} G3RUH"));
            assert_eq!((ev[0]["from"].as_str(), ev[0]["text"].as_str()), (Some("OZ7SAT"), Some("BPSK beacon")));
        }
    }

    #[test]
    fn bpsk_ccsds_concatenated_9600() {
        let data: Vec<u8> = (0..114).map(|i| (i * 11 + 1) as u8).collect();
        let ev = run(&synth::bpsk_ccsds(&data, 9600.0, 48_000.0), -400.0, 0.15, 48_000.0);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0]["mode"], "BPSK 9600 CCSDS");
        assert_eq!(hex(&ev[0]), data);
    }

    #[test]
    fn dbpsk_ao40_1200() {
        let data: [u8; 256] = std::array::from_fn(|i| (i * 7) as u8);
        let ev = run(&synth::dbpsk_ao40(&data, 48_000.0), 120.0, 0.2, 48_000.0);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0]["mode"], "BPSK 1200 AO-40");
        assert_eq!(hex(&ev[0]), data);
    }

    #[test]
    fn noise_alone_decodes_nothing() {
        assert!(run(&vec![Complex32::default(); 200_000], 0.0, 0.5, 48_000.0).is_empty());
    }

    /// FM-demodulated 16-bit mono WAVs from daniestevez/satellite-recordings, e.g. `us01.wav`
    /// (9600 G3RUH), `swiatowid-ax25.wav` (1200 AFSK), `suomi_100.wav` (AX100):
    /// `RUSTSDR_CUBESAT_WAV=path cargo test -p sdr-ch-cubesat real_recording -- --ignored --nocapture`;
    /// `RUSTSDR_CUBESAT_MIN=n` asks for at least n frames (testdata/golden.sh). For BPSK in SSB audio
    /// (`ao73.wav`, `by701.wav`) `RUSTSDR_CUBESAT_BPSK=baud:carrier_hz` runs that BPSK receiver
    /// instead, on the audio mixed down from the carrier.
    #[test]
    #[ignore]
    fn real_recording() {
        let var = "RUSTSDR_CUBESAT_WAV";
        let wav = std::fs::read(std::env::var(var).unwrap_or_else(|_| panic!("set {var}"))).unwrap();
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
        let audio: Vec<f32> = data.as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b) as f32 / 32768.0).collect();
        let got: Vec<Frame> = if let Ok(v) = std::env::var("RUSTSDR_CUBESAT_BPSK") {
            let (baud, hz) = v.split_once(':').map(|(b, h)| (b.parse::<f64>().unwrap(), h.parse::<f64>().unwrap())).unwrap();
            let mut rx = Bpsk::new(rate, baud);
            let iq: Vec<Complex32> =
                audio.iter().enumerate().map(|(i, &a)| sdr_dsp::cis(-std::f64::consts::TAU * hz * i as f64 / rate) * a).collect();
            let mut out = Vec::new();
            iq.chunks(4096).for_each(|c| rx.process(c, &mut out));
            out
        } else {
            let mut rx = Audio::new(rate);
            audio.chunks(4096).flat_map(|c| rx.process(c)).collect()
        };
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
