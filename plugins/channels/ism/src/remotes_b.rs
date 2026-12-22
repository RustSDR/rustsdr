//! More remotes, switches and small radio links: ELV FS20 / FHT (868 MHz), HT680 and TR-502MSV
//! remotes, Quhwa doorbells, DirecTV RC66RX and Dish 6.3 TV remotes, GE Color Effects light
//! strings, Insteon RF, McPower and Quinetic kinetic switches, SR Smith pool-light remotes, EnOcean
//! ERP1 telegrams, IBIS bus and tram beacons, Archos TBH sensors, CTT wildlife tags, FSL cricket
//! scoreboards, Omni multisensors, RadioHead ASK and RFM69 (Moteino) packets.
//!
//! Most frames carry a CRC, sum or parity. Those with only fixed bits (HT680, Quhwa, Dish, FSL)
//! need the frame repeated in the burst; GE Color Effects a known command or a repeat. Counters
//! (kinetic switch presses, the IBIS door counter, RadioHead sequence IDs, TBH timestamps) are not
//! shown.

use crate::decoders::{Decoded, Proto, Timing::*, bytes, crc8, p, word};
use crate::tpms::line;
use crate::weather::{ANY, Row, crc8i, mc_zerobit, nrz, ppm, pwm, r1, take};
use sdr_dsp::crc::{crc16, crc16_lsb};
use serde_json::json;

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    p(
        "fs20",
        ANY,
        None,
        Pwm(400, 600),
        Some(|p| fs20(&pwm(p, 400, 600, 0, 1500))),
    ),
    p(
        "ht680",
        ANY,
        None,
        Pwm(260, 660),
        Some(|p| ht680(&pwm(p, 260, 660, 0, 1200))),
    ),
    p(
        "quhwa",
        ANY,
        None,
        Pwm(360, 1070),
        Some(|p| quhwa(&pwm(p, 360, 1070, 0, 1200))),
    ),
    p(
        "tr502msv",
        ANY,
        None,
        Pwm(740, 1400),
        Some(|p| tr502msv(&pwm(p, 740, 1400, 0, 5000))),
    ),
    p(
        "dish_remote",
        ANY,
        None,
        Ppm(1692, 2812),
        Some(|p| dish(&ppm(p, 1692, 2812))),
    ),
    p("directv", ANY, None, Any, Some(directv)),
    p(
        "ge_coloreffects",
        ANY,
        None,
        Any,
        Some(|p| ge_coloreffects(&nrz(p, 52.0))),
    ),
    p("insteon", ANY, None, Any, Some(|p| insteon(&nrz(p, 110.0)))),
    p(
        "mcpower_kinetic",
        ANY,
        None,
        Any,
        Some(|p| mcpower(&nrz(p, 10.0))),
    ),
    p(
        "quinetic",
        ANY,
        None,
        Any,
        Some(|p| quinetic(&nrz(p, 10.0))),
    ),
    p(
        "srsmith_pool",
        ANY,
        None,
        Any,
        Some(|p| srsmith(&nrz(p, 100.0))),
    ),
    p("enocean_erp1", ANY, None, Any, Some(enocean)),
    p(
        "ibis_beacon",
        ANY,
        None,
        Any,
        Some(|p| ibis(&mc_zerobit(p, 30, 100))),
    ),
    p(
        "archos_tbh",
        ANY,
        None,
        Any,
        Some(|p| archos(&nrz(p, 212.0))),
    ),
    p("ctt_tag", ANY, None, Any, Some(|p| ctt(&nrz(p, 40.0)))),
    p(
        "fsl_scoreboard",
        ANY,
        None,
        Any,
        Some(|p| fsl(&nrz(p, 528.0))),
    ),
    p(
        "omni",
        ANY,
        None,
        Pwm(200, 400),
        Some(|p| omni(&pwm(p, 200, 400, 600, 500))),
    ),
    p("radiohead_ask", ANY, None, Any, Some(radiohead)),
    p(
        "rfm69_moteino",
        ANY,
        None,
        Any,
        Some(|p| rfm69(&nrz(p, 18.0))),
    ),
];

// ---------------------------------------------------------------------------------------------
// Helpers

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn be16(a: u8, b: u8) -> u16 {
    u16::from_be_bytes([a, b])
}

/// Bits LSB first as an integer.
fn lsb(bits: &[bool]) -> u32 {
    bits.iter().rev().fold(0, |a, &b| a << 1 | b as u32)
}

/// A row of exactly `len` bits that occurs at least `n` times.
fn rep(rows: &[Row], n: usize, len: usize) -> Option<&Row> {
    rows.iter()
        .find(|r| r.len() == len && rows.iter().filter(|x| x == r).count() >= n)
}

/// The bit position just after every match of the first `bits` bits of `pat`.
fn ends<'a>(row: &'a [bool], pat: &[u8], bits: usize) -> impl Iterator<Item = usize> + 'a {
    let want: Row = (0..bits)
        .map(|i| pat[i / 8] >> (7 - i % 8) & 1 == 1)
        .collect();
    row.windows(bits)
        .enumerate()
        .filter(move |(_, w)| *w == want.as_slice())
        .map(move |(i, _)| i + bits)
}

/// Manchester bits from `at` (01 = 1, 10 = 0), at most `n`, until a pair breaks the code.
fn manch(r: &[bool], at: usize, n: usize) -> Vec<bool> {
    r.get(at..)
        .unwrap_or(&[])
        .as_chunks::<2>()
        .0
        .iter()
        .take(n)
        .take_while(|c| c[0] != c[1])
        .map(|c| c[1])
        .collect()
}

/// Each NRZ row's `n` bytes after every match of `sync`, first the ones `ok` accepts.
fn after_sync(rows: &[Row], sync: &[u8], n: usize, ok: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    rows.iter().find_map(|r| {
        ends(r, sync, 8 * sync.len())
            .filter(|&at| at + 8 * n <= r.len())
            .map(|at| take(r, at, n))
            .find(|b| ok(b))
    })
}

// ---------------------------------------------------------------------------------------------
// OOK remotes

/// ELV FS20 switches, dimmers and remotes and FHT radiator-valve frames, 868.35 MHz OOK PWM
/// (400 µs mark = 0, 600 µs = 1): 12 × 0 and a 1, then 9-bit groups (byte, even parity): house code
/// 2 bytes, address, command, [extension if command bit 5], sum. Sum − the bytes = 6…8 (FS20) or
/// 12…14 (FHT). House code and address as base-4 digits 1–4, as printed on the devices.
fn fs20(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let r: Row = r.iter().map(|b| !b).collect();
        ends(&r, &[0x00, 0x10], 12).find_map(|at| fs20_frame(&r, at))
    })
}

