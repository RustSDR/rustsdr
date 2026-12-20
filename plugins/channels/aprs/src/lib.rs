//! APRS decoder: FM → AFSK 1200 baud (Bell 202: mark 1200 Hz = 1, space 2200 Hz = 0) → NRZI →
//! HDLC (flags, bit stuffing, CRC-16/X.25) → AX.25 UI frame → APRS packet.
//! Written from the public Bell 202, AX.25 2.2 and APRS 1.0.1 specifications.
//! Emits `aprs` events: [`Packet`].

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::Decimator;
use sdr_dsp::audio::FmDiscriminator;
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::f32::consts::TAU;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(AprsPlugin);
}

const BAUD: f32 = 1200.0;
const MARK: f32 = 1200.0;
const SPACE: f32 = 2200.0;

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
}

struct AprsPlugin;

impl RxChannelPlugin for AprsPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "aprs",
            name: "APRS packet (1200 baud)",
            min_sample_rate: 48_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Aprs::new(s, input_rate)))
    }
}

/// Audio-domain AFSK demodulator and HDLC deframer; usable on its own for sound-card input.
pub struct Afsk {
    mark: (f32, f32),
    space: (f32, f32),
    /// Last bit-length of mixed samples, for the moving averages.
    hist: VecDeque<(Complex32, Complex32)>,
    sum: (Complex32, Complex32),
    phase: f32,
    step: f32,
    last_d: f32,
    last_bit: bool,
    ones: u32,
    byte: u8,
    nbits: u32,
    frame: Vec<u8>,
    in_frame: bool,
}

impl Afsk {
    pub fn new(audio_rate: f64) -> Self {
        let rate = audio_rate as f32;
        let len = (rate / BAUD).round() as usize;
        Self {
            mark: (0.0, TAU * MARK / rate),
            space: (0.0, TAU * SPACE / rate),
            hist: VecDeque::from(vec![(Complex32::default(), Complex32::default()); len]),
            sum: (Complex32::default(), Complex32::default()),
            phase: 0.0,
            step: BAUD / rate,
            last_d: 0.0,
            last_bit: false,
            ones: 0,
            byte: 0,
            nbits: 0,
            frame: Vec::new(),
            in_frame: false,
        }
    }

    /// Feeds audio; returns every frame whose CRC checks (without the CRC bytes).
    pub fn process(&mut self, audio: &[f32]) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        for &a in audio {
            // Correlate with both tones over one bit time.
            let m = Complex32::from_polar(a, -self.mark.0);
            let s = Complex32::from_polar(a, -self.space.0);
            self.mark.0 = (self.mark.0 + self.mark.1) % TAU;
            self.space.0 = (self.space.0 + self.space.1) % TAU;
            let (om, os) = self.hist.pop_front().unwrap_or_default();
            self.hist.push_back((m, s));
            self.sum.0 += m - om;
            self.sum.1 += s - os;
            let d = self.sum.0.norm() - self.sum.1.norm();
            // Clock recovery: a tone change marks a bit boundary; sampling should be half a bit later.
            if (d > 0.0) != (self.last_d > 0.0) {
                self.phase += (0.5 - self.phase) * 0.25;
            }
            self.last_d = d;
            self.phase += self.step;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
                let tone = d > 0.0;
                // NRZI: no change = 1, change = 0.
                let bit = tone == self.last_bit;
                self.last_bit = tone;
                if let Some(f) = self.hdlc(bit) {
                    frames.push(f);
                }
            }
        }
        frames
    }

    fn hdlc(&mut self, bit: bool) -> Option<Vec<u8>> {
        if bit {
            self.ones += 1;
            if self.ones > 6 {
                // Seven ones: abort / idle.
                self.in_frame = false;
                return None;
            }
            self.push_bit(true);
            return None;
        }
        let ones = self.ones;
        self.ones = 0;
        match ones {
            5 => None, // stuffed zero
            6 => {
                // Flag 01111110: the six ones were pushed as data, drop them with the leading zero.
                let mut out = None;
                if self.in_frame && self.nbits == 7 && self.frame.len() >= 18 {
                    // `push_bit` already took the 0 and six 1s of the flag as 7 bits of a new byte.
                    let f = std::mem::take(&mut self.frame);
                    if crc_ok(&f) {
                        out = Some(f[..f.len() - 2].to_vec());
                    }
                }
                self.frame.clear();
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
        // LSB first.
        self.byte = (self.byte >> 1) | if bit { 0x80 } else { 0 };
        self.nbits += 1;
        if self.nbits == 8 {
            self.frame.push(self.byte);
            self.nbits = 0;
            if self.frame.len() > 400 {
                self.in_frame = false;
            }
        }
    }
}

/// CRC-16/X.25 over `data` (reflected 0x1021, init 0xFFFF, final XOR 0xFFFF).
pub fn crc16(data: &[u8]) -> u16 {
    !sdr_dsp::crc::crc16_lsb(data, 0x8408, 0xFFFF)
}

fn crc_ok(f: &[u8]) -> bool {
    let n = f.len();
    n >= 3 && crc16(&f[..n - 2]) == u16::from_le_bytes([f[n - 2], f[n - 1]])
}

fn callsign(a: &[u8]) -> String {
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
        b'_' => p.kind = "weather".into(),
        b'T' => p.kind = "telemetry".into(),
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
    iq: Vec<Complex32>,
    audio: Vec<f32>,
}

impl Aprs {
    fn new(settings: Settings, input_rate: f64) -> Self {
        // ~24 kS/s keeps the whole FM signal (±3 kHz deviation + 2.2 kHz tone).
        let factor = ((input_rate / 24_000.0).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        Self {
            settings,
            dec: Decimator::new(factor),
            fm: FmDiscriminator::new(rate, 3_000.0),
            afsk: Afsk::new(rate),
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
        for f in self.afsk.process(&self.audio) {
            if let Some(p) = parse_frame(&f) {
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

    /// Frame → HDLC bits (stuffed, with flags) → NRZI tones → AFSK audio (amplitude 0.5).
    pub fn afsk_audio(f: &[u8], rate: f32) -> Vec<f32> {
        let mut bits = Vec::new();
        let flag = |bits: &mut Vec<bool>| (0..8).for_each(|i| bits.push((0x7Eu8 >> i) & 1 == 1));
        (0..30).for_each(|_| flag(&mut bits));
        let mut ones = 0;
        for &b in f {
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
        (0..4).for_each(|_| flag(&mut bits));
        let (mut tone, mut ph, mut t) = (true, 0f32, 0f32);
        let mut out = Vec::new();
        for bit in bits {
            if !bit {
                tone = !tone;
            }
            t += rate / BAUD;
            while t >= 1.0 {
                t -= 1.0;
                ph += TAU * if tone { MARK } else { SPACE } / rate;
                out.push(ph.sin() * 0.5);
            }
        }
        out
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
                ph += TAU * 3_000.0 * a * 2.0 / rate;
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

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&AprsPlugin);
    }
}
