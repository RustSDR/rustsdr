//! Car tyre-pressure sensors (TPMS) on 433.92 / 315 MHz, built from `docs/specs/tpms.md` (the §
//! numbers below are the spec's). Receive only.
//!
//! Burst → line bits at the sensor's half-bit clock (mark = 1; FSK: the higher tone) → sync search
//! anywhere in the burst, both polarities for FSK sensors → MC-A / MC-B / DMC / zero-bit Manchester
//! → field layout and check. The entries in [`PROTOCOLS`] run after the other ISM decoders, CRC
//! checked sensors before XOR / sum ones, 2-bit checks last (§6).
//!
//! Privacy (§1): a sensor ID follows one car for years. The router swaps it for [`hide_id`]'s keyed
//! hash (key new for every receiver, never stored) before a decode leaves the decoder; values carry
//! no ID bits and the plugin sends no pulses for TPMS decodes.
//!
//! shortcut: the per-frame counters (Citroën/Hyundai repeat, TRW sequence, Mercedes and Gear Hive
//! counters) are left out of the values, so that the plugin folds a burst's copies into one event.

use crate::decoders::{Decoded, Proto, Timing::{Any, Pwm}, bytes, p, synth::bits_of, word};
use serde_json::json;
use std::hash::BuildHasher;

/// Hashes a tyre-sensor ID to a short code so the raw ID never leaves the decoder. Ephemeral by
/// default: a random key, new every run, never stored, so a sensor cannot be followed across
/// sessions. With the follower warning opted in, a stable key (the install salt) is used instead,
/// so a sensor keeps one code and can be matched at the user's different places.
pub enum Key {
    Ephemeral(std::collections::hash_map::RandomState),
    Stable([u8; 32]),
}

impl Default for Key {
    fn default() -> Self {
        Self::new()
    }
}

impl Key {
    /// A random, never-stored key (strongest privacy).
    pub fn new() -> Self {
        Key::Ephemeral(std::collections::hash_map::RandomState::new())
    }

    /// A stable key from the install salt (64 hex digits); falls back to [`Key::new`] when absent or
    /// malformed. Only for the opted-in follower warning.
    pub fn from_salt(hex: Option<&str>) -> Self {
        match hex.and_then(salt32) {
            Some(s) => Key::Stable(s),
            None => Key::new(),
        }
    }

    /// The 24-bit code for a sensor's protocol and raw ID.
    fn code(&self, proto: &str, id: &str) -> u32 {
        match self {
            Key::Ephemeral(r) => (r.hash_one((proto, id)) & 0xFF_FFFF) as u32,
            Key::Stable(salt) => {
                use sha2::{Digest, Sha256};
                let d = Sha256::new().chain_update(salt).chain_update(proto).chain_update([0]).chain_update(id).finalize();
                u32::from_be_bytes([0, d[0], d[1], d[2]])
            }
        }
    }
}

/// 64 hex digits → 32 bytes.
fn salt32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// A TPMS decode's raw ID → 6 hex digits of a keyed hash of protocol and ID (§1). Others unchanged.
pub(crate) fn hide_id(key: &Key, mut d: Decoded) -> Decoded {
    if d.protocol.starts_with("tpms_") && !d.id.is_empty() {
        d.id = format!("{:06X}", key.code(d.protocol, &d.id));
    }
    d
}

const MC: &[(usize, usize)] = &[(60, 420)];
const LONG: &[(usize, usize)] = &[(60, 1024)];
const MID: &[(usize, usize)] = &[(40, 260)];
const SHORT: &[(usize, usize)] = &[(30, 140)];

/// Decoders in priority order (§6), then identify-only entries (§5.26).
pub static PROTOCOLS: &[Proto] = &[
    // CRC-checked.
    p("tpms_hyundai_vdo", MC, None, Pwm(52, 104), Some(hyundai_vdo)),
    p("tpms_renault", MC, None, Pwm(52, 104), Some(renault)),
    p("tpms_airpuxem", MC, None, Pwm(52, 104), Some(airpuxem)),
    p("tpms_abarth124", MC, None, Pwm(52, 104), Some(abarth_q85)),
    p("tpms_toyota", MID, None, Pwm(52, 104), Some(toyota)),
    p("tpms_kia", MC, None, Pwm(50, 100), Some(kia)),
    p("tpms_elantra2012", MC, None, Pwm(49, 98), Some(elantra2012)),
    p("tpms_honda", MC, None, Pwm(50, 100), Some(honda)),
    p("tpms_bmw", MID, None, Pwm(25, 50), Some(bmw)),
    p("tpms_bmw_g3", MID, None, Pwm(52, 104), Some(bmw_g3)),
    p("tpms_porsche", MID, None, Pwm(52, 104), Some(porsche)),
    p("tpms_jansite_solar", LONG, None, Pwm(51, 102), Some(jansite_solar)),
    p("tpms_schrader", SHORT, None, Any, Some(schrader)),
    p("tpms_schrader_fsk", MC, None, Pwm(52, 104), Some(schrader_fsk)),
    // Before the Schrader SMD3MA4 OOK slicer: that sensor's sync 0x555E also sits in Nissan's preamble.
    p("tpms_nissan", MID, None, Any, Some(nissan)),
    p("tpms_pmv107j", MID, None, Any, Some(pmv107j)),
    p("tpms_trw", MID, None, Pwm(52, 104), Some(trw)),
    p("tpms_mercedes", MID, None, Pwm(25, 50), Some(mercedes)),
    p("tpms_ave", MID, None, Any, Some(ave)),
    p("tpms_tyreguard400", MID, None, Any, Some(tyreguard400)),
    p("tpms_smartire", MID, None, Any, Some(smartire)),
    p("tpms_sefis_m3", MC, None, Pwm(52, 104), Some(sefis_m3)),
    p("tpms_schrader_motorcycle", MID, None, Any, Some(schrader_motorcycle)),
    // XOR / sum.
    p("tpms_citroen", MC, None, Pwm(52, 104), Some(citroen)),
    p("tpms_renault_0435r", MC, None, Pwm(52, 104), Some(renault_0435r)),
    p("tpms_abarth124", MC, None, Pwm(52, 104), Some(abarth_tg1c)),
    p("tpms_ford", MC, None, Pwm(52, 104), Some(ford)),
    p("tpms_truck", LONG, None, Pwm(52, 104), Some(truck)),
    p("tpms_schrader_eg53ma4", MID, None, Any, Some(schrader_eg53ma4)),
    p("tpms_gm", &[(60, 270)], None, Any, Some(gm)),
    p("tpms_steelmate", MC, None, Pwm(50, 100), Some(steelmate)),
    p("tpms_eezrv", MID, None, Pwm(50, 100), Some(eezrv)),
    // 2-bit checks and fixed bits only.
    p("tpms_schrader_smd3ma4", SHORT, None, Any, Some(schrader_smd3ma4)),
    p("tpms_schrader_mrxbc5a4", SHORT, None, Any, Some(schrader_mrxbc5a4)),
    p("tpms_valvecap_solar", LONG, None, Pwm(111, 222), Some(valvecap_solar)),
    p("tpms_gear_hive", MID, None, Any, Some(gear_hive)),
    p("tpms_jansite_ty588", MC, None, Pwm(51, 102), Some(jansite_ty588)),
    p("tpms_jansite_ty468", MID, None, Pwm(50, 100), Some(jansite_ty468)),
    // Identify only.
    p("tpms_jansite", MC, None, Pwm(52, 104), None),
    p("tpms_imars", MID, None, Pwm(50, 100), None),
];

// ---------------------------------------------------------------------------------------------
// Burst → bits (§2, §3)

#[derive(Clone, Copy, PartialEq)]
enum Code {
    /// MC-A: `10` → 1, `01` → 0.
    A,
    /// MC-B: `01` → 1, `10` → 0.
    B,
    /// Differential Manchester: change mid-cell → 0, none → 1; a cell must start with a change.
    D,
}

/// Line bits (mark = 1) at the clock fitted near `nominal` µs (§3.2: the mean of the 1-T runs, within
/// ±15 %): one idle gap half-bit before the first mark (lost by the front end, §3.3), the runs, and
/// 3 half-bits of the closing gap (§3.1). `invert` flips all of them (FSK polarity, §3.4).
pub(crate) fn line(p: &[u32], nominal: f64, invert: bool) -> Option<Vec<bool>> {
    let (_, runs) = p.split_last()?;
    let ones: Vec<f64> = runs.iter().map(|&w| w as f64).filter(|w| (w / nominal - 1.0).abs() < 0.4).collect();
    if ones.len() < 8 {
        return None;
    }
    let t = ones.iter().sum::<f64>() / ones.len() as f64;
    if (t / nominal - 1.0).abs() > 0.15 {
        return None;
    }
    let mut l = vec![invert];
    for (i, &w) in runs.iter().enumerate() {
        l.extend(std::iter::repeat_n((i % 2 == 0) != invert, ((w as f64 / t).round() as usize).clamp(1, 64)));
    }
    l.extend([invert; 3]);
    Some(l)
}

