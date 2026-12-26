//! SondeHub upload: the radiosonde frames the Radiosondes decoder hears, passed on to SondeHub
//! (sondehub.org) in its telemetry format (sondehub-infra wiki: SondeHub Telemetry Format, API):
//! a gzip'd JSON array PUT to /sondes/telemetry every 2 s, and the station's listener record PUT
//! to /listeners every 15 minutes. Off until the user ticks it in Settings › Network, and only
//! under the callsign they typed; frames are marked as test data (`dev`) until the user unticks
//! Testing, and the listener record is held back while testing. Only frames from the user's own
//! radio (not the demo, a recording or someone else's shared radio) and with the sonde's own date
//! and time. The station's position goes only if the user turns that on as well. Desktop only.

use super::theme;
use crate::app::App;
use crate::platform::{Got, Put};
use eframe::egui::{self, RichText};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::Write;

const TELEMETRY_URL: &str = "https://api.v2.sondehub.org/sondes/telemetry";
const LISTENER_URL: &str = "https://api.v2.sondehub.org/listeners";
/// One upload of what came in since the last, at most this often.
const BATCH_S: f64 = 2.0;
/// The longest wait after failures, unless the server asks for longer (Retry-After, up to an hour).
const MAX_WAIT_S: f64 = 300.0;
/// The API asks for at most 5 tries of a batch the server was too busy for.
const MAX_TRIES: u32 = 5;
/// Frames kept while SondeHub cannot be reached (about 15 minutes of one sonde); the oldest go first.
const MAX_QUEUE: usize = 1000;
const LISTENER_S: f64 = 15.0 * 60.0;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct SondehubPrefs {
    pub on: bool,
    /// Mark every frame as test data (SondeHub does not keep it). On until SondeHub has been asked.
    pub testing: bool,
    pub radio: String,
    pub antenna: String,
    /// Send this station's position with the frames and the listener record.
    pub share_position: bool,
}

impl Default for SondehubPrefs {
    fn default() -> Self {
        Self { on: false, testing: true, radio: String::new(), antenna: String::new(), share_position: false }
    }
}

/// The upload queue and what is on its way.
#[derive(Default)]
pub(crate) struct Sondehub {
    queue: VecDeque<Value>,
    sending: Option<(Vec<Value>, Put)>,
    /// Failed uploads in a row.
    fails: u32,
    /// App time the next upload may start.
    next_at: f64,
    listener: Option<Put>,
    listener_at: Option<f64>,
    sent: usize,
    /// The last problem, shown under the switches.
    status: Option<String>,
}

/// Who uploads: the callsign, the antenna text, the position when shared, and the test flag.
pub(crate) struct Me<'a> {
    pub call: &'a str,
    pub antenna: &'a str,
    pub position: Option<(f64, f64)>,
    pub dev: bool,
}

/// SondeHub's manufacturer, type and subtype for one of our models; `None` for those it has no
/// type for (iMet-1-RS, SRS-C50) and for Horus payloads, which are not radiosondes.
// shortcut: RS92 left out (without the day's ephemerides its position here can be km off); add it
// once the position says which navigation data it came from.
fn kind(model: &str) -> Option<(&'static str, &'static str, Option<&'static str>)> {
    Some(match model {
        "RS41" => ("Vaisala", "RS41", None),
        "DFM-06" => ("Graw", "DFM", Some("DFM06")),
        "DFM-09" => ("Graw", "DFM", Some("DFM09")),
        "DFM-17" => ("Graw", "DFM", Some("DFM17")),
        "PS-15" => ("Graw", "DFM", Some("PS-15")),
        "DFM" => ("Graw", "DFM", None),
        "M10" => ("Meteomodem", "M10", None),
        "M20" => ("Meteomodem", "M20", None),
        "iMet-4" => ("Intermet Systems", "iMet-4", None),
        "iMet-54" => ("Intermet Systems", "iMet-54", None),
        "MRZ-H1" => ("Meteo-Radiy", "MRZ", Some("MRZ-H1")),
        "iMS-100" => ("Meisei", "iMS-100", None),
        "RS-11G" => ("Meisei", "RS-11G", None),
        _ => return None,
    })
}

