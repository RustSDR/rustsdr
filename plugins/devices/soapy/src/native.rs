//! libSoapySDR loaded with dlopen, and a `Device` on top of its C API.

use super::*;
use libloading::Library;
use sdr_core::Error;
use serde_json::Value;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_longlong, c_void};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

const RX: c_int = 1;
const TIMEOUT: c_int = -1;
const OVERFLOW: c_int = -4;
/// readStream waits at most this long; this many quiet reads in a row means the radio is gone.
const READ_TIMEOUT_US: c_long = 100_000;
const QUIET_READS: u32 = 30;

#[repr(C)]
pub struct Kwargs {
    size: usize,
    keys: *mut *mut c_char,
    vals: *mut *mut c_char,
}

pub enum SoapyDevice {}
pub enum SoapyStream {}

macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case)]
        pub struct Api {
            _lib: Library,
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }
        impl Api {
            /// Every symbol, or `None` if one is missing.
            #[allow(non_snake_case)]
            fn from_lib(lib: Library) -> Option<Api> {
                // SAFETY: the types are the prototypes in SoapySDR's headers (ABI >= 0.8, checked by the caller).
                $(let $name = *unsafe { lib.get::<unsafe extern "C" fn($($arg),*) $(-> $ret)?>(concat!(stringify!($name), "\0").as_bytes()) }.ok()?;)*
                Some(Api { _lib: lib, $($name,)* })
            }
        }
    };
}

api! {
    SoapySDR_errToStr: fn(c_int) -> *const c_char;
    SoapySDR_free: fn(*mut c_void);
    SoapySDRStrings_clear: fn(*mut *mut *mut c_char, usize);
    SoapySDRKwargsList_clear: fn(*mut Kwargs, usize);
    SoapySDRDevice_lastError: fn() -> *const c_char;
    SoapySDRDevice_enumerate: fn(*const Kwargs, *mut usize) -> *mut Kwargs;
    SoapySDRDevice_make: fn(*const Kwargs) -> *mut SoapyDevice;
    SoapySDRDevice_unmake: fn(*mut SoapyDevice) -> c_int;
    SoapySDRDevice_getStreamFormats: fn(*const SoapyDevice, c_int, usize, *mut usize) -> *mut *mut c_char;
    SoapySDRDevice_setupStream: fn(*mut SoapyDevice, c_int, *const c_char, *const usize, usize, *const Kwargs) -> *mut SoapyStream;
    SoapySDRDevice_closeStream: fn(*mut SoapyDevice, *mut SoapyStream) -> c_int;
    SoapySDRDevice_activateStream: fn(*mut SoapyDevice, *mut SoapyStream, c_int, c_longlong, usize) -> c_int;
    SoapySDRDevice_deactivateStream: fn(*mut SoapyDevice, *mut SoapyStream, c_int, c_longlong) -> c_int;
    SoapySDRDevice_readStream: fn(*mut SoapyDevice, *mut SoapyStream, *const *mut c_void, usize, *mut c_int, *mut c_longlong, c_long) -> c_int;
    SoapySDRDevice_setFrequency: fn(*mut SoapyDevice, c_int, usize, f64, *const Kwargs) -> c_int;
    SoapySDRDevice_getFrequency: fn(*const SoapyDevice, c_int, usize) -> f64;
    SoapySDRDevice_hasGainMode: fn(*const SoapyDevice, c_int, usize) -> bool;
    SoapySDRDevice_setGainMode: fn(*mut SoapyDevice, c_int, usize, bool) -> c_int;
    SoapySDRDevice_setGain: fn(*mut SoapyDevice, c_int, usize, f64) -> c_int;
    SoapySDRDevice_getGainRange: fn(*const SoapyDevice, c_int, usize) -> Range;
    SoapySDRDevice_setSampleRate: fn(*mut SoapyDevice, c_int, usize, f64) -> c_int;
    SoapySDRDevice_getSampleRate: fn(*const SoapyDevice, c_int, usize) -> f64;
    SoapySDRDevice_getSampleRateRange: fn(*const SoapyDevice, c_int, usize, *mut usize) -> *mut Range;
    SoapySDRDevice_setBandwidth: fn(*mut SoapyDevice, c_int, usize, f64) -> c_int;
    SoapySDRDevice_getBandwidthRange: fn(*const SoapyDevice, c_int, usize, *mut usize) -> *mut Range;
    SoapySDRDevice_getFrequencyRange: fn(*const SoapyDevice, c_int, usize, *mut usize) -> *mut Range;
    SoapySDRDevice_listAntennas: fn(*const SoapyDevice, c_int, usize, *mut usize) -> *mut *mut c_char;
    SoapySDRDevice_setAntenna: fn(*mut SoapyDevice, c_int, usize, *const c_char) -> c_int;
    SoapySDRDevice_getAntenna: fn(*const SoapyDevice, c_int, usize) -> *mut c_char;
}

