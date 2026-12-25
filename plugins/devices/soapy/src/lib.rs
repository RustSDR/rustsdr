//! SoapySDR bridge: radios without a native driver here (SDRplay, PlutoSDR, LimeSDR, bladeRF, …)
//! through the SoapySDR modules the user has installed. libSoapySDR is loaded at run time, so the
//! app builds and runs without it; then this plugin simply lists nothing.
//! Written from SoapySDR's public C API headers (Device.h, Types.h, Errors.h, Version.h; Boost licence).
#![cfg_attr(target_arch = "wasm32", allow(unused))]

#[cfg(not(target_arch = "wasm32"))]
mod native;

use sdr_core::{Complex32, Device, DeviceInfo, Result};
use sdr_plugin_api::{DevicePlugin, Registry};
use serde::{Deserialize, Serialize};

pub const DRIVER: &str = "soapy";

pub const INSTALL_HINT: &str = "Install SoapySDR and its module for your radio (e.g. brew install soapysdr soapyairspy)";

/// SoapySDR drivers for radios that have a native driver here: listing them twice would only confuse.
const NATIVE: &[&str] = &["rtlsdr", "hackrf"];

/// Rate a radio opens at (the nearest one it supports).
const DEFAULT_RATE: f64 = 2.4e6;
/// The DSP chain is not meant for more (HackRF's top rate).
const MAX_RATE: f64 = 20e6;
/// Rates offered from a continuous range.
const RATE_STEPS: [f64; 20] = [0.25e6, 0.5e6, 1e6, 1.024e6, 1.536e6, 2e6, 2.048e6, 2.4e6, 2.5e6, 3e6, 3.2e6, 4e6, 5e6, 6e6, 8e6, 10e6, 12e6, 15e6, 16e6, 20e6];

/// `SoapySDRRange`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

/// Keys the app's gain controls understand (same as the RTL-SDR and mini SDR drivers).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Overall gain, spread over the radio's stages by SoapySDR; `None` = the radio's AGC.
    pub gain_db: Option<f64>,
    /// Read-only.
    pub gains_db: Vec<f64>,
    pub has_auto_gain: bool,
    pub tuner: String,
    /// The input in use, one of `antennas` (empty when the radio names none).
    pub antenna: String,
    /// Read-only: the inputs the SoapySDR module reports.
    pub antennas: Vec<String>,
}

/// The baseband filter to set: the user's width, or the sample rate (`None`), within what the
/// radio reports. `None` when it reports no settable filter.
pub fn filter_width(ranges: &[Range], rate: f64, want: Option<f64>) -> Option<f64> {
    let lo = ranges.iter().map(|r| r.min).reduce(f64::min)?;
    let hi = ranges.iter().map(|r| r.max).reduce(f64::max)?;
    Some(want.unwrap_or(rate).clamp(lo, hi.max(lo)))
}

/// An antenna the user picked, if the radio has it.
pub fn check_antenna(antennas: &[String], want: &str) -> Result<()> {
    if antennas.iter().any(|a| a == want) {
        Ok(())
    } else {
        Err(sdr_core::Error::InvalidArgument(format!("this radio's inputs are {}", antennas.join(", "))))
    }
}

pub fn register(reg: &mut Registry) {
    reg.add_device(SoapyPlugin);
}

/// What to tell the user in the device picker when libSoapySDR is not installed.
pub fn install_hint() -> Option<&'static str> {
    #[cfg(not(target_arch = "wasm32"))]
    return native::api().is_none().then_some(INSTALL_HINT);
    #[cfg(target_arch = "wasm32")]
    None
}

pub struct SoapyPlugin;

impl DevicePlugin for SoapyPlugin {
    fn id(&self) -> &'static str {
        DRIVER
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        #[cfg(not(target_arch = "wasm32"))]
        return native::list(native::api());
        #[cfg(target_arch = "wasm32")]
        Vec::new()
    }
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        #[cfg(not(target_arch = "wasm32"))]
        return Ok(Box::new(native::open(native::api(), info)?));
        #[cfg(target_arch = "wasm32")]
        Err(sdr_core::Error::Device("SoapySDR radios need the desktop app".into()))
    }
}

/// libSoapySDR file names to try, in order. Bare names go through the system's library search.
pub fn library_candidates(os: &str) -> &'static [&'static str] {
    match os {
        "macos" => &["libSoapySDR.dylib", "/opt/homebrew/lib/libSoapySDR.dylib", "/usr/local/lib/libSoapySDR.dylib"],
        "windows" => &["SoapySDR.dll"],
        _ => &["libSoapySDR.so.0.8", "libSoapySDR.so.0.9", "libSoapySDR.so", "/usr/local/lib/libSoapySDR.so.0.8", "/usr/local/lib/libSoapySDR.so"],
    }
}

/// The C calls used here have these signatures from ABI 0.8 on (0.7's `setupStream` differs).
pub fn abi_supported(abi: &str) -> bool {
    let mut it = abi.split(['.', '-']).map(|p| p.parse::<u32>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0)) >= (0, 8)
}

