//! dPMR (ETSI TS 102 490 for dPMR446, TS 102 658): FDMA 2400 symbols/s, 80 ms frames of 384 bits.
//! A call is Header (FS1, HI0, channel code, HI1), superframes of four frames (FS2 or channel code,
//! control channel, 4 × 72 voice bits) and an End frame (FS3).

use crate::fec::*;
use crate::{Digital, Found, Front, HANG, Levels, Voice, air, secs};

/// FS1 (header), FS2 (frames 1 and 3), FS3 (end), FS4 (packet data header): (pattern, bits).
pub const SYNCS: [(u64, usize); 4] = [
    (0x57FF_5F75_D577, 48),
    (0x5F_F77D, 24),
    (0x7D_DFF5, 24),
    (0xFD55_F5DF_7FDD, 48),
];
/// Channel codes 0–63 (TS 102 658 table 6.1).
pub const CHANNEL_CODES: [u32; 64] = [
    0x575F77, 0x577577, 0x57DD75, 0x57F775, 0x55577D, 0x557D7D, 0x55D57F, 0x55FF7F, 0x5F555F,
    0x5F7F5F, 0x5FD75D, 0x5FFD5D, 0x5D5D55, 0x5D7755, 0x5DDF57, 0x5DF557, 0x775DD7, 0x7777D7,
    0x77DFD5, 0x77F5D5, 0x7555DD, 0x757FDD, 0x75D7DF, 0x75FDDF, 0x7F57FF, 0x7F7DFF, 0x7FD5FD,
    0x7FFFFD, 0x7D5FF5, 0x7D75F5, 0x7DDDF7, 0x7DF7F7, 0xD755F7, 0xD77FF7, 0xD7D7F5, 0xD7FDF5,
    0xD55DFD, 0xD577FD, 0xD5DFFF, 0xD5F5FF, 0xDF5FDF, 0xDF75DF, 0xDFDDDD, 0xDFF7DD, 0xDD57D5,
    0xDD7DD5, 0xDDD5D7, 0xDDFFD7, 0xF75757, 0xF77D57, 0xF7D555, 0xF7FF55, 0xF55F5D, 0xF5755D,
    0xF5DD5F, 0xF5F75F, 0xFF5D7F, 0xFF777F, 0xFFDF7D, 0xFFF57D, 0xFD5575, 0xFD7F75, 0xFDD777,
    0xFDFD77,
];
pub const PREAMBLE_BITS: usize = 72;
/// Symbols per payload frame.
pub const FRAME_SYMS: i64 = 192;

// ---------- Coding (clause 7) ----------

/// Block interleaver of 12 rows: written in columns, read in rows.
pub fn interleave(b: &[bool], cols: usize) -> Vec<bool> {
    (0..b.len())
        .map(|k| b[(k % cols) * 12 + k / cols])
        .collect()
}

fn deinterleave(b: &[bool], cols: usize) -> Vec<bool> {
    let mut out = vec![false; b.len()];
    for (k, &x) in b.iter().enumerate() {
        out[(k % cols) * 12 + k / cols] = x;
    }
    out
}

/// Information bits → CRC → Hamming (12,8) per octet → interleave (`cols` > 0) → scramble.
pub fn encode_field(info: &[bool], crc_poly: u64, crc_width: u32, cols: usize) -> Vec<bool> {
    let mut b = info.to_vec();
    b.extend(bits(crc(info, crc_poly, crc_width, 0), crc_width as usize));
    let mut coded: Vec<bool> = b
        .chunks(8)
        .flat_map(|c| bits(HAMMING_12_8.encode(val(c) as u32) as u64, 12))
        .collect();
    if cols > 0 {
        coded = interleave(&coded, cols);
    }
    dpmr_scramble(&mut coded);
    coded
}

/// Inverse of [`encode_field`]: the information bits if the CRC holds.
pub fn decode_field(
    tx: &[bool],
    n_info: usize,
    crc_poly: u64,
    crc_width: u32,
    cols: usize,
) -> Option<Vec<bool>> {
    let mut b = tx.to_vec();
    dpmr_scramble(&mut b);
    if cols > 0 {
        b = deinterleave(&b, cols);
    }
    let mut d = Vec::with_capacity(b.len() * 2 / 3);
    for c in b.chunks(12) {
        let w = HAMMING_12_8.correct(val(c) as u32)?;
        d.extend(bits((w >> 4) as u64, 8));
    }
    let crc_ok =
        crc(&d[..n_info], crc_poly, crc_width, 0) == val(&d[n_info..n_info + crc_width as usize]);
    crc_ok.then(|| d[..n_info].to_vec())
}

pub const CRC7: u64 = 0x09;
pub const CRC8: u64 = 0x07;

