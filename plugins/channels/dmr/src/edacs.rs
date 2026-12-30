//! EDACS trunked radio control channels: 2-FSK at 9600 bit/s (wide sites) or 4800 bit/s
//! (narrow), both listened for at once. A frame is a 48-bit sync (dotting, 0x5712, dotting)
//! and two 40-bit messages, each sent three times with the middle copy inverted; the copies
//! are voted bit by bit and the message corrected by its BCH code (the (63,51) code of
//! x^6 + x + 1, two errors, shortened to 28 data and 12 check bits). Standard and networked
//! sites number groups with 11 bits (shown as agency-fleet-subfleet, 4/4/3 bits) and radios
//! with 14; extended addressing sites (protocol "edacs-ea") use 16 and 20 bits and spread each
//! message over both words. Emits `digital` events with protocol "EDACS": `site` when the site
//! or system changes, `grant` for a voice channel assignment (group, radio, all call, phone
//! interconnect; channel = LCN) and `control` for logins, statuses and the rest. ProVoice
//! calls are digital and proprietary: their grants say "ProVoice (not decoded)" and name no
//! channel, so the follower never tunes to them.
//!
//! Message layouts ported from Newspicel/sdrmm `crates/channels/src/edacs` (AGPL-3.0,
//! © Newspicel), which follows TIA/EIA TSB-69.3 for standard sites; its off-air codewords
//! are the test vectors.

use super::{Digital, RATE};
use sdr_dsp::audio::DcBlock;
use sdr_dsp::packet::ZeroCrossingClock;
use std::collections::VecDeque;

pub(crate) const SYNC: u64 = 0x5555_5712_5555;
const SYNC_MASK: u64 = (1 << 48) - 1;
const SYNC_TOLERANCE: u32 = 4;
const COPIES: usize = 3;
const FRAME_BITS: usize = 2 * COPIES * 40;
/// x^12 + x^10 + x^8 + x^5 + x^4 + x^3 + 1: (x^6 + x + 1)(x^6 + x^4 + x^2 + x + 1).
const GENERATOR: u64 = 0x1539;
/// The same message again within this many samples (3 s) is not shown again.
const REPEAT: u64 = 3 * RATE as u64;

/// The 12 check bits of 28 data bits.
fn remainder(data: u32) -> u64 {
    let mut r = u64::from(data) << 12;
    for i in (12..40).rev() {
        if r >> i & 1 == 1 {
            r ^= GENERATOR << (i - 12);
        }
    }
    r
}

/// The 40-bit message of 28 data bits.
#[cfg(test)]
pub(crate) fn encode(data: u32) -> u64 {
    u64::from(data & 0xFFF_FFFF) << 12 | remainder(data & 0xFFF_FFFF)
}

/// The data bits of a 40-bit message with up to two bit errors corrected.
fn correct(w: u64) -> Option<u32> {
    let syndrome = |w: u64| w & 0xFFF ^ remainder((w >> 12) as u32);
    let s = syndrome(w);
    let one: [u64; 40] = std::array::from_fn(|i| syndrome(1 << i));
    let fix = if s == 0 {
        0
    } else if let Some(i) = one.iter().position(|&x| x == s) {
        1 << i
    } else {
        let (i, j) = (0..40).flat_map(|i| (i + 1..40).map(move |j| (i, j))).find(|&(i, j)| one[i] ^ one[j] == s)?;
        1 << i | 1 << j
    };
    Some(((w ^ fix) >> 12) as u32)
}

fn field(w: u32, shift: u32, bits: u32) -> u32 {
    w >> shift & ((1 << bits) - 1)
}

/// A standard group as agency-fleet-subfleet (the usual 4/4/3 split).
fn afs(group: u32) -> String {
    format!("{group} (AFS {:02}-{:02}{})", group >> 7, group >> 3 & 15, group & 7)
}

/// A logical channel number as a channel, or what the site says about the call instead.
fn lcn(n: u32) -> Result<u16, &'static str> {
    match n {
        0 => Err("no channel"),
        1..=25 => Ok(n as u16),
        28 => Err("convert to callee"),
        29 => Err("queued"),
        30 => Err("system busy"),
        31 => Err("denied"),
        _ => Err("reserved"),
    }
}

