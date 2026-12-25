//! Aviation navaids, receive-only: VOR beacons (108–118 MHz) and ILS localizers (108.1–111.95 MHz)
//! and glideslopes (329–335 MHz).
//!
//! The AM envelope is read once a second. VOR: a 30 Hz tone whose phase turns with the direction
//! (variable), and a 9960 Hz subcarrier swung ±480 Hz by a 30 Hz tone of fixed phase (reference);
//! the radial FROM the station is the reference phase minus the variable phase. ILS: 90 Hz and
//! 150 Hz tones; DDM = depth of the 90 Hz tone − depth of the 150 Hz tone. Both key a Morse ident
//! on a 1020 Hz tone, read with [`sdr_dsp::cw::CwDecoder`].
//!
//! Ported from SDRangel `plugins/channelrx/demodvor/vordemodsink.cpp` and
//! `plugins/channelrx/demodils/ilsdemodsink.cpp` (GPL-3.0-or-later, © Edouard Griffiths F4EXB and
//! Jon Beniston M7RCE): 30 Hz phases over one second, depths as tone amplitude over the carrier;
//! cross-checked against martinber/vor-python-decoder `decoder.py` (MIT, © Martín Bernardi).
//!
//! Emits one `vor` event a second while a navaid is heard: `type` "vor" with `radial_deg` (magnetic,
//! FROM the station, averaged over 5 s; also as `radial`) and `quality` (0–1, how steady those 5 s
//! were), or `type` "localizer" / "glideslope" (by the summed depth, 40 % or 80 %) with `ddm` and
//! `sdm`; and `ident`, the Morse word heard most often, and `freq_hz` (the setting, null if unset).
//!
//! Settings `{freq_hz}`: the RF frequency, set by the host, only echoed in the events.

use num_complex::{Complex32, Complex64};
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::audio::Biquad;
use sdr_dsp::cw::CwDecoder;
use sdr_dsp::{Decimator, Nco};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::f64::consts::TAU;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(VorPlugin);
}

pub const SUBCARRIER_HZ: f64 = 9960.0;
pub const REF_DEVIATION_HZ: f64 = 480.0;
pub const IDENT_HZ: f64 = 1020.0;
/// Rate the envelope is read at: holds the 30, 90 and 150 Hz tones and the ident.
const WORK_RATE: f64 = 4_000.0;
/// Seconds of radials behind the reported one.
const AVERAGE: usize = 5;

struct VorPlugin;

impl RxChannelPlugin for VorPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        // The subcarrier puts AM sidebands ±10.4 kHz out; 40 kS/s keeps them clear of the edges.
        ChannelDescriptor { id: "vor", name: "VOR / ILS navaids", min_sample_rate: 40_000.0 }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let mut ch = Vor::new(input_rate);
        ch.set_settings(settings)?;
        Ok(Box::new(ch))
    }
}

pub struct Vor {
    freq_hz: Option<f64>,
    rate: f64,
    nco: Nco,
    /// Same factor for both: their delays cancel in the phase comparison.
    dec_env: Decimator,
    dec_sub: Decimator,
    buf: Vec<Complex32>,
    sub_in: Vec<Complex32>,
    env: Vec<Complex32>,
    sub: Vec<Complex32>,
    /// Working-rate samples before the current second: the time base of the 30 Hz phases.
    k0: u64,
    /// This second's envelope, subcarrier FM (Hz) and subcarrier magnitude.
    block: Vec<f32>,
    fm: Vec<f32>,
    sub_mag: f64,
    prev: Complex32,
    radials: VecDeque<Complex64>,
    // Ident: the envelope's 1020 Hz tone mixed to 0 Hz.
    dc: f32,
    lp: [Biquad; 2],
    tone: Vec<Complex32>,
    cw: CwDecoder,
    morse: String,
}

