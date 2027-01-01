//! Plugin contract. Plugins are registered statically (`pub fn register(&mut Registry)`)
//! so the same build works on native and wasm, where `dlopen` does not exist.

mod probe;
pub use probe::{Probe, keep_probes, probes_only};

use sdr_core::{Complex32, Device, DeviceInfo, PluginEvent, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::hash::BuildHasher;

/// Per-session numbers for identities that must not be shown raw (device addresses, node and
/// subscriber ids). Only a keyed hash of each id is kept in memory, with a key that is new for
/// every channel, so an id can be told apart within one session but not recognised in the next.
#[derive(Default)]
pub struct Labels {
    seen: HashMap<u64, u32>,
    key: std::collections::hash_map::RandomState,
}

impl Labels {
    /// 1 for the first id seen, 2 for the next new one, and so on.
    pub fn number(&mut self, id: &[u8]) -> u32 {
        // shortcut: forgets everyone after 50 000 devices, a crowd no single receiver hears in one session.
        if self.seen.len() > 50_000 {
            self.seen.clear();
        }
        let next = self.seen.len() as u32 + 1;
        *self.seen.entry(self.key.hash_one(id)).or_insert(next)
    }

    /// "device #N".
    pub fn label(&mut self, id: &[u8]) -> String {
        format!("device #{}", self.number(id))
    }
}

/// Degrees rounded to 0.01° (about 1 km), so a reported position cannot pin down a person or a home.
pub fn round_1km(deg: f64) -> f64 {
    (deg * 100.0).round() / 100.0
}

pub trait DevicePlugin: Send + Sync {
    fn id(&self) -> &'static str;
    fn enumerate(&self) -> Vec<DeviceInfo>;
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>>;
    /// Opens the radio for transmitting. Half-duplex: it fails while the radio is open for
    /// receiving. Only `sdr_session::transmit` may call it: that is where the gate is.
    fn open_tx(&self, _info: &DeviceInfo) -> Result<Box<dyn TxDevice>> {
        Err(sdr_core::Error::InvalidArgument("this radio cannot transmit".into()))
    }
}

/// How a transmission is set up.
#[derive(Debug, Clone, PartialEq)]
pub struct TxSettings {
    pub freq_hz: f64,
    pub rate: f64,
    /// The radio's transmit gain, dB (HackRF: 0–47).
    pub gain_db: u32,
    /// The RF amplifier.
    pub amp: bool,
}

/// The transmit side of a radio. Whatever happens (an error, a drop), it must end with the
/// transmitter off.
pub trait TxDevice: Send {
    fn info(&self) -> &DeviceInfo;
    /// Tunes, sets the rate and gains, and starts transmitting.
    fn start(&mut self, settings: &TxSettings) -> Result<()>;
    /// Sends IQ (full scale ±1). An error turns the transmitter off.
    fn write(&mut self, iq: &[Complex32]) -> Result<()>;
    /// Sends what is queued and turns the transmitter off.
    fn stop(&mut self) -> Result<()>;
    /// Times the radio ran out of samples so far in this transmission (0 if it cannot tell).
    fn underflows(&self) -> u64 {
        0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChannelDescriptor {
    pub id: &'static str,
    pub name: &'static str,
    /// Minimum IQ rate the channel needs. The host decimates by the largest integer factor that
    /// keeps the rate at or above this, and passes the actual rate to `create`.
    pub min_sample_rate: f64,
}

/// What a channel produced from one IQ block.
#[derive(Debug, Default)]
pub struct ChannelOutput {
    /// Audio at `RxChannel::audio_rate()`: mono, or interleaved L,R frames when `stereo`.
    pub audio: Vec<f32>,
    pub stereo: bool,
    /// Decoded data, tagged by the host with the channel id.
    pub events: Vec<PluginEvent>,
}

pub trait RxChannelPlugin: Send + Sync {
    fn descriptor(&self) -> ChannelDescriptor;
    /// Highest IQ rate the channel can make use of (wideband channels such as video). When set, the
    /// host decimates by the smallest factor that brings the rate to or below it, never below
    /// `min_sample_rate`. `None` (the default): decimate as close to `min_sample_rate` as possible.
    fn max_sample_rate(&self) -> Option<f64> {
        None
    }
    /// The IQ rate one channel made with `settings` wants, for channels whose bandwidth is a
    /// setting (a flowgraph's Receiver IQ). When set, the host decimates by the largest factor that
    /// keeps the rate at or above it (never below `min_sample_rate`) in place of `max_sample_rate`,
    /// and plans again when the settings change. `None` (the default): the plugin's rates decide.
    fn sample_rate_for(&self, _settings: &Value) -> Option<f64> {
        None
    }
    /// `settings` may be `Value::Null`, meaning defaults. `input_rate` >= `min_sample_rate`.
    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>>;
}

pub trait RxChannel: Send {
    /// `iq` is centred on the channel, at the `input_rate` given to `create`.
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput);
    fn audio_rate(&self) -> Option<f64> {
        None
    }
    fn settings(&self) -> Value;
    fn set_settings(&mut self, settings: Value) -> Result<()>;
}

#[derive(Default)]
pub struct Registry {
    devices: Vec<Box<dyn DevicePlugin>>,
    rx_channels: Vec<Box<dyn RxChannelPlugin>>,
}

impl Registry {
    pub fn add_device(&mut self, p: impl DevicePlugin + 'static) {
        self.devices.push(Box::new(p));
    }

    pub fn add_rx_channel(&mut self, p: impl RxChannelPlugin + 'static) {
        self.rx_channels.push(Box::new(p));
    }

    pub fn devices(&self) -> &[Box<dyn DevicePlugin>] {
        &self.devices
    }

    pub fn rx_channels(&self) -> &[Box<dyn RxChannelPlugin>] {
        &self.rx_channels
    }

    pub fn device(&self, id: &str) -> Option<&dyn DevicePlugin> {
        self.devices.iter().find(|p| p.id() == id).map(|p| p.as_ref())
    }

    pub fn rx_channel(&self, id: &str) -> Option<&dyn RxChannelPlugin> {
        self.rx_channels.iter().find(|p| p.descriptor().id == id).map(|p| p.as_ref())
    }
}

/// The decimation factor the host uses for a channel of `p` made with `settings` at IQ rate `rate`:
/// the largest integer that keeps `min_sample_rate` (or the instance's wanted rate), or the
/// smallest that reaches `max_sample_rate`. The caller checks `rate` is at least `min_sample_rate`.
pub fn decimation(p: &dyn RxChannelPlugin, settings: &Value, rate: f64) -> usize {
    let most = ((rate / p.descriptor().min_sample_rate).floor() as usize).max(1);
    match (p.sample_rate_for(settings), p.max_sample_rate()) {
        (Some(want), _) => ((rate / want).floor() as usize).clamp(1, most),
        (None, Some(max)) => ((rate / max).ceil() as usize).clamp(1, most),
        (None, None) => most,
    }
}

/// Checks every RX channel plugin must pass. Call it from each plugin's tests.
pub fn test_rx_channel(plugin: &dyn RxChannelPlugin) {
    let d = plugin.descriptor();
    assert!(!d.id.is_empty() && !d.name.is_empty(), "descriptor needs id and name");
    assert!(d.min_sample_rate > 0.0, "{}: min_sample_rate must be positive", d.id);
    if let Some(max) = plugin.max_sample_rate() {
        assert!(max >= d.min_sample_rate, "{}: max_sample_rate below min_sample_rate", d.id);
    }

    let mut ch = plugin.create(Value::Null, d.min_sample_rate).expect("create with default settings");
    let settings = ch.settings();
    if let Some(want) = plugin.sample_rate_for(&settings) {
        assert!(want > 0.0, "{}: sample_rate_for must be positive", d.id);
    }
    let mut again = plugin.create(settings.clone(), d.min_sample_rate * 1.7).expect("create from its own settings at another rate");
    assert_eq!(again.settings(), settings, "{}: settings must round-trip", d.id);
    ch.set_settings(settings).expect("set_settings with its own settings");

    let mut out = ChannelOutput::default();
    for len in [0, 1, 7, 4096] {
        ch.process(&vec![Complex32::new(0.5, -0.5); len], &mut out);
        again.process(&vec![Complex32::default(); len], &mut out);
    }
    // One second of seeded noise (xorshift32), in uneven blocks: no input may panic a decoder.
    let mut x = 0x9E37_79B9u32;
    let mut rnd = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    let noise: Vec<Complex32> = (0..d.min_sample_rate as usize).map(|_| Complex32::new(rnd(), rnd())).collect();
    for block in noise.chunks(8191) {
        ch.process(block, &mut out);
    }
    if let Some(rate) = ch.audio_rate() {
        assert!(rate > 0.0, "{}: audio_rate must be positive", d.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs 50 kS/s; may use up to `max`; an instance asks for `settings["rate"]`.
    struct Rates(Option<f64>);
    impl RxChannelPlugin for Rates {
        fn descriptor(&self) -> ChannelDescriptor {
            ChannelDescriptor { id: "rates", name: "Rates", min_sample_rate: 50_000.0 }
        }
        fn max_sample_rate(&self) -> Option<f64> {
            self.0
        }
        fn sample_rate_for(&self, settings: &Value) -> Option<f64> {
            settings.get("rate").and_then(Value::as_f64)
        }
        fn create(&self, _: Value, _: f64) -> Result<Box<dyn RxChannel>> {
            Err(sdr_core::Error::InvalidArgument("not run".into()))
        }
    }

    #[test]
    fn decimation_follows_the_instance_then_the_plugin() {
        let ask = |r: f64| serde_json::json!({ "rate": r });
        // The plugin's own rates: as close to the minimum as it goes, or up to the maximum.
        assert_eq!(decimation(&Rates(None), &Value::Null, 1e6), 20);
        assert_eq!(decimation(&Rates(Some(400e3)), &Value::Null, 1e6), 3);
        // An instance's wanted rate: at or above it, never under the minimum, never below 1.
        assert_eq!(decimation(&Rates(Some(400e3)), &ask(250e3), 1e6), 4);
        assert_eq!(decimation(&Rates(None), &ask(240e3), 1e6), 4);
        assert_eq!(decimation(&Rates(None), &ask(10e3), 1e6), 20);
        assert_eq!(decimation(&Rates(None), &ask(5e6), 1e6), 1);
    }
}
