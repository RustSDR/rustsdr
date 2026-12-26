//! Graw DFM-06 / DFM-09 / DFM-17 (and PS-15), from docs/specs/sonde.md §1: 2-FSK at 2500 chips/s,
//! Manchester, 280-bit frames back to back (sync 0x45CF, then a CONF block of 7 and two DAT blocks
//! of 13 interleaved extended-Hamming [8,4] codewords). There is no CRC: Hamming, the packet ID
//! cycle, the frame counter and plausibility are the checks. One event per second, on packet 8.
//!
//! The serial channel rule, the temperature and the battery voltage are ported from zilog80's
//! rs1729/RS `demod/mod/dfm09mod.c` (`conf_out`, `get_Temp`; GPL-3.0, © zilog80; see THIRD_PARTY.md).

use super::{Slicer, Telemetry, gps_epoch_secs, stamp, steinhart, sync};

pub const CHIP_RATE: f64 = 2500.0;
/// Sync word 0x45CF as Manchester chips (1 -> 01, 0 -> 10).
const SYNC: u64 = 0b1001_1010_1001_1001_0101_1010_0101_0101;
const FRAME_BITS: usize = 280;
/// The 16 valid codewords (c0 as the MSB); the index is the nibble.
pub const CODEWORDS: [u8; 16] = [
    0x00, 0x1E, 0x2D, 0x33, 0x4B, 0x55, 0x66, 0x78, 0x87, 0x99, 0xAA, 0xB4, 0xCC, 0xD2, 0xE1, 0xFF,
];

/// A codeword's nibble and whether it needed a correction; `None` at distance >= 2.
fn hamming(cw: u8) -> Option<(u8, bool)> {
    CODEWORDS
        .iter()
        .position(|&c| (c ^ cw).count_ones() <= 1)
        .map(|n| (n as u8, CODEWORDS[n] != cw))
}

/// De-interleaves and decodes a block of `bits.len() / 8` codewords to nibbles. `None` if any is
/// uncorrectable or more than `max_fix` needed a correction.
fn block(bits: &[bool], max_fix: usize) -> Option<Vec<u8>> {
    let l = bits.len() / 8;
    let mut fixes = 0;
    let mut out = Vec::with_capacity(l);
    for i in 0..l {
        let cw = (0..8).fold(0u8, |a, j| a | (bits[l * j + i] as u8) << (7 - j));
        let (n, fixed) = hamming(cw)?;
        fixes += fixed as usize;
        out.push(n);
    }
    (fixes <= max_fix).then_some(out)
}

/// Nibbles as one big-endian number.
fn value(nibbles: &[u8]) -> u64 {
    nibbles.iter().fold(0, |a, &n| (a << 4) | n as u64)
}

/// `n` bits of a 48-bit DAT packet from bit `from` (bit 0 = MSB).
fn field(d: u64, from: u32, n: u32) -> u64 {
    (d >> (48 - from - n)) & ((1 << n) - 1)
}

/// A whole frame's blocks: CONF (7 nibbles) and the two DAT packets (52-bit values), each `None`
/// if it failed the Hamming rule.
fn frame(bits: &[bool]) -> (Option<Vec<u8>>, [Option<u64>; 2]) {
    (
        block(&bits[16..72], 2),
        [block(&bits[72..176], 4).map(|n| value(&n)), block(&bits[176..280], 4).map(|n| value(&n))],
    )
}

/// The model the serial's channel number hints at (Graw: only a hint).
fn model(ch: u8) -> &'static str {
    match ch {
        6 => "DFM-06",
        7 | 8 => "PS-15",
        0xA => "DFM-09",
        0xB | 0xD => "DFM-17",
        _ => "DFM",
    }
}

/// One DFM receiver: chip slicer, frame sync, and the per-sonde state (packet cycle, serial halves).
pub struct Dfm {
    slicer: Slicer,
    window: u64,
    /// When armed: (inverted, soft chips after the sync).
    chips: Option<(bool, Vec<f32>)>,
    /// DAT packets 0-8 of the current cycle (48 data bits each).
    pkts: [Option<u64>; 9],
    /// `frame` minus the packet 0 counter, mod 256: should stay constant.
    diff: Option<u32>,
    /// DFM-06: the empty channel 5 packet was seen.
    dfm06: bool,
    /// The last empty CONF channel (the serial comes next), the highest 0xC channel (the
    /// fallback), the serial channel in use and the halves it carried.
    nul_ch: u8,
    max_ch: u8,
    sn_ch: u8,
    half: [Option<u32>; 2],
    /// The 24-bit measurement CONF channels 0-8 (PTU and status).
    meas: [Option<u32>; 9],
    /// Last assembled (channel, serial), and the accepted one.
    cand: Option<(u8, u32)>,
    serial: Option<(u8, u32)>,
}

