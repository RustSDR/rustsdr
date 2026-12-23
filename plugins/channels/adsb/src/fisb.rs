//! UAT ground uplinks: FIS-B weather and flight information (USA, 978 MHz), receive only. An
//! uplink frame carries the ground station's position and up to 424 bytes of information frames;
//! type 0 frames are FIS-B APDUs: a product ID, a time and the product's data. The text products
//! are read: product 413 (METAR, TAF, PIREP, winds aloft and other reports in the 6-bit DLAC
//! alphabet) and the NOTAM, TFR and airspace products 8 and 11–13 when they carry a DLAC text
//! record. A graphic record (record format 8: a TFR or airspace polygon, circle or point) becomes
//! a `shape`, and the regional and CONUS NEXRAD products 63 and 64 become `nexrad` blocks of
//! 32 × 4 radar bins. Products split over several uplinks (segmented) are only marked
//! `segmented`, not read.
//!
//! Ported from dump978 by Oliver Jowett (`uat_decode.c`, GPL-2.0-or-later, © 2015 Oliver Jowett:
//! the uplink header, info frames, APDU header and its four time formats, the DLAC alphabet and
//! the product names) and Stratux (`uatparse/uatparse.go`, `uatparse/nexrad.go`, BSD-3-Clause,
//! © 2015-2016 Christopher Young: the text and graphic overlay records of products 8 and 11–13,
//! the NEXRAD block grid and run-length bins); see THIRD_PARTY.md.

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

/// `n` bits of `d` from bit `at`, most significant first.
fn bits(d: &[u8], at: usize, n: usize) -> Option<u32> {
    (at..at + n).try_fold(0u32, |a, i| Some(a << 1 | (d.get(i / 8)? >> (7 - i % 8) & 1) as u32))
}

/// The APDU header: product ID, time as text, whether the product is segmented, and the payload.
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

/// What products 8 and 11–13 are.
fn twgo_type(product: u32) -> &'static str {
    match product {
        8 => "NOTAM",
        11 => "AIRMET",
        12 => "SIGMET",
        _ => "SUA",
    }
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
        "type": twgo_type(product),
        "location": dlac(&d[2..5]).trim_matches(['\x03', ' ']),
        "number": (d[8] as u32) << 6 | (d[9] >> 2) as u32,
        "year": (d[9] & 3) << 5 | d[10] >> 3,
        "active": d[10] & 0x04 != 0,
        "text": text.trim_end_matches(['\x03', '\x1E']).trim_end(),
    }))
}

/// Raw longitude and latitude in units of 360° / 2^`n` as (lat, lon) in degrees, ±180/±90.
fn geo(lon: u32, lat: u32, n: u32) -> [f64; 2] {
    let unit = 360.0 / (1u32 << n) as f64;
    let (lat, lon) = (lat as f64 * unit, lon as f64 * unit);
    let r = |v: f64| (v * 1e5).round() / 1e5;
    [r(if lat > 90.0 { lat - 180.0 } else { lat }), r(if lon > 180.0 { lon - 360.0 } else { lon })]
}

/// A start or end time of a graphic record in date-time format `f` (1 month, day, hour, minute;
/// 2 day, hour, minute; 3 hour, minute; 0 none). Each takes four bytes whatever its format.
fn record_time(d: &[u8], f: u8) -> Option<Option<String>> {
    d.get(3)?;
    Some(match f {
        1 => Some(format!("{}/{} {:02}:{:02}", d[0], d[1], d[2], d[3])),
        2 => Some(format!("{} {:02}:{:02}", d[0], d[1], d[2])),
        3 => Some(format!("{:02}:{:02}", d[0], d[1])),
        _ => None,
    })
}

