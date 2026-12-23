//! UAT (Universal Access Transceiver, RTCA DO-282B) ADS-B downlink on 978 MHz, used in the USA
//! below 18,000 ft. Binary CPFSK at 1.041667 Mbit/s (±312.5 kHz). After a 36-bit sync word comes a
//! basic frame (18 payload bytes + 12 Reed-Solomon bytes) or a long one (34 + 14). Emits the same
//! `aircraft` events as the 1090 MHz decoder, a `uat` event when an aircraft is first heard or
//! changes callsign, and `uat_status` {messages, aircraft, uplinks}. Ground uplinks (sync word
//! inverted, six interleaved Reed-Solomon (92,72) blocks) are corrected and their FIS-B text
//! products (`fisb`) emitted as `fisb` events, each text once per ten minutes, and their graphics
//! as `fisb_graphic` events {product_id, product, time, station, and `nexrad` (a radar block) or
//! `shape` (a TFR or airspace outline)}, each once per ten minutes unless it changes.
//!
//! Ported from FlightAware dump978 (BSD-2-Clause, © 2015 Oliver Jowett, © 2019 FlightAware LLC;
//! see THIRD_PARTY.md): the sync search over both sample phases and the choice between two start
//! samples (`demodulator.cc`), the long-then-basic Reed-Solomon check and the uplink
//! de-interleaving (`fec.cc`) and the payload fields (`uat_message.cc`).

use crate::Aircraft;
use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::rs::UAT;
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};
use std::collections::HashMap;

pub const FREQ_HZ: f64 = 978_000_000.0;
pub const BIT_RATE: f64 = 1_041_666.667;
/// Samples per bit after resampling.
const SPB: usize = 2;
pub const SYNC: u64 = 0xE_ACDD_A4E2;
/// Ground uplinks use the downlink sync word inverted.
pub const UPLINK_SYNC: u64 = 0x1_5322_5B1D;
const SYNC_BITS: usize = 36;
const UPLINK_BYTES: usize = 552;
const UPLINK_DATA: usize = 432;
const UPLINK_BLOCKS: usize = 6;
/// A FIS-B text heard again within this time is not emitted again.
const FISB_REPEAT_S: f64 = 600.0;
const LONG_BYTES: usize = 48;
const LONG_DATA: usize = 34;
const SHORT_BYTES: usize = 30;
const SHORT_DATA: usize = 18;
const STALE_S: f64 = 60.0;
const REPORT_S: f64 = 0.25;

/// Payload with its parity bytes (12 for an 18-byte basic payload, 14 for a 34-byte long one).
pub fn encode(payload: &[u8]) -> Vec<u8> {
    let npar = if payload.len() == SHORT_DATA { 12 } else { 14 };
    [payload, &UAT.parity(payload, npar)].concat()
}

/// The payload of 48 received bytes and the bytes corrected, trying a long frame first.
pub fn correct(raw: &[u8]) -> Option<(Vec<u8>, usize)> {
    let mut long = raw[..LONG_BYTES].to_vec();
    if let Some(n) = UAT.decode(&mut long, 14).filter(|_| long[0] >> 3 != 0) {
        long.truncate(LONG_DATA);
        return Some((long, n));
    }
    let mut short = raw[..SHORT_BYTES].to_vec();
    let n = UAT.decode(&mut short, 12).filter(|_| short[0] >> 3 == 0)?;
    short.truncate(SHORT_DATA);
    Some((short, n))
}

/// 432 uplink data bytes → the 552 sent: six blocks of 72 bytes each with 20 parity bytes,
/// interleaved byte by byte.
pub fn encode_uplink(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0; UPLINK_BYTES];
    for (b, blk) in data.chunks(UPLINK_DATA / UPLINK_BLOCKS).enumerate() {
        for (i, &x) in blk.iter().chain(&UAT.parity(blk, 20)).enumerate() {
            out[i * UPLINK_BLOCKS + b] = x;
        }
    }
    out
}

