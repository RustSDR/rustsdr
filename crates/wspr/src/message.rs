//! Type 1 messages: callsign (28 bits), 4-character grid (15 bits) and power in dBm (7 bits),
//! packed MSB first into 50 bits.
//!
//! shortcut: Type 2 (compound callsign with prefix/suffix) and Type 3 (hashed call + 6-character
//! grid) messages are not unpacked ([`unpack`] returns `None`); add them with a callsign hash table
//! when someone needs compound calls.

/// A decoded Type 1 message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub call: String,
    pub grid: String,
    pub dbm: i32,
}

/// Character set of the callsign: digits 0–9, letters 10–35, space 36.
const CHARS: &[u8; 37] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ ";

fn value(c: u8) -> Option<u32> {
    CHARS.iter().position(|&x| x == c).map(|v| v as u32)
}

/// Whether a power level can be sent in a Type 1 message: 0–60 dBm ending in 0, 3 or 7.
pub fn valid_dbm(dbm: i32) -> bool {
    (0..=60).contains(&dbm) && matches!(dbm % 10, 0 | 3 | 7)
}

/// A callsign → 28 bits (the digit in the third place: "K1ABC" is sent as " K1ABC"). Shared
/// with JT65 and JT9, whose 72-bit messages pack calls the same way.
pub fn pack_call(call: &str) -> Option<u32> {
    let call = call.trim().to_ascii_uppercase();
    let b = call.as_bytes();
    let off = if b.get(2).is_some_and(u8::is_ascii_digit) {
        0
    } else if b.get(1).is_some_and(u8::is_ascii_digit) {
        1
    } else {
        return None;
    };
    if b.len() + off > 6 {
        return None;
    }
    let mut c = [b' '; 6];
    c[off..off + b.len()].copy_from_slice(b);
    let v: Vec<u32> = c.iter().map(|&x| value(x)).collect::<Option<_>>()?;
    if v[1] == 36 || v[2] > 9 || v[3..].iter().any(|&x| x < 10) {
        return None;
    }
    let mut n = (v[0] * 36 + v[1]) * 10 + v[2];
    for &x in &v[3..] {
        n = n * 27 + x - 10;
    }
    Some(n)
}

/// 28 bits → callsign; `None` above the callsigns' range or for one with a space inside.
pub fn unpack_call(mut n: u32) -> Option<String> {
    let mut c = [0u32; 6];
    for k in (3..6).rev() {
        c[k] = n % 27 + 10;
        n /= 27;
    }
    c[2] = n % 10;
    n /= 10;
    c[1] = n % 36;
    c[0] = n / 36;
    if c[0] > 36 {
        return None;
    }
    let call: String = c.iter().map(|&v| CHARS[v as usize] as char).collect();
    let call = call.trim().to_string();
    // Spaces only at the ends ("K1ABC" padded), never inside a call.
    (!call.contains(' ') && call.len() >= 3).then_some(call)
}

/// A 4-character locator → 15 bits (below 180 · 180).
pub fn pack_grid(grid: &str) -> Option<u32> {
    let g = grid.trim().to_ascii_uppercase();
    let g = g.as_bytes();
    if g.len() != 4 || !g[..2].iter().all(|c| (b'A'..=b'R').contains(c)) || !g[2..].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let [a, b, c, d] = [g[0] - b'A', g[1] - b'A', g[2] - b'0', g[3] - b'0'].map(u32::from);
    Some((179 - 10 * a - c) * 180 + 10 * b + d)
}

pub fn unpack_grid(g: u32) -> Option<String> {
    if g >= 180 * 180 {
        return None;
    }
    let (t, u) = (179 - g / 180, g % 180);
    let (a, c, b, d) = (t / 10, t % 10, u / 10, u % 10);
    if a > 17 || b > 17 {
        return None;
    }
    let grid = [b'A' + a as u8, b'A' + b as u8, b'0' + c as u8, b'0' + d as u8];
    Some(String::from_utf8_lossy(&grid).into())
}

/// Packs a Type 1 message into its 50 bits; `None` if a field cannot be sent.
pub fn pack(call: &str, grid: &str, dbm: i32) -> Option<u64> {
    if !valid_dbm(dbm) {
        return None;
    }
    let m = pack_grid(grid)? * 128 + (dbm + 64) as u32;
    Some((pack_call(call)? as u64) << 22 | m as u64)
}

