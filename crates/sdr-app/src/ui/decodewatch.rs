//! Watch list on decodes: the user's own rules over whatever the decoders hear. A rule is a
//! callsign glob (`W1*`), a distance (DX beyond N km), a frequency, or a named event (a decoder,
//! optionally with text its line must contain). When a decode matches a rule, one notice and one
//! MQTT message go out, and — if the user opted in — a push to the phone through ntfy or Telegram.
//! A pager rule (POCSAG/FLEX capcodes and/or message text) instead goes where its own route says:
//! notice, speech, its own MQTT topic, the push.
//! Each rule reports at most once per quiet-time window, so a chatty station is not a flood.
//!
//! Distinct from the activity monitor's watch list (`ui::watch`), which watches frequency ranges
//! on the sweep; this one watches decoded content.
//!
//! The match-and-debounce decision is the pure [`fired`] function (decode fields + rules + the last
//! time each rule reported → which rules fire now); the surrounding state only holds those times and
//! the draft of the add-rule row.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText, TextEdit};
use std::collections::HashMap;

/// How far either side of a watched frequency still counts as a hit (half a narrow channel).
// shortcut: one fixed tolerance for every band; make it per-rule if a user needs tighter or wider.
const FREQ_TOL_HZ: f64 = 2_500.0;

/// The ntfy/Telegram bot tokens live with the other secrets (encrypted, never exported).
const NTFY_TOKEN: &str = "watch:ntfy_token";
const TELEGRAM_TOKEN: &str = "watch:telegram_token";

/// One watch rule the user added.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Rule {
    /// A callsign glob, `*` matching any run; case-insensitive (`W1*`).
    Call(String),
    /// A station farther than this many km (needs the user's location and the decode's grid or position).
    Dx(f64),
    /// Heard within [`FREQ_TOL_HZ`] of this frequency, Hz.
    Freq(f64),
    /// A decoder (its card id), and optional text the decoded line must contain.
    Event { kind: String, text: String },
    /// A pager message: capcodes ("1234, 2000-2099", empty for any) and/or text it contains
    /// (`*` for any run), sent where `route` says.
    Pager { capcodes: String, text: String, route: Route },
}

/// Where a pager rule's matches go.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Route {
    pub(crate) notice: bool,
    pub(crate) speak: bool,
    /// A JSON message on this MQTT topic; empty for none.
    pub(crate) topic: String,
    pub(crate) push: bool,
}

impl Default for Route {
    fn default() -> Self {
        Self { notice: true, speak: false, topic: String::new(), push: false }
    }
}

impl Route {
    fn any(&self) -> bool {
        self.notice || self.speak || self.push || !self.topic.trim().is_empty()
    }

    fn summary(&self) -> String {
        let topic = format!("MQTT {}", self.topic.trim());
        [(self.notice, "notice"), (self.speak, "speech"), (!self.topic.trim().is_empty(), topic.as_str()), (self.push, "push")]
            .into_iter()
            .filter_map(|(on, s)| on.then_some(s))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// "1234, 2000-2099" → inclusive capcode ranges; `None` if a part is neither a number nor a range.
fn capcode_ranges(spec: &str) -> Option<Vec<(u64, u64)>> {
    spec.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let (a, b) = s.split_once('-').unwrap_or((s, s));
            Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
        })
        .collect()
}

impl Rule {
    fn matches(&self, d: &Decode) -> bool {
        match self {
            Rule::Call(g) => d.call.is_some_and(|c| glob_match(g.as_bytes(), c.as_bytes())),
            Rule::Dx(km) => d.dist_km.is_some_and(|v| v >= *km),
            Rule::Freq(hz) => d.freq_hz.is_some_and(|v| (v - hz).abs() <= FREQ_TOL_HZ),
            Rule::Event { kind, text } => {
                d.kind.eq_ignore_ascii_case(kind)
                    && (text.is_empty() || d.text.to_ascii_lowercase().contains(&text.to_ascii_lowercase()))
            }
            Rule::Pager { capcodes, text, .. } => {
                d.address.is_some_and(|a| capcode_ranges(capcodes).is_some_and(|r| r.is_empty() || r.iter().any(|&(lo, hi)| (lo..=hi).contains(&a))))
                    && (text.is_empty() || glob_match(format!("*{text}*").as_bytes(), d.text.as_bytes()))
            }
        }
    }

