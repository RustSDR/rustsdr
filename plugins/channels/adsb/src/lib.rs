//! ADS-B / Mode S receiver channel for 1090 MHz. Emits `aircraft` events (one JSON object per
//! aircraft, a few times a second), an `adsb` stats event, and a [`FRAME_KIND`] event per good
//! frame for the Beast and SBS outputs ([`feed`]).
//!
//! Demodulation: magnitude, linearly resampled to 8 MS/s (4 samples per 0.5 µs chip), preamble
//! search at both sample phases, PPM bits with a confidence each, CRC-24 with one-bit repair and
//! two-bit repair among the least confident bits for DF17/18.

pub mod feed;
pub mod gdl90;
pub mod fisb;
pub mod modes;
pub mod synth;
pub mod uat;

use modes::{Info, crc_remainder, field, len_for_df};
use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(AdsbPlugin);
    reg.add_rx_channel(uat::UatPlugin);
}

/// Event kind of each good Mode S frame: `hex`, `t` (s, sample clock), `signal` (magnitude) and the
/// BaseStation fields `icao`, `msg` and what the frame says (see [`feed::sbs`]). Too frequent for logs.
pub const FRAME_KIND: &str = "modes_frame";

/// Mode S downlink frequency.
pub const FREQ_HZ: f64 = 1_090_000_000.0;
/// Samples per µs after resampling (4 per 0.5 µs chip, so a chip's centre is always well inside it).
const SPU: usize = 8;
/// Longest message: 8 µs preamble + 112 µs data.
const MSG_SAMPLES: usize = (8 + 112) * SPU;
/// Aircraft not heard for this long (s) are dropped.
const STALE_S: f64 = 60.0;
/// How often (s) changed aircraft are reported.
const REPORT_S: f64 = 0.25;
/// Global CPR fixes further than ~300 NM from the receiver are rejected as decode errors.
const MAX_RANGE_KM: f64 = 555.0;
/// Two-bit repair tries pairs among this many least confident bits (66 pairs).
const REPAIR_BITS: usize = 12;

/// Energy in the centre of the 0.5 µs chip starting `us` after start sample `at`.
fn chip(m: &[f32], at: usize, us: f64) -> f32 {
    let k = at + (us * SPU as f64) as usize;
    (m[k + 1] + m[k + 2]) * 0.5
}

/// The preamble's shape at a start sample: each quiet chip away from the pulses (2-3 µs, 5.5-7.5 µs)
/// below half the pulses' mean, and at least three of the four pulses (0, 1, 3.5, 4.5 µs) above the
/// loudest of them (real bursts often lose the first pulse).
fn preamble(m: &[f32], at: usize) -> bool {
    let p = [0.0, 1.0, 3.5, 4.5].map(|u| chip(m, at, u));
    let quiet = [2.0, 2.5, 5.5, 6.0, 6.5, 7.0].map(|u| chip(m, at, u)).into_iter().fold(0.0f32, f32::max);
    quiet < p.iter().sum::<f32>() / 8.0 && p.iter().filter(|&&x| x > quiet).count() >= 3
}

/// Equirectangular distance (km) between two lat/lon points; good enough at a few hundred km.
fn approx_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let dlon = (b.1 - a.1 + 180.0).rem_euclid(360.0) - 180.0;
    let x = dlon.to_radians() * ((a.0 + b.0) / 2.0).to_radians().cos();
    6371.0 * x.hypot((b.0 - a.0).to_radians())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Receiver position, to reject global position decodes more than ~300 NM away.
    pub receiver: Option<(f64, f64)>,
}

