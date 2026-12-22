//! gqrx-compatible rigctl remote control (the text protocol Hamlib's `rigctld` speaks, as gqrx
//! documents it in `remote-control.txt`). Pure: `Rig` follows the session's `Event`s and turns each
//! command line into a reply plus the `Command`s to send. `net` adds a std TCP listener.
//!
//! One `Rig` controls one radio channel (VFO): the one chosen with `select`, else the lowest id.

#[cfg(not(target_arch = "wasm32"))]
pub mod net;

use sdr_ch_radio::Mode;
use sdr_core::{Command, Event};
use serde_json::Value;
use std::collections::BTreeMap;

pub const DEFAULT_PORT: u16 = 7356;
const OK: &str = "RPRT 0\n";
const FAIL: &str = "RPRT 1\n";
/// Squelch level reported when squelch is off; setting it at or below this turns squelch off.
const SQL_OFF: f64 = -150.0;

/// What a client asked for besides a reply.
#[derive(Debug, Default, PartialEq)]
pub struct Reply {
    pub text: String,
    pub commands: Vec<Command>,
    /// The client sent `q`: close the connection.
    pub close: bool,
}

#[derive(Debug, Default)]
pub struct Rig {
    center: f64,
    rate: f64,
    running: bool,
    /// Radio channels: id → (offset, settings).
    channels: BTreeMap<u32, (f64, Value)>,
    selected: Option<u32>,
    level_db: BTreeMap<u32, f64>,
    device_settings: Value,
    /// Volume to restore on unmute.
    muted: BTreeMap<u32, f64>,
    recording: bool,
    iq_recording: bool,
    lnb_lo: f64,
    /// The latest RDS of each radio channel (WFM channels decode it all the time).
    rds: BTreeMap<u32, Value>,
}

impl Rig {
    pub fn new() -> Self {
        Self::default()
    }

    /// Control this channel instead of the lowest-numbered radio channel.
    pub fn select(&mut self, id: Option<u32>) {
        self.selected = id;
    }

    /// What the clients ask for, as gqrx reads them: a sound recording between `AOS`/`U RECORD 1`
    /// and `LOS`/`U RECORD 0`, an I/Q recording between `U IQRECORD 1` and `U IQRECORD 0`.
    pub fn recording(&self) -> (bool, bool) {
        (self.recording, self.iq_recording)
    }

    /// The recordings actually running, so `u RECORD` and `u IQRECORD` answer the truth.
    pub fn set_recording(&mut self, sound: bool, iq: bool) {
        (self.recording, self.iq_recording) = (sound, iq);
    }

    /// Feed every session event here so replies reflect the current state.
    pub fn update(&mut self, e: &Event) {
        match e {
            Event::FrequencyChanged { hz } => {
                self.center = *hz;
                self.rds.clear(); // another station
            }
            Event::SampleRateChanged { hz } => self.rate = *hz,
            Event::Running(on) => self.running = *on,
            Event::DeviceCaps { settings, .. } => self.device_settings = settings.clone(),
            Event::ChannelAdded {
                id,
                plugin,
                offset_hz,
                settings,
            } if plugin == "radio" => _ = self.channels.insert(*id, (*offset_hz, settings.clone())),
            Event::ChannelOffset { id, offset_hz } => {
                self.rds.remove(id);
                _ = self.channels.get_mut(id).map(|c| c.0 = *offset_hz)
            }
            Event::ChannelSettings { id, settings } => {
                _ = self.channels.get_mut(id).map(|c| c.1 = settings.clone())
            }
            Event::ChannelRemoved { id } => {
                self.channels.remove(id);
                self.level_db.remove(id);
                self.rds.remove(id);
            }
            Event::DeviceClosed => {
                *self = Self {
                    selected: self.selected,
                    lnb_lo: self.lnb_lo,
                    ..Self::default()
                }
            }
            Event::Plugin(p) if p.kind == "rds" => _ = self.rds.insert(p.source, p.payload.clone()),
            Event::Plugin(p) if p.kind == "level" => {
                _ = p.payload["db"]
                    .as_f64()
                    .map(|db| self.level_db.insert(p.source, db))
            }
            _ => {}
        }
    }

    fn channel(&self) -> Option<u32> {
        self.selected
            .filter(|id| self.channels.contains_key(id))
            .or_else(|| self.channels.keys().next().copied())
    }

    fn settings(&self) -> Option<&Value> {
        self.channel().map(|id| &self.channels[&id].1)
    }

