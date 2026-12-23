//! The ATS-Mini pocket receiver (ESP32-S3 + SI4732) as a source.
//!
//! It gives analog audio only: its headphone output goes into a sound card's input, and the audio
//! becomes IQ centred on the radio's dial. The analytic signal (a Hilbert transform at the sound
//! card's rate) puts audio at f Hz on dial + f in USB, AM and FM (where the audio is already
//! demodulated), and its conjugate on dial − f in LSB, so the spectrum shows the radio's passband,
//! about 3 kHz, the right way round. The IQ is then raised to a whole multiple of the card's rate of
//! at least 250 kS/s, the rate the app's receivers start from; decoders then run on it as on any
//! radio. The sound is already demodulated, and the settings say so (`narrow.demodulated`): the
//! session's receivers then play it as one sideband whatever their mode, since an AM or FM
//! demodulator would garble it.
//!
//! Its USB serial remote (see [`proto`]) tells the dial, band, mode, RSSI and SNR, follows the knob,
//! and tunes from the app. Every tune sets the band, then the mode last asked for (the app's
//! receiver's), then the dial. Without it (the remote is off, or old firmware) the source still
//! runs: the dial and mode are typed by hand.
//!
//! Ids: `atsmini://PORT?audio=NAME` (no audio: the default sound input), `atsmini://demo` for the
//! demo ATS-Mini: a simulated receiver on a mock port, playing the demo radio's band.

#![cfg_attr(target_arch = "wasm32", allow(unused))]

pub mod link;
pub mod mock;
pub mod proto;
#[cfg(not(target_arch = "wasm32"))]
pub mod serial;

use link::{Link, State};
use proto::Mode;
use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_dsp::Resampler;
use sdr_dsp::filter::Hilbert;
use sdr_plugin_api::{DevicePlugin, Registry};
use serde_json::json;
use std::sync::{Arc, Mutex};

pub const DRIVER: &str = "atsmini";
pub const LABEL: &str = "ATS-Mini (USB serial + sound card)";
pub const DEMO: &str = "atsmini://demo";
/// Hilbert taps: at 48 kHz the mirror of a 1 kHz tone is more than 30 dB down.
const HILBERT_TAPS: usize = 255;
/// The dial before the radio tells it, or typed by hand.
const START_HZ: f64 = 7_074_000.0;
/// The IQ rate at least: the app's receiver channel needs it.
const MIN_RATE: f64 = 250_000.0;
/// The radio's audio: about 3 kHz beside the dial.
const PASSBAND_HZ: f64 = 3_000.0;

/// Audio to IQ: the analytic signal at the sound card's rate, then raised by a whole factor to at
/// least [`MIN_RATE`].
struct ToIq {
    audio_rate: f64,
    up: usize,
    hilbert: Hilbert,
    /// The same resampler for I and Q keeps them aligned.
    re: Resampler,
    im: Resampler,
    iq: Vec<Complex32>,
    parts: [Vec<f32>; 4],
}

impl ToIq {
    fn new(audio_rate: f64) -> Self {
        let up = ((MIN_RATE / audio_rate).ceil() as usize).max(1);
        let out = audio_rate * up as f64;
        Self {
            audio_rate,
            up,
            hilbert: Hilbert::new(HILBERT_TAPS),
            re: Resampler::new(audio_rate, out),
            im: Resampler::new(audio_rate, out),
            iq: Vec::new(),
            parts: Default::default(),
        }
    }

    fn rate(&self) -> f64 {
        self.audio_rate * self.up as f64
    }

    /// Appends the IQ for `audio` to `out`: audio f at +f, or at −f when `lsb`.
    fn push(&mut self, audio: &[f32], lsb: bool, out: &mut Vec<Complex32>) {
        self.iq.clear();
        self.hilbert.process(audio, &mut self.iq);
        self.parts.iter_mut().for_each(Vec::clear);
        let [i, q, ri, rq] = &mut self.parts;
        let sign = if lsb { -1.0 } else { 1.0 };
        i.extend(self.iq.iter().map(|z| z.re));
        q.extend(self.iq.iter().map(|z| sign * z.im));
        self.re.process(i, ri);
        self.im.process(q, rq);
        out.extend(ri.iter().zip(rq.iter()).map(|(&a, &b)| Complex32::new(a, b)));
    }
}

