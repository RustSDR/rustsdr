//! The transmitters whose positions are known: VOR navaids from OurAirports' `navaids.csv`
//! (public domain), cells from OpenCellID's CSV (CC BY-SA 4.0), and the user's own CSV or
//! hand-entered ones. Nothing is bundled: the app and the command line fetch or import them only
//! when the user asks. Everything read is untrusted: bad rows are skipped and fields capped.

use crate::geo::{self, LatLon};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// OurAirports' navaids (VOR, DME, NDB…), public domain.
pub const NAVAIDS_URL: &str = "https://davidmegginson.github.io/ourairports-data/navaids.csv";

/// OpenCellID's cells of one country (mobile country code), gzipped CSV; needs the user's token.
pub fn opencellid_url(token: &str, mcc: u16) -> String {
    format!("https://opencellid.org/ocid/downloads?token={token}&type=mcc&file={mcc}.csv.gz")
}

/// Longest text kept from a field.
const FIELD_MAX: usize = 60;
/// Most rows read from one file (OpenCellID's largest countries have a few million).
const ROWS_MAX: usize = 5_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Vor,
    Dab,
    Dvbt,
    Cell,
    #[default]
    Other,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Vor, Kind::Dab, Kind::Dvbt, Kind::Cell, Kind::Other];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Vor => "VOR",
            Kind::Dab => "DAB",
            Kind::Dvbt => "DVB-T",
            Kind::Cell => "Cell",
            Kind::Other => "Other",
        }
    }

    fn parse(s: &str) -> Kind {
        match s.trim().to_ascii_lowercase().replace(['-', '_', ' '], "").as_str() {
            "vor" | "vordme" | "vortac" => Kind::Vor,
            "dab" => Kind::Dab,
            "dvbt" => Kind::Dvbt,
            "cell" | "gsm" | "umts" | "lte" | "nr" => Kind::Cell,
            _ => Kind::Other,
        }
    }

    /// The EIRP assumed when the data has none, dBm.
    pub fn assumed_eirp_dbm(self) -> f64 {
        match self {
            Kind::Vor => 50.0,
            Kind::Dab => 63.0,
            Kind::Dvbt => 70.0,
            Kind::Cell => 60.0,
            Kind::Other => 50.0,
        }
    }
}

/// One fixed transmitter. `id` is what its measurements are matched by: a VOR's ident, a DAB
/// site's `EID-MAIN-SUB` (ensemble id in hex, TII main and sub id), a cell's `MCC-MNC-AREA-CELL`
/// (decimal; area is the LAC or TAC) or `PCI<pci>@<earfcn>`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Transmitter {
    pub kind: Kind,
    pub id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub freq_hz: Option<f64>,
    /// A VOR's magnetic variation (east positive): its radials are magnetic.
    pub mag_var_deg: Option<f64>,
    pub eirp_dbm: Option<f64>,
    /// A single-frequency-network site's static delay, µs.
    pub delay_us: Option<f64>,
    /// A cell whose frame timing is locked to the others (TDD LTE/NR): its timing is used as is,
    /// without a calibration.
    pub synchronised: bool,
    /// Where it came from: "OurAirports", "OpenCellID", "CSV" or "Added by hand".
    pub source: String,
}

impl Transmitter {
    pub fn pos(&self) -> LatLon {
        (self.lat, self.lon)
    }
}

/// The fields of one CSV line: commas split, double quotes group, `""` is a quote.
fn fields(line: &str) -> Vec<String> {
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
    out.into_iter().map(|f| f.trim().chars().take(FIELD_MAX).collect()).collect()
}

fn position(lat: Option<f64>, lon: Option<f64>) -> Option<LatLon> {
    let (la, lo) = (lat?, lon?);
    ((-90.0..=90.0).contains(&la) && (-180.0..=180.0).contains(&lo) && !(la == 0.0 && lo == 0.0)).then_some((la, lo))
}

const OPENCELLID_COLUMNS: [&str; 8] = ["radio", "mcc", "net", "area", "cell", "unit", "lon", "lat"];

