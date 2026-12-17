//! AIS decoder: two VHF channels (A 161.975 MHz, B 162.025 MHz) at ±25 kHz around the channel
//! centre (place it on 162.000 MHz) → FM discriminator (GMSK BT 0.4, 9600 baud) → NRZI → HDLC
//! (flags, bit stuffing, CRC-16/X.25, bytes LSB first on air) → message bits MSB first.
//! Written from ITU-R M.1371 and the public AIVDM/AIVDO protocol description (field tables).
//! Emits `ais` events: [`Message`], each carrying its `!AIVDM` sentences.

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::audio::{DcBlock, FmDiscriminator};
use sdr_dsp::{Decimator, Fir, Nco};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(AisPlugin);
}

const BAUD: f64 = 9600.0;
/// Channel A/B offsets from the 162.000 MHz centre.
const OFFSETS: [(char, f64); 2] = [('A', -25_000.0), ('B', 25_000.0)];

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Channels {
    #[default]
    #[serde(rename = "both")]
    Both,
    A,
    B,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub channels: Channels,
}

/// One decoded AIS message. Unavailable values are `None` (serialised as null).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Message {
    /// position, base_station, static, aid, other
    pub kind: String,
    pub msg_type: u8,
    pub mmsi: u32,
    /// "A" or "B"
    pub channel: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub sog_kn: Option<f64>,
    pub cog_deg: Option<f64>,
    pub heading_deg: Option<u16>,
    pub nav_status: Option<String>,
    pub name: Option<String>,
    pub callsign: Option<String>,
    pub ship_type: Option<String>,
    pub destination: Option<String>,
    /// "MM-DD HH:MM" UTC, as transmitted (no year).
    pub eta: Option<String>,
    pub length_m: Option<u16>,
    pub width_m: Option<u16>,
    pub imo: Option<u32>,
    /// The message as NMEA 0183 `!AIVDM` sentence(s).
    pub nmea: Vec<String>,
}

struct AisPlugin;

impl RxChannelPlugin for AisPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "ais",
            name: "AIS ships (place on 162.000 MHz)",
            // Both channels sit ±25 kHz from centre, each ±~8 kHz wide.
            min_sample_rate: 96_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Ais {
            settings: s,
            rx: OFFSETS.map(|(name, off)| Demod::new(name, off, input_rate)),
            seq: 0,
        }))
    }
}

/// CRC-16/X.25 (reflected 0x1021, init 0xFFFF, final XOR 0xFFFF), the HDLC frame check.
pub fn crc16(data: &[u8]) -> u16 {
    !sdr_dsp::crc::crc16_lsb(data, 0x8408, 0xFFFF)
}

/// HDLC deframer over NRZI-decoded bits: flags, bit stuffing, CRC. Bytes are assembled LSB first.
#[derive(Default)]
struct Hdlc {
    ones: u32,
    byte: u8,
    nbits: u32,
    frame: Vec<u8>,
    in_frame: bool,
}

impl Hdlc {
    /// Returns a frame (without CRC) when a closing flag ends one whose CRC checks.
    fn push(&mut self, bit: bool) -> Option<Vec<u8>> {
        if bit {
            self.ones += 1;
            if self.ones > 6 {
                self.in_frame = false;
            } else {
                self.push_bit(true);
            }
            return None;
        }
        let ones = std::mem::take(&mut self.ones);
        match ones {
            5 => None, // stuffed zero
            6 => {
                // Flag: its 0 and six 1s were pushed as 7 bits of a new byte.
                let f = std::mem::take(&mut self.frame);
                let n = f.len();
                let out = (self.in_frame
                    && self.nbits == 7
                    && n >= 14
                    && crc16(&f[..n - 2]) == u16::from_le_bytes([f[n - 2], f[n - 1]]))
                .then(|| f[..n - 2].to_vec());
                self.in_frame = true;
                self.byte = 0;
                self.nbits = 0;
                out
            }
            _ => {
                self.push_bit(false);
                None
            }
        }
    }

