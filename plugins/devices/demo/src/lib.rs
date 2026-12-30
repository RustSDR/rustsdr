//! Demo radio: a virtual receiver for trying every feature without hardware. It tunes anywhere
//! from 100 kHz to 6 GHz and generates a noise floor plus whatever signals of [`scenes`] fall
//! inside the current span: FM broadcast, airband, marine (with DSC on channel 70), PMR446 (with DTMF and selective calls), Morse, RTTY, NAVTEX, JS8, APRS, pagers,
//! a DMR repeater, dPMR446, ISM devices, Z-Wave and wM-Bus meters (868 MHz), ADS-B, ACARS and VDL2, AIS, Meshtastic, NOAA APT, an amateur-TV test card at 1255 MHz, drone links (analog FPV video on 5658 MHz, an OFDM block on 5.8 GHz, an FHSS control link near 2.44 GHz, a LoRa control link on 867.5 MHz), DVB-T and DVB-T2 multiplexes on UHF channels 30 and 38, SSTV on 14.230 MHz,
//! a test screen's pixel-clock harmonic on 300 MHz (for Survey › This computer › Screen),
//! trunked radio (a DMR Tier III site with an LRRP position report, a Capacity Plus site and a P25 site near 438.65, 455.02 and 851.1 MHz),
//! a weather-fax chart on 7.880 MHz, a DAB ensemble on block 5A (174.928 MHz), a drone sending Remote ID on 2.402 GHz, a DJI drone sending DroneID on 2414.5 and 5741.5 MHz, a Zigbee switch on 906 MHz (802.15.4 BPSK), a Z-Wave Long Range sensor on 912 and 920 MHz, a Sigfox sensor on 868.13 MHz, Wi-Fi access points' beacons on 2.4 GHz channels 1 and 11, two DECT bases on 1888.704 / 1890.432 MHz and an
//! unknown FSK burst for the analyser. Every band of every decoder card has a signal of its kind
//! too ([`scenes::everywhere`]).
//!
//! Each signal is stored once as an amplitude and frequency track at its own (low) rate and
//! mixed into the span with a phase accumulator only while it is inside it, so generation is
//! cheap. Time is UTC (JS8 periods line up with real clocks); reads are paced by the frontend,
//! as for recordings, and the clock re-anchors after a pause like a real radio dropping samples.

pub mod bridge;
pub mod scenes;

use scenes::{Emitter, IqEmitter, Track};
use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};

pub const DRIVER: &str = "demo";
pub const LABEL: &str = "Demo radio";
/// Where the demo starts: the FM broadcast band, with the stereo/RDS station at +200 kHz.
pub const START_HZ: f64 = 100_000_000.0;
/// 4 MS/s is for Bluetooth LE (the Remote ID drone on 2.402 GHz), 15.36 MS/s for DJI DroneID.
pub const RATES: [f64; 6] = [250_000.0, 1_000_000.0, 2_048_000.0, 2_400_000.0, 4_000_000.0, 15_360_000.0];
const RANGE_HZ: (f64, f64) = (100e3, 6e9);
/// Noise standard deviation per I/Q component.
const NOISE: f32 = 0.003;
const LUT_BITS: u32 = 14;

pub fn register(reg: &mut Registry) {
    reg.add_device(DemoDevices);
}

pub struct DemoDevices;

pub fn info() -> DeviceInfo {
    DeviceInfo {
        driver: DRIVER.into(),
        id: DRIVER.into(),
        label: LABEL.into(),
    }
}

