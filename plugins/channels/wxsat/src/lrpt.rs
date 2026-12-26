//! Meteor-M LRPT: QPSK/OQPSK soft symbols → (80k mode: marker sync and deinterleave) →
//! encoded-ASM acquisition (resolves the 8 phase / mirror ambiguities, for OQPSK the I/Q pairing,
//! and whether the data is NRZ-M coded) → per frame: the encoded ASM again near where it should
//! be, under every mapping (carrier and timing slips) → block Viterbi from the ASM's coder state
//! → (NRZ-M decode) → derandomise → RS(255,223) ×4 interleave → VCDU → M_PDU → CCSDS source packets →
//! MSU-MR image segments (APID 64–69) → 8-row strips 1568 px wide.
//!
//! The same chain serves the other CCSDS weather links, which differ only in the front end, the
//! Reed-Solomon basis, the VCDU insert zone and what the packets carry ([`Kind`]): MetOp AHRPT
//! (QPSK at 2.33 Msym/s, AVHRR lines in VCID 9, APID 103/104) and GOES HRIT (BPSK at 927 ksym/s,
//! NRZ-M, xRIT files). Their parameters follow SatDump (GPL-3.0, `resources/pipelines/MetOp.json`,
//! `GOES.json`, `metop/module_metop_instruments.cpp`, `instruments/avhrr/avhrr_reader.cpp`).
//!
//! The 80k deinterleaver is ported from meteor_decode `deinterleave/deinterleave.c` (MIT,
//! © dbdexter-dev).

use sdr_dsp::psk::Psk;
use crate::fec::{self, Rs};
use crate::{avhrr, jpeg, xrit};
use num_complex::Complex32;
use sdr_dsp::Decimator;

/// CADU: ASM + 1020 bytes.
const CADU_BITS: usize = 8192;
const FRAME_BYTES: usize = 1020;
/// Soft bits per CADU (rate 1/2).
const CADU_SOFT: usize = 2 * CADU_BITS;
/// Encoded-ASM template length in soft bits (ASM bits 6..32).
const TEMPLATE: usize = 52;
/// How far (soft bits) each frame's marker is looked for around where it should be: a timing
/// slip of a few symbols moves it.
const SLACK: usize = 8;
/// Bits decoded into the next marker, so a frame's last bits are settled.
const MARGIN: usize = 48;
/// Soft bits one frame's decode needs from its marker's template position.
const FRAME_SOFT: usize = TEMPLATE + 2 * (FRAME_BYTES * 8 + MARGIN);
/// VCDU data zone after the 6-byte VCDU header, 2-byte insert zone and 2-byte M_PDU header,
/// up to the 128 RS check bytes (GOES has no insert zone: two bytes earlier).
const ZONE: std::ops::Range<usize> = 10..FRAME_BYTES - 128;

/// Which satellite link: what the packets carry and how the frames are coded.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Meteor-M LRPT: conventional-basis RS, MSU-MR imagery.
    Meteor,
    /// MetOp AHRPT: dual-basis RS, AVHRR/3 lines.
    Metop,
    /// GOES HRIT: BPSK, dual-basis RS, no insert zone, xRIT files.
    Goes,
}

/// MetOp AVHRR/3 source packets: APID 103 (channel 3A) or 104 (3B) in VCID 9, at least this many
/// bytes after the primary header; 12944 bytes of 10-bit words start 14 bytes in, the earth view
/// 55 words further.
const METOP_AVHRR_VCID: u8 = 9;
const METOP_AVHRR_BYTES: usize = 12_960;
pub const WIDTH: usize = 196 * 8;
const STRIP: usize = 8 * 8 * jpeg::BLOCKS;

#[derive(Default, Clone)]
pub struct Stats {
    pub locked: bool,
    pub frames_ok: u64,
    pub frames_bad: u64,
    pub rs_errors: u64,
    pub packets: u64,
    pub scid: Option<u8>,
    pub vcid: Option<u8>,
}

/// One finished image row of an MSU-MR channel.
pub struct Row {
    pub apid: u16,
    /// MSU-MR: counted from the first strip of any channel, so the channels line up.
    pub line: u32,
    pub pixels: Vec<u8>,
    /// When the row was scanned (Unix seconds), from the packets of the satellites that send the
    /// day (Meteor-M N2-3, N2-4).
    pub time: Option<f64>,
}

struct Channel {
    rows: Vec<u8>,
    last_mcu: Option<u8>,
    /// The strip being built: its packet time (seconds; day, ms and µs as sent).
    time: f64,
    /// The last strip emitted.
    strip: Option<u32>,
}

