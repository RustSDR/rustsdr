//! APRS decoder: FM → AFSK 1200 baud (Bell 202: mark 1200 Hz = 1, space 2200 Hz = 0) → NRZI →
//! HDLC (flags, bit stuffing, CRC-16/X.25) → AX.25 UI frame → APRS packet. A second path hears
//! 9600 baud G3RUH FSK (the shared `sdr_dsp::packet::G3ruhDemod`) on the same channel. Receive only.
//! Written from the public Bell 202, AX.25 2.2 and APRS 1.0.1 specifications and the APRS 1.2
//! addenda (weather, telemetry). Emits `aprs` events: [`Packet`].

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::Decimator;
use sdr_dsp::audio::FmDiscriminator;
/// The audio-domain AFSK demodulator and HDLC deframer, shared with the cubesat receiver and the
/// packet station; usable on its own for sound-card input.
pub use sdr_dsp::packet::AfskDemod as Afsk;
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(AprsPlugin);
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Position {
    pub lat: f64,
    pub lon: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub to: String,
    pub text: String,
    pub id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Packet {
    pub from: String,
    pub to: String,
    pub path: Vec<String>,
    /// The APRS information field as text (lossy for binary bytes).
    pub info: String,
    pub position: Option<Position>,
    /// Symbol table ('/' or '\\' or an overlay) and code, e.g. ('/', '>') = car.
    pub symbol: Option<(char, char)>,
    pub comment: String,
    pub message: Option<Message>,
    pub status: Option<String>,
    /// What kind of packet: position, mic-e, message, status, object, weather, telemetry, other.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weather: Option<Weather>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<Telemetry>,
}

/// A weather report (APRS 1.0.1 ch. 12), converted to metric; fields the station left out are `None`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Weather {
    pub wind_dir_deg: Option<f64>,
    /// Sustained (1 minute) wind speed.
    pub wind_ms: Option<f64>,
    /// Peak gust in the last 5 minutes.
    pub gust_ms: Option<f64>,
    pub temp_c: Option<f64>,
    pub rain_1h_mm: Option<f64>,
    pub rain_24h_mm: Option<f64>,
    pub rain_midnight_mm: Option<f64>,
    pub humidity_pct: Option<f64>,
    pub pressure_hpa: Option<f64>,
    pub luminosity_wm2: Option<f64>,
    /// Snowfall in the last 24 hours.
    pub snow_24h_cm: Option<f64>,
}

/// A telemetry report (APRS 1.0.1 ch. 13): `T#seq,a1,…,a5,bbbbbbbb`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Telemetry {
    pub seq: String,
    /// The analog channels, scaled with the station's EQNS when heard (the raw values otherwise).
    pub analog: Vec<Option<f64>>,
    /// The digital bits as sent, "01101001".
    pub digital: String,
    /// From the station's PARM and UNIT messages when heard: 5 analog then 8 digital channels.
    pub names: Vec<String>,
    pub units: Vec<String>,
    /// Names of the digital channels that are on (bit equal to its BITS sense).
    pub on: Vec<String>,
    /// Project title from BITS.
    pub title: String,
}

struct AprsPlugin;

impl RxChannelPlugin for AprsPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "aprs",
            name: "APRS packet (1200 and 9600 baud)",
            min_sample_rate: 48_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Aprs::new(s, input_rate)))
    }
}

/// CRC-16/X.25 over `data` (reflected 0x1021, init 0xFFFF, final XOR 0xFFFF).
pub fn crc16(data: &[u8]) -> u16 {
    sdr_dsp::packet::crc16_x25(data)
}

/// One 7-byte AX.25 address as text: "OZ1ABC-9", with `*` when the has-been-repeated bit is set.
pub fn callsign(a: &[u8]) -> String {
    let call: String = a[..6]
        .iter()
        .map(|&b| (b >> 1) as char)
        .collect::<String>()
        .trim_end()
        .to_string();
    let ssid = (a[6] >> 1) & 0x0F;
    let digi = if a[6] & 0x80 != 0 { "*" } else { "" };
    if ssid == 0 {
        format!("{call}{digi}")
    } else {
        format!("{call}-{ssid}{digi}")
    }
}

