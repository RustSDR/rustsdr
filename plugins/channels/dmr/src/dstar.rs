//! D-STAR digital voice (JARL "Digitalization Technology Standard for Amateur Radio"): GMSK at
//! 4800 bit/s, a 1 is a positive deviation, octets go out LSB first. A transmission is bit sync
//! (1010…), the 15-bit frame sync, the radio header (41 octets with CRC-CCITT, K = 3 rate ½
//! convolutional code, 24 × 28 interleave, x^7 + x^4 + 1 scrambler), then 20 ms frames of 72 voice
//! and 24 slow-data bits; every 21st data frame is a resync pattern. Slow data pairs frames into
//! 6-octet blocks whose mini-header says what they carry: a 20-character message (4x) or D-PRS
//! (3x, an APRS position). The end is 32 bits of 1010… and "000100110101111".

use crate::fec::*;
use crate::{Digital, Found, Front, Gps, HANG, Jobs, Levels, Voice, secs};

/// Sync patterns as bits: header (end of bit sync + frame sync), resync data frame, end.
pub const SYNCS: [&str; 3] = [
    "10101010111011001010000",
    "101010101011010001101000",
    "1010101010101010000100110101111",
];
pub const HEADER_BITS: usize = 660;
/// Bits of a voice + data frame.
pub const FRAME_BITS: i64 = 96;
const K3: [u32; 2] = [0b111, 0b101];
/// The scrambler sequence's first 24 bits as octets, applied to every slow-data frame.
pub const SLOW_SCRAMBLE: [u8; 3] = [0x70, 0x4F, 0x93];
pub const RESYNC: [u8; 3] = [0x55, 0x2D, 0x16];

/// A pattern as ±3 symbols (a 1 is positive).
pub fn levels(p: &str) -> Vec<u8> {
    p.bytes()
        .map(|c| if c == b'1' { 0b01 } else { 0b11 })
        .collect()
}

/// Octets → bits, each LSB first.
pub fn lsb_bits(b: &[u8]) -> Vec<bool> {
    b.iter()
        .flat_map(|&x| (0..8).map(move |i| x >> i & 1 == 1))
        .collect()
}

fn lsb_bytes(b: &[bool]) -> Vec<u8> {
    b.chunks(8)
        .map(|c| c.iter().rev().fold(0, |a, &x| a << 1 | x as u8))
        .collect()
}

/// x^7 + x^4 + 1, registers preset to ones.
fn pn(n: usize) -> Vec<bool> {
    let mut r = 0x7Fu8;
    (0..n)
        .map(|_| {
            let b = (r >> 6 ^ r >> 3) & 1;
            r = (r << 1 | b) & 0x7F;
            b == 1
        })
        .collect()
}

/// CRC-CCITT as D-STAR sends it (reflected, preset and inverted: CRC-16/X.25).
pub fn crc_x25(b: &[u8]) -> u16 {
    !sdr_dsp::crc::crc16_lsb(b, 0x8408, 0xFFFF)
}

/// Coded bit index of each transmitted header bit: 24 rows of 28 (then 27) read row by row.
fn order() -> impl Iterator<Item = usize> {
    (0..24).flat_map(|r| (0..if r < 12 { 28 } else { 27 }).map(move |c| r + 24 * c))
}

/// Radio header octets: flags, RPT2, RPT1, UR, MY, MY suffix, CRC.
pub fn header(rpt2: &str, rpt1: &str, ur: &str, my: &str, suffix: &str) -> [u8; 41] {
    let mut h = [b' '; 41];
    h[..3].copy_from_slice(&[0x40, 0, 0]);
    for (at, n, s) in [
        (3, 8, rpt2),
        (11, 8, rpt1),
        (19, 8, ur),
        (27, 8, my),
        (35, 4, suffix),
    ] {
        for (d, c) in h[at..at + n].iter_mut().zip(s.bytes()) {
            *d = c;
        }
    }
    let c = crc_x25(&h[..39]);
    h[39..].copy_from_slice(&c.to_le_bytes());
    h
}

pub fn header_encode(h: &[u8; 41]) -> Vec<bool> {
    let mut b = lsb_bits(h);
    b.extend([false; 2]);
    let c = conv_encode_k(&b, 3, K3);
    order()
        .zip(pn(HEADER_BITS))
        .map(|(i, p)| c[i] ^ p)
        .collect()
}

pub fn header_decode(b: &[bool]) -> Option<[u8; 41]> {
    let mut c = vec![None; HEADER_BITS];
    for ((i, &x), p) in order().zip(b).zip(pn(HEADER_BITS)) {
        c[i] = Some(x ^ p);
    }
    let h: [u8; 41] = lsb_bytes(&viterbi_k(&c, 3, K3)[..328]).try_into().ok()?;
    (crc_x25(&h[..39]).to_le_bytes() == h[39..]).then_some(h)
}

