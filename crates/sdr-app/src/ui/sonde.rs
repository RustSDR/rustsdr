//! The radiosonde card's decoded view: the weather balloons heard with their telemetry, and a
//! panel for the selected one. Each balloon's position is also drawn on the map (`ui::aircraft`),
//! the same way ADS-B aircraft and AIS ships are. A sonde's position is public telemetry (it is a
//! balloon), so it is shown in full. Horus v1/v2 balloons send a payload ID number; the list of
//! their callsigns (Project Horus's `payload_id_list.txt`) and the list of what each payload's nine
//! v2 custom bytes mean (`custom_field_list.json`) are downloaded only when the user asks, and so
//! is the GPS almanac an RS92's raw GPS needs for a position, and the day's broadcast ephemerides
//! (RINEX, from the IGS data centre at BKG) that make that position good to metres. The selected
//! balloon's temperature, humidity and wind are charted against its altitude.

use super::theme;
use crate::app::App;
use crate::platform::{Download, Got, Store};
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

const HORUS_IDS_URL: &str = "https://raw.githubusercontent.com/projecthorus/horusdemodlib/master/payload_id_list.txt";
const HORUS_IDS_FILE: &str = "horus_payload_ids.txt";
const HORUS_FIELDS_URL: &str = "https://raw.githubusercontent.com/projecthorus/horusdemodlib/master/custom_field_list.json";
const HORUS_FIELDS_FILE: &str = "horus_custom_fields.json";
/// The layout a payload without its own entry uses (horusdemodlib's default, RS41ng's fields).
const HORUS_FIELDS_DEFAULT: &str = "4FSKTEST-V2";
pub(crate) const GPS_ALMANAC_FILE: &str = "gps_almanac.sem";
/// The GPS records of the last downloaded navigation file.
pub(crate) const GPS_RINEX_FILE: &str = "gps_rinex.rnx";
/// Points kept per balloon for the charts: a flight of about three hours at one a second.
const PROFILE_MAX: usize = 12_000;

/// The IGS daily broadcast navigation file (RINEX 3, all systems, updated through the day) for
/// the UTC day of `unix`, from BKG's IGS data centre.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn rinex_url(unix: f64) -> String {
    let days = (unix / 86_400.0).floor() as i64;
    // Civil date from days since 1970-01-01.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy_mar = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy_mar + 2) / 153;
    let y = yoe + era * 400 + i64::from(mp >= 10);
    let jan1 = {
        let y = y - 1;
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + 306 - 719_468
    };
    let doy = days - jan1 + 1;
    format!("https://igs.bkg.bund.de/root_ftp/IGS/BRDC/{y}/{doy:03}/BRDC00WRD_S_{y}{doy:03}0000_01D_MN.rnx.gz")
}

/// A downloaded navigation file: gunzipped, cut to its GPS records, and checked.
#[cfg(not(target_arch = "wasm32"))]
fn unpack_rinex(bytes: &[u8]) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    if bytes.starts_with(&[0x1F, 0x8B]) {
        flate2::read::GzDecoder::new(bytes).read_to_string(&mut text).ok()?;
    } else {
        text = String::from_utf8_lossy(bytes).into_owned();
    }
    let gps = sdr_ch_sonde::gps::NavData::rinex_gps_only(&text);
    sdr_ch_sonde::gps::NavData::from_rinex(&gps).map(|_| gps)
}

/// A balloon's last fix: latitude, longitude, app time.
pub(crate) type Fix = (f64, f64, f64);

/// One point of a balloon's profile: altitude (m), temperature (°C), humidity (%), and the wind
/// (m/s, and the direction it blows from, degrees); with its position and the sonde's own UTC time
/// ("YYYY-MM-DDTHH:MM:SSZ", only when it sent a date) for the GPX track.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Level {
    pub alt: f64,
    pub temp: Option<f64>,
    pub hum: Option<f64>,
    pub wind: Option<(f64, f64)>,
    pub pos: Option<(f64, f64)>,
    pub time: Option<String>,
    /// Ozone partial pressure, mPa, from an ozone sonde on an RS41 (XDATA).
    pub ozone: Option<f64>,
}

/// A balloon's track as GPX 1.1 (one track, a point per fix, with height and the sonde's time
/// where it sent one); `None` without a single fix.
pub(crate) fn gpx(name: &str, levels: &[Level]) -> Option<String> {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let pts: String = levels
        .iter()
        .filter_map(|l| {
            let (lat, lon) = l.pos?;
            let time = l.time.as_ref().map(|t| format!("<time>{}</time>", esc(t))).unwrap_or_default();
            Some(format!("      <trkpt lat=\"{lat:.6}\" lon=\"{lon:.6}\"><ele>{:.1}</ele>{time}</trkpt>\n", l.alt))
        })
        .collect();
    (!pts.is_empty()).then(|| {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gpx version=\"1.1\" creator=\"RustSDR\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n  <trk>\n    <name>{}</name>\n    <trkseg>\n{pts}    </trkseg>\n  </trk>\n</gpx>\n",
            esc(name)
        )
    })
}

/// The wind from two fixes `dt` seconds apart: a balloon drifts with the air.
pub(crate) fn wind(from: (f64, f64), to: (f64, f64), dt: f64) -> Option<(f64, f64)> {
    if !(0.5..=60.0).contains(&dt) {
        return None;
    }
    let north = (to.0 - from.0).to_radians() * 6_371_000.0;
    let east = (to.1 - from.1).to_radians() * 6_371_000.0 * from.0.to_radians().cos();
    let speed = north.hypot(east) / dt;
    // Where the air comes from: opposite to where the balloon goes.
    let towards = east.atan2(north).to_degrees();
    (speed < 150.0).then_some((speed, (towards + 180.0).rem_euclid(360.0)))
}

/// One payload's v2 custom bytes: a little-endian struct format ("<hhBHxx") and a (name,
/// conversion) per value in it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CustomFields {
    format: String,
    fields: Vec<(String, String)>,
}

/// The value kinds of a struct format, pad bytes as `None`; `None` if a code is not known.
fn format_items(format: &str) -> Option<Vec<Option<char>>> {
    let mut out = Vec::new();
    let mut count = String::new();
    for c in format.trim_start_matches(['<', '=']).chars() {
        if c.is_ascii_digit() {
            count.push(c);
            continue;
        }
        let n = if count.is_empty() { 1 } else { count.parse().ok()? };
        count.clear();
        let item = match c {
            'x' => None,
            'b' | 'B' | 'h' | 'H' | 'i' | 'I' | 'l' | 'L' | 'f' | '?' => Some(c),
            _ => return None,
        };
        out.extend(std::iter::repeat_n(item, n));
    }
    Some(out)
}

fn item_size(item: Option<char>) -> usize {
    match item {
        Some('h' | 'H') => 2,
        Some('i' | 'I' | 'l' | 'L' | 'f') => 4,
        _ => 1,
    }
}

/// Payload callsign to its custom-field layout, from the list's JSON. Layouts that are not nine
/// bytes or whose fields do not match the format are left out; "other_payloads" share a layout.
pub(crate) fn horus_fields(text: &str) -> HashMap<String, CustomFields> {
    let Ok(Value::Object(list)) = serde_json::from_str::<Value>(text) else { return HashMap::new() };
    let mut out = HashMap::new();
    for (call, v) in &list {
        let Some(format) = v["struct"].as_str() else { continue };
        let fields: Vec<(String, String)> = v["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| Some((f[0].as_str()?.to_string(), f[1].as_str().unwrap_or("none").to_string())))
            .collect();
        let Some(items) = format_items(format) else { continue };
        if items.iter().map(|&i| item_size(i)).sum::<usize>() != 9 || items.iter().flatten().count() != fields.len() {
            continue;
        }
        let spec = CustomFields { format: format.to_string(), fields };
        for other in v["other_payloads"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            out.insert(other.to_string(), spec.clone());
        }
        out.insert(call.clone(), spec);
    }
    out
}

/// (name, value) of a payload's custom bytes under its layout.
pub(crate) fn custom_values(spec: &CustomFields, bytes: &[u8]) -> Option<Vec<(String, String)>> {
    let mut at = 0;
    let mut values = Vec::new();
    for item in format_items(&spec.format)? {
        let n = item_size(item);
        let b = bytes.get(at..at + n)?;
        at += n;
        let mut le = [0u8; 4];
        le[..n].copy_from_slice(b);
        let u = u32::from_le_bytes(le);
        let v = match item {
            None => continue,
            Some('b') => b[0] as i8 as f64,
            Some('h') => i16::from_le_bytes([b[0], b[1]]) as f64,
            Some('i' | 'l') => u as i32 as f64,
            Some('f') => f32::from_bits(u) as f64,
            _ => u as f64,
        };
        values.push(v);
    }
    let shown = spec.fields.iter().zip(values).map(|((name, conv), v)| {
        let text = match conv.as_str() {
            "divide_by_10" => format!("{:.1}", v / 10.0),
            "divide_by_100" => format!("{:.2}", v / 100.0),
            "battery_5v_byte" => format!("{:.2} V", v * 5.0 / 255.0),
            _ => format!("{v}"),
        };
        (name.clone(), text)
    });
    Some(shown.collect())
}

/// The bytes of a hex string.
fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// A Horus list downloaded on request: read from the settings folder once, or downloaded when
/// the user asks.
pub(crate) struct List<T> {
    got: Option<T>,
    read: bool,
    dl: Option<Download>,
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self { got: None, read: false, dl: None }
    }
}

fn text(b: &[u8]) -> Option<String> {
    Some(String::from_utf8_lossy(b).into_owned())
}