/// Unpacks 50 message bits; `None` unless it is a valid Type 1 message.
pub fn unpack(bits: u64) -> Option<Message> {
    let (n, m) = ((bits >> 22) as u32, (bits & 0x3F_FFFF) as u32);
    let (g, dbm) = (m >> 7, (m & 127) as i32 - 64);
    if !valid_dbm(dbm) {
        return None;
    }
    Some(Message { call: unpack_call(n)?, grid: unpack_grid(g)?, dbm })
}

/// Centre of a 4- or 6-character Maidenhead locator as (latitude, longitude) in degrees.
pub fn grid_to_lat_lon(grid: &str) -> Option<(f64, f64)> {
    let g = grid.trim().to_ascii_uppercase();
    let g = g.as_bytes();
    if !matches!(g.len(), 4 | 6)
        || !g[..2].iter().all(|c| (b'A'..=b'R').contains(c))
        || !g[2..4].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let mut lon = (g[0] - b'A') as f64 * 20.0 - 180.0 + (g[2] - b'0') as f64 * 2.0;
    let mut lat = (g[1] - b'A') as f64 * 10.0 - 90.0 + (g[3] - b'0') as f64;
    if g.len() == 6 {
        if !g[4..].iter().all(|c| (b'A'..=b'X').contains(c)) {
            return None;
        }
        lon += (g[4] - b'A') as f64 / 12.0 + 1.0 / 24.0;
        lat += (g[5] - b'A') as f64 / 24.0 + 1.0 / 48.0;
    } else {
        lon += 1.0;
        lat += 0.5;
    }
    Some((lat, lon))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_unpack_round_trip() {
        for (call, grid, dbm) in [
            ("K1ABC", "FN42", 37),
            ("OZ1RST", "JO65", 30),
            ("G4ABC", "IO91", 10),
            ("2E0ABC", "IO82", 23),
            ("DL2XYZ", "JO62", 0),
            ("W1AW", "FN31", 60),
            ("PA3ABK", "AA00", 7),
            ("VK7MO", "RR99", 33),
        ] {
            let bits = pack(call, grid, dbm).unwrap_or_else(|| panic!("{call}"));
            assert!(bits < 1 << 50);
            assert_eq!(
                unpack(bits),
                Some(Message {
                    call: call.into(),
                    grid: grid.into(),
                    dbm
                })
            );
        }
    }

    #[test]
    fn field_layout() {
        // " K1ABC": 36·36·10·27³ + … ; grid FN42: (179 − 50 − 4)·180 + 130 + 2; 37 dBm + 64.
        let n = ((36 * 36 + 20) * 10 + 1) * 27 * 27 * 27 + 27 + 2;
        let m = ((179 - 50 - 4) * 180 + 130 + 2) * 128 + 101;
        assert_eq!(pack("k1abc", "fn42", 37), Some((n as u64) << 22 | m as u64));
    }

    #[test]
    fn rejects_what_type_1_cannot_carry() {
        assert_eq!(pack("PJ4/K1ABC", "FN42", 37), None);
        assert_eq!(pack("ABCDEF", "FN42", 37), None);
        assert_eq!(pack("K1ABC", "FN4", 37), None);
        assert_eq!(pack("K1ABC", "SN42", 37), None);
        assert_eq!(pack("K1ABC", "FN42", 38), None);
        assert_eq!(pack("K1ABC", "FN42", 63), None);
        // A power ending in something else marks a Type 2/3 message: not unpacked.
        let bits = pack("K1ABC", "FN42", 37).unwrap() + 1;
        assert_eq!(unpack(bits), None);
    }

    #[test]
    fn grid_centres() {
        assert_eq!(grid_to_lat_lon("JO65"), Some((55.5, 13.0)));
        assert_eq!(grid_to_lat_lon("AA00"), Some((-89.5, -179.0)));
        let (la, lo) = grid_to_lat_lon("JO65hq").unwrap();
        assert!((la - 55.6875).abs() < 1e-9 && (lo - 12.625).abs() < 1e-9);
        assert_eq!(grid_to_lat_lon("ZZ00"), None);
    }
}
