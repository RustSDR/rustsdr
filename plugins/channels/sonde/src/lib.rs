//! Radiosonde (weather balloon) decoders: the Vaisala RS41 here, and in their own modules the Graw
//! DFM-06/09/17 ([`dfm`]), Meteomodem M10/M20 ([`m10`]), Vaisala RS92 ([`rs92`], serial and frame
//! only: it sends raw GPS, no position), InterMet iMet-4 ([`imet4`]) and iMet-54 ([`imet54`]),
//! Meisei iMS-100 and RS-11G ([`meisei`]), Meteolabor SRS-C50 ([`c50`]), Meteo-Radiy MRZ-H1
//! ([`mrz`]), Lockheed Martin LMS6-403 ([`lms6`]), Changfeng CF-06 ([`cf06`]) and GTH3 ([`gth3`]),
//! Meteosis MTS01 ([`mts01`]), Weathex WxR-301D ([`wxr`]), PS-B3 ([`psb3`]) and the NCAR RD41
//! dropsonde ([`rd41`]), and the Horus Binary v1/v2/v3 telemetry of amateur
//! balloons ([`horus`]). One shared front end (mix, decimate, a narrow and a wide channel filter and
//! the whole decimated band, each FM-demodulated) feeds every type's demodulator at once, so
//! whichever sonde is on the tuned frequency decodes. The other types follow docs/specs/sonde.md,
//! with the DFM, M10 and M20 measurements ported from zilog80's decoders and the LMS6, CF-06, MTS01
//! and WxR-301D from xng and the GTH3, PS-B3 and RD41 from ra-firmware (see their modules).
//!
//! The RS41 is the most common sonde and the best documented. It sends one 320-byte frame per second as GFSK at 4800 bit/s, on a carrier in
//! the 400-406 MHz meteorological-aids band, NFM.
//!
//! Written from public format descriptions (the Vaisala RS41-SG / RS41-SGP datasheets and the
//! bazjo/RS41_Decoding field notes): the fixed 8-byte frame header, the 64-byte XOR whitening mask,
//! the per-block CRC-16/CCITT, and the STATUS / GPSPOS / MEAS block layouts. Ported from zilog80's
//! RS decoders (rs1729/RS `rs41mod.c`, `demod_mod.c`, GPL-3.0, © zilog80; see THIRD_PARTY.md): the
//! Reed-Solomon codeword layout (`rs41_ecc`), the extended 518-byte frame, the temperature formula
//! (`get_T`), sync with up to 4 wrong bits, and taking the frequency offset from the frame itself.
//!
//! Decoded per frame: serial id, frame number, battery voltage, GPS position + altitude (from the
//! ECEF coordinates, converted to WGS84) with ground speed and climb rate, and PTU telemetry. The
//! air temperature uses the documented reference-resistance ratio and the factory temperature
//! polynomial carried in the calibration subframe; humidity and (on the RS41-SGP) pressure are
//! reported from the raw measurement ratios and are approximate, since the full factory humidity
//! and pressure matrices are not publicly documented.
//!
//! Emits `sonde` events, each a [`Telemetry`] with its `model` ("RS41", "DFM-09", "M10", …).

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::audio::{DcBlock, FmDiscriminator};
use sdr_dsp::{Decimator, Fir, Nco};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

pub mod c50;
pub mod cf06;
pub mod dfm;
pub mod gps;
pub mod gth3;
pub mod horus;
pub mod imet4;
pub mod imet54;
pub mod lms6;
pub mod m10;
pub mod meisei;
pub mod mrz;
pub mod mts01;
pub mod psb3;
pub mod rd41;
pub mod rs92;
pub mod wxr;
mod all;
mod frametime;
mod rs41ptu;
mod track;
mod xdata;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(SondePlugin);
}

const BAUD: f64 = 4800.0;
/// A regular frame (type byte 0x0F); extended frames (0xF0) are [`FRAME_MAX`] bytes.
const FRAME_LEN: usize = 320;
const FRAME_MAX: usize = 518;
/// Reed-Solomon: two interleaved RS(255,231) codewords, parity at bytes 8..56, data from byte 56.
const RS_PAR: usize = 24;
const RS_MSG: usize = 231;
const MSG_POS: usize = 56;
/// First block header sits just after the frame-type byte at 0x38.
const BLOCKS_START: usize = 0x39;

/// Whitening mask: the frame is XOR-scrambled byte-for-byte with this 64-byte sequence, repeated.
const MASK: [u8; 64] = [
    0x96, 0x83, 0x3E, 0x51, 0xB1, 0x49, 0x08, 0x98, 0x32, 0x05, 0x59, 0x0E, 0xF9, 0x44, 0xC6, 0x26,
    0x21, 0x60, 0xC2, 0xEA, 0x79, 0x5D, 0x6D, 0xA1, 0x54, 0x69, 0x47, 0x0C, 0xDC, 0xE8, 0x5C, 0xF1,
    0xF7, 0x76, 0x82, 0x7F, 0x07, 0x99, 0xA2, 0x2C, 0x93, 0x7C, 0x30, 0x63, 0xF5, 0x10, 0x2E, 0x61,
    0xD0, 0xBC, 0xB4, 0xB6, 0x06, 0xAA, 0xF4, 0x23, 0x78, 0x6E, 0x3B, 0xAE, 0xBF, 0x7B, 0x4C, 0xC1,
];
/// Frame bytes 0x00-0x07 after descrambling: identical for every sonde.
const HEADER: [u8; 8] = [0x86, 0x35, 0xF4, 0x40, 0x93, 0xDF, 0x1A, 0x60];
/// The same header as sent on air (before descrambling); its bits are the frame sync word.
const HEADER_RAW: [u8; 8] = [0x10, 0xB6, 0xCA, 0x11, 0x22, 0x96, 0x12, 0xF8];

/// Block IDs (the first byte of each block).
const B_STATUS: u8 = 0x79;
const B_MEAS: u8 = 0x7A;
const B_GPSPOS: u8 = 0x7B;
/// GPS week (u16) and time of week in ms (u32) at its start.
const B_GPSINFO: u8 = 0x7C;
/// The RS41-SGM (military) variant carries its position and PTU in this encrypted block instead of
/// the plaintext GPSPOS/MEAS blocks, so a valid frame can have a serial but no fix.
const B_ENCRYPTED: u8 = 0x80;

/// 64-bit sync word: the header bytes on air, each sent least-significant bit first, oldest bit in
/// the most significant position.
const SYNC: u64 = {
    let mut w = 0u64;
    let mut i = 0;
    while i < 8 {
        let b = HEADER_RAW[i];
        let mut k = 0;
        while k < 8 {
            w = (w << 1) | ((b >> k) & 1) as u64;
            k += 1;
        }
        i += 1;
    }
    w
};

/// CRC-16/CCITT-FALSE (poly 0x1021, init 0xFFFF, no reflection, no final XOR): the RS41 block check.
pub fn crc16(data: &[u8]) -> u16 {
    crc16_init(0xFFFF, data)
}

/// CRC-16 with poly 0x1021 (not reflected, no final XOR) from `init`.
fn crc16_init(init: u16, data: &[u8]) -> u16 {
    sdr_dsp::crc::crc16(data, 0x1021, init)
}

/// One decoded frame (or, for the DFM, one second). Unavailable values are `None` (serialised as
/// null). Balloons are keyed by (`model`, `serial`): a bare DFM serial could clash with another type.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Telemetry {
    /// "RS41", "RS92", "DFM-06", "DFM-09", "DFM-17", "DFM", "PS-15", "M10", "M20", "iMet-4", "iMet-1-RS", "iMet-54",
    /// "iMS-100", "RS-11G", "SRS-C50", "MRZ-H1", "LMS6", "CF-06", "MTS01", "WxR-301D", "GTH3", "PS-B3",
    /// "RD41", "Horus v1", "Horus v2", "Horus v3".
    pub model: String,
    /// The serial printed on the sonde, e.g. "P2740387" (RS41), "621347" (DFM), "903-2-12034" (M10);
    /// the payload ID number for Horus v1/v2, the callsign for Horus v3.
    pub serial: String,
    pub frame: u32,
    pub battery_v: Option<f64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub alt_m: Option<f64>,
    /// Horizontal ground speed, m/s.
    pub speed_ms: Option<f64>,
    /// Vertical rate (positive up), m/s.
    pub climb_ms: Option<f64>,
    pub sats: Option<u8>,
    pub temperature_c: Option<f64>,
    /// Relative humidity, %. On the RS41 from the factory calibration (`rs41ptu.rs`).
    pub humidity_pct: Option<f64>,
    /// Air pressure, hPa, on sondes with a pressure sensor (RS41-SGP, some M20).
    pub pressure_hpa: Option<f64>,
    /// Where the receiver was tuned (the `freq_hz` setting), MHz to the kHz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freq_mhz: Option<f64>,
    /// Signal-to-noise in the ±12 kHz channel, dB, from the envelope moments (M2M4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snr_db: Option<f64>,
    /// Horus: the bytes the payload's owner defines (v2's nine custom bytes, v3's `customData`), hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_hex: Option<String>,
    /// The frame's own UTC time, "time_utc" (HH:MM:SS), on every type but the Meisei, and
    /// "date_utc" (YYYY-MM-DD) on those that send a date or GPS week (RS41, RS92, DFM, M10, M20,
    /// MTS01, and MRZ-H1 and SRS-C50 once the date is in). MTS01: "raw_humidity". Horus v3: further
    /// values the balloon sends ("ext_temperature_c", "solar_v", "counts", "gnss_power_save",
    /// "sensor_0".."sensor_3" as {name, values}). RS41-SGM: "encrypted". RS41 with instruments
    /// (XDATA, `xdata.rs`): "xdata" and the ozone values ("ozone_mpa", "ozone_ppbv", …).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, Value>,
}

/// The factory calibration, reassembled from the 16-byte fragment each STATUS block carries.
struct Cal {
    /// 51 fragments of 16 bytes.
    data: [u8; 816],
    got: [bool; 51],
    /// The table's own CRC (bytes 0–1, over 2..0x320) matched once fragments 0–49 were in.
    checked: bool,
}

