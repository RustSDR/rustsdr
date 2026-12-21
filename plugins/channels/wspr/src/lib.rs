//! WSPR receiver channel. USB-demodulates its slice (channel centre = dial frequency; the WSPR
//! window is 1400–1600 Hz above it), resamples to 12 kHz, cuts the audio into 2-minute slots
//! starting on even UTC minutes and decodes each slot when it ends. Emits one `wspr` event per
//! spot: `{call, grid, dbm, snr, freq_hz, drift, dt_s, time}` (see [`event`]).

use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::filter::FftFilter;
use sdr_dsp::{Decimator, Resampler, bandpass_taps};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::Value;
use wspr::decode::{RATE, SLOT_S, START_S};
use wspr::{Decoded, fec};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(WsprPlugin);
}

/// Audio passband kept around the 200 Hz WSPR window (Hz).
const AUDIO_LO_HZ: f64 = 1_300.0;
const AUDIO_HI_HZ: f64 = 1_700.0;
/// The local clock may disagree with the sample count by this much (s) before we re-anchor.
const MAX_DRIFT_S: f64 = 2.0;

/// UTC now, in seconds since the Unix epoch.
pub type Clock = Box<dyn Fn() -> f64 + Send>;

pub fn system_clock() -> f64 {
    #[cfg(target_arch = "wasm32")]
    return js_sys::Date::now() / 1000.0;
    #[cfg(not(target_arch = "wasm32"))]
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

pub struct WsprPlugin;

impl RxChannelPlugin for WsprPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "wspr",
            name: "WSPR",
            min_sample_rate: RATE,
        }
    }

    fn create(&self, _settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Wspr::new(input_rate, Box::new(system_clock))?))
    }
}

type Batch = (f64, Vec<Decoded>);

pub struct Wspr {
    clock: Clock,
    dec: Decimator,
    /// Rate after the decimator.
    rate: f64,
    filter: FftFilter,
    /// Decimated samples before the filter.
    decimated: Vec<Complex32>,
    resampler: Resampler,
    iq: Vec<Complex32>,
    audio: Vec<f32>,
    /// UTC of audio sample 0 since the last (re)anchor, and samples since then.
    anchor: Option<(f64, u64)>,
    /// Slot index (UTC seconds / 120) being filled, its samples, and how many are real.
    slot: Option<i64>,
    buf: Vec<f32>,
    real: usize,
    #[cfg(not(target_arch = "wasm32"))]
    done: (
        std::sync::mpsc::Sender<Batch>,
        std::sync::mpsc::Receiver<Batch>,
    ),
    #[cfg(target_arch = "wasm32")]
    done: Vec<Batch>,
}

impl Wspr {
    /// A channel with an injected clock (tests, or a disciplined time source).
    pub fn new(input_rate: f64, clock: Clock) -> Result<Self> {
        if input_rate < RATE {
            return Err(Error::InvalidArgument(format!(
                "WSPR needs at least {RATE} S/s"
            )));
        }
        // Decimate to 12–24 kS/s first so the narrow one-sided filter stays short.
        let factor = ((input_rate / RATE) as usize).max(1);
        let rate = input_rate / factor as f64;
        let taps = ((rate / 25.0) as usize) | 1;
        Ok(Self {
            clock,
            dec: Decimator::new(factor),
            rate,
            filter: FftFilter::new(&bandpass_taps(taps, AUDIO_LO_HZ / rate, AUDIO_HI_HZ / rate)),
            decimated: Vec::new(),
            resampler: Resampler::new(rate, RATE),
            iq: Vec::new(),
            audio: Vec::new(),
            anchor: None,
            slot: None,
            buf: Vec::new(),
            real: 0,
            #[cfg(not(target_arch = "wasm32"))]
            done: std::sync::mpsc::channel(),
            #[cfg(target_arch = "wasm32")]
            done: Vec::new(),
        })
    }

