//! UAT ground uplinks: FIS-B weather and flight information (USA, 978 MHz), receive only. An
//! uplink frame carries the ground station's position and up to 424 bytes of information frames;
//! type 0 frames are FIS-B APDUs: a product ID, a time and the product's data. The text products
//! are read: product 413 (METAR, TAF, PIREP, winds aloft and other reports in the 6-bit DLAC
//! alphabet) and the NOTAM, TFR and airspace products 8 and 11–13 when they carry a DLAC text
//! record. Graphics (NEXRAD, TFR shapes) are counted, not drawn.
//!
//! Ported from dump978 by Oliver Jowett (`uat_decode.c`, GPL-2.0-or-later, © 2015 Oliver Jowett:
//! the uplink header, info frames, APDU header and its four time formats, the DLAC alphabet and
//! the product names) and Stratux (`uatparse/uatparse.go`, BSD-3-Clause, © 2015-2016 Christopher
//! Young: the text record layout of products 8 and 11–13); see THIRD_PARTY.md.

use serde_json::{Value, json};

const APP_DATA: usize = 424;

/// DLAC: ETX, A–Z, then NUL (unused), tab, RS (record separator), LF, `|`, space, `!`…`?`.
const DLAC: &[u8; 64] = b"\x03ABCDEFGHIJKLMNOPQRSTUVWXYZ\x1A\t\x1E\n| !\"#$%&'()*+,-./0123456789:;<=>?";

/// Six-bit DLAC characters packed four to three bytes; a tab's next character is a space count.
pub fn dlac(data: &[u8]) -> String {
    let chars = data.chunks(3).flat_map(|c| {
        let w = c.iter().chain(std::iter::repeat(&0)).take(3).fold(0u32, |a, &b| a << 8 | b as u32);
        // A partial group gives only the characters its bytes hold whole.
        (0..[0, 1, 2, 4][c.len()]).map(move |i| (w >> (18 - 6 * i) & 0x3F) as usize)
    });
    let (mut out, mut tab) = (String::new(), false);
    for ch in chars {
        if tab {
            out.extend(std::iter::repeat_n(' ', ch));
            tab = false;
        } else if ch == 28 {
            tab = true;
        } else {
            out.push(DLAC[ch] as char);
        }
    }
    out
}

pub fn product_name(id: u32) -> &'static str {
    match id {
        0 | 20 => "METAR and SPECI",
        1 | 21 => "TAF",
        2 | 22 => "SIGMET",
        3 | 23 => "Convective SIGMET",
        4 | 24 => "AIRMET",
        5 | 25 => "PIREP",
        6 | 26 => "AWW",
        7 | 27 => "Winds and temperatures aloft",
        8 => "NOTAM, TFR and service status",
        9 => "D-ATIS",
        10 => "TWIP",
        11 => "AIRMET",
        12 => "SIGMET and convective SIGMET",
        13 => "Special use airspace status",
        51..=62 => "NEXRAD",
        63 => "Regional NEXRAD",
        64 => "CONUS NEXRAD",
        81..=83 => "Echo tops",
        101 | 102 => "Lightning",
        351 => "System time",
        352 => "Operational status",
        353 => "Ground station status",
        413 => "Text reports",
        _ => "other",
    }
}

/// The APDU header: product ID, time as text, segmented flag, and the payload.
fn apdu(d: &[u8]) -> Option<(u32, String, bool, &[u8])> {
    if d.len() < 4 {
        return None;
    }
    let product = ((d[0] & 0x1F) as u32) << 6 | (d[1] >> 2) as u32;
    let segmented = d[1] & 0x02 != 0;
    let (time, skip) = match (d[1] & 1) << 1 | d[2] >> 7 {
        0 => (format!("{:02}:{:02}", (d[2] & 0x7C) >> 2, (d[2] & 3) << 4 | d[3] >> 4), 4),
        1 => (format!("{:02}:{:02}:{:02}", (d[2] & 0x7C) >> 2, (d[2] & 3) << 4 | d[3] >> 4, (d[3] & 0x0F) << 2 | d.get(4)? >> 6), 5),
        2 => (format!("{}/{} {:02}:{:02}", (d[2] & 0x78) >> 3, (d[2] & 7) << 2 | d[3] >> 6, (d[3] & 0x3E) >> 1, (d[3] & 1) << 5 | d.get(4)? >> 3), 5),
        _ => (format!("{}/{} {:02}:{:02}:{:02}", (d[2] & 0x78) >> 3, (d[2] & 7) << 2 | d[3] >> 6, (d[3] & 0x3E) >> 1, (d[3] & 1) << 5 | d[4] >> 3, (d[4] & 3) << 3 | d.get(5)? >> 5), 6),
    };
    Some((product, time, segmented, d.get(skip..)?))
}