fn ev(kind: &str, info: String) -> Digital {
    Digital { protocol: "EDACS".into(), kind: kind.into(), info: Some(info), ..Default::default() }
}

/// A voice call assignment or update; `group` false for a radio-to-radio call.
struct Call {
    name: &'static str,
    group: bool,
    target: u32,
    source: Option<u32>,
    lcn: u32,
    digital: bool,
    emergency: bool,
    update: bool,
    extended: bool,
}

impl Call {
    fn event(&self) -> Digital {
        let to = match self.name {
            "All call" => String::new(),
            _ if self.group && !self.extended => format!(" {}", afs(self.target)),
            _ => format!(" {}", self.target),
        };
        let from = self.source.filter(|&s| s != 0).map(|s| format!(" from {s}")).unwrap_or_default();
        let mut info = format!("{}{}{to}{from}", self.name, if self.update { " update" } else { "" });
        let mut d = ev("grant", String::new());
        match (lcn(self.lcn), self.digital) {
            (Ok(c), false) => {
                info += &format!(" ➡ LCN {c}");
                d.channel = Some(c);
            }
            (Ok(c), true) => info += &format!(" ➡ LCN {c} · ProVoice (not decoded)"),
            (Err(state), _) => info += &format!(", {state}"),
        }
        if self.emergency {
            info += " · emergency";
        }
        (d.call, d.dst, d.src) = ((if self.group { "group" } else { "private" }).into(), self.target, self.source.unwrap_or(0));
        (d.info, d.emergency, d.late_entry) = (Some(info), self.emergency, self.update);
        d
    }
}

fn call(name: &'static str, group: bool, target: u32, lcn: u32) -> Call {
    Call { name, group, target, source: None, lcn, digital: false, emergency: false, update: false, extended: false }
}

fn status(unit: u32, status: u32) -> Digital {
    let mut d = ev("control", if status == 248 { format!("Status request {unit}") } else { format!("Status {status} from {unit}") });
    d.src = unit;
    d
}

/// A standard message, and whether it took the frame's second word as its own tail.
fn standard(w: u32, tail: Option<u32>) -> (Digital, bool) {
    let name = |n: &str| (ev("control", n.into()), false);
    match field(w, 25, 3) {
        mt @ 0..=3 => {
            let mut c = call("Group call", true, field(w, 0, 11), field(w, 12, 5));
            c.source = tail.map(|t| field(w, 18, 7) << 7 | field(t, 17, 7));
            (c.digital, c.emergency) = (mt >= 2, mt & 1 == 1);
            (c.event(), true)
        }
        5 => {
            let group = field(w, 14, 1) == 0;
            let target = field(w, 0, if group { 11 } else { 14 });
            let mut d = ev("control", format!("Data call {target}{}", lcn(field(w, 15, 5)).map_or_else(|s| format!(", {s}"), |c| format!(" ➡ LCN {c}"))));
            d.dst = target;
            (d, false)
        }
        6 => {
            let (group, unit) = (field(w, 14, 11), field(w, 0, 14));
            let mut d = ev("control", format!("Login {unit} to group {}", afs(group)));
            (d.call, d.src, d.dst) = ("group".into(), unit, group);
            (d, false)
        }
        7 => match field(w, 22, 3) {
            0 => (status(field(w, 0, 14), field(w, 14, 8)), false),
            1 => {
                let group = field(w, 14, 1) == 0;
                (call("Interconnect", group, field(w, 0, if group { 11 } else { 14 }), field(w, 15, 5)).event(), false)
            }
            3 => {
                let individual = field(w, 14, 1) == 1;
                let mut c = call("Group call", !individual, field(w, 0, if individual { 14 } else { 11 }), field(w, 15, 5));
                (c.digital, c.update) = (field(w, 20, 1) == 1, true);
                if individual {
                    (c.name, c.source) = ("Radio call", tail.map(|t| field(t, 0, 14)));
                } else {
                    c.emergency = field(w, 13, 1) == 1;
                }
                (c.event(), individual)
            }
            4 => name("System assigned ID"),
            5 => {
                let mut c = call("Radio call", false, field(w, 0, 14), field(w, 15, 5));
                (c.source, c.digital) = (tail.map(|t| field(t, 0, 14)), field(w, 14, 1) == 1);
                (c.event(), true)
            }
            6 => {
                let drop = if field(w, 19, 1) == 1 { "drop" } else { "unkey" };
                (ev("control", format!("Console {drop} {} on LCN {}", field(w, 0, 14), field(w, 14, 5))), false)
            }
            7 => {
                let channel = field(w, 12, 5);
                match field(w, 17, 5) {
                    0x00 => name("Cancel regroup"),
                    0x01 => (ev("control", format!("Adjacent site {} on LCN {channel}", field(w, 4, 5))), false),
                    0x02 => name("Site options"),
                    0x04 => name("Regroup plan"),
                    0x05 => name("Auxiliary control channel"),
                    0x06 => (ev("control", format!("Test call on LCN {}", field(w, 7, 5))), false),
                    0x07 => name("Unit enable"),
                    0x08..=0x0B => {
                        let site = field(w, 0, 5);
                        let mut d = ev("site", format!("site {site}, control channel LCN {channel}"));
                        d.system = Some(format!("EDACS site {site}"));
                        (d, false)
                    }
                    0x0F => {
                        let mut c = call("All call", true, 0, channel);
                        c.source = tail.map(|t| field(w, 0, 7) | field(t, 1, 7) << 7);
                        (c.digital, c.update) = (field(w, 11, 1) == 1, field(w, 10, 1) == 1);
                        (c.event(), true)
                    }
                    0x10 => (ev("control", "Dynamic regroup".into()), true),
                    _ => name("Reserved"),
                }
            }
            _ => name("Reserved"),
        },
        _ => name("Reserved"),
    }
}