/// One sonde frame (the decoder's event) as a SondeHub telemetry object, or `None` when it must
/// not go: a type SondeHub has none for, no serial, no position or height, or no date and time
/// of the sonde's own (or one the decoder estimated). `received` is this computer's UTC time.
pub(crate) fn telemetry(p: &Value, me: &Me, received: &str) -> Option<Value> {
    let (manufacturer, kind, subtype) = kind(p["model"].as_str()?)?;
    let serial = p["serial"].as_str().filter(|s| !s.is_empty())?;
    // The iMet's made-up ID is "IMET-" and SondeHub's serial.
    let serial = serial.strip_prefix("IMET-").unwrap_or(serial);
    let (lat, lon, alt) = (p["lat"].as_f64()?, p["lon"].as_f64()?, p["alt_m"].as_f64()?);
    if p["extra"]["time_estimated"] == true || (lat == 0.0 && lon == 0.0) {
        return None;
    }
    let (date, time) = (p["extra"]["date_utc"].as_str()?, p["extra"]["time_utc"].as_str()?);
    let at = chrono::NaiveDateTime::parse_from_str(&format!("{date}T{time}"), "%Y-%m-%dT%H:%M:%S").ok()?;
    // SondeHub numbers DFM, M10 and M20 frames by their time.
    let frame = if matches!(kind, "DFM" | "M10" | "M20") { at.and_utc().timestamp() } else { p["frame"].as_i64()? };
    let subtype = match p["extra"]["subtype"].as_str() {
        Some(s @ ("RS41-SG" | "RS41-SGP" | "RS41-SGM")) if kind == "RS41" => Some(s),
        _ => subtype,
    };
    let mut t = json!({
        "software_name": "RustSDR",
        "software_version": env!("CARGO_PKG_VERSION"),
        "uploader_callsign": me.call,
        "time_received": received,
        "manufacturer": manufacturer,
        "type": kind,
        "subtype": subtype,
        "serial": serial,
        "frame": frame,
        "datetime": format!("{}.000000Z", at.format("%Y-%m-%dT%H:%M:%S")),
        "lat": lat,
        "lon": lon,
        "alt": alt,
        "temp": p["temperature_c"],
        "humidity": p["humidity_pct"],
        "pressure": p["pressure_hpa"],
        "vel_v": p["climb_ms"],
        "vel_h": p["speed_ms"],
        "sats": p["sats"],
        "batt": p["battery_v"],
        "frequency": p["freq_mhz"],
        "snr": p["snr_db"],
        "uploader_position": me.position.map(|(la, lo)| json!([la, lo, 0.0])),
        "uploader_antenna": Some(me.antenna).filter(|a| !a.is_empty()),
        // The API's own type for it is a string.
        "dev": me.dev.then_some("true"),
    });
    if let Some(o) = t.as_object_mut() {
        o.retain(|_, v| !v.is_null());
    }
    Some(t)
}

/// The station's listener record; no position hides it from SondeHub's map.
fn listener(call: &str, radio: &str, antenna: &str, position: Option<(f64, f64)>) -> Value {
    json!({
        "software_name": "RustSDR",
        "software_version": env!("CARGO_PKG_VERSION"),
        "uploader_callsign": call,
        "uploader_position": position.map(|(la, lo)| json!([la, lo, 0.0])),
        "uploader_radio": radio,
        "uploader_antenna": antenna,
        "mobile": false,
    })
}

/// Seconds until the next upload after `fails` failures in a row: a batch every 2 s, after a
/// failure twice as long each time up to 5 minutes, or what the server's Retry-After asks (up to
/// an hour).
pub(crate) fn wait(fails: u32, retry_after: Option<f64>) -> f64 {
    match (fails, retry_after) {
        (0, _) => BATCH_S,
        (_, Some(r)) => r.clamp(BATCH_S, 3600.0),
        (n, None) => (BATCH_S * 2f64.powi(n.min(16) as i32)).min(MAX_WAIT_S),
    }
}

pub(crate) fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    // Writing to memory cannot fail.
    let _ = gz.write_all(bytes);
    gz.finish().unwrap_or_default()
}

fn agent() -> String {
    format!("RustSDR-{}", env!("CARGO_PKG_VERSION"))
}