/// Parses an AX.25 UI frame (without CRC) into a packet.
pub fn parse_frame(f: &[u8]) -> Option<Packet> {
    let mut addrs = Vec::new();
    let mut i = 0;
    loop {
        let a = f.get(i..i + 7)?;
        addrs.push(a);
        i += 7;
        if a[6] & 1 != 0 || addrs.len() == 10 {
            break;
        }
    }
    if addrs.len() < 2 || f.get(i) != Some(&0x03) || f.get(i + 1) != Some(&0xF0) {
        return None;
    }
    let info = &f[i + 2..];
    let to_raw: String = addrs[0][..6].iter().map(|&b| (b >> 1) as char).collect();
    let mut p = Packet {
        // The "has been repeated" bit means something else in the first two addresses.
        to: callsign(addrs[0]).trim_end_matches('*').to_string(),
        from: callsign(addrs[1]).trim_end_matches('*').to_string(),
        path: addrs[2..].iter().map(|a| callsign(a)).collect(),
        info: String::from_utf8_lossy(info).into_owned(),
        ..Default::default()
    };
    parse_info(&mut p, info, &to_raw);
    Some(p)
}

/// Parses a TNC2 text packet, `FROM>TO,PATH:info` (LoRa APRS, APRS-IS).
pub fn parse_tnc2(s: &[u8]) -> Option<Packet> {
    let colon = s.iter().position(|&b| b == b':')?;
    let (head, info) = (String::from_utf8_lossy(&s[..colon]), &s[colon + 1..]);
    let (from, rest) = head.split_once('>')?;
    let mut calls = rest.split(',').map(str::to_string);
    let to = calls.next().filter(|t| !t.is_empty() && !from.is_empty())?;
    let mut p = Packet {
        from: from.to_string(),
        path: calls.collect(),
        info: String::from_utf8_lossy(info).into_owned(),
        ..Default::default()
    };
    parse_info(&mut p, info, to.split('-').next().unwrap_or(""));
    p.to = to;
    Some(p)
}

fn parse_info(p: &mut Packet, info: &[u8], dest: &str) {
    let text = String::from_utf8_lossy(info).into_owned();
    let Some(&dti) = info.first() else { return };
    let body = &text[text.char_indices().nth(1).map_or(text.len(), |(i, _)| i)..];
    p.kind = "other".into();
    match dti {
        b'!' | b'=' => position(p, body),
        b'/' | b'@' => position(p, body.get(7..).unwrap_or("")),
        b'`' | b'\'' => mic_e(p, info, dest),
        b':' if body.len() >= 10 && body.as_bytes()[9] == b':' => {
            let to = body[..9].trim().to_string();
            let rest = &body[10..];
            let (text, id) = match rest.rsplit_once('{') {
                Some((t, id)) => (t.to_string(), Some(id.to_string())),
                None => (rest.to_string(), None),
            };
            p.kind = if to.starts_with("BLN") {
                "bulletin"
            } else {
                "message"
            }
            .into();
            p.message = Some(Message { to, text, id });
        }
        b'>' => {
            p.kind = "status".into();
            p.status = Some(body.to_string());
        }
        b';' if body.len() >= 17 => {
            position(p, &body[17..]);
            p.kind = "object".into();
            p.comment = format!("{}: {}", body[..9].trim(), p.comment);
        }
        b'_' => {
            // MMDDHHMM time stamp, then the fields.
            let mut w = Weather::default();
            p.comment = weather_fields(&mut w, body.get(8..).unwrap_or("")).trim().to_string();
            p.weather = Some(w);
            p.kind = "weather".into();
        }
        b'T' => {
            p.kind = "telemetry".into();
            p.telemetry = telemetry(p, body);
        }
        _ => {}
    }
}

