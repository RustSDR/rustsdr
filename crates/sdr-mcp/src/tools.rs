//! The tools: a table of names, descriptions and parameters, and what each one does to a [`Host`].

use crate::jobs::Jobs;
use crate::{Host, Live};
use sdr_ch_radio::{Mode, Settings as RadioSettings, presets};
use sdr_core::Command;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Tool {
    name: &'static str,
    desc: &'static str,
    /// (name, type, description); type is a JSON type, "T|null", or "string[]".
    params: &'static [(&'static str, &'static str, &'static str)],
    required: &'static [&'static str],
    /// Host feature it needs (see [`Host::features`]).
    needs: Option<&'static str>,
}

const fn t(
    name: &'static str,
    desc: &'static str,
    params: &'static [(&'static str, &'static str, &'static str)],
    required: &'static [&'static str],
) -> Tool {
    Tool {
        name,
        desc,
        params,
        required,
        needs: None,
    }
}

const CONFIG: (&str, &str, &str) = (
    "name",
    "string",
    "Configuration name: letters, digits, spaces, - and _",
);
const CHANNEL: (&str, &str, &str) = (
    "channel",
    "integer",
    "Receiver (channel) id from get_status; default: the first receiver",
);
const JOB: (&str, &str, &str) = ("job", "integer", "Job id returned by a start_* tool");