/// What differs between the two lists: file, address, how to read it and the words shown.
struct ListKind<T> {
    file: &'static str,
    url: String,
    /// The downloaded bytes as text (most lists are text already).
    unpack: fn(&[u8]) -> Option<String>,
    /// `None` when nothing in the text could be read.
    parse: fn(&str) -> Option<T>,
    /// The button stays to fetch a newer one (the day's ephemerides).
    refresh: bool,
    /// "the Horus payload list"
    what: &'static str,
    button: &'static str,
    tip: &'static str,
}

/// Reads the earlier download once (never in tests, which have no audio), shows the download in
/// progress or the button that starts it, and keeps a finished download. A problem comes back.
fn list_ui<T>(ui: &mut egui::Ui, ctx: &egui::Context, user_files: bool, l: &mut List<T>, k: &ListKind<T>) -> Option<String> {
    if !l.read && user_files {
        l.read = true;
        l.got = Store::user().read(k.file).and_then(|t| (k.parse)(&t));
    }
    let what = k.what;
    match l.dl.as_ref().map(|d| d.check()) {
        Some(Got::Done(Ok(bytes))) => {
            l.dl = None;
            let Some(text) = (k.unpack)(&bytes) else {
                return Some(format!("{} could not be read.", capital(what)));
            };
            let Some(got) = (k.parse)(&text) else {
                return Some(format!("{} could not be read.", capital(what)));
            };
            l.got = Some(got);
            Store::user().write(k.file, &text, false).err()
        }
        Some(Got::Done(Err(e))) => {
            l.dl = None;
            Some(format!("Could not download {what} ({e})."))
        }
        Some(Got::Gone) => {
            l.dl = None;
            None
        }
        Some(Got::Waiting) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(format!("Downloading {what}…")).small().color(theme::TEXT_DIM));
            });
            None
        }
        None => {
            if (l.got.is_none() || k.refresh) && ui.button(k.button).on_hover_text(k.tip).clicked() {
                l.dl = Some(crate::platform::download(ctx, &k.url));
            }
            None
        }
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// Payload ID to callsign from the list's "id, callsign" lines ('#' starts a comment).
pub(crate) fn horus_ids(text: &str) -> HashMap<u32, String> {
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| {
            let (id, call) = l.split_once(',')?;
            let call = call.trim();
            (!call.is_empty()).then_some((id.trim().parse().ok()?, call.to_string()))
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct Sonde {
    /// Latest telemetry per balloon ("model serial", e.g. "DFM-09 621347"), with when it last came
    /// (app time).
    pub(crate) heard: BTreeMap<String, (f64, Value)>,
    /// The balloon whose telemetry panel is open.
    pub(crate) selected: Option<String>,
    /// Horus payload callsigns by ID, once downloaded (or read from the earlier download).
    horus_names: List<HashMap<u32, String>>,
    /// Horus v2 custom-field layouts by payload callsign, the same way.
    horus_fields: List<HashMap<String, CustomFields>>,
    /// The GPS almanac (SEM text) for RS92 positions, the same way.
    gps_almanac: List<String>,
    /// The day's GPS broadcast ephemerides (RINEX, GPS records only), the same way.
    gps_rinex: List<String>,
    /// Each balloon's profile, oldest first, and its last fix (lat, lon, app time).
    pub(crate) profile: HashMap<String, (Vec<Level>, Option<Fix>)>,
    /// Nearby sondes from SondeHub: the request on its way, the notice being shown, the last answer.
    /// The dial frequency last sent to the running decoder.
    freq_sent: Option<f64>,
    /// Overload: the last three `sonde_status` reports (15 s), and while stepped down the gain
    /// before it and the gain set.
    status: std::collections::VecDeque<(f64, u64, u64)>,
    gain_cut: Option<(f64, f64)>,
    /// Every sonde at once: the open channels (MHz, frames decoded).
    pub(crate) channels: Vec<(f64, u64)>,
    /// The sonde scan, while it runs, and why it holds its segment (a sonde landing nearby).
    pub(crate) scan: Option<Scan>,
    pin: Option<String>,
    nearby_dl: Option<Download>,
    nearby_confirm: bool,
    nearby: Option<Vec<Nearby>>,
    /// Landing predictions: the one on its way (for which balloon), and the last per balloon.
    predict_dl: Option<(String, Download)>,
    pub(crate) predictions: HashMap<String, Prediction>,
    /// Where each balloon burst (the top of its profile), and the bursts not yet announced
    /// (balloon, notice): a toast, and a message to the MQTT broker.
    pub(crate) bursts: BTreeMap<String, Level>,
    burst_note: Vec<(String, String)>,
}

/// A predicted flight from SondeHub's Tawhiri predictor: the path (ascent, then descent), where
/// the balloon bursts if it is still rising, and where and when ("HH:MM" UTC) it lands.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Prediction {
    pub path: Vec<(f64, f64)>,
    pub burst: Option<(f64, f64, f64)>,
    pub landing: (f64, f64),
    pub when: String,
}

/// Air density in the ICAO standard atmosphere, kg/m³, up to 47 km (above: the top layer's).
fn density(h: f64) -> f64 {
    // (base height m, base temperature K, lapse K/m, base pressure Pa)
    const LAYERS: [(f64, f64, f64, f64); 4] = [(0.0, 288.15, -0.0065, 101_325.0), (11_000.0, 216.65, 0.0, 22_632.1), (20_000.0, 216.65, 0.001, 5_474.89), (32_000.0, 228.65, 0.0028, 868.019)];
    const G: f64 = 9.806_65;
    const R: f64 = 287.053;
    let h = h.clamp(0.0, 47_000.0);
    let &(hb, tb, l, pb) = LAYERS.iter().rev().find(|x| h >= x.0).unwrap_or(&LAYERS[0]);
    let t = tb + l * (h - hb);
    let p = if l == 0.0 { pb * (-G * (h - hb) / (R * tb)).exp() } else { pb * (tb / t).powf(G / (R * l)) };
    p / (R * t)
}

/// The predictor request for a balloon's latest frame: from where it is now. Rising: its climb
/// rate to an assumed 30 km burst (or 1 km above it, if higher already) and the usual 5 m/s under
/// the parachute at sea level. Falling: burst just above it (+2 m) and its descent rate scaled to
/// sea level (terminal speed goes as 1/√density). `None` without a fix, height and climb rate, or
/// when it is barely moving up or down (landed, or not yet launched). Only the sonde's own data is
/// sent.
pub(crate) fn tawhiri_url(p: &Value, now_unix: f64) -> Option<String> {
    let (lat, lon, alt, climb) = (p["lat"].as_f64()?, p["lon"].as_f64()?, p["alt_m"].as_f64()?, p["climb_ms"].as_f64()?);
    if climb.abs() < 0.5 {
        return None;
    }
    let when = p["extra"]["date_utc"].as_str().zip(p["extra"]["time_utc"].as_str()).map(|(d, t)| format!("{d}T{t}Z")).unwrap_or_else(|| {
        chrono::DateTime::from_timestamp(now_unix as i64, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%SZ").to_string()
    });
    let (ascent, burst, descent) = if climb > 0.0 {
        (climb.clamp(1.0, 15.0), if alt < 29_000.0 { 30_000.0 } else { alt + 1000.0 }, 5.0)
    } else {
        (5.0, alt + 2.0, -climb * (density(alt) / 1.225).sqrt())
    };
    Some(format!(
        "https://api.v2.sondehub.org/tawhiri?profile=standard_profile&launch_latitude={lat:.5}&launch_longitude={:.5}&launch_altitude={alt:.0}&launch_datetime={when}&ascent_rate={ascent:.2}&burst_altitude={burst:.0}&descent_rate={descent:.2}",
        lon.rem_euclid(360.0)
    ))
}

/// The predictor's answer; its own error message when it gives one.
pub(crate) fn parse_tawhiri(b: &[u8]) -> Result<Prediction, String> {
    let v: Value = serde_json::from_slice(b).map_err(|e| format!("the predictor's answer could not be read: {e}"))?;
    if let Some(e) = v.get("error") {
        return Err(e["description"].as_str().unwrap_or("the predictor gave an error").to_string());
    }
    let stages = v["prediction"].as_array().ok_or("the predictor sent no prediction")?;
    let pt = |q: &Value| Some(((q["latitude"].as_f64()?), (q["longitude"].as_f64()? + 180.0).rem_euclid(360.0) - 180.0, q["altitude"].as_f64()?));
    let traj = |name: &str| -> Vec<(f64, f64, f64)> {
        stages.iter().filter(|s| s["stage"] == name).flat_map(|s| s["trajectory"].as_array().into_iter().flatten()).filter_map(pt).collect()
    };
    let (up, down) = (traj("ascent"), traj("descent"));
    let last = stages.iter().rev().find_map(|s| s["trajectory"].as_array()?.last()).ok_or("the predicted path is empty")?;
    let (la, lo, _) = pt(last).ok_or("the predicted landing has no position")?;
    Ok(Prediction {
        path: up.iter().chain(&down).map(|&(la, lo, _)| (la, lo)).collect(),
        burst: (!down.is_empty() && up.len() > 1).then(|| up.last().copied()).flatten(),
        landing: (la, lo),
        when: last["datetime"].as_str().and_then(|d| d.get(11..16)).unwrap_or("").to_string(),
    })
}

/// A balloon has burst once it fell 500 m below the highest point of a climb of 500 m or more:
/// that highest point. (The top of a profile that only fell, or only rose, is not a burst.)
pub(crate) fn burst_of(levels: &[Level]) -> Option<&Level> {
    let top = levels.iter().max_by(|a, b| a.alt.total_cmp(&b.alt))?;
    (top.alt - levels.first()?.alt >= 500.0 && top.alt - levels.last()?.alt >= 500.0).then_some(top)
}

/// The predicted paths on the map: a dashed line, a burst ring and a landing cross.
pub(crate) fn paint_predictions(painter: &egui::Painter, pt: &dyn Fn(f64, f64) -> egui::Pos2, preds: &[Prediction]) {
    let col = egui::Color32::from_rgb(190, 120, 240);
    for p in preds {
        let pts: Vec<egui::Pos2> = p.path.iter().map(|&(la, lo)| pt(la, lo)).collect();
        painter.extend(egui::Shape::dashed_line(&pts, egui::Stroke::new(1.5, col), 6.0, 4.0));
        if let Some((la, lo, _)) = p.burst {
            painter.circle_stroke(pt(la, lo), 5.0, egui::Stroke::new(1.5, col));
        }
        let c = pt(p.landing.0, p.landing.1);
        let s = egui::Stroke::new(2.0, col);
        painter.line_segment([c + egui::vec2(-6.0, -6.0), c + egui::vec2(6.0, 6.0)], s);
        painter.line_segment([c + egui::vec2(-6.0, 6.0), c + egui::vec2(6.0, -6.0)], s);
        painter.text(c + egui::vec2(0.0, 8.0), egui::Align2::CENTER_TOP, format!("landing {} UTC", p.when), egui::FontId::proportional(11.0), egui::Color32::BLACK);
    }
}

/// SondeHub asks clients not to poll: one request per press, for the last hour within 300 km.
const NEARBY_KM: f64 = 300.0;

/// A sonde SondeHub's receivers heard near this station.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Nearby {
    pub name: String,
    pub mhz: Option<f64>,
    pub alt: Option<f64>,
    pub climb: Option<f64>,
    pub km: f64,
    /// "HH:MM" UTC of its last report.
    pub when: String,
}

/// The sonde scan: 400–406 MHz in four segments (Hz), each window about ±1 MHz at 2.4 MS/s.
pub(crate) const SCAN_SEGMENTS: [f64; 4] = [400_750_000.0, 402_250_000.0, 403_750_000.0, 405_250_000.0];
/// Each visit is tuned this far above or below the segment's centre in turn, so the radio's centre
/// spike never sits on the same frequency twice.
const SCAN_SHIFT_HZ: f64 = 20_000.0;
const BUSY_HALF_LIFE_S: f64 = 14.0 * 86_400.0;

/// Where the scan is: the segment, how many visits so far, and when it moves on (app clock).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Scan {
    pub seg: usize,
    pub visits: u32,
    pub until: f64,
}

