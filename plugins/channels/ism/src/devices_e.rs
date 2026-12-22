//! Smoke alarms, alarm remotes, blind remotes, the MC145026 encoder chip and the OWL CM180i (433.92
//! MHz OOK): Flamingo FA20RF / FA21RF smoke alarms, Atlantic / Meiantech alarm keyfobs (also sold
//! as Aidebao and PB-403R), Rohrmotor24 and Romotec blind remotes, any remote built on the Motorola
//! MC145026 encoder, and the three-phase OWL CM180i energy monitor.
//!
//! Ported from: the FA20RF, FA21RF, Meiantech, Romotec and Rohrmotor24 timings, frame shapes, field
//! layouts and example frames are those of pimatic/rfcontroljs (GPL-3.0, © the pimatic
//! contributors, `src/protocols/alarm1.coffee`, `alarm2.coffee`, `switch29.coffee`,
//! `shutter3.coffee`, `shutter4.coffee`); the MC145026 frame is the one in the chip's data sheet
//! (trits as pulse pairs, each word sent twice with three data periods between); the OWL CM180i
//! layout is rtl_433's (GPL-2.0-or-later, © Benjamin Larsson and contributors,
//! `src/devices/oregon_scientific.c`).
//!
//! The FA20RF, Meiantech, Romotec / Rohrmotor24 and CM180i frames carry no check of their own: they
//! pass strict gates (exact pulse counts, timing windows, fixed footers, the command tables) and
//! carry `unchecked: true`. MC145026 words must come twice, equal, as the chip sends them.
//!
//! shortcut: Romotec and Rohrmotor24 send the same frame and are shown as `rohrmotor24`; the
//! Meiantech decoder knows only the keyfob's seven commands, so the family's PIR and door sensors
//! are not decoded. Revisit both with captures.

use crate::decoders::{Decoded, Proto, Timing::*, p};
use crate::gates::{Pat, bits, near, sl};
use crate::weather::{ANY, Row, after, mc_zerobit, take};
use serde_json::json;

/// Tried after every other decoder.
pub static PROTOCOLS: &[Proto] = &[
    p(
        "flamingo_fa20rf",
        &[(52, 52)],
        Some((2000, 12_000)),
        Ppm(1400, 2750),
        Some(fa20rf),
    ),
    p("meiantech", &[(74, 2048)], None, Any, Some(meiantech)),
    p(
        "rohrmotor24",
        &[(82, 2048)],
        Some((4500, 6500)),
        Pwm(360, 725),
        Some(rohrmotor24),
    ),
    p("mc145026", &[(72, 2048)], None, Any, Some(mc145026)),
    p(
        "owl_cm180i",
        ANY,
        None,
        Any,
        Some(|p| owl_cm180i(&mc_zerobit(p, 440, 2400))),
    ),
];

fn unchecked(d: Decoded) -> Decoded {
    d.value("unchecked", json!(true))
}

/// Flamingo FA20RF / FA21RF smoke alarm: an ≈ 8 ms start mark and an ≈ 800 µs gap, 24 bits as
/// an ≈ 800 µs mark then a gap of ≈ 1400 µs (0) or ≈ 2750 µs (1), a stop mark and a ≥ 13 ms gap.
/// The 24 bits are the alarm's code; a frame means the alarm sounds.
fn fa20rf(p: &[u32]) -> Option<Decoded> {
    const PATS: [Pat; 2] = [(800, 1400, 300, 450), (800, 2750, 300, 700)];
    (p.len() == 52
        && p[0] >= 2000
        && near(p[1], 800, 400)
        && near(p[50], 800, 300)
        && p[51] >= 4000)
        .then_some(())?;
    let v = bits(&p[2..], 24, &PATS, false)?;
    Some(unchecked(
        Decoded::new("flamingo_fa20rf", format!("{v:06X}")).cmd("alarm"),
    ))
}

/// Atlantic / Meiantech alarm keyfob (PB-403R): 73 symbols, one per mark and gap (≈ 400 µs = 0,
/// ≈ 800 µs = 1), then a ≈ 4 ms gap. Symbols 0–48 are the remote's code, 49–72 the command (one of
/// seven fixed patterns).
fn meiantech(p: &[u32]) -> Option<Decoded> {
    const CMDS: [(u32, &str); 7] = [
        (0b011001010101100101101010, "arm"),
        (0b010101100101100101011001, "panic"),
        (0b100101010101100110011010, "disarm"),
        (0b010110010101100101010110, "home"),
        (0b101001010101100110101010, "group 1"),
        (0b100110010101100110010110, "group 2"),
        (0b101010010101100110100110, "group 3"),
    ];
    if p.len() < 74 || p[73] < 3000 {
        return None;
    }
    let v = p[..73].iter().try_fold(0u128, |v, &w| {
        let b = if near(w, 404, 150) {
            0
        } else if near(w, 804, 200) {
            1
        } else {
            return None;
        };
        Some(v << 1 | b)
    })?;
    let cmd = CMDS.iter().find(|c| c.0 as u128 == v & 0xFF_FFFF)?.1;
    Some(unchecked(
        Decoded::new("meiantech", format!("{:013X}", v >> 24)).cmd(cmd),
    ))
}