pub struct Lrpt {
    dec: Decimator,
    psk: Psk,
    /// The demodulator's frequency-aid gain, used until the lock.
    aid: f32,
    oqpsk: bool,
    iq: Vec<Complex32>,
    soft: Vec<f32>,
    /// Encoded ASM: plain, and NRZ-M coded (Meteor-M N2-3, N2-4).
    templates: [Vec<f32>; 2],
    /// Soft-pair mapping (bit 0 swap, bit 1 negate first, bit 2 negate second) once acquired.
    map: Option<u8>,
    /// The acquired marker was the NRZ-M one: decode NRZ-M after the Viterbi decoder.
    diff: bool,
    /// While locked: where in `soft` the next frame's marker template should start.
    next: usize,
    deint: Option<Box<Deint>>,
    misses: u32,
    rs: Rs,
    pn: Vec<u8>,
    /// Per virtual channel (VCID): the last frame counter and the source packet being built.
    last_counter: [Option<u32>; 64],
    partial: [Option<Vec<u8>>; 64],
    jpeg: jpeg::Decoder,
    channels: Vec<(u16, Channel)>,
    /// MSU-MR strip clock: the first strip's time, the strip period seen, the highest strip so far.
    t0: Option<f64>,
    period: Option<f64>,
    max_strip: u32,
    pub stats: Stats,
    kind: Kind,
    /// BPSK (GOES): one soft symbol per demodulated symbol, kept from the I arm.
    bpsk: bool,
    /// Dual → conventional basis, for the links that send RS codewords in the dual basis.
    from_dual: Option<[u8; 256]>,
    avhrr_line: u32,
    xrit: xrit::Demux,
    /// Finished xRIT files (GOES), for the caller to take.
    pub files: Vec<xrit::File>,
    /// When set: the demodulator's soft symbols as signed bytes, I and Q in turn (an `.s` file
    /// as SDR++'s Meteor demodulator writes and SatDump reads), for the caller to take.
    pub soft_out: Option<Vec<i8>>,
}

/// A soft symbol (about ±1) as a signed byte.
fn soft_byte(x: f32) -> i8 {
    (x * 64.0).round().clamp(-127.0, 127.0) as i8
}

impl Lrpt {
    /// `interleaved`: the 80k mode with sync markers and a convolutional interleaver.
    pub fn new(input_rate: f64, symbol_rate: f64, oqpsk: bool, interleaved: bool) -> Self {
        Self::with_kind(Kind::Meteor, input_rate, symbol_rate, oqpsk, interleaved)
    }

    /// MetOp AHRPT: QPSK at 2.3333 Msym/s.
    pub fn metop(input_rate: f64) -> Self {
        Self::with_kind(Kind::Metop, input_rate, 2_333_333.0, false, false)
    }

    /// GOES HRIT: BPSK at 927 ksym/s.
    pub fn goes(input_rate: f64) -> Self {
        Self::with_kind(Kind::Goes, input_rate, 927_000.0, false, false)
    }

