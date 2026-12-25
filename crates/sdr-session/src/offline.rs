//! A channel decoder run over IQ already in memory (a stretch of a recording), with no radio and
//! no engine: the Workbench's Identify uses it, and the command line may. Receive only.

use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::{Decimator, Nco};
use sdr_plugin_api::{ChannelOutput, Registry, RxChannelPlugin};
use serde_json::Value;

/// Samples handed to the decoder at a time, as a radio would.
const BLOCK: usize = 16_384;

/// Decimation factor and the channel's input rate for `p` at `rate` (as the session plans a live channel).
pub(crate) fn plan(p: &dyn RxChannelPlugin, rate: f64) -> Result<(usize, f64)> {
    let min = p.descriptor().min_sample_rate;
    // Radios quantise their rate (the MSi2500 gives 2047999.95 for 2.048 MS/s): allow 0.1 % under.
    if rate < min * 0.999 {
        return Err(Error::InvalidArgument(format!("{} needs at least {min} S/s, device runs at {rate}", p.descriptor().id)));
    }
    let most = ((rate / min).floor() as usize).max(1);
    let factor = match p.max_sample_rate() {
        Some(max) => ((rate / max).ceil() as usize).clamp(1, most),
        None => most,
    };
    Ok((factor, rate / factor as f64))
}

/// Runs channel plugin `plugin` (default settings when `settings` is null) on `iq` at `rate`, the
/// signal `offset_hz` from its centre, and returns every event it sent.
pub fn decode_iq(reg: &Registry, plugin: &str, settings: Value, iq: &[Complex32], rate: f64, offset_hz: f64) -> Result<Vec<PluginEvent>> {
    let p = reg.rx_channel(plugin).ok_or_else(|| Error::NotFound(format!("channel plugin {plugin}")))?;
    let (factor, input_rate) = plan(p, rate)?;
    let mut ch = p.create(settings, input_rate)?;
    let (mut nco, mut dec) = (Nco::new(offset_hz, rate), Decimator::new(factor));
    let (mut tmp, mut narrow, mut out) = (Vec::new(), Vec::new(), ChannelOutput::default());
    let mut events = Vec::new();
    for block in iq.chunks(BLOCK) {
        tmp.clear();
        tmp.extend_from_slice(block);
        nco.mix(&mut tmp);
        narrow.clear();
        dec.process(&tmp, &mut narrow);
        ch.process(&narrow, &mut out);
        out.audio.clear();
        events.append(&mut out.events);
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_plugin_api::{ChannelDescriptor, RxChannel};

    /// Says the rate it was made for and the mean frequency of what it got.
    struct Probe;
    struct ProbeCh(f64, Vec<Complex32>);
    impl RxChannelPlugin for Probe {
        fn descriptor(&self) -> ChannelDescriptor {
            ChannelDescriptor { id: "probe", name: "Probe", min_sample_rate: 48_000.0 }
        }
        fn create(&self, _: Value, rate: f64) -> Result<Box<dyn RxChannel>> {
            Ok(Box::new(ProbeCh(rate, Vec::new())))
        }
    }
    impl RxChannel for ProbeCh {
        fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
            self.1.extend_from_slice(iq);
            let turn: f32 = self.1.windows(2).map(|w| (w[1] * w[0].conj()).arg()).sum::<f32>() / self.1.len().max(2) as f32;
            out.events.push(PluginEvent { source: 0, kind: "probe".into(), payload: serde_json::json!({ "rate": self.0, "hz": turn as f64 * self.0 / std::f64::consts::TAU }) });
        }
        fn settings(&self) -> Value {
            Value::Null
        }
        fn set_settings(&mut self, _: Value) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_tone_off_centre_reaches_the_decoder_at_its_rate() {
        let mut reg = Registry::default();
        reg.add_rx_channel(Probe);
        let rate = 1e6;
        // A tone 100 kHz up plus 1 kHz: mixed down it is at 1 kHz.
        let iq: Vec<Complex32> = (0..100_000).map(|k| Complex32::from_polar(1.0, (std::f64::consts::TAU * 101e3 * k as f64 / rate) as f32)).collect();
        let ev = decode_iq(&reg, "probe", Value::Null, &iq, rate, 100e3).unwrap();
        let last = &ev.last().unwrap().payload;
        assert!((last["rate"].as_f64().unwrap() - 1e6 / 20.0).abs() < 1.0, "{last}");
        assert!((last["hz"].as_f64().unwrap() - 1e3).abs() < 50.0, "{last}");
        // Too slow for the decoder, or no such decoder.
        assert!(decode_iq(&reg, "probe", Value::Null, &iq, 10e3, 0.0).is_err());
        assert!(decode_iq(&reg, "nope", Value::Null, &iq, rate, 0.0).is_err());
    }
}
