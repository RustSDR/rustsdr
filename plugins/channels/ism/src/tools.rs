//! Tools around the decoders: the per-bit trace of a decoded burst, and a compact text form of a
//! pulse train for copying one out and pasting one back in.
//!
//! Text form (`RSP1`): the tag, the distinct widths in µs (comma separated), then one symbol per
//! mark or gap, first a mark, naming its width by position (0–9, then a–z):
//! `RSP1 350,1050,10000 0110…2`. Widths within 15 % of each other share their median, so a train
//! read back is the original to within that. A plain list of µs values (`350 1050 350 …`) is read too.

use crate::decoders::{Timing, all};

const TAG: &str = "RSP1";
const SYMBOLS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
/// Longest train read from text.
const MAX: usize = 4096;

/// What a pasted pulse train is (the identify tool's pulse-list input): its decode, else the
/// protocols whose timing is closest, then its bits as that protocol times them. No bits for tyre
/// sensors and car keys, whose IDs and rolling codes are never shown.
pub fn check(text: &str) -> String {
    let Some(p) = from_text(text) else {
        return "Not a pulse train: give µs values (350 1050 350 …) or an RSP1 line.".into();
    };
    let key = crate::tpms::Key::new();
    let d = crate::decoders::route(&p, &[], &key).or_else(|| {
        crate::decoders::route_frames(&p, &[], &key)
            .into_iter()
            .next()
    });
    let guess = crate::decoders::identify(&p);
    let (head, proto) = match &d {
        Some(d) => {
            let mut s = format!("Decoded: {} ID {}", d.protocol, d.id);
            for (k, v) in [("channel", &d.channel), ("command", &d.cmd)] {
                if let Some(v) = v {
                    s += &format!(", {k} {v}");
                }
            }
            if !d.values.is_empty() {
                s += &format!(", {}", serde_json::Value::Object(d.values.clone()));
            }
            (s, Some(d.protocol))
        }
        None if guess.is_empty() => (
            "No decoder took it, and no known timing is close.".into(),
            None,
        ),
        None => {
            let g: Vec<String> = guess
                .iter()
                .map(|g| format!("{} ({})", g.protocol, g.score))
                .collect();
            (
                format!("No decoder took it. Closest timings: {}", g.join(", ")),
                Some(guess[0].protocol.as_str()),
            )
        }
    };
    let bits = proto
        .filter(|n| !n.starts_with("tpms_") && !crate::carkeys::rolling(n))
        .and_then(|n| Some(format!("{head}\nBits as {n} times them: {}", trace(n, &p)?)));
    bits.unwrap_or(head)
}

/// The bits of `p` the way `protocol`'s row times them: PWM reads the marks, PPM the gaps, short =
/// 0 and long = 1 (some makes use the opposite), `?` for a width near neither, `|` at a pause, groups
/// of 8. Rows with no fixed timing get the NRZ / Manchester bits after the preamble, if any.
pub fn trace(protocol: &str, p: &[u32]) -> Option<String> {
    let (s, l, gaps) = match all().find(|x| x.name == protocol)?.timing {
        Timing::Pwm(s, l) => (s, l, false),
        Timing::Ppm(s, l) => (s, l, true),
        Timing::Any => {
            let f = crate::fsk::analyse(p)?;
            let bits = f
                .hex
                .chars()
                .filter_map(|c| c.to_digit(16))
                .map(|d| format!("{d:04b}"))
                .collect::<Vec<_>>();
            let bytes: Vec<String> = bits.chunks(2).map(|c| c.concat()).collect();
            return Some(format!(
                "{} bit/s{}: {}",
                f.bitrate,
                if f.manchester { " Manchester" } else { "" },
                bytes.join(" ")
            ));
        }
    };
    let (mid, pause) = ((s + l) / 2, l * 2 + s);
    let (mut out, mut n) = (String::new(), 0);
    for (i, c) in p.as_chunks::<2>().0.iter().enumerate() {
        let last = 2 * i + 2 >= p.len();
        let w = if gaps { c[1] } else { c[0] };
        if !(gaps && (last || w >= pause)) {
            if n > 0 && n % 8 == 0 {
                out.push(' ');
            }
            out.push(match w {
                w if w * 2 < s || w >= pause => '?',
                w if w < mid => '0',
                _ => '1',
            });
            n += 1;
        }
        if c[1] >= pause && !last {
            out.push_str(" | ");
            n = 0;
        }
    }
    Some(out)
}

