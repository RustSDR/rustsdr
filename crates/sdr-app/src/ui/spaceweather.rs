//! Space weather window: what the Sun and the Earth's magnetic field are doing to HF propagation
//! now. NOAA SWPC's public JSON (planetary K index, NOAA R/S/G scales, GOES X-ray flux, alerts),
//! fetched only while the window is open and at most every 15 minutes.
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
}

#[derive(Default)]
pub(crate) struct SpaceWeather {
    pub(crate) show: bool,
    report: Option<(Instant, Result<Report, String>)>,
    /// The four feeds on their way (see `FEEDS`), and those that have arrived.
    pending: Vec<(Download, Option<String>)>,
}

/// The planetary K index, the NOAA scales, the GOES X-ray flux and the alerts.
const FEEDS: [&str; 4] = ["products/noaa-planetary-k-index.json", "products/noaa-scales.json", "json/goes/primary/xrays-6-hour.json", "products/alerts.json"];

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
    }
}

impl App {
    pub(crate) fn space_weather_window(&mut self, ctx: &egui::Context) {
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
            sw.report = Some((Instant::now(), Ok(parse(&t[0], &t[1], &t[2], &t[3]))));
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
            [560.0, 460.0],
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
        ui.label(RichText::new(format!("Fetched {mins} min ago; refreshed every 15 minutes while this window is open. Data: NOAA Space Weather Prediction Center")).small().color(theme::TEXT_DIM));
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
    fn flare_classes() {
        assert_eq!(flare_class(2.4e-6), "C2.4");
        assert_eq!(flare_class(1.2e-4), "X1.2");
        assert_eq!(flare_class(3e-8), "A3.0");
    }

    /// Reads the live NOAA feeds. Needs the internet.
    #[test]
    #[ignore]
    fn live_feeds() {
        let t: Vec<String> = FEEDS.iter().map(|f| String::from_utf8(crate::platform::get(&format!("{BASE}{f}")).unwrap()).unwrap()).collect();
        let r = parse(&t[0], &t[1], &t[2], &t[3]);
        assert!(r.kp.is_some() && r.scales.len() == 3 && r.xray.is_some(), "{r:?}");
    }
}