/// The graphic overlay record (record format 8, one record) of products 8 and 11–13: its report
/// number and year, label, valid times and shape. Geometry 3 is a polygon (MSL) and 9 a point
/// (AGL), each vertex 6 bytes (19-bit longitude and latitude, altitude in 100 ft); 7 (MSL) and
/// 8 (AGL) a circle, 14 bytes (18-bit bottom and top centres, bottom in 5 ft and top in 500 ft
/// steps, east-west and north-south radius in 0.2 NM). Other geometries, more than one record and
/// records with the parameter flag set are not read.
fn shape(product: u32, d: &[u8]) -> Option<Value> {
    if d.get(1)? >> 4 != 1 {
        return None;
    }
    let r = d.get(6..)?;
    let mut s = json!({
        "type": twgo_type(product),
        "number": bits(r, 10, 14)?,
        "year": r.get(3)? >> 1,
    });
    let mut i = 5;
    if r.get(4)? & 1 == 1 {
        s["label"] = dlac(r.get(5..14)?).trim_matches(['\x03', ' ']).into();
        i += 9;
    } else {
        i += 2;
    }
    let (qual, param) = (r.get(i)? & 0x40 != 0, r.get(i)? & 0x20 != 0);
    if param {
        return None;
    }
    i += 2 + if qual { 3 } else { 0 };
    let (opts, dtf, geom) = (r.get(i)? >> 6, r.get(i)? >> 4 & 3, r.get(i)? & 0x0F);
    let n = (r.get(i + 1)? & 0x3F) as usize + 1;
    i += 2;
    for (bit, key) in [(1, "start"), (2, "end")] {
        if opts & bit != 0 {
            if let Some(t) = record_time(r.get(i..)?, dtf)? {
                s[key] = t.into();
            }
            i += 4;
        }
    }
    match geom {
        3 | 9 => {
            let pts = (0..if geom == 3 { n } else { 1 })
                .map(|k| {
                    let at = (i + 6 * k) * 8;
                    Some(geo(bits(r, at, 19)?, bits(r, at + 19, 19)?, 19))
                })
                .collect::<Option<Vec<_>>>()?;
            s["shape"] = if geom == 3 { "polygon" } else { "point" }.into();
            s["alt_ft"] = (bits(r, i * 8 + 38, 10)? * 100).into();
            s["points"] = json!(pts);
        }
        7 | 8 => {
            r.get(i + 13)?;
            let at = i * 8;
            s["shape"] = "circle".into();
            s["points"] = json!([geo(bits(r, at, 18)?, bits(r, at + 18, 18)?, 18)]);
            s["alt_ft"] = json!([bits(r, at + 72, 7)? * 5, bits(r, at + 79, 7)? * 500]);
            // shortcut: an ellipse drawn as a circle of its larger radius; draw both radii if
            // real circles turn out to differ.
            let radius = bits(r, at + 86, 9)?.max(bits(r, at + 95, 9)?);
            s["radius_nm"] = (radius as f64 * 0.2).into();
        }
        _ => return None,
    }
    s["agl"] = matches!(geom, 8 | 9).into();
    Some(s)
}

/// One NEXRAD block (products 63 and 64): its north-west corner and size in degrees and 128 bins
/// (32 across, 4 rows from the north) of level 0–7, from run-length bytes (count − 1 in the top
/// five bits, level in the bottom three). Blocks of "no echo" bitmaps (element 0) give None.
fn nexrad(d: &[u8]) -> Option<Value> {
    if d.len() < 4 || d[0] & 0x80 == 0 {
        return None;
    }
    let mut bins = Vec::with_capacity(128);
    for &b in &d[3..] {
        bins.extend(std::iter::repeat_n(b & 7, (b >> 3) as usize + 1));
        if bins.len() >= 128 {
            break;
        }
    }
    if bins.len() != 128 {
        return None;
    }
    let mut block = ((d[0] & 0x0F) as u32) << 16 | (d[1] as u32) << 8 | d[2] as u32;
    let scale = [1.0, 5.0, 9.0, 1.0][(d[0] >> 4 & 3) as usize];
    // Above 60° (block 405000 on) the blocks are twice as wide (Stratux `block_location`).
    let wide = block >= 405_000;
    if wide {
        block &= !1;
    }
    let (h, w) = (4.0 / 60.0, if wide { 96.0 } else { 48.0 } / 60.0);
    let lat = h * (block / 450) as f64;
    let lon = (block % 450) as f64 * 48.0 / 60.0;
    let r = |v: f64| (v * 1e5).round() / 1e5;
    Some(json!({
        "block": block,
        "lat_n": r(if d[0] & 0x40 != 0 { -lat } else { lat + h }),
        "lon_w": r(if lon > 180.0 { lon - 360.0 } else { lon }),
        "height": r(h * scale),
        "width": r(w * scale),
        "bins": bins,
    }))
}