impl Default for Cal {
    fn default() -> Self {
        Self {
            data: [0; 816],
            got: [false; 51],
            checked: false,
        }
    }
}

/// The calibration table's CRC covers bytes 2..0x320; fragment 50 (kill countdown, launch
/// altitude) changes in flight and is left out.
const CAL_CRC_END: usize = 0x320;

impl Cal {
    /// A fragment; each is replaced on every reception (fragment 50 changes in flight). Once
    /// fragments 0–49 are in, the table's own CRC must match, or the table starts over.
    fn add(&mut self, index: usize, fragment: &[u8]) {
        if index < 51 && fragment.len() == 16 {
            self.data[index * 16..index * 16 + 16].copy_from_slice(fragment);
            self.got[index] = true;
        }
        if !self.checked && self.got[..CAL_CRC_END / 16].iter().all(|&g| g) {
            if u16::from_le_bytes([self.data[0], self.data[1]]) == crc16(&self.data[2..CAL_CRC_END]) {
                self.checked = true;
            } else {
                *self = Self::default();
            }
        }
    }

    fn f32_at(&self, off: usize) -> Option<f64> {
        // Each coefficient needs its 4 bytes, so both fragments it may span.
        let (lo, hi) = (off / 16, (off + 3) / 16);
        (hi < 51 && self.got[lo] && self.got[hi]).then(|| {
            let b = [
                self.data[off],
                self.data[off + 1],
                self.data[off + 2],
                self.data[off + 3],
            ];
            f32::from_le_bytes(b) as f64
        })
    }

    /// `len` bytes at `off`, once every fragment they span is in.
    fn bytes(&self, off: usize, len: usize) -> Option<&[u8]> {
        let (lo, hi) = (off / 16, (off + len - 1) / 16);
        (hi < 51 && (lo..=hi).all(|i| self.got[i])).then(|| &self.data[off..off + len])
    }

    /// Printable ASCII up to the first NUL, trimmed; `None` if empty.
    fn ascii(&self, off: usize, len: usize) -> Option<String> {
        let s: String = self.bytes(off, len)?.iter().take_while(|&&b| b != 0).filter(|b| b.is_ascii_graphic() || **b == b' ').map(|&b| b as char).collect();
        Some(s.trim().to_string()).filter(|s| !s.is_empty())
    }

    /// The table's named fields into `extra` as they come in (offsets from xng's `calib.rs`, after
    /// ra-firmware's `rs41private.h`): "subtype" (RS41-SG, -SGP, -SGM), "firmware", "mainboard",
    /// "mainboard_serial", "pressure_serial" (an SGP's sensor), "sonde_freq_mhz" (what it is set
    /// to send on), "burst_kill" (switching off after burst is on), "kill_countdown_s" while it
    /// runs and "launch_alt_m".
    fn info(&self, t: &mut Telemetry) {
        let mut put = |k: &str, v: Option<Value>| {
            if let Some(v) = v {
                t.extra.insert(k.into(), v);
            }
        };
        put("subtype", self.ascii(0x218, 10).map(Value::from));
        put("mainboard", self.ascii(0x222, 10).map(Value::from));
        let fw = self.bytes(0x015, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).filter(|&v| v > 0);
        put("firmware", fw.map(|v| format!("{}.{:02}.{:02}", v / 10_000, v / 100 % 100, v % 100).into()));
        put("burst_kill", self.bytes(0x02B, 1).map(|b| Value::Bool(b[0] != 0)));
        let kill = self.bytes(0x320, 2).map(|b| u16::from_le_bytes([b[0], b[1]])).filter(|&v| v != 0xFFFF);
        put("kill_countdown_s", kill.map(Value::from));
        // The frequency the sonde is set to: 400 MHz + n × 10 kHz / 64.
        let f = self.bytes(0x002, 2).map(|b| u16::from_le_bytes([b[0], b[1]])).filter(|&n| n > 0);
        put("sonde_freq_mhz", f.map(|n| Value::from(((400.0 + n as f64 / 6400.0) * 1000.0).round() / 1000.0)));
        put("mainboard_serial", self.ascii(0x22C, 9).map(Value::from));
        put("pressure_serial", self.ascii(0x243, 8).filter(|s| s.chars().any(|c| c != '0')).map(Value::from));
        put("launch_alt_m", self.bytes(0x322, 2).map(|b| Value::from(i16::from_le_bytes([b[0], b[1]]))));
    }
}

/// Reads a little-endian unsigned integer of `n` bytes from `data` at `off`.
fn le(data: &[u8], off: usize, n: usize) -> Option<u64> {
    let bytes = data.get(off..off + n)?;
    Some(bytes.iter().rev().fold(0u64, |a, &b| (a << 8) | b as u64))
}

/// Reads a little-endian signed 32-bit integer.
fn i32_at(data: &[u8], off: usize) -> Option<i32> {
    le(data, off, 4).map(|v| v as u32 as i32)
}

/// Reads a little-endian signed 16-bit integer.
fn i16_at(data: &[u8], off: usize) -> Option<i16> {
    le(data, off, 2).map(|v| v as u16 as i16)
}

pub use sdr_dsp::geo::ecef_to_geodetic;

/// A GPS velocity in ECEF (m/s) to local horizontal speed and vertical rate at `lat`/`lon` (degrees).
fn speed_climb(lat: f64, lon: f64, vx: f64, vy: f64, vz: f64) -> (f64, f64) {
    let (sl, cl) = lat.to_radians().sin_cos();
    let (so, co) = lon.to_radians().sin_cos();
    let east = -so * vx + co * vy;
    let north = -sl * co * vx - sl * so * vy + cl * vz;
    let up = cl * co * vx + cl * so * vy + sl * vz;
    ((east * east + north * north).sqrt(), up)
}

/// Reads a big-endian unsigned integer of `n` bytes (the DFM, M10/M20 and iMet-54 fields).
fn be(data: &[u8], off: usize, n: usize) -> Option<u64> {
    let bytes = data.get(off..off + n)?;
    Some(bytes.iter().fold(0u64, |a, &b| (a << 8) | b as u64))
}

/// Days since 1970-01-01 of a Gregorian date (the standard days-from-civil arithmetic).
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The Gregorian date of a day count since 1970-01-01 (the inverse of `days`).
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// GPS time runs ahead of UTC by the leap seconds since 1980 (18 since the start of 2017).
/// shortcut: fixed; the M10 sends its own value, the others would need the almanac's — update on
/// the next leap second.
const GPS_LEAP_S: i64 = 18;

/// Sets the frame's own UTC time in `extra`: "time_utc" (HH:MM:SS) always and "date_utc"
/// (YYYY-MM-DD) when `dated`, where `secs` counts UTC seconds from the GPS epoch (as
/// `gps_epoch_secs`); undated, `secs` is the time of day.
fn stamp(t: &mut Telemetry, secs: i64, dated: bool) {
    let s = secs.rem_euclid(86_400);
    t.extra.insert("time_utc".into(), format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60).into());
    if dated {
        let (y, m, d) = civil(days(1980, 1, 6) + secs.div_euclid(86_400));
        t.extra.insert("date_utc".into(), format!("{y:04}-{m:02}-{d:02}").into());
    }
}