/// The 432 data bytes of 552 received uplink bytes and the bytes corrected.
pub fn correct_uplink(raw: &[u8]) -> Option<(Vec<u8>, usize)> {
    let (mut out, mut n) = (Vec::with_capacity(UPLINK_DATA), 0);
    for b in 0..UPLINK_BLOCKS {
        let mut blk: Vec<u8> = (0..UPLINK_BYTES / UPLINK_BLOCKS).map(|i| raw[i * UPLINK_BLOCKS + b]).collect();
        n += UAT.decode(&mut blk, 20)?;
        out.extend(&blk[..UPLINK_DATA / UPLINK_BLOCKS]);
    }
    Some((out, n))
}

/// Bits `first_byte.first_bit` to `last_byte.last_bit`, counted from 1 with bit 1 the MSB, as
/// the standard numbers them.
fn bits(p: &[u8], fb: usize, fbit: usize, lb: usize, lbit: usize) -> u32 {
    ((fb - 1) * 8 + fbit - 1..=(lb - 1) * 8 + lbit - 1).fold(0, |a, i| a << 1 | (p[i / 8] >> (7 - i % 8)) as u32 & 1)
}

fn bit(p: &[u8], byte: usize, b: usize) -> bool {
    bits(p, byte, b, byte, b) == 1
}

fn round(v: f64, places: i32) -> f64 {
    let s = 10f64.powi(places);
    (v * s).round() / s
}