/// What we know about one aircraft. Serialized as the `aircraft` event payload.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Aircraft {
    /// ICAO 24-bit address, hex; "~" first for a TIS-B/ADS-R address that is not an ICAO one.
    pub icao: String,
    pub callsign: Option<String>,
    pub altitude_ft: Option<i32>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// Ground speed (kt) and true track.
    pub speed_kt: Option<f64>,
    pub track_deg: Option<f64>,
    pub vrate_fpm: Option<i32>,
    /// GNSS height minus barometric altitude, feet (from the velocity message); a large value is a
    /// GNSS-interference sign.
    pub gnss_baro_ft: Option<i32>,
    pub squawk: Option<u16>,
    pub on_ground: bool,
    /// "TIS-B" or "ADS-R" when a ground station relays it; none for the aircraft's own ADS-B.
    pub source: Option<String>,
    /// Heading (magnetic from Comm-B, true or magnetic from ADS-B).
    pub heading_deg: Option<f64>,
    pub ias_kt: Option<f64>,
    pub tas_kt: Option<f64>,
    pub mach: Option<f64>,
    pub roll_deg: Option<f64>,
    /// Altitude, pressure setting (hPa) and heading selected on the autopilot, and its modes.
    pub sel_alt_ft: Option<i32>,
    pub baro_hpa: Option<f64>,
    pub sel_heading_deg: Option<f64>,
    pub autopilot: Option<String>,
    pub emergency: Option<String>,
    /// Latest ACAS resolution advisory.
    pub acas_ra: Option<String>,
    /// Wind and static air temperature measured by the aircraft (BDS 4,4).
    pub wind_kt: Option<f64>,
    pub wind_deg: Option<f64>,
    pub temp_c: Option<f64>,
    /// ADS-B version and position quality: accuracy (NACp), integrity (NIC) and source integrity (SIL).
    pub adsb_version: Option<u8>,
    pub nac_p: Option<u8>,
    pub nic: Option<u8>,
    pub sil: Option<u8>,
    /// Comm-B registers read from its replies, e.g. "4,0".
    pub commb: Vec<String>,
    pub messages: u32,
    /// Seconds since this aircraft was last heard (0 when the event is sent).
    pub age_s: f64,
    /// Set in the final event for an aircraft that timed out.
    pub gone: bool,
}

pub struct AdsbPlugin;

impl RxChannelPlugin for AdsbPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "adsb", name: "ADS-B aircraft", min_sample_rate: 2_000_000.0 }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let settings: Settings = if settings.is_null() { Settings::default() } else { serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))? };
        if input_rate < 2_000_000.0 {
            return Err(Error::InvalidArgument("ADS-B needs at least 2 MS/s".into()));
        }
        Ok(Box::new(Adsb::new(settings, input_rate)))
    }
}

#[derive(Default)]
struct Track {
    a: Aircraft,
    last_s: f64,
    even: Option<((u32, u32), f64)>,
    odd: Option<((u32, u32), f64)>,
    dirty: bool,
    /// BDS 1,7 capability map and how many times in a row it was heard.
    caps: (u32, u32),
    nic_a: bool,
}

pub struct Adsb {
    settings: Settings,
    /// Input samples per output (8 MS/s) sample.
    step: f64,
    /// Fractional read position into the current block (may be negative: into `prev`).
    pos: f64,
    prev: f32,
    mag: Vec<f32>,
    noise: f32,
    now_s: f64,
    next_report_s: f64,
    tracks: HashMap<u32, Track>,
    syndromes: Vec<u32>,
    good: u32,
    /// Good messages that needed a bit repair.
    repaired: u32,
    /// This block's magnitudes, each worked out once (resampling reads each about 3 times at 2.4 MS/s).
    abs: Vec<f32>,
}

impl Adsb {
    pub fn new(settings: Settings, input_rate: f64) -> Self {
        // CRC of each single-bit error pattern in a 112-bit message, to repair one flipped bit.
        let syndromes = (0..112)
            .map(|k| {
                let mut b = vec![0u8; 112];
                b[k] = 1;
                crc_remainder(&b)
            })
            .collect();
        Self { settings, step: input_rate / (SPU as f64 * 1e6), pos: 0.0, prev: 0.0, mag: Vec::new(), noise: 0.0, now_s: 0.0, next_report_s: 0.0, tracks: HashMap::new(), syndromes, good: 0, repaired: 0, abs: Vec::new() }
    }

    /// The magnitudes in `self.abs` resampled to 8 MS/s, appended to `self.mag`.
    fn resample(&mut self) {
        let abs = &self.abs;
        let at = |i: isize, prev: f32| if i < 0 { prev } else { abs[i as usize] };
        while self.pos < abs.len() as f64 - 1.0 {
            let i = self.pos.floor() as isize;
            let f = (self.pos - i as f64) as f32;
            let (a, b) = (at(i, self.prev), at(i + 1, self.prev));
            self.mag.push(a + (b - a) * f);
            self.pos += self.step;
        }
        self.pos -= abs.len() as f64;
        if let Some(&last) = self.abs.last() {
            self.prev = last;
        }
    }

    /// The protocol half on its own: the signal's magnitude at the input rate (as a flowgraph's
    /// Complex to real gives it) to aircraft, as `process` does with the IQ.
    pub fn process_magnitude(&mut self, mag: &[f32], out: &mut ChannelOutput) {
        self.abs.clear();
        self.abs.extend_from_slice(mag);
        self.magnitudes(out);
    }