/// An extended addressing message, spread over both words.
fn extended(first: u32, second: u32) -> Digital {
    let name = |n: &str| ev("control", n.into());
    let channel = field(first, 17, 5);
    let ea = |mut c: Call| {
        c.extended = true;
        c.event()
    };
    match field(first, 23, 5) {
        0x1F => match field(first, 19, 4) {
            0x0 => ev("control", format!("Test call on LCN {}", field(first, 7, 5))),
            0x1 => ev("control", format!("Adjacent site {} on LCN {}", field(first, 0, 8), field(first, 12, 5))),
            0x4 => status(field(second, 0, 20), field(first, 0, 8)),
            0x7 => name("Unit enable"),
            0x8 => {
                let system = field(first, 0, 16);
                let mut d = ev("site", format!("system {system:04X}, control channel LCN {}", field(second, 0, 5)));
                d.system = Some(format!("EDACS {system:04X}"));
                d
            }
            0xA => ev("control", format!("Site {}, area {}", field(first, 12, 3) << 5 | field(first, 0, 5), field(first, 5, 7))),
            0xB => name("Regroup plan"),
            0xC => name("Patch"),
            0xD => name("Serial number request"),
            _ => name("Reserved"),
        },
        0x01 => name("TDMA group call"),
        0x02 => {
            let mut d = ev("control", format!("Data call {}{}", field(first, 0, 16), lcn(channel).map_or_else(|s| format!(", {s}"), |c| format!(" ➡ LCN {c}"))));
            d.dst = field(first, 0, 16);
            d
        }
        kind @ (0x03 | 0x06) => {
            let mut c = call("Group call", true, field(first, 0, 16), channel);
            c.source = Some(field(second, 0, 20));
            (c.digital, c.emergency, c.update) = (kind == 0x03, field(second, 20, 1) == 1, field(first, 16, 1) == 1);
            ea(c)
        }
        0x10 => {
            let mut c = call("Radio call", false, field(first, 0, 20), field(second, 20, 5));
            c.source = Some(field(second, 0, 20));
            (c.digital, c.update) = (field(first, 21, 1) == 1, field(first, 20, 1) == 1);
            ea(c)
        }
        0x12 => name("Data channel assignment"),
        0x16 => {
            let mut c = call("All call", true, 0, channel);
            c.source = Some(field(second, 0, 20));
            (c.digital, c.update) = (field(first, 16, 1) == 1, field(first, 15, 1) == 1);
            ea(c)
        }
        0x19 => {
            let (group, unit) = (field(first, 0, 16), field(second, 0, 20));
            let mut d = ev("control", format!("Login {unit} to group {group}"));
            (d.call, d.src, d.dst) = ("group".into(), unit, group);
            d
        }
        _ => name("Reserved"),
    }
}