/// A new sonde heard on `mhz`: its 10 kHz channel's weight fades to now and gains one.
pub(crate) fn learn(busy: &mut BTreeMap<u32, (f64, f64)>, mhz: f64, now_unix: f64) {
    let e = busy.entry(((mhz * 100.0).round() * 10.0) as u32).or_insert((0.0, now_unix));
    *e = (e.0 * 0.5f64.powf((now_unix - e.1).max(0.0) / BUSY_HALF_LIFE_S) + 1.0, now_unix);
}

/// Seconds on segment `seg`: 12, and up to 36 more the larger its share of the sondes learned.
pub(crate) fn scan_dwell(busy: &BTreeMap<u32, (f64, f64)>, seg: usize, now_unix: f64) -> f64 {
    let w: Vec<f64> = SCAN_SEGMENTS
        .iter()
        .map(|&c| busy.range(((c - 750_000.0) / 1e3) as u32..((c + 750_000.0) / 1e3) as u32).map(|(_, &(w, t))| w * 0.5f64.powf((now_unix - t).max(0.0) / BUSY_HALF_LIFE_S)).sum())
        .collect();
    let max = w.iter().copied().fold(0.0, f64::max);
    12.0 + if max > 0.0 { 36.0 * w[seg] / max } else { 0.0 }
}

/// Why the scan should hold where it is (`centre` Hz): a sonde heard in the last minute inside the
/// window, below 3000 m, falling, and within 30 km of this station.
pub(crate) fn landing(heard: &BTreeMap<String, (f64, Value)>, centre: f64, station: Option<(f64, f64)>, now: f64) -> Option<String> {
    let here = station?;
    heard.iter().find_map(|(name, (t, p))| {
        let near = (p["freq_mhz"].as_f64()? * 1e6 - centre).abs() < 1e6;
        let (alt, climb) = (p["alt_m"].as_f64()?, p["climb_ms"].as_f64()?);
        let d = km(here, (p["lat"].as_f64()?, p["lon"].as_f64()?));
        (now - t < 60.0 && near && alt < 3000.0 && climb < 0.0 && d < 30.0).then(|| format!("{name} is coming down {d:.0} km away, at {alt:.0} m"))
    })
}

/// SNR (dB) at which a sonde that syncs but does not decode counts as overloading the tuner.
const OVERLOAD_SNR_DB: f64 = 25.0;

/// The overload rule on 15 s of `sonde_status` reports `(best SNR, syncs, frames)`: a sonde at
/// least 25 dB above the noise whose sync words keep coming (5 or more) but whose frames do not
/// steps the gain down 6 dB, at most 20 dB below `base` (the gain before the first step); once
/// nothing strong is there it steps back up 3 dB at a time to `base`. `gains` are the device's
/// steps (empty: any value); the nearest step past the target in that direction is taken.
pub(crate) fn overload_step(gains: &[f64], g: f64, base: f64, window: &[(f64, u64, u64)]) -> Option<f64> {
    let strong = window.iter().map(|w| w.0).fold(f64::NEG_INFINITY, f64::max) >= OVERLOAD_SNR_DB;
    let (syncs, frames) = window.iter().fold((0, 0), |a, w| (a.0 + w.1, a.1 + w.2));
    let pick = |want: f64, down: bool| -> Option<f64> {
        if gains.is_empty() {
            return Some(want);
        }
        let ok = |x: &&f64| if down { **x < g - 0.05 && **x >= base - 20.05 } else { **x > g + 0.05 && **x <= base + 0.05 };
        let past: Vec<f64> = gains.iter().filter(ok).copied().filter(|&x| if down { x <= want + 0.05 } else { x >= want - 0.05 }).collect();
        let any: Vec<f64> = gains.iter().filter(ok).copied().collect();
        if down {
            past.into_iter().reduce(f64::max).or_else(|| any.into_iter().reduce(f64::min))
        } else {
            past.into_iter().reduce(f64::min).or_else(|| any.into_iter().reduce(f64::max))
        }
    };
    if strong && syncs >= 5 && frames == 0 && g > base - 19.95 {
        pick((g - 6.0).max(base - 20.0), true)
    } else if !strong && g < base - 0.05 {
        pick((g + 3.0).min(base), false)
    } else {
        None
    }
}

/// Great-circle distance, km.
fn km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dla, dlo) = ((b.0 - a.0).to_radians(), (b.1 - a.1).to_radians());
    let h = (dla / 2.0).sin().powi(2) + a.0.to_radians().cos() * b.0.to_radians().cos() * (dlo / 2.0).sin().powi(2);
    6371.0 * 2.0 * h.sqrt().asin()
}

/// The request: the position rounded to 0.1° (about 10 km), so SondeHub never learns it exactly.
pub(crate) fn nearby_url((lat, lon): (f64, f64)) -> String {
    let r = |v: f64| (v * 10.0).round() / 10.0;
    format!("https://api.v2.sondehub.org/sondes?lat={:.1}&lon={:.1}&distance={}&last=3600", r(lat), r(lon), (NEARBY_KM * 1000.0) as u32)
}