    fn with_kind(kind: Kind, input_rate: f64, symbol_rate: f64, oqpsk: bool, interleaved: bool) -> Self {
        // Keep at least ~3 samples per symbol.
        let factor = ((input_rate / (3.0 * symbol_rate)).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        let bpsk = kind == Kind::Goes;
        let mut psk = if bpsk { Psk::bpsk(rate, symbol_rate) } else { Psk::new(rate, symbol_rate, oqpsk) };
        // A narrow timing loop from the start: the first frames come before the lock (a real
        // N2-4 cut: 20 of its 20 frames, 19 with 0.01 until the lock).
        psk.set_loop_bandwidths(0.003, 0.02);
        Self {
            dec: Decimator::new(factor),
            aid: psk.freq_aid(),
            psk,
            oqpsk,
            iq: Vec::new(),
            soft: Vec::new(),
            templates: [fec::asm_template(false), fec::asm_template(true)],
            map: None,
            diff: false,
            next: 0,
            deint: interleaved.then(|| Box::new(Deint::new())),
            misses: 0,
            rs: Rs::default(),
            pn: fec::pn_sequence(FRAME_BYTES),
            last_counter: [None; 64],
            partial: std::array::from_fn(|_| None),
            jpeg: jpeg::Decoder::default(),
            channels: Vec::new(),
            t0: None,
            period: None,
            max_strip: 0,
            stats: Stats::default(),
            kind,
            bpsk,
            from_dual: (kind != Kind::Meteor).then(fec::from_dual_table),
            avhrr_line: 0,
            xrit: xrit::Demux::default(),
            files: Vec::new(),
            soft_out: None,
        }
    }

    /// Soft-bit steps between candidate marker positions: one when a symbol carries one soft bit
    /// (BPSK) or the I/Q pairing is unknown (OQPSK).
    fn step(&self) -> usize {
        if self.oqpsk || self.bpsk { 1 } else { 2 }
    }

    pub fn snr_db(&self) -> f32 {
        self.psk.snr_db()
    }

    pub fn process(&mut self, iq: &[Complex32], rows: &mut Vec<Row>) {
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        match &mut self.deint {
            Some(d) => {
                let n = d.raw.len();
                self.psk.process(&self.iq, &mut d.raw);
                if let Some(o) = &mut self.soft_out {
                    o.extend(d.raw[n..].iter().map(|&x| soft_byte(x)));
                }
                d.process(&mut self.soft);
            }
            None if self.bpsk => {
                // The BPSK demodulator pushes (I, Q) per symbol; the data is in I.
                let n = self.soft.len();
                self.psk.process(&self.iq, &mut self.soft);
                let i: Vec<f32> = self.soft[n..].iter().step_by(2).copied().collect();
                self.soft.truncate(n);
                self.soft.extend(i);
            }
            None => {
                let n = self.soft.len();
                self.psk.process(&self.iq, &mut self.soft);
                if let Some(o) = &mut self.soft_out {
                    o.extend(self.soft[n..].iter().map(|&x| soft_byte(x)));
                }
            }
        }
        loop {
            match self.map {
                None => {
                    if !self.acquire() {
                        break;
                    }
                }
                Some(_) => {
                    if !self.frame(rows) {
                        break;
                    }
                }
            }
        }
    }

    /// Searches one CADU of soft bits for the encoded ASM under every ambiguity; returns true
    /// if it consumed input (so the caller may continue).
    fn acquire(&mut self) -> bool {
        let tl = self.templates[0].len();
        // Two CADUs: the marker must repeat one CADU later with the same mapping, so a lock
        // taken while the carrier loop is still slipping is not accepted.
        if self.soft.len() < 2 * CADU_SOFT + tl {
            return false;
        }
        let step = self.step();
        let mut best = (0.0f32, 0usize, 0u8, false);
        for p in (0..CADU_SOFT).step_by(step) {
            for diff in [false, true] {
                let (c, m) = self.correlate(p, diff);
                if c > best.0 {
                    best = (c, p, m, diff);
                }
            }
        }
        let (c, p, m, diff) = best;
        let again = self.correlate(p + CADU_SOFT, diff);
        // NRZ-M: each frame's marker may come out inverted (the line level before it differs).
        if c > 0.7 && again.0 > 0.7 && (again.1 == m || diff && again.1 == m ^ 6) {
            let start = p.saturating_sub(SLACK);
            self.soft.drain(..start);
            self.next = p - start;
            self.map = Some(m);
            self.diff = diff;
            self.misses = 0;
            self.stats.locked = true;
            // Locked: the carrier is on frequency, and the frequency aid's noise only slips the
            // timing by half a symbol now and then (a real N2-4 cut: 17 of its 20 frames with it).
            self.psk.set_freq_aid(0.0);
        } else {
            self.soft.drain(..CADU_SOFT);
        }
        true
    }

    /// Best normalised correlation of an encoded-ASM template at soft index `p`, and its mapping.
    fn correlate(&self, p: usize, diff: bool) -> (f32, u8) {
        let t = &self.templates[diff as usize];
        let w = &self.soft[p..p + t.len()];
        let norm: f32 = w.iter().map(|v| v.abs()).sum::<f32>();
        // The demodulator scales symbols to about ±1: a near-silent window (a recording's end) is
        // no marker, however well its sign pattern fits.
        if norm < 0.05 * w.len() as f32 {
            return (0.0, 0);
        }
        // a·t0, b·t1, then swapped b·t0, a·t1: every mapping is a signed sum of one pair.
        let mut s = [0f32; 4];
        for (x, y) in w.as_chunks::<2>().0.iter().zip(t.as_chunks::<2>().0) {
            s[0] += x[0] * y[0];
            s[1] += x[1] * y[1];
            s[2] += x[1] * y[0];
            s[3] += x[0] * y[1];
        }
        (0..8u8)
            .map(|m| {
                let (u, v) = if m & 1 != 0 {
                    (s[2], s[3])
                } else {
                    (s[0], s[1])
                };
                let (u, v) = mapped(m & 6, u, v);
                ((u + v) / norm, m)
            })
            .fold((f32::MIN, 0), |a, b| if b.0 > a.0 { b } else { a })
    }

    fn unlock(&mut self) {
        self.psk.set_freq_aid(self.aid);
        self.map = None;
        self.stats.locked = false;
        self.partial.iter_mut().for_each(|p| *p = None);
    }

    /// While locked: finds this frame's marker near where it should be, under every mapping
    /// (a carrier slip changes the mapping, a timing slip moves the marker), and decodes the
    /// frame from the marker's known coder state. Returns false when it needs more input.
    fn frame(&mut self, rows: &mut Vec<Row>) -> bool {
        if self.soft.len() < self.next + SLACK + FRAME_SOFT {
            return false;
        }
        let step = self.step();
        let lo = self.next.saturating_sub(SLACK);
        let mut best = (f32::MIN, self.next, self.map.unwrap_or(0));
        for p in (lo..=self.next + SLACK).filter(|p| (p + self.next).is_multiple_of(step)) {
            let (c, m) = self.correlate(p, self.diff);
            if c > best.0 {
                best = (c, p, m);
            }
        }
        let (c, p, m) = best;
        // No marker, no frame: silence decodes to the randomiser's sequence, which happens to
        // pass Reed-Solomon.
        if c < 0.5 {
            self.misses += 1;
            if self.misses > 2 {
                self.unlock();
            } else {
                self.soft.drain(..self.next + CADU_SOFT - SLACK);
                self.next = SLACK;
            }
            return true;
        }
        self.misses = 0;
        self.map = Some(m);
        let mut vit = fec::viterbi_after_asm(self.diff);
        let soft = &self.soft[p + TEMPLATE..p + FRAME_SOFT];
        for x in soft.as_chunks::<2>().0 {
            let (a, b) = mapped(m, x[0], x[1]);
            vit.push(a, b);
        }
        let metric = vit.metric();
        let end = (0..64).max_by(|&a, &b| metric[a].total_cmp(&metric[b])).unwrap_or(0);
        let mut bits = Vec::new();
        vit.traceback(end, MARGIN, &mut bits);
        if self.diff {
            let mut level = fec::asm_input(true)[31];
            for b in &mut bits {
                (*b, level) = (*b ^ level, *b);
            }
        }
        let mut frame: Vec<u8> = bits
            .as_chunks::<8>()
            .0
            .iter()
            .map(|b| b.iter().fold(0u8, |a, &x| (a << 1) | x))
            .collect();
        let next = p + CADU_SOFT;
        let drop = next - SLACK;
        self.soft.drain(..drop);
        self.next = next - drop;
        for (f, r) in frame.iter_mut().zip(&self.pn) {
            *f ^= r;
        }
        if self.correct(&mut frame) {
            self.stats.frames_ok += 1;
            self.vcdu(&frame, rows);
        } else {
            self.stats.frames_bad += 1;
        }
        true
    }

    /// RS-decodes the four interleaved codewords in place.
    fn correct(&mut self, frame: &mut [u8]) -> bool {
        for i in 0..4 {
            let basis = |b: u8| self.from_dual.map_or(b, |t| t[b as usize]);
            let mut cw: Vec<u8> = (0..fec::RS_N).map(|j| basis(frame[j * 4 + i])).collect();
            let Some(n) = self.rs.decode(&mut cw) else {
                return false;
            };
            self.stats.rs_errors += n as u64;
            let dual = self.from_dual.is_some();
            for (j, c) in cw.into_iter().enumerate() {
                frame[j * 4 + i] = if dual { fec::to_dual(c) } else { c };
            }
        }
        true
    }

    fn vcdu(&mut self, f: &[u8], rows: &mut Vec<Row>) {
        let vcid = f[1] & 0x3F;
        if vcid == 63 {
            return; // fill frame
        }
        self.stats.scid = Some((f[0] << 2) | (f[1] >> 6));
        self.stats.vcid = Some(vcid);
        let counter = u32::from_be_bytes([0, f[2], f[3], f[4]]);
        let v = vcid as usize;
        if self.last_counter[v].map(|c| (c + 1) & 0xFF_FFFF) != Some(counter) {
            self.partial[v] = None;
        }
        self.last_counter[v] = Some(counter);
        // GOES has no insert zone: the M_PDU header and data come two bytes earlier.
        let skip = if self.kind == Kind::Goes { 2 } else { 0 };
        let fhp = (((f[8 - skip] & 7) as usize) << 8) | f[9 - skip] as usize;
        let zone = &f[ZONE.start - skip..ZONE.end];
        match self.partial[v].as_mut() {
            Some(p) => p.extend_from_slice(zone),
            None if fhp < zone.len() => self.partial[v] = Some(zone[fhp..].to_vec()),
            None => return,
        }
        // Complete source packets: 6-byte primary header, length field = data bytes - 1.
        while let Some(p) = self.partial[v].as_mut() {
            if p.len() < 6 {
                break;
            }
            let len = 7 + u16::from_be_bytes([p[4], p[5]]) as usize;
            if p.len() < len {
                break;
            }
            let pkt: Vec<u8> = p.drain(..len).collect();
            self.stats.packets += 1;
            match self.kind {
                Kind::Meteor => self.packet(&pkt, rows),
                Kind::Metop => self.avhrr(vcid, &pkt, rows),
                Kind::Goes => self.files.extend(self.xrit.packet(vcid, &pkt)),
            }
        }
    }

    /// A MetOp AVHRR/3 line: five 2048-px rows.
    fn avhrr(&mut self, vcid: u8, p: &[u8], rows: &mut Vec<Row>) {
        let apid = u16::from_be_bytes([p[0] & 7, p[1]]);
        if vcid != METOP_AVHRR_VCID || !(103..=104).contains(&apid) || p.len() < 6 + METOP_AVHRR_BYTES {
            return;
        }
        let words = avhrr::words10(&p[6 + 14..6 + 14 + 12_944]);
        avhrr::rows(&words[55..], self.avhrr_line, rows);
        self.avhrr_line += 1;
    }

    /// A Meteor MSU-MR image packet.
    fn packet(&mut self, p: &[u8], rows: &mut Vec<Row>) {
        let apid = u16::from_be_bytes([p[0] & 7, p[1]]);
        // Image packet: time (8) + MCU number (1) + scan header (2) + segment header 0xFFF0 (2) +
        // quality (1), then the entropy-coded 14 blocks.
        if !(64..=69).contains(&apid) || p.len() < 21 || p[17] != 0xFF || p[18] != 0xF0 {
            return;
        }
        let (mcu, quality) = (p[14], p[19]);
        if mcu as usize * 8 + 8 * jpeg::BLOCKS > WIDTH {
            return;
        }
        // Scan time: day, ms of the day, µs, the same in every channel's packets of one strip.
        let be = |b: &[u8]| b.iter().fold(0u64, |a, &x| a << 8 | x as u64) as f64;
        let time = be(&p[6..8]) * 86400.0 + be(&p[8..12]) / 1e3 + be(&p[12..14]) / 1e6;
        let ch = match self.channels.iter().position(|c| c.0 == apid) {
            Some(i) => &mut self.channels[i].1,
            None => {
                self.channels.push((
                    apid,
                    Channel {
                        rows: vec![0; 8 * WIDTH],
                        last_mcu: None,
                        time,
                        strip: None,
                    },
                ));
                &mut self.channels.last_mut().expect("just pushed").1
            }
        };
        if ch.last_mcu.is_some_and(|l| mcu <= l) {
            // A new strip: the step from the last one is the strip period, or a multiple of it
            // after a lost strip.
            let dt = time - ch.time;
            if (0.5..5.0).contains(&dt) {
                self.period = Some(self.period.map_or(dt, |p| p.min(dt)));
            }
            let t0 = *self.t0.get_or_insert(ch.time);
            let next = ch.strip.map_or(0, |s| s + 1);
            // Placed by its time; a time that is missing, goes back or jumps far keeps the count.
            let strip = self
                .period
                .map(|p| ((ch.time - t0) / p).round())
                .filter(|&k| k >= next as f64 && k <= (self.max_strip + 64) as f64)
                .map_or(next, |k| k as u32);
            self.max_strip = self.max_strip.max(strip);
            ch.strip = Some(strip);
            flush(apid, ch, strip, self.period.unwrap_or(0.0) / 8.0, rows);
            ch.time = time;
        }
        ch.last_mcu = Some(mcu);
        let mut strip = [0u8; STRIP];
        self.jpeg.decode(&p[20..], quality, &mut strip);
        let x0 = mcu as usize * 8;
        for y in 0..8 {
            let w = 8 * jpeg::BLOCKS;
            ch.rows[y * WIDTH + x0..y * WIDTH + x0 + w].copy_from_slice(&strip[y * w..(y + 1) * w]);
        }
    }
}

/// Seconds from 1970 to the day before the first day the N2-3 and N2-4 packets count (as SatDump
/// reads them).
const DAY_EPOCH: f64 = 11322.0 * 86400.0;

/// Emits the 8 rows of a finished strip (number `strip`, rows `line_s` apart) and clears it.
fn flush(apid: u16, ch: &mut Channel, strip: u32, line_s: f64, rows: &mut Vec<Row>) {
    // Without the day (older satellites) the time is of a day in Moscow: not given.
    let t0 = (ch.time >= 86400.0).then_some(DAY_EPOCH + ch.time);
    for (y, r) in ch.rows.chunks(WIDTH).enumerate() {
        rows.push(Row {
            apid,
            line: strip * 8 + y as u32,
            pixels: r.to_vec(),
            time: t0.map(|t| t + y as f64 * line_s),
        });
    }
    ch.rows.fill(0);
}

// 80k interleaved mode: every 80 soft bits are an 8-bit marker 0x27, then 72 data bits that
// went through a convolutional interleaver of 36 branches, branch k delayed k × 36 × 2048 bits.
const MARKER: u8 = 0x27;
const STRIDE: usize = 80;
const BRANCHES: usize = 36;
const BRANCH_DELAY: usize = BRANCHES * 2048;
const DEINT_LEN: usize = BRANCHES * BRANCH_DELAY;
/// Strides summed when searching for the marker.
const MARKER_SEARCH: usize = 16;

struct Deint {
    /// Demodulated soft bits, marker and data.
    raw: Vec<f32>,
    buf: Vec<f32>,
    pos: usize,
    /// Mapping found from the marker, which must be undone before the bits are spread apart.
    map: Option<u8>,
    quality: f32,
}

impl Deint {
    fn new() -> Self {
        Self {
            raw: Vec::new(),
            buf: vec![0.0; DEINT_LEN],
            pos: 0,
            map: None,
            quality: 0.0,
        }
    }