/// Data bits from line bit `at` until the coding breaks.
fn decode(l: &[bool], at: usize, code: Code) -> Vec<bool> {
    match code {
        Code::D => (at..)
            .step_by(2)
            .take_while(|&i| i > 0 && i + 1 < l.len() && l[i] != l[i - 1])
            .map(|i| l[i] == l[i + 1])
            .collect(),
        _ => l[at..].as_chunks::<2>().0.iter().take_while(|c| c[0] != c[1]).map(|c| c[(code == Code::B) as usize]).collect(),
    }
}

/// Data after every match of the line pattern `sync` anywhere in the burst (§3.3), decoded from
/// `back` line bits before the match's end; nominal polarity first, then inverted if `fsk` (§3.4, §3.5).
fn frames(p: &[u32], t: f64, fsk: bool, sync: &[bool], back: usize, code: Code) -> Vec<Vec<bool>> {
    let mut out = Vec::new();
    for invert in [false, true].into_iter().take(1 + fsk as usize) {
        let Some(l) = line(p, t, invert) else { break };
        for end in sync.len()..=l.len() {
            if l[end - sync.len()..end] == *sync {
                out.push(decode(&l, end - back, code));
            }
        }
    }
    out
}

/// Zero-bit Manchester from the start of the burst (§2 ZB): the idle half-bit is data bit 0's first half.
fn zb(p: &[u32], t: f64) -> Option<Vec<bool>> {
    Some(decode(&line(p, t, false)?, 0, Code::A))
}

/// The first frame whose bits `r`, as bytes, are not all zero and pass `ok`.
fn first(frames: Vec<Vec<bool>>, r: std::ops::Range<usize>, ok: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    frames
        .into_iter()
        .filter(|f| f.len() >= r.end)
        .map(|f| bytes(&f[r.clone()]))
        .find(|b| b.iter().any(|&x| x != 0) && ok(b))
}

/// §5.1: FSK, T 52 µs, MC-A after the last `n` line bits of the 0x55…56 preamble.
fn vdo(p: &[u32], n: usize) -> Vec<Vec<bool>> {
    frames(p, 52.0, true, &bits_of(0x5555_5555_5555_5556, 64)[64 - n..], 0, Code::A)
}

// ---------------------------------------------------------------------------------------------
// Checks and output

fn crc8(data: &[u8], poly: u8, init: u8) -> u8 {
    data.iter().fold(init, |mut c, &b| {
        c ^= b;
        for _ in 0..8 {
            c = if c & 0x80 != 0 { (c << 1) ^ poly } else { c << 1 };
        }
        c
    })
}

use crate::weather::xor;
use sdr_dsp::crc::crc16;

fn sum(d: &[u8]) -> u8 {
    d.iter().fold(0u8, |a, &b| a.wrapping_add(b))
}

const PSI: f64 = 6.894757;

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn id(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// A decode with the raw ID (hashed by the router) and `pressure_kpa` / `temperature_c` (§7).
fn tpms(proto: &'static str, id: String, kpa: Option<f64>, temp_c: Option<f64>) -> Decoded {
    let mut d = Decoded::new(proto, id);
    if let Some(k) = kpa {
        d = d.value("pressure_kpa", json!(r1(k)));
    }
    if let Some(t) = temp_c {
        d = d.value("temperature_c", json!(r1(t)));
    }
    d
}

fn with_psi(d: Decoded, psi: f64) -> Decoded {
    d.value("pressure_psi", json!(r1(psi)))
}

// ---------------------------------------------------------------------------------------------
// Sensors (§5)

/// §5.2/§5.3 layout: state, ID 32, flags/repeat, pressure, temperature − 50, battery?, check.
fn vdo10(proto: &'static str, b: &[u8], kpa_per: f64) -> Decoded {
    tpms(proto, id(&b[1..5]), Some(b[6] as f64 * kpa_per), Some(b[7] as f64 - 50.0))
        .value("state", json!(b[0]))
        .value("flags", json!(b[5] >> 4))
        .value("maybe_battery", json!(b[8]))
}

/// §5.3: CRC-8(0x07, 0xAA) over b0…b8.
fn hyundai_vdo(p: &[u32]) -> Option<Decoded> {
    let b = first(vdo(p, 32), 0..80, |b| crc8(&b[..9], 0x07, 0xAA) == b[9])?;
    Some(vdo10("tpms_hyundai_vdo", &b, 1.375))
}

/// §5.2: XOR of b1…b9; the same frame from a Jeep has twice the pressure scale.
fn citroen(p: &[u32]) -> Option<Decoded> {
    let b = first(vdo(p, 16), 0..80, |b| xor(&b[1..10]) == 0 && b[6] != 0 && b[7] != 0)?;
    Some(vdo10("tpms_citroen", &b, 1.364).value("pressure_kpa_if_jeep", json!(r1(b[6] as f64 * 2.728))))
}

/// §5.4: 10-bit pressure × 0.75 kPa, little-endian 24-bit ID, CRC-8(0x07, 0) over b0…b7.
fn renault(p: &[u32]) -> Option<Decoded> {
    let b = first(vdo(p, 16), 0..72, |b| crc8(&b[..8], 0x07, 0) == b[8])?;
    let kpa = (((b[0] as u16 & 3) << 8) | b[1] as u16) as f64 * 0.75;
    Some(tpms("tpms_renault", id(&[b[5], b[4], b[3]]), Some(kpa), Some(b[2] as f64 - 30.0)).value("flags", json!(b[0] >> 2)))
}

/// §5.5: XOR of b0…b8, flags 0xC0/0xD0, tick rule.
fn renault_0435r(p: &[u32]) -> Option<Decoded> {
    let b = first(vdo(p, 16), 0..72, |b| {
        xor(b) == 0 && matches!(b[3], 0xC0 | 0xD0) && (b[8] == 0 || (b[8] & 0x80 != 0 && b[8] & 0x7F <= 30))
    })?;
    let mut d = tpms("tpms_renault_0435r", id(&[b[2], b[1], b[0]]), Some(b[4] as f64 / 0.75), Some(b[5] as f64 - 50.0))
        .value("flags", json!(b[3]))
        .value("tick", json!(b[8] & 0x7F));
    // 255 = overflow (fast).
    if b[6] != 255 {
        d = d.value("acceleration_ms2", json!(b[6] as u32 * 5));
    }
    Some(d)
}

/// §5.6: sum of b0…b6, and only the known mode bits.
fn ford(p: &[u32]) -> Option<Decoded> {
    let b = first(vdo(p, 16), 0..64, |b| {
        sum(&b[..7]) == b[7] && matches!(b[6] & 0x4C, 0x08 | 0x04 | 0x44) && b[6] & 0x90 == 0
    })?;
    let psi = ((((b[6] & 0x20) as u16) << 3) | b[4] as u16) as f64 * 0.25;
    let temp = (b[5] & 0x80 == 0).then(|| (b[5] & 0x7F) as f64 - 56.0);
    let d = tpms("tpms_ford", id(&b[..4]), Some(psi * PSI), temp)
        .value("moving", json!(b[6] & 0x40 != 0))
        .value("learn", json!(b[6] & 0x08 != 0));
    Some(with_psi(d, psi))
}

/// §5.7 Q85 (96 bits): XOR of b0…b8 and CRC-16(0x1021, 0xFFFF) over b0…b9, low byte first.
fn abarth_q85(p: &[u32]) -> Option<Decoded> {
    let b = first(vdo(p, 24), 0..96, |b| {
        xor(&b[..9]) == 0
            && crc16(&b[..10], 0x1021, 0xFFFF) == u16::from_le_bytes([b[10], b[11]])
            && (35..=135).contains(&b[6])
    })?;
    let d = tpms("tpms_abarth124", id(&b[..4]), Some(b[5] as f64 * 3.0), Some(b[6] as f64 - 55.0));
    Some(d.value("status", json!(b[7])).value("model", json!("Q85")))
}

/// §5.7 TG1C (72 bits): XOR of b0…b8, temperature −50…125 °C.
fn abarth_tg1c(p: &[u32]) -> Option<Decoded> {
    let b = first(vdo(p, 24), 0..72, |b| xor(b) == 0 && b[6] <= 175)?;
    let d = tpms("tpms_abarth124", id(&b[..4]), Some(b[5] as f64 * 1.38), Some(b[6] as f64 - 50.0));
    Some(d.value("status", json!(b[7])).value("model", json!("TG1C")))
}

/// §5.19: 4-bit state, then 9 bytes with XOR 0.
/// shortcut: matches the last 64 of the 232 preamble line bits; temperature read as signed (spec
/// open question 7). Check both against a capture.
fn truck(p: &[u32]) -> Option<Decoded> {
    let b = first(vdo(p, 64), 4..76, |b| xor(b) == 0 && b[..4] != [0; 4])?;
    let f = b[5] >> 4;
    let kpa = (((b[5] as u16 & 15) << 8) | b[6] as u16) as f64;
    let d = tpms("tpms_truck", id(&b[..4]), Some(kpa), Some(b[7] as i8 as f64));
    Some(d.value("wheel", json!(b[4])).value("pressure_alert", json!(f & 4 != 0)).value("battery_low", json!(f & 3 == 0)))
}

/// §5.20: nibble 0x5, then 10 bytes, CRC-8(0x2F, 0xAA) over b0…b7.
fn airpuxem(p: &[u32]) -> Option<Decoded> {
    let fr = vdo(p, 24).into_iter().filter(|f| f.len() >= 4 && word(&f[..4]) == 5).collect();
    let b = first(fr, 4..84, |b| crc8(&b[..8], 0x2F, 0xAA) == b[8])?;
    let raw = ((b[4] as u16 >> 7) << 8) | (((b[4] as u16 >> 3) & 1) << 9) | b[5] as u16;
    let d = tpms("tpms_airpuxem", id(&b[..4]), Some(raw as f64 - 100.0), Some(b[6] as i8 as f64));
    Some(
        d.value("wheel", json!(b[4] & 7))
            .value("flags", json!((b[4] >> 4) & 7))
            .value("battery_v", json!((b[7] as f64 * 2.0).round() / 100.0)),
    )
}

/// §5.8: DMC after `10101001111`; inverted pressure copy and CRC-8(0x07, 0x80).
fn toyota(p: &[u32]) -> Option<Decoded> {
    let f = frames(p, 52.0, true, &bits_of(0b101_0100_1111, 11), 0, Code::D).into_iter().find(|f| {
        f.len() >= 72 && {
            let b = bytes(&f[..72]);
            crc8(&b[..8], 0x07, 0x80) == b[8] && word(&f[56..64]) as u8 == !(word(&f[33..41]) as u8)
        }
    })?;
    let psi = word(&f[33..41]) as f64 * 0.25 - 7.0;
    let status = ((f[32] as u64) << 7) | word(&f[49..56]);
    let d = tpms("tpms_toyota", format!("{:08X}", word(&f[..32])), Some(psi * PSI), Some(word(&f[41..49]) as f64 - 40.0));
    Some(with_psi(d.value("status", json!(status)), psi))
}

/// §5.9: MC-B after 0xED71. The 5 check bits followed by `000` must equal CRC-8(0x07, 0x76) over
/// bits 0–63 (spec open question 2: the stricter rule the real captures met).
fn kia(p: &[u32]) -> Option<Decoded> {
    let f = frames(p, 50.0, true, &bits_of(0xED71, 16), 0, Code::B)
        .into_iter()
        .find(|f| f.len() >= 69 && crc8(&bytes(&f[..64]), 0x07, 0x76) == (word(&f[64..69]) as u8) << 3)?;
    let psi = word(&f[4..12]) as f64 / 5.0;
    let d = tpms("tpms_kia", format!("{:08X}", word(&f[20..52])), Some(psi * PSI), Some(word(&f[12..20]) as f64 - 50.0));
    Some(with_psi(d, psi))
}

/// §5.10: MC-B after 0x7155, CRC-8(0x07, 0) over b0…b6.
fn elantra2012(p: &[u32]) -> Option<Decoded> {
    let b = first(frames(p, 49.0, true, &bits_of(0x7155, 16), 0, Code::B), 0..64, |b| crc8(&b[..7], 0x07, 0) == b[7])?;
    let d = tpms("tpms_elantra2012", id(&b[2..6]), Some(b[0] as f64 + 60.0), Some(b[1] as f64 - 50.0));
    Some(
        d.value("storage", json!(b[6] & 4 != 0))
            .value("battery_low", json!(b[6] & 2 != 0))
            .value("triggered", json!(b[6] & 1 != 0)),
    )
}

/// §5.23: MC-B after a fixed 23-bit marker, CRC-8(0x07, 0); 0 < pressure < 50 is Elantra's.
fn honda(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 50.0, true, &bits_of(0b110_1101_0111_0001_1010_1010, 23), 0, Code::B);
    let b = first(fr, 0..64, |b| crc8(&b[..7], 0x07, 0) == b[7] && !(1..50).contains(&b[0]))?;
    let psi = b[0] as f64 * 0.2;
    let d = tpms("tpms_honda", id(&b[2..6]), Some(psi * PSI), Some(b[1] as f64 - 50.0));
    Some(with_psi(d.value("flags", json!(b[6])), psi))
}

