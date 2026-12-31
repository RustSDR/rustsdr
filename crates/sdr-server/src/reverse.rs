//! Reverse API: `rustsdr serve --reverse-api URL` POSTs each chosen event, as the same JSON the
//! WebSocket carries, to a URL the user set. A bounded queue and its own thread keep the radio
//! from waiting: when the target is slow the queue fills and further events are dropped.

use sdr_core::Event;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::time::Duration;

/// Events waiting for the target; more are dropped.
const QUEUE: usize = 64;
const TIMEOUT: Duration = Duration::from_secs(2);

pub struct Reverse {
    tx: SyncSender<String>,
    /// Only these event names (`FrequencyChanged`, …) or decoder kinds (`ism`, …); empty: the default set.
    only: Vec<String>,
}

/// http(s) only, and nothing that could break out of a URL.
pub fn url(s: &str) -> Result<String, String> {
    let ok = (s.starts_with("https://") || s.starts_with("http://")) && !s.chars().any(|c| c.is_whitespace() || c.is_control());
    if ok { Ok(s.to_string()) } else { Err("give a URL such as http://127.0.0.1:9000/rustsdr".into()) }
}

/// Meters and per-line pictures arrive many times a second: not changes worth a POST.
fn meter(kind: &str) -> bool {
    matches!(kind, "level" | "mpx" | "audio" | "video" | sdr_ch_adsb::FRAME_KIND) || ["_status", "_level", "_line", "_soft", "_clock", "_probe"].iter().any(|s| kind.ends_with(s))
}

/// The event's name as `only` lists it, if it is one the reverse API can send.
fn name(e: &Event) -> Option<&str> {
    Some(match e {
        Event::DeviceOpened(_) => "DeviceOpened",
        Event::DeviceClosed => "DeviceClosed",
        Event::Running(_) => "Running",
        Event::FrequencyChanged { .. } => "FrequencyChanged",
        Event::SampleRateChanged { .. } => "SampleRateChanged",
        Event::ChannelAdded { .. } => "ChannelAdded",
        Event::ChannelOffset { .. } => "ChannelOffset",
        Event::ChannelSettings { .. } => "ChannelSettings",
        Event::ChannelRemoved { .. } => "ChannelRemoved",
        Event::Error(_) => "Error",
        Event::Plugin(p) => &p.kind,
        _ => return None,
    })
}

impl Reverse {
    pub fn start(url: String, only: Vec<String>) -> Result<Self, String> {
        let client = reqwest::blocking::Client::builder().user_agent("RustSDR").timeout(TIMEOUT).build().map_err(|e| e.to_string())?;
        let (tx, rx) = sync_channel::<String>(QUEUE);
        std::thread::Builder::new()
            .name("reverse-api".into())
            .spawn(move || {
                let mut failing = false;
                for body in rx {
                    let sent = client.post(&url).header("Content-Type", "application/json").body(body).send().and_then(|r| r.error_for_status());
                    match sent {
                        Err(e) if !failing => {
                            failing = true;
                            eprintln!("reverse API: {e} (events are dropped while it fails)");
                        }
                        Ok(_) => failing = false,
                        Err(_) => {}
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { tx, only })
    }

    /// Queues the event if chosen; never waits.
    pub fn send(&self, e: &Event) {
        let Some(n) = name(e) else { return };
        let chosen = if self.only.is_empty() { !matches!(e, Event::Plugin(p) if meter(&p.kind)) } else { self.only.iter().any(|o| o == n) };
        if chosen && let Ok(text) = serde_json::to_string(e) {
            // Full: the target is slow, so this one is dropped.
            if let Err(TrySendError::Disconnected(_)) = self.tx.try_send(text) {
                eprintln!("reverse API stopped");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_core::PluginEvent;
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;

    /// One HTTP request from `l`: its header lines and body; answers 204.
    fn request(l: &TcpListener) -> (Vec<String>, String) {
        let (s, _) = l.accept().unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut head = Vec::new();
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            head.push(line.trim().to_lowercase());
        }
        let len: usize = head.iter().find_map(|h| h.strip_prefix("content-length:")).unwrap().trim().parse().unwrap();
        let mut body = vec![0; len];
        r.read_exact(&mut body).unwrap();
        std::io::Write::write_all(&mut &s, b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").unwrap();
        (head, String::from_utf8(body).unwrap())
    }

    fn plugin(kind: &str) -> Event {
        Event::Plugin(PluginEvent { source: 1, kind: kind.into(), payload: serde_json::json!({ "x": 1 }) })
    }

    #[test]
    fn chosen_events_are_posted_to_the_url() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let r = Reverse::start(format!("http://{}/hook", l.local_addr().unwrap()), vec![]).unwrap();
        // Meters and spectra are not sent; a tuning change and a decoder message are.
        r.send(&plugin("level"));
        r.send(&Event::Spectrum { center_hz: 1.0, sample_rate: 1.0, db: vec![] });
        r.send(&Event::FrequencyChanged { hz: 101.2e6 });
        r.send(&plugin("ism"));
        let (head, body) = request(&l);
        assert!(head[0].starts_with("post /hook "), "{head:?}");
        assert!(head.contains(&"user-agent: rustsdr".to_string()), "{head:?}");
        assert!(head.contains(&"content-type: application/json".to_string()), "{head:?}");
        assert_eq!(body, r#"{"FrequencyChanged":{"hz":101200000.0}}"#);
        let (_, body) = request(&l);
        assert!(body.contains(r#""kind":"ism""#), "{body}");
    }

    #[test]
    fn a_chosen_list_sends_only_those() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let r = Reverse::start(format!("http://{}/", l.local_addr().unwrap()), vec!["aprs".into(), "ChannelSettings".into()]).unwrap();
        r.send(&Event::FrequencyChanged { hz: 1.0 });
        r.send(&plugin("ism"));
        r.send(&plugin("aprs"));
        assert!(request(&l).1.contains(r#""kind":"aprs""#));
    }

    #[test]
    fn a_target_that_never_answers_does_not_hold_up_the_radio() {
        // Accepts connections (the backlog) but never reads: every POST waits for the timeout.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let r = Reverse::start(format!("http://{}/", l.local_addr().unwrap()), vec![]).unwrap();
        let t = std::time::Instant::now();
        for _ in 0..10 * QUEUE {
            r.send(&Event::FrequencyChanged { hz: 1.0 });
        }
        assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
    }

    #[test]
    fn urls_must_be_http() {
        assert!(url("http://127.0.0.1:9000/x").is_ok());
        assert!(url("https://example.org/hook").is_ok());
        assert!(url("ftp://x").is_err() && url("http://a b").is_err());
    }
}