    /// Changes fields of the channel's settings. Applied locally at once, so a second command
    /// before the session's echo does not undo the first.
    fn set_fields(&mut self, fields: &[(&str, Value)]) -> Option<Command> {
        let id = self.channel()?;
        let settings = &mut self.channels.get_mut(&id)?.1;
        for (k, v) in fields {
            settings[*k] = v.clone();
        }
        Some(Command::SetChannelSettings {
            id,
            settings: settings.clone(),
        })
    }

    fn frequency(&self) -> f64 {
        self.center + self.channel().map_or(0.0, |id| self.channels[&id].0) + self.lnb_lo
    }

    fn tune(&mut self, hz: f64) -> Vec<Command> {
        let hz = hz - self.lnb_lo;
        match self.channel() {
            Some(id) if (hz - self.center).abs() < self.rate * 0.45 => {
                self.channels.get_mut(&id).expect("selected").0 = hz - self.center;
                vec![Command::SetChannelOffset {
                    id,
                    offset_hz: hz - self.center,
                }]
            }
            // Out of view: move the receiver so the station keeps its offset.
            Some(id) => vec![Command::SetFrequency {
                hz: hz - self.channels[&id].0,
            }],
            None => vec![Command::SetFrequency { hz }],
        }
    }

    /// Writable gains: `<NAME>_GAIN` → device setting key.
    fn gains(&self) -> Vec<(String, String)> {
        let Some(obj) = self.device_settings.as_object() else {
            return Vec::new();
        };
        obj.iter()
            .filter(|(k, v)| {
                k.ends_with("_db") && k.as_str() != "gains_db" && (v.is_number() || v.is_null())
            })
            .map(|(k, _)| {
                (
                    if k == "gain_db" {
                        "LNA".to_string()
                    } else {
                        k.trim_end_matches("_db").to_uppercase()
                    },
                    k.clone(),
                )
            })
            .collect()
    }

