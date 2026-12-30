//! 868 MHz home automation: one channel, four receivers at once on the channel centre.
//! - eQ-3 MAX! and Homematic BidCoS (868.3 MHz): CC1101 2-FSK at 10 kbit/s, ±19 kHz, preamble
//!   AA…, sync C626C626 (MAX!) or E9CAE9CA (BidCoS), then PN9-whitened: length, data and a
//!   CRC-16 (0x8005, init FFFF, MSB first) over length and data. BidCoS data is also scrambled
//!   with a fixed rule (no key): byte 1 is inverted and XOR 0x89, each later byte XOR the received
//!   byte before it plus 0xDC, the last byte XOR the plain flags byte.
//! - KNX RF 1.1 (868.3 MHz): the wM-Bus S1 radio (32.768 kchip/s Manchester, sync 0x7696) and
//!   block layout (first block 10 bytes, then 16, each with the EN 13757 CRC). First block: L,
//!   C 0x44, Esc 0xFF, RF-Info, serial number or domain address (6); then KNX-Ctrl, source (2),
//!   destination (2), L/NPCI (bit 7: group address), TPCI and APCI with the value.
//! - ELV PCA 301 energy plugs (868.95 MHz): 2-FSK at 6.631 kbit/s, ±45 kHz, preamble AA…, sync
//!   2DD4, 10 bytes (channel, command, address (3), state, 4 data bytes) and a CRC-16 (0x8005,
//!   init 0, MSB first). Command 4 carries power (0.1 W) and energy (0.01 kWh).
//! - tado° V3+ (868.32 MHz, channel 26 of 200 kHz channels from 863.125 MHz): CC1101-style
//!   2-GFSK at 49.99 kBaud, ±25.4 kHz, preamble 4 × AA, sync D391 D391, no whitening; length
//!   byte, MAC frame, CRC-16 (0x8005, init FFFF, MSB first) over length and frame. The MAC frame
//!   has an IEEE 802.15.4-2015 frame control (version 2) with tado's own layouts: CSL wake-up
//!   trains (multipurpose frames counting a rendezvous time down to 0 in 320 µs units), data
//!   frames (destination and source extended addresses, the last 3 source bytes and everything
//!   after them encrypted: AES-CCM* with a 4-byte MIC), broadcasts and enhanced acknowledgements
//!   (CSL IE with phase and period, software CRC-16/KERMIT). Data and broadcast frames are opened
//!   only with the system's network key the owner entered (settings `{"keys": {"sid:<stable id
//!   of one of its devices>": "<32 hex digits>"}}`, see [`tado_open`]); without it they stay
//!   "encrypted" and frames, device numbers and counts are shown. Decrypted data frames carry
//!   6LoWPAN, UDP and CoAP with tag-length-value records, of which the temperatures, set point,
//!   humidity, heat demand, battery voltage and open window are read; URIs (they hold the home
//!   and serial numbers) are not. Each burst's carrier offset is read from its preamble before
//!   it reaches the tado° receiver, which is retuned to it ([`Retune`]): a radio whose crystal
//!   is up to about ±100 kHz off at 868 MHz still hears it, and events say the offset.
//!
//! Facts from the FHEM modules 10_MAX.pm, 14_CUL_MAX.pm, 10_CUL_HM.pm, HMConfig.pm and
//! 36_PCA301.pm, culfw's CC1101 settings, Homegear's CC1101 settings and the thelsing/knx RF data
//! link layer; tado° from the freedo project's protocol notes and CC1101 register set
//! (Apache-2.0), checked against a recording of a real V3+ system (every frame's CRC passed);
//! written anew, no code copied.
//!
//! Privacy: device addresses and serial numbers become "device #N" (see [`crate::Labels`]); a
//! tado° device is numbered by the first two bytes of its address, the part its wake-up calls
//! carry. KNX
//! group addresses name a function (a light, a room), not a device, and are shown.
//!
//! shortcut: Homematic IP (AES-encrypted) is not recognised, its frame layout is not published;
//! KNX values are read by size (1 bit switch, 1 byte percent, 2 byte float), as the telegram does
//! not say its datapoint type.

use crate::phy::{Fsk, Grab, pn9, word};
use crate::{Labels, bytes_msb, crc_failed, wmbus};
use sdr_core::{Complex32, PluginEvent, Result};
use sdr_dsp::crc::crc16;
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};

pub const MIN_RATE: f64 = 400e3;
/// Carrier error of a cheap device: about 20 ppm at 868 MHz.
const CRYSTAL_HZ: f64 = 15e3;
const CC_BAUD: f64 = 10e3;
const CC_DEV: f64 = 19e3;
const MAX_SYNC: u64 = 0xC626_C626;
const BIDCOS_SYNC: u64 = 0xE9CA_E9CA;
const KNX_DEV: f64 = 47.6e3;
const PCA_BAUD: f64 = 6631.0;
const PCA_DEV: f64 = 45e3;
/// The last two preamble bytes and the sync: with only one, noise passed for a frame (failing
/// its CRC) every few minutes.
const PCA_SYNC: u64 = 0xAAAA_2DD4;
const PCA_LEN: usize = 12;
const TADO_BAUD: f64 = 49_988.0;
const TADO_DEV: f64 = 25_390.0;
const TADO_SYNC: u64 = 0xD391_D391;
/// Filter room beyond the deviation: wider than the others' crystal margin, as a narrower filter
/// lost long frames in a recording of a real system.
const TADO_MARGIN: f64 = 25e3;
/// The longest frame tado's firmware sends.
const TADO_MAX: usize = 140;

pub struct Rx {
    cc: (Fsk, Grab, Grab),
    knx: (Fsk, Grab),
    pca: (Fsk, Grab),
    tado: (Fsk, Grab, Retune),
    labels: Labels,
    /// The install's salt for a stable device ID (setting `stable_salt`, as the Bluetooth decoder).
    stable: Option<[u8; 16]>,
    /// tado° network keys the owner entered, each with the stable ID of the device it was entered on.
    tado_keys: TadoKeys,
    /// Decrypted tado° 6LoWPAN fragments waiting for the rest of their message.
    tado_frags: crate::thread::Reassembly,
}

/// (stable ID, network key) pairs.
pub type TadoKeys = Vec<(String, [u8; 16])>;

impl Rx {
    pub fn new(rate: f64) -> Self {
        Self {
            cc: (
                Fsk::new(rate, 0.0, CC_BAUD, CC_DEV + CRYSTAL_HZ),
                Grab::new(MAX_SYNC, 32),
                Grab::new(BIDCOS_SYNC, 32),
            ),
            knx: (
                Fsk::new(rate, 0.0, wmbus::S_CHIP_RATE, KNX_DEV),
                Grab::new(wmbus::S_SYNC, 32),
            ),
            pca: (
                Fsk::new(rate, 0.0, PCA_BAUD, PCA_DEV + CRYSTAL_HZ),
                Grab::new(PCA_SYNC, 32),
            ),
            tado: (
                Fsk::new(rate, 0.0, TADO_BAUD, TADO_DEV + TADO_MARGIN),
                Grab::new(TADO_SYNC, 32),
                Retune::new(rate),
            ),
            labels: Labels::default(),
            stable: None,
            tado_keys: TadoKeys::new(),
            tado_frags: Default::default(),
        }
    }
}

/// Reads each burst's carrier offset ahead of a receiver and mixes the burst to the centre
/// before the receiver gets it. Samples wait `DELAY` in a queue; a burst's start (power 6 dB
/// over the average) opens a reading of its mean frequency over `MEASURE` samples (the
/// preamble: as many high as low symbols), arg Σ z·z*₋₁, and from just before the start the
/// queue's samples are mixed by that offset. Not while the receiver is inside a frame.
pub struct Retune {
    rate: f64,
    queue: std::collections::VecDeque<Complex32>,
    /// Index of the next sample to leave the queue, and of the next to enter it.
    out_at: u64,
    in_at: u64,
    prev: Complex32,
    fast: f32,
    slow: f32,
    armed: bool,
    /// The burst being read: its start, Σ z·z*₋₁ and samples so far.
    reading: Option<(u64, Complex32, usize)>,
    /// Retunes waiting for the queue: (from sample, offset in Hz).
    plan: std::collections::VecDeque<(u64, f64)>,
    off: f64,
    nco: sdr_dsp::Nco,
}

impl Retune {
    const DELAY: usize = 1024;
    const MEASURE: usize = 160;
    /// The most the offset is trusted to be: past it, the burst is not tado° or is another channel's.
    const MAX_HZ: f64 = 150e3;