const TOOLS: &[Tool] = &[
    t(
        "list_devices",
        "List the SDR devices that can be opened (driver, id, label). The \"demo\" driver is a built-in virtual radio.",
        &[],
        &[],
    ),
    t(
        "open_device",
        "Open a device and start receiving. Also starts a receiver for listening. Use driver \"file\" to replay a recording from the RustSDR/Recordings folder.",
        &[
            (
                "driver",
                "string",
                "Driver from list_devices (rtlsdr, hackrf, demo), or \"file\" to replay a recording",
            ),
            (
                "id",
                "string",
                "Device id from list_devices (\"\" = first one); for \"file\", the recording's path or name from a recording job, e.g. mycap.cu8?rate=2400000&freq=100200000&fmt=cu8 (only files in the recordings folder are allowed)",
            ),
        ],
        &["driver"],
    ),
    t("close_device", "Close the open device.", &[], &[]),
    t(
        "start_radio",
        "Start pulling samples from the open device (spectrum, audio and decoders run).",
        &[],
        &[],
    ),
    t("stop_radio", "Pause the open device.", &[], &[]),
    t(
        "get_status",
        "Current state: device, running, centre frequency (Hz), sample rate (Hz), device settings (gain dB, ppm, bias tee…), receivers with frequency (Hz), mode, bandwidth (Hz), squelch (dBFS), signal level (dBFS) and RDS, running decoders and jobs.",
        &[],
        &[],
    ),
    t(
        "tune",
        "Tune a receiver: to an absolute frequency (Hz) or by steps, and/or change its mode, bandwidth, squelch or volume. Retunes the device when the frequency is outside the current view.",
        &[
            (
                "frequency_hz",
                "number",
                "Frequency to listen to, Hz (e.g. 100200000 for 100.2 MHz)",
            ),
            (
                "step",
                "integer",
                "Move this many tuning steps up (+) or down (-) instead",
            ),
            (
                "step_hz",
                "number",
                "Size of one step, Hz (default: usual channel spacing of the mode)",
            ),
            ("mode", "string", "wfm, nfm, am, dsb, usb, lsb or cw"),
            (
                "bandwidth_hz",
                "number",
                "Filter width, Hz (default: the mode's usual width)",
            ),
            (
                "squelch_db",
                "number|null",
                "Mute below this level, dBFS (e.g. -60); null = squelch off",
            ),
            ("volume", "number", "0 to 2"),
            CHANNEL,
        ],
        &[],
    ),
    t(
        "set_device_settings",
        "Change device settings. Only keys the device has are accepted (see device_settings in get_status).",
        &[
            ("gain_db", "number|null", "Tuner gain, dB; null = automatic"),
            ("ppm", "integer", "Frequency correction, parts per million"),
            (
                "direct_sampling",
                "integer",
                "RTL-SDR HF reception: 0 off, 1 I branch, 2 Q branch",
            ),
            ("converter_hz", "number", "Up/down-converter offset, Hz"),
            (
                "sample_rate_hz",
                "number",
                "Sample rate (view width), Hz; one of sample_rates_hz in get_status",
            ),
            ("settings", "object", "Any other device setting by name"),
        ],
        &[],
    ),
    t(
        "list_channels",
        "List the receivers and decoders running (id, kind, frequency Hz, mode, bandwidth Hz, level dBFS).",
        &[],
        &[],
    ),
    t(
        "add_channel",
        "Add another receiver (VFO) inside the current view.",
        &[
            ("frequency_hz", "number", "Frequency, Hz"),
            (
                "mode",
                "string",
                "wfm, nfm, am, dsb, usb, lsb or cw (default nfm)",
            ),
            ("bandwidth_hz", "number", "Filter width, Hz"),
        ],
        &["frequency_hz"],
    ),
    t(
        "remove_channel",
        "Remove a receiver or decoder channel.",
        &[("channel", "integer", "Channel id")],
        &["channel"],
    ),
    t(
        "analyse_antenna",
        "What is the antenna on a NanoVNA's port 1 for? Measures everything the analyser covers (a few seconds; it sends a weak test signal of a few µW) and returns where the antenna is tuned, its SWR, which common bands that covers, the kind of antenna it looks like and the same in plain words. Fails while the app's Antenna analyser tab has the NanoVNA connected.",
        &[],
        &[],
    ),
    t(
        "freedv_install",
        "Install the FreeDV digital voice decoder (the FreeDV project's librade) if it is not there yet: downloads its source from GitHub (about 46 MB, checked against a fixed SHA-256) and builds it on this computer with CMake and a C compiler (a minute or two). Returns where it is. Then add a channel with plugin `freedv` on a FreeDV frequency in USB, e.g. 14.236 MHz.",
        &[],
        &[],
    ),
    t(
        "identify_signal",
        "What could a signal be? Ranked candidates from the Signal Identification Wiki database (installed on request in RustSDR's Identify tab or with `rustsdr sigid download`), with why each matched.",
        &[
            ("frequency_hz", "number", "Centre frequency, Hz"),
            (
                "bandwidth_hz",
                "number",
                "Measured bandwidth, Hz (matches ±50 %)",
            ),
            (
                "acf_ms",
                "number",
                "Autocorrelation peak, ms (matches ±5 %)",
            ),
        ],
        &["frequency_hz"],
    ),
    t(
        "analyze_signal",
        "Measure a signal automatically (no AI, no database): modulation guess (OOK/ASK, FSK, AM, FM, PSK, carrier…), occupied bandwidth, SNR, symbol rate, FSK shift, duty cycle, burst/frame timing, peaks, and coarse likely-type candidates from the band and features. Feed its bandwidth_hz and acf_ms to identify_signal for database matches. Signal must be in the current view; tune there first.",
        &[
            ("frequency_hz", "number", "Centre frequency to analyse, Hz"),
            ("bandwidth_hz", "number", "Width to analyse around it, Hz (default 50000)"),
            ("capture_ms", "number", "How long to capture before measuring, ms (default 1500)"),
        ],
        &["frequency_hz"],
    ),
    t(
        "passive_radar",
        "Passive radar on a two-receiver recording in ~/RustSDR/Recordings (made with `rustsdr record --coherent …`, a .cf32 file with its .json sidecar): cancels the direct signal and lists echoes per processing interval: bistatic range and Doppler, or Doppler only. Offline; it does not use the radio.",
        &[
            ("name", "string", "The recording's file name (or path) inside ~/RustSDR/Recordings, e.g. fm.cf32"),
            ("reference", "integer", "Channel pointed at the transmitter (default 0)"),
            ("surveillance", "integer", "Channel pointed at the area to watch (default 1)"),
            ("doppler_only", "boolean", "Doppler (speed) only, no range: faster, and works when the range is unreliable (default false)"),
            ("cpi_s", "number", "Seconds per processing interval (default 1)"),
            ("max_range_km", "number", "Largest bistatic range to search, km (default 100)"),
            ("threshold_db", "number", "Detection threshold above the local noise, dB (default 13)"),
            ("max_intervals", "integer", "Most intervals to process (default 30, max 600)"),
        ],
        &["name"],
    ),
    t(
        "radioid_lookup",
        "Who is a DMR or NXDN radio ID? Looks it up in the offline RadioID.net directory (downloaded on request in RustSDR or with `rustsdr radioid download`). Resolves ids seen in read_events.",
        &[
            ("id", "integer", "The radio ID (a DMR or NXDN subscriber number)"),
            ("protocol", "string", "DMR or NXDN; omit to try both"),
        ],
        &["id"],
    ),
    t(
        "licence_lookup",
        "Who is licensed on a frequency? Searches the offline licence registers downloaded in RustSDR or with `rustsdr licences download <country>` (USA, Canada, Finland). Returns licensee, service and town.",
        &[
            ("frequency_hz", "number", "Frequency to look up, Hz"),
            ("tolerance_hz", "number", "Match within ± this many Hz (default 12500)"),
            ("country", "string", "Only this register: us, ca or fi"),
            ("limit", "integer", "Most results (default 20)"),
        ],
        &["frequency_hz"],
    ),
    t(
        "search_presets",
        "Search the band plan / well-known channels (airband, marine, PMR446, amateur, broadcast…) by words. Optionally tune to the first match.",
        &[
            (
                "query",
                "string",
                "Words to match in name, group, note or MHz, e.g. \"marine 16\"",
            ),
            ("group", "string", "Only this group, e.g. Airband"),
            ("limit", "integer", "Most results (default 20)"),
            (
                "tune",
                "boolean",
                "Tune the first receiver to the first match",
            ),
        ],
        &[],
    ),
    t(
        "get_spectrum",
        "Snapshot of the power spectrum (dB per bin, lowest frequency first, max-pooled) with the noise floor and the strongest peaks.",
        &[
            (
                "bins",
                "integer",
                "Number of values (default 256, max 4096)",
            ),
            (
                "from_hz",
                "number",
                "Start of the range, Hz (default: whole view)",
            ),
            ("to_hz", "number", "End of the range, Hz"),
        ],
        &[],
    ),
    t(
        "list_signals",
        "Signals in the current view: centre frequency (Hz), width (Hz) and peak level (dB) of everything above the noise floor.",
        &[(
            "threshold_db",
            "number",
            "dB above the noise floor (default 10)",
        )],
        &[],
    ),
    t(
        "list_decoders",
        "Decoders that can be started (ADS-B aircraft, AIS ships, 433/868 MHz devices, pagers, digital voice metadata, JS8, FT8, WSPR, APRS, weather satellites…), with their usual frequencies.",
        &[],
        &[],
    ),
    t(
        "start_decoder",
        "Start a decoder next to the receiver. Results appear in read_events under the decoder's kind. RDS needs no decoder: tune a wfm receiver to an FM station.",
        &[
            ("decoder", "string", "Decoder id from list_decoders"),
            (
                "band",
                "integer",
                "Index of one of its usual frequencies (list_decoders); tunes there",
            ),
            ("frequency_hz", "number", "Or tune here, Hz"),
            ("settings", "object", "Decoder settings (advanced)"),
        ],
        &["decoder"],
    ),
    t(
        "stop_decoder",
        "Stop a decoder (or all).",
        &[(
            "decoder",
            "string",
            "Decoder id; omit to stop every decoder",
        )],
        &[],
    ),
    t(
        "read_events",
        "What was received and decoded since a cursor: RDS, aircraft, ais, sonde (balloons), gnss (GPS/Galileo, own position ~1 km), ism, pager, digital/tetra (voice call metadata; encrypted calls only marked encrypted), gsm (broadcast cell info only; no identities), js8, ft8, wspr, aprs, acars, text (Morse), dab_ensemble, drm_station, error… Pass `next` back as `since` for only newer events.",
        &[
            (
                "since",
                "integer",
                "Cursor from the last call (default 0: everything kept)",
            ),
            (
                "kinds",
                "string[]",
                "Only these kinds, e.g. [\"rds\", \"aircraft\"]",
            ),
            ("limit", "integer", "Most events (default 100, max 1000)"),
        ],
        &[],
    ),
    t(
        "start_recording",
        "Record raw IQ from the device to a file in ~/RustSDR/Recordings. Receivers pause while it records. Returns a job id.",
        &[
            (
                "seconds",
                "number",
                "Length, seconds (default 10, max 3600)",
            ),
            ("format", "string", "cu8 (default), cs8, cs16 or cf32"),
            (
                "name",
                "string",
                "File name without folder (letters, digits, - _ .)",
            ),
        ],
        &[],
    ),
    t(
        "start_sweep",
        "Sweep a range wider than the view and measure its power spectrum (like rtl_power). Receivers pause meanwhile. Returns a job id; job_status gives start_hz, step_hz and dB per bin.",
        &[
            ("from_hz", "number", "Start, Hz"),
            ("to_hz", "number", "End, Hz"),
            ("bins", "integer", "FFT size per hop (default 256)"),
        ],
        &["from_hz", "to_hz"],
    ),
    t(
        "start_survey",
        "Find digital-voice carriers in a band and name their protocol (DMR, P25, NXDN…), DSD+-style. Sweeps from_hz..to_hz, listens briefly at each carrier, and returns frequency, protocol, colour code/NAC and level. Receivers pause meanwhile. Returns a job id; job_status gives the carriers. Receive only.",
        &[
            ("from_hz", "number", "Band start, Hz"),
            ("to_hz", "number", "Band end, Hz"),
            ("passes", "integer", "Sweeps to merge (default 1, max 10)"),
        ],
        &["from_hz", "to_hz"],
    ),
    t(
        "start_activity_monitor",
        "Watch a range for a while and log each transmission once: start, end, frequency (Hz), width (Hz), peak (dB). Receivers pause meanwhile. Returns a job id.",
        &[
            ("from_hz", "number", "Start, Hz"),
            ("to_hz", "number", "End, Hz"),
            (
                "seconds",
                "number",
                "How long to watch (default 60, max 3600)",
            ),
            (
                "threshold_db",
                "number",
                "dB above the noise floor (default 10)",
            ),
            (
                "rollup",
                "string",
                "Also return the whole range's activity per period: 1s, 1m or 1h (busy %, peak and mean dB, transmissions)",
            ),
        ],
        &["from_hz", "to_hz"],
    ),
    t(
        "start_calibration",
        "Measure the receiver's clock error (ppm) against GSM or LTE base stations (broadcast information only) and recommend a ppm setting. Receivers pause meanwhile. Returns a job id.",
        &[
            (
                "band",
                "string",
                "GSM900, EGSM (default), GSM850, DCS, PCS, or LTE (LTE needs frequency_hz)",
            ),
            (
                "frequency_hz",
                "number",
                "Measure this one carrier instead of scanning the band, Hz",
            ),
            ("seconds", "number", "Seconds per carrier (default 4)"),
            (
                "top",
                "integer",
                "Strongest carriers to measure (default 5)",
            ),
        ],
        &[],
    ),
    t(
        "job_status",
        "State of a job: waiting (another tool has the radio), running, done, stopped or failed, progress, and its result.",
        &[JOB],
        &["job"],
    ),
    t(
        "stop_job",
        "Stop a running job; the device goes back to the receivers.",
        &[JOB],
        &["job"],
    ),
    t(
        "radio_diagnostics",
        "Report (Markdown) on connected USB radios RustSDR cannot use yet, to help write a driver. Close the radio in other programs first.",
        &[(
            "all",
            "boolean",
            "Also list USB devices that do not look like radios",
        )],
        &[],
    ),
    Tool {
        needs: Some("transcript"),
        ..t(
            "get_transcript",
            "Speech-to-text of receivers being transcribed: time (Unix s), frequency (Hz), mode, text.",
            &[(
                "since",
                "number",
                "Only lines after this Unix time, seconds",
            )],
            &[],
        )
    },
    Tool {
        needs: Some("transcript"),
        ..t(
            "set_transcription",
            "Start or stop transcribing a receiver (needs a speech model, see Settings › Transcription).",
            &[CHANNEL, ("on", "boolean", "true to start, false to stop")],
            &["on"],
        )
    },
    Tool {
        needs: Some("transmit"),
        ..t(
            "transmit",
            "Prepare a JS8 or FT8/FT4 message for the user's transceiver on the dial frequency of the running JS8/FT8 decoder. Nothing is sent: the message is staged in RustSDR's transmit box and goes out only when the user presses Send there. Refused unless the user enabled \"Allow assistants to transmit\" and the band is allowed for their licence.",
            &[
                ("mode", "string", "js8, ft8 or ft4"),
                ("message", "string", "Text to send"),
                ("to", "string", "JS8: callsign to address"),
            ],
            &["mode", "message"],
        )
    },
    Tool {
        needs: Some("trunk"),
        ..t(
            "follow_trunk",
            "Follow trunked calls (DMR Tier III, Cap+, Con+, XPT, P25, NXDN) from the control channel the digital decoder is on (start_decoder digital first): each call is heard on its voice channel. Without `on`, only reports the system, site and the call followed now.",
            &[("on", "boolean", "true to follow calls, false to stay on the control channel; leave out to only report")],
            &[],
        )
    },
    Tool {
        needs: Some("configurations"),
        ..t(
            "list_configurations",
            "List the named configurations: every app setting (radios, tools, network, look) kept under a name, such as Portable or Home.",
            &[],
            &[],
        )
    },
    Tool {
        needs: Some("configurations"),
        ..t(
            "save_configuration",
            "Keep every app setting as it is now under a name; replaces a configuration with the same name.",
            &[CONFIG],
            &["name"],
        )
    },
    Tool {
        needs: Some("configurations"),
        ..t(
            "load_configuration",
            "Use a named configuration's settings now; the radio reopens with them. The assistant settings stay as they are.",
            &[CONFIG],
            &["name"],
        )
    },
    Tool {
        needs: Some("configurations"),
        ..t(
            "delete_configuration",
            "Forget a named configuration.",
            &[CONFIG],
            &["name"],
        )
    },
    Tool {
        needs: Some("tabs"),
        ..t(
            "list_tabs",
            "List the app's source tabs (each a radio or recording) and which is in front; tools act on the one in front.",
            &[],
            &[],
        )
    },
    Tool {
        needs: Some("tabs"),
        ..t(
            "switch_tab",
            "Bring a source tab to the front.",
            &[("tab", "integer", "Tab index from list_tabs")],
            &["tab"],
        )
    },
];

