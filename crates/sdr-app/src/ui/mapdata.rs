//! Map layers fetched only when the user asks, never bundled:
//! - airports: OurAirports `airports.csv` (public domain);
//! - aircraft registrations and types: the OpenSky Network aircraft database
//!   (`aircraftDatabase.csv`, crowdsourced, no licence stated; OpenSky's terms of use apply);
//! - weather: METARs from the aviationweather.gov Data API (US government, public domain);
//! - OpenSky Network state vectors as a second aircraft source, off by default (anonymous use:
//!   400 requests a day, so one a minute while on);
//! - amateur repeaters in view from OpenStreetMap (ODbL) through the Overpass API, on a click,
//!   kept for the session;
//! - ships from Fintraffic's Digitraffic AIS API (CC BY 4.0, Finnish and Baltic waters) as a second
//!   ships source, off by default, once a minute while on; never mixed into the ships heard here.
//!
//! The two databases are kept in `<config>/mapdata/` on the desktop; in the browser they last the
//! session. Everything read is untrusted: bad rows are skipped and fields are capped. The
//! aircraft database's owner column is never read (owners are often private people).

use super::theme;
use crate::platform::{Download, Got, download};
use eframe::egui::{self, Color32, RichText};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) const AIRPORTS_URL: &str = "https://davidmegginson.github.io/ourairports-data/airports.csv";
pub(crate) const AIRPORT_FREQS_URL: &str = "https://davidmegginson.github.io/ourairports-data/airport-frequencies.csv";
pub(crate) const AIRCRAFT_URL: &str = "https://s3.opensky-network.org/data-samples/metadata/aircraftDatabase.csv";
/// Zone outlines from HB9HIL's hamradio-zones-geojson (MIT), downloaded on request, never bundled.
pub(crate) const CQ_ZONES_URL: &str = "https://raw.githubusercontent.com/HB9HIL/hamradio-zones-geojson/main/cqzones.geojson";
pub(crate) const ITU_ZONES_URL: &str = "https://raw.githubusercontent.com/HB9HIL/hamradio-zones-geojson/main/ituzones.geojson";
/// Natural Earth 1:50m land outline (public domain), downloaded on request for the AIS
/// land-stranding check (`sdr_session::landmask`), never bundled.
pub(crate) const COASTLINE_URL: &str = "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/master/geojson/ne_50m_land.geojson";
#[cfg(not(target_arch = "wasm32"))]
const COASTLINE_FILE: &str = "ne_50m_land.geojson";
/// Current activation spots from the programmes' public APIs, fetched only when the user asks and
/// kept in memory for the session (never written to disk). Each spot carries the reference's position.
pub(crate) const POTA_SPOTS_URL: &str = "https://api.pota.app/spot/activator";
pub(crate) const SOTA_SPOTS_URL: &str = "https://api-db2.sota.org.uk/api/spots/-1/all/all";
pub(crate) const WWFF_SPOTS_URL: &str = "https://spots.wwff.co/static/spots.json";
/// Overpass API for OpenStreetMap queries (repeaters in view).
const OVERPASS_URL: &str = "https://overpass-api.de/api/interpreter?data=";
/// Longest text kept from any field.
const FIELD_MAX: usize = 60;
/// A download larger than this is refused (the aircraft database is about 95 MB).
const FILE_MAX: usize = 300 << 20;
/// Seconds between refreshes while a live layer is on.
const METAR_EVERY_S: f64 = 600.0;
const OPENSKY_EVERY_S: f64 = 60.0;
const DIGITRAFFIC_EVERY_S: f64 = 60.0;
/// Fintraffic's AIS positions (asked for around the view) and vessel names; gzip is required.
const DIGITRAFFIC_LOCATIONS: &str = "https://meri.digitraffic.fi/api/ais/v1/locations";
const DIGITRAFFIC_VESSELS: &str = "https://meri.digitraffic.fi/api/ais/v1/vessels";
const DIGITRAFFIC_HEADERS: [(&str, &str); 2] = [("Accept-Encoding", "gzip"), ("Digitraffic-User", "RustSDR")];
/// The credit CC BY asks for, shown on the map while the layer is on.
pub(crate) const DIGITRAFFIC_CREDIT: &str = "Ships: Fintraffic / digitraffic.fi, CC BY 4.0";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Airport {
    pub ident: String,
    pub name: String,
    /// 3 large, 2 medium, 1 small airport (heliports, seaplane bases and closed ones are left out).
    pub size: u8,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Metar {
    pub id: String,
    pub lat: f64,
    pub lon: f64,
    /// VFR, MVFR, IFR or LIFR (may be empty).
    pub category: String,
    pub raw: String,
}

/// A CQ or ITU zone: its number, where to put the number label (lat, lon, from the dataset) and the
/// boundary rings (each a closed list of (lat, lon)).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Zone {
    pub number: u32,
    pub loc: (f64, f64),
    pub rings: Vec<Vec<(f64, f64)>>,
}

/// An aircraft reported by OpenSky.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Traffic {
    /// Lower-case hex, as OpenSky sends it.
    pub icao: String,
    pub callsign: String,
    pub lat: f64,
    pub lon: f64,
    pub altitude_ft: Option<f64>,
    pub track_deg: f64,
}

/// A ship reported by Digitraffic.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OnlineShip {
    pub mmsi: u32,
    pub lat: f64,
    pub lon: f64,
    /// Knots and degrees; `None` where AIS says "not available".
    pub sog_kn: Option<f64>,
    pub cog_deg: Option<f64>,
    pub heading_deg: Option<f64>,
    pub nav_stat: u32,
}

/// What Digitraffic's vessel list says about one MMSI.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OnlineVessel {
    pub name: String,
    pub callsign: String,
    pub ship_type: u32,
}

/// One POTA, SOTA or WWFF activation spot: who is on, where, and the reference being activated.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActivationSpot {
    /// "POTA", "SOTA" or "WWFF".
    pub program: &'static str,
    pub call: String,
    pub freq_mhz: f64,
    pub mode: String,
    /// Park or summit code, e.g. "US-3654" or "W6/CC-062".
    pub reference: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

fn cap(s: &str) -> String {
    s.trim().chars().take(FIELD_MAX).collect()
}

/// A number from JSON whether it came as a number or a string (frequencies arrive as both).
fn num(v: &serde_json::Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())
}