    pub fn new(rate: f64) -> Self {
        Self {
            rate,
            queue: Default::default(),
            out_at: 0,
            in_at: 0,
            prev: Complex32::default(),
            fast: 0.0,
            slow: 0.0,
            armed: true,
            reading: None,
            plan: Default::default(),
            off: 0.0,
            nco: sdr_dsp::Nco::new(0.0, rate),
        }
    }

    pub fn push(&mut self, iq: &[Complex32]) {
        for &z in iq {
            let p = z.norm_sqr();
            self.fast += (p - self.fast) * 0.05;
            self.slow += (p - self.slow) * 0.002;
            if self.armed && self.fast > 4.0 * self.slow && self.reading.is_none() {
                self.reading = Some((self.in_at, Complex32::default(), 0));
                self.armed = false;
            } else if self.fast < 2.0 * self.slow {
                self.armed = true;
            }
            if let Some((t0, acc, n)) = &mut self.reading {
                *acc += z * self.prev.conj();
                *n += 1;
                if *n == Self::MEASURE {
                    let f = acc.arg() as f64 * self.rate / std::f64::consts::TAU;
                    if f.abs() <= Self::MAX_HZ {
                        self.plan.push_back((t0.saturating_sub(32), f));
                    }
                    self.reading = None;
                }
            }
            self.prev = z;
            self.queue.push_back(z);
            self.in_at += 1;
        }
    }

    /// The next run of samples past the delay, mixed by the offset (Hz) it comes with; at a
    /// planned retune a new run starts, unless the receiver is `busy` in a frame.
    pub fn next(&mut self, busy: bool) -> Option<(f64, Vec<Complex32>)> {
        let ready = self.queue.len().saturating_sub(Self::DELAY);
        if ready == 0 {
            return None;
        }
        while let Some(&(at, f)) = self.plan.front()
            && at <= self.out_at
        {
            self.plan.pop_front();
            if !busy {
                self.off = f;
                self.nco.set_freq(f, self.rate);
            }
        }
        let until = self.plan.front().map_or(u64::MAX, |p| p.0);
        let n = ready.min((until - self.out_at) as usize);
        let mut run: Vec<Complex32> = self.queue.drain(..n).collect();
        self.nco.mix(&mut run);
        self.out_at += n as u64;
        Some((self.off, run))
    }
}

/// CC1101 frames: the whitened length byte says how many bytes follow (data and CRC).
fn need_cc(s: &[bool]) -> usize {
    if s.len() < 8 {
        return 8;
    }
    let len = (word(&s[..8]) as u8 ^ 0xFF) as usize;
    if (9..=60).contains(&len) {
        8 * (len + 3)
    } else {
        0
    }
}

/// tado° frames: the length byte (not whitened) says how many bytes follow before the CRC.
fn need_tado(s: &[bool]) -> usize {
    if s.len() < 8 {
        return 8;
    }
    let len = word(&s[..8]) as usize;
    if (5..=TADO_MAX).contains(&len) { 8 * (len + 3) } else { 0 }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let (mut max, mut hm, mut knx, mut pca, mut tado) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (fsk, mg, bg) = &mut self.cc;
        fsk.process(iq, |s| {
            max.extend(mg.push(s, need_cc));
            hm.extend(bg.push(s, need_cc));
            mg.busy() || bg.busy()
        });
        let (fsk, g) = &mut self.knx;
        fsk.process(iq, |s| {
            knx.extend(g.push(s, wmbus::need_s));
            g.busy()
        });
        let (fsk, g) = &mut self.pca;
        fsk.process(iq, |s| {
            pca.extend(g.push(s, |_| 8 * PCA_LEN));
            g.busy()
        });
        let (fsk, g, rt) = &mut self.tado;
        rt.push(iq);
        while let Some((off, run)) = rt.next(g.busy()) {
            fsk.process(&run, |s| {
                tado.extend(g.push(s, need_tado).map(|f| (f, off)));
                g.busy()
            });
        }
        let l = &mut self.labels;
        // Each event with the bytes its "id" label was made from (for the stable ID).
        let src = |tag: u8, a: Option<&[u8]>| a.map(|a| [&[tag], a].concat());
        let mut ev: Vec<(Value, Option<Vec<u8>>)> = max
            .iter()
            .map(|f| match cc_frame(f) {
                Some(b) => (max_decode(&b, l), src(1, b.get(4..7))),
                None => (crc_failed("MAX!"), None),
            })
            .collect();
        ev.extend(hm.iter().map(|f| match cc_frame(f) {
            Some(b) => {
                let d = descramble(&b);
                (bidcos_decode(&d, l), src(2, d.get(4..7)))
            }
            None => (crc_failed("Homematic"), None),
        }));
        ev.extend(knx.iter().filter_map(|f| knx_frame(f, l)));
        ev.extend(pca.iter().map(|f| {
            let b = bytes_msb(f);
            (pca_decode(&b, l), src(4, b.get(2..5)))
        }));
        let (k, keys, frags) = (self.stable.as_ref(), &self.tado_keys, &mut self.tado_frags);
        frags.now = rt.in_at as f64 / rt.rate;
        ev.extend(tado.iter().filter_map(|(f, off)| {
            let b = bytes_msb(f);
            if crc16(&b, 0x8005, 0xFFFF) != 0 {
                return Some((crc_failed("tado°"), None));
            }
            let mut d = tado_decode(&b[1..b.len() - 2], l, k, keys, frags)?;
            if d.0["crc_ok"] == true {
                d.0["offset_khz"] = json!((off / 100.0).round() / 10.0);
            }
            Some(d)
        }));
        out.events.extend(ev.into_iter().map(|(mut payload, a)| {
            // A stable ID for Home Assistant, never the address.
            if let (Some(k), Some(a)) = (&self.stable, a)
                && payload["crc_ok"] == true
            {
                payload["stable_id"] = json!(crate::ble::stable_id(k, &a));
            }
            PluginEvent {
                source: 0,
                kind: "homeauto".into(),
                payload,
            }
        }));
    }

    fn settings(&self) -> Value {
        if self.tado_keys.is_empty() { crate::no_settings() } else { json!({ "keys_set": self.tado_keys.len() }) }
    }

    /// `"stable_salt": "<32 hex digits>"` turns the stable ID on, anything else there off.
    /// `{"keys": {"sid:<16 hex digits>": "<32 hex digits>"}}` replaces the tado° network keys;
    /// settings without "keys" leave them as they are.
    fn set_settings(&mut self, v: Value) -> Result<()> {
        crate::check_settings(&v)?;
        if let Some(s) = v.get("stable_salt") {
            self.stable = s.as_str().and_then(crate::ble::salt);
        }
        if let Some(keys) = v.get("keys") {
            self.tado_keys = crate::ble::sid_keys(keys)?;
        }
        Ok(())
    }
}

/// Removes the whitening and checks the CRC; the frame from its length byte, without the CRC.
fn cc_frame(s: &[bool]) -> Option<Vec<u8>> {
    let b: Vec<u8> = bytes_msb(s)
        .iter()
        .zip(pn9(s.len() / 8))
        .map(|(x, k)| x ^ k)
        .collect();
    (b.len() >= 3 && crc16(&b, 0x8005, 0xFFFF) == 0).then(|| b[..b.len() - 2].to_vec())
}

/// Undoes the BidCoS byte scramble (`b`: length byte first).
pub fn descramble(b: &[u8]) -> Vec<u8> {
    let mut d = b.to_vec();
    let n = b.len() - 1;
    d[1] = !b[1] ^ 0x89;
    for i in 2..n {
        d[i] = b[i - 1].wrapping_add(0xDC) ^ b[i];
    }
    d[n] = b[n] ^ d[2];
    d
}

/// "device #N" of an address, numbered per protocol (`tag`); a zero address is everyone.
fn who(l: &mut Labels, tag: u8, a: &[u8]) -> String {
    if a.iter().all(|&x| x == 0) {
        "everyone".into()
    } else {
        l.label(&[&[tag], a].concat())
    }
}

fn base(protocol: &str, l: &mut Labels, tag: u8, b: &[u8], kind: &str) -> Value {
    json!({
        "protocol": protocol,
        "id": who(l, tag, &b[4..7]),
        "to": who(l, tag, &b[7..10]),
        "crc_ok": true,
        "message": kind,
    })
}

/// Tenths of a degree, as a number with one decimal.
fn tenths(v: u16) -> f64 {
    v as f64 / 10.0
}

