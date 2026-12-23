//! Asks an AI model to identify a signal from its measurements (see `sdr-ch-analyser`).
//! Only the numbers are sent: spectrum shape, pulse timings, tone levels, frequency. Never audio or IQ.
//!
//! Providers: Claude (default; Messages API, raw HTTP since there is no Rust SDK), OpenAI (chat
//! completions) or a local Ollama server. All three are asked for the same JSON shape.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    #[default]
    Claude,
    OpenAi,
    Ollama,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::Claude, Provider::OpenAi, Provider::Ollama];

    pub fn label(self) -> &'static str {
        match self {
            Provider::Claude => "Claude (Anthropic)",
            Provider::OpenAi => "ChatGPT (OpenAI)",
            Provider::Ollama => "Local model (Ollama)",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Provider::Claude => "claude-opus-5-5",
            // No safe default to guess for these: the user names a model they have access to.
            Provider::OpenAi | Provider::Ollama => "",
        }
    }

    /// Environment variable checked when no key is entered in Settings.
    pub fn key_env(self) -> Option<&'static str> {
        match self {
            Provider::Claude => Some("ANTHROPIC_API_KEY"),
            Provider::OpenAi => Some("OPENAI_API_KEY"),
            Provider::Ollama => None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub provider: Provider,
    /// Empty = the provider's default model.
    pub model: String,
    pub api_key: String,
    pub ollama_url: String,
}

impl Config {
    pub fn model(&self) -> String {
        if self.model.trim().is_empty() {
            self.provider.default_model().to_string()
        } else {
            self.model.trim().to_string()
        }
    }