pub fn register(reg: &mut Registry) {
    reg.add_device(AtsMiniDevices);
}

/// The id for a port (or "demo") and a sound input (`None`: the system default).
pub fn id(port: &str, audio: Option<&str>) -> String {
    match audio {
        Some(a) => format!("atsmini://{port}?audio={a}"),
        None => format!("atsmini://{port}"),
    }
}

/// (port, sound input) of an id.
fn parse_id(id: &str) -> (String, Option<String>) {
    let rest = id.strip_prefix("atsmini://").unwrap_or(id);
    let (port, audio) = rest.split_once("?audio=").map_or((rest, None), |(p, a)| (p, Some(a.to_string())));
    (port.to_string(), audio.filter(|a| !a.is_empty()))
}

pub struct AtsMiniDevices;

impl DevicePlugin for AtsMiniDevices {
    fn id(&self) -> &'static str {
        DRIVER
    }

    fn enumerate(&self) -> Vec<DeviceInfo> {
        #[cfg(not(target_arch = "wasm32"))]
        return serial::ports()
            .into_iter()
            .filter(|p| p.1)
            .map(|(port, _)| DeviceInfo { driver: DRIVER.into(), id: id(&port, None), label: format!("{LABEL} · {port}") })
            .collect();
        #[cfg(target_arch = "wasm32")]
        Vec::new()
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        let (port, audio) = parse_id(&info.id);
        if port == "demo" {
            let mut d = AtsMini::demo();
            d.clock = Clock::Samples(Some(web_time::Instant::now()));
            return Ok(Box::new(d));
        }
        #[cfg(not(target_arch = "wasm32"))]
        return Ok(Box::new(AtsMini::open(&port, audio)?));
        // shortcut: the browser has no sound-card capture for IQ yet (rawiq neither); WebSerial
        // alone would only give the dial. Add both together.
        #[cfg(target_arch = "wasm32")]
        Err(Error::Device("the ATS-Mini needs the desktop app (sound card input); the browser has only the demo ATS-Mini".into()))
    }
}

enum Clock {
    Wall(web_time::Instant),
    /// The demo runs on its own sample time: its sound comes in real time from this instant, as a
    /// sound card's does (the app's demo; decoders such as FT8 keep to the clock), or as fast as it
    /// is read (`None`, tests).
    Samples(Option<web_time::Instant>),
}

enum Audio {
    #[cfg(not(target_arch = "wasm32"))]
    Card(native::Capture),
    Demo(Box<demo::DemoAudio>),
}

pub struct AtsMini {
    info: DeviceInfo,
    port: String,
    audio_name: Option<String>,
    link: Link,
    audio: Audio,
    conv: ToIq,
    real: Vec<f32>,
    /// IQ made and not yet read.
    pending: Vec<Complex32>,
    clock: Clock,
    /// Audio samples read so far.
    samples: u64,
    /// The dial and mode typed by hand while the remote is silent.
    manual_hz: f64,
    manual_mode: Mode,
    /// The mode last asked for (the app's receiver's): every tune goes there, as far as the band
    /// allows ([`proto::mode_at`]); `None`: the band's usual mode.
    want: Option<Mode>,
}

impl AtsMini {
    fn new(info: DeviceInfo, port: String, audio_name: Option<String>, link: Link, audio: Audio, rate: f64, clock: Clock) -> Self {
        Self {
            info,
            port,
            audio_name,
            link,
            audio,
            conv: ToIq::new(rate),
            real: Vec::new(),
            pending: Vec::new(),
            clock,
            samples: 0,
            manual_hz: START_HZ,
            manual_mode: Mode::Usb,
            want: None,
        }
    }

