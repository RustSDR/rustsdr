//! JT65 and JT9 72-bit messages (WSJT-X `lib/packjt.f90`, GPL-3.0): two 28-bit calls (packed as
//! WSPR packs them, [`wspr::message::pack_call`]) and a 16-bit grid, report or acknowledgement, or
//! 13 characters of free text; sent as twelve 6-bit symbols.
//!
//! shortcut: calls with a prefix or suffix are packed as free text, and the type 1 add-on
//! prefixes (the grid field holding a table index) are not unpacked; add WSJT-X's `pfx.f90` table
//! if someone needs them. The CQ/QRZ/DE forms with any prefix or suffix (type 2) are unpacked.

use wspr::message::{pack_call, pack_grid, unpack_call, unpack_grid};

/// The 28-bit values above the callsigns.
const NBASE: u32 = 37 * 36 * 10 * 27 * 27 * 27;
const NGBASE: u32 = 180 * 180;
/// `DE` alone, before a call.
const DE: u32 = 267_796_945;
const TEXT: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ +-./?";
const PSFX: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ ";

/// A decoded message: display text and the parts a logbook or map wants.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub text: String,
    pub call_to: Option<String>,
    pub call_de: Option<String>,
    pub grid: Option<String>,
    pub report_db: Option<i32>,
}

fn call28(w: &str) -> Option<u32> {
    match w {
        "CQ" => return Some(NBASE + 1),
        "QRZ" => return Some(NBASE + 2),
        "DE" => return Some(DE),
        _ => {}
    }
    if let Some(f) = w.strip_prefix("CQ ") {
        return Some(NBASE + 3 + f.parse::<u32>().ok().filter(|f| *f < 1000)?);
    }
    std28(w)
}

fn std28(w: &str) -> Option<u32> {
    // WSJT-X's work-arounds for prefixes that do not fit: 3DA0 → 3D0, 3X+letter → Q+letter.
    let w = if let Some(rest) = w.strip_prefix("3DA0") {
        format!("3D0{rest}")
    } else if w.starts_with("3X") && w.as_bytes().get(2).is_some_and(u8::is_ascii_uppercase) {
        format!("Q{}", &w[2..])
    } else {
        w.to_string()
    };
    pack_call(&w)
}

fn show_call(n: u32) -> Option<String> {
    let c = unpack_call(n)?;
    Some(if let Some(rest) = c.strip_prefix("3D0") {
        format!("3DA0{rest}")
    } else if c.starts_with('Q') && c.as_bytes().get(1).is_some_and(u8::is_ascii_uppercase) {
        format!("3X{}", &c[1..])
    } else {
        c
    })
}

/// A report as sent: `-NN` or `R-NN` (−1 … −30), or the extended range −50 … +49 sent as a grid
/// square `KAnn` / `LAnn`.
fn grid16(w: &str) -> Option<u32> {
    let (r, x) = match w.strip_prefix('R') {
        Some(x) if x.starts_with(['+', '-']) => (true, x),
        _ => (false, w),
    };
    match w {
        "" => return Some(NGBASE + 1),
        "RO" => return Some(NGBASE + 62),
        "RRR" => return Some(NGBASE + 63),
        "73" => return Some(NGBASE + 64),
        _ => {}
    }
    if x.starts_with(['+', '-']) && (2..=3).contains(&(x.len() - 1)) {
        let n: i32 = x.parse().ok()?;
        if (-30..=-1).contains(&n) {
            return Some(NGBASE + 1 + (-n) as u32 + if r { 30 } else { 0 });
        }
        if (-50..=49).contains(&n) {
            return pack_grid(&format!("{}A{:02}", if r { 'L' } else { 'K' }, n + 50));
        }
        return None;
    }
    pack_grid(w)
}