fn fs20_frame(r: &[bool], at: usize) -> Option<Decoded> {
    let byte = |k: usize| {
        let g = r.get(at + 9 * k..at + 9 * k + 9)?;
        g.iter()
            .filter(|&&b| b)
            .count()
            .is_multiple_of(2)
            .then(|| word(&g[..8]) as u8)
    };
    let (hc1, hc2, addr, cmd) = (byte(0)?, byte(1)?, byte(2)?, byte(3)?);
    let ext = if cmd & 0x20 != 0 {
        Some(byte(4)?)
    } else {
        None
    };
    let sum = byte(4 + ext.is_some() as usize)?;
    let rest = [hc1, hc2, addr, cmd, ext.unwrap_or(0)]
        .iter()
        .fold(sum, |a, &x| a.wrapping_sub(x));
    let fht = match rest {
        6..=8 => false,
        12..=14 => true,
        _ => return None,
    };
    // FHT end-of-sync carries its value in the extension; FS20 codes 28–31 are unused.
    if (fht && cmd & 0x0F == 0 && ext.is_none())
        || (!fht && cmd & 0x1F >= 28)
        || (hc1, hc2, addr) == (0, 0, 0)
    {
        return None;
    }
    let digits = |v: u16, n: u32| {
        (0..n)
            .rev()
            .map(|i| char::from(b'1' + (v >> (2 * i) & 3) as u8))
            .collect::<String>()
    };
    let command = if fht {
        match cmd & 0x0F {
            0 => "end of sync".into(),
            1 => "valve open".into(),
            2 => "valve close".into(),
            6 => "valve open ext %".into(),
            8 => "offset adjust".into(),
            10 => "valve de-scale".into(),
            12 => "sync countdown".into(),
            14 => "beep".into(),
            15 => "pairing".into(),
            x => format!("{x:X}"),
        }
    } else {
        match cmd & 0x1F {
            0 => "off".into(),
            k @ 1..=16 => format!("on {}%", k as f64 * 6.25),
            k => [
                "on, last value",
                "toggle",
                "dim up",
                "dim down",
                "dim up/down",
                "set timer",
                "status request",
                "off, timer",
                "on, timer",
                "last value, timer",
                "reset to default",
            ][k as usize - 17]
                .into(),
        }
    };
    let d = Decoded::new("fs20", digits(be16(hc1, hc2), 8))
        .channel(digits(addr as u16, 4))
        .cmd(command)
        .value("model", json!(if fht { "FHT" } else { "FS20" }))
        .value("flags", json!(cmd >> 5));
    Some(match ext {
        Some(e) => d.value("ext", json!(e)),
        None => d,
    })
}

/// HT680 remotes (433 MHz OOK PWM, 260 µs mark = 1, 663 µs = 0): 41-bit rows, sync 10101, then 18
/// two-bit tristate digits: 20-bit address, buttons 1–4 (11 = pressed), fixed open (10) digits.
/// No check: two equal rows needed.
fn ht680(rows: &[Row]) -> Option<Decoded> {
    let r = rep(rows, 2, 41)?;
    let b = take(r, 5, 5);
    if word(&r[..5]) != 0b10101
        || b[1] & 0xF0 != 0xA0
        || b[2] & 0x0C != 0x08
        || b[3] & 0x30 != 0x20
        || b[4] & 0xF0 != 0xA0
    {
        return None;
    }
    let addr = (b[0] as u32) << 12 | (b[1] as u32) << 4 | (b[2] >> 4) as u32;
    let pressed: Vec<String> = [(b[3], 0), (b[3], 2), (b[3], 6), (b[2], 0)]
        .iter()
        .enumerate()
        .filter(|(_, (x, s))| x >> s & 3 == 3)
        .map(|(i, _)| (i + 1).to_string())
        .collect();
    let tri: String = r[5..]
        .chunks(2)
        .map(|c| ['0', 'X', 'Z', '1'][(c[0] as usize) << 1 | c[1] as usize])
        .collect();
    let buttons = if pressed.is_empty() {
        "-".into()
    } else {
        pressed.join("+")
    };
    Some(
        Decoded::new("ht680", format!("{addr:05X}"))
            .channel(buttons)
            .value("tristate", json!(tri)),
    )
}

/// Quhwa / "1 by One" doorbells (HS1527 chip; 433.92 MHz OOK PWM, 360 µs mark = 0, 1070 µs = 1):
/// 18-bit rows, ID 16 then fixed `1111`. No check: five equal rows needed.
fn quhwa(rows: &[Row]) -> Option<Decoded> {
    let r: Row = rep(rows, 5, 18)?.iter().map(|b| !b).collect();
    let b = take(&r, 0, 3);
    (b[1] & 3 == 3 && b[2] == 0xC0 && b[..2] != [0xFF, 0xFF])
        .then(|| Decoded::new("quhwa", format!("{:02X}{:02X}", b[0], b[1])).cmd("ring"))
}

/// TR-502MSV remote for RC-710DX sockets (433 MHz OOK PWM, 740 µs mark = 1, 1400 µs = 0): 21 bits
/// 1, ID 12, socket 3, on/off, bright/dim, 0, check 2 (C ^ S2 ^ S0, O ^ S1).
fn tr502msv(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 21).find_map(|r| {
        let v = word(r) as u32;
        let (id, s, o, c) = (v >> 8 & 0xFFF, v >> 5 & 7, v >> 4 & 1, v >> 3 & 1);
        let bit = |i: u32| s >> i & 1;
        if v >> 20 != 1 || v >> 2 & 1 != 0 || v & 3 != (c ^ bit(2) ^ bit(0)) << 1 | (o ^ bit(1)) {
            return None;
        }
        let socket = match s {
            0 => "1",
            4 => "2",
            2 => "3",
            6 => "4",
            7 => "all",
            _ => return None,
        };
        Some(
            Decoded::new("tr502msv", format!("{id:03X}"))
                .channel(socket)
                .cmd(["OFF", "BRIGHT", "ON", "DIM"][(o << 1 | c) as usize]),
        )
    })
}

/// Dish Network UHF remote 6.3 (OOK PPM, 400 µs marks, 1692 µs gap = 0, 2812 µs = 1): 16-bit rows
/// `BBBBBB10 101X1XXX`, button 6. No check: three equal rows needed.
fn dish(rows: &[Row]) -> Option<Decoded> {
    const BUTTONS: [&str; 64] = [
        "",
        "",
        "Swap",
        "",
        "Position",
        "PIP",
        "DVR",
        "",
        "Skip Forward",
        "Skip Backward",
        "",
        "Dish Button",
        "",
        "Forward",
        "Backward",
        "TV Power",
        "Reset",
        "",
        "",
        "",
        "",
        "",
        "SAT",
        "Mute/Volume",
        "",
        "#/Search",
        "*/Format",
        "",
        "",
        "",
        "Stop",
        "Pause",
        "Record",
        "Channel Down",
        "",
        "Left",
        "Recall",
        "Channel Up",
        "",
        "Right",
        "TV/Video",
        "View/Live TV",
        "",
        "Guide",
        "",
        "Cancel",
        "0",
        "Select",
        "Page Up",
        "9",
        "8",
        "7",
        "Menu",
        "6",
        "5",
        "4",
        "Page Down",
        "3",
        "2",
        "1",
        "Play",
        "Dish Power",
        "",
        "Info",
    ];
    let b = take(rep(rows, 3, 16)?, 0, 2);
    if b[0] & 3 != 2 || b[1] & 0xE8 != 0xA8 {
        return None;
    }
    let k = (b[0] >> 2) as usize;
    let name = if BUTTONS[k].is_empty() {
        format!("button {k}")
    } else {
        BUTTONS[k].into()
    };
    Some(Decoded::new("dish_remote", "-".into()).cmd(name))
}