/// Rohrmotor24 and Romotec blind remotes: a ≈ 5.5 ms start mark and ≈ 1.5 ms gap, 39 bits as
/// (mark, gap) (≈ 360, ≈ 725) = 0, (≈ 725, ≈ 360) = 1, a last bit in the closing mark and a ≥ 5 ms
/// gap. Id 28 bits, channel 4 (0 = all), a flag bit, then a 6-bit command code that together with
/// the flag and the last bit must be one of the remotes' six commands.
fn rohrmotor24(p: &[u32]) -> Option<Decoded> {
    (p.len() >= 82 && near(p[0], 5450, 700) && near(p[1], 1540, 400) && p[81] >= 4000)
        .then_some(())?;
    let v = bits(&p[2..], 39, &sl(360, 725, 150, 250), false)?;
    let last = if near(p[80], 360, 150) {
        0
    } else if near(p[80], 725, 250) {
        1
    } else {
        return None;
    };
    let cmd = match (v >> 6 & 1, v & 0x3F, last) {
        (0, 0b001000, 1) | (0, 0b001111, 0) => "up",
        (0, 0b011001, 1) | (0, 0b011110, 0) => "down",
        (0, 0b101010, 1) => "stop",
        (1, 0b100110, 0) => "program",
        _ => return None,
    };
    let d = Decoded::new("rohrmotor24", format!("{:07X}", v >> 11))
        .channel(v >> 7 & 0xF)
        .cmd(cmd);
    Some(unchecked(d))
}

/// Motorola MC145026 encoder: 9 trits, each two pulses in slots of a quarter data period: a wide
/// pulse (7/8 of the slot) or a narrow one (1/8); wide-wide = 1, narrow-narrow = 0, wide-narrow =
/// open (F). The word comes twice with three data periods between; both copies must match.
fn mc145026(p: &[u32]) -> Option<Decoded> {
    if p.len() < 72 {
        return None;
    }
    let mut slots: Vec<u32> = p[..72]
        .chunks(2)
        .enumerate()
        .filter(|(i, _)| i % 18 != 17)
        .map(|(_, c)| c[0] + c[1])
        .collect();
    slots.sort_unstable();
    let t = slots[slots.len() / 2];
    if !(250..=4000).contains(&t) {
        return None;
    }
    let word = |w: &[u32]| -> Option<String> {
        let wide = |k: usize| -> Option<bool> {
            let (m, g) = (w[2 * k], w[2 * k + 1]);
            if k < 17 && (m + g).abs_diff(t) * 4 > t {
                return None;
            }
            if m * 20 >= t * 11 && (k == 17 || g * 20 <= t * 7) {
                Some(true)
            } else if m * 20 <= t * 7 && (k == 17 || g * 20 >= t * 11) {
                Some(false)
            } else {
                None
            }
        };
        (0..9)
            .map(|i| match (wide(2 * i)?, wide(2 * i + 1)?) {
                (true, true) => Some('1'),
                (false, false) => Some('0'),
                (true, false) => Some('F'),
                (false, true) => None,
            })
            .collect()
    };
    // The dead time between the words and after the second one: at least three data periods.
    (p[35] >= 4 * t && p[71] >= 4 * t).then_some(())?;
    let a = word(&p[..36])?;
    (word(&p[36..72])? == a).then(|| Decoded::new("mc145026", a))
}