/// Seconds since the GPS epoch (1980-01-06 00:00 UTC, no leap seconds) of a UTC date and time, as
/// the DFM and M10-Gtop `frame`. `None` before the epoch or past u32.
fn gps_epoch_secs(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> Option<u32> {
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let t = (days(y, mo, d) - days(1980, 1, 6)) * 86_400 + h * 3600 + mi * 60 + s;
    u32::try_from(t).ok()
}

/// Thermistor temperature, °C, from its resistance (Ω) and a Steinhart-Hart fit
/// 1/T = p0 + p1 ln R + p2 ln² R + p3 ln³ R; `None` without a resistance.
fn steinhart(r: f64, p: [f64; 4]) -> Option<f64> {
    let l = r.ln();
    (r > 0.0).then(|| 1.0 / (p[0] + p[1] * l + p[2] * l * l + p[3] * l * l * l) - 273.15)
}

/// Zero-crossing symbol clock: one sample per symbol, taken mid-symbol (as the RS41 slicer always
/// did, now shared by every type at its own rate).
struct Slicer {
    phase: f64,
    step: f64,
    last: f32,
}

impl Slicer {
    fn new(baud: f64, rate: f64) -> Self {
        Self { phase: 0.0, step: baud / rate, last: 0.0 }
    }

    /// Feeds one discriminator sample; returns the (soft) symbol when one is due.
    fn push(&mut self, d: f32) -> Option<f32> {
        // Zero crossing: a symbol boundary. Pull the clock so the next slice is mid-symbol.
        if (d > 0.0) != (self.last > 0.0) {
            self.phase += (0.5 - self.phase) * 0.3;
        }
        self.last = d;
        self.phase += self.step;
        (self.phase >= 1.0).then(|| {
            self.phase -= 1.0;
            d
        })
    }
}

/// The slicing level of a discriminator whose data is mostly one tone (where a DC block would drag
/// the level off): the midpoint of two peak envelopes, each jumping to a new peak and relaxing
/// towards the signal over about `bits` symbols.
struct Centre {
    env: [f32; 2],
    a: f32,
}

impl Centre {
    fn new(baud: f64, rate: f64, bits: f64) -> Self {
        Self { env: [0.0; 2], a: (baud / rate / bits) as f32 }
    }

    /// The sample less the level.
    fn push(&mut self, d: f32) -> f32 {
        let [hi, lo] = &mut self.env;
        *hi = if d > *hi { d } else { *hi + (d - *hi) * self.a };
        *lo = if d < *lo { d } else { *lo + (d - *lo) * self.a };
        d - (*hi + *lo) / 2.0
    }
}

/// Whether the last `n` symbols of `window` are the sync `pat` (`Some(false)`) or its complement
/// (`Some(true)`, a discriminator of the other sign), with at most `tol` symbols wrong.
fn sync(window: u64, pat: u64, n: u32, tol: u32) -> Option<bool> {
    let mask = if n >= 64 { !0 } else { (1u64 << n) - 1 };
    let w = window & mask;
    let got = if (w ^ pat).count_ones() <= tol {
        Some(false)
    } else if (w ^ !pat & mask).count_ones() <= tol {
        Some(true)
    } else {
        None
    };
    if got.is_some() {
        SYNCS.with(|c| c.set(c.get().wrapping_add(1)));
    }
    got
}

thread_local! {
    /// Sync words caught on this thread; `Sonde::process` takes the difference over its own call,
    /// which runs on one thread, so channels on other threads do not mix in.
    static SYNCS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// How often the receiver reports its state (`sonde_status`).
const STATUS_S: f64 = 5.0;

/// Sync words caught, frames decoded and the best SNR since the last `sonde_status`, and the
/// seconds that covers: a strong sonde whose syncs come but whose frames do not is overloading
/// the tuner (the app then steps the gain down).
#[derive(Default)]
struct Status {
    syncs: u32,
    frames: u32,
    snr: Option<f64>,
    secs: f64,
}

/// The spec's plausibility rule: a fix out of range (or lat = lon = 0, "no fix") is dropped, the
/// rest of the frame kept.
fn sane(t: &mut Telemetry) {
    let bad = |v: Option<f64>, ok: &dyn Fn(f64) -> bool| v.is_some_and(|v| !ok(v));
    if bad(t.lat, &|v| v.abs() <= 90.0)
        || bad(t.lon, &|v| v.abs() <= 180.0)
        || bad(t.alt_m, &|v| v > -500.0 && v < 60_000.0)
        || bad(t.speed_ms, &|v| v < 300.0)
        || bad(t.climb_ms, &|v| v.abs() < 200.0)
        || (t.lat == Some(0.0) && t.lon == Some(0.0))
    {
        (t.lat, t.lon, t.alt_m, t.speed_ms, t.climb_ms) = (None, None, None, None, None);
    }
}

/// A raw uint24 (little-endian) from a measurement triple.
fn u24(data: &[u8], off: usize) -> Option<f64> {
    le(data, off, 3).map(|v| v as f64)
}

/// The resistance ratio of a PTU measurement triple (main, ref1, ref2). `None` if the references
/// coincide (sensor not ready).
fn ratio(data: &[u8], off: usize) -> Option<f64> {
    let (main, r1, r2) = (u24(data, off)?, u24(data, off + 3)?, u24(data, off + 6)?);
    (r2 != r1).then_some((main - r1) / (r2 - r1))
}

/// A parsed block: its id and data (head and CRC tail stripped), CRC already checked.
struct Block<'a> {
    id: u8,
    data: &'a [u8],
}

/// Splits a descrambled, header-verified frame into its CRC-valid blocks.
fn blocks(frame: &[u8]) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    let mut p = BLOCKS_START;
    while p + 4 <= frame.len() {
        let id = frame[p];
        let len = frame[p + 1] as usize;
        // id 0 is the start of the zero padding after the last block.
        if id == 0 || p + 4 + len > frame.len() {
            break;
        }
        let data = &frame[p + 2..p + 2 + len];
        let crc = u16::from_le_bytes([frame[p + 2 + len], frame[p + 3 + len]]);
        if crc16(data) == crc {
            out.push(Block { id, data });
        }
        p += len + 4;
    }
    out
}

/// The two Reed-Solomon codewords of a descrambled 518-byte frame, highest degree first (as
/// `sdr_dsp::rs` wants; `rs41_ecc` keeps them lowest degree first): data bytes 56+2i (+1 for the
/// second), then parity bytes 8..32 (and 32..56), each reversed.
fn codeword(frame: &[u8; FRAME_MAX], k: usize) -> [u8; 255] {
    let mut cw = [0u8; 255];
    for j in 0..RS_MSG {
        cw[j] = frame[MSG_POS + 2 * (RS_MSG - 1 - j) + k];
    }
    for j in 0..RS_PAR {
        cw[RS_MSG + j] = frame[8 + k * RS_PAR + RS_PAR - 1 - j];
    }
    cw
}

/// Writes a codeword back into the frame (the inverse of [`codeword`]).
fn put_codeword(frame: &mut [u8; FRAME_MAX], k: usize, cw: &[u8; 255]) {
    for j in 0..RS_MSG {
        frame[MSG_POS + 2 * (RS_MSG - 1 - j) + k] = cw[j];
    }
    for j in 0..RS_PAR {
        frame[8 + k * RS_PAR + RS_PAR - 1 - j] = cw[RS_MSG + j];
    }
}

/// Corrects up to 12 byte errors in each codeword of a descrambled frame (bytes past its length
/// zeroed first). Returns the bytes corrected, or `None` when a codeword is beyond repair (the frame
/// is then left as it was: its blocks' CRCs still pick out the good ones).
fn correct(frame: &mut [u8; FRAME_MAX]) -> Option<usize> {
    let (mut a, mut b) = (codeword(frame, 0), codeword(frame, 1));
    let n = sdr_dsp::rs::rs_decode(&mut a, RS_PAR)? + sdr_dsp::rs::rs_decode(&mut b, RS_PAR)?;
    put_codeword(frame, 0, &a);
    put_codeword(frame, 1, &b);
    Some(n)
}

/// The frame length its type byte says: 320 for 0x0F, 518 for 0xF0, by a majority of the bits.
fn frame_len(ty: u8) -> usize {
    if (ty & 0x0F).count_ones() >= (ty >> 4).count_ones() { FRAME_LEN } else { FRAME_MAX }
}

/// Averages each sample with the bit before it (one symbol long): with the zero-crossing clock this
/// samples the sum over each bit, not one point of it, which is worth several dB on weak sondes.
struct Boxcar {
    buf: Vec<f32>,
    i: usize,
    sum: f32,
}

impl Boxcar {
    fn new(n: usize) -> Self {
        Self { buf: vec![0.0; n.max(1)], i: 0, sum: 0.0 }
    }

    fn push(&mut self, x: f32) -> f32 {
        self.sum += x - self.buf[self.i];
        self.buf[self.i] = x;
        self.i = (self.i + 1) % self.buf.len();
        self.sum
    }
}

/// Descrambles an on-air frame in place.
fn descramble(frame: &mut [u8]) {
    for (i, b) in frame.iter_mut().enumerate() {
        *b ^= MASK[i % 64];
    }
}

/// One sonde channel: mix to DC, decimate, then a narrow (RS41, DFM, RS92, iMet-54, Meisei,
/// MRZ-H1, LMS6, CF-06, MTS01, GTH3, PS-B3, RD41) and a wide (M10/M20, iMet-4, SRS-C50) channel filter and the whole
/// decimated band (WxR-301D), each FM-demodulated; every type's demodulator runs on its stream at
/// once. The RS41 part recovers the bit clock, finds the frame sync, packs and
/// descrambles, then parses; its calibration (needed for temperature) is kept per serial.
/// Signal-to-noise of the wide (±12 kHz) channel from the envelope's second and fourth moments
/// (M2M4: every sonde is FSK, so its envelope is constant and the spread is noise), in 50 ms blocks.
/// A frame reports the best block of the last second, so the noise after a burst does not count.
#[derive(Default)]
struct Snr {
    block: usize,
    m2: f64,
    m4: f64,
    n: usize,
    recent: std::collections::VecDeque<f64>,
}

impl Snr {
    fn new(rate: f64) -> Self {
        Self { block: (rate / 20.0) as usize, ..Default::default() }
    }

    fn push(&mut self, x: &[Complex32]) {
        for z in x {
            let p = z.norm_sqr() as f64;
            (self.m2, self.m4, self.n) = (self.m2 + p, self.m4 + p * p, self.n + 1);
            if self.n == self.block {
                let (m2, m4) = (self.m2 / self.n as f64, self.m4 / self.n as f64);
                let s = (2.0 * m2 * m2 - m4).max(0.0).sqrt();
                self.recent.push_back(if m2 > 0.0 { 10.0 * (s / (m2 - s).max(1e-12 * m2)).log10() } else { -30.0 });
                if self.recent.len() > 20 {
                    self.recent.pop_front();
                }
                (self.m2, self.m4, self.n) = (0.0, 0.0, 0);
            }
        }
    }

    /// The best of the last second's blocks, dB to 0.1, at most 60 (the estimate's useful range).
    fn db(&self) -> Option<f64> {
        let best = self.recent.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        best.is_finite().then(|| (best.clamp(-30.0, 60.0) * 10.0).round() / 10.0)
    }
}

struct Sonde {
    snr: Snr,
    nco: Nco,
    dec: Decimator,
    narrow: Fir,
    wide: Fir,
    fm_n: FmDiscriminator,
    fm_w: FmDiscriminator,
    dc_n: DcBlock,
    dc_w: DcBlock,
    slicer: Slicer,
    boxcar: Boxcar,
    /// The RS41's frequency offset at the discriminator, from the last frame (the scrambled data
    /// averages to zero), and samples since that frame; within a few seconds the next frame is
    /// sliced against it rather than the DC block, which smears a burst's first bits.
    offset: f32,
    since: usize,
    rate: f64,
    /// Discriminator sum and count over the frame being read (its first 320 bytes).
    acc: (f64, usize),
    /// Rolling 64-bit window of received bits for sync detection.
    window: u64,
    /// When armed: (inverted, bits collected so far).
    frame: Option<(bool, Vec<bool>)>,
    cal: HashMap<String, Cal>,
    dfm: dfm::Dfm,
    m10: m10::M10,
    rs92: rs92::Rs92,
    imet4: imet4::Imet4,
    imet54: imet54::Imet54,
    meisei: meisei::Meisei,
    mrz: mrz::Mrz,
    c50: c50::C50,
    gth3: gth3::Gth3,
    psb3: psb3::Psb3,
    rd41: rd41::Rd41,
    lms6: lms6::Lms6,
    cf06: cf06::Cf06,
    mts01: mts01::Mts01,
    /// The WxR-301D, plain and PN9, on their own discriminator of the whole decimated band (they
    /// occupy about 64 kHz).
    wxr: [wxr::Wxr; 2],
    fm_x: FmDiscriminator,
    disc_x: Vec<f32>,
    horus: horus::Horus,
    iq: Vec<Complex32>,
    dec_out: Vec<Complex32>,
    wide_out: Vec<Complex32>,
    disc: Vec<f32>,
    disc_w: Vec<f32>,
    /// The narrow discriminator before its DC block, for the iMet-54.
    raw: Vec<f32>,
    /// Each sonde's last accepted fix, to drop implausible jumps; timed by `clock_s`.
    tracks: track::Tracks,
    /// Each sonde's timed frames, to time those that came without.
    frame_time: frametime::FrameTime,
    status: Status,
    /// A finished `sonde_status` payload, for the channel to send.
    report: Option<Value>,
    /// Every sonde in the capture at once (`all.rs`), instead of the one at the centre.
    all: Option<Box<all::All>>,
    input_rate: f64,
    /// Seconds of signal processed so far.
    clock_s: f64,
}