    /// The demo ATS-Mini: the simulated firmware (2.51, which sets the dial with `F`) on a mock
    /// port, the demo radio's band as its audio.
    pub fn demo() -> Self {
        let mut m = mock::Mock::default();
        (m.version, m.layout) = (251, proto::Layout::Fields15);
        let radio = mock::Mock::shared(m);
        let link = Link::new(Box::new(mock::MockPort(radio.clone())), 0.0);
        let info = DeviceInfo { driver: DRIVER.into(), id: DEMO.into(), label: "Demo ATS-Mini".into() };
        Self::new(info, "demo".into(), None, link, Audio::Demo(Box::new(demo::DemoAudio::new(radio))), demo::RATE, Clock::Samples(None))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open(port: &str, audio: Option<String>) -> Result<Self> {
        let (capture, rate) = native::Capture::open(audio.as_deref())?;
        let link = Link::new(serial::open(port).map_err(Error::Device)?, 0.0);
        let info = DeviceInfo { driver: DRIVER.into(), id: id(port, audio.as_deref()), label: format!("ATS-Mini {port}") };
        Ok(Self::new(info, port.into(), audio, link, Audio::Card(capture), rate, Clock::Wall(web_time::Instant::now())))
    }

    fn live(&self) -> Option<&proto::Status> {
        (self.link.state() == State::Live).then_some(self.link.status.as_ref()).flatten()
    }

    /// The radio's mode, or the one picked by hand.
    pub fn mode(&self) -> Mode {
        self.live().map_or(self.manual_mode, |s| s.mode)
    }

    /// The demo's simulated receiver (tests turn its knob).
    pub fn demo_radio(&self) -> Option<Arc<Mutex<mock::Mock>>> {
        match &self.audio {
            Audio::Demo(d) => Some(d.radio.clone()),
            #[cfg(not(target_arch = "wasm32"))]
            Audio::Card(_) => None,
        }
    }
}

impl Device for AtsMini {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn sample_rate(&self) -> f64 {
        self.conv.rate()
    }
    fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
        if hz != self.conv.rate() {
            return Err(Error::InvalidArgument("the ATS-Mini's rate is its sound card's".into()));
        }
        Ok(())
    }
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        proto::RANGES.to_vec()
    }
    /// The radio's dial; while it tunes, where it is heading.
    fn frequency(&self) -> f64 {
        let Some(st) = self.live() else { return self.manual_hz };
        self.link.target().and_then(|t| t.0).unwrap_or(st.dial_hz)
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        self.manual_hz = hz;
        if self.live().is_some() {
            self.link.tune(Some(hz), Some(proto::mode_at(hz, self.want)));
        }
        Ok(())
    }
    fn settings(&self) -> serde_json::Value {
        let st = self.live();
        let pass = if self.mode() == Mode::Lsb { [-PASSBAND_HZ, 0.0] } else { [0.0, PASSBAND_HZ] };
        json!({
            // The session sends these settings on twice a second: they carry the meter.
            "live": true,
            // Scans step its dial and wait for it (sdr_core::Narrow).
            "narrow": {
                "passband_hz": pass,
                "tuning": self.link.target().is_some(),
                "tunable": st.is_some(),
                // The radio demodulates: its sound is played as it comes, whatever the receiver's mode.
                "demodulated": true,
                "mode": st.map(|s| s.mode.name()),
                "level_db": st.map(|s| s.rssi_dbuv),
                "snr_db": st.and_then(|s| s.snr_db),
            },
            "atsmini": {
                "port": self.port,
                "audio_input": self.audio_name,
                "link": self.link.state().name(),
                "message": self.link.message,
                "firmware": st.map(|s| s.firmware()),
                "band": st.map(|s| s.band.clone()),
                "mode": self.mode().name(),
                "dial_hz": st.map_or(self.manual_hz, |s| s.dial_hz),
                "rssi_dbuv": st.map(|s| s.rssi_dbuv),
                "snr_db": st.and_then(|s| s.snr_db),
                "tuning": self.link.target().is_some(),
            }
        })
    }
    /// `{"atsmini": {"set_mode": "LSB"}}` (or `"narrow"` for `"atsmini"`, as the app sends it; null:
    /// the band's usual mode from the next tune on) and `{"atsmini": {"set_audio_input": NAME or
    /// null}}`; write-only keys, so an echo of [`Device::settings`] changes nothing.
    fn set_settings(&mut self, v: serde_json::Value) -> Result<()> {
        let a = &v["atsmini"];
        if let Some(m) = a.get("set_mode").or_else(|| v["narrow"].get("set_mode")) {
            self.want = match m {
                serde_json::Value::Null => None,
                m => Some(m.as_str().and_then(Mode::parse).ok_or_else(|| Error::InvalidArgument(format!("set_mode is FM, LSB, USB or AM, not {m}")))?),
            };
            if let Some(m) = self.want {
                self.manual_mode = m;
                if self.live().is_some() {
                    self.link.tune(None, Some(proto::mode_at(self.frequency(), Some(m))));
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(name) = a.get("set_audio_input")
            && let Audio::Card(_) = self.audio
        {
            let name = name.as_str().map(str::to_string);
            let (capture, rate) = native::Capture::open(name.as_deref())?;
            (self.audio, self.conv, self.audio_name) = (Audio::Card(capture), ToIq::new(rate), name);
            self.pending.clear();
            self.info.id = id(&self.port, self.audio_name.as_deref());
        }
        Ok(())
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        let now = match &self.clock {
            Clock::Wall(t0) => t0.elapsed().as_secs_f64(),
            Clock::Samples(_) => self.samples as f64 / self.conv.audio_rate,
        };
        if let Some(radio) = self.demo_radio() {
            radio.lock().unwrap_or_else(|e| e.into_inner()).tick(now);
        }
        self.link.poll(now);
        let due = match &self.clock {
            Clock::Samples(Some(t0)) => (t0.elapsed().as_secs_f64() * self.conv.audio_rate) as u64,
            _ => u64::MAX,
        };
        while self.pending.len() < buf.len() {
            let want = (buf.len() - self.pending.len()).div_ceil(self.conv.up).min(due.saturating_sub(self.samples) as usize);
            if want == 0 {
                break;
            }
            self.real.clear();
            match &mut self.audio {
                #[cfg(not(target_arch = "wasm32"))]
                Audio::Card(c) => c.read(&mut self.real, want),
                Audio::Demo(d) => d.read(&mut self.real, want),
            }
            if self.real.is_empty() {
                break;
            }
            self.samples += self.real.len() as u64;
            let lsb = self.mode() == Mode::Lsb;
            self.conv.push(&self.real, lsb, &mut self.pending);
        }
        let n = self.pending.len().min(buf.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// A sound input on a thread of its own (the stream cannot move between threads); the flag
    /// ends it.
    pub struct Capture {
        ring: sdr_audio::Consumer<f32>,
        stop: Arc<AtomicBool>,
    }

    impl Capture {
        pub fn open(name: Option<&str>) -> Result<(Self, f64)> {
            let (tx, rx) = std::sync::mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let (s, name) = (stop.clone(), name.map(str::to_string));
            std::thread::Builder::new()
                .name("ATS-Mini audio".into())
                .spawn(move || match sdr_audio::capture(name.as_deref()) {
                    Ok((stream, ring, rate)) => {
                        let _ = tx.send(Ok((ring, rate)));
                        while !s.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                })
                .map_err(|e| Error::Device(e.to_string()))?;
            let (ring, rate) = rx.recv().map_err(|e| Error::Device(e.to_string()))?.map_err(|e| Error::Device(format!("the ATS-Mini's sound input: {e}")))?;
            Ok((Self { ring, stop }, rate))
        }

        /// Up to `n` samples into `out`, waiting a moment for them.
        pub fn read(&mut self, out: &mut Vec<f32>, n: usize) {
            let t0 = Instant::now();
            while self.ring.slots() < n && t0.elapsed() < Duration::from_millis(200) {
                std::thread::sleep(Duration::from_millis(2));
            }
            let k = self.ring.slots().min(n);
            out.extend((0..k).map(|_| self.ring.pop().unwrap_or(0.0)));
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }
}

mod demo {
    use super::*;
    use sdr_dsp::{Decimator, Fir};

    /// The demo ATS-Mini's sound card rate.
    pub const RATE: f64 = 48_000.0;
    /// The demo radio runs at this many times the audio rate.
    const OVER: usize = 5;
    const GAIN: f32 = 10.0;
    /// dBµV for full scale: the demo radio's noise reads about 10 dBµV in SSB.
    const RSSI_DB: f32 = 78.0;

    fn unix_now() -> f64 {
        web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
    }

    /// What the simulated receiver would play: the demo radio's band at its dial, the 3 kHz above
    /// it (below it in LSB) as audio.
    pub struct DemoAudio {
        pub radio: Arc<Mutex<mock::Mock>>,
        dev: sdr_dev_demo::DemoDevice,
        decim: Decimator,
        usb: Fir,
        lsb: Fir,
        wide: Vec<Complex32>,
        narrow: Vec<Complex32>,
    }

    impl DemoAudio {
        /// Sets the simulated radio's RSSI from the power of what it hears now.
        fn meter(&mut self) {
            if self.narrow.is_empty() {
                return;
            }
            let p = self.narrow.iter().map(|z| z.norm_sqr()).sum::<f32>() / self.narrow.len() as f32;
            self.radio.lock().unwrap_or_else(|e| e.into_inner()).rssi = (10.0 * p.max(1e-12).log10() + RSSI_DB).clamp(0.0, 127.0) as u8;
        }

        pub fn new(radio: Arc<Mutex<mock::Mock>>) -> Self {
            let mut dev = sdr_dev_demo::DemoDevice::new(Some(unix_now));
            dev.set_sample_rate(RATE * OVER as f64).expect("the demo radio runs at 240 kS/s");
            let edge = |hz: f64| hz / RATE;
            Self {
                radio,
                dev,
                decim: Decimator::new(OVER),
                usb: Fir::bandpass(255, edge(200.0), edge(2900.0)),
                lsb: Fir::bandpass(255, edge(-2900.0), edge(-200.0)),
                wide: Vec::new(),
                narrow: Vec::new(),
            }
        }

        pub fn read(&mut self, out: &mut Vec<f32>, n: usize) {
            let (dial, mode) = {
                let m = self.radio.lock().unwrap_or_else(|e| e.into_inner());
                (m.dial_hz, m.mode)
            };
            if dial != self.dev.frequency() {
                let _ = self.dev.set_frequency(dial);
            }
            self.wide.resize(n * OVER, Complex32::default());
            let mut got = 0;
            while got < self.wide.len() {
                match self.dev.read(&mut self.wide[got..]) {
                    Ok(k) if k > 0 => got += k,
                    _ => break,
                }
            }
            self.narrow.clear();
            self.decim.process(&self.wide[..got], &mut self.narrow);
            // The meter: the power in the receiver's filter; FM's is the 48 kHz around the dial.
            if mode == Mode::Fm {
                self.meter();
            }
            let side = if mode == Mode::Lsb { &mut self.lsb } else { &mut self.usb };
            side.process(&mut self.narrow);
            if mode != Mode::Fm {
                self.meter();
            }
            // The real part of the one-sided band: the audio a SSB receiver gives.
            out.extend(self.narrow.iter().map(|z| z.re * GAIN));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    /// Power at `hz` in IQ at `rate` (a single-bin DFT).
    fn power(iq: &[Complex32], rate: f64, hz: f64) -> f32 {
        let w = -TAU * (hz / rate) as f32;
        let s: Complex32 = iq.iter().enumerate().map(|(i, z)| z * Complex32::from_polar(1.0, w * i as f32)).sum();
        (s / iq.len() as f32).norm_sqr()
    }

    #[test]
    fn a_tone_lands_beside_the_dial_on_the_right_side() {
        for (lsb, want, mirror) in [(false, 1000.0, -1000.0), (true, -1000.0, 1000.0)] {
            let mut c = ToIq::new(48e3);
            assert_eq!(c.rate(), 288e3, "6 × 48 kHz");
            // A 1 kHz tone from the radio's headphone jack.
            let audio: Vec<f32> = (0..9600).map(|i| (TAU * 1000.0 * i as f32 / 48e3).cos()).collect();
            let mut iq = Vec::new();
            for a in audio.chunks(480) {
                c.push(a, lsb, &mut iq);
            }
            assert!((iq.len() as i64 - 6 * 9600).abs() < 100, "{}", iq.len());
            let iq = &iq[6 * HILBERT_TAPS..];
            let (on, off) = (power(iq, 288e3, want), power(iq, 288e3, mirror));
            assert!(on > 0.2 && off < on * 1e-3, "lsb {lsb}: {on} at {want} Hz, {off} at the mirror");
        }
        // As RF on the dial 14 074 kHz: 14 075 kHz in USB (and AM, FM), 14 073 kHz in LSB.
        let mut d = AtsMini::demo();
        d.manual_hz = 14_074_000.0;
        for (mode, hz) in [(Mode::Usb, 14_075_000.0), (Mode::Am, 14_075_000.0), (Mode::Lsb, 14_073_000.0)] {
            d.manual_mode = mode;
            let side = if d.mode() == Mode::Lsb { -1.0 } else { 1.0 };
            assert_eq!(d.frequency() + side * 1000.0, hz);
        }
        assert_eq!(ToIq::new(44_100.0).rate(), 264_600.0);
    }

    #[test]
    fn ids_name_the_port_and_the_sound_input() {
        assert_eq!(parse_id("atsmini:///dev/cu.usbmodem101?audio=USB Audio Device"), ("/dev/cu.usbmodem101".into(), Some("USB Audio Device".into())));
        assert_eq!(parse_id(&id("COM3", None)), ("COM3".into(), None));
        assert_eq!(parse_id(DEMO).0, "demo");
    }

    #[test]
    fn the_demo_follows_its_knob_and_tunes_from_the_app() {
        let mut d = AtsMini::demo();
        let mut buf = vec![Complex32::default(); 2880];
        let mut run = |d: &mut AtsMini, secs: f64| {
            for _ in 0..(secs * 100.0) as usize {
                d.read(&mut buf).unwrap();
            }
        };
        assert_eq!(d.frequency(), START_HZ, "the typed dial until the radio answers");
        run(&mut d, 2.0);
        assert_eq!((d.frequency(), d.mode()), (13_920_000.0, Mode::Am), "{}", d.settings());
        d.demo_radio().unwrap().lock().unwrap().turn_knob(2);
        run(&mut d, 1.0);
        assert_eq!(d.frequency(), 13_940_000.0, "follows the knob");
        d.set_settings(json!({ "atsmini": { "set_mode": "USB" } })).unwrap();
        d.set_frequency(14_074_000.0).unwrap();
        assert_eq!(d.frequency(), 14_074_000.0, "heading there");
        run(&mut d, 25.0);
        let s = d.settings();
        assert_eq!((s["atsmini"]["dial_hz"].as_f64(), s["atsmini"]["mode"].as_str(), s["atsmini"]["tuning"].as_bool()), (Some(14_074_000.0), Some("USB"), Some(false)), "{s}");
        assert_eq!((s["atsmini"]["band"].as_str(), s["narrow"]["mode"].as_str(), s["narrow"]["demodulated"].as_bool()), (Some("20M"), Some("USB"), Some(true)), "{s}");
        // The meter follows what the radio hears (the demo's FT8 comes and goes).
        assert!((5..=60).contains(&s["atsmini"]["rssi_dbuv"].as_u64().unwrap()), "{s}");
        let n = sdr_core::Narrow::of(&s).unwrap();
        assert_eq!((n.passband_hz, n.tuning, n.level_db.is_some()), ((0.0, 3000.0), false, true));
        // As a scan asks: LSB mirrors the passband, and it is under way until it gets there.
        d.set_settings(json!({ "narrow": { "set_mode": "LSB" } })).unwrap();
        let n = sdr_core::Narrow::of(&d.settings()).unwrap();
        assert!(n.tuning, "heading for LSB");
        run(&mut d, 5.0);
        let n = sdr_core::Narrow::of(&d.settings()).unwrap();
        assert_eq!((n.passband_hz, n.tuning), ((-3000.0, 0.0), false));
        assert!(d.set_settings(json!({ "atsmini": { "set_mode": "CW" } })).is_err());
        assert!(d.set_sample_rate(96e3).is_err());
    }

    /// Runs the demo for `secs` of its sound.
    fn run(d: &mut AtsMini, secs: f64) {
        let mut buf = vec![Complex32::default(); 2880];
        for _ in 0..(secs * 100.0) as usize {
            d.read(&mut buf).unwrap();
        }
    }

    /// (band, mode, dial) as the radio reports them.
    fn where_is(d: &AtsMini) -> (String, String, f64) {
        let a = &d.settings()["atsmini"];
        (a["band"].as_str().unwrap_or("").into(), a["mode"].as_str().unwrap_or("").into(), a["dial_hz"].as_f64().unwrap_or(0.0))
    }

    #[test]
    fn a_plain_retune_takes_the_band_and_the_receivers_mode() {
        let mut d = AtsMini::demo();
        run(&mut d, 2.0);
        // The receiver is in USB; then a frequency is typed: 40M in USB, not the band's LSB.
        d.set_settings(json!({ "narrow": { "set_mode": "USB" } })).unwrap();
        run(&mut d, 2.0);
        d.set_frequency(7_074_000.0).unwrap();
        run(&mut d, 15.0);
        assert_eq!(where_is(&d), ("40M".into(), "USB".into(), 7_074_000.0));
        // In AM, 9.65 MHz goes to the broadcast band 31M in AM.
        d.set_settings(json!({ "narrow": { "set_mode": "AM" } })).unwrap();
        d.set_frequency(9_650_000.0).unwrap();
        run(&mut d, 15.0);
        assert_eq!(where_is(&d), ("31M".into(), "AM".into(), 9_650_000.0));
        // No receiver: the band's usual mode (USB above 10 MHz).
        d.set_settings(json!({ "narrow": { "set_mode": null } })).unwrap();
        d.set_frequency(14_074_000.0).unwrap();
        run(&mut d, 15.0);
        assert_eq!(where_is(&d), ("20M".into(), "USB".into(), 14_074_000.0));
    }

    /// The radio's AM and FM sound is already demodulated: a receiver in AM, NFM or WFM (told so
    /// by the session) plays a tone from the radio as the same tone.
    #[test]
    fn a_receiver_in_am_or_fm_plays_the_radios_sound() {
        use sdr_plugin_api::{ChannelOutput, RxChannelPlugin};
        let mut c = ToIq::new(48e3);
        let audio: Vec<f32> = (0..48_000).map(|i| 0.3 * (TAU * 1000.0 * i as f32 / 48e3).cos()).collect();
        let mut iq = Vec::new();
        for a in audio.chunks(480) {
            c.push(a, false, &mut iq);
        }
        let level = |out: &[f32], hz: f64| {
            let x = &out[out.len() / 2..];
            let s: Complex32 = x.iter().enumerate().map(|(i, &v)| v * Complex32::from_polar(1.0, -TAU * (hz / 48e3) as f32 * i as f32)).sum();
            2.0 * s.norm() / x.len() as f32
        };
        for mode in ["Am", "Nfm", "Wfm"] {
            for demodulated in [true, false] {
                let settings = json!({ "mode": mode, "bandwidth_hz": 12_500.0, "demodulated": demodulated });
                let mut ch = sdr_ch_radio::RadioPlugin.create(settings, c.rate()).unwrap();
                let mut out = ChannelOutput::default();
                for block in iq.chunks(4096) {
                    ch.process(block, &mut out);
                }
                let (tone, other) = (level(&out.audio, 1000.0), level(&out.audio, 2000.0).max(level(&out.audio, 3000.0)));
                if demodulated {
                    assert!(tone > 0.1 && other < tone * 0.1, "{mode}: {tone} at 1 kHz, {other} at its harmonics");
                } else {
                    // Without the hint the receiver's own demodulator garbles it.
                    assert!(tone < 0.1 || other > tone * 0.1, "{mode} without the hint: {tone}, {other}");
                }
            }
        }
    }
}