/// §5.11: T 25 µs, MC-A after 0xAA59; 11 bytes (BMW) or 8 (Audi alert), CRC-8(0x2F, 0xAA) residual 0.
fn bmw(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 25.0, true, &bits_of(0xAA59, 16), 0, Code::A);
    let ok = |b: &[u8]| crc8(b, 0x2F, 0xAA) == 0;
    let b = first(fr.clone(), 0..88, ok).or_else(|| first(fr, 0..64, ok))?;
    let mut d = tpms("tpms_bmw", id(&b[1..5]), Some(b[5] as f64 * 2.45), Some(b[6] as f64 - 52.0)).value("brand", json!(b[0]));
    if b.len() == 11 {
        d = d.value("flags1", json!(b[7])).value("flags2", json!(b[8])).value("flags3", json!(b[9]));
        if b[0] == 0x03 {
            d = d.value("nominal_kpa", json!(r1(b[9] as f64 * 2.45)));
        }
    }
    Some(d)
}

/// §5.12: DMC after 0xCCCD; 11 bytes (Gen3) or 10 (Gen2), CRC-16(0x1021, 0) residual 0.
fn bmw_g3(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 52.0, true, &bits_of(0xCCCD, 16), 0, Code::D);
    let ok = |b: &[u8]| crc16(b, 0x1021, 0) == 0;
    let b = first(fr.clone(), 0..88, ok).or_else(|| first(fr, 0..80, ok))?;
    let mut d = tpms("tpms_bmw_g3", id(&b[..4]), Some((b[4] as f64 - 43.0) * 2.5), Some(b[5] as f64 - 40.0))
        .value("flags1", json!(b[6]))
        .value("flags2", json!(b[7]));
    if b.len() == 11 {
        d = d.value("flags3", json!(b[8]));
    }
    Some(d)
}

/// §5.13: DMC after the 20-bit preamble tail (either polarity), CRC-16(0x1021, 0xFFFF) residual 0.
fn porsche(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 52.0, true, &bits_of(0x3_3332, 20), 0, Code::D);
    let b = first(fr, 0..80, |b| crc16(b, 0x1021, 0xFFFF) == 0)?;
    let d = tpms("tpms_porsche", id(&b[..4]), Some((b[4] as u32 * 5 / 2) as f64 - 100.0), Some(b[5] as f64 - 40.0));
    Some(d.value("status", json!(u16::from_be_bytes([b[6], b[7]]))))
}

/// §5.14: OOK zero-bit Manchester, exactly 68 bits: `0111`, then 8 bytes with CRC-8(0x07, 0xF0).
fn schrader(p: &[u32]) -> Option<Decoded> {
    let f = zb(p, 120.0)?;
    if f.len() != 68 || word(&f[..4]) != 0b0111 {
        return None;
    }
    let b = bytes(&f[4..]);
    if b[0] >> 4 != 0xF || crc8(&b[..7], 0x07, 0xF0) != b[7] {
        return None;
    }
    let d = tpms("tpms_schrader", format!("{:07X}", word(&f[16..44])), Some(b[5] as f64 * 2.5), Some(b[6] as f64 - 50.0));
    Some(d.value("flags", json!(word(&f[8..16]))))
}

/// §5.15: exactly 120 bits, 40-bit lead-in, 10 bytes with sum; temperature in °F.
/// b0…b3 (flags, maybe more ID bits) are not shown.
fn schrader_eg53ma4(p: &[u32]) -> Option<Decoded> {
    let f = zb(p, 123.0)?;
    if f.len() != 120 {
        return None;
    }
    let b = bytes(&f[40..]);
    if sum(&b[..9]) != b[9] || [b[1], b[2], b[4], b[5], b[7], b[8]] == [0; 6] {
        return None;
    }
    let d = tpms("tpms_schrader_eg53ma4", id(&b[4..7]), Some(b[7] as f64 * 2.5), Some((b[8] as f64 - 32.0) * 5.0 / 9.0));
    Some(d.value("temperature_f", json!(b[8])))
}