fn position(p: &mut Packet, s: &str) {
    let b = s.as_bytes();
    // Compressed: table, 4 base-91 lat, 4 base-91 lon, code, 3 more bytes.
    if b.len() >= 13 && !b[0].is_ascii_digit() {
        let b91 = |x: &[u8]| {
            x.iter()
                .fold(0f64, |acc, &c| acc * 91.0 + (c as f64 - 33.0))
        };
        let lat = 90.0 - b91(&b[1..5]) / 380_926.0;
        let lon = -180.0 + b91(&b[5..9]) / 190_463.0;
        if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
            p.position = Some(Position { lat, lon });
            p.symbol = Some((b[0] as char, b[9] as char));
            p.comment = s.get(13..).unwrap_or("").trim().to_string();
            p.kind = "position".into();
            if b[9] == b'_' {
                // [U] The spec puts the wind in the course/speed bytes but gives no unit; read as knots.
                let mut w = Weather::default();
                if (b'!'..=b'z').contains(&b[10]) {
                    w.wind_dir_deg = Some((b[10] - 33) as f64 * 4.0);
                    w.wind_ms = Some((1.08f64.powi(b[11] as i32 - 33) - 1.0) * 0.514_444);
                }
                p.comment = weather_fields(&mut w, s.get(13..).unwrap_or("")).trim().to_string();
                p.weather = Some(w);
                p.kind = "weather".into();
            }
        }
        return;
    }
    // Uncompressed: DDMM.mmN T DDDMM.mmW C comment
    if b.len() < 19 {
        return;
    }
    let lat = dm(&s[..7], 2).map(|v| if b[7] == b'S' { -v } else { v });
    let lon = dm(&s[9..17], 3).map(|v| if b[17] == b'W' { -v } else { v });
    if let (Some(lat), Some(lon)) = (lat, lon) {
        p.position = Some(Position { lat, lon });
        p.symbol = Some((b[8] as char, b[18] as char));
        p.comment = s.get(19..).unwrap_or("").trim().to_string();
        p.kind = "position".into();
        // Weather station symbol: wind "DDD/SSS" (degrees / mph), then the weather fields.
        if b[18] == b'_' {
            let mut rest = s.get(19..).unwrap_or("");
            let mut w = Weather::default();
            if let Some((d, sp)) = rest.get(..7).and_then(|x| x.split_once('/')) {
                w.wind_dir_deg = d.parse().ok();
                w.wind_ms = sp.parse::<f64>().ok().map(|v| v * MPH);
                rest = &rest[7..];
            }
            p.comment = weather_fields(&mut w, rest).trim().to_string();
            p.weather = Some(w);
            p.kind = "weather".into();
        }
    }
}

const MPH: f64 = 0.447_04;
/// Millimetres in a hundredth of an inch.
const IN100: f64 = 0.254;

/// Reads weather fields ("c220s004g005t077r000p000P000h50b09900…") from the start of `s` into `w`,
/// converting to metric; returns the rest (the comment). Dots or spaces stand for no value.
fn weather_fields<'a>(w: &mut Weather, mut s: &'a str) -> &'a str {
    let mut prev = ' ';
    while let Some(c) = s.chars().next() {
        let n = match c {
            'h' => 2,
            'b' => 5,
            'c' | 's' | 'g' | 't' | 'r' | 'p' | 'P' | 'L' | 'l' | '#' => 3,
            _ => break,
        };
        let Some(f) = s.get(1..1 + n).filter(|f| f.bytes().all(|b| b.is_ascii_digit() || b" -.".contains(&b))) else {
            break;
        };
        let v = f.parse::<f64>().ok();
        match c {
            'c' => w.wind_dir_deg = v,
            // `s` right after `c` is the wind speed (positionless report); elsewhere it is snow.
            's' if prev == 'c' => w.wind_ms = v.map(|x| x * MPH),
            's' => w.snow_24h_cm = v.map(|x| x * 2.54),
            'g' => w.gust_ms = v.map(|x| x * MPH),
            't' => w.temp_c = v.map(|f| (f - 32.0) * 5.0 / 9.0),
            'r' => w.rain_1h_mm = v.map(|x| x * IN100),
            'p' => w.rain_24h_mm = v.map(|x| x * IN100),
            'P' => w.rain_midnight_mm = v.map(|x| x * IN100),
            'h' => w.humidity_pct = v.map(|x| if x == 0.0 { 100.0 } else { x }),
            'b' => w.pressure_hpa = v.map(|x| x / 10.0),
            'L' => w.luminosity_wm2 = v,
            'l' => w.luminosity_wm2 = v.map(|x| x + 1000.0),
            _ => {} // '#': raw rain counter
        }
        prev = c;
        s = &s[1 + n..];
    }
    s
}