impl Sonde {
    fn new(input_rate: f64) -> Self {
        // ~96 kS/s: 10 samples per M10 chip (the spec wants >= 5), 20 per RS41 bit.
        let factor = ((input_rate / 96_000.0).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        let taps = ((rate / 1_500.0) as usize) | 1;
        Self {
            snr: Snr::new(rate),
            nco: Nco::new(0.0, input_rate),
            dec: Decimator::new(factor),
            // GFSK 4800 bit/s, ~2.4 kHz deviation: ~±7 kHz occupied (DFM and RS92 fit too).
            narrow: Fir::lowpass(taps, 7_000.0 / rate),
            // M10 ~9.6 kchip/s at ±5.8 kHz, iMet-4 AFSK: ~±12 kHz.
            wide: Fir::lowpass(taps, 12_000.0 / rate),
            fm_n: FmDiscriminator::new(rate, 4_800.0),
            fm_w: FmDiscriminator::new(rate, 4_800.0),
            dc_n: DcBlock::new(rate, 50.0),
            dc_w: DcBlock::new(rate, 50.0),
            slicer: Slicer::new(BAUD, rate),
            boxcar: Boxcar::new((rate / BAUD).round() as usize),
            offset: 0.0,
            since: usize::MAX,
            rate,
            acc: (0.0, 0),
            window: 0,
            frame: None,
            cal: HashMap::new(),
            dfm: dfm::Dfm::new(rate),
            m10: m10::M10::new(rate),
            rs92: rs92::Rs92::new(rate),
            imet4: imet4::Imet4::new(rate),
            imet54: imet54::Imet54::new(rate),
            meisei: meisei::Meisei::new(rate),
            mrz: mrz::Mrz::new(rate),
            c50: c50::C50::new(rate),
            gth3: gth3::Gth3::new(rate),
            psb3: psb3::Psb3::new(rate),
            rd41: rd41::Rd41::new(rate),
            lms6: lms6::Lms6::new(rate),
            cf06: cf06::Cf06::new(rate),
            mts01: mts01::Mts01::new(rate),
            wxr: [wxr::Wxr::new(rate, false), wxr::Wxr::new(rate, true)],
            fm_x: FmDiscriminator::new(rate, 4_800.0),
            disc_x: Vec::new(),
            horus: horus::Horus::new(rate),
            iq: Vec::new(),
            dec_out: Vec::new(),
            wide_out: Vec::new(),
            disc: Vec::new(),
            disc_w: Vec::new(),
            raw: Vec::new(),
            tracks: track::Tracks::default(),
            frame_time: frametime::FrameTime::default(),
            status: Status::default(),
            report: None,
            all: None,
            input_rate,
            clock_s: 0.0,
        }
    }

    /// Feeds one recovered bit; returns a descrambled, header-valid frame when one completes.
    fn push_bit(&mut self, bit: bool) -> Option<Vec<u8>> {
        self.window = (self.window << 1) | bit as u64;
        if let Some((inv, bits)) = &mut self.frame {
            bits.push(bit ^ *inv);
            // A regular frame ends at 320 bytes (its type byte says which): don't wait for 518.
            let ty = || (0..8).fold(0u8, |a, k| a | ((bits[0x38 * 8 + k] as u8) << k)) ^ MASK[0x38];
            if bits.len() == FRAME_MAX * 8 || (bits.len() == FRAME_LEN * 8 && frame_len(ty()) == FRAME_LEN) {
                let (_, mut bits) = self.frame.take().unwrap();
                bits.resize(FRAME_MAX * 8, false);
                return pack_frame(&bits);
            }
            return None;
        }
        // Not armed: look for the sync word (either polarity), up to 4 bits wrong.
        if let Some(inv) = sync(self.window, SYNC, 64, 4) {
            self.acc = (0.0, 0);
            // The 64 header bits already in the window begin the frame.
            let header: Vec<bool> = (0..64).map(|i| ((self.window >> (63 - i)) & 1 == 1) ^ inv).collect();
            self.frame = Some((inv, header));
        }
        None
    }

    /// Runs every type's demodulator over a block of IQ; returns what decoded, fixes sanity-checked.
    fn process(&mut self, input: &[Complex32]) -> Vec<Telemetry> {
        self.iq.clear();
        self.iq.extend_from_slice(input);
        self.nco.mix(&mut self.iq);
        self.dec_out.clear();
        self.dec.process(&self.iq, &mut self.dec_out);
        self.wide_out.clear();
        self.wide_out.extend_from_slice(&self.dec_out);
        self.disc_x.clear();
        self.fm_x.process(&self.dec_out, &mut self.disc_x);
        self.narrow.process(&mut self.dec_out);
        self.wide.process(&mut self.wide_out);
        self.snr.push(&self.wide_out);
        self.disc.clear();
        self.fm_n.process(&self.dec_out, &mut self.disc);
        self.raw.clear();
        self.raw.extend_from_slice(&self.disc);
        self.dc_n.process(&mut self.disc);
        self.disc_w.clear();
        self.fm_w.process(&self.wide_out, &mut self.disc_w);
        self.dc_w.process(&mut self.disc_w);
        let mut out = Vec::new();
        let syncs = SYNCS.with(std::cell::Cell::get);
        let (disc, disc_w, raw) = (std::mem::take(&mut self.disc), std::mem::take(&mut self.disc_w), std::mem::take(&mut self.raw));
        for ((&d, &w), &r) in disc.iter().zip(&disc_w).zip(&raw) {
            out.extend(self.demod(d, w, r));
        }
        (self.disc, self.disc_w, self.raw) = (disc, disc_w, raw);
        for &x in &self.disc_x {
            out.extend(self.wxr[0].push(x).into_iter().chain(self.wxr[1].push(x)));
        }
        out.extend(self.horus.process(&self.dec_out));
        let st = &mut self.status;
        st.syncs = st.syncs.wrapping_add(SYNCS.with(std::cell::Cell::get).wrapping_sub(syncs));
        st.frames += out.len() as u32;
        st.snr = match (st.snr, self.snr.db()) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        st.secs += self.dec_out.len() as f64 / self.rate;
        if st.secs >= STATUS_S {
            let st = std::mem::take(&mut self.status);
            self.report = Some(serde_json::json!({ "syncs": st.syncs, "frames": st.frames, "snr_db": st.snr, "secs": st.secs }));
        }
        // The spec's absolute limits are for the other types (the RS41 is CRC-gated); the track
        // check is for every type.
        out.iter_mut().filter(|t| t.model != "RS41").for_each(sane);
        self.clock_s += self.dec_out.len() as f64 / self.rate;
        let now = self.clock_s;
        out.retain_mut(|t| self.tracks.check(t, now));
        let (snr, freq) = (self.snr.db(), self.imet4.freq_hz.map(|f| (f / 1e3).round() / 1e3));
        for t in &mut out {
            (t.snr_db, t.freq_mhz) = (snr, freq);
            self.frame_time.fill(t, now);
        }
        out
    }

    /// Every type's demodulator on one sample: `d` narrow and DC-blocked, `w` wide, `r` narrow raw.
    fn demod(&mut self, d: f32, w: f32, r: f32) -> impl Iterator<Item = Telemetry> {
        [
            self.rs41(d, r),
            self.dfm.push(d),
            self.rs92.push(d),
            self.imet54.push(r),
            self.meisei.push(d),
            self.mrz.push(d),
            self.lms6.push(d),
            self.mts01.push(d, r),
            self.cf06.push(r),
            self.m10.push(w),
            self.imet4.push(w),
            self.c50.push(w),
            self.gth3.push(r),
            self.psb3.push(d),
            self.rd41.push(d),
        ]
        .into_iter()
        .flatten()
    }

    /// The RS41 on one discriminator sample (`d` DC-blocked, `r` raw).
    fn rs41(&mut self, d: f32, r: f32) -> Option<Telemetry> {
        // Within 3 s of a frame its offset is known: slice against it. Otherwise the DC block.
        self.since = self.since.saturating_add(1);
        let x = if (self.since as f64) < 3.0 * self.rate { r - self.offset } else { d };
        if self.frame.as_ref().is_some_and(|f| f.1.len() < FRAME_LEN * 8) {
            self.acc = (self.acc.0 + r as f64, self.acc.1 + 1);
        }
        let s = self.slicer.push(self.boxcar.push(x))?;
        let frame = self.push_bit(s > 0.0)?;
        let t = self.decode(&frame);
        if t.is_some() && self.acc.1 > 0 {
            (self.offset, self.since) = ((self.acc.0 / self.acc.1 as f64) as f32, 0);
        }
        t
    }

    /// Decodes a descrambled, header-valid frame into telemetry, updating calibration.
    fn decode(&mut self, frame: &[u8]) -> Option<Telemetry> {
        let bs = blocks(frame);
        let status = bs.iter().find(|b| b.id == B_STATUS)?;
        let serial: String = status
            .data
            .get(0x02..0x0A)?
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as char)
            .collect();
        if serial.is_empty() {
            return None;
        }
        let mut t = Telemetry {
            model: "RS41".into(),
            serial: serial.clone(),
            frame: le(status.data, 0x00, 2)? as u32,
            battery_v: status.data.get(0x0A).map(|&v| v as f64 / 10.0),
            ..Default::default()
        };
        // Calibration fragment this frame carries.
        if let (Some(&idx), Some(frag)) = (status.data.get(0x17), status.data.get(0x18..0x28)) {
            self.cal.entry(serial.clone()).or_default().add(idx as usize, frag);
        }
        if let Some(g) = bs.iter().find(|b| b.id == B_GPSPOS) {
            gps(g.data, &mut t);
        }
        if let Some(i) = bs.iter().find(|b| b.id == B_GPSINFO)
            && let (Some(week), Some(tow_ms)) = (le(i.data, 0, 2), le(i.data, 2, 4))
            && week > 0
        {
            stamp(&mut t, (week * 604_800 + tow_ms / 1000) as i64 - GPS_LEAP_S, true);
        }
        if let Some(m) = bs.iter().find(|b| b.id == B_MEAS) {
            ptu(m.data, self.cal.get(&serial), &mut t);
        }
        if let Some(c) = self.cal.get(&serial) {
            c.info(&mut t);
        }
        // Ozone and other instruments on the sonde's serial port, with the air pressure for ozone.
        let p = t.pressure_hpa.or_else(|| t.alt_m.and_then(rs41ptu::standard_pressure));
        for x in bs.iter().filter(|b| b.id == xdata::BLOCK) {
            xdata::add(x.data, p, &mut t);
        }
        // An RS41-SGM encrypts its position in a 0x80 block: mark it so the UI says "encrypted"
        // rather than treating a healthy frame as a missing fix.
        if t.lat.is_none() && bs.iter().any(|b| b.id == B_ENCRYPTED) {
            t.extra.insert("encrypted".into(), Value::Bool(true));
        }
        Some(t)
    }
}