/// Activation spots from POTA's `/spot/activator`: frequency in kHz as a string, position from the
/// park. Spots flagged invalid, or without a callsign, a positive frequency or a position, are skipped.
pub(crate) fn parse_pota(json: &str) -> Vec<ActivationSpot> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            if s["invalid"].as_str().is_some_and(|x| !x.is_empty()) {
                return None;
            }
            let (lat, lon) = (s["latitude"].as_f64()?, s["longitude"].as_f64()?);
            let call = Some(cap(s["activator"].as_str()?)).filter(|c| !c.is_empty())?;
            let freq_mhz = num(&s["frequency"]).filter(|f| *f > 0.0)? / 1000.0;
            Some(ActivationSpot { program: "POTA", call, freq_mhz, mode: cap(s["mode"].as_str().unwrap_or_default()), reference: cap(s["reference"].as_str().unwrap_or_default()), name: cap(s["name"].as_str().unwrap_or_default()), lat, lon })
        })
        .collect()
}

/// Activation spots from SOTA's `/api/spots/-1/all/all`: frequency in MHz, position from the summit
/// (the deprecated placeholder rows carry no position and so are skipped).
pub(crate) fn parse_sota(json: &str) -> Vec<ActivationSpot> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let (lat, lon) = (s["latitude"].as_f64()?, s["longitude"].as_f64()?);
            let call = Some(cap(s["activatorCallsign"].as_str()?)).filter(|c| !c.is_empty())?;
            let freq_mhz = num(&s["frequency"]).filter(|f| *f > 0.0)?;
            Some(ActivationSpot { program: "SOTA", call, freq_mhz, mode: cap(s["mode"].as_str().unwrap_or_default()), reference: cap(s["summitCode"].as_str().unwrap_or_default()), name: cap(s["summitName"].as_str().unwrap_or_default()), lat, lon })
        })
        .collect()
}

/// Activation spots from WWFF's `spots.json`: frequency in kHz as a number, position from the reference.
pub(crate) fn parse_wwff(json: &str) -> Vec<ActivationSpot> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let (lat, lon) = (s["latitude"].as_f64()?, s["longitude"].as_f64()?);
            let call = Some(cap(s["activator"].as_str()?)).filter(|c| !c.is_empty())?;
            let freq_mhz = num(&s["frequency_khz"]).filter(|f| *f > 0.0)? / 1000.0;
            Some(ActivationSpot { program: "WWFF", call, freq_mhz, mode: cap(s["mode"].as_str().unwrap_or_default()), reference: cap(s["reference"].as_str().unwrap_or_default()), name: cap(s["reference_name"].as_str().unwrap_or_default()), lat, lon })
        })
        .collect()
}

/// The fields of one CSV line: commas split, double quotes group, `""` is a quote.
pub(crate) fn csv_fields(line: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = line.trim_end_matches('\r').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// Lines of a CSV with a header, as (column index by name, rows).
fn csv_rows(text: &str) -> (HashMap<String, usize>, impl Iterator<Item = Vec<String>> + '_) {
    let mut lines = text.lines();
    let head = lines.next().map(csv_fields).unwrap_or_default();
    (head.into_iter().enumerate().map(|(i, h)| (h, i)).collect(), lines.map(csv_fields))
}

/// Airports from OurAirports' `airports.csv`; large, medium and small airports with a position.
pub(crate) fn parse_airports(text: &str) -> Vec<Airport> {
    let (col, rows) = csv_rows(text);
    let (Some(&id), Some(&kind), Some(&name), Some(&la), Some(&lo)) = (col.get("ident"), col.get("type"), col.get("name"), col.get("latitude_deg"), col.get("longitude_deg")) else {
        return Vec::new();
    };
    rows.filter_map(|r| {
        let size = match r.get(kind)?.as_str() {
            "large_airport" => 3,
            "medium_airport" => 2,
            "small_airport" => 1,
            _ => return None,
        };
        let (lat, lon) = (r.get(la)?.parse::<f64>().ok()?, r.get(lo)?.parse::<f64>().ok()?);
        let (ident, name) = (cap(r.get(id)?), cap(r.get(name)?));
        ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some(Airport { ident, name, size, lat, lon })
    })
    .collect()
}

/// Communication frequencies from OurAirports' `airport-frequencies.csv`, grouped by the airport's
/// `ident` (which matches [`Airport::ident`]): each is (type such as "TWR"/"ATIS"/"APP", MHz). Rows
/// without an ident or a positive frequency are skipped; at most a few dozen are kept per airport.
pub(crate) fn parse_airport_freqs(text: &str) -> HashMap<String, Vec<(String, f64)>> {
    let (col, rows) = csv_rows(text);
    let (Some(&id), Some(&ty), Some(&mhz)) = (col.get("airport_ident"), col.get("type"), col.get("frequency_mhz")) else {
        return HashMap::new();
    };
    let mut out: HashMap<String, Vec<(String, f64)>> = HashMap::new();
    for r in rows {
        let Some(freq) = r.get(mhz).and_then(|s| s.parse::<f64>().ok()).filter(|f| (0.0..100_000.0).contains(f)) else { continue };
        let Some(ident) = r.get(id).map(|s| cap(s)).filter(|s| !s.is_empty()) else { continue };
        let list = out.entry(ident).or_default();
        if list.len() < 40 {
            list.push((cap(r.get(ty).map_or("", |s| s)), freq));
        }
    }
    out
}

/// ICAO address (lower-case hex) → "registration · type code · maker model · operator", from the
/// OpenSky aircraft database. Rows without an address or anything to say are skipped.
pub(crate) fn parse_aircraft_db(text: &str) -> HashMap<String, String> {
    let (col, rows) = csv_rows(text);
    let Some(&icao) = col.get("icao24") else { return HashMap::new() };
    let fields: Vec<Option<usize>> = ["registration", "typecode", "manufacturername", "model", "operator"].iter().map(|k| col.get(*k).copied()).collect();
    rows.filter_map(|r| {
        let key = r.get(icao)?.trim().to_ascii_lowercase();
        (key.len() == 6 && key.chars().all(|c| c.is_ascii_hexdigit())).then_some(())?;
        let get = |i: Option<usize>| i.and_then(|i| r.get(i)).map(|s| cap(s)).unwrap_or_default();
        let maker_model = [get(fields[2]), get(fields[3])].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        let parts: Vec<String> = [get(fields[0]), get(fields[1]), maker_model, get(fields[4])].into_iter().filter(|s| !s.is_empty()).collect();
        (!parts.is_empty()).then(|| (key, parts.join(" · ")))
    })
    .collect()
}

/// The Overpass query for amateur repeaters in (south, west, north, east), percent-encoded.
pub(crate) fn repeaters_query((s, w, n, e): (f64, f64, f64, f64)) -> String {
    let q = format!("[out:json][timeout:25];nwr[\"communication:amateur_radio:repeater\"]({s:.3},{w:.3},{n:.3},{e:.3});out center 2000;");
    q.bytes().map(|b| if b.is_ascii_alphanumeric() || b".-_".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Repeaters from an Overpass answer (OpenStreetMap's `communication:amateur_radio:repeater`
/// tagging: callsign, output frequency and shift in Hz, CTCSS, emission designator), as map spots.
pub(crate) fn parse_repeaters(json: &str) -> Vec<ActivationSpot> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|el| {
            let (lat, lon) = match (el["lat"].as_f64(), el["lon"].as_f64()) {
                (Some(a), Some(b)) => (a, b),
                _ => (el["center"]["lat"].as_f64()?, el["center"]["lon"].as_f64()?),
            };
            let t = &el["tags"];
            let tag = |k: &str| t[format!("communication:amateur_radio{k}")].as_str().map(cap).unwrap_or_default();
            let hz = |k: &str| tag(k).replace([' ', '+'], "").parse::<f64>().ok();
            let value = tag(":repeater");
            let call = Some(tag(":callsign")).filter(|c| !c.is_empty()).unwrap_or(if value == "yes" { "?".into() } else { value });
            let freq_mhz = hz(":repeater:frequency_out").map_or(0.0, |f| f / 1e6);
            let mut about = Vec::new();
            if let Some(s) = hz(":repeater:shift").filter(|s| *s != 0.0) {
                about.push(format!("shift {:+.1} kHz", s / 1e3));
            }
            if let Some(c) = Some(tag(":repeater:ctcss")).filter(|c| !c.is_empty()) {
                about.push(format!("CTCSS {c}"));
            }
            if let Some(b) = Some(tag(":repeater:toneburst")).filter(|c| !c.is_empty()) {
                about.push(format!("tone burst {b}"));
            }
            let mode = tag(":repeater:modulation");
            let name = t["name"].as_str().map(cap).unwrap_or_default();
            Some(ActivationSpot { program: "Repeater", call, freq_mhz, mode, reference: about.join(" · "), name, lat, lon })
        })
        .collect()
}

/// METARs from the aviationweather.gov Data API (`/api/data/metar?bbox=…&format=json`).
pub(crate) fn parse_metars(json: &str) -> Vec<Metar> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let s = |m: &serde_json::Value, k: &str| m[k].as_str().map(cap).unwrap_or_default();
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let (lat, lon) = (m["lat"].as_f64()?, m["lon"].as_f64()?);
            let id = Some(s(m, "icaoId")).filter(|i| !i.is_empty())?;
            // The raw report is longer than other fields; keep it whole up to a sane length.
            let raw = m["rawOb"].as_str().unwrap_or("").chars().take(300).collect();
            Some(Metar { id, lat, lon, category: s(m, "fltCat"), raw })
        })
        .collect()
}