    fn magnitudes(&mut self, out: &mut ChannelOutput) {
        if self.abs.is_empty() {
            return;
        }
        self.resample();
        self.now_s += self.abs.len() as f64 / (self.step * SPU as f64 * 1e6);
        let used = self.scan(out);
        self.mag.drain(..used);
        if self.now_s >= self.next_report_s {
            self.next_report_s = self.now_s + REPORT_S;
            self.report(out);
        }
    }

    /// Scans `self.mag` for messages, keeping the tail that may hold a message cut off by the block end.
    fn scan(&mut self, out: &mut ChannelOutput) -> usize {
        let m = &self.mag;
        let mut found = Vec::new();
        let mut i = 0;
        let mut sum = 0.0f64;
        while i + MSG_SAMPLES + 3 * SPU < m.len() {
            sum += m[i] as f64;
            let c = |at: usize, us: f64| chip(m, at, us);
            // Preamble: pulses at 0, 1, 3.5, 4.5 µs, gaps elsewhere until the data at 8 µs.
            let contrast = |at: usize| {
                let high = (c(at, 0.0) + c(at, 1.0) + c(at, 3.5) + c(at, 4.5)) / 4.0;
                let low = [0.5, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 5.5, 6.0, 6.5, 7.0, 7.5].iter().map(|u| c(at, *u)).sum::<f32>() / 12.0;
                (high, low)
            };
            let (high, low) = contrast(i);
            if high > 3.0 * self.noise.max(1e-6) && high > 2.0 * low {
                // The first match is usually early: take the best-aligned start within the next µs,
                // then decode at a few samples around it (the CRC rejects anything wrong).
                let best = (i..i + SPU).max_by(|&a, &b| {
                    let (ha, la) = contrast(a);
                    let (hb, lb) = contrast(b);
                    (ha - la).total_cmp(&(hb - lb))
                }).unwrap();
                let decoded = (best.saturating_sub(2).max(i)..=best + 2).filter(|&start| preamble(m, start)).find_map(|start| {
                    // PPM: each 1 µs bit is a pulse in its first (1) or second (0) half; how far apart
                    // the two halves are is the bit's confidence.
                    let bit = |k: usize| {
                        let s = start + (8 + k) * SPU;
                        let (a, b) = (m[s + 1] + m[s + 2], m[s + 5] + m[s + 6]);
                        ((a > b) as u8, (a - b).abs())
                    };
                    let df = (0..5).fold(0, |a, k| (a << 1) | bit(k).0 as u32);
                    let n = len_for_df(df);
                    let (bits, conf): (Vec<u8>, Vec<f32>) = (0..n).map(bit).unzip();
                    self.check(bits, &conf).map(|(bits, icao, fixed)| (bits, icao, fixed, n, start))
                });
                if let Some((bits, icao, fixed, n, start)) = decoded {
                    self.repaired += fixed as u32;
                    // Start time (the block end is `now_s`) and the preamble pulses' level.
                    let t = self.now_s - (m.len() - start) as f64 / (SPU as f64 * 1e6);
                    let signal = [0.0, 1.0, 3.5, 4.5].map(|u| chip(m, start, u)).iter().sum::<f32>() / 4.0;
                    found.push((bits, icao, t, signal));
                    i = start + (8 + n) * SPU;
                    continue;
                }
            }
            i += 1;
        }
        if i > 0 {
            // Slow average of the magnitude: the noise floor (bursts are too rare to move it).
            let avg = (sum / i as f64) as f32;
            self.noise = if self.noise == 0.0 { avg } else { 0.99 * self.noise + 0.01 * avg };
        }
        for (bits, icao, t, signal) in found {
            self.good += 1;
            let info = self.update(&bits, icao);
            out.events.push(PluginEvent { source: 0, kind: FRAME_KIND.into(), payload: self.frame(&bits, &info, t, signal) });
        }
        i
    }

