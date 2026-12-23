//! Gate, garage and doorbell remotes, alarm sensors, restaurant pagers and home gadgets (315 / 433 /
//! 868 MHz OOK): CAME 12/24-bit (and Prastel 25-bit), CAME Atomo and TWEE, Nice FLO and FLOR-S,
//! FAAC SLH, Linear, Chamberlain 7/8/9-bit codes, Security+ 1.0 and 2.0, Hörmann HSM and BiSecur,
//! Marantec and Marantec24, BETT, Clemsa, Doitrand, GangQi, Gate-TX, Holtek 40-bit and HT12E,
//! Legrand, Magellan, Mastercode, Nero Radio and Sketch, Phoenix V2, Power Smart, SMC5326,
//! Superrollo, Kinggates Stylo 4K, StarLine, restaurant pagers, the Wendox W6726 thermometer, Novy
//! cooker hoods, Harbor Breeze A25 fans, Pilota Casa sockets and Honeywell string lights.
//!
//! Ported from the PortaPack Mayhem firmware (GPL-3.0, © the Mayhem contributors, building on the
//! Flipper Zero sub-GHz decoders): the timings, frame shapes, checks and the Manchester state
//! machine of `firmware/baseband/fprotos/s-*.hpp` and `w-wendox-w6726.hpp`, and the field layouts
//! of `firmware/application/apps/ui_subghzd.cpp` and `weather_readings.hpp`, for every decoder here
//! but the four below. The Novy cooker hood, Harbor Breeze A25, Pilota Casa and Honeywell string
//! lights decoders are the inverse of the encoders (and the string-light captures) in
//! home-assistant-libs/rf-protocols (MIT); its CAME, Hörmann HSM and Marantec encoders confirm the
//! timings used here for those three.
//!
//! Only fixed parts are shown: rolling codes, hopping codes, counters and encrypted parts are never
//! shown, logged, kept or used as an ID. Rolling remotes show their fixed serial and button where
//! the frame has a plain one (CAME Atomo, FAAC SLH, Phoenix V2, Power Smart, Kinggates,
//! Superrollo). Nice FLOR-S, Hörmann BiSecur and StarLine are named only (ID "-"); CAME TWEE and
//! Doitrand show the button only; Security+ 1.0 and 2.0 show their fixed ID once both packets of a
//! press are heard (each packet alone: ID "-"). Fixed-code (DIP switch) remotes show
//! their code as the ID. Frames with no check of their own (most fixed codes) must match their
//! timing, pulse count and end gap exactly; Legrand and the string lights need a repeat.
//!
//! Security+ 1.0 and 2.0 send their fixed ID over two packets in separate bursts: each packet's
//! decode carries its fixed half (never shown), and the receiver joins the two halves of one press
//! ([`join`]); the rolling parts are dropped as soon as they are read. Linear Delta-3 (8 bits, 16
//! pulses) has no check: its row gates on exactly 16 pulses (below the front end's usual minimum)
//! and strict timing, and its decode is marked `unchecked`.
//!
//! shortcut: CAME 12-bit and Holtek HT12E frames look the same: a bit time near 320 µs is read as
//! CAME, any other as HT12E. CAME Airforce (18 bits) is taken by the Bosch decoder first.

use crate::decoders::{Decoded, Proto, Timing::*, crc8, p};
use crate::weather::ANY;
use serde_json::json;

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    p("wendox_w6726", ANY, None, Ppm(1955, 5865), Some(wendox)),
    p("magellan", ANY, None, Any, Some(magellan)),
    p("faac_slh", ANY, None, Pwm(255, 595), Some(faac_slh)),
    p("kinggates_stylo4k", ANY, None, Any, Some(kinggates)),
    p("superrollo", ANY, None, Pwm(450, 900), Some(superrollo)),
    p("phoenix_v2", ANY, None, Any, Some(phoenix_v2)),
    p("holtek", ANY, None, Any, Some(holtek)),
    p("power_smart", ANY, None, Any, Some(power_smart)),
    p("secplus_v2", ANY, None, Any, Some(secplus_v2)),
    p("hormann_hsm", ANY, Some((7200, 16_800)), Pwm(500, 1000), Some(hormann)),
    p("hormann_bisecur", ANY, None, Any, Some(bisecur)),
    p("marantec", ANY, None, Any, Some(marantec)),
    p("came_atomo", ANY, None, Any, Some(came_atomo)),
    p("came_twee", ANY, None, Any, Some(came_twee)),
    p("nice_flors", ANY, None, Pwm(500, 1000), Some(nice_flors)),
    p("starline", ANY, None, Any, Some(starline)),
    p("harbor_breeze_a25", ANY, None, Any, Some(harbor_breeze)),
    p("pilota_casa", ANY, None, Pwm(600, 1200), Some(pilota_casa)),
    p("honeywell_lights", ANY, None, Pwm(450, 1000), Some(honeywell_lights)),
    p("came", ANY, None, Any, Some(came)),
    p("holtek_ht12x", ANY, None, Any, Some(ht12x)),
    p("nice_flo", ANY, None, Any, Some(nice_flo)),
    p("gate_tx", ANY, None, Any, Some(gate_tx)),
    p("doitrand", ANY, None, Any, Some(doitrand)),
    p("chamberlain_code", ANY, None, Any, Some(chamberlain)),
    p("secplus_v1", ANY, None, Any, Some(secplus_v1)),
    p("linear", ANY, None, Pwm(500, 1500), Some(linear)),
    p("linear_delta3", &[(16, 16)], None, Pwm(500, 2000), Some(linear_delta3)),
    p("bett", ANY, None, Pwm(340, 2000), Some(bett)),
    p("clemsa", ANY, None, Pwm(385, 2695), Some(clemsa)),
    p("mastercode", ANY, None, Pwm(1072, 2145), Some(mastercode)),
    p("gangqi", ANY, None, Pwm(500, 1200), Some(gangqi)),
    p("marantec24", ANY, None, Pwm(800, 1600), Some(marantec24)),
    p("restaurant_pager", ANY, None, Pwm(204, 636), Some(pager)),
    p("smc5326", ANY, None, Pwm(300, 900), Some(smc5326)),
    p("legrand", ANY, None, Any, Some(legrand)),
    p("nero_sketch", ANY, None, Pwm(330, 660), Some(nero_sketch)),
    p("nero_radio", ANY, None, Pwm(200, 400), Some(nero_radio)),
];

// ---------------------------------------------------------------------------------------------
// Pulse helpers. A pattern is (first, second, tolerance of first, tolerance of second) in µs.

pub(crate) type Pat = (u32, u32, u32, u32);

pub(crate) fn near(d: u32, x: u32, tol: u32) -> bool {
    d.abs_diff(x) < tol
}

/// (short, long) = 0, (long, short) = 1.
pub(crate) const fn sl(s: u32, l: u32, ts: u32, tl: u32) -> [Pat; 2] {
    [(s, l, ts, tl), (l, s, tl, ts)]
}

/// (long, short) = 0, (short, long) = 1.
const fn ls(s: u32, l: u32, ts: u32, tl: u32) -> [Pat; 2] {
    [(l, s, tl, ts), (s, l, ts, tl)]
}

/// One symbol per (a, b) pair of the first `n` pairs of `q`: the index of the first pattern both
/// fit. With `open`, the last pair's `b` (the gap that ends the frame) is not checked.
fn syms(q: &[u32], n: usize, pats: &[Pat], open: bool) -> Option<Vec<usize>> {
    if n == 0 || q.len() < 2 * n {
        return None;
    }
    (0..n)
        .map(|k| {
            let (a, b) = (q[2 * k], q[2 * k + 1]);
            pats.iter()
                .position(|&(x, y, tx, ty)| near(a, x, tx) && ((open && k == n - 1) || near(b, y, ty)))
        })
        .collect()
}

fn val(s: &[usize]) -> u64 {
    s.iter().fold(0, |v, &b| v << 1 | b as u64)
}

pub(crate) fn bits(q: &[u32], n: usize, pats: &[Pat], open: bool) -> Option<u64> {
    syms(q, n, pats, open).map(|s| val(&s))
}

/// A start mark near `start` (nominal, tolerance), `n` (gap, mark) bits, then a gap of at least `end`.
fn gm(p: &[u32], start: (u32, u32), n: usize, pats: &[Pat], end: u32) -> Option<u64> {
    (near(*p.first()?, start.0, start.1) && *p.get(2 * n + 1)? >= end).then_some(())?;
    bits(&p[1..], n, pats, false)
}

/// `n` (mark, gap) bits whose last gap, at least `end`, ends the frame.
fn mg(p: &[u32], n: usize, pats: &[Pat], end: u32) -> Option<u64> {
    (*p.get(2 * n - 1)? >= end).then_some(())?;
    bits(p, n, pats, true)
}

/// `n` (mark, gap) bits, a stop mark, then a gap of at least `end`.
fn mg_stop(p: &[u32], n: usize, pats: &[Pat], end: u32) -> Option<u64> {
    (*p.get(2 * n)? < 1500 && p[2 * n + 1] >= end).then_some(())?;
    bits(p, n, pats, false)
}

/// The mean of the shorter level of each of the first `n` pairs of `q` is within ±25 % of `t`:
/// tells apart families that share a shape but not a bit time.
fn t_near(q: &[u32], n: usize, t: u32) -> bool {
    let m = q[..2 * n].as_chunks::<2>().0.iter().map(|c| c[0].min(c[1])).sum::<u32>() / n as u32;
    m.abs_diff(t) * 4 <= t
}

/// The low `n` bits of `v` in reverse order.
fn rev(v: u64, n: u32) -> u64 {
    (0..n).fold(0, |r, i| r << 1 | (v >> i & 1))
}

const MID1: u8 = 1;
const START0: u8 = 3;