/// The messages of a frame whose first word read; `second` is `None` when it did not.
pub(crate) fn read(first: u32, second: Option<u32>, ea: bool) -> Vec<Digital> {
    if ea {
        return second.map(|s| extended(first, s)).into_iter().collect();
    }
    let (d, paired) = standard(first, second);
    let mut out = vec![d];
    if let Some(s) = second.filter(|&s| !paired && s != first) {
        out.push(standard(s, None).0);
    }
    out
}

/// Listens at one bit rate: matched filter, clock, framing.
struct Rate {
    taps: VecDeque<f32>,
    sum: f32,
    clock: ZeroCrossingClock,
    soft: Vec<f32>,
    reg: u64,
    /// The frame's soft bits after the sync, and whether the sync came inverted.
    frame: Vec<f32>,
    inverted: Option<bool>,
}

impl Rate {
    fn new(baud: f64) -> Self {
        let sps = (RATE / baud).round() as usize;
        Self { taps: VecDeque::from(vec![0.0; sps]), sum: 0.0, clock: ZeroCrossingClock::new(RATE, baud), soft: Vec::new(), reg: 0, frame: Vec::new(), inverted: None }
    }

    /// One sample in; the two message words of a frame that ended (each `None` if it failed).
    fn push(&mut self, x: f32, frames: &mut Vec<[Option<u32>; 2]>) {
        self.sum += x - self.taps.pop_front().unwrap_or(0.0);
        self.taps.push_back(x);
        self.clock.process(&[self.sum], &mut self.soft);
        for s in std::mem::take(&mut self.soft) {
            self.reg = self.reg << 1 | (s > 0.0) as u64;
            if let Some(inv) = self.inverted {
                self.frame.push(if inv { -s } else { s });
                if self.frame.len() == FRAME_BITS {
                    self.inverted = None;
                    frames.push([0, 1].map(|half| {
                        let c = &self.frame[half * 120..half * 120 + 120];
                        let w = (0..40).fold(0u64, |w, i| w << 1 | (c[i] - c[40 + i] + c[80 + i] > 0.0) as u64);
                        correct(w)
                    }));
                }
            } else if ((self.reg ^ SYNC) & SYNC_MASK).count_ones() <= SYNC_TOLERANCE {
                (self.inverted, self.frame) = (Some(false), Vec::with_capacity(FRAME_BITS));
            } else if ((self.reg ^ !SYNC) & SYNC_MASK).count_ones() <= SYNC_TOLERANCE {
                (self.inverted, self.frame) = (Some(true), Vec::with_capacity(FRAME_BITS));
            }
        }
    }
}

/// FM-demodulated samples at [`RATE`] in, `digital` events out.
pub struct Edacs {
    ea: bool,
    dc: DcBlock,
    rates: [Rate; 2],
    frames: Vec<[Option<u32>; 2]>,
    system: Option<String>,
    recent: Vec<(String, u64)>,
    clock: u64,
}

impl Edacs {
    /// `ea`: the site uses extended addressing (it does not say so on the air).
    pub fn new(ea: bool) -> Self {
        Self { ea, dc: DcBlock::new(RATE, 20.0), rates: [Rate::new(9600.0), Rate::new(4800.0)], frames: Vec::new(), system: None, recent: Vec::new(), clock: 0 }
    }

    pub fn push(&mut self, x: f32, out: &mut Vec<Digital>) {
        self.clock += 1;
        let mut x = [x];
        self.dc.process(&mut x);
        for r in &mut self.rates {
            r.push(x[0], &mut self.frames);
        }
        for [first, second] in std::mem::take(&mut self.frames) {
            let Some(first) = first else { continue };
            for mut d in read(first, second, self.ea) {
                if d.kind == "site" {
                    if d.system == self.system {
                        continue;
                    }
                    self.system = d.system.clone();
                } else {
                    let (clock, key) = (self.clock, d.info.clone().unwrap_or_default());
                    self.recent.retain(|r| clock - r.1 < REPEAT);
                    if self.recent.iter().any(|r| r.0 == key) {
                        continue;
                    }
                    self.recent.push((key, clock));
                    d.system = self.system.clone();
                }
                out.push(d);
            }
        }
    }
}