/// Channel code number of 24 received bits (the codes are 3 bits apart: one error corrected).
fn channel_code(b: &[bool]) -> Option<u8> {
    let v = val(b) as u32;
    CHANNEL_CODES
        .iter()
        .position(|&c| (c ^ v).count_ones() <= 1)
        .map(|i| i as u8)
}

// ---------- Receiver ----------

#[derive(Clone, Copy, PartialEq)]
enum Job {
    Header,
    /// Payload frame; `true` when it starts with the channel code (frames 2 and 4).
    Frame(bool),
    End,
}

struct Call {
    known: bool,
    group: bool,
    src: u32,
    dst: u32,
    start: i64,
    last: i64,
}

#[derive(Default)]
pub struct Dpmr {
    jobs: Vec<(i64, Job, Levels)>,
    call: Option<Call>,
    /// Called upper/lower, own upper/lower 12 bits from the frames (late entry).
    ids: [Option<u16>; 4],
    cc: Option<u8>,
    pub voice: Vec<Voice>,
}

impl Dpmr {
    pub fn on_sync(&mut self, f: &Front, s: &Found) {
        let mut add = |at: i64, job| {
            if !self
                .jobs
                .iter()
                .any(|&(p, j, _)| j == job && (p - at).abs() < 4 * f.sps)
            {
                self.jobs.push((at, job, s.lv));
            }
        };
        match s.id {
            0 | 3 => add(s.start, Job::Header),
            1 => {
                add(s.start, Job::Frame(false));
                add(s.start + FRAME_SYMS * f.sps, Job::Frame(true));
            }
            _ => add(s.start, Job::End),
        }
    }

    pub fn tick(&mut self, f: &Front, out: &mut Vec<Digital>) {
        let now = f.now();
        let mut i = 0;
        while i < self.jobs.len() {
            let (s, job, lv) = self.jobs[i];
            let last = match job {
                Job::Header => 155,
                Job::Frame(_) => FRAME_SYMS - 1,
                Job::End => 47,
            };
            if now >= s + last * f.sps + f.sps / 2 {
                self.jobs.swap_remove(i);
                self.run(f, s, job, &lv, out);
            } else {
                i += 1;
            }
        }
        if now % 480 == 0 && self.call.as_ref().is_some_and(|c| now - c.last > HANG) {
            self.end(out);
        }
    }

    // shortcut: dPMR headers carry no encryption flag (scrambling is vendor-specific: version 3
    // frames are muted but not flagged) and slow data (SLD) text is not assembled, so `encrypted`
    // is always false and `text` empty.
    fn ev(&self, kind: &str) -> Digital {
        let mut d = Digital {
            protocol: "dPMR".into(),
            kind: kind.into(),
            color_code: self.cc,
            ..Default::default()
        };
        if let Some(c) = &self.call {
            d.call = if c.group { "group" } else { "private" }.into();
            (d.src, d.dst) = (c.src, c.dst);
            d.duration_s = Some(secs(c.last - c.start) + 0.08);
        }
        d
    }

    fn end(&mut self, out: &mut Vec<Digital>) {
        if self.call.as_ref().is_some_and(|c| c.known) {
            out.push(self.ev("voice_end"));
        }
        self.call = None;
        self.ids = [None; 4];
    }

    /// Starts (or keeps) the call between `src` and `dst`.
    fn start(&mut self, s: i64, src: u32, dst: u32, all_call: bool, out: &mut Vec<Digital>) {
        if self
            .call
            .as_ref()
            .is_some_and(|c| (c.src, c.dst) == (src, dst))
        {
            return;
        }
        if self.call.is_some() {
            self.end(out);
        }
        // All call, or an initial-mode common ID (8 bits followed by 16 ones).
        let group = all_call || dst & 0xFFFF == 0xFFFF;
        self.call = Some(Call {
            known: true,
            group,
            src,
            dst,
            start: s,
            last: s,
        });
        out.push(self.ev("voice_start"));
    }