impl DevicePlugin for DemoDevices {
    fn id(&self) -> &'static str {
        DRIVER
    }

    fn enumerate(&self) -> Vec<DeviceInfo> {
        vec![info()]
    }

    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(DemoDevice::new(Some(sdr_ch_js8::system_clock))))
    }

    /// A transmitter that sends nowhere, at the pace a real radio takes samples: for trying the
    /// Transmit tab without a radio.
    #[cfg(not(target_arch = "wasm32"))]
    fn open_tx(&self, _info: &DeviceInfo) -> Result<Box<dyn sdr_plugin_api::TxDevice>> {
        Ok(Box::new(DemoTx { info: info(), rate: 0.0, sent: 0.0, t0: std::time::Instant::now() }))
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct DemoTx {
    info: DeviceInfo,
    rate: f64,
    /// Samples taken since `t0`.
    sent: f64,
    t0: std::time::Instant,
}

#[cfg(not(target_arch = "wasm32"))]
impl sdr_plugin_api::TxDevice for DemoTx {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn start(&mut self, s: &sdr_plugin_api::TxSettings) -> Result<()> {
        (self.rate, self.sent, self.t0) = (s.rate, 0.0, std::time::Instant::now());
        Ok(())
    }
    fn write(&mut self, iq: &[Complex32]) -> Result<()> {
        self.sent += iq.len() as f64;
        let due = std::time::Duration::from_secs_f64(self.sent / self.rate.max(1.0));
        std::thread::sleep(due.saturating_sub(self.t0.elapsed()));
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        Ok(())
    }
}

pub struct DemoDevice {
    info: DeviceInfo,
    rate: f64,
    freq: f64,
    /// Frequency correction, like a real dongle's: its crystal is perfect, so any value here
    /// shows every signal that many ppm high (for trying the calibration).
    ppm: i64,
    /// Time of the next sample: whole UTC seconds + seconds since then.
    epoch: f64,
    secs: f64,
    clock: Option<fn() -> f64>,
    emitters: Vec<Emitter>,
    iq: Vec<IqEmitter>,
    rng: u64,
    lut: Vec<Complex32>,
    /// The noise bridge scene, in place of every signal while it is on.
    bridge: Option<bridge::Bridge>,
}

impl DemoDevice {
    /// `clock`: UTC seconds; the device follows it after stalls. `None` runs on sample time alone
    /// from the epoch 0 (tests); see [`DemoDevice::at`].
    pub fn new(clock: Option<fn() -> f64>) -> Self {
        let now = clock.map_or(0.0, |c| c());
        let mut d = Self::at(now);
        d.clock = clock;
        d
    }

    /// Back on the clock when more than a second off: after a pause (the reader fell behind, as a
    /// real radio drops samples), and at a retune (`ahead_too`) also when a sweep read faster than
    /// real time. Never ahead mid-read: the jump would cut through a signal being captured.
    fn follow_clock(&mut self, ahead_too: bool) {
        if let Some(clock) = self.clock {
            let now = clock();
            let off = now - self.time();
            if off > 1.0 || (ahead_too && off < -1.0) {
                (self.epoch, self.secs) = (now.floor(), now - now.floor());
            }
        }
    }

    /// A device whose first sample is at `utc` seconds and that never looks at a clock.
    pub fn at(utc: f64) -> Self {
        let n = 1 << LUT_BITS;
        Self {
            info: info(),
            rate: 2_048_000.0,
            freq: START_HZ,
            ppm: 0,
            epoch: utc.floor(),
            secs: utc - utc.floor(),
            clock: None,
            emitters: scenes::all().into_iter().chain(scenes::everywhere::all()).collect(),
            iq: scenes::iq_all().into_iter().chain(scenes::everywhere::iq_all()).collect(),
            rng: 0x9E37_79B9_7F4A_7C15,
            lut: (0..n)
                .map(|k| {
                    Complex32::from_polar(1.0, (std::f64::consts::TAU * k as f64 / n as f64) as f32)
                })
                .collect(),
            bridge: None,
        }
    }

    /// UTC of the next sample.
    pub fn time(&self) -> f64 {
        self.epoch + self.secs
    }

    fn noise(&mut self, buf: &mut [Complex32]) {
        // xorshift64; two 16-bit uniforms per component make a triangular, near-Gaussian noise.
        let k = NOISE * 2.45 / 65_536.0;
        for s in buf {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            let r = self.rng;
            let u = |i: u32| ((r >> i) & 0xFFFF) as f32;
            *s = Complex32::new(
                (u(0) + u(16) - 65_535.0) * k,
                (u(32) + u(48) - 65_535.0) * k,
            );
        }
    }
}

impl Device for DemoDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn sample_rate(&self) -> f64 {
        self.rate
    }
    fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
        // Only signals inside the span are generated, so a wide span costs little more.
        if !(200e3..=15.36e6).contains(&hz) {
            return Err(Error::InvalidArgument(format!(
                "the demo radio runs at 200 kS/s to 15.36 MS/s, not {hz}"
            )));
        }
        self.rate = hz;
        Ok(())
    }
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        vec![RANGE_HZ]
    }
    fn sample_rates(&self) -> Vec<f64> {
        RATES.to_vec()
    }
    fn frequency(&self) -> f64 {
        self.freq
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        if !(RANGE_HZ.0..=RANGE_HZ.1).contains(&hz) {
            return Err(Error::InvalidArgument(
                "the demo radio tunes from 100 kHz to 6 GHz".into(),
            ));
        }
        self.freq = hz;
        self.follow_clock(true);
        Ok(())
    }
    fn settings(&self) -> serde_json::Value {
        let b = self.bridge.as_ref();
        serde_json::json!({ "ppm": self.ppm, "noise_bridge": b.map(|b| b.name()), "noise_source": b.is_none_or(|b| b.source) })
    }
    fn set_settings(&mut self, v: serde_json::Value) -> Result<()> {
        match v["ppm"].as_i64() {
            Some(p) if p.abs() <= 1000 => self.ppm = p,
            Some(_) => return Err(Error::InvalidArgument("ppm must be within ±1000".into())),
            None => {}
        }
        match v.get("noise_bridge") {
            Some(serde_json::Value::Null) => self.bridge = None,
            Some(n) => {
                let Some(&(_, load)) = bridge::LOADS.iter().find(|l| Some(l.0) == n.as_str()) else {
                    return Err(Error::InvalidArgument(format!("noise_bridge is one of dipole, open, short, load or null, not {n}")));
                };
                self.bridge.get_or_insert_with(|| bridge::Bridge::new(load)).load = load;
            }
            None => {}
        }
        if let (Some(b), Some(on)) = (self.bridge.as_mut(), v["noise_source"].as_bool()) {
            b.source = on;
        }
        Ok(())
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        self.follow_clock(false);
        self.noise(buf);
        if let Some(b) = &mut self.bridge {
            // The radio is on the bridge's reflected port: no antenna, no signals.
            b.add(buf, self.freq, self.rate);
            self.secs += buf.len() as f64 / self.rate;
            return Ok(buf.len());
        }
        // A correction of p ppm on a perfect crystal tunes the LO p ppm low.
        let lo_hz = self.freq * (1.0 - self.ppm as f64 / 1e6);
        let (lo, hi) = (lo_hz - self.rate / 2.0, lo_hz + self.rate / 2.0);
        for e in self
            .emitters
            .iter_mut()
            .filter(|e| e.hz + e.half_bw > lo && e.hz - e.half_bw < hi)
        {
            let (period, bursts) = e.built.get_or_insert_with(|| (e.build)());
            mix(
                buf,
                self.epoch,
                self.secs,
                self.rate,
                e.hz - lo_hz,
                e.level,
                *period,
                bursts,
                &mut e.phase,
                &self.lut,
            );
        }
        for e in self.iq.iter_mut() {
            // Megabytes each (a DAB ensemble on every Band III block), quick to make: only those in
            // view stay built.
            if e.hz + e.half_bw <= lo || e.hz - e.half_bw >= hi {
                e.built = None;
                continue;
            }
            let (rate, iq) = e.built.get_or_insert_with(e.build);
            let into = self.epoch.rem_euclid(iq.len() as f64 / *rate) + self.secs;
            let inc = (((e.hz - lo_hz) / self.rate) * 4_294_967_296.0).round() as i64 as u32;
            let (step, mut pos) = (*rate / self.rate, into * *rate);
            for s in buf.iter_mut() {
                let k = pos as usize % iq.len();
                let fr = (pos - pos.floor()) as f32;
                let z = iq[k] + (iq[(k + 1) % iq.len()] - iq[k]) * fr;
                e.phase = e.phase.wrapping_add(inc);
                *s += z * self.lut[(e.phase >> (32 - LUT_BITS)) as usize] * e.level;
                pos += step;
            }
        }
        self.secs += buf.len() as f64 / self.rate;
        Ok(buf.len())
    }
}

