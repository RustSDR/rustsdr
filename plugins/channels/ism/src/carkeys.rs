//! Car keys and remote starters (300–434 MHz): Honda / Continental KR5V1X and KR5V2X, Opel Mokka,
//! Alps FWB1U545, Astrostart 2000 / 3000, Audiovox PRO-OE3B / OE4B, Chrysler, Code Alarm FRDPC2002,
//! Compustar 1WG3R, GM ABO1502T, MIC 6SC2, Siemens 5WY72XX, and the KeeLoq HCS361 PIWM and HCS362
//! Manchester modes (shown as `keeloq`, like the PWM mode). Unencrypted counter-based car-alarm
//! remotes are named only (`car_alarm_remote`, see [`car_alarm`]).
//!
//! Receive only, and only what the key sends in the clear and never changes: its ID (where it has a
//! fixed one), the button and the kind of key. Rolling and hopping codes, sequence counters and
//! encrypted parts are never shown, kept or used as an ID, and nothing is decrypted; the burst's
//! pulses are not kept either (see [`rolling`]). Keys without a fixed ID (Code Alarm, MIC 6SC2) show
//! `-`. Each decoder checks the frame's CRC, sum, XOR or a repeated field; Audiovox and Code Alarm
//! have none and need the frame twice in the burst.
//!
//! shortcut: the Ford, Honda (385-bit) and Nidec keys have no check and send one frame per press, so
//! they are listed for identification only; decode them once a check is known.

use crate::decoders::{Decoded, Proto, Timing::*, crc8, hcs_crc, keeloq_fixed, p};
use crate::tpms::line;
use crate::weather::{ANY, Row, after, mc_zerobit, ppm, pwm, take, xor};

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    p(
        "honda_keyfob",
        ANY,
        None,
        Any,
        Some(|p| honda_keyfob(&mc_zerobit(p, 60, 1500))),
    ),
    p(
        "continental_kr5v2x",
        ANY,
        None,
        Any,
        Some(|p| continental(&mc_zerobit(p, 100, 1500))),
    ),
    p("hcs361_piwm", ANY, None, Any, Some(hcs361_piwm)),
    p("hcs362_mc", ANY, None, Any, Some(hcs362_mc)),
    p(
        "opel_mokka",
        ANY,
        None,
        Any,
        Some(|p| opel_mokka(&mc_zerobit(p, 100, 1000))),
    ),
    p(
        "alps_fwb1u545",
        ANY,
        None,
        Any,
        Some(|p| alps(&mc_zerobit(p, 500, 1500))),
    ),
    p(
        "astrostart_2000",
        ANY,
        None,
        Ppm(326, 526),
        Some(|p| astrostart(&ppm(p, 326, 526))),
    ),
    p(
        "audiovox_pro_oe3b",
        ANY,
        None,
        Pwm(445, 895),
        Some(|p| audiovox(&pwm(p, 445, 895, 1368, 1790))),
    ),
    p(
        "chrysler_car_remote",
        ANY,
        None,
        Pwm(350, 700),
        Some(|p| chrysler(&pwm(p, 350, 700, 7350, 4200))),
    ),
    p(
        "code_alarm_frdpc2002",
        ANY,
        None,
        Any,
        Some(|p| code_alarm(&mc_zerobit(p, 550, 1600))),
    ),
    p(
        "compustar_1wg3r",
        ANY,
        None,
        Pwm(708, 1076),
        Some(|p| compustar(&pwm(p, 708, 1076, 1448, 1532))),
    ),
    p(
        "gm_abo1502t",
        ANY,
        None,
        Ppm(300, 500),
        Some(|p| gm(&ppm(p, 300, 500))),
    ),
    p(
        "mic_6sc2",
        ANY,
        None,
        Any,
        Some(|p| mic_6sc2(&mc_zerobit(p, 250, 10_000))),
    ),
    p(
        "siemens_5wy72xx",
        ANY,
        None,
        Any,
        Some(|p| siemens(&mc_zerobit(p, 220, 10_000))),
    ),
    p(
        "car_alarm_remote",
        &[(80, 84)],
        None,
        Pwm(300, 900),
        Some(car_alarm),
    ),
    // Identify only (see the shortcut note at the top).
    p("ford_car_key", &[(90, 240)], None, Pwm(250, 500), None),
    p("honda_car_key", &[(770, 800)], None, Pwm(250, 500), None),
    p("nidec_oucg8d", &[(256, 400)], None, Pwm(250, 500), None),
];

/// Protocols whose frames carry a rolling, encrypted or replayable code: their pulses are not kept.
pub(crate) fn rolling(protocol: &str) -> bool {
    protocol == "keeloq" || PROTOCOLS.iter().any(|x| x.name == protocol)
}

fn be(b: &[u8]) -> u32 {
    b.iter().fold(0, |a, &x| a << 8 | x as u32)
}

/// The names of the set bits (bit 0 first, empty names skipped), joined by `+`.
fn flags(code: u32, names: &[&str]) -> Option<String> {
    let v: Vec<&str> = names
        .iter()
        .enumerate()
        .filter(|&(i, n)| code >> i & 1 == 1 && !n.is_empty())
        .map(|(_, n)| *n)
        .collect();
    (!v.is_empty()).then(|| v.join("+"))
}