/// The first candidate that loads, has a supported ABI and every symbol.
pub fn load_from(paths: &[&str]) -> Option<Api> {
    paths.iter().find_map(|p| {
        // SAFETY: loading runs the library's initialisers; libSoapySDR's only register its own state.
        let lib = unsafe { open_global(p) }.ok()?;
        // SAFETY: SoapySDR_getABIVersion() -> const char*, a static string.
        let abi = unsafe { lib.get::<unsafe extern "C" fn() -> *const c_char>(b"SoapySDR_getABIVersion\0").ok().map(|f| cstr(f())) }?;
        if abi_supported(&abi) { Api::from_lib(lib) } else { None }
    })
}

/// Opens a library. On Unix its symbols are made global: SoapySDR's modules (librtlsdrSupport.so, …)
/// look up libSoapySDR's C++ symbols there, and fail to load when it was opened privately.
unsafe fn open_global(p: &str) -> std::result::Result<Library, libloading::Error> {
    #[cfg(unix)]
    {
        use libloading::os::unix::{Library as Unix, RTLD_GLOBAL, RTLD_NOW};
        unsafe { Unix::open(Some(p), RTLD_NOW | RTLD_GLOBAL) }.map(Library::from)
    }
    #[cfg(not(unix))]
    unsafe {
        Library::new(p)
    }
}

pub fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| load_from(library_candidates(std::env::consts::OS))).as_ref()
}