    /// CRC check, with repair for ADS-B: one flipped bit anywhere, or two among the least confident
    /// (`conf`: one per bit, larger is surer; empty for none). Returns the message, its aircraft address
    /// and whether it was repaired.
    fn check(&self, mut bits: Vec<u8>, conf: &[f32]) -> Option<(Vec<u8>, u32, bool)> {
        let df = field(&bits, 0, 5);
        let rem = crc_remainder(&bits);
        match df {
            // DF18 TIS-B/ADS-R management and reserved formats carry no aircraft.
            18 if matches!(field(&bits, 5, 3), 4 | 7) => None,
            17 | 18 => {
                if rem != 0 {
                    // The CRC is linear: a pair's syndrome is the XOR of the two single-bit ones. The DF
                    // bits are left out: a repaired DF would change the format; not trustworthy.
                    let one = self.syndromes.iter().position(|s| *s == rem).filter(|&k| k >= 5).map(|k| vec![k]);
                    let two = || {
                        let mut weak: Vec<usize> = (5..conf.len().min(bits.len())).collect();
                        weak.sort_by(|&a, &b| conf[a].total_cmp(&conf[b]));
                        weak.truncate(REPAIR_BITS);
                        weak.iter().enumerate().find_map(|(x, &a)| weak[x + 1..].iter().find(|&&b| self.syndromes[a] ^ self.syndromes[b] == rem).map(|&b| vec![a, b]))
                    };
                    for k in one.or_else(two)? {
                        bits[k] ^= 1;
                    }
                }
                let icao = field(&bits, 8, 24);
                Some((bits, icao, rem != 0))
            }
            11 => (rem & !0x7F == 0).then(|| {
                let icao = field(&bits, 8, 24);
                (bits, icao, false)
            }),
            // Address/parity overlay: only trust addresses we already know from DF11/17/18.
            0 | 4 | 5 | 16 | 20 | 21 => self.tracks.contains_key(&rem).then_some((bits, rem, false)),
            _ => None,
        }
    }

    /// What is known about an aircraft, to read its Comm-B replies.
    fn known(&self, icao: u32) -> modes::Known {
        self.tracks.get(&icao).map_or_else(Default::default, |t| modes::Known {
            speed_kt: t.a.speed_kt,
            track_deg: t.a.track_deg,
            heading_deg: t.a.heading_deg,
            tas_kt: t.a.tas_kt,
            ias_kt: t.a.ias_kt,
            mach: t.a.mach,
            caps: (t.caps.1 >= 2).then_some(t.caps.0),
        })
    }

    /// The [`FRAME_KIND`] payload of a frame just added to its track.
    fn frame(&self, bits: &[u8], info: &Info, t: f64, signal: f32) -> Value {
        let df = field(bits, 0, 5);
        let tc = field(bits, 32, 5);
        let msg = match df {
            17 | 18 => match tc {
                1..=4 => 1,
                5..=8 => 2,
                9..=18 | 20..=22 => 3,
                19 => 4,
                _ => 0,
            },
            4 | 20 => 5,
            5 | 21 => 6,
            0 | 16 => 7,
            11 => 8,
            _ => 0,
        };
        let track = &self.tracks[&(info.icao | (info.non_icao as u32) << 24)].a;
        // Flight status of a surveillance reply: alert (code changed or emergency), SPI, on the ground.
        let fs = matches!(df, 4 | 5 | 20 | 21).then(|| field(bits, 5, 3));
        let pos = matches!(msg, 2 | 3);
        serde_json::json!({
            "hex": modes::to_hex(bits),
            "t": t,
            "signal": signal,
            "icao": track.icao,
            "msg": msg,
            "callsign": info.callsign,
            "altitude_ft": info.altitude_ft,
            "speed_kt": info.speed_kt,
            "track_deg": info.track_deg,
            // The aircraft's latest fix: CPR needs its earlier frames.
            "lat": track.lat.filter(|_| pos),
            "lon": track.lon.filter(|_| pos),
            "vrate_fpm": info.vrate_fpm,
            "squawk": info.squawk,
            "alert": fs.map(|f| matches!(f, 2..=4)),
            "emergency": info.squawk.filter(|_| msg == 6).map(|s| matches!(s, 7500 | 7600 | 7700)),
            "spi": fs.map(|f| matches!(f, 4 | 5)),
            "on_ground": info.on_ground.or(fs.filter(|f| *f < 4).map(|f| f & 1 == 1)),
        })
    }