/// The buttons whose code list holds `code`, joined by `+`, or the code in hex.
fn listed(code: u8, table: &[(&str, &[u8])]) -> String {
    let v: Vec<&str> = table
        .iter()
        .filter(|(_, c)| c.contains(&code))
        .map(|(n, _)| *n)
        .collect();
    if v.is_empty() {
        format!("{code:02X}")
    } else {
        v.join("+")
    }
}

/// Honda KR5V1X (433.66 / 434.18 MHz) and KR5V2X (313.55 / 314.15 MHz) keyfobs, FSK zero-bit
/// Manchester 60 µs, 150–184 bits: sync EC0F62, packet index, ID 32, event, then a counter and a
/// rolling code (not read), CRC-8 (0x2F, init 0) over the 14 bytes from 62.
fn honda_keyfob(rows: &[Row]) -> Option<Decoded> {
    rows.iter()
        .filter(|r| (150..=184).contains(&r.len()))
        .find_map(|r| {
            let at = after(r, &[0xEC, 0x0F, 0x62], 24)? - 8;
            let b = take(r.get(..at + 120)?, at, 15);
            (crc8(&b[..14], 0x2F) == b[14]).then(|| {
                let event = match b[6] {
                    0x21 => "lock".into(),
                    0x22 => "unlock".into(),
                    0x24 => "trunk".into(),
                    0x27 => "emergency".into(),
                    0x2D => "remote_start".into(),
                    x => format!("{x:02X}"),
                };
                Decoded::new("honda_keyfob", format!("{:08X}", be(&b[2..6]))).cmd(event)
            })
        })
}

/// Continental KR5V2X (Honda 72147-SNA-A01, 313.8 MHz), FSK zero-bit Manchester 100 µs: after the
/// preamble F0F06, ID 32, a byte, button 4, 4 bits, then a sequence and an encrypted part (not
/// read); the 14 bytes XOR to 0.
fn continental(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() >= 132).find_map(|r| {
        let at = after(r, &[0xF0, 0xF0, 0x60], 20)?;
        let b = take(r.get(..at + 112)?, at, 14);
        let (id, button) = (be(&b[..4]), b[5] >> 4);
        if id == 0 || id == u32::MAX || button == 0 || xor(&b) != 0 {
            return None;
        }
        let cmd = match button {
            0x1 => "lock".into(),
            0x3 => "unlock".into(),
            0x9 => "trunk_long".into(),
            0xA => "trunk_or_panic".into(),
            0xB => "panic_long".into(),
            x => format!("{x:X}"),
        };
        Some(Decoded::new("continental_kr5v2x", format!("{id:08X}")).cmd(cmd))
    })
}

/// PIWM: every mark and every gap is one bit, about `t` µs = 1 and `2t` = 0; any other width ends
/// the row.
fn piwm(p: &[u32], t: u32, tol: u32) -> Vec<Row> {
    let mut rows = vec![Row::new()];
    for &w in p {
        match w {
            w if w.abs_diff(t) < tol => rows.last_mut().unwrap().push(true),
            w if w.abs_diff(2 * t) < tol => rows.last_mut().unwrap().push(false),
            _ => rows.push(Row::new()),
        }
    }
    rows.retain(|r| !r.is_empty());
    rows
}

/// Serial set and not every bit 1: the CRC alone (2 bits) lets too much noise through.
fn keeloq_plausible(bits: &[bool]) -> bool {
    bits[32..60].contains(&true) && !bits[..64].iter().all(|&b| b)
}

/// KeeLoq HCS361 in PIWM mode (2500 or 5000 bit/s, T = 400 or 200 µs): a preamble 1010…10 of 12
/// bits, a header, then 67 bits LSB first as in PWM mode (32-bit hopping code, not read; serial 28,
/// buttons, battery low, 2-bit CRC, also accepted with the battery bit flipped as the encoder may
/// set it late).
fn hcs361_piwm(p: &[u32]) -> Option<Decoded> {
    [(400, 140), (200, 70)].into_iter().find_map(|(t, tol)| {
        let rows = piwm(p, t, tol);
        rows.windows(2).find_map(|w| {
            let (pre, bits) = (&w[0], &w[1]);
            let pre_ok = pre.len() >= 12
                && pre[pre.len() - 12..]
                    .iter()
                    .enumerate()
                    .all(|(i, &b)| b == (i % 2 == 0));
            if !pre_ok || bits.len() != 67 || !keeloq_plausible(bits) {
                return None;
            }
            let crc = [bits[65], bits[66]];
            let mut flipped = bits[..65].to_vec();
            flipped[64] = !flipped[64];
            (hcs_crc(&bits[..65]) == crc || hcs_crc(&flipped) == crc)
                .then(|| keeloq_fixed(bits, "HCS361"))
        })
    })
}

