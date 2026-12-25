//! Satellite Doppler: the received frequency of one satellite's carrier, once a block, for
//! [`sdr_sat::doppler_fix`] to find the receiver's position from.
//!
//! The channel is tuned to the satellite's downlink; `mode` says how its carrier shows:
//! `carrier` (a plain carrier or CW beacon), `bpsk` (x², Orbcomm's SDPSK), `qpsk` (x⁴, Meteor
//! LRPT) or `fm` (the mean of a discriminator: NOAA APT, ISS APRS). Settings: `norad`, `name`,
//! `rf_hz` (the channel's centre), `unix` (the time of the first sample after this call), `mode`,
//! `span_hz` (how far the carrier may be from the centre; for FM also half the signal's width)
//! and `block_s`.
//!
//! Emits `sat_doppler` events: [`SatDoppler`] `{ norad, name, unix_s, freq_hz, snr_db }`, only for
//! blocks whose SNR the tracker trusts.

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::carrier::{CarrierTracker, Mode};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use sdr_sat::doppler_fix::SatDoppler;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(SatDopplerPlugin);
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub norad: u64,
    pub name: String,
    pub rf_hz: f64,
    pub unix: f64,
    pub mode: String,
    pub span_hz: f64,
    pub block_s: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self { norad: 0, name: String::new(), rf_hz: 0.0, unix: 0.0, mode: "carrier".into(), span_hz: 5000.0, block_s: 1.0 }
    }
}

fn mode(name: &str) -> Result<Mode> {
    Ok(match name {
        "carrier" => Mode::Line(1),
        "bpsk" => Mode::Line(2),
        "qpsk" => Mode::Line(4),
        "fm" => Mode::Fm,
        m => return Err(Error::InvalidArgument(format!("satdoppler mode {m}: carrier, bpsk, qpsk or fm"))),
    })
}

pub struct SatDopplerPlugin;

impl RxChannelPlugin for SatDopplerPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        // LRPT's fourth power needs the whole 120 kHz signal.
        ChannelDescriptor { id: "satdoppler", name: "Satellite Doppler (for position)", min_sample_rate: 250_000.0 }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let mut ch = SatDopplerChannel { rate: input_rate, settings: Settings::default(), tracker: None };
        ch.set_settings(settings)?;
        Ok(Box::new(ch))
    }
}

pub struct SatDopplerChannel {
    rate: f64,
    settings: Settings,
    tracker: Option<CarrierTracker>,
}

impl RxChannel for SatDopplerChannel {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let Some(tr) = &mut self.tracker else { return };
        let s = &self.settings;
        for m in tr.push(iq) {
            if m.snr_db >= tr.min_snr_db() {
                let ev = SatDoppler { norad: s.norad, name: s.name.clone(), unix_s: s.unix + m.t_s, freq_hz: s.rf_hz + m.hz, snr_db: m.snr_db };
                out.events.push(PluginEvent { source: 0, kind: "sat_doppler".into(), payload: serde_json::to_value(&ev).unwrap_or_default() });
            }
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings = if settings.is_null() { Settings::default() } else { serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))? };
        if !(s.span_hz > 0.0 && (0.1..=10.0).contains(&s.block_s)) {
            return Err(Error::InvalidArgument("satdoppler needs span_hz > 0 and block_s from 0.1 to 10".into()));
        }
        self.tracker = Some(CarrierTracker::new(self.rate, mode(&s.mode)?, s.block_s, s.span_hz));
        self.settings = s;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::f64::consts::TAU;

    #[test]
    fn a_drifting_carrier_becomes_sat_doppler_events() {
        let rate = 250_000.0;
        let s = json!({ "norad": 57166, "name": "METEOR-M2 3", "rf_hz": 137.9e6, "unix": 1_000.0, "mode": "carrier" });
        let mut ch = SatDopplerPlugin.create(s, rate).unwrap();
        let mut out = ChannelOutput::default();
        // 1200 Hz falling 20 Hz/s, for 5 s.
        let iq: Vec<Complex32> = (0..(5.0 * rate) as usize).map(|i| { let t = i as f64 / rate; sdr_dsp::cis(TAU * (1200.0 * t - 10.0 * t * t)) * 0.5 }).collect();
        for c in iq.chunks(10_000) {
            ch.process(c, &mut out);
        }
        assert_eq!(out.events.len(), 5);
        for e in &out.events[1..] {
            let d: SatDoppler = serde_json::from_value(e.payload.clone()).unwrap();
            let want = 137.9e6 + 1200.0 - 20.0 * (d.unix_s - 1_000.0);
            assert!(e.kind == "sat_doppler" && d.norad == 57166 && (d.freq_hz - want).abs() < 0.5, "{d:?}");
        }
    }

    #[test]
    fn bad_settings_are_refused() {
        assert!(SatDopplerPlugin.create(json!({ "mode": "am" }), 250_000.0).is_err());
        assert!(SatDopplerPlugin.create(json!({ "span_hz": 0.0 }), 250_000.0).is_err());
        assert!(SatDopplerPlugin.create(json!({ "norad": "x" }), 250_000.0).is_err());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&SatDopplerPlugin);
    }
}