impl Sondehub {
    /// An upload's answer: done, retried later (busy, unreachable), or refused (shown, dropped).
    fn finished(&mut self, batch: Vec<Value>, r: Result<(u16, Option<f64>, String), String>, now: f64) {
        let after = match r {
            Ok((st, ..)) if (200..300).contains(&st) => {
                (self.sent, self.fails, self.status) = (self.sent + batch.len(), 0, None);
                self.next_at = now + wait(0, None);
                return;
            }
            Ok((st, after, _)) if st == 429 || st >= 500 => {
                self.status = Some(format!("SondeHub is busy ({st}); trying again"));
                after
            }
            Ok((st, _, text)) => {
                self.status = Some(format!("SondeHub refused {} frame(s) ({st}): {}", batch.len(), text.trim()));
                self.next_at = now + wait(0, None);
                return;
            }
            Err(e) => {
                self.status = Some(format!("Could not reach SondeHub: {e}"));
                None
            }
        };
        self.fails += 1;
        if self.fails < MAX_TRIES {
            for t in batch.into_iter().rev() {
                self.queue.push_front(t);
            }
            self.queue.truncate(MAX_QUEUE);
        } else {
            self.status = Some(format!("SondeHub could not be reached {} times: {} frame(s) dropped", self.fails, batch.len()));
        }
        self.next_at = now + wait(self.fails, after);
    }
}

impl App {
    fn sondehub_live(&self) -> bool {
        self.rig.device.as_ref().is_some_and(|d| !crate::app::is_stream(&d.driver))
    }

    /// A `sonde` event from the user's own radio: queued for SondeHub while the upload is on.
    pub(crate) fn sondehub_event(&mut self, kind: &str, p: &Value) {
        let pr = &self.prefs.sondehub;
        if kind != "sonde" || !pr.on || self.prefs.tx.call.trim().is_empty() || !self.sondehub_live() {
            return;
        }
        let position = pr.share_position.then(|| self.station_position()).flatten();
        let me = Me { call: self.prefs.tx.call.trim(), antenna: pr.antenna.trim(), position, dev: pr.testing };
        let received = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string();
        if let Some(t) = telemetry(p, &me, &received) {
            let q = &mut self.sondehub.queue;
            q.push_back(t);
            if q.len() > MAX_QUEUE {
                q.pop_front();
            }
        }
    }

    /// Each frame: an answer in, the next batch out when due, and the listener record every 15 min.
    pub(crate) fn sondehub_poll(&mut self) {
        let now = self.now;
        let pr = &self.prefs.sondehub;
        let call = self.prefs.tx.call.trim().to_string();
        let on = pr.on && !call.is_empty();
        let listening = on && !pr.testing && self.rig.dec.running == Some("sonde") && self.sondehub_live();
        let position = pr.share_position.then(|| self.station_position()).flatten();
        let s = &mut self.sondehub;
        if !on {
            s.queue.clear();
        }
        let done = match s.sending.as_ref().map(|(_, put)| put.check()) {
            Some(Got::Done(r)) => Some(r),
            Some(Got::Gone) => Some(Err("the upload stopped".into())),
            _ => None,
        };
        if let Some(r) = done
            && let Some((batch, _)) = s.sending.take()
        {
            s.finished(batch, r, now);
        }
        if s.sending.is_none() && now >= s.next_at && !s.queue.is_empty() {
            let batch: Vec<Value> = s.queue.drain(..).collect();
            let body = gzip(Value::from(batch.clone()).to_string().as_bytes());
            s.sending = Some((batch, crate::platform::put_json(&self.ctx, TELEMETRY_URL, body, true, agent())));
        }
        match s.listener.as_ref().map(Put::check) {
            Some(Got::Done(Ok((st, ..)))) if (200..300).contains(&st) => s.listener = None,
            Some(Got::Done(Ok((st, _, text)))) => (s.listener, s.status) = (None, Some(format!("SondeHub did not take the listener record ({st}): {}", text.trim()))),
            Some(Got::Done(Err(e))) => (s.listener, s.status) = (None, Some(format!("Could not reach SondeHub: {e}"))),
            Some(Got::Gone) => s.listener = None,
            _ => {}
        }
        if listening && s.listener.is_none() && s.listener_at.is_none_or(|t| now - t >= LISTENER_S) {
            s.listener_at = Some(now);
            let pr = &self.prefs.sondehub;
            let body = listener(&call, pr.radio.trim(), pr.antenna.trim(), position).to_string().into_bytes();
            s.listener = Some(crate::platform::put_json(&self.ctx, LISTENER_URL, body, false, agent()));
        }
    }