/// One decoded message: the track key (address, with bit 24 set for a non-ICAO address) and
/// what it says.
pub fn decode(p: &[u8]) -> Option<(u32, Aircraft)> {
    let kind = bits(p, 1, 1, 1, 5);
    let qualifier = bits(p, 1, 6, 1, 8);
    let address = bits(p, 2, 1, 4, 8);
    // 0/2: ICAO address from the aircraft or relayed by TIS-B; the rest are other addresses.
    let icao = matches!(qualifier, 0 | 2);
    let mut a = Aircraft {
        icao: if icao { format!("{address:06X}") } else { format!("~{address:06X}") },
        source: match qualifier {
            2 | 3 => Some("TIS-B".into()),
            6 => Some("ADS-R".into()),
            _ => None,
        },
        ..Default::default()
    };
    let key = address | (!icao as u32) << 24;
    if kind > 10 {
        return Some((key, a));
    }
    // State vector.
    let (raw_lat, raw_lon) = (bits(p, 5, 1, 7, 7), bits(p, 7, 8, 10, 7));
    let nic = bits(p, 12, 5, 12, 8);
    if raw_lat != 0 || raw_lon != 0 || nic != 0 {
        let lat = raw_lat as f64 * 360.0 / 16_777_216.0;
        let lon = raw_lon as f64 * 360.0 / 16_777_216.0;
        a.lat = Some(round(if lat > 90.0 { lat - 180.0 } else { lat }, 5));
        a.lon = Some(round(if lon > 180.0 { lon - 360.0 } else { lon }, 5));
        a.nic = Some(nic as u8);
    }
    let geometric = bit(p, 10, 8);
    let alt = |raw: u32| (raw != 0).then(|| (raw as i32 - 41) * 25);
    let (primary, secondary) = (alt(bits(p, 11, 1, 12, 4)), matches!(kind, 1 | 2 | 5 | 6).then(|| alt(bits(p, 30, 1, 31, 4))).flatten());
    // The auxiliary altitude is the other kind; the map wants the barometric one.
    a.altitude_ft = if geometric { secondary.or(primary) } else { primary };
    match bits(p, 13, 1, 13, 2) {
        state @ (0 | 1) => {
            let scale = if state == 1 { 4 } else { 1 };
            let signed = |neg: bool, raw: u32| (raw != 0).then(|| scale * if neg { -1 } else { 1 } * (raw as i32 - 1));
            let ns = signed(bit(p, 13, 4), bits(p, 13, 5, 14, 6));
            let ew = signed(bit(p, 14, 7), bits(p, 14, 8, 16, 1));
            if let (Some(n), Some(e)) = (ns, ew) {
                a.speed_kt = Some(round((n as f64).hypot(e as f64), 1));
                a.track_deg = Some(round((e as f64).atan2(n as f64).to_degrees().rem_euclid(360.0), 1));
            }
            let vv = bits(p, 16, 4, 17, 4);
            if vv != 0 {
                a.vrate_fpm = Some(if bit(p, 16, 3) { -1 } else { 1 } * (vv as i32 - 1) * 64);
            }
        }
        2 => {
            a.on_ground = true;
            let gs = bits(p, 13, 5, 14, 6);
            if gs != 0 {
                a.speed_kt = Some((gs - 1) as f64);
            }
            let angle = round(bits(p, 15, 1, 16, 1) as f64 * 360.0 / 512.0, 1);
            match bits(p, 14, 7, 14, 8) {
                1 => a.track_deg = Some(angle),
                2 | 3 => a.heading_deg = Some(angle),
                _ => {}
            }
        }
        _ => {}
    }
    // Mode status: callsign or squawk, emergency, version and accuracy.
    if matches!(kind, 1 | 3) {
        const BASE40: &[u8; 40] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ *??";
        let (w1, w2, w3) = (bits(p, 18, 1, 19, 8), bits(p, 20, 1, 21, 8), bits(p, 22, 1, 23, 8));
        let chars = [w1 / 40, w1, w2 / 1600, w2 / 40, w2, w3 / 1600, w3 / 40, w3];
        let call: String = chars.iter().map(|&c| BASE40[(c % 40) as usize] as char).collect();
        let call = call.trim_end_matches([' ', '*']);
        if bit(p, 27, 7) {
            a.callsign = (!call.is_empty()).then(|| call.to_string());
        } else if call.len() == 4 && call.bytes().all(|c| (b'0'..=b'7').contains(&c)) {
            a.squawk = call.parse().ok();
        }
        a.emergency = Some(["", "general emergency", "medical", "minimum fuel", "no communications", "unlawful interference", "downed aircraft", "reserved"][bits(p, 24, 1, 24, 3) as usize].into());
        a.adsb_version = Some(bits(p, 24, 4, 24, 6) as u8);
        a.sil = Some(bits(p, 24, 7, 24, 8) as u8);
        a.nac_p = Some(bits(p, 26, 1, 26, 4) as u8);
    }
    // Target state: what the autopilot is set to.
    if let Some(s) = match kind {
        3 | 4 => Some(30),
        6 => Some(25),
        _ => None,
    } {
        let sel = bits(p, s, 2, s + 1, 4);
        if sel != 0 {
            a.sel_alt_ft = Some((sel as i32 - 1) * 32);
        }
        let baro = bits(p, s + 1, 5, s + 2, 5);
        if baro != 0 {
            a.baro_hpa = Some(round(800.0 + (baro - 1) as f64 * 0.8, 1));
        }
        if bit(p, s + 2, 6) {
            let h = round(bits(p, s + 2, 8, s + 3, 7) as f64 * 180.0 / 256.0, 1);
            a.sel_heading_deg = Some(if bit(p, s + 2, 7) { (360.0 - h) % 360.0 } else { h });
        }
    }
    Some((key, a))
}

pub struct UatPlugin;

impl RxChannelPlugin for UatPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "uat", name: "UAT aircraft (978 MHz)", min_sample_rate: 2_000_000.0 }
    }

    fn create(&self, _settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        if input_rate < 2_000_000.0 {
            return Err(Error::InvalidArgument("UAT needs at least 2 MS/s".into()));
        }
        Ok(Box::new(Uat::new(input_rate)))
    }
}

struct Track {
    a: Aircraft,
    last_s: f64,
    dirty: bool,
}

