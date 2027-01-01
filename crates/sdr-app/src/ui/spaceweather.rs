//! Space weather window: what the Sun and the Earth's magnetic field are doing to HF propagation
//! now. NOAA SWPC's public products (planetary K index and its forecast, NOAA R/S/G scales, GOES
//! X-ray flux, alerts, F10.7, solar wind, D-RAP absorption, the OVATION aurora), fetched only while
//! the window is open and at most every 15 minutes. The station's position stays here: the products
//! are global and read locally.
// shortcut: no MUF or E-skip maps; SWPC publishes no JSON feed for them. Add one if a documented public feed turns up.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use serde_json::Value;
use crate::platform::{Download, Got, download};
use web_time::{Duration, Instant};

const BASE: &str = "https://services.swpc.noaa.gov/";
const MAX_AGE: Duration = Duration::from_secs(15 * 60);

/// What the window shows, parsed from the four feeds.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Report {
    /// Latest planetary K index: (UTC time, Kp).
    kp: Option<(String, f64)>,
    /// Today's NOAA scales: (letter, level 0–5, text).
    scales: Vec<(char, String, String)>,
    /// Chance of an R1–R2 and R3+ radio blackout today, %.
    blackout_chance: Option<(String, String)>,
    /// Latest long-wave X-ray flux: (UTC time, flare class like "C2.4").
    xray: Option<(String, String)>,
    /// Newest alerts first: (issued, headline).
    alerts: Vec<(String, String)>,
    /// 10.7 cm solar flux, sfu.
    f107: Option<f64>,
    /// Solar wind at L1: (Bz GSM, Bt) in nT, and the speed in km/s.
    bz_bt: Option<(f64, f64)>,
    wind_speed: Option<f64>,
    /// The forecast's highest Kp each coming day: (date, Kp).
    kp_forecast: Vec<(String, f64)>,
    /// D-RAP's highest frequency affected by absorption, MHz, and whether it is at the station (else anywhere).
    haf: Option<(f64, bool)>,
    /// Aurora probability at the station, %, and the oval's equatorward edge latitude at its longitude.
    aurora: Option<(f64, Option<f64>)>,
}

#[derive(Default)]
pub(crate) struct SpaceWeather {
    pub(crate) show: bool,
    report: Option<(Instant, Result<Report, String>)>,
    /// The four feeds on their way (see `FEEDS`), and those that have arrived.
    pending: Vec<(Download, Option<String>)>,
    /// The tropo forecast, fetched only when asked: when, and the hours (UTC).
    tropo: Option<(Instant, Result<Vec<sdr_tropo::HourForecast>, String>)>,
    tropo_pending: Option<Download>,
}

/// The tropo forecast is asked for at most this often.
const TROPO_EVERY: Duration = Duration::from_secs(3 * 3600);

/// The planetary K index, the NOAA scales, the GOES X-ray flux, the alerts, F10.7, the solar wind
/// field and speed, the Kp forecast, D-RAP and the OVATION aurora, in the order `report` reads them.
const FEEDS: [&str; 10] = [
    "products/noaa-planetary-k-index.json",
    "products/noaa-scales.json",
    "json/goes/primary/xrays-6-hour.json",
    "products/alerts.json",
    "products/summary/10cm-flux.json",
    "products/summary/solar-wind-mag-field.json",
    "products/summary/solar-wind-speed.json",
    "products/noaa-planetary-k-index-forecast.json",
    "text/drap_global_frequencies.txt",
    "json/ovation_aurora_latest.json",
];

/// The aurora probability, %, taken as the oval's edge.
const OVAL_EDGE: f64 = 10.0;

/// "A5.0", "C2.4", "X1.2": the GOES class of a 0.1–0.8 nm flux in W/m².
fn flare_class(flux: f64) -> String {
    let (c, base) = match flux {
        f if f >= 1e-4 => ('X', 1e-4),
        f if f >= 1e-5 => ('M', 1e-5),
        f if f >= 1e-6 => ('C', 1e-6),
        f if f >= 1e-7 => ('B', 1e-7),
        _ => ('A', 1e-8),
    };
    format!("{c}{:.1}", flux / base)
}

