//! MPT 1327 trunked radio control channels: 1200 baud FFSK codewords of 48 information bits
//! under a (63,48) cyclic code whose last check bit is inverted, then an even parity bit over
//! all 64. A preamble ending in SYNC (control channel) or SYNT (traffic channel) starts the
//! framing; on a control channel each slot's control channel system codeword (CCSC) ends in the
//! next SYNC. Emits `digital` events with protocol "MPT1327": `site` when the system identity
//! changes, `grant` for a go-to-channel (GTC: called and calling unit or group, channel number),
//! and `control` for ALOHA, acknowledgements, ahoys and the other address codewords. Units read
//! as prefix/ident; `src`/`dst` carry them as one 20-bit number (prefix × 8192 + ident).
//!
//! Ported from multimon-ng `demod_mpt1327.c` (GPL-2.0-or-later, © Ryan Drake; its unit tests
//! give the test vectors) and Newspicel/sdrmm `crates/channels/src/mpt1327` (AGPL-3.0,
//! © Newspicel).

use super::{Digital, RATE};
use sdr_dsp::ffsk::FfskDemod;

/// x^15 + x^14 + x^13 + x^11 + x^4 + x^2 + 1, without x^15.
const GENERATOR: u16 = 0x6815;
pub(crate) const SYNC: u16 = 0xC4D7;
pub(crate) const SYNT: u16 = 0x3B28;
/// The last eight preamble bits and the sync word, as the framing looks for them.
const SYNC24: [u32; 2] = [0xAA << 16 | SYNC as u32, 0xAA << 16 | SYNT as u32];
/// Codewords in a row that fail their check before the framing is given up.
const MAX_MISSES: u8 = 2;
/// The same codeword again within this many bits (10 s) is not shown again.
const REPEAT_BITS: u64 = 12_000;

/// Remainder of info(x)·x^15 by the generator, for the 48 information bits.
fn remainder(info: u64) -> u16 {
    (0..48).rev().fold(0u16, |r, i| {
        let fb = (info >> i) as u16 ^ (r >> 14);
        let r = (r << 1) & 0x7FFF;
        if fb & 1 == 1 { r ^ GENERATOR } else { r }
    })
}

/// The 64-bit codeword of 48 information bits.
#[cfg(test)]
pub(crate) fn encode(info: u64) -> u64 {
    let w = (info & 0xFFFF_FFFF_FFFF) << 16 | u64::from(remainder(info & 0xFFFF_FFFF_FFFF) ^ 1) << 1;
    w | u64::from(w.count_ones() & 1)
}

fn valid(cw: u64) -> bool {
    (cw >> 1) as u16 & 0x7FFF == remainder(cw >> 16) ^ 1 && cw.count_ones().is_multiple_of(2)
}

/// The codeword with at most one bit corrected.
fn correct(cw: u64) -> Option<u64> {
    std::iter::once(cw).chain((0..64).map(|i| cw ^ 1 << i)).find(|&c| valid(c))
}

/// Bits `first` to `first + len - 1` of the information field, bit 1 sent first.
fn field(info: u64, first: u32, len: u32) -> u32 {
    (info >> (49 - first - len) & ((1 << len) - 1)) as u32
}

fn unit(prefix: u32, ident: u32) -> (u32, String) {
    (prefix << 13 | ident, format!("{prefix}/{ident}"))
}