/// eQ-3 MAX!: length, counter, flags, type, source (3), destination (3), group, payload.
pub fn max_decode(b: &[u8], l: &mut Labels) -> Value {
    if b.len() < 11 {
        return crc_failed("MAX!");
    }
    let (ty, p) = (b[3], &b[11..]);
    let kind = match ty {
        0x00 => "pairing request",
        0x01 => "pairing answer",
        0x02 => "acknowledgement",
        0x03 => "time",
        0x10..=0x12 => "configuration",
        0x20..=0x23 => "link setup",
        0x30 => "window contact",
        0x40 => "set temperature",
        0x42 => "wall thermostat reading",
        0x43 | 0x44 => "comfort or eco temperature",
        0x50 => "push button",
        0x60 => "radiator thermostat",
        0x70 => "wall thermostat",
        0x82 => "display setting",
        0xF0 => "reset",
        0xF1 => "wake-up",
        _ => "unknown message",
    };
    let mut e = base("MAX!", l, 1, b, kind);
    let mode = |m: u8| ["auto", "manual", "temporary", "boost"][(m & 3) as usize];
    let p0 = p.first().copied().unwrap_or(0);
    let mut parts = vec![kind.to_string()];
    match ty {
        0x30 | 0x50 | 0x60 | 0x70 if !p.is_empty() => {
            e["battery_low"] = json!(p0 & 0x80 != 0);
            if p0 & 0x80 != 0 {
                parts.push("battery low".into());
            }
        }
        _ => {}
    }
    match (ty, p.len()) {
        (0x30, 1..) => {
            let open = p0 & 3 != 0;
            e["window_open"] = json!(open);
            parts.push(if open { "open" } else { "closed" }.into());
        }
        (0x40, 1..) => {
            e["setpoint_c"] = json!((p0 & 0x3F) as f64 / 2.0);
            e["mode"] = json!(mode(p0 >> 6));
            parts.push(format!(
                "{:.1} °C, {}",
                (p0 & 0x3F) as f64 / 2.0,
                mode(p0 >> 6)
            ));
        }
        (0x42, 2..) => {
            let (set, t) = (
                (p0 & 0x7F) as f64 / 2.0,
                tenths(((p0 as u16 & 0x80) << 1) | p[1] as u16),
            );
            e["setpoint_c"] = json!(set);
            e["temperature_c"] = json!(t);
            parts.push(format!("{t:.1} °C, set {set:.1} °C"));
        }
        (0x50, 2..) => {
            e["on"] = json!(p[1] != 0);
            parts.push(if p[1] != 0 { "on" } else { "off" }.into());
        }
        (0x60, 3..) => {
            let set = (p[2] & 0x7F) as f64 / 2.0;
            e["mode"] = json!(mode(p0));
            e["valve_pct"] = json!(p[1]);
            e["setpoint_c"] = json!(set);
            parts.push(format!("set {set:.1} °C, valve {} %, {}", p[1], mode(p0)));
            // In temporary mode these bytes hold the end date instead.
            if p.len() >= 5 && p0 & 3 != 2 {
                let t = ((p[3] as u16 & 1) << 8) | p[4] as u16;
                if t != 0 {
                    e["temperature_c"] = json!(tenths(t));
                    parts.push(format!("{:.1} °C", tenths(t)));
                }
            }
        }
        (0x70, 3..) => {
            let set = (p[2] & 0x7F) as f64 / 2.0;
            e["mode"] = json!(mode(p0));
            e["setpoint_c"] = json!(set);
            parts.push(format!("set {set:.1} °C, {}", mode(p0)));
            if p.len() >= 7 {
                let t = tenths(((p[2] as u16 & 0x80) << 1) | p[6] as u16);
                e["temperature_c"] = json!(t);
                parts.push(format!("{t:.1} °C"));
            }
        }
        _ => {}
    }
    e["summary"] = json!(parts.join(" · "));
    e
}

/// Homematic BidCoS (descrambled): length, counter, flags, type, source (3), destination (3), payload.
pub fn bidcos_decode(b: &[u8], l: &mut Labels) -> Value {
    if b.len() < 10 {
        return crc_failed("Homematic");
    }
    let (ty, p) = (b[3], &b[10..]);
    let sub = p.first().copied();
    let kind = match (ty, sub) {
        (0x00, _) => "device info (pairing)",
        (0x01, _) => "configuration",
        (0x02, Some(0x01)) => "status",
        (0x02, Some(0x04)) => "AES signing challenge",
        (0x02, Some(0x80..)) => "refused",
        (0x02, _) => "acknowledgement",
        (0x03, _) => "AES signing answer",
        (0x04, _) => "AES key exchange",
        (0x10, Some(0x06)) => "status",
        (0x10, _) => "information",
        (0x11, Some(0x02)) => "set level",
        (0x11, _) => "command",
        (0x12, _) => "has data",
        (0x3E, _) => "switch",
        (0x3F, _) => "time",
        (0x40, _) => "button",
        (0x41, _) => "sensor event",
        (0x53, _) => "sensor data",
        (0x58, _) => "valve",
        (0x5A, _) => "thermostat",
        (0x5E | 0x5F, _) => "power meter",
        (0x70, _) => "weather",
        _ => "unknown message",
    };
    let mut e = base("Homematic", l, 2, b, kind);
    let mut parts = vec![kind.to_string()];
    let u = |r: &[u8]| r.iter().fold(0u32, |a, &x| a << 8 | x as u32);
    match (ty, sub, p.len()) {
        // Level 0–200 is 0–100 %: a switch is 0 or 200.
        (0x02, Some(0x01), 3..) | (0x10, Some(0x06), 3..) | (0x11, Some(0x02), 3..) => {
            let pct = p[2] as f64 / 2.0;
            e["channel"] = json!(p[1]);
            e["level_pct"] = json!(pct);
            parts.push(format!("channel {} at {pct} %", p[1]));
            if ty == 0x02 && p.len() >= 4 && p[3] & 0x80 != 0 {
                e["battery_low"] = json!(true);
                parts.push("battery low".into());
            }
        }
        (0x40 | 0x41, _, 2..) => {
            let p0 = p[0];
            e["button"] = json!(p0 & 0x3F);
            e["long_press"] = json!(p0 & 0x40 != 0);
            e["battery_low"] = json!(p0 & 0x80 != 0);
            parts.push(format!(
                "button {}{}",
                p0 & 0x3F,
                if p0 & 0x40 != 0 { " (long)" } else { "" }
            ));
            if ty == 0x41 && p.len() >= 3 {
                e["value"] = json!(p[2]);
                parts.push(format!("value {}", p[2]));
            }
        }
        (0x58, _, 2..) => {
            let v = (p[1] as f64 / 2.56).round();
            e["valve_pct"] = json!(v);
            parts.push(format!("{v} %"));
        }
        (0x5A, _, 2..) => {
            let t = u(&p[..2]) as u16;
            let (set, act) = (((t >> 10) & 0x3F) as f64 / 2.0, tenths(t & 0x3FF));
            e["setpoint_c"] = json!(set);
            e["temperature_c"] = json!(act);
            parts.push(format!("{act:.1} °C, set {set:.1} °C"));
            if p.len() >= 3 {
                e["humidity_pct"] = json!(p[2]);
                parts.push(format!("{} %", p[2]));
            }
        }
        (0x5E | 0x5F, _, 11..) => {
            let (wh, w, v) = (
                u(&p[..3]) as f64 / 10.0,
                u(&p[3..6]) as f64 / 100.0,
                u(&p[8..10]) as f64 / 10.0,
            );
            e["energy_wh"] = json!(wh);
            e["power_w"] = json!(w);
            e["current_ma"] = json!(u(&p[6..8]));
            e["voltage_v"] = json!(v);
            parts.push(format!("{w:.2} W, {wh:.1} Wh, {v:.1} V"));
        }
        (0x70, _, 2..) => {
            let mut t = (u(&p[..2]) & 0x7FFF) as i32;
            if t & 0x4000 != 0 {
                t -= 0x8000;
            }
            e["temperature_c"] = json!(t as f64 / 10.0);
            parts.push(format!("{:.1} °C", t as f64 / 10.0));
            if p.len() >= 3 {
                e["humidity_pct"] = json!(p[2]);
                parts.push(format!("{} %", p[2]));
            }
        }
        _ => {}
    }
    e["summary"] = json!(parts.join(" · "));
    e
}

/// KNX RF frames from the S1 receiver; `None` for wM-Bus frames (the `wmbus` channel's).
/// The event and the bytes of its sender's label (serial number and source address).
fn knx_frame(s: &[bool], l: &mut Labels) -> Option<(Value, Option<Vec<u8>>)> {
    // The receiver only takes frames whose first block passed, so its fields can be trusted.
    let raw = wmbus::s_raw(s)?;
    wmbus::is_knx(&raw).then(|| match wmbus::blocks_a(&raw) {
        Some(d) => {
            let src = (d.len() >= 13).then(|| [&[3], &d[4..10], &d[11..13]].concat());
            (knx_decode(&d, l), src)
        }
        None => (crc_failed("KNX-RF"), None),
    })
}