/// KeeLoq HCS362 in Manchester mode (214 µs half-bits, high-low = 1): 12 short pulses, a sync gap,
/// a start bit 1, 69 bits LSB first (hopping code 32, not read; serial 28, buttons, battery low,
/// 2-bit CRC, a 2-bit queue count, not read), then a coding violation.
fn hcs362_mc(p: &[u32]) -> Option<Decoded> {
    let l = line(p, 214.0, false)?;
    (11..l.len().saturating_sub(140)).find_map(|i| {
        // The start bit after at least 3 low chips that follow the preamble's 1010….
        let mut z = i;
        while z > 0 && !l[z - 1] {
            z -= 1;
        }
        let pre = l.get(z.checked_sub(8)?..z)?;
        if !(l[i]
            && !l[i + 1]
            && i - z >= 3
            && pre.iter().enumerate().all(|(k, &b)| b == (k % 2 == 1)))
        {
            return None;
        }
        let bits: Vec<bool> = l[i + 2..]
            .as_chunks::<2>()
            .0
            .iter()
            .take_while(|c| c[0] != c[1])
            .map(|c| c[0])
            .take(69)
            .collect();
        (bits.len() == 69
            && keeloq_plausible(&bits)
            && hcs_crc(&bits[..65]) == [bits[65], bits[66]])
        .then(|| keeloq_fixed(&bits, "HCS362"))
    })
}

/// Opel Mokka key (HITAG AES type), FSK zero-bit Manchester 100 µs, a 268-bit row: 88 zeros, then
/// twice [start 1, key ID 11, event 5, encrypted payload 64 (not read), end 1] with 15 zeros
/// between. Both key IDs must agree and not be 0. Event 26 = lock or unlock, 3 = the periodic
/// proximity frame.
fn opel_mokka(rows: &[Row]) -> Option<Decoded> {
    let field =
        |r: &Row, at: usize, n: usize| r[at..at + n].iter().fold(0u32, |a, &b| a << 1 | b as u32);
    rows.iter()
        .filter(|r| r.len() == 268 && !r[..88].contains(&true))
        .find_map(|r| {
            let id = field(r, 90, 11);
            if id == 0 || field(r, 187, 11) != id || !r[89] || !r[186] {
                return None;
            }
            let cmd = match field(r, 101, 5) {
                26 => "lock_or_unlock".into(),
                3 => "proximity".into(),
                x => x.to_string(),
            };
            Some(Decoded::new("opel_mokka", id.to_string()).cmd(cmd))
        })
}

/// Alps FWB1U545 (Honda OEM), FSK zero-bit Manchester 500 µs, one 76-bit row: 55, ID 32, button
/// byte, its copy, then a sequence number (not read) and 4 bits.
fn alps(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() == 76).find_map(|r| {
        let b = take(r, 0, 9);
        let id = be(&b[1..5]);
        if b[0] != 0x55 || b[5] != b[6] || id == 0 || id == u32::MAX {
            return None;
        }
        let cmd = match b[5] >> 4 {
            0xE => "lock".into(),
            0xC => "panic".into(),
            0x5 => "panic_held".into(),
            0x1 => "unlock".into(),
            x => format!("{x:X}"),
        };
        Some(Decoded::new("alps_fwb1u545", format!("{id:08X}")).cmd(cmd))
    })
}

/// Astrostart 2000 / 3000 remote starter (372.4 MHz), OOK PPM (gap 326 µs = 0, 526 µs = 1), 52
/// bits: button, its complement, ID 32, then the 4-bit sum of the ID's nibbles. Several codes per
/// button (the starter's two serial numbers and button pairs).
fn astrostart(rows: &[Row]) -> Option<Decoded> {
    const BUTTONS: &[(&str, &[u8])] = &[
        ("lock", &[0x2B, 0x03, 0x27, 0x0F, 0x35, 0x37]),
        ("panic", &[0x1F, 0x35, 0x0D, 0x25, 0x15, 0x2D]),
        ("start", &[0x13, 0x37, 0x2D, 0x33, 0x3D, 0x3B]),
        ("stop", &[0x2F, 0x0D, 0x33, 0x03, 0x1D, 0x17]),
        ("trunk", &[0x23, 0x25, 0x3D, 0x1D, 0x27, 0x07]),
        ("unlock", &[0x0B, 0x15, 0x3B, 0x17, 0x07, 0x0F]),
        ("multiple", &[0x3F]),
    ];
    rows.iter().filter(|r| r.len() == 52).find_map(|r| {
        let b = take(r, 0, 7);
        let sum = b[2..6]
            .iter()
            .map(|&x| (x >> 4) + (x & 0xF))
            .fold(0u8, u8::wrapping_add)
            & 0xF;
        (b[0] == !b[1] && sum == b[6] >> 4).then(|| {
            Decoded::new("astrostart_2000", format!("{:08X}", be(&b[2..6])))
                .cmd(listed(b[0], BUTTONS))
        })
    })
}

/// Audiovox PRO-OE3B / PRO-OE4B (302.9–303.4 MHz), OOK PWM (445 µs mark = 1, 895 µs = 0), 25 bits
/// inverted: ID 16, then button flags in bits 0, 2, 4, 6 of the third byte (lock, unlock, option,
/// trunk) with the bits between set. No check: the frame must come twice.
fn audiovox(rows: &[Row]) -> Option<Decoded> {
    let r = rows
        .iter()
        .find(|r| r.len() == 25 && rows.iter().filter(|x| x == r).count() >= 2)?;
    let raw = take(r, 0, 3);
    let id = !be(&raw[..2]) & 0xFFFF;
    if raw[2] & 0xAA != 0 || id == 0 || id == 0xFFFF {
        return None;
    }
    let cmd = flags(
        !raw[2] as u32,
        &["lock", "", "unlock", "", "option", "", "trunk"],
    )?;
    Some(Decoded::new("audiovox_pro_oe3b", format!("{id:04X}")).cmd(cmd))
}