/// What a codeword says, as a `digital` event (without the system); `None` for data codewords.
fn read(cw: u64) -> Option<Digital> {
    let info = cw >> 16;
    let ev = |kind: &str, info: String| Digital { protocol: "MPT1327".into(), kind: kind.into(), info: Some(info), ..Default::default() };
    if info >> 47 == 0 {
        // A system codeword: SYS, then a preamble, its check bits spelling the next sync.
        let control = match cw as u16 {
            SYNC => true,
            SYNT => false,
            _ => return None,
        };
        if info as u16 != 0xAAAA {
            return None;
        }
        let mut d = ev("site", if control { "control channel" } else { "traffic channel" }.into());
        d.system = Some(format!("MPT1327 {:04X}", field(info, 2, 15)));
        return Some(d);
    }
    let prefix = field(info, 2, 7);
    let (called, c1) = unit(prefix, field(info, 9, 13));
    if field(info, 22, 1) == 0 {
        let (calling, c2) = unit(prefix, field(info, 34, 13));
        let channel = field(info, 24, 10) as u16;
        let data = if field(info, 23, 1) == 1 { " · data" } else { "" };
        let mut d = ev("grant", format!("GTC {c2} ➡ {c1} channel {channel}{data}"));
        (d.src, d.dst, d.channel) = (calling, called, Some(channel));
        return Some(d);
    }
    let cat = field(info, 23, 3);
    if cat != 0 {
        return Some(ev("control", format!("CAT {cat:03b} {c1}")));
    }
    let function = field(info, 28, 3) as usize;
    let (second, c2) = unit(prefix, field(info, 31, 13));
    let mut d = match field(info, 26, 2) {
        0 => {
            const NAMES: [&str; 8] = ["ALH", "ALHS", "ALHD", "ALHE", "ALHR", "ALHX", "ALHF", "ALH7"];
            ev("control", format!("{} {c1} channel {}", NAMES[function], field(info, 31, 4)))
        }
        kind @ (1 | 2) => {
            const ACKS: [&str; 8] = ["ACK", "ACKI", "ACKQ", "ACKX", "ACKV", "ACKE", "ACKT", "ACKB"];
            const AHOYS: [&str; 8] = ["AHY", "AHY1", "AHYX", "AHY3", "AHY4", "AHYP", "AHYQ", "AHYC"];
            let name = if kind == 1 { ACKS } else { AHOYS }[function];
            let mut d = ev("control", format!("{name} {c2} ➡ {c1}"));
            (d.src, d.dst) = (second, called);
            d
        }
        _ => match function {
            0 => ev("control", format!("MARK system {:04X}", field(info, 7, 15))),
            1 => ev("control", format!("MAINT {c1} channel {}", field(info, 31, 10))),
            2 => ev("control", format!("CLEAR channel {} back to {}", field(info, 2, 10), field(info, 12, 10))),
            3 => ev("control", format!("MOVE {c1} to control channel {}", field(info, 31, 10))),
            4 => {
                let mut d = ev("control", format!("BCAST {} system {:04X} channel {}", field(info, 2, 5), field(info, 7, 15), field(info, 31, 10)));
                d.channel = Some(field(info, 31, 10) as u16);
                d
            }
            _ => ev("control", format!("MISC {function} {c1}")),
        },
    };
    if d.dst == 0 {
        d.dst = called;
    }
    Some(d)
}

/// FM-demodulated samples at [`RATE`] in, `digital` events out.
pub struct Mpt1327 {
    ffsk: FfskDemod,
    bits: Vec<f32>,
    word: u64,
    /// Bits of the codeword filled and codewords missed, while framed.
    lock: Option<(u32, u8)>,
    system: Option<String>,
    recent: Vec<(u64, u64)>,
    clock: u64,
}

impl Default for Mpt1327 {
    fn default() -> Self {
        Self { ffsk: FfskDemod::new(RATE), bits: Vec::new(), word: 0, lock: None, system: None, recent: Vec::new(), clock: 0 }
    }
}

impl Mpt1327 {
    pub fn push(&mut self, x: f32, out: &mut Vec<Digital>) {
        self.ffsk.process(std::slice::from_ref(&x), &mut self.bits);
        for b in std::mem::take(&mut self.bits) {
            self.bit(b > 0.0, out);
        }
    }

    pub fn bit(&mut self, bit: bool, out: &mut Vec<Digital>) {
        self.clock += 1;
        self.word = self.word << 1 | bit as u64;
        if let Some((filled, _)) = &mut self.lock {
            *filled += 1;
            if *filled == 64 {
                *filled = 0;
                self.codeword(out);
            }
        }
        if SYNC24.iter().any(|s| (self.word as u32 & 0xFF_FFFF ^ s).count_ones() <= 1) {
            // A sync starts the framing, or moves it once the codewords where it stood failed.
            if self.lock.is_none_or(|(filled, misses)| filled == 0 || misses > 0) {
                self.lock = Some((0, 0));
            }
        }
    }