    /// Normalised correlation of the marker at raw index `p` under mapping `m`.
    fn marker(&self, p: usize, m: u8) -> f32 {
        let w = &self.raw[p..p + 8];
        let norm: f32 = w.iter().map(|v| v.abs()).sum::<f32>().max(1e-9);
        let bit = |k: usize| {
            if (MARKER >> (7 - k)) & 1 == 1 {
                1.0
            } else {
                -1.0
            }
        };
        w.as_chunks::<2>()
            .0
            .iter()
            .enumerate()
            .map(|(k, s)| {
                let (a, b) = mapped(m, s[0], s[1]);
                a * bit(2 * k) + b * bit(2 * k + 1)
            })
            .sum::<f32>()
            / norm
    }

    /// Strips the markers and appends deinterleaved soft bits to `out`.
    fn process(&mut self, out: &mut Vec<f32>) {
        let mut i = 0;
        loop {
            let Some(m) = self.map else {
                if self.raw.len() < i + (MARKER_SEARCH + 1) * STRIDE {
                    break;
                }
                let mut best = (0.0f32, 0usize, 0u8);
                for p in i..i + STRIDE {
                    for m in 0..8u8 {
                        let c = (0..MARKER_SEARCH)
                            .map(|k| self.marker(p + k * STRIDE, m))
                            .sum::<f32>();
                        if c > best.0 {
                            best = (c, p, m);
                        }
                    }
                }
                if best.0 > 0.6 * MARKER_SEARCH as f32 {
                    (i, self.map, self.quality) = (best.1, Some(best.2), 1.0);
                } else {
                    i += MARKER_SEARCH * STRIDE;
                }
                continue;
            };
            if self.raw.len() < i + STRIDE {
                break;
            }
            self.quality += (self.marker(i, m) - self.quality) * 0.05;
            if self.quality < 0.3 {
                self.map = None;
                continue;
            }
            for (j, p) in self.raw[i + 8..i + STRIDE]
                .as_chunks::<2>()
                .0
                .iter()
                .enumerate()
            {
                let (a, b) = mapped(m, p[0], p[1]);
                for (k, x) in [(2 * j, a), (2 * j + 1, b)] {
                    let delay = (k % BRANCHES) * BRANCH_DELAY;
                    self.buf[(self.pos + DEINT_LEN - delay) % DEINT_LEN] = x;
                    out.push(self.buf[(self.pos + BRANCH_DELAY) % DEINT_LEN]);
                    self.pos = (self.pos + 1) % DEINT_LEN;
                }
            }
            i += STRIDE;
        }
        self.raw.drain(..i);
    }
}

/// Applies one of the 8 symmetries of the QPSK square to a soft pair.
fn mapped(m: u8, a: f32, b: f32) -> (f32, f32) {
    let (a, b) = if m & 1 != 0 { (b, a) } else { (a, b) };
    (
        if m & 2 != 0 { -a } else { a },
        if m & 4 != 0 { -b } else { b },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Source packets (APID 70, not imagery) of the given data lengths, and their start offsets.
    fn stream(lens: &[usize]) -> (Vec<u8>, Vec<usize>) {
        let (mut s, mut starts) = (Vec::new(), Vec::new());
        for (i, &n) in lens.iter().enumerate() {
            starts.push(s.len());
            s.extend([0x08, 70, 0xC0, i as u8]);
            s.extend(((n - 1) as u16).to_be_bytes());
            s.extend(std::iter::repeat_n(i as u8, n));
        }
        (s, starts)
    }

    /// The stream cut into VC 5 frames (counters from 0) with first-header pointers; 0xFF after the end.
    fn frames(lens: &[usize]) -> Vec<Vec<u8>> {
        let (s, starts) = stream(lens);
        let zone = ZONE.len();
        s.chunks(zone)
            .enumerate()
            .map(|(k, c)| {
                let mut f = vec![0xFF; FRAME_BYTES];
                f[..2].copy_from_slice(&[0x40, 5]);
                f[2..5].copy_from_slice(&(k as u32).to_be_bytes()[1..]);
                let fhp = starts
                    .iter()
                    .find(|&&p| p / zone == k)
                    .map_or(0x7FF, |p| p % zone);
                f[8..10].copy_from_slice(&(fhp as u16).to_be_bytes());
                f[10..10 + c.len()].copy_from_slice(c);
                f
            })
            .collect()
    }

    fn packets(frames: &[&Vec<u8>]) -> u64 {
        let mut l = Lrpt::new(1e6, 72_000.0, false, false);
        for f in frames {
            l.vcdu(f, &mut Vec::new());
        }
        l.stats.packets
    }

    /// 80k mode without the demodulator: NRZ-M, convolutional code, interleaver, markers, and a
    /// 90° turn starting at an odd soft bit; one full 8-row strip must come out.
    #[test]
    fn interleaved_nrzm_decodes() {
        let stream = crate::tests::image_packets(2, |x, y| (x + y) as u8);
        let bits = crate::tests::nrzm(&crate::tests::cadu_bits(&stream, 2, 2));
        let mut coded = Vec::new();
        fec::conv_encode(&bits, &mut 0, &mut coded);
        // Pad so the deinterleaver delay (35 branch delays) is flushed out.
        let total = coded.len() + (BRANCHES - 1) * BRANCH_DELAY;
        // Slots the data does not reach carry random bits, as on air.
        let mut x = 5u32;
        let mut tx: Vec<f32> = (0..total)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                if x & 1 == 1 { 1.0 } else { -1.0 }
            })
            .collect();
        for (t, &c) in coded.iter().enumerate() {
            tx[t + (t % BRANCHES) * BRANCH_DELAY] = if c == 1 { 1.0 } else { -1.0 };
        }
        let mut raw = vec![0.2f32; 13];
        for block in tx.chunks(STRIDE - 8) {
            raw.extend((0..8).map(|k| {
                if (MARKER >> (7 - k)) & 1 == 1 {
                    1.0
                } else {
                    -1.0
                }
            }));
            raw.extend(block);
        }
        for p in raw[13..].as_chunks_mut::<2>().0 {
            *p = [-p[1], p[0]];
        }
        let mut l = Lrpt::new(250_000.0, 80_000.0, true, true);
        let mut rows = Vec::new();
        for c in raw.chunks(50_000) {
            l.deint
                .as_mut()
                .expect("interleaved")
                .raw
                .extend_from_slice(c);
            l.process(&[], &mut rows);
        }
        assert!(l.stats.frames_ok >= 4, "frames ok {}", l.stats.frames_ok);
        assert_eq!(rows.len(), 8);
        assert!(
            rows.iter()
                .all(|r| r.apid == 64 && r.pixels[100].abs_diff(100 + r.line as u8) < 8)
        );
    }

