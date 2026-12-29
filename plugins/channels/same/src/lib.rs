//! SAME / EAS (Specific Area Message Encoding) header decoder.
//!
//! SAME is the AFSK burst that opens an Emergency Alert System or NOAA Weather Radio message, on
//! an NBFM voice channel (NWR is 162.400-162.550 MHz). It is 520.83 bit/s, mark 2083.3 Hz = a one,
//! space 1562.5 Hz = a zero. Each byte is sent least-significant bit first. A burst is 16 bytes of
//! 0xAB preamble then the ASCII header `ZCZC-ORG-EEE-PSSCCC-...-PSSCCC+TTTT-JJJHHMM-LLLLLLLL-`, and
//! the whole burst is sent three times. The end of message is `NNNN`, also sent three times.
//! Format: 47 CFR 11.31 and the NWS SAME specification.
//!
//! The demodulation reuses the generic NBFM discriminator and the tone correlator / bit clock that
//! the other data modems use; only the byte framing, the three-copy de-duplication and the header
//! parse are here.

use num_complex::Complex32;
use sdr_core::{PluginEvent, Result};
use sdr_dsp::audio::FmDiscriminator;
use sdr_dsp::packet::{ToneDiscriminator, ZeroCrossingClock};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};

const BAUD: f64 = 520.833;
const MARK_HZ: f64 = 2083.333;
const SPACE_HZ: f64 = 1562.5;
const PREAMBLE: u8 = 0xAB;
/// NBFM, so the two tones (up to ~2.1 kHz) sit well inside the audio: 16 kHz is plenty.
const MIN_RATE: f64 = 16_000.0;
const FM_DEV_HZ: f64 = 5_000.0;
/// Longest a SAME message may be (the spec caps it); stops a stuck decode from growing without end.
const MAX_MSG: usize = 268;
/// The same alert is sent three times within about a second; collapse repeats seen this many
/// seconds apart into one event (a genuine re-issue of the identical alert this soon is unheard of).
const DEDUP_S: f64 = 30.0;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(SamePlugin);
}

struct SamePlugin;

impl RxChannelPlugin for SamePlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "same", name: "Weather and emergency alerts (SAME/EAS headers)", min_sample_rate: MIN_RATE }
    }

    fn create(&self, _settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Same::new(input_rate)))
    }
}

enum Mode {
    /// Sliding over bits, looking for a byte-aligned 0xAB.
    Hunt,
    /// Byte-aligned, counting preamble bytes before the body.
    Preamble,
    /// Reading the message body.
    Body,
}

pub struct Same {
    rate: f64,
    fm: FmDiscriminator,
    tones: ToneDiscriminator,
    clock: ZeroCrossingClock,
    audio: Vec<f32>,
    soft: Vec<f32>,
    bits: Vec<f32>,
    /// Bit shift register, newest bit at the top so eight shifts give a least-significant-bit-first byte.
    sr: u8,
    mode: Mode,
    /// Bits taken since the current byte boundary.
    bitpos: u8,
    /// Preamble bytes seen so far this burst.
    pre: u32,
    msg: String,
    /// Audio samples processed, for the de-duplication clock.
    samples: u64,
    /// Recently emitted messages and when (seconds), to drop the second and third copies.
    recent: Vec<(String, f64)>,
}

impl Same {
    pub fn new(rate: f64) -> Self {
        Self {
            rate,
            fm: FmDiscriminator::new(rate, FM_DEV_HZ),
            tones: ToneDiscriminator::new(rate, MARK_HZ, SPACE_HZ, BAUD),
            clock: ZeroCrossingClock::new(rate, BAUD),
            audio: Vec::new(),
            soft: Vec::new(),
            bits: Vec::new(),
            sr: 0,
            mode: Mode::Hunt,
            bitpos: 0,
            pre: 0,
            msg: String::new(),
            samples: 0,
            recent: Vec::new(),
        }
    }

    /// Demodulated NBFM audio in, decoded alert/EOM events out.
    pub fn feed_audio(&mut self, audio: &[f32]) -> Vec<Value> {
        self.samples += audio.len() as u64;
        self.soft.clear();
        self.tones.process(audio, &mut self.soft);
        let mut bits = std::mem::take(&mut self.bits);
        bits.clear();
        self.clock.process(&self.soft, &mut bits);
        let mut out = Vec::new();
        for &s in &bits {
            self.on_bit(s > 0.0, &mut out);
        }
        self.bits = bits;
        out
    }

