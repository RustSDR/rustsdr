//! DAB+ audio super frames (ETSI TS 102 563): five logical frames, RS(120,110) virtual interleaving,
//! Fire-code header sync, AU extraction with CRC, PAD from the leading data_stream_element.

use crate::fec::{crc_ok, crc16, firecode, rs};
use sdr_aac::Config;
use std::collections::VecDeque;

pub struct Superframe {
    pub cfg: Config,
    /// Access units that passed their CRC (CRC removed); `None` for a damaged one.
    pub aus: Vec<Option<Vec<u8>>>,
    /// Bytes corrected by Reed-Solomon.
    pub corrected: usize,
}

pub struct Deframer {
    /// subchannel_index: bit rate / 8 kbit/s.
    s: usize,
    frames: VecDeque<Vec<u8>>,
    /// Frames until the next super frame boundary, once synchronised.
    due: Option<usize>,
    fails: u32,
}

impl Deframer {
    pub fn new(kbps: u16) -> Self {
        Self {
            s: (kbps / 8).max(1) as usize,
            frames: VecDeque::new(),
            due: None,
            fails: 0,
        }
    }

    pub fn synced(&self) -> bool {
        self.due.is_some()
    }

    pub fn push(&mut self, frame: Vec<u8>) -> Option<Superframe> {
        self.frames.push_back(frame);
        if self.frames.len() > 5 {
            self.frames.pop_front();
        }
        if self.frames.len() < 5 {
            return None;
        }
        if let Some(d) = &mut self.due {
            *d -= 1;
            if *d > 0 {
                return None;
            }
            *d = 5;
        }
        let mut sf: Vec<u8> = self.frames.iter().flatten().copied().collect();
        let corrected = self.correct(&mut sf);
        // An all-zero header passes the Fire code but is never valid (AU starts are non-zero).
        let blank = sf[..11].iter().all(|&b| b == 0);
        if blank || firecode(&sf[2..11]) != u16::from_be_bytes([sf[0], sf[1]]) || sf[2] & 0x80 != 0
        {
            if self.due.is_some() {
                self.fails += 1;
                if self.fails >= 3 {
                    self.due = None;
                }
            }
            return None;
        }
        self.due = Some(5);
        self.fails = 0;
        parse(&sf[..110 * self.s], corrected)
    }

    /// RS-corrects the 120·s bytes in place; returns the number of corrected bytes.
    fn correct(&self, sf: &mut [u8]) -> usize {
        let s = self.s;
        let mut fixed = 0;
        let mut cw = [0u8; 120];
        for i in 0..s {
            for (j, c) in cw.iter_mut().enumerate() {
                *c = sf[i + j * s];
            }
            if let Some(n) = rs::correct(&mut cw).filter(|&n| n > 0) {
                fixed += n;
                for (j, c) in cw.iter().enumerate() {
                    sf[i + j * s] = *c;
                }
            }
        }
        fixed
    }
}

fn parse(sf: &[u8], corrected: usize) -> Option<Superframe> {
    let p = sf[2];
    let (dac, sbr, stereo, ps) = (p & 0x40 != 0, p & 0x20 != 0, p & 0x10 != 0, p & 0x08 != 0);
    let n = match (dac, sbr) {
        (false, true) => 2,
        (true, true) => 3,
        (false, false) => 4,
        (true, false) => 6,
    };
    let mut starts = vec![[5, 6, 8, 11][[2, 3, 4, 6].iter().position(|&x| x == n).unwrap()]];
    for k in 1..n {
        let bit = 24 + 12 * (k - 1);
        let (b, o) = (bit / 8, bit % 8);
        let v = ((sf[b] as usize) << 8 | sf[b + 1] as usize) >> (4 - o) & 0xFFF;
        starts.push(v);
    }
    starts.push(sf.len());
    let aus = starts
        .windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            (a + 2 < b && b <= sf.len() && crc_ok(&sf[a..b])).then(|| sf[a..b - 2].to_vec())
        })
        .collect();
    Some(Superframe {
        cfg: Config {
            dac_rate: if dac { 48_000 } else { 32_000 },
            sbr,
            ps,
            stereo,
        },
        aus,
        corrected,
    })
}

