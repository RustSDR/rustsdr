//! ADS-B transmitter side (DF17 extended squitters and their pulses), for tests and the demo radio.

use crate::modes::{crc_remainder, nl};

const CHARSET: &[u8; 64] = b"#ABCDEFGHIJKLMNOPQRSTUVWXYZ##### ###############0123456789######";

fn put(bits: &mut Vec<u8>, v: u64, len: usize) {
    bits.extend((0..len).rev().map(|i| ((v >> i) & 1) as u8));
}

/// DF17 frame (112 bits) for a 56-bit ME field, with its parity.
pub fn df17(icao: u32, me: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(112);
    put(&mut b, 17, 5);
    put(&mut b, 5, 3);
    put(&mut b, icao as u64, 24);
    b.extend_from_slice(me);
    let parity = crc_remainder(&[b.as_slice(), &[0; 24]].concat());
    put(&mut b, parity as u64, 24);
    b
}

/// Identification (type code 4): callsign up to 8 characters.
pub fn identification(icao: u32, callsign: &str) -> Vec<u8> {
    let mut me = Vec::new();
    put(&mut me, 4, 5);
    put(&mut me, 0, 3);
    let cs = format!("{:<8}", callsign.to_uppercase());
    for c in cs.bytes().take(8) {
        let v = CHARSET
            .iter()
            .position(|&x| x == c && c != b'#')
            .unwrap_or(32);
        put(&mut me, v as u64, 6);
    }
    df17(icao, &me)
}

/// Airborne position (type code 11, barometric altitude), CPR-encoded even or odd.
pub fn position(icao: u32, lat: f64, lon: f64, alt_ft: i32, odd: bool) -> Vec<u8> {
    let i = odd as u8 as f64;
    let scale = 131_072.0;
    let dlat = 360.0 / (60.0 - i);
    let yz = (scale * lat.rem_euclid(dlat) / dlat + 0.5).floor();
    let rlat = dlat * (yz / scale + (lat / dlat).floor());
    let dlon = 360.0 / (nl(rlat) - i).max(1.0);
    let xz = (scale * lon.rem_euclid(dlon) / dlon + 0.5).floor();
    let n = ((alt_ft + 1000) / 25).max(0) as u64;
    let code = ((n << 1) & 0xFE0) | 0x10 | (n & 0xF);
    let mut me = Vec::new();
    put(&mut me, 11, 5);
    put(&mut me, 0, 3);
    put(&mut me, code, 12);
    put(&mut me, 0, 1);
    put(&mut me, odd as u64, 1);
    put(&mut me, yz as u64 % 131_072, 17);
    put(&mut me, xz as u64 % 131_072, 17);
    df17(icao, &me)
}

/// Airborne velocity over ground (type code 19, subtype 1).
pub fn velocity(icao: u32, speed_kt: f64, track_deg: f64, vrate_fpm: i32) -> Vec<u8> {
    let (ew, ns) = (
        speed_kt * track_deg.to_radians().sin(),
        speed_kt * track_deg.to_radians().cos(),
    );
    let mut me = Vec::new();
    put(&mut me, 19, 5);
    put(&mut me, 1, 3);
    put(&mut me, 0, 5);
    put(&mut me, (ew < 0.0) as u64, 1);
    put(&mut me, (ew.abs().round() as u64 + 1).min(1023), 10);
    put(&mut me, (ns < 0.0) as u64, 1);
    put(&mut me, (ns.abs().round() as u64 + 1).min(1023), 10);
    put(&mut me, 0, 1);
    put(&mut me, (vrate_fpm < 0) as u64, 1);
    put(
        &mut me,
        ((vrate_fpm.unsigned_abs() as f64 / 64.0).round() as u64 + 1).min(511),
        9,
    );
    put(&mut me, 0, 10);
    df17(icao, &me)
}

/// Pulse envelope (0 or 1) at `rate` for a frame: 8 µs preamble then PPM data bits.
pub fn pulses(bits: &[u8], rate: f64) -> Vec<f32> {
    let n = ((8.0 + bits.len() as f64) * rate / 1e6).ceil() as usize;
    (0..n)
        .map(|k| {
            let t = (k as f64 + 0.5) * 1e6 / rate;
            let on = if t < 8.0 {
                [0.0, 1.0, 3.5, 4.5].iter().any(|a| t >= *a && t < a + 0.5)
            } else {
                let i = (t - 8.0) as usize;
                i < bits.len() && ((t - 8.0).fract() < 0.5) == (bits[i] == 1)
            };
            on as u8 as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::{cpr_global, decode, field};

    #[test]
    fn frames_decode_back() {
        let icao = 0x45AC2D;
        let id = identification(icao, "SAS1234");
        assert_eq!(crc_remainder(&id), 0);
        assert_eq!(
            decode(&id, field(&id, 8, 24)).callsign.as_deref(),
            Some("SAS1234")
        );

        let (lat, lon) = (55.6181, 12.6561);
        let (e, o) = (
            position(icao, lat, lon, 12_000, false),
            position(icao, lat, lon, 12_000, true),
        );
        assert_eq!(crc_remainder(&o), 0);
        let (ie, io) = (decode(&e, icao), decode(&o, icao));
        assert_eq!(ie.altitude_ft, Some(12_000));
        let ((_, ae, be), (_, ao, bo)) = (ie.cpr.unwrap(), io.cpr.unwrap());
        let (la, lo) = cpr_global((ae, be), (ao, bo), true).unwrap();
        assert!(
            (la - lat).abs() < 1e-4 && (lo - lon).abs() < 1e-4,
            "{la} {lo}"
        );

        let v = decode(&velocity(icao, 250.0, 300.0, -1024), icao);
        assert!(
            (v.speed_kt.unwrap() - 250.0).abs() < 1.0 && (v.track_deg.unwrap() - 300.0).abs() < 0.5,
            "{v:?}"
        );
        assert_eq!(v.vrate_fpm, Some(-1024));
    }
}