// ---------------------------------------------------------------------------------------------
// FSK remotes and switches

/// DirecTV RC66RX remote (433.92 MHz FSK, 600 µs symbols): a sync run of 3 or more symbols (long
/// for a new press, short for a repeat), one run skipped, then 40 bits as run lengths (1 symbol =
/// 0, 2 = 1): model 0x10, device ID 20 (0–999999), button 8, check nibble = sum of the others.
fn directv(p: &[u32]) -> Option<Decoded> {
    let (_, runs) = p.split_last()?;
    let sym = runs
        .iter()
        .map(|&w| {
            let k = (w + 300) / 600;
            (k >= 1 && w.abs_diff(600 * k) <= 200).then_some(k)
        })
        .collect::<Option<Vec<u32>>>()?;
    let s = sym.iter().rposition(|&k| k >= 3)?;
    // A closing mark after the last data run, if the line ends on one.
    let data = sym.get(s + 2..)?;
    if !(40..=41).contains(&data.len()) || data[..40].iter().any(|&k| k > 2) {
        return None;
    }
    let b = bytes(&data[..40].iter().map(|&k| k == 2).collect::<Vec<_>>());
    let sum = b[..4].iter().map(|x| (x >> 4) + (x & 15)).sum::<u8>() + (b[4] >> 4);
    let id = (b[1] as u32) << 12 | (b[2] as u32) << 4 | (b[3] >> 4) as u32;
    if b[0] != 0x10 || sum & 15 != b[4] & 15 || id > 999_999 {
        return None;
    }
    let button = b[3] << 4 | b[4] >> 4;
    let name = DTV
        .iter()
        .find(|x| x.0 == button)
        .map_or_else(|| format!("{button:02X}"), |x| x.1.into());
    Some(Decoded::new("directv", format!("{id:06}")).cmd(name).value(
        "event",
        json!(if sym[s] > 5 { "initial" } else { "repeat" }),
    ))
}

const DTV: &[(u8, &str)] = &[
    (0x01, "1"),
    (0x02, "2"),
    (0x03, "3"),
    (0x04, "4"),
    (0x05, "5"),
    (0x06, "6"),
    (0x07, "7"),
    (0x08, "8"),
    (0x09, "9"),
    (0x0D, "CH UP"),
    (0x0E, "CH DOWN"),
    (0x0F, "CH PREV"),
    (0x10, "PWR"),
    (0x11, "0"),
    (0x12, "DASH"),
    (0x13, "ENTER"),
    (0x14, "DASH REPEAT"),
    (0x15, "ENTER REPEAT"),
    (0x20, "MENU"),
    (0x21, "UP"),
    (0x22, "DOWN"),
    (0x23, "LEFT"),
    (0x24, "RIGHT"),
    (0x25, "SELECT"),
    (0x26, "EXIT"),
    (0x27, "BACK"),
    (0x28, "GUIDE"),
    (0x29, "ACTIVE"),
    (0x2A, "LIST"),
    (0x2B, "LIST REPEAT"),
    (0x2C, "INFO REPEAT"),
    (0x2D, "GUIDE REPEAT"),
    (0x2E, "INFO"),
    (0x30, "VCR PLAY"),
    (0x31, "VCR STOP"),
    (0x32, "VCR PAUSE"),
    (0x33, "VCR RWD"),
    (0x34, "VCR FFD"),
    (0x35, "VCR REC"),
    (0x36, "VCR BACK"),
    (0x37, "VCR SKIP"),
    (0x38, "VCR SKIP REPEAT"),
    (0x3A, "VCR PLAY REPEAT"),
    (0x3B, "VCR PAUSE REPEAT"),
    (0x3C, "VCR RWD REPEAT"),
    (0x3D, "VCR FFD REPEAT"),
    (0x3E, "VCR REC REPEAT"),
    (0x3F, "VCR BACK REPEAT"),
    (0x41, "RED"),
    (0x42, "YELLOW"),
    (0x43, "GREEN"),
    (0x44, "BLUE"),
    (0x45, "MENU REPEAT"),
    (0x46, "ACTIVE REPEAT"),
    (0x4A, "RED REPEAT"),
    (0x4B, "YELLOW REPEAT"),
    (0x4C, "GREEN REPEAT"),
    (0x4D, "BLUE REPEAT"),
    (0x51, "TV: VCR ALERT"),
    (0x59, "VOLUME ALERT"),
    (0x5A, "IR ALERT 1"),
    (0x5B, "DTV: IR ALERT"),
    (0x5C, "IR ALERT 2"),
    (0x5D, "TV: DTV ALERT"),
    (0x5E, "AV1: DTV ALERT"),
    (0x5F, "AV2: DTV ALERT"),
    (0x60, "0 REPEAT"),
    (0x61, "1 REPEAT"),
    (0x62, "2 REPEAT"),
    (0x63, "3 REPEAT"),
    (0x64, "4 REPEAT"),
    (0x65, "5 REPEAT"),
    (0x66, "6 REPEAT"),
    (0x67, "7 REPEAT"),
    (0x68, "8 REPEAT"),
    (0x69, "9 REPEAT"),
    (0x73, "FORMAT"),
    (0x75, "FORMAT REPEAT"),
    (0x80, "DTV&TV POWER ON"),
    (0x81, "DTV&TV POWER OFF"),
    (0xD6, "SELECT RELEASE"),
];

/// GE Color Effects (G35) light-string remote (FSK, 52 µs): preamble `cc…ff 00`, then 17 bits as
/// `10` = 0 and `1100` = 1: 00, ID 6, command 8, 0. Only framing bits: a known command (change,
/// on, off) or two equal frames needed.
fn ge_coloreffects(rows: &[Row]) -> Option<Decoded> {
    let pre: [(&[u8], usize); 4] = [
        (&[0xCC, 0xFF, 0x00], 24),
        (&[0xCC, 0xFF, 0x00], 23),
        (&[0xCC, 0xFE, 0x00], 23),
        (&[0xCC, 0xFE, 0x00], 22),
    ];
    let mut seen = Vec::new();
    for r in rows {
        for at in pre.iter().flat_map(|&(pat, n)| ends(r, pat, n)) {
            let (mut i, mut b) = (at, Vec::new());
            loop {
                match (r.get(i..i + 2), r.get(i + 2..i + 4)) {
                    (Some([true, false]), _) => (b.push(false), i += 2),
                    (Some([true, true]), Some([false, false])) => (b.push(true), i += 4),
                    _ => break,
                };
            }
            if b.len() != 17 || b[0] || b[1] || b[16] {
                continue;
            }
            let (id, cmd) = (word(&b[2..8]), word(&b[8..16]) as u8);
            if matches!(cmd, 0x5A | 0xAA | 0x55) || seen.contains(&(id, cmd)) {
                let name = match cmd {
                    0x5A => "change".into(),
                    0xAA => "on".into(),
                    0x55 => "off".into(),
                    x => format!("{x:02X}"),
                };
                return Some(Decoded::new("ge_coloreffects", format!("{id:02X}")).cmd(name));
            }
            seen.push((id, cmd));
        }
    }
    None
}