/// Manchester bits the way the Flipper / Mayhem decoders read them (their state machine, ported as
/// is): from `p[from]` on, each level (even index = mark) near `s` or `l` is an event; `state` is
/// the start state (0 Start1, 1 Mid1, 2 Mid0, 3 Start0). Stops at the first other level and returns
/// the bits and that level's index.
fn manchester(p: &[u32], from: usize, s: u32, l: u32, ts: u32, tl: u32, mut state: u8) -> (Vec<bool>, usize) {
    const NEXT: [u8; 4] = [0b0000_0001, 0b1001_0001, 0b1001_1011, 0b1111_1011];
    let mut out = Vec::new();
    for (i, &d) in p.iter().enumerate().skip(from) {
        let ev = if near(d, s, ts) {
            0
        } else if near(d, l, tl) {
            4
        } else {
            return (out, i);
        } + if i % 2 == 0 { 2 } else { 0 };
        let new = NEXT[state as usize] >> ev & 3;
        if new == state {
            state = MID1;
            continue;
        }
        state = new;
        match new {
            1 => out.push(true),
            2 => out.push(false),
            _ => {}
        }
    }
    (out, p.len())
}

fn word(b: &[bool], inv: bool) -> u64 {
    b.iter().fold(0, |v, &x| v << 1 | (x ^ inv) as u64)
}

/// The even (mark) indices `i` where `p[i - 2k], p[i - 2k + 1]` fit `pre` for at least `min` pairs.
fn after_preamble(p: &[u32], pre: Pat, min: usize) -> impl Iterator<Item = usize> + '_ {
    (2 * min..p.len()).step_by(2).filter(move |&i| {
        (1..=min).all(|k| near(p[i - 2 * k], pre.0, pre.2) && near(p[i - 2 * k + 1], pre.1, pre.3))
    })
}

// ---------------------------------------------------------------------------------------------
// Fixed-code remotes: start mark, then (gap, mark) bits

/// CAME (TOP, TAM, TWIN), 433.92 MHz: a 320 µs start mark, then 12, 24 or 25 (Prastel) bits as
/// (gap, mark): (320, 640) = 0, (640, 320) = 1, then a ≥ 1.3 ms gap (≈ 18 ms between frames). The
/// code is fixed (DIP switches) and is the ID.
fn came(p: &[u32]) -> Option<Decoded> {
    [12, 24, 25].into_iter().find_map(|n| {
        let v = gm(p, (320, 150), n, &sl(320, 640, 150, 150), 1280)?;
        t_near(&p[1..], n, 320).then(|| {
            let d = Decoded::new("came", format!("{v:0w$X}", w = n.div_ceil(4)));
            if n == 25 { d.value("model", json!("Prastel")) } else { d }
        })
    })
}

/// Holtek HT12E (and other HT12x encoders): CAME's 12-bit shape at another bit time (the encoder's
/// resistor sets it): start mark, (gap, mark) bits, (T, 2T) = 0, (2T, T) = 1. Address 8 bits,
/// data 4 bits.
fn ht12x(p: &[u32]) -> Option<Decoded> {
    let v = gm(p, (320, 200), 12, &sl(320, 640, 200, 400), 3400)?;
    Some(Decoded::new("holtek_ht12x", format!("{:02X}", v >> 4 & 0xFF)).channel(v & 0xF))
}

/// Nice FLO, 433.92 MHz: as CAME at T = 700 µs, 12 or 24 bits; the fixed code is the ID.
fn nice_flo(p: &[u32]) -> Option<Decoded> {
    [12, 24].into_iter().find_map(|n| {
        let v = gm(p, (700, 200), n, &sl(700, 1400, 200, 200), 2800)?;
        t_near(&p[1..], n, 700).then(|| Decoded::new("nice_flo", format!("{v:0w$X}", w = n / 4)))
    })
}

/// Gate-TX: a 700 µs start mark, 24 (gap, mark) bits (350, 700) = 0, (700, 350) = 1, ≥ 3.6 ms gap.
fn gate_tx(p: &[u32]) -> Option<Decoded> {
    let r = rev(gm(p, (700, 300), 24, &sl(350, 700, 100, 300), 3600)?, 24);
    let serial = (r & 0xFF) << 12 | (r >> 8 & 0xFF) << 4 | (r >> 20 & 0xF);
    Some(Decoded::new("gate_tx", format!("{serial:05X}")).channel(r >> 16 & 0xF))
}

/// Doitrand: an 800 µs start mark, 37 (gap, mark) bits (400, 1100) = 0, (1100, 400) = 1. Only the
/// button is shown: the rest is a counter.
fn doitrand(p: &[u32]) -> Option<Decoded> {
    let v = gm(p, (800, 450), 37, &sl(400, 1100, 150, 450), 4150)?;
    Some(Decoded::new("doitrand", "-".into()).channel(v >> 18 & 3))
}

/// Holtek 40-bit: a 430 µs start mark, 40 (gap, mark) bits (430, 870) = 0, (870, 430) = 1, header
/// nibble 5. Serial 20 bits (sent LSB first); the button is the first data nibble that is not 0xA,
/// shown as its position and value.
fn holtek(p: &[u32]) -> Option<Decoded> {
    let v = gm(p, (430, 100), 40, &sl(430, 870, 100, 200), 4400)?;
    if v >> 36 != 5 {
        return None;
    }
    let serial = rev(v >> 16 & 0xF_FFFF, 20);
    let btn = (0..4).find(|k| v >> (4 * k) & 0xF != 0xA).map_or(0, |k| (k + 1) << 4 | (v >> (4 * k) & 0xF));
    Some(Decoded::new("holtek", format!("{serial:05X}")).channel(format!("{btn:02X}")))
}

/// Phoenix V2 (rolling): a 2.56 ms start mark, 52 (gap, mark) bits (853, 427) = 0, (427, 853) = 1,
/// sent LSB first: serial 32, button 4, then the encrypted counter (not shown).
fn phoenix_v2(p: &[u32]) -> Option<Decoded> {
    let r = rev(gm(p, (2562, 400), 52, &ls(427, 853, 100, 300), 4370)?, 56);
    Some(Decoded::new("phoenix_v2", format!("{:08X}", r & 0xFFFF_FFFF)).channel(r >> 32 & 0xF))
}

/// Novy cooker hoods (840029/39/49), 433.92 MHz: a 360 µs start mark, a 10-bit channel code and a
/// 2- or 8-bit key as (gap, mark) bits (720, 360) = 0, (360, 720) = 1, a 10 ms gap. Routed from
/// `decoders::PROTOCOLS`, ahead of the Bosch decoder, whose 18-bit frames have the same shape.
pub(crate) fn novy(p: &[u32]) -> Option<Decoded> {
    const CHANNELS: [u64; 10] = [0x2AA, 0x1AA, 0x3AA, 0x06A, 0x26A, 0x16A, 0x36A, 0x0EA, 0x2EA, 0x1EA];
    const KEYS: [(u64, &str); 7] = [
        (0x2C, "POWER"),
        (0x2E, "LIGHT"),
        (0x31, "LIGHT-"),
        (0x34, "LIGHT+"),
        (0x29, "AMBIENT-"),
        (0x32, "AMBIENT+"),
        (0x37, "-+"),
    ];
    [12, 18].into_iter().find_map(|n| {
        let v = gm(p, (360, 150), n, &ls(360, 720, 150, 150), 2000)?;
        let ch = CHANNELS.iter().position(|&c| c == v >> (n - 10))? + 1;
        let key = v & ((1 << (n - 10)) - 1);
        let name = if n == 12 {
            ["", "-", "+", "AMBIENT"][key as usize]
        } else {
            KEYS.iter().find(|k| k.0 == key)?.1
        };
        (!name.is_empty()).then(|| Decoded::new("novy_hood", ch.to_string()).cmd(name))
    })
}

/// Harbor Breeze A25 ceiling fans, 315 MHz: mark, gap, mark (493, 952, 493 µs), then 23 (gap, mark)
/// bits (952, 493) = 0, (493, 952) = 1: address 13, fixed 00, command 6, fixed 10; ≈ 11 ms gap.
fn harbor_breeze(p: &[u32]) -> Option<Decoded> {
    const NAMES: [(u64, &str); 16] = [
        (0b111010, "BLOW"),
        (0b000110, "BREEZE"),
        (0b011110, "FAN 1"),
        (0b101110, "FAN 2"),
        (0b001110, "FAN 3"),
        (0b110110, "FAN 4"),
        (0b010110, "FAN 5"),
        (0b100110, "FAN 6"),
        (0b000011, "HOME"),
        (0b011010, "LIGHT"),
        (0b111110, "POWER"),
        (0b111000, "SUCK"),
        (0b001000, "TIMER"),
        (0b011011, "TIMER 2H"),
        (0b101011, "TIMER 4H"),
        (0b001011, "TIMER 8H"),
    ];
    if p.len() < 50 || !near(p[1], 952, 250) || !near(p[2], 493, 150) {
        return None;
    }
    let v = gm(&p[2..], (493, 150), 23, &ls(493, 952, 150, 250), 5000)?;
    if !near(p[0], 493, 150) || v >> 8 & 3 != 0 || v & 3 != 0b10 {
        return None;
    }
    let cmd = v >> 2 & 0x3F;
    let name = NAMES.iter().find(|x| x.0 == cmd).map_or(format!("{cmd:02X}"), |x| x.1.into());
    Some(Decoded::new("harbor_breeze_a25", format!("{:04X}", v >> 10)).cmd(name))
}