    /// How the rule reads in a notice, and the key its debounce is tracked under.
    pub(crate) fn label(&self) -> String {
        match self {
            Rule::Call(g) => format!("Callsign {g}"),
            Rule::Dx(km) => format!("DX beyond {km:.0} km"),
            Rule::Freq(hz) => format!("Frequency {}", crate::app::fmt_hz(*hz)),
            Rule::Event { kind, text } if text.is_empty() => format!("Event {kind}"),
            Rule::Event { kind, text } => format!("Event {kind} \u{201c}{text}\u{201d}"),
            Rule::Pager { capcodes, text, .. } if text.is_empty() => format!("Pager {capcodes}"),
            Rule::Pager { capcodes, text, .. } if capcodes.is_empty() => format!("Pager \u{201c}{text}\u{201d}"),
            Rule::Pager { capcodes, text, .. } => format!("Pager {capcodes} \u{201c}{text}\u{201d}"),
        }
    }
}

/// A decode reduced to the fields a rule can match.
pub(crate) struct Decode<'a> {
    /// The running decoder's id (so an Event rule matches every event of that decoder).
    pub kind: &'a str,
    /// A callsign the decode carries, if any.
    pub call: Option<&'a str>,
    /// Distance from the user, km, when the decode's grid or position and the user's location are known.
    pub dist_km: Option<f64>,
    /// Where it was heard, Hz.
    pub freq_hz: Option<f64>,
    /// The decoded line, for an Event rule's text match.
    pub text: &'a str,
    /// A pager message's capcode; `None` for any other decode.
    pub address: Option<u64>,
}

/// `*` wildcard match (no `?`), case-insensitive; classic backtracking so it needs no allocation.
fn glob_match(pat: &[u8], s: &[u8]) -> bool {
    let (mut p, mut i) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while i < s.len() {
        if p < pat.len() && pat[p] != b'*' && pat[p].eq_ignore_ascii_case(&s[i]) {
            p += 1;
            i += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star = Some(p);
            mark = i;
            p += 1;
        } else if let Some(sp) = star {
            p = sp + 1;
            mark += 1;
            i = mark;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == b'*' {
        p += 1;
    }
    p == pat.len()
}

/// The rules that fire for a decode: a rule whose fields match, and that has not already reported
/// within `quiet` seconds (`last` holds each rule's last report time, keyed by [`Rule::label`]).
pub(crate) fn fired(rules: &[Rule], last: &HashMap<String, f64>, d: &Decode, now: f64, quiet: f64) -> Vec<usize> {
    rules
        .iter()
        .enumerate()
        .filter(|(_, r)| r.matches(d) && last.get(&r.label()).is_none_or(|&t| now - t >= quiet))
        .map(|(i, _)| i)
        .collect()
}

/// How often a push notification is addressed.
#[derive(Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub(crate) enum Push {
    #[default]
    Off,
    Ntfy,
    Telegram,
}

/// Saved with the settings.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct DecodeWatchPrefs {
    pub(crate) rules: Vec<Rule>,
    /// Minutes before the same rule may report again.
    pub(crate) quiet_min: f64,
    pub(crate) push: Push,
    /// ntfy topic URL, e.g. `https://ntfy.sh/my-topic`.
    pub(crate) ntfy_url: String,
    /// Telegram chat id the bot sends to.
    pub(crate) telegram_chat: String,
}

impl Default for DecodeWatchPrefs {
    fn default() -> Self {
        Self { rules: Vec::new(), quiet_min: 15.0, push: Push::Off, ntfy_url: String::new(), telegram_chat: String::new() }
    }
}