    fn update(&mut self, bits: &[u8], icao: u32) -> Info {
        let info: Info = modes::decode_with(bits, icao, &self.known(icao));
        let now = self.now_s;
        let receiver = self.settings.receiver;
        // Non-ICAO TIS-B/ADS-R addresses get a track of their own.
        let key = icao | (info.non_icao as u32) << 24;
        let name = if info.non_icao { format!("~{icao:06X}") } else { format!("{icao:06X}") };
        let t = self.tracks.entry(key).or_insert_with(|| Track { a: Aircraft { icao: name, ..Default::default() }, last_s: now, dirty: true, ..Default::default() });
        t.last_s = now;
        t.dirty = true;
        t.a.messages += 1;
        let a = &mut t.a;
        macro_rules! keep {
            ($($f:ident),*) => { $( if info.$f.is_some() { a.$f = info.$f.clone(); } )* };
        }
        keep!(callsign, altitude_ft, squawk, speed_kt, track_deg, vrate_fpm, gnss_baro_ft, heading_deg, ias_kt, tas_kt, mach, roll_deg, sel_alt_ft, baro_hpa, sel_heading_deg, autopilot, acas_ra, wind_kt, wind_deg, temp_c, adsb_version, nac_p, sil);
        if matches!(field(bits, 0, 5), 17 | 18) {
            a.source = info.source.map(Into::into);
        }
        if let Some(g) = info.on_ground {
            a.on_ground = g;
        }
        if let Some(e) = &info.emergency {
            a.emergency = (!e.is_empty()).then(|| e.clone());
        }
        if let Some(b) = info.bds.filter(|b| !a.commb.iter().any(|x| x == b)) {
            a.commb.push(b.into());
            a.commb.sort();
        }
        if let Some(c) = info.caps {
            t.caps = if t.caps.0 == c { (c, t.caps.1 + 1) } else { (c, 1) };
        }
        if let Some(n) = info.nic_a {
            t.nic_a = n;
        }
        if let Some((tc, nic_b)) = info.pos_tc {
            t.a.nic = modes::nic(tc, t.nic_a, nic_b);
        }
        if let Some((odd, lat, lon)) = info.cpr.filter(|_| info.surface) {
            // Ground traffic is near the receiver: one surface frame decodes against the aircraft's own
            // last fix or the receiver position.
            // shortcut: no surface fix without either, add an even/odd global decode if that matters.
            let own = t.a.lat.zip(t.a.lon);
            if let Some((la, lo)) = own.or(receiver).map(|r| modes::cpr_local(odd, (lat, lon), r, true)) {
                t.a.lat = Some(la);
                t.a.lon = Some(lo);
            }
            return info;
        }
        if let Some((odd, lat, lon)) = info.cpr {
            if odd {
                t.odd = Some(((lat, lon), now));
            } else {
                t.even = Some(((lat, lon), now));
            }
            // Prefer a local decode next to the aircraft's own last fix; otherwise a fresh even/odd pair
            // (< 10 s apart). The receiver is no local reference: that is only unambiguous within half a
            // latitude zone (~180 NM), less than the receiver can hear. It only rejects far global fixes.
            let own = t.a.lat.zip(t.a.lon);
            let fix = match (own, t.even, t.odd) {
                (Some(r), ..) => Some(modes::cpr_local(odd, (lat, lon), r, false)),
                (None, Some((e, te)), Some((o, to))) if (te - to).abs() < 10.0 => {
                    modes::cpr_global(e, o, odd).filter(|&p| receiver.is_none_or(|r| approx_km(r, p) < MAX_RANGE_KM))
                }
                _ => None,
            };
            if let Some((la, lo)) = fix {
                // A local decode is only trusted if it moved a plausible distance.
                let jump = own.is_some_and(|(rla, rlo)| (la - rla).abs() > 1.0 || ((lo - rlo + 180.0).rem_euclid(360.0) - 180.0).abs() > 1.5);
                if !jump {
                    t.a.lat = Some(la);
                    t.a.lon = Some(lo);
                } else {
                    t.a.lat = None;
                    t.a.lon = None;
                }
            }
        }
        info
    }

    fn report(&mut self, out: &mut ChannelOutput) {
        let now = self.now_s;
        for t in self.tracks.values_mut().filter(|t| t.dirty) {
            t.dirty = false;
            t.a.age_s = now - t.last_s;
            out.events.push(PluginEvent { source: 0, kind: "aircraft".into(), payload: serde_json::to_value(&t.a).unwrap() });
        }
        self.tracks.retain(|_, t| {
            let stale = now - t.last_s > STALE_S;
            if stale {
                let gone = Aircraft { gone: true, ..t.a.clone() };
                out.events.push(PluginEvent { source: 0, kind: "aircraft".into(), payload: serde_json::to_value(gone).unwrap() });
            }
            !stale
        });
        out.events.push(PluginEvent { source: 0, kind: "adsb".into(), payload: serde_json::json!({ "messages": self.good, "repaired": self.repaired, "aircraft": self.tracks.len() }) });
    }
}