    fn on_bit(&mut self, bit: bool, out: &mut Vec<Value>) {
        self.sr = (self.sr >> 1) | (u8::from(bit) << 7);
        match self.mode {
            Mode::Hunt => {
                if self.sr == PREAMBLE {
                    // The boundary is fixed here; the matched byte is the first preamble byte.
                    self.mode = Mode::Preamble;
                    self.bitpos = 0;
                    self.pre = 1;
                    self.msg.clear();
                }
            }
            Mode::Preamble | Mode::Body => {
                self.bitpos += 1;
                if self.bitpos == 8 {
                    self.bitpos = 0;
                    self.on_byte(self.sr, out);
                }
            }
        }
    }

    fn on_byte(&mut self, byte: u8, out: &mut Vec<Value>) {
        match self.mode {
            Mode::Preamble => {
                if byte == PREAMBLE {
                    self.pre += 1;
                } else if self.pre >= 3 {
                    self.mode = Mode::Body;
                    self.msg.clear();
                    self.push_body(byte, out);
                } else {
                    self.mode = Mode::Hunt; // too little preamble: a false lock
                }
            }
            Mode::Body => self.push_body(byte, out),
            Mode::Hunt => {}
        }
    }

    fn push_body(&mut self, byte: u8, out: &mut Vec<Value>) {
        if is_same_char(byte) && self.msg.len() < MAX_MSG {
            self.msg.push(byte as char);
            // Emit the moment the message is structurally complete, rather than wait for a
            // terminator that a lost final byte could swallow: a header ends with its closing '-',
            // the end-of-message is exactly NNNN.
            if self.msg == "NNNN" || (self.msg.ends_with('-') && parse_header(&self.msg).is_some()) {
                self.finish(out);
            }
        } else {
            // A byte outside the SAME alphabet (noise, or the next burst's preamble) ends it.
            self.finish(out);
        }
    }

    fn finish(&mut self, out: &mut Vec<Value>) {
        let msg = std::mem::take(&mut self.msg);
        self.mode = Mode::Hunt;
        self.pre = 0;
        let Some(payload) = classify(&msg) else { return };
        let now = self.samples as f64 / self.rate;
        self.recent.retain(|(_, t)| now - t < DEDUP_S);
        if self.recent.iter().any(|(m, _)| *m == msg) {
            return; // the second or third copy of a burst we have already reported
        }
        self.recent.push((msg, now));
        out.push(payload);
    }
}

impl RxChannel for Same {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut audio = std::mem::take(&mut self.audio);
        audio.clear();
        self.fm.process(iq, &mut audio);
        for payload in self.feed_audio(&audio) {
            out.events.push(PluginEvent { source: 0, kind: "same".into(), payload });
        }
        self.audio = audio;
    }

    fn settings(&self) -> Value {
        Value::Null
    }

    fn set_settings(&mut self, _settings: Value) -> Result<()> {
        Ok(())
    }
}

fn is_same_char(b: u8) -> bool {
    b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'/' | b' ')
}

/// A decoded SAME message as a JSON payload, or `None` if it is neither a header nor an end-of-message.
fn classify(msg: &str) -> Option<Value> {
    if let Some(h) = parse_header(msg) {
        return Some(h);
    }
    if msg.starts_with("NNNN") {
        return Some(json!({ "type": "eom", "header": msg, "summary": "End of message (NNNN)" }));
    }
    None
}