/// SondeHub's answer (an object keyed by serial; each value a telemetry record, or, as its docs
/// also say, records keyed by time, the latest taken), nearest first.
pub(crate) fn parse_nearby(b: &[u8], (lat, lon): (f64, f64)) -> Result<Vec<Nearby>, String> {
    let v: Value = serde_json::from_slice(b).map_err(|e| format!("SondeHub's answer could not be read: {e}"))?;
    let obj = v.as_object().ok_or("SondeHub's answer was not a list of sondes")?;
    let mut out: Vec<Nearby> = obj
        .iter()
        .filter_map(|(serial, rec)| {
            let rec = if rec.get("lat").is_some() { rec } else { rec.as_object()?.iter().max_by(|a, b| a.0.cmp(b.0))?.1 };
            let (la, lo) = (rec["lat"].as_f64()?, rec["lon"].as_f64()?);
            let model = rec["subtype"].as_str().or(rec["type"].as_str()).unwrap_or("");
            Some(Nearby {
                name: format!("{model} {serial}").trim().to_string(),
                mhz: rec["frequency"].as_f64(),
                alt: rec["alt"].as_f64(),
                climb: rec["vel_v"].as_f64(),
                km: km((lat, lon), (la, lo)),
                when: rec["datetime"].as_str().and_then(|d| d.get(11..16)).unwrap_or("").to_string(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.km.total_cmp(&b.km));
    Ok(out)
}

impl crate::app::App {
    /// The running sonde decoder learns where it is tuned, now and after every retune: each frame
    /// carries it, and the iMet serial is built from it. Once it stops, a gain stepped down for an
    /// overload goes back.
    pub(crate) fn sonde_freq_sync(&mut self) {
        for (_key, note) in std::mem::take(&mut self.rig.dec.sonde.burst_note) {
            self.toast(note, false);
            #[cfg(not(target_arch = "wasm32"))]
            self.mqtt_sonde_burst(&_key);
        }
        if self.rig.dec.running != Some("sonde") {
            self.rig.dec.sonde.freq_sent = None;
            // Stopped while stepped down for an overload: the gain goes back.
            if let Some((base, _)) = self.rig.dec.sonde.gain_cut.take() {
                self.sonde_set_gain(base);
            }
            self.rig.dec.sonde.status.clear();
            self.rig.dec.sonde.channels.clear();
            (self.rig.dec.sonde.scan, self.rig.dec.sonde.pin) = (None, None);
            return;
        }
        self.sonde_scan_tick();
        let (Some(id), Some(f)) = (self.rig.dec.channel, self.decoder_dial()) else {
            self.rig.dec.sonde.freq_sent = None;
            return;
        };
        if self.rig.dec.sonde.freq_sent != Some(f) {
            self.rig.dec.sonde.freq_sent = Some(f);
            self.rig.engine.send(sdr_core::Command::SetChannelSettings { id, settings: serde_json::json!({ "freq_hz": f }) });
        }
    }
}

impl crate::app::App {
    /// The sonde scan's next step: hold while a sonde lands nearby, else on to the next segment
    /// once this one's time is up.
    fn sonde_scan_tick(&mut self) {
        let Some(sc) = self.rig.dec.sonde.scan else { return };
        let pin = landing(&self.rig.dec.sonde.heard, self.rig.center_hz, self.station_position(), self.now);
        self.rig.dec.sonde.pin = pin;
        if self.rig.dec.sonde.pin.is_some() || self.now < sc.until {
            return;
        }
        let (seg, visits) = ((sc.seg + 1) % SCAN_SEGMENTS.len(), sc.visits + 1);
        let hz = SCAN_SEGMENTS[seg] + if visits % 2 == 0 { SCAN_SHIFT_HZ } else { -SCAN_SHIFT_HZ };
        let until = self.now + scan_dwell(&self.prefs.sonde_busy, seg, super::decoders::unix_now());
        self.rig.dec.sonde.scan = Some(Scan { seg, visits, until });
        self.rig.engine.send(sdr_core::Command::SetFrequency { hz });
    }

    /// Starting the sonde decoder: the scan runs with its band, not with any other.
    pub(crate) fn sonde_scan_start(&mut self, on: bool) {
        let until = self.now + scan_dwell(&self.prefs.sonde_busy, 0, super::decoders::unix_now());
        self.rig.dec.sonde.scan = on.then_some(Scan { seg: 0, visits: 0, until });
        self.rig.dec.sonde.pin = None;
    }

    fn sonde_set_gain(&mut self, g: f64) {
        self.rig.dev_settings["gain_db"] = g.into();
        self.rig.gain_changed_at = self.now;
        self.rig.engine.send(sdr_core::Command::SetDeviceSettings(serde_json::json!({ "gain_db": g })));
    }

    /// A `sonde_status` report: the overload rule ([`overload_step`]) on the last 15 s. Only with
    /// the gain set by hand (automatic gain would undo it); a gain the user changes meanwhile
    /// becomes the new starting point.
    pub(crate) fn sonde_status(&mut self, p: &Value) {
        let Some(g) = self.rig.dev_settings["gain_db"].as_f64().filter(|_| !self.rig.auto_gain) else {
            self.rig.dec.sonde.status.clear();
            return;
        };
        let s = &mut self.rig.dec.sonde;
        if s.gain_cut.is_some_and(|(_, set)| (set - g).abs() > 0.05) {
            s.gain_cut = None;
        }
        s.status.push_back((p["snr_db"].as_f64().unwrap_or(-30.0), p["syncs"].as_u64().unwrap_or(0), p["frames"].as_u64().unwrap_or(0)));
        if s.status.len() > 3 {
            s.status.pop_front();
        }
        if s.status.len() < 3 {
            return;
        }
        let base = s.gain_cut.map_or(g, |c| c.0);
        let gains: Vec<f64> = self.rig.dev_settings["gains_db"].as_array().map(|g| g.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
        let window: Vec<_> = s.status.iter().copied().collect();
        let Some(t) = overload_step(&gains, g, base, &window) else { return };
        s.status.clear();
        s.gain_cut = ((t - base).abs() > 0.05).then_some((base, t));
        self.sonde_set_gain(t);
        if t < g {
            self.toast(format!("A strong sonde is overloading the receiver (heard but not decoding): gain down to {t:.1} dB"), false);
        } else if (t - base).abs() <= 0.05 {
            self.toast(format!("Overload over: gain back to {t:.1} dB"), false);
        }
    }
}

impl Sonde {
    pub(crate) fn on_event(&mut self, p: Value, now: f64) {
        if p["serial"].as_str().is_some_and(|s| !s.is_empty()) {
            let key = label(&p);
            self.selected.get_or_insert_with(|| key.clone());
            self.add_level(&key, &p, now);
            self.heard.insert(key, (now, p));
        }
    }

    /// A frame with an altitude adds a point to the balloon's profile.
    fn add_level(&mut self, key: &str, p: &Value, now: f64) {
        let Some(alt) = p["alt_m"].as_f64() else { return };
        let (levels, last) = self.profile.entry(key.to_string()).or_default();
        let fix = p["lat"].as_f64().zip(p["lon"].as_f64());
        let wind = fix.zip(*last).and_then(|((la, lo), (pla, plo, t))| wind((pla, plo), (la, lo), now - t));
        if let Some((la, lo)) = fix {
            *last = Some((la, lo, now));
        }
        let time = p["extra"]["date_utc"].as_str().zip(p["extra"]["time_utc"].as_str()).map(|(d, t)| format!("{d}T{t}Z"));
        levels.push(Level { alt, temp: p["temperature_c"].as_f64(), hum: p["humidity_pct"].as_f64(), wind, pos: fix, time, ozone: p["extra"]["ozone_mpa"].as_f64() });
        if levels.len() > PROFILE_MAX {
            levels.drain(..levels.len() - PROFILE_MAX);
        }
        if !self.bursts.contains_key(key)
            && let Some(top) = burst_of(levels).cloned()
        {
            let at = top.time.as_deref().and_then(|t| t.get(11..16)).map(|t| format!(" at {t} UTC")).unwrap_or_default();
            self.burst_note.push((key.to_string(), format!("💥  {key} burst at {:.0} m{at}", top.alt)));
            self.bursts.insert(key.to_string(), top);
        }
    }
}

/// A balloon's name and key: its model and serial ("RS41 V3920848"). Bare DFM serials are plain
/// numbers that could clash with another type's.
pub(crate) fn label(p: &Value) -> String {
    let (model, serial) = (p["model"].as_str().unwrap_or(""), p["serial"].as_str().unwrap_or(""));
    format!("{model} {serial}").trim().to_string()
}

impl App {
    /// Nearby sondes on request: SondeHub is asked once per press, after a one-time notice, with
    /// this station's position rounded to about 10 km; a click tunes.
    pub(crate) fn sonde_nearby(&mut self, ui: &mut egui::Ui) {
        const SENT: &str = "Asks SondeHub (sondehub.org, the amateur radiosonde tracking network) which sondes its receivers heard in the last hour within 300 km. Sent: this station's position rounded to 0.1° (about 10 km). SondeHub sees your IP address. Nothing is sent until you press the button, once per press.";
        let pos = self.station_position();
        let s = &mut self.rig.dec.sonde;
        if let Some(d) = &s.nearby_dl {
            match d.check() {
                Got::Waiting => {}
                Got::Done(r) => {
                    s.nearby_dl = None;
                    match r.and_then(|b| parse_nearby(&b, pos.unwrap_or_default())) {
                        Ok(l) => s.nearby = Some(l),
                        Err(e) => self.toast(format!("SondeHub: {e}"), true),
                    }
                }
                Got::Gone => self.rig.dec.sonde.nearby_dl = None,
            }
        }
        let s = &mut self.rig.dec.sonde;
        let busy = s.nearby_dl.is_some();
        let tip = if pos.is_some() { SENT.to_string() } else { format!("{SENT}\n\nNeeds this station's position: a GNSS fix, or the location in Settings.") };
        if ui.add_enabled(pos.is_some() && !busy, egui::Button::new(if busy { "Asking SondeHub…" } else { "Nearby sondes (SondeHub)" })).on_hover_text(tip).clicked() {
            if self.prefs.sondehub_noticed {
                s.nearby_dl = pos.map(|p| crate::platform::download(&self.ctx, &nearby_url(p)));
            } else {
                s.nearby_confirm = true;
            }
        }
        let s = &mut self.rig.dec.sonde;
        if s.nearby_confirm {
            ui.label(RichText::new("Send this station's position, rounded to about 10 km, to SondeHub (sondehub.org) to list the sondes heard near it? This question is asked once.").color(theme::WARN));
            ui.horizontal(|ui| {
                if ui.button("Send").clicked() {
                    self.prefs.sondehub_noticed = true;
                    s.nearby_confirm = false;
                    s.nearby_dl = pos.map(|p| crate::platform::download(&self.ctx, &nearby_url(p)));
                }
                if ui.button("Cancel").clicked() {
                    s.nearby_confirm = false;
                }
            });
        }
        let mut tune = None;
        if let Some(list) = &s.nearby {
            if list.is_empty() {
                ui.label(RichText::new("SondeHub heard no sondes within 300 km in the last hour.").small().color(theme::TEXT_DIM));
            }
            egui::Grid::new("sonde_nearby").striped(true).show(ui, |ui| {
                for n in list.iter().take(20) {
                    ui.label(&n.name);
                    ui.label(n.mhz.map_or("—".into(), |f| format!("{f:.3} MHz")));
                    let climb = n.climb.map_or("", |c| if c > 1.0 { " ⬆" } else if c < -1.0 { " ⬇" } else { "" });
                    ui.label(n.alt.map_or("—".into(), |a| format!("{a:.0} m{climb}")));
                    ui.label(format!("{:.0} km", n.km));
                    ui.label(RichText::new(format!("{} UTC", n.when)).color(theme::TEXT_DIM));
                    if let Some(f) = n.mhz
                        && ui.small_button("Tune").on_hover_text("Tune the receiver to this sonde").clicked()
                    {
                        tune = Some(f * 1e6);
                    }
                    ui.end_row();
                }
            });
        }
        if let Some(hz) = tune {
            self.tune_to(hz);
        }
    }

    pub(crate) fn sonde_body(&mut self, ui: &mut egui::Ui) {
        self.sonde_nearby(ui);
        if let Some(sc) = self.rig.dec.sonde.scan {
            let at = format!("{:.3} MHz, segment {} of {}", self.rig.center_hz / 1e6, sc.seg + 1, SCAN_SEGMENTS.len());
            let what = match &self.rig.dec.sonde.pin {
                Some(why) => format!("Sonde scan holding at {at}: {why}"),
                None => format!("Sonde scan of 400–406 MHz: {at}, next in {:.0} s", (sc.until - self.now).max(0.0)),
            };
            ui.label(RichText::new(what).small().color(theme::TEXT_DIM));
        }
        let ch = &self.rig.dec.sonde.channels;
        if !ch.is_empty() {
            let list: Vec<String> = ch.iter().map(|&(f, n)| if n > 0 { format!("{f:.3} MHz ({n} frames)") } else { format!("{f:.3} MHz (nothing yet)") }).collect();
            ui.label(RichText::new(format!("Listening on {} carrier{}: {}", ch.len(), if ch.len() == 1 { "" } else { "s" }, list.join(" · "))).small().color(theme::TEXT_DIM));
        }
        let mut goto = None;
        self.sonde_rows(ui, &mut goto);
        if goto.is_some() {
            self.rig.dec.map_goto = goto;
        }
    }

    fn sonde_rows(&mut self, ui: &mut egui::Ui, goto: &mut Option<(f64, f64)>) {
        let now = self.now;
        let ago = |t: f64| crate::ui::decoders::clock(now, t);
        if self.rig.dec.sonde.heard.is_empty() {
            super::decoders::waiting(ui, "Listening… a radiosonde sends one frame a second, so it shows up within a few seconds once you are tuned to it. Balloons are usually launched around 00:00 and 12:00 UTC; the demo radio has an RS41 on 405.1 MHz, a DFM-09 on 405.3 and an M10 on 404.5.");
            return;
        }
        let s = &mut self.rig.dec.sonde;
        if let Some((key, d)) = &s.predict_dl {
            match d.check() {
                Got::Waiting => {}
                Got::Done(r) => {
                    let key = key.clone();
                    s.predict_dl = None;
                    match r.and_then(|b| parse_tawhiri(&b)) {
                        Ok(p) => _ = s.predictions.insert(key, p),
                        Err(e) => self.toast(format!("Landing prediction: {e}"), true),
                    }
                }
                Got::Gone => s.predict_dl = None,
            }
        }
        ui.horizontal(|ui| {
            if ui
                .button("Show on the map")
                .on_hover_text("Open the map with every balloon that sent its position")
                .clicked()
            {
                self.show_map();
            }
            let sel = self.rig.dec.sonde.selected.clone();
            let track = sel.as_ref().and_then(|k| Some((k, &self.rig.dec.sonde.profile.get(k)?.0))).and_then(|(k, l)| Some((k, gpx(k, l)?)));
            if let Some((name, xml)) = track
                && ui.button("Save track (GPX)").on_hover_text("Save the selected balloon's path, with height and the sonde's time, for mapping and flight-analysis tools").clicked()
            {
                let file = format!("{}.gpx", name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_"));
                match crate::platform::save_file(&file, xml.as_bytes()) {
                    Ok(Some(at)) => self.toast(format!("Saved {at}"), false),
                    Ok(None) => {}
                    Err(e) => self.toast(e, true),
                }
            }
            if let Some(key) = &sel {
                let url = self.rig.dec.sonde.heard.get(key).and_then(|(_, p)| tawhiri_url(p, super::decoders::unix_now()));
                let busy = self.rig.dec.sonde.predict_dl.is_some();
                let b = ui
                    .add_enabled(url.is_some() && !busy, egui::Button::new(if busy { "Predicting…" } else { "Predict landing" }))
                    .on_hover_text("Ask SondeHub's flight predictor (Tawhiri) where this balloon will land, from its position, height and climb rate now (rising: burst assumed at 30 km). Sent: the balloon's data only, nothing about you. Drawn on the map.")
                    .on_disabled_hover_text("Needs the balloon's position, height and climb rate, with it rising or falling");
                if let Some(u) = url.filter(|_| b.clicked()) {
                    self.rig.dec.sonde.predict_dl = Some((key.clone(), crate::platform::download(&self.ctx, &u)));
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            ui.checkbox(&mut self.prefs.chasemapper, "Send to Chasemapper")
                .on_hover_text("Broadcast each fix as a horus_udp PAYLOAD_SUMMARY on UDP 55672, for Chasemapper and other sonde-chase tools on this machine or the LAN. Off by default.");
        });
        let here = self.station_position();
        if let Some(p) = self.rig.dec.sonde.selected.as_ref().and_then(|k| self.rig.dec.sonde.predictions.get(k)) {
            let away = here.map(|h| format!(", {:.0} km from this station", km(h, p.landing))).unwrap_or_default();
            ui.label(format!("Predicted landing {:.4}, {:.4} at {} UTC{away}", p.landing.0, p.landing.1, p.when));
        }
        if self.rig.dec.sonde.heard.keys().any(|k| k.starts_with("Horus v1") || k.starts_with("Horus v2")) {
            self.horus_lists(ui);
        }
        if self.rig.dec.sonde.heard.keys().any(|k| k.starts_with("RS92")) {
            self.gps_almanac(ui);
        }
        let s = &mut self.rig.dec.sonde;
        // Most recently heard first.
        let mut rows: Vec<(&String, &(f64, Value))> = s.heard.iter().collect();
        rows.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        egui::Grid::new("sondes").striped(true).num_columns(6).spacing([14.0, 4.0]).show(ui, |ui| {
            ui.label("");
            for (h, tip) in [
                ("Sonde", "The sonde type and the serial number printed on it"),
                ("Altitude", "Height from the sonde's GPS: above the WGS84 ellipsoid, or above sea level for some types (newer DFM, iMet, SRS-C50, PS-B3, RD41)"),
                ("Temperature", "Air temperature from the sonde's calibrated sensor (appears once the calibration has been received)"),
                ("Position", "Latitude and longitude from the sonde's GPS"),
                ("Last", "Date and time of its last frame"),
            ] {
                ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
            }
            ui.end_row();
            for (serial, (t, p)) in &rows {
                theme::copy_json(ui, p);
                let sel = s.selected.as_deref() == Some(serial.as_str());
                let call = horus_call(&s.horus_names, p);
                let text = match call {
                    Some(c) => format!("{serial} ({c})"),
                    None => (*serial).clone(),
                };
                if ui.selectable_label(sel, RichText::new(text).monospace()).clicked() {
                    s.selected = Some((*serial).clone());
                }
                ui.label(p["alt_m"].as_f64().map_or("–".into(), |a| format!("{a:.0} m")));
                ui.label(p["temperature_c"].as_f64().map_or("–".into(), |c| format!("{c:.1} °C")));
                ui.horizontal(|ui| {
                    let pos = p["lat"].as_f64().zip(p["lon"].as_f64());
                    let miss = if p["extra"]["encrypted"].as_bool() == Some(true) { "encrypted" } else { "no fix" };
                    ui.label(match pos {
                        Some((la, lo)) => RichText::new(format!("{la:.4}, {lo:.4}")).monospace(),
                        _ => RichText::new(miss).color(theme::TEXT_DIM),
                    });
                    super::decoders::map_button(ui, pos, goto);
                });
                ui.label(RichText::new(ago(*t)).color(theme::TEXT_DIM));
                ui.end_row();
            }
        });
        // Telemetry panel for the selected sonde.
        if let Some((key, (_, p))) = s.selected.as_ref().and_then(|k| Some(k).zip(s.heard.get(k)))
            && theme::fold(ui, "Telemetry", "The latest readings of the balloon picked above")
        {
            let burst = s.bursts.get(key).map_or("–".into(), |b| {
                let at = b.time.as_deref().and_then(|t| t.get(11..16)).map(|t| format!(", {t} UTC")).unwrap_or_default();
                format!("at {:.0} m{at}", b.alt)
            });
            let f = |v: &Value, k: &str, unit: &str, dp: usize| {
                v[k].as_f64().map(|x| format!("{x:.*} {unit}", dp)).unwrap_or_else(|| "–".into())
            };
            egui::Grid::new("sonde_telemetry").num_columns(2).spacing([16.0, 3.0]).show(ui, |ui| {
                for (label, value) in [
                    ("Temperature", f(p, "temperature_c", "°C", 1)),
                    ("Humidity", f(p, "humidity_pct", "%", 0)),
                    ("Pressure", f(p, "pressure_hpa", "hPa", 1)),
                    ("Altitude", f(p, "alt_m", "m", 0)),
                    ("Ground speed", f(p, "speed_ms", "m/s", 1)),
                    ("Climb rate", f(p, "climb_ms", "m/s", 1)),
                    ("Battery", f(p, "battery_v", "V", 1)),
                    ("Satellites", p["sats"].as_u64().map_or("–".into(), |n| n.to_string())),
                    ("Frame", p["frame"].as_u64().map_or("–".into(), |n| n.to_string())),
                    ("Frequency", f(p, "freq_mhz", "MHz", 3)),
                    ("Signal (SNR)", f(p, "snr_db", "dB", 1)),
                    ("Burst", burst.clone()),
                ] {
                    ui.label(RichText::new(label).color(theme::TEXT_DIM));
                    ui.label(RichText::new(value).monospace());
                    ui.end_row();
                }
            });
            if let Some((levels, _)) = s.selected.as_ref().and_then(|k| s.profile.get(k)).filter(|(l, _)| l.len() >= 2)
                && theme::fold(ui, "Profile", "Temperature, humidity and wind against height, as the balloon rose")
            {
                ui.horizontal_wrapped(|ui| {
                    profile_chart(ui, "Temperature", "°C", levels, |l| l.temp);
                    profile_chart(ui, "Humidity", "%", levels, |l| l.hum);
                    profile_chart(ui, "Wind", "m/s", levels, |l| l.wind.map(|w| w.0));
                    profile_chart(ui, "Wind from", "°", levels, |l| l.wind.map(|w| w.1));
                    if levels.iter().any(|l| l.ozone.is_some()) {
                        profile_chart(ui, "Ozone", "mPa", levels, |l| l.ozone);
                    }
                });
            }
            // Horus: v2's custom bytes under the payload's layout, v3's further values.
            let custom = p["custom_hex"].as_str().and_then(unhex);
            let layout = s.horus_fields.got.as_ref().zip(custom.as_ref()).filter(|_| p["model"] == "Horus v2").and_then(|(list, bytes)| {
                let call = horus_call(&s.horus_names, p).map(String::as_str);
                let spec = call.and_then(|c| list.get(c)).or_else(|| list.get(HORUS_FIELDS_DEFAULT))?;
                custom_values(spec, bytes)
            });
            let extra: Vec<(String, String)> = p["extra"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), show(v))).collect();
            let raw = (layout.is_none()).then(|| p["custom_hex"].as_str()).flatten().map(|h| ("Custom data".to_string(), h.to_string()));
            let rows: Vec<(String, String)> = layout.into_iter().flatten().chain(extra).chain(raw).collect();
            if !rows.is_empty() && theme::fold(ui, "Payload's own values", "Values this payload sends besides the standard ones") {
                egui::Grid::new("sonde_custom").num_columns(2).spacing([16.0, 3.0]).show(ui, |ui| {
                    for (label, value) in rows {
                        ui.label(RichText::new(label).color(theme::TEXT_DIM));
                        ui.label(RichText::new(value).monospace());
                        ui.end_row();
                    }
                });
            }
            ui.label(RichText::new("RS41 and RS92: temperature, humidity and (where fitted) pressure from each sonde's own factory calibration, which arrives in pieces over the first minute. iMet sondes send calibrated values. An ozone sonde on an RS41 adds its readings; its ozone figure is an estimate with the usual pump flow rate. DFM (temperature, battery), M10 and M20 (temperature, humidity, M20 pressure where fitted) use the sensors' published curves. An RS92 sends no position (only raw GPS data without the satellite orbits).").small().color(theme::TEXT_DIM));
        }
    }

    /// The Horus callsign and custom-field lists: read the earlier downloads, or offer to download them.
    fn horus_lists(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.rig.dec.sonde;
        let names = ListKind {
            file: HORUS_IDS_FILE,
            url: HORUS_IDS_URL.into(),
            unpack: text,
            refresh: false,
            parse: |t| Some(horus_ids(t)).filter(|m| !m.is_empty()),
            what: "the Horus payload list",
            button: "Horus callsigns",
            tip: "Download Project Horus's list of balloon payload IDs and callsigns (a few kB from GitHub, once; kept in the settings folder). Without it a Horus balloon shows its ID number.",
        };
        let fields = ListKind {
            file: HORUS_FIELDS_FILE,
            url: HORUS_FIELDS_URL.into(),
            unpack: text,
            refresh: false,
            parse: |t| Some(horus_fields(t)).filter(|m| !m.is_empty()),
            what: "the Horus custom-field list",
            button: "Horus custom fields",
            tip: "Download Project Horus's list of what each balloon's nine custom bytes mean (a few kB from GitHub, once; kept in the settings folder). Without it a Horus v2 balloon's custom bytes show as hex.",
        };
        let mut problems = Vec::new();
        ui.horizontal(|ui| {
            problems.extend(list_ui(ui, &self.ctx, self.audio_enabled, &mut s.horus_names, &names));
            if s.heard.keys().any(|k| k.starts_with("Horus v2")) {
                problems.extend(list_ui(ui, &self.ctx, self.audio_enabled, &mut s.horus_fields, &fields));
            }
        });
        for e in problems {
            self.toast(e, true);
        }
    }
}

impl App {
    /// The RS92 sends raw GPS, not a position: offer the almanac, and hand a fresh download to the
    /// running decoder.
    fn gps_almanac(&mut self, ui: &mut egui::Ui) {
        let kind = ListKind {
            file: GPS_ALMANAC_FILE,
            url: sdr_ch_sonde::gps::SEM_URL.into(),
            unpack: text,
            refresh: false,
            parse: |t| sdr_ch_sonde::gps::NavData::from_sem(t).map(|_| t.to_string()),
            what: "the GPS almanac",
            button: "GPS almanac for RS92 positions",
            tip: "An RS92 sends raw GPS measurements, not a position. Download the US Coast Guard's GPS almanac (a few kB, kept in the settings folder) to work out where it is; good to a few km for a couple of weeks.",
        };
        let s = &mut self.rig.dec.sonde;
        let downloading = (s.gps_almanac.dl.is_some(), s.gps_rinex.dl.is_some());
        let mut problems = Vec::new();
        ui.horizontal(|ui| {
            problems.extend(list_ui(ui, &self.ctx, self.audio_enabled, &mut s.gps_almanac, &kind));
            #[cfg(not(target_arch = "wasm32"))]
            {
                let rinex = ListKind {
                    file: GPS_RINEX_FILE,
                    url: rinex_url(crate::ui::decoders::unix_now()),
                    unpack: unpack_rinex,
                    parse: |t| sdr_ch_sonde::gps::NavData::from_rinex(t).map(|_| t.to_string()),
                    refresh: true,
                    what: "today's GPS broadcast orbits",
                    button: "Today's GPS orbits (metres)",
                    tip: "Download today's GPS broadcast ephemerides (a RINEX file of about 1.5 MB from the IGS data centre at BKG, updated through the day; its GPS part is kept in the settings folder). An RS92's position is then good to metres instead of km, for the hours the file covers. Click again later in the day for newer orbits.",
                };
                problems.extend(list_ui(ui, &self.ctx, self.audio_enabled, &mut s.gps_rinex, &rinex));
            }
        });
        let id = self.rig.dec.channel.filter(|_| self.rig.dec.running == Some("sonde"));
        let s = &self.rig.dec.sonde;
        for (was, done, key, got) in [(downloading.0, s.gps_almanac.dl.is_none(), "gps_almanac", &s.gps_almanac.got), (downloading.1, s.gps_rinex.dl.is_none(), "gps_rinex", &s.gps_rinex.got)] {
            if was
                && done
                && let (Some(text), Some(id)) = (got, id)
            {
                self.rig.engine.send(sdr_core::Command::SetChannelSettings { id, settings: serde_json::json!({ key: text }) });
            }
        }
        for e in problems {
            self.toast(e, true);
        }
    }
}

/// One value against altitude (up the side), as a sounding chart: a dot per frame.
fn profile_chart(ui: &mut egui::Ui, title: &str, unit: &str, levels: &[Level], value: impl Fn(&Level) -> Option<f64>) {
    let pts: Vec<(f64, f64)> = levels.iter().filter_map(|l| Some((value(l)?, l.alt))).filter(|p| p.0.is_finite()).collect();
    let (w, h) = (170.0, 220.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::PANEL);
    let font = egui::FontId::proportional(11.0);
    painter.text(rect.left_top() + egui::vec2(6.0, 4.0), egui::Align2::LEFT_TOP, format!("{title} ({unit})"), font.clone(), *theme::TEXT_DIM);
    if pts.is_empty() {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, "no data yet", font, *theme::TEXT_FAINT);
        return;
    }
    let span = |it: &mut dyn Iterator<Item = f64>| it.fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
    let (x0, x1) = span(&mut pts.iter().map(|p| p.0));
    let (y0, y1) = span(&mut pts.iter().map(|p| p.1));
    let (x1, y1) = (x1.max(x0 + 1.0), y1.max(y0 + 100.0));
    let plot = rect.shrink2(egui::vec2(8.0, 8.0)).with_min_y(rect.top() + 22.0);
    let at = |x: f64, y: f64| egui::pos2(plot.left() + ((x - x0) / (x1 - x0)) as f32 * plot.width(), plot.bottom() - ((y - y0) / (y1 - y0)) as f32 * plot.height());
    for &(x, y) in &pts {
        painter.circle_filled(at(x, y), 1.2, theme::GOOD);
    }
    let small = egui::FontId::proportional(10.0);
    painter.text(plot.left_bottom(), egui::Align2::LEFT_BOTTOM, format!("{x0:.0}"), small.clone(), *theme::TEXT_FAINT);
    painter.text(plot.right_bottom(), egui::Align2::RIGHT_BOTTOM, format!("{x1:.0}"), small, *theme::TEXT_FAINT);
    let last = pts[pts.len() - 1];
    resp.on_hover_text(format!("{title}: {:.1} {unit} at {:.0} m now; altitude {:.0}–{:.0} m", last.0, last.1, y0, y1));
}

/// A Horus v1/v2 balloon's callsign from the downloaded list.
fn horus_call<'a>(names: &'a List<HashMap<u32, String>>, p: &Value) -> Option<&'a String> {
    let m = p["model"].as_str()?;
    (m == "Horus v1" || m == "Horus v2").then_some(())?;
    names.got.as_ref()?.get(&p["serial"].as_str()?.parse().ok()?)
}

/// A v3 value as text: numbers and text as they are, a sensor as "name: values".
fn show(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(show).collect::<Vec<_>>().join(", "),
        Value::Object(o) => match (o.get("name"), o.get("values")) {
            (Some(n), Some(v)) => format!("{}: {}", show(n), show(v)),
            (Some(n), None) => show(n),
            (None, Some(v)) => show(v),
            _ => String::new(),
        },
        v => v.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rinex_url_by_utc_day() {
        // 2026-12-23 07:53 UTC is day 357; 2024-12-31 is day 366 of a leap year; 2025-01-01 day 1.
        assert!(super::rinex_url(1_798_012_380.0).ends_with("/2026/357/BRDC00WRD_S_20263570000_01D_MN.rnx.gz"), "{}", super::rinex_url(1_798_012_380.0));
        assert!(super::rinex_url(1_735_689_599.0).contains("/2024/366/"));
        assert!(super::rinex_url(1_735_689_600.0).contains("/2025/001/"));
    }

    /// A gzipped mixed navigation file comes out as its GPS records; anything else is refused.
    #[test]
    fn rinex_download_unpacked() {
        use std::io::Write;
        let head = format!("{:<60}RINEX VERSION / TYPE\n{:<60}END OF HEADER\n", "     3.05           N: GNSS NAV DATA    M: MIXED", "");
        let gps = "G01 2026 12 22 02 00 00 1.022960059345e-04-7.503331289627e-12 0.000000000000e+00
     5.700000000000e+01 4.378125000000e+01 4.931633993780e-09-2.950839191325e+00
     2.304092049599e-06 2.425521961413e-03-3.203749656677e-07 5.153722103119e+03
     1.800000000000e+05-2.980232238770e-08-2.129101638132e+00-6.705522537231e-08
     9.554992819804e-01 3.832500000000e+02 1.566852937485e-01-8.527140903932e-09
     1.082187934614e-10 1.000000000000e+00 2.450000000000e+03 0.000000000000e+00
     2.800000000000e+00 0.000000000000e+00-9.313225746155e-09 8.250000000000e+02
     9.999000000000e+08
";
        let glonass = "R05 2026 12 22 02 15 00 1.0e-05 0.0e+00 1.8e+05\n".to_string() + "     1.0e+00 1.0e+00 1.0e+00 1.0e+00\n".repeat(4).as_str();
        let file = head.clone() + glonass.as_str() + gps;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(file.as_bytes()).unwrap();
        let text = super::unpack_rinex(&gz.finish().unwrap()).unwrap();
        assert_eq!(text, head + gps);
        assert!(super::unpack_rinex(b"<html>404</html>").is_none());
        assert!(super::unpack_rinex(&[0x1F, 0x8B, 0, 0]).is_none());
    }

    #[test]
    fn wind_from_two_fixes() {
        // 0.001° north in 10 s at 55° N: about 11 m/s, blowing from the south.
        let (v, from) = super::wind((55.0, 12.0), (55.001, 12.0), 10.0).unwrap();
        assert!((v - 11.12).abs() < 0.05 && (from - 180.0).abs() < 0.1, "{v} {from}");
        // East: from the west.
        let (_, from) = super::wind((55.0, 12.0), (55.0, 12.001), 5.0).unwrap();
        assert!((from - 270.0).abs() < 0.1, "{from}");
        // Too far apart in time, or a jump no balloon makes.
        assert!(super::wind((55.0, 12.0), (55.001, 12.0), 120.0).is_none());
        assert!(super::wind((55.0, 12.0), (56.0, 12.0), 1.0).is_none());
    }

    #[test]
    fn profile_from_frames() {
        let mut s = super::Sonde::default();
        let frame = |alt: f64, lat: f64| serde_json::json!({ "model": "RS41", "serial": "V1234567", "alt_m": alt, "lat": lat, "lon": 12.0, "temperature_c": 15.0 - alt / 150.0, "humidity_pct": 60.0 });
        for k in 0..5 {
            s.on_event(frame(1000.0 + 5.0 * k as f64, 55.0 + 0.0001 * k as f64), k as f64);
        }
        // No altitude, no point.
        s.on_event(serde_json::json!({ "model": "RS41", "serial": "V1234567" }), 6.0);
        let (levels, _) = &s.profile["RS41 V1234567"];
        assert_eq!(levels.len(), 5);
        assert_eq!(levels[0].wind, None);
        let (v, from) = levels[4].wind.unwrap();
        assert!((v - 11.12).abs() < 0.05 && (from - 180.0).abs() < 0.1);
        assert!((levels[4].temp.unwrap() - (15.0 - 1020.0 / 150.0)).abs() < 1e-9);
        // The GPX track: a point per fix, the sonde's time only where it sent a date.
        let mut timed = frame(1030.0, 55.0005);
        timed["extra"] = serde_json::json!({ "date_utc": "2024-01-01", "time_utc": "11:30:42" });
        s.on_event(timed, 7.0);
        let xml = super::gpx("RS41 V1234567", &s.profile["RS41 V1234567"].0).unwrap();
        assert_eq!(xml.matches("<trkpt ").count(), 6);
        assert!(xml.contains(r#"<trkpt lat="55.000500" lon="12.000000"><ele>1030.0</ele><time>2024-01-01T11:30:42Z</time></trkpt>"#), "{xml}");
        assert!(xml.contains("<name>RS41 V1234567</name>") && xml.matches("<time>").count() == 1);
        let no_fix = super::Level { alt: 1.0, temp: None, hum: None, wind: None, pos: None, time: None, ozone: None };
        assert!(super::gpx("x", &[no_fix]).is_none());
    }

    #[test]
    fn nearby_sondes_request_and_answer() {
        // The position goes out rounded to 0.1°: never more exact than about 10 km.
        let url = super::nearby_url((55.67612, 12.56834));
        assert_eq!(url, "https://api.v2.sondehub.org/sondes?lat=55.7&lon=12.6&distance=300000&last=3600");
        let ans = br#"{
            "S1234567": {"serial": "S1234567", "type": "RS41", "subtype": "RS41-SGP", "frequency": 404.5, "lat": 56.5, "lon": 12.57, "alt": 12345.6, "vel_v": 5.2, "datetime": "2024-01-01T11:30:42.000Z"},
            "123456": {"serial": "123456", "type": "DFM", "frequency": 405.3, "lat": 55.8, "lon": 12.6, "alt": 900.0, "vel_v": -6.0, "datetime": "2024-01-01T11:31:00Z"},
            "nofix": {"serial": "nofix", "type": "M10"},
            "T1": {"2024-01-01T11:00:00Z": {"type": "M20", "lat": 55.0, "lon": 12.0, "alt": 1.0}, "2024-01-01T11:05:00Z": {"type": "M20", "lat": 55.1, "lon": 12.0, "alt": 2.0, "datetime": "2024-01-01T11:05:00Z"}}
        }"#;
        let l = super::parse_nearby(ans, (55.676, 12.568)).unwrap();
        let names: Vec<&str> = l.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["DFM 123456", "M20 T1", "RS41-SGP S1234567"], "nearest first, no position dropped");
        assert_eq!((l[0].mhz, l[0].when.as_str()), (Some(405.3), "11:31"));
        assert!((l[2].km - 91.6).abs() < 0.5, "{}", l[2].km);
        assert_eq!(l[1].alt, Some(2.0), "the latest of a time-keyed record");
        assert!(super::parse_nearby(b"[1,2]", (0.0, 0.0)).is_err());
    }

    #[test]
    fn scan_learns_dwells_and_holds_for_a_landing() {
        use std::collections::BTreeMap;
        let day = 86_400.0;
        let mut busy = BTreeMap::new();
        // Nothing learned: 12 s everywhere.
        assert_eq!(super::scan_dwell(&busy, 2, 0.0), 12.0);
        for _ in 0..4 {
            super::learn(&mut busy, 403.7, 0.0); // segment 3 (403.0–404.5 MHz)
        }
        super::learn(&mut busy, 400.5, 0.0); // segment 1
        assert_eq!(busy.get(&403_700), Some(&(4.0, 0.0)));
        assert_eq!(super::scan_dwell(&busy, 2, 0.0), 48.0);
        assert_eq!(super::scan_dwell(&busy, 0, 0.0), 21.0);
        assert_eq!(super::scan_dwell(&busy, 1, 0.0), 12.0);
        // 14 days on, a new sonde on 403.7: the old four count as two.
        super::learn(&mut busy, 403.7, 14.0 * day);
        assert!((busy[&403_700].0 - 3.0).abs() < 1e-9);
        // Landing: below 3000 m, falling, within 30 km, heard this minute, in the window.
        let sonde = |alt: f64, climb: f64, lat: f64, freq: f64| serde_json::json!({ "lat": lat, "lon": 12.0, "alt_m": alt, "climb_ms": climb, "freq_mhz": freq });
        let heard = |p: serde_json::Value, t: f64| BTreeMap::from([("RS41 S1".to_string(), (t, p))]);
        let here = Some((55.0, 12.0));
        let pin = super::landing(&heard(sonde(1500.0, -6.0, 55.1, 403.7), 100.0), 403.75e6, here, 120.0);
        assert_eq!(pin.as_deref(), Some("RS41 S1 is coming down 11 km away, at 1500 m"));
        for (p, t, centre, station) in [
            (sonde(4000.0, -6.0, 55.1, 403.7), 100.0, 403.75e6, here), // too high
            (sonde(1500.0, 5.0, 55.1, 403.7), 100.0, 403.75e6, here),  // rising
            (sonde(1500.0, -6.0, 55.5, 403.7), 100.0, 403.75e6, here), // 56 km away
            (sonde(1500.0, -6.0, 55.1, 403.7), 30.0, 403.75e6, here),  // 90 s ago
            (sonde(1500.0, -6.0, 55.1, 403.7), 100.0, 405.25e6, here), // another segment
            (sonde(1500.0, -6.0, 55.1, 403.7), 100.0, 403.75e6, None), // no position
        ] {
            assert!(super::landing(&heard(p.clone(), t), centre, station, 120.0).is_none(), "{p} {t} {centre} {station:?}");
        }
    }

    #[test]
    fn a_burst_is_the_top_once_it_fell_500_m() {
        let mut s = super::Sonde::default();
        let at = |alt: f64, k: u32| serde_json::json!({ "model": "RS41", "serial": "S1", "alt_m": alt, "lat": 55.0 + f64::from(k) * 1e-3, "lon": 12.0, "extra": { "date_utc": "2024-01-01", "time_utc": format!("12:{k:02}:00") } });
        // Up to 31 000 m, then 400 m down: not yet.
        for (k, alt) in [(0, 30_000.0), (1, 30_500.0), (2, 31_000.0), (3, 30_600.0)] {
            s.on_event(at(alt, k), f64::from(k));
        }
        assert!(s.bursts.is_empty() && s.burst_note.is_empty());
        s.on_event(at(30_400.0, 4), 4.0);
        let b = &s.bursts["RS41 S1"];
        assert_eq!((b.alt, b.pos), (31_000.0, Some((55.002, 12.0))));
        assert_eq!(s.burst_note, [("RS41 S1".to_string(), "💥  RS41 S1 burst at 31000 m at 12:02 UTC".to_string())]);
        // Once only.
        s.burst_note.clear();
        s.on_event(at(20_000.0, 5), 5.0);
        assert!(s.burst_note.is_empty());
        // Heard only on the way down, or only rising: no burst.
        let only_down: Vec<super::Level> = [20_000.0, 19_000.0].iter().map(|&alt| super::Level { alt, ..Default::default() }).collect();
        assert!(super::burst_of(&only_down).is_none());
        assert!(super::burst_of(&only_down.iter().rev().cloned().collect::<Vec<_>>()).is_none());
    }

    #[test]
    fn overload_steps_down_and_back() {
        use super::overload_step as step;
        let jammed = [(40.0, 3, 0), (41.0, 2, 0), (39.0, 4, 0)];
        let gains = [0.9, 7.7, 14.4, 20.7, 29.7, 37.2, 43.4, 49.6];
        // 6 dB down to the next step at or below, then again, never more than 20 dB below 49.6.
        assert_eq!(step(&gains, 49.6, 49.6, &jammed), Some(43.4));
        assert_eq!(step(&gains, 37.2, 49.6, &jammed), Some(29.7));
        assert_eq!(step(&gains, 29.7, 49.6, &jammed), None, "20.7 would be 28.9 dB below");
        assert_eq!(step(&[], 40.0, 40.0, &jammed), Some(34.0));
        assert_eq!(step(&[], 22.0, 40.0, &jammed), Some(20.0));
        // Decoding, too few syncs, or too weak: no step down.
        assert_eq!(step(&gains, 49.6, 49.6, &[(40.0, 3, 0), (41.0, 2, 1), (39.0, 4, 0)]), None);
        assert_eq!(step(&gains, 49.6, 49.6, &[(40.0, 1, 0), (41.0, 1, 0), (39.0, 1, 0)]), None);
        assert_eq!(step(&gains, 49.6, 49.6, &[(20.0, 3, 0), (21.0, 2, 0), (19.0, 4, 0)]), None);
        // Quiet again: 3 dB up at a time (the next step at or above), never past the start.
        let quiet = [(5.0, 0, 0), (6.0, 0, 0), (4.0, 0, 0)];
        assert_eq!(step(&gains, 29.7, 49.6, &quiet), Some(37.2));
        assert_eq!(step(&gains, 43.4, 49.6, &quiet), Some(49.6));
        assert_eq!(step(&gains, 49.6, 49.6, &quiet), None);
        // Still strong but decoding now: hold.
        assert_eq!(step(&gains, 37.2, 49.6, &[(40.0, 3, 3), (41.0, 2, 2), (39.0, 4, 4)]), None);
    }

    #[test]
    fn landing_prediction_request_and_answer() {
        // Standard-atmosphere density reference points.
        for (h, rho) in [(0.0, 1.225), (11_000.0, 0.3639), (20_000.0, 0.0880)] {
            assert!((super::density(h) - rho).abs() < 0.001, "{h} m: {}", super::density(h));
        }
        let rising = serde_json::json!({ "lat": 55.68, "lon": -3.25, "alt_m": 12_000.0, "climb_ms": 5.2, "extra": { "date_utc": "2024-01-01", "time_utc": "11:30:42" } });
        let u = super::tawhiri_url(&rising, 0.0).unwrap();
        assert!(u.starts_with("https://api.v2.sondehub.org/tawhiri?profile=standard_profile&"), "{u}");
        for part in ["launch_latitude=55.68000", "launch_longitude=356.75000", "launch_altitude=12000", "launch_datetime=2024-01-01T11:30:42Z", "ascent_rate=5.20", "burst_altitude=30000", "descent_rate=5.00"] {
            assert!(u.contains(part), "{part} missing from {u}");
        }
        // Falling at 20 m/s at 11 km: burst 2 m above, the descent scaled to sea level (×√(0.364/1.225)).
        let falling = serde_json::json!({ "lat": 55.0, "lon": 12.0, "alt_m": 11_000.0, "climb_ms": -20.0 });
        let u = super::tawhiri_url(&falling, 1_704_108_642.0).unwrap();
        assert!(u.contains("burst_altitude=11002") && u.contains("descent_rate=10.90") && u.contains("launch_datetime=2024-01-01T11:30:42Z"), "{u}");
        // Not moving up or down, or no climb rate: nothing to predict.
        assert!(super::tawhiri_url(&serde_json::json!({ "lat": 55.0, "lon": 12.0, "alt_m": 80.0, "climb_ms": 0.1 }), 0.0).is_none());
        assert!(super::tawhiri_url(&serde_json::json!({ "lat": 55.0, "lon": 12.0, "alt_m": 80.0 }), 0.0).is_none());
        let ans = br#"{"prediction": [
            {"stage": "ascent", "trajectory": [{"latitude": 55.68, "longitude": 356.75, "altitude": 12000, "datetime": "2024-01-01T11:30:42Z"}, {"latitude": 55.7, "longitude": 357.5, "altitude": 30000, "datetime": "2024-01-01T12:30:00Z"}]},
            {"stage": "descent", "trajectory": [{"latitude": 55.7, "longitude": 357.5, "altitude": 30000, "datetime": "2024-01-01T12:30:00Z"}, {"latitude": 55.9, "longitude": 358.25, "altitude": 50, "datetime": "2024-01-01T13:05:10Z"}]}
        ], "request": {}, "metadata": {}}"#;
        let p = super::parse_tawhiri(ans).unwrap();
        assert_eq!((p.landing, p.when.as_str(), p.path.len()), ((55.9, -1.75), "13:05", 4));
        assert_eq!(p.burst, Some((55.7, -2.5, 30_000.0)));
        let err = br#"{"error": {"type": "RequestException", "description": "Parameter 'launch_datetime' not provided in request."}, "metadata": {}}"#;
        assert_eq!(super::parse_tawhiri(err).unwrap_err(), "Parameter 'launch_datetime' not provided in request.");
    }

    #[test]
    fn horus_id_list() {
        let m = super::horus_ids("# ID, callsign\n0, 4FSKTEST\n1,HORUS \nx, nope\n2,\n");
        assert_eq!(m.len(), 2);
        assert_eq!(m[&1], "HORUS");
    }

    /// The list's layout format, applied to a published ITSWINDY frame's custom bytes
    /// (horusdemodlib's `ITSWINDY.json`: ascent rate -0.13 m/s, the rest zero).
    #[test]
    fn horus_custom_fields() {
        let list = r#"{
            "4FSKTEST-V2": {"struct": "<hhBHxx", "fields": [["ascent_rate", "divide_by_100"], ["ext_temperature", "divide_by_10"], ["ext_humidity", "none"], ["ext_pressure", "divide_by_10"]]},
            "HORUSTEST": {"struct": "<BbBfH", "fields": [["cutdown_battery_voltage", "battery_5v_byte"], ["external_temperature", "none"], ["test_counter", "none"], ["test_float_field", "none"], ["test_int_field", "none"]], "other_payloads": ["SHARED"]},
            "TOOLONG": {"struct": "<hhBHH", "fields": [["a", "none"], ["b", "none"], ["c", "none"], ["d", "none"]]},
            "BADCODE": {"struct": "<q", "fields": [["a", "none"]]}
        }"#;
        let m = super::horus_fields(list);
        assert_eq!(m.len(), 3, "{m:?}");
        let v = super::custom_values(&m["4FSKTEST-V2"], &super::unhex("F3FF00000000000000").unwrap()).unwrap();
        let v: Vec<(&str, &str)> = v.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(v, [("ascent_rate", "-0.13"), ("ext_temperature", "0.0"), ("ext_humidity", "0"), ("ext_pressure", "0.0")]);
        let bytes = [255, 0xF6, 7, 0, 0, 0xC0, 0x3F, 0x34, 0x12];
        let v = super::custom_values(&m["SHARED"], &bytes).unwrap();
        assert_eq!(v[0].1, "5.00 V");
        assert_eq!((v[1].1.as_str(), v[3].1.as_str(), v[4].1.as_str()), ("-10", "1.5", "4660"));
        assert!(super::custom_values(&m["SHARED"], &bytes[..5]).is_none());
        assert!(super::horus_fields("not json").is_empty());
    }
}