/// §5.16: OOK MC-A after 0x555E, whose last 2 line bits are the fixed leading 1; 38 bits, 2-bit
/// sum check. One wire format, two pressure scales: both are given, no `pressure_kpa`.
fn schrader_smd3ma4(p: &[u32]) -> Option<Decoded> {
    let f = frames(p, 120.0, false, &bits_of(0x555E, 16), 2, Code::A).into_iter().find(|f| {
        f.len() >= 38 && f[1..38].iter().any(|&x| x) && f[..38].chunks(2).map(word).sum::<u64>() % 4 == 1
    })?;
    let raw = word(&f[28..36]) as f64;
    Some(
        Decoded::new("tpms_schrader_smd3ma4", format!("{:06X}", word(&f[4..28])))
            .value("flags", json!(word(&f[1..4])))
            .value("pressure_psi_smd3ma4", json!(r1(raw * 0.2)))
            .value("pressure_psi_nis315g3", json!(r1(raw * 0.25))),
    )
}

/// §5.17: exactly 61 bits starting 0x7FFF; parity-count check plus plausibility.
fn schrader_mrxbc5a4(p: &[u32]) -> Option<Decoded> {
    let f = zb(p, 123.0)?;
    if f.len() != 61 || word(&f[..16]) != 0x7FFF {
        return None;
    }
    let (sensor, kpa, temp) = (word(&f[19..43]), word(&f[43..52]), word(&f[54..61]) as i64 - 50);
    let c = &f[19..54];
    let n = c.iter().filter(|&&b| b).count();
    let e = c.iter().step_by(2).filter(|&&b| b).count();
    let ok = (e + 2 * n + 3) % 4 == word(&f[52..54]) as usize;
    if !ok || sensor == 0 || sensor == 0xFF_FFFF || kpa > 450 || !(-40..=85).contains(&temp) {
        return None;
    }
    let d = tpms("tpms_schrader_mrxbc5a4", format!("{sensor:06X}"), Some(kpa as f64), Some(temp as f64));
    Some(d.value("flags", json!(word(&f[16..19]))))
}

/// §5.24: OOK zero-bit Manchester, exactly 130 bits: 6 zero bytes, flags 16, ID 40, pressure,
/// temperature, sum of b6…b14.
fn gm(p: &[u32]) -> Option<Decoded> {
    let f = zb(p, 120.0)?;
    if f.len() != 130 {
        return None;
    }
    let b = bytes(&f[..128]);
    if b[..6] != [0; 6] || sum(&b[6..15]) != b[15] || b[6..15] == [0; 9] {
        return None;
    }
    let flags = u16::from_be_bytes([b[6], b[7]]);
    let d = tpms("tpms_gm", id(&b[8..13]), Some(b[13] as f64 * 2.75), Some(b[14] as f64 - 60.0));
    Some(d.value("flags", json!(flags)).value("battery_low", json!(flags & 0x20 != 0)).value("learn", json!(flags & 0x103 == 0)))
}

/// §5.18: decoded sync 0xDD33 (line 0xA6A65A), CRC-16(0x8005, 0) over b2…b8, high byte first.
fn jansite_solar(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 51.0, true, &bits_of(0xA6A65A, 24), 24, Code::A);
    let b = first(fr, 0..88, |b| b[..2] == [0xDD, 0x33] && crc16(&b[2..9], 0x8005, 0) == u16::from_be_bytes([b[9], b[10]]))?;
    let d = tpms("tpms_jansite_solar", id(&b[2..5]), Some(b[7] as f64 * 1.6), Some(b[6] as f64 - 55.0));
    Some(d.value("flags", json!(b[5])))
}

/// §5.21: T 100 µs, DMC after `111110`; inverted pressure copy, CRC-8(0x13, 0) over 6 zero bits + bits 0–57.
fn pmv107j(p: &[u32]) -> Option<Decoded> {
    let f = frames(p, 100.0, true, &bits_of(0b11_1110, 6), 0, Code::D).into_iter().find(|f| {
        f.len() >= 66 && {
            let c: Vec<bool> = [false; 6].iter().chain(&f[..58]).copied().collect();
            crc8(&bytes(&c), 0x13, 0) == word(&f[58..66]) as u8 && word(&f[42..50]) as u8 == !(word(&f[34..42]) as u8)
        }
    })?;
    let kpa = (word(&f[34..42]) as f64 - 40.0) * 2.48;
    let d = tpms("tpms_pmv107j", format!("{:07X}", word(&f[..28])), Some(kpa), Some(word(&f[50..58]) as f64 - 40.0));
    Some(
        d.value("battery_low", json!(f[28]))
            .value("rapid_change", json!(f[32]))
            .value("self_test_failed", json!(f[33])),
    )
}

/// §5.22: zero-bit Manchester, decoded preamble 0x7FFF (FSK) or 0x0001 (OOK), 10 bytes with
/// CRC-8(0x07, 0) over b0…b8, then a nibble (4 = OEM).
fn trw(p: &[u32]) -> Option<Decoded> {
    let fsk = frames(p, 52.0, true, &synth::mca(&bits_of(0x7FFF, 16)), 0, Code::A);
    let ook = frames(p, 52.0, false, &synth::mca(&bits_of(0x0001, 16)), 0, Code::A);
    let f = fsk.into_iter().chain(ook).find(|f| {
        f.len() >= 80 && {
            let b = bytes(&f[..80]);
            crc8(&b[..9], 0x07, 0) == b[9] && b.iter().any(|&x| x != 0)
        }
    })?;
    let b = bytes(&f[..80]);
    let psi = b[6] as f64 * 0.4;
    let mut d = tpms("tpms_trw", id(&b[1..5]), Some(psi * PSI), Some(b[7] as f64 - 50.0))
        .value("mode", json!(b[0]))
        .value("flags", json!(b[5] >> 4))
        .value("parked", json!(b[8] == 0x0E));
    if f.len() >= 84 {
        d = d.value("oem", json!(word(&f[80..84]) == 4));
    }
    Some(with_psi(d, psi))
}

/// §5.25: T 25 µs, zero-bit Manchester, decoded preamble 0x002 (or 0xFF2), 10 bytes, CRC-8(0x2F, 0xAA).
fn mercedes(p: &[u32]) -> Option<Decoded> {
    let fr = [0x002, 0xFF2].into_iter().flat_map(|s| frames(p, 25.0, true, &synth::mca(&bits_of(s, 12)), 0, Code::A)).collect();
    let b = first(fr, 0..80, |b| matches!(b[0], 0x83 | 0xA3) && crc8(&b[..9], 0x2F, 0xAA) == b[9])?;
    let psi = b[5] as f64 / 2.75;
    let d = tpms("tpms_mercedes", id(&b[1..5]), Some(psi * PSI), Some(b[6] as f64 - 51.0))
        .value("moving", json!(b[0] == 0xA3))
        .value("flags", json!(b[7] >> 5))
        .value("status", json!(b[8]));
    Some(with_psi(d, psi))
}

/// §5.26 AVE: T 100 µs, DMC after 0xCCCCCCCD, CRC-8(0x31, 0xFF); pressure scale by mode.
fn ave(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 100.0, true, &bits_of(0xCCCC_CCCD, 32), 0, Code::D);
    let b = first(fr, 0..64, |b| crc8(&b[..7], 0x31, 0xFF) == b[7])?;
    let mode = b[6] >> 6;
    let (ratio, offset) = [(2.352, 47.0), (2.352, 0.0), (5.491, 18.2), (5.491, 0.0)][mode as usize];
    let d = tpms("tpms_ave", id(&b[..4]), Some((b[4] as f64 - offset) * ratio), Some(b[5] as f64 - 50.0));
    Some(d.value("mode", json!(mode)).value("battery_low", json!((b[6] >> 3) & 7 == 7)).value("flags", json!(b[6] & 7)))
}

/// §5.26 Steelmate: zero-bit Manchester from decoded 0x00007F; the next 6 bytes inverted and
/// bit-reversed are ID 16, pressure, temperature, battery, sum.
/// shortcut: the row length (72/73/208/209 bits) is not checked; add it if noise gets through.
fn steelmate(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 50.0, true, &synth::mca(&bits_of(0x00_007F, 24)), 0, Code::A);
    let t = fr
        .into_iter()
        .filter(|f| f.len() >= 48)
        .map(|f| bytes(&f[..48]).iter().map(|x| (!x).reverse_bits()).collect::<Vec<u8>>())
        .find(|t| sum(&t[..5]).wrapping_add(1) == t[5])?;
    let d = tpms("tpms_steelmate", id(&t[..2]), Some(t[2] as f64 * 3.125), Some(t[3] as f64 - 50.0));
    Some(match t[4] {
        0xFF => d.value("fast_leak", json!(true)),
        0xFE => d.value("slow_leak", json!(true)),
        v => d.value("battery_mv", json!(3900 - 10 * v as i32)),
    })
}