/// Chrysler / Jeep / Dodge key (315 MHz), OOK PWM (350 µs mark = 1, 700 µs = 0): the last 48 bits
/// of a packet (dropping the last bit of a 49-bit one), inverted, each byte bit-reversed: ID 32,
/// button bits (unlock, lock, panic), a several-buttons flag, then the byte sum of the first 5.
fn chrysler(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() >= 48).find_map(|r| {
        let at = r.len().saturating_sub(49);
        let b: Vec<u8> = take(r, at, 6).iter().map(|x| (!x).reverse_bits()).collect();
        let sum: u32 = b[..5].iter().map(|&x| x as u32).sum();
        if sum & 0xFF != b[5] as u32 || sum == 0 || sum == 0xFF * 5 {
            return None;
        }
        let cmd = flags((b[4] >> 4) as u32, &["unlock", "lock", "panic"])?;
        // The several-buttons flag must agree with the buttons.
        (cmd.contains('+') == (b[4] & 4 != 0))
            .then(|| Decoded::new("chrysler_car_remote", format!("{:08X}", be(&b[..4]))).cmd(cmd))
    })
}

/// Code Alarm FRDPC2002, OOK zero-bit Manchester 550 µs, 60 bits: 16 zero bits, 3 bits, button
/// flags 4, then a rolling code (not read; the key has no fixed ID, so `-`). No check: the frame must
/// come twice.
fn code_alarm(rows: &[Row]) -> Option<Decoded> {
    const BUTTONS: &[(&str, &[u8])] = &[
        ("multiple", &[0x7]),
        ("lock", &[0x6, 0x4]),
        ("panic", &[0x1, 0x3]),
        ("start", &[0x0, 0x3]),
        ("unlock", &[0x5, 0x4]),
    ];
    let r = rows
        .iter()
        .find(|r| r.len() == 60 && rows.iter().filter(|x| x == r).count() >= 2)?;
    let b = take(r, 19, 5);
    let sum: u32 = b.iter().map(|&x| x as u32).sum();
    (!r[..16].contains(&true) && sum != 0 && sum < 0xFF * 5)
        .then(|| Decoded::new("code_alarm_frdpc2002", "-".into()).cmd(listed(b[0] >> 4, BUTTONS)))
}

/// Compustar 1WG3R-SH / 1WAMR-1900 remote starter, OOK PWM (708 µs mark = 1, 1076 µs = 0), 35+
/// bits: ID 16, 111, the button byte inverted, the button byte, 0. Bit 7 of the button is the
/// remote's secondary mode; the other bits map to several button sets.
fn compustar(rows: &[Row]) -> Option<Decoded> {
    const BUTTONS: &[(&str, &[u8])] = &[
        (
            "lock",
            &[
                0x03, 0x05, 0x09, 0x0B, 0x0D, 0x0F, 0x1F, 0x17, 0x13, 0x15, 0x19, 0x1B, 0x1D,
            ],
        ),
        ("panic", &[0x18]),
        (
            "start",
            &[
                0x09, 0x0A, 0x0C, 0x0B, 0x0E, 0x0D, 0x04, 0x1F, 0x08, 0x19, 0x1A, 0x1C, 0x1B, 0x1E,
                0x1D, 0x12,
            ],
        ),
        (
            "trunk",
            &[
                0x05, 0x06, 0x0C, 0x0E, 0x0D, 0x1F, 0x17, 0x02, 0x15, 0x16, 0x1C, 0x1E, 0x1D, 0x08,
                0x14,
            ],
        ),
        (
            "unlock",
            &[
                0x03, 0x06, 0x0A, 0x0B, 0x0E, 0x1F, 0x07, 0x17, 0x13, 0x16, 0x1A, 0x1B, 0x1E,
            ],
        ),
        (
            "long_press",
            &[
                0x23, 0x31, 0x13, 0x16, 0x17, 0x1A, 0x1B, 0x1E, 0x15, 0x1C, 0x1D, 0x08, 0x14, 0x19,
                0x12,
            ],
        ),
    ];
    rows.iter().filter(|r| r.len() >= 35).find_map(|r| {
        let b = take(r, 0, 5);
        let id = be(&b[..2]);
        let inv = b[2] << 3 | b[3] >> 5;
        let button = b[3] << 3 | b[4] >> 5;
        if b[2] & 0xE0 != 0xE0 || b[4] & 1 != 0 || id == 0 || id == 0xFFFF || !inv != button {
            return None;
        }
        let mut cmd = listed(button & 0x7F, BUTTONS);
        if button & 0x80 != 0 {
            cmd += "+secondary";
        }
        Some(Decoded::new("compustar_1wg3r", format!("{id:04X}")).cmd(cmd))
    })
}