/// Aircraft with a position from OpenSky's `/api/states/all` answer.
pub(crate) fn parse_opensky(json: &str) -> Vec<Traffic> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v["states"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let icao = s[0].as_str().map(cap).filter(|i| i.len() == 6)?;
            Some(Traffic {
                icao,
                callsign: s[1].as_str().map(cap).unwrap_or_default(),
                lon: s[5].as_f64()?,
                lat: s[6].as_f64()?,
                altitude_ft: s[7].as_f64().map(|m| m / 0.3048),
                track_deg: s[10].as_f64().unwrap_or(0.0),
            })
        })
        .collect()
}

/// Ships from Digitraffic's `/api/ais/v1/locations` GeoJSON. AIS "not available" values (speed
/// 102.3, course 360, heading 511) become `None`.
pub(crate) fn parse_digitraffic(json: &str) -> Vec<OnlineShip> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let (c, p) = (&f["geometry"]["coordinates"], &f["properties"]);
            let (lon, lat) = (c[0].as_f64()?, c[1].as_f64()?);
            let mmsi = u32::try_from(f["mmsi"].as_u64().or(p["mmsi"].as_u64())?).ok()?;
            ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some(())?;
            let within = |k: &str, max: f64| p[k].as_f64().filter(|x| (0.0..max).contains(x));
            Some(OnlineShip { mmsi, lat, lon, sog_kn: within("sog", 102.3), cog_deg: within("cog", 360.0), heading_deg: within("heading", 360.0), nav_stat: p["navStat"].as_u64().unwrap_or(15) as u32 })
        })
        .collect()
}

/// Names, callsigns and ship types from Digitraffic's `/api/ais/v1/vessels` list.
pub(crate) fn parse_digitraffic_vessels(json: &str) -> HashMap<u32, OnlineVessel> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let mmsi = u32::try_from(x["mmsi"].as_u64()?).ok()?;
            let s = |k: &str| x[k].as_str().map(cap).unwrap_or_default();
            Some((mmsi, OnlineVessel { name: s("name"), callsign: s("callSign"), ship_type: x["shipType"].as_u64().unwrap_or(0) as u32 }))
        })
        .collect()
}

/// Digitraffic's positions within a circle around the view (its diagonal, at most 1000 km), from
/// the last half hour (the API's default is a day).
fn digitraffic_url((s, w, n, e): (f64, f64, f64, f64)) -> String {
    let (lat, lon) = ((s + n) / 2.0, (w + e) / 2.0);
    let km_x = (e - w) * 111.3 * lat.to_radians().cos();
    let km = (((n - s) * 111.3).hypot(km_x) / 2.0).clamp(1.0, 1000.0);
    let from_ms = (crate::ui::decoders::unix_now() - 1800.0).max(0.0) as u64 * 1000;
    format!("{DIGITRAFFIC_LOCATIONS}?latitude={lat:.4}&longitude={lon:.4}&radius={km:.0}&from={from_ms}")
}

/// Zone polygons from a hamradio-zones-geojson FeatureCollection. `num_key` and `loc_key` name the
/// zone-number and label-position properties (`cq_zone_number`/`cq_zone_name_loc`, or the ITU pair).
/// GeoJSON coordinates are [lon, lat]; the dataset's `_loc` is [lat, lon].
pub(crate) fn parse_zones(json: &str, num_key: &str, loc_key: &str) -> Vec<Zone> {
    fn ring_of(r: &serde_json::Value) -> Option<Vec<(f64, f64)>> {
        let pts: Vec<(f64, f64)> = r.as_array()?.iter().filter_map(|p| Some((p[1].as_f64()?, p[0].as_f64()?))).collect();
        (!pts.is_empty()).then_some(pts)
    }
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let number = f["properties"][num_key].as_u64()? as u32;
            let loc = f["properties"][loc_key].as_array().filter(|a| a.len() == 2);
            let loc = loc.map_or((0.0, 0.0), |a| (a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0)));
            let g = &f["geometry"];
            // Polygon: [ring, …]; MultiPolygon: [[ring, …], …]; a ring is [[lon, lat], …].
            let rings: Vec<Vec<(f64, f64)>> = match g["type"].as_str() {
                Some("Polygon") => g["coordinates"].as_array().into_iter().flatten().filter_map(ring_of).collect(),
                Some("MultiPolygon") => g["coordinates"].as_array().into_iter().flatten().flat_map(|poly| poly.as_array().into_iter().flatten()).filter_map(ring_of).collect(),
                _ => Vec::new(),
            };
            (!rings.is_empty()).then_some(Zone { number, loc, rings })
        })
        .collect()
}