fn parse(kp: &str, scales: &str, xray: &str, alerts: &str) -> Report {
    let json = |s: &str| serde_json::from_str::<Value>(s).unwrap_or_default();
    let (kp, scales, xray, alerts) = (json(kp), json(scales), json(xray), json(alerts));
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let today = &scales["0"];
    Report {
        kp: kp
            .as_array()
            .and_then(|a| a.last())
            .and_then(|k| Some((text(&k["time_tag"]), k["Kp"].as_f64()?))),
        scales: ['R', 'S', 'G']
            .into_iter()
            .map(|c| {
                let s = &today[c.to_string()];
                (c, text(&s["Scale"]), text(&s["Text"]))
            })
            .filter(|s| !s.1.is_empty())
            .collect(),
        blackout_chance: Some(&scales["1"]["R"])
            .filter(|r| r["MinorProb"].is_string())
            .map(|r| (text(&r["MinorProb"]), text(&r["MajorProb"]))),
        xray: xray.as_array().and_then(|a| {
            let x = a.iter().rev().find(|x| x["energy"] == "0.1-0.8nm")?;
            Some((text(&x["time_tag"]), flare_class(x["flux"].as_f64()?)))
        }),
        alerts: alerts
            .as_array()
            .into_iter()
            .flatten()
            .take(6)
            .map(|a| {
                let msg = text(&a["message"]);
                let head = msg
                    .lines()
                    .map(str::trim)
                    .find(|l| {
                        [
                            "ALERT",
                            "WARNING",
                            "WATCH",
                            "SUMMARY",
                            "CONTINUED",
                            "EXTENDED",
                            "CANCEL",
                        ]
                        .iter()
                        .any(|k| l.starts_with(k))
                    })
                    .map_or_else(|| text(&a["product_id"]), str::to_string);
                (text(&a["issue_datetime"]).chars().take(16).collect(), head)
            })
            .collect(),
        ..Report::default()
    }
}

/// All of `FEEDS` read; `at` is the station's position, if known.
fn report(t: &[String], at: Option<(f64, f64)>) -> Report {
    Report {
        f107: summary(&t[4], "flux"),
        bz_bt: summary(&t[5], "bz_gsm").zip(summary(&t[5], "bt")),
        wind_speed: summary(&t[6], "proton_speed"),
        kp_forecast: kp_forecast(&t[7]),
        haf: drap_haf(&t[8], at).map(|f| (f, at.is_some())),
        aurora: at.and_then(|p| aurora(&t[9], p)),
        ..parse(&t[0], &t[1], &t[2], &t[3])
    }
}

/// A value from a one-entry SWPC summary like `[{"flux":92,"time_tag":"…"}]`.
fn summary(s: &str, key: &str) -> Option<f64> {
    serde_json::from_str::<Value>(s).ok()?[0][key].as_f64()
}

/// The highest predicted Kp of each day in the 3-day forecast.
fn kp_forecast(s: &str) -> Vec<(String, f64)> {
    let v: Value = serde_json::from_str(s).unwrap_or_default();
    let mut days: Vec<(String, f64)> = Vec::new();
    for e in v.as_array().into_iter().flatten().filter(|e| e["observed"] == "predicted") {
        let (Some(day), Some(kp)) = (e["time_tag"].as_str().and_then(|t| t.get(..10)), e["kp"].as_f64()) else { continue };
        match days.last_mut() {
            Some(d) if d.0 == day => d.1 = d.1.max(kp),
            _ => days.push((day.to_string(), kp)),
        }
    }
    days
}