/// Text reports separated by RS or ETX; each "TYPE LOCATION TIME text".
fn reports(text: &str) -> Vec<Value> {
    text.split(['\x1E', '\x03'])
        .filter(|r| !r.trim().is_empty())
        .map(|r| {
            let mut it = r.splitn(4, ' ');
            let (t, l, w, rest) = (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().unwrap_or(""));
            json!({ "type": t, "location": l, "report_time": w, "text": rest.trim_end() })
        })
        .collect()
}

/// A NOTAM/TFR/airspace text record (record format 2, one record): location, report number and
/// year, active or cancelled, and the text.
fn text_record(product: u32, d: &[u8]) -> Option<Value> {
    if d.len() < 11 || d[0] >> 4 != 2 || d[1] >> 4 != 1 {
        return None;
    }
    let len = u16::from_be_bytes([d[6], d[7]]) as usize;
    let text = dlac(d.get(11..11 + len.checked_sub(5)?)?);
    Some(json!({
        "type": match product {
            8 => "NOTAM",
            11 => "AIRMET",
            12 => "SIGMET",
            _ => "SUA",
        },
        "location": dlac(&d[2..5]).trim_matches(['\x03', ' ']),
        "number": (d[8] as u32) << 6 | (d[9] >> 2) as u32,
        "year": (d[9] & 3) << 5 | d[10] >> 3,
        "active": d[10] & 0x04 != 0,
        "text": text.trim_end_matches(['\x03', '\x1E']).trim_end(),
    }))
}

/// One corrected 432-byte uplink: the ground station, and per FIS-B frame its product and any text.
pub fn decode(f: &[u8]) -> Option<Value> {
    if f.len() < 8 + APP_DATA {
        return None;
    }
    let raw_lat = (f[0] as u32) << 15 | (f[1] as u32) << 7 | (f[2] >> 1) as u32;
    let raw_lon = ((f[2] & 1) as u32) << 23 | (f[3] as u32) << 15 | (f[4] as u32) << 7 | (f[5] >> 1) as u32;
    let lat = raw_lat as f64 * 360.0 / 16_777_216.0;
    let lon = raw_lon as f64 * 360.0 / 16_777_216.0;
    let lat = if lat > 90.0 { lat - 180.0 } else { lat };
    let lon = if lon > 180.0 { lon - 360.0 } else { lon };
    let mut frames = Vec::new();
    if f[6] & 0x20 != 0 {
        let mut d = &f[8..8 + APP_DATA];
        while d.len() >= 2 {
            let (len, kind) = (((d[0] as usize) << 1) | (d[1] >> 7) as usize, d[1] & 0x0F);
            if (len == 0 && kind == 0) || 2 + len > d.len() {
                break;
            }
            let body = &d[2..2 + len];
            d = &d[2 + len..];
            let Some((product, time, segmented, payload)) = apdu(body).filter(|_| kind == 0) else {
                frames.push(json!({ "type": kind }));
                continue;
            };
            let mut fr = json!({ "type": 0, "product_id": product, "product": product_name(product), "time": time });
            if segmented {
                fr["segmented"] = true.into();
            } else if product == 413 {
                fr["reports"] = reports(&dlac(payload)).into();
            } else if matches!(product, 8 | 11 | 12 | 13)
                && let Some(r) = text_record(product, payload)
            {
                fr["reports"] = json!([r]);
            }
            frames.push(fr);
        }
    }
    Some(json!({
        "lat": (lat * 1e4).round() / 1e4,
        "lon": (lon * 1e4).round() / 1e4,
        "position_valid": f[5] & 1 == 1,
        "utc_coupled": f[6] & 0x80 != 0,
        "slot": f[6] & 0x1F,
        "tisb_site": f[7] >> 4,
        "frames": frames,
    }))
}

/// Transmitter side, for tests and the demo radio: DLAC text, and an uplink with one text frame.
pub mod synth {
    use super::*;

    pub fn dlac_encode(text: &str) -> Vec<u8> {
        let codes: Vec<u32> = text.bytes().map(|c| DLAC.iter().position(|&d| d == c.to_ascii_uppercase()).unwrap_or(37) as u32).collect();
        codes
            .chunks(4)
            .flat_map(|c| {
                let w = c.iter().chain(std::iter::repeat(&0)).take(4).fold(0u32, |a, &x| a << 6 | x);
                let n = [0, 1, 2, 3, 3][c.len()];
                w.to_be_bytes()[1..1 + n].to_vec()
            })
            .collect()
    }