/// Transmitters from a CSV: OurAirports' `navaids.csv` (its VORs), OpenCellID's cell export (with
/// or without its header), or the user's own with a header naming at least `lat` and `lon`, and
/// any of `kind`, `id`, `name`, `freq_hz`, `mag_var_deg`, `eirp_dbm`, `delay_us`, `synchronised`
/// (DAB rows may give `eid`, `main` and `sub` instead of `id`).
pub fn parse_csv(text: &str) -> Result<Vec<Transmitter>, String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let first = fields(lines.next().ok_or("the file is empty")?);
    let has = |k: &str| first.iter().any(|h| h.eq_ignore_ascii_case(k));
    let headless_cells = first.len() >= 8 && first[6].parse::<f64>().is_ok() && Kind::parse(&first[0]) == Kind::Cell;
    let head: HashMap<String, usize> = if headless_cells {
        OPENCELLID_COLUMNS.iter().enumerate().map(|(i, h)| (h.to_string(), i)).collect()
    } else {
        first.iter().enumerate().map(|(i, h)| (h.to_ascii_lowercase(), i)).collect()
    };
    let navaids = has("ident") && has("frequency_khz") && has("latitude_deg");
    let cells = headless_cells || (has("radio") && has("mcc") && has("net") && has("area") && has("cell"));
    if !navaids && !cells && !(head.contains_key("lat") || head.contains_key("latitude")) {
        return Err("not a transmitter list: no lat/lon columns (see the guide for the CSV layout)".into());
    }
    let rows = (if headless_cells { Some(first.clone()) } else { None }).into_iter().chain(lines.map(fields));
    let mut out = Vec::new();
    for r in rows.take(ROWS_MAX) {
        let s = |k: &str| head.get(k).and_then(|&i| r.get(i)).map(String::as_str).filter(|v| !v.is_empty());
        let n = |k: &str| s(k).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
        let t = if navaids {
            if !matches!(s("type"), Some("VOR" | "VOR-DME" | "VORTAC")) {
                continue;
            }
            let Some((lat, lon)) = position(n("latitude_deg"), n("longitude_deg")) else { continue };
            Transmitter {
                kind: Kind::Vor,
                id: s("ident").unwrap_or_default().to_ascii_uppercase(),
                name: s("name").unwrap_or_default().into(),
                lat,
                lon,
                freq_hz: n("frequency_khz").map(|k| k * 1e3),
                // A VOR's radials follow the variation it was aligned to (slaved), if listed.
                mag_var_deg: n("slaved_variation_deg").or(n("magnetic_variation_deg")),
                source: "OurAirports".into(),
                ..Default::default()
            }
        } else if cells {
            let Some((lat, lon)) = position(n("lat"), n("lon")) else { continue };
            let int = |k: &str| s(k).and_then(|v| v.parse::<u64>().ok());
            let (Some(mcc), Some(net), Some(area), Some(cell)) = (int("mcc"), int("net"), int("area"), int("cell")) else { continue };
            Transmitter {
                kind: Kind::Cell,
                id: format!("{mcc}-{net}-{area}-{cell}"),
                name: format!("{} {mcc}-{net} cell {cell}", s("radio").unwrap_or("cell")),
                lat,
                lon,
                source: "OpenCellID".into(),
                ..Default::default()
            }
        } else {
            let Some((lat, lon)) = position(n("lat").or(n("latitude")), n("lon").or(n("longitude"))) else { continue };
            let kind = Kind::parse(s("kind").unwrap_or(""));
            let id = match (s("id"), s("eid"), n("main"), n("sub")) {
                (Some(id), ..) => id.to_ascii_uppercase(),
                (None, Some(eid), Some(main), Some(sub)) => dab_key(&serde_json::Value::from(eid), main as u64, sub as u64).unwrap_or_default(),
                _ => String::new(),
            };
            Transmitter {
                kind,
                name: s("name").map_or_else(|| id.clone(), str::to_string),
                id,
                lat,
                lon,
                freq_hz: n("freq_hz"),
                mag_var_deg: n("mag_var_deg"),
                eirp_dbm: n("eirp_dbm"),
                delay_us: n("delay_us"),
                synchronised: matches!(s("synchronised").map(str::to_ascii_lowercase).as_deref(), Some("1" | "true" | "yes")),
                source: "CSV".into(),
            }
        };
        if !t.id.is_empty() {
            out.push(t);
        }
    }
    if out.is_empty() {
        return Err("no usable rows (each needs an id and a position)".into());
    }
    Ok(out)
}

/// Replaces the transmitters from `source` with `new`, keeping everything else.
pub fn replace_source(db: &mut Vec<Transmitter>, source: &str, new: Vec<Transmitter>) {
    db.retain(|t| t.source != source);
    db.extend(new);
}