    fn push_bit(&mut self, bit: bool) {
        if !self.in_frame {
            return;
        }
        self.byte = (self.byte >> 1) | if bit { 0x80 } else { 0 };
        self.nbits += 1;
        if self.nbits == 8 {
            self.frame.push(self.byte);
            self.nbits = 0;
            // Five slots is the longest AIS transmission (~1050 bits).
            if self.frame.len() > 160 {
                self.in_frame = false;
            }
        }
    }
}

/// One AIS channel: mix to DC, filter, FM-demodulate, recover the clock, slice, NRZI, HDLC.
struct Demod {
    name: char,
    nco: Nco,
    dec: Decimator,
    fir: Fir,
    fm: FmDiscriminator,
    dc: DcBlock,
    phase: f64,
    step: f64,
    last: f32,
    last_level: bool,
    hdlc: Hdlc,
    iq: Vec<Complex32>,
    dec_out: Vec<Complex32>,
    disc: Vec<f32>,
}

impl Demod {
    fn new(name: char, offset: f64, input_rate: f64) -> Self {
        // ~48 kS/s = 5 samples per bit.
        let factor = ((input_rate / 48_000.0).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        Self {
            name,
            nco: Nco::new(offset, input_rate),
            dec: Decimator::new(factor),
            // GMSK at 9600 baud, h = 0.5: ±2.4 kHz deviation, ~±7.5 kHz occupied.
            fir: Fir::lowpass(31, 7_500.0 / rate),
            fm: FmDiscriminator::new(rate, 2_400.0),
            // Removes tuning offset; slow enough not to sag over the 6-bit runs HDLC allows.
            dc: DcBlock::new(rate, 30.0),
            phase: 0.0,
            step: BAUD / rate,
            last: 0.0,
            last_level: false,
            hdlc: Hdlc::default(),
            iq: Vec::new(),
            dec_out: Vec::new(),
            disc: Vec::new(),
        }
    }

    fn process(&mut self, input: &[Complex32]) -> Vec<Vec<u8>> {
        self.iq.clear();
        self.iq.extend_from_slice(input);
        self.nco.mix(&mut self.iq);
        self.dec_out.clear();
        self.dec.process(&self.iq, &mut self.dec_out);
        self.fir.process(&mut self.dec_out);
        self.disc.clear();
        self.fm.process(&self.dec_out, &mut self.disc);
        self.dc.process(&mut self.disc);
        let mut frames = Vec::new();
        for &d in &self.disc {
            // A zero crossing is a bit boundary: pull the clock so the next sample is mid-bit.
            if (d > 0.0) != (self.last > 0.0) {
                self.phase += (0.5 - self.phase) * 0.3;
            }
            self.last = d;
            self.phase += self.step;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
                let level = d > 0.0;
                // NRZI: no change = 1, change = 0.
                let bit = level == self.last_level;
                self.last_level = level;
                frames.extend(self.hdlc.push(bit));
            }
        }
        frames
    }
}

/// Frame bytes → message bits, MSB first within each byte.
pub fn frame_bits(bytes: &[u8]) -> Vec<bool> {
    bytes
        .iter()
        .flat_map(|b| (0..8).rev().map(move |i| (b >> i) & 1 == 1))
        .collect()
}

struct Bits<'a>(&'a [bool]);