    pub fn key(&self) -> Option<String> {
        let k = self.api_key.trim();
        if !k.is_empty() {
            return Some(k.to_string());
        }
        self.provider
            .key_env()
            .and_then(|v| std::env::var(v).ok())
            .filter(|k| !k.trim().is_empty())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Protocol {
    pub name: String,
    pub why: String,
}

/// The answer, in the same shape from every provider.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Analysis {
    pub modulation: String,
    pub confidence: f64,
    pub symbol_rate_baud: Option<f64>,
    pub encoding: String,
    pub likely_protocols: Vec<Protocol>,
    /// One of [`DECODERS`].
    pub suggested_decoder: String,
    pub suggested_bandwidth_hz: Option<f64>,
    pub explanation: String,
    pub next_steps: Vec<String>,
    /// The model's attempt to read the bits (when the measurements carried a pulse train).
    #[serde(default)]
    pub decoding: Option<Box<Decoding>>,
}

/// What the bits seem to say: frame length and a field layout with values.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Decoding {
    pub frame_bits: Option<f64>,
    pub summary: String,
    pub fields: Vec<Field>,
    pub checks: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Field {
    pub name: String,
    /// Bit range in the frame, e.g. "0–11".
    pub bits: String,
    pub raw: String,
    pub value: String,
}

/// Bits sliced from an on/off pulse train (µs, mark then gap, alternating): pulse-width coded
/// if the marks come in two lengths, else pulse-distance coded by the gaps; frames end at long
/// gaps. The distinct frames, most often seen first, so the model can read the fields.
pub fn bit_frames(p: &[u64]) -> Value {
    // (centre µs, count) of lengths within 30 % of each other, most common first.
    fn groups(v: &[u64]) -> Vec<(u64, usize)> {
        let mut s = v.to_vec();
        s.sort_unstable();
        let mut g: Vec<(u64, u64, usize)> = Vec::new(); // (first, sum, count)
        for x in s {
            match g.last_mut() {
                Some(l) if x * 10 <= l.0 * 13 => (l.1, l.2) = (l.1 + x, l.2 + 1),
                _ => g.push((x, x, 1)),
            }
        }
        let mut out: Vec<(u64, usize)> = g.into_iter().map(|(_, sum, n)| (sum / n as u64, n)).collect();
        out.sort_by_key(|g| std::cmp::Reverse(g.1));
        out
    }
    // The two most common lengths, short first, if they differ clearly and both are common.
    let two = |v: &[u64]| {
        let g = groups(v);
        let (a, b) = (*g.first()?, *g.get(1)?);
        let (lo, hi) = (a.0.min(b.0), a.0.max(b.0));
        (b.1 * 5 >= a.1 && hi * 2 >= lo * 3).then_some((lo, hi))
    };
    let marks: Vec<u64> = p.iter().step_by(2).copied().collect();
    let gaps: Vec<u64> = p.iter().skip(1).step_by(2).copied().collect();
    if marks.len() < 8 {
        return Value::Null;
    }
    let common_gap = groups(&gaps).first().map_or(0, |g| g.0);
    let (pwm, (lo, hi), end) = if let Some(m) = two(&marks) {
        (true, m, common_gap * 3)
    } else if let Some(g) = two(&gaps) {
        (false, g, g.1 * 3 / 2)
    } else {
        return Value::Null;
    };
    let mid = (lo + hi) / 2;
    let mut frames: Vec<String> = Vec::new();
    let mut cur = String::new();
    for (i, &m) in marks.iter().enumerate() {
        let g = gaps.get(i).copied().unwrap_or(u64::MAX);
        if pwm {
            cur.push(if m > mid { '1' } else { '0' });
        }
        if g > end {
            frames.push(std::mem::take(&mut cur));
        } else if !pwm {
            cur.push(if g > mid { '1' } else { '0' });
        }
    }
    frames.push(cur);
    let mut seen: Vec<(String, usize)> = Vec::new();
    for f in frames.into_iter().filter(|f| f.len() >= 8) {
        match seen.iter_mut().find(|s| s.0 == f) {
            Some(s) => s.1 += 1,
            None => seen.push((f, 1)),
        }
    }
    seen.sort_by_key(|s| std::cmp::Reverse(s.1));
    let hex = |b: &str| {
        b.as_bytes()
            .chunks(4)
            .map(|c| {
                let v = c.iter().fold(0u32, |a, &x| a << 1 | u32::from(x == b'1')) << (4 - c.len());
                char::from_digit(v, 16).unwrap_or('?').to_ascii_uppercase()
            })
            .collect::<String>()
    };
    json!({
        "how": if pwm {
            format!("pulse-width: 1 = long mark (~{hi} µs), 0 = short mark (~{lo} µs); frames end at gaps over {end} µs. The opposite convention is possible.")
        } else {
            format!("pulse-distance: 1 = long gap (~{hi} µs), 0 = short gap (~{lo} µs); frames end at gaps over {end} µs. The opposite convention is possible.")
        },
        "frames": seen.iter().take(8).map(|(b, n)| json!({"bits": b, "length": b.len(), "hex_msb_first": hex(b), "times_seen": n})).collect::<Vec<_>>(),
    })
}

/// What RustSDR can switch to, so the model's suggestion is actionable.
pub const DECODERS: &[&str] = &[
    "none", "nfm", "wfm", "am", "usb", "lsb", "cw", "adsb", "ism", "lora", "js8", "raw",
    "zwave", "wmbus", "ble_adv", "remote_id", "droneid", "zigbee", "nrf24", "ant", "badger_orion", "homeauto", "wisun", "dect", "aprs", "ft8", "wspr", "rtty", "psk", "skimmer", "timesig", "wxsat", "cubesat",
    "sstv", "atv", "ais", "sonde", "sarsat", "iridium", "tetra", "stdc", "acars", "hfdl", "uat", "vor", "navtex", "dsc", "pager", "tones",
    "digital", "cellscan", "gsm", "dvbt", "dab", "drm", "gnss",
];

fn nullable(t: &str) -> Value {
    json!({"anyOf": [{"type": t}, {"type": "null"}]})
}

/// JSON schema of [`Analysis`], used for structured output by all providers.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["modulation", "confidence", "symbol_rate_baud", "encoding", "likely_protocols", "suggested_decoder", "suggested_bandwidth_hz", "explanation", "next_steps", "decoding"],
        "properties": {
            "modulation": {"type": "string", "description": "e.g. OOK, ASK, 2-FSK, GFSK, 4-FSK, BPSK, QPSK, AM, NFM, WFM, SSB, CW, LoRa chirp, OFDM, noise"},
            "confidence": {"type": "number", "description": "0 to 1"},
            "symbol_rate_baud": nullable("number"),
            "encoding": {"type": "string", "description": "line coding if digital: PWM, PPM, Manchester, NRZ, …; empty if analog"},
            "likely_protocols": {"type": "array", "items": {
                "type": "object", "additionalProperties": false, "required": ["name", "why"],
                "properties": {"name": {"type": "string"}, "why": {"type": "string"}}
            }},
            "suggested_decoder": {"type": "string", "enum": DECODERS},
            "suggested_bandwidth_hz": nullable("number"),
            "explanation": {"type": "string", "description": "two to four plain sentences for a non-expert"},
            "next_steps": {"type": "array", "items": {"type": "string"}},
            "decoding": {"anyOf": [{"type": "null"}, {
                "type": "object", "additionalProperties": false,
                "required": ["frame_bits", "summary", "fields", "checks"],
                "properties": {
                    "frame_bits": nullable("number"),
                    "summary": {"type": "string", "description": "what the frame says, e.g. sensor 0xE7A, channel 1, -19.8 °C, 49 %"},
                    "fields": {"type": "array", "items": {
                        "type": "object", "additionalProperties": false, "required": ["name", "bits", "raw", "value"],
                        "properties": {
                            "name": {"type": "string"}, "bits": {"type": "string", "description": "bit range, first bit 0"},
                            "raw": {"type": "string", "description": "the bits or hex"}, "value": {"type": "string", "description": "decoded value with unit, or ? if unknown"}
                        }
                    }},
                    "checks": {"type": "string", "description": "checksum, fixed bits, repeats or plausibility that support (or contradict) this layout"}
                }
            }]}
        }
    })
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const SYSTEM: &str = "You are an RF signal analyst inside RustSDR, a software-defined radio receiver. \
You get measurements of one captured signal (never the raw samples): its frequency, an averaged \
spectrum relative to its peak, occupied bandwidth, on/off pulse timing clusters in microseconds, \
FSK frequency levels, an estimated symbol rate and a simple local guess. Identify the modulation, \
line coding and the most likely protocols or devices for that frequency band (ISM remotes and \
sensors, LoRa, pagers, telemetry, voice, broadcast, aviation, marine…). Be honest about uncertainty \
and say what extra observation would settle it. Pick suggested_decoder from the allowed list: nfm, \
wfm, am, usb, lsb and cw are audio demodulators; raw is IQ; none if nothing fits. The rest are \
RustSDR's own decoders, started on this signal's frequency: adsb (aircraft 1090 MHz), ism (433/868 MHz \
sensors and remotes), zwave, wmbus (utility meters), ble_adv (Bluetooth LE), remote_id (drones), zigbee, \
dect, aprs, ft8 (FT8/FT4), wspr, js8, rtty, psk (PSK31/63/125, QPSK31/63), timesig (DCF77/MSF/TDF/WWVB time signals), wxsat (NOAA APT, Meteor LRPT), cubesat (amateur satellite packets: AX.25 1200/9600, AX100, U482C, CCSDS, BPSK, AO-40 FEC), sstv, atv (analog TV, FPV \
video), ais (ships), sonde (radiosondes: RS41, DFM, M10/M20, iMet, RS92, Meisei, SRS-C50, MRZ-N1), tetra, stdc (Inmarsat-C), \
acars, hfdl (aircraft messages and positions on shortwave), navtex, dsc, pager (POCSAG/FLEX), tones (CTCSS/DCS/DTMF/selcall/aviation SELCAL), digital (DMR, D-STAR, YSF, \
P25, NXDN, dPMR, M17, MPT 1327 control channels), lora (LoRa, Meshtastic, MeshCore), cellscan (GSM clock calibration), gsm, dvbt, \
dab, drm, gnss (GPS/Galileo). When one of them fits, suggest it and, in next_steps, say to start it in \
RustSDR rather than naming other programs. Write the explanation for a curious non-expert. \
When bit_frames are given (bits RustSDR sliced from the pulse timings), actually decode them in \
decoding: find the frame length and repeats, propose the field layout (ID, channel, button, battery, \
temperature, humidity, counter, checksum…) with each field's bit range, raw bits and decoded value, \
and test it: checksums, fixed bits, plausible values, the other frames. Try the opposite bit \
convention or Manchester if that reads better. If decoded_by_rustsdr is given, those values are \
right: show which bits carry them and what the remaining bits may be. decoding is null only when \
there are no bits.";