    /// Runs one command line and returns the reply (newline-terminated) and the commands to send.
    pub fn execute(&mut self, line: &str) -> Reply {
        let mut r = Reply::default();
        let mut words = line.split_whitespace();
        let Some(cmd) = words.next() else { return r };
        let args: Vec<&str> = words.collect();
        let arg = |i: usize| args.get(i).copied();
        let num = |i: usize| {
            arg(i)
                .and_then(|a| a.parse::<f64>().ok())
                .filter(|v| v.is_finite())
        };
        let flag = |i: usize| arg(i).and_then(|a| a.parse::<i64>().ok()).map(|v| v != 0);
        let text = match (cmd, arg(0)) {
            ("f" | "\\get_freq", _) => format!("{:.0}\n", self.frequency()),
            ("F" | "\\set_freq", _) => match num(0) {
                Some(hz) => {
                    r.commands = self.tune(hz);
                    OK.into()
                }
                None => FAIL.into(),
            },
            ("m" | "\\get_mode", _) => match self.settings() {
                Some(s) => format!(
                    "{}\n{:.0}\n",
                    s["mode"].as_str().and_then(mode_token).unwrap_or("FM"),
                    s["bandwidth_hz"].as_f64().unwrap_or(0.0)
                ),
                None => FAIL.into(),
            },
            ("M" | "\\set_mode", Some("?")) => "AM FM WFM DSB USB LSB CW\n".into(),
            ("M" | "\\set_mode", Some(token)) => match parse_mode(token) {
                Some(mode) => {
                    let bw = match num(1) {
                        Some(b) if b > 0.0 => b,
                        Some(b) if b < 0.0 => self
                            .settings()
                            .and_then(|s| s["bandwidth_hz"].as_f64())
                            .unwrap_or(mode.default_bandwidth()),
                        _ => mode.default_bandwidth(),
                    };
                    self.set_fields(&[
                        ("mode", serde_json::to_value(mode).expect("mode")),
                        ("bandwidth_hz", bw.into()),
                    ])
                    .map_or(FAIL.into(), |c| {
                        r.commands.push(c);
                        OK.into()
                    })
                }
                None => FAIL.into(),
            },
            ("l" | "\\get_level", Some("?")) => format!(
                "SQL STRENGTH AF{}\n",
                self.gains()
                    .iter()
                    .map(|(n, _)| format!(" {n}_GAIN"))
                    .collect::<String>()
            ),
            ("L" | "\\set_level", Some("?")) => format!(
                "SQL AF{}\n",
                self.gains()
                    .iter()
                    .map(|(n, _)| format!(" {n}_GAIN"))
                    .collect::<String>()
            ),
            ("l" | "\\get_level", Some(name)) => self
                .get_level(name)
                .map_or(FAIL.into(), |v| format!("{v:.1}\n")),
            ("L" | "\\set_level", Some(name)) => match num(1).and_then(|v| self.set_level(name, v))
            {
                Some(c) => {
                    r.commands.push(c);
                    OK.into()
                }
                None => FAIL.into(),
            },
            ("u" | "\\get_func", Some(name)) => match name {
                "DSP" => format!("{}\n", self.running as u8),
                "MUTE" => format!(
                    "{}\n",
                    self.channel()
                        .is_some_and(|id| self.muted.contains_key(&id)) as u8
                ),
                "RECORD" => format!("{}\n", self.recording as u8),
                "IQRECORD" => format!("{}\n", self.iq_recording as u8),
                "RDS" => format!("{}\n", self.settings().is_some_and(|s| s["mode"] == "Wfm") as u8),
                _ => FAIL.into(),
            },
            ("U" | "\\set_func", Some(name)) => match (name, flag(1)) {
                ("DSP", Some(on)) => {
                    r.commands.push(Command::SetRunning(on));
                    OK.into()
                }
                ("MUTE", Some(on)) => self.mute(on).map_or(FAIL.into(), |c| {
                    r.commands.extend(c);
                    OK.into()
                }),
                ("RECORD", Some(on)) => {
                    self.recording = on;
                    OK.into()
                }
                ("IQRECORD", Some(on)) => {
                    self.iq_recording = on;
                    OK.into()
                }
                // RDS runs whenever the channel is WFM: switching it on there is a no-op, elsewhere it cannot.
                ("RDS", Some(on)) if !on || self.settings().is_some_and(|s| s["mode"] == "Wfm") => OK.into(),
                _ => FAIL.into(),
            },
            ("p", Some(name @ ("RDS_PI" | "RDS_PS_NAME" | "RDS_RADIOTEXT"))) => {
                let rds = self.channel().and_then(|id| self.rds.get(&id));
                let field = |k: &str| rds.and_then(|r| r[k].as_str()).unwrap_or("");
                match name {
                    "RDS_PI" => format!("{}\n", Some(field("pi")).filter(|p| !p.is_empty()).unwrap_or("0000")),
                    "RDS_PS_NAME" => format!("{}\n", field("ps")),
                    _ => format!("{}\n", field("rt")),
                }
            }
            ("AOS", _) => {
                self.recording = true;
                OK.into()
            }
            ("LOS", _) => {
                self.recording = false;
                OK.into()
            }
            ("LNB_LO", None) => format!("{:.0}\n", self.lnb_lo),
            ("LNB_LO", Some(_)) => num(0).map_or(FAIL.into(), |hz| {
                self.lnb_lo = hz;
                OK.into()
            }),
            ("_" | "\\get_info", _) => format!("RustSDR {}\n", env!("CARGO_PKG_VERSION")),
            ("q" | "Q", _) => {
                r.close = true;
                String::new()
            }
            ("\\chk_vfo", _) => "0\n".into(),
            ("\\dump_state", _) => DUMP_STATE.into(),
            ("\\get_powerstat", _) => "1\n".into(),
            ("v" | "\\get_vfo", _) => "VFOA\n".into(),
            ("V" | "\\set_vfo" | "S" | "\\set_split_vfo", _) => OK.into(),
            ("s" | "\\get_split_vfo", _) => "0\nVFOA\n".into(),
            _ => FAIL.into(),
        };
        r.text = text;
        r
    }

    fn get_level(&self, name: &str) -> Option<f64> {
        let s = self.settings();
        match name {
            "STRENGTH" => Some(
                self.channel()
                    .and_then(|id| self.level_db.get(&id).copied())
                    .unwrap_or(SQL_OFF),
            ),
            "SQL" => Some(s?["squelch_db"].as_f64().unwrap_or(SQL_OFF)),
            "AF" => {
                let vol = self
                    .channel()
                    .and_then(|id| self.muted.get(&id).copied())
                    .or_else(|| s?["volume"].as_f64())?;
                Some(if vol > 0.0 { 20.0 * vol.log10() } else { -80.0 })
            }
            _ => {
                let key = self.gain_key(name)?;
                Some(self.device_settings[&key].as_f64().unwrap_or(0.0))
            }
        }
    }