    /// A 90° carrier slip in the third frame and a two-symbol timing slip in the fifth cost only
    /// the frames they hit: the next marker is looked for under every mapping, near where it
    /// should be. Without the marker the stream is lost.
    #[test]
    fn carrier_and_timing_slips_cost_one_frame_each() {
        let stream = crate::tests::image_packets(2, |x, y| (x + y) as u8);
        let bits = crate::tests::nrzm(&crate::tests::cadu_bits(&stream, 1, 2));
        let mut coded = Vec::new();
        fec::conv_encode(&bits, &mut 0, &mut coded);
        let mut soft: Vec<f32> = coded.iter().map(|&c| if c == 1 { 0.8 } else { -0.8 }).collect();
        for p in soft[2 * CADU_SOFT + 5000..].as_chunks_mut::<2>().0 {
            *p = [-p[1], p[0]];
        }
        soft.drain(4 * CADU_SOFT + 3000..4 * CADU_SOFT + 3004);
        soft.extend(vec![0.0; 3 * CADU_SOFT]);
        let run = |soft: &[f32]| {
            let mut l = Lrpt::new(250_000.0, 72_000.0, false, false);
            let mut rows = Vec::new();
            for c in soft.chunks(20_000) {
                l.soft.extend_from_slice(c);
                l.process(&[], &mut rows);
            }
            l.stats.frames_ok as usize
        };
        let clean: Vec<f32> = coded.iter().map(|&c| if c == 1 { 0.8 } else { -0.8 }).chain(vec![0.0; 3 * CADU_SOFT]).collect();
        let total = run(&clean);
        assert!(total >= 6, "{total}");
        assert_eq!(run(&soft), total - 2, "of {total}");
        // The markers gone: nothing.
        let mut x = 9u32;
        for (i, v) in soft.iter_mut().enumerate() {
            if i % CADU_SOFT < 200 {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                *v = if x & 1 == 1 { 0.8 } else { -0.8 };
            }
        }
        assert_eq!(run(&soft), 0);
    }