/// The user message: measurements plus context.
pub fn prompt(freq_hz: f64, measurements: &Value) -> String {
    let mut measurements = measurements.clone();
    if let Some(p) = measurements["pulses_us"].as_array() {
        let p: Vec<u64> = p.iter().filter_map(Value::as_u64).collect();
        measurements["bit_frames"] = bit_frames(&p);
    }
    // No single frequency (e.g. a whole sweep): the measurements list them.
    let head = if freq_hz > 0.0 { format!("Signal at {:.6} MHz.", freq_hz / 1e6) } else { "Several signals.".into() };
    format!("{head}\nMeasurements (JSON):\n{}", serde_json::to_string_pretty(&measurements).unwrap_or_default())
}

/// Sends the measurements to the configured provider and returns its answer.
/// Blocking; run it off the UI thread.
#[cfg(not(target_arch = "wasm32"))]
pub fn analyse(cfg: &Config, freq_hz: f64, measurements: &Value) -> Result<Analysis, String> {
    let model = cfg.model();
    if model.is_empty() {
        return Err(format!(
            "Enter a model name for {} in Settings → AI analysis.",
            cfg.provider.label()
        ));
    }
    let http = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(180))
        .build()
        .map_err(|e| e.to_string())?;
    let user = prompt(freq_hz, measurements);
    let text = match cfg.provider {
        Provider::Claude => {
            let key = cfg.key().ok_or(
                "No Claude API key: add one in Settings → AI analysis, or set ANTHROPIC_API_KEY.",
            )?;
            let body = json!({
                "model": model,
                "max_tokens": 16000,
                "system": SYSTEM,
                "messages": [{"role": "user", "content": user}],
                "output_config": {"effort": "medium", "format": {"type": "json_schema", "schema": schema()}},
                // On a policy decline the API retries on a fallback model in the same call.
                "fallbacks": "default"
            });
            let resp: Value = send(
                http.post("https://api.anthropic.com/v1/messages")
                    .header("x-api-key", key)
                    .header("anthropic-version", "2026-10-21")
                    .header("anthropic-beta", "server-side-fallback-2026-07-01")
                    .json(&body),
            )?;
            match resp["stop_reason"].as_str() {
                Some("refusal") => return Err("Claude declined to analyse this signal.".into()),
                Some("max_tokens") => {
                    return Err("The answer was cut off (max_tokens). Try again.".into());
                }
                _ => {}
            }
            resp["content"]
                .as_array()
                .and_then(|c| c.iter().find(|b| b["type"] == "text"))
                .and_then(|b| b["text"].as_str())
                .ok_or("Claude returned no text")?
                .to_string()
        }
        Provider::OpenAi => {
            let key = cfg.key().ok_or(
                "No OpenAI API key: add one in Settings → AI analysis, or set OPENAI_API_KEY.",
            )?;
            let body = json!({
                "model": model,
                "messages": [{"role": "system", "content": SYSTEM}, {"role": "user", "content": user}],
                "response_format": {"type": "json_schema", "json_schema": {"name": "signal_analysis", "strict": true, "schema": schema()}}
            });
            let resp: Value = send(
                http.post("https://api.openai.com/v1/chat/completions")
                    .bearer_auth(key)
                    .json(&body),
            )?;
            resp["choices"][0]["message"]["content"]
                .as_str()
                .ok_or("OpenAI returned no content")?
                .to_string()
        }
        Provider::Ollama => {
            let base = if cfg.ollama_url.trim().is_empty() {
                "http://localhost:11434"
            } else {
                cfg.ollama_url.trim().trim_end_matches('/')
            };
            let body = json!({
                "model": model,
                "stream": false,
                "format": schema(),
                "messages": [{"role": "system", "content": SYSTEM}, {"role": "user", "content": user}]
            });
            let resp: Value = send(http.post(format!("{base}/api/chat")).json(&body))
                .map_err(|e| format!("{e} (is Ollama running at {base}?)"))?;
            resp["message"]["content"]
                .as_str()
                .ok_or("Ollama returned no content")?
                .to_string()
        }
    };
    parse(&text)
}