impl Bits<'_> {
    fn u(&self, start: usize, len: usize) -> u32 {
        (start..start + len).fold(0, |a, i| {
            (a << 1) | self.0.get(i).copied().unwrap_or(false) as u32
        })
    }

    fn i(&self, start: usize, len: usize) -> i32 {
        let v = self.u(start, len) as i32;
        if (v >> (len - 1)) & 1 == 1 {
            v - (1 << len)
        } else {
            v
        }
    }

    /// Six-bit text: 0–31 → '@'..'_', 32–63 → ' '..'?'; trailing '@' and spaces are padding.
    fn text(&self, start: usize, len: usize) -> Option<String> {
        let s: String = (start..start + len)
            .step_by(6)
            .map(|i| {
                let v = self.u(i, 6) as u8;
                (if v < 32 { v + 64 } else { v }) as char
            })
            .collect();
        let s = s.trim_end_matches(['@', ' ']).trim();
        (!s.is_empty()).then(|| s.to_string())
    }

    /// Longitude/latitude in `scale` units per degree; 181 / 91 mean unavailable.
    fn lat_lon(
        &self,
        lon_at: usize,
        lon_len: usize,
        lat_len: usize,
        scale: f64,
    ) -> [Option<f64>; 2] {
        let lon = self.i(lon_at, lon_len) as f64 / scale;
        let lat = self.i(lon_at + lon_len, lat_len) as f64 / scale;
        [
            (lat.abs() <= 90.0).then_some(lat),
            (lon.abs() <= 180.0).then_some(lon),
        ]
    }

    /// Bow+stern and port+starboard from four dimension fields starting at `at`.
    fn dims(&self, at: usize) -> [Option<u16>; 2] {
        let l = (self.u(at, 9) + self.u(at + 9, 9)) as u16;
        let w = (self.u(at + 18, 6) + self.u(at + 24, 6)) as u16;
        [(l > 0).then_some(l), (w > 0).then_some(w)]
    }
}

/// Decodes message bits (MSB first). Unknown types, and known types that are too short, give kind "other".
pub fn decode(bits: &[bool]) -> Message {
    let b = Bits(bits);
    let msg_type = b.u(0, 6) as u8;
    let mut m = Message {
        kind: "other".into(),
        msg_type,
        mmsi: b.u(8, 30),
        ..Default::default()
    };
    let n = bits.len();
    // Shortest acceptable length per type; type 5 is often a few bits short in the wild.
    let min = match msg_type {
        1..=4 | 18 => 168,
        5 => 420,
        19 => 312,
        21 => 272,
        24 => 160,
        27 => 96,
        _ => usize::MAX,
    };
    if n < min {
        return m;
    }
    let sog = |v: u32| (v < 1023).then(|| v as f64 / 10.0);
    let cog = |v: u32| (v < 3600).then(|| v as f64 / 10.0);
    let heading = |v: u32| (v < 360).then_some(v as u16);
    match msg_type {
        1..=3 => {
            m.kind = "position".into();
            m.nav_status = nav_status(b.u(38, 4));
            m.sog_kn = sog(b.u(50, 10));
            [m.lat, m.lon] = b.lat_lon(61, 28, 27, 600_000.0);
            m.cog_deg = cog(b.u(116, 12));
            m.heading_deg = heading(b.u(128, 9));
        }
        4 => {
            m.kind = "base_station".into();
            [m.lat, m.lon] = b.lat_lon(79, 28, 27, 600_000.0);
        }
        5 => {
            m.kind = "static".into();
            m.imo = Some(b.u(40, 30)).filter(|&v| v != 0);
            m.callsign = b.text(70, 42);
            m.name = b.text(112, 120);
            m.ship_type = ship_type(b.u(232, 8));
            [m.length_m, m.width_m] = b.dims(240);
            let (mo, d, h, mi) = (b.u(274, 4), b.u(278, 5), b.u(283, 5), b.u(288, 6));
            m.eta = (mo != 0 && d != 0).then(|| {
                let t = if h < 24 && mi < 60 {
                    format!(" {h:02}:{mi:02}")
                } else {
                    String::new()
                };
                format!("{mo:02}-{d:02}{t}")
            });
            m.destination = b.text(302, 120.min(n - 302) / 6 * 6);
        }
        18 | 19 => {
            m.kind = "position".into();
            m.sog_kn = sog(b.u(46, 10));
            [m.lat, m.lon] = b.lat_lon(57, 28, 27, 600_000.0);
            m.cog_deg = cog(b.u(112, 12));
            m.heading_deg = heading(b.u(124, 9));
            if msg_type == 19 {
                m.name = b.text(143, 120);
                m.ship_type = ship_type(b.u(263, 8));
                [m.length_m, m.width_m] = b.dims(271);
            }
        }
        21 => {
            m.kind = "aid".into();
            m.name = b.text(43, 120);
            [m.lat, m.lon] = b.lat_lon(164, 28, 27, 600_000.0);
            [m.length_m, m.width_m] = b.dims(219);
        }
        24 => {
            m.kind = "static".into();
            if b.u(38, 2) == 0 {
                m.name = b.text(40, 120);
            } else {
                m.ship_type = ship_type(b.u(40, 8));
                m.callsign = b.text(90, 42);
                // Auxiliary craft (98XXXYYYY) carry the mother ship's MMSI here instead of dimensions.
                if m.mmsi / 10_000_000 != 98 {
                    [m.length_m, m.width_m] = b.dims(132);
                }
            }
        }
        27 => {
            m.kind = "position".into();
            m.nav_status = nav_status(b.u(40, 4));
            [m.lat, m.lon] = b.lat_lon(44, 18, 17, 600.0);
            m.sog_kn = Some(b.u(79, 6)).filter(|&v| v < 63).map(f64::from);
            m.cog_deg = Some(b.u(85, 9)).filter(|&v| v < 360).map(f64::from);
        }
        _ => {}
    }
    m
}