/// The colour of a METAR's flight category (the usual aviation colours).
pub(crate) fn category_colour(cat: &str) -> Color32 {
    match cat {
        "VFR" => Color32::from_rgb(40, 180, 70),
        "MVFR" => Color32::from_rgb(50, 110, 240),
        "IFR" => Color32::from_rgb(220, 50, 50),
        "LIFR" => Color32::from_rgb(200, 60, 200),
        _ => Color32::from_gray(140),
    }
}

/// What a download is for.
#[derive(Clone, Copy, PartialEq)]
enum Job {
    Airports,
    AirportFreqs,
    Aircraft,
    Metars,
    OpenSky,
    Ships,
    Vessels,
    CqZones,
    ItuZones,
    Coastline,
    Pota,
    Sota,
    Wwff,
    Repeaters,
}

/// The airports, aircraft database, zone outlines and coastline read from disk.
#[cfg(not(target_arch = "wasm32"))]
type Kept = (Vec<Airport>, HashMap<String, Vec<(String, f64)>>, HashMap<String, String>, Vec<Zone>, Vec<Zone>, Option<Arc<sdr_session::landmask::Land>>);

/// The layers, what is on, and downloads under way.
#[derive(Default)]
pub(crate) struct MapData {
    pub(crate) airports: Vec<Airport>,
    /// Airport `ident` → its communication frequencies (type, MHz); shown on hover over a marker.
    pub(crate) airport_freqs: HashMap<String, Vec<(String, f64)>>,
    pub(crate) aircraft: HashMap<String, String>,
    pub(crate) metars: Vec<Metar>,
    pub(crate) traffic: Vec<Traffic>,
    pub(crate) cq_zones: Vec<Zone>,
    pub(crate) itu_zones: Vec<Zone>,
    /// Coastline for the AIS land-stranding check, downloaded on request. Shared (Arc) with the AIS
    /// spoof detector, which the app syncs it into each frame.
    pub(crate) land: Option<Arc<sdr_session::landmask::Land>>,
    /// POTA, SOTA and WWFF activation spots, fetched on request and kept only for the session.
    pub(crate) spots: Vec<ActivationSpot>,
    /// Amateur repeaters from OpenStreetMap, fetched for the view on request, for the session.
    pub(crate) repeaters: Vec<ActivationSpot>,
    pub(crate) show_repeaters: bool,
    pub(crate) show_airports: bool,
    pub(crate) show_metars: bool,
    pub(crate) show_cq_zones: bool,
    pub(crate) show_itu_zones: bool,
    pub(crate) show_spots: bool,
    /// OpenSky as a second aircraft source; off until the user switches it on.
    pub(crate) opensky: bool,
    /// Digitraffic as a second ships source; off until the user switches it on.
    pub(crate) digitraffic: bool,
    pub(crate) online_ships: Vec<OnlineShip>,
    pub(crate) vessels: HashMap<u32, OnlineVessel>,
    /// The map's view as (south, west, north, east), set each frame the map draws.
    pub(crate) bounds: Option<(f64, f64, f64, f64)>,
    /// The kept databases, read and parsed off the UI thread (desktop).
    #[cfg(not(target_arch = "wasm32"))]
    loaded: bool,
    #[cfg(not(target_arch = "wasm32"))]
    kept: Option<std::sync::mpsc::Receiver<Kept>>,
    jobs: Vec<(Job, Download)>,
    /// App time of the last METAR and OpenSky request.
    metar_at: f64,
    opensky_at: f64,
    ships_at: f64,
    pub(crate) status: Option<String>,
    /// The kind the Map is asked to open on (a "Show on the map"), taken on its next draw.
    pub(crate) want: Option<crate::ui::aircraft::MapKind>,
    /// The frame the Map last drew in: a gap means it has just come to the front.
    pub(crate) drawn: u64,
}

#[cfg(not(target_arch = "wasm32"))]
fn kept(name: &str) -> Option<std::path::PathBuf> {
    crate::app::config_dir().map(|d| d.join("mapdata").join(name))
}