/// D-RAP's highest frequency affected by 1 dB of absorption (MHz) in the grid cell nearest `at`,
/// else the highest anywhere. The text grid: a longitude header, then `lat | value…` rows.
fn drap_haf(s: &str, at: Option<(f64, f64)>) -> Option<f64> {
    let mut lines = s.lines().filter(|l| !l.starts_with('#') && !l.starts_with("--") && !l.trim().is_empty());
    let lons: Vec<f64> = lines.next()?.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    let rows: Vec<(f64, Vec<f64>)> = lines
        .filter_map(|l| {
            let (lat, vals) = l.split_once('|')?;
            Some((lat.trim().parse().ok()?, vals.split_whitespace().filter_map(|x| x.parse().ok()).collect()))
        })
        .collect();
    let Some((la, lo)) = at else {
        return rows.iter().flat_map(|r| r.1.iter().copied()).reduce(f64::max);
    };
    let gap = |a: f64| (a - lo).rem_euclid(360.0).min((lo - a).rem_euclid(360.0));
    let row = rows.iter().min_by(|a, b| (a.0 - la).abs().total_cmp(&(b.0 - la).abs()))?;
    let col = (0..lons.len()).min_by(|&a, &b| gap(lons[a]).total_cmp(&gap(lons[b])))?;
    row.1.get(col).copied()
}

/// OVATION's `[lon 0–359, lat, %]` points.
#[derive(serde::Deserialize)]
struct Ovation {
    coordinates: Vec<[f64; 3]>,
}

/// The aurora probability (%) at the grid point nearest `at`, and the first latitude going poleward
/// from the equator along its longitude, in its hemisphere, where the probability reaches `OVAL_EDGE`.
fn aurora(s: &str, (la, lo): (f64, f64)) -> Option<(f64, Option<f64>)> {
    let o: Ovation = serde_json::from_str(s).ok()?;
    let lon = lo.round().rem_euclid(360.0);
    let mut col: Vec<[f64; 3]> = o.coordinates.into_iter().filter(|c| c[0] == lon && c[1] * la.signum() >= 0.0).collect();
    col.sort_by(|a, b| a[1].abs().total_cmp(&b[1].abs()));
    let here = col.iter().find(|c| c[1] == la.round())?[2];
    Some((here, col.iter().find(|c| c[2] >= OVAL_EDGE).map(|c| c[1])))
}

impl App {
    pub(crate) fn space_weather_window(&mut self, ctx: &egui::Context) {
        let at = self.station_position();
        let sw = &mut self.space_weather;
        let mut failed = None;
        for (p, got) in sw.pending.iter_mut().filter(|(_, g)| g.is_none()) {
            match p.check() {
                Got::Waiting => {}
                Got::Done(Ok(b)) => *got = Some(String::from_utf8_lossy(&b).into_owned()),
                Got::Done(Err(e)) => failed = Some(format!("space weather: {e}")),
                Got::Gone => failed = Some("space weather: the download stopped".into()),
            }
        }
        if let Some(e) = failed {
            (sw.report, sw.pending) = (Some((Instant::now(), Err(e))), Vec::new());
        } else if !sw.pending.is_empty() && sw.pending.iter().all(|(_, g)| g.is_some()) {
            let t: Vec<String> = std::mem::take(&mut sw.pending).into_iter().filter_map(|(_, g)| g).collect();
            sw.report = Some((Instant::now(), Ok(report(&t, at))));
        }
        if !sw.show {
            return;
        }
        let stale = sw.report.as_ref().is_none_or(|r| r.0.elapsed() > MAX_AGE);
        if stale && sw.pending.is_empty() {
            sw.pending = FEEDS.iter().map(|f| (download(ctx, &format!("{BASE}{f}")), None)).collect();
        }
        let mut open = true;
        self.managed_window(
            ctx,
            "space-weather",
            "☀  Space weather",
            &mut open,
            [560.0, 560.0],
            |app, ui| app.space_weather_body(ui),
        );
        self.space_weather.show = open;
    }