fn nav_status(v: u32) -> Option<String> {
    Some(
        match v {
            0 => "Under way using engine",
            1 => "At anchor",
            2 => "Not under command",
            3 => "Restricted manoeuverability",
            4 => "Constrained by her draught",
            5 => "Moored",
            6 => "Aground",
            7 => "Engaged in fishing",
            8 => "Under way sailing",
            11 => "Towing astern",
            12 => "Pushing ahead or towing alongside",
            14 => "AIS-SART active",
            _ => return None,
        }
        .into(),
    )
}

fn ship_type(v: u32) -> Option<String> {
    let special = match v {
        30 => "Fishing",
        31 | 32 => "Towing",
        33 => "Dredging or underwater ops",
        34 => "Diving ops",
        35 => "Military ops",
        36 => "Sailing",
        37 => "Pleasure craft",
        50 => "Pilot vessel",
        51 => "Search and rescue vessel",
        52 => "Tug",
        53 => "Port tender",
        54 => "Anti-pollution equipment",
        55 => "Law enforcement",
        58 => "Medical transport",
        59 => "Noncombatant ship",
        _ => "",
    };
    let s = if !special.is_empty() {
        special
    } else {
        match v / 10 {
            2 => "Wing in ground",
            4 => "High speed craft",
            6 => "Passenger",
            7 => "Cargo",
            8 => "Tanker",
            9 => "Other",
            _ => return None,
        }
    };
    Some(s.into())
}

/// Message bits → `!AIVDM` sentence(s), at most 60 payload characters each (NMEA 0183's 82-char limit).
/// `seq` (0–9) is the sequential message id used for multi-sentence messages.
pub fn to_nmea(bits: &[bool], channel: char, seq: u8) -> Vec<String> {
    let fill = (6 - bits.len() % 6) % 6;
    let payload: Vec<u8> = bits
        .chunks(6)
        .map(|c| {
            let v = (0..6).fold(0u8, |a, i| {
                (a << 1) | c.get(i).copied().unwrap_or(false) as u8
            });
            if v < 40 { v + 48 } else { v + 56 }
        })
        .collect();
    let parts: Vec<&[u8]> = payload.chunks(60).collect();
    let total = parts.len();
    let id = if total > 1 {
        seq.to_string()
    } else {
        String::new()
    };
    parts
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let f = if i + 1 == total { fill } else { 0 };
            let body = format!(
                "AIVDM,{total},{},{id},{channel},{},{f}",
                i + 1,
                String::from_utf8_lossy(p)
            );
            format!("!{body}*{:02X}", nmea_checksum(&body))
        })
        .collect()
}

fn nmea_checksum(body: &str) -> u8 {
    body.bytes().fold(0, |a, c| a ^ c)
}