/// §5.26 EezTire: OOK, MC-B over the whole row, exactly 80 bits: 0x0000, check, 7 bytes.
fn eezrv(p: &[u32]) -> Option<Decoded> {
    let f = decode(&line(p, 50.0, false)?, 1, Code::B);
    if f.len() != 80 {
        return None;
    }
    let r = bytes(&f);
    let b = &r[3..];
    let mut s = b.iter().map(|&x| x as u32).sum::<u32>();
    if s > 255 {
        s |= 0x80;
    }
    // iMars / TY468 frames: the same row read as MC-A has b7 = b0 and equal low nibbles in b0/b1.
    let i: Vec<u8> = r[2..].iter().map(|x| !x).collect();
    let imars = i[7] == i[0] && i[0] & 15 == i[1] & 15;
    if r[..2] != [0, 0] || s as u8 != r[2] || b[5] & 0x0F != 0 || b[6] & 0xDE != 0 || imars {
        return None;
    }
    let kpa = (((b[6] as u16 & 1) << 8) | b[3] as u16) as f64 * 2.5;
    let d = tpms("tpms_eezrv", id(&[b[2], b[1], b[0]]), Some(kpa), Some(b[4] as f64 - 50.0));
    Some(
        d.value("battery_low", json!(b[5] & 0x80 != 0))
            .value("inflating", json!(b[5] & 0x20 != 0))
            .value("fast_leak", json!(b[5] & 0x10 != 0)),
    )
}

/// §5.26 TyreGuard 400: OOK zero-bit Manchester, 88 bits from the 28-bit sync 0xFD5FD5F,
/// CRC-8(0x31, 0xDD) residual 0.
/// shortcut: pressure is given in kPa as the spec says the reference prints it, though its notes
/// say PSI; check against a real sensor.
fn tyreguard400(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 100.0, false, &synth::mca(&bits_of(0xFD5_FD5F, 28)), 56, Code::A);
    let b = first(fr, 0..88, |b| crc8(b, 0x31, 0xDD) == 0)?;
    let sensor = ((b[3] as u32 & 15) << 24) | ((b[4] as u32) << 16) | ((b[5] as u32) << 8) | b[6] as u32;
    let kpa = ((((b[9] as u16) >> 4) & 7) << 8) | b[7] as u16;
    let d = tpms("tpms_tyreguard400", format!("{sensor:07X}"), Some(kpa as f64), Some(b[8] as f64 - 40.0));
    Some(d.value("leak_ack", json!(b[9] & 8 != 0)).value("leak", json!(b[9] & 3)))
}

/// §5.26 SmarTire: OOK, T 167 µs, DMC after the sync, 6 bytes with CRC-7(0x45, 0x6F) residual 0;
/// a frame carries either pressure or temperature. A missing last bit is tried as 0 and 1.
/// shortcut: matches the sync's last 14 line bits, since its leading `00` is lost at a burst start.
fn smartire(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 167.0, false, &bits_of(0x32B4 & 0x3FFF, 14), 0, Code::D);
    let b = fr
        .into_iter()
        .flat_map(|f| match f.len() {
            47 => vec![[&f[..], &[false]].concat(), [&f[..], &[true]].concat()],
            n if n >= 48 => vec![f[..48].to_vec()],
            _ => vec![],
        })
        .map(|f| bytes(&f))
        .find(|b| crc8(b, 0x45 << 1, 0x6F << 1) >> 1 == 0 && b[1] >> 6 < 2)?;
    let v = b[0] as f64 - 40.0;
    let pressure = b[1] >> 6 == 0;
    let sensor = ((b[1] as u32 & 63) << 16) | ((b[2] as u32) << 8) | b[3] as u32;
    let d = tpms("tpms_smartire", format!("{sensor:06X}"), pressure.then_some(v * 2.5), (!pressure).then_some(v));
    Some(d.value("quick_inflate", json!(b[4] & 0x80 != 0)))
}

/// §5.26 Gear Hive: OOK zero-bit Manchester, decoded sync 0x2594, 9 whitened bytes; no CRC, only
/// fixed bits.
fn gear_hive(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 120.0, false, &synth::mca(&bits_of(0x2594, 16)), 0, Code::A);
    let q = fr
        .into_iter()
        .filter(|f| f.len() >= 72)
        .map(|f| {
            let r = bytes(&f[..72]);
            std::iter::once(r[0] ^ 0x94).chain(r.windows(2).map(|w| w[1] ^ w[0])).collect::<Vec<u8>>()
        })
        .find(|q| q[6] & 0x3C == 0x20 && q[7] & 0x3F == 0x35)?;
    let class = q[1] & 15;
    let kpa = q[5].wrapping_sub((80 + class as u32 * 64) as u8) as f64 * 6.25;
    let temp = 21 + 4 * (q[6] & 3) as i32 + (q[7] >> 6) as i32;
    Some(tpms("tpms_gear_hive", id(&q[2..5]), Some(kpa), Some(temp as f64)).value("class", json!(class)))
}

/// §5.26 Sefis M3: MC-A after 0x669996A6, CRC-16(0x1021, 0) over b0…b6. No known ID: `id` stays empty.
fn sefis_m3(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 52.0, true, &bits_of(0x6699_96A6, 32), 0, Code::A);
    let b = first(fr, 0..72, |b| crc16(&b[..7], 0x1021, 0) == u16::from_be_bytes([b[7], b[8]]))?;
    let kpa = [7, 4, 5, 2].iter().position(|&x| x == b[4] >> 5).map(|page| {
        ((page as f64 * 8192.0 + (b[4] & 31) as f64 * 256.0 + b[5] as f64 - 3584.0) / 102.4).max(0.0)
    });
    Some(tpms("tpms_sefis_m3", String::new(), kpa, Some(14.0 + (b[2].wrapping_add(b[5]) & 15) as f64)))
}

/// §5.26 Jansite TY588: MC-B after a 44-bit preamble; fixed relations only, no stable ID.
fn jansite_ty588(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 51.0, true, &bits_of(0x99A_A5A6_A9AA, 44), 0, Code::B);
    let values = |b: &[u8]| {
        let t = b[2].wrapping_add(b[5]) as f64 - 139.0;
        let kpa = (b[5].wrapping_add(b[6]) as f64 - 90.0) * 2.5;
        (kpa, t)
    };
    let b = first(fr, 0..64, |b| {
        let (kpa, t) = values(b);
        b[7] == b[0] && b[3].wrapping_add(b[4]) == 0x30 && b[0] & 15 == b[1] & 15 && kpa >= 0.0 && (-40.0..=120.0).contains(&t)
    })?;
    let (kpa, t) = values(&b);
    Some(tpms("tpms_jansite_ty588", String::new(), Some(kpa), Some(t)))
}

/// Schrader motorcycle sensors (RDC3, BMW bikes): OOK zero-bit Manchester, T 122 µs, `0` and twelve
/// 1s, then 6 fixed bits, ID 24, pressure 10 × 0.5 kPa, temperature − 50, CRC-8(0x07, 0xE0) residual 0.
fn schrader_motorcycle(p: &[u32]) -> Option<Decoded> {
    let f = zb(p, 122.0)?;
    let at = f.windows(13).position(|w| w == bits_of(0x0FFF, 13))? + 13;
    let b = bytes(f.get(at..at + 56)?);
    if crc8(&b, 0x07, 0xE0) != 0 || b[..6] == [0; 6] {
        return None;
    }
    let sensor = ((b[0] as u32 & 3) << 22) | ((b[1] as u32) << 14) | ((b[2] as u32) << 6) | (b[3] >> 2) as u32;
    let kpa = (((b[3] as u16 & 3) << 8) | b[4] as u16) as f64 * 0.5;
    Some(tpms("tpms_schrader_motorcycle", sensor.to_string(), Some(kpa), Some(b[5] as f64 - 50.0)))
}

/// Jansite TY-468-EU2 / KKMOON: OOK, T 50 µs, MC-A after 0xAAAAAAAA, 8 bytes: b7 = b0, equal low
/// nibbles in b0/b1, b3 + b4 a per-unit constant (0xFB or 0x64, each with its own temperature and
/// pressure offsets). No stable ID: `id` stays empty.
fn jansite_ty468(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 50.0, false, &bits_of(0xAAAA_AAAA, 32), 0, Code::A);
    let offsets = |b: &[u8]| match b[3].wrapping_add(b[4]) {
        0xFB => Some((224.0, 273.0)),
        0x64 => Some((153.0, 201.0)),
        _ => None,
    };
    let b = first(fr, 0..64, |b| b[7] == b[0] && b[0] & 15 == b[1] & 15 && offsets(b).is_some())?;
    let (t0, p0) = offsets(&b)?;
    let t = t0 - b[2].wrapping_add(b[5]) as f64;
    Some(tpms("tpms_jansite_ty468", String::new(), Some((p0 - b[5].wrapping_add(b[6]) as f64) * 2.5), Some(t)))
}

