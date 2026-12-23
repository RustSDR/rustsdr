//! The radiosonde card's decoded view: the weather balloons heard with their telemetry, and a
//! panel for the selected one. Each balloon's position is also drawn on the map (`ui::aircraft`),
//! the same way ADS-B aircraft and AIS ships are. A sonde's position is public telemetry (it is a
//! balloon), so it is shown in full. Horus v1/v2 balloons send a payload ID number; the list of
//! their callsigns (Project Horus's `payload_id_list.txt`) and the list of what each payload's nine
//! v2 custom bytes mean (`custom_field_list.json`) are downloaded only when the user asks, and so
//! is the GPS almanac an RS92's raw GPS needs for a position.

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

/// What differs between the two lists: file, address, how to read it and the words shown.
struct ListKind<T> {
    file: &'static str,
    url: &'static str,
    /// `None` when nothing in the text could be read.
    parse: fn(&str) -> Option<T>,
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
            let text = String::from_utf8_lossy(&bytes);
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
            if l.got.is_none() && ui.button(k.button).on_hover_text(k.tip).clicked() {
                l.dl = Some(crate::platform::download(ctx, k.url));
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
}

impl Sonde {
    pub(crate) fn on_event(&mut self, p: Value, now: f64) {
        if p["serial"].as_str().is_some_and(|s| !s.is_empty()) {
            let key = label(&p);
            self.selected.get_or_insert_with(|| key.clone());
            self.heard.insert(key, (now, p));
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
    pub(crate) fn sonde_body(&mut self, ui: &mut egui::Ui) {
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
            ui.label(RichText::new("Listening… a radiosonde sends one frame a second, so it shows up within a few seconds once you are tuned to it. Balloons are usually launched around 00:00 and 12:00 UTC; the demo radio has an RS41 on 405.1 MHz, a DFM-09 on 405.3 and an M10 on 404.5.").color(theme::TEXT_DIM));
            return;
        }
        if ui
            .button("Show on the map")
            .on_hover_text("Open the map with every balloon that sent its position")
            .clicked()
        {
            self.show_map();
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
                ("Altitude", "Height from the sonde's GPS: above the WGS84 ellipsoid, or above sea level for some types (newer DFM, iMet, SRS-C50)"),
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
                    ui.label(match pos {
                        Some((la, lo)) => RichText::new(format!("{la:.4}, {lo:.4}")).monospace(),
                        _ => RichText::new("no fix").color(theme::TEXT_DIM),
                    });
                    super::decoders::map_button(ui, pos, goto);
                });
                ui.label(RichText::new(ago(*t)).color(theme::TEXT_DIM));
                ui.end_row();
            }
        });
        // Telemetry panel for the selected sonde.
        if let Some((_, p)) = s.selected.as_ref().and_then(|k| s.heard.get(k)) {
            theme::section(ui, "Telemetry");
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
                ] {
                    ui.label(RichText::new(label).color(theme::TEXT_DIM));
                    ui.label(RichText::new(value).monospace());
                    ui.end_row();
                }
            });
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
            if !rows.is_empty() {
                theme::section(ui, "Payload's own values");
                egui::Grid::new("sonde_custom").num_columns(2).spacing([16.0, 3.0]).show(ui, |ui| {
                    for (label, value) in rows {
                        ui.label(RichText::new(label).color(theme::TEXT_DIM));
                        ui.label(RichText::new(value).monospace());
                        ui.end_row();
                    }
                });
            }
            ui.label(RichText::new("RS41: humidity and (where fitted) pressure are approximate, since the full factory calibration for those sensors is not public. iMet sondes send calibrated values. DFM (temperature, battery), M10 and M20 (temperature, humidity, M20 pressure where fitted) use the sensors' published curves. An RS92 sends no position (only raw GPS data without the satellite orbits).").small().color(theme::TEXT_DIM));
        }
    }

    /// The Horus callsign and custom-field lists: read the earlier downloads, or offer to download them.
    fn horus_lists(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.rig.dec.sonde;
        let names = ListKind {
            file: HORUS_IDS_FILE,
            url: HORUS_IDS_URL,
            parse: |t| Some(horus_ids(t)).filter(|m| !m.is_empty()),
            what: "the Horus payload list",
            button: "Horus callsigns",
            tip: "Download Project Horus's list of balloon payload IDs and callsigns (a few kB from GitHub, once; kept in the settings folder). Without it a Horus balloon shows its ID number.",
        };
        let fields = ListKind {
            file: HORUS_FIELDS_FILE,
            url: HORUS_FIELDS_URL,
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
            url: sdr_ch_sonde::gps::SEM_URL,
            parse: |t| sdr_ch_sonde::gps::NavData::from_sem(t).map(|_| t.to_string()),
            what: "the GPS almanac",
            button: "GPS almanac for RS92 positions",
            tip: "An RS92 sends raw GPS measurements, not a position. Download the US Coast Guard's GPS almanac (a few kB, kept in the settings folder) to work out where it is; good to a few km for a couple of weeks.",
        };
        let s = &mut self.rig.dec.sonde;
        let downloading = s.gps_almanac.dl.is_some();
        let problem = list_ui(ui, &self.ctx, self.audio_enabled, &mut s.gps_almanac, &kind);
        if downloading
            && s.gps_almanac.dl.is_none()
            && let Some(sem) = s.gps_almanac.got.clone()
            && let Some(id) = self.rig.dec.channel.filter(|_| self.rig.dec.running == Some("sonde"))
        {
            self.rig.engine.send(sdr_core::Command::SetChannelSettings { id, settings: serde_json::json!({ "gps_almanac": sem }) });
        }
        if let Some(e) = problem {
            self.toast(e, true);
        }
    }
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