/// Session state: when each rule last reported, and the draft of the add-rule row.
#[derive(Default)]
pub(crate) struct DecodeWatch {
    last: HashMap<String, f64>,
    /// Draft rule type: 0 call, 1 DX, 2 frequency, 3 event, 4 pager.
    sel: u8,
    /// Draft primary value and (for an event or pager) the text.
    a: String,
    b: String,
    route: Route,
}

const KIND_NAMES: [&str; 5] = ["Callsign", "DX distance", "Frequency", "Event", "Pager"];

/// Builds a rule from the add-row draft, or `None` if the value does not parse.
fn draft_rule(sel: u8, a: &str, b: &str, route: &Route) -> Option<Rule> {
    match sel {
        4 if !(a.is_empty() && b.is_empty()) && capcode_ranges(a).is_some() && route.any() => {
            Some(Rule::Pager { capcodes: a.to_string(), text: b.to_string(), route: route.clone() })
        }
        0 if !a.is_empty() => Some(Rule::Call(a.to_string())),
        1 => a.parse().ok().map(Rule::Dx),
        2 => a.parse::<f64>().ok().map(|mhz| Rule::Freq(mhz * 1e6)),
        3 if !a.is_empty() => Some(Rule::Event { kind: a.to_string(), text: b.to_string() }),
        _ => None,
    }
}