/// The PAD field carried in an AU's leading data_stream_element, if any.
pub fn au_pad(au: &[u8]) -> Option<&[u8]> {
    if au.len() < 2 || au[0] >> 5 != 4 {
        return None;
    }
    let (mut count, mut at) = (au[1] as usize, 2);
    if count == 255 {
        count += *au.get(2)? as usize;
        at = 3;
    }
    au.get(at..at + count).filter(|p| p.len() >= 2)
}

/// Transmitter side: a super frame from raw AUs (without CRC) → five logical frames.
pub fn build(cfg: &Config, kbps: u16, aus: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let s = kbps as usize / 8;
    let n = aus.len();
    let first = [5, 6, 8, 11][[2, 3, 4, 6]
        .iter()
        .position(|&x| x == n)
        .expect("2, 3, 4 or 6 AUs")];
    let mut sf = vec![0u8; first];
    sf[2] = ((cfg.dac_rate == 48_000) as u8) << 6
        | (cfg.sbr as u8) << 5
        | (cfg.stereo as u8) << 4
        | (cfg.ps as u8) << 3;
    let used = first + aus.iter().map(|a| a.len() + 2).sum::<usize>();
    assert!(used <= 110 * s, "AUs do not fit the super frame");
    let mut starts = Vec::new();
    for (k, au) in aus.iter().enumerate() {
        starts.push(sf.len());
        let mut au = au.clone();
        if k + 1 == n {
            // The last AU runs to the end of the super frame: pad it (after its END element).
            au.resize(au.len() + 110 * s - used, 0);
        }
        sf.extend_from_slice(&au);
        sf.extend(crc16(&au).to_be_bytes());
    }
    for (k, &st) in starts.iter().enumerate().skip(1) {
        let bit = 24 + 12 * (k - 1);
        let (b, o) = (bit / 8, bit % 8);
        let v = (st as u16) << (4 - o);
        sf[b] |= (v >> 8) as u8;
        sf[b + 1] |= v as u8;
    }
    let fc = firecode(&sf[2..11]);
    sf[..2].copy_from_slice(&fc.to_be_bytes());
    let mut out = sf.clone();
    out.resize(120 * s, 0);
    for i in 0..s {
        let row: Vec<u8> = (0..110).map(|j| sf[i + j * s]).collect();
        for (j, p) in rs::parity(&row).into_iter().enumerate() {
            out[110 * s + i + j * s] = p;
        }
    }
    out.chunks(24 * s).map(<[u8]>::to_vec).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn super_frame_round_trip_with_byte_errors() {
        let cfg = Config {
            dac_rate: 48_000,
            sbr: false,
            ps: false,
            stereo: false,
        };
        let aus: Vec<Vec<u8>> = (0..6)
            .map(|i| (0..40 + i * 7).map(|j| (i * 31 + j) as u8).collect())
            .collect();
        let mut frames = build(&cfg, 48, &aus);
        assert_eq!((frames.len(), frames[0].len()), (5, 144));
        // Up to five byte errors per RS codeword (codeword i = bytes i, i + 6, …): hit 4 in codeword 0
        // and 5 in codeword 3, spread over the five logical frames.
        for (k, at) in [0, 6 * 30, 6 * 60, 6 * 100].into_iter().enumerate() {
            frames[at / 144][at % 144] ^= 0x41 + k as u8;
        }
        for k in 0..5 {
            let at = 3 + 6 * (17 + 23 * k);
            frames[at / 144][at % 144] ^= 0x99;
        }
        let mut d = Deframer::new(48);
        // A stray frame first: sync is found on the true boundary.
        assert!(d.push(vec![0x55; 144]).is_none());
        let mut got = None;
        for f in frames {
            if let Some(sf) = d.push(f) {
                got = Some(sf);
            }
        }
        let sf = got.expect("super frame");
        assert_eq!(sf.cfg, cfg);
        assert_eq!(sf.corrected, 9);
        for (got, sent) in sf.aus.iter().zip(&aus) {
            // The last AU also carries the super frame's padding.
            assert!(got.as_ref().unwrap().starts_with(sent));
        }
    }

    #[test]
    fn pad_from_data_stream_element() {
        let au = [0x80 | 0x01, 3, 9, 8, 7, 0xE0];
        assert_eq!(au_pad(&au), Some(&[9u8, 8, 7][..]));
        assert_eq!(au_pad(&[0x00, 1, 2]), None);
    }
}