fn cstr(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

/// SAFETY: `k` must be a valid kwargs from libSoapySDR.
unsafe fn kwargs_to_vec(k: &Kwargs) -> Vec<(String, String)> {
    (0..k.size).map(|i| unsafe { (cstr(*k.keys.add(i)), cstr(*k.vals.add(i))) }).collect()
}

/// SAFETY: `p` must be a range array of length `n` from libSoapySDR (freed here).
unsafe fn take_ranges(api: &Api, p: *mut Range, n: usize) -> Vec<Range> {
    if p.is_null() {
        return Vec::new();
    }
    let v = unsafe { std::slice::from_raw_parts(p, n) }.to_vec();
    unsafe { (api.SoapySDR_free)(p.cast()) };
    v
}

pub fn list(api: Option<&Api>) -> Vec<DeviceInfo> {
    let Some(api) = api else { return Vec::new() };
    let mut n = 0;
    // SAFETY: null args = all devices; the list is freed with KwargsList_clear.
    let p = unsafe { (api.SoapySDRDevice_enumerate)(null(), &mut n) };
    if p.is_null() {
        return Vec::new();
    }
    let all: Vec<_> = (0..n).map(|i| unsafe { kwargs_to_vec(&*p.add(i)) }).collect();
    unsafe { (api.SoapySDRKwargsList_clear)(p, n) };
    all.iter().filter_map(|kv| entry(kv)).collect()
}

pub struct SoapyDev {
    api: &'static Api,
    dev: *mut SoapyDevice,
    stream: *mut SoapyStream,
    cs16: bool,
    active: bool,
    raw: Vec<i16>,
    info: DeviceInfo,
    rate: f64,
    freq: f64,
    rates: Vec<f64>,
    /// Where it tunes (min, max) Hz, as the SoapySDR driver reports it.
    tunes: Vec<(f64, f64)>,
    gain: Range,
    settings: Settings,
    /// The baseband filter widths the radio takes (empty: none settable), and the user's choice
    /// (`None`: follow the sample rate).
    filters: Vec<Range>,
    filter: Option<f64>,
}

// SAFETY: the handles are used by one thread at a time (the session that owns the device).
unsafe impl Send for SoapyDev {}

pub fn open(api: Option<&'static Api>, info: &DeviceInfo) -> Result<SoapyDev> {
    let api = api.ok_or_else(|| Error::NotFound(INSTALL_HINT.into()))?;
    let args = parse_args(&info.id);
    let cs = |s: &str| CString::new(s).map_err(|_| Error::InvalidArgument(format!("bad device id {:?}", info.id)));
    let keys = args.iter().map(|(k, _)| cs(k)).collect::<Result<Vec<_>>>()?;
    let vals = args.iter().map(|(_, v)| cs(v)).collect::<Result<Vec<_>>>()?;
    let mut kp: Vec<*mut c_char> = keys.iter().map(|c| c.as_ptr().cast_mut()).collect();
    let mut vp: Vec<*mut c_char> = vals.iter().map(|c| c.as_ptr().cast_mut()).collect();
    let kw = Kwargs { size: args.len(), keys: kp.as_mut_ptr(), vals: vp.as_mut_ptr() };
    // SAFETY: make only reads `kw`, whose strings outlive the call.
    let dev = unsafe { (api.SoapySDRDevice_make)(&kw) };
    if dev.is_null() {
        return Err(Error::Device(format!("SoapySDR could not open {}: {}", info.label, cstr(unsafe { (api.SoapySDRDevice_lastError)() }))));
    }
    let driver = args.iter().find(|(k, _)| k == "driver").map_or("SoapySDR", |(_, v)| v.as_str());
    let mut d = SoapyDev {
        api,
        dev,
        stream: null_mut(),
        cs16: false,
        active: false,
        raw: Vec::new(),
        info: info.clone(),
        rate: 0.0,
        freq: 0.0,
        rates: Vec::new(),
        tunes: Vec::new(),
        gain: Range { min: 0.0, max: 0.0, step: 0.0 },
        settings: Settings { tuner: format!("{driver} via SoapySDR"), ..Default::default() },
        filters: Vec::new(),
        filter: None,
    };
    // From here on `d`'s Drop releases the device on error.
    unsafe {
        let mut n = 0;
        let mut f = (api.SoapySDRDevice_getStreamFormats)(dev, RX, 0, &mut n);
        if !f.is_null() {
            d.cs16 = !(0..n).any(|i| cstr(*f.add(i)) == "CF32");
            (api.SoapySDRStrings_clear)(&mut f, n);
        }
        let mut n = 0;
        d.rates = rates_from_ranges(&take_ranges(api, (api.SoapySDRDevice_getSampleRateRange)(dev, RX, 0, &mut n), n));
        let mut n = 0;
        d.tunes = take_ranges(api, (api.SoapySDRDevice_getFrequencyRange)(dev, RX, 0, &mut n), n).iter().map(|r| (r.min, r.max)).filter(|(lo, hi)| hi > lo).collect();
        d.gain = (api.SoapySDRDevice_getGainRange)(dev, RX, 0);
        d.settings.gains_db = gain_steps(d.gain);
        d.settings.has_auto_gain = (api.SoapySDRDevice_hasGainMode)(dev, RX, 0);
        let mut n = 0;
        d.filters = take_ranges(api, (api.SoapySDRDevice_getBandwidthRange)(dev, RX, 0, &mut n), n);
        let mut n = 0;
        let mut a = (api.SoapySDRDevice_listAntennas)(dev, RX, 0, &mut n);
        if !a.is_null() {
            d.settings.antennas = (0..n).map(|i| cstr(*a.add(i))).collect();
            (api.SoapySDRStrings_clear)(&mut a, n);
        }
        let now = (api.SoapySDRDevice_getAntenna)(dev, RX, 0);
        d.settings.antenna = cstr(now);
        if !now.is_null() {
            (api.SoapySDR_free)(now.cast());
        }
    }
    match nearest_rate(&d.rates, DEFAULT_RATE) {
        Some(r) => d.set_sample_rate(r)?,
        None => d.rate = unsafe { (api.SoapySDRDevice_getSampleRate)(dev, RX, 0) },
    }
    // Default: the radio's AGC if it has one, else the middle of the range.
    let g = if d.settings.has_auto_gain || d.settings.gains_db.is_empty() { None } else { Some(d.settings.gains_db[d.settings.gains_db.len() / 2]) };
    d.apply_gain(g)?;
    // A radio that cannot tune to 100 MHz (HF-only) keeps its own frequency.
    let _ = d.set_frequency(100e6);
    d.freq = unsafe { (api.SoapySDRDevice_getFrequency)(dev, RX, 0) };
    let format = if d.cs16 { c"CS16" } else { c"CF32" };
    d.stream = unsafe { (api.SoapySDRDevice_setupStream)(dev, RX, format.as_ptr(), &0, 1, null()) };
    if d.stream.is_null() {
        return Err(d.error("setting up the stream"));
    }
    Ok(d)
}

impl SoapyDev {
    fn error(&self, what: &str) -> Error {
        Error::Device(format!("{what}: {}", cstr(unsafe { (self.api.SoapySDRDevice_lastError)() })))
    }

    fn check(&self, code: c_int, what: &str) -> Result<()> {
        if code == 0 { Ok(()) } else { Err(self.error(what)) }
    }

    fn deactivate(&mut self) {
        if self.active {
            unsafe { (self.api.SoapySDRDevice_deactivateStream)(self.dev, self.stream, 0, 0) };
            self.active = false;
        }
    }

    /// The baseband filter: the view width, or the user's, where the radio has a settable filter.
    fn apply_filter(&mut self) {
        if let Some(bw) = filter_width(&self.filters, self.rate, self.filter) {
            unsafe { (self.api.SoapySDRDevice_setBandwidth)(self.dev, RX, 0, bw) };
        }
    }

    fn apply_gain(&mut self, g: Option<f64>) -> Result<()> {
        let (api, dev) = (self.api, self.dev);
        if self.settings.has_auto_gain {
            self.check(unsafe { (api.SoapySDRDevice_setGainMode)(dev, RX, 0, g.is_none()) }, "setting automatic gain")?;
        }
        if let Some(g) = g {
            self.check(unsafe { (api.SoapySDRDevice_setGain)(dev, RX, 0, g) }, "setting the gain")?;
        }
        self.settings.gain_db = g;
        Ok(())
    }
}

impl Drop for SoapyDev {
    fn drop(&mut self) {
        self.deactivate();
        unsafe {
            if !self.stream.is_null() {
                (self.api.SoapySDRDevice_closeStream)(self.dev, self.stream);
            }
            (self.api.SoapySDRDevice_unmake)(self.dev);
        }
    }
}

impl Device for SoapyDev {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn sample_rate(&self) -> f64 {
        self.rate
    }
    fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
        self.deactivate();
        let (api, dev) = (self.api, self.dev);
        self.check(unsafe { (api.SoapySDRDevice_setSampleRate)(dev, RX, 0, hz) }, "setting the sample rate")?;
        self.rate = unsafe { (api.SoapySDRDevice_getSampleRate)(dev, RX, 0) };
        self.apply_filter();
        Ok(())
    }
    fn frequency(&self) -> f64 {
        self.freq
    }
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        self.tunes.clone()
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        self.check(unsafe { (self.api.SoapySDRDevice_setFrequency)(self.dev, RX, 0, hz, null()) }, "tuning")?;
        self.freq = hz;
        Ok(())
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        let (api, dev, stream) = (self.api, self.dev, self.stream);
        if !self.active {
            self.check(unsafe { (api.SoapySDRDevice_activateStream)(dev, stream, 0, 0, 0) }, "starting the stream")?;
            self.active = true;
        }
        let (mut n, mut quiet) = (0, 0);
        while n < buf.len() {
            let want = buf.len() - n;
            let p: *mut c_void = if self.cs16 {
                self.raw.resize(want * 2, 0);
                self.raw.as_mut_ptr().cast()
            } else {
                // Complex32 is #[repr(C)] (re, im): the CF32 layout.
                buf[n..].as_mut_ptr().cast()
            };
            let (mut flags, mut time) = (0, 0);
            // SAFETY: `p` has room for `want` samples in the stream's format.
            let r = unsafe { (api.SoapySDRDevice_readStream)(dev, stream, &p, want, &mut flags, &mut time, READ_TIMEOUT_US) };
            match r {
                r if r > 0 => {
                    let r = r as usize;
                    if self.cs16 {
                        cs16_to_cf32(&self.raw[..r * 2], &mut buf[n..n + r]);
                    }
                    n += r;
                    quiet = 0;
                }
                // Samples were dropped; the stream goes on.
                OVERFLOW => {}
                0 | TIMEOUT => {
                    quiet += 1;
                    if quiet >= QUIET_READS {
                        return Err(Error::Device(format!("{} stopped sending samples (unplugged?)", self.info.label)));
                    }
                }
                e => return Err(Error::Device(format!("{}: {}", self.info.label, cstr(unsafe { (api.SoapySDR_errToStr)(e) })))),
            }
        }
        Ok(n)
    }
    fn sample_rates(&self) -> Vec<f64> {
        self.rates.clone()
    }
    fn settings(&self) -> Value {
        let mut v = serde_json::to_value(&self.settings).expect("settings serialize");
        // The app shows its Filter control (null = automatic) only when the key is there.
        if !self.filters.is_empty() {
            v["bandwidth_hz"] = self.filter.into();
        }
        v
    }
    fn set_settings(&mut self, v: Value) -> Result<()> {
        if !self.filters.is_empty() && v.get("bandwidth_hz").is_some() {
            let want = v["bandwidth_hz"].as_f64();
            if want != self.filter {
                self.filter = want;
                self.apply_filter();
            }
        }
        let new: Settings = serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if !new.antenna.is_empty() && new.antenna != self.settings.antenna {
            check_antenna(&self.settings.antennas, &new.antenna)?;
            let name = CString::new(new.antenna.as_str()).map_err(|_| Error::InvalidArgument("bad antenna name".into()))?;
            self.check(unsafe { (self.api.SoapySDRDevice_setAntenna)(self.dev, RX, 0, name.as_ptr()) }, "choosing the antenna")?;
            self.settings.antenna = new.antenna.clone();
        }
        match new.gain_db {
            None if !self.settings.has_auto_gain => return Err(Error::InvalidArgument("this radio has no automatic gain; choose a gain".into())),
            Some(g) if !(self.gain.min - 0.01..=self.gain.max + 0.01).contains(&g) => {
                return Err(Error::InvalidArgument(format!("gain is {}–{} dB", self.gain.min, self.gain.max)));
            }
            _ => {}
        }
        if new.gain_db != self.settings.gain_db {
            self.apply_gain(new.gain_db)?;
        }
        Ok(())
    }
}