pub struct Uat {
    /// Input samples per resampled one (2 per bit).
    step: f64,
    pos: f64,
    prev: Complex32,
    buf: Vec<Complex32>,
    dphi: Vec<f32>,
    /// Next phase step to look at, and the last 36 bit decisions at even and odd steps.
    k: usize,
    regs: [u64; 2],
    now_s: f64,
    next_report_s: f64,
    tracks: HashMap<u32, Track>,
    good: u32,
    uplinks: u32,
    /// FIS-B texts and graphics already emitted, with when.
    fisb_seen: HashMap<String, f64>,
}

impl Uat {
    fn new(input_rate: f64) -> Self {
        Self { step: input_rate / (SPB as f64 * BIT_RATE), pos: 0.0, prev: Complex32::default(), buf: Vec::new(), dphi: Vec::new(), k: 0, regs: [0; 2], now_s: 0.0, next_report_s: 0.0, tracks: HashMap::new(), good: 0, uplinks: 0, fisb_seen: HashMap::new() }
    }

    /// The `n` bytes after the sync word whose first bit is at phase step `s`.
    fn bytes(&self, s: usize, n: usize) -> Vec<u8> {
        (0..n).map(|i| (0..8).fold(0u8, |b, j| b << 1 | (self.dphi[s + SPB * (8 * i + j)] > 0.0) as u8)).collect()
    }

    fn scan(&mut self, events: &mut Vec<(Aircraft, u32)>, uplinks: &mut Vec<Vec<u8>>) {
        self.dphi.clear();
        self.dphi.extend(self.buf.windows(2).map(|w| (w[1] * w[0].conj()).arg()));
        let mask = (1u64 << SYNC_BITS) - 1;
        let mut k = self.k;
        while k + SPB * (8 * UPLINK_BYTES + 1) < self.dphi.len() {
            let r = &mut self.regs[k % 2];
            *r = (*r << 1 | (self.dphi[k] > 0.0) as u64) & mask;
            let r = *r;
            if (r ^ UPLINK_SYNC).count_ones() <= 4 {
                let best = [k + SPB, k + SPB + 1].into_iter().filter_map(|s| correct_uplink(&self.bytes(s, UPLINK_BYTES)).map(|c| (s, c))).min_by_key(|(_, (_, n))| *n);
                if let Some((s, (data, _))) = best {
                    self.uplinks += 1;
                    uplinks.push(data);
                    k = s + SPB * 8 * UPLINK_BYTES;
                    self.regs = [0; 2];
                    continue;
                }
            }
            if (r ^ SYNC).count_ones() <= 4 {
                // The bits may sit better one sample later: keep the start with fewer corrections.
                let best = [k + SPB, k + SPB + 1].into_iter().filter_map(|s| correct(&self.bytes(s, LONG_BYTES)).map(|c| (s, c))).min_by_key(|(_, (_, n))| *n);
                if let Some((s, (payload, _))) = best {
                    self.good += 1;
                    let parity = if payload.len() == LONG_DATA { 14 } else { 12 };
                    if let Some((key, a)) = decode(&payload) {
                        events.push((a, key));
                    }
                    k = s + SPB * 8 * (payload.len() + parity);
                    self.regs = [0; 2];
                    continue;
                }
            }
            k += 1;
        }
        // Keep what is still to be scanned; an even cut keeps the registers' sample phases.
        let cut = k & !1;
        self.buf.drain(..cut);
        self.k = k - cut;
    }