/// Parses complete `!AIVDM`/`!AIVDO` sentence(s) of one message back into message bits and the
/// channel code. Checks every checksum and the fragment numbering.
pub fn parse_nmea(sentences: &[&str]) -> Option<(Vec<bool>, char)> {
    let mut bits = Vec::new();
    let mut channel = ' ';
    for (i, s) in sentences.iter().enumerate() {
        let (body, sum) = s.trim().strip_prefix('!')?.split_once('*')?;
        if u8::from_str_radix(sum.get(..2)?, 16).ok()? != nmea_checksum(body) {
            return None;
        }
        let f: Vec<&str> = body.split(',').collect();
        if f.len() != 7 || f[1].parse::<usize>().ok()? != sentences.len() {
            return None;
        }
        if f[2].parse::<usize>().ok()? != i + 1 {
            return None;
        }
        channel = f[4].chars().next().unwrap_or(' ');
        for c in f[5].bytes() {
            let v = c.checked_sub(48)?;
            let v = if v > 40 { v - 8 } else { v };
            if v > 63 {
                return None;
            }
            bits.extend((0..6).rev().map(|k| (v >> k) & 1 == 1));
        }
        if i + 1 == sentences.len() {
            let fill: usize = f[6].parse().ok()?;
            bits.truncate(bits.len().checked_sub(fill)?);
        }
    }
    Some((bits, channel))
}

struct Ais {
    settings: Settings,
    rx: [Demod; 2],
    seq: u8,
}