/// Where the demo radio transmits: centre and half bandwidth (Hz) of every signal.
pub fn signals() -> Vec<(f64, f64)> {
    let d = DemoDevice::at(0.0);
    let iq = d.iq.iter().map(|e| (e.hz, e.half_bw));
    d.emitters.iter().map(|e| (e.hz, e.half_bw)).chain(iq).collect()
}

/// Adds every occurrence of the bursts that overlaps this block, `off` Hz from the centre.
#[allow(clippy::too_many_arguments)]
fn mix(
    buf: &mut [Complex32],
    epoch: f64,
    secs: f64,
    rate: f64,
    off: f64,
    level: f32,
    period: f64,
    bursts: &[(f64, Track)],
    phase: &mut u32,
    lut: &[Complex32],
) {
    let n = buf.len();
    let block_s = n as f64 / rate;
    let into_period = epoch.rem_euclid(period) + secs;
    let per_hz = (4_294_967_296.0 / rate) as f32;
    let inc_off = ((off / rate) * 4_294_967_296.0).round() as i64 as u32;
    let shift = 32 - LUT_BITS;
    for (start, tr) in bursts {
        let len = tr.samples();
        if len < 2 {
            continue;
        }
        let rel = (into_period - start).rem_euclid(period);
        // The occurrence running at the block start, and the next one.
        for d in [-rel, period - rel] {
            if d >= block_s || -d >= tr.duration() {
                continue;
            }
            let i0 = if d <= 0.0 {
                0
            } else {
                (d * rate).ceil() as usize
            };
            let step = tr.rate / rate;
            let mut pos = (i0 as f64 / rate - d) * tr.rate;
            let last = (len - 1) as f64;
            for s in &mut buf[i0..] {
                if pos >= last {
                    break;
                }
                let k = pos as usize;
                let fr = (pos - k as f64) as f32;
                let lerp = |v: &[f32], dflt: f32| {
                    if v.is_empty() {
                        dflt
                    } else {
                        v[k] + fr * (v[k + 1] - v[k])
                    }
                };
                let f = lerp(&tr.freq, 0.0);
                let a = lerp(&tr.amp, 1.0);
                *phase = phase.wrapping_add(inc_off.wrapping_add((f * per_hz) as i32 as u32));
                *s += lut[(*phase >> shift) as usize] * (a * level);
                pos += step;
            }
        }
    }
}

#[cfg(test)]
mod tests;