impl Dfm {
    pub fn new(rate: f64) -> Self {
        Self {
            slicer: Slicer::new(CHIP_RATE, rate),
            window: 0,
            chips: None,
            pkts: [None; 9],
            diff: None,
            dfm06: false,
            nul_ch: 0,
            max_ch: 0,
            sn_ch: 0,
            half: [None; 2],
            meas: [None; 9],
            cand: None,
            serial: None,
        }
    }

    /// Feeds one discriminator sample.
    pub fn push(&mut self, d: f32) -> Option<Telemetry> {
        let c = self.slicer.push(d)?;
        self.window = (self.window << 1) | (c > 0.0) as u64;
        if let Some((inv, chips)) = &mut self.chips {
            chips.push(if *inv { -c } else { c });
            if chips.len() < 2 * (FRAME_BITS - 16) {
                return None;
            }
            let (_, chips) = self.chips.take()?;
            // Bit = sign(second chip - first chip); the 16 sync bits are known.
            let mut bits: Vec<bool> = (0..16).map(|k| (0x45CF >> (15 - k)) & 1 == 1).collect();
            bits.extend(chips.chunks(2).map(|p| p[1] > p[0]));
            return self.frame(&bits);
        }
        // Frames run back to back, so the next sync follows the last frame directly.
        if let Some(inv) = sync(self.window, SYNC, 32, 2) {
            self.chips = Some((inv, Vec::with_capacity(2 * FRAME_BITS)));
        }
        None
    }

    /// Handles one frame's 280 bits; returns telemetry when it completed a second.
    fn frame(&mut self, bits: &[bool]) -> Option<Telemetry> {
        let (conf, dat) = frame(bits);
        if let Some(c) = conf {
            self.conf(&c);
        }
        let mut out = None;
        for d in dat.into_iter().flatten() {
            out = out.or(self.dat(d));
        }
        out
    }

    /// A CONF packet: collects the measurements, the serial (and the DFM-06 marker).
    fn conf(&mut self, c: &[u8]) {
        let ch = c[0];
        if let Some(m) = self.meas.get_mut(ch as usize) {
            *m = Some(value(&c[1..7]) as u32);
        }
        if ch > 4 && c[2..].iter().all(|&n| n == 0) {
            self.nul_ch = ch;
        }
        if ch == 5 && matches!(c[1], 0xA | 0xB) && c[2..].iter().all(|&n| n == 0) {
            self.dfm06 = true;
        } else if self.dfm06 && ch == 6 {
            if c[1..].iter().all(|&n| n < 10) {
                let s = c[1..].iter().fold(0u32, |a, &n| a * 10 + n as u32);
                self.candidate(6, s);
            }
        } else if ch >= 6 && matches!(c[1], 0xC | 0x0) && c[6] <= 1 {
            // The serial follows the empty channel; the highest 0xC channel is the fallback.
            if c[1] == 0xC {
                self.max_ch = self.max_ch.max(ch);
            }
            if ch == self.nul_ch + 1 || ch == self.max_ch {
                if ch != self.sn_ch {
                    (self.sn_ch, self.half) = (ch, [None; 2]);
                }
                self.half[c[6] as usize] = Some(value(&c[2..6]) as u32);
                if let [Some(hi), Some(lo)] = self.half {
                    self.candidate(ch, hi << 16 | lo);
                }
            }
        }
    }

    /// Accepts a serial once the same value is assembled twice in a row; a different one resets.
    fn candidate(&mut self, ch: u8, s: u32) {
        if self.cand == Some((ch, s)) {
            self.serial = Some((ch, s));
        } else {
            if self.serial.is_some_and(|x| x != (ch, s)) {
                (self.serial, self.pkts, self.diff, self.meas) = (None, [None; 9], None, [None; 9]);
            }
            self.cand = Some((ch, s));
        }
    }