/// Schrader FSK (Hyundai i20, part AFFPA4 / BG6FD4): FSK MC-A after the 0x55…56 preamble, 9 bytes,
/// 9-bit pressure (× 0.25 PSI), temperature − 55, sum(b0…b7) = b8. Ported from rtl_433
/// `tpms_schrader_fsk.c`: the "inverse IEEE 802.3" Manchester is this module's MC-A, same as the VDO
/// family. The weak sum is backed by temperature plausibility and the two always-zero b5 bits.
fn schrader_fsk(p: &[u32]) -> Option<Decoded> {
    let b = first(vdo(p, 16), 0..72, |b| {
        sum(&b[..8]) == b[8] && b[5] & 0x48 == 0 && b[..4] != [0; 4] && (-40..=125).contains(&(b[6] as i32 - 55))
    })?;
    let psi = (((b[4] as u16) << 1) | (b[5] >> 7) as u16) as f64 * 0.25;
    let d = tpms("tpms_schrader_fsk", id(&b[..4]), Some(psi * PSI), Some(b[6] as f64 - 55.0))
        .value("burst_repeat", json!((b[5] >> 4) & 3))
        .value("sequence", json!(b[5] & 7))
        .value("mode", json!(b[7]));
    Some(with_psi(d, psi))
}

/// Nissan: FSK MC-A after the 36-bit preamble 0xF5555555E, 37 bits (3-bit mode, 24-bit ID, 8-bit
/// pressure, 2 unknown), `sum2N` 2-bit checksum. Ported from rtl_433 `tpms_nissan.c` (its
/// Manchester-decode-then-invert is this module's MC-A). Pressure is PSI = raw / 4 − 3; no temperature.
/// shortcut: half-bit taken as rtl_433's 120 µs, not yet checked against an off-air capture.
fn nissan(p: &[u32]) -> Option<Decoded> {
    let f = frames(p, 120.0, true, &bits_of(0xF_5555_555E, 36), 0, Code::A).into_iter().find(|f| {
        f.len() >= 37 && {
            let b = bytes(&[&f[..37], &[false; 3][..]].concat());
            nissan_ok(&b) && (b[0] & 0x1F != 0 || b[1..4].iter().any(|&x| x != 0))
        }
    })?;
    let b = bytes(&[&f[..37], &[false; 3][..]].concat());
    let id = ((b[0] as u32 & 0x1F) << 19) | (b[1] as u32) << 11 | (b[2] as u32) << 3 | (b[3] >> 5) as u32;
    let psi = (((b[3] & 0x1F) << 3) | (b[4] >> 5)) as f64 / 4.0 - 3.0;
    let d = tpms("tpms_nissan", format!("{id:06X}"), Some(psi * PSI), None)
        .value("mode", json!(b[0] >> 5))
        .value("unknown", json!((b[4] & 0x1F) >> 3));
    Some(with_psi(d, psi))
}

/// rtl_433's `tpms_nissan_checksum`: a sum-of-shifts that must leave `~chk & 3 == 0`.
fn nissan_ok(b: &[u8]) -> bool {
    let mut chk = 0u8;
    for &x in &b[..4] {
        chk = chk.wrapping_add(x >> 7).wrapping_add(x >> 5).wrapping_add(x >> 3).wrapping_add(x >> 1).wrapping_add(x << 1);
    }
    chk = chk.wrapping_add(b[4] >> 7).wrapping_add(b[4] >> 5).wrapping_add(b[4] >> 3);
    !chk & 3 == 0
}

/// Generic solar TPMS with external valve-cap sensors (433.92 MHz OOK MC-A, ~111 µs half-bit, 64-bit
/// scrambled frame after sync 0xAA9). Ported from rtl_433 `tpms_valvecap_solar.c`: a per-transmission
/// key in b0 (10xxxxxx) descrambles the low 7 bits of each byte (odd − key, even + key), b7's low 7
/// bits repeat the key as the only integrity check.
/// shortcut: rtl_433 also requires the frame's two copies in a burst to match; the single-burst router
/// cannot, so this leans on the key echo plus 64 clean Manchester cells. No bit-level flip is caught.
fn valvecap_solar(p: &[u32]) -> Option<Decoded> {
    let fr = frames(p, 111.0, false, &bits_of(0xAA9, 12), 4, Code::A);
    let b = first(fr, 0..64, |b| b[0] >> 6 == 0b10 && b[7] & 0x7F == b[0] & 0x7F)?;
    let key = b[0] & 0x7F;
    let temp = 106 - (b[2].wrapping_add(key) & 0x7F) as i32;
    let (id1, id2, id3) = ((b[3].wrapping_sub(key) & 0x7F) as u32, (b[4].wrapping_add(key) & 0x7F) as u32, (b[5].wrapping_sub(key) & 0x7F) as u32);
    let id = ((b[4] as u32 & 0x80) << 16) | ((b[5] as u32 & 0x80) << 15) | ((b[6] as u32 & 0x80) << 14) | id1 << 14 | id2 << 7 | id3;
    let praw = b[6].wrapping_add(key) & 0x7F;
    let kpa = (praw != 0x7E).then(|| (127 - praw as i32) as f64 * 5.0);
    Some(tpms("tpms_valvecap_solar", format!("{id:06X}"), kpa, Some(temp as f64)).value("flags", json!(b[1].wrapping_sub(key) & 0x7F)))
}

/// Line bits and pulse trains of TPMS frames, for tests and the demo radio.
pub mod synth {
    use super::*;

    /// MC-A line bits: 1 → `10`, 0 → `01`.
    pub fn mca(bits: &[bool]) -> Vec<bool> {
        bits.iter().flat_map(|&b| [b, !b]).collect()
    }

    /// DMC line bits after a line bit at level `last`.
    pub fn dmc(bits: &[bool], mut last: bool) -> Vec<bool> {
        let mut l = Vec::new();
        for &b in bits {
            last = !last;
            l.push(last);
            if !b {
                last = !last;
            }
            l.push(last);
        }
        l
    }

    pub fn bits(bytes: &[u8]) -> Vec<bool> {
        bytes.iter().flat_map(|&b| bits_of(b as u64, 8)).collect()
    }

    /// Line bits → (mark, gap, …) µs at `t` µs per half-bit, from the first mark, with a 7 ms
    /// closing gap.
    pub fn pulses(line: &[bool], t: u32) -> Vec<u32> {
        let start = line.iter().position(|&b| b).unwrap_or(line.len());
        let mut p: Vec<u32> = Vec::new();
        for (i, &b) in line.iter().enumerate().skip(start) {
            match p.last_mut() {
                Some(w) if b == line[i - 1] => *w += t,
                _ => p.push(t),
            }
        }
        if p.len().is_multiple_of(2) {
            *p.last_mut().unwrap() = 7000;
        } else {
            p.push(7000);
        }
        p
    }

    /// A Citroën / Peugeot (VDO) tyre sensor's frame (§5.2): 32-bit preamble, MC-A data, trailer.
    pub fn citroen_frame(id: u32, kpa: f64, temp_c: i32) -> Vec<u32> {
        let mut b = vec![0x20];
        b.extend(id.to_be_bytes());
        b.extend([0x01, (kpa / 1.364).round() as u8, (temp_c + 50) as u8, 0x5C]);
        b.push(xor(&b[1..]));
        let mut line = bits_of(0x5555_5556, 32);
        line.extend(mca(&bits(&b)));
        line.extend(bits_of(0x7E, 8));
        pulses(&line, 52)
    }
}