impl App {
    /// The Watch-list settings fold (notices and MQTT, and an optional phone push).
    pub(crate) fn decodewatch_settings(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(
            ui,
            "Watch list on decodes",
            "Your own rules over what the decoders hear: a callsign like W1*, a distance (DX beyond N km), a frequency, or a decoder event. A match raises one notice and one MQTT message per rule per quiet time, and — if you turn it on — a push to your phone. A pager rule (POCSAG/FLEX capcodes and/or message text) goes to the notice, speech, its own MQTT topic and the push as you tick them.",
        ) {
            return;
        }
        let mut remove = None;
        for (i, r) in self.prefs.decode_watch.rules.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(r.label()).monospace());
                if let Rule::Pager { route, .. } = r {
                    ui.label(RichText::new(format!("\u{2192} {}", route.summary())).small().color(theme::TEXT_DIM));
                }
                if ui.small_button("Remove").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.prefs.decode_watch.rules.remove(i);
            self.save_prefs();
        }

        // The add-rule row, edited through local copies so prefs and the draft are never borrowed at once.
        let (mut sel, mut a, mut b, mut route) = (self.decodewatch.sel, self.decodewatch.a.clone(), self.decodewatch.b.clone(), self.decodewatch.route.clone());
        let mut add = false;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("watchkind").selected_text(KIND_NAMES[sel as usize]).show_ui(ui, |ui| {
                for (i, n) in KIND_NAMES.iter().enumerate() {
                    ui.selectable_value(&mut sel, i as u8, *n);
                }
            });
            match sel {
                0 => {
                    ui.add(TextEdit::singleline(&mut a).hint_text("W1*").desired_width(90.0)).on_hover_text("A callsign, * for any run: W1* matches every W1 station");
                }
                1 => {
                    ui.add(TextEdit::singleline(&mut a).hint_text("3000").desired_width(70.0));
                    ui.label("km or more");
                }
                2 => {
                    ui.add(TextEdit::singleline(&mut a).hint_text("145.800").desired_width(80.0));
                    ui.label("MHz");
                }
                4 => {
                    ui.add(TextEdit::singleline(&mut a).hint_text("1234, 2000-2099").desired_width(110.0)).on_hover_text("Capcodes: numbers and ranges, comma-separated; empty for any");
                    ui.add(TextEdit::singleline(&mut b).hint_text("text (optional)").desired_width(100.0)).on_hover_text("Only messages containing this text, * for any run (FIRE*STATION)");
                }
                _ => {
                    ui.add(TextEdit::singleline(&mut a).hint_text("sstv").desired_width(70.0)).on_hover_text("A decoder's id (sstv, ft8, aprs, pager…)");
                    ui.add(TextEdit::singleline(&mut b).hint_text("text (optional)").desired_width(100.0)).on_hover_text("Only when the decoded line contains this text");
                }
            }
            if ui.button("Add").clicked() {
                add = true;
            }
        });
        if sel == 4 {
            ui.horizontal(|ui| {
                ui.label("Send to");
                ui.checkbox(&mut route.notice, "Notice");
                ui.checkbox(&mut route.speak, "Speak").on_hover_text("Read the capcode and message aloud with the computer's speech");
                ui.checkbox(&mut route.push, "Push").on_hover_text("The phone push set up below");
                ui.add(TextEdit::singleline(&mut route.topic).hint_text("MQTT topic (optional)").desired_width(150.0))
                    .on_hover_text("Each match as JSON (capcode, protocol, function, text, frequency) on this topic of your MQTT broker");
            });
        }
        self.decodewatch.sel = sel;
        self.decodewatch.route = route.clone();
        if add && let Some(rule) = draft_rule(sel, a.trim(), b.trim(), &route) {
            self.prefs.decode_watch.rules.push(rule);
            a.clear();
            b.clear();
            self.save_prefs();
        }
        self.decodewatch.a = a;
        self.decodewatch.b = b;

        ui.horizontal(|ui| {
            ui.label("Report each rule at most once every");
            ui.add(egui::DragValue::new(&mut self.prefs.decode_watch.quiet_min).range(1.0..=1440.0).suffix(" min"));
        });

        ui.add_space(4.0);
        ui.label(RichText::new("Push to your phone (optional)").color(theme::TEXT_DIM));
        let mut push = self.prefs.decode_watch.push;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut push, Push::Off, "Off");
            ui.selectable_value(&mut push, Push::Ntfy, "ntfy");
            ui.selectable_value(&mut push, Push::Telegram, "Telegram");
        });
        self.prefs.decode_watch.push = push;
        match push {
            Push::Off => {}
            Push::Ntfy => {
                ui.horizontal(|ui| {
                    ui.label("Topic URL");
                    ui.add(TextEdit::singleline(&mut self.prefs.decode_watch.ntfy_url).hint_text("https://ntfy.sh/my-topic").desired_width(240.0))
                        .on_hover_text("Subscribe to this topic in the ntfy app on your phone");
                });
                self.watch_secret_field(ui, NTFY_TOKEN, "Access token (private topics only)");
            }
            Push::Telegram => {
                ui.horizontal(|ui| {
                    ui.label("Chat ID");
                    ui.add(TextEdit::singleline(&mut self.prefs.decode_watch.telegram_chat).desired_width(160.0))
                        .on_hover_text("The chat the bot sends to (message @userinfobot to find yours)");
                });
                self.watch_secret_field(ui, TELEGRAM_TOKEN, "Bot token");
            }
        }
    }

    /// A password field over a secret kept in the secrets file.
    fn watch_secret_field(&mut self, ui: &mut egui::Ui, key: &str, label: &str) {
        ui.horizontal(|ui| {
            ui.label(label);
            let mut tok = self.ai_keys.get(key).cloned().unwrap_or_default();
            if ui
                .add(TextEdit::singleline(&mut tok).password(true).desired_width(240.0))
                .on_hover_text("Kept with the other secrets on this computer")
                .changed()
            {
                self.ai_keys.insert(key.to_string(), tok);
                if self.save_secrets().is_err() {
                    self.error("Could not save the token");
                }
            }
        });
    }

    /// A decoded event (`on_decoded`): fire any watch rule it matches, debounced per rule.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn decodewatch_check(&mut self, kind: &str, p: &serde_json::Value) {
        if self.prefs.decode_watch.rules.is_empty() {
            return;
        }
        let call = ["call_de", "call", "from", "flight", "reg"]
            .iter()
            .find_map(|k| p[*k].as_str().map(str::trim).filter(|s| s.len() >= 3));
        let dist_km = self.station_position().and_then(|home| {
            let pos = p["grid"].as_str().and_then(super::location::maidenhead_parse).or_else(|| Some((p["lat"].as_f64()?, p["lon"].as_f64()?)));
            pos.map(|pos| super::decoders::distance_km(home, pos))
        });
        // The actual RF frequency heard: the decode's own if it carries one, else the receiver's dial.
        let freq_hz = p["khz"]
            .as_f64()
            .map(|k| k * 1e3)
            .or_else(|| p["freq_hz"].as_f64().zip(self.decoder_dial()).map(|(f, dial)| dial + f))
            .or_else(|| self.decoder_dial());
        let text: String = [p["text"].as_str(), p["satellite"].as_str(), p["mode"].as_str(), p["name"].as_str()].into_iter().flatten().collect::<Vec<_>>().join(" ");
        // An Event rule names the decoder, not the raw event kind (sstv sends "picture"/"sstv_line").
        let running = self.rig.dec.running.unwrap_or(kind);
        let address = if kind == "pager" { p["address"].as_u64() } else { None };
        let d = Decode { kind: running, call, dist_km, freq_hz, text: &text, address };

        let quiet = (self.prefs.decode_watch.quiet_min * 60.0).max(1.0);
        let now = self.now;
        let hits: Vec<Rule> = {
            let rules = &self.prefs.decode_watch.rules;
            fired(rules, &self.decodewatch.last, &d, now, quiet).into_iter().map(|i| rules[i].clone()).collect()
        };
        // The line to report: the decoded text, else the callsign, else the decoder.
        let mut line = p["text"].as_str().map(str::trim).filter(|s| !s.is_empty()).or(call).unwrap_or(running).replace(['\r', '\n'], " ");
        if let Some(a) = address {
            line = format!("{a}: {line}");
        }
        for rule in hits {
            self.decodewatch.last.insert(rule.label(), now);
            match &rule {
                Rule::Pager { route, .. } => self.decodewatch_route(&rule.label(), route, &line, freq_hz, p),
                _ => self.decodewatch_report(&rule, &line, freq_hz),
            }
        }
    }

    /// A pager rule's match, to each destination its route ticks.
    #[cfg(not(target_arch = "wasm32"))]
    fn decodewatch_route(&mut self, label: &str, route: &Route, line: &str, freq_hz: Option<f64>, p: &serde_json::Value) {
        let at = freq_hz.map_or(String::new(), |f| format!(" \u{00b7} {}", crate::app::fmt_hz(f)));
        let notice = format!("\u{1F4DF}  {label}{at}: {line}");
        if route.notice {
            self.toast(notice.clone(), false);
        }
        if route.speak {
            super::bigfreq::speak(format!("Pager {line}"));
        }
        if !route.topic.trim().is_empty() {
            self.mqtt_send(vec![pager_msg(route.topic.trim(), label, p, freq_hz)]);
        }
        if route.push {
            self.decodewatch_push(&notice);
        }
    }

    /// One notice, one MQTT message, and the opted-in phone push for a fired rule.
    #[cfg(not(target_arch = "wasm32"))]
    fn decodewatch_report(&mut self, rule: &Rule, line: &str, freq_hz: Option<f64>) {
        let at = freq_hz.map_or(String::new(), |f| format!(" \u{00b7} {}", crate::app::fmt_hz(f)));
        let notice = format!("\u{1F441}  Watch \u{2014} {}{at}: {line}", rule.label());
        self.toast(notice.clone(), false);
        let msg = sdr_mqtt::ha::watch_hit(&self.prefs.mqtt.ha.prefix, &rule.label(), line, freq_hz);
        self.mqtt_send(vec![msg]);
        self.decodewatch_push(&notice);
    }

    /// Pushes `text` to the phone through the chosen service, if the user set one up. Best effort;
    /// the token never leaves the request (it is not logged or shown).
    #[cfg(not(target_arch = "wasm32"))]
    fn decodewatch_push(&self, text: &str) {
        match self.prefs.decode_watch.push {
            Push::Off => {}
            Push::Ntfy => {
                let url = self.prefs.decode_watch.ntfy_url.trim().to_string();
                if !(url.starts_with("https://") || url.starts_with("http://")) || url.contains(char::is_whitespace) {
                    return;
                }
                let token = self.ai_keys.get(NTFY_TOKEN).cloned().filter(|t| !t.is_empty());
                let body = text.to_string();
                std::thread::spawn(move || {
                    if let Ok(c) = reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(10)).user_agent("RustSDR").build() {
                        let mut req = c.post(&url).header("Title", "RustSDR").body(body);
                        if let Some(t) = token {
                            req = req.header("Authorization", format!("Bearer {t}"));
                        }
                        let _ = req.send();
                    }
                });
            }
            Push::Telegram => {
                let chat = self.prefs.decode_watch.telegram_chat.trim();
                let (Some(token), false) = (self.ai_keys.get(TELEGRAM_TOKEN).filter(|t| !t.is_empty()), chat.is_empty()) else {
                    return;
                };
                let url = format!("https://api.telegram.org/bot{token}/sendMessage");
                let body = serde_json::json!({ "chat_id": chat, "text": text }).to_string();
                crate::platform::post_json(&url, body);
            }
        }
    }
}