    /// A DAT packet; packet 8 closes the second.
    fn dat(&mut self, v: u64) -> Option<Telemetry> {
        let (id, d) = ((v & 0xF) as usize, v >> 4);
        if id > 8 {
            return None; // 0xF: empty
        }
        if id == 0 {
            self.pkts = [None; 9];
        }
        self.pkts[id] = Some(d);
        if id != 8 {
            return None;
        }
        let p = std::mem::take(&mut self.pkts);
        let (p0, p8) = (p[0]?, p[8]?);
        let mode = field(p0, 16, 8);
        let counter = field(p0, 24, 8) as u32;
        let i32f = |d: u64, from| field(d, from, 32) as u32 as i32 as f64;
        let i16f = |d: u64, from| field(d, from, 16) as u16 as i16 as f64;
        // (ms in the minute, lat, lon, alt, speed, climb)
        let (ms, lat, lon, alt, speed, climb) = if matches!(mode, 3 | 4) {
            let (p1, p2, p3) = (p[1]?, p[2]?, p[3]?);
            (field(p0, 0, 16), i32f(p1, 0), i32f(p2, 0), i32f(p3, 0), i16f(p0, 32), i16f(p2, 32))
        } else {
            let (p1, p2, p3, p4) = (p[1]?, p[2]?, p[3]?, p[4]?);
            let speed = field(p2, 32, 16) as f64; // unsigned in mode 2
            (field(p1, 32, 16), i32f(p2, 0), i32f(p3, 0), i32f(p4, 0), speed, i16f(p4, 32))
        };
        let f = |from, n| field(p8, from, n) as i64;
        let frame = gps_epoch_secs(f(0, 12), f(12, 4), f(16, 5), f(21, 5), f(26, 6), (ms / 1000) as i64)?;
        // The packet 0 counter must keep its offset from the second; a jump drops this second.
        let diff = frame.wrapping_sub(counter) & 0xFF;
        if self.diff.replace(diff).is_some_and(|d| d != diff) {
            return None;
        }
        let (ch, serial) = self.serial?;
        let mut t = Telemetry {
            model: model(ch).into(),
            serial: serial.to_string(),
            frame,
            lat: Some(lat * 1e-7),
            lon: Some(lon * 1e-7),
            // shortcut: ellipsoid height in mode 2, mean sea level in modes 3/4 (spec open question
            // 6), reported as sent.
            alt_m: Some(alt * 0.01),
            speed_ms: Some(speed * 0.01),
            climb_ms: Some(climb * 0.01),
            sats: Some(f(32, 8) as u8),
            temperature_c: self.temperature(ch),
            battery_v: self.battery(ch),
            ..Default::default()
        };
        stamp(&mut t, frame as i64, true); // the DFM sends UTC
        Some(t)
    }

    /// Whether the temperature sits on channels 1, 5, 6 (sondes with a pressure sensor) rather
    /// than 0, 3, 4.
    fn p_sensor(&self, ch: u8) -> bool {
        ch >= 0xD || (ch == 0xC && self.meas[6].is_some_and(|v| fl24(v) < 220e3))
    }

    /// Air temperature, °C: the thermistor against the reference resistor (220 kΩ, 332 kΩ on the
    /// DFM-17), then a Steinhart-Hart fit of the thermistor's table. `None` on a PS-15 (no PTU).
    fn temperature(&self, ch: u8) -> Option<f64> {
        if !matches!(ch, 6 | 0xA..=0xD) {
            return None;
        }
        let p = self.p_sensor(ch);
        let m = |k: usize| self.meas[k].map(fl24);
        let (f, f1, f2) = if p { (m(1)?, m(5)?, m(6)?) } else { (m(0)?, m(3)?, m(4)?) };
        let rf = if ch >= 0xD || (matches!(ch, 0xB | 0xC) && !p) { 332e3 } else { 220e3 };
        let r = if f * f1 * f2 == 0.0 { 0.0 } else { (f - f1) * rf / f2 };
        steinhart(r, [1.09698417e-3, 2.39564629e-4, 2.48821437e-6, 5.84354921e-8])
    }