/// Parses `ZCZC-ORG-EEE-PSSCCC-...-PSSCCC+TTTT-JJJHHMM-LLLLLLLL-` into its fields.
fn parse_header(msg: &str) -> Option<Value> {
    let body = msg.strip_prefix("ZCZC-")?;
    let plus = body.find('+')?;
    let mut left = body[..plus].split('-');
    let org = left.next()?;
    let event = left.next()?;
    let areas: Vec<&str> = left.collect();
    let mut right = body[plus + 1..].split('-');
    let purge = right.next()?; // TTTT
    let issued = right.next()?; // JJJHHMM
    let station = right.next()?.trim_end(); // LLLLLLLL

    if org.len() != 3 || event.len() != 3 || purge.len() != 4 || issued.len() != 7 || station.is_empty() {
        return None;
    }
    if areas.is_empty() || areas.iter().any(|a| a.len() != 6 || !a.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    if !purge.bytes().chain(issued.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }

    let event_name = event_name(event).unwrap_or("Unknown event");
    let (vh, vm) = (&purge[0..2], &purge[2..4]);
    let (doy, hh, mm) = (&issued[0..3], &issued[3..5], &issued[5..7]);
    let plural = if areas.len() == 1 { "" } else { "s" };
    let summary = format!(
        "{event_name} ({org}) · {} area{plural} · valid {vh}h{vm} · issued day {doy} {hh}:{mm}Z · {station}",
        areas.len()
    );
    Some(json!({
        "type": "alert",
        "header": msg,
        "originator": org,
        "originator_name": org_name(org),
        "event": event,
        "event_name": event_name,
        "areas": areas,
        "valid_hours": vh.parse::<u32>().ok(),
        "valid_minutes": vm.parse::<u32>().ok(),
        "issued_day_of_year": doy.parse::<u32>().ok(),
        "issued_utc": format!("{hh}:{mm}"),
        "station": station,
        "summary": summary,
    }))
}

fn org_name(code: &str) -> &'static str {
    match code {
        "WXR" => "National Weather Service",
        "EAS" => "EAS participant (broadcaster or cable)",
        "CIV" => "Civil authorities",
        "PEP" => "Primary Entry Point (national)",
        "EAN" => "Emergency Action Notification Network",
        _ => "Unknown originator",
    }
}

/// Common SAME event codes (NWS / FCC). Unknown codes fall back to the raw code.
fn event_name(code: &str) -> Option<&'static str> {
    Some(match code {
        // National
        "EAN" => "National Emergency Message",
        "EAT" => "National Emergency Termination",
        "NIC" => "National Information Center",
        "NPT" => "National Periodic Test",
        "RMT" => "Required Monthly Test",
        "RWT" => "Required Weekly Test",
        "DMO" => "Practice/Demo Warning",
        // Warnings
        "TOR" => "Tornado Warning",
        "SVR" => "Severe Thunderstorm Warning",
        "SVS" => "Severe Weather Statement",
        "SQW" => "Snow Squall Warning",
        "FFW" => "Flash Flood Warning",
        "FFS" => "Flash Flood Statement",
        "FLW" => "Flood Warning",
        "FLS" => "Flood Statement",
        "CFW" => "Coastal Flood Warning",
        "CFS" => "Coastal Flood Statement",
        "SMW" => "Special Marine Warning",
        "SPS" => "Special Weather Statement",
        "EWW" => "Extreme Wind Warning",
        "WSW" => "Winter Storm Warning",
        "BZW" => "Blizzard Warning",
        "DSW" => "Dust Storm Warning",
        "HWW" => "High Wind Warning",
        "HUW" => "Hurricane Warning",
        "HLS" => "Hurricane Statement",
        "TRW" => "Tropical Storm Warning",
        "SSW" => "Storm Surge Warning",
        "TSW" => "Tsunami Warning",
        "AVW" => "Avalanche Warning",
        "EQW" => "Earthquake Warning",
        "VOW" => "Volcano Warning",
        "FRW" => "Fire Warning",
        "NUW" => "Nuclear Power Plant Warning",
        "RHW" => "Radiological Hazard Warning",
        "HMW" => "Hazardous Materials Warning",
        "LEW" => "Law Enforcement Warning",
        "CDW" => "Civil Danger Warning",
        "CEM" => "Civil Emergency Message",
        "EVI" => "Evacuation Immediate",
        "LAE" => "Local Area Emergency",
        "TOE" => "911 Telephone Outage Emergency",
        "ADR" => "Administrative Message",
        "CAE" => "Child Abduction Emergency",
        "BLU" => "Blue Alert",
        "SPW" => "Shelter in Place Warning",
        // Watches
        "TOA" => "Tornado Watch",
        "SVA" => "Severe Thunderstorm Watch",
        "FFA" => "Flash Flood Watch",
        "FLA" => "Flood Watch",
        "CFA" => "Coastal Flood Watch",
        "WSA" => "Winter Storm Watch",
        "HUA" => "Hurricane Watch",
        "TRA" => "Tropical Storm Watch",
        "SSA" => "Storm Surge Watch",
        "AVA" => "Avalanche Watch",
        _ => return None,
    })
}