/// GM ABO1502T key (314.9 MHz), OOK PPM (gap 300 µs = 0, 500 µs = 1), the last 113 bits of a row
/// after a long wake-up: FF, a byte, check nibble + button 4 (nibbles sum to 0 mod 16), ID 32, then a
/// sequence and an encrypted part (not read); bytes 1–13 sum to 0 mod 256.
fn gm(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() >= 113).find_map(|r| {
        let b = take(r, r.len() - 113, 14);
        let nib = (b[2] >> 4) as u32 + (b[2] & 0xF) as u32;
        let sum: u32 = b[1..].iter().map(|&x| x as u32).sum();
        if b[0] != 0xFF || nib == 0 || nib & 0xF != 0 || sum == 0 || sum & 0xFF != 0 {
            return None;
        }
        let cmd = match b[2] & 7 {
            1 => "unlock".into(),
            2 => "lock".into(),
            3 => "trunk".into(),
            4 => "panic".into(),
            x => x.to_string(),
        };
        Some(Decoded::new("gm_abo1502t", format!("{:08X}", be(&b[3..7]))).cmd(cmd))
    })
}

/// MIC 6SC2 key (CMGU, CDFA; 315 MHz), OOK zero-bit Manchester 250 µs, up to 88 bits: 5554, then
/// bytes sent LSB first: an encrypted part 32 (not read), button 4, 4 bits, a sequence 16 (not
/// read), and a byte that makes bytes 2–10 XOR to 0. No fixed ID, so `-`.
fn mic_6sc2(rows: &[Row]) -> Option<Decoded> {
    // The slicer may add a bit after a final 0.
    rows.iter()
        .filter(|r| (81..=89).contains(&r.len()))
        .find_map(|r| {
            let b = take(r, 0, 11);
            if b[0] != 0x55 || b[1] != 0x54 || xor(&b[2..]) != 0 || b[2..].iter().all(|&x| x == 0) {
                return None;
            }
            let cmd = match b[6].reverse_bits() & 0xF {
                1 => "unlock".into(),
                2 => "lock".into(),
                3 => "trunk".into(),
                4 => "panic".into(),
                x => format!("{x:X}"),
            };
            Some(Decoded::new("mic_6sc2", "-".into()).cmd(cmd))
        })
}

/// Siemens 5WY72XX (DaimlerChrysler, 315 MHz), OOK zero-bit Manchester 220 µs: after 6001, 12 bytes
/// little endian: ID 32, button flags 8 (lock, unlock, trunk, panic, left door, right door), then a
/// sequence and an encrypted part (not read); all 12 XOR to 0.
fn siemens(rows: &[Row]) -> Option<Decoded> {
    rows.iter().filter(|r| r.len() >= 113).find_map(|r| {
        let at = after(r, &[0x60, 0x01], 16)?;
        let b = take(r.get(..at + 96)?, at, 12);
        let sum: u32 = b.iter().map(|&x| x as u32).sum();
        if sum == 0 || sum == 0xFF * 12 || xor(&b) != 0 {
            return None;
        }
        let cmd = flags(
            b[4] as u32,
            &[
                "lock",
                "unlock",
                "trunk",
                "panic",
                "left_door",
                "right_door",
            ],
        )
        .unwrap_or_else(|| format!("{:02X}", b[4]));
        let id = format!("{:02X}{:02X}{:02X}{:02X}", b[3], b[2], b[1], b[0]);
        Some(Decoded::new("siemens_5wy72xx", id).cmd(cmd))
    })
}