/// Fills frame `fr` from the payload of product `product`'s whole APDU.
fn product(fr: &mut Value, product: u32, payload: &[u8]) {
    match product {
        413 => fr["reports"] = reports(&dlac(payload)).into(),
        8 | 11..=13 if payload.first().is_some_and(|b| b >> 4 == 8) => {
            if let Some(s) = shape(product, payload) {
                fr["shapes"] = json!([s]);
            }
        }
        8 | 11..=13 => {
            if let Some(r) = text_record(product, payload) {
                fr["reports"] = json!([r]);
            }
        }
        63 | 64 => {
            if let Some(n) = nexrad(payload) {
                fr["nexrad"] = n;
            }
        }
        _ => {}
    }
}

/// One corrected 432-byte uplink: the ground station, and per FIS-B frame its product and any
/// text, shape or radar block.
pub fn decode(f: &[u8]) -> Option<Value> {
    if f.len() < 8 + APP_DATA {
        return None;
    }
    let raw_lat = (f[0] as u32) << 15 | (f[1] as u32) << 7 | (f[2] >> 1) as u32;
    let raw_lon = ((f[2] & 1) as u32) << 23 | (f[3] as u32) << 15 | (f[4] as u32) << 7 | (f[5] >> 1) as u32;
    let [lat, lon] = geo(raw_lon, raw_lat, 24);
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
            let Some((id, time, segmented, payload)) = apdu(body).filter(|_| kind == 0) else {
                frames.push(json!({ "type": kind }));
                continue;
            };
            let mut fr = json!({ "type": 0, "product_id": id, "product": product_name(id), "time": time });
            if segmented {
                fr["segmented"] = true.into();
            } else {
                product(&mut fr, id, payload);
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

/// Transmitter side, for tests and the demo radio: DLAC text, APDUs and uplinks.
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

    /// Writes `v`'s low `n` bits into `d` from bit `at`, most significant first.
    fn put(d: &mut [u8], at: usize, n: usize, v: u32) {
        for i in 0..n {
            let (byte, bit) = ((at + i) / 8, 7 - (at + i) % 8);
            d[byte] = d[byte] & !(1 << bit) | ((v >> (n - 1 - i) & 1) as u8) << bit;
        }
    }

    /// An APDU of `product` at `hh:mm` with `payload`.
    pub fn apdu(product: u32, hh: u8, mm: u8, payload: &[u8]) -> Vec<u8> {
        let mut a = vec![0u8; 4];
        put(&mut a, 3, 11, product);
        put(&mut a, 17, 5, hh as u32);
        put(&mut a, 22, 6, mm as u32);
        a.extend(payload);
        a
    }

    /// A 432-byte uplink from a station at `lat`/`lon` carrying `apdus` as FIS-B frames.
    pub fn uplink_with(lat: f64, lon: f64, apdus: &[Vec<u8>]) -> Vec<u8> {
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
        let mut at = 8;
        for a in apdus {
            let len = a.len();
            f[at] = (len >> 1) as u8;
            f[at + 1] = ((len & 1) << 7) as u8;
            f[at + 2..at + 2 + len].copy_from_slice(a);
            at += 2 + len;
        }
        f
    }

    /// A 432-byte uplink from a station at `lat`/`lon` with one product-413 frame of `reports`
    /// (each "TYPE LOC TIME text"), time `hh:mm`.
    pub fn uplink(lat: f64, lon: f64, reports: &[&str], hh: u8, mm: u8) -> Vec<u8> {
        let text: String = reports.iter().map(|r| format!("{r}\x1E")).collect();
        uplink_with(lat, lon, &[apdu(413, hh, mm, &dlac_encode(&text))])
    }

    /// The payload of a regional NEXRAD block (product 63) holding the point `lat`/`lon` (north,
    /// below 60°), its 128 bins `levels` (0–7) run-length coded.
    pub fn nexrad(lat: f64, lon: f64, levels: &[u8; 128]) -> Vec<u8> {
        let block = (lat * 15.0) as u32 * 450 + (lon.rem_euclid(360.0) / 0.8) as u32;
        let mut d = vec![0x80 | (block >> 16) as u8, (block >> 8) as u8, block as u8];
        for run in levels.chunk_by(|a, b| a == b) {
            for part in run.chunks(32) {
                d.push(((part.len() - 1) << 3) as u8 | part[0] & 7);
            }
        }
        d
    }

    /// The payload of a product-8 graphic record: TFR `number` as a polygon of `points` (lat,
    /// lon) up to `alt_ft` MSL, valid from `start` to `end` (hour, minute).
    pub fn tfr(number: u32, points: &[(f64, f64)], alt_ft: u32, start: (u8, u8), end: (u8, u8)) -> Vec<u8> {
        let mut r = vec![0u8; 11];
        put(&mut r, 10, 14, number);
        r[3] = 26 << 1;
        // Numeric label 0, element and object bytes 0; start and end as hh:mm (four bytes each),
        // an MSL polygon.
        r[9] = 3 << 6 | 3 << 4 | 3;
        r[10] = (points.len() - 1) as u8;
        r.extend([start.0, start.1, 0, 0, end.0, end.1, 0, 0]);
        for &(lat, lon) in points {
            let mut v = [0u8; 6];
            let raw = |x: f64, m: f64| (x.rem_euclid(m) * 524_288.0 / 360.0).round() as u32;
            put(&mut v, 0, 19, raw(lon, 360.0));
            put(&mut v, 19, 19, raw(lat, 180.0));
            put(&mut v, 38, 10, alt_ft / 100);
            r.extend(v);
        }
        let len = r.len() as u32;
        put(&mut r, 0, 10, len);
        let mut d = vec![0x80, 0x10, 0, 0, 0, 0];
        d.extend(r);
        d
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
        // NOTAM graphics (record format 8) have no text: here an airport's point, the right place.
        assert!(fr[0]["reports"].is_null());
        let g = &fr[0]["shapes"][0];
        assert_eq!((g["label"].as_str(), g["number"].as_u64(), g["shape"].as_str(), g["agl"].as_bool()), (Some("KSCK"), Some(12045), Some("point"), Some(true)), "{g}");
        assert_eq!((&g["points"], g["start"].as_str(), g["end"].as_str()), (&json!([[37.89391, -121.23756]]), Some("1/23 16:18"), Some("1/24 23:59")));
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

    #[test]
    fn segmented_products_are_only_marked() {
        let p = synth::tfr(77, &[(38.0, -77.0), (38.2, -77.0), (38.2, -76.8)], 18_000, (12, 0), (18, 30));
        let mut a = synth::apdu(8, 12, 0, &p);
        a[1] |= 0x02;
        let v = decode(&synth::uplink_with(38.9, -77.0, &[a])).unwrap();
        let f = &v["frames"][0];
        assert!(f["segmented"] == true && f["shapes"].is_null() && f["reports"].is_null(), "{f}");
    }

    #[test]
    fn tfr_shape_round_trip_and_a_cut_record() {
        let pts = [(38.85, -77.04), (38.95, -77.04), (38.95, -76.9), (38.85, -76.9)];
        let p = synth::tfr(4321, &pts, 18_000, (14, 5), (20, 0));
        let u = synth::uplink_with(38.9, -77.0, &[synth::apdu(8, 14, 5, &p)]);
        let v = decode(&u).unwrap();
        let s = &v["frames"][0]["shapes"][0];
        assert_eq!((s["type"].as_str(), s["number"].as_u64(), s["shape"].as_str(), s["alt_ft"].as_u64(), s["agl"].as_bool()), (Some("NOTAM"), Some(4321), Some("polygon"), Some(18_000), Some(false)), "{s}");
        assert_eq!((s["start"].as_str(), s["end"].as_str()), (Some("14:05"), Some("20:00")));
        for (got, want) in s["points"].as_array().unwrap().iter().zip(pts) {
            assert!((got[0].as_f64().unwrap() - want.0).abs() < 1e-3 && (got[1].as_f64().unwrap() - want.1).abs() < 1e-3, "{got}");
        }
        // The record cut short, an unknown geometry, the parameter flag or two records: no shape.
        assert!(shape(8, &p[..p.len() - 3]).is_none());
        let with = |at: usize, f: &dyn Fn(u8) -> u8| {
            let mut q = p.clone();
            q[at] = f(q[at]);
            shape(8, &q)
        };
        assert!(with(6 + 9, &|b| b & 0xF0 | 15).is_none());
        assert!(with(6 + 7, &|b| b | 0x20).is_none());
        assert!(with(1, &|_| 0x20).is_none());
        // A circle (geometry 8, AGL): bottom centre, bottom in 5 ft and top in 500 ft steps, the
        // larger radius.
        let mut c = p[..6 + 11].to_vec();
        c[6 + 9] = 8;
        let mut v = [0u8; 14];
        let raw = |x: f64, m: f64| (x.rem_euclid(m) * 262_144.0 / 360.0).round() as u32;
        for (at, n, x) in [(0, 18, raw(-77.0, 360.0)), (18, 18, raw(38.9, 180.0)), (72, 7, 40), (79, 7, 36), (86, 9, 15), (95, 9, 25)] {
            for k in 0..n {
                v[(at + k) / 8] |= ((x >> (n - 1 - k) & 1) as u8) << (7 - (at + k) % 8);
            }
        }
        c.extend(v);
        let s = shape(8, &c).unwrap();
        assert_eq!((s["shape"].as_str(), &s["alt_ft"], s["radius_nm"].as_f64(), s["agl"].as_bool()), (Some("circle"), &json!([200, 18_000]), Some(5.0), Some(true)), "{s}");
        assert!((s["points"][0][0].as_f64().unwrap() - 38.9).abs() < 2e-3 && (s["points"][0][1].as_f64().unwrap() + 77.0).abs() < 2e-3, "{s}");
    }

    #[test]
    fn nexrad_round_trip_and_bad_blocks() {
        let mut lv = [0u8; 128];
        lv[40..60].fill(3);
        lv[70] = 7;
        let p = synth::nexrad(55.62, 12.65, &lv);
        let u = synth::uplink_with(55.62, 12.65, &[synth::apdu(63, 18, 50, &p)]);
        let n = decode(&u).unwrap()["frames"][0]["nexrad"].clone();
        assert_eq!(n["bins"], json!(lv.to_vec()));
        let (la, lo, h, w) = (n["lat_n"].as_f64().unwrap(), n["lon_w"].as_f64().unwrap(), n["height"].as_f64().unwrap(), n["width"].as_f64().unwrap());
        assert!(la - h <= 55.62 && 55.62 <= la && lo <= 12.65 && 12.65 <= lo + w, "{n}");
        assert!((h - 4.0 / 60.0).abs() < 1e-4 && (w - 0.8).abs() < 1e-4);
        // Too few bins, or too many, and the empty-block bitmap: no block.
        assert!(nexrad(&p[..p.len() - 1]).is_none());
        assert!(nexrad(&[p.as_slice(), &[0xF8]].concat()).is_some(), "bytes past 128 bins are ignored");
        assert!(nexrad(&[p[0], p[1], p[2], 0xFF]).is_none());
        assert!(nexrad(&[p[0] & 0x7F, p[1], p[2], 0x00]).is_none());
        // The real sample's regional NEXRAD frames are all empty-block bitmaps (no rain).
        let v = decode(&hex(include_str!("../testdata/uplink_nexrad.txt").trim())).unwrap();
        let fr = v["frames"].as_array().unwrap();
        assert!(fr.len() > 10 && fr.iter().all(|f| f["product_id"] == 63 && f["nexrad"].is_null()));
    }
}