/// Insteon RF (915 MHz FSK, 110 µs): preamble `11001110 10101010`, then per byte `11`, a 5-bit
/// index and the byte, both Manchester (01 = 1) and LSB first; the first index is 31, then they fall.
/// Standard 10 bytes (flags, to 3, from 3, cmd1, cmd2, check), extended 23 (13 data bytes, sum).
fn insteon(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .find_map(|r| ends(r, &[0xCE, 0xAA], 16).find_map(|e| insteon_at(r, e - 9)))
}

fn insteon_at(r: &[bool], start: usize) -> Option<Decoded> {
    let block = |at: usize| {
        let m = manch(r, at, 13);
        (m.len() == 13).then(|| (lsb(&m[..5]), lsb(&m[5..]) as u8))
    };
    let (first, flags) = block(start)?;
    if first != 31 || r.get(start + 26..start + 28) != Some(&[true, true]) {
        return None;
    }
    let ext = flags & 0x10 != 0;
    let (min, max) = if ext { (23, 32) } else { (10, 13) };
    let (mut b, mut last) = (vec![flags], 33);
    for j in 1..max {
        let Some((i, x)) = block(start + 28 * j) else {
            break;
        };
        if i >= last {
            return None;
        }
        last = i;
        b.push(x);
    }
    if b.len() < min {
        return None;
    }
    let check = if ext {
        b[7..22]
            .iter()
            .fold(0u8, |a, &x| a.wrapping_add(x))
            .wrapping_neg()
    } else {
        b[..9].iter().fold(0u8, |mut c, &x| {
            c ^= x;
            c ^ ((c ^ c << 1) & 0x0F) << 4
        })
    };
    if b[min - 1] != check {
        return None;
    }
    const TYPES: [&str; 8] = [
        "direct",
        "ack",
        "group cleanup",
        "ack of group cleanup",
        "broadcast",
        "nak",
        "group broadcast",
        "nak of group cleanup",
    ];
    let addr = |a: usize| format!("{:02X}{:02X}{:02X}", b[a + 2], b[a + 1], b[a]);
    let d = Decoded::new("insteon", addr(4))
        .cmd(TYPES[(flags >> 5) as usize])
        .value("to", json!(addr(1)))
        .value("cmd1", json!(b[7]))
        .value("cmd2", json!(b[8]))
        .value("extended", json!(ext));
    Some(if ext {
        d.value("data", json!(hex(&b[9..22])))
    } else {
        d
    })
}

/// McPower Kinetic battery-less wall switch (FSK, 10 µs): after `aaaa`, ID 16, flags with the left
/// (0x40) and right (0x20) rocker bits and a press counter (not shown), a byte, CRC-16(0x1021, 0xAA55).
fn mcpower(rows: &[Row]) -> Option<Decoded> {
    let b = after_sync(rows, &[0xAA, 0xAA], 6, |b| {
        crc16(&b[..4], 0x1021, 0xAA55) == be16(b[4], b[5])
    })?;
    let side = ["none", "right", "left", "both"][(b[2] >> 5 & 3) as usize];
    Some(Decoded::new("mcpower_kinetic", hex(&b[..2])).cmd(side))
}

/// Quinetic kinetic switches (433.3 MHz FSK, 10 µs): after sync A4 23, ID 16, action (1–3 = button
/// pressed, 192 = released, not shown), CRC-16(0x1021, 0x1D0F) residual 0.
fn quinetic(rows: &[Row]) -> Option<Decoded> {
    let b = after_sync(rows, &[0xA4, 0x23], 5, |b| {
        crc16(b, 0x1021, 0x1D0F) == 0 && b[2] != 192
    })?;
    Some(
        Decoded::new("quinetic", hex(&b[..2]))
            .channel(b[2])
            .cmd("press"),
    )
}

/// SR Smith SRS-2C-TX pool-light remote (915 MHz FSK, 100 µs): after `aa d391d391`, size, 4 bytes,
/// code byte (its low nibble inverted and bit-reversed is the remote's code, used as ID), button,
/// CRC-8, CRC-16(0x8005, 0xFFFF) over the first 8 bytes.
fn srsmith(rows: &[Row]) -> Option<Decoded> {
    let b = after_sync(rows, &[0xAA, 0xD3, 0x91, 0xD3, 0x91], 10, |b| {
        crc16(&b[..8], 0x8005, 0xFFFF) == be16(b[8], b[9])
    })?;
    let button = match b[6] {
        0x0D => "channel 1".into(),
        0x1F => "channel 2".into(),
        0x07 => "color sync".into(),
        0x0B => "M".into(),
        x => format!("{x:02X}"),
    };
    Some(Decoded::new("srsmith_pool", format!("{:X}", (!b[5]).reverse_bits() >> 4)).cmd(button))
}

// ---------------------------------------------------------------------------------------------
// Packets and beacons

/// EnOcean ERP1 (868.3 MHz OOK, 8 µs, inverted): sync `01010101 001`, then 12-bit groups of 8 data
/// bits with two complement bits (after data bits 3 and 6) and 2 status bits (01 = more). The last
/// byte is CRC-8(0x07) of the others. The telegram is shown as hex.
fn enocean(p: &[u32]) -> Option<Decoded> {
    let r = line(p, 8.0, true)?;
    ends(&r, &[0x55, 0x20], 11).find_map(|mut at| {
        let mut out = Vec::new();
        loop {
            let g = r.get(at..at + 12)?;
            if g[3] == g[2] || g[7] == g[6] {
                return None;
            }
            out.extend([g[0], g[1], g[2], g[4], g[5], g[6], g[8], g[9]]);
            at += 12;
            if (g[10], g[11]) != (false, true) {
                break;
            }
        }
        let b = bytes(&out);
        let (last, rest) = b.split_last()?;
        (!rest.is_empty() && crc8(rest, 0x07) == *last)
            .then(|| Decoded::new("enocean_erp1", "-".into()).value("telegram", json!(hex(&b))))
    })
}

/// IBIS vehicle beacon (buses and trams; OOK zero-bit Manchester, 30 µs): 0xAB near the start, then
/// 28 bytes with CRC-16(0x8005, 0) over the first 26. Vehicle number from bytes 5–7; bytes 0–19 as
/// hex (the door counter in 20–23 is not shown).
fn ibis(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (232..=250).contains(&r.len()))
        .find_map(|r| {
            let at = ends(&r[..34], &[0xAB], 8).next()?;
            let m = take(r, at, 28);
            if at + 224 > r.len() || crc16(&m[..26], 0x8005, 0) != be16(m[26], m[27]) {
                return None;
            }
            let id = (m[5] as u32 & 15) << 12 | (m[6] as u32) << 4 | (m[7] >> 4) as u32;
            Some(Decoded::new("ibis_beacon", id.to_string()).value("code", json!(hex(&m[..20]))))
        })
}