/// A pager match as JSON on the rule's own topic, not retained: the page's fields and the RF frequency.
#[cfg(not(target_arch = "wasm32"))]
fn pager_msg(topic: &str, rule: &str, p: &serde_json::Value, freq_hz: Option<f64>) -> sdr_mqtt::ha::Msg {
    let m = serde_json::json!({ "kind": "pager", "rule": rule, "capcode": p["address"], "protocol": p["protocol"], "function": p["function"],
        "text": p["text"], "freq_hz": freq_hz.map(f64::round) });
    sdr_mqtt::ha::Msg { topic: topic.to_string(), payload: m.to_string(), retain: false }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec<'a>(kind: &'a str, call: Option<&'a str>, dist_km: Option<f64>, freq_hz: Option<f64>, text: &'a str) -> Decode<'a> {
        Decode { kind, call, dist_km, freq_hz, text, address: None }
    }

    fn page<'a>(address: u64, text: &'a str) -> Decode<'a> {
        Decode { kind: "pager", call: None, dist_km: None, freq_hz: None, text, address: Some(address) }
    }

    #[test]
    fn capcodes_parse() {
        assert_eq!(capcode_ranges("1234, 2000-2099"), Some(vec![(1234, 1234), (2000, 2099)]));
        assert_eq!(capcode_ranges(" "), Some(vec![]));
        assert_eq!(capcode_ranges("12a"), None);
        assert_eq!(capcode_ranges("1-x"), None);
    }

    #[test]
    fn pager_rules_match() {
        let route = Route::default();
        let rules = vec![
            Rule::Pager { capcodes: "1234, 2000-2099".into(), text: String::new(), route: route.clone() },
            Rule::Pager { capcodes: String::new(), text: "fire*station".into(), route: route.clone() },
            Rule::Pager { capcodes: "500".into(), text: "TEST".into(), route },
        ];
        let last = HashMap::new();
        // Capcode list and range.
        assert_eq!(fired(&rules, &last, &page(1234, "hello"), 0.0, 60.0), vec![0]);
        assert_eq!(fired(&rules, &last, &page(2099, "hello"), 0.0, 60.0), vec![0]);
        assert!(fired(&rules, &last, &page(2100, "hello"), 0.0, 60.0).is_empty());
        // Any capcode, text glob anywhere in the message, case-insensitive.
        assert_eq!(fired(&rules, &last, &page(7, "Call: FIRE at north station 3"), 0.0, 60.0), vec![1]);
        // Both capcode and text needed.
        assert_eq!(fired(&rules, &last, &page(500, "a test page"), 0.0, 60.0), vec![2]);
        assert!(fired(&rules, &last, &page(500, "other"), 0.0, 60.0).is_empty());
        // Not a pager message: never.
        assert!(fired(&rules, &last, &dec("pager", None, None, None, "fire station"), 0.0, 60.0).is_empty());
        // Debounced per rule like the others.
        let last = HashMap::from([(rules[0].label(), 0.0)]);
        assert!(fired(&rules, &last, &page(1234, "again"), 30.0, 60.0).is_empty());
        assert_eq!(fired(&rules, &last, &page(1234, "again"), 60.0, 60.0), vec![0]);
    }

    #[test]
    fn pager_draft_needs_a_match_and_a_destination() {
        let r = Route::default();
        assert!(draft_rule(4, "1234", "", &r).is_some());
        assert!(draft_rule(4, "", "fire", &r).is_some());
        assert!(draft_rule(4, "", "", &r).is_none());
        assert!(draft_rule(4, "12a", "", &r).is_none());
        assert!(draft_rule(4, "1234", "", &Route { notice: false, ..r }).is_none());
    }

    #[test]
    fn pager_message_json() {
        let p = serde_json::json!({ "protocol": "POCSAG", "baud": 1200, "address": 1234, "function": 3, "kind": "alpha", "text": "FIRE", "freq_hz": 120.0 });
        let m = pager_msg("home/pager", "Pager 1234", &p, Some(466_075_000.4));
        assert_eq!((m.topic.as_str(), m.retain), ("home/pager", false));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&m.payload).unwrap(),
            serde_json::json!({ "kind": "pager", "rule": "Pager 1234", "capcode": 1234, "protocol": "POCSAG", "function": 3, "text": "FIRE", "freq_hz": 466_075_000.0 }));
    }

    #[test]
    fn glob_matches() {
        assert!(glob_match(b"W1*", b"W1AW"));
        assert!(glob_match(b"w1*", b"W1AW")); // case-insensitive
        assert!(glob_match(b"*DX*", b"VK9DX"));
        assert!(glob_match(b"OZ1ABC", b"oz1abc")); // no wildcard: exact
        assert!(!glob_match(b"W1*", b"K1AW"));
        assert!(!glob_match(b"OZ1ABC", b"OZ1ABCD"));
    }

    #[test]
    fn rule_kinds_match() {
        let rules = vec![Rule::Call("W1*".into()), Rule::Dx(3000.0), Rule::Freq(145.8e6), Rule::Event { kind: "sstv".into(), text: "ISS".into() }];
        let last = HashMap::new();
        // Callsign glob.
        assert_eq!(fired(&rules, &last, &dec("ft8", Some("W1AW"), None, None, ""), 0.0, 60.0), vec![0]);
        // DX threshold: 5000 km fires, 1000 km does not.
        assert_eq!(fired(&rules, &last, &dec("wspr", None, Some(5000.0), None, ""), 0.0, 60.0), vec![1]);
        assert!(fired(&rules, &last, &dec("wspr", None, Some(1000.0), None, ""), 0.0, 60.0).is_empty());
        // Frequency within tolerance (±2.5 kHz), but not 10 kHz off.
        assert_eq!(fired(&rules, &last, &dec("aprs", None, None, Some(145.801e6), ""), 0.0, 60.0), vec![2]);
        assert!(fired(&rules, &last, &dec("aprs", None, None, Some(145.81e6), ""), 0.0, 60.0).is_empty());
        // Event: decoder kind and text both required.
        assert_eq!(fired(&rules, &last, &dec("sstv", None, None, None, "ISS Martin M1"), 0.0, 60.0), vec![3]);
        assert!(fired(&rules, &last, &dec("sstv", None, None, None, "Robot 36"), 0.0, 60.0).is_empty());
    }

    #[test]
    fn debounced_once_per_quiet_window() {
        let rules = vec![Rule::Call("W1*".into())];
        let mut last = HashMap::new();
        // First hit fires and is recorded.
        let hits = fired(&rules, &last, &dec("ft8", Some("W1AW"), None, None, ""), 100.0, 60.0);
        assert_eq!(hits, vec![0]);
        last.insert(rules[0].label(), 100.0);
        // Within the quiet window: no repeat.
        assert!(fired(&rules, &last, &dec("ft8", Some("W1XYZ"), None, None, ""), 140.0, 60.0).is_empty());
        // After the window: fires again.
        assert_eq!(fired(&rules, &last, &dec("ft8", Some("W1XYZ"), None, None, ""), 170.0, 60.0), vec![0]);
    }
}
