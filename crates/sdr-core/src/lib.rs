//! Domain layer. Everything else depends on this crate; it depends on nothing in the app.

pub mod iq;
pub mod tx;
use serde::{Deserialize, Serialize};
use std::fmt;

pub use num_complex::Complex32;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Device(String),
    InvalidArgument(String),
    NotFound(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Device(m) => write!(f, "device error: {m}"),
            Error::InvalidArgument(m) => write!(f, "invalid argument: {m}"),
            Error::NotFound(m) => write!(f, "not found: {m}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// Id of the device plugin that can open it, e.g. "rtlsdr".
    pub driver: String,
    /// Driver-specific id (serial number, path, url).
    pub id: String,
    pub label: String,
}

/// Port: a receiving SDR device. Implemented by device plugins (adapters).
pub trait Device: Send {
    fn info(&self) -> &DeviceInfo;
    fn sample_rate(&self) -> f64;
    fn set_sample_rate(&mut self, hz: f64) -> Result<()>;
    fn frequency(&self) -> f64;
    fn set_frequency(&mut self, hz: f64) -> Result<()>;
    /// Fill `buf` with IQ samples; returns how many were written.
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize>;
    /// Sample rates the user can choose from; empty means fixed.
    fn sample_rates(&self) -> Vec<f64> {
        Vec::new()
    }
    /// Driver-specific settings (gain, ppm, bias tee, …) as JSON; `Null` if none.
    fn settings(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
    fn set_settings(&mut self, _settings: serde_json::Value) -> Result<()> {
        Err(Error::InvalidArgument("this device has no settings".into()))
    }
}

/// Port: N phase-coherent receivers on one clock (KrakenSDR, clock-shared RTL-SDRs), for passive
/// radar and direction finding. Separate from `Device`, which stays single-channel.
pub trait MultiDevice: Send {
    fn channels(&self) -> usize;
    fn sample_rate(&self) -> f64;
    fn frequency(&self) -> f64;
    /// Retunes every channel (and recalibrates, so alignment holds after the PLLs relock).
    fn set_frequency(&mut self, hz: f64) -> Result<()>;
    /// Fills every `bufs[c]` (all the same length) with samples taken at the same instants,
    /// sample-aligned and phase-corrected to channel 0; returns how many per channel.
    fn read(&mut self, bufs: &mut [&mut [Complex32]]) -> Result<usize>;
    /// Per-channel sample offset, phase and coherence as JSON; `Null` if not calibrated.
    fn calibration(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
}

/// Decoded output from a plugin, e.g. an ADS-B frame or a JS8 message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginEvent {
    /// Channel instance id that produced it.
    pub source: u32,
    pub kind: String,
    pub payload: serde_json::Value,
}

/// Frontend → session. The same enum is used by the egui UI, the REST API and the web-worker boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Command {
    /// Ask every device plugin what it can see; answered with `Event::Devices`.
    ListDevices,
    OpenDevice {
        driver: String,
        id: String,
    },
    CloseDevice,
    /// Start or stop pulling samples from the device.
    SetRunning(bool),
    SetFrequency {
        hz: f64,
    },
    SetSampleRate {
        hz: f64,
    },
    AddChannel {
        plugin: String,
        offset_hz: f64,
        settings: serde_json::Value,
    },
    RemoveChannel {
        id: u32,
    },
    SetChannelOffset {
        id: u32,
        offset_hz: f64,
    },
    SetChannelSettings {
        id: u32,
        settings: serde_json::Value,
    },
    SetFftSize(usize),
    SetDeviceSettings(serde_json::Value),
}

/// Session → frontend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Devices(Vec<DeviceInfo>),
    DeviceOpened(DeviceInfo),
    DeviceClosed,
    Running(bool),
    /// What the open device offers: selectable sample rates and its current settings.
    DeviceCaps {
        sample_rates: Vec<f64>,
        settings: serde_json::Value,
    },
    FrequencyChanged {
        hz: f64,
    },
    SampleRateChanged {
        hz: f64,
    },
    ChannelAdded {
        id: u32,
        plugin: String,
        offset_hz: f64,
        settings: serde_json::Value,
    },
    ChannelOffset {
        id: u32,
        offset_hz: f64,
    },
    ChannelRemoved {
        id: u32,
    },
    ChannelSettings {
        id: u32,
        settings: serde_json::Value,
    },
    Plugin(PluginEvent),
    /// Power spectrum in dB across the device bandwidth, lowest frequency first.
    Spectrum {
        center_hz: f64,
        sample_rate: f64,
        db: Vec<f32>,
    },
    Error(String),
}