/// Packs 518 bytes of recovered bits (LSB first per byte), descrambles, cuts to the frame's length
/// and corrects it. The header was found with up to 4 bits wrong, so it is set to what it must be.
fn pack_frame(bits: &[bool]) -> Option<Vec<u8>> {
    let mut frame = [0u8; FRAME_MAX];
    for (i, b) in frame.iter_mut().enumerate() {
        *b = (0..8).fold(0u8, |a, k| a | ((bits[i * 8 + k] as u8) << k));
    }
    descramble(&mut frame);
    frame[..8].copy_from_slice(&HEADER);
    let len = frame_len(frame[0x38]);
    frame[len..].fill(0);
    _ = correct(&mut frame);
    Some(frame[..len].to_vec())
}

/// Fills GPS position, altitude, speed and climb from a GPSPOS block.
fn gps(data: &[u8], t: &mut Telemetry) {
    let (Some(x), Some(y), Some(z)) = (i32_at(data, 0x00), i32_at(data, 0x04), i32_at(data, 0x08))
    else {
        return;
    };
    if x == 0 && y == 0 && z == 0 {
        return; // no fix
    }
    // ECEF position in cm, velocity in cm/s.
    let (xm, ym, zm) = (x as f64 / 100.0, y as f64 / 100.0, z as f64 / 100.0);
    let (lat, lon, alt) = ecef_to_geodetic(xm, ym, zm);
    (t.lat, t.lon, t.alt_m) = (Some(lat), Some(lon), Some(alt));
    if let (Some(vx), Some(vy), Some(vz)) = (i16_at(data, 0x0C), i16_at(data, 0x0E), i16_at(data, 0x10)) {
        let (speed, climb) = speed_climb(lat, lon, vx as f64 / 100.0, vy as f64 / 100.0, vz as f64 / 100.0);
        (t.speed_ms, t.climb_ms) = (Some(speed), Some(climb));
    }
    t.sats = data.get(0x12).copied();
}

/// Subframe offsets of the temperature calibration (little-endian f32 each).
const CAL_RF1: usize = 0x3D;
const CAL_RF2: usize = 0x41;
const CAL_CO: [usize; 3] = [0x4D, 0x51, 0x55];
/// The per-sonde temperature correction (calT): a resistance factor, an offset and a gain.
const CAL_T: [usize; 3] = [0x59, 0x5D, 0x61];

/// Fills temperature (calibrated when the subframe is in), and the approximate humidity / pressure.
/// Temperature, then (once the calibration is in) pressure from an RS41-SGP's sensor and humidity
/// corrected for that pressure, or the standard atmosphere's at the GPS height (`t.alt_m` is set
/// first). Nothing is guessed before the calibration arrives.
fn ptu(data: &[u8], cal: Option<&Cal>, t: &mut Telemetry) {
    let Some(cal) = cal else { return };
    t.temperature_c = temperature(data, cal);
    let sgp = cal.ascii(0x218, 10).is_some_and(|v| v.ends_with('P'));
    t.pressure_hpa = sgp.then(|| rs41ptu::pressure(data, cal)).flatten();
    let p = t.pressure_hpa.or_else(|| t.alt_m.and_then(rs41ptu::standard_pressure));
    t.humidity_pct = t.temperature_c.and_then(|ta| rs41ptu::humidity(data, cal, ta, p));
}

/// Air temperature in °C from the measurement triple and the factory calibration: the main sensor
/// resistance from the documented reference-resistance ratio, then the factory polynomial with the
/// per-sonde correction (`get_T` in rs41mod.c).
fn temperature(data: &[u8], cal: &Cal) -> Option<f64> {
    let rb = ratio(data, 0x00)?;
    let (rf1, rf2) = (cal.f32_at(CAL_RF1)?, cal.f32_at(CAL_RF2)?);
    let co = [
        cal.f32_at(CAL_CO[0])?,
        cal.f32_at(CAL_CO[1])?,
        cal.f32_at(CAL_CO[2])?,
    ];
    let c = [cal.f32_at(CAL_T[0])?, cal.f32_at(CAL_T[1])?, cal.f32_at(CAL_T[2])?];
    let r = (rf1 + (rf2 - rf1) * rb) * c[0];
    Some((co[0] + co[1] * r + co[2] * r * r + c[1]) * (1.0 + c[2]))
}

struct SondePlugin;

impl RxChannelPlugin for SondePlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "sonde",
            name: "Radiosondes (weather balloons)",
            min_sample_rate: 48_000.0,
        }
    }

    /// The whole capture up to about 2.6 MS/s, for every sonde at once; one sonde is decimated
    /// down inside (as the host would otherwise do).
    fn max_sample_rate(&self) -> Option<f64> {
        Some(2_600_000.0)
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let mut s = Sonde::new(input_rate);
        s.set_settings(settings)?;
        Ok(Box::new(s))
    }
}