    /// Battery voltage on a DFM-09 or later: the inner 16 bits of channel 5 (7 with a pressure
    /// sensor), in mV.
    fn battery(&self, ch: u8) -> Option<f64> {
        let k = if self.p_sensor(ch) { 7 } else { 5 };
        (ch >= 0xA).then(|| self.meas[k].map(|v| (v >> 4 & 0xFFFF) as f64 / 1000.0)).flatten()
    }
}

/// A 24-bit CONF measurement: 4-bit exponent, 20-bit mantissa (`fl24`).
fn fl24(v: u32) -> f64 {
    (v & 0xF_FFFF) as f64 / (1u32 << (v >> 20)) as f64
}

/// Transmitter side (mode 2), for tests and the demo radio.
pub mod synth {
    use super::*;
    use crate::synth::Fix;

    /// A DAT packet's 13 nibbles from its 48 data bits and ID.
    pub fn packet(d: u64, id: u8) -> [u8; 13] {
        let mut n = [0u8; 13];
        for (i, x) in n.iter_mut().take(12).enumerate() {
            *x = ((d >> (44 - 4 * i)) & 0xF) as u8;
        }
        n[12] = id;
        n
    }

    /// Packets 0-8 of one second in mode 2 (frame counter `counter`).
    pub fn second(f: &Fix, counter: u8) -> [[u8; 13]; 9] {
        let i32b = |v: f64, scale: f64| ((v * scale).round() as i32 as u32) as u64;
        let [e, n, u] = f.vel;
        let speed = (e.hypot(n) * 100.0).round() as u64 & 0xFFFF;
        let dir = ((e.atan2(n).to_degrees().rem_euclid(360.0) * 100.0).round() as u64) & 0xFFFF;
        let climb = ((u * 100.0).round() as i16 as u16) as u64;
        let [y, mo, d, h, mi, s] = f.time.map(|v| v as u64);
        let data = [
            2 << 24 | (counter as u64) << 16,
            s * 1000,
            i32b(f.lat, 1e7) << 16 | speed,
            i32b(f.lon, 1e7) << 16 | dir,
            i32b(f.alt, 100.0) << 16 | climb,
            0,
            0,
            0,
            y << 36 | mo << 32 | d << 27 | h << 22 | mi << 16 | (f.sats as u64) << 8,
        ];
        std::array::from_fn(|id| packet(data[id], id as u8))
    }

    /// A DFM-09/17 serial CONF packet: channel `ch`, half 0 (high 16 bits) or 1 (low).
    pub fn conf_serial(ch: u8, serial: u32, half: u8) -> [u8; 7] {
        let v = if half == 0 { serial >> 16 } else { serial & 0xFFFF };
        [ch, 0xC, (v >> 12) as u8 & 0xF, (v >> 8) as u8 & 0xF, (v >> 4) as u8 & 0xF, v as u8 & 0xF, half]
    }

    /// Interleaves nibbles into on-air bits: bit j of every codeword, for j = 0..8.
    pub fn block(nibbles: &[u8]) -> Vec<bool> {
        let l = nibbles.len();
        (0..8 * l)
            .map(|k| (CODEWORDS[nibbles[k % l] as usize] >> (7 - k / l)) & 1 == 1)
            .collect()
    }

    /// One frame's 280 bits: sync, CONF, DAT1, DAT2.
    pub fn frame_bits(conf: &[u8; 7], dat1: &[u8; 13], dat2: &[u8; 13]) -> Vec<bool> {
        let mut b: Vec<bool> = (0..16).map(|k| (0x45CFu16 >> (15 - k)) & 1 == 1).collect();
        b.extend(block(conf));
        b.extend(block(dat1));
        b.extend(block(dat2));
        b
    }

    /// Manchester chips of bits (1 -> 01, 0 -> 10).
    pub fn chips(bits: &[bool]) -> Vec<bool> {
        bits.iter().flat_map(|&b| [!b, b]).collect()
    }