    /// Settings › Network: the switch, what goes with it, and how it went this session.
    pub(crate) fn sondehub_settings(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "SondeHub (radiosondes)", "Uploads the radiosondes your Radiosondes decoder hears to SondeHub (sondehub.org), the amateur radiosonde tracking network, under your callsign. Off until you tick it.") {
            return;
        }
        let pos = self.station_position();
        let p = &mut self.prefs;
        ui.label(RichText::new("Share the weather balloons you decode on SondeHub's map, under your callsign. Off until you tick it.").color(theme::TEXT_DIM));
        egui::Grid::new("sondehub_station").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Callsign");
            ui.add(egui::TextEdit::singleline(&mut p.tx.call).hint_text("N0CALL").desired_width(120.0))
                .on_hover_text("Your callsign (the same as under Transmit and Report what you hear); the uploads are filed under it");
            ui.end_row();
            ui.label("Radio");
            ui.add(egui::TextEdit::singleline(&mut p.sondehub.radio).hint_text("RTL-SDR v4").desired_width(200.0));
            ui.end_row();
            ui.label("Antenna");
            ui.add(egui::TextEdit::singleline(&mut p.sondehub.antenna).hint_text("400 MHz ground plane").desired_width(200.0));
            ui.end_row();
        });
        let ready = !p.tx.call.trim().is_empty();
        if !ready {
            p.sondehub.on = false;
        }
        ui.add_enabled(ready, egui::Checkbox::new(&mut p.sondehub.on, "Upload radiosondes to SondeHub"))
            .on_hover_text("Every 2 s, the frames decoded since: each sonde's type, serial, position, height, measurements, frequency and signal level, with your callsign and antenna. Only frames from your own radio (not the demo, a recording or someone else's shared radio) that carry the sonde's own date and time.")
            .on_disabled_hover_text("Type your callsign first");
        ui.checkbox(&mut p.sondehub.testing, "Testing: mark uploads as test data")
            .on_hover_text("On by default. SondeHub does not keep test uploads, and the listener record (your station, radio and antenna, every 15 minutes) is not sent.");
        ui.label(RichText::new("SondeHub asks that a new program be checked with them before it sends live data. That has not been done for RustSDR yet, so leave Testing on.").small().color(theme::WARN));
        ui.add_enabled(pos.is_some(), egui::Checkbox::new(&mut p.sondehub.share_position, "Share this station's position"))
            .on_hover_text("Adds your position (a GNSS fix, or the location in Settings), not rounded, to every upload and to the listener record, which puts your station on SondeHub's map. Off: no position is sent.")
            .on_disabled_hover_text("Set your location first");
        if p.sondehub.on {
            let s = &self.sondehub;
            ui.label(RichText::new(format!("This session: {} frame(s) sent, {} waiting", s.sent, s.queue.len() + s.sending.as_ref().map_or(0, |b| b.0.len()))).small().color(theme::GOOD));
            if let Some(e) = &s.status {
                ui.label(RichText::new(e).small().color(theme::BAD));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: Me = Me { call: "N0CALL", antenna: "ground plane", position: None, dev: true };
    const AT: &str = "2024-01-01T11:30:43.123456Z";

    #[test]
    fn an_rs41_frame_in_sondehub_terms() {
        let p = json!({ "model": "RS41", "serial": "V3920848", "frame": 4521, "lat": 55.7, "lon": 12.5, "alt_m": 12000.0, "speed_ms": 10.0, "climb_ms": 5.2,
            "sats": 9, "temperature_c": -50.5, "humidity_pct": 20.0, "battery_v": 2.9, "freq_mhz": 405.1, "snr_db": 18.5,
            "extra": { "date_utc": "2024-01-01", "time_utc": "11:30:42", "subtype": "RS41-SGP" } });
        let t = telemetry(&p, &ME, AT).unwrap();
        assert_eq!(t, json!({
            "software_name": "RustSDR", "software_version": env!("CARGO_PKG_VERSION"), "uploader_callsign": "N0CALL", "time_received": AT,
            "manufacturer": "Vaisala", "type": "RS41", "subtype": "RS41-SGP", "serial": "V3920848", "frame": 4521,
            "datetime": "2024-01-01T11:30:42.000000Z", "lat": 55.7, "lon": 12.5, "alt": 12000.0, "temp": -50.5, "humidity": 20.0,
            "vel_v": 5.2, "vel_h": 10.0, "sats": 9, "batt": 2.9, "frequency": 405.1, "snr": 18.5, "uploader_antenna": "ground plane", "dev": "true",
        }));
        // Live, with the position shared.
        let live = Me { position: Some((55.6, 12.4)), dev: false, ..ME };
        let t = telemetry(&p, &live, AT).unwrap();
        assert!(t.get("dev").is_none());
        assert_eq!(t["uploader_position"], json!([55.6, 12.4, 0.0]));
    }

    #[test]
    fn a_dfm_frame_numbered_by_its_time() {
        let p = json!({ "model": "DFM-09", "serial": "621347", "frame": 99, "lat": 55.1, "lon": 12.2, "alt_m": 900.0, "temperature_c": 4.0,
            "extra": { "date_utc": "2016-12-10", "time_utc": "11:30:42" } });
        let t = telemetry(&p, &ME, AT).unwrap();
        assert_eq!((&t["manufacturer"], &t["type"], &t["subtype"], &t["serial"]), (&json!("Graw"), &json!("DFM"), &json!("DFM09"), &json!("621347")));
        assert_eq!(t["frame"], 1_481_369_442);
        assert_eq!(t["datetime"], "2016-12-10T11:30:42.000000Z");
        assert!(t.get("humidity").is_none() && t.get("uploader_position").is_none());
        // The iMet's made-up ID loses its prefix.
        let imet = json!({ "model": "iMet-4", "serial": "IMET-BAF239C0", "frame": 7, "lat": 1.0, "lon": 2.0, "alt_m": 3.0, "extra": { "date_utc": "2024-01-01", "time_utc": "00:00:00" } });
        assert_eq!((&telemetry(&imet, &ME, AT).unwrap()["serial"], &telemetry(&imet, &ME, AT).unwrap()["manufacturer"]), (&json!("BAF239C0"), &json!("Intermet Systems")));
    }

    #[test]
    fn never_a_frame_without_the_sondes_own_time() {
        let p = json!({ "model": "M10", "serial": "903-2-12034", "frame": 1, "lat": 55.0, "lon": 12.0, "alt_m": 500.0, "extra": { "date_utc": "2016-12-10", "time_utc": "11:31:00" } });
        assert!(telemetry(&p, &ME, AT).is_some());
        let mut estimated = p.clone();
        estimated["extra"]["time_estimated"] = json!(true);
        assert!(telemetry(&estimated, &ME, AT).is_none());
        let mut no_date = p.clone();
        no_date["extra"] = json!({ "time_utc": "11:31:00" });
        assert!(telemetry(&no_date, &ME, AT).is_none());
        // Nor without a position, for a type SondeHub has none for, or Horus.
        let mut no_fix = p.clone();
        no_fix["lat"] = Value::Null;
        assert!(telemetry(&no_fix, &ME, AT).is_none());
        for model in ["RS92", "Horus v2", "SRS-C50"] {
            let mut other = p.clone();
            other["model"] = json!(model);
            assert!(telemetry(&other, &ME, AT).is_none(), "{model}");
        }
    }

    #[test]
    fn batches_and_backoff() {
        assert_eq!(wait(0, Some(60.0)), 2.0);
        assert_eq!([1, 2, 3, 4, 8, 40].map(|n| wait(n, None)), [4.0, 8.0, 16.0, 32.0, 300.0, 300.0]);
        assert_eq!((wait(1, Some(120.0)), wait(1, Some(0.0)), wait(1, Some(1e6))), (120.0, 2.0, 3600.0));
        // Busy: requeued in order before what came since, and the wait doubles; refused: dropped.
        let mut s = Sondehub::default();
        s.queue.push_back(json!(3));
        s.finished(vec![json!(1), json!(2)], Ok((503, None, String::new())), 10.0);
        assert_eq!((s.queue.iter().cloned().collect::<Vec<_>>(), s.next_at), (vec![json!(1), json!(2), json!(3)], 14.0));
        s.finished(vec![json!(1)], Ok((429, Some(30.0), String::new())), 20.0);
        assert_eq!(s.next_at, 50.0);
        s.queue.clear();
        s.finished(vec![json!(1)], Ok((400, None, "bad serial".into())), 60.0);
        assert!(s.queue.is_empty() && s.status.as_deref().is_some_and(|e| e.contains("bad serial")));
        s.finished(vec![json!(1)], Ok((200, None, String::new())), 70.0);
        assert_eq!((s.fails, s.sent, s.next_at, s.status.is_none()), (0, 1, 72.0, true));
        // Five failures in a row: the batch is dropped.
        for k in 0..5 {
            s.queue.clear();
            s.finished(vec![json!(k)], Err("offline".into()), 100.0);
        }
        assert!(s.queue.is_empty() && s.status.as_deref().is_some_and(|e| e.contains("dropped")));
    }

    #[test]
    fn gzip_round_trip() {
        use std::io::Read;
        let body = Value::from(vec![json!({ "serial": "V3920848" }); 50]).to_string();
        let gz = gzip(body.as_bytes());
        assert!(gz.len() < body.len() / 4);
        let mut back = String::new();
        flate2::read::GzDecoder::new(&gz[..]).read_to_string(&mut back).unwrap();
        assert_eq!(back, body);
    }
}