/// `p` in the `RSP1` text form; `None` if it needs more than 36 widths.
pub fn to_text(p: &[u32]) -> Option<String> {
    let mut sorted = p.to_vec();
    sorted.sort_unstable();
    let mut groups: Vec<Vec<u32>> = Vec::new();
    for w in sorted {
        match groups.last_mut() {
            Some(g) if w * 100 <= g[0] * 115 => g.push(w),
            _ => groups.push(vec![w]),
        }
    }
    if groups.len() > SYMBOLS.len() {
        return None;
    }
    let widths: Vec<String> = groups.iter().map(|g| g[g.len() / 2].to_string()).collect();
    let syms: String = p
        .iter()
        .map(|&w| {
            SYMBOLS[groups
                .iter()
                .position(|g| g[0] <= w && w <= *g.last().unwrap())
                .unwrap()] as char
        })
        .collect();
    Some(format!("{TAG} {} {syms}", widths.join(",")))
}

/// A pulse train from the `RSP1` form or a plain list of µs values (spaces, commas or new lines
/// between them). An odd count gets a closing 10 ms gap. `None` for anything else.
pub fn from_text(s: &str) -> Option<Vec<u32>> {
    let s = s.trim();
    let mut p: Vec<u32> = if let Some(rest) = s.strip_prefix(TAG) {
        let mut it = rest.split_whitespace();
        let widths: Vec<u32> = it
            .next()?
            .split(',')
            .map(|w| w.parse().ok())
            .collect::<Option<_>>()?;
        let syms = it.next()?;
        if it.next().is_some() || syms.len() > MAX {
            return None;
        }
        syms.bytes()
            .map(|c| widths.get(SYMBOLS.iter().position(|&x| x == c)?).copied())
            .collect::<Option<_>>()?
    } else {
        let v: Vec<&str> = s
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|x| !x.is_empty())
            .collect();
        if v.len() > MAX {
            return None;
        }
        v.iter().map(|x| x.parse().ok()).collect::<Option<_>>()?
    };
    if p.len() < 2 || p.iter().any(|&w| w == 0 || w > 1_000_000) {
        return None;
    }
    if p.len() % 2 == 1 {
        p.push(10_000);
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::synth::{bits_of, chip};

    #[test]
    fn text_round_trip() {
        let p = chip(&bits_of(0xA5C3E7, 24), 320);
        let t = to_text(&p).unwrap();
        assert!(t.starts_with("RSP1 ") && t.len() < 70, "{t}");
        let q = from_text(&t).unwrap();
        assert_eq!(q.len(), p.len());
        assert!(
            p.iter()
                .zip(&q)
                .all(|(a, b)| a.abs_diff(*b) * 100 <= a * 15)
        );
        // The decoder reads the train back the same.
        let dec = |p: &[u32]| crate::decoders::route(p, &[], &Default::default()).map(|d| d.id);
        assert_eq!(dec(&q), dec(&p));
        assert_eq!(
            from_text("350, 1050 350\n1050 300"),
            Some(vec![350, 1050, 350, 1050, 300, 10_000])
        );
    }

    #[test]
    fn bad_text_is_refused() {
        for s in [
            "",
            "350",
            "RSP1 350,1050 01x",
            "RSP1 350 0 extra",
            "350 abc",
            "0 350",
            "RSP1 350",
        ] {
            assert_eq!(from_text(s), None, "{s}");
        }
        let many: Vec<u32> = (0..40).map(|k| (100.0 * 1.2f64.powi(k)) as u32).collect();
        assert_eq!(to_text(&many), None);
    }

    #[test]
    fn check_a_pasted_train() {
        let p = chip(&bits_of(0xA5C3E7, 24), 320);
        let text: Vec<String> = p.iter().map(|w| w.to_string()).collect();
        let r = check(&text.join(" "));
        assert!(
            r.starts_with(
                "Decoded: ev1527 ID A5C3E, channel 7\nBits as ev1527 times them: 10100101"
            ),
            "{r}"
        );
        assert!(check("hello").starts_with("Not a pulse train"));
        let odd: Vec<String> = (0..30)
            .map(|k| (200 + 37 * (k % 5) + 61 * (k % 7)).to_string())
            .collect();
        assert!(check(&odd.join(" ")).starts_with("No decoder took it"));
    }

    #[test]
    fn trace_of_a_pwm_remote() {
        let p = chip(&bits_of(0xA5C3E7, 24), 320);
        let t = trace("ev1527", &p).unwrap();
        assert!(t.starts_with("10100101 11000011 11100111"), "{t}");
        assert_eq!(trace("no_such_protocol", &p), None);
    }
}