    /// Back-to-back frames (as chips) for consecutive seconds of a DFM-09 with `serial` on CONF
    /// channel A: the packets 0-8 of each second two per frame, the serial halves alternating.
    pub fn stream(fixes: &[(Fix, u8)], serial: u32) -> Vec<bool> {
        let pkts: Vec<[u8; 13]> = fixes.iter().flat_map(|(f, c)| second(f, *c)).collect();
        let mut bits = Vec::new();
        for (k, pair) in pkts.chunks(2).enumerate() {
            let empty = packet(0, 0xF);
            let conf = conf_serial(0xA, serial, (k % 2) as u8);
            bits.extend(frame_bits(&conf, &pair[0], pair.get(1).unwrap_or(&empty)));
        }
        chips(&bits)
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use crate::synth::Fix;

    /// The spec's worked example (§1.8).
    fn example() -> Fix {
        Fix {
            lat: 55.6761,
            lon: 12.5683,
            alt: 12_345.67,
            vel: [-12.34, 0.0, 5.12],
            time: [2026, 12, 15, 11, 30, 42],
            sats: 9,
        }
    }

    fn nibbles(s: &str) -> Vec<u8> {
        s.chars().map(|c| c.to_digit(16).unwrap() as u8).collect()
    }

    fn pack(bits: &[bool]) -> Vec<u8> {
        bits.chunks(8).map(|c| c.iter().fold(0, |a, &b| a << 1 | b as u8)).collect()
    }

    #[test]
    fn codewords_have_the_spec_parity() {
        for (n, &cw) in CODEWORDS.iter().enumerate() {
            let c = |k: usize| (n >> (3 - k)) & 1;
            let parity = (c(1) ^ c(2) ^ c(3)) << 3 | (c(0) ^ c(2) ^ c(3)) << 2 | (c(0) ^ c(1) ^ c(3)) << 1 | (c(0) ^ c(1) ^ c(2));
            assert_eq!(cw as usize, n << 4 | parity, "nibble {n:X}");
        }
    }

    #[test]
    fn worked_example_frame() {
        let pk = second(&example(), 0x2A);
        // Packets as the spec lists them.
        for (id, s) in [(0, "0000022A00000"), (1, "00000000A4101"), (2, "212F7FA804D22"), (3, "077DC53869783"), (4, "0012D68702004"), (8, "7EAC7ADE09008")] {
            assert_eq!(pk[id].to_vec(), nibbles(s), "packet {id}");
        }
        let conf: [u8; 7] = nibbles("AC00090").try_into().unwrap();
        assert_eq!(conf, conf_serial(0xA, 621_347, 0));
        assert_eq!(nibbles("AC7B231"), conf_serial(0xA, 621_347, 1).to_vec());
        let bits = frame_bits(&conf, &pk[2], &pk[3]);
        let spec = "45 CF C4 82 00 2C 48 20 02 17 20 E3 2F 86 B8 4F E5 FA 8D 5D 96 AB 19 53 E5 18 AA EC D6 86 06 C8 4E 60 EB";
        let spec: Vec<u8> = spec.split(' ').map(|h| u8::from_str_radix(h, 16).unwrap()).collect();
        assert_eq!(pack(&bits), spec);
        let conf_air: String = bits[16..72].iter().map(|&b| if b { '1' } else { '0' }).collect();
        assert_eq!(conf_air, "11000100100000100000000000101100010010000010000000000010");
        // And back.
        let (c, d) = frame(&bits);
        assert_eq!(c.unwrap(), conf.to_vec());
        assert_eq!(d[0], Some(value(&pk[2])));
        assert_eq!(d[1], Some(value(&pk[3])));
    }

    #[test]
    fn hamming_corrects_one_drops_two() {
        let bits = frame_bits(&conf_serial(0xA, 621_347, 0), &second(&example(), 0x2A)[2], &packet(0, 0xF));
        // Codeword 5 of DAT1 is bits 72 + 13 j + 5.
        for j in 0..8 {
            let mut one = bits.clone();
            one[72 + 13 * j + 5] ^= true;
            assert_eq!(frame(&one), frame(&bits), "bit {j}");
        }
        let mut two = bits.clone();
        two[72 + 5] ^= true;
        two[72 + 13 + 5] ^= true;
        let (c, d) = frame(&two);
        assert!(c.is_some() && d[0].is_none() && d[1].is_some());
    }

    #[test]
    fn worked_example_event() {
        let mut dfm = Dfm::new(48_000.0);
        let mut got = Vec::new();
        for (k, pair) in second(&example(), 0x2A).repeat(3).chunks(2).enumerate() {
            let empty = packet(0, 0xF);
            let bits = frame_bits(&conf_serial(0xA, 621_347, (k % 2) as u8), &pair[0], pair.get(1).unwrap_or(&empty));
            got.extend(dfm.frame(&bits));
        }
        let t = got.last().expect("an event once the serial is in");
        assert_eq!((t.model.as_str(), t.serial.as_str(), t.frame), ("DFM-09", "621347", 1_481_369_442));
        assert_eq!((&t.extra["date_utc"], &t.extra["time_utc"]), (&"2026-12-15".into(), &"11:30:42".into()));
        assert!((t.lat.unwrap() - 55.6761).abs() < 1e-9 && (t.lon.unwrap() - 12.5683).abs() < 1e-9);
        assert_eq!(t.sats, Some(9));
        assert!((t.alt_m.unwrap() - 12_345.67).abs() < 1e-6);
        assert!((t.speed_ms.unwrap() - 12.34).abs() < 1e-9 && (t.climb_ms.unwrap() - 5.12).abs() < 1e-9);
    }

    /// Channels 0, 3, 4 put the thermistor at 5 kΩ (25 °C) against 20 kΩ and 220 kΩ; channel 5
    /// says 3.3 V. The serial channel follows the empty channel 7 (zilog80's rule).
    #[test]
    fn temperature_battery_and_serial_channel() {
        let mut dfm = Dfm::new(48_000.0);
        let conf = |ch: u8, v: u32| -> [u8; 7] { std::array::from_fn(|k| if k == 0 { ch } else { (v >> (4 * (6 - k))) as u8 & 0xF }) };
        for (ch, v) in [(0, 25_000), (3, 20_000), (4, 220_000), (5, 3300 << 4), (7, 0x70_0000)] {
            dfm.conf(&conf(ch, v));
        }
        for k in 0..4 {
            let mut c = conf_serial(8, 621_347, k % 2);
            c[1] = 0; // not the 0xC shape: only the empty-channel rule finds it
            dfm.conf(&c);
        }
        assert_eq!(dfm.serial, Some((8, 621_347)), "channel 8 follows the empty channel 7");
        dfm.serial = Some((0xA, 621_347)); // read as a DFM-09
        let t = second(&example(), 0x2A).iter().find_map(|p| dfm.dat(value(p))).unwrap();
        assert!((t.temperature_c.unwrap() - 25.0).abs() < 0.05, "{t:?}");
        assert_eq!(t.battery_v, Some(3.3));
    }

    #[test]
    fn counter_jump_drops_the_second() {
        let mut dfm = Dfm::new(48_000.0);
        dfm.serial = Some((0xA, 1));
        let mut f = example();
        let mut feed = |f: &Fix, c: u8| {
            let p = second(f, c);
            p.iter().filter_map(|p| dfm.dat(value(p))).count()
        };
        assert_eq!(feed(&f, 10), 1);
        f.time[5] += 1;
        assert_eq!(feed(&f, 11), 1);
        f.time[5] += 1;
        assert_eq!(feed(&f, 50), 0, "counter jumped");
    }

    /// A real recording, 8-bit IQ or FM audio WAV (e.g. rs1729/RS `iq/dfmIQ.wav`):
    /// `RUSTSDR_DFM_WAV=path cargo test -p sdr-ch-sonde real_dfm_recording -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_dfm_recording() {
        assert!(crate::testutil::recording("RUSTSDR_DFM_WAV", "DFM") > 0);
    }

    #[test]
    fn decodes_off_air_through_the_plugin() {
        let rate = 96_000.0;
        let fixes: Vec<(Fix, u8)> = (0..4u32)
            .map(|k| {
                let mut f = example();
                f.time[5] += k;
                f.alt += k as f64 * 5.0;
                (f, 0x2A + k as u8)
            })
            .collect();
        let freq = crate::synth::gfsk_freq_at(&stream(&fixes, 621_347), CHIP_RATE, rate, 3_000.0);
        let got = crate::testutil::run(&crate::testutil::iq(&freq, rate, 900.0), rate, serde_json::Value::Null);
        let t = got.last().expect("a DFM second decoded off air");
        assert!(got.iter().all(|t| t.model == "DFM-09"), "no other type: {got:?}");
        assert_eq!((t.model.as_str(), t.serial.as_str()), ("DFM-09", "621347"));
        assert!(t.frame >= 1_481_369_443, "{t:?}");
        assert!((t.lat.unwrap() - 55.6761).abs() < 1e-6, "{t:?}");
    }
}
