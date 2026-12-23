//! Pulse and bit files from other tools, read for decoding only (nothing is written back):
//! Flipper Zero `.sub` RAW captures and URH bit exports (`.proto`/`.proto.xml`, or text with
//! one message of bits or hex per line).

use crate::decoders::{self, Decoded, Guess};
use crate::frontend::MIN_PULSES;
use crate::{fsk, tpms};

/// A gap this long ends a burst, as in the live decoder (µs).
pub const MAX_GAP_US: u32 = 10_000;

/// A Flipper Zero `.sub` RAW file: its frequency (Hz, if given) and its bursts as pulse trains
/// (µs, mark first, ending with a closing gap of [`MAX_GAP_US`]).
pub fn flipper_sub(text: &str) -> Result<(Option<f64>, Vec<Vec<u32>>), String> {
    let mut freq = None;
    let mut raw: Vec<i64> = Vec::new();
    let mut is_raw = false;
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        match k.trim() {
            "Filetype" if !v.contains("SubGhz") => return Err("not a Flipper Sub-GHz file".into()),
            "Frequency" => freq = v.trim().parse().ok(),
            "Protocol" => is_raw = v.trim() == "RAW",
            "RAW_Data" => {
                for t in v.split_whitespace() {
                    raw.push(t.parse().map_err(|_| format!("bad RAW_Data value '{t}'"))?);
                }
            }
            _ => {}
        }
    }
    if !is_raw {
        return Err("only RAW Sub-GHz files hold pulses; this one stores a decoded key".into());
    }
    Ok((freq, split(&raw)))
}

/// Signed durations (positive high, negative low; neighbours of one sign merged) → bursts.
fn split(raw: &[i64]) -> Vec<Vec<u32>> {
    let mut runs: Vec<(bool, u64)> = Vec::new();
    for &v in raw.iter().filter(|v| **v != 0) {
        let (hi, us) = (v > 0, v.unsigned_abs());
        match runs.last_mut() {
            Some(r) if r.0 == hi => r.1 += us,
            _ => runs.push((hi, us)),
        }
    }
    let mut out = Vec::new();
    let mut cur: Vec<u32> = Vec::new();
    for (hi, us) in runs {
        let us = us.min(u32::MAX as u64) as u32;
        if hi {
            cur.push(us);
        } else if !cur.is_empty() {
            if us >= MAX_GAP_US {
                cur.push(MAX_GAP_US);
                out.push(std::mem::take(&mut cur));
            } else {
                cur.push(us);
            }
        }
    }
    if !cur.is_empty() {
        cur.push(MAX_GAP_US);
        out.push(cur);
    }
    out.retain(|p| p.len() >= MIN_PULSES);
    out
}

/// URH bit messages: the `bits="…"` of each message in a `.proto` XML file, or text lines of
/// 0/1 (or of hex digits). Blank lines and lines starting with `#` are skipped.
pub fn urh_bits(text: &str) -> Result<Vec<Vec<bool>>, String> {
    let mut out = Vec::new();
    if text.trim_start().starts_with('<') {
        for part in text.split("bits=\"").skip(1) {
            let bits = part.split('"').next().unwrap_or("");
            out.push(super::parse_bits(bits).ok_or_else(|| format!("bad bits '{bits}'"))?);
        }
    } else {
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let bits = if line.chars().all(|c| c == '0' || c == '1' || c.is_whitespace()) { super::parse_bits(line) } else { super::parse_bits(&format!("0x{line}")) };
            out.push(bits.ok_or_else(|| format!("not bits or hex: '{line}'"))?);
        }
    }
    if out.is_empty() {
        return Err("no messages in the file".into());
    }
    Ok(out)
}

/// Bits as an NRZ pulse train at `bit_us` per bit (leading zeros dropped), so bit files can go
/// through the pulse decoders. Empty if there is no 1.
pub fn nrz_pulses(bits: &[bool], bit_us: u32) -> Vec<u32> {
    let Some(start) = bits.iter().position(|&b| b) else { return Vec::new() };
    let mut p: Vec<u32> = Vec::new();
    let mut level = true;
    for &b in &bits[start..] {
        if b != level || p.is_empty() {
            level = b;
            p.push(0);
        }
        *p.last_mut().unwrap() += bit_us;
    }
    if level {
        p.push(MAX_GAP_US);
    } else {
        *p.last_mut().unwrap() = MAX_GAP_US;
    }
    p
}

/// What the 433/868 MHz decoders make of one pulse train: the devices they read, or, if none,
/// the closest protocols by timing and an FSK-style bit frame.
pub struct Outcome {
    pub decoded: Vec<Decoded>,
    pub guess: Vec<Guess>,
    pub frame: Option<fsk::Frame>,
}

pub fn decode(pulses: &[u32], key: &tpms::Key) -> Outcome {
    let decoded = decoders::decode_all(pulses, &[], key);
    let (guess, frame) = if decoded.is_empty() { (decoders::identify(pulses), fsk::analyse(pulses)) } else { (Vec::new(), None) };
    Outcome { decoded, guess, frame }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flipper_raw_file() {
        let pulse: String = (0..30).map(|i| if i % 2 == 0 { "400 -800 " } else { "1200 -400 " }).collect();
        let text = format!("Filetype: Flipper SubGhz RAW File\nVersion: 1\nFrequency: 433920000\nPreset: FuriHalSubGhzPresetOok650Async\nProtocol: RAW\nRAW_Data: -5000 {pulse}-15000\nRAW_Data: 300 200 -100 {pulse}-20000\n");
        let (f, bursts) = flipper_sub(&text).unwrap();
        assert_eq!(f, Some(433_920_000.0));
        assert_eq!(bursts.len(), 2);
        assert_eq!(bursts[0].len(), 60);
        assert_eq!(&bursts[0][..4], &[400, 800, 1200, 400]);
        assert_eq!(bursts[0][59], MAX_GAP_US);
        // Values of one sign in a row are one run.
        assert_eq!(&bursts[1][..3], &[500, 100, 400]);
        assert!(flipper_sub("Filetype: Flipper SubGhz Key File\nProtocol: Princeton\nKey: 00 11\n").is_err());
        assert!(flipper_sub("Filetype: Flipper NFC device\n").is_err());
        assert!(flipper_sub("Filetype: Flipper SubGhz RAW File\nProtocol: RAW\nRAW_Data: 1 x\n").is_err());
    }

    #[test]
    fn urh_exports() {
        let xml = r#"<?xml version="1.0"?><protocol><messages><message bits="1010" pause="0"/><message bits="0011" pause="10"/></messages></protocol>"#;
        assert_eq!(urh_bits(xml).unwrap(), vec![vec![true, false, true, false], vec![false, false, true, true]]);
        assert_eq!(urh_bits("# exported\n0101\n\nA5\n").unwrap()[1], super::super::parse_bits("0xA5").unwrap());
        assert!(urh_bits("").is_err() && urh_bits("xyz\n").is_err());
        assert_eq!(nrz_pulses(&super::super::parse_bits("0011101").unwrap(), 100), vec![300, 100, 100, MAX_GAP_US]);
        assert!(nrz_pulses(&[false, false], 100).is_empty());
    }
}