    fn set_level(&mut self, name: &str, v: f64) -> Option<Command> {
        match name {
            "SQL" => self.set_fields(&[(
                "squelch_db",
                if v <= SQL_OFF { Value::Null } else { v.into() },
            )]),
            "AF" => {
                // The radio's volume is linear 0–2, i.e. at most +6 dB.
                let vol = 10f64.powf(v / 20.0).clamp(0.0, 2.0);
                let id = self.channel()?;
                if let Some(saved) = self.muted.get_mut(&id) {
                    *saved = vol;
                    return None;
                }
                self.set_fields(&[("volume", vol.into())])
            }
            _ => {
                let key = self.gain_key(name)?;
                self.device_settings[&key] = v.into();
                Some(Command::SetDeviceSettings(self.device_settings.clone()))
            }
        }
    }

    fn gain_key(&self, name: &str) -> Option<String> {
        let name = name.strip_suffix("_GAIN")?;
        self.gains()
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, k)| k)
    }

    fn mute(&mut self, on: bool) -> Option<Option<Command>> {
        let id = self.channel()?;
        Some(match (on, self.muted.contains_key(&id)) {
            (true, false) => {
                let vol = self.settings()?["volume"].as_f64().unwrap_or(1.0);
                self.muted.insert(id, vol);
                self.set_fields(&[("volume", 0.0.into())])
            }
            (false, true) => {
                let vol = self.muted.remove(&id)?;
                self.set_fields(&[("volume", vol.into())])
            }
            _ => None,
        })
    }
}

/// Our modes as Hamlib mode tokens.
fn mode_token(serialized: &str) -> Option<&'static str> {
    Some(match serialized {
        "Wfm" => "WFM",
        "Nfm" => "FM",
        "Am" => "AM",
        "Dsb" => "DSB",
        "Usb" => "USB",
        "Lsb" => "LSB",
        "Cw" => "CW",
        _ => return None,
    })
}

fn parse_mode(token: &str) -> Option<Mode> {
    Some(match token.to_ascii_uppercase().as_str() {
        "WFM" | "WFM_ST" | "WFM_ST_OIRT" => Mode::Wfm,
        "FM" | "NFM" => Mode::Nfm,
        "AM" | "AMS" => Mode::Am,
        "DSB" => Mode::Dsb,
        "USB" => Mode::Usb,
        "LSB" => Mode::Lsb,
        "CW" | "CWU" | "CWL" | "CWR" => Mode::Cw,
        _ => return None,
    })
}

