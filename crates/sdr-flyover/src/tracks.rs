//! Aircraft (and ship) tracks: `(icao, [(unix_s, lat, lon, alt_m)])`, from the app's and the
//! command line's decoder logs (ADS-B and AIS), readsb/tar1090 `trace_full` JSON and our own track
//! files, cut into airborne stretches resampled to 1 Hz in ECEF.
// The readsb trace reading is ported from dopplertrack (adsb.py), Copyright (c) 2026 MacCallister Higgins, MIT License (notice in lib.rs).

use crate::doppler::{gradient, interp};
use crate::geo::{P3, dist, geodetic_to_ecef};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

const FT: f64 = 0.3048;

/// (unix s, latitude °, longitude °, altitude m).
pub type TrackPoint = (f64, f64, f64, f64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// ICAO address (lower-case hex), or `mmsi<number>` for a ship.
    pub icao: String,
    /// ICAO type designator (e.g. "C172") when known; "ship" for AIS.
    #[serde(default)]
    pub typ: Option<String>,
    /// Airborne positions in time order.
    pub points: Vec<TrackPoint>,
}

/// One airborne stretch of a track at 1 Hz.
#[derive(Clone, Debug)]
pub struct Segment {
    pub icao: String,
    /// Emission times, unix s.
    pub t: Vec<f64>,
    /// ECEF metres.
    pub pos: Vec<P3>,
    /// m/s.
    pub speed: Vec<f64>,
}

impl Segment {
    /// Indices of the samples with t in [a, b].
    pub fn window(&self, a: f64, b: f64) -> std::ops::Range<usize> {
        self.t.partition_point(|&t| t < a)..self.t.partition_point(|&t| t <= b)
    }
}

impl Track {
    /// The stretches between gaps of more than 90 s, resampled to 1 Hz; shorter than `min_len`
    /// samples are dropped.
    pub fn segments(&self, min_len: usize) -> Vec<Segment> {
        let p = &self.points;
        let mut out = Vec::new();
        let mut start = 0;
        for i in 1..=p.len() {
            if i < p.len() && p[i].0 - p[i - 1].0 <= 90.0 {
                continue;
            }
            let piece = &p[start..i];
            start = i;
            if piece.len() < 2 {
                continue;
            }
            let xp: Vec<f64> = piece.iter().map(|q| q.0).collect();
            let col = |f: fn(&TrackPoint) -> f64| piece.iter().map(f).collect::<Vec<f64>>();
            let (la, lo, al) = (col(|q| q.1), col(|q| q.2), col(|q| q.3));
            let t = crate::arange(xp[0], xp[xp.len() - 1], 1.0);
            if t.len() < min_len.max(2) {
                continue;
            }
            let pos: Vec<P3> = t.iter().map(|&x| geodetic_to_ecef(interp(x, &xp, &la), interp(x, &xp, &lo), interp(x, &xp, &al))).collect();
            if !pos.iter().flatten().all(|v| v.is_finite()) {
                continue;
            }
            let axis = |k: usize| gradient(&pos.iter().map(|q| q[k]).collect::<Vec<_>>(), &t);
            let (gx, gy, gz) = (axis(0), axis(1), axis(2));
            let speed = (0..t.len()).map(|i| (gx[i] * gx[i] + gy[i] * gy[i] + gz[i] * gz[i]).sqrt()).collect();
            out.push(Segment { icao: self.icao.clone(), t, pos, speed });
        }
        out
    }

    /// True if any point lies in (lat_min, lat_max, lon_min, lon_max).
    pub fn touches(&self, bbox: [f64; 4]) -> bool {
        self.points.iter().any(|p| p.1 >= bbox[0] && p.1 <= bbox[1] && p.2 >= bbox[2] && p.2 <= bbox[3])
    }
}