impl Vor {
    pub fn new(input_rate: f64) -> Self {
        let factor = ((input_rate / WORK_RATE).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        Self {
            freq_hz: None,
            rate,
            nco: Nco::new(SUBCARRIER_HZ, input_rate),
            dec_env: Decimator::new(factor),
            dec_sub: Decimator::new(factor),
            buf: Vec::new(),
            sub_in: Vec::new(),
            env: Vec::new(),
            sub: Vec::new(),
            k0: 0,
            block: Vec::new(),
            fm: Vec::new(),
            sub_mag: 0.0,
            prev: Complex32::new(1.0, 0.0),
            radials: VecDeque::new(),
            dc: 0.0,
            lp: [Biquad::lowpass(rate, 25.0, 0.707), Biquad::lowpass(rate, 25.0, 0.707)],
            tone: Vec::new(),
            cw: CwDecoder::new(rate),
            morse: String::new(),
        }
    }

    /// Feeds IQ centred on the carrier; returns one reading per completed second.
    pub fn process(&mut self, iq: &[Complex32]) -> Vec<Value> {
        self.buf.clear();
        self.buf.extend(iq.iter().map(|s| Complex32::new(s.norm(), 0.0)));
        self.sub_in.clear();
        self.sub_in.extend_from_slice(&self.buf);
        self.nco.mix(&mut self.sub_in);
        self.env.clear();
        self.dec_env.process(&self.buf, &mut self.env);
        self.sub.clear();
        self.dec_sub.process(&self.sub_in, &mut self.sub);
        let n = self.rate.round() as usize;
        let mut out = Vec::new();
        self.tone.clear();
        for i in 0..self.env.len().min(self.sub.len()) {
            let (e, z) = (self.env[i].re, self.sub[i]);
            let t = (self.k0 + self.block.len() as u64) as f64 / self.rate;
            self.dc += (e - self.dc) * 0.005;
            let x = sdr_dsp::cis(-TAU * IDENT_HZ * t) * (e - self.dc);
            self.tone.push(Complex32::new(self.lp[0].run(x.re), self.lp[1].run(x.im)));
            self.block.push(e);
            self.fm.push((z * self.prev.conj()).arg() * (self.rate / TAU) as f32);
            self.prev = z;
            self.sub_mag += z.norm() as f64;
            if self.block.len() == n {
                out.extend(self.second());
                self.k0 += n as u64;
                self.block.clear();
                self.fm.clear();
                self.sub_mag = 0.0;
            }
        }
        self.cw.process(&self.tone);
        let text = self.cw.take_text();
        // Idents are keyed at about 7 WPM; noise reads as fast dits.
        if self.cw.wpm < 15.0 {
            self.morse.push_str(&text);
        }
        if self.morse.len() > 80 {
            let cut = (self.morse.len() - 60..).find(|&i| self.morse.is_char_boundary(i)).unwrap_or(0);
            self.morse.drain(..cut);
        }
        out
    }

    /// The reading of the second just completed, if a navaid is heard.
    fn second(&mut self) -> Option<Value> {
        let n = self.block.len() as f64;
        let carrier = self.block.iter().map(|&e| e as f64).sum::<f64>() / n;
        if carrier <= 0.0 {
            return None;
        }
        let t0 = self.k0 as f64 / self.rate;
        let depth = |x: Complex64, gain: f64| 2.0 * x.norm() / gain / carrier;
        let var = dft(&self.block, 30.0, t0, self.rate, false);
        // Each FM sample is the phase step from the sample before: half a sample earlier.
        let refr = dft(&self.fm, 30.0, t0 - 0.5 / self.rate, self.rate, false);
        let ref_dev = 2.0 * refr.norm() / n;
        let sub_depth = 2.0 * self.sub_mag / n / carrier;
        let var_depth = depth(var, n);
        let ident = ident(&self.morse);
        if sub_depth > 0.1 && var_depth > 0.1 && (200.0..800.0).contains(&ref_dev) {
            // Variable lags reference by the radial.
            self.radials.push_back(Complex64::from_polar(1.0, refr.arg() - var.arg()));
            if self.radials.len() > AVERAGE {
                self.radials.pop_front();
            }
            let mean = self.radials.iter().sum::<Complex64>() / self.radials.len() as f64;
            let radial = mean.arg().to_degrees().rem_euclid(360.0);
            return Some(json!({
                "type": "vor",
                "freq_hz": self.freq_hz,
                "radial": radial,
                "radial_deg": radial,
                "quality": mean.norm(),
                "var_depth": var_depth,
                "ref_dev_hz": ref_dev,
                "ident": ident,
            }));
        }
        self.radials.clear();
        // ICAO lets each tone be 2.5 % off: take the strongest reading across that span.
        let hann_gain = n / 2.0;
        let tone = |f: f64| {
            (-10..=10)
                .map(|k| depth(dft(&self.block, f * (1.0 + k as f64 * 0.0025), t0, self.rate, true), hann_gain))
                .fold(0.0, f64::max)
        };
        let (d90, d150) = (tone(90.0), tone(150.0));
        let sdm = d90 + d150;
        (sdm > 0.25).then(|| {
            json!({
                "type": if sdm > 0.6 { "glideslope" } else { "localizer" },
                "freq_hz": self.freq_hz,
                "ddm": d90 - d150,
                "sdm": sdm,
                "depth90": d90,
                "depth150": d150,
                "ident": ident,
            })
        })
    }
}

/// Fourier coefficient of `x` at `f` Hz, with the phase taken against absolute time (`t0` is the
/// time of `x[0]`); mean removed; Hann-windowed when `hann`.
fn dft(x: &[f32], f: f64, t0: f64, rate: f64, hann: bool) -> Complex64 {
    let mean = x.iter().map(|&v| v as f64).sum::<f64>() / x.len().max(1) as f64;
    let step = Complex64::from_polar(1.0, -TAU * f / rate);
    let mut ph = Complex64::from_polar(1.0, -TAU * f * t0);
    let mut acc = Complex64::default();
    for (i, &v) in x.iter().enumerate() {
        let w = if hann { 0.5 - 0.5 * (TAU * i as f64 / x.len() as f64).cos() } else { 1.0 };
        acc += ph * (w * (v as f64 - mean));
        ph *= step;
    }
    acc
}

/// The finished Morse word (2–5 letters or digits) heard most often; a 2-letter word only once
/// heard twice. The latest wins a tie.
fn ident(morse: &str) -> String {
    let done = &morse[..morse.rfind(' ').unwrap_or(0)];
    let words: Vec<&str> = done
        .split_whitespace()
        .filter(|w| (2..=5).contains(&w.len()) && w.chars().all(|c| c.is_ascii_alphanumeric()))
        .collect();
    words
        .iter()
        .rev()
        .map(|w| (w, words.iter().filter(|v| v == &w).count()))
        .filter(|&(w, n)| n >= 2 || w.len() >= 3)
        .max_by_key(|&(_, n)| n)
        .map_or(String::new(), |(w, _)| w.to_string())
}

impl RxChannel for Vor {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        for p in Vor::process(self, iq) {
            out.events.push(PluginEvent { source: 0, kind: "vor".into(), payload: p });
        }
    }