/// OWL CM180i (three-phase CM180), 433.92 MHz Oregon v3 framing: after the sync 00 4A, nibbles
/// reflected, a first byte 0x25 and at least 84 bits. After a nibble swap: sequence 4 | id 12 |
/// battery low (byte 3 bit 6) | three powers of 12 bits (×1.00625 W), and the total Ws (48 bits
/// LE) in frames of 140 bits or more with sequence 0. The checksum is not known.
fn owl_cm180i(rows: &[Row]) -> Option<Decoded> {
    rows.iter().find_map(|r| {
        let at = after(r, &[0x00, 0x4A], 16)? - 8;
        let bits = r.len() - at;
        let m: Vec<u8> = take(r, at, 15).iter().map(|x| x.reverse_bits()).collect();
        if bits < 84 || m[0] != 0x52 {
            return None;
        }
        let power =
            |k: usize| ((m[4 + 2 * k] as u32) << 8 | (m[3 + 2 * k] & 0xF0) as u32) as f64 * 1.00625;
        let id = (m[2] as u16) << 8 | (m[1] & 0xF0) as u16;
        let mut d = Decoded::new("owl_cm180i", format!("{id:04X}"))
            .value("power_w", json!(power(0) as u32))
            .value("power2_w", json!(power(1) as u32))
            .value("power3_w", json!(power(2) as u32))
            .value("battery_low", json!(m[3] & 0x40 != 0));
        let total = m[9..15].iter().rev().fold(0u64, |a, &x| a << 8 | x as u64);
        if bits >= 140 && m[1] & 0xF == 0 && total != 0 {
            d = d.value(
                "energy_kwh",
                json!((total as f64 / 3.6e6 * 1000.0).round() / 1000.0),
            );
        }
        Some(unchecked(d))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::route;
    use crate::tpms::synth::{bits as bytes_bits, mca, pulses};

    fn dec(p: &[u32]) -> Option<Decoded> {
        route(p, &[], &Default::default())
    }

    fn is(p: &[u32], proto: &str) -> Decoded {
        let d = dec(p).unwrap_or_else(|| panic!("no decode for {proto}: {p:?}"));
        assert_eq!(d.protocol, proto, "{d:?}");
        d
    }

    fn not(p: &[u32], proto: &str) {
        assert!(
            dec(p).is_none_or(|d| d.protocol != proto),
            "{proto} accepted a bad frame: {:?}",
            dec(p)
        );
    }

    fn f(d: &Decoded) -> (&str, Option<&str>, Option<&str>) {
        (d.id.as_str(), d.channel.as_deref(), d.cmd.as_deref())
    }

    /// An rfcontroljs pulse string: each digit indexes `lens` (µs), marks first.
    fn rfc(s: &str, lens: &[u32]) -> Vec<u32> {
        s.chars()
            .filter(|c| c.is_ascii_digit())
            .map(|c| lens[c as usize - '0' as usize])
            .collect()
    }

    #[test]
    fn flamingo_fa20rf_examples() {
        // The FA20RF and FA21RF example frames.
        let d = is(
            &rfc(
                "3002020101010102020201010101020101010102020202010204",
                &[800, 1423, 2760, 8040, 13000],
            ),
            "flamingo_fa20rf",
        );
        assert_eq!(f(&d), ("C3843D", None, Some("alarm")));
        assert_eq!(d.values.get("unchecked"), Some(&json!(true)));
        let d = is(
            &rfc(
                "3002010101020102020201010101010102010101010201010104",
                &[805, 1377, 2710, 8104, 22564],
            ),
            "flamingo_fa20rf",
        );
        assert_eq!(d.id, "8B8108");
        // Without its start mark it is not one.
        not(
            &rfc(
                "0002020101010102020201010101020101010102020202010204",
                &[800, 1423, 2760, 8040, 13000],
            ),
            "flamingo_fa20rf",
        );
    }

    const MEIAN: &str = "0010101110101010110100101010101011100011001010101";

    #[test]
    fn meiantech_keyfob() {
        let lens = [404, 804, 4028];
        let d = is(
            &rfc(&format!("{MEIAN}0110010101011001011010102"), &lens),
            "meiantech",
        );
        assert_eq!(f(&d), ("05755A555C655", None, Some("arm")));
        let d = is(
            &rfc(&format!("{MEIAN}1010010101011001101010102"), &lens),
            "meiantech",
        );
        assert_eq!(d.cmd.as_deref(), Some("group 1"));
        // A command pattern the keyfob does not send.
        not(
            &rfc(&format!("{MEIAN}1111010101011001101010102"), &lens),
            "meiantech",
        );
    }

    #[test]
    fn rohrmotor24_and_romotec_examples() {
        // Romotec "up" (rfcontroljs shutter3 example).
        let p = rfc(
            "32 0101101010100110011001010101010110100101100110101001011001 100101 01 010110010101 14",
            &[366, 736, 1600, 5204, 10896],
        );
        let d = is(&p, "rohrmotor24");
        assert_eq!(f(&d), ("3D40CB9", Some("4"), Some("up")));
        // Rohrmotor24 "up" (shutter4 example), repeated in one burst.
        let one = rfc(
            "32 0101011001010110010110010101010110010110101010010101100101 010101 01 010110010101 13",
            &[352, 712, 1476, 5690],
        );
        let d = is(&[one.clone(), one.clone()].concat(), "rohrmotor24");
        assert_eq!(f(&d), ("11209E2", Some("0"), Some("up")));
        // A command code outside the table.
        not(
            &rfc(
                "32 0101011001010110010110010101010110010110101010010101100101 010101 01 011010010101 13",
                &[352, 712, 1476, 5690],
            ),
            "rohrmotor24",
        );
    }

    /// An MC145026 transmission: the word twice, slot time `t`.
    fn mc_frame(trits: &str, t: u32) -> Vec<u32> {
        let (w, n) = ([7 * t / 8, t / 8], [t / 8, 7 * t / 8]);
        let mut word: Vec<u32> = trits
            .chars()
            .flat_map(|c| match c {
                '1' => [w, w],
                '0' => [n, n],
                _ => [w, n],
            })
            .flatten()
            .collect();
        *word.last_mut().unwrap() += 6 * t;
        let mut p = [word.clone(), word].concat();
        *p.last_mut().unwrap() = 20_000;
        p
    }

    #[test]
    fn mc145026_two_words() {
        let d = is(&mc_frame("01F10F011", 1000), "mc145026");
        assert_eq!(d.id, "01F10F011");
        // The two words differ.
        let mut p = mc_frame("01F10F011", 1000);
        p.splice(36..40, [875, 125, 875, 125]);
        not(&p, "mc145026");
    }

    /// An OWL CM180i burst: preamble, sync 00 4A, then `s` (the bytes after the nibble swap) sent
    /// with each byte's nibbles swapped and reflected.
    fn cm180i(s: &[u8]) -> Vec<u32> {
        let mut b = vec![0x00, 0x00, 0x00];
        b.extend(s.iter().map(|x| x.reverse_bits()));
        pulses(&mca(&bytes_bits(&b)), 440)
    }

    #[test]
    fn owl_cm180i_frame() {
        // id 0xAB10, sequence 0, battery fine, powers 1000, 200 and 0 W, total 3.6 MWs = 1 kWh.
        let (p1, p2) = (
            (1000.0f64 / 1.00625).ceil() as u32,
            (200.0f64 / 1.00625).ceil() as u32,
        );
        let mut s = vec![
            0x52,
            0x10,
            0xAB,
            (p1 & 0xF0) as u8,
            (p1 >> 8) as u8,
            (p2 & 0xF0) as u8,
            (p2 >> 8) as u8,
            0,
            0,
        ];
        s.extend(3_600_000u64.to_le_bytes()[..6].iter());
        s.extend([0, 0, 0]);
        let d = is(&cm180i(&s), "owl_cm180i");
        assert_eq!(d.id, "AB10");
        assert_eq!(d.values.get("energy_kwh"), Some(&json!(1.0)));
        assert_eq!(d.values.get("unchecked"), Some(&json!(true)));
        let w = d.values["power_w"].as_u64().unwrap();
        assert!((990..=1000).contains(&w), "{w}");
        // Too short to hold the three powers.
        not(&cm180i(&s[..6]), "owl_cm180i");
    }

    /// Two families the TODO list named are decoded by earlier decoders with the same frame.
    #[test]
    fn selectplus_and_byron_frames_are_known_shapes() {
        // SelectPlus doorbell: the Quhwa 18-bit frame (id 16, then 11) at 371 / 1081 µs (a long
        // mark is a 1), five copies.
        let v = 0x225F_u32 << 2 | 3;
        let mut p = Vec::new();
        for _ in 0..5 {
            (0..18).for_each(|i| {
                p.extend(if v >> (17 - i) & 1 == 1 {
                    [1081, 371]
                } else {
                    [371, 1081]
                })
            });
            *p.last_mut().unwrap() = 5803;
        }
        *p.last_mut().unwrap() = 10_000;
        assert_eq!(
            dec(&p).map(|d| (d.protocol, d.id)),
            Some(("quhwa", "225F".into()))
        );
        // Byron SX: a 333 µs start mark, 12 bits as (gap, mark), a 5.6 ms gap: the CAME 12-bit shape.
        let mut p = vec![333];
        for i in 0..12 {
            p.extend(if (0x4F2 >> (11 - i)) & 1 == 1 {
                [666, 333]
            } else {
                [333, 666]
            });
        }
        p.push(5661);
        assert_eq!(
            dec(&p).map(|d| (d.protocol, d.id)),
            Some(("came", "4F2".into()))
        );
    }
}