    #[test]
    fn counter_gap_drops_the_partial_packet() {
        let f = frames(&[1000, 300]);
        assert_eq!(packets(&[&f[0], &f[1]]), 2);
        let mut late = f[1].clone();
        late[4] = 7; // counter 7, not 1
        assert_eq!(
            packets(&[&f[0], &late]),
            1,
            "only the packet starting in the second frame"
        );
    }

    #[test]
    fn other_virtual_channels_keep_their_own_counter() {
        let f = frames(&[1000, 300]);
        // A frame of VCID 6 with its own counter, between the two frames of VCID 5.
        let mut other = f[1].clone();
        other[1] = 6;
        other[2..5].copy_from_slice(&[0, 0, 42]);
        assert_eq!(packets(&[&f[0], &other, &f[1]]), 2 + 1, "both VCID 5 packets and VCID 6's own");
    }

    #[test]
    fn no_header_pointer_continues_or_waits() {
        let f = frames(&[2000, 300]);
        assert_eq!(u16::from_be_bytes([f[1][8], f[1][9]]), 0x7FF);
        assert_eq!(packets(&[&f[0], &f[1], &f[2]]), 2);
        // Joining mid-packet: nothing until a frame where a packet starts.
        assert_eq!(packets(&[&f[1], &f[2]]), 1);
    }