/// `tools/list`: the tools this host offers, with JSON Schemas.
pub(crate) fn list(features: &[&str]) -> Vec<Value> {
    TOOLS
        .iter()
        .filter(|t| t.needs.is_none_or(|n| features.contains(&n)))
        .map(|t| {
            let props: Map<String, Value> = t
                .params
                .iter()
                .map(|(name, ty, desc)| {
                    let schema = match *ty {
                        "string[]" => json!({ "type": "array", "items": { "type": "string" }, "description": desc }),
                        ty => match ty.split_once('|') {
                            Some((a, b)) => json!({ "type": [a, b], "description": desc }),
                            None => json!({ "type": ty, "description": desc }),
                        },
                    };
                    (name.to_string(), schema)
                })
                .collect();
            json!({ "name": t.name, "description": t.desc, "inputSchema": { "type": "object", "properties": props, "required": t.required } })
        })
        .collect()
}

fn num(a: &Value, k: &str) -> Option<f64> {
    a.get(k)?.as_f64()
}

fn need(a: &Value, k: &str) -> Result<f64, String> {
    num(a, k).ok_or(format!("{k} is required (a number)"))
}

fn text<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k)?.as_str()
}

/// Resolve a `file` device id (a path or bare name, optionally with a `?rate=&freq=&fmt=`
/// query) to an absolute path, refusing anything outside `dir`. Assistants may replay their
/// own recordings but never read other files on the machine.
fn within_recordings(dir: &std::path::Path, id: &str) -> Result<String, String> {
    let (path, query) = id.split_once('?').map_or((id, ""), |(p, q)| (p, q));
    // `join` keeps `path` as-is when it is already absolute.
    let full = dir.join(path).canonicalize().map_err(|e| format!("{path}: {e}"))?;
    let root = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
    if !full.starts_with(&root) {
        return Err(format!("only recordings inside {} can be opened", root.display()));
    }
    Ok(match query {
        "" => full.display().to_string(),
        q => format!("{}?{q}", full.display()),
    })
}

fn recording_path(id: &str) -> Result<String, String> {
    let dir = crate::jobs::recordings_dir().ok_or("no recordings folder on this system")?;
    within_recordings(&dir, id)
}