/// Archos TBH sensors (433.93 MHz FSK, 212 µs): after `aaaa d391d391`, length, payload, CRC-16(0x8005,
/// 0xFFFF) over length and payload. Payload byte i = f[i] ^ f[i+1] ^ key[i % 16] (byte 0: f[1] ^
/// key[0]): ID 32 LE, type (1 power with its own CRC-8, 2 temperature and humidity, 3 battery %, 4
/// battery low).
fn archos(rows: &[Row]) -> Option<Decoded> {
    const KEY: [u8; 16] = [
        0x19, 0xF8, 0x28, 0x30, 0x6D, 0x0C, 0x94, 0x54, 0x22, 0xF2, 0x37, 0xC9, 0x66, 0xA3, 0x97,
        0x57,
    ];
    rows.iter().find_map(|r| {
        ends(r, &[0xAA, 0xAA, 0xD3, 0x91, 0xD3, 0x91], 48).find_map(|at| {
            let len = take(r, at, 1)[0] as usize;
            if !(5..=60).contains(&len) || at + 8 * (len + 3) > r.len() {
                return None;
            }
            let f = take(r, at, len + 3);
            if crc16(&f[..len + 1], 0x8005, 0xFFFF) != be16(f[len + 1], f[len + 2]) {
                return None;
            }
            let mut q: Vec<u8> = (0..len)
                .map(|i| {
                    if i == 0 {
                        f[1] ^ KEY[0]
                    } else {
                        f[i] ^ f[i + 1] ^ KEY[i % 16]
                    }
                })
                .collect();
            let d = Decoded::new(
                "archos_tbh",
                format!("{:08X}", u32::from_le_bytes([q[0], q[1], q[2], q[3]])),
            );
            match q[4] {
                1 if len >= 14 => {
                    q[4] = (len - 4) as u8;
                    let be = |s: &[u8]| s.iter().fold(0u32, |a, &x| a << 8 | x as u32);
                    (crc8(&q[4..len - 1], 0x07) == q[len - 1]).then(|| {
                        d.value("power_index", json!(be(&q[6..9])))
                            .value("power_max", json!(be(&q[12..14])))
                    })
                }
                2 if len >= 8 => Some(
                    d.value(
                        "temperature_c",
                        r1((u16::from_le_bytes([q[5], q[6]]) as f64 - 2732.0) / 10.0),
                    )
                    .value("humidity", json!(q[7])),
                ),
                3 if len >= 6 => Some(d.value("battery_pct", json!(q[5]))),
                4 => Some(d.value("battery_low", json!(true))),
                _ => None,
            }
        })
    })
}

/// Cellular Tracking Technologies LifeTag / PowerTag / HybridTag (434 MHz FSK, 40 µs): after sync
/// D3 91, 4 ID bytes and CRC-8(0x07). `motus` = every ID byte is one of the 32 Motus codes.
fn ctt(rows: &[Row]) -> Option<Decoded> {
    const MOTUS: [u8; 32] = [
        0x00, 0x07, 0x19, 0x1E, 0x2A, 0x2D, 0x33, 0x34, 0x4B, 0x4C, 0x52, 0x55, 0x61, 0x66, 0x78,
        0x7F, 0x80, 0x87, 0x99, 0x9E, 0xAA, 0xAD, 0xB3, 0xB4, 0xCB, 0xCC, 0xD2, 0xD5, 0xE1, 0xE6,
        0xF8, 0xFF,
    ];
    let b = after_sync(rows, &[0xD3, 0x91], 5, |b| {
        crc8(&b[..4], 0x07) == b[4] && b[..4] != [0; 4]
    })?;
    Some(
        Decoded::new("ctt_tag", hex(&b[..4]))
            .value("motus", json!(b[..4].iter().all(|x| MOTUS.contains(x)))),
    )
}

/// FSL cricket scoreboard controller (FSK, 528 µs): blocks of `11`, 32 Manchester bits (01 = 1) as
/// nibbles 3 F 2 H 1 T 0 U (position markers and field, hundreds, tens, units; F = blank), a
/// spare bit and `000`, sent 10 times. Two equal blocks needed.
fn fsl(rows: &[Row]) -> Option<Decoded> {
    let mut seen = Vec::new();
    for r in rows {
        // The first data bit is always 0, so its `10` follows the `11` as `111`.
        for at in ends(r, &[0xE0], 3) {
            let n: Vec<u32> = manch(r, at - 1, 32)
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| word(c) as u32)
                .collect();
            if n.len() != 8 || [n[0], n[2], n[4], n[6]] != [3, 2, 1, 0] {
                continue;
            }
            let digit = |x: u32, k: u32| if x == 15 { 0 } else { x * k };
            let v = (n[1], digit(n[3], 100) + digit(n[5], 10) + digit(n[7], 1));
            if seen.contains(&v) {
                return Some(
                    Decoded::new("fsl_scoreboard", v.0.to_string()).value("value", json!(v.1)),
                );
            }
            seen.push(v);
        }
    }
    None
}

/// Omni multisensor (DIY microcontroller firmware; OOK PWM, 200 µs mark = 1, 400 µs = 0, four
/// 600/600 µs start pulses per packet): 80 bits, format 4, ID 4, 8 data bytes, CRC-8(0x97, 0xAA).
/// Format 0: core temperature (12-bit signed tenths), VCC; format 1: two temperatures, humidity,
/// pressure, VCC; others as hex. Two equal packets needed (it sends four).
fn omni(rows: &[Row]) -> Option<Decoded> {
    let r = rows
        .iter()
        .find(|r| (80..=82).contains(&r.len()) && rows.iter().filter(|x| x == r).count() >= 2)?;
    let b = take(r, 0, 10);
    if crc8i(&b[..9], 0x97, 0xAA) != b[9] {
        return None;
    }
    let t12 = |v: u16| r1(((v << 4) as i16 >> 4) as f64 / 10.0);
    let volts = json!((b[8] as f64 + 300.0) / 100.0);
    let d = Decoded::new("omni", format!("{:X}", b[0] & 15)).channel(b[0] >> 4);
    Some(match b[0] >> 4 {
        0 => d
            .value(
                "temperature_c",
                t12((b[1] as u16) << 4 | (b[2] >> 4) as u16),
            )
            .value("voltage_v", volts),
        1 => d
            .value(
                "temperature_c",
                t12((b[1] as u16) << 4 | (b[2] >> 4) as u16),
            )
            .value(
                "temperature_2_c",
                t12(((b[2] & 15) as u16) << 8 | b[3] as u16),
            )
            .value("humidity", json!(b[4]))
            .value("pressure_hpa", r1(be16(b[6], b[7]) as f64 / 10.0))
            .value("voltage_v", volts),
        _ => d.value("payload", json!(hex(&b[1..9]))),
    })
}

/// RadioHead ASK packets (433.92 MHz OOK, 500 µs): preamble `55 55 55 51 cd`, then 12-bit groups of
/// two 6-bit symbols (LSB first, 16-entry table) = one byte: length, to, from, ID, flags, payload,
/// CRC-16/X.25 low byte first. The ID (a sequence number) is not shown.
fn radiohead(p: &[u32]) -> Option<Decoded> {
    const SYM: [u32; 16] = [
        0x0D, 0x0E, 0x13, 0x15, 0x16, 0x19, 0x1A, 0x1C, 0x23, 0x25, 0x26, 0x29, 0x2A, 0x2C, 0x32,
        0x34,
    ];
    let r = line(p, 500.0, false)?;
    let at = ends(&r, &[0x55, 0x55, 0x55, 0x51, 0xCD], 40).next()?;
    let nib = |k: usize| {
        let v = lsb(r.get(k..k + 6)?);
        SYM.iter().position(|&s| s == v).map(|x| x as u8)
    };
    let (mut b, mut len) = (Vec::new(), 60);
    while b.len() < len {
        let k = at + 12 * b.len();
        let x = nib(k)? << 4 | nib(k + 6)?;
        if b.is_empty() {
            len = x as usize;
            if !(8..=60).contains(&len) {
                return None;
            }
        }
        b.push(x);
    }
    if !crc16_lsb(&b[..len - 2], 0x8408, 0xFFFF) != u16::from_le_bytes([b[len - 2], b[len - 1]]) {
        return None;
    }
    Some(
        Decoded::new("radiohead_ask", b[2].to_string())
            .value("to", json!(b[1]))
            .value("flags", json!(b[4]))
            .value("payload", json!(hex(&b[5..len - 2]))),
    )
}