/// SoapySDR markup ("driver=airspy,serial=…") into key/value pairs.
pub fn parse_args(s: &str) -> Vec<(String, String)> {
    s.split(',').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect()
}

/// One enumerated device as a picker entry. Its id is the markup `make` needs, minus the free-text
/// label (which may contain commas).
pub fn entry(kv: &[(String, String)]) -> Option<DeviceInfo> {
    let get = |key: &str| kv.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let driver = get("driver").unwrap_or("SoapySDR");
    // RUSTSDR_SOAPY_NATIVE=1 lists them too, to test the bridge with an RTL-SDR or HackRF.
    if NATIVE.contains(&driver) && std::env::var_os("RUSTSDR_SOAPY_NATIVE").is_none() {
        return None;
    }
    let id = kv.iter().filter(|(k, _)| k != "label").map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",");
    let label = match (get("label"), get("serial")) {
        (Some(l), _) if !l.is_empty() => l.to_string(),
        (_, Some(s)) => format!("{driver} {s}"),
        _ => driver.to_string(),
    };
    Some(DeviceInfo { driver: DRIVER.into(), id, label })
}

/// Rates to offer: discrete ones as they are, continuous ranges as the usual steps inside them.
pub fn rates_from_ranges(ranges: &[Range]) -> Vec<f64> {
    let in_range = |c: f64, r: &Range| c >= r.min && c <= r.max && (r.step <= 0.0 || (r.min + ((c - r.min) / r.step).round() * r.step - c).abs() < 1.0);
    let mut out: Vec<f64> = ranges.iter().filter(|r| r.max - r.min < 1.0).map(|r| r.min).collect();
    out.extend(RATE_STEPS.iter().copied().filter(|&c| ranges.iter().any(|r| r.max - r.min >= 1.0 && in_range(c, r))));
    out.retain(|&r| r > 0.0 && r <= MAX_RATE);
    out.sort_by(f64::total_cmp);
    out.dedup_by(|a, b| (*a - *b).abs() < 1.0);
    out
}

pub fn nearest_rate(rates: &[f64], want: f64) -> Option<f64> {
    rates.iter().copied().min_by(|a, b| (a - want).abs().total_cmp(&(b - want).abs()))
}

/// Gain slider positions for the overall gain range, at most ~200 of them.
pub fn gain_steps(r: Range) -> Vec<f64> {
    if r.max - r.min < 0.01 {
        return Vec::new();
    }
    let step = if r.step > 0.0 { r.step } else { 1.0 }.max((r.max - r.min) / 200.0);
    let n = ((r.max - r.min) / step + 1e-9).floor() as usize;
    (0..=n).map(|i| ((r.min + i as f64 * step) * 100.0).round() / 100.0).collect()
}