/// A DAB site's key from its ensemble id (number or hex text) and TII main and sub id.
pub fn dab_key(eid: &serde_json::Value, main: u64, sub: u64) -> Option<String> {
    let e = eid.as_u64().or_else(|| u64::from_str_radix(eid.as_str()?.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok())?;
    Some(format!("{e:04X}-{main}-{sub}"))
}

/// The transmitter a measurement of `kind` comes from: one whose id is among `keys` (any case;
/// for a VOR also within 30 kHz of `freq_hz` when both are known), or for a VOR with no ident,
/// by frequency alone. When several fit, the one nearest `prior`; without a prior, only a single
/// fit counts.
pub fn find<'a>(db: &'a [Transmitter], kind: Kind, keys: &[String], freq_hz: Option<f64>, prior: Option<LatLon>) -> Option<&'a Transmitter> {
    let freq_ok = |t: &Transmitter| kind != Kind::Vor || t.freq_hz.zip(freq_hz).is_none_or(|(a, b)| (a - b).abs() < 30e3);
    let by_freq = kind == Kind::Vor && keys.is_empty() && freq_hz.is_some();
    let hits: Vec<&Transmitter> = db
        .iter()
        .filter(|t| t.kind == kind && freq_ok(t) && (keys.iter().any(|k| t.id.eq_ignore_ascii_case(k)) || by_freq && t.freq_hz.is_some()))
        .collect();
    match prior {
        Some(p) => hits.into_iter().min_by(|a, b| geo::distance_m(p, a.pos()).total_cmp(&geo::distance_m(p, b.pos()))),
        None if hits.len() == 1 => hits.first().copied(),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAVAIDS: &str = r#""id","filename","ident","name","type","frequency_khz","latitude_deg","longitude_deg","elevation_ft","iso_country","dme_frequency_khz","dme_channel","dme_latitude_deg","dme_longitude_deg","dme_elevation_ft","slaved_variation_deg","magnetic_variation_deg","usageType","power","associated_airport"
1,"Kastrup_VOR-DME_DK","KAS","Kastrup","VOR-DME",112500,55.590,12.613,17,"DK",112500,"072X",,,,2.0,4.6,"BOTH","HIGH","EKCH"
2,"Some_NDB","XY","Some","NDB",373,52.5,-55.7,70,"CA",,,,,,,-23.0,"LO","MEDIUM",
3,"Bad_VOR","BAD","Bad","VOR",114000,,,0,"DK",,,,,,,1.0,"LO","LOW",
"#;

    #[test]
    fn navaids_keep_the_vors() {
        let t = parse_csv(NAVAIDS).unwrap();
        assert_eq!(t.len(), 1, "{t:?}");
        let k = &t[0];
        assert_eq!((k.kind, k.id.as_str(), k.freq_hz, k.mag_var_deg), (Kind::Vor, "KAS", Some(112.5e6), Some(2.0)));
        assert_eq!(k.source, "OurAirports");
    }

    #[test]
    fn opencellid_with_and_without_header() {
        let row = "GSM,238,1,1234,5678,0,12.5,55.7,1000,10,1,0,0,0";
        let a = parse_csv(row).unwrap();
        let b = parse_csv(&format!("radio,mcc,net,area,cell,unit,lon,lat,range,samples,changeable,created,updated,averageSignal\n{row}\nLTE,238,2,1,x,0,12.5,55.7,1,1,1,0,0,0")).unwrap();
        assert_eq!(a, b);
        assert_eq!((a[0].id.as_str(), a[0].kind, a[0].lat), ("238-1-1234-5678", Kind::Cell, 55.7));
    }

    #[test]
    fn user_csv_and_bad_files() {
        let t = parse_csv("kind,eid,main,sub,name,lat,lon,delay_us\ndab,e0c1,3,1,Site A,55.6,12.5,12.5\ncell,,,,No id,55,12,\n").unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].id.as_str(), t[0].kind, t[0].delay_us), ("E0C1-3-1", Kind::Dab, Some(12.5)));
        assert!(parse_csv("").is_err());
        assert!(parse_csv("a,b\n1,2").is_err());
        assert!(parse_csv("lat,lon\n55,12").is_err(), "rows without an id");
    }

    #[test]
    fn matching_by_id_frequency_and_prior() {
        let vor = |id: &str, f: f64, lat: f64| Transmitter { kind: Kind::Vor, id: id.into(), lat, lon: 12.0, freq_hz: Some(f), ..Default::default() };
        let db = vec![vor("KAS", 112.5e6, 55.6), vor("KAS", 112.5e6, 40.0), vor("RSD", 114.5e6, 55.0)];
        let k = |s: &str| vec![s.to_string()];
        assert!(find(&db, Kind::Vor, &k("kas"), Some(112.5e6), None).is_none(), "two KAS, no prior");
        assert_eq!(find(&db, Kind::Vor, &k("kas"), Some(112.5e6), Some((55.0, 12.0))).unwrap().lat, 55.6);
        assert_eq!(find(&db, Kind::Vor, &k("RSD"), None, None).unwrap().lat, 55.0);
        assert!(find(&db, Kind::Vor, &k("RSD"), Some(112.5e6), None).is_none(), "wrong frequency");
        assert_eq!(find(&db, Kind::Vor, &[], Some(114.5e6), None).unwrap().id, "RSD");
        assert!(find(&db, Kind::Cell, &k("RSD"), None, None).is_none());
    }
}