/// Polls the live state until `ok` holds or `secs` pass.
pub(crate) fn wait_for<H: Host + ?Sized>(h: &H, secs: f64, ok: impl Fn(&Live) -> bool) -> bool {
    // NaN or out of range would panic in from_secs_f64.
    let secs = if secs.is_finite() { secs.clamp(0.0, 600.0) } else { 0.0 };
    let (live, until) = (h.live(), Instant::now() + Duration::from_secs_f64(secs));
    loop {
        if ok(&live.lock().unwrap()) {
            return true;
        }
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Newest logged error after cursor `since`, if any.
fn error_since<H: Host + ?Sized>(h: &H, since: u64) -> Option<String> {
    let (e, _) = h
        .live()
        .lock()
        .unwrap()
        .events(since, &["error".into()], 1000);
    e.last()
        .and_then(|e| e["data"]["message"].as_str().map(str::to_string))
}

fn cursor<H: Host + ?Sized>(h: &H) -> u64 {
    h.live().lock().unwrap().seq()
}

pub(crate) fn parse_mode(s: &str) -> Result<Mode, String> {
    Mode::ALL
        .into_iter()
        .find(|m| format!("{m:?}").eq_ignore_ascii_case(s))
        .ok_or(format!(
            "unknown mode {s}; use wfm, nfm, am, dsb, usb, lsb or cw"
        ))
}

/// Usual channel spacing of a mode, Hz (as the app's tuning step).
fn mode_step(m: Mode) -> f64 {
    match m {
        Mode::Wfm => 100e3,
        Mode::Nfm => 12.5e3,
        Mode::Am => 5e3,
        Mode::Dsb => 1e3,
        Mode::Usb | Mode::Lsb | Mode::Cw => 100.0,
    }
}

pub(crate) fn open_device<H: Host + ?Sized>(h: &H, driver: &str, id: &str) -> Result<(), String> {
    let since = cursor(h);
    h.send(Command::OpenDevice {
        driver: driver.into(),
        id: id.into(),
    })?;
    if !wait_for(h, 5.0, |l| {
        l.device.as_ref().is_some_and(|d| d.driver == driver) && l.rate > 0.0
    }) {
        return Err(error_since(h, since).unwrap_or(format!("{driver} did not open")));
    }
    h.send(Command::SetRunning(true))?;
    let live = h.live();
    let l = live.lock().unwrap();
    if l.radio().is_none() {
        // As the app: broadcast FM in the FM band (and on the demo, whose FM station is +200 kHz off), else narrow FM.
        let demo = driver == "demo";
        let mode = if demo || (87.5e6..108e6).contains(&l.center_hz) {
            Mode::Wfm
        } else {
            Mode::Nfm
        };
        let settings = RadioSettings {
            mode,
            bandwidth_hz: mode.default_bandwidth(),
            ..Default::default()
        };
        h.send(Command::AddChannel {
            plugin: "radio".into(),
            offset_hz: if demo { 200e3 } else { 0.0 },
            settings: serde_json::to_value(settings).unwrap_or_default(),
        })?;
    }
    Ok(())
}

/// Moves receiver `id` to `hz`: within the view by its offset, else by retuning the device with
/// the receiver in the middle (as the app does). Returns the receiver's new offset.
fn tune_to<H: Host + ?Sized>(h: &H, id: Option<u32>, hz: f64) -> Result<f64, String> {
    let (center, rate, file, bw) = {
        let live = h.live();
        let l = live.lock().unwrap();
        let bw = id
            .and_then(|i| l.channels.get(&i))
            .and_then(|c| c.settings["bandwidth_hz"].as_f64())
            .unwrap_or(0.0);
        (
            l.center_hz,
            l.rate,
            l.device.as_ref().map(|d| d.driver == "file"),
            bw,
        )
    };
    let file = file.ok_or("no device is open; call open_device first")?;
    let off = hz - center;
    if off.abs() + bw / 2.0 < rate / 2.0 {
        if let Some(id) = id {
            h.send(Command::SetChannelOffset { id, offset_hz: off })?;
        }
        return Ok(off);
    }
    if file {
        return Err(format!(
            "{hz} Hz is outside this recording ({:.0}–{:.0} Hz)",
            center - rate / 2.0,
            center + rate / 2.0
        ));
    }
    h.send(Command::SetFrequency { hz })?;
    if let Some(id) = id {
        h.send(Command::SetChannelOffset { id, offset_hz: 0.0 })?;
    }
    Ok(0.0)
}

fn tune<H: Host + ?Sized>(h: &H, a: &Value) -> Result<Value, String> {
    let (id, offset, mut settings, center) = {
        let live = h.live();
        let l = live.lock().unwrap();
        let c = match a.get("channel").and_then(Value::as_u64) {
            Some(id) => l.channels.get(&(id as u32)).map(|c| (id as u32, c)),
            None => l.radio(),
        };
        let (id, c) = c.ok_or("no such receiver; see get_status, or add_channel")?;
        (id, c.offset_hz, c.settings.clone(), l.center_hz)
    };
    let mode = match text(a, "mode") {
        Some(m) => Some(parse_mode(m)?),
        None => None,
    };
    if let Some(m) = mode {
        settings["mode"] = json!(m);
        settings["bandwidth_hz"] = json!(m.default_bandwidth());
    }
    let mut changed = mode.is_some();
    for k in ["bandwidth_hz", "volume"] {
        if let Some(v) = num(a, k) {
            settings[k] = json!(v);
            changed = true;
        }
    }
    if let Some(v) = a.get("squelch_db") {
        settings["squelch_db"] = v.clone();
        changed = true;
    }
    if changed {
        h.send(Command::SetChannelSettings {
            id,
            settings: settings.clone(),
        })?;
    }
    let target = match (
        num(a, "frequency_hz"),
        a.get("step").and_then(Value::as_i64),
    ) {
        (Some(hz), _) => Some(hz),
        (None, Some(n)) => {
            let m: Mode = serde_json::from_value(settings["mode"].clone()).unwrap_or(Mode::Nfm);
            Some(center + offset + n as f64 * num(a, "step_hz").unwrap_or(mode_step(m)))
        }
        _ => None,
    };
    if let Some(hz) = target {
        tune_to(h, Some(id), hz)?;
    }
    if target.is_none() && !changed {
        return Err("give frequency_hz, step, mode, bandwidth_hz, squelch_db or volume".into());
    }
    wait_for(h, 1.0, |l| {
        target.is_none_or(|t| {
            l.channels
                .get(&id)
                .is_some_and(|c| (l.center_hz + c.offset_hz - t).abs() < 1.0)
        })
    });
    Ok(status(h))
}

fn set_device_settings<H: Host + ?Sized>(h: &H, a: &Value) -> Result<Value, String> {
    let (current, rates) = {
        let live = h.live();
        let l = live.lock().unwrap();
        (l.device_settings.clone(), l.sample_rates.clone())
    };
    if let Some(r) = num(a, "sample_rate_hz") {
        if !rates.is_empty() && !rates.contains(&r) {
            return Err(format!(
                "sample rate {r} Hz is not offered; choose one of {rates:?}"
            ));
        }
        h.send(Command::SetSampleRate { hz: r })?;
    }
    let mut asked: Map<String, Value> = a
        .get("settings")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for k in ["gain_db", "ppm", "direct_sampling", "converter_hz"] {
        if let Some(v) = a.get(k) {
            asked.insert(k.into(), v.clone());
        }
    }
    // As remote web users: powering the antenna port could damage hardware on it.
    if [a.get("bias_tee"), asked.get("bias_tee")]
        .into_iter()
        .flatten()
        .any(|v| *v != current["bias_tee"])
    {
        return Err("antenna power can only be changed by the operator".into());
    }
    if !asked.is_empty() {
        let Some(have) = current.as_object() else {
            return Err("this source has no settings".into());
        };
        let mut s = have.clone();
        for (k, v) in asked {
            if !have.contains_key(&k) {
                return Err(format!(
                    "this device has no setting {k}; it has: {}",
                    have.keys().cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            s.insert(k, v);
        }
        h.send(Command::SetDeviceSettings(Value::Object(s)))?;
    }
    std::thread::sleep(Duration::from_millis(200));
    Ok(status(h))
}

fn channels(l: &Live) -> Vec<Value> {
    l.channels
        .iter()
        .map(|(id, c)| {
            let s = &c.settings;
            let mut v = json!({ "channel": id, "kind": c.plugin, "frequency_hz": l.center_hz + c.offset_hz, "offset_hz": c.offset_hz });
            if c.plugin == "radio" {
                v["mode"] = json!(s["mode"].as_str().unwrap_or("").to_lowercase());
                for k in ["bandwidth_hz", "squelch_db", "volume"] {
                    v[k] = s[k].clone();
                }
                v["level_dbfs"] = c.level["db"].clone();
                v["squelch_open"] = c.level["open"].clone();
                v["stereo"] = c.level["stereo"].clone();
                if !c.rds.is_null() {
                    v["rds"] = c.rds.clone();
                }
            }
            v
        })
        .collect()
}

fn status<H: Host + ?Sized>(h: &H) -> Value {
    let live = h.live();
    let l = live.lock().unwrap();
    json!({
        "device": l.device,
        "running": l.running,
        "center_frequency_hz": l.center_hz,
        "sample_rate_hz": l.rate,
        "sample_rates_hz": l.sample_rates,
        "device_settings": l.device_settings,
        "channels": channels(&l),
        "decoders_running": l.channels.values().filter(|c| c.plugin != "radio").map(|c| c.plugin.clone()).collect::<Vec<_>>(),
    })
}

/// Contiguous runs of bins above `floor + threshold`: centre, width, peak.
fn signals(center: f64, rate: f64, db: &[f32], threshold: f32) -> (f32, Vec<Value>) {
    let floor = sdr_session::activity::noise_floor(db);
    let bin = rate / db.len().max(1) as f64;
    let hz = |k: usize| center - rate / 2.0 + (k as f64 + 0.5) * bin;
    let mut found: Vec<(usize, usize, f32)> = Vec::new();
    let mut open: Option<(usize, usize, f32)> = None;
    for (k, &v) in db.iter().enumerate() {
        if v > floor + threshold {
            let o = open.get_or_insert((k, k, v));
            (o.1, o.2) = (k, o.2.max(v));
        } else {
            found.extend(open.take());
        }
    }
    found.extend(open);
    found.sort_by(|a, b| b.2.total_cmp(&a.2));
    let list = found.iter().take(30).map(|&(a, b, p)| json!({ "frequency_hz": ((hz(a) + hz(b)) / 2.0).round(), "width_hz": ((b - a + 1) as f64 * bin).round(), "peak_db": (p * 10.0).round() / 10.0 })).collect();
    (floor, list)
}

fn spectrum<H: Host + ?Sized>(h: &H, a: &Value, with_bins: bool) -> Result<Value, String> {
    let (center, rate, db) = h
        .live()
        .lock()
        .unwrap()
        .spectrum
        .clone()
        .ok_or("no spectrum yet: open a device and start it")?;
    let (lo, hi) = (center - rate / 2.0, center + rate / 2.0);
    let bin = rate / db.len().max(1) as f64;
    let from = num(a, "from_hz").unwrap_or(lo).clamp(lo, hi);
    let to = num(a, "to_hz").unwrap_or(hi).clamp(from, hi);
    let (first, last) = (
        ((from - lo) / bin) as usize,
        (((to - lo) / bin).ceil() as usize).clamp(1, db.len()),
    );
    let part = &db[first.min(last - 1)..last];
    let (floor, peaks) = signals(
        center,
        rate,
        &db,
        num(a, "threshold_db").unwrap_or(10.0) as f32,
    );
    let mut out = json!({ "center_frequency_hz": center, "sample_rate_hz": rate, "noise_floor_db": (floor * 10.0).round() / 10.0, "signals": peaks });
    if with_bins {
        let n = (a.get("bins").and_then(Value::as_u64).unwrap_or(256) as usize)
            .clamp(8, 4096)
            .min(part.len());
        let group = part.len().div_ceil(n.max(1));
        let pooled: Vec<f32> = part
            .chunks(group)
            .map(|c| (c.iter().copied().fold(f32::MIN, f32::max) * 10.0).round() / 10.0)
            .collect();
        out["start_hz"] = json!(lo + first as f64 * bin);
        out["bin_hz"] = json!(bin * group as f64);
        out["db"] = json!(pooled);
    }
    Ok(out)
}

fn search_presets<H: Host + ?Sized>(h: &H, a: &Value) -> Result<Value, String> {
    let all = presets::all();
    let hits = presets::search(&all, text(a, "group"), text(a, "query").unwrap_or(""));
    let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
    let list: Vec<Value> = hits.iter().take(limit).map(|p| json!({ "group": p.group, "name": p.name, "frequency_hz": p.hz, "mode": presets::mode_name(p.mode).to_lowercase(), "bandwidth_hz": p.bandwidth_hz, "note": p.note })).collect();
    if a["tune"].as_bool() == Some(true) {
        let p = hits
            .first()
            .ok_or("nothing matched, so nothing to tune to")?;
        tune(
            h,
            &json!({ "frequency_hz": p.hz, "mode": format!("{:?}", p.mode), "bandwidth_hz": p.bandwidth_hz }),
        )?;
    }
    Ok(json!({ "groups": presets::GROUPS, "matches": hits.len(), "presets": list }))
}

pub(crate) fn start_decoder<H: Host + ?Sized>(
    h: &H,
    id: &str,
    band: Option<usize>,
    frequency_hz: Option<f64>,
    settings: Value,
) -> Result<String, String> {
    if !h
        .decoders()
        .as_array()
        .is_some_and(|d| d.iter().any(|d| d["id"] == id))
    {
        return Err(format!("unknown decoder {id}; see list_decoders"));
    }
    if band.is_some() {
        return Err("this host has no preset bands; give frequency_hz".into());
    }
    let radio = h
        .live()
        .lock()
        .unwrap()
        .radio()
        .map(|(id, c)| (id, c.offset_hz));
    let offset = match frequency_hz {
        Some(hz) => tune_to(h, radio.map(|r| r.0), hz)?,
        None => radio.map_or(0.0, |r| r.1),
    };
    h.send(Command::AddChannel {
        plugin: id.into(),
        offset_hz: offset,
        settings,
    })?;
    Ok(format!("{id} started"))
}

pub(crate) fn stop_decoder<H: Host + ?Sized>(h: &H, id: Option<&str>) -> Result<(), String> {
    let ids: Vec<u32> = h
        .live()
        .lock()
        .unwrap()
        .channels
        .iter()
        .filter(|(_, c)| c.plugin != "radio" && id.is_none_or(|i| c.plugin == i))
        .map(|(k, _)| *k)
        .collect();
    ids.into_iter()
        .try_for_each(|id| h.send(Command::RemoveChannel { id }))
}

#[cfg(target_arch = "wasm32")]
fn radioid_lookup(_a: &Value) -> Result<Value, String> {
    Err("the RadioID directory is only in the native build".into())
}

#[cfg(target_arch = "wasm32")]
fn passive_radar(_a: &Value) -> Result<Value, String> {
    Err("passive radar is only in the native build".into())
}

#[cfg(not(target_arch = "wasm32"))]
fn passive_radar(a: &Value) -> Result<Value, String> {
    let dir = crate::jobs::recordings_dir().ok_or("no recordings folder on this system")?;
    radar_in(&dir, a)
}

/// `passive_radar` on a recording inside `dir`.
#[cfg(not(target_arch = "wasm32"))]
fn radar_in(dir: &std::path::Path, a: &Value) -> Result<Value, String> {
    use sdr_radar::recording::{FORMAT, Sidecar, read_block, sidecar_path};
    let path = std::path::PathBuf::from(within_recordings(dir, text(a, "name").ok_or("name is required")?)?);
    let side = sidecar_path(&path);
    let meta: Sidecar = serde_json::from_slice(&std::fs::read(&side).map_err(|e| format!("{}: {e}", side.display()))?)
        .map_err(|e| format!("{}: {e}", side.display()))?;
    if meta.format != FORMAT {
        return Err(format!("{}: unsupported format {}", side.display(), meta.format));
    }
    let (r, s) = (num(a, "reference").unwrap_or(0.0) as usize, num(a, "surveillance").unwrap_or(1.0) as usize);
    if r.max(s) >= meta.channels || r == s {
        return Err(format!("the recording has {} channels; pick two different ones as reference and surveillance", meta.channels));
    }
    let doppler_only = a.get("doppler_only").and_then(Value::as_bool).unwrap_or(false);
    let params = sdr_radar::Params {
        cpi_s: num(a, "cpi_s").unwrap_or(1.0).clamp(0.05, 10.0),
        // Doppler only needs the first range bins.
        max_range_m: if doppler_only { 0.0 } else { num(a, "max_range_km").unwrap_or(100.0).clamp(1.0, 300.0) * 1e3 },
        threshold_db: num(a, "threshold_db").unwrap_or(13.0) as f32,
        ..Default::default()
    };
    let mut pipe = sdr_radar::Pipeline::new(meta.sample_rate, meta.frequencies[s], params);
    let max = num(a, "max_intervals").unwrap_or(30.0).clamp(1.0, 600.0) as usize;
    let mut file = std::io::BufReader::new(std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?);
    let (mut found, mut intervals) = (Vec::new(), 0);
    for cpi in 0..max {
        let mut block = read_block(&mut file, meta.channels, pipe.cpi_n).map_err(|e| e.to_string())?;
        if block[0].len() < pipe.cpi_n {
            break;
        }
        sdr_radar::gmsk::clean_reference(&mut block, meta.sample_rate, meta.frequencies[0]);
        intervals += 1;
        let t = meta.start_unix_s + (cpi as f64 + 0.5) * pipe.cpi_s();
        let out = pipe.process(&block[r], &block[s]);
        let round = |x: f64, k: f64| (x * k).round() / k;
        if doppler_only {
            found.extend(out.doppler_peaks.iter().map(|d| json!({ "interval": cpi, "t": round(t, 100.0), "doppler_hz": round(out.doppler.doppler_hz(d.doppler as f64), 10.0), "snr_db": round(d.snr_db as f64, 10.0) })));
        } else {
            found.extend(out.detections.iter().map(|d| json!({ "interval": cpi, "t": round(t, 100.0), "range_km": round(out.range_m(d) / 1e3, 100.0), "doppler_hz": round(out.map.doppler_hz(d.doppler as f64), 10.0), "snr_db": round(d.snr_db as f64, 10.0) })));
        }
    }
    let total = found.len();
    found.truncate(1000);
    Ok(json!({ "setup": pipe.describe(), "intervals": intervals, "echoes": total, "list": found,
               "note": "Echoes are bistatic: range is transmitter→target→receiver minus the direct path. Lines that stay at one Doppler in every interval are usually clutter or spurs, not movers." }))
}

#[cfg(not(target_arch = "wasm32"))]
fn radioid_lookup(a: &Value) -> Result<Value, String> {
    let cfg = sdr_core::config_dir(None).ok_or("no settings folder")?;
    radioid_in(&cfg, a)
}

/// The RadioID lists, read (tens of MB) once and again only when a download replaced them.
#[cfg(not(target_arch = "wasm32"))]
fn radioid_names(cfg: &std::path::Path) -> std::sync::Arc<sdr_radioid::Names> {
    use std::sync::{Arc, Mutex};
    type Key = (std::path::PathBuf, [Option<std::time::SystemTime>; 2]);
    static NAMES: Mutex<Option<(Key, Arc<sdr_radioid::Names>)>> = Mutex::new(None);
    let dir = sdr_radioid::dir(cfg);
    let changed = |f: &str| std::fs::metadata(dir.join(f)).and_then(|m| m.modified()).ok();
    let key = (cfg.to_path_buf(), [changed("user.csv"), changed("nxdn.csv")]);
    let mut cache = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    match &*cache {
        Some((k, n)) if *k == key => n.clone(),
        _ => {
            let n = Arc::new(sdr_radioid::Names::new(cfg));
            *cache = Some((key, n.clone()));
            n
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn radioid_in(cfg: &std::path::Path, a: &Value) -> Result<Value, String> {
    let id = need(a, "id")? as u32;
    let names = radioid_names(cfg);
    let protocols = match text(a, "protocol") {
        Some(p) => vec![p.to_uppercase()],
        None => vec!["DMR".into(), "NXDN".into()],
    };
    let matches: Vec<Value> = protocols
        .iter()
        .filter_map(|proto| {
            names.get(proto, id).map(|p| {
                json!({ "protocol": proto, "id": id, "callsign": p.callsign,
                        "name": p.first_name, "city": p.city, "country": p.country })
            })
        })
        .collect();
    if matches.is_empty() {
        let have = sdr_radioid::meta(cfg, "user.csv").is_some();
        return Err(if have {
            format!("radio ID {id} is not in the downloaded lists")
        } else {
            "no RadioID lists downloaded yet — fetch them in RustSDR or with `rustsdr radioid download`".into()
        });
    }
    Ok(json!({ "matches": matches }))
}

#[cfg(target_arch = "wasm32")]
fn licence_lookup(_a: &Value) -> Result<Value, String> {
    Err("the licence registers are only in the native build".into())
}

#[cfg(not(target_arch = "wasm32"))]
fn licence_lookup(a: &Value) -> Result<Value, String> {
    let cfg = sdr_core::config_dir(None).ok_or("no settings folder")?;
    licence_in(&cfg, a)
}

#[cfg(not(target_arch = "wasm32"))]
fn licence_in(cfg: &std::path::Path, a: &Value) -> Result<Value, String> {
    let hz = need(a, "frequency_hz")? as u64;
    if !sdr_licences::SOURCES
        .iter()
        .any(|s| sdr_licences::updated(cfg, s).is_some())
    {
        return Err("no licence register downloaded yet — fetch one in RustSDR or with `rustsdr licences download <country>` (us, ca or fi)".into());
    }
    let tol = num(a, "tolerance_hz").unwrap_or(12_500.0) as u64;
    let limit = num(a, "limit").unwrap_or(20.0).clamp(1.0, 500.0) as usize;
    // Operator position is intentionally not used, so licensee distance is never computed here.
    let mut found = sdr_licences::lookup(cfg, hz, tol, None, usize::MAX);
    if let Some(c) = text(a, "country") {
        found.retain(|l| l.country.eq_ignore_ascii_case(c));
    }
    let licences: Vec<Value> = found
        .iter()
        .take(limit)
        .map(|l| {
            json!({ "frequency_hz": l.freq_hz, "country": l.country,
                    "summary": l.summary(), "id": l.id, "expiry": l.expiry })
        })
        .collect();
    Ok(json!({ "licences": licences }))
}

/// The signal database and the user's own signals, read from disk only when the installed
/// version or one of the user's signals changed (it is thousands of files).
#[cfg(not(target_arch = "wasm32"))]
fn signal_database(config: &std::path::Path) -> std::sync::Arc<Vec<sdr_sigid::Signal>> {
    type Key = (Option<String>, usize, Option<std::time::SystemTime>);
    static DB: std::sync::Mutex<Option<(Key, std::sync::Arc<Vec<sdr_sigid::Signal>>)>> = std::sync::Mutex::new(None);
    let mine: Vec<_> = std::fs::read_dir(sdr_sigid::mine_dir(config)).into_iter().flatten().flatten().filter_map(|e| e.path().join("signal.json").metadata().ok()?.modified().ok()).collect();
    let key = (sdr_sigid::installed(config), mine.len(), mine.into_iter().max());
    let mut db = DB.lock().unwrap_or_else(|e| e.into_inner());
    match &*db {
        Some((k, all)) if *k == key => all.clone(),
        _ => {
            let all = std::sync::Arc::new(sdr_sigid::load_all(config));
            *db = Some((key, all.clone()));
            all
        }
    }
}

/// Runs tool `name`; `None` if there is no such tool (or this host does not offer it).
fn identify_signal(a: &Value) -> Result<Value, String> {
    let hz = need(a, "frequency_hz")?;
    #[cfg(not(target_arch = "wasm32"))]
    let all = sdr_core::config_dir(None)
        .map(|c| signal_database(&c))
        .unwrap_or_default();
    #[cfg(target_arch = "wasm32")]
    let all = std::sync::Arc::new(Vec::new());
    if all.is_empty() {
        return Err("The signal database is not installed. Download it in RustSDR (the Identify tab, Signal database) or run `rustsdr sigid download` (about 300 MB from GitHub).".into());
    }
    let f = sdr_sigid::Filter::measured(hz, num(a, "bandwidth_hz"), num(a, "acf_ms"));
    let hits = sdr_sigid::find(&all, &f);
    let values =
        |v: &[sdr_sigid::Item<String>]| v.iter().map(|i| i.value.clone()).collect::<Vec<_>>();
    let list: Vec<Value> = hits
        .iter()
        .take(10)
        .map(|h| {
            let s = h.signal;
            json!({
                "title": s.title,
                "frequencies": s.frequency_text(),
                "bandwidth_hz": s.bandwidth.iter().map(|b| b.value).collect::<Vec<_>>(),
                "acf_ms": s.acf.iter().map(|b| b.value).collect::<Vec<_>>(),
                "modulation": values(&s.modulation),
                "mode": values(&s.mode),
                "location": values(&s.location),
                "category": s.category,
                "summary": s.short_description,
                "why": h.why,
                "wiki": s.wiki_url(),
                "own_signal": s.mine,
            })
        })
        .collect();
    Ok(json!({ "matches": hits.len(), "candidates": list, "attribution": sdr_sigid::ATTRIBUTION }))
}

pub(crate) fn call(
    host: &Arc<dyn Host>,
    jobs: &Jobs,
    name: &str,
    a: &Value,
) -> Option<Result<Value, String>> {
    let tool = TOOLS.iter().find(|t| t.name == name)?;
    if tool.needs.is_some_and(|n| !host.features().contains(&n)) {
        return None;
    }
    let h: &dyn Host = &**host;
    let done = |r: Result<(), String>| r.map(|_| status(h));
    Some(match name {
        "list_devices" => (|| {
            h.live().lock().unwrap().devices = None;
            h.send(Command::ListDevices)?;
            wait_for(h, 5.0, |l| l.devices.is_some());
            let live = h.live();
            let l = live.lock().unwrap();
            Ok(json!({ "devices": l.devices.clone().unwrap_or_default(), "open": l.device }))
        })(),
        "open_device" => (|| {
            let driver = text(a, "driver").ok_or("driver is required")?;
            let id = text(a, "id").unwrap_or("");
            let id = if driver == "file" {
                recording_path(id)?
            } else {
                id.to_string()
            };
            h.open_device(driver, &id)?;
            wait_for(h, 3.0, |l| {
                l.device.as_ref().is_some_and(|d| d.driver == driver) && l.radio().is_some()
            });
            Ok(status(h))
        })(),
        "close_device" => done(
            h.send(Command::CloseDevice)
                .map(|_| _ = wait_for(h, 2.0, |l| l.device.is_none())),
        ),
        "start_radio" | "stop_radio" => {
            let on = name == "start_radio";
            done(
                h.send(Command::SetRunning(on))
                    .map(|_| _ = wait_for(h, 1.0, |l| l.running == on)),
            )
        }
        "get_status" => {
            let mut s = status(h);
            s["jobs"] = jobs.list();
            Ok(s)
        }
        "tune" => tune(h, a),
        "set_device_settings" => set_device_settings(h, a),
        "list_channels" => Ok(json!({ "channels": channels(&h.live().lock().unwrap()) })),
        "add_channel" => (|| {
            let hz = need(a, "frequency_hz")?;
            let mode = parse_mode(text(a, "mode").unwrap_or("nfm"))?;
            let (center, rate) = {
                let live = h.live();
                let l = live.lock().unwrap();
                (l.center_hz, l.rate)
            };
            if (hz - center).abs() >= rate / 2.0 {
                return Err(format!(
                    "{hz} Hz is outside the view ({:.0}–{:.0} Hz); tune there first",
                    center - rate / 2.0,
                    center + rate / 2.0
                ));
            }
            let settings = RadioSettings {
                mode,
                bandwidth_hz: num(a, "bandwidth_hz").unwrap_or(mode.default_bandwidth()),
                ..Default::default()
            };
            let before = h.live().lock().unwrap().channels.len();
            h.send(Command::AddChannel {
                plugin: "radio".into(),
                offset_hz: hz - center,
                settings: serde_json::to_value(settings).unwrap_or_default(),
            })?;
            wait_for(h, 2.0, |l| l.channels.len() > before);
            Ok(json!({ "channels": channels(&h.live().lock().unwrap()) }))
        })(),
        "remove_channel" => (|| {
            let id = a
                .get("channel")
                .and_then(Value::as_u64)
                .ok_or("channel is required")? as u32;
            h.send(Command::RemoveChannel { id })?;
            wait_for(h, 2.0, |l| !l.channels.contains_key(&id));
            Ok(json!({ "channels": channels(&h.live().lock().unwrap()) }))
        })(),
        "search_presets" => search_presets(h, a),
        // Installing a library and opening a serial port need a desktop; the browser build has neither.
        #[cfg(not(target_arch = "wasm32"))]
        "freedv_install" => (|| {
            let config = sdr_core::config_dir(None).ok_or("no home folder for the settings")?;
            if let Some(v) = sdr_freedv::install::installed(&config) {
                return Ok(json!({ "installed": v, "library": sdr_freedv::library(), "already": true }));
            }
            let lib = sdr_freedv::install::install(&config, |_| {}, || false)?;
            Ok(json!({ "installed": sdr_freedv::install::VERSION, "library": lib, "already": false }))
        })(),
        #[cfg(not(target_arch = "wasm32"))]
        "analyse_antenna" => sdr_vna::serial::analyse_antenna().map(|(about, r)| json!({ "analyser": about, "report": r })),
        "identify_signal" => identify_signal(a),
        "radioid_lookup" => radioid_lookup(a),
        "passive_radar" => passive_radar(a),
        "licence_lookup" => licence_lookup(a),
        "analyze_signal" => (|| {
            let hz = need(a, "frequency_hz")?;
            let (center, rate, running) = {
                let live = h.live();
                let l = live.lock().unwrap();
                (l.center_hz, l.rate, l.running)
            };
            if !running {
                return Err("the radio is not running; start it first".into());
            }
            if (hz - center).abs() >= rate / 2.0 {
                return Err(format!(
                    "{hz} Hz is outside the view ({:.0}–{:.0} Hz); tune there first",
                    center - rate / 2.0,
                    center + rate / 2.0
                ));
            }
            let bw = num(a, "bandwidth_hz").unwrap_or(50_000.0);
            // The analyser's own range.
            let cap = num(a, "capture_ms").unwrap_or(1500.0).clamp(50.0, 10_000.0);
            let before: Vec<u32> = h.live().lock().unwrap().channels.keys().copied().collect();
            h.send(Command::AddChannel {
                plugin: "analyser".into(),
                offset_hz: hz - center,
                settings: json!({ "bandwidth_hz": bw, "capture_ms": cap }),
            })?;
            wait_for(h, 2.0, |l| l.channels.keys().any(|id| !before.contains(id)));
            let id = h
                .live()
                .lock()
                .unwrap()
                .channels
                .keys()
                .copied()
                .find(|id| !before.contains(id))
                .ok_or("the analyser channel was not added")?;
            let got = wait_for(h, cap / 1000.0 + 3.0, |l| {
                l.channels.get(&id).is_some_and(|c| !c.analysis.is_null())
            });
            let analysis = h
                .live()
                .lock()
                .unwrap()
                .channels
                .get(&id)
                .map_or(Value::Null, |c| c.analysis.clone());
            let _ = h.send(Command::RemoveChannel { id });
            if got && !analysis.is_null() {
                let candidates = serde_json::from_value::<sdr_ch_analyser::Measurements>(
                    analysis.clone(),
                )
                .map(|m| sdr_ch_analyser::classify(hz, &m))
                .unwrap_or_default();
                Ok(json!({ "frequency_hz": hz, "analysis": analysis, "candidates": candidates }))
            } else {
                Err("the analyser produced no measurement in time (is a signal present in the view?)".into())
            }
        })(),
        "get_spectrum" => spectrum(h, a, true),
        "list_signals" => spectrum(h, a, false),
        "list_decoders" => Ok(json!({ "decoders": h.decoders() })),
        "start_decoder" => (|| {
            let id = text(a, "decoder").ok_or("decoder is required")?;
            let band = a.get("band").and_then(Value::as_u64).map(|b| b as usize);
            let settings = a.get("settings").cloned().unwrap_or(json!({}));
            if crate::writes_files(&settings) {
                return Err("decoder settings may not name files or folders to write; the operator sets those".into());
            }
            let did = h.start_decoder(id, band, num(a, "frequency_hz"), settings)?;
            wait_for(h, 2.0, |l| l.channels.values().any(|c| c.plugin == id));
            let mut s = status(h);
            s["started"] = json!(did);
            Ok(s)
        })(),
        "stop_decoder" => done(
            h.stop_decoder(text(a, "decoder"))
                .map(|_| std::thread::sleep(Duration::from_millis(200))),
        ),
        "read_events" => {
            let kinds: Vec<String> = a
                .get("kinds")
                .and_then(Value::as_array)
                .map(|k| {
                    k.iter()
                        .filter_map(|k| k.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let limit =
                (a.get("limit").and_then(Value::as_u64).unwrap_or(100) as usize).clamp(1, 1000);
            let (events, next) = h.live().lock().unwrap().events(
                a.get("since").and_then(Value::as_u64).unwrap_or(0),
                &kinds,
                limit,
            );
            Ok(json!({ "events": events, "next": next }))
        }
        "start_recording" | "start_sweep" | "start_survey" | "start_activity_monitor"
        | "start_calibration" => {
            jobs.start(host, name, a)
        }
        "job_status" | "stop_job" => match a.get("job").and_then(Value::as_u64) {
            Some(id) if name == "stop_job" => jobs.stop(id as u32),
            Some(id) => jobs.status(id as u32),
            None => Err("job is required".into()),
        },
        "radio_diagnostics" => {
            Ok(json!({ "report": sdr_diagnose::report(a["all"].as_bool().unwrap_or(false)) }))
        }
        "get_transcript" => h.transcript(num(a, "since").unwrap_or(0.0)),
        "set_transcription" => (|| {
            let id = match a.get("channel").and_then(Value::as_u64) {
                Some(c) => c as u32,
                None => h.live().lock().unwrap().radio().ok_or("no receiver")?.0,
            };
            h.set_transcribing(id, a["on"].as_bool().ok_or("on is required")?)?;
            Ok(json!({ "channel": id, "transcribing": a["on"] }))
        })(),
        "transmit" => h.transmit(a),
        "follow_trunk" => match a.get("on") {
            None | Some(Value::Null) => h.follow_trunk(None),
            Some(Value::Bool(on)) => h.follow_trunk(Some(*on)),
            Some(_) => Err("on is true or false".into()),
        },
        "list_configurations" => h.configurations("list", ""),
        "save_configuration" | "load_configuration" | "delete_configuration" => {
            match a.get("name").and_then(Value::as_str) {
                Some(n) => h.configurations(name.trim_end_matches("_configuration"), n),
                None => Err("name is required".into()),
            }
        }
        "list_tabs" => h.tabs(),
        "switch_tab" => (|| {
            h.switch_tab(
                a.get("tab")
                    .and_then(Value::as_u64)
                    .ok_or("tab is required")? as usize,
            )?;
            std::thread::sleep(Duration::from_millis(300));
            Ok(status(h))
        })(),
        _ => unreachable!("every tool in TOOLS has a case"),
    })
}

#[cfg(test)]
mod tests {

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_signal_database_is_read_again_only_when_it_changes() {
        let dir = std::env::temp_dir().join(format!("rustsdr-sigid-cache-{}", std::process::id()));
        let sig = |id: &str| sdr_sigid::Signal { pageid: id.into(), title: format!("Signal {id}"), ..Default::default() };
        sdr_sigid::save_mine(&dir, &sig("1")).unwrap();
        let a = signal_database(&dir);
        assert_eq!(a.len(), 1);
        assert!(std::sync::Arc::ptr_eq(&a, &signal_database(&dir)), "read from disk again");
        sdr_sigid::save_mine(&dir, &sig("2")).unwrap();
        assert_eq!(signal_database(&dir).len(), 2, "a new signal of the user's is seen");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// passive_radar finds the synthetic target's Doppler in a two-channel recording, and refuses
    /// files outside the recordings folder.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn passive_radar_on_a_recording() {
        use sdr_radar::recording::{FORMAT, Sidecar, sidecar_path, write_block};
        let dir = std::env::temp_dir().join(format!("rustsdr-mcp-radar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fs = 200_000.0;
        let path = dir.join("scene.cf32");
        // A target `delay` samples out (1.5 km each at 0.2 MS/s), +40 Hz.
        let write = |delay: usize| {
            let (x, s) = sdr_radar::synth::scene((fs * 2.0) as usize, fs, delay, 40.0, 7);
            let mut f = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
            write_block(&mut f, &[&x, &s], x.len()).unwrap();
        };
        let meta = Sidecar { format: FORMAT.into(), sample_rate: fs, frequencies: vec![100e6; 2], channels: 2, mode: "coherent".into(), start_unix_s: 0.0, calibration: Value::Null };
        std::fs::write(sidecar_path(&path), serde_json::to_vec(&meta).unwrap()).unwrap();
        // Doppler only reads the zero-delay row.
        write(0);
        let v = radar_in(&dir, &json!({ "name": "scene.cf32", "doppler_only": true, "cpi_s": 0.5 })).unwrap();
        assert_eq!(v["intervals"], 4, "{v}");
        let hit = v["list"].as_array().unwrap().iter().any(|e| (e["doppler_hz"].as_f64().unwrap() - 40.0).abs() < 4.0);
        assert!(hit, "no echo near +40 Hz: {v}");
        // With range: 5 samples at 0.2 MS/s is 7.5 km bistatic.
        write(5);
        let v = radar_in(&dir, &json!({ "name": "scene.cf32", "cpi_s": 0.5, "max_range_km": 20 })).unwrap();
        let hit = v["list"].as_array().unwrap().iter().any(|e| (e["range_km"].as_f64().unwrap() - 7.5).abs() < 1.6 && (e["doppler_hz"].as_f64().unwrap() - 40.0).abs() < 4.0);
        assert!(hit, "no echo near 7.5 km, +40 Hz: {v}");
        assert!(radar_in(&dir, &json!({ "name": "/etc/hosts" })).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    use super::*;
    use std::sync::Mutex;

    /// Records commands; the live state is whatever the test puts in it.
    #[derive(Default)]
    struct Fake {
        live: Arc<Mutex<Live>>,
        sent: Mutex<Vec<Command>>,
        configs: Mutex<Vec<(String, String)>>,
        trunk: Mutex<Vec<Option<bool>>>,
    }

    impl Host for Fake {
        fn send(&self, cmd: Command) -> Result<(), String> {
            self.sent.lock().unwrap().push(cmd);
            Ok(())
        }
        fn live(&self) -> Arc<Mutex<Live>> {
            self.live.clone()
        }
        fn run_job(&self, _: Box<dyn sdr_session::RadioJob>) -> Result<(), String> {
            Err("no device".into())
        }
        fn decoders(&self) -> Value {
            json!([])
        }
        fn features(&self) -> &'static [&'static str] {
            &["configurations", "trunk"]
        }
        fn follow_trunk(&self, on: Option<bool>) -> Result<Value, String> {
            self.trunk.lock().unwrap().push(on);
            Ok(json!({ "following": on.unwrap_or(false) }))
        }
        fn configurations(&self, action: &str, name: &str) -> Result<Value, String> {
            self.configs.lock().unwrap().push((action.into(), name.into()));
            Ok(json!({ "configurations": [] }))
        }
    }

    #[test]
    fn configuration_tools_pass_on_the_action_and_name() {
        let fake = Arc::new(Fake::default());
        let (h, jobs): (Arc<dyn Host>, Jobs) = (fake.clone(), Jobs::default());
        let home = json!({ "name": "Home" });
        for (tool, args) in [("list_configurations", json!({})), ("save_configuration", home.clone()), ("load_configuration", home.clone()), ("delete_configuration", home)] {
            call(&h, &jobs, tool, &args).unwrap().unwrap();
        }
        assert!(call(&h, &jobs, "load_configuration", &json!({})).unwrap().is_err());
        let got: Vec<_> = fake.configs.lock().unwrap().iter().map(|(a, n)| format!("{a} {n}")).collect();
        assert_eq!(got, ["list ", "save Home", "load Home", "delete Home"]);
    }

    #[test]
    fn follow_trunk_passes_on_the_switch() {
        let fake = Arc::new(Fake::default());
        let (h, jobs): (Arc<dyn Host>, Jobs) = (fake.clone(), Jobs::default());
        assert_eq!(call(&h, &jobs, "follow_trunk", &json!({ "on": true })).unwrap().unwrap()["following"], true);
        call(&h, &jobs, "follow_trunk", &json!({})).unwrap().unwrap();
        assert!(call(&h, &jobs, "follow_trunk", &json!({ "on": "yes" })).unwrap().is_err());
        assert_eq!(*fake.trunk.lock().unwrap(), [Some(true), None]);
        // A host without it (the headless one) does not offer the tool.
        assert!(list(&[]).iter().all(|t| t["name"] != "follow_trunk"));
    }

    #[test]
    fn antenna_power_stays_with_the_operator() {
        let h = Fake::default();
        h.live.lock().unwrap().device_settings = json!({ "gain_db": null, "bias_tee": false });
        assert!(set_device_settings(&h, &json!({ "bias_tee": true })).is_err());
        assert!(set_device_settings(&h, &json!({ "settings": { "bias_tee": true } })).is_err());
        assert!(h.sent.lock().unwrap().is_empty());
        // Unchanged is fine, as are other settings.
        set_device_settings(&h, &json!({ "gain_db": 30, "settings": { "bias_tee": false } })).unwrap();
        assert_eq!(*h.sent.lock().unwrap(), [Command::SetDeviceSettings(json!({ "gain_db": 30, "bias_tee": false }))]);
    }

    #[test]
    fn wait_for_takes_any_number() {
        let h = Fake::default();
        assert!(!wait_for(&h, -5.0, |_| false));
        assert!(!wait_for(&h, f64::NAN, |_| false));
        assert!(wait_for(&h, 1e300, |_| true));
    }

    #[test]
    fn tool_table_is_consistent() {
        let all = list(&["tabs", "transcript", "transmit", "configurations", "trunk"]);
        assert_eq!(all.len(), TOOLS.len());
        assert!(
            list(&[])
                .iter()
                .all(|t| t["name"] != "transmit" && t["name"] != "list_tabs" && t["name"] != "load_configuration")
        );
        for t in TOOLS {
            for r in t.required {
                assert!(
                    t.params.iter().any(|p| p.0 == *r),
                    "{}: required {r} is not a parameter",
                    t.name
                );
            }
            assert!(t.desc.len() < 400, "{}: keep descriptions short", t.name);
        }
        let tune = all.iter().find(|t| t["name"] == "tune").unwrap();
        assert_eq!(
            tune["inputSchema"]["properties"]["squelch_db"]["type"],
            json!(["number", "null"])
        );
    }

    #[test]
    fn signals_are_found_above_the_floor() {
        let mut db = vec![-100.0f32; 1000];
        db[700..710].fill(-50.0);
        db[200] = -70.0;
        let (floor, s) = signals(100e6, 1e6, &db, 10.0);
        assert_eq!(floor, -100.0);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0]["frequency_hz"], 100.205e6);
        assert_eq!(s[0]["width_hz"], 10_000.0);
        assert_eq!(s[1]["peak_db"], -70.0);
    }

    #[test]
    fn file_replay_stays_inside_the_recordings_folder() {
        let base = std::env::temp_dir().join(format!("sdrmcp-rec-{}", std::process::id()));
        let root = base.join("Recordings");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("cap.cu8"), b"iq").unwrap();
        std::fs::write(base.join("secret.txt"), b"x").unwrap();

        // A recording in the folder resolves, keeping its query string.
        let ok = within_recordings(&root, "cap.cu8?rate=2400000&fmt=cu8").unwrap();
        assert!(ok.ends_with("cap.cu8?rate=2400000&fmt=cu8"));
        // Traversal out of the folder, and an absolute path elsewhere, are refused.
        assert!(within_recordings(&root, "../secret.txt").is_err());
        assert!(within_recordings(&root, "/etc/hosts").is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn lookups_report_when_no_database_is_downloaded() {
        let dir = std::env::temp_dir().join(format!("sdrmcp-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(radioid_in(&dir, &json!({ "id": 1234567 })).is_err());
        assert!(licence_in(&dir, &json!({ "frequency_hz": 446_000_000.0 })).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