#[cfg(target_arch = "wasm32")]
pub fn analyse(_: &Config, _: f64, _: &Value) -> Result<Analysis, String> {
    // shortcut: no HTTP client in the browser build yet; use fetch() via web-sys when the web app gets AI analysis.
    Err("AI analysis is not available in the browser yet.".into())
}

#[cfg(not(target_arch = "wasm32"))]
fn send(req: reqwest::blocking::RequestBuilder) -> Result<Value, String> {
    let resp = req
        .send()
        .map_err(|e| format!("could not reach the AI service: {e}"))?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .map_err(|e| format!("unreadable reply ({status}): {e}"))?;
    if !status.is_success() {
        let msg = body["error"]["message"]
            .as_str()
            .or(body["error"].as_str())
            .unwrap_or("unknown error");
        return Err(format!("{status}: {msg}"));
    }
    Ok(body)
}

/// Parses the model's JSON answer (tolerating a ```json fence from looser providers).
pub fn parse(text: &str) -> Result<Analysis, String> {
    let t = text.trim();
    let t = t
        .strip_prefix("```json")
        .or_else(|| t.strip_prefix("```"))
        .unwrap_or(t);
    let t = t.strip_suffix("```").unwrap_or(t).trim();
    let mut a: Analysis = serde_json::from_str(t)
        .map_err(|e| format!("the model's answer was not in the expected form: {e}"))?;
    if !DECODERS.contains(&a.suggested_decoder.as_str()) {
        a.suggested_decoder = "none".into();
    }
    a.confidence = a.confidence.clamp(0.0, 1.0);
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 36-bit pulse-distance frame sent three times reads back as one frame seen three times.
    #[test]
    fn bit_frames_of_a_repeated_pulse_distance_frame() {
        let mut p = Vec::new();
        for _ in 0..3 {
            for i in (0..36).rev() {
                p.extend([485, if 0xE7AF3AF31u64 >> i & 1 == 1 { 1926 } else { 945 }]);
            }
            p.extend([485, 3900]);
        }
        let f = bit_frames(&p);
        assert_eq!(f["frames"][0]["hex_msb_first"], "E7AF3AF31", "{f}");
        assert_eq!(f["frames"][0]["times_seen"], 3, "{f}");
        assert!(f["how"].as_str().unwrap().starts_with("pulse-distance"));
        // Pulse-width: 300/900 µs marks.
        let p: Vec<u64> = (0..24).flat_map(|i| if 0xA5F0F1u32 >> (23 - i) & 1 == 1 { [900, 300] } else { [300, 900] }).chain([300, 9000]).collect();
        assert_eq!(bit_frames(&p)["frames"][0]["hex_msb_first"], "A5F0F10", "{}", bit_frames(&p));
    }

    #[test]
    fn parses_fenced_answer_and_sanitises() {
        let a = parse(
            "```json\n{\"modulation\":\"OOK\",\"confidence\":1.4,\"symbol_rate_baud\":2857,\"encoding\":\"PWM\",\
             \"likely_protocols\":[{\"name\":\"EV1527\",\"why\":\"350/1050 µs marks\"}],\"suggested_decoder\":\"telepathy\",\
             \"suggested_bandwidth_hz\":null,\"explanation\":\"A remote.\",\"next_steps\":[]}\n```",
        )
        .unwrap();
        assert_eq!(a.modulation, "OOK");
        assert_eq!(a.confidence, 1.0);
        assert_eq!(a.suggested_decoder, "none");
        assert_eq!(a.likely_protocols[0].name, "EV1527");
    }

    /// Strict structured output (Claude and OpenAI) refuses a schema unless every object, nested
    /// ones too, has additionalProperties false and lists all its properties as required.
    #[test]
    fn schema_is_strict_at_every_level() {
        fn walk(v: &Value, path: &str) {
            if v["type"] == "object" {
                assert_eq!(v["additionalProperties"], false, "{path}: additionalProperties must be false");
                let req: Vec<&str> = v["required"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                for (k, sub) in v["properties"].as_object().into_iter().flatten() {
                    assert!(req.contains(&k.as_str()), "{path}.{k} must be required");
                    walk(sub, &format!("{path}.{k}"));
                }
            }
            for key in ["items"] {
                if !v[key].is_null() {
                    walk(&v[key], &format!("{path}[]"));
                }
            }
            for alt in v["anyOf"].as_array().into_iter().flatten() {
                walk(alt, path);
            }
        }
        walk(&schema(), "answer");
    }

    /// An answer with a decoding reads into the field table the app shows.
    #[test]
    fn parses_a_decoding() {
        let a = parse(r#"{"modulation":"OOK","confidence":0.8,"symbol_rate_baud":null,"encoding":"PPM",
            "likely_protocols":[],"suggested_decoder":"ism","suggested_bandwidth_hz":null,"explanation":"A sensor.",
            "next_steps":[],"decoding":{"frame_bits":36,"summary":"sensor E7A, -19.8 °C, 49 %",
            "fields":[{"name":"ID","bits":"0–11","raw":"E7A","value":"0xE7A"},{"name":"Temperature","bits":"12–23","raw":"F3A","value":"-19.8 °C"}],
            "checks":"fixed nibble 0xF at bits 24–27 in every frame"}}"#).unwrap();
        let d = a.decoding.expect("decoding");
        assert_eq!(d.frame_bits, Some(36.0));
        assert_eq!(d.fields[1].value, "-19.8 °C");
        // Older answers without it still parse.
        assert!(parse(r#"{"modulation":"AM","confidence":0.5,"symbol_rate_baud":null,"encoding":"","likely_protocols":[],"suggested_decoder":"am","suggested_bandwidth_hz":null,"explanation":"","next_steps":[]}"#).unwrap().decoding.is_none());
    }

    /// Live: asks Claude to decode a known 433 MHz sensor frame. Costs one request; run with
    /// `ANTHROPIC_API_KEY=… cargo test -p sdr-ai -- --ignored --nocapture live_claude`.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "network and an API key"]
    fn live_claude_decodes_a_sensor_frame() {
        let mut p = Vec::new();
        for _ in 0..3 {
            for i in (0..36).rev() {
                p.extend([485u64, if 0xE7AF3AF31u64 >> i & 1 == 1 { 1926 } else { 945 }]);
            }
            p.extend([485, 3900]);
        }
        let m = json!({"source": "an undecoded burst from a 433 MHz ISM receiver", "pulses_us": p, "times_heard": 3});
        let cfg = Config { api_key: std::env::var("ANTHROPIC_API_KEY").expect("set ANTHROPIC_API_KEY"), ..Default::default() };
        let a = analyse(&cfg, 433.92e6, &m).expect("answer");
        println!("{}", serde_json::to_string_pretty(&a).unwrap());
        let d = a.decoding.expect("the model returned no decoding");
        assert!(d.frame_bits.is_some_and(|n| (30.0..=40.0).contains(&n)), "frame length {:?}", d.frame_bits);
        assert!(!d.fields.is_empty());
    }

    #[test]
    fn schema_lists_every_field() {
        let s = schema();
        let req: Vec<&str> = s["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for k in s["properties"].as_object().unwrap().keys() {
            assert!(
                req.contains(&k.as_str()),
                "{k} must be required for strict structured output"
            );
        }
    }

    #[test]
    fn key_falls_back_to_env_name() {
        let c = Config {
            provider: Provider::Ollama,
            ..Default::default()
        };
        assert!(c.key().is_none());
        assert_eq!(Config::default().model(), "claude-opus-5-5");
    }
}