/// Chamberlain 7/8/9-bit DIP codes, 300–390 MHz: 1 ms slots; a start mark, then symbols as (gap,
/// mark): (3, 1) ms = stop, (2, 2) = 1, (1, 3) = 0, ≥ 5 ms gap. 11 symbols are a 7-bit code
/// (stops at 0, 7, 8, 10) or a 9-bit one (stops at 0 and 10); 10 symbols an 8-bit one (stops at
/// 0, 6 and 9, its sixth DIP unused and read as 0).
fn chamberlain(p: &[u32]) -> Option<Decoded> {
    const PATS: [Pat; 3] = [(3000, 1000, 200, 200), (2000, 2000, 200, 200), (1000, 3000, 200, 200)];
    let (n, s) = [10, 9].into_iter().find_map(|n| {
        let s = syms(&p[1..], n, &PATS, false)?;
        (near(p[0], 1000, 200) && *p.get(2 * n + 1)? > 5000).then_some((n + 1, s))
    })?;
    let s: Vec<usize> = std::iter::once(0).chain(s).collect();
    let stops = |at: &[usize]| (0..n).all(|i| (s[i] == 0) == at.contains(&i));
    let data: Vec<usize> = match n {
        11 if stops(&[0, 7, 8, 10]) => s[1..7].iter().chain(&s[9..10]).copied().collect(),
        11 if stops(&[0, 10]) => s[1..10].to_vec(),
        10 if stops(&[0, 6, 9]) => s[1..6].iter().chain(&[2]).chain(&s[7..9]).copied().collect(),
        _ => return None,
    };
    let v = data.iter().fold(0u32, |v, &x| v << 1 | (x == 1) as u32);
    let w = data.len();
    Some(Decoded::new("chamberlain_code", format!("{v:0w$b}")).value("model", json!(format!("{w}-bit"))))
}

/// Chamberlain Security+ 1.0 (rolling), 315/390 MHz: two packets of 21 trits in 2 ms slots, each
/// its own burst. Start mark 0.5 ms (packet 1) or 1.5 ms (packet 2), then trits as (gap, mark):
/// (1.5, 0.5) ms = 0, (1, 1) = 1, (0.5, 1.5) = 2. Each packet interleaves rolling and fixed trits;
/// the fixed ID spans both packets: this packet's 10 fixed trits go to [`join`], and packet 2's
/// button (its last fixed trit) is shown.
fn secplus_v1(p: &[u32]) -> Option<Decoded> {
    const PATS: [Pat; 3] = [(1500, 500, 300, 100), (1000, 1000, 200, 200), (500, 1500, 100, 300)];
    let second = if near(p[0], 500, 100) {
        false
    } else if near(p[0], 1500, 100) {
        true
    } else {
        return None;
    };
    let t = syms(&p[1..], 20, &PATS, false)?;
    if *p.get(41)? < 5000 {
        return None;
    }
    let mut d = Decoded::new("secplus_v1", "-".into()).value("packet", json!(1 + second as u8));
    let (mut acc, mut fixed, mut half) = (0usize, 0, 0u64);
    for c in t.as_chunks::<2>().0 {
        acc += c[0];
        fixed = (c[1] + 3 * 20 - acc) % 3;
        acc += fixed;
        half = half * 3 + fixed as u64;
    }
    d.half = Some((second as u8, half));
    Some(if second { d.channel(fixed) } else { d })
}