    fn codeword(&mut self, out: &mut Vec<Digital>) {
        let Some(cw) = correct(self.word) else {
            if let Some((_, misses)) = &mut self.lock {
                *misses += 1;
                if *misses >= MAX_MISSES {
                    self.lock = None;
                }
            }
            return;
        };
        if let Some((_, misses)) = &mut self.lock {
            *misses = 0;
        }
        let Some(mut d) = read(cw) else { return };
        if d.kind == "site" {
            if d.system == self.system {
                return;
            }
            self.system = d.system.clone();
        } else {
            let info = cw >> 16;
            let clock = self.clock;
            self.recent.retain(|r| clock - r.1 < REPEAT_BITS);
            if self.recent.iter().any(|r| r.0 == info) {
                return;
            }
            self.recent.push((info, clock));
            d.system = self.system.clone();
        }
        out.push(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Codewords and decodes from multimon-ng's `test/test_mpt1327.c`.
    const GTC: u64 = 0x8C0A_CA3D_8A9A_901A;
    const CCSC: u64 = 0x1234_4221_AAAA_C4D7;
    const DCSC: u64 = 0x1234_013B_AAAA_3B28;

    fn feed(words: &[(u64, u32)]) -> Vec<Digital> {
        let mut m = Mpt1327::default();
        let mut out = Vec::new();
        for &(w, n) in words {
            (0..n).rev().for_each(|k| m.bit(w >> k & 1 == 1, &mut out));
        }
        out
    }

    #[test]
    fn multimon_vectors_check_and_read() {
        for cw in [GTC, CCSC, DCSC, 0x8000_0402_B800_565E, 0x8C0A_CC5B_FFD1_B4DD, 0x9619_0C70_CC00_04CE, 0x8C0A_CC64_7B00_9D61, 0xCB83_E80C_583B_073B] {
            assert!(valid(cw), "{cw:016X}");
            assert_eq!(encode(cw >> 16), cw);
            assert_eq!(correct(cw ^ 1 << 37), Some(cw));
        }
        assert_eq!(correct(GTC ^ 3 << 20), None);
        // GTC PFIX=12 IDENT1=345 D=1 CHAN=123 IDENT2=678.
        let g = read(GTC).unwrap();
        assert_eq!((g.kind.as_str(), g.dst, g.src, g.channel), ("grant", 12 << 13 | 345, 12 << 13 | 678, Some(123)));
        assert_eq!(g.info.as_deref(), Some("GTC 12/678 ➡ 12/345 channel 123 · data"));
        // GTC PFIX=75 IDENT1=4221 D=0 CHAN=24 IDENT2=5646.
        assert_eq!(read(0xCB83_E80C_583B_073B).unwrap().info.as_deref(), Some("GTC 75/5646 ➡ 75/4221 channel 24"));
        assert_eq!(read(CCSC).unwrap().system.as_deref(), Some("MPT1327 1234"));
        assert_eq!(read(DCSC).unwrap().info.as_deref(), Some("traffic channel"));
        // ALH PFIX=0 IDENT1=DUMMYI (0) CHAN4=10.
        assert_eq!(read(0x8000_0402_B800_565E).unwrap().info.as_deref(), Some("ALH 0/0 channel 10"));
        // MAINT PFIX=12 IDENT1=345 CHAN=123; BCAST SYSDEF=5 SYS=4321 CHAN=204.
        assert_eq!(read(0x8C0A_CC64_7B00_9D61).unwrap().info.as_deref(), Some("MAINT 12/345 channel 123"));
        assert_eq!(read(0x9619_0C70_CC00_04CE).unwrap().info.as_deref(), Some("BCAST 5 system 4321 channel 204"));
        assert_eq!(read(0x0123_4567_89AB_C13D).map(|d| d.kind), None);
    }

    #[test]
    fn a_control_channel_frames_on_its_system_codewords() {
        // multimon-ng: preamble, SYNC, GTC, then a CCSC that also frames what follows.
        let ev = feed(&[(0xAAAA, 16), (SYNC as u64, 16), (GTC, 64), (CCSC, 64), (GTC ^ 1 << 9, 64), (CCSC, 64), (encode(0x8000_0402_B800), 64)]);
        let k: Vec<(&str, Option<&str>)> = ev.iter().map(|d| (d.kind.as_str(), d.system.as_deref())).collect();
        assert_eq!(k, [("grant", None), ("site", Some("MPT1327 1234")), ("control", Some("MPT1327 1234"))], "{ev:?}");
    }
}