/// An unencrypted counter-based car-alarm remote (433.92 MHz OOK PWM, no preamble): about 41 bits
/// of 4 chips each, 1 = a 3-chip mark, 0 = a 1-chip mark. Its bits are a random part and counters,
/// so only that the burst has this shape is returned: the name, ID `-`, nothing read from the bits.
/// shortcut: the bit count (40–42), bit period (600–4000 µs) and tolerances (period ±20 %, marks
/// ±1/8 bit) come from the published description, not a capture; tighten them on a real capture.
fn car_alarm(p: &[u32]) -> Option<Decoded> {
    let (last, body) = p.as_chunks::<2>().0.split_last()?;
    let mut per: Vec<u32> = body.iter().map(|b| b[0] + b[1]).collect();
    per.sort_unstable();
    let t = *per.get(per.len() / 2)?;
    // The mark is k quarters of the bit, within an eighth.
    let quarters = |m: u32, k: u32| (m * 8).abs_diff(2 * k * t) <= t;
    let marks = || body.iter().map(|b| b[0]).chain([last[0]]);
    let (mut short, mut long): (Vec<u32>, Vec<u32>) = marks().partition(|&m| 2 * m < t);
    short.sort_unstable();
    long.sort_unstable();
    let (s, l) = (*short.get(short.len() / 2)?, *long.get(long.len() / 2)?);
    // 3:1, not the 2:1 of the many 1/3–2/3 PWM remotes, whose marks also land within an eighth.
    let ok = (600..=4000).contains(&t)
        && body.iter().all(|b| (b[0] + b[1]).abs_diff(t) * 5 <= t)
        && marks().all(|m| quarters(m, 1) || quarters(m, 3))
        && (5 * s..=8 * s).contains(&(2 * l));
    ok.then(|| Decoded::new("car_alarm_remote", "-".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::{
        route,
        synth::{bits_of, hcs300_bits},
        tests::END,
    };
    use crate::tpms::synth::{bits, mca, pulses};
    use serde_json::json;

    fn dec(p: &[u32]) -> Option<Decoded> {
        let mut q = p.to_vec();
        *q.last_mut().unwrap() = END;
        route(&q, &[], &Default::default())
    }

    fn got(p: &[u32], proto: &str, id: &str, cmd: &str) {
        let d = dec(p).unwrap_or_else(|| panic!("no decode for {proto}"));
        assert_eq!(
            (d.protocol, d.id.as_str(), d.cmd.as_deref()),
            (proto, id, Some(cmd))
        );
        assert!(d.values.is_empty(), "{d:?}");
    }

    /// A zero-bit Manchester row (its first bit is the implied 0) as pulses at `t` µs a half-bit.
    fn mc(row: &[bool], t: u32) -> Vec<u32> {
        assert!(!row[0]);
        pulses(&mca(row), t)
    }

    /// The implied 0, then the bytes.
    fn zb(b: &[u8]) -> Vec<bool> {
        let mut r = vec![false];
        r.extend(bits(b));
        r
    }

    /// PWM: 1 = a `one` µs mark, 0 = `zero`, each with a `gap`; the last gap becomes `end`.
    fn pwm_row(r: &[bool], one: u32, zero: u32, gap: u32, end: u32) -> Vec<u32> {
        let mut p: Vec<u32> = r
            .iter()
            .flat_map(|&b| [if b { one } else { zero }, gap])
            .collect();
        *p.last_mut().unwrap() = end;
        p
    }

    /// PPM: 200 µs marks, gap `short` = 0, `long` = 1, then a last mark and the end gap.
    fn ppm_row(r: &[bool], short: u32, long: u32) -> Vec<u32> {
        let mut p: Vec<u32> = r
            .iter()
            .flat_map(|&b| [200, if b { long } else { short }])
            .collect();
        p.extend([200, END]);
        p
    }

    /// Two copies of a frame in one burst, `gap` µs apart.
    fn twice(f: &[u32], gap: u32) -> Vec<u32> {
        let mut p = f.to_vec();
        *p.last_mut().unwrap() = gap;
        p.extend(f);
        p
    }

    #[test]
    fn honda_keyfob_crc() {
        let mut b = vec![
            0x62, 0x08, 0x12, 0x34, 0x56, 0x78, 0x22, 0x00, 0x01, 0x23, 0xDE, 0xAD, 0xBE, 0xEF,
        ];
        b.push(crc8(&b, 0x2F));
        let mut f = vec![0x55, 0x55, 0x55, 0xEC, 0x0F];
        f.extend(&b);
        got(&mc(&zb(&f), 60), "honda_keyfob", "12345678", "unlock");
        f[12] ^= 1;
        assert!(honda_keyfob(&mc_zerobit(&mc(&zb(&f), 60), 60, 1500)).is_none());
    }

    #[test]
    fn continental_xor() {
        let mut b = vec![
            0x1A, 0x2B, 0x3C, 0x4D, 0x00, 0x10, 0x00, 0x01, 0x02, 0xCA, 0xFE, 0xBA, 0xBE,
        ];
        b.push(xor(&b));
        let mut row = zb(&[0x55, 0x55]);
        row.extend(&bits(&[0xF0, 0xF0, 0x60])[..20]);
        row.extend(bits(&b));
        row.extend([true, false, true, false]);
        got(&mc(&row, 100), "continental_kr5v2x", "1A2B3C4D", "lock");
        let n = row.len();
        row[n - 10] ^= true;
        assert!(continental(&mc_zerobit(&mc(&row, 100), 100, 1500)).is_none());
    }

    /// An HCS361 / HCS362 frame: the first 65 bits of the PWM synth, then the CRC.
    fn hcs_bits(serial: u32, buttons: u8) -> Vec<bool> {
        let mut b = hcs300_bits(0xCAFE_F00D, serial, buttons, false, false)[..65].to_vec();
        b.extend(hcs_crc(&b));
        b
    }

    fn keeloq_is(p: &[u32], serial: &str, button: &str, model: &str) {
        let d = dec(p).unwrap_or_else(|| panic!("no decode for {model}"));
        assert_eq!(
            (
                d.protocol,
                d.id.as_str(),
                d.channel.as_deref(),
                d.cmd.as_deref()
            ),
            ("keeloq", serial, Some(button), None)
        );
        assert_eq!(
            (d.values["model"].clone(), d.values["battery_low"].clone()),
            (json!(model), json!(false))
        );
        assert!(!d.values.contains_key("repeat"), "{d:?}");
    }

    #[test]
    fn hcs361_piwm_fixed_part() {
        // A wake-up mark, the 1010… preamble from a gap, the header gap, the data from a mark.
        let frame = |bits: &[bool], t: u32| {
            let mut p = vec![10 * t];
            p.extend((0..12).map(|i| if i % 2 == 0 { t } else { 2 * t }));
            p.push(10 * t);
            p.extend(bits.iter().map(|&b| if b { t } else { 2 * t }));
            p.push(END);
            p
        };
        for t in [400, 200] {
            keeloq_is(
                &frame(&hcs_bits(0x0AB_CDEF, 0b0010), t),
                "0ABCDEF",
                "1",
                "HCS361",
            );
        }
        // The CRC with the battery bit set late is accepted too.
        let mut b = hcs_bits(0x765_4321, 0b0100);
        b[64] = true;
        let d = hcs361_piwm(&frame(&b, 400)).unwrap();
        assert_eq!(
            (
                d.id.as_str(),
                d.channel.as_deref(),
                d.values["battery_low"].clone()
            ),
            ("7654321", Some("2"), json!(true))
        );
        // A CRC that fits neither reading.
        let mut b = hcs_bits(0x765_4321, 0b0100);
        let mut late = b[..65].to_vec();
        late[64] = true;
        let wrong = [[false, false], [false, true], [true, false], [true, true]];
        let wrong = wrong
            .into_iter()
            .find(|&c| c != hcs_crc(&b[..65]) && c != hcs_crc(&late))
            .unwrap();
        b[65..].copy_from_slice(&wrong);
        assert!(hcs361_piwm(&frame(&b, 400)).is_none());
    }

    #[test]
    fn hcs362_manchester_fixed_part() {
        let frame = |bits: &[bool]| {
            let mut l = [true, false].repeat(12);
            l.extend([false; 10]);
            l.extend([true, false]);
            l.extend(mca(bits));
            l.extend([false, false]);
            pulses(&l, 214)
        };
        let mut b = hcs_bits(0x0F0_0BA5, 0b1000);
        b.extend([true, false]);
        keeloq_is(&frame(&b), "0F00BA5", "4", "HCS362");
        b[66] ^= true;
        assert!(hcs362_mc(&frame(&b)).is_none());
    }

    #[test]
    fn opel_mokka_key_id_twice() {
        // An example frame: 88 zeros, then the two copies.
        let copy = "1 10000110010 11010 0000010100011111101001100000010100101011001000011100100101010110 1";
        let s = format!("{} {copy} {} {copy}", "0".repeat(89), "0".repeat(15));
        let mut row: Vec<bool> = s
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c == '1')
            .collect();
        assert_eq!(row.len(), 268);
        got(&mc(&row, 100), "opel_mokka", "1074", "lock_or_unlock");
        row[195] ^= true;
        assert!(opel_mokka(&mc_zerobit(&mc(&row, 100), 100, 1000)).is_none());
    }

    #[test]
    fn alps_button_copy() {
        let mut f = vec![0x55, 0x1A, 0x2B, 0x3C, 0x4D, 0xE0, 0xE0, 0x12, 0x34];
        let row = |f: &[u8]| {
            let mut r = bits(f);
            r.extend([true, false, true, true]);
            r
        };
        got(&mc(&row(&f), 500), "alps_fwb1u545", "1A2B3C4D", "lock");
        f[6] = 0x10;
        assert!(alps(&mc_zerobit(&mc(&row(&f), 500), 500, 1500)).is_none());
    }

    #[test]
    fn astrostart_id_sum() {
        let id = [0x12, 0x34, 0x56, 0x78];
        let sum = id.iter().map(|&x| (x >> 4) + (x & 0xF)).sum::<u8>() & 0xF;
        let row = |button: u8, sum: u8| {
            let mut r = bits(&[button, !button]);
            r.extend(bits(&id));
            r.extend(bits_of(sum as u64, 4));
            r
        };
        got(
            &ppm_row(&row(0x13, sum), 326, 526),
            "astrostart_2000",
            "12345678",
            "start",
        );
        got(
            &ppm_row(&row(0x37, sum), 326, 526),
            "astrostart_2000",
            "12345678",
            "lock+start",
        );
        assert!(astrostart(&ppm(&ppm_row(&row(0x13, sum ^ 1), 326, 526), 326, 526)).is_none());
    }

    #[test]
    fn audiovox_needs_two_frames() {
        let mut r: Vec<bool> = bits(&[0x12, 0x34, 0xAA | 0x01 | 0x40])
            .iter()
            .map(|b| !b)
            .collect();
        r.push(false);
        let f = pwm_row(&r, 445, 895, 450, END);
        got(&twice(&f, 3000), "audiovox_pro_oe3b", "1234", "lock+trunk");
        assert!(audiovox(&pwm(&f, 445, 895, 1368, 1790)).is_none());
    }

    #[test]
    fn chrysler_sum() {
        let frame = |b4: u8, bad: bool| {
            let mut b = vec![0x1A, 0x2B, 0x3C, 0x4D, b4];
            b.push(b.iter().fold(0u8, |a, &x| a.wrapping_add(x)) ^ bad as u8);
            let mut r: Vec<bool> = bits(&b.iter().map(|x| !x.reverse_bits()).collect::<Vec<u8>>());
            r.push(true);
            pwm_row(&r, 350, 700, 500, END)
        };
        got(
            &frame(0x20, false),
            "chrysler_car_remote",
            "1A2B3C4D",
            "lock",
        );
        got(
            &frame(0x34, false),
            "chrysler_car_remote",
            "1A2B3C4D",
            "unlock+lock",
        );
        assert!(
            dec(&frame(0x30, false)).is_none(),
            "several buttons without the flag"
        );
        assert!(dec(&frame(0x20, true)).is_none());
    }

    #[test]
    fn code_alarm_button_only() {
        let mut r = vec![false; 19];
        r.extend(bits_of(0b0110, 4));
        r.extend(bits_of(0x1_2345_6789, 37));
        let f = mc(&r, 550);
        got(&twice(&f, 5000), "code_alarm_frdpc2002", "-", "lock");
        assert!(code_alarm(&mc_zerobit(&f, 550, 1600)).is_none());
    }

    #[test]
    fn compustar_inverted_button() {
        let frame = |button: u8, inv: u8| {
            let mut r = bits(&[0x12, 0x34]);
            r.extend([true; 3]);
            r.extend(bits(&[inv, button]));
            r.push(false);
            pwm_row(&r, 708, 1076, 400, END)
        };
        got(&frame(0x18, !0x18), "compustar_1wg3r", "1234", "panic");
        got(
            &frame(0x98, !0x98),
            "compustar_1wg3r",
            "1234",
            "panic+secondary",
        );
        assert!(dec(&frame(0x18, !0x19)).is_none());
    }

    #[test]
    fn gm_sums() {
        let frame = |bad: u8| {
            let mut b = vec![
                0xFF, 0x5A, 0xE2, 0x1A, 0x2B, 0x3C, 0x4D, 0x00, 0x00, 0x07, 0xAB, 0xCD, 0xEF,
            ];
            b.push(0u8.wrapping_sub(b[1..].iter().fold(0u8, |a, &x| a.wrapping_add(x))) ^ bad);
            let mut r = bits(&[0xFF, 0xFF, 0xFF]);
            r.extend(bits(&b));
            r.push(false);
            ppm_row(&r, 300, 500)
        };
        got(&frame(0), "gm_abo1502t", "1A2B3C4D", "lock");
        assert!(gm(&ppm(&frame(1), 300, 500)).is_none());
    }

    #[test]
    fn mic_6sc2_button_only() {
        let mut b = vec![
            0x55,
            0x54,
            0xDE,
            0xAD,
            0xBE,
            0xEF,
            0x02u8.reverse_bits(),
            0x12,
            0x34,
            0x56,
        ];
        b.push(xor(&b[2..]));
        got(&mc(&bits(&b), 250), "mic_6sc2", "-", "lock");
        b[3] ^= 1;
        assert!(mic_6sc2(&mc_zerobit(&mc(&bits(&b), 250), 250, 10_000)).is_none());
    }

    #[test]
    fn siemens_xor() {
        let mut b = vec![
            0x4D, 0x3C, 0x2B, 0x1A, 0x03, 0x00, 0x42, 0xDE, 0xAD, 0xBE, 0xEF,
        ];
        b.push(xor(&b));
        let mut f = vec![0x55; 4];
        f.extend([0x60, 0x01]);
        f.extend(&b);
        got(
            &mc(&zb(&f), 220),
            "siemens_5wy72xx",
            "1A2B3C4D",
            "lock+unlock",
        );
        f[10] ^= 0x10;
        assert!(siemens(&mc_zerobit(&mc(&zb(&f), 220), 220, 10_000)).is_none());
    }

    #[test]
    fn pulses_of_car_keys_are_not_kept() {
        assert!(
            rolling("keeloq")
                && rolling("siemens_5wy72xx")
                && rolling("ford_car_key")
                && rolling("car_alarm_remote")
                && !rolling("nexus")
        );
    }

    /// 41 bits, 4 chips each at `chip` µs: 1 = 3-chip mark, 0 = 1-chip mark, no preamble.
    fn alarm(n: usize, chip: u32) -> Vec<u32> {
        crate::decoders::synth::counter_alarm(&bits_of(0x0C_2B1E_D5F3_u64, n), chip)
    }

    #[test]
    fn car_alarm_named_only() {
        for chip in [250, 400, 700] {
            let d = dec(&alarm(41, chip)).unwrap_or_else(|| panic!("{chip}"));
            assert_eq!((d.protocol, d.id.as_str()), ("car_alarm_remote", "-"));
            assert!(
                d.channel.is_none() && d.cmd.is_none() && d.values.is_empty(),
                "{d:?}"
            );
        }
        // Repeats in one burst: each copy named, nothing else.
        let p = twice(&alarm(41, 400), 8_000);
        let all = crate::decoders::decode_all(&p, &[], &Default::default());
        assert!(
            all.len() == 2
                && all
                    .iter()
                    .all(|d| d.protocol == "car_alarm_remote" && d.id == "-"),
            "{all:?}"
        );
        // The pulse-list tool names it but shows no bits.
        let text = crate::tools::check(
            &p.iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(" "),
        );
        assert!(
            text.contains("car_alarm_remote") && !text.contains("Bits"),
            "{text}"
        );
    }

    #[test]
    fn car_alarm_needs_its_shape() {
        // Too few bits, or marks of 1/3 and 2/3 of the bit, or a sync mark in front.
        assert!(dec(&alarm(30, 400)).is_none_or(|d| d.protocol != "car_alarm_remote"));
        let thirds: Vec<u32> = alarm(41, 400)
            .iter()
            .map(|&v| match v {
                1200 => 800,
                400 => 400,
                x => x,
            })
            .collect();
        assert!(car_alarm(&thirds).is_none());
        let mut synced = vec![400, 12_000];
        synced.extend(alarm(40, 400));
        assert!(car_alarm(&synced).is_none());
        // A learning-code remote (24 bits of the same 1:3 marks, then its sync) stays itself.
        let d = dec(&crate::decoders::synth::chip(&bits_of(0xA5C3E7, 24), 320)).unwrap();
        assert_eq!(d.protocol, "ev1527");
    }
}