/// Text → twelve 6-bit symbols: `CALL1 CALL2 [GRID|REPORT|RO|RRR|73]` with CALL1 also CQ, CQ nnn,
/// CQ + two letters, QRZ or DE; anything else as free text (13 characters).
pub fn pack(text: &str) -> [u8; 12] {
    let text = text.trim().to_ascii_uppercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    let structured = || -> Option<u128> {
        let mut w: Vec<String> = words.iter().map(|s| s.to_string()).collect();
        if w.len() >= 3 && w[0] == "CQ" && (w[1].len() == 3 && w[1].bytes().all(|c| c.is_ascii_digit())) {
            let f = w.remove(1);
            w[0] = format!("CQ {f}");
        } else if w.len() >= 3 && w[0] == "CQ" && w[1].len() == 2 && w[1].bytes().all(|c| c.is_ascii_uppercase()) {
            // "CQ DX" travels as the call CQ9DX, "CQ XY" as E9XY.
            let m = w.remove(1);
            w[0] = if m == "DX" { "CQ9DX".into() } else { format!("E9{m}") };
        }
        if !(2..=3).contains(&w.len()) {
            return None;
        }
        let n1 = call28(&w[0])?;
        let n2 = std28(&w[1])?;
        let ng = grid16(w.get(2).map_or("", String::as_str))?;
        Some((n1 as u128) << 44 | (n2 as u128) << 16 | ng as u128)
    };
    let v = structured().unwrap_or_else(|| {
        let mut t = [36u32; 13];
        for (c, b) in t.iter_mut().zip(text.bytes()) {
            *c = TEXT.iter().position(|x| *x == b).unwrap_or(36) as u32;
        }
        let (mut a, mut b, mut c) = (0u128, 0u128, 0u128);
        t[..5].iter().for_each(|x| a = a * 42 + *x as u128);
        t[5..10].iter().for_each(|x| b = b * 42 + *x as u128);
        t[10..].iter().for_each(|x| c = c * 42 + *x as u128);
        // 17 bits in the third part: one moves to each of the others.
        a = a * 2 + (c >> 15 & 1);
        b = b * 2 + (c >> 16 & 1);
        a << 44 | b << 16 | ((c & 0x7FFF) + 32768)
    });
    std::array::from_fn(|i| (v >> (66 - 6 * i) & 63) as u8)
}

fn report(s: &str) -> Option<i32> {
    s.trim_start_matches('R').parse().ok()
}