    fn update(&mut self, a: Aircraft, key: u32, out: &mut ChannelOutput) {
        let now = self.now_s;
        let t = self.tracks.entry(key).or_insert_with(|| Track { a: Aircraft { icao: a.icao.clone(), ..Default::default() }, last_s: now, dirty: true });
        let new = t.a.messages == 0 || (a.callsign.is_some() && a.callsign != t.a.callsign);
        t.last_s = now;
        t.dirty = true;
        t.a.messages += 1;
        let o = &mut t.a;
        macro_rules! keep {
            ($($f:ident),*) => { $( if a.$f.is_some() { o.$f = a.$f.clone(); } )* };
        }
        keep!(callsign, altitude_ft, lat, lon, speed_kt, track_deg, vrate_fpm, squawk, heading_deg, sel_alt_ft, baro_hpa, sel_heading_deg, adsb_version, nac_p, nic, sil);
        o.source = a.source;
        o.on_ground = a.on_ground;
        if let Some(e) = a.emergency {
            o.emergency = (!e.is_empty()).then_some(e);
        }
        if new {
            let p = json!({ "icao": o.icao, "callsign": o.callsign, "altitude_ft": o.altitude_ft, "source": o.source.as_deref().unwrap_or("UAT") });
            out.events.push(PluginEvent { source: 0, kind: "uat".into(), payload: p });
        }
    }

    /// One `fisb` event per text report and one `fisb_graphic` per radar block or shape not
    /// heard in the last ten minutes: the product, its time, the report's fields or the graphic,
    /// and the ground station's position.
    fn fisb(&mut self, uplink: &[u8], out: &mut ChannelOutput) {
        let Some(v) = crate::fisb::decode(uplink) else { return };
        let now = self.now_s;
        self.fisb_seen.retain(|_, t| now - *t < FISB_REPEAT_S);
        for f in v["frames"].as_array().into_iter().flatten() {
            let texts = f["reports"].as_array().into_iter().flatten().map(|r| ("fisb", r.clone()));
            let shapes = f["shapes"].as_array().into_iter().flatten().map(|s| ("fisb_graphic", json!({ "shape": s })));
            let radar = f.get("nexrad").map(|n| ("fisb_graphic", json!({ "nexrad": n })));
            for (kind, mut p) in texts.chain(shapes).chain(radar) {
                let key = format!("{}{}", f["product_id"], p);
                if self.fisb_seen.insert(key, now).is_some() {
                    continue;
                }
                p["product_id"] = f["product_id"].clone();
                p["product"] = f["product"].clone();
                p["time"] = f["time"].clone();
                p["station"] = json!({ "lat": v["lat"], "lon": v["lon"] });
                out.events.push(PluginEvent { source: 0, kind: kind.into(), payload: p });
            }
        }
    }

    fn report(&mut self, out: &mut ChannelOutput) {
        let now = self.now_s;
        let push = |out: &mut ChannelOutput, a: &Aircraft| out.events.push(PluginEvent { source: 0, kind: "aircraft".into(), payload: serde_json::to_value(a).unwrap_or_default() });
        for t in self.tracks.values_mut().filter(|t| t.dirty) {
            t.dirty = false;
            t.a.age_s = now - t.last_s;
            push(out, &t.a);
        }
        self.tracks.retain(|_, t| {
            let stale = now - t.last_s > STALE_S;
            if stale {
                push(out, &Aircraft { gone: true, ..t.a.clone() });
            }
            !stale
        });
        out.events.push(PluginEvent { source: 0, kind: "uat_status".into(), payload: json!({ "messages": self.good, "aircraft": self.tracks.len(), "uplinks": self.uplinks }) });
    }
}