    fn space_weather_body(&mut self, ui: &mut egui::Ui) {
        theme::page(
            ui,
            "Space weather",
            "How the Sun is treating shortwave right now.",
            "Radio blackouts (R) fade HF on the day side; geomagnetic storms (G, high Kp) disturb HF most near the poles and can bring aurora and VHF openings.",
        );
        let sw = &self.space_weather;
        let Some((when, r)) = &sw.report else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Asking NOAA…");
            });
            return;
        };
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                ui.colored_label(theme::BAD, e);
                if ui.button("Retry").on_hover_text("Ask NOAA again").clicked() {
                    self.space_weather.report = None;
                }
                return;
            }
        };
        egui::Grid::new("sw")
            .num_columns(2)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                let mut row = |k: &str, v: String| {
                    ui.label(RichText::new(k).color(theme::TEXT_DIM));
                    ui.label(RichText::new(v).strong());
                    ui.end_row();
                };
                if let Some((t, kp)) = &r.kp {
                    let what = match *kp {
                        k if k >= 5.0 => "storm",
                        k if k >= 4.0 => "unsettled to active",
                        _ => "quiet",
                    };
                    row("Planetary K index", format!("{kp:.2} ({what}) at {t} UTC"));
                }
                for (c, level, text) in &r.scales {
                    let name = match c {
                        'R' => "Radio blackouts (R)",
                        'S' => "Solar radiation storms (S)",
                        _ => "Geomagnetic storms (G)",
                    };
                    row(name, format!("{c}{level} {text}"));
                }
                if let Some((minor, major)) = &r.blackout_chance {
                    row(
                        "Blackout chance tomorrow",
                        format!("R1–R2 {minor} %, R3+ {major} %"),
                    );
                }
                if let Some((t, class)) = &r.xray {
                    row("X-ray flux (GOES)", format!("{class} at {t}"));
                }
                if let Some(f) = r.f107 {
                    row("Solar flux (F10.7)", format!("{f:.0} sfu"));
                }
                if r.wind_speed.is_some() || r.bz_bt.is_some() {
                    let speed = r.wind_speed.map(|v| format!("{v:.0} km/s  ")).unwrap_or_default();
                    let field = r.bz_bt.map(|(bz, bt)| format!("Bz {bz:+.0} nT{} (Bt {bt:.0} nT)", if bz < 0.0 { " southward" } else { "" })).unwrap_or_default();
                    row("Solar wind", format!("{speed}{field}"));
                }
                if !r.kp_forecast.is_empty() {
                    let days: Vec<String> = r.kp_forecast.iter().map(|(d, kp)| format!("{} {kp:.1}", d.get(5..).unwrap_or(d))).collect();
                    row("Kp forecast (highest)", days.join("  ·  "));
                }
                if let Some((f, here)) = r.haf {
                    let place = if here { "here" } else { "anywhere" };
                    row("HF absorption (D-RAP)", if f > 0.0 { format!("up to {f:.1} MHz {place}") } else { format!("none {place}") });
                }
                match r.aurora {
                    Some((p, edge)) => {
                        let edge = edge.map_or_else(|| format!("nowhere {OVAL_EDGE:.0} % at your longitude"), |l| format!("oval edge ({OVAL_EDGE:.0} %) at {:.0}°{} at your longitude", l.abs(), if l < 0.0 { 'S' } else { 'N' }));
                        row("Aurora here", format!("{p:.0} %, {edge}"));
                    }
                    None if r.haf.is_some_and(|h| !h.1) => row("Aurora here", "set your location in Settings".into()),
                    None => {}
                }
            });
        if theme::fold(ui, "Alerts and warnings", "NOAA's latest alerts, watches and warnings") {
            if r.alerts.is_empty() {
                ui.label("None.");
            }
            for (t, head) in &r.alerts {
                ui.label(format!("{t}  {head}"));
            }
        }
        ui.add_space(6.0);
        let mins = when.elapsed().as_secs() / 60;
        let when = format!("Fetched {mins} min ago; refreshed every 15 minutes while this window is open. Data: NOAA Space Weather Prediction Center");
        self.tropo_body(ui);
        ui.label(RichText::new(when).small().color(theme::TEXT_DIM));
    }

    /// VHF/UHF tropo: the per-hour ducting verdict for the grid square, fetched only on the button.
    fn tropo_body(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "Tropo forecast (VHF/UHF)", "Whether the lowest 2 km of air bend VHF/UHF signals past the horizon, from Open-Meteo's pressure levels") {
            return;
        }
        let Some((lat, lon)) = self.station_position() else {
            ui.label("Set your location in Settings first.");
            return;
        };
        let square = super::location::maidenhead(lat, lon)[..4].to_string();
        let sw = &mut self.space_weather;
        if let Some(p) = &sw.tropo_pending {
            let got = match p.check() {
                Got::Waiting => None,
                Got::Done(Ok(b)) => Some(sdr_tropo::parse_forecast(&String::from_utf8_lossy(&b))),
                Got::Done(Err(e)) => Some(Err(e.to_string())),
                Got::Gone => Some(Err("the download stopped".into())),
            };
            if let Some(r) = got {
                (sw.tropo, sw.tropo_pending) = (Some((Instant::now(), r)), None);
            }
        }
        let fresh = sw.tropo.as_ref().is_some_and(|t| t.0.elapsed() < TROPO_EVERY && t.1.is_ok());
        ui.horizontal(|ui| {
            if sw.tropo_pending.is_some() {
                ui.spinner();
                ui.label("Asking Open-Meteo…");
            } else if ui
                .add_enabled(!fresh, egui::Button::new(format!("Fetch for {square}")))
                .on_hover_text("Sends only the centre of your grid square to Open-Meteo")
                .on_disabled_hover_text("Fetched less than 3 hours ago")
                .clicked()
            {
                let (la, lo) = super::location::maidenhead_parse(&square).unwrap_or((lat, lon));
                sw.tropo_pending = Some(download(ui.ctx(), &sdr_tropo::url(la, lo, 2)));
            }
        });
        match sw.tropo.as_ref().map(|t| &t.1) {
            None => {}
            Some(Err(e)) => {
                ui.colored_label(theme::BAD, format!("tropo forecast: {e}"));
            }
            Some(Ok(hours)) => {
                let now = chrono::DateTime::from_timestamp(super::decoders::unix_now() as i64, 0).unwrap_or_default();
                let hour = now.format("%Y-%m-%dT%H:00").to_string();
                egui::Grid::new("tropo").num_columns(3).spacing([16.0, 2.0]).show(ui, |ui| {
                    for h in hours.iter().filter(|h| h.time >= hour).take(24) {
                        ui.label(RichText::new(format!("{} UTC", h.time.get(5..).unwrap_or(&h.time).replace('T', " "))).color(theme::TEXT_DIM));
                        let colour = match h.ducting {
                            sdr_tropo::Ducting::No => theme::TEXT,
                            sdr_tropo::Ducting::Possible => theme::WARN,
                            sdr_tropo::Ducting::Likely => theme::GOOD,
                        };
                        ui.colored_label(colour, h.ducting.label());
                        ui.label(h.layer.map_or_else(String::new, |l| format!("{:.0} N/km at {:.0} m", l.gradient, l.base_m)));
                        ui.end_row();
                    }
                });
                ui.label(RichText::new(format!("Normal is about −40 N/km, −79 bends strongly, −157 ducts. {}", sdr_tropo::CREDIT)).small().color(theme::TEXT_DIM));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_feeds() {
        let r = parse(
            r#"[{"time_tag":"2026-12-06T00:00:00","Kp":3.00},{"time_tag":"2026-12-06T03:00:00","Kp":5.33}]"#,
            r#"{"0":{"R":{"Scale":"1","Text":"minor"},"S":{"Scale":"0","Text":"none"},"G":{"Scale":"2","Text":"moderate"}},
                "1":{"R":{"Scale":null,"Text":null,"MinorProb":"15","MajorProb":"1"}}}"#,
            r#"[{"time_tag":"t1","flux":5.17e-7,"energy":"0.1-0.8nm"},{"time_tag":"t2","flux":1e-9,"energy":"0.05-0.4nm"}]"#,
            r#"[{"product_id":"K04A","issue_datetime":"2026-12-12 05:23:33.830","message":"Space Weather Message Code: ALTK04\r\nALERT: Geomagnetic K-index of 4\r\n"}]"#,
        );
        assert_eq!(r.kp, Some(("2026-12-06T03:00:00".into(), 5.33)));
        assert_eq!(r.scales[0], ('R', "1".into(), "minor".into()));
        assert_eq!(r.scales.len(), 3);
        assert_eq!(r.blackout_chance, Some(("15".into(), "1".into())));
        assert_eq!(r.xray, Some(("t1".into(), "B5.2".into())));
        assert_eq!(
            r.alerts,
            [(
                "2026-12-12 05:23".into(),
                "ALERT: Geomagnetic K-index of 4".into()
            )]
        );
        assert_eq!(parse("", "x", "[]", "{}"), Report::default());
    }

    #[test]
    fn parses_the_new_products() {
        assert_eq!(summary(r#"[{"flux":92,"time_tag":"2026-12-26T20:00:00"}]"#, "flux"), Some(92.0));
        assert_eq!(summary(r#"[{"bt": 5, "bz_gsm": -3, "time_tag": "2026-12-26T22:44:00Z"}]"#, "bz_gsm"), Some(-3.0));
        assert_eq!(summary("[]", "flux"), None);
        let kp = r#"[{"time_tag":"2026-12-26T21:00:00","kp":3.00,"observed":"observed","noaa_scale":null},
            {"time_tag":"2026-12-27T00:00:00","kp":1.67,"observed":"predicted","noaa_scale":null},
            {"time_tag":"2026-12-27T03:00:00","kp":5.00,"observed":"predicted","noaa_scale":"G1"},
            {"time_tag":"2026-12-28T00:00:00","kp":2.33,"observed":"predicted","noaa_scale":null}]"#;
        assert_eq!(kp_forecast(kp), [("2026-12-27".into(), 5.0), ("2026-12-28".into(), 2.33)]);
        let drap = "# DRAP Tabular Values\n# Frequency (MHz) as a function of Latitude and Longitude\n#\n      -178 -174    2    6\n---------------------\n 89 |  0.0  0.0  0.0  0.0\n  1 |  0.0  0.0  4.5  9.0\n -1 |  0.0  0.0  4.0 12.5\n";
        assert_eq!(drap_haf(drap, None), Some(12.5));
        assert_eq!(drap_haf(drap, Some((0.4, 5.0))), Some(9.0));
        assert_eq!(drap_haf(drap, Some((-0.4, 179.0))), Some(0.0));
        assert_eq!(drap_haf("", None), None);
        let ov = r#"{"Observation Time": "2026-12-26T22:42:00Z", "Data Format": "[Longitude, Latitude, Aurora]", "coordinates":
            [[12, -60, 30], [12, 0, 0], [12, 55, 2], [12, 56, 4], [12, 57, 11], [12, 58, 40], [12, 89, 0], [13, 56, 99]], "type": "MultiPoint"}"#;
        assert_eq!(aurora(ov, (55.8, 12.4)), Some((4.0, Some(57.0))));
        assert_eq!(aurora(ov, (-60.0, 12.0)), Some((30.0, Some(-60.0))));
        assert_eq!(aurora(ov, (10.0, 12.0)), None);
    }

    #[test]
    fn flare_classes() {
        assert_eq!(flare_class(2.4e-6), "C2.4");
        assert_eq!(flare_class(1.2e-4), "X1.2");
        assert_eq!(flare_class(3e-8), "A3.0");
    }

    /// Reads the live NOAA feeds. Needs the internet.
    #[test]
    #[ignore]
    fn live_feeds() {
        let t: Vec<String> = FEEDS.iter().map(|f| String::from_utf8(crate::platform::get_with(&format!("{BASE}{f}"), &[]).unwrap()).unwrap()).collect();
        let r = report(&t, Some((51.5, -0.1)));
        assert!(r.kp.is_some() && r.scales.len() == 3 && r.xray.is_some(), "{r:?}");
        assert!(r.f107.is_some() && r.bz_bt.is_some() && r.wind_speed.is_some() && !r.kp_forecast.is_empty(), "{r:?}");
        assert!(r.haf.is_some() && r.aurora.is_some(), "{r:?}");
    }
}