/// KNX RF 1.1 data without the block CRCs: L, C, Esc, RF-Info, SN/DoA (6), KNX-Ctrl, source (2),
/// destination (2), L/NPCI, TPCI, APCI (+ 6-bit value), data.
pub fn knx_decode(d: &[u8], l: &mut Labels) -> Value {
    if d.len() < 18 {
        return crc_failed("KNX-RF");
    }
    let group = d[15] & 0x80 != 0;
    let dst = u16::from_be_bytes([d[13], d[14]]);
    let apci = ((d[16] as u16 & 3) << 8 | d[17] as u16) & 0x3C0;
    let kind = match apci {
        0x000 => "read",
        0x040 => "response",
        0x080 => "write",
        _ => "management",
    };
    let mut e = json!({
        "protocol": "KNX-RF",
        "id": l.label(&[&[3], &d[4..10], &d[11..13]].concat()),
        "crc_ok": true,
        "message": kind,
    });
    let mut parts = vec![];
    if group {
        let ga = format!("{}/{}/{}", dst >> 11, (dst >> 8) & 7, dst & 0xFF);
        parts.push(format!("{kind} {ga}"));
        e["group"] = json!(ga);
    } else {
        parts.push(format!(
            "{kind} to {}",
            l.label(&[&[3], &d[4..10], &d[13..15]].concat())
        ));
    }
    if group && apci != 0 {
        let data = &d[18..];
        match data.len() {
            0 => {
                let v = d[17] & 0x3F;
                e["value"] = json!(v);
                if v <= 1 {
                    e["dpt"] = json!("1.001 switch");
                    parts.push(if v == 1 { "on" } else { "off" }.into());
                } else {
                    parts.push(format!("value {v}"));
                }
            }
            1 => {
                let pct = (data[0] as f64 * 100.0 / 255.0).round();
                e["value"] = json!(pct);
                e["dpt"] = json!("5.001 percent");
                parts.push(format!("{pct} %"));
            }
            2 => {
                let mut m = ((data[0] as i32 & 7) << 8) | data[1] as i32;
                if data[0] & 0x80 != 0 {
                    m -= 2048;
                }
                let v = (m << ((data[0] >> 3) & 0x0F)) as f64 / 100.0;
                e["value"] = json!(v);
                e["dpt"] = json!("9.xxx 2-byte float (e.g. °C)");
                parts.push(format!("{v:.2}"));
            }
            _ => {
                e["data_hex"] = json!(crate::hex(data));
                parts.push(format!("{} bytes", data.len()));
            }
        }
    }
    e["summary"] = json!(parts.join(" · "));
    e
}

/// ELV PCA 301: channel, command, address (3), state, data (4), CRC.
pub fn pca_decode(b: &[u8], l: &mut Labels) -> Value {
    if b.len() != PCA_LEN || crc16(b, 0x8005, 0) != 0 {
        return crc_failed("PCA 301");
    }
    // The base station fills the data bytes with AA when it asks or commands.
    let from_base = b[6..10] == [0xAA; 4];
    let on = b[5] != 0;
    let kind = match (b[1], from_base) {
        (0x04, true) => "reading request",
        (0x04, false) => "reading",
        (0x05, true) => "switch command",
        (0x05, false) => "switch state",
        (0x06, _) => "identify",
        (0x11, _) => "pairing",
        _ => "unknown message",
    };
    let mut e = json!({
        "protocol": "PCA 301",
        "id": l.label(&[&[4], &b[2..5]].concat()),
        "crc_ok": true,
        "channel": b[0],
        "message": kind,
    });
    let mut s = kind.to_string();
    if b[1] == 0x04 && !from_base {
        let w = u16::from_be_bytes([b[6], b[7]]) as f64 / 10.0;
        let kwh = u16::from_be_bytes([b[8], b[9]]) as f64 / 100.0;
        e["on"] = json!(on);
        e["power_w"] = json!(w);
        e["energy_kwh"] = json!(kwh);
        s = format!(
            "{} · {w:.1} W · {kwh:.2} kWh",
            if on { "on" } else { "off" }
        );
    } else if b[1] == 0x05 {
        e["on"] = json!(on);
        s = format!("{kind} · {}", if on { "on" } else { "off" });
    }
    e["summary"] = json!(s);
    e
}

/// A tado° MAC frame (without length byte and CRC), and the bytes its "id" label was made from
/// (for the stable ID). `None` for a wake-up call before the last of its train (a train is up to
/// 254 frames, one every 4 ms; its last one stands for it). `salt` and `keys` open data and
/// broadcast frames (see [`tado_open`]); `frags` holds 6LoWPAN fragments of decrypted messages.
pub fn tado_decode(
    b: &[u8],
    l: &mut Labels,
    salt: Option<&[u8; 16]>,
    keys: &TadoKeys,
    frags: &mut crate::thread::Reassembly,
) -> Option<(Value, Option<Vec<u8>>)> {
    // A device's number comes from the first two bytes of its address (as sent).
    let ab = |a: Option<&[u8]>| a.filter(|a| **a != [0xFF, 0xFF]).map(|a| [&[5], a].concat());
    let mut dev = |a: Option<&[u8]>| match a {
        Some([0xFF, 0xFF]) => "everyone".to_string(),
        Some(a) => l.label(&[&[5], a].concat()),
        None => "?".into(),
    };
    // The owner's key is the system's: any of them may open a frame; one entered on either end
    // that fails says the key does not fit.
    let open = |e: &mut Value, ends: [Option<&[u8]>; 2]| {
        let pt = tado_open(b, keys);
        if pt.is_none() && ends.iter().flatten().any(|a| salt.is_some_and(|k| keys.iter().any(|(s, _)| *s == crate::ble::stable_id(k, &[&[5], *a].concat())))) {
            e["key_error"] = json!("the network key does not fit");
        }
        if pt.is_some() {
            e["encrypted"] = json!(false);
            e["decrypted"] = json!(true);
        }
        pt
    };
    let idb;
    let mut e = json!({ "protocol": "tado°", "crc_ok": true });
    let fc = u16::from_le_bytes([*b.first()?, *b.get(1)?]);
    let (kind, summary) = match (b[0], fc) {
        // Multipurpose frame (short frame control): seq, PAN, destination (2), Rendezvous Time IE, termination IE.
        (0x25, _) if b.len() >= 12 => {
            let rt = u16::from_le_bytes([b[8], b[9]]);
            if rt != 0 {
                return None;
            }
            let to = dev(b.get(4..6));
            idb = ab(b.get(4..6));
            e["id"] = json!(to.clone());
            ("wake-up call", format!("wake-up call › {to}"))
        }
        // Data (0xEC69, 0xEC79 with frame pending): seq, destination (8), source (8, last 3 encrypted).
        (_, 0xEC69 | 0xEC79) if b.len() >= 20 => {
            let (to, from) = (dev(b.get(3..5)), dev(b.get(11..13)));
            idb = ab(b.get(11..13));
            e["id"] = json!(from);
            e["to"] = json!(to.clone());
            e["encrypted"] = json!(true);
            e["bytes"] = json!(b.len() - 16);
            match open(&mut e, [b.get(11..13), b.get(3..5)]) {
                Some(pt) => ("data", format!("data › {to} · {}", tado_app(b, &pt, &mut e, frags))),
                None => ("data", format!("data › {to} · encrypted · {} bytes", b.len() - 16)),
            }
        }
        // Broadcast (0xE849, 0xE859): seq, FFFF, source (8), security, then encrypted.
        (_, 0xE849 | 0xE859) if b.len() >= 14 => {
            e["id"] = json!(dev(b.get(5..7)));
            idb = ab(b.get(5..7));
            e["to"] = json!("everyone");
            e["encrypted"] = json!(true);
            let s = if open(&mut e, [b.get(5..7), None]).is_some() { "decrypted" } else { "encrypted" };
            ("broadcast", format!("broadcast · {s}"))
        }
        // Enhanced acknowledgement: seq, destination, source, CSL IE (phase, period), termination, FCS.
        (_, 0xEE42) if b.len() >= 29 => {
            if crate::zigbee::fcs(&b[..27]) != u16::from_le_bytes([b[27], b[28]]) {
                return Some((crc_failed("tado°"), None));
            }
            let (to, from) = (dev(b.get(3..5)), dev(b.get(11..13)));
            idb = ab(b.get(11..13));
            let period = u16::from_le_bytes([b[23], b[24]]) as f64 * 320e-6;
            e["id"] = json!(from);
            e["to"] = json!(to.clone());
            e["listen_period_s"] = json!(period);
            ("acknowledgement", format!("acknowledgement › {to} · listens every {period:.2} s"))
        }
        // Others (beacons, beacon requests) by the standard header.
        _ => {
            let h = crate::zigbee::mhr(b)?;
            e["id"] = json!(dev(h.src.get(..2)));
            idb = ab(h.src.get(..2));
            let kind = ["beacon", "data", "acknowledgement", "command"][h.ftype as usize];
            e["encrypted"] = json!(h.secured);
            (kind, if h.secured { format!("{kind} · encrypted") } else { kind.to_string() })
        }
    };
    e["message"] = json!(kind);
    e["seq"] = json!(b.get(if b[0] == 0x25 { 1 } else { 2 }));
    e["summary"] = json!(summary);
    Some((e, idb))
}