    fn settings(&self) -> Value {
        json!({ "freq_hz": self.freq_hz })
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        match settings {
            Value::Null => Ok(()),
            Value::Object(m) if m.keys().all(|k| k == "freq_hz") => {
                self.freq_hz = m.get("freq_hz").and_then(Value::as_f64).filter(|&f| f > 0.0);
                Ok(())
            }
            _ => Err(Error::InvalidArgument("vor takes only freq_hz".into())),
        }
    }
}

/// AM envelopes (around 1) for tests and the demo radio, with `ident` keyed at 7 WPM and repeated.
pub mod synth {
    use super::*;

    fn with_ident(ident: &str, secs: f64, rate: f64, f: impl Fn(f64) -> f64) -> Vec<f32> {
        let key = sdr_dsp::cw::keying(ident, 7.0, rate);
        (0..(secs * rate) as usize)
            .map(|i| {
                let t = i as f64 / rate;
                let k = if key[i % key.len()] { 0.1 * (TAU * IDENT_HZ * t).cos() } else { 0.0 };
                (1.0 + f(t) + k) as f32
            })
            .collect()
    }

    /// A VOR seen on `radial` (degrees FROM the station): 30 % variable and subcarrier depth.
    pub fn vor(radial: f64, ident: &str, secs: f64, rate: f64) -> Vec<f32> {
        let (w, th) = (TAU * 30.0, radial.to_radians());
        let beta = REF_DEVIATION_HZ / 30.0;
        with_ident(ident, secs, rate, |t| {
            0.3 * (w * t - th).cos() + 0.3 * (TAU * SUBCARRIER_HZ * t + beta * (w * t).sin()).cos()
        })
    }