/// A site's identity (site `site`, control channel on LCN `control`) and test messages.
#[cfg(test)]
pub(crate) mod synth {
    pub(crate) const fn site(site: u32, control: u32) -> u32 {
        0x7 << 25 | 0x7 << 22 | 0x08 << 17 | control << 12 | site
    }

    /// A standard analog group assignment: `group` from `unit` on LCN `lcn`, two words.
    pub(crate) const fn group_assignment(group: u32, unit: u32, lcn: u32) -> (u32, u32) {
        ((unit >> 7) << 18 | lcn << 12 | 1 << 11 | group, (unit & 0x7F) << 17)
    }

    /// One frame's line bits: the sync, then each message three times, the middle one inverted.
    pub(crate) fn frame(first: u32, second: u32) -> Vec<bool> {
        let mut out: Vec<bool> = (0..48).rev().map(|k| super::SYNC >> k & 1 == 1).collect();
        for w in [super::encode(first), super::encode(second)] {
            for copy in 0..3 {
                out.extend((0..40).rev().map(|k| (w >> k & 1 == 1) != (copy == 1)));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_check_matches_codewords_heard_off_air() {
        // sdrmm's off-air codewords.
        for w in [0xFD41_1028C3u64, 0xFC40_0039AD, 0xEE48_2FD804, 0xFC21_430735] {
            assert_eq!(encode((w >> 12) as u32), w);
            assert_eq!(correct(w ^ 1 << 33), Some((w >> 12) as u32));
            assert_eq!(correct(w ^ 1 << 39 ^ 1 << 2), Some((w >> 12) as u32));
        }
    }

    #[test]
    fn reads_standard_messages_heard_off_air() {
        let ev = read(0xFD4_1102, Some(0xFC4_0003), false);
        assert_eq!((ev[0].kind.as_str(), ev[0].system.as_deref()), ("site", Some("EDACS site 2")));
        assert_eq!(ev[1].info.as_deref(), Some("Site options"));
        let ev = read(0xFC2_1430, Some(0xEE4_82FD), false);
        assert_eq!(ev[0].info.as_deref(), Some("Adjacent site 3 on LCN 1"));
        let g = &ev[1];
        assert_eq!((g.kind.as_str(), g.call.as_str(), g.dst, g.channel, g.late_entry), ("grant", "group", 765, Some(9), true));
        assert_eq!(g.info.as_deref(), Some("Group call update 765 (AFS 05-155) ➡ LCN 9"));
    }

    #[test]
    fn reads_assignments_provoice_and_extended_addressing() {
        let (a, b) = synth::group_assignment(765, 0x1234, 9);
        let ev = read(a, Some(b), false);
        assert_eq!(ev.len(), 1);
        assert_eq!((ev[0].dst, ev[0].src, ev[0].channel), (765, 0x1234, Some(9)));
        // Kind 2: a ProVoice call names no channel.
        let ev = read(a | 2 << 25, Some(b), false);
        assert_eq!((ev[0].kind.as_str(), ev[0].channel), ("grant", None));
        assert_eq!(ev[0].info.as_deref(), Some("Group call 765 (AFS 05-155) from 4660 ➡ LCN 9 · ProVoice (not decoded)"));
        // A status LCN is named, never a channel.
        let ev = read(30 << 12 | 7, Some(0), false);
        assert_eq!((ev[0].channel, ev[0].info.as_deref()), (None, Some("Group call 7 (AFS 00-007), system busy")));
        // Extended addressing: group 40000 from 1000000 on LCN 4.
        let ev = read(0x06 << 23 | 4 << 17 | 40_000, Some(1_000_000), true);
        assert_eq!((ev[0].call.as_str(), ev[0].dst, ev[0].src, ev[0].channel), ("group", 40_000, 1_000_000, Some(4)));
        assert_eq!(ev[0].info.as_deref(), Some("Group call 40000 from 1000000 ➡ LCN 4"));
        assert!(read(0x06 << 23, None, true).is_empty());
    }
}