// The sample payloads in these tests come from the comments in rtl_433's device files
// (GPL-2.0-or-later, © Benjamin Larsson and contributors).
#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::decoders::route;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..(i + 2).min(s.len())], 16).unwrap()).collect()
    }

    /// The first `n` bits of a hex string.
    fn hbits(s: &str, n: usize) -> Vec<bool> {
        s.chars().flat_map(|c| bits_of(c.to_digit(16).unwrap() as u64, 4)).take(n).collect()
    }

    /// One test vector: line bits, where the data starts in them, coding, and what it must give.
    struct V {
        proto: &'static str,
        t: u32,
        line: Vec<bool>,
        start: usize,
        cells: usize,
        code: Code,
        id: &'static str,
        kpa: Option<f64>,
        temp: Option<f64>,
    }

    #[allow(clippy::too_many_arguments)]
    fn v(proto: &'static str, t: u32, pre: Vec<bool>, data: &[bool], code: Code, id: &'static str, kpa: Option<f64>, temp: Option<f64>) -> V {
        let start = pre.len();
        let body = match code {
            Code::A => mca(data),
            Code::B => mca(data).iter().map(|b| !b).collect(),
            Code::D => dmc(data, pre.last().copied().unwrap_or(false)),
        };
        V { proto, t, line: [pre, body].concat(), start, cells: data.len(), code, id, kpa, temp }
    }

    fn vectors() -> Vec<V> {
        use Code::*;
        let vdo32 = || bits_of(0x5555_5556, 32);
        let vdo24 = || bits_of(0x55_5556, 24);
        let s = |x: &str| bits(&hex(x));
        let n = |x: u64, k: usize| bits_of(x, k);
        let c = |a: Vec<bool>, b: Vec<bool>| [a, b].concat();
        vec![
            v("tpms_citroen", 52, vdo32(), &s("201a2b3c4d01a9465cf2"), A, "1A2B3C4D", Some(230.5), Some(20.0)),
            v("tpms_hyundai_vdo", 52, vdo32(), &s("201a2b3c4d01a7465c2f"), A, "1A2B3C4D", Some(229.6), Some(20.0)),
            v("tpms_renault", 52, vdo32(), &s("d133323c2b1affff21"), A, "1A2B3C", Some(230.25), Some(20.0)),
            v("tpms_renault_0435r", 52, vdo32(), &s("3c2b1ac0ac460cae85"), A, "1A2B3C", Some(229.3), Some(20.0)),
            v("tpms_ford", 52, vdo32(), &s("1a2b3c4d864c46e6"), A, "1A2B3C4D", Some(231.0), Some(20.0)),
            v("tpms_abarth124", 52, vdo24(), &s("1a2b3c4d20a7460180"), A, "1A2B3C4D", Some(230.5), Some(20.0)),
            v("tpms_abarth124", 52, vdo24(), &s("1a2b3c4d204d4b01674074ba"), A, "1A2B3C4D", Some(231.0), Some(20.0)),
            v("tpms_toyota", 52, n(0b01_0101_0100_1111, 14), &s("1a2b3c4dd01e005fb0"), D, "1A2B3C4D", Some(227.5), Some(20.0)),
            v("tpms_kia", 50, n(0xED71, 16), &hbits("fa5461a2b3c4d007f0", 69), B, "1A2B3C4D", Some(227.5), Some(20.0)),
            v("tpms_elantra2012", 49, n(0x7155, 16), &s("aa461a2b3c4dc0b4"), B, "1A2B3C4D", Some(230.0), Some(20.0)),
            v("tpms_bmw", 25, n(0x5555_AA59, 32), &s("0323e136a14a3e016b686b"), A, "23E136A1", Some(181.3), Some(10.0)),
            v("tpms_bmw", 25, n(0x5555_AA59, 32), &s("0020c07457364c23"), A, "20C07457", Some(132.3), Some(24.0)),
            v("tpms_bmw_g3", 52, n(0xCCCC_CCCD, 32), &s("1c50f1758545f802037342"), D, "1C50F175", Some(225.0), Some(29.0)),
            v("tpms_bmw_g3", 52, n(0xCCCC_CCCD, 32), &s("7834a97e903c80516a6e"), D, "7834A97E", Some(252.5), Some(20.0)),
            v("tpms_porsche", 52, n(0b11_0011_0011_0011_0011_0011_0011_0010, 30), &s("23d7ad23623bbb02f05f"), D, "23D7AD23", Some(145.0), Some(19.0)),
            v("tpms_schrader", 120, vec![], &c(n(7, 4), s("f6703a38b2004949")), A, "03A38B2", Some(0.0), Some(23.0)),
            v("tpms_schrader_eg53ma4", 123, vec![], &c(n(0, 40), s("000000001a2b3c5c4421")), A, "1A2B3C", Some(230.0), Some(20.0)),
            // Leading 0101 (not 1111): a real preamble is alternating, so Nissan's 0xF… sync cannot sit in it.
            v("tpms_schrader_smd3ma4", 120, n(0x1_5555_5557, 34), &c(vec![true], hbits("698e08eb48", 37)), A, "4C7047", None, None),
            v("tpms_schrader_mrxbc5a4", 123, vec![], &hbits("7fff0345678e6230", 61), A, "1A2B3C", Some(230.0), Some(20.0)),
            v("tpms_jansite_solar", 51, n(0x5555_5555, 32), &s("dd331a2b3c004b9000bcbd"), A, "1A2B3C", Some(230.4), Some(20.0)),
            v("tpms_truck", 52, c([0x55u8; 28].iter().flat_map(|&b| n(b as u64, 8)).collect(), n(0x56, 8)), &c(n(0xA, 4), s("0581b2810230001e9b")), A, "0581B281", Some(0.0), Some(30.0)),
            v("tpms_airpuxem", 52, vdo32(), &c(n(5, 4), s("1a2b3c4d814a14964b4b")), A, "1A2B3C4D", Some(230.0), Some(20.0)),
            v("tpms_pmv107j", 100, n(0b111_1110, 7), &hbits("a1b2c3d2211ecf23c0", 66), D, "A1B2C3D", Some(228.2), Some(20.0)),
            v("tpms_trw", 52, vec![], &c(n(0x7FFF, 16), hbits("5c3e52852e62534b0e684", 84)), A, "3E52852E", Some(228.9), Some(25.0)),
            v("tpms_trw", 52, vec![], &c(n(0x0001, 16), hbits("5c3e52852e61534b0e524", 84)), A, "3E52852E", Some(228.9), Some(25.0)),
            v("tpms_honda", 50, n(0b110_1101_0111_0001_1010_1010, 23), &s("a5461a2b3c4de1aa"), B, "1A2B3C4D", Some(227.5), Some(20.0)),
            v("tpms_gm", 120, vec![], &hbits("0000000000004c90007849176600536d0", 130), A, "0078491766", Some(0.0), Some(23.0)),
            v("tpms_mercedes", 25, vec![], &c(n(0x002, 12), s("831a2b3c4da547056b37")), A, "1A2B3C4D", Some(413.7), Some(20.0)),
            v("tpms_ave", 100, n(0xCCCC_CCCD, 32), &s("1a2b3c4d624640ee"), D, "1A2B3C4D", Some(230.5), Some(20.0)),
            v("tpms_steelmate", 50, vec![], &s("00007f3cf0d7ad8efa"), A, "C3F0", Some(62.5), Some(24.0)),
            v("tpms_eezrv", 50, vec![], &s("00008b0d177e8f4a1000"), B, "7E170D", Some(357.5), Some(24.0)),
            v("tpms_smartire", 167, n(0x32B4, 16), &s("283fffff00fa"), D, "3FFFFF", Some(0.0), None),
            // Built by the implementer from the layout (the spec gives no vector for these).
            v("tpms_tyreguard400", 100, vec![], &c(vec![false], s(&tyreguard_hex())), A, "1A2B3C4", Some(230.0), Some(20.0)),
            v("tpms_gear_hive", 120, vec![], &c(n(0x2594, 16), gear_hive_raw()), A, "1A2B3C", Some(231.3), Some(22.0)),
            v("tpms_sefis_m3", 52, n(0x6699_96A6, 32), &sefis_bits(), A, "", Some(230.0), Some(20.0)),
            v("tpms_jansite_ty588", 51, n(0x99A_A5A6_A9AA, 44), &s("47173b1020645247"), B, "", Some(230.0), Some(20.0)),
            // Schrader FSK: the "Rolling" reference row from rtl_433's tpms_schrader_fsk.c (42 PSI, 33 °C).
            v("tpms_schrader_fsk", 52, vdo32(), &s("9187740a5407581c65"), A, "9187740A", Some(289.6), Some(33.0)),
            // Nissan and valvecap-solar have no reference row; built from the layout and checksum.
            v("tpms_nissan", 120, n(0xF_5555_555E, 36), &s("0345678b80"), A, "1A2B3C", Some(137.9), None),
            v("tpms_valvecap_solar", 111, n(0xAAAA, 16), &s("b333233d685f1e33"), A, "028DAC", Some(230.0), Some(20.0)),
        ]
    }

    fn tyreguard_hex() -> String {
        let mut b = hex("fd5fd5f1a2b3c4e63c00");
        b.push(crc8(&b, 0x31, 0xDD));
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn gear_hive_raw() -> Vec<bool> {
        let q = [0x05u8, 0x10, 0x1A, 0x2B, 0x3C, 80 + 37, 0x20, 0x75, 0x00];
        let mut r = vec![q[0] ^ 0x94];
        for i in 1..9 {
            r.push(q[i] ^ r[i - 1]);
        }
        bits(&r)
    }

    fn sefis_bits() -> Vec<bool> {
        let mut b = vec![0x11, 0x22, 0x06, 0x33, 0x4A, 0x00, 0x44];
        b.extend(crc16(&b, 0x1021, 0).to_be_bytes());
        bits(&b)
    }

    fn hashed(key: &Key, proto: &'static str, raw: &str) -> String {
        hide_id(key, Decoded::new(proto, raw.into())).id
    }

    #[test]
    fn a_stable_salt_gives_one_code_across_runs() {
        let salt = "a1".repeat(32); // 64 hex digits
        let (k1, k2) = (Key::from_salt(Some(&salt)), Key::from_salt(Some(&salt)));
        // The same sensor keeps one code whatever run built the key.
        assert_eq!(hashed(&k1, "tpms_toyota", "0A1B2C3D"), hashed(&k2, "tpms_toyota", "0A1B2C3D"));
        // Different sensors get different codes.
        assert_ne!(hashed(&k1, "tpms_toyota", "0A1B2C3D"), hashed(&k1, "tpms_toyota", "0A1B2C3E"));
        // A malformed or missing salt falls back to a random, never-stored key.
        assert!(matches!(Key::from_salt(Some("xyz")), Key::Ephemeral(_)));
        assert!(matches!(Key::from_salt(None), Key::Ephemeral(_)));
    }

    #[test]
    fn every_vector_decodes_through_the_router() {
        let key = Key::new();
        for x in vectors() {
            let d = route(&pulses(&x.line, x.t), &[], &key).unwrap_or_else(|| panic!("{}: no decode", x.proto));
            assert_eq!(d.protocol, x.proto, "{:?}", d.values);
            assert_eq!(d.id, if x.id.is_empty() { String::new() } else { hashed(&key, x.proto, x.id) }, "{}", x.proto);
            let near = |k: &str, want: Option<f64>| match want {
                Some(w) => (d.values[k].as_f64().unwrap() - w).abs() < 0.06,
                None => d.values.get(k).is_none(),
            };
            assert!(near("pressure_kpa", x.kpa) && near("temperature_c", x.temp), "{}: {:?}", x.proto, d.values);
        }
    }

    #[test]
    fn a_flipped_bit_or_a_broken_cell_is_rejected() {
        let key = Key::new();
        for x in vectors() {
            // Gear Hive has no check to fail, and valvecap-solar relies on the two-copy repeat (its
            // key echo does not cover a flip in the middle bytes).
            if x.proto == "tpms_gear_hive" || x.proto == "tpms_valvecap_solar" {
                continue;
            }
            // Not bit 7 of a byte: EezTire's sum check cannot see those once the sum passes 255.
            let k = x.start + 2 * (x.cells / 2 + 1);
            let mut flip = x.line.clone();
            match x.code {
                Code::D => {
                    // Toggling a cell's middle flips its bit and every later level: data is unchanged after it.
                    for b in &mut flip[k + 1..] {
                        *b = !*b;
                    }
                }
                _ => {
                    flip[k] = !flip[k];
                    flip[k + 1] = !flip[k + 1];
                }
            }
            // Another sensor's 8-bit XOR may pass by chance (the corrupted TRW frame passes TG1C's).
            let got = route(&pulses(&flip, x.t), &[], &key);
            assert!(got.as_ref().is_none_or(|d| d.protocol != x.proto), "{} flipped: {got:?}", x.proto);
            let mut broken = x.line.clone();
            match x.code {
                Code::D => broken[k] = broken[k - 1],
                _ => broken[k + 1] = broken[k],
            }
            let got = route(&pulses(&broken, x.t), &[], &key);
            assert!(got.is_none(), "{} broken: {got:?}", x.proto);
        }
    }

    #[test]
    fn spec_line_bits_and_reference_rows() {
        let key = Key::new();
        // §5.2 and §5.8 give the whole line; our encoders must produce exactly that.
        let citroen = hbits(&"55 55 55 56 59 55 56 99 59 9a 5a a5 65 a6 55 56 99 96 65 69 66 a5 aa 59 7e".replace(' ', ""), 200);
        assert_eq!(pulses(&citroen, 52), citroen_frame(0x1A2B_3C4D, 230.5, 20));
        let toyota = hbits("553d534ab4b2b32ad4d32d55533555552cccb2a8", 158);
        let mine = [bits_of(0b01_0101_0100_1111, 14), dmc(&bits(&hex("1a2b3c4dd01e005fb0")), true)].concat();
        assert_eq!(toyota[..mine.len()], mine[..]);
        // Reference rows (§5.11, §5.13), the Porsche ones in the inverted polarity.
        for (row, n, t, proto, kpa) in [
            ("555554b2aab4b2b552acb4d332accb32b552aaacd334d32ad334", 207, 25, "tpms_bmw", 181.3),
            ("5555552caaaaacaad2aab532b3352b5532d32cccfe", 167, 25, "tpms_bmw", 75.95),
            ("333333354ab32d334b2d4ab2cab54cb34cb2aab4cd552ccd8", 193, 52, "tpms_porsche", 145.0),
            ("333333354ab32d334b2d4ab2caaab34cb34d554aacd2b2cd8", 193, 52, "tpms_porsche", 140.0),
            ("553d534ab4b2b32ad4d32d55533555552cccb2a8", 158, 52, "tpms_toyota", 227.5),
        ] {
            let d = route(&pulses(&hbits(row, n), t), &[], &key).unwrap_or_else(|| panic!("{row}"));
            assert_eq!(d.protocol, proto);
            assert!((d.values["pressure_kpa"].as_f64().unwrap() - kpa).abs() < 0.06, "{row}: {:?}", d.values);
        }
    }

    #[test]
    fn sensor_fields() {
        let key = Key::new();
        let dec = |i: usize| {
            let x = &vectors()[i];
            route(&pulses(&x.line, x.t), &[], &key).unwrap().values
        };
        let r = dec(3); // 0435R
        assert_eq!((r["acceleration_ms2"].as_u64(), r["tick"].as_u64()), (Some(60), Some(5)));
        let f = dec(4); // Ford
        assert_eq!((f["pressure_psi"].as_f64(), f["moving"].as_bool()), (Some(33.5), Some(true)));
        let s = dec(17); // SMD3MA4
        assert_eq!((s["flags"].as_u64(), s["pressure_psi_smd3ma4"].as_f64(), s["pressure_psi_nis315g3"].as_f64()), (Some(3), Some(18.0), Some(22.5)));
        let t = dec(20); // truck
        assert_eq!((t["wheel"].as_u64(), t["battery_low"].as_bool()), (Some(2), Some(false)));
        let st = dec(29); // Steelmate
        assert_eq!(st["battery_mv"].as_i64(), Some(2480));
        let e = dec(30); // EezTire
        assert_eq!(e["fast_leak"].as_bool(), Some(true));
    }

    #[test]
    fn motorcycle_and_ty468() {
        let key = Key::new();
        let n = |x: u64, k: usize| bits_of(x, k);
        // Schrader motorcycle: the reference row fd420b3ddc5352.
        let moto = v("tpms_schrader_motorcycle", 122, vec![], &[n(0x0FFF, 13), bits(&hex("fd420b3ddc5352"))].concat(), Code::A, "5276367", Some(238.0), Some(33.0));
        // TY468, unit 0xFB: 20 °C, 230 kPa.
        let ty = v("tpms_jansite_ty468", 50, n(0xAAAA_AAAA, 32), &bits(&hex("471768807b645147")), Code::A, "", Some(230.0), Some(20.0));
        for x in [moto, ty] {
            let d = route(&pulses(&x.line, x.t), &[], &key).unwrap_or_else(|| panic!("{}: no decode", x.proto));
            assert_eq!(d.protocol, x.proto, "{:?}", d.values);
            assert_eq!(d.id, if x.id.is_empty() { String::new() } else { hashed(&key, x.proto, x.id) });
            let near = |k: &str, want: Option<f64>| want.is_none_or(|w| (d.values[k].as_f64().unwrap() - w).abs() < 0.06);
            assert!(near("pressure_kpa", x.kpa) && near("temperature_c", x.temp), "{}: {:?}", x.proto, d.values);
            // A flipped data bit in the middle is rejected.
            let k = x.start + 2 * (x.cells / 2);
            let mut flip = x.line.clone();
            flip[k] = !flip[k];
            flip[k + 1] = !flip[k + 1];
            let got = route(&pulses(&flip, x.t), &[], &key);
            assert!(got.as_ref().is_none_or(|d| d.protocol != x.proto), "{} flipped: {got:?}", x.proto);
        }
    }

    #[test]
    fn inverted_fsk_polarity_decodes() {
        let key = Key::new();
        let x = &vectors()[0];
        let inv: Vec<bool> = [vec![true; 4], x.line.iter().map(|b| !b).collect()].concat();
        assert_eq!(route(&pulses(&inv, 52), &[], &key).unwrap().protocol, "tpms_citroen");
    }

    #[test]
    fn noise_is_not_a_tyre_sensor() {
        let key = Key::new();
        let mut s = 12345u32;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s
        };
        for span in [3000, 300, 120] {
            for _ in 0..200 {
                let p: Vec<u32> = (0..240).map(|_| 20 + rnd() % span).chain([7000]).collect();
                assert!(route(&p, &[], &key).is_none_or(|d| !d.protocol.starts_with("tpms_")), "{p:?}");
            }
        }
    }

    #[test]
    fn id_hash_is_per_receiver() {
        let (a, b) = (Key::new(), Key::new());
        let raw = "1A2B3C4D";
        let h = hashed(&a, "tpms_citroen", raw);
        assert_eq!(h, hashed(&a, "tpms_citroen", raw));
        assert_ne!(h, hashed(&b, "tpms_citroen", raw));
        assert_ne!(h, hashed(&a, "tpms_hyundai_vdo", raw));
        assert_eq!(h.len(), 6);
        assert!(raw.as_bytes().windows(5).all(|w| !h.contains(std::str::from_utf8(w).unwrap())));
        // Other protocols keep their IDs.
        assert_eq!(hide_id(&a, Decoded::new("ev1527", "A5C3E".into())).id, "A5C3E");
    }
}
