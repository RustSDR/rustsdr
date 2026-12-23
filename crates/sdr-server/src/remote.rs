//! `rustsdr remote`: control a running `rustsdr serve` over its HTTP API.

use crate::source::{parse_hz, parse_mode};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

#[derive(clap::Args)]
pub struct RemoteArgs {
    /// Server address as printed by `rustsdr serve`.
    #[arg(long, default_value = "http://127.0.0.1:8073")]
    server: String,
    /// The password token `rustsdr serve` printed (or set RUSTSDR_TOKEN).
    #[arg(long, env = "RUSTSDR_TOKEN")]
    token: Option<String>,
    /// Channel to act on (see `state`).
    #[arg(long, default_value_t = 1)]
    channel: u32,
    #[command(subcommand)]
    action: Action,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Show what the receiver is doing (`--json`: the raw state).
    State {
        /// Print the raw state as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Tune the channel to a frequency (the receiver follows if it is out of view).
    Tune { #[arg(value_parser = parse_hz)] freq: f64 },
    /// Move the receiver's centre frequency.
    Center { #[arg(value_parser = parse_hz)] freq: f64 },
    /// Demodulation: wfm, nfm, am, dsb, usb, lsb, cw.
    Mode { mode: String },
    /// Channel bandwidth.
    Bandwidth { #[arg(value_parser = parse_hz)] bw: f64 },
    /// Volume 0–2.
    Volume { volume: f32 },
    /// Squelch level in dBFS, or `off`.
    Squelch { #[arg(allow_hyphen_values = true)] level: String },
    /// Tuner gain in dB or `auto`.
    Gain { gain: String },
    Start,
    Stop,
    /// Send any command as JSON, e.g. '{"SetFftSize":4096}'.
    Send { json: String },
}

/// The state in a few lines: the radio, then one line per channel.
fn summary(s: &Value) -> String {
    let hz = |v: &Value| v.as_f64().map_or("?".into(), sdr_core::format_hz);
    let radio = s["device"]["label"].as_str().unwrap_or("no radio");
    let mut out = format!(
        "{radio}: {}, {}/s, {}{}",
        hz(&s["frequency_hz"]),
        hz(&s["sample_rate"]).replace("Hz", "S"),
        if s["running"] == true { "running" } else { "stopped" },
        if s["read_only"] == true { " (read-only)" } else { "" },
    );
    for c in s["channels"].as_array().into_iter().flatten() {
        let set = &c["settings"];
        let squelch = set["squelch_db"].as_f64().map_or("off".into(), |d| format!("{d:.0} dBFS"));
        out += &format!(
            "\nchannel {}: {} {} {} wide, volume {:.1}, squelch {squelch}",
            c["id"],
            hz(&c["frequency_hz"]),
            set["mode"].as_str().unwrap_or("?"),
            hz(&set["bandwidth_hz"]),
            set["volume"].as_f64().unwrap_or(0.0),
        );
    }
    out
}

pub fn run(a: RemoteArgs) -> Result<(), String> {
    let state = || -> Result<Value, String> { serde_json::from_str(&request(&a, "GET", "/api/state", "")?).map_err(|e| e.to_string()) };
    let channel_settings = || -> Result<(f64, Value), String> {
        let s = state()?;
        let ch = s["channels"].as_array().and_then(|c| c.iter().find(|c| c["id"] == a.channel)).ok_or(format!("no channel {}", a.channel))?;
        Ok((ch["offset_hz"].as_f64().unwrap_or(0.0), ch["settings"].clone()))
    };
    // Channel settings with some fields replaced.
    let set = |fields: &[(&str, Value)]| -> Result<Value, String> {
        let (_, mut settings) = channel_settings()?;
        for (k, v) in fields {
            settings[*k] = v.clone();
        }
        Ok(json!({ "SetChannelSettings": { "id": a.channel, "settings": settings } }))
    };
    let cmd = match &a.action {
        Action::State { json } => {
            let s = state()?;
            println!("{}", if *json { serde_json::to_string_pretty(&s).unwrap() } else { summary(&s) });
            return Ok(());
        }
        Action::Tune { freq } => {
            let s = state()?;
            let (center, rate) = (s["frequency_hz"].as_f64().unwrap_or(0.0), s["sample_rate"].as_f64().unwrap_or(0.0));
            if (freq - center).abs() < rate * 0.45 {
                json!({ "SetChannelOffset": { "id": a.channel, "offset_hz": freq - center } })
            } else {
                // Out of view: move the receiver so the station sits at the same offset.
                let (offset, _) = channel_settings()?;
                json!({ "SetFrequency": { "hz": freq - offset } })
            }
        }
        Action::Center { freq } => json!({ "SetFrequency": { "hz": freq } }),
        Action::Mode { mode } => {
            let m = parse_mode(mode)?;
            set(&[("mode", serde_json::to_value(m).unwrap()), ("bandwidth_hz", m.default_bandwidth().into())])?
        }
        Action::Bandwidth { bw } => set(&[("bandwidth_hz", (*bw).into())])?,
        Action::Volume { volume } => set(&[("volume", (*volume).into())])?,
        Action::Squelch { level } => {
            let v = if level == "off" { Value::Null } else { level.parse::<f64>().map_err(|_| "squelch is dBFS or off")?.into() };
            set(&[("squelch_db", v)])?
        }
        Action::Gain { gain } => {
            let mut settings = state()?["device_settings"].clone();
            if settings.get("gain_db").is_none() {
                return Err("set gain stages with: rustsdr remote send '{\"SetDeviceSettings\":{…}}'".into());
            }
            settings["gain_db"] = if gain == "auto" { Value::Null } else { gain.parse::<f64>().map_err(|_| "gain is dB or auto")?.into() };
            json!({ "SetDeviceSettings": settings })
        }
        Action::Start => json!({ "SetRunning": true }),
        Action::Stop => json!({ "SetRunning": false }),
        Action::Send { json } => serde_json::from_str(json).map_err(|e| format!("not JSON: {e}"))?,
    };
    request(&a, "POST", "/api/command", &cmd.to_string())?;
    Ok(())
}

/// Minimal HTTP/1.1 client: the server speaks plain HTTP (put HTTPS in front with a proxy).
// shortcut: http:// only; use an SSH tunnel or VPN to reach an HTTPS-proxied server, or add a TLS client.
fn request(a: &RemoteArgs, method: &str, path: &str, body: &str) -> Result<String, String> {
    let rest = a.server.strip_prefix("http://").ok_or("only http:// servers are supported (tunnel HTTPS through SSH or a VPN)")?;
    let host = rest.trim_end_matches('/');
    let mut s = TcpStream::connect(host).map_err(|e| format!("cannot reach {}: {e}", a.server))?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let auth = a.token.as_ref().map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).map_err(|e| e.to_string())?;
    let mut resp = String::new();
    s.read_to_string(&mut resp).map_err(|e| e.to_string())?;
    let (head, body) = resp.split_once("\r\n\r\n").unwrap_or((&resp, ""));
    let status: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    if !(200..300).contains(&status) {
        return Err(format!("server said {status}: {}", body.trim()));
    }
    Ok(body.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_summary() {
        let s = json!({
            "device": { "driver": "demo", "id": "", "label": "Demo radio" },
            "frequency_hz": 100e6, "sample_rate": 2.048e6, "running": true, "read_only": false,
            "channels": [{ "id": 1, "frequency_hz": 100.1e6, "settings": { "mode": "Wfm", "bandwidth_hz": 200e3, "volume": 1.0, "squelch_db": null } }],
        });
        assert_eq!(
            summary(&s),
            "Demo radio: 100 MHz, 2.048 MS/s, running\nchannel 1: 100.1 MHz Wfm 200 kHz wide, volume 1.0, squelch off"
        );
    }
}