impl RxChannel for Sonde {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        if let Some(a) = &mut self.all {
            for t in a.process(iq) {
                out.events.push(PluginEvent { source: 0, kind: "sonde".into(), payload: serde_json::to_value(&t).unwrap_or_default() });
            }
            // Every 5 s: the open channels (no sync counts, so no overload step).
            self.status.secs += iq.len() as f64 / self.input_rate;
            if self.status.secs >= STATUS_S {
                self.status.secs = 0.0;
                let base = self.imet4.freq_hz;
                let chans: Vec<Value> = a.channels().into_iter().map(|(o, n)| serde_json::json!({ "offset_hz": o, "freq_mhz": base.map(|b| ((b + o) / 1e3).round() / 1e3), "frames": n })).collect();
                out.events.push(PluginEvent { source: 0, kind: "sonde_status".into(), payload: serde_json::json!({ "channels": chans, "secs": STATUS_S }) });
            }
            return;
        }
        for t in self.process(iq) {
            out.events.push(PluginEvent {
                source: 0,
                kind: "sonde".into(),
                payload: serde_json::to_value(&t).unwrap_or_default(),
            });
        }
        if let Some(payload) = self.report.take() {
            out.events.push(PluginEvent { source: 0, kind: "sonde_status".into(), payload });
        }
    }

    fn settings(&self) -> Value {
        let mut s = serde_json::Map::new();
        if let Some(f) = self.imet4.freq_hz {
            s.insert("freq_hz".into(), f.into());
        }
        if self.all.is_some() {
            s.insert("all".into(), true.into());
        }
        if s.is_empty() { Value::Null } else { Value::Object(s) }
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        // The tuned frequency (the iMet-4 ID needs it) and the GPS almanac (RS92 positions); reject
        // anything else so mistakes are visible.
        match settings {
            Value::Null => Ok(()),
            Value::Object(m) if m.is_empty() => Ok(()),
            Value::Object(m) if m.keys().all(|k| ["freq_hz", "gps_almanac", "gps_rinex", "all"].contains(&k.as_str())) => {
                if let Some(f) = m.get("freq_hz") {
                    self.imet4.freq_hz = Some(f.as_f64().ok_or_else(|| Error::InvalidArgument("freq_hz is a number".into()))?);
                }
                match m.get("all").map(|a| a.as_bool().ok_or_else(|| Error::InvalidArgument("all is true or false".into()))).transpose()? {
                    Some(true) if self.all.is_none() => self.all = Some(Box::new(all::All::new(self.input_rate, self.imet4.freq_hz))),
                    Some(false) => self.all = None,
                    _ => {}
                }
                if let (Some(a), Some(f)) = (&mut self.all, self.imet4.freq_hz) {
                    a.set_base(f);
                }
                // The almanac and the broadcast ephemerides are kept side by side: an ephemeris
                // while it is valid, the almanac otherwise.
                for (key, parse, what) in [
                    ("gps_almanac", gps::NavData::from_sem as fn(&str) -> Option<gps::NavData>, "a SEM almanac"),
                    ("gps_rinex", gps::NavData::from_rinex, "a RINEX navigation file with GPS records"),
                ] {
                    if let Some(a) = m.get(key) {
                        let nav = a.as_str().and_then(parse).ok_or_else(|| Error::InvalidArgument(format!("{key} is not {what}")))?;
                        self.rs92.nav.get_or_insert_with(Default::default).merge(nav);
                    }
                }
                if let Some(a) = &mut self.all {
                    a.set_nav(self.rs92.nav.clone());
                }
                Ok(())
            }
            _ => Err(Error::InvalidArgument("sonde takes only {\"freq_hz\": number, \"gps_almanac\": SEM text, \"gps_rinex\": RINEX text, \"all\": bool}".into())),
        }
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use std::f64::consts::TAU;

    /// Builds a descrambled RS41 frame from blocks. `blocks` is (id, data); the CRC, framing and
    /// Reed-Solomon parity are added here. The caller supplies STATUS, GPSPOS and (optionally) MEAS.
    pub fn frame(blocks: &[(u8, Vec<u8>)]) -> [u8; FRAME_LEN] {
        let mut f = [0u8; FRAME_LEN];
        f[..8].copy_from_slice(&HEADER);
        f[0x38] = 0x0F; // regular frame
        let mut p = BLOCKS_START;
        for (id, data) in blocks {
            f[p] = *id;
            f[p + 1] = data.len() as u8;
            f[p + 2..p + 2 + data.len()].copy_from_slice(data);
            let crc = crc16(data).to_le_bytes();
            f[p + 2 + data.len()..p + 4 + data.len()].copy_from_slice(&crc);
            p += data.len() + 4;
        }
        let mut x = [0u8; FRAME_MAX];
        x[..FRAME_LEN].copy_from_slice(&f);
        for k in 0..2 {
            let cw = codeword(&x, k);
            let par = sdr_dsp::rs::rs_parity(&cw[..RS_MSG], RS_PAR);
            for (j, p) in par.iter().enumerate() {
                f[8 + k * RS_PAR + RS_PAR - 1 - j] = *p;
            }
        }
        f
    }

    /// A STATUS block carrying frame number, serial, battery, and one calibration fragment.
    pub fn status(frame_no: u32, serial: &str, battery_v: f64, sub_index: u8, sub_fragment: &[u8; 16]) -> Vec<u8> {
        let mut d = vec![0u8; 0x28];
        d[0..2].copy_from_slice(&(frame_no as u16).to_le_bytes());
        for (i, c) in serial.bytes().take(8).enumerate() {
            d[2 + i] = c;
        }
        d[0x0A] = (battery_v * 10.0).round() as u8;
        d[0x16] = 50; // highest subframe number
        d[0x17] = sub_index;
        d[0x18..0x28].copy_from_slice(sub_fragment);
        d
    }

    /// A GPSPOS block from ECEF position (cm) and velocity (cm/s) and a satellite count.
    pub fn gpspos(ecef_cm: [i32; 3], vel_cms: [i16; 3], sats: u8) -> Vec<u8> {
        let mut d = vec![0u8; 0x16];
        for (i, v) in ecef_cm.iter().enumerate() {
            d[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in vel_cms.iter().enumerate() {
            d[0x0C + i * 2..0x0C + i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
        d[0x12] = sats;
        d
    }

    /// A MEAS block: each argument is a (main, ref1, ref2) measurement triple; pressure may be zeros.
    pub fn meas(temp: [u32; 3], humi: [u32; 3], humi_temp: [u32; 3], press: [u32; 3]) -> Vec<u8> {
        let mut d = vec![0u8; 0x2A];
        for (off, tri) in [(0x00, temp), (0x09, humi), (0x12, humi_temp), (0x1B, press)] {
            for (i, v) in tri.iter().enumerate() {
                d[off + i * 3..off + i * 3 + 3].copy_from_slice(&v.to_le_bytes()[..3]);
            }
        }
        d
    }

    /// Geodetic position (degrees, metres) to ECEF metres (WGS84), for building GPSPOS blocks.
    pub use sdr_dsp::geo::geodetic_to_ecef;

    /// A full 816-byte calibration subframe set up so [`temperature`] is a simple linear map
    /// `co0 + co1 * resistance` with the given reference resistances. Returns its 51 fragments.
    pub fn cal_subframe(rf1: f32, rf2: f32, co0: f32, co1: f32) -> [[u8; 16]; 51] {
        let mut sub = [0u8; 816];
        let put = |sub: &mut [u8; 816], off: usize, v: f32| sub[off..off + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut sub, CAL_RF1, rf1);
        put(&mut sub, CAL_RF2, rf2);
        put(&mut sub, CAL_CO[0], co0);
        put(&mut sub, CAL_CO[1], co1);
        put(&mut sub, CAL_CO[2], 0.0);
        put(&mut sub, CAL_T[0], 1.0);
        put(&mut sub, CAL_T[1], 0.0);
        put(&mut sub, CAL_T[2], 0.0);
        // Humidity: the element's thermistor calibrated like the air sensor (so it reads the air
        // temperature when sent the same counts), 40-60 pF references, and rh = 50 + 100·cp with
        // cp = cap / 50 - 1, no pressure correction. Fragments 3-20 and 42-46 carry it all.
        put(&mut sub, 0x125, co0);
        put(&mut sub, 0x129, co1);
        put(&mut sub, 0x131, 1.0);
        put(&mut sub, 0x045, 40.0);
        put(&mut sub, 0x049, 60.0);
        put(&mut sub, 0x075, 50.0);
        put(&mut sub, 0x079, 1.0);
        put(&mut sub, 0x07D, 50.0);
        put(&mut sub, 0x07D + 24, 100.0);
        // 405.1 MHz, and the table's own CRC.
        sub[0x002..0x004].copy_from_slice(&((5.1f64 * 6400.0).round() as u16).to_le_bytes());
        let crc = crc16(&sub[2..CAL_CRC_END]);
        sub[0..2].copy_from_slice(&crc.to_le_bytes());
        let mut frags = [[0u8; 16]; 51];
        for (i, f) in frags.iter_mut().enumerate() {
            f.copy_from_slice(&sub[i * 16..i * 16 + 16]);
        }
        frags
    }

    /// The main temperature measurement count that decodes (with [`cal_subframe`]'s linear map and
    /// the given reference counts) to `target_c`.
    pub fn temp_count(target_c: f64, rf1: f64, rf2: f64, co0: f64, co1: f64, ref1: u32, ref2: u32) -> u32 {
        let rc = (target_c - co0) / co1; // invert the polynomial (co2 = 0, calt = 0)
        let rb = (rc - rf1) / (rf2 - rf1); // invert the resistance ratio
        (ref1 as f64 + rb * (ref2 as f64 - ref1 as f64)).round() as u32
    }

    /// On-air bits of a frame: a short alternating preamble, then the scrambled frame, LSB first.
    pub fn on_air_bits(frame: &[u8; FRAME_LEN]) -> Vec<bool> {
        let mut scrambled = *frame;
        descramble(&mut scrambled); // XOR is its own inverse
        let mut bits: Vec<bool> = (0..64).map(|i| i % 2 == 0).collect(); // preamble
        for b in scrambled {
            bits.extend((0..8).map(|k| (b >> k) & 1 == 1));
        }
        bits
    }

    /// GFSK instantaneous frequency (Hz, ±`dev`) for the bit stream at `rate`, Gaussian-shaped.
    pub fn gfsk_freq(bits: &[bool], rate: f64, dev: f64) -> Vec<f32> {
        gfsk_freq_at(bits, BAUD, rate, dev)
    }

    /// [`gfsk_freq`] for a symbol (or chip) stream at `baud` symbols per second.
    pub fn gfsk_freq_at(bits: &[bool], baud: f64, rate: f64, dev: f64) -> Vec<f32> {
        let sps = rate / baud;
        let sigma = (2f64.ln()).sqrt() / (TAU * 0.5) * sps; // BT 0.5
        let half = (2.0 * sps).ceil() as i64;
        let g: Vec<f64> = (-half..=half)
            .map(|k| (-(k as f64).powi(2) / (2.0 * sigma * sigma)).exp())
            .collect();
        let gsum: f64 = g.iter().sum();
        let n = (bits.len() as f64 * sps) as usize;
        let nrz: Vec<f64> = (0..n)
            .map(|i| if bits[(i as f64 / sps) as usize] { 1.0 } else { -1.0 })
            .collect();
        (0..n)
            .map(|i| {
                let f: f64 = g
                    .iter()
                    .enumerate()
                    .map(|(k, gk)| gk * nrz.get((i as i64 + k as i64 - half).max(0) as usize).copied().unwrap_or(-1.0))
                    .sum::<f64>()
                    / gsum;
                (f * dev) as f32
            })
            .collect()
    }

    /// GFSK complex baseband at `rate`, shifted by `offset` Hz, from a bit stream.
    pub fn modulate(bits: &[bool], rate: f64, offset: f64, dev: f64) -> Vec<Complex32> {
        fm_iq(&gfsk_freq(bits, rate, dev), rate, offset)
    }

    /// Complex baseband at `rate`, shifted by `offset` Hz, from an instantaneous-frequency track.
    pub fn fm_iq(freq: &[f32], rate: f64, offset: f64) -> Vec<Complex32> {
        let mut ph = 0f64;
        freq.iter()
            .map(|&f| {
                ph += TAU * (f as f64 + offset) / rate;
                Complex32::from_polar(1.0, ph as f32)
            })
            .collect()
    }

    /// A position, velocity and UTC time for the other types' synthesisers.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Fix {
        pub lat: f64,
        pub lon: f64,
        pub alt: f64,
        /// East, north, up, m/s.
        pub vel: [f64; 3],
        /// Year, month, day, hour, minute, second (UTC).
        pub time: [u32; 6],
        pub sats: u8,
    }
}

/// Test helpers shared by the type modules: noisy IQ and a run through the plugin itself.
#[cfg(test)]
pub(crate) mod testutil {
    use super::*;

    /// `freq` (Hz track at `rate`) as IQ with silence either side, a tuning offset and noise.
    pub fn iq(freq: &[f32], rate: f64, offset: f64) -> Vec<Complex32> {
        let gap = vec![Complex32::default(); (rate / 20.0) as usize];
        let mut sig = gap.clone();
        sig.extend(synth::fm_iq(freq, rate, offset));
        sig.extend(&gap);
        let mut x = 1u32;
        let mut noise = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * 0.3
        };
        sig.iter().map(|&s| s + Complex32::new(noise(), noise())).collect()
    }

    /// Prints and counts the `model` events (by prefix) of the real recording the env var `var`
    /// names: an 8-bit WAV of IQ (two channels, through the whole plugin) or FM audio (one channel,
    /// through every demodulator).
    pub fn recording(var: &str, model: &str) -> usize {
        let wav = std::fs::read(std::env::var(var).unwrap_or_else(|_| panic!("set {var}"))).unwrap();
        let channels = u16::from_le_bytes([wav[22], wav[23]]);
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
        let x = |b: u8| (b as f32 - 127.5) / 128.0;
        let got = if channels == 2 {
            // A sonde off the recording's centre: RUSTSDR_WAV_OFFSET_HZ moves it to the middle.
            let off: f64 = std::env::var("RUSTSDR_WAV_OFFSET_HZ").map_or(0.0, |v| v.parse().unwrap());
            let iq: Vec<Complex32> = data
                .as_chunks::<2>()
                .0
                .iter()
                .enumerate()
                .map(|(n, c)| Complex32::new(x(c[0]), x(c[1])) * Complex32::from_polar(1.0, (-std::f64::consts::TAU * off * n as f64 / rate) as f32))
                .collect();
            run(&iq, rate, Value::Null)
        } else {
            let (mut ch, mut dc) = (Sonde::new(rate), DcBlock::new(rate, 50.0));
            let mut got = Vec::new();
            for &b in data {
                let mut d = [x(b)];
                dc.process(&mut d);
                got.extend(ch.demod(d[0], d[0], x(b)));
            }
            got
        };
        let got: Vec<_> = got.into_iter().filter(|t| t.model.starts_with(model)).collect();
        for t in &got {
            println!(
                "{} {} #{} {:?} {:?} {:?} m {:?} °C {:?} % {:?} hPa {:?} V",
                t.model, t.serial, t.frame, t.lat, t.lon, t.alt_m, t.temperature_c, t.humidity_pct, t.pressure_hpa, t.battery_v
            );
        }
        println!("{} {model} events", got.len());
        got.len()
    }

    /// Every `sonde` event the plugin emits for `iq` at `rate`, with `settings`.
    pub fn run(iq: &[Complex32], rate: f64, settings: Value) -> Vec<Telemetry> {
        let mut ch = SondePlugin.create(settings, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(4096) {
            ch.process(c, &mut out);
        }
        out.events.into_iter().filter(|e| e.kind == "sonde").map(|e| serde_json::from_value(e.payload).unwrap()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    const SERIAL: &str = "P2740387";
    // A linear temperature calibration and reference counts the tests reuse.
    const RF1: f32 = 750.0;
    const RF2: f32 = 1100.0;
    const CO0: f32 = -243.9; // °C at 0 Ω (arbitrary but linear)
    const CO1: f32 = 0.26;
    const REF1: u32 = 100_000;
    const REF2: u32 = 900_000;

    /// Builds a complete frame near Copenhagen with a known temperature and all 51 cal fragments
    /// pre-loaded into a decoder, then returns the decoder and the frame.
    fn demo_frame(frame_no: u32, lat: f64, lon: f64, alt: f64, temp_c: f64) -> ([u8; FRAME_LEN], [[u8; 16]; 51]) {
        let frags = cal_subframe(RF1, RF2, CO0, CO1);
        let ecef = geodetic_to_ecef(lat, lon, alt);
        let ecef_cm = ecef.map(|v| (v * 100.0).round() as i32);
        let tc = temp_count(temp_c, RF1 as f64, RF2 as f64, CO0 as f64, CO1 as f64, REF1, REF2);
        let f = frame(&[
            (B_STATUS, status(frame_no, SERIAL, 2.6, (frame_no % 51) as u8, &frags[(frame_no % 51) as usize])),
            (B_GPSPOS, gpspos(ecef_cm, [0, 0, 500], 9)),
            (B_MEAS, meas([tc, REF1, REF2], [550_000, 100_000, 900_000], [tc, REF1, REF2], [0, 0, 0])),
        ]);
        (f, frags)
    }

    #[test]
    fn crc_known_value() {
        // CRC-16/CCITT-FALSE check value for "123456789".
        assert_eq!(crc16(b"123456789"), 0x29B1);
    }

    #[test]
    fn block_crc_round_trip() {
        let f = frame(&[(B_GPSPOS, gpspos([1, 2, 3], [0, 0, 0], 5))]);
        assert_eq!(blocks(&f).len(), 1, "valid block parses");
        // Corrupt one data byte: the block's CRC rejects it.
        let mut bad = f;
        bad[BLOCKS_START + 3] ^= 0x01;
        assert!(blocks(&bad).is_empty(), "corrupted block dropped");
    }

    #[test]
    fn gps_position_decode() {
        // A hand-built ECEF position round-trips to geodetic within a metre.
        let (lat, lon, alt) = (55.0, 12.0, 20_000.0);
        let e = geodetic_to_ecef(lat, lon, alt);
        let (la, lo, al) = ecef_to_geodetic(e[0], e[1], e[2]);
        assert!((la - lat).abs() < 1e-6 && (lo - lon).abs() < 1e-6 && (al - alt).abs() < 1.0);
        // And through a GPSPOS block.
        let mut t = Telemetry::default();
        gps(&gpspos(e.map(|v| (v * 100.0).round() as i32), [100, 0, -500], 8), &mut t);
        assert!((t.lat.unwrap() - lat).abs() < 1e-4 && (t.alt_m.unwrap() - alt).abs() < 2.0);
        assert_eq!(t.sats, Some(8));
        assert!(t.climb_ms.unwrap() < 0.0, "descending"); // vz negative -> sinking
    }

    #[test]
    fn encrypted_sgm_is_flagged_not_a_missing_fix() {
        // An RS41-SGM frame: a STATUS block and a 0x80 encrypted block, no plaintext GPSPOS.
        let f = frame(&[(B_STATUS, status(7, SERIAL, 2.6, 0, &[0u8; 16])), (B_ENCRYPTED, vec![0u8; 16])]);
        let t = Sonde::new(48_000.0).decode(&f).unwrap();
        assert_eq!(t.serial, SERIAL);
        assert_eq!(t.lat, None, "no plaintext position");
        assert_eq!(t.extra.get("encrypted"), Some(&Value::Bool(true)));
        // A plain frame with no 0x80 block is not flagged.
        let plain = frame(&[(B_STATUS, status(7, SERIAL, 2.6, 0, &[0u8; 16]))]);
        assert!(!Sonde::new(48_000.0).decode(&plain).unwrap().extra.contains_key("encrypted"));
    }

    #[test]
    fn xdata_ozone_through_the_frame() {
        // An OIF411 packet in a 0x7E block, at 16 km (standard atmosphere about 103.5 hPa).
        let e = geodetic_to_ecef(55.0, 12.0, 16_000.0).map(|v| (v * 100.0).round() as i32);
        let f = frame(&[(B_STATUS, status(7, SERIAL, 2.6, 0, &[0u8; 16])), (B_GPSPOS, gpspos(e, [0, 0, 500], 9)), (xdata::BLOCK, b"\x0005010A003D0908C06490".to_vec())]);
        let t = Sonde::new(48_000.0).decode(&f).unwrap();
        assert_eq!(t.extra["xdata"][0], "OIF411#1: 0A003D0908C06490");
        let ppbv = t.extra["ozone_ppbv"].as_f64().unwrap();
        assert!((ppbv - 91.679e4 / 103.5).abs() < 10.0, "{ppbv}");
    }

    #[test]
    fn calibration_table_names_firmware_and_burst_kill() {
        let mut table = [0u8; 816];
        table[0x218..0x220].copy_from_slice(b"RS41-SGP");
        table[0x222..0x228].copy_from_slice(b"RSM412");
        table[0x015..0x019].copy_from_slice(&20_215u32.to_le_bytes());
        table[0x02B] = 1;
        table[0x320..0x322].copy_from_slice(&8_000u16.to_le_bytes());
        table[0x002..0x004].copy_from_slice(&19_200u16.to_le_bytes()); // 403.000 MHz
        table[0x22C..0x235].copy_from_slice(b"T1830546 ");
        table[0x243..0x24B].copy_from_slice(b"S4321098");
        table[0x322..0x324].copy_from_slice(&(-12i16).to_le_bytes());
        let crc = crc16(&table[2..CAL_CRC_END]);
        table[0..2].copy_from_slice(&crc.to_le_bytes());
        let mut ch = Sonde::new(48_000.0);
        let send = |ch: &mut Sonde, table: &[u8; 816], i: usize| {
            let frag: [u8; 16] = table[16 * i..][..16].try_into().unwrap();
            ch.decode(&frame(&[(B_STATUS, status(i as u32, SERIAL, 2.6, i as u8, &frag))])).unwrap()
        };
        // Fragments 0-3 hold the firmware (0x015) and burst kill (0x02B); the subtype (0x218) comes later.
        let early = (0..4).map(|i| send(&mut ch, &table, i)).last().unwrap();
        assert!(!early.extra.contains_key("subtype") && early.extra["firmware"] == "2.02.15" && early.extra["burst_kill"] == true);
        let t = (0..51).map(|i| send(&mut ch, &table, i)).last().unwrap();
        assert_eq!((&t.extra["subtype"], &t.extra["mainboard"]), (&"RS41-SGP".into(), &"RSM412".into()));
        assert_eq!(t.extra["kill_countdown_s"], 8_000);
        assert_eq!((&t.extra["sonde_freq_mhz"], &t.extra["mainboard_serial"], &t.extra["pressure_serial"], &t.extra["launch_alt_m"]), (&403.0.into(), &"T1830546".into(), &"S4321098".into(), &(-12).into()));
        // 0xFFFF: the countdown is not running (fragment 50 is replaced on every reception).
        table[0x320..0x322].copy_from_slice(&[0xFF, 0xFF]);
        assert!(!send(&mut ch, &table, 50).extra.contains_key("kill_countdown_s"));
        // A table whose own CRC does not match starts over once fragment 49 is in.
        table[0x100] ^= 1;
        let mut bad = Sonde::new(48_000.0);
        let t = (0..51).map(|i| send(&mut bad, &table, i)).last().unwrap();
        assert!(!t.extra.contains_key("subtype") && !t.extra.contains_key("firmware"), "{:?}", t.extra);
    }

    #[test]
    fn frame_time_from_the_gps_info_block_and_the_date_helpers() {
        // GPS week 2449, 214 260 s into it = 2026-12-15 11:31:00 GPS = 11:30:42 UTC.
        let info: Vec<u8> = 2449u16.to_le_bytes().into_iter().chain(214_260_000u32.to_le_bytes()).collect();
        let f = frame(&[(B_STATUS, status(7, SERIAL, 2.6, 0, &[0u8; 16])), (B_GPSINFO, info)]);
        let t = Sonde::new(48_000.0).decode(&f).unwrap();
        assert_eq!((&t.extra["date_utc"], &t.extra["time_utc"]), (&"2026-12-15".into(), &"11:30:42".into()));
        // `civil` undoes `days` across leap years, century rules and month ends.
        for (y, m, d) in [(1970, 1, 1), (1980, 1, 6), (2000, 2, 29), (2100, 3, 1), (2024, 12, 31), (1969, 12, 31)] {
            assert_eq!(civil(days(y, m, d)), (y, m, d));
        }
    }

    #[test]
    fn frame_decode_round_trip() {
        let (f, frags) = demo_frame(1234, 55.7, 12.5, 18_000.0, -55.0);
        let mut ch = Sonde::new(48_000.0);
        // Feed all calibration fragments first (over as many frames as there are), then the frame.
        for (i, frag) in frags.iter().enumerate() {
            let fr = frame(&[(B_STATUS, status(i as u32, SERIAL, 2.6, i as u8, frag))]);
            ch.decode(&fr);
        }
        let t = ch.decode(&f).unwrap();
        assert_eq!(t.serial, SERIAL);
        assert_eq!(t.frame, 1234);
        assert!((t.battery_v.unwrap() - 2.6).abs() < 0.05);
        assert!((t.lat.unwrap() - 55.7).abs() < 1e-4 && (t.lon.unwrap() - 12.5).abs() < 1e-4);
        assert!((t.alt_m.unwrap() - 18_000.0).abs() < 2.0);
        assert!((t.temperature_c.unwrap() - -55.0).abs() < 0.2, "temp {:?}", t.temperature_c);
        // 550 000 between 100 000 and 900 000: 51.25 pF, cp 0.025, 52.5 % (element at the air's -55 °C).
        assert!((t.humidity_pct.unwrap() - 52.5).abs() < 0.01, "{:?}", t.humidity_pct);
        assert_eq!(t.pressure_hpa, None); // no pressure sensor in this frame
    }

    /// Reed-Solomon puts back bytes a weak signal got wrong: 5 in each codeword, and a wrong
    /// frame-type bit, would otherwise fail the GPS block's CRC.
    #[test]
    fn reed_solomon_repairs_a_damaged_frame() {
        let (f, _) = demo_frame(9, 55.6, 12.6, 21_000.0, -50.0);
        let mut bits = on_air_bits(&f)[64..].to_vec(); // no preamble
        for byte in (0x70..0x7A).chain([0x38]) {
            bits[byte * 8 + 3] ^= true;
        }
        let damaged = {
            let mut x = [0u8; FRAME_MAX];
            for (i, b) in x.iter_mut().take(FRAME_LEN).enumerate() {
                *b = (0..8).fold(0u8, |a, k| a | ((bits[i * 8 + k] as u8) << k));
            }
            descramble(&mut x);
            x
        };
        assert!(!blocks(&damaged[..FRAME_LEN]).iter().any(|b| b.id == B_GPSPOS), "the damage should break the GPS block");
        bits.resize(FRAME_MAX * 8, false);
        let fixed = pack_frame(&bits).unwrap();
        assert_eq!(fixed.len(), FRAME_LEN);
        assert_eq!(&fixed[..], &f[..]);
        assert_eq!((frame_len(0x0F), frame_len(0xF0), frame_len(0x0E)), (FRAME_LEN, FRAME_MAX, FRAME_LEN));
    }

    /// Frames with no preamble, 2 kHz off tune, one a second: the header is found even with bits
    /// wrong, and from the second frame on the offset is taken from the frame before.
    #[test]
    fn frames_without_preamble_off_tune() {
        let rate = 96_000.0;
        let mut freq = Vec::new();
        for n in 0..3 {
            let (f, _) = demo_frame(20 + n, 55.6, 12.6, 21_000.0, -50.0);
            let mut sec = gfsk_freq(&on_air_bits(&f)[64..], rate, 2_400.0);
            sec.resize(rate as usize, 0.0);
            freq.extend(sec);
        }
        let got = testutil::run(&testutil::iq(&freq, rate, 2_000.0), rate, Value::Null);
        let frames: Vec<u32> = got.iter().filter(|t| t.model == "RS41").map(|t| t.frame).collect();
        assert!(frames.contains(&21) && frames.contains(&22), "decoded {frames:?}");
    }

    /// A real recording, FM-demodulated, 8-bit mono WAV (e.g. rs1729/RS `rs41/wav/*.wav`):
    /// `RUSTSDR_RS41_WAV=path cargo test -p sdr-ch-sonde real_rs41_recording -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_rs41_recording() {
        assert!(testutil::recording("RUSTSDR_RS41_WAV", "RS41") > 0);
    }

    #[test]
    fn decodes_off_air() {
        for rate in [48_000.0, 240_000.0] {
            let (f, _) = demo_frame(7, 55.6, 12.6, 25_000.0, -60.0);
            let freq = gfsk_freq(&on_air_bits(&f), rate, 2_400.0);
            let got = testutil::run(&testutil::iq(&freq, rate, 1_200.0), rate, serde_json::json!({ "freq_hz": 403_000_400.0 }));
            let t = got.last().expect("decoded a frame off air");
            assert_eq!(t.model, "RS41");
            assert_eq!(t.serial, SERIAL);
            assert_eq!(t.frame, 7);
            // Unit signal, white noise of 0.015 over the input's band, 24 kHz of it kept: 21.2 dB at
            // 48 kS/s, 28.2 at 240.
            let want = 10.0 * (rate / (0.015 * 24_000.0f64)).log10();
            let snr = t.snr_db.expect("an SNR");
            assert!((snr - want).abs() < 1.5, "rate {rate}: SNR {snr}, want {want:.1}");
            assert_eq!(t.freq_mhz, Some(403.0));
            assert!((t.lat.unwrap() - 55.6).abs() < 1e-3, "rate {rate}: lat {:?}", t.lat);
            assert!((t.alt_m.unwrap() - 25_000.0).abs() < 50.0, "rate {rate}");
        }
    }

    /// Two RS41s 100 kHz apart in one capture, neither at the centre: each gets its own channel,
    /// and their frames carry their own frequency.
    #[test]
    fn every_sonde_in_the_capture() {
        let rate = 192_000.0;
        let track = |first: u32| {
            let mut freq = Vec::new();
            for n in 0..5 {
                let (f, _) = demo_frame(first + n, 55.6, 12.6, 21_000.0, -50.0);
                let mut sec = gfsk_freq(&on_air_bits(&f), rate, 2_400.0);
                sec.resize(rate as usize, 0.0);
                freq.extend(sec);
            }
            freq
        };
        let a = synth::fm_iq(&track(10), rate, -50_000.0);
        let b = synth::fm_iq(&track(40), rate, 50_000.0);
        let noise = testutil::iq(&[], rate, 0.0);
        let iq: Vec<Complex32> = a.iter().zip(&b).zip(noise.iter().cycle()).map(|((x, y), n)| (x + y) * 0.5 + n).chain(noise.iter().cycle().take(rate as usize / 4).copied()).collect();
        let mut ch: Box<dyn RxChannel> = SondePlugin.create(serde_json::json!({ "all": true, "freq_hz": 403_000_000.0 }), rate).unwrap();
        assert_eq!(ch.settings()["all"], true, "kept over a rebuild");
        let mut out = ChannelOutput::default();
        for c in iq.chunks(9600) {
            ch.process(c, &mut out);
        }
        let got: Vec<(u32, f64)> = out.events.iter().filter(|e| e.kind == "sonde").map(|e| (e.payload["frame"].as_u64().unwrap() as u32, e.payload["freq_mhz"].as_f64().unwrap())).collect();
        assert!(got.iter().any(|&(n, f)| (11..15).contains(&n) && f == 402.95), "{got:?}");
        assert!(got.iter().any(|&(n, f)| (41..45).contains(&n) && f == 403.05), "{got:?}");
        let status = out.events.iter().rfind(|e| e.kind == "sonde_status").expect("a status");
        assert_eq!(status.payload["channels"].as_array().unwrap().len(), 2, "{}", status.payload);
    }

    #[test]
    fn status_every_five_seconds() {
        let rate = 48_000.0;
        let (f, _) = demo_frame(7, 55.6, 12.6, 25_000.0, -60.0);
        let mut iq = testutil::iq(&gfsk_freq(&on_air_bits(&f), rate, 2_400.0), rate, 1_200.0);
        let quiet = testutil::iq(&[], rate, 0.0);
        while iq.len() < (rate * 5.5) as usize {
            iq.extend(&quiet);
        }
        let mut ch: Box<dyn RxChannel> = SondePlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(4800) {
            ch.process(c, &mut out);
        }
        let status: Vec<&Value> = out.events.iter().filter(|e| e.kind == "sonde_status").map(|e| &e.payload).collect();
        assert_eq!(status.len(), 1, "one report in 5.5 s");
        let st = status[0];
        assert_eq!(st["frames"], 1);
        assert!(st["syncs"].as_u64().unwrap() >= 1 && st["snr_db"].as_f64().unwrap() > 15.0, "{st}");
    }

    #[test]
    fn implausible_fix_dropped() {
        let fix = |lat, alt| Telemetry { lat: Some(lat), lon: Some(12.0), alt_m: Some(alt), ..Default::default() };
        for (mut t, kept) in [(fix(55.0, 1_000.0), true), (fix(95.0, 1_000.0), false), (fix(55.0, 70_000.0), false), (fix(0.0, 1.0), true)] {
            sane(&mut t);
            assert_eq!(t.lat.is_some(), kept, "{t:?}");
        }
        let mut no_fix = Telemetry { lat: Some(0.0), lon: Some(0.0), ..Default::default() };
        sane(&mut no_fix);
        assert_eq!(no_fix.lat, None);
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&SondePlugin);
    }
}