impl RxChannel for Adsb {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.abs.clear();
        self.abs.extend(iq.iter().map(|z| z.norm()));
        self.magnitudes(out);
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap()
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        self.settings = serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PPM-modulated burst of `hex` at `rate`, preceded by `lead` µs of silence, plus mild noise.
    fn burst(hex: &str, rate: f64, lead: f64) -> Vec<Complex32> {
        let bits = modes::from_hex(hex);
        let dur = lead + 8.0 + bits.len() as f64 + 20.0;
        let mut x = 7u32;
        let on_at = |t: f64| {
            if t < 0.0 {
                false
            } else if t < 8.0 {
                [(0.0, 0.5), (1.0, 1.5), (3.5, 4.0), (4.5, 5.0)].iter().any(|(a, b)| t >= *a && t < *b)
            } else {
                let k = (t - 8.0) as usize;
                k < bits.len() && ((t - 8.0).fract() < 0.5) == (bits[k] == 1)
            }
        };
        (0..(dur * rate / 1e6) as usize)
            .map(|n| {
                // Average over the sample period, like the tuner's anti-alias filter + ADC.
                let on = (0..16).filter(|j| on_at((n as f64 + *j as f64 / 16.0) * 1e6 / rate - lead)).count() as f32 / 16.0;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let noise = (x as f32 / u32::MAX as f32 - 0.5) * 0.02;
                Complex32::new(0.5 * on + noise, noise)
            })
            .collect()
    }

    fn run(rate: f64, msgs: &[&str]) -> Vec<Aircraft> {
        let mut ch = AdsbPlugin.create(Value::Null, rate).unwrap();
        let mut iq = Vec::new();
        for (k, m) in msgs.iter().enumerate() {
            iq.extend(burst(m, rate, 30.0 + k as f64 * 7.0));
        }
        iq.extend(vec![Complex32::default(); (rate * 0.3) as usize]);
        let mut out = ChannelOutput::default();
        for c in iq.chunks(16_384) {
            ch.process(c, &mut out);
        }
        let mut seen: HashMap<String, Aircraft> = HashMap::new();
        for e in out.events.iter().filter(|e| e.kind == "aircraft") {
            let a: Aircraft = serde_json::from_value(e.payload.clone()).unwrap();
            seen.insert(a.icao.clone(), a);
        }
        seen.into_values().collect()
    }

    #[test]
    fn demodulates_at_common_rates() {
        for rate in [2_000_000.0, 2_048_000.0, 2_400_000.0, 8_000_000.0] {
            let planes = run(rate, &["8D4840D6202CC371C32CE0576098", "8D40621D58C382D690C8AC2863A7", "8D40621D58C386435CC412692AD6", "8D485020994409940838175B284F"]);
            let klm = planes.iter().find(|a| a.icao == "4840D6").unwrap_or_else(|| panic!("{rate}: {planes:?}"));
            assert_eq!(klm.callsign.as_deref(), Some("KLM1023"));
            let p = planes.iter().find(|a| a.icao == "40621D").expect("position aircraft");
            // The odd frame came last, so the fix is the odd frame's position (worked example values).
            assert!((p.lat.unwrap() - 52.26578).abs() < 1e-4 && (p.lon.unwrap() - 3.93891).abs() < 1e-4, "{rate}: {p:?}");
            assert_eq!(p.altitude_ft, Some(38_000));
            let v = planes.iter().find(|a| a.icao == "485020").unwrap_or_else(|| panic!("{rate}: velocity aircraft missing: {planes:?}"));
            assert_eq!(v.vrate_fpm, Some(-832));
        }
    }

    #[test]
    fn distant_aircraft_needs_a_pair() {
        let mut ch = Adsb::new(Settings { receiver: Some((52.0, 4.0)) }, 2_000_000.0);
        let pos = |ch: &Adsb| ch.tracks[&0xABCDEF].a.lat.zip(ch.tracks[&0xABCDEF].a.lon);
        // 55.3 N is ~200 NM north: one frame alone gives no position (a local decode against the
        // receiver would land half a zone off, at ~49.3 N).
        ch.update(&synth::position(0xABCDEF, 55.3, 4.0, 30_000, false), 0xABCDEF);
        assert_eq!(pos(&ch), None);
        ch.now_s = 1.0;
        ch.update(&synth::position(0xABCDEF, 55.3, 4.0, 30_000, true), 0xABCDEF);
        let (la, lo) = pos(&ch).unwrap();
        assert!((la - 55.3).abs() < 1e-3 && (lo - 4.0).abs() < 1e-3, "{la} {lo}");
        // Later single frames decode locally against the aircraft's own fix.
        ch.now_s = 2.0;
        ch.update(&synth::position(0xABCDEF, 55.35, 4.05, 30_000, false), 0xABCDEF);
        let (la, lo) = pos(&ch).unwrap();
        assert!((la - 55.35).abs() < 1e-3 && (lo - 4.05).abs() < 1e-3, "{la} {lo}");
        // A pair ~500 NM away is out of range and rejected.
        ch.update(&synth::position(0x123456, 60.3, 4.0, 30_000, false), 0x123456);
        ch.update(&synth::position(0x123456, 60.3, 4.0, 30_000, true), 0x123456);
        assert_eq!(ch.tracks[&0x123456].a.lat, None);
    }