/// Building SAME/EAS bursts, for the demo radio and the tests.
pub mod synth {
    use super::{BAUD, FM_DEV_HZ, MARK_HZ, PREAMBLE, SPACE_HZ};

    /// Phase-continuous SAME AFSK audio (peak 1) for a byte stream, at `rate`.
    pub fn modulate(bytes: &[u8], rate: f64) -> Vec<f32> {
        let mut out = Vec::new();
        let mut phase = 0f64;
        let mut t = 0f64;
        let samples_per_bit = rate / BAUD;
        for &byte in bytes {
            for i in 0..8 {
                let bit = (byte >> i) & 1 == 1; // least-significant bit first
                let f = if bit { MARK_HZ } else { SPACE_HZ };
                t += samples_per_bit;
                while (out.len() as f64) < t {
                    out.push(phase.sin() as f32);
                    phase = (phase + std::f64::consts::TAU * f / rate) % std::f64::consts::TAU;
                }
            }
        }
        out
    }

    /// 16 bytes of preamble, the header, and an end byte.
    pub fn burst(header: &str) -> Vec<u8> {
        let mut b = vec![PREAMBLE; 16];
        b.extend_from_slice(header.as_bytes());
        b.push(0x00); // a non-SAME byte marks the end of the burst
        b
    }

    /// A whole alert as NBFM frequency-offset samples (Hz) at `rate`: the header burst three times
    /// then the `NNNN` end-of-message three times, as a receiver hears it on air. For the demo radio.
    pub fn alert_fm(header: &str, rate: f64) -> Vec<f32> {
        let mut audio = Vec::new();
        for h in [header, header, header, "NNNN", "NNNN", "NNNN"] {
            audio.extend(modulate(&burst(h), rate));
        }
        audio.iter().map(|&a| a * FM_DEV_HZ as f32).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::{burst, modulate};
    use super::*;

    #[test]
    fn decodes_a_tornado_warning_header_from_audio() {
        let header = "ZCZC-WXR-TOR-039173-039051+0030-1421737-KCLE/NWS-";
        let rate = 22_050.0;
        let audio = modulate(&burst(header), rate);
        let mut same = Same::new(rate);
        let events = same.feed_audio(&audio);
        assert_eq!(events.len(), 1, "one alert from one burst");
        let e = &events[0];
        assert_eq!(e["type"], "alert");
        assert_eq!(e["event"], "TOR");
        assert_eq!(e["event_name"], "Tornado Warning");
        assert_eq!(e["originator"], "WXR");
        assert_eq!(e["areas"], json!(["039173", "039051"]));
        assert_eq!(e["valid_hours"], 0);
        assert_eq!(e["valid_minutes"], 30);
        assert_eq!(e["issued_utc"], "17:37");
        assert_eq!(e["station"], "KCLE/NWS");
    }

    #[test]
    fn three_copies_collapse_to_one_and_eom_is_separate() {
        let header = "ZCZC-EAS-RWT-048000+0015-1421737-WABC/FM -"; // trailing pad in the station
        let rate = 16_000.0;
        let mut audio = Vec::new();
        for _ in 0..3 {
            audio.extend(modulate(&burst(header), rate));
        }
        audio.extend(modulate(&burst("NNNN"), rate));
        let mut same = Same::new(rate);
        let events = same.feed_audio(&audio);
        assert_eq!(events.len(), 2, "one alert (deduplicated) and one EOM");
        assert_eq!(events[0]["event"], "RWT");
        assert_eq!(events[0]["station"], "WABC/FM"); // padding trimmed
        assert_eq!(events[1]["type"], "eom");
    }

    #[test]
    fn a_malformed_header_is_rejected() {
        assert!(parse_header("ZCZC-WX-TOR-039173+0030-1421737-KCLE/NWS-").is_none()); // 2-char org
        assert!(parse_header("ZCZC-WXR-TOR-03917+0030-1421737-KCLE/NWS-").is_none()); // 5-digit area
        assert!(parse_header("ZCZC-WXR-TOR-039173+0030-14217-KCLE/NWS-").is_none()); // short issue time
        assert!(classify("HELLO WORLD").is_none());
    }
}