/// Twelve 6-bit symbols → message; `None` for forms this decoder does not read.
pub fn unpack(dat: &[u8; 12]) -> Option<Message> {
    let v = dat.iter().fold(0u128, |a, d| a << 6 | *d as u128);
    let (n1, n2, ng) = ((v >> 44) as u32, (v >> 16 & 0xFFF_FFFF) as u32, (v & 0xFFFF) as u32);
    let mut m = Message::default();
    if ng >= 32768 {
        let mut c = (ng & 0x7FFF) as u128;
        let (mut a, mut b) = (n1 as u128, n2 as u128);
        c += (a & 1) << 15 | (b & 1) << 16;
        a >>= 1;
        b >>= 1;
        let mut s = [b' '; 13];
        for (part, range) in [(&mut a, 0..5), (&mut b, 5..10), (&mut c, 10..13)] {
            for i in range.rev() {
                s[i] = TEXT[(*part % 42) as usize];
                *part /= 42;
            }
        }
        m.text = String::from_utf8_lossy(&s).trim().to_string();
        return Some(m);
    }
    let c2 = show_call(n2)?;
    // The grid field: a locator, a report, RO/RRR/73 or nothing.
    let g = if ng < NGBASE {
        let g = unpack_grid(ng)?;
        // Latitude 85° and up holds an add-on prefix index (type 1), not read here.
        if g.as_bytes()[1] == b'R' && g.as_bytes()[3] >= b'5' {
            return None;
        }
        match (&g[..2], g[2..].parse::<i32>().ok()) {
            ("KA", Some(n)) => format!("{:+03}", n - 50),
            ("LA", Some(n)) => format!("R{:+03}", n - 50),
            _ => {
                m.grid = Some(g.clone());
                g
            }
        }
    } else {
        match ng - NGBASE - 1 {
            0 => String::new(),
            n @ 1..=30 => format!("-{n:02}"),
            n @ 31..=60 => format!("R-{:02}", n - 30),
            61 => "RO".into(),
            62 => "RRR".into(),
            63 => "73".into(),
            _ => return None,
        }
    };
    if m.grid.is_none() {
        m.report_db = report(&g);
    }
    let c1 = match n1 {
        n if n < NBASE => show_call(n)?,
        n if n == NBASE + 1 => "CQ".into(),
        n if n == NBASE + 2 => "QRZ".into(),
        n if (NBASE + 3..NBASE + 1003).contains(&n) => format!("CQ {:03}", n - NBASE - 3),
        DE => "DE".into(),
        // Type 2: CQ/QRZ/DE with a prefix (4 characters) or a suffix (3) on the second call.
        n if (262_178_563..DE).contains(&n) => {
            let (lead, base, len, pfx) = [
                ("CQ", 262_178_563, 4, true),
                ("QRZ", 264_002_072, 4, true),
                ("DE", 265_825_581, 4, true),
                ("CQ", 267_649_090, 3, false),
                ("QRZ", 267_698_375, 3, false),
                ("DE", 267_747_660, 3, false),
            ]
            .into_iter()
            .rev()
            .find(|e| n >= e.1)?;
            let mut x = n - base;
            let mut ps = vec![b' '; len];
            for c in ps.iter_mut().rev() {
                *c = PSFX[(x % 37) as usize];
                x /= 37;
            }
            if x != 0 {
                return None;
            }
            let ps = String::from_utf8_lossy(&ps).trim().to_string();
            let call = if pfx { format!("{ps}/{c2}") } else { format!("{c2}/{ps}") };
            m.text = format!("{lead} {call} {g}").trim().to_string();
            m.call_de = Some(call);
            return Some(m);
        }
        _ => return None,
    };
    let c1 = match c1.as_str() {
        "CQ9DX" => "CQ DX".to_string(),
        c if c.starts_with("E9") && c.len() == 4 && c[2..].bytes().all(|b| b.is_ascii_uppercase()) => format!("CQ {}", &c[2..]),
        _ => c1,
    };
    m.text = format!("{c1} {c2} {g}").trim().to_string();
    if !(c1.starts_with("CQ") || c1 == "QRZ" || c1 == "DE") {
        m.call_to = Some(c1);
    }
    m.call_de = Some(c2);
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_roundtrip() {
        for text in [
            "CQ K1ABC FN42",
            "K1ABC W9XYZ EN37",
            "W9XYZ K1ABC -15",
            "K1ABC W9XYZ R-15",
            "W9XYZ K1ABC RRR",
            "K1ABC W9XYZ 73",
            "K1ABC W9XYZ RO",
            "CQ DX K1ABC FN42",
            "CQ NA K1ABC FN42",
            "CQ 145 K1ABC FN42",
            "QRZ K1ABC",
            "DE K1ABC FN42",
            "K1ABC W9XYZ +05",
            "K1ABC W9XYZ R-42",
            "CQ 3DA0XYZ KG53",
            "TNX BOB 73 GL",
        ] {
            let m = unpack(&pack(text)).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(m.text, text);
        }
        let m = unpack(&pack("K1ABC W9XYZ R-15")).unwrap();
        assert_eq!((m.call_to.as_deref(), m.call_de.as_deref(), m.report_db), (Some("K1ABC"), Some("W9XYZ"), Some(-15)));
        let m = unpack(&pack("CQ K1ABC FN42")).unwrap();
        assert_eq!((m.call_to, m.grid.as_deref()), (None, Some("FN42")));
        // A compound call travels as free text (13 characters).
        assert_eq!(unpack(&pack("CQ PJ4/K1ABC")).unwrap().text, "CQ PJ4/K1ABC");
        assert!(pack("CQ K1ABC FN42").iter().all(|s| *s < 64));
    }

    #[test]
    fn type_2_prefix_and_suffix() {
        let c2 = pack_call("K1ABC").unwrap() as u128;
        let g = pack_grid("FK52").unwrap() as u128;
        let to = |v: u128| -> [u8; 12] { std::array::from_fn(|i| (v >> (66 - 6 * i) & 63) as u8) };
        // "PJ4 " in base 37, the first character never blank.
        let pj4 = (((25u128 * 37 + 19) * 37 + 4) * 37 + 36) + 262_178_563;
        assert_eq!(unpack(&to(pj4 << 44 | c2 << 16 | g)).unwrap().text, "CQ PJ4/K1ABC FK52");
        let p = ((25u128 * 37) + 36) * 37 + 36 + 267_747_660;
        let m = unpack(&to(p << 44 | c2 << 16 | g)).unwrap();
        assert_eq!((m.text.as_str(), m.call_de.as_deref()), ("DE K1ABC/P FK52", Some("K1ABC/P")));
    }
}