/// 8 header characters, runs of spaces collapsed.
fn callsign(b: &[u8]) -> String {
    String::from_utf8_lossy(b)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first APRS position ("DDMM.mmN/DDDMM.mmE", any symbol table) in `t`.
fn aprs_position(t: &str) -> Option<Gps> {
    let num = |s: &str, deg: usize, hemi: [u8; 2]| -> Option<f64> {
        let (d, m) = (s.get(..deg)?, s.get(deg..s.len() - 1)?);
        let sign = match s.as_bytes()[s.len() - 1] {
            h if h == hemi[0] => 1.0,
            h if h == hemi[1] => -1.0,
            _ => return None,
        };
        (m.as_bytes().get(2) == Some(&b'.'))
            .then(|| Some(sign * (d.parse::<f64>().ok()? + m.parse::<f64>().ok()? / 60.0)))?
    };
    (0..=t.len().saturating_sub(18)).find_map(|i| {
        Some(Gps {
            lat: num(t.get(i..i + 8)?, 2, *b"NS")?,
            lon: num(t.get(i + 9..i + 18)?, 3, *b"EW")?,
        })
    })
}

struct Call {
    header: [u8; 41],
    msg: [Option<[u8; 5]>; 4],
    text: Option<String>,
    dprs: Vec<u8>,
    gps: Option<Gps>,
    /// Where a resync pattern of this call started (they come every 21 frames).
    grid: i64,
    start: i64,
    last: i64,
}

#[derive(Default)]
pub struct Dstar {
    jobs: Jobs,
    call: Option<Call>,
    pub voice: Vec<Voice>,
}

impl Dstar {
    pub fn on_sync(&mut self, f: &Front, s: &Found) {
        match s.id {
            0 => self
                .jobs
                .add(f, s, s.start + 23 * f.sps, HEADER_BITS as i64),
            1 => {
                // Voice bits match the pattern now and then: only resyncs in step count.
                let period = 21 * FRAME_BITS * f.sps;
                if let Some(c) = &mut self.call
                    && ((s.start - c.grid + 2 * f.sps).rem_euclid(period)) <= 4 * f.sps
                {
                    (c.grid, c.last) = (s.start, s.start);
                    self.jobs.add(f, s, s.start, 20 * FRAME_BITS + 24);
                }
            }
            _ => self.jobs.add(f, s, s.start, 31),
        }
    }

    pub fn tick(&mut self, f: &Front, out: &mut Vec<Digital>) {
        for (s, id, lv) in self.jobs.due(f) {
            match id {
                0 => self.header(f, s, &lv, out),
                1 => self.slow_data(f, s, &lv, out),
                _ => self.end(out),
            }
        }
        let now = f.now();
        if now % 480 == 0 && self.call.as_ref().is_some_and(|c| now - c.last > HANG) {
            self.end(out);
        }
    }

    fn bits(f: &Front, start: i64, n: usize, lv: &Levels) -> Option<Vec<bool>> {
        Some(
            f.dibits(start, n, lv)?
                .into_iter()
                .map(|d| d >> 1 == 0)
                .collect(),
        )
    }

    fn ev(&self, kind: &str) -> Digital {
        let mut d = Digital {
            protocol: "D-Star".into(),
            kind: kind.into(),
            ..Default::default()
        };
        if let Some(c) = &self.call {
            let h = &c.header;
            let (my, suffix) = (callsign(&h[27..35]), callsign(&h[35..39]));
            d.src_call = Some(if suffix.is_empty() {
                my
            } else {
                format!("{my}/{suffix}")
            });
            d.dst_call = Some(callsign(&h[19..27]));
            let mut info: Vec<String> = Vec::new();
            if h[0] & 0x08 != 0 {
                info.push("urgent".into());
            }
            for (name, r) in [("RPT1", &h[11..19]), ("RPT2", &h[3..11])] {
                let r = callsign(r);
                if !r.is_empty() && r != "DIRECT" {
                    info.push(format!("{name} {r}"));
                }
            }
            d.info = (!info.is_empty()).then(|| info.join(" · "));
            d.text = c.text.clone();
            d.gps = c.gps.clone();
            // `last` is the start of the latest superframe.
            d.duration_s = Some(secs(c.last - c.start) + 0.42);
        }
        d
    }

    fn end(&mut self, out: &mut Vec<Digital>) {
        if self.call.is_some() {
            out.push(self.ev("voice_end"));
        }
        self.call = None;
    }

    fn header(&mut self, f: &Front, s: i64, lv: &Levels, out: &mut Vec<Digital>) {
        let Some(h) = Self::bits(f, s, HEADER_BITS, lv)
            .as_deref()
            .and_then(header_decode)
        else {
            return;
        };
        if self.call.as_ref().is_some_and(|c| c.header == h) {
            return;
        }
        self.end(out);
        self.call = Some(Call {
            header: h,
            msg: [None; 4],
            text: None,
            dprs: Vec::new(),
            gps: None,
            // The first resync is the data part of the frame right after the header.
            grid: s + (HEADER_BITS as i64 + 72) * f.sps,
            start: s,
            last: s,
        });
        out.push(self.ev("voice_start"));
    }

    // shortcut: no late entry from the header repeated in slow data (mini-header 5x); add it when
    // calls joined midway matter.
    // shortcut: voice is taken a superframe at a time from its resync, so a transmission's last
    // partial superframe (up to 420 ms) is not played; take frames up to the end pattern if it matters.
    fn slow_data(&mut self, f: &Front, s: i64, lv: &Levels, out: &mut Vec<Digital>) {
        if self.call.is_none() {
            return;
        }
        // The 21 voice frames: each is the 72 bits before a data part (the resync is the first).
        for k in 0..21 {
            if let Some(b) = Self::bits(f, s + (k * FRAME_BITS - 72) * f.sps, 72, lv) {
                self.voice.push(Voice {
                    protocol: "D-Star",
                    slot: 0,
                    frame: lsb_bytes(&b),
                    encrypted: false,
                });
            }
        }
        let Some(c) = &mut self.call else { return };
        let mut data = Vec::with_capacity(60);
        for k in 1..=20 {
            let Some(b) = Self::bits(f, s + k * FRAME_BITS * f.sps, 24, lv) else {
                return;
            };
            data.extend(lsb_bytes(&b).iter().zip(SLOW_SCRAMBLE).map(|(x, m)| x ^ m));
        }
        let mut changed = false;
        for blk in data.chunks(6) {
            let n = (blk[0] & 15) as usize;
            match blk[0] >> 4 {
                4 if n < 4 => c.msg[n] = blk[1..6].try_into().ok(),
                3 => c.dprs.extend_from_slice(&blk[1..1 + n.min(5)]),
                _ => {}
            }
        }
        if c.msg.iter().all(Option::is_some) {
            let m: Vec<u8> = c.msg.iter().flatten().flatten().copied().collect();
            let t = String::from_utf8_lossy(&m).trim_end().to_string();
            changed |= c.text.as_ref() != Some(&t);
            c.text = Some(t);
            c.msg = [None; 4];
        }
        while let Some(i) = c.dprs.iter().position(|&b| b == b'\r' || b == b'\n') {
            let line: Vec<u8> = c.dprs.drain(..=i).collect();
            if let Some(g) = aprs_position(&String::from_utf8_lossy(&line)) {
                changed |= c.gps.as_ref() != Some(&g);
                c.gps = Some(g);
            }
        }
        if c.dprs.len() > 256 {
            c.dprs.clear();
        }
        if changed {
            out.push(self.ev("voice"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrambler_starts_with_the_slow_data_mask() {
        assert_eq!(lsb_bytes(&pn(24)), SLOW_SCRAMBLE);
        assert_eq!(crc_x25(b"123456789"), 0x906E);
        assert_eq!(
            lsb_bits(&RESYNC),
            levels(SYNCS[1]).iter().map(|&d| d == 1).collect::<Vec<_>>()
        );
    }

    #[test]
    fn header_round_trip_with_errors() {
        let h = header("OZ0DS  G", "OZ0DS  B", "CQCQCQ", "OZ9TST", "ID51");
        let mut b = header_encode(&h);
        assert_eq!(b.len(), HEADER_BITS);
        for i in [5, 100, 101, 400, 659] {
            b[i] ^= true;
        }
        assert_eq!(header_decode(&b), Some(h));
        assert_eq!(callsign(&h[11..19]), "OZ0DS B");
    }

    #[test]
    fn aprs_positions() {
        let g = aprs_position("$$CRC1234,OZ9TST>API51,DSTAR*:!5540.56N/01234.10E>hi").unwrap();
        assert!(
            (g.lat - 55.676).abs() < 1e-3 && (g.lon - 12.5683).abs() < 1e-3,
            "{g:?}"
        );
        let g = aprs_position("=3351.00S\\15112.00W-").unwrap();
        assert!(g.lat < -33.8 && g.lon < -151.1);
        assert!(aprs_position("no position here").is_none());
    }
}