impl RxChannel for Ais {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let want = self.settings.channels;
        for rx in &mut self.rx {
            let on = match want {
                Channels::Both => true,
                Channels::A => rx.name == 'A',
                Channels::B => rx.name == 'B',
            };
            if !on {
                continue;
            }
            for f in rx.process(iq) {
                let bits = frame_bits(&f);
                let mut m = decode(&bits);
                m.channel = rx.name.to_string();
                m.nmea = to_nmea(&bits, rx.name, self.seq);
                if m.nmea.len() > 1 {
                    self.seq = (self.seq + 1) % 10;
                }
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "ais".into(),
                    payload: serde_json::to_value(&m).unwrap_or_default(),
                });
            }
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        self.settings =
            serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        Ok(())
    }
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use std::f64::consts::{PI, TAU};

    pub fn put(bits: &mut Vec<bool>, v: i64, len: usize) {
        bits.extend((0..len).rev().map(|i| (v >> i) & 1 == 1));
    }

    pub fn put_text(bits: &mut Vec<bool>, s: &str, chars: usize) {
        for i in 0..chars {
            let c = s.as_bytes().get(i).copied().unwrap_or(b'@');
            put(bits, (if c >= 64 { c - 64 } else { c }) as i64, 6);
        }
    }

    /// Type 1 position report, under way using engine.
    pub fn position(
        mmsi: u32,
        lat: f64,
        lon: f64,
        sog_kn: f64,
        cog_deg: f64,
        heading: u16,
    ) -> Vec<bool> {
        let mut b = Vec::new();
        put(&mut b, 1, 6);
        put(&mut b, 0, 2);
        put(&mut b, mmsi as i64, 30);
        put(&mut b, 0, 4);
        put(&mut b, -128, 8);
        put(&mut b, (sog_kn * 10.0).round() as i64, 10);
        put(&mut b, 0, 1);
        put(&mut b, (lon * 600_000.0).round() as i64, 28);
        put(&mut b, (lat * 600_000.0).round() as i64, 27);
        put(&mut b, (cog_deg * 10.0).round() as i64, 12);
        put(&mut b, heading as i64, 9);
        put(&mut b, 30, 6);
        put(&mut b, 0, 168 - 143);
        b
    }

    /// Type 5 static and voyage data. `dims`: metres to bow, stern, port, starboard;
    /// `eta`: month, day, hour, minute; `draught_dm` in 0.1 m.
    #[allow(clippy::too_many_arguments)]
    pub fn static_voyage(
        mmsi: u32,
        imo: u32,
        callsign: &str,
        name: &str,
        ship_type: u8,
        dims: [u16; 4],
        eta: [u8; 4],
        draught_dm: u8,
        dest: &str,
    ) -> Vec<bool> {
        let mut b = Vec::new();
        put(&mut b, 5, 6);
        put(&mut b, 0, 2);
        put(&mut b, mmsi as i64, 30);
        put(&mut b, 0, 2);
        put(&mut b, imo as i64, 30);
        put_text(&mut b, callsign, 7);
        put_text(&mut b, name, 20);
        put(&mut b, ship_type as i64, 8);
        for (v, n) in dims.into_iter().zip([9, 9, 6, 6]) {
            put(&mut b, v as i64, n);
        }
        put(&mut b, 1, 4);
        for (v, n) in eta.into_iter().zip([4, 5, 5, 6]) {
            put(&mut b, v as i64, n);
        }
        put(&mut b, draught_dm as i64, 8);
        put_text(&mut b, dest, 20);
        put(&mut b, 0, 2);
        b
    }

    /// Message bits → bytes + CRC → training, flags, LSB-first stuffed bits → NRZI levels.
    pub fn on_air_levels(msg: &[bool]) -> Vec<bool> {
        let mut bytes: Vec<u8> = msg
            .chunks(8)
            .map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | b as u8))
            .collect();
        let c = crc16(&bytes);
        bytes.extend(c.to_le_bytes());
        let mut bits: Vec<bool> = (0..24).map(|i| i % 2 == 1).collect();
        let flag = |bits: &mut Vec<bool>| (0..8).for_each(|i| bits.push((0x7Eu8 >> i) & 1 == 1));
        flag(&mut bits);
        let mut ones = 0;
        for b in bytes {
            for i in 0..8 {
                let bit = (b >> i) & 1 == 1;
                bits.push(bit);
                ones = if bit { ones + 1 } else { 0 };
                if ones == 5 {
                    bits.push(false);
                    ones = 0;
                }
            }
        }
        flag(&mut bits);
        bits.extend([false; 8]);
        let mut level = false;
        bits.into_iter()
            .map(|b| {
                if !b {
                    level = !level;
                }
                level
            })
            .collect()
    }

    /// GMSK BT 0.4, h = 0.5: instantaneous frequency (Hz, ±2400) at `rate`.
    pub fn gmsk_freq(levels: &[bool], rate: f64) -> Vec<f64> {
        let sps = rate / BAUD;
        let sigma = (2f64.ln()).sqrt() / (TAU * 0.4) * sps;
        let half = (2.0 * sps).ceil() as i64;
        let g: Vec<f64> = (-half..=half)
            .map(|k| (-(k as f64).powi(2) / (2.0 * sigma * sigma)).exp())
            .collect();
        let gsum: f64 = g.iter().sum();
        let n = (levels.len() as f64 * sps) as usize;
        let nrz: Vec<f64> = (0..n)
            .map(|i| {
                if levels[(i as f64 / sps) as usize] {
                    1.0
                } else {
                    -1.0
                }
            })
            .collect();
        (0..n)
            .map(|i| {
                let f: f64 = g
                    .iter()
                    .enumerate()
                    .map(|(k, gk)| {
                        gk * nrz
                            .get((i as i64 + k as i64 - half).max(0) as usize)
                            .copied()
                            .unwrap_or(-1.0)
                    })
                    .sum::<f64>()
                    / gsum;
                // h = 0.5: ±π/2 per bit.
                f * BAUD / 4.0
            })
            .collect()
    }

    /// GMSK complex baseband at `rate`, shifted by `offset` Hz.
    pub fn gmsk(levels: &[bool], rate: f64, offset: f64) -> Vec<Complex32> {
        let mut ph = 0f64;
        gmsk_freq(levels, rate)
            .into_iter()
            .map(|f| {
                ph += PI / 2.0 * (f * 4.0 / BAUD) / (rate / BAUD) + TAU * offset / rate;
                Complex32::from_polar(1.0, ph as f32)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    fn type1() -> Vec<bool> {
        position(219_000_123, -55.7, 12.5, 12.3, 234.5, 233)
    }

    fn type5() -> Vec<bool> {
        static_voyage(
            219_000_123,
            9_876_543,
            "OZAB1",
            "TEST VESSEL",
            70,
            [100, 20, 8, 7],
            [12, 24, 15, 30],
            75,
            "AARHUS",
        )
    }

    // Worked examples from the AIVDM/AIVDO protocol description.
    const TYPE1: &str = "!AIVDM,1,1,,B,177KQJ5000G?tO`K>RA1wUbN0TKH,0*5C";
    const TYPE5: [&str; 2] = [
        "!AIVDM,2,1,3,B,55P5TL01VIaAL@7WKO@mBplU@<PDhh000000001S;AJ::4A80?4i@E53,0*3E",
        "!AIVDM,2,2,3,B,1@0000000000000,2*55",
    ];

    #[test]
    fn crc_known_value() {
        // CRC-16/X.25 check value for "123456789".
        assert_eq!(crc16(b"123456789"), 0x906E);
    }

    #[test]
    fn decodes_documented_sentences() {
        let (bits, ch) = parse_nmea(&[TYPE1]).unwrap();
        assert_eq!((bits.len(), ch), (168, 'B'));
        let m = decode(&bits);
        assert_eq!(
            (m.msg_type, m.mmsi, m.kind.as_str()),
            (1, 477553000, "position")
        );
        assert_eq!(m.nav_status.as_deref(), Some("Moored"));
        assert_eq!(
            (m.sog_kn, m.cog_deg, m.heading_deg),
            (Some(0.0), Some(51.0), Some(181))
        );
        assert!((m.lat.unwrap() - 47.582833).abs() < 1e-5, "{:?}", m.lat);
        assert!((m.lon.unwrap() + 122.345833).abs() < 1e-5, "{:?}", m.lon);

        let (bits, _) = parse_nmea(&TYPE5).unwrap();
        assert_eq!(bits.len(), 424);
        let m = decode(&bits);
        assert_eq!((m.msg_type, m.mmsi, m.imo), (5, 369190000, Some(6710932)));
        assert_eq!(m.callsign.as_deref(), Some("WDA9674"));
        assert_eq!(m.name.as_deref(), Some("MT.MITCHELL"));
        assert_eq!(m.ship_type.as_deref(), Some("Other"));
        assert_eq!((m.length_m, m.width_m), (Some(180), Some(20)));
        assert_eq!(m.eta.as_deref(), Some("01-02 08:00"));
        assert_eq!(m.destination.as_deref(), Some("SEATTLE"));

        // A corrupted checksum or payload is rejected.
        assert!(parse_nmea(&[&TYPE1.replace("*5C", "*5D")]).is_none());
        assert!(parse_nmea(&[&TYPE1.replace("177K", "177L")]).is_none());
        assert!(parse_nmea(&TYPE5[..1]).is_none());
    }

    #[test]
    fn nmea_round_trip() {
        let (bits, _) = parse_nmea(&[TYPE1]).unwrap();
        assert_eq!(to_nmea(&bits, 'B', 0), vec![TYPE1]);
        let (bits, _) = parse_nmea(&TYPE5).unwrap();
        // Sentences may be split anywhere; ours split after 60 characters.
        let s = to_nmea(&bits, 'B', 3);
        let refs: Vec<&str> = s.iter().map(String::as_str).collect();
        assert_eq!(parse_nmea(&refs), Some((bits, 'B')));
        let msg5 = type5();
        let s = to_nmea(&msg5, 'A', 7);
        let refs: Vec<&str> = s.iter().map(String::as_str).collect();
        assert_eq!(parse_nmea(&refs), Some((msg5, 'A')));
    }

    fn check(m: &Message, ty: u8) {
        assert_eq!((m.msg_type, m.mmsi), (ty, 219_000_123));
        if ty == 1 {
            assert_eq!(m.nav_status.as_deref(), Some("Under way using engine"));
            assert_eq!(
                (m.sog_kn, m.cog_deg, m.heading_deg),
                (Some(12.3), Some(234.5), Some(233))
            );
            assert!((m.lat.unwrap() + 55.7).abs() < 1e-6 && (m.lon.unwrap() - 12.5).abs() < 1e-6);
        } else {
            assert_eq!(m.name.as_deref(), Some("TEST VESSEL"));
            assert_eq!(m.callsign.as_deref(), Some("OZAB1"));
            assert_eq!(m.ship_type.as_deref(), Some("Cargo"));
            assert_eq!(m.destination.as_deref(), Some("AARHUS"));
            assert_eq!(m.eta.as_deref(), Some("12-24 15:30"));
            assert_eq!(
                (m.length_m, m.width_m, m.imo),
                (Some(120), Some(15), Some(9_876_543))
            );
            assert_eq!(m.lat, None);
        }
    }

    #[test]
    fn decodes_gmsk_on_both_channels() {
        for rate in [96_000.0, 250_000.0] {
            // Channel A sends type 1 then type 5; channel B (100 Hz off-tune) sends type 5 then type 1.
            // Bursts are separated by silence (no carrier), as on air.
            let burst = |msgs: [Vec<bool>; 2], offset: f64| {
                let gap = vec![Complex32::default(); (rate / 100.0) as usize];
                let mut s = gap.clone();
                for m in msgs {
                    s.extend(gmsk(&on_air_levels(&m), rate, offset));
                    s.extend(&gap);
                }
                s
            };
            let sa = burst([type1(), type5()], -25_000.0);
            let sb = burst([type5(), type1()], 25_100.0);
            let mut x = 1u32;
            let mut noise = || {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 - 0.5) * 0.6
            };
            let mut iq: Vec<Complex32> = (0..sa.len().max(sb.len()))
                .map(|i| {
                    let s = sa.get(i).copied().unwrap_or_default()
                        + sb.get(i).copied().unwrap_or_default();
                    s + Complex32::new(noise(), noise())
                })
                .collect();
            let mut ch = AisPlugin.create(Value::Null, rate).unwrap();
            let mut out = ChannelOutput::default();
            for chunk in iq.chunks_mut(3000) {
                ch.process(chunk, &mut out);
            }
            let ms: Vec<Message> = out
                .events
                .iter()
                .map(|e| serde_json::from_value(e.payload.clone()).unwrap())
                .collect();
            let mut got: Vec<(String, u8)> =
                ms.iter().map(|m| (m.channel.clone(), m.msg_type)).collect();
            got.sort();
            let want = [("A", 1), ("A", 5), ("B", 1), ("B", 5)].map(|(c, t)| (c.to_string(), t));
            assert_eq!(got, want, "rate {rate}");
            for m in &ms {
                check(m, m.msg_type);
                let refs: Vec<&str> = m.nmea.iter().map(String::as_str).collect();
                let (bits, c) = parse_nmea(&refs).unwrap();
                assert_eq!(c.to_string(), m.channel);
                assert_eq!(bits, if m.msg_type == 1 { type1() } else { type5() });
            }

            // Channel selection.
            let mut only_b = AisPlugin
                .create(serde_json::json!({"channels": "B"}), rate)
                .unwrap();
            let mut out = ChannelOutput::default();
            for chunk in iq.chunks_mut(3000) {
                only_b.process(chunk, &mut out);
            }
            assert!(
                out.events.len() == 2 && out.events.iter().all(|e| e.payload["channel"] == "B")
            );
        }
    }

    #[test]
    fn unavailable_values_are_null() {
        let mut b = Vec::new();
        put(&mut b, 1, 6);
        put(&mut b, 0, 32);
        put(&mut b, 15, 4);
        put(&mut b, -128, 8);
        put(&mut b, 1023, 10);
        put(&mut b, 0, 1);
        put(&mut b, 0x6791AC0, 28);
        put(&mut b, 0x3412140, 27);
        put(&mut b, 3600, 12);
        put(&mut b, 511, 9);
        put(&mut b, 0, 168 - 137);
        let m = decode(&b);
        let v = serde_json::to_value(&m).unwrap();
        for k in [
            "lat",
            "lon",
            "sog_kn",
            "cog_deg",
            "heading_deg",
            "nav_status",
            "name",
        ] {
            assert!(v[k].is_null(), "{k}: {v}");
        }
        // Unknown types and short messages are "other".
        b[0..6].copy_from_slice(&[false, false, true, false, false, false]); // type 8
        assert_eq!(decode(&b).kind, "other");
        b[0..6].copy_from_slice(&[false, false, false, true, false, true]); // type 5, too short
        assert_eq!(decode(&b).kind, "other");
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&AisPlugin);
    }
}