/// A tado° data or broadcast frame opened with one of the owner's network keys: AES-CCM* with the
/// first 13 frame bytes as nonce, the first 16 as authenticated data, a 4-byte MIC at the end,
/// and a CRC-16/KERMIT (the 802.15.4 FCS) over the header and plaintext as the plaintext's last 2
/// bytes. The plaintext without that FCS, or `None` if no key opens it.
pub fn tado_open(b: &[u8], keys: &TadoKeys) -> Option<Vec<u8>> {
    let n = b.len();
    if n < 16 + 2 + 4 {
        return None;
    }
    keys.iter().find_map(|(_, k)| {
        let pt = crate::zwave_sec::ccm_open(k, &b[..13], &b[..16], &b[16..n - 4], &b[n - 4..])?;
        let (body, fcs) = pt.split_at(pt.len() - 2);
        (crate::zigbee::fcs(&[&b[..16], body].concat()) == u16::from_le_bytes([fcs[0], fcs[1]])).then(|| body.to_vec())
    })
}

/// A decrypted data frame's plaintext (`b`: the frame): the last 3 source address bytes, a type
/// byte, a 4-byte counter, then 6LoWPAN (IPHC, compressed UDP) and CoAP whose payload is a list of
/// (tag (2), length (1), value) records, big-endian. Adds the readings to `e["values"]` and returns
/// the summary. A message too large for one frame comes in 6LoWPAN fragments: each waits in
/// `frags` and the one that completes the message carries it.
fn tado_app(b: &[u8], pt: &[u8], e: &mut Value, frags: &mut crate::thread::Reassembly) -> String {
    let (Some(src), Some(dst)) = (b.get(11..16).zip(pt.get(..3)).map(|(a, z)| [a, z].concat()), b.get(3..11)) else {
        return "decrypted".into();
    };
    if matches!(pt.get(8), Some(0xC0..=0xC7 | 0xE0..=0xE7)) {
        let Some((whole, n)) = frags.add(&pt[8..], &src, dst) else {
            return "decrypted · 6LoWPAN fragment".into();
        };
        e["fragments"] = json!(n);
        return tado_app(b, &[&pt[..8], &whole].concat(), e, frags);
    }
    let Some(ip) = crate::thread::iphc(pt, 8, &src, dst).filter(|ip| ip.ports.is_some()) else {
        return "decrypted · 6LoWPAN".into();
    };
    // The URI names the home and the device's serial number: only the method is kept.
    let mut scratch = json!({});
    let (_, payload) = crate::thread::coap(&pt[ip.at..], &mut scratch);
    let method = scratch["coap"].as_str().unwrap_or("CoAP").to_string();
    let mut v = serde_json::Map::new();
    let mut at = 0;
    while let (Some(t), Some(&len)) = (payload.get(at..at + 2), payload.get(at + 2)) {
        let Some(x) = payload.get(at + 3..at + 3 + len as usize) else { break };
        at += 3 + len as usize;
        let uint = x.iter().fold(0u64, |a, &c| a << 8 | c as u64);
        let centi = |v: u64| json!((v as u16 as i16) as f64 / 100.0);
        let (k, val) = match (t, x.len()) {
            ([0x01, 0x2D], 2) => ("temperature_c", centi(uint)),
            ([0x40, 0x60], 2) => ("room_temperature_c", centi(uint)),
            ([0x62, 0x80], 2) => ("set_point_c", centi(uint)),
            ([0x01, 0x35], 1..=2) => ("humidity", json!(uint as f64 / 10.0)),
            ([0x40, 0xA0], 1) => ("heat_demand_pct", json!(uint)),
            ([0x01, 0x62], 2) => ("battery_mv", json!(uint)),
            ([0x62, 0xE0], 1) => ("window_open", json!(uint == 1)),
            _ => continue,
        };
        v.insert(k.into(), val);
    }
    if !v.is_empty() {
        e["values"] = Value::Object(v);
    }
    e["coap"] = json!(method);
    format!("decrypted · CoAP {method}")
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    use crate::phy::bits_of;

    /// Whitened CC1101 frame after the sync: `d` from its length byte, then the CRC.
    pub fn cc(d: &[u8]) -> Vec<u8> {
        let mut b = d.to_vec();
        b.extend(crc16(d, 0x8005, 0xFFFF).to_be_bytes());
        b.iter().zip(pn9(b.len())).map(|(x, k)| x ^ k).collect()
    }

    /// The BidCoS scramble, inverse of [`descramble`].
    pub fn scramble(d: &[u8]) -> Vec<u8> {
        let mut b = d.to_vec();
        let n = d.len() - 1;
        b[1] = !d[1] ^ 0x89;
        for i in 2..n {
            b[i] = b[i - 1].wrapping_add(0xDC) ^ d[i];
        }
        b[n] = d[n] ^ d[2];
        b
    }

    /// Symbols: `pre` bytes of AA, the sync, then `body`.
    pub fn syms(pre: usize, sync: u64, sync_len: u32, body: &[u8]) -> Vec<bool> {
        std::iter::repeat_n(0xAAu64, pre)
            .flat_map(|b| bits_of(b, 8))
            .chain(bits_of(sync, sync_len))
            .chain(body.iter().flat_map(|&x| bits_of(x as u64, 8)))
            .chain(bits_of(0xAA, 8))
            .collect()
    }

    /// Instantaneous frequency (Hz) at `rate` of a MAX! frame, or with `bidcos` a Homematic one,
    /// from its length byte (scrambled and whitened here).
    pub fn cc_freq(d: &[u8], bidcos: bool, rate: f64) -> Vec<f32> {
        let (sync, body) = if bidcos { (BIDCOS_SYNC, cc(&scramble(d))) } else { (MAX_SYNC, cc(d)) };
        crate::phy::synth::fsk(&syms(8, sync, 32, &body), CC_BAUD, rate, CC_DEV, None)
    }

    /// tado° frame after the sync: length byte, `d`, CRC-16 (0x8005, init FFFF, MSB first).
    pub fn tado(d: &[u8]) -> Vec<u8> {
        let mut b = vec![d.len() as u8];
        b.extend(d);
        b.extend(crc16(&b, 0x8005, 0xFFFF).to_be_bytes());
        b
    }

    /// PCA 301 frame on air: `d` (10 bytes) and its CRC.
    pub fn pca(d: &[u8]) -> Vec<u8> {
        let mut b = d.to_vec();
        b.extend(crc16(d, 0x8005, 0).to_be_bytes());
        b
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::phy::synth::{fsk, iq, noisy};

    fn run(freq: Vec<f32>) -> Vec<Value> {
        let rate = MIN_RATE;
        let iq = noisy(&iq(&freq, rate, 8e3), 4000, 0.2, 9);
        let mut rx = Rx::new(rate);
        let mut out = ChannelOutput::default();
        rx.process(&iq, &mut out);
        assert!(out.events.iter().all(|e| e.kind == "homeauto"));
        out.events.into_iter().map(|e| e.payload).collect()
    }

    fn cc_run(sync: u64, body: &[u8]) -> Vec<Value> {
        run(fsk(
            &syms(8, sync, 32, body),
            CC_BAUD,
            MIN_RATE,
            CC_DEV,
            None,
        ))
    }

    #[test]
    fn pn9_matches_the_cc1101_sequence() {
        assert_eq!(pn9(6), [0xFF, 0xE1, 0x1D, 0x9A, 0xED, 0x85]);
    }

    /// A radiator thermostat: auto, battery low, valve 35 %, set 21.5 °C, measured 20.3 °C.
    const MAX_STATE: [u8; 17] = [
        16, 0x42, 0x04, 0x60, 0x0A, 0xBC, 0xDE, 0, 0, 0, 0, 0x80, 35, 43, 0, 203, 0,
    ];

    /// With the install's salt every good frame carries a stable hash of its sender, never the address.
    #[test]
    fn stable_id_with_salt() {
        let freq = fsk(
            &syms(8, MAX_SYNC, 32, &cc(&MAX_STATE)),
            CC_BAUD,
            MIN_RATE,
            CC_DEV,
            None,
        );
        let x = noisy(&iq(&freq, MIN_RATE, 8e3), 4000, 0.2, 9);
        let id = |settings: Value| {
            let mut rx = Rx::new(MIN_RATE);
            rx.set_settings(settings).unwrap();
            let mut out = ChannelOutput::default();
            rx.process(&x, &mut out);
            out.events[0].payload["stable_id"].clone()
        };
        let a = id(json!({ "stable_salt": "00112233445566778899aabbccddeeff" }));
        assert_eq!(a.as_str().map(str::len), Some(16));
        assert!(!a.to_string().contains("0abcde"));
        assert_ne!(
            id(json!({ "stable_salt": "ffeeddccbbaa99887766554433221100" })),
            a
        );
        assert!(id(json!({})).is_null());
    }

    #[test]
    fn max_thermostat_through_the_receiver() {
        let ev = cc_run(MAX_SYNC, &cc(&MAX_STATE));
        assert_eq!(ev.len(), 1, "{ev:?}");
        let p = &ev[0];
        assert_eq!(
            (p["protocol"].as_str(), p["id"].as_str(), p["to"].as_str()),
            (Some("MAX!"), Some("device #1"), Some("everyone"))
        );
        assert_eq!(
            (
                p["mode"].as_str(),
                p["valve_pct"].as_u64(),
                p["setpoint_c"].as_f64()
            ),
            (Some("auto"), Some(35), Some(21.5))
        );
        assert_eq!(
            (p["temperature_c"].as_f64(), p["battery_low"].as_bool()),
            (Some(20.3), Some(true))
        );
        let mut bad = cc(&MAX_STATE);
        bad[9] ^= 4;
        assert_eq!(cc_run(MAX_SYNC, &bad), vec![crc_failed("MAX!")]);
    }

    #[test]
    fn max_window_and_wall_thermostat() {
        let mut l = Labels::default();
        let w = max_decode(&[11, 1, 0, 0x30, 1, 2, 3, 0, 0, 0, 0, 0x02], &mut l);
        assert_eq!(
            (w["window_open"].as_bool(), w["battery_low"].as_bool()),
            (Some(true), Some(false))
        );
        // 0x80 in the setpoint byte is the 9th bit of the temperature: 256 + 4 = 26.0 °C.
        let t = max_decode(&[12, 1, 0, 0x42, 1, 2, 4, 0, 0, 0, 0, 0x80 | 40, 4], &mut l);
        assert_eq!(
            (
                t["setpoint_c"].as_f64(),
                t["temperature_c"].as_f64(),
                t["id"].as_str()
            ),
            (Some(20.0), Some(26.0), Some("device #2"))
        );
    }

    #[test]
    fn bidcos_scramble_round_trips() {
        let d = [
            12, 0x9A, 0xA2, 0x70, 0x11, 0x22, 0x33, 0, 0, 0, 0x00, 0xE7, 55,
        ];
        assert_eq!(descramble(&scramble(&d)), d);
        assert_ne!(scramble(&d), d);
    }

    #[test]
    fn bidcos_weather_through_the_receiver() {
        // 23.1 °C, 55 % from a sensor to everyone.
        let d = [
            12, 0x9A, 0x86, 0x70, 0x11, 0x22, 0x33, 0, 0, 0, 0x00, 0xE7, 55,
        ];
        let ev = cc_run(BIDCOS_SYNC, &cc(&scramble(&d)));
        assert_eq!(ev.len(), 1, "{ev:?}");
        let p = &ev[0];
        assert_eq!(
            (
                p["protocol"].as_str(),
                p["message"].as_str(),
                p["temperature_c"].as_f64(),
                p["humidity_pct"].as_u64()
            ),
            (Some("Homematic"), Some("weather"), Some(23.1), Some(55))
        );
        let mut bad = cc(&scramble(&d));
        bad[5] ^= 1;
        assert_eq!(cc_run(BIDCOS_SYNC, &bad), vec![crc_failed("Homematic")]);
    }

    #[test]
    fn bidcos_switch_and_valve() {
        let mut l = Labels::default();
        let s = bidcos_decode(
            &[13, 1, 0x80, 0x02, 1, 2, 3, 4, 5, 6, 0x01, 0x01, 200, 0x80],
            &mut l,
        );
        assert_eq!(
            (
                s["level_pct"].as_f64(),
                s["battery_low"].as_bool(),
                s["to"].as_str()
            ),
            (Some(100.0), Some(true), Some("device #2"))
        );
        let v = bidcos_decode(&[11, 1, 0, 0x58, 1, 2, 3, 0, 0, 0, 0, 128], &mut l);
        assert_eq!(v["valve_pct"].as_f64(), Some(50.0));
    }

    fn knx(tpdu: &[u8]) -> Vec<u8> {
        // RF-Info, a domain address, KNX-Ctrl, source 1.1.5, destination 1/2/3, L/NPCI (group).
        let mut d = vec![
            0,
            0x44,
            0xFF,
            0x02,
            0x00,
            0xFA,
            0x12,
            0x34,
            0x56,
            0x78,
            0x00,
            0x11,
            0x05,
            0x0A,
            0x03,
            0x80 | 0x60 | 0x01,
        ];
        d.extend(tpdu);
        d[0] = d.len() as u8 - 1;
        d
    }

    fn knx_run(chips: &[bool]) -> Vec<Value> {
        run(wmbus::synth::freq(chips, true, MIN_RATE))
    }

    #[test]
    fn knx_temperature_through_the_receiver() {
        // GroupValue_Write, DPT 9: 21.5 °C (E 1, M 1075).
        let d = knx(&[0x00, 0x80, 0x0C, 0x33]);
        for inv in [false, true] {
            let ev = knx_run(&wmbus::synth::s_chips(&d, inv));
            assert_eq!(ev.len(), 1, "{ev:?}");
            let p = &ev[0];
            assert_eq!(
                (
                    p["protocol"].as_str(),
                    p["group"].as_str(),
                    p["message"].as_str(),
                    p["value"].as_f64()
                ),
                (Some("KNX-RF"), Some("1/2/3"), Some("write"), Some(21.5))
            );
        }
        // A bad second block: the first passed, so it is KNX, but nothing else is trusted.
        let mut chips = wmbus::synth::s_chips(&d, false);
        let at = chips.len() - 40;
        chips[at] ^= true;
        chips[at + 1] ^= true;
        assert_eq!(knx_run(&chips), vec![crc_failed("KNX-RF")]);
    }

    #[test]
    fn knx_values_by_size() {
        let mut l = Labels::default();
        let on = knx_decode(&knx(&[0x00, 0x81]), &mut l);
        assert_eq!(
            (on["value"].as_u64(), on["summary"].as_str()),
            (Some(1), Some("write 1/2/3 · on"))
        );
        let dim = knx_decode(&knx(&[0x00, 0x40, 0xFF]), &mut l);
        assert_eq!(
            (dim["message"].as_str(), dim["value"].as_f64()),
            (Some("response"), Some(100.0))
        );
        // A negative float: -5.0 = -500 (M -500, E 0).
        let cold = knx_decode(&knx(&[0x00, 0x80, 0x86, 0x0C]), &mut l);
        assert_eq!(cold["value"].as_f64(), Some(-5.0));
    }

    #[test]
    fn wmbus_and_knx_keep_apart() {
        let d = wmbus::synth::frame("KAM", 12345678, 1, 7, 0, &[0x04, 0x13, 1, 0, 0, 0]);
        assert!(knx_run(&wmbus::synth::s_chips(&d, false)).is_empty());
        // The meter channel leaves KNX frames alone.
        let chips = wmbus::synth::s_chips(&knx(&[0x00, 0x81]), false);
        let iq = iq(&wmbus::synth::freq(&chips, true, MIN_RATE), MIN_RATE, 0.0);
        let mut out = ChannelOutput::default();
        wmbus::Rx::new(MIN_RATE).process(&iq, &mut out);
        assert!(out.events.is_empty(), "{:?}", out.events);
    }

    const PCA: [u8; 10] = [1, 0x04, 0x01, 0x02, 0x03, 1, 0x00, 0x7B, 0x01, 0xC8];

    fn pca_run(body: &[u8]) -> Vec<Value> {
        run(fsk(
            &syms(4, 0x2DD4, 16, body),
            PCA_BAUD,
            MIN_RATE,
            PCA_DEV,
            None,
        ))
    }

    #[test]
    fn pca301_reading_through_the_receiver() {
        let ev = pca_run(&pca(&PCA));
        assert_eq!(ev.len(), 1, "{ev:?}");
        let p = &ev[0];
        assert_eq!(
            (
                p["protocol"].as_str(),
                p["on"].as_bool(),
                p["power_w"].as_f64(),
                p["energy_kwh"].as_f64()
            ),
            (Some("PCA 301"), Some(true), Some(12.3), Some(4.56))
        );
        let mut bad = pca(&PCA);
        bad[7] ^= 1;
        assert_eq!(pca_run(&bad), vec![crc_failed("PCA 301")]);
        // One AA before the sync is not enough: other bits, AA 2DD4, 12 bytes.
        let lone = syms(0, 0x0033_CCAA_2DD4, 40, &bad);
        assert!(run(fsk(&lone, PCA_BAUD, MIN_RATE, PCA_DEV, None)).is_empty());
        let mut l = Labels::default();
        let ask = pca_decode(&pca(&[1, 0x04, 1, 2, 3, 0, 0xAA, 0xAA, 0xAA, 0xAA]), &mut l);
        assert_eq!(
            (ask["message"].as_str(), ask.get("power_w")),
            (Some("reading request"), None)
        );
    }

    /// tado° frames with made-up addresses: a wake-up call, an encrypted data frame, an
    /// enhanced acknowledgement.
    const TADO_DST: [u8; 8] = [0x21, 0x43, 0x65, 0x87, 0x07, 0xC5, 0x1B, 0x00];
    const TADO_SRC: [u8; 8] = [0x10, 0x32, 0x54, 0x76, 0x07, 0xC5, 0x1B, 0x00];

    fn tado_wake(rt: u16) -> Vec<u8> {
        let mut b = vec![0x25, 0x17, 0xCD, 0xAB, 0x21, 0x43, 0x82, 0x0E];
        b.extend(rt.to_le_bytes());
        b.extend([0x80, 0x3F]);
        b
    }

    fn tado_data() -> Vec<u8> {
        let mut b = vec![0x69, 0xEC, 0x18];
        b.extend(TADO_DST);
        b.extend(&TADO_SRC[..5]);
        b.extend((0..40u8).map(|i| i.wrapping_mul(37) ^ 0x5A));
        b
    }

    fn tado_ack() -> Vec<u8> {
        let mut b = vec![0x42, 0xEE, 0x18];
        b.extend(TADO_SRC);
        b.extend(TADO_DST);
        b.extend([0x04, 0x0D, 0x9F, 0xA4, 0x35, 0x0C, 0x80, 0x3F]);
        b.extend(crate::zigbee::fcs(&b).to_le_bytes());
        b
    }

    fn tado_run(frames: &[Vec<u8>]) -> Vec<Value> {
        let syms: Vec<bool> = frames.iter().flat_map(|f| {
            let mut s = syms(4, TADO_SYNC, 32, &tado(f));
            s.extend(std::iter::repeat_n(false, 200));
            s
        }).collect();
        run(fsk(&syms, TADO_BAUD, MIN_RATE, TADO_DEV, Some(0.5)))
    }

    #[test]
    fn tado_frames_through_the_receiver() {
        let ev = tado_run(&[tado_wake(24), tado_wake(12), tado_wake(0), tado_data(), tado_ack()]);
        let s: Vec<&str> = ev.iter().filter_map(|e| e["summary"].as_str()).collect();
        assert_eq!(
            s,
            [
                "wake-up call › device #1",
                "data › device #1 · encrypted · 40 bytes",
                "acknowledgement › device #2 · listens every 1.00 s"
            ]
        );
        assert_eq!((ev[1]["id"].as_str(), ev[2]["id"].as_str()), (Some("device #2"), Some("device #1")));
        assert!(ev.iter().all(|e| e["protocol"] == "tado°" && e["crc_ok"] == true));
        // No address bytes in any event.
        assert!(!ev.iter().any(|e| e.to_string().contains("4321") || e.to_string().contains("3210")));
    }

    /// Bursts 90 kHz above and 70 kHz below the dial (an RTL-SDR's crystal far off) decode
    /// after the retune, with their offsets; the retune does not let a bad CRC through.
    #[test]
    fn tado_far_off_frequency() {
        let rate = MIN_RATE;
        let burst = |f: &[u8], off| {
            let s = syms(4, TADO_SYNC, 32, &tado(f));
            noisy(&iq(&fsk(&s, TADO_BAUD, rate, TADO_DEV, Some(0.5)), rate, off), 3000, 0.2, 4)
        };
        let mut bad = tado(&tado_data());
        bad[9] ^= 0x10;
        let bad = noisy(&iq(&fsk(&syms(4, TADO_SYNC, 32, &bad), TADO_BAUD, rate, TADO_DEV, Some(0.5)), rate, 90e3), 3000, 0.2, 5);
        let x = [burst(&tado_data(), 90e3), burst(&tado_ack(), -70e3), bad, vec![Complex32::default(); 2000]].concat();
        let mut rx = Rx::new(rate);
        let mut out = ChannelOutput::default();
        for c in x.chunks(5000) {
            rx.process(c, &mut out);
        }
        let ev: Vec<&Value> = out.events.iter().map(|e| &e.payload).collect();
        assert_eq!(ev.len(), 3, "{ev:?}");
        assert_eq!(ev[0]["summary"], "data › device #1 · encrypted · 40 bytes");
        assert_eq!(ev[1]["summary"], "acknowledgement › device #2 · listens every 1.00 s");
        assert_eq!(*ev[2], crc_failed("tado°"));
        for (e, want) in ev[..2].iter().zip([90.0, -70.0]) {
            let got = e["offset_khz"].as_f64().unwrap();
            assert!((got - want).abs() < 3.0, "{got} {want}");
        }
    }

    #[test]
    fn tado_bad_checks() {
        let mut on_air = tado(&tado_data());
        on_air[9] ^= 0x10;
        let ev = run(fsk(&syms(4, TADO_SYNC, 32, &on_air), TADO_BAUD, MIN_RATE, TADO_DEV, Some(0.5)));
        assert_eq!(ev, vec![crc_failed("tado°")]);
        // A good radio CRC but a wrong MAC FCS in an acknowledgement.
        let mut ack = tado_ack();
        ack[20] ^= 1;
        assert_eq!(tado_decode(&ack, &mut Labels::default(), None, &vec![], &mut Default::default()), Some((crc_failed("tado°"), None)));
        // Too short to be anything.
        assert_eq!(tado_decode(&[0x69], &mut Labels::default(), None, &vec![], &mut Default::default()), None);
    }

    const SALT: [u8; 16] = [7; 16];
    const KEY: [u8; 16] = *b"made-up tado key";

    /// A data frame from TADO_SRC sealed under `key`: the last 3 source bytes, type, counter,
    /// IPHC (link-local from the MAC addresses), compressed UDP, a CoAP PUT whose URI holds a
    /// serial number, and records: temperature, set point, heat demand, battery and a serial.
    fn tado_sealed(key: &[u8; 16]) -> Vec<u8> {
        tado_sealed_with(key, &[&[0x7F, 0x33, 0xF7, 0xBB][..], &tado_coap()].concat())
    }

    /// The CoAP message of `tado_sealed`.
    fn tado_coap() -> Vec<u8> {
        let mut c = vec![0x50, 0x03, 0x12, 0x34, 0xBC];
        c.extend(b"VA1234567890");
        c.push(0xFF);
        c.extend([0x01, 0x2D, 2, 0x08, 0x66, 0x62, 0x80, 2, 0x07, 0xD0, 0x40, 0xA0, 1, 42, 0x01, 0x62, 2, 0x09, 0xC4]);
        c.extend([0x02, 0x60, 3, b'V', b'A', b'9']);
        c
    }

    /// A data frame from TADO_SRC sealed under `key` carrying `lowpan` after type and counter.
    fn tado_sealed_with(key: &[u8; 16], lowpan: &[u8]) -> Vec<u8> {
        let mut h = vec![0x69, 0xEC, 0x19];
        h.extend(TADO_DST);
        h.extend(&TADO_SRC[..5]);
        let mut pt = TADO_SRC[5..].to_vec();
        pt.extend([0x04, 9, 0, 0, 0]);
        pt.extend(lowpan);
        pt.extend(crate::zigbee::fcs(&[&h[..], &pt].concat()).to_le_bytes());
        let ct = crate::thread::ccm_seal(key, &h[..13], &h[..16], &pt, 4);
        [h, ct].concat()
    }

    fn src_sid() -> String {
        crate::ble::stable_id(&SALT, &[5, TADO_SRC[0], TADO_SRC[1]])
    }

    /// A key entered on the sender's row (by its stable ID) opens its frames; the readings are
    /// read, the URI and other records (serial numbers) are not shown.
    #[test]
    fn tado_decrypts_with_the_key_entered_on_its_row() {
        let keys = vec![(src_sid(), KEY)];
        let (e, idb) = tado_decode(&tado_sealed(&KEY), &mut Labels::default(), Some(&SALT), &keys, &mut Default::default()).unwrap();
        assert_eq!(e["values"], json!({"temperature_c": 21.5, "set_point_c": 20.0, "heat_demand_pct": 42, "battery_mv": 2500}));
        assert_eq!((&e["decrypted"], &e["encrypted"], &e["summary"]), (&json!(true), &json!(false), &json!("data › device #1 · decrypted · CoAP PUT")));
        // The row's stable ID is the one the key was entered for.
        assert_eq!(crate::ble::stable_id(&SALT, &idb.unwrap()), src_sid());
        let text = e.to_string();
        assert!(!text.contains("VA") && !text.contains("3210") && !text.contains("2143"), "{text}");
        // A frame changed after sealing does not open.
        let mut bad = tado_sealed(&KEY);
        bad[20] ^= 1;
        assert!(tado_open(&bad, &keys).is_none());
    }

    /// The message of `tado_sealed` in three 6LoWPAN fragments (RFC 4944: 91 bytes uncompressed,
    /// offsets in 8-byte units of it), arriving out of order, with one lost, and after the timeout.
    #[test]
    fn tado_fragments_put_back_together() {
        let keys = vec![(src_sid(), KEY)];
        let c = tado_coap();
        let size = 48 + c.len() as u16;
        let frag1 = [&[0xC0 | (size >> 8) as u8, size as u8, 0xAB, 0xCD, 0x7F, 0x33, 0xF7, 0xBB][..], &c[..16]].concat();
        let fragn = |off: usize, data: &[u8]| [&[0xE0 | (size >> 8) as u8, size as u8, 0xAB, 0xCD, (off / 8) as u8][..], data].concat();
        let [f1, f2, f3] = [frag1, fragn(64, &c[16..32]), fragn(80, &c[32..])].map(|l| tado_sealed_with(&KEY, &l));
        let mut frags = crate::thread::Reassembly::default();
        let decode = |f: &[u8], frags: &mut crate::thread::Reassembly| tado_decode(f, &mut Labels::default(), Some(&SALT), &keys, frags).unwrap().0;
        // Out of order: the last, the first, then the middle one completes it.
        for f in [&f3, &f1] {
            assert_eq!(decode(f, &mut frags)["summary"], "data › device #1 · decrypted · 6LoWPAN fragment");
        }
        let e = decode(&f2, &mut frags);
        assert_eq!((&e["summary"], &e["fragments"]), (&json!("data › device #1 · decrypted · CoAP PUT"), &json!(3)));
        assert_eq!(e["values"], json!({"temperature_c": 21.5, "set_point_c": 20.0, "heat_demand_pct": 42, "battery_mv": 2500}));
        // One lost: nothing is made of the other two, even when a duplicate comes.
        for f in [&f1, &f3, &f3] {
            assert!(decode(f, &mut frags).get("values").is_none());
        }
        // The missing piece after 60 s: the rest was dropped.
        frags.now += 61.0;
        assert!(decode(&f2, &mut frags).get("values").is_none());
        // A datagram larger than 1280 bytes is never collected.
        let big = tado_sealed_with(&KEY, &[0xC5, 0x10, 0, 1, 0x7F, 0x33, 0xF7, 0xBB, 0x50]);
        assert!(decode(&big, &mut frags).get("values").is_none());
    }

    #[test]
    fn tado_wrong_key_and_neighbours() {
        let frame = tado_sealed(&KEY);
        let wrong = *b"not the tado key";
        // A wrong key on the sender's row: it does not fit.
        let (e, _) = tado_decode(&frame, &mut Labels::default(), Some(&SALT), &vec![(src_sid(), wrong)], &mut Default::default()).unwrap();
        assert_eq!((&e["key_error"], &e["encrypted"], e.get("values")), (&json!("the network key does not fit"), &json!(true), None));
        // A key entered for another system: a neighbour's frames just stay encrypted.
        let (e, _) = tado_decode(&frame, &mut Labels::default(), Some(&SALT), &vec![("0011223344556677".into(), wrong)], &mut Default::default()).unwrap();
        assert!(e.get("key_error").is_none() && e["encrypted"] == true);
        // The system's key entered on another of its devices opens this one too.
        let (e, _) = tado_decode(&frame, &mut Labels::default(), Some(&SALT), &vec![("0011223344556677".into(), KEY)], &mut Default::default()).unwrap();
        assert_eq!(e["decrypted"], true);
    }

    /// Keys come by stable ID; the settings read back and errors never hold the ID or the key.
    #[test]
    fn tado_keys_by_stable_id_in_settings() {
        let mut rx = Rx::new(MIN_RATE);
        let key = "6D6164652D7570207461646F206B6579";
        rx.set_settings(json!({ "stable_salt": "07070707070707070707070707070707", "keys": { format!("sid:{}", src_sid()): key } })).unwrap();
        assert_eq!(rx.settings(), json!({ "keys_set": 1 }));
        assert_eq!(rx.tado_keys, vec![(src_sid(), KEY)]);
        for bad in [json!({ "AA:BB:CC:DD:EE:FF": key }), json!({ format!("sid:{}", src_sid()): "secret12" })] {
            let e = rx.set_settings(json!({ "keys": bad })).unwrap_err().to_string();
            assert!(!e.contains("AA:BB") && !e.contains("secret12") && !e.contains(&src_sid()), "{e}");
        }
        rx.set_settings(json!({ "keys": {} })).unwrap();
        assert_eq!(rx.settings(), json!({}));
    }

    /// A recording of a real tado° V3+ system, 16-bit stereo I/Q WAV:
    /// `RUSTSDR_TADO_WAV=path RUSTSDR_TADO_SHIFT=<Hz from the recording's centre to the tado signal>
    /// cargo test --release -p sdr-ch-packets real_tado_recording -- --ignored --nocapture`.
    /// Without a shift, the centre is read from a RustSDR file name (`…_<Hz>Hz_<rate>sps.wav`) and
    /// the shift is to 868.3237 MHz.
    #[test]
    #[ignore]
    fn real_tado_recording() {
        let Ok(path) = std::env::var("RUSTSDR_TADO_WAV") else { return };
        let raw = std::fs::read(&path).expect("recording");
        let data = raw.windows(4).position(|w| w == b"data").expect("data chunk") + 8;
        let num = |tag: &str| -> Option<f64> {
            let name = std::path::Path::new(&path).file_name()?.to_str()?;
            name.split('_').find_map(|p| p.strip_suffix(tag)?.parse().ok())
        };
        let rate = num("sps.wav").unwrap_or(2.048e6);
        let shift = std::env::var("RUSTSDR_TADO_SHIFT").ok().and_then(|v| v.parse().ok())
            .unwrap_or_else(|| 868.3237e6 - num("Hz").expect("centre in the file name"));
        let mut iq: Vec<Complex32> = raw[data..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| Complex32::new(i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0, i16::from_le_bytes([c[2], c[3]]) as f32 / 32768.0))
            .collect();
        sdr_dsp::Nco::new(shift, rate).mix(&mut iq);
        let factor = ((rate / MIN_RATE).floor() as usize).max(1);
        let mut dec = sdr_dsp::Decimator::new(factor);
        let mut rx = Rx::new(rate / factor as f64);
        let mut out = ChannelOutput::default();
        for c in iq.chunks(65_536) {
            let mut d = Vec::new();
            dec.process(c, &mut d);
            rx.process(&d, &mut out);
        }
        let ev: Vec<&Value> = out.events.iter().map(|e| &e.payload).filter(|p| p["protocol"] == "tado°").collect();
        let ok = ev.iter().filter(|p| p["crc_ok"] == true).count();
        for p in &ev {
            println!("{}", p["summary"]);
        }
        println!("{ok} of {} tado° frames passed their check", ev.len());
        assert!(ok > 0 && ok * 10 >= ev.len() * 9);
    }
}