/// One readsb/tar1090 `trace_full` document: airborne rows with a position and an altitude
/// (geometric when given, else barometric), relative to its `timestamp`.
pub fn parse_readsb(d: &Value, fallback_icao: &str) -> Option<Track> {
    let base = d.get("timestamp")?.as_f64().unwrap_or(0.0);
    let mut points = Vec::new();
    for r in d.get("trace")?.as_array()? {
        let Some(r) = r.as_array() else { continue };
        let num = |k: usize| r.get(k).and_then(Value::as_f64);
        let (Some(dt), Some(lat), Some(lon)) = (num(0), num(1), num(2)) else {
            continue;
        };
        // shortcut: ground rows are dropped, not split on; a touch-and-go shorter than 90 s stays one stretch
        if r.get(3).and_then(Value::as_str) == Some("ground") {
            continue;
        }
        let Some(alt_ft) = num(10).or_else(|| num(3)) else {
            continue;
        };
        points.push((base + dt, lat, lon, alt_ft * FT));
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let icao = d.get("icao").and_then(Value::as_str).unwrap_or(fallback_icao).to_ascii_lowercase();
    (!points.is_empty()).then(|| Track { icao, typ: d.get("t").and_then(Value::as_str).map(str::to_string), points })
}

/// A decoded-message line: the command line's `{"kind", "t", "data"}` or the app's daily decode
/// log `{"time", "kind", "data"}`.
fn from_event(line: &Value) -> Option<(String, Option<&'static str>, TrackPoint)> {
    let t = line.get("t").and_then(Value::as_f64).or_else(|| line.get("time")?.as_str().and_then(parse_time))?;
    position_of(line.get("kind")?.as_str()?, line.get("data")?, t)
}

/// The position in one decoder event heard at `t`: an aircraft (ADS-B `aircraft`) or a ship (an
/// AIS position report): (id, type, point). Anything else is None.
pub fn position_of(kind: &str, d: &Value, t: f64) -> Option<(String, Option<&'static str>, TrackPoint)> {
    let lat = d.get("lat")?.as_f64()?;
    let lon = d.get("lon")?.as_f64()?;
    match kind {
        "aircraft" if d["gone"] != true && d["on_ground"] != true => {
            Some((d.get("icao")?.as_str()?.to_ascii_lowercase(), None, (t, lat, lon, d.get("altitude_ft")?.as_f64()? * FT)))
        }
        "ais" if d["kind"] == "position" => Some((format!("mmsi{}", d.get("mmsi")?.as_u64()?), Some("ship"), (t, lat, lon, 0.0))),
        _ => None,
    }
}

/// Tracks from text: one readsb trace document, or lines of our track files and decoder logs.
pub fn parse_text(text: &str) -> Result<Vec<Track>, String> {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        if v.get("trace").is_some() {
            return parse_readsb(&v, "").map(|t| vec![t]).ok_or_else(|| "a readsb trace with no airborne positions".into());
        }
        if v.get("points").is_some() {
            return serde_json::from_value(v).map(|t| vec![t]).map_err(|e| e.to_string());
        }
    }
    let mut out = Vec::new();
    let mut events: BTreeMap<String, (Option<&str>, Vec<TrackPoint>)> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("points").is_some() {
            out.push(serde_json::from_value::<Track>(v).map_err(|e| format!("track line: {e}"))?);
        } else if v.get("trace").is_some() {
            out.extend(parse_readsb(&v, ""));
        } else if let Some((id, typ, p)) = from_event(&v) {
            let e = events.entry(id).or_insert((typ, Vec::new()));
            e.1.push(p);
        }
    }
    for (icao, (typ, mut points)) in events {
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        // an aircraft event repeats the last position until a new one comes: keep each one's first time
        points.dedup_by(|b, a| a.1 == b.1 && a.2 == b.2);
        out.push(Track { icao, typ: typ.map(str::to_string), points });
    }
    if out.is_empty() {
        return Err("no tracks found (expected readsb traces, decoder logs with aircraft or AIS positions, or track files)".into());
    }
    Ok(out)
}

/// Our track file: one JSON object per line.
pub fn to_lines(tracks: &[Track]) -> String {
    tracks.iter().filter_map(|t| serde_json::to_string(t).ok()).map(|l| l + "\n").collect()
}

/// Engine classes, from a type list the user provides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Prop,
    Jet,
    Helicopter,
}

/// Designator → class, e.g. from a CSV with a `Designator` column (the ICAO Doc 8643 layout)
/// or plain `C172,Piston` lines. A line's class is read from its words: helicopter or rotor,
/// jet, or piston/turboprop/electric/prop.
#[derive(Clone, Debug, Default)]
pub struct Types(HashMap<String, Class>);