/// Hamlib NET rigctl state block, protocol 0. Field order (one per line): protocol version, rig
/// model (2 = NET rigctl), ITU region, RX ranges (start end modes low_power high_power vfo ant)
/// ended by seven zeros, TX ranges likewise, tuning steps (modes step) ended by `0 0`, filters
/// (modes width) ended by `0 0`, max RIT, max XIT, max IF shift, announces, preamps, attenuators,
/// then get/set func, level and parm masks. Mode mask bits: AM 1, CW 2, USB 4, LSB 8, FM 0x20, WFM 0x40.
const DUMP_STATE: &str = "0\n2\n2\n\
0.000000 6000000000.000000 0x6f -1 -1 0x3 0x0\n0 0 0 0 0 0 0\n0 0 0 0 0 0 0\n\
0x6f 1\n0 0\n\
0x40 200000\n0x20 12500\n0x1 10000\n0xc 2800\n0x2 500\n0 0\n\
0\n0\n0\n0\n\n\n\
0x0\n0x0\n0x40000020\n0x20\n0x0\n0x0\n";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rig() -> Rig {
        let mut r = Rig::new();
        r.update(&Event::FrequencyChanged { hz: 100e6 });
        r.update(&Event::SampleRateChanged { hz: 2.048e6 });
        r.update(&Event::DeviceCaps {
            sample_rates: vec![],
            settings: json!({"gain_db": 20.0, "gains_db": [0.0], "ppm": 0}),
            frequency_ranges: vec![],
        });
        r.update(&Event::ChannelAdded { id: 3, plugin: "radio".into(), offset_hz: 200e3, settings: json!({"mode": "Wfm", "bandwidth_hz": 200000.0, "volume": 1.0, "squelch_db": null}) });
        r
    }

    #[test]
    fn rds_from_the_radio_channel() {
        let mut r = rig();
        let ask = |r: &mut Rig, l: &str| r.execute(l).text;
        assert_eq!(ask(&mut r, "u RDS"), "1\n");
        assert_eq!(ask(&mut r, "U RDS 1"), "RPRT 0\n");
        assert_eq!(ask(&mut r, "p RDS_PI"), "0000\n");
        let rds = sdr_core::PluginEvent { source: 3, kind: "rds".into(), payload: json!({"pi": "D3A2", "ps": "P3", "rt": "Morgenradio"}) };
        r.update(&Event::Plugin(rds));
        assert_eq!(ask(&mut r, "p RDS_PI"), "D3A2\n");
        assert_eq!(ask(&mut r, "p RDS_PS_NAME"), "P3\n");
        assert_eq!(ask(&mut r, "p RDS_RADIOTEXT"), "Morgenradio\n");
        r.update(&Event::FrequencyChanged { hz: 99e6 });
        assert_eq!(ask(&mut r, "p RDS_PS_NAME"), "\n");
    }

    #[test]
    fn frequency_and_tuning() {
        let mut r = rig();
        assert_eq!(r.execute("f").text, "100200000\n");
        let rep = r.execute("F 100500000");
        assert_eq!(
            (rep.text.as_str(), rep.commands),
            (
                OK,
                vec![Command::SetChannelOffset {
                    id: 3,
                    offset_hz: 500e3
                }]
            )
        );
        assert_eq!(r.execute("f").text, "100500000\n");
        assert_eq!(
            r.execute("F 145000000").commands,
            vec![Command::SetFrequency { hz: 144.5e6 }]
        );
        assert_eq!(r.execute("F nope").text, FAIL);
    }

    #[test]
    fn mode_levels_and_funcs() {
        let mut r = rig();
        assert_eq!(r.execute("m").text, "WFM\n200000\n");
        let rep = r.execute("M USB 2400");
        assert_eq!(
            rep.commands,
            vec![Command::SetChannelSettings {
                id: 3,
                settings: json!({"mode": "Usb", "bandwidth_hz": 2400.0, "volume": 1.0, "squelch_db": null})
            }]
        );
        assert_eq!(r.execute("m").text, "USB\n2400\n");
        assert_eq!(r.execute("M FM").commands.len(), 1);
        assert_eq!(r.execute("m").text, "FM\n12500\n");
        assert_eq!(r.execute("M XYZ").text, FAIL);
        assert_eq!(r.execute("l SQL").text, "-150.0\n");
        r.execute("L SQL -60");
        assert_eq!(r.execute("l SQL").text, "-60.0\n");
        assert_eq!(r.execute("l AF").text, "0.0\n");
        r.update(&Event::Plugin(sdr_core::PluginEvent {
            source: 3,
            kind: "level".into(),
            payload: json!({"db": -42.5}),
        }));
        assert_eq!(r.execute("l STRENGTH").text, "-42.5\n");
        assert_eq!(r.execute("l ?").text, "SQL STRENGTH AF LNA_GAIN\n");
        assert_eq!(
            r.execute("L LNA_GAIN 30").commands,
            vec![Command::SetDeviceSettings(
                json!({"gain_db": 30.0, "gains_db": [0.0], "ppm": 0})
            )]
        );
        assert_eq!(
            r.execute("U MUTE 1").commands[0],
            Command::SetChannelSettings {
                id: 3,
                settings: json!({"mode": "Nfm", "bandwidth_hz": 12500.0, "volume": 0.0, "squelch_db": -60.0})
            }
        );
        assert_eq!(r.execute("u MUTE").text, "1\n");
        r.execute("U MUTE 0");
        assert_eq!(r.settings().unwrap()["volume"], 1.0);
        assert_eq!(
            r.execute("U DSP 1").commands,
            vec![Command::SetRunning(true)]
        );
        assert_eq!(r.execute("AOS").text, OK);
        assert_eq!(r.recording(), (true, false));
        assert_eq!(r.execute("u RECORD").text, "1\n");
        assert_eq!(r.execute("U IQRECORD 1").text, OK);
        assert_eq!((r.recording(), r.execute("u IQRECORD").text.as_str()), ((true, true), "1\n"));
        r.execute("LOS");
        r.set_recording(false, false);
        assert_eq!(r.execute("u IQRECORD").text, "0\n");
        assert!(r.execute("q").close);
        assert_eq!(r.execute("s").text, "0\nVFOA\n");
        assert!(r.execute("\\dump_state").text.starts_with("0\n2\n"));
        assert_eq!(r.execute("bogus").text, FAIL);
    }

    #[test]
    fn lnb_offset_shifts_reported_frequency() {
        let mut r = rig();
        r.execute("LNB_LO 9750000000");
        assert_eq!(r.execute("f").text, "9850200000\n");
        assert_eq!(
            r.execute("F 9850300000").commands,
            vec![Command::SetChannelOffset {
                id: 3,
                offset_hz: 300e3
            }]
        );
    }
}