    /// A slot has ended: decode it if it holds a whole transmission.
    fn dispatch(&mut self, slot: i64) {
        if self.real < fec::NSYM * wspr::decode::NSPS_12K {
            return;
        }
        let utc = slot as f64 * SLOT_S;
        let audio = std::mem::take(&mut self.buf);
        #[cfg(not(target_arch = "wasm32"))]
        {
            // A slot takes a while to decode: keep it off the DSP thread.
            let tx = self.done.0.clone();
            std::thread::spawn(move || tx.send((utc, wspr::decode(&audio))));
        }
        // shortcut: no threads in the browser, so decode inline; move to a web worker if it stutters.
        #[cfg(target_arch = "wasm32")]
        self.done.push((utc, wspr::decode(&audio)));
    }

    fn take_done(&mut self) -> Vec<Batch> {
        #[cfg(not(target_arch = "wasm32"))]
        return self.done.1.try_iter().collect();
        #[cfg(target_arch = "wasm32")]
        std::mem::take(&mut self.done)
    }
}

/// The `wspr` event payload for a spot. `freq_hz` is the audio frequency above the dial; `drift`
/// is in Hz per minute; `time` is the slot start (UTC seconds); `lat`/`lon` the grid square's centre.
pub fn event(d: &Decoded, utc: f64) -> PluginEvent {
    let pos = wspr::message::grid_to_lat_lon(&d.message.grid);
    let payload = serde_json::json!({
        "call": d.message.call,
        "grid": d.message.grid,
        "dbm": d.message.dbm,
        "snr": d.snr_db.round(),
        "freq_hz": (d.freq_hz * 10.0).round() / 10.0,
        "drift": (d.drift_hz_per_min * 10.0).round() / 10.0,
        "dt_s": (d.dt_s * 10.0).round() / 10.0,
        "time": utc,
        "lat": pos.map(|p| p.0),
        "lon": pos.map(|p| p.1),
    });
    PluginEvent {
        source: 0,
        kind: "wspr".into(),
        payload,
    }
}

impl RxChannel for Wspr {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        for (utc, mut spots) in self.take_done() {
            spots.sort_by(|a, b| a.freq_hz.total_cmp(&b.freq_hz));
            out.events.extend(spots.iter().map(|d| event(d, utc)));
        }
        if iq.is_empty() {
            return;
        }
        // USB: decimate, one-sided filter, then the real part is the audio.
        self.decimated.clear();
        self.dec.process(iq, &mut self.decimated);
        self.iq.clear();
        self.filter.process(&self.decimated, &mut self.iq);
        let re: Vec<f32> = self.iq.iter().map(|c| c.re).collect();
        self.audio.clear();
        self.resampler.process(&re, &mut self.audio);