    /// An ILS localizer (`sdm` 0.4) or glideslope (`sdm` 0.8) at `ddm`.
    pub fn ils(ddm: f64, sdm: f64, ident: &str, secs: f64, rate: f64) -> Vec<f32> {
        let (d90, d150) = ((sdm + ddm) / 2.0, (sdm - ddm) / 2.0);
        with_ident(ident, secs, rate, |t| d90 * (TAU * 90.0 * t).sin() + d150 * (TAU * 150.0 * t).sin())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `env` as IQ at `rate` with a carrier `offset` Hz off and noise of amplitude `noise`.
    fn iq(env: &[f32], rate: f64, offset: f64, noise: f32) -> Vec<Complex32> {
        let mut x = 0x2468_ACE1u32;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        env.iter()
            .enumerate()
            .map(|(i, &a)| sdr_dsp::cis(TAU * offset * i as f64 / rate) * a + Complex32::new(noise * rnd(), noise * rnd()))
            .collect()
    }

    fn run(iq: &[Complex32], rate: f64) -> Vec<Value> {
        let mut v = Vor::new(rate);
        iq.chunks(4_801).flat_map(|c| v.process(c)).collect()
    }

    fn angle_diff(a: f64, b: f64) -> f64 {
        ((a - b + 540.0).rem_euclid(360.0) - 180.0).abs()
    }

    #[test]
    fn vor_radials() {
        for (radial, rate) in [(0.0, 48_000.0), (37.0, 40_000.0), (90.0, 48_000.0), (123.0, 40_000.0), (180.0, 96_000.0), (270.0, 96_000.0), (359.5, 48_000.0)] {
            let ev = run(&iq(&synth::vor(radial, "CPH", 6.0, rate), rate, 150.0, 0.3), rate);
            let last = ev.last().expect("a reading");
            assert_eq!(last["type"], "vor", "{last}");
            let got = last["radial_deg"].as_f64().unwrap();
            assert!(angle_diff(got, radial) < 1.0, "radial {radial}: read {got}");
            assert!(last["quality"].as_f64().unwrap() > 0.99, "{last}");
            assert!((last["ref_dev_hz"].as_f64().unwrap() - 480.0).abs() < 20.0, "{last}");
        }
    }

    #[test]
    fn vor_ident() {
        let rate = 48_000.0;
        let ev = run(&iq(&synth::vor(45.0, "KAS", 25.0, rate), rate, 0.0, 0.2), rate);
        assert_eq!(ev.last().unwrap()["ident"], "KAS", "{:?}", ev.last());
    }

    #[test]
    fn events_carry_the_frequency_setting() {
        let rate = 48_000.0;
        let mut ch = VorPlugin.create(json!({ "freq_hz": 114.5e6 }), rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq(&synth::vor(37.0, "RSD", 3.0, rate), rate, 0.0, 0.2).chunks(4_801) {
            RxChannel::process(ch.as_mut(), c, &mut out);
        }
        let last = &out.events.last().expect("a reading").payload;
        assert_eq!(last["freq_hz"], 114.5e6);
        assert!(angle_diff(last["radial_deg"].as_f64().unwrap(), 37.0) < 1.0, "{last}");
        assert!(ch.set_settings(json!({ "preset": "x" })).is_err());
        assert!(VorPlugin.create(Value::Null, rate).is_ok());
    }

    #[test]
    fn ils_ddm() {
        let rate = 48_000.0;
        for (ddm, sdm, kind) in [(0.0, 0.4, "localizer"), (0.093, 0.4, "localizer"), (-0.155, 0.4, "localizer"), (0.0875, 0.8, "glideslope"), (-0.04, 0.8, "glideslope")] {
            let ev = run(&iq(&synth::ils(ddm, sdm, "IKS", 4.0, rate), rate, -300.0, 0.3), rate);
            let last = ev.last().expect("a reading");
            assert_eq!(last["type"], kind, "{last}");
            let got = last["ddm"].as_f64().unwrap();
            assert!((got - ddm).abs() < 0.005, "ddm {ddm}: read {got}");
        }
    }

    #[test]
    fn ils_ident() {
        let rate = 48_000.0;
        let ev = run(&iq(&synth::ils(0.02, 0.4, "IKS", 30.0, rate), rate, 0.0, 0.2), rate);
        assert_eq!(ev.last().unwrap()["ident"], "IKS", "{:?}", ev.last());
    }

    #[test]
    fn noise_and_plain_carrier_read_nothing() {
        let rate = 48_000.0;
        assert!(run(&iq(&vec![0.0; 192_000], rate, 0.0, 1.0), rate).is_empty());
        assert!(run(&iq(&vec![1.0; 192_000], rate, 50.0, 0.3), rate).is_empty());
    }

    #[test]
    fn ident_word() {
        assert_eq!(ident("CPH CPH CP"), "CPH");
        assert_eq!(ident("E CPH T CPH *PH "), "CPH");
        assert_eq!(ident("CPH"), "");
        assert_eq!(ident("EE KAS "), "KAS");
        assert_eq!(ident("EE "), "");
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&VorPlugin);
    }

    /// A real recording as a PCM WAV (8 or 16 bit): AM-demodulated audio (martinber/vor-python-decoder
    /// `samples/*.wav`; these read about 22° below the bearings in their names because the
    /// recording's AM demodulator removed DC with a first-order high-pass near 13 Hz, seen in the
    /// noise floor's roll-off below 15 Hz, which advances the AM 30 Hz tone by atan(13/30) ≈ 23°
    /// and leaves the 9960 Hz subcarrier alone; IQ input has no such filter), or with `RUSTSDR_VOR_IQ=1` a stereo I/Q file (sigidwiki `Vor_IQ.zip`):
    /// `RUSTSDR_VOR_WAV=path cargo test -p sdr-ch-vor real_vor_recording -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_vor_recording() {
        let path = std::env::var("RUSTSDR_VOR_WAV").expect("set RUSTSDR_VOR_WAV");
        let b = std::fs::read(path).unwrap();
        let channels = u16::from_le_bytes([b[22], b[23]]) as usize;
        let rate = u32::from_le_bytes(b[24..28].try_into().unwrap()) as f64;
        let bits = u16::from_le_bytes([b[34], b[35]]);
        let data = b.windows(4).position(|w| w == b"data").unwrap() + 8;
        let x: Vec<f32> = if bits == 8 {
            b[data..].iter().map(|&v| (v as f32 - 127.5) / 128.0).collect()
        } else {
            b[data..].as_chunks::<2>().0.iter().map(|&s| i16::from_le_bytes(s) as f32 / 32768.0).collect()
        };
        let iq: Vec<Complex32> = if std::env::var("RUSTSDR_VOR_IQ").is_ok_and(|v| v == "1") {
            x.as_chunks::<2>().0.iter().map(|s| Complex32::new(s[0], s[1])).collect()
        } else {
            // AC-coupled audio of the first channel: put it back on a carrier.
            let audio: Vec<f32> = x.iter().step_by(channels).copied().collect();
            let peak = audio.iter().fold(0f32, |m, &v| m.max(v.abs()));
            audio.iter().map(|&v| Complex32::new(1.0 + 0.5 * v / peak, 0.0)).collect()
        };
        let ev = run(&iq, rate.max(40_000.0));
        for e in &ev {
            println!("{e}");
        }
        assert!(!ev.is_empty());
    }
}