impl Types {
    pub fn parse(text: &str) -> Types {
        let mut lines = text.lines();
        let header: Vec<String> = text.lines().next().unwrap_or("").split(',').map(|s| s.trim().trim_matches('"').to_ascii_lowercase()).collect();
        let col = header.iter().position(|h| h == "designator");
        if col.is_some() {
            lines.next();
        }
        let mut m = HashMap::new();
        for l in lines {
            let sep = |c: char| c == ',' || (col.is_none() && c.is_whitespace());
            let fields: Vec<&str> = l.split(sep).map(|s| s.trim().trim_matches('"')).collect();
            let Some(des) = fields.get(col.unwrap_or(0)).filter(|d| !d.is_empty()) else {
                continue;
            };
            let low = l.to_ascii_lowercase();
            let class = if low.contains("helicopter") || low.contains("rotor") || low.contains("gyrocopter") {
                Class::Helicopter
            } else if low.contains("jet") {
                Class::Jet
            } else if ["piston", "turboprop", "electric", "prop"].iter().any(|k| low.contains(k)) {
                Class::Prop
            } else {
                continue;
            };
            m.entry(des.to_ascii_uppercase()).or_insert(class);
        }
        Types(m)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn class(&self, typ: Option<&str>) -> Option<Class> {
        self.0.get(&typ?.to_ascii_uppercase()).copied()
    }

    /// Keeps propeller aircraft, helicopters, ships and unknowns that do not fly like a jet.
    pub fn keep(&self, t: &Track) -> bool {
        match self.class(t.typ.as_deref()) {
            Some(Class::Jet) => false,
            Some(_) => true,
            None => t.typ.as_deref() == Some("ship") || !flies_like_a_jet(t),
        }
    }
}

/// Above 10.7 km (35 000 ft, over turboprop ceilings) or faster than 190 m/s (370 kt) over ground
/// most of the time it is airborne (the 90th percentile of speeds over 10 s or more).
pub fn flies_like_a_jet(t: &Track) -> bool {
    if t.points.iter().any(|p| p.3 > 10_700.0) {
        return true;
    }
    let ecef: Vec<P3> = t.points.iter().map(|p| geodetic_to_ecef(p.1, p.2, p.3)).collect();
    let mut speeds = Vec::new();
    let mut j = 0;
    for i in 0..t.points.len() {
        j = j.max(i);
        while j < t.points.len() && t.points[j].0 - t.points[i].0 < 10.0 {
            j += 1;
        }
        if j < t.points.len() && t.points[j].0 - t.points[i].0 < 120.0 {
            speeds.push(dist(ecef[i], ecef[j]) / (t.points[j].0 - t.points[i].0));
        }
    }
    if speeds.is_empty() {
        return false;
    }
    speeds.sort_by(f64::total_cmp);
    speeds[(speeds.len() * 9 / 10).min(speeds.len() - 1)] > 190.0
}

/// Unix seconds from a number, an ISO-8601 / RFC 3339 time ("YYYY-MM-DDThh:mm:ssZ",
/// "…+02:00", "YYYY-MM-DD hh:mm:ss", a date alone) taken as UTC when it has no offset.
pub fn parse_time(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(x) = s.parse::<f64>() {
        return Some(x);
    }
    let b = s.as_bytes();
    let num = |a: usize, n: usize| -> Option<i64> { s.get(a..a + n).filter(|x| x.bytes().all(|c| c.is_ascii_digit()))?.parse().ok() };
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (y, m, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let days = days_from_civil(y, m, d);
    let mut secs = 0.0;
    let mut rest = &s[10..];
    if let Some(r) = rest.strip_prefix(['T', 't', ' ']) {
        let (h, mi) = (num(11, 2)?, num(14, 2)?);
        if r.as_bytes().get(2) != Some(&b':') || h > 23 || mi > 59 {
            return None;
        }
        let tail = &r[5..];
        let sec_len = tail.strip_prefix(':').map_or(0, |t| 1 + t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len()));
        let sec: f64 = if sec_len > 1 { tail[1..sec_len].parse().ok()? } else { 0.0 };
        secs = (h * 3600 + mi * 60) as f64 + sec;
        rest = &tail[sec_len..];
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) && &o[3..4] == ":" => {
            let v = o[1..3].parse::<i64>().ok()? * 3600 + o[4..6].parse::<i64>().ok()? * 60;
            if o.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    Some((days * 86400 - offset) as f64 + secs)
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Reading and writing track files (native: gzip and folders).
#[cfg(not(target_arch = "wasm32"))]
pub mod file {
    use super::*;
    use std::io::{Read, Write};
    use std::path::Path;

    pub fn gunzip(b: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        flate2::read::MultiGzDecoder::new(b).read_to_end(&mut out).map_err(|e| format!("gzip: {e}"))?;
        Ok(out)
    }

    /// Tracks from bytes, gzipped or not.
    pub fn parse_bytes(b: &[u8]) -> Result<Vec<Track>, String> {
        let b = if b.starts_with(&[0x1f, 0x8b]) { gunzip(b)? } else { b.to_vec() };
        parse_text(&String::from_utf8_lossy(&b))
    }

    /// A track file, decoder log or readsb trace (gzipped or not), or a folder holding readsb
    /// `trace_full_*.json` files at any depth (an extracted day archive).
    pub fn load(path: &Path) -> Result<Vec<Track>, String> {
        let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
        if !path.is_dir() {
            return parse_bytes(&std::fs::read(path).map_err(|e| err(&e))?).map_err(|e| err(&e));
        }
        let mut out = Vec::new();
        let mut dirs = vec![path.to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).map_err(|e| err(&e))?.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if p.is_dir() {
                    dirs.push(p);
                } else if name.starts_with("trace_full_") && name.ends_with(".json") {
                    // a corrupt document is treated as missing, as in a day archive some are
                    out.extend(std::fs::read(&p).ok().and_then(|b| parse_bytes(&b).ok()).into_iter().flatten());
                }
            }
        }
        if out.is_empty() {
            return Err(err(&"no readsb trace_full_*.json files with airborne positions"));
        }
        Ok(out)
    }

    /// Writes our track file, gzipped JSON lines.
    pub fn save(path: &Path, tracks: &[Track]) -> Result<(), String> {
        let err = |e: std::io::Error| format!("{}: {e}", path.display());
        let f = std::fs::File::create(path).map_err(err)?;
        let mut gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
        gz.write_all(to_lines(tracks).as_bytes()).map_err(err)?;
        gz.finish().map_err(err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_parse() {
        assert_eq!(parse_time("1700000000.5"), Some(1_700_000_000.5));
        assert_eq!(parse_time("1970-01-02"), Some(86400.0));
        assert_eq!(parse_time("2000-03-01T00:00:00Z"), Some(951_868_800.0));
        assert_eq!(parse_time("2000-03-01T01:00:00+01:00"), Some(951_868_800.0));
        assert_eq!(parse_time("2000-03-01 00:00:01.25"), Some(951_868_801.25));
        assert_eq!(parse_time("2000-02-29T23:00-01:00"), Some(951_868_800.0));
        assert!(parse_time("2000-13-01").is_none() && parse_time("yesterday").is_none() && parse_time("2000-03-01T00:00:00+0100").is_none());
    }

    fn readsb_doc() -> Value {
        // the layout of readsb's trace_full files: [dt, lat, lon, alt ft | "ground", gs kt, track, flags, vrate, details, source, geom alt ft, …]
        let mut rows = vec![serde_json::json!([0.0, 40.0, -74.0, "ground", 5.0, 0.0, 0, null, null, "adsb_icao", null])];
        for i in 1..200 {
            let dt = i as f64 * 5.0;
            rows.push(serde_json::json!([dt, 40.0 + 0.001 * i as f64, -74.0, 3000, 110.0, 0.0, 0, 0, null, "adsb_icao", 3100]));
        }
        rows.push(serde_json::json!([1000.0, null, null, 3000, 110.0]));
        serde_json::json!({ "icao": "A1B2C3", "r": "N1", "t": "C172", "timestamp": 1_700_000_000.0, "trace": rows })
    }

    #[test]
    fn readsb_traces_import_and_tracks_round_trip() {
        let tracks = parse_text(&readsb_doc().to_string()).unwrap();
        assert_eq!(tracks.len(), 1);
        let t = &tracks[0];
        assert_eq!((t.icao.as_str(), t.typ.as_deref()), ("a1b2c3", Some("C172")));
        assert_eq!(t.points.len(), 199, "the ground row and the row without a position are dropped");
        assert!((t.points[0].3 - 3100.0 * FT).abs() < 1e-9, "geometric altitude preferred");
        let segs = t.segments(20);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].t.len(), 990);
        assert!(segs[0].speed[500] > 20.0 && segs[0].speed[500] < 25.0, "{}", segs[0].speed[500]); // 111 m per 5 s
        let back = parse_text(&to_lines(&tracks)).unwrap();
        assert_eq!(back, tracks);
        assert!(parse_text("{\"trace\": []}").is_err() && parse_text("hello").is_err());
    }

    #[test]
    fn decoder_logs_give_aircraft_and_ship_tracks() {
        let lines = [
            r#"{"kind":"aircraft","t":100.0,"data":{"icao":"4B1805","lat":47.0,"lon":8.0,"altitude_ft":3000}}"#,
            r#"{"kind":"aircraft","t":101.0,"data":{"icao":"4B1805","lat":47.0,"lon":8.0,"altitude_ft":3000}}"#,
            r#"{"time":"1970-01-01T00:01:50+00:00","kind":"aircraft","data":{"icao":"4B1805","lat":47.01,"lon":8.0,"altitude_ft":3100}}"#,
            r#"{"kind":"aircraft","t":120.0,"data":{"icao":"4B1805","lat":47.02,"lon":8.0,"altitude_ft":3100,"gone":true}}"#,
            r#"{"kind":"aircraft","t":120.0,"data":{"icao":"ABCDEF","lat":47.02,"lon":8.0}}"#,
            r#"{"kind":"ais","t":100.0,"data":{"kind":"position","mmsi":211000000,"lat":54.0,"lon":10.0}}"#,
            r#"{"kind":"ais","t":100.0,"data":{"kind":"base_station","mmsi":2190000,"lat":54.0,"lon":10.0}}"#,
            "not json",
        ];
        let tracks = parse_text(&lines.join("\n")).unwrap();
        assert_eq!(tracks.len(), 2);
        let a = tracks.iter().find(|t| t.icao == "4b1805").unwrap();
        assert_eq!(a.points.len(), 2, "repeats and the final 'gone' event are dropped");
        assert_eq!(a.points[1].0, 110.0);
        let s = tracks.iter().find(|t| t.icao == "mmsi211000000").unwrap();
        assert_eq!(s.typ.as_deref(), Some("ship"));
    }

    #[test]
    fn type_lists_and_the_jet_heuristic() {
        let csv = "AircraftDescription,Description,Designator,EngineCount,EngineType\nLandPlane,L1P,C172,1,Piston\nLandPlane,L2J,B738,2,Jet\nHelicopter,H1T,EC35,2,Turboshaft\n";
        let types = Types::parse(csv);
        assert_eq!(types.len(), 3);
        assert_eq!(types.class(Some("b738")), Some(Class::Jet));
        assert_eq!(types.class(Some("EC35")), Some(Class::Helicopter));
        assert_eq!(Types::parse("PC12,Turboprop\nGLF5 jet").class(Some("PC12")), Some(Class::Prop));
        let fly = |v: f64, alt: f64, typ: &str| Track {
            icao: "x".into(),
            typ: Some(typ.into()),
            points: (0..60).map(|i| (i as f64 * 5.0, 40.0 + v * 5.0 * i as f64 / 111_000.0, 0.0, alt)).collect(),
        };
        assert!(!types.keep(&fly(60.0, 1000.0, "B738")), "a listed jet goes");
        assert!(types.keep(&fly(240.0, 1000.0, "C172")), "a listed prop stays");
        assert!(types.keep(&fly(70.0, 1500.0, "ZZZZ")) && !types.keep(&fly(240.0, 9000.0, "ZZZZ")) && !types.keep(&fly(120.0, 11_000.0, "ZZZZ")));
    }
}