/// RFM69 packets as LowPowerLab Moteino boards send them unencrypted (FSK, 18 µs): after
/// `aa 2d64`, length, to, from, control, payload, inverted CRC-16(0x1021, 0x1D0F) over length to
/// payload. Printable payloads as text (30 characters), others as hex.
fn rfm69(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        ends(r, &[0xAA, 0x2D, 0x64], 24).find_map(|at| {
            let len = take(r, at, 1)[0] as usize;
            if !(3..=65).contains(&len) || at + 8 * (len + 3) > r.len() {
                return None;
            }
            let b = take(r, at, len + 3);
            if !crc16(&b[..len + 1], 0x1021, 0x1D0F) != be16(b[len + 1], b[len + 2]) {
                return None;
            }
            let msg = &b[4..len + 1];
            let d = Decoded::new("rfm69_moteino", b[2].to_string()).value("to", json!(b[1]));
            Some(if msg.iter().all(|c| (0x20..0x7F).contains(c)) {
                d.value(
                    "message",
                    json!(String::from_utf8_lossy(&msg[..msg.len().min(30)])),
                )
            } else {
                d.value("payload", json!(hex(msg)))
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::{route, synth::bits_of};
    use crate::tpms::synth::{bits, pulses};

    fn dec(p: &[u32]) -> Option<Decoded> {
        route(p, &[], &Default::default())
    }

    fn is(p: &[u32], proto: &str) -> Decoded {
        let d = dec(p).unwrap_or_else(|| panic!("no decode for {proto}"));
        assert_eq!(d.protocol, proto, "{d:?}");
        d
    }

    fn not(p: &[u32], proto: &str) {
        assert!(
            dec(p).is_none_or(|d| d.protocol != proto),
            "{proto} accepted a bad frame"
        );
    }

    fn val(d: &Decoded, k: &str) -> serde_json::Value {
        d.values.get(k).cloned().unwrap_or_default()
    }

    /// Rows as (mark, gap) per bit, `pre` before each row, `sep` as the row's last gap.
    fn train(rows: &[Row], one: (u32, u32), zero: (u32, u32), pre: &[u32], sep: u32) -> Vec<u32> {
        let mut p = Vec::new();
        for r in rows {
            p.extend(pre);
            for &x in r {
                let (m, g) = if x { one } else { zero };
                p.extend([m, g]);
            }
            *p.last_mut().unwrap() = sep;
        }
        p
    }

    fn lsb_bits(v: u32, n: usize) -> Vec<bool> {
        (0..n).map(|i| v >> i & 1 == 1).collect()
    }

    fn manch_line(b: &[bool]) -> Vec<bool> {
        b.iter().flat_map(|&x| [!x, x]).collect()
    }

    #[test]
    fn noise_is_not_decoded() {
        let mut s = 12345u32;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s
        };
        for span in [3000, 1500, 600, 120, 30] {
            for _ in 0..200 {
                let p: Vec<u32> = (0..240).map(|_| 8 + rnd() % span).chain([7000]).collect();
                assert!(
                    dec(&p).is_none_or(|d| !PROTOCOLS.iter().any(|x| x.name == d.protocol)),
                    "{p:?}"
                );
            }
        }
    }

    #[test]
    fn fs20_switch_and_fht_valve() {
        let frame = |b: &[u8]| {
            let mut r = vec![false; 12];
            r.push(true);
            for &x in b {
                r.extend(bits_of(x as u64, 8));
                r.push(x.count_ones() % 2 == 1);
            }
            r.push(false);
            train(&[r], (600, 600), (400, 400), &[], 20_000)
        };
        let fs = |hc: [u8; 2], addr: u8, cmd: u8, ext: Option<u8>, typ: u8| {
            let mut b = vec![hc[0], hc[1], addr, cmd];
            b.extend(ext);
            b.push(b.iter().fold(typ, |a, &x| a.wrapping_add(x)));
            b
        };
        let d = is(&frame(&fs([0x12, 0x34], 0x05, 0x11, None, 6)), "fs20");
        assert_eq!(
            (d.id.as_str(), d.channel.as_deref(), d.cmd.as_deref()),
            ("12131421", Some("1122"), Some("on, last value"))
        );
        assert_eq!(val(&d, "model"), json!("FS20"));
        let d = is(&frame(&fs([0x12, 0x34], 0x05, 0x08, None, 7)), "fs20");
        assert_eq!(d.cmd.as_deref(), Some("on 50%"));
        let d = is(
            &frame(&fs([0xAB, 0xCD], 0x00, 0x26, Some(0x80), 0x0C)),
            "fs20",
        );
        assert_eq!(
            (d.cmd.as_deref(), val(&d, "model"), val(&d, "ext")),
            (Some("valve open ext %"), json!("FHT"), json!(0x80))
        );
        // A bad sum, and a parity error.
        not(&frame(&fs([0x12, 0x34], 0x05, 0x11, None, 10)), "fs20");
        let mut p = frame(&fs([0x12, 0x34], 0x05, 0x11, None, 6));
        p[2 * 14] = 600;
        not(&p, "fs20");
    }

    #[test]
    fn ht680_remote() {
        let mut r = bits_of(0b10101, 5);
        r.extend(bits_of(0x5_AA63_B20A, 36));
        let p = train(
            &[r.clone(), r.clone(), r.clone()],
            (260, 850),
            (663, 434),
            &[],
            5000,
        );
        let d = is(&p, "ht680");
        assert_eq!((d.id.as_str(), d.channel.as_deref()), ("5AA63", Some("4")));
        // One row is not enough; a closed fixed digit is not an HT680.
        not(
            &train(&[r.clone()], (260, 850), (663, 434), &[], 5000),
            "ht680",
        );
        let mut bad = r;
        bad[5 + 8] = false;
        not(
            &train(&[bad.clone(), bad], (260, 850), (663, 434), &[], 5000),
            "ht680",
        );
    }

    #[test]
    fn quhwa_doorbell() {
        let mut r = bits_of(0x1237, 16);
        r.extend([true, true]);
        let rows = vec![r.clone(); 5];
        let d = is(&train(&rows, (1070, 360), (360, 1070), &[], 6500), "quhwa");
        assert_eq!((d.id.as_str(), d.cmd.as_deref()), ("1237", Some("ring")));
        not(
            &train(&rows[..4], (1070, 360), (360, 1070), &[], 6500),
            "quhwa",
        );
        r[17] = false;
        not(
            &train(&vec![r; 5], (1070, 360), (360, 1070), &[], 6500),
            "quhwa",
        );
    }

    #[test]
    fn tr502msv_socket() {
        // 1, ID 0x5A3, socket 2 (100), on, switch, 0, check 11.
        let v = 1 << 20 | 0x5A3 << 8 | 4 << 5 | 1 << 4 | 3;
        let p = train(&[bits_of(v, 21)], (740, 1400), (1400, 740), &[], 20_000);
        let d = is(&p, "tr502msv");
        assert_eq!(
            (d.id.as_str(), d.channel.as_deref(), d.cmd.as_deref()),
            ("5A3", Some("2"), Some("ON"))
        );
        not(
            &train(&[bits_of(v ^ 1, 21)], (740, 1400), (1400, 740), &[], 20_000),
            "tr502msv",
        );
    }

    #[test]
    fn dish_remote_button() {
        // Each transmission: a start pulse and 6 ms gap, then 16 bits by the gap after each pulse.
        let frame = |v: u64, n: usize| {
            let one: Vec<u32> = [400, 6000]
                .into_iter()
                .chain(
                    bits_of(v, 16)
                        .iter()
                        .flat_map(|&b| [400, if b { 2812 } else { 1692 }]),
                )
                .collect();
            [one.repeat(n), vec![400, 20_000]].concat()
        };
        assert_eq!(
            is(&frame(0x3EA8, 7), "dish_remote").cmd.as_deref(),
            Some("TV Power")
        );
        not(&frame(0x3EA8, 2), "dish_remote");
        not(&frame(0x3E48, 7), "dish_remote");
    }

    #[test]
    fn directv_remote() {
        let frame = |b: [u8; 5], sync: usize| {
            let mut l: Vec<bool> = [vec![false; 3], vec![true; sync], vec![false; 2]].concat();
            for bit in b.iter().flat_map(|&x| bits_of(x as u64, 8)) {
                let lvl = !l.last().unwrap();
                l.extend(vec![lvl; 1 + bit as usize]);
            }
            l.push(!l.last().unwrap());
            pulses(&l, 600)
        };
        // Model 0x10, ID 123456, button 0x10 (PWR), check 7.
        let d = is(&frame([0x10, 0x1E, 0x24, 0x01, 0x07], 10), "directv");
        assert_eq!(
            (d.id.as_str(), d.cmd.as_deref(), val(&d, "event")),
            ("123456", Some("PWR"), json!("initial"))
        );
        assert_eq!(
            val(
                &is(&frame([0x10, 0x1E, 0x24, 0x01, 0x07], 5), "directv"),
                "event"
            ),
            json!("repeat")
        );
        not(&frame([0x10, 0x1E, 0x24, 0x01, 0x08], 10), "directv");
    }

    #[test]
    fn ge_color_effects_remote() {
        let frame = |id: u64, cmd: u64| {
            let mut l = [0xCCu8; 5]
                .iter()
                .flat_map(|&x| bits_of(x as u64, 8))
                .collect::<Vec<_>>();
            l.extend(bits_of(0xFF00, 16));
            for b in [bits_of(0, 2), bits_of(id, 6), bits_of(cmd, 8), vec![false]].concat() {
                l.extend(if b {
                    vec![true, true, false, false]
                } else {
                    vec![true, false]
                });
            }
            pulses(&l, 52)
        };
        let d = is(&frame(0x2A, 0xAA), "ge_coloreffects");
        assert_eq!((d.id.as_str(), d.cmd.as_deref()), ("2A", Some("on")));
        // Another command needs a repeat.
        not(&frame(0x2A, 0x12), "ge_coloreffects");
        let mut two = frame(0x2A, 0x12);
        *two.last_mut().unwrap() = 300;
        two.extend(frame(0x2A, 0x12));
        assert_eq!(is(&two, "ge_coloreffects").cmd.as_deref(), Some("12"));
    }

    fn insteon_frame(b: &[u8]) -> Vec<u32> {
        let mut l = vec![true, true, false, false, true];
        for (j, &x) in b.iter().enumerate() {
            let idx = if j == 0 { 31 } else { (b.len() - 1 - j) as u32 };
            l.extend([true, true]);
            l.extend(manch_line(&lsb_bits(idx, 5)));
            l.extend(manch_line(&lsb_bits(x as u32, 8)));
        }
        l.extend([true, true]);
        pulses(&l, 110)
    }

    #[test]
    fn insteon_standard_packet() {
        // The printed example `43 : 226B3F : 2B7811 : 13 01 35`.
        let b = [0x43, 0x3F, 0x6B, 0x22, 0x11, 0x78, 0x2B, 0x13, 0x01, 0x35];
        let d = is(&insteon_frame(&b), "insteon");
        assert_eq!(
            (d.id.as_str(), d.cmd.as_deref(), val(&d, "to")),
            ("2B7811", Some("group cleanup"), json!("226B3F"))
        );
        assert_eq!((val(&d, "cmd1"), val(&d, "cmd2")), (json!(0x13), json!(1)));
        let mut bad = b;
        bad[8] = 2;
        not(&insteon_frame(&bad), "insteon");
    }

    #[test]
    fn kinetic_switches() {
        let mut b = vec![0x12, 0x34, 0x43, 0x40];
        b.extend(crc16(&b, 0x1021, 0xAA55).to_be_bytes());
        let l = bits(&[&[0xAA, 0xAA][..], &b].concat());
        let d = is(&pulses(&l, 10), "mcpower_kinetic");
        assert_eq!((d.id.as_str(), d.cmd.as_deref()), ("1234", Some("left")));
        b[2] ^= 1;
        not(
            &pulses(&bits(&[&[0xAA, 0xAA][..], &b].concat()), 10),
            "mcpower_kinetic",
        );

        let mut q = vec![0xBE, 0xEF, 0x02];
        q.extend(crc16(&q, 0x1021, 0x1D0F).to_be_bytes());
        let l = bits(&[&[0xAA; 6][..], &[0xA4, 0x23], &q].concat());
        let d = is(&pulses(&l, 10), "quinetic");
        assert_eq!((d.id.as_str(), d.channel.as_deref()), ("BEEF", Some("2")));
        q[1] ^= 4;
        not(
            &pulses(&bits(&[&[0xAA; 6][..], &[0xA4, 0x23], &q].concat()), 10),
            "quinetic",
        );
    }

    #[test]
    fn srsmith_pool_remote() {
        let mut b = vec![0x07, 0x01, 0xFF, 0xFF, 0xF5, 0xF2, 0x0D];
        b.push(crc8i(&b[1..7], 0x01, 0x01));
        b.extend(crc16(&b, 0x8005, 0xFFFF).to_be_bytes());
        let frame = |b: &[u8]| {
            pulses(
                &bits(&[&[0xAA; 4][..], &[0xD3, 0x91, 0xD3, 0x91], b].concat()),
                100,
            )
        };
        let d = is(&frame(&b), "srsmith_pool");
        assert_eq!((d.id.as_str(), d.cmd.as_deref()), ("B", Some("channel 1")));
        b[6] = 0x1F;
        not(&frame(&b), "srsmith_pool");
    }

    #[test]
    fn enocean_telegram() {
        let mut b = vec![0xF6, 0x50, 0x01, 0x23, 0x45, 0x67, 0x30];
        b.push(crc8(&b, 0x07));
        let frame = |b: &[u8]| {
            let mut l = bits_of(0x55 << 3 | 1, 11);
            for (k, &x) in b.iter().enumerate() {
                let d = bits_of(x as u64, 8);
                l.extend([d[0], d[1], d[2], !d[2], d[3], d[4], d[5], !d[5], d[6], d[7]]);
                l.extend(if k + 1 < b.len() {
                    [false, true]
                } else {
                    [true, false]
                });
            }
            let on_air: Vec<bool> = l.iter().map(|x| !x).collect();
            pulses(&on_air, 8)
        };
        let d = is(&frame(&b), "enocean_erp1");
        assert_eq!(val(&d, "telegram"), json!(hex(&b)));
        b[3] ^= 0x10;
        not(&frame(&b), "enocean_erp1");
    }

    #[test]
    fn ibis_vehicle_beacon() {
        let mut m: Vec<u8> = (0..26).map(|i| i as u8 * 7).collect();
        (m[5], m[6], m[7]) = (0x31, 0x23, 0x45);
        m.extend(crc16(&m, 0x8005, 0).to_be_bytes());
        let frame = |m: &[u8]| {
            let data = [vec![false], bits_of(0xAAB, 12), bits(m)].concat();
            let l: Vec<bool> = data.iter().flat_map(|&x| [x, !x]).collect();
            pulses(&l, 30)
        };
        let d = is(&frame(&m), "ibis_beacon");
        assert_eq!(d.id, "4660");
        m[20] ^= 1;
        not(&frame(&m), "ibis_beacon");
    }

    #[test]
    fn archos_weather_frame() {
        const KEY: [u8; 16] = [
            0x19, 0xF8, 0x28, 0x30, 0x6D, 0x0C, 0x94, 0x54, 0x22, 0xF2, 0x37, 0xC9, 0x66, 0xA3,
            0x97, 0x57,
        ];
        // ID 0x12345678, weather: 21.5 °C (2947), 55 %.
        let q = [0x78, 0x56, 0x34, 0x12, 0x02, 0x83, 0x0B, 55];
        let mut f = vec![q.len() as u8, q[0] ^ KEY[0]];
        for i in 1..q.len() {
            let x = q[i] ^ f[i] ^ KEY[i];
            f.push(x);
        }
        f.extend(crc16(&f, 0x8005, 0xFFFF).to_be_bytes());
        let frame = |f: &[u8]| {
            pulses(
                &bits(&[&[0xAA; 4][..], &[0xD3, 0x91, 0xD3, 0x91], f].concat()),
                212,
            )
        };
        let d = is(&frame(&f), "archos_tbh");
        assert_eq!(
            (d.id.as_str(), val(&d, "temperature_c"), val(&d, "humidity")),
            ("12345678", json!(21.5), json!(55))
        );
        f[3] ^= 1;
        not(&frame(&f), "archos_tbh");
    }

    #[test]
    fn ctt_tag_example() {
        let l = bits(&[0xAA, 0xAA, 0xAA, 0xD3, 0x91, 0x78, 0x55, 0x4C, 0x33, 0x58]);
        let d = is(&pulses(&l, 40), "ctt_tag");
        assert_eq!((d.id.as_str(), val(&d, "motus")), ("78554C33", json!(true)));
        not(
            &pulses(
                &bits(&[0xAA, 0xAA, 0xAA, 0xD3, 0x91, 0x78, 0x55, 0x4C, 0x33, 0x59]),
                40,
            ),
            "ctt_tag",
        );
    }

    #[test]
    fn fsl_scoreboard_block() {
        let block = "111010010110011001101001100101010110101001101010011010101010101010101000";
        let blk: Vec<bool> = block.chars().map(|c| c == '1').collect();
        let pre: Vec<bool> = (0..38).map(|i| i % 2 == 0).collect();
        let l = [pre.clone(), blk.repeat(10)].concat();
        let d = is(&pulses(&l, 528), "fsl_scoreboard");
        assert_eq!((d.id.as_str(), val(&d, "value")), ("5", json!(10)));
        not(&pulses(&[pre, blk].concat(), 528), "fsl_scoreboard");
    }

    #[test]
    fn omni_multisensor() {
        // Format 1, ID 3: 21.5 °C, −5.0 °C, 45 %, 1013.2 hPa, 3.30 V.
        let mut b = vec![0x13, 0x0D, 0x7F, 0xCE, 45, 0, 0x27, 0x94, 30];
        b.push(crc8i(&b, 0x97, 0xAA));
        let frame = |b: &[u8]| {
            let r = bits(b);
            train(
                &vec![r; 4],
                (200, 400),
                (400, 200),
                &[600, 600, 600, 600, 600, 600, 600, 600],
                200,
            )
            .into_iter()
            .chain([600, 2000])
            .collect::<Vec<_>>()
        };
        let d = is(&frame(&b), "omni");
        assert_eq!((d.id.as_str(), d.channel.as_deref()), ("3", Some("1")));
        assert_eq!(
            (
                val(&d, "temperature_c"),
                val(&d, "temperature_2_c"),
                val(&d, "humidity")
            ),
            (json!(21.5), json!(-5.0), json!(45))
        );
        assert_eq!(
            (val(&d, "pressure_hpa"), val(&d, "voltage_v")),
            (json!(1013.2), json!(3.3))
        );
        b[9] ^= 1;
        not(&frame(&b), "omni");
    }

    #[test]
    fn radiohead_packet() {
        const SYM: [u32; 16] = [
            0x0D, 0x0E, 0x13, 0x15, 0x16, 0x19, 0x1A, 0x1C, 0x23, 0x25, 0x26, 0x29, 0x2A, 0x2C,
            0x32, 0x34,
        ];
        let mut b = vec![10, 0xFF, 0x05, 0x17, 0x00, b'h', b'i', b'!'];
        b.extend((!crc16_lsb(&b, 0x8408, 0xFFFF)).to_le_bytes());
        let frame = |b: &[u8]| {
            let mut l = bits(&[0x55, 0x55, 0x55, 0x51, 0xCD]);
            for &x in b {
                l.extend(lsb_bits(SYM[(x >> 4) as usize], 6));
                l.extend(lsb_bits(SYM[(x & 15) as usize], 6));
            }
            pulses(&l, 500)
        };
        let d = is(&frame(&b), "radiohead_ask");
        assert_eq!(
            (d.id.as_str(), val(&d, "to"), val(&d, "payload")),
            ("5", json!(255), json!("686921"))
        );
        b[6] = b'o';
        not(&frame(&b), "radiohead_ask");
    }

    #[test]
    fn rfm69_moteino_packet() {
        let mut b = vec![6, 0x01, 0x02, 0x00, b'T', b':', b'7'];
        b.extend((!crc16(&b, 0x1021, 0x1D0F)).to_be_bytes());
        let frame = |b: &[u8]| {
            pulses(
                &bits(&[&[0xAA, 0xAA, 0xAA, 0x2D, 0x64][..], b].concat()),
                18,
            )
        };
        let d = is(&frame(&b), "rfm69_moteino");
        assert_eq!(
            (d.id.as_str(), val(&d, "to"), val(&d, "message")),
            ("2", json!(1), json!("T:7"))
        );
        b[5] = b';';
        not(&frame(&b), "rfm69_moteino");
    }
}