    /// A 432-byte uplink from a station at `lat`/`lon` with one product-413 frame of `reports`
    /// (each "TYPE LOC TIME text"), time `hh:mm`.
    pub fn uplink(lat: f64, lon: f64, reports: &[&str], hh: u8, mm: u8) -> Vec<u8> {
        let mut f = vec![0u8; 8 + APP_DATA];
        let rl = (lat.rem_euclid(180.0) * 16_777_216.0 / 360.0).round() as u32;
        let rn = (lon.rem_euclid(360.0) * 16_777_216.0 / 360.0).round() as u32;
        f[0] = (rl >> 15) as u8;
        f[1] = (rl >> 7) as u8;
        f[2] = (rl << 1) as u8 | (rn >> 23) as u8 & 1;
        f[3] = (rn >> 15) as u8;
        f[4] = (rn >> 7) as u8;
        f[5] = (rn << 1) as u8 | 1;
        f[6] = 0x80 | 0x20 | 7;
        f[7] = 0x30;
        let text: String = reports.iter().map(|r| format!("{r}\x1E")).collect();
        let payload = dlac_encode(&text);
        let mut apdu = vec![(413u32 >> 6) as u8, ((413u32 & 0x3F) << 2) as u8, hh << 2 | mm >> 4, (mm & 0x0F) << 4];
        apdu.extend(payload);
        let len = apdu.len();
        f[8] = (len >> 1) as u8;
        f[9] = ((len & 1) << 7) as u8;
        f[10..10 + len].copy_from_slice(&apdu);
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// The first uplink in dump978's `sample-data.txt.gz` (BSD-2-Clause), checked against what
    /// dump978's `uat2text` prints for it.
    #[test]
    fn sample_uplink_matches_the_reference_decoder() {
        let f = hex(include_str!("../testdata/uplink.txt").trim());
        let v = decode(&f).unwrap();
        assert_eq!((v["lat"].as_f64(), v["lon"].as_f64(), v["slot"].as_u64(), v["tisb_site"].as_u64()), (Some(37.3227), Some(-121.755), Some(7), Some(11)));
        assert_eq!(v["utc_coupled"], true);
        let fr = v["frames"].as_array().unwrap();
        let ids: Vec<_> = fr.iter().map(|f| f["product_id"].as_u64().unwrap()).collect();
        assert_eq!(ids, [8, 8, 13, 13, 413]);
        assert_eq!((fr[0]["time"].as_str(), fr[4]["time"].as_str()), (Some("1/23 16:18"), Some("02:06")));
        let r = &fr[4]["reports"][0];
        assert_eq!((r["type"].as_str(), r["location"].as_str(), r["report_time"].as_str()), (Some("WINDS"), Some("BCE"), Some("250000Z")));
        assert!(r["text"].as_str().unwrap().contains("3522+00 3631-13 0141-27 035046 046656 365258"), "{r}");
        // The airspace records carry DLAC text.
        let n = &fr[2]["reports"][0];
        assert_eq!((n["type"].as_str(), n["number"].as_u64(), n["year"].as_u64(), n["active"].as_bool()), (Some("SUA"), Some(9294), Some(15), Some(true)));
        assert!(n["text"].as_str().unwrap().starts_with("SUA 241445 3556903|24878|P|R|3202 LOW|1501241445|1501250130|"), "{n}");
        // TFR shapes (record format 8) have no text.
        assert!(fr[0]["reports"].is_null());
    }

    #[test]
    fn dlac_round_trip_and_short_frames() {
        let t = "METAR KSFO 121856Z 29012KT 10SM FEW008 14/09 A3001";
        assert_eq!(dlac(&synth::dlac_encode(t)), t);
        let u = synth::uplink(40.5, -105.1, &["METAR KDEN 121853Z 36005KT 10SM CLR 02/M08 A3012", "TAF KBJC 121720Z 1218/1318 VRB05KT P6SM SKC"], 18, 56);
        let v = decode(&u).unwrap();
        assert!((v["lat"].as_f64().unwrap() - 40.5).abs() < 1e-3 && (v["lon"].as_f64().unwrap() + 105.1).abs() < 1e-3, "{v}");
        let r = &v["frames"][0]["reports"];
        assert_eq!((r[0]["location"].as_str(), r[1]["type"].as_str(), v["frames"][0]["time"].as_str()), (Some("KDEN"), Some("TAF"), Some("18:56")));
        assert!(decode(&u[..100]).is_none());
        // An info frame longer than what is left ends the list.
        let mut bad = u.clone();
        bad[8] = 0xFF;
        assert_eq!(decode(&bad).unwrap()["frames"], json!([]));
    }
}