/// `#005,199,000,255,073,123,01101001comment` (or `#MIC…`); APRS 1.2 allows decimals and fewer channels.
fn telemetry(p: &mut Packet, body: &str) -> Option<Telemetry> {
    let s = body.strip_prefix('#')?;
    let (seq, rest) = match s.strip_prefix("MIC") {
        Some(r) => ("MIC", r.strip_prefix(',').unwrap_or(r)),
        None => s.split_once(',')?,
    };
    let mut t = Telemetry {
        seq: seq.to_string(),
        ..Default::default()
    };
    let mut parts = rest.splitn(6, ',');
    for _ in 0..5 {
        let Some(a) = parts.next() else { break };
        t.analog.push(a.trim().parse().ok());
    }
    if let Some(d) = parts.next() {
        let n = d.bytes().take(8).take_while(|b| matches!(b, b'0' | b'1')).count();
        t.digital = d[..n].to_string();
        p.comment = d[n..].trim().to_string();
    }
    Some(t)
}

/// Telemetry definitions per station, from the PARM / UNIT / EQNS / BITS messages it addresses to
/// itself (APRS 1.0.1 ch. 13), applied to its later `T#` reports.
#[derive(Default)]
pub struct TelemetryBook(HashMap<String, TelemetryDefs>);

#[derive(Default)]
struct TelemetryDefs {
    names: Vec<String>,
    units: Vec<String>,
    /// a, b, c per analog channel: value = a·x² + b·x + c.
    eqns: Vec<[f64; 3]>,
    bits: String,
    title: String,
}

impl TelemetryBook {
    /// Learns from a definition message, and names and scales a telemetry report.
    pub fn apply(&mut self, p: &mut Packet) {
        if let Some(m) = &p.message
            && let Some((what, list)) = m.text.split_once('.')
            && matches!(what, "PARM" | "UNIT" | "EQNS" | "BITS")
        {
            // shortcut: forgets all stations past 2000; keep the most recent instead if that bites.
            if self.0.len() > 2000 {
                self.0.clear();
            }
            let d = self.0.entry(m.to.clone()).or_default();
            let items = || list.split(',').map(|x| x.trim().to_string());
            match what {
                "PARM" => d.names = items().collect(),
                "UNIT" => d.units = items().collect(),
                "EQNS" => {
                    let v: Vec<f64> = items().map(|x| x.parse().unwrap_or(0.0)).collect();
                    d.eqns = v.as_chunks::<3>().0.to_vec();
                }
                _ => {
                    let (bits, title) = list.split_once(',').unwrap_or((list, ""));
                    (d.bits, d.title) = (bits.to_string(), title.trim().to_string());
                }
            }
        }
        if let Some(t) = &mut p.telemetry
            && let Some(d) = self.0.get(&p.from)
        {
            for (x, e) in t.analog.iter_mut().zip(&d.eqns) {
                *x = x.map(|x| e[0] * x * x + e[1] * x + e[2]);
            }
            t.names.clone_from(&d.names);
            t.units.clone_from(&d.units);
            t.title.clone_from(&d.title);
            t.on = t
                .digital
                .bytes()
                .enumerate()
                .filter(|&(i, b)| b == d.bits.as_bytes().get(i).copied().unwrap_or(b'1'))
                .filter_map(|(i, _)| d.names.get(5 + i).filter(|n| !n.is_empty()).cloned())
                .collect();
        }
    }
}

/// "4903.50" with 2 degree digits → 49.058333. Spaces (position ambiguity) count as 0.
fn dm(s: &str, deg_digits: usize) -> Option<f64> {
    let s = s.replace(' ', "0");
    let d: f64 = s.get(..deg_digits)?.parse().ok()?;
    let m: f64 = s.get(deg_digits..)?.parse().ok()?;
    (m < 60.0).then_some(d + m / 60.0)
}

fn mic_e(p: &mut Packet, info: &[u8], dest: &str) {
    let d = dest.as_bytes();
    if d.len() < 6 || info.len() < 9 {
        return;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'A'..=b'J' => Some(c - b'A'),
        b'P'..=b'Y' => Some(c - b'P'),
        b'K' | b'L' | b'Z' => Some(0),
        _ => None,
    };
    let Some(ds) = d[..6]
        .iter()
        .map(|&c| digit(c))
        .collect::<Option<Vec<u8>>>()
    else {
        return;
    };
    let mut lat = ds[0] as f64 * 10.0
        + ds[1] as f64
        + (ds[2] as f64 * 10.0 + ds[3] as f64 + (ds[4] as f64 * 10.0 + ds[5] as f64) / 100.0)
            / 60.0;
    if !(b'P'..=b'Z').contains(&d[3]) {
        lat = -lat;
    }
    let offset = (b'P'..=b'Z').contains(&d[4]);
    let west = (b'P'..=b'Z').contains(&d[5]);
    let mut deg = info[1] as i32 - 28 + if offset { 100 } else { 0 };
    if (180..=189).contains(&deg) {
        deg -= 80;
    } else if (190..=199).contains(&deg) {
        deg -= 190;
    }
    let mut min = info[2] as i32 - 28;
    if min >= 60 {
        min -= 60;
    }
    let hun = info[3] as i32 - 28;
    let mut lon = deg as f64 + (min as f64 + hun as f64 / 100.0) / 60.0;
    if west {
        lon = -lon;
    }
    if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
        p.position = Some(Position { lat, lon });
        p.symbol = Some((info[8] as char, info[7] as char));
        p.comment = String::from_utf8_lossy(&info[9..]).trim().to_string();
        p.kind = "mic-e".into();
    }
}