impl MapData {
    /// Reads the databases kept from an earlier download (desktop), once, on a thread: the
    /// aircraft database takes a second or two to parse.
    fn load(&mut self, _ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !std::mem::replace(&mut self.loaded, true) {
                let (tx, rx) = std::sync::mpsc::channel();
                let ctx = _ctx.clone();
                std::thread::spawn(move || {
                    let read = |n: &str| kept(n).and_then(|p| std::fs::read(p).ok()).map(|b| String::from_utf8_lossy(&b).into_owned());
                    let airports = read("airports.csv").map(|t| parse_airports(&t)).unwrap_or_default();
                    let freqs = read("airport-frequencies.csv").map(|t| parse_airport_freqs(&t)).unwrap_or_default();
                    let aircraft = read("aircraftDatabase.csv").map(|t| parse_aircraft_db(&t)).unwrap_or_default();
                    let cq = read("cqzones.geojson").map(|t| parse_zones(&t, "cq_zone_number", "cq_zone_name_loc")).unwrap_or_default();
                    let itu = read("ituzones.geojson").map(|t| parse_zones(&t, "itu_zone_number", "itu_zone_name_loc")).unwrap_or_default();
                    let land = read(COASTLINE_FILE).and_then(|t| sdr_session::landmask::Land::from_geojson(&t).ok()).map(Arc::new);
                    _ = tx.send((airports, freqs, aircraft, cq, itu, land));
                    ctx.request_repaint();
                });
                self.kept = Some(rx);
            }
            if let Some(Ok((airports, freqs, aircraft, cq, itu, land))) = self.kept.as_ref().map(|r| r.try_recv()) {
                self.kept = None;
                // A download that finished first wins.
                if self.airports.is_empty() {
                    self.show_airports = !airports.is_empty();
                    self.airports = airports;
                }
                if self.airport_freqs.is_empty() {
                    self.airport_freqs = freqs;
                }
                if self.aircraft.is_empty() {
                    self.aircraft = aircraft;
                }
                // Kept zones stay off until the user switches them on (they are busy outlines).
                if self.cq_zones.is_empty() {
                    self.cq_zones = cq;
                }
                if self.itu_zones.is_empty() {
                    self.itu_zones = itu;
                }
                if self.land.is_none() {
                    self.land = land;
                }
            }
        }
    }

    fn busy(&self, job: Job) -> bool {
        self.jobs.iter().any(|j| j.0 == job)
    }

    fn start(&mut self, ctx: &egui::Context, job: Job, url: &str) {
        if !self.busy(job) {
            self.jobs.push((job, download(ctx, url)));
        }
    }

    /// Each frame the map is open: loads kept files, takes finished downloads in, and refreshes
    /// the live layers when they are due: the aircraft ones on the aircraft map, the ships one on
    /// the ships map. `now` is app time (s).
    pub(crate) fn frame(&mut self, ctx: &egui::Context, now: f64, ships_map: bool) {
        self.load(ctx);
        let bbox = self.bounds;
        if let Some((s, w, n, e)) = bbox {
            if self.show_metars && !ships_map && now - self.metar_at > METAR_EVERY_S {
                self.metar_at = now;
                self.start(ctx, Job::Metars, &format!("https://aviationweather.gov/api/data/metar?bbox={s:.2},{w:.2},{n:.2},{e:.2}&format=json"));
            }
            if self.opensky && !ships_map && now - self.opensky_at > OPENSKY_EVERY_S {
                self.opensky_at = now;
                self.start(ctx, Job::OpenSky, &format!("https://opensky-network.org/api/states/all?lamin={s:.2}&lomin={w:.2}&lamax={n:.2}&lomax={e:.2}"));
            }
            if self.digitraffic && ships_map && now - self.ships_at > DIGITRAFFIC_EVERY_S {
                self.ships_at = now;
                if self.vessels.is_empty() {
                    self.jobs.push((Job::Vessels, crate::platform::download_with(ctx, DIGITRAFFIC_VESSELS, &DIGITRAFFIC_HEADERS)));
                }
                if !self.busy(Job::Ships) {
                    self.jobs.push((Job::Ships, crate::platform::download_with(ctx, &digitraffic_url((s, w, n, e)), &DIGITRAFFIC_HEADERS)));
                }
            }
        }
        if !self.opensky {
            self.traffic.clear();
        }
        if !self.digitraffic {
            self.online_ships.clear();
        }
        let mut i = 0;
        while i < self.jobs.len() {
            let got = match self.jobs[i].1.check() {
                Got::Waiting => {
                    i += 1;
                    continue;
                }
                Got::Done(r) => r,
                Got::Gone => Err("the download stopped".into()),
            };
            let job = self.jobs.remove(i).0;
            match got.and_then(|b| if b.len() > FILE_MAX { Err("the file is too large".into()) } else { Ok(b) }) {
                Ok(bytes) => self.take(job, &bytes),
                Err(e) => self.status = Some(format!("Download failed: {e}")),
            }
        }
    }

    // shortcut: a fresh download is parsed on the UI thread (a second or two for the aircraft
    // database, once, after the user asked for it); move it to a thread if that hitch matters.
    fn take(&mut self, job: Job, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        #[cfg(not(target_arch = "wasm32"))]
        let keep = |name: &str| {
            if let Some(p) = kept(name) {
                _ = p.parent().map(std::fs::create_dir_all);
                _ = std::fs::write(p, bytes);
            }
        };
        match job {
            Job::Airports => {
                self.airports = parse_airports(&text);
                self.show_airports = true;
                self.status = Some(format!("{} airports", self.airports.len()));
                #[cfg(not(target_arch = "wasm32"))]
                if !self.airports.is_empty() {
                    keep("airports.csv");
                }
            }
            Job::AirportFreqs => {
                self.airport_freqs = parse_airport_freqs(&text);
                self.status = Some(format!("{} airports with frequencies", self.airport_freqs.len()));
                #[cfg(not(target_arch = "wasm32"))]
                if !self.airport_freqs.is_empty() {
                    keep("airport-frequencies.csv");
                }
            }
            Job::Aircraft => {
                self.aircraft = parse_aircraft_db(&text);
                self.status = Some(format!("{} aircraft registrations", self.aircraft.len()));
                #[cfg(not(target_arch = "wasm32"))]
                if !self.aircraft.is_empty() {
                    keep("aircraftDatabase.csv");
                }
            }
            Job::Metars => self.metars = parse_metars(&text),
            Job::OpenSky if self.opensky => self.traffic = parse_opensky(&text),
            Job::OpenSky => {}
            // Kept to the view: the API is asked for a circle around it.
            Job::Ships if self.digitraffic => {
                let (s, w, n, e) = self.bounds.unwrap_or((-90.0, -180.0, 90.0, 180.0));
                self.online_ships = parse_digitraffic(&text);
                self.online_ships.retain(|x| (s..=n).contains(&x.lat) && (w..=e).contains(&x.lon));
            }
            Job::Ships => {}
            Job::Vessels => self.vessels = parse_digitraffic_vessels(&text),
            Job::CqZones => {
                self.cq_zones = parse_zones(&text, "cq_zone_number", "cq_zone_name_loc");
                self.show_cq_zones = !self.cq_zones.is_empty();
                self.status = Some(format!("{} CQ zones", self.cq_zones.len()));
                #[cfg(not(target_arch = "wasm32"))]
                if !self.cq_zones.is_empty() {
                    keep("cqzones.geojson");
                }
            }
            Job::ItuZones => {
                self.itu_zones = parse_zones(&text, "itu_zone_number", "itu_zone_name_loc");
                self.show_itu_zones = !self.itu_zones.is_empty();
                self.status = Some(format!("{} ITU zones", self.itu_zones.len()));
                #[cfg(not(target_arch = "wasm32"))]
                if !self.itu_zones.is_empty() {
                    keep("ituzones.geojson");
                }
            }
            Job::Coastline => match sdr_session::landmask::Land::from_geojson(&text) {
                Ok(l) => {
                    self.status = Some(format!("Coastline: {} land polygons", l.len()));
                    self.land = Some(Arc::new(l));
                    #[cfg(not(target_arch = "wasm32"))]
                    keep(COASTLINE_FILE);
                }
                Err(e) => self.status = Some(format!("Coastline: {e}")),
            },
            // Spots are never written to disk: they are stale within minutes.
            Job::Pota => self.merge_spots("POTA", parse_pota(&text)),
            Job::Sota => self.merge_spots("SOTA", parse_sota(&text)),
            Job::Wwff => self.merge_spots("WWFF", parse_wwff(&text)),
            Job::Repeaters => {
                self.repeaters = parse_repeaters(&text);
                self.show_repeaters = true;
                self.status = Some(format!("{} repeaters in view (OpenStreetMap)", self.repeaters.len()));
            }
        }
    }

    /// Replaces one programme's spots with a fresh fetch, keeping the others.
    fn merge_spots(&mut self, program: &str, spots: Vec<ActivationSpot>) {
        self.spots.retain(|s| s.program != program);
        self.spots.extend(spots);
        self.show_spots = true;
        self.status = Some(format!("{} activations", self.spots.len()));
    }

    /// What the aircraft database says about an ICAO address.
    pub(crate) fn aircraft(&self, icao: &str) -> Option<&str> {
        self.aircraft.get(&icao.to_ascii_lowercase()).map(String::as_str)
    }

    /// The coastline download/loaded row, for the AIS land-stranding check. Shown in the Stations
    /// map's Layers menu (where the warning appears) as well as inside the aircraft `panel`.
    pub(crate) fn coastline_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal_wrapped(|ui| {
            if self.land.is_none() {
                if ui.add_enabled(!self.busy(Job::Coastline), egui::Button::new("Download coastline")).on_hover_text("Natural Earth 1:50m land outline (about 3 MB, public domain), from the natural-earth-vector dataset, downloaded only when you click; kept in the settings folder, nothing sent. Used for the Stations map's land-stranding warning — AIS targets reporting a position on land.").clicked() {
                    self.start(&ctx, Job::Coastline, COASTLINE_URL);
                }
            } else {
                ui.label(RichText::new("Coastline loaded (AIS land check)").small().color(theme::TEXT_DIM));
            }
        });
    }

    /// The ships map's layer: Digitraffic as a second source.
    pub(crate) fn ships_panel(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.digitraffic, "Digitraffic ships (Finnish and Baltic waters)").on_hover_text(
            "Ships in view from Fintraffic's Digitraffic AIS service, once a minute while on, drawn hollow beside the ships your own radio hears. Covers Finnish waters and much of the Baltic Sea only. Never added to your AIS log, MQTT or statistics. Data: Fintraffic / digitraffic.fi, CC BY 4.0.",
        );
    }

    /// The layer switches and downloads, for the Map's side panel.
    pub(crate) fn panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
        if !theme::fold(ui, "Map layers", "") {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if self.airports.is_empty() {
                let r = ui.add_enabled(!self.busy(Job::Airports), egui::Button::new("Download airports"));
                if r.on_hover_text("OurAirports' airports.csv (about 13 MB, public domain), from davidmegginson.github.io").clicked() {
                    self.start(&ctx, Job::Airports, AIRPORTS_URL);
                }
            } else {
                ui.checkbox(&mut self.show_airports, format!("Airports ({})", self.airports.len())).on_hover_text("Data: OurAirports (public domain). Small airports show when zoomed in. Point at one for its frequencies.");
                if self.airport_freqs.is_empty() {
                    let r = ui.add_enabled(!self.busy(Job::AirportFreqs), egui::Button::new("Download frequencies"));
                    if r.on_hover_text("OurAirports' airport-frequencies.csv (about 2 MB, public domain): tower, approach, ground and ATIS frequencies, shown when you point at an airport.").clicked() {
                        self.start(&ctx, Job::AirportFreqs, AIRPORT_FREQS_URL);
                    }
                } else {
                    ui.label(dim(&format!("Frequencies: {}", self.airport_freqs.len())));
                }
            }
            if self.aircraft.is_empty() {
                let r = ui.add_enabled(!self.busy(Job::Aircraft), egui::Button::new("Download aircraft types"));
                if r.on_hover_text("The OpenSky Network aircraft database (about 95 MB): registration, type and operator for each ICAO address, shown with the aircraft you receive. Crowdsourced, no licence stated; OpenSky's terms of use apply.").clicked() {
                    self.start(&ctx, Job::Aircraft, AIRCRAFT_URL);
                }
            } else {
                ui.label(dim(&format!("Aircraft types: {} (OpenSky Network)", self.aircraft.len())));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.show_metars, "Weather (METAR)")
                .on_hover_text("Airport weather reports in view from aviationweather.gov, refreshed every 10 minutes: green VFR, blue marginal, red IFR, magenta low IFR. Point at a dot for the report.");
            ui.checkbox(&mut self.opensky, "OpenSky aircraft")
                .on_hover_text("Aircraft in view from the OpenSky Network, once a minute (anonymous use allows 400 requests a day), drawn blue. A second source next to your own ADS-B; off by default.");
        });
        let mut pending: Vec<(Job, &str)> = Vec::new();
        ui.horizontal_wrapped(|ui| {
            for (zones, show, job, url, short) in [
                (&self.cq_zones, &mut self.show_cq_zones, Job::CqZones, CQ_ZONES_URL, "CQ"),
                (&self.itu_zones, &mut self.show_itu_zones, Job::ItuZones, ITU_ZONES_URL, "ITU"),
            ] {
                let busy = self.jobs.iter().any(|j| j.0 == job);
                if zones.is_empty() {
                    if ui.add_enabled(!busy, egui::Button::new(format!("Download {short} zones"))).on_hover_text(format!("{short} zone outlines from the hamradio-zones-geojson dataset by HB9HIL (MIT), downloaded only when you click; kept in the settings folder.")).clicked() {
                        pending.push((job, url));
                    }
                } else {
                    ui.checkbox(show, format!("{short} zones ({})", zones.len())).on_hover_text(format!("{short} zone boundaries on the map. Data: hamradio-zones-geojson (HB9HIL, MIT)."));
                }
            }
        });
        for (job, url) in pending {
            self.start(&ctx, job, url);
        }
        self.coastline_panel(ui);
        ui.horizontal_wrapped(|ui| {
            let busy = self.busy(Job::Pota) || self.busy(Job::Sota) || self.busy(Job::Wwff);
            let label = if self.spots.is_empty() { "Download POTA/SOTA/WWFF spots" } else { "Refresh spots" };
            if ui.add_enabled(!busy, egui::Button::new(label)).on_hover_text("Current POTA (parks), SOTA (summits) and WWFF (flora/fauna) activations, fetched from their public spot APIs only when you click. Kept in memory for this session, never saved.").clicked() {
                self.start(&ctx, Job::Pota, POTA_SPOTS_URL);
                self.start(&ctx, Job::Sota, SOTA_SPOTS_URL);
                self.start(&ctx, Job::Wwff, WWFF_SPOTS_URL);
            }
            if !self.spots.is_empty() {
                ui.checkbox(&mut self.show_spots, format!("Activations ({})", self.spots.len())).on_hover_text("POTA, SOTA and WWFF activations on the map. Point at one for the callsign, frequency, mode and reference.");
            }
        });
        ui.horizontal_wrapped(|ui| {
            let label = if self.repeaters.is_empty() { "Find repeaters in view" } else { "Find again in view" };
            let r = ui.add_enabled(!self.busy(Job::Repeaters) && self.bounds.is_some(), egui::Button::new(label));
            if r.on_hover_text("Amateur repeaters mapped in OpenStreetMap (© OpenStreetMap contributors, ODbL), fetched for the area on the map through the Overpass API only when you click; kept for this session. Coverage depends on what people have mapped: many repeaters are missing.").clicked()
                && let Some(b) = self.bounds
            {
                self.start(&ctx, Job::Repeaters, &format!("{OVERPASS_URL}{}", repeaters_query(b)));
            }
            if !self.repeaters.is_empty() {
                ui.checkbox(&mut self.show_repeaters, format!("Repeaters ({})", self.repeaters.len())).on_hover_text("Point at one for its callsign, output frequency, shift and tone.");
            }
        });
        if self.jobs.iter().any(|j| matches!(j.0, Job::Airports | Job::AirportFreqs | Job::Aircraft | Job::CqZones | Job::ItuZones | Job::Coastline | Job::Pota | Job::Sota | Job::Wwff | Job::Repeaters)) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(dim("Downloading…"));
            });
        }
        if let Some(s) = &self.status {
            ui.label(dim(s));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airports_keep_airfields_with_a_position() {
        let csv = "\"id\",\"ident\",\"type\",\"name\",\"latitude_deg\",\"longitude_deg\",\"elevation_ft\"\n\
            2,\"EKCH\",\"large_airport\",\"Copenhagen Kastrup Airport\",55.617900,12.656000,17\n\
            3,\"DK-0001\",\"heliport\",\"Some Heliport\",55.1,12.1,0\n\
            4,\"EKRK\",\"medium_airport\",\"Roskilde \"\"Tune\"\", Airport\",55.585602,12.131400,146\n\
            5,\"XX\",\"small_airport\",\"Nowhere\",not-a-number,12.0,0\n\
            6,\"YY\",\"small_airport\",\"Off the globe\",95.0,12.0,0\n";
        let a = parse_airports(csv);
        assert_eq!(a.len(), 2, "{a:?}");
        assert_eq!((a[0].ident.as_str(), a[0].size, a[0].lat), ("EKCH", 3, 55.6179));
        assert_eq!(a[1].name, "Roskilde \"Tune\", Airport");
        assert!(parse_airports("ident,name\nEKCH,x\n").is_empty(), "no position columns");
        assert!(parse_airports("").is_empty());
    }

    #[test]
    fn airport_frequencies_grouped_by_ident() {
        let csv = "\"id\",\"airport_ref\",\"airport_ident\",\"type\",\"description\",\"frequency_mhz\"\n\
            1,2,\"EKCH\",\"TWR\",\"Kastrup Tower\",118.100\n\
            2,2,\"EKCH\",\"ATIS\",\"ATIS\",122.400\n\
            3,2,\"EKCH\",\"\",\"bad\",not-a-number\n\
            4,2,\"\",\"GND\",\"no ident\",121.900\n\
            5,2,\"EKRK\",\"APP\",\"Roskilde Approach\",120.900\n";
        let f = parse_airport_freqs(csv);
        assert_eq!(f.len(), 2, "{f:?}");
        assert_eq!(f["EKCH"], vec![("TWR".to_string(), 118.1), ("ATIS".to_string(), 122.4)]);
        assert_eq!(f["EKRK"], vec![("APP".to_string(), 120.9)]);
        assert!(parse_airport_freqs("type,frequency_mhz\nTWR,118.1\n").is_empty(), "no airport_ident column");
        assert!(parse_airport_freqs("").is_empty());
    }

    #[test]
    fn aircraft_database_by_icao_address_without_owners() {
        let csv = "\"icao24\",\"registration\",\"manufacturericao\",\"manufacturername\",\"model\",\"typecode\",\"operator\",\"owner\"\n\
            \"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\"\n\
            \"4CA87C\",\"EI-DCL\",\"BOEING\",\"Boeing\",\"737-8AS\",\"B738\",\"Ryanair\",\"A Person\"\n\
            \"zzzzzz\",\"X-ABC\",\"\",\"\",\"\",\"\",\"\",\"\"\n\
            \"45ac2d\",\"\",\"\",\"\",\"\",\"\",\"\",\"Private Owner\"\n";
        let db = parse_aircraft_db(csv);
        assert_eq!(db.len(), 1, "{db:?}");
        assert_eq!(db["4ca87c"], "EI-DCL · B738 · Boeing 737-8AS · Ryanair");
        assert!(!db.values().any(|v| v.contains("Person") || v.contains("Owner")));
        let m = MapData { aircraft: db, ..Default::default() };
        assert_eq!(m.aircraft("4CA87C").map(|s| &s[..6]), Some("EI-DCL"));
        assert!(parse_aircraft_db("registration\nX\n").is_empty());
    }

    #[test]
    fn metars_from_the_data_api() {
        let json = r#"[{"icaoId":"EKCH","lat":55.618,"lon":12.656,"fltCat":"LIFR","rawOb":"METAR EKCH 230820Z 19008KT 4000 BR BKN004 05/05 Q1015"},
            {"icaoId":"","lat":1.0,"lon":2.0},{"icaoId":"EKRK","lat":"x","lon":12.1}]"#;
        let m = parse_metars(json);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].id.as_str(), m[0].category.as_str()), ("EKCH", "LIFR"));
        assert!(m[0].raw.starts_with("METAR EKCH"));
        assert_eq!(category_colour("LIFR"), Color32::from_rgb(200, 60, 200));
        assert!(parse_metars("<html>busy</html>").is_empty());
    }

    #[test]
    fn opensky_state_vectors() {
        let json = r#"{"time":1798015832,"states":[
            ["4aca93","NSZ3512 ","Sweden",1798015832,1798015832,11.4227,55.148,6248.4,false,201.78,238.66,8.45,null,6179.82,"3520",false,0],
            ["471d62","WZZ1QS  ","Hungary",null,1798015832,null,null,8450.58,false,220.45,146.9,6.5,null,8397.24,"1000",false,0],
            ["bad",null]]}"#;
        let t = parse_opensky(json);
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].icao.as_str(), t[0].callsign.as_str(), t[0].lat, t[0].lon), ("4aca93", "NSZ3512", 55.148, 11.4227));
        assert!((t[0].altitude_ft.unwrap() - 20500.0).abs() < 1.0);
        assert!(parse_opensky(r#"{"time":1,"states":null}"#).is_empty());
        assert!(parse_opensky("").is_empty());
    }

    #[test]
    fn digitraffic_ships_and_vessels() {
        let json = r#"{"type":"FeatureCollection","features":[
            {"mmsi":230994870,"type":"Feature","geometry":{"type":"Point","coordinates":[24.960213,60.169863]},
             "properties":{"mmsi":230994870,"sog":0.0,"cog":248.0,"navStat":0,"rot":0,"posAcc":false,"raim":false,"heading":287,"timestamp":4,"timestampExternal":1798806604523}},
            {"mmsi":230628000,"type":"Feature","geometry":{"type":"Point","coordinates":[24.91,60.14]},
             "properties":{"mmsi":230628000,"sog":102.3,"cog":360.0,"navStat":15,"heading":511}},
            {"mmsi":1,"type":"Feature","geometry":{"type":"Point","coordinates":[24.9]},"properties":{}}]}"#;
        let s = parse_digitraffic(json);
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!(s[0], OnlineShip { mmsi: 230994870, lat: 60.169863, lon: 24.960213, sog_kn: Some(0.0), cog_deg: Some(248.0), heading_deg: Some(287.0), nav_stat: 0 });
        assert_eq!((s[1].sog_kn, s[1].cog_deg, s[1].heading_deg), (None, None, None));
        assert!(parse_digitraffic("<html>busy</html>").is_empty());
        let v = parse_digitraffic_vessels(r#"[{"callSign":"5LYR9","destination":"RU ULU","imo":9568201,"mmsi":636025693,"name":"XINGHAI","shipType":70},{"name":"no mmsi"}]"#);
        assert_eq!(v.len(), 1);
        assert_eq!(v[&636025693], OnlineVessel { name: "XINGHAI".into(), callsign: "5LYR9".into(), ship_type: 70 });
        let url = digitraffic_url((59.0, 20.0, 61.0, 26.0));
        assert!(url.starts_with("https://meri.digitraffic.fi/api/ais/v1/locations?latitude=60.0000&longitude=23.0000&radius=") && url.contains("&from="), "{url}");
    }

    #[test]
    fn zones_from_geojson() {
        let json = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"cq_zone_number":1,"cq_zone_name_loc":[75,-140]},
             "geometry":{"type":"Polygon","coordinates":[[[-109,85],[-109,77.5],[-102,68],[-109,85]]]}},
            {"type":"Feature","properties":{"cq_zone_number":3},
             "geometry":{"type":"MultiPolygon","coordinates":[[[[0,0],[1,0],[1,1],[0,0]]]]}},
            {"type":"Feature","properties":{"cq_zone_name_loc":[0,0]},"geometry":{"type":"Point","coordinates":[0,0]}}
        ]}"#;
        let z = parse_zones(json, "cq_zone_number", "cq_zone_name_loc");
        assert_eq!(z.len(), 2, "the point feature with no number is skipped: {z:?}");
        assert_eq!((z[0].number, z[0].loc), (1, (75.0, -140.0)));
        // GeoJSON is [lon, lat]; a ring point is kept as (lat, lon).
        assert_eq!(z[0].rings[0][0], (85.0, -109.0));
        assert_eq!((z[1].number, z[1].loc, z[1].rings.len()), (3, (0.0, 0.0), 1));
        assert!(parse_zones("", "cq_zone_number", "cq_zone_name_loc").is_empty());
    }

    #[test]
    fn pota_spots_with_the_parks_position() {
        let json = r#"[
            {"activator":"W4LOO","frequency":"14052.5","mode":"CW","reference":"US-3654","name":"Savannas Preserve State Park","latitude":27.328,"longitude":-80.279,"invalid":null},
            {"activator":"BAD","frequency":"","mode":"SSB","reference":"X-1","name":"no freq","latitude":1.0,"longitude":2.0,"invalid":null},
            {"activator":"OLD","frequency":"7000","mode":"CW","reference":"X-2","name":"flagged","latitude":1.0,"longitude":2.0,"invalid":"Duplicate"},
            {"activator":"NOPOS","frequency":"7000","mode":"CW","reference":"X-3","name":"no position"}
        ]"#;
        let s = parse_pota(json);
        assert_eq!(s.len(), 1, "{s:?}");
        assert_eq!(s[0], ActivationSpot { program: "POTA", call: "W4LOO".into(), freq_mhz: 14.0525, mode: "CW".into(), reference: "US-3654".into(), name: "Savannas Preserve State Park".into(), lat: 27.328, lon: -80.279 });
        assert!(parse_pota("<html>busy</html>").is_empty());
    }

    #[test]
    fn sota_spots_from_the_live_endpoint() {
        let json = r#"[
            {"activatorCallsign":"KC8YEK","callsign":"KC8YEK","frequency":146.52,"mode":"FM","summitCode":"W6/CC-062","summitName":"Santa Rosalia Mountain","latitude":37.0724,"longitude":-121.8559},
            {"id":null,"activatorCallsign":"DEPRECATED","summitCode":"DEPRECATED","frequency":"","mode":""}
        ]"#;
        let s = parse_sota(json);
        assert_eq!(s.len(), 1, "the deprecated placeholder row has no position: {s:?}");
        assert_eq!((s[0].program, s[0].call.as_str(), s[0].freq_mhz, s[0].reference.as_str()), ("SOTA", "KC8YEK", 146.52, "W6/CC-062"));
        assert!(parse_sota("").is_empty());
    }

    #[test]
    fn wwff_spots_khz_frequency() {
        let json = r#"[{"activator":"WB0FFE","frequency_khz":14328,"mode":"SSB","reference":"KFF-0662","reference_name":"Chattahoochee River","latitude":34.00477,"longitude":-84.33216}]"#;
        let s = parse_wwff(json);
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].program, s[0].freq_mhz, s[0].name.as_str()), ("WWFF", 14.328, "Chattahoochee River"));
        assert!(parse_wwff("{}").is_empty());
    }

    #[test]
    fn repeaters_from_openstreetmap() {
        let json = r#"{"elements":[
            {"type":"node","lat":55.7,"lon":12.5,"tags":{"communication:amateur_radio:repeater":"yes","communication:amateur_radio:callsign":"OZ0ABC","communication:amateur_radio:repeater:frequency_out":"145600000","communication:amateur_radio:repeater:shift":"-600000","communication:amateur_radio:repeater:ctcss":"77.0","communication:amateur_radio:repeater:modulation":"16K0F3E","name":"Mast"}},
            {"type":"way","center":{"lat":48.1,"lon":11.6},"tags":{"communication:amateur_radio:repeater":"DB0XYZ"}},
            {"type":"node","tags":{"communication:amateur_radio:repeater":"yes"}}
        ]}"#;
        let r = parse_repeaters(json);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].call.as_str(), r[0].freq_mhz, r[0].reference.as_str(), r[0].mode.as_str(), r[0].name.as_str()), ("OZ0ABC", 145.6, "shift -600.0 kHz · CTCSS 77.0", "16K0F3E", "Mast"));
        assert_eq!((r[1].call.as_str(), r[1].lat, r[1].freq_mhz), ("DB0XYZ", 48.1, 0.0));
        assert!(parse_repeaters("<html>busy</html>").is_empty());
        let q = repeaters_query((55.0, 12.0, 56.0, 13.0));
        assert!(q.starts_with("%5Bout%3Ajson%5D") && q.contains("55.000%2C12.000%2C56.000%2C13.000") && !q.contains(' '), "{q}");
    }

    #[test]
    fn csv_quotes_and_commas() {
        assert_eq!(csv_fields(r#"a,"b,c","d""e",,"#), ["a", "b,c", "d\"e", "", ""]);
        assert_eq!(csv_fields("x\r"), ["x"]);
    }
}