impl RxChannel for Uat {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        if iq.is_empty() {
            return;
        }
        // Linear resampling to 2 samples per bit.
        while self.pos < iq.len() as f64 - 1.0 {
            let i = self.pos.floor() as isize;
            let f = (self.pos - i as f64) as f32;
            let a = if i < 0 { self.prev } else { iq[i as usize] };
            self.buf.push(a + (iq[(i + 1) as usize] - a) * f);
            self.pos += self.step;
        }
        self.pos -= iq.len() as f64;
        self.prev = iq[iq.len() - 1];
        self.now_s += iq.len() as f64 / (self.step * SPB as f64 * BIT_RATE);
        let (mut found, mut uplinks) = (Vec::new(), Vec::new());
        self.scan(&mut found, &mut uplinks);
        for (a, key) in found {
            self.update(a, key, out);
        }
        for u in uplinks {
            self.fisb(&u, out);
        }
        if self.now_s >= self.next_report_s {
            self.next_report_s = self.now_s + REPORT_S;
            self.report(out);
        }
    }

    fn settings(&self) -> Value {
        json!({})
    }

    fn set_settings(&mut self, _v: Value) -> Result<()> {
        Ok(())
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// The instantaneous frequency (Hz, ±312.5 kHz) at `rate` of the sync word and a coded frame
    /// ([`encode`], or an uplink from [`encode_uplink`]).
    pub fn frequency(coded: &[u8], rate: f64) -> Vec<f32> {
        let word = if coded.len() == UPLINK_BYTES { UPLINK_SYNC } else { SYNC };
        let sync = (0..SYNC_BITS).rev().map(|i| word >> i & 1 == 1);
        let bits: Vec<bool> = sync.chain(coded.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 == 1))).collect();
        let n = (bits.len() as f64 * rate / BIT_RATE) as usize;
        (0..n).map(|i| if bits[(i as f64 * BIT_RATE / rate) as usize] { 312_500.0 } else { -312_500.0 }).collect()
    }

    fn put(p: &mut [u8], at: usize, len: usize, v: u32) {
        for i in 0..len {
            let b = at + i;
            p[b / 8] |= ((v >> (len - 1 - i) & 1) as u8) << (7 - b % 8);
        }
    }

    /// A long frame (payload type 1) from an airborne aircraft with an ICAO address: position,
    /// barometric altitude, velocity and callsign.
    pub fn airborne(icao: u32, call: &str, lat: f64, lon: f64, alt_ft: i32, north_kt: i32, east_kt: i32) -> Vec<u8> {
        let mut p = vec![0u8; LONG_DATA];
        put(&mut p, 0, 5, 1);
        put(&mut p, 8, 24, icao);
        put(&mut p, 32, 23, ((lat.rem_euclid(360.0)) * 16_777_216.0 / 360.0).round() as u32 & 0x7F_FFFF);
        put(&mut p, 55, 24, ((lon.rem_euclid(360.0)) * 16_777_216.0 / 360.0).round() as u32 & 0xFF_FFFF);
        put(&mut p, 80, 12, ((alt_ft / 25) + 41) as u32);
        put(&mut p, 92, 4, 8); // NIC
        let vel = |neg: bool, v: i32| ((neg as u32) << 10) | (v.unsigned_abs() + 1);
        put(&mut p, 99, 11, vel(north_kt < 0, north_kt));
        put(&mut p, 110, 11, vel(east_kt < 0, east_kt));
        const BASE40: &[u8; 40] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ *??";
        let c: Vec<u32> = format!("{call:<8}").bytes().take(8).map(|ch| BASE40.iter().position(|&x| x == ch).unwrap_or(36) as u32).collect();
        put(&mut p, 136, 16, c[0] * 40 + c[1]);
        put(&mut p, 152, 16, c[2] * 1600 + c[3] * 40 + c[4]);
        put(&mut p, 168, 16, c[5] * 1600 + c[6] * 40 + c[7]);
        put(&mut p, 214, 1, 1); // CSID: a callsign
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// Frames from dump978's `sample-data.txt.gz` (BSD-2-Clause), with the parity bytes worked out
    /// by the Reed-Solomon library dump978 uses (Phil Karn's) and the field values its `uat2text`
    /// prints for them.
    const TISB_LONG: &str = "0aa952b5358bd752400005a8139213004f039f0264e6c404c89742000006100000006e1c19aa3bf2f7cba466884f451b";
    const BASIC: &str = "00a66ef135445d525a0c05191190212048006cb82bc4d53a5b2bb0a8ec6e";
    const SQUAWK_LONG: &str = "08a66ef1353ae55263ac04f9117c2ba03f0c830cf5ed2d0bbaa4c0a0000590000000de1ec12f729c03b253347cf72276";

    #[test]
    fn parity_matches_the_reference_codewords() {
        for cw in [TISB_LONG, BASIC, SQUAWK_LONG] {
            let cw = hex(cw);
            let data = if cw.len() == LONG_BYTES { LONG_DATA } else { SHORT_DATA };
            assert_eq!(encode(&cw[..data]), cw);
        }
    }

    #[test]
    fn corrects_long_and_basic_frames() {
        let mut raw = hex(TISB_LONG);
        for i in [0, 9, 20, 30, 40, 47, 3] {
            raw[i] ^= 0xA5;
        }
        let (p, n) = correct(&raw).unwrap();
        assert_eq!((p, n), (hex(TISB_LONG)[..LONG_DATA].to_vec(), 7));
        // A basic frame arrives with 18 bytes of whatever follows it.
        let mut raw = hex(BASIC);
        raw.extend([0x55; 18]);
        raw[5] ^= 1;
        assert_eq!(correct(&raw).unwrap(), (hex(BASIC)[..SHORT_DATA].to_vec(), 1));
        // Eight bad bytes are more than either code can repair.
        let mut raw = hex(TISB_LONG);
        for i in 0..8 {
            raw[i * 5] ^= 0xFF;
        }
        assert!(correct(&raw).is_none());
    }

    #[test]
    fn fields_match_the_reference_decoder() {
        let (key, a) = decode(&hex(TISB_LONG)[..LONG_DATA]).unwrap();
        assert_eq!((key, a.icao.as_str(), a.callsign.as_deref(), a.source.as_deref()), (0xA952B5, "A952B5", Some("N70FC"), Some("TIS-B")));
        assert!((a.lat.unwrap() - 37.6497).abs() < 1e-4 && (a.lon.unwrap() + 122.1680).abs() < 1e-4);
        assert_eq!((a.altitude_ft, a.vrate_fpm), (Some(1225), Some(192)));
        // uat2text prints speed and track cut to whole numbers: 229.99 kt as 229.
        assert!((a.speed_kt.unwrap() - 229.99).abs() < 0.05);
        assert_eq!((a.track_deg.map(f64::floor), a.nac_p, a.adsb_version), (Some(189.0), Some(9), Some(1)));
        let (_, a) = decode(&hex(SQUAWK_LONG)[..LONG_DATA]).unwrap();
        assert_eq!((a.squawk, a.callsign, a.altitude_ft, a.nic), (Some(322), None, Some(950), Some(9)));
        let (_, a) = decode(&hex(BASIC)[..SHORT_DATA]).unwrap();
        assert_eq!((a.altitude_ft, a.speed_kt.map(f64::floor), a.track_deg.map(f64::floor)), (Some(1000), Some(118.0), Some(146.0)));
        assert!((a.lat.unwrap() - 37.4534).abs() < 1e-4 && (a.lon.unwrap() + 122.0964).abs() < 1e-4);
    }

    /// The coded frames as CPFSK IQ at `rate` with mild noise, 300 µs apart.
    fn air(coded: &[Vec<u8>], rate: f64, offset_hz: f64) -> Vec<Complex32> {
        let mut freq: Vec<f32> = vec![0.0; (rate * 1e-4) as usize];
        for f in coded {
            freq.extend(synth::frequency(f, rate));
            freq.extend(vec![0.0; (rate * 3e-4) as usize]);
        }
        let (mut ph, mut x) = (0f64, 99u32);
        freq.iter()
            .map(|&f| {
                ph += std::f64::consts::TAU * (f as f64 + offset_hz) / rate;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let n = (x as f32 / u32::MAX as f32 - 0.5) * 0.1;
                Complex32::from_polar(0.5, ph as f32) + Complex32::new(n, -n)
            })
            .collect()
    }

    fn run(iq: &[Complex32], rate: f64) -> Vec<Value> {
        let mut ch = UatPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(10_000) {
            ch.process(c, &mut out);
        }
        ch.process(&vec![Complex32::default(); (rate * 0.3) as usize], &mut out);
        out.events.into_iter().filter(|e| e.kind == "aircraft").map(|e| e.payload).collect()
    }

    #[test]
    fn demodulates_at_common_rates() {
        let frames = [encode(&synth::airborne(0xA1B2C3, "UAL123", 40.5, -105.25, 9_000, 120, -50)), hex(BASIC)];
        for rate in [2_083_334.0, 2_400_000.0, 4_000_000.0] {
            let ev = run(&air(&frames, rate, 20_000.0), rate);
            let ual = ev.iter().find(|a| a["icao"] == "A1B2C3").unwrap_or_else(|| panic!("{rate}: {ev:?}"));
            assert_eq!((ual["callsign"].as_str(), ual["altitude_ft"].as_i64()), (Some("UAL123"), Some(9_000)), "{rate}");
            assert!((ual["lat"].as_f64().unwrap() - 40.5).abs() < 1e-4 && (ual["lon"].as_f64().unwrap() + 105.25).abs() < 1e-4);
            assert_eq!(ual["speed_kt"].as_f64().map(f64::round), Some(130.0));
            assert!(ev.iter().any(|a| a["icao"] == "A66EF1" && a["altitude_ft"] == 1000), "{rate}: {ev:?}");
        }
    }

    #[test]
    fn a_frame_broken_beyond_repair_gives_nothing() {
        let rate = 2_400_000.0;
        let mut frame = encode(&synth::airborne(0x123456, "BAD1", 40.0, -100.0, 5_000, 0, 0));
        for i in 0..10 {
            frame[i * 4] ^= 0xFF;
        }
        assert_eq!(run(&air(&[frame], rate, 0.0), rate), Vec::<Value>::new());
    }

    #[test]
    fn uplink_fisb_text_once_and_a_broken_uplink() {
        let rate = 2_400_000.0;
        let data = crate::fisb::synth::uplink(39.86, -104.67, &["METAR KDEN 121853Z 36005KT 10SM CLR 02/M08 A3012"], 18, 56);
        let mut coded = encode_uplink(&data);
        // Eight bad bytes in every block, within the ten each block's code repairs.
        for i in (0..48).map(|i| i * 7) {
            coded[i] ^= 0x3C;
        }
        let fisb = |frames: &[Vec<u8>]| {
            let mut ch = UatPlugin.create(Value::Null, rate).unwrap();
            let mut out = ChannelOutput::default();
            for c in air(frames, rate, -15_000.0).chunks(10_000) {
                ch.process(c, &mut out);
            }
            ch.process(&vec![Complex32::default(); (rate * 0.3) as usize], &mut out);
            let n = out.events.iter().rev().find(|e| e.kind == "uat_status").map_or(0, |e| e.payload["uplinks"].as_u64().unwrap());
            (out.events.into_iter().filter(|e| e.kind == "fisb").map(|e| e.payload).collect::<Vec<_>>(), n)
        };
        // Sent twice: the report is shown once.
        let (ev, n) = fisb(&[coded.clone(), coded.clone()]);
        assert_eq!((ev.len(), n), (1, 2), "{ev:?}");
        assert_eq!((ev[0]["type"].as_str(), ev[0]["location"].as_str(), ev[0]["product_id"].as_u64()), (Some("METAR"), Some("KDEN"), Some(413)));
        assert!((ev[0]["station"]["lat"].as_f64().unwrap() - 39.86).abs() < 1e-3);
        // 11 bad bytes in one block: more than its 10 it can repair.
        for i in 0..11 {
            coded[i * 6 * 7 + 1] ^= 0xFF;
        }
        assert_eq!(fisb(&[coded]), (vec![], 0));
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&UatPlugin);
    }
}