struct Aprs {
    settings: Settings,
    dec: Decimator,
    fm: FmDiscriminator,
    afsk: Afsk,
    /// 9600 baud needs the wider audio of ~48 kS/s: its own decimator and discriminator.
    fsk: (Decimator, FmDiscriminator, sdr_dsp::packet::G3ruhDemod),
    telemetry: TelemetryBook,
    iq: Vec<Complex32>,
    audio: Vec<f32>,
}

impl Aprs {
    fn new(settings: Settings, input_rate: f64) -> Self {
        // ~24 kS/s keeps the whole FM signal (±3 kHz deviation + 2.2 kHz tone).
        let factor = ((input_rate / 24_000.0).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        let factor96 = ((input_rate / 48_000.0).floor() as usize).max(1);
        let rate96 = input_rate / factor96 as f64;
        Self {
            settings,
            dec: Decimator::new(factor),
            fm: FmDiscriminator::new(rate, 3_000.0),
            afsk: Afsk::new(rate),
            fsk: (Decimator::new(factor96), FmDiscriminator::new(rate96, 3_000.0), sdr_dsp::packet::G3ruhDemod::new(rate96, 9600.0)),
            telemetry: TelemetryBook::default(),
            iq: Vec::new(),
            audio: Vec::new(),
        }
    }
}

impl RxChannel for Aprs {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        self.audio.clear();
        self.fm.process(&self.iq, &mut self.audio);
        let mut frames = self.afsk.process(&self.audio);
        self.iq.clear();
        self.fsk.0.process(iq, &mut self.iq);
        self.audio.clear();
        self.fsk.1.process(&self.iq, &mut self.audio);
        frames.extend(self.fsk.2.process(&self.audio));
        for f in frames {
            if let Some(mut p) = parse_frame(&f) {
                self.telemetry.apply(&mut p);
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "aprs".into(),
                    payload: serde_json::to_value(&p).unwrap_or_default(),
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

    /// AX.25 address field: `call` padded to 6, SSID, and the end-of-address bit.
    pub fn addr(call: &str, ssid: u8, last: bool) -> Vec<u8> {
        let mut a: Vec<u8> = format!("{call:<6}").bytes().map(|b| b << 1).collect();
        a.push(0x60 | (ssid << 1) | last as u8);
        a
    }

    /// UI frame with CRC. Calls may carry an SSID: "OZ1ABC-9".
    pub fn frame(from: &str, to: &str, path: &[&str], info: &str) -> Vec<u8> {
        let call = |c: &str, last: bool| {
            let (c, ssid) = c
                .split_once('-')
                .map_or((c, 0), |(c, s)| (c, s.parse().unwrap_or(0)));
            addr(c, ssid, last)
        };
        let mut f = call(to, false);
        f.extend(call(from, path.is_empty()));
        for (i, p) in path.iter().enumerate() {
            f.extend(call(p, i + 1 == path.len()));
        }
        f.extend([0x03, 0xF0]);
        f.extend(info.bytes());
        let c = crc16(&f);
        f.extend(c.to_le_bytes());
        f
    }

    /// Frame → HDLC bits: 30 flags, the bit-stuffed frame LSB first, 4 flags.
    pub fn hdlc_bits(f: &[u8]) -> Vec<bool> {
        sdr_dsp::packet::hdlc_bits(&[f], 30, 4)
    }

    /// Frame → HDLC bits (stuffed, with flags) → NRZI tones → AFSK audio (amplitude 0.5).
    pub fn afsk_audio(f: &[u8], rate: f32) -> Vec<f32> {
        sdr_dsp::packet::afsk_modulate(&hdlc_bits(f), rate as f64).iter().map(|x| x * 0.5).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    #[test]
    fn crc_known_value() {
        // CRC-16/X.25 check value for "123456789".
        assert_eq!(crc16(b"123456789"), 0x906E);
    }

    #[test]
    fn decodes_over_the_air() {
        let f = frame(
            "OZ1ABC-9",
            "APRS",
            &["WIDE1-1"],
            "!5540.12N/01234.56E>Driving around",
        );
        let rate = 96_000.0f32;
        let audio = afsk_audio(&f, rate);
        // FM-modulate (3 kHz deviation) at 96 kS/s and add noise.
        let mut ph = 0f32;
        let mut x = 1u32;
        let mut iq: Vec<Complex32> = std::iter::repeat_n(0.0, 4000)
            .chain(audio.iter().copied())
            .chain(std::iter::repeat_n(0.0, 4000))
            .map(|a| {
                ph += std::f32::consts::TAU * 3_000.0 * a * 2.0 / rate;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let n = (x as f32 / u32::MAX as f32 - 0.5) * 0.2;
                Complex32::from_polar(1.0, ph) + Complex32::new(n, -n)
            })
            .collect();
        let mut ch = AprsPlugin.create(Value::Null, rate as f64).unwrap();
        let mut out = ChannelOutput::default();
        for chunk in iq.chunks_mut(4096) {
            ch.process(chunk, &mut out);
        }
        assert_eq!(out.events.len(), 1, "{:?}", out.events);
        let p: Packet = serde_json::from_value(out.events[0].payload.clone()).unwrap();
        assert_eq!(p.from, "OZ1ABC-9");
        assert_eq!(p.to, "APRS");
        assert_eq!(p.path, vec!["WIDE1-1"]);
        let pos = p.position.unwrap();
        assert!(
            (pos.lat - 55.668_67).abs() < 1e-4 && (pos.lon - 12.576).abs() < 1e-4,
            "{pos:?}"
        );
        assert_eq!(p.symbol, Some(('/', '>')));
        assert_eq!(p.comment, "Driving around");
    }

    /// 9600 baud G3RUH on the same channel, FM at 3 kHz deviation with noise; an AFSK packet still decodes beside it.
    #[test]
    fn decodes_9600_baud() {
        let f = frame("OZ1ABC-9", "APRS", &[], "!5540.12N/01234.56E>9600 baud");
        let rate = 96_000.0f32;
        let mut audio = sdr_dsp::packet::g3ruh_modulate(&hdlc_bits(&f), 9600.0, rate as f64);
        audio.extend(std::iter::repeat_n(0.0, 4000));
        audio.extend(afsk_audio(&frame("OZ1XYZ", "APRS", &[], ">1200 baud"), rate).iter().map(|a| a * 2.0));
        let (mut ph, mut x) = (0f32, 5u32);
        let mut iq: Vec<Complex32> = std::iter::repeat_n(0.0, 4000)
            .chain(audio)
            .chain(std::iter::repeat_n(0.0, 4000))
            .map(|a| {
                ph = (ph + std::f32::consts::TAU * 3_000.0 * a / rate) % std::f32::consts::TAU;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let n = (x as f32 / u32::MAX as f32 - 0.5) * 0.3;
                Complex32::from_polar(1.0, ph) + Complex32::new(n, -n)
            })
            .collect();
        let mut ch = AprsPlugin.create(Value::Null, rate as f64).unwrap();
        let mut out = ChannelOutput::default();
        for chunk in iq.chunks_mut(4096) {
            ch.process(chunk, &mut out);
        }
        let got: Vec<Packet> = out.events.iter().map(|e| serde_json::from_value(e.payload.clone()).unwrap()).collect();
        assert_eq!(got.iter().map(|p| p.from.as_str()).collect::<Vec<_>>(), ["OZ1ABC-9", "OZ1XYZ"], "{got:?}");
        assert_eq!(got[0].comment, "9600 baud");
        // Noise alone gives nothing.
        let mut ch = AprsPlugin.create(Value::Null, rate as f64).unwrap();
        let mut out = ChannelOutput::default();
        let noise: Vec<Complex32> = (0..96_000).map(|i| Complex32::from_polar(1.0, (i as f32 * 0.37).sin() * 9.0)).collect();
        ch.process(&noise, &mut out);
        assert!(out.events.is_empty());
    }

    #[test]
    fn parses_message_compressed_and_mic_e() {
        let f = frame(
            "OZ1ABC-9",
            "APRS",
            &["WIDE1-1"],
            ":OZ2XYZ   :Hello there{42",
        );
        let p = parse_frame(&f[..f.len() - 2]).unwrap();
        assert_eq!(
            p.message,
            Some(Message {
                to: "OZ2XYZ".into(),
                text: "Hello there".into(),
                id: Some("42".into())
            })
        );

        // APRS 1.0.1 spec example: "/5L!!<*e7>7P[" = 49.5° N, 72.75° W.
        let f = frame("OZ1ABC-9", "APRS", &["WIDE1-1"], "!/5L!!<*e7>7P[");
        let p = parse_frame(&f[..f.len() - 2]).unwrap();
        let pos = p.position.unwrap();
        assert!(
            (pos.lat - 49.5).abs() < 1e-3 && (pos.lon + 72.75).abs() < 1e-3,
            "{pos:?}"
        );

        // Mic-E: destination S32UVT = 33°25.64' N with the +100° longitude offset and West; info lon 112°07.74'.
        let info = [
            b'`',
            112 - 100 + 28,
            7 + 28,
            74 + 28,
            b'l',
            b'"',
            b'4',
            b'>',
            b'/',
            b'x',
        ];
        let mut f = addr("S32UVT", 0, false);
        f.extend(addr("OZ1ABC", 0, true));
        f.extend([0x03, 0xF0]);
        f.extend(info);
        let p = parse_frame(&f).unwrap();
        let pos = p.position.unwrap();
        assert!(
            (pos.lat - 33.427_33).abs() < 1e-4 && (pos.lon + 112.129).abs() < 1e-3,
            "{pos:?}"
        );
        assert_eq!(p.kind, "mic-e");
    }

    #[test]
    fn parses_tnc2_text() {
        let p = parse_tnc2(b"OZ1ABC-7>APLRT1,WIDE1-1:=5540.12N/01234.56E>LoRa").unwrap();
        assert_eq!((p.from.as_str(), p.to.as_str()), ("OZ1ABC-7", "APLRT1"));
        assert_eq!(p.path, ["WIDE1-1"]);
        assert_eq!(p.comment, "LoRa");
        assert!(p.position.is_some());
        assert!(parse_tnc2(b"no header").is_none());
        assert!(parse_tnc2(b">APRS:!x").is_none());
    }

    fn info(info: &str) -> Packet {
        let f = frame("N0QBF-11", "APRS", &[], info);
        parse_frame(&f[..f.len() - 2]).unwrap()
    }

    #[test]
    fn weather_reports_in_metric() {
        let close = |a: Option<f64>, b: f64| assert!(a.is_some_and(|a| (a - b).abs() < 0.01), "{a:?} != {b}");
        // APRS 1.0.1 ch. 12 examples: positionless, and with a position (wind as DDD/SSS).
        for (i, text) in [
            "_10090556c220s004g005t077r000p000P000h50b09900wRSW",
            "!4903.50N/07201.75W_220/004g005t077r000p000P000h50b09900wRSW",
            "@092345z4903.50N/07201.75W_220/004g005t077r000p000P000h50b09900wRSW",
        ]
        .iter()
        .enumerate()
        {
            let p = info(text);
            assert_eq!(p.kind, "weather", "{text}");
            assert_eq!(p.comment, "wRSW");
            assert_eq!(p.position.is_some(), i > 0);
            let w = p.weather.unwrap();
            close(w.wind_dir_deg, 220.0);
            close(w.wind_ms, 1.788);
            close(w.gust_ms, 2.235);
            close(w.temp_c, 25.0);
            close(w.rain_1h_mm, 0.0);
            close(w.humidity_pct, 50.0);
            close(w.pressure_hpa, 990.0);
            assert_eq!((w.luminosity_wm2, w.snow_24h_cm), (None, None));
        }
        // Below zero, missing wind, rain, luminosity over 1000 and snow; "h00" is 100 %.
        let w = info("!4903.50N/07201.75W_.../...g...t-07r010p100P050h00b10132l045s012 hi").weather.unwrap();
        assert_eq!((w.wind_dir_deg, w.wind_ms, w.gust_ms), (None, None, None));
        close(w.temp_c, -21.67);
        close(w.rain_1h_mm, 2.54);
        close(w.rain_24h_mm, 25.4);
        close(w.rain_midnight_mm, 12.7);
        close(w.humidity_pct, 100.0);
        close(w.pressure_hpa, 1013.2);
        close(w.luminosity_wm2, 1045.0);
        close(w.snow_24h_cm, 30.48);
        // Compressed, ch. 9 example with the weather symbol: wind in the course/speed bytes.
        let p = info("=/5L!!<*e7_7P[g005t077");
        assert_eq!(p.kind, "weather");
        let w = p.weather.unwrap();
        close(w.wind_dir_deg, 88.0);
        close(w.temp_c, 25.0);
        // An ordinary position is not weather.
        assert!(info("!4903.50N/07201.75W>220/004").weather.is_none());
    }

    #[test]
    fn telemetry_named_and_scaled_per_station() {
        // APRS 1.0.1 ch. 13 examples.
        let mut book = TelemetryBook::default();
        let mut t = info("T#005,199,000,255,073,123,01101001");
        assert_eq!(t.kind, "telemetry");
        let raw = t.telemetry.clone().unwrap();
        assert_eq!(raw.seq, "005");
        assert_eq!(raw.analog, [199.0, 0.0, 255.0, 73.0, 123.0].map(Some));
        assert_eq!(raw.digital, "01101001");
        for m in [
            ":N0QBF-11 :PARM.Battery,Btemp,ATemp,Pres,Alt,Camra,Chut,Sun,10m,ATV",
            ":N0QBF-11 :UNIT.v/100,deg.F,deg.F,Mbar,Kft,Click,OPEN,on,on,hi",
            ":N0QBF-11 :EQNS.0,5.2,0,0,.53,-32,3,4.39,49,-32,3,18,1,2,3",
            ":N0QBF-11 :BITS.10110000,N0QBF's Big Balloon",
        ] {
            book.apply(&mut info(m));
        }
        book.apply(&mut t);
        let t = t.telemetry.unwrap();
        let want = [1034.8, -32.0, 196_243.45, -170_291.0, 15378.0];
        for (a, b) in t.analog.iter().zip(want) {
            assert!((a.unwrap() - b).abs() < 1e-6, "{:?}", t.analog);
        }
        assert_eq!(t.names[0], "Battery");
        assert_eq!(t.units[1], "deg.F");
        assert_eq!(t.title, "N0QBF's Big Balloon");
        assert_eq!(t.on, ["Sun"]);
        // Another station's report is left raw; APRS 1.2 decimals and fewer channels.
        let mut o = Packet { from: "OZ1ABC".into(), ..info("T#MIC199.5,7") };
        book.apply(&mut o);
        let o = o.telemetry.unwrap();
        assert_eq!((o.seq.as_str(), o.analog.as_slice(), o.digital.as_str()), ("MIC", &[Some(199.5), Some(7.0)][..], ""));
        assert!(o.names.is_empty());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&AprsPlugin);
    }

    /// A recording of the FM-demodulated audio, 16-bit mono WAV:
    /// `RUSTSDR_APRS_WAV=path cargo test -p sdr-ch-aprs real_aprs_recording -- --ignored --nocapture`;
    /// `RUSTSDR_APRS_MIN=n`: at least n frames whose CRC checks (testdata/golden.sh).
    #[test]
    #[ignore]
    fn real_aprs_recording() {
        let wav = std::fs::read(std::env::var("RUSTSDR_APRS_WAV").expect("RUSTSDR_APRS_WAV")).unwrap();
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
        let audio: Vec<f32> = data.as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b) as f32 / 32768.0).collect();
        let mut afsk = Afsk::new(rate);
        let frames: Vec<Vec<u8>> = audio.chunks(4096).flat_map(|c| afsk.process(c)).collect();
        for f in &frames {
            match parse_frame(f) {
                Some(p) => println!("{}>{}: {}", p.from, p.to, p.info),
                None => println!("unparsed {f:02X?}"),
            }
        }
        println!("{} frames", frames.len());
        let min = std::env::var("RUSTSDR_APRS_MIN").map_or(1, |v| v.parse().unwrap());
        assert!(frames.len() >= min, "{} frames, want {min}", frames.len());
    }
}