    #[test]
    fn packet_split_across_a_lost_frame_is_dropped() {
        let f = frames(&[2000, 300]);
        assert_eq!(packets(&[&f[0], &f[2]]), 1);
        // The lost frame is followed by another continuation frame: wait for the next header.
        let f = frames(&[3000, 300]);
        assert_eq!(packets(&[&f[0], &f[2], &f[3]]), 1);
    }

    /// Channels that start on different strips, and a strip lost in one of them, come out on
    /// the lines of their scan time; with the day sent, each row has its time.
    #[test]
    fn channels_line_up_by_scan_time() {
        let mut l = Lrpt::new(250_000.0, 72_000.0, false, false);
        let enc = jpeg::Decoder::default();
        let data = enc.encode(&[100; 8 * 8 * jpeg::BLOCKS], 80);
        let mut rows = Vec::new();
        // Day 9000, strips 1.2 s apart from 10:00; 64 sends strips 0–4 but loses 2, 66 joins at 1.
        let ms0 = 36_000_000u32;
        for s in 0..5u32 {
            for apid in [64u8, 66] {
                if (apid, s) == (64, 2) || (apid, s) == (66, 0) {
                    continue;
                }
                for mcu in (0..196).step_by(14) {
                    let mut p = vec![0x08, apid, 0xC0, 0, 0, 0];
                    p.extend(9000u16.to_be_bytes());
                    p.extend((ms0 + s * 1200).to_be_bytes());
                    p.extend([0, 0, mcu as u8, 0, 0, 0xFF, 0xF0, 80]);
                    p.extend(&data);
                    l.packet(&p, &mut rows);
                }
            }
        }
        let lines = |a: u16| rows.iter().filter(|r| r.apid == a).map(|r| r.line).collect::<Vec<_>>();
        // The last strip of each is still open.
        assert_eq!(lines(64), [(0..16).collect::<Vec<_>>(), (24..32).collect()].concat());
        assert_eq!(lines(66), (8..32).collect::<Vec<_>>());
        let r = rows.iter().find(|r| r.apid == 66 && r.line == 9).unwrap();
        let want = DAY_EPOCH + 9000.0 * 86400.0 + 36_001.2 + 0.15;
        assert!((r.time.unwrap() - want).abs() < 1e-6, "{:?}", r.time);
    }
}