    fn run(&mut self, f: &Front, s: i64, job: Job, lv: &Levels, out: &mut Vec<Digital>) {
        let get = |at: i64, n: usize| f.bits(s + at * f.sps, n, lv);
        match job {
            Job::Header => {
                let (Some(h0), Some(cc), Some(h1)) = (get(24, 60), get(84, 12), get(96, 60)) else {
                    return;
                };
                self.cc = channel_code(&cc).or(self.cc);
                let Some(hi) = decode_field(&h0, 72, CRC8, 8, 10)
                    .or_else(|| decode_field(&h1, 72, CRC8, 8, 10))
                else {
                    return;
                };
                let (ht, called, own) = (
                    val(&hi[..4]),
                    val(&hi[4..28]) as u32,
                    val(&hi[28..52]) as u32,
                );
                let (mode, format) = (val(&hi[52..55]), val(&hi[57..59]));
                match (ht, mode) {
                    (0, 0 | 1 | 5) => self.start(s, own, called, format == 0, out),
                    _ => {
                        let mut d = self.ev(if ht == 0 { "data" } else { "control" });
                        (d.src, d.dst) = (own, called);
                        d.call = if format == 0 || called & 0xFFFF == 0xFFFF {
                            "group"
                        } else {
                            "private"
                        }
                        .into();
                        d.info = Some(match ht {
                            0 => format!("data, communication mode {mode}"),
                            1 => "connection request".into(),
                            2 => "disconnect request".into(),
                            3 => "acknowledgement".into(),
                            4 => "system request".into(),
                            7 | 8 => "status".into(),
                            _ => format!("header type {ht}"),
                        });
                        out.push(d);
                    }
                }
            }
            Job::Frame(has_cc) => {
                let (Some(head), Some(cch)) = (get(0, 12), get(12, 36)) else {
                    return;
                };
                if has_cc {
                    self.cc = channel_code(&head).or(self.cc);
                }
                let Some(c) = decode_field(&cch, 41, CRC7, 7, 6) else {
                    return;
                };
                let (fn_, id, mode, version, format) = (
                    val(&c[..2]) as usize,
                    val(&c[2..14]) as u16,
                    val(&c[14..17]),
                    val(&c[17..19]),
                    val(&c[19..21]),
                );
                if !matches!(mode, 0 | 1 | 5) {
                    return;
                }
                self.ids[fn_] = Some(id);
                if let Some(call) = &mut self.call {
                    call.last = s;
                } else if let [Some(a), Some(b), Some(c), Some(d)] = self.ids {
                    let (called, own) = ((a as u32) << 12 | b as u32, (c as u32) << 12 | d as u32);
                    self.start(s, own, called, format == 0, out);
                }
                // Four AMBE+2 frames after the CCH; version 3 is vendor scrambling (muted).
                // shortcut: the version is taken as the 2 bits after the mode, as our synth lays
                // out M, V, F; confirm on an off-air scrambled call.
                if self.call.is_some()
                    && let Some(v) = get(48, 144)
                {
                    for f in v.chunks(72) {
                        self.voice.push(Voice {
                            protocol: "dPMR",
                            slot: 0,
                            frame: air(f),
                            encrypted: version == 3,
                        });
                    }
                }
            }
            // FS3 is short enough to turn up in voice data: only a valid End frame ends the call.
            Job::End => {
                let Some(e) = get(12, 36) else { return };
                if decode_field(&e[..36], 17, CRC7, 7, 0)
                    .or_else(|| decode_field(&e[36..], 17, CRC7, 7, 0))
                    .is_some()
                {
                    if let Some(c) = &mut self.call {
                        c.last = s;
                    }
                    self.end(out);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syncs_and_channel_codes() {
        // FS4 is the symbol-wise complement of FS1.
        assert_eq!(SYNCS[0].0 ^ SYNCS[3].0, 0xAAAA_AAAA_AAAA);
        // Every channel code is a string of +3/−3 symbols, at least 3 bits from any other.
        for (i, a) in CHANNEL_CODES.iter().enumerate() {
            assert_eq!(a & 0x55_5555, 0x55_5555, "{a:x}");
            assert_eq!(channel_code(&bits(*a as u64, 24)), Some(i as u8));
            for b in &CHANNEL_CODES[i + 1..] {
                assert!((a ^ b).count_ones() >= 3);
            }
        }
    }

    #[test]
    fn interleavers_match_the_tables() {
        // Table 7.2: input [1, 2, …, 72] leaves as [1, 13, 25, 37, 49, 61, 2, …].
        let b: Vec<bool> = (0..72).map(|i| i == 12).collect();
        assert!(interleave(&b, 6)[1]);
        let b: Vec<bool> = (0..120).map(|i| i == 1).collect();
        assert!(interleave(&b, 10)[10]);
        let x: Vec<bool> = (0..120).map(|i| i % 7 == 2).collect();
        assert_eq!(deinterleave(&interleave(&x, 10), 10), x);
    }

    #[test]
    fn fields_round_trip_with_an_error_per_codeword() {
        let info: Vec<bool> = (0..72).map(|i| i % 5 == 1).collect();
        let mut tx = encode_field(&info, CRC8, 8, 10);
        assert_eq!(tx.len(), 120);
        for k in [3, 30, 77] {
            tx[k] ^= true;
        }
        assert_eq!(decode_field(&tx, 72, CRC8, 8, 10), Some(info));
        let info: Vec<bool> = (0..17).map(|i| i % 3 == 0).collect();
        let tx = encode_field(&info, CRC7, 7, 0);
        assert_eq!(decode_field(&tx, 17, CRC7, 7, 0), Some(info.clone()));
        let mut bad = tx.clone();
        bad[0] ^= true;
        bad[1] ^= true;
        assert_ne!(decode_field(&bad, 17, CRC7, 7, 0), Some(info));
    }
}
