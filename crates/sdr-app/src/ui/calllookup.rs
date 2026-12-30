//! Callsign lookup, as OpenWebRX+ has it: a right-click on an amateur decode or a heard station
//! opens a callbook page for the callsign in the browser. Nothing is sent until the user clicks.

use eframe::egui;
use serde_json::Value;

/// Callbooks to pick from (`{call}` is replaced by the callsign).
pub(crate) const SITES: [(&str, &str); 3] = [
    ("QRZ.com", "https://www.qrz.com/db/{call}"),
    ("HamQTH", "https://www.hamqth.com/{call}"),
    ("HamCall", "https://hamcall.net/call?callsign={call}"),
];

/// The callbook page template; empty: lookup off.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(crate) struct CallLookup(pub String);

impl Default for CallLookup {
    fn default() -> Self {
        Self(SITES[0].1.into())
    }
}

/// An amateur callsign: prefix, digit, suffix ending in a letter (not a 6-character locator).
fn is_call(w: &str) -> bool {
    let b = w.as_bytes();
    let grid = b.len() == 6 && b[..2].iter().all(|c| (b'A'..=b'R').contains(c)) && b[2..4].iter().all(u8::is_ascii_digit) && b[4..].iter().all(u8::is_ascii_uppercase);
    if !(3..=10).contains(&b.len()) || grid || !b.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) || !b[b.len() - 1].is_ascii_uppercase() {
        return false;
    }
    // The prefix (one or two letters, or a digit and a letter, or a letter and a digit) ends at the area digit.
    (1..=3).any(|n| {
        let (p, rest) = b.split_at(n.min(b.len() - 1));
        let prefix_ok = match p {
            [a] => a.is_ascii_uppercase(),
            [a, b2] => a.is_ascii_uppercase() && b2.is_ascii_uppercase() || a.is_ascii_digit() && b2.is_ascii_uppercase() || a.is_ascii_uppercase() && b2.is_ascii_digit(),
            [a, b2, c] => a.is_ascii_digit() && b2.is_ascii_uppercase() && c.is_ascii_uppercase(),
            _ => false,
        };
        prefix_ok && rest.len() >= 2 && rest[0].is_ascii_digit() && rest[1..].len() <= 4
    })
}

/// The callsign in a word (`<K1ABC>`, `VK2/K1ABC`, `K1ABC/P`, `K1ABC-9`): its longest part that is one.
fn call_of(w: &str) -> Option<String> {
    let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '/' && c != '-').to_uppercase();
    let w = w.split('-').next().unwrap_or("");
    w.split('/').filter(|p| is_call(p)).max_by_key(|p| p.len()).map(str::to_string)
}

/// The callsigns in a decode: its call fields, then the words of its text; at most four.
pub(crate) fn calls_in(p: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let fields = ["from", "to", "call", "source", "de"].into_iter().filter_map(|k| p[k].as_str());
    for w in fields.chain(p["text"].as_str().into_iter().flat_map(str::split_whitespace)) {
        if let Some(c) = call_of(w)
            && !out.contains(&c)
        {
            out.push(c);
        }
    }
    out.truncate(4);
    out
}

/// The callbook page for `call`; `None` with lookup off.
pub(crate) fn url(template: &CallLookup, call: &str) -> Option<String> {
    (!template.0.trim().is_empty()).then(|| template.0.trim().replace("{call}", call))
}

/// "Look up K1ABC" buttons for a context menu.
pub(crate) fn menu(ui: &mut egui::Ui, template: &CallLookup, calls: &[String]) {
    for c in calls {
        if let Some(u) = url(template, c)
            && ui.button(format!("Look up {c}")).on_hover_text(u.clone()).clicked()
        {
            ui.ctx().open_url(egui::OpenUrl::new_tab(u));
            ui.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn callsigns_in_decodes() {
        for c in ["K1ABC", "OZ7TST", "2E0ABC", "9A1AA", "3DA0RU", "W1AW", "VK2XYZ", "G4A"] {
            assert!(is_call(c), "{c}");
        }
        for w in ["CQ", "RR73", "FN42", "JO65", "FN42HN", "73", "MSG", "HEARTBEAT", "-12", "1234", "K1"] {
            assert!(!is_call(w), "{w}");
        }
        assert_eq!(calls_in(&json!({ "text": "CQ K1ABC FN42" })), ["K1ABC"]);
        assert_eq!(calls_in(&json!({ "text": "<VK2/W9XYZ> K1ABC/P RR73" })), ["W9XYZ", "K1ABC"]);
        assert_eq!(calls_in(&json!({ "from": "DL2XYZ-9", "to": "APRS", "text": "hello" })), ["DL2XYZ"]);
        assert_eq!(calls_in(&json!({ "call": "W5BIT", "grid": "EM10" })), ["W5BIT"]);
        assert_eq!(url(&CallLookup::default(), "K1ABC").as_deref(), Some("https://www.qrz.com/db/K1ABC"));
        assert_eq!(url(&CallLookup(String::new()), "K1ABC"), None);
    }
}