/// The fixed ID of a two-packet code from its halves (packet 0's, packet 1's). Security+ 1.0: 20
/// trits; trit 2 (from the end) = 0 marks a keypad, whose ID is trits 3–9 (the PIN in packet 0 is
/// never read); a remote's ID is the code / 27 and its button the last trit. Security+ 2.0: the
/// two 20-bit halves as one 40-bit ID.
pub(crate) fn join(protocol: &'static str, first: u64, second: u64) -> Option<Decoded> {
    match protocol {
        "secplus_v1" if (second / 9).is_multiple_of(3) => {
            Some(Decoded::new(protocol, (second / 27 % 2187).to_string()).value("keypad", json!(true)))
        }
        "secplus_v1" => {
            let fixed = first * 59_049 + second;
            Some(Decoded::new(protocol, (fixed / 27).to_string()).cmd(["middle", "left", "right"][(fixed % 3) as usize]))
        }
        "secplus_v2" => Some(Decoded::new(protocol, format!("{:010X}", first << 20 | second))),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Fixed-code and rolling remotes with (mark, gap) bits

/// Linear (MegaCode's older 10-DIP sibling), 300/310 MHz: 10 (mark, gap) bits (500, 1500) µs = 0,
/// (1500, 500) = 1; the last gap (≈ 21 ms) ends the frame. The DIP code is the ID.
fn linear(p: &[u32]) -> Option<Decoded> {
    let v = mg(p, 10, &sl(500, 1500, 150, 150), 2500)?;
    Some(Decoded::new("linear", format!("{v:03X}")))
}

/// Linear Delta-3, 318 MHz: after a ≈ 35 ms pause, 8 (mark, gap) bits (500, 3500) µs = 1, (2000,
/// 2000) = 0, the last gap ≥ 5 ms. The DIP code is the ID; no check, so strict timing only.
fn linear_delta3(p: &[u32]) -> Option<Decoded> {
    let v = mg(p, 8, &[(2000, 2000, 150, 150), (500, 3500, 150, 150)], 5000)?;
    Some(Decoded::new("linear_delta3", format!("{v:02X}")).value("unchecked", json!(true)))
}

/// BETT: 18 bits in the mark width (340 µs = 0, 2 ms = 1), gaps either, ≈ 15 ms between frames.
fn bett(p: &[u32]) -> Option<Decoded> {
    if *p.get(35)? < 5000 {
        return None;
    }
    let mut v = 0u32;
    for k in 0..18 {
        let (m, g) = (p[2 * k], p[2 * k + 1]);
        let one = if near(m, 2000, 450) {
            true
        } else if near(m, 340, 150) {
            false
        } else {
            return None;
        };
        if k < 17 && !near(g, 340, 150) && !near(g, 2000, 450) {
            return None;
        }
        v = v << 1 | one as u32;
    }
    Some(Decoded::new("bett", format!("{v:05X}")))
}

/// Clemsa: 18 (mark, gap) bits (385, 2695) µs = 0, (2695, 385) = 1, ≈ 20 ms between frames.
/// Serial 16, button 2.
fn clemsa(p: &[u32]) -> Option<Decoded> {
    let v = mg(p, 18, &sl(385, 2695, 150, 450), 5000)?;
    Some(Decoded::new("clemsa", format!("{:04X}", v >> 2 & 0xFFFF)).channel(v & 3))
}

/// Mastercode: 36 (mark, gap) bits (1072, 2145) µs = 0, (2145, 1072) = 1, ≈ 16 ms between frames.
/// Serial 16 bits at bit 4, button 2 bits at bit 2.
fn mastercode(p: &[u32]) -> Option<Decoded> {
    let v = mg(p, 36, &sl(1072, 2145, 150, 1200), 5000)?;
    Some(Decoded::new("mastercode", format!("{:04X}", v >> 4 & 0xFFFF)).channel(v >> 2 & 3))
}

/// GangQi: 34 (mark, gap) bits (500, 1200) µs = 0, (1200, 500) = 1, the last gap ≈ 2 ms. The low
/// 32 bits are the serial; the top 2 count and are not shown.
fn gangqi(p: &[u32]) -> Option<Decoded> {
    let v = mg(p, 34, &sl(500, 1200, 200, 200), 1800)?;
    Some(Decoded::new("gangqi", format!("{:08X}", v & 0xFFFF_FFFF)))
}

/// Marantec24: 24 (mark, gap) bits (1600, 2400) µs = 0, (800, 3200) = 1, ≈ 14 ms between frames.
/// Serial 20, button 4.
fn marantec24(p: &[u32]) -> Option<Decoded> {
    let v = mg(p, 24, &[(1600, 2400, 200, 200), (800, 3200, 200, 200)], 5000)?;
    Some(Decoded::new("marantec24", format!("{:05X}", v >> 4)).channel(v & 0xF))
}

/// Restaurant / coaster pagers (EV1527 variant), 433.92 MHz: 25 (mark, gap) bits (204, 636) µs = 0,
/// (636, 204) = 1, a stop mark and a gap. Restaurant (system) ID 16, pager 4, function 4
/// (0xD buzz, 0xF sync), stop bit. Received only.
fn pager(p: &[u32]) -> Option<Decoded> {
    let v = mg_stop(p, 25, &sl(204, 636, 100, 300), 1272)?;
    if v >> 1 == 0xFF_FFFF || !t_near(p, 25, 204) {
        return None;
    }
    let cmd = match v >> 1 & 0xF {
        0xD => "buzz".into(),
        0xF => "sync".into(),
        f => format!("{f:X}"),
    };
    Some(Decoded::new("restaurant_pager", format!("{:04X}", v >> 9 & 0xFFFF)).channel(v >> 5 & 0xF).cmd(cmd))
}

/// SMC5326: 25 (mark, gap) bits (300, 900) µs = 0, (900, 300) = 1, a stop mark and a gap; the fixed
/// code is the ID.
fn smc5326(p: &[u32]) -> Option<Decoded> {
    let v = mg_stop(p, 25, &sl(300, 900, 200, 600), 1800)?;
    t_near(p, 25, 300).then(|| Decoded::new("smc5326", format!("{v:07X}")))
}

/// Pilota Casa sockets: 32 (mark, gap) bits (1200, 600) µs = 0, (600, 1200) = 1, then a 600 µs mark
/// and a 6.6 ms pause. Type 01 (remote), command 6 (group, channel, on/off from a table), ID 16,
/// then 8 one bits.
fn pilota_casa(p: &[u32]) -> Option<Decoded> {
    const CMDS: [(u64, u8, u8, bool); 26] = [
        (0b110001, 1, 1, true),
        (0b111110, 1, 1, false),
        (0b011001, 1, 2, true),
        (0b010001, 1, 2, false),
        (0b101001, 1, 3, true),
        (0b100001, 1, 3, false),
        (0b111010, 2, 1, true),
        (0b110010, 2, 1, false),
        (0b010110, 2, 2, true),
        (0b011010, 2, 2, false),
        (0b100110, 2, 3, true),
        (0b101010, 2, 3, false),
        (0b110111, 3, 1, true),
        (0b111011, 3, 1, false),
        (0b011111, 3, 2, true),
        (0b010111, 3, 2, false),
        (0b101111, 3, 3, true),
        (0b100111, 3, 3, false),
        (0b111101, 4, 1, true),
        (0b110101, 4, 1, false),
        (0b010011, 4, 2, true),
        (0b011101, 4, 2, false),
        (0b100011, 4, 3, true),
        (0b101101, 4, 3, false),
        (0b101100, 0, 0, true),
        (0b011100, 0, 0, false),
    ];
    let v = mg_stop(p, 32, &ls(600, 1200, 200, 250), 5000)?;
    if v >> 30 != 0b01 || v & 0xFF != 0xFF {
        return None;
    }
    let &(_, g, c, on) = CMDS.iter().find(|x| x.0 == v >> 24 & 0x3F)?;
    let d = Decoded::new("pilota_casa", format!("{:04X}", v >> 8 & 0xFFFF));
    Some(if g == 0 {
        d.cmd(if on { "ALLON" } else { "ALLOFF" })
    } else {
        d.channel(format!("{g}-{c}")).cmd(if on { "ON" } else { "OFF" })
    })
}

/// FAAC SLH (rolling), 433.92/868 MHz: a 1190 µs mark and gap, then 64 (mark, gap) bits (255, 595)
/// µs = 0, (595, 255) = 1, MSB first: fixed part 32 (serial 28, button 4), then the encrypted
/// hopping code (not read). Frames follow back to back. Programming frames carry a seed and are
/// not decoded.
fn faac_slh(p: &[u32]) -> Option<Decoded> {
    if p.len() < 130 || !near(p[0], 1190, 300) || !near(p[1], 1190, 300) || p.get(130).is_some_and(|&m| m < 865) {
        return None;
    }
    let v = bits(&p[2..], 64, &sl(255, 595, 100, 100), p.len() == 130)?;
    let fix = v >> 32;
    let b = v.to_le_bytes();
    if fix == 0 || (b[7] == 0x52 && b[6] == 0x0F && b[0] == 0) {
        return None;
    }
    Some(Decoded::new("faac_slh", format!("{:07X}", fix >> 4)).channel(fix & 0xF))
}

/// Hörmann HSM ("blue button" fixed codes), 868.3/433.92 MHz: a 12 ms mark, a 500 µs gap, 44
/// (mark, gap) bits (500, 1000) = 0, (1000, 500) = 1; the next frame's mark follows. Bits 43–36
/// are 1 and the last two 11. ID = the bits above the button nibble (bits 11–8).
fn hormann(p: &[u32]) -> Option<Decoded> {
    const PATTERN: u64 = 0xFF0_0000_0003;
    if p.len() < 90 || !near(p[1], 500, 200) || p.get(90).is_some_and(|&m| m < 2500) {
        return None;
    }
    let v = bits(&p[2..], 44, &sl(500, 1000, 200, 200), p.len() == 90)?;
    (v & PATTERN == PATTERN).then(|| Decoded::new("hormann_hsm", format!("{:08X}", v >> 12)).channel(v >> 8 & 0xF))
}

/// Superrollo (KeeLoq-type, rolling): ≥ 4 preamble pairs (450, 900) µs, a 4.5 ms mark and gap, then
/// 64–67 (mark, gap) bits (900, 450) = 0, (450, 900) = 1, a last mark and a ≥ 5.4 ms gap. LSB first:
/// hopping code 32 (not read), serial 28, button 4.
fn superrollo(p: &[u32]) -> Option<Decoded> {
    let pats = ls(450, 900, 200, 200);
    after_preamble(p, (450, 900, 200, 200), 4).find_map(|i| {
        (near(p[i], 4500, 2000) && near(*p.get(i + 1)?, 4500, 2000)).then_some(())?;
        let q = &p[i + 2..];
        let n = (64..=67).find(|&n| q.len() > 2 * n + 1 && q[2 * n + 1] >= 5400)?;
        let r = rev(bits(q, 64, &pats, false)?, 64);
        syms(&q[128..], n - 64, &pats, false).or((n == 64).then(Vec::new))?;
        Some(Decoded::new("superrollo", format!("{:07X}", r >> 32 & 0xFFF_FFFF)).channel(r >> 60))
    })
}

/// Kinggates Stylo 4K (rolling): ≥ 3 preamble pairs (400, 400) µs ending in a 2.2 ms gap, an 800 µs
/// start mark, then 89 (gap, mark) bits (1100, 400) = 0, (400, 1100) = 1 and a ≥ 3.3 ms gap. The
/// first 53 bits are the fixed part (sent LSB first: serial and button); the rest is the
/// encrypted hopping code, not read.
fn kinggates(p: &[u32]) -> Option<Decoded> {
    (5..p.len().saturating_sub(180)).step_by(2).find_map(|i| {
        let ok = p[i - 5..i].iter().all(|&x| near(x, 400, 140)) && near(p[i], 2200, 280) && near(p[i + 1], 800, 280);
        (ok && p[i + 180] >= 3300).then_some(())?;
        let s = syms(&p[i + 2..], 89, &ls(400, 1100, 140, 280), false)?;
        let fix = rev(val(&s[..53]), 53);
        let serial = (fix >> 5 & 0xFFFF_0000) | (fix & 0xFFFF);
        Some(Decoded::new("kinggates_stylo4k", format!("{serial:08X}")).channel(fix >> 17 & 0xF))
    })
}

/// Nice FLOR-S and Nice One (rolling, encrypted): a 1.5 ms mark and gap, 52 (FLOR-S) or 72 (Nice
/// One) (mark, gap) bits (500, 1000) = 0, (1000, 500) = 1, and a 1.5 ms stop mark. Named only.
fn nice_flors(p: &[u32]) -> Option<Decoded> {
    if p.len() < 108 || !near(p[0], 1500, 900) || !near(p[1], 1500, 900) {
        return None;
    }
    let n = [52, 72].into_iter().find(|&n| p.get(2 + 2 * n).is_some_and(|&m| near(m, 1500, 300)))?;
    syms(&p[2..], n, &sl(500, 1000, 300, 300), false)?;
    Some(Decoded::new("nice_flors", "-".into()).value("model", json!(if n == 52 { "FLOR-S" } else { "Nice One" })))
}

/// StarLine car alarms (rolling, encrypted): ≥ 5 pairs (1000, 1000) µs, then 64–66 (mark, gap)
/// bits (250, 250) = 0, (500, 500) = 1, then the next preamble mark. Named only.
fn starline(p: &[u32]) -> Option<Decoded> {
    let pats = [(250, 250, 120, 120), (500, 500, 120, 120)];
    after_preamble(p, (1000, 1000, 240, 240), 5).find_map(|i| {
        (64..=66).find(|&n| {
            let open = p.len() == i + 2 * n;
            (open || p.get(i + 2 * n).is_some_and(|&m| m >= 620)) && syms(&p[i..], n, &pats, open).is_some()
        })?;
        Some(Decoded::new("starline", "-".into()))
    })
}

/// Hörmann BiSecur (encrypted): short 208 µs levels, a 1.66 ms mark, three 416 µs levels, a mark,
/// then 176 Manchester bits at 208 µs. Named only.
fn bisecur(p: &[u32]) -> Option<Decoded> {
    (8..p.len().saturating_sub(180)).step_by(2).find_map(|i| {
        let ok = p[i - 8..i].iter().all(|&x| near(x, 208, 104))
            && near(p[i], 1664, 104)
            && p[i + 1..i + 5].iter().all(|&x| near(x, 416, 104))
            && p[i + 5..i + 180].iter().all(|&x| near(x, 208, 104) || near(x, 416, 104));
        ok.then(|| Decoded::new("hormann_bisecur", "-".into()))
    })
}

/// Magellan alarm sensors (433.92 MHz): ≥ 10 pairs of 200 µs levels, a (200, 400) pair, a (1200,
/// 400) start, 32 (mark, gap) bits (400, 200) = 0, (200, 400) = 1, a stop mark and a ≥ 1.2 ms gap.
/// The last byte is CRC-8 (0x31) of the first three; those hold serial 16 and event 8 (LSB first).
fn magellan(p: &[u32]) -> Option<Decoded> {
    after_preamble(p, (200, 200, 100, 100), 10).find_map(|i| {
        (near(p[i], 200, 100) && near(*p.get(i + 1)?, 400, 200)).then_some(())?;
        (near(*p.get(i + 2)?, 1200, 300) && near(*p.get(i + 3)?, 400, 200)).then_some(())?;
        let q = &p[i + 4..];
        (*q.get(65)? >= 1200).then_some(())?;
        let v = bits(q, 32, &ls(200, 400, 100, 100), false)?;
        let b = (v as u32).to_be_bytes();
        (crc8(&b[..3], 0x31) == b[3]).then(|| {
            let r = rev(v >> 8, 24);
            Decoded::new("magellan", format!("{:04X}", r & 0xFFFF)).cmd(format!("{:02X}", r >> 16))
        })
    })
}

/// Nero Sketch: > 40 pairs of 330 µs levels, a (1320, 330) sync, 40 (mark, gap) bits (330, 660) =
/// 0, (660, 330) = 1, then a ≥ 960 µs mark or the end. The fixed code is the ID.
fn nero_sketch(p: &[u32]) -> Option<Decoded> {
    after_preamble(p, (330, 330, 150, 150), 41).find_map(|i| {
        (near(p[i], 1320, 150) && near(*p.get(i + 1)?, 330, 150)).then_some(())?;
        let open = p.len() == i + 82;
        (open || p.get(i + 82).is_some_and(|&m| m >= 960)).then_some(())?;
        let v = bits(&p[i + 2..], 40, &sl(330, 660, 150, 150), open)?;
        Some(Decoded::new("nero_sketch", format!("{v:010X}")))
    })
}

/// Nero Radio: > 40 pairs of 200 µs levels, an (800, 200) sync, 56 or 57 (mark, gap) bits (200,
/// 400) = 0, (400, 200) = 1; the last gap (≥ 1.25 ms) ends the frame. The fixed code is the ID.
fn nero_radio(p: &[u32]) -> Option<Decoded> {
    after_preamble(p, (200, 200, 80, 80), 41).find_map(|i| {
        (near(p[i], 800, 80) && near(*p.get(i + 1)?, 200, 80)).then_some(())?;
        [56, 57].into_iter().find_map(|n| {
            let v = mg(&p[i + 2..], n, &sl(200, 400, 80, 80), 1250)?;
            Some(Decoded::new("nero_radio", format!("{v:015X}")))
        })
    })
}

/// Legrand doorbells: an 18-bit code, the first bit in the first mark (375 µs = 0, 1125 = 1), the
/// rest as (gap, mark) (1125, 375) = 0, (375, 1125) = 1; ≈ 6 ms between frames. No check: two equal
/// frames in the burst are needed.
fn legrand(p: &[u32]) -> Option<Decoded> {
    let mut codes = Vec::new();
    let mut at = 0;
    while at + 36 <= p.len() {
        let first = if near(p[at], 375, 150) {
            0
        } else if near(p[at], 1125, 450) {
            1
        } else {
            at += 2;
            continue;
        };
        match bits(&p[at + 1..], 17, &ls(375, 1125, 150, 450), false) {
            Some(v) if p[at + 35] >= 4000 => {
                codes.push(first << 17 | v);
                at += 36;
            }
            _ => at += 2,
        }
    }
    let v = codes.iter().find(|&&c| codes.iter().filter(|&&x| x == c).count() >= 2)?;
    Some(Decoded::new("legrand", format!("{v:05X}")))
}

/// Honeywell string lights, 433.92 MHz: a 2 ms sync mark, then 16 bits in the mark width (450 µs
/// = 0, 1000 = 1) with 550 µs gaps, MSB first: address 8, command 8 (0x08 on, 0x01 off). Frames
/// follow back to back; two equal ones are needed.
fn honeywell_lights(p: &[u32]) -> Option<Decoded> {
    let pats = [(450, 550, 200, 200), (1000, 550, 250, 200)];
    let codes: Vec<u64> = (0..p.len().saturating_sub(33))
        .step_by(2)
        .filter(|&i| near(p[i], 2000, 400) && near(p[i + 1], 550, 200))
        .filter_map(|i| bits(&p[i + 2..], 16, &pats, true))
        .collect();
    let v = codes.iter().find(|&&c| codes.iter().filter(|&&x| x == c).count() >= 2)?;
    let cmd = match v & 0xFF {
        0x08 => "ON".into(),
        0x01 => "OFF".into(),
        c => format!("{c:02X}"),
    };
    Some(Decoded::new("honeywell_lights", format!("{:02X}", v >> 8)).cmd(cmd))
}

// ---------------------------------------------------------------------------------------------
// Manchester frames

/// CAME TWEE (433.92 MHz): ≈ 51 ms gap, then 54 Manchester bits at 500 µs (inverted). The low 32
/// bits are XORed with one of 15 masks picked by the low nibble (the parcel number); only the button
/// is shown, the rest holds a counter.
fn came_twee(p: &[u32]) -> Option<Decoded> {
    const MAGIC: [u32; 15] = [
        0x0E0E0E00, 0x1D1D1D11, 0x2C2C2C22, 0x3B3B3B33, 0x4A4A4A44, 0x59595955, 0x68686866, 0x77777777,
        0x86868688, 0x95959599, 0xA4A4A4AA, 0xB3B3B3BB, 0xC2C2C2CC, 0xD1D1D1DD, 0xE0E0E0EE,
    ];
    let (e, i) = manchester(p, 0, 500, 1000, 250, 250, START0);
    if e.len() != 54 || i % 2 == 0 || p.get(i).is_none_or(|&g| g < 2250) {
        return None;
    }
    let v = word(&e, true);
    let x = v as u32 ^ MAGIC.get((v & 0xF) as usize)?;
    Some(Decoded::new("came_twee", "-".into()).channel((x / 4) >> 4 & 0xF))
}

/// CAME Atomo (rolling), 433.92/868 MHz: ≈ 72 ms gap, then 61 Manchester bits at 600 µs (inverted)
/// after an implied 0. Inverted, shifted and descrambled (a fixed keyless scramble): counter 16 (not
/// shown), serial 32, button in the high nibble of the last byte.
fn came_atomo(p: &[u32]) -> Option<Decoded> {
    let (e, i) = manchester(p, 0, 600, 1200, 250, 250, MID1);
    if e.len() != 61 || i % 2 == 0 || p.get(i).is_none_or(|&g| g < 2650) {
        return None;
    }
    let mut b = ((!word(&e, true)) << 4).to_be_bytes();
    atomo_descramble(&mut b);
    let d = Decoded::new("came_atomo", format!("{:08X}", u32::from_be_bytes([b[3], b[4], b[5], b[6]])));
    Some(match b[7] >> 4 {
        x @ (0 | 2 | 4 | 6) => d.channel(x / 2 + 1),
        _ => d,
    })
}

fn atomo_descramble(b: &mut [u8; 8]) {
    b[0] = (b[0] ^ 5) & 0x7F;
    let mut t = b[0].wrapping_neg() & 0x7F;
    for k in 8..59 {
        t = t << 1 | ((t & 0x18 != 0 && (t / 8) & 3 != 3) as u8);
        if t & 0x80 != 0 {
            b[k / 8] ^= 0x80 >> (k & 7);
        }
    }
}

/// Marantec (fixed code), 868.35/433.92 MHz: a 10 ms gap, then 49 Manchester bits at 1 ms, the first
/// (always 1) hidden in the gap. Button = bits 19–16, serial = bits 43–20 and 15–8.
fn marantec(p: &[u32]) -> Option<Decoded> {
    let (e, i) = manchester(p, 0, 1000, 2000, 200, 200, MID1);
    if e.len() != 48 || i % 2 == 0 || p.get(i).is_none_or(|&g| g < 4200) {
        return None;
    }
    let v = 1 << 48 | word(&e, false);
    let serial = (v >> 12 & 0xFFFF_FF00) | (v >> 8 & 0xFF);
    Some(Decoded::new("marantec", format!("{serial:08X}")).channel(v >> 16 & 0xF))
}

/// Chamberlain Security+ 2.0 (rolling), 315/390 MHz: a ≈ 65 ms gap, 62 Manchester bits at 250 µs:
/// 16 zero bits, header 0x3C, packet number 0 or 1, then a 40-bit half: an order and an invert
/// nibble and three interleaved 10-bit words, two fixed and one rolling. The ID spans both packets
/// (separate bursts): each packet's 20 fixed bits go to [`join`].
fn secplus_v2(p: &[u32]) -> Option<Decoded> {
    let (e, i) = manchester(p, 0, 250, 500, 110, 110, START0);
    if e.len() != 62 || i % 2 == 0 || p.get(i).is_none_or(|&g| g < 1110) {
        return None;
    }
    let v = word(&e, false);
    (v & 0xFFFF_3C00_0000_0000 == 0x3C00_0000_0000 && v >> 40 & 3 < 2).then(|| {
        let mut d = Decoded::new("secplus_v2", "-".into()).value("packet", json!((v >> 40 & 3) + 1));
        // The rolling trits are only checked there, never kept.
        d.half = crate::alarms::cwpirc_half(&v.to_be_bytes()[3..]).map(|f| ((v >> 40 & 1) as u8, f as u64));
        d
    })
}

/// Power Smart (rolling), 433.92 MHz: continuous Manchester at 225 µs (inverted); a 64-bit window
/// with 0xFD and 0xAA at bytes 7 and 3, bytes 6–5 = !bytes 2–1 and byte 4 = !byte 0 − 1. Button
/// from bits 55 and 40, serial from bits 54–41 and 39–32; bits 54–49 are a counter, not shown.
fn power_smart(p: &[u32]) -> Option<Decoded> {
    let mut at = 0;
    while at < p.len() {
        let (e, i) = manchester(p, at, 225, 450, 100, 200, MID1);
        let mut v = 0u64;
        for &b in &e {
            v = v << 1 | !b as u64;
            let ok = v & 0xFF00_0000_FF00_0000 == 0xFD00_0000_AA00_0000
                && v >> 40 & 0xFFFF == !v >> 8 & 0xFFFF
                && (v >> 32) as u8 == (!v as u8).wrapping_sub(1);
            if ok {
                let serial = (v >> 33 & 0x3F_FF00) | (v >> 32 & 0xFF);
                return Some(Decoded::new("power_smart", format!("{serial:06X}")).channel((v >> 54 & 2) | (v >> 40 & 1)));
            }
        }
        at = i + 1;
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Weather

/// Wendox W6726 thermometer: 5–11 preamble pairs (1955, 5865) µs, then 29 (mark, gap) bits (1955,
/// 5865) = 0, (5865, 1955) = 1, the first always 1; a > 7.8 ms gap ends it. Low nibble = CRC-4
/// (poly 0x9, init 0xD) of the bytes at bits 28, 20, 12, 4. ID bits 31–24, temperature bits 22–14
/// (bit 23 set: positive) in 0.1 °C with a 1.2 °C offset, battery low bit 6.
fn wendox(p: &[u32]) -> Option<Decoded> {
    let pats = sl(1955, 5865, 300, 900);
    let pre = |i: usize| near(p[i], 1955, 300) && near(p[i + 1], 5865, 600);
    (0..p.len().saturating_sub(58)).step_by(2).find_map(|j| {
        if j > 0 && pre(j - 2) {
            return None;
        }
        let n = (0..).take_while(|&k| j + 2 * k + 1 < p.len() && pre(j + 2 * k)).count();
        let i = j + 2 * n;
        (5..12).contains(&n).then_some(())?;
        let v = mg(&p[i..], 29, &pats, 7821)?;
        let b = [(v >> 28) as u8, (v >> 20) as u8, (v >> 12) as u8, (v >> 4) as u8];
        (v >> 28 == 1 && crc4(&b, 0x9, 0xD) == (v & 0xF) as u8).then(|| {
            let raw = (v >> 14 & 0x1FF) as f64;
            let t = if v >> 23 & 1 == 1 { (raw + 12.0) / 10.0 } else { ((!(v >> 14) & 0x1FF) as f64 + 1.0 - 12.0) / -10.0 };
            crate::weather::out("wendox_w6726", format!("{:02X}", v >> 24 & 0xFF), Some(t.clamp(-50.0, 70.0)), None, Some(v >> 6 & 1 == 1))
        })
    })
}

fn crc4(data: &[u8], poly: u8, init: u8) -> u8 {
    let mut r = init << 4;
    for &b in data {
        r ^= b;
        for _ in 0..8 {
            r = if r & 0x80 != 0 { r << 1 ^ poly << 4 } else { r << 1 };
        }
    }
    r >> 4 & 0xF
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::decoders::{route, synth::bits_of};

    /// A Security+ 1.0 packet (start mark 500 µs: packet 1, 1500: packet 2) carrying these rolling
    /// and fixed trits, interleaved, each fixed one offset by the sum so far; a 60 ms gap after.
    pub(crate) fn secplus_v1_frame(start: u32, rolling: [usize; 10], fixed: [usize; 10]) -> Vec<u32> {
        let mut p = vec![start];
        let mut acc = 0;
        for k in 0..10 {
            acc += rolling[k];
            for t in [rolling[k], (fixed[k] + acc) % 3] {
                p.extend([[1500, 500], [1000, 1000], [500, 1500]][t]);
            }
            acc += fixed[k];
        }
        p.push(60_000);
        p
    }

    #[test]
    fn security_plus_fixed_ids_from_both_packets() {
        let r = [2, 1, 0, 2, 1, 0, 0, 2, 1, 1];
        let half = |p: &[u32]| is(p, "secplus_v1").half;
        // Remote: fixed code 1 · 3^10 + 16, so ID 59065 / 27 = 2187, last trit 1 = left.
        let (a, b) = (half(&secplus_v1_frame(500, r, [0, 0, 0, 0, 0, 0, 0, 0, 0, 1])), half(&secplus_v1_frame(1500, r, [0, 0, 0, 0, 0, 0, 0, 1, 2, 1])));
        assert_eq!((a, b), (Some((0, 1)), Some((1, 16))));
        assert_eq!(f(&join("secplus_v1", 1, 16).unwrap()), ("2187", None, Some("left")));
        // Keypad (trit 2 from the end is 0): its ID from packet 2 alone, packet 1 (the PIN) unused.
        let k = join("secplus_v1", 12_345, 29).unwrap();
        assert_eq!((f(&k), k.values["keypad"].as_bool()), (("1", None, None), Some(true)));
        assert_eq!(join("secplus_v1", 0, 29), Some(k));
        assert_eq!(join("secplus_v2", 0x12345, 0xABCDE).unwrap().id, "12345ABCDE");
        assert_eq!(join("came", 1, 2), None);
    }

    #[test]
    fn linear_delta3_code() {
        let p = mg_frame(&bits_of(0xA6, 8), (2000, 2000), (500, 3500), GAP);
        assert_eq!(p.len(), 16);
        let d = is(&p, "linear_delta3");
        assert_eq!((f(&d), d.values["unchecked"].as_bool()), (("A6", None, None), Some(true)));
        let mut bad = p.clone();
        bad[2] = 1200;
        not(&bad, "linear_delta3");
        not(&[&p[..14], &p[..]].concat(), "linear_delta3");
    }

    const GAP: u32 = 10_000;

    fn dec(p: &[u32]) -> Option<Decoded> {
        route(p, &[], &Default::default())
    }

    fn is(p: &[u32], proto: &str) -> Decoded {
        let d = dec(p).unwrap_or_else(|| panic!("no decode for {proto}: {p:?}"));
        assert_eq!(d.protocol, proto, "{d:?}");
        d
    }

    fn not(p: &[u32], proto: &str) {
        assert!(dec(p).is_none_or(|d| d.protocol != proto), "{proto} accepted a bad frame: {:?}", dec(p));
    }

    fn f(d: &Decoded) -> (&str, Option<&str>, Option<&str>) {
        (d.id.as_str(), d.channel.as_deref(), d.cmd.as_deref())
    }

    /// Bits as pairs: 1 = `one`, 0 = `zero`.
    fn pairs(b: &[bool], zero: (u32, u32), one: (u32, u32)) -> Vec<u32> {
        b.iter().flat_map(|&x| if x { [one.0, one.1] } else { [zero.0, zero.1] }).collect()
    }

    /// A start mark, (gap, mark) bits, the end gap.
    fn gm_frame(start: u32, b: &[bool], zero: (u32, u32), one: (u32, u32), end: u32) -> Vec<u32> {
        let mut p = vec![start];
        p.extend(pairs(b, zero, one));
        p.push(end);
        p
    }

    /// (mark, gap) bits, the last gap replaced by `end`.
    fn mg_frame(b: &[bool], zero: (u32, u32), one: (u32, u32), end: u32) -> Vec<u32> {
        let mut p = pairs(b, zero, one);
        *p.last_mut().unwrap() = end;
        p
    }

    /// The levels the Manchester reader turns into `e` from `state` (Mid1 or Start0), half-bit `t`,
    /// leading low levels dropped (they are in the gap before), then `end`.
    fn mc_frame(e: &[bool], state: u8, t: u32, end: u32) -> Vec<u32> {
        let mut lv = if state == MID1 { vec![true] } else { vec![] };
        lv.extend(e.iter().flat_map(|&b| [!b, b]));
        let start = lv.iter().position(|&x| x).unwrap();
        let mut p: Vec<u32> = Vec::new();
        let mut cur = true;
        for &x in &lv[start..] {
            if p.is_empty() || x != cur {
                p.push(t);
                cur = x;
            } else {
                *p.last_mut().unwrap() += t;
            }
        }
        if cur {
            p.push(end);
        } else {
            *p.last_mut().unwrap() = end;
        }
        p
    }

    #[test]
    fn manchester_reader_round_trips() {
        let e = bits_of(0x1_2345_6789_ABCD, 49);
        for state in [MID1, START0] {
            let mut e = e.clone();
            if state == START0 {
                e[0] = false;
            }
            let p = mc_frame(&e, state, 500, GAP);
            let (got, i) = manchester(&p, 0, 500, 1000, 250, 250, state);
            assert_eq!((got, i), (e, p.len() - 1));
        }
    }

    #[test]
    fn came_fixed_codes() {
        // The rf-protocols CAME encoder: start mark 320, 1 = (640 gap, 320 mark), 0 = (320, 640).
        let frame = |code: u64, n: usize, t: u32| gm_frame(t, &bits_of(code, n), (t, 2 * t), (2 * t, t), 47 * t);
        assert_eq!(f(&is(&frame(0x5A3, 12, 320), "came")), ("5A3", None, None));
        assert_eq!(f(&is(&frame(0x5A_C3E1, 24, 320), "came")), ("5AC3E1", None, None));
        let d = is(&frame(0x1AB_CDEF, 25, 320), "came");
        assert_eq!((d.id.as_str(), d.values["model"].as_str()), ("1ABCDEF", Some("Prastel")));
        // A slower clock is a Holtek HT12E: address 0x5A, data 3.
        assert_eq!(f(&is(&frame(0x5A3, 12, 450), "holtek_ht12x")), ("5A", Some("3"), None));
        // Too short an end gap.
        let mut bad = frame(0x5A3, 12, 320);
        *bad.last_mut().unwrap() = 900;
        not(&bad, "came");
        not(&bad, "holtek_ht12x");
    }

    #[test]
    fn nice_flo_codes() {
        let frame = |code: u64, n: usize| gm_frame(700, &bits_of(code, n), (700, 1400), (1400, 700), 25_200);
        assert_eq!(f(&is(&frame(0x9C1, 12), "nice_flo")), ("9C1", None, None));
        assert_eq!(f(&is(&frame(0x9C_1A55, 24), "nice_flo")), ("9C1A55", None, None));
        let mut bad = frame(0x9C1, 12);
        bad[5] = 3000;
        not(&bad, "nice_flo");
    }

    #[test]
    fn novy_cooker_hood() {
        // The rf-protocols Novy encoder: start mark 360, 1 = (360 gap, 720 mark), 0 = (720, 360).
        let frame = |ch: u64, key: u64, w: usize| {
            let mut b = bits_of(ch, 10);
            b.extend(bits_of(key, w));
            gm_frame(360, &b, (720, 360), (360, 720), 10_000)
        };
        assert_eq!(f(&is(&frame(0x26A, 0x2E, 8), "novy_hood")), ("5", None, Some("LIGHT")));
        assert_eq!(f(&is(&frame(0x1AA, 0x2, 2), "novy_hood")), ("2", None, Some("+")));
        // A channel code outside the table.
        not(&frame(0x123, 0x2E, 8), "novy_hood");
    }

    #[test]
    fn harbor_breeze_fan() {
        // The rf-protocols encoder: 493, 952, 493, then 1 = (493, 952), 0 = (952, 493) as (gap, mark).
        let frame = |addr: u64, cmd: u64, tail: u64| {
            let v = addr << 10 | cmd << 2 | tail;
            let mut p = vec![493, 952];
            p.extend(gm_frame(493, &bits_of(v, 23), (952, 493), (493, 952), 10_936));
            p
        };
        assert_eq!(f(&is(&frame(0x1A5B, 0b011010, 0b10), "harbor_breeze_a25")), ("1A5B", None, Some("LIGHT")));
        not(&frame(0x1A5B, 0b011010, 0b11), "harbor_breeze_a25");
    }

    #[test]
    fn pilota_casa_socket() {
        // The rf-protocols encoder: 0 = (1200, 600), 1 = (600, 1200), then (600, 6600); repeated.
        let frame = |cmd: u64, id: u64| {
            let v = 0b01 << 30 | cmd << 24 | id << 8 | 0xFF;
            let mut p = pairs(&bits_of(v, 32), (1200, 600), (600, 1200));
            p.extend([600, 6600]);
            p
        };
        let mut burst = frame(0b010110, 0xBEEF);
        burst.extend(frame(0b010110, 0xBEEF));
        assert_eq!(f(&is(&burst, "pilota_casa")), ("BEEF", Some("2-2"), Some("ON")));
        assert_eq!(f(&is(&frame(0b011100, 0x0102), "pilota_casa")), ("0102", None, Some("ALLOFF")));
        not(&frame(0b000000, 0xBEEF), "pilota_casa");
    }

    #[test]
    fn honeywell_string_lights() {
        // As in the rf-protocols captures: 2000 sync, 550 gaps, marks 1000 = 1, 450 = 0.
        let frame = |v: u64| {
            let mut p = vec![2000, 550];
            p.extend(pairs(&bits_of(v, 16), (450, 550), (1000, 550)));
            p
        };
        let burst: Vec<u32> = [frame(0xAA08), frame(0xAA08), frame(0xAA08)].concat();
        assert_eq!(f(&is(&burst, "honeywell_lights")), ("AA", None, Some("ON")));
        let burst: Vec<u32> = [frame(0xAA01), frame(0xAA08)].concat();
        not(&burst, "honeywell_lights");
    }

    #[test]
    fn gate_tx_doitrand_holtek_phoenix() {
        let r = rev(0x5_1234, 24);
        let p = gm_frame(700, &bits_of(r, 24), (350, 700), (700, 350), 16_000);
        let d = is(&p, "gate_tx");
        assert_eq!(f(&d), ("34120", Some("5"), None));
        let mut bad = p.clone();
        bad[0] = 2000;
        not(&bad, "gate_tx");

        let v = 0x1A_2B3C_4D5Eu64 & ((1 << 37) - 1) & !(3 << 18) | 2 << 18;
        let p = gm_frame(800, &bits_of(v, 37), (400, 1100), (1100, 400), 24_800);
        assert_eq!(f(&is(&p, "doitrand")), ("-", Some("2"), None));
        not(&p[..p.len() - 3], "doitrand");

        let v = 5 << 36 | rev(0xABCDE, 20) << 16 | 0xAA7A;
        let p = gm_frame(430, &bits_of(v, 40), (430, 870), (870, 430), 15_000);
        assert_eq!(f(&is(&p, "holtek")), ("ABCDE", Some("27"), None));
        not(&gm_frame(430, &bits_of(v ^ 1 << 38, 40), (430, 870), (870, 430), 15_000), "holtek");

        // Read reversed over 56 bits: serial 0xCAFE1230, button 3, counter 0x55AA.
        let v = rev(0x55AAu64 << 40 | 3 << 32 | 0xCAFE_1230, 56);
        let p = gm_frame(2562, &bits_of(v, 52), (853, 427), (427, 853), 25_000);
        let d = is(&p, "phoenix_v2");
        assert_eq!(f(&d), ("CAFE1230", Some("3"), None));
        assert!(!format!("{d:?}").contains("55AA"), "the counter is never shown");
        let mut bad = p;
        bad[0] = 900;
        not(&bad, "phoenix_v2");
    }

    #[test]
    fn chamberlain_dip_codes() {
        // Symbols as (gap, mark): stop (3000, 1000), 1 (2000, 2000), 0 (1000, 3000), after a start mark.
        let frame = |s: &str| {
            let mut p = vec![1000];
            for c in s.chars() {
                p.extend(match c {
                    'S' => [3000, 1000],
                    '1' => [2000, 2000],
                    _ => [1000, 3000],
                });
            }
            p.push(39_000);
            p
        };
        let d = is(&frame("101100SS1S"), "chamberlain_code");
        assert_eq!((d.id.as_str(), d.values["model"].as_str()), ("1011001", Some("7-bit")));
        let d = is(&frame("110101001S"), "chamberlain_code");
        assert_eq!((d.id.as_str(), d.values["model"].as_str()), ("110101001", Some("9-bit")));
        let d = is(&frame("10110S01S"), "chamberlain_code");
        assert_eq!((d.id.as_str(), d.values["model"].as_str()), ("10110001", Some("8-bit")));
        not(&frame("1011S0SS1S"), "chamberlain_code");
    }

    #[test]
    fn security_plus_v1_packets() {
        let frame = |start: u32, t: &[usize]| {
            let mut p = vec![start];
            for &x in t {
                p.extend([[1500, 500], [1000, 1000], [500, 1500]][x]);
            }
            p.push(GAP);
            p
        };
        // Rolling and fixed trits interleaved, each fixed one offset by the sum so far.
        let (rolling, fixed) = ([2, 1, 0, 2, 1, 0, 0, 2, 1, 1], [0, 1, 2, 2, 0, 1, 1, 0, 2, 1]);
        let mut t = Vec::new();
        let mut acc = 0;
        for k in 0..10 {
            acc += rolling[k];
            t.extend([rolling[k], (fixed[k] + acc) % 3]);
            acc += fixed[k];
        }
        let d = is(&frame(500, &t), "secplus_v1");
        assert_eq!((f(&d), d.values["packet"].as_u64()), (("-", None, None), Some(1)));
        assert_eq!(f(&is(&frame(1500, &t), "secplus_v1")).1, Some("1"));
        let mut bad = frame(1500, &t);
        bad[4] = 2500;
        not(&bad, "secplus_v1");
    }

    #[test]
    fn mark_gap_fixed_codes() {
        let p = mg_frame(&bits_of(0x2B5, 10), (500, 1500), (1500, 500), 21_000);
        assert_eq!(f(&is(&p, "linear")), ("2B5", None, None));
        let mut bad = p.clone();
        bad[4] = 1000;
        not(&bad, "linear");

        let mut p = Vec::new();
        for (k, b) in bits_of(0x2_5A5A, 18).into_iter().enumerate() {
            p.extend([if b { 2000 } else { 340 }, if k % 3 == 0 { 2000 } else { 340 }]);
        }
        *p.last_mut().unwrap() = 15_000;
        assert_eq!(f(&is(&p, "bett")), ("25A5A", None, None));
        p[6] = 1100;
        not(&p, "bett");

        let p = mg_frame(&bits_of(0xABCD << 2 | 2, 18), (385, 2695), (2695, 385), 19_635);
        assert_eq!(f(&is(&p, "clemsa")), ("ABCD", Some("2"), None));
        not(&p[..34], "clemsa");

        let p = mg_frame(&bits_of(0x9_1234_5678, 36), (1072, 2145), (2145, 1072), 16_000);
        assert_eq!(f(&is(&p, "mastercode")), ("4567", Some("2"), None));
        let mut bad = p;
        bad[0] = 4000;
        not(&bad, "mastercode");

        let p = mg_frame(&bits_of(0x2_DEAD_BEEF, 34), (500, 1200), (1200, 500), 2000);
        let d = is(&[p.clone(), p.clone()].concat(), "gangqi");
        assert_eq!(f(&d), ("DEADBEEF", None, None));
        let mut bad = p;
        bad[3] = 800;
        not(&bad, "gangqi");

        let p = mg_frame(&bits_of(0x0012_3457, 24), (1600, 2400), (800, 3200), 14_400);
        assert_eq!(f(&is(&p, "marantec24")), ("12345", Some("7"), None));
        let mut bad = p;
        bad[1] = 1000;
        not(&bad, "marantec24");
    }

    #[test]
    fn restaurant_pager_and_smc5326() {
        let frame = |v: u64, s: u32, l: u32| {
            let mut p = pairs(&bits_of(v, 25), (s, l), (l, s));
            p.extend([s, 7344]);
            p
        };
        // Restaurant 0x1234, pager 7, buzz.
        let v = 0x1234 << 9 | 7 << 5 | 0xD << 1;
        let burst = [frame(v, 204, 636), frame(v, 204, 636)].concat();
        assert_eq!(f(&is(&burst, "restaurant_pager")), ("1234", Some("7"), Some("buzz")));
        not(&frame(0x1FF_FFFE, 204, 636), "restaurant_pager");
        assert_eq!(f(&is(&frame(0x1A5_C3E1, 300, 900), "smc5326")), ("1A5C3E1", None, None));
        let mut bad = frame(0x1A5_C3E1, 300, 900);
        bad[51] = 1000;
        not(&bad, "smc5326");
    }

    #[test]
    fn legrand_needs_a_repeat() {
        let frame = |v: u64| {
            let b = bits_of(v, 18);
            let mut p = vec![if b[0] { 1125 } else { 375 }];
            p.extend(pairs(&b[1..], (1125, 375), (375, 1125)));
            p.push(6000);
            p
        };
        let v = 0x2_A5C3;
        assert_eq!(f(&is(&[frame(v), frame(v)].concat(), "legrand")), ("2A5C3", None, None));
        not(&frame(v), "legrand");
    }

    #[test]
    fn faac_slh_fixed_part_only() {
        let frame = |v: u64| {
            let mut p = vec![1190, 1190];
            p.extend(pairs(&bits_of(v, 64), (255, 595), (595, 255)));
            p
        };
        let v = 0x1234_5679u64 << 32 | 0xCAFE_F00D;
        let p = [frame(v), frame(v)].concat();
        let d = is(&p, "faac_slh");
        assert_eq!(f(&d), ("1234567", Some("9"), None));
        assert!(!format!("{d:?}").contains("CAFE"), "the hopping code is never shown");
        assert_eq!(f(&is(&frame(v), "faac_slh")), ("1234567", Some("9"), None));
        // Programming mode frames carry a seed: not decoded.
        not(&frame(0x520F_0000u64 << 32 | 0x0000_1200), "faac_slh");
    }

    #[test]
    fn hormann_hsm_and_bisecur() {
        // The rf-protocols Hörmann encoder: 24T sync, T gap, 1 = (2T, T), 0 = (T, 2T), T = 500.
        let frame = |code: u64| {
            let mut p = vec![12_000, 500];
            p.extend(pairs(&bits_of(code, 44), (500, 1000), (1000, 500)));
            p
        };
        let code = 0xFF1_2345_6A03;
        let p = [frame(code), frame(code)].concat();
        assert_eq!(f(&is(&p, "hormann_hsm")), ("FF123456", Some("10"), None));
        not(&frame(0xFF1_2345_6A01), "hormann_hsm");

        let mut p = vec![208; 12];
        p.extend([1664, 416, 416, 416, 416]);
        p.extend((0..200).map(|k| if k % 5 == 0 { 416 } else { 208 }));
        p.push(GAP);
        assert_eq!(f(&is(&p, "hormann_bisecur")), ("-", None, None));
        p[12] = 2500;
        not(&p, "hormann_bisecur");
    }

    #[test]
    fn superrollo_and_kinggates_fixed_parts() {
        // Superrollo: LSB first, hop 0xDEADBEEF, serial 0x0ABCDEF, button 4.
        let plain = 4u64 << 60 | 0x0AB_CDEF << 32 | 0xDEAD_BEEF;
        let mut p = [450, 900].repeat(6);
        p.extend([4500, 4500]);
        p.extend(pairs(&bits_of(rev(plain, 64), 64), (900, 450), (450, 900)));
        p.extend([450, 9000]);
        let d = is(&p, "superrollo");
        assert_eq!(f(&d), ("0ABCDEF", Some("4"), None));
        assert!(!format!("{d:?}").contains("DEADBEEF"));
        p[13] = 1000;
        not(&p, "superrollo");

        // Kinggates: fixed 53 bits LSB first (serial 0x12340000 | 0x5678, button 9), then 36 hop bits.
        let fix = 0x1234u64 << 21 | 9 << 17 | 0x5678;
        let mut b = bits_of(rev(fix, 53), 53);
        b.extend(bits_of(0xF_0F0F_0F0F, 36));
        let mut p = [400, 400].repeat(4);
        *p.last_mut().unwrap() = 2200;
        p.extend(gm_frame(800, &b, (1100, 400), (400, 1100), 5000));
        assert_eq!(f(&is(&p, "kinggates_stylo4k")), ("12345678", Some("9"), None));
        p[20] = 3000;
        not(&p, "kinggates_stylo4k");
    }

    #[test]
    fn named_only_rolling_remotes() {
        let mut p = vec![1500, 1500];
        p.extend(pairs(&bits_of(0x5_A5A5_A5A5_A5A5, 52), (500, 1000), (1000, 500)));
        p.extend([1500, GAP]);
        let d = is(&p, "nice_flors");
        assert_eq!((f(&d), d.values["model"].as_str()), (("-", None, None), Some("FLOR-S")));
        p[104] = 1500;
        not(&p, "nice_flors");

        let mut p = [1000, 1000].repeat(6);
        p.extend(pairs(&bits_of(0x0123_4567_89AB_CDEF, 64), (250, 250), (500, 500)));
        p.push(1000);
        p.push(GAP);
        assert_eq!(f(&is(&p, "starline")), ("-", None, None));
        p[40] = 380;
        not(&p, "starline");
    }

    #[test]
    fn magellan_crc() {
        let frame = |serial: u32, event: u8, bad: bool| {
            let r = (event as u64) << 16 | serial as u64;
            let v = rev(r, 24);
            let b = (v as u32).to_be_bytes();
            let crc = crc8(&b[1..4], 0x31) ^ bad as u8;
            let mut p = [200, 200].repeat(12);
            p.extend([200, 400, 1200, 400]);
            p.extend(pairs(&bits_of(v << 8 | crc as u64, 32), (400, 200), (200, 400)));
            p.extend([200, GAP]);
            p
        };
        assert_eq!(f(&is(&frame(0xBEEF, 0x81, false), "magellan")), ("BEEF", None, Some("81")));
        not(&frame(0xBEEF, 0x81, true), "magellan");
    }

    #[test]
    fn nero_codes() {
        let mut p = [330, 330].repeat(44);
        p.extend([1320, 330]);
        p.extend(pairs(&bits_of(0x12_3456_789A, 40), (330, 660), (660, 330)));
        p.extend([1400, GAP]);
        assert_eq!(f(&is(&p, "nero_sketch")), ("123456789A", None, None));
        p[0] = 0;
        p.drain(..12);
        not(&p, "nero_sketch");

        let mut p = [200, 200].repeat(44);
        p.extend([800, 200]);
        p.extend(mg_frame(&bits_of(0xAB_CDEF_0123_4567, 56), (200, 400), (400, 200), 2000));
        assert_eq!(f(&is(&p, "nero_radio")), ("0ABCDEF01234567", None, None));
        p[88] = 1200;
        not(&p, "nero_radio");
    }

    #[test]
    fn manchester_remotes() {
        // Marantec (the rf-protocols encoder's shape): the first bit 1 hides in the 10 ms gap.
        let code = 1u64 << 48 | 0x1234 << 28 | 0x5A << 20 | 0xC << 16 | 0x77 << 8 | 0x01;
        let p = mc_frame(&bits_of(code, 48), MID1, 1000, GAP);
        assert_eq!(f(&is(&p, "marantec")), ("12345A77", Some("12"), None));
        not(&p[..p.len() - 3], "marantec");

        // CAME TWEE: parcel 3, button 5 under its mask; the first line bit is 1 (Start0).
        let v = 1u64 << 53 | 0x2A5 << 40 | 0x1234_5683;
        let e: Vec<bool> = bits_of(v, 54).iter().map(|b| !b).collect();
        let btn = ((v as u32 ^ 0x3B3B3B33) / 4) >> 4 & 0xF;
        let p = mc_frame(&e, START0, 500, GAP);
        assert_eq!(f(&is(&p, "came_twee")), ("-", Some(btn.to_string().as_str()), None));
        not(&p[..p.len() - 3], "came_twee");

        // CAME Atomo: serial 0x87654321, button 2 (code 2), counter 0x0BAD (not shown).
        let mut b = [0x33 ^ 5, 0x0B, 0xAD, 0x87, 0x65, 0x43, 0x21, 0x20];
        atomo_descramble(&mut b);
        b[0] = 0x33 ^ 5;
        let data = !(u64::from_be_bytes(b) >> 4) & ((1 << 61) - 1);
        let e: Vec<bool> = bits_of(data, 61).iter().map(|x| !x).collect();
        let p = mc_frame(&e, MID1, 600, GAP);
        let d = is(&p, "came_atomo");
        assert_eq!(f(&d), ("87654321", Some("2"), None));
        assert!(!format!("{d:?}").contains("BAD"));
        not(&p[..p.len() - 5], "came_atomo");

        // Security+ 2.0: header 0x3C, packet 0.
        let v = 0x3C00_0000_0000u64 | 0x00_1234_5678;
        let p = mc_frame(&bits_of(v, 62), START0, 250, GAP);
        assert_eq!(f(&is(&p, "secplus_v2")), ("-", None, None));
        not(&mc_frame(&bits_of(v ^ 1 << 43, 62), START0, 250, GAP), "secplus_v2");

        // Power Smart: 0xFD, d1 = 0x1234, d3 = 0x56, 0xAA, !d1, !(d3 + 1).
        let v = 0xFD12_3456_AAED_CBA8u64;
        let mut e = vec![true; 6];
        e.extend(bits_of(v, 64).iter().map(|b| !b));
        let p = mc_frame(&e, MID1, 225, GAP);
        let d = is(&p, "power_smart");
        assert_eq!(d.channel.as_deref(), Some(((v >> 54 & 2) | (v >> 40 & 1)).to_string().as_str()));
        not(&mc_frame(&bits_of(v ^ 1, 64).iter().map(|b| !b).collect::<Vec<_>>(), MID1, 225, GAP), "power_smart");
    }

    #[test]
    fn wendox_thermometer() {
        let frame = |id: u64, tenths: i32, bad: bool| {
            let t = if tenths >= 0 { 1 << 9 | (tenths as u64 - 12) } else { (!((-tenths) as u64 + 12 - 1)) & 0x1FF };
            let v = 1 << 28 | (id & 0xF) << 24 | t << 14 | 1 << 6;
            let v = v >> 4 << 4;
            let b = [(v >> 28) as u8, (v >> 20) as u8, (v >> 12) as u8, (v >> 4) as u8];
            let v = v | (crc4(&b, 0x9, 0xD) ^ bad as u8) as u64;
            let mut p = [1955, 5865].repeat(7);
            p.extend(mg_frame(&bits_of(v, 29), (1955, 5865), (5865, 1955), GAP));
            p
        };
        let d = is(&frame(5, 215, false), "wendox_w6726");
        assert_eq!((d.id.as_str(), d.values["temperature_c"].as_f64(), d.values["battery_low"].as_bool()), ("15", Some(21.5), Some(true)));
        assert_eq!(is(&frame(5, -73, false), "wendox_w6726").values["temperature_c"].as_f64(), Some(-7.3));
        not(&frame(5, 215, true), "wendox_w6726");
    }
}