    #[test]
    fn repairs_one_flipped_bit() {
        let mut b = modes::from_hex("8D4840D6202CC371C32CE0576098");
        b[60] ^= 1;
        let planes = run(2_400_000.0, &[&modes::to_hex(&b)]);
        assert_eq!(planes[0].callsign.as_deref(), Some("KLM1023"));
    }

    #[test]
    fn repairs_two_unsure_bits_only() {
        let ch = Adsb::new(Settings::default(), 2_000_000.0);
        let good = modes::from_hex("8D4840D6202CC371C32CE0576098");
        let mut bad = good.clone();
        bad[40] ^= 1;
        bad[77] ^= 1;
        // The two flipped bits are the least confident: repaired back to the frame that was sent.
        let mut conf = vec![1.0; 112];
        conf[40] = 0.05;
        conf[77] = 0.1;
        assert_eq!(ch.check(bad.clone(), &conf), Some((good.clone(), 0x4840D6, true)));
        // The flipped bits look sure and others look unsure: no pair of the unsure ones has this
        // syndrome (that would need a four-bit codeword), so the frame is dropped, not mis-repaired.
        let mut conf = vec![1.0; 112];
        for k in (10..34).step_by(2) {
            conf[k] = 0.05;
        }
        assert_eq!(ch.check(bad.clone(), &conf), None);
        // Without confidences only one-bit repair is tried.
        assert_eq!(ch.check(bad, &[]), None);
        // Through the demodulator: the same pair with both halves of each bit nearly equal.
        let mut iq = burst("8D4840D6202CC371C32CE0576098", 8_000_000.0, 30.0);
        for k in [40, 77] {
            // At 8 MS/s each bit is 8 samples from 8 µs + 30 µs lead; the wrong half slightly stronger.
            let s = (30 + 8 + k) * 8;
            let (on, off) = if good[k] == 1 { (s + 4, s) } else { (s, s + 4) };
            for j in 0..4 {
                iq[on + j] = Complex32::new(0.30, 0.0);
                iq[off + j] = Complex32::new(0.25, 0.0);
            }
        }
        iq.extend(vec![Complex32::default(); 2_400_000]);
        let mut ch = Adsb::new(Settings::default(), 8_000_000.0);
        let mut out = ChannelOutput::default();
        for c in iq.chunks(16_384) {
            ch.process(c, &mut out);
        }
        assert_eq!((ch.good, ch.repaired), (1, 1));
        assert_eq!(ch.tracks[&0x4840D6].a.callsign.as_deref(), Some("KLM1023"));
    }