        // Timekeeping by sample count, anchored to the clock; re-anchor after a gap or a stall.
        let start = (self.clock)() - iq.len() as f64 / (self.rate * self.dec.factor() as f64);
        let (t0, n) = *self.anchor.get_or_insert((start, 0));
        if (t0 + n as f64 / RATE - start).abs() > MAX_DRIFT_S {
            self.anchor = Some((start, 0));
            self.slot = None;
        }
        let audio = std::mem::take(&mut self.audio);
        for s in &audio {
            let (t0, n) = self.anchor.as_mut().expect("anchored above");
            let t = *t0 + *n as f64 / RATE;
            *n += 1;
            let k = (t / SLOT_S).floor() as i64;
            if self.slot != Some(k) {
                if let Some(prev) = self.slot {
                    self.dispatch(prev);
                }
                self.slot = Some(k);
                // Joining mid-slot: what we missed counts as silence.
                self.buf.clear();
                self.buf
                    .resize(((t - k as f64 * SLOT_S) * RATE).round() as usize, 0.0);
                self.real = 0;
            }
            // Only the part that can hold a transmission is kept (1 s + 110.6 s + slack).
            if (self.buf.len() as f64) < (START_S + 115.0) * RATE {
                self.buf.push(*s);
                self.real += 1;
            }
        }
        self.audio = audio;
    }

    fn settings(&self) -> Value {
        serde_json::json!({})
    }

    fn set_settings(&mut self, _v: Value) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&WsprPlugin);
    }

    /// Complex baseband at `rate` from `t_start` (UTC s) for `secs`: each spot transmitted in the
    /// first whole slot, `f` Hz above the centre, at `snr_db` in 2500 Hz of complex noise.
    fn iq(
        spots: &[(&str, &str, i32, f64)],
        rate: f64,
        t_start: f64,
        secs: f64,
        snr_db: f64,
    ) -> Vec<Complex32> {
        let first = (t_start / SLOT_S).ceil() * SLOT_S;
        let mut x = vec![Complex32::default(); (secs * rate) as usize];
        let amp = 0.05;
        for &(call, grid, dbm, f) in spots {
            let tones = fec::tones(wspr::pack(call, grid, dbm).unwrap());
            let start = ((first + START_S - t_start) * rate) as usize;
            let nsps = rate * wspr::decode::NSPS_12K as f64 / RATE;
            let mut ph = 0.0f64;
            for (i, v) in x[start..].iter_mut().enumerate() {
                let Some(&t) = tones.get((i as f64 / nsps) as usize) else {
                    break;
                };
                ph = (ph + TAU * (f + (t as f64 - 1.5) * wspr::decode::SPACING_HZ) / rate) % TAU;
                *v += Complex32::from_polar(amp, ph as f32);
            }
        }
        // Complex noise of total power P over `rate` Hz: 2500 Hz of it is P·2500/rate.
        let sigma =
            (amp as f64 * amp as f64 / 10f64.powf(snr_db / 10.0) * rate / 2500.0 / 2.0).sqrt();
        let mut s = 0x2545_f491_u64;
        let mut uni = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 11) as f64 / (1u64 << 53) as f64
        };
        for v in &mut x {
            let r = sigma * (-2.0 * uni().max(1e-300).ln()).sqrt();
            let th = TAU * uni();
            *v += Complex32::new((r * th.cos()) as f32, (r * th.sin()) as f32);
        }
        x
    }

    #[test]
    fn decodes_a_slot_from_iq() {
        let rate = 24_000.0;
        // Join 30 s into a slot: that one is skipped, the next one holds the spots.
        let t_start = 1_700_000_040.0 + 30.0;
        let secs = 90.0 + SLOT_S + 1.0;
        let spots = [
            ("OZ1RST", "JO65", 30, 1_460.0),
            ("DL2XYZ", "JO62", 23, 1_545.0),
        ];
        let input = iq(&spots, rate, t_start, secs, -22.0);
        let now = Arc::new(AtomicU64::new(t_start.to_bits()));
        let clock_now = now.clone();
        let mut ch = Wspr::new(
            rate,
            Box::new(move || f64::from_bits(clock_now.load(Ordering::Relaxed))),
        )
        .unwrap();
        let mut out = ChannelOutput::default();
        let block = 2_400;
        for (i, b) in input.chunks(block).enumerate() {
            now.store(
                (t_start + ((i * block + b.len()) as f64 / rate)).to_bits(),
                Ordering::Relaxed,
            );
            ch.process(b, &mut out);
        }
        for _ in 0..600 {
            if out.events.len() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            ch.process(&[], &mut out);
        }
        assert_eq!(out.events.len(), 2, "{:?}", out.events);
        for (e, (call, grid, dbm, f)) in out.events.iter().zip(spots) {
            let p = &e.payload;
            assert_eq!(e.kind, "wspr");
            assert_eq!(
                (p["call"].as_str(), p["grid"].as_str(), p["dbm"].as_i64()),
                (Some(call), Some(grid), Some(dbm as i64)),
                "{p}"
            );
            assert!((p["freq_hz"].as_f64().unwrap() - f).abs() < 0.3, "{p}");
            assert!((p["snr"].as_f64().unwrap() + 22.0).abs() <= 2.0, "{p}");
            assert_eq!(p["time"].as_f64(), Some(1_700_000_160.0));
        }
    }
}