/// CS16 interleaved I/Q to the app's samples.
pub fn cs16_to_cf32(raw: &[i16], out: &mut [Complex32]) {
    for (s, iq) in out.iter_mut().zip(raw.as_chunks::<2>().0) {
        *s = Complex32::new(iq[0] as f32 / 32768.0, iq[1] as f32 / 32768.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kv(s: &str) -> Vec<(String, String)> {
        parse_args(s)
    }

    #[test]
    fn enumerated_devices_become_entries() {
        let e = entry(&kv("driver=airspy,label=Airspy One [ab12],serial=ab12")).unwrap();
        assert_eq!((e.driver.as_str(), e.id.as_str(), e.label.as_str()), ("soapy", "driver=airspy,serial=ab12", "Airspy One [ab12]"));
        assert_eq!(parse_args(&e.id), kv("driver=airspy,serial=ab12"));
        assert_eq!(entry(&kv("driver=plutosdr,serial=1044")).unwrap().label, "plutosdr 1044");
        assert_eq!(entry(&kv("driver=lime")).unwrap().label, "lime");
        // Native drivers already list these.
        assert!(entry(&kv("driver=rtlsdr,serial=00000001")).is_none());
        assert!(entry(&kv("driver=hackrf,serial=0000")).is_none());
        assert!(parse_args("").is_empty());
    }

    #[test]
    fn cs16_scales_to_unit() {
        let mut out = [Complex32::default(); 2];
        cs16_to_cf32(&[i16::MIN, 16384, 0, -16384], &mut out);
        assert_eq!(out, [Complex32::new(-1.0, 0.5), Complex32::new(0.0, -0.5)]);
    }

    #[test]
    fn rates_from_discrete_and_continuous_ranges() {
        let d = |r| Range { min: r, max: r, step: 0.0 };
        // Airspy R2: two fixed rates.
        let airspy = rates_from_ranges(&[d(10e6), d(2.5e6)]);
        assert_eq!(airspy, vec![2.5e6, 10e6]);
        assert_eq!(nearest_rate(&airspy, DEFAULT_RATE), Some(2.5e6));
        // Pluto-like continuous range up to 61.44 MS/s: capped at 20 MS/s.
        let pluto = rates_from_ranges(&[Range { min: 65_105.0, max: 61.44e6, step: 0.0 }]);
        assert_eq!((pluto[0], *pluto.last().unwrap()), (0.25e6, 20e6));
        assert_eq!(nearest_rate(&pluto, DEFAULT_RATE), Some(2.4e6));
        // A stepped range keeps only rates on the grid.
        assert_eq!(rates_from_ranges(&[Range { min: 1e6, max: 3e6, step: 1e6 }]), vec![1e6, 2e6, 3e6]);
        assert!(rates_from_ranges(&[]).is_empty());
        assert_eq!(nearest_rate(&[], 2.4e6), None);
    }

    #[test]
    fn filter_follows_the_rate_or_the_user_within_the_radio() {
        let r = [Range { min: 0.2e6, max: 8e6, step: 0.0 }, Range { min: 10e6, max: 28e6, step: 0.0 }];
        assert_eq!(filter_width(&r, 2.4e6, None), Some(2.4e6));
        assert_eq!(filter_width(&r, 2.4e6, Some(1.5e6)), Some(1.5e6));
        assert_eq!(filter_width(&r, 2.4e6, Some(50e6)), Some(28e6));
        assert_eq!(filter_width(&r, 0.1e6, None), Some(0.2e6));
        assert_eq!(filter_width(&[], 2.4e6, Some(1e6)), None, "no settable filter");
    }

    #[test]
    fn antenna_must_be_one_the_radio_has() {
        let list = vec!["RX".to_string(), "Antenna B".to_string()];
        assert!(check_antenna(&list, "Antenna B").is_ok());
        assert!(check_antenna(&list, "TX/RX").unwrap_err().to_string().contains("RX, Antenna B"));
        // Settings without the new keys (an older saved state) still read.
        let s: Settings = serde_json::from_value(serde_json::json!({"gain_db": 20.0})).unwrap();
        assert!(s.antenna.is_empty() && s.antennas.is_empty());
    }

    #[test]
    fn gain_steps_cover_the_range() {
        assert_eq!(gain_steps(Range { min: 0.0, max: 3.0, step: 0.0 }), vec![0.0, 1.0, 2.0, 3.0]);
        assert_eq!(gain_steps(Range { min: 0.0, max: 1.0, step: 0.5 }), vec![0.0, 0.5, 1.0]);
        assert_eq!(gain_steps(Range { min: 0.0, max: 100.0, step: 0.01 }).len(), 201);
        assert!(gain_steps(Range { min: 0.0, max: 0.0, step: 0.0 }).is_empty());
    }

    #[test]
    fn library_search_order() {
        assert_eq!(library_candidates("macos")[0], "libSoapySDR.dylib");
        assert!(library_candidates("macos").contains(&"/opt/homebrew/lib/libSoapySDR.dylib"));
        assert_eq!(library_candidates("linux")[0], "libSoapySDR.so.0.8");
        assert_eq!(library_candidates("windows"), &["SoapySDR.dll"]);
        assert!(abi_supported("0.8") && abi_supported("0.8-3") && abi_supported("0.9") && abi_supported("1.0"));
        assert!(!abi_supported("0.7") && !abi_supported(""));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn absent_library_lists_nothing() {
        assert!(native::load_from(&["/nonexistent/libSoapySDR.dylib", "libNoSuchSoapySDR.so"]).is_none());
        assert!(native::list(None).is_empty());
        let info = DeviceInfo { driver: DRIVER.into(), id: "driver=airspy".into(), label: String::new() };
        assert!(native::open(None, &info).is_err());
        // Whatever this machine has installed, the plugin itself must not panic.
        let _ = SoapyPlugin.enumerate();
        assert_eq!(install_hint().is_some(), native::api().is_none());
    }

    /// `cargo test --release -p sdr-dev-soapy -- --ignored --nocapture` with SoapySDR, a module and a radio.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore]
    fn live_radio_streams() {
        let list = SoapyPlugin.enumerate();
        println!("found: {list:?}");
        let mut dev = SoapyPlugin.open(list.first().expect("plug in a SoapySDR radio")).unwrap();
        println!("rates {:?}, settings {}", dev.sample_rates(), dev.settings());
        // Each reported antenna can be chosen, and a filter width set where the radio has one.
        let mut s = dev.settings();
        for a in s["antennas"].as_array().cloned().unwrap_or_default().iter().rev() {
            s["antenna"] = a.clone();
            dev.set_settings(s.clone()).unwrap();
            assert_eq!(dev.settings()["antenna"], *a);
        }
        if s.get("bandwidth_hz").is_some() {
            s["bandwidth_hz"] = 1.5e6.into();
            dev.set_settings(s).unwrap();
            println!("filter {}", dev.settings()["bandwidth_hz"]);
        }
        dev.set_frequency(100e6).unwrap();
        let rate = dev.sample_rate();
        let mut buf = vec![Complex32::default(); (rate / 10.0) as usize];
        let t = std::time::Instant::now();
        let mut total = 0;
        while t.elapsed().as_secs_f64() < 3.0 {
            total += dev.read(&mut buf).unwrap();
        }
        let achieved = total as f64 / t.elapsed().as_secs_f64();
        println!("rate {rate:.0} S/s, received {achieved:.0} S/s");
        assert!(achieved > rate * 0.9, "dropped samples");
    }
}