    #[test]
    fn preamble_rejects_noise_and_broken_shapes() {
        let mut x = 7u32;
        let noise: Vec<f32> = (0..200_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as f32 / u32::MAX as f32
            })
            .collect();
        // At most a stray start in 100k (the noise floor check also has to pass before this one).
        assert!((0..noise.len() - MSG_SAMPLES).filter(|&i| preamble(&noise, i)).count() < 3);
        let shape = |pulses: &[f64], level: f32| {
            let mut m = vec![0.01f32; MSG_SAMPLES];
            for &u in pulses {
                let k = (u * SPU as f64) as usize;
                m[k..k + SPU / 2].fill(level);
            }
            m
        };
        assert!(preamble(&shape(&[0.0, 1.0, 3.5, 4.5], 1.0), 0));
        assert!(preamble(&shape(&[1.0, 3.5, 4.5], 1.0), 0), "first pulse lost");
        // Two pulses missing, energy in the gaps, or a carrier.
        assert!(!preamble(&shape(&[1.0, 4.5], 1.0), 0));
        assert!(!preamble(&shape(&[0.0, 1.0, 2.0, 2.5, 3.5, 4.5, 6.0, 6.5], 1.0), 0));
        assert!(!preamble(&vec![1.0; MSG_SAMPLES], 0));
    }

    /// Aircraft seen, and how many of them have each field set.
    fn summary(planes: &[Aircraft]) -> String {
        let mut n: std::collections::BTreeMap<String, usize> = Default::default();
        for a in planes {
            for (k, v) in serde_json::to_value(a).unwrap().as_object().unwrap() {
                if !v.is_null() && v != false && v != &serde_json::json!([]) {
                    *n.entry(k.clone()).or_default() += 1;
                }
            }
        }
        format!("{} aircraft; with each field: {n:?}", planes.len())
    }

    /// antirez dump1090 `testfiles/modes1.bin` (8-bit IQ at 2 MS/s):
    /// `RUSTSDR_MODES1_BIN=path cargo test -p sdr-ch-adsb real_modes1_recording -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_modes1_recording() {
        let raw = std::fs::read(std::env::var("RUSTSDR_MODES1_BIN").expect("RUSTSDR_MODES1_BIN")).unwrap();
        let iq: Vec<Complex32> = raw.as_chunks::<2>().0.iter().map(|&[i, q]| Complex32::new(i as f32 - 127.5, q as f32 - 127.5) / 128.0).collect();
        let mut ch = Adsb::new(Settings::default(), 2_000_000.0);
        let mut out = ChannelOutput::default();
        for c in iq.chunks(16_384) {
            ch.process(c, &mut out);
        }
        ch.process(&vec![Complex32::default(); 600_000], &mut out);
        let mut seen: HashMap<String, Aircraft> = HashMap::new();
        for e in out.events.iter().filter(|e| e.kind == "aircraft") {
            let a: Aircraft = serde_json::from_value(e.payload.clone()).unwrap();
            seen.insert(a.icao.clone(), a);
        }
        let planes: Vec<Aircraft> = seen.into_values().collect();
        println!("{} messages; {}", ch.good, summary(&planes));
        for a in &planes {
            println!("{a:?}");
        }
        // What this decoder read from the file when the check was added: fewer is a regression.
        assert!(ch.good >= 324, "{} messages", ch.good);
        let [a] = &planes[..] else { panic!("{} aircraft", planes.len()) };
        assert_eq!((a.icao.as_str(), a.callsign.as_deref()), ("4D2023", Some("AMC421")));
        assert!((a.lat.unwrap() - 36.956).abs() < 0.01 && (a.lon.unwrap() - 13.858).abs() < 0.01);
    }

    /// Real messages as `*hex;` lines (rsadsb/adsb_deku `libadsb_deku/tests/lax-messages.txt`):
    /// `RUSTSDR_ADSB_AVR=path cargo test -p sdr-ch-adsb real_avr_messages -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_avr_messages() {
        let text = std::fs::read_to_string(std::env::var("RUSTSDR_ADSB_AVR").expect("RUSTSDR_ADSB_AVR")).unwrap();
        // Recorded near Los Angeles airport.
        let mut ch = Adsb::new(Settings { receiver: Some((33.94, -118.41)) }, 2_000_000.0);
        let (mut lines, mut used) = (0, 0);
        let mut kinds: std::collections::BTreeMap<String, usize> = Default::default();
        for l in text.lines() {
            let hex = l.trim().trim_start_matches('*').trim_end_matches(';');
            if hex.len() != 14 && hex.len() != 28 {
                continue;
            }
            lines += 1;
            if let Some((bits, icao, _)) = ch.check(modes::from_hex(hex), &[]) {
                used += 1;
                let i = modes::decode_with(&bits, icao, &ch.known(icao));
                let df = field(&bits, 0, 5);
                let kind = match (df, i.bds, i.source) {
                    (20 | 21, Some(b), _) => format!("BDS {b}"),
                    (20 | 21, None, _) => "Comm-B not read".into(),
                    (17 | 18, _, s) => format!("{} TC {}", s.unwrap_or("ADS-B"), field(&bits, 32, 5)),
                    _ => format!("DF{df}"),
                };
                *kinds.entry(kind).or_default() += 1;
                ch.update(&bits, icao);
            }
        }
        let planes: Vec<Aircraft> = ch.tracks.values().map(|t| t.a.clone()).collect();
        println!("{used} of {lines} messages used: {kinds:?}\n{}", summary(&planes));
        assert!(used > 0);
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&AdsbPlugin);
    }
}
