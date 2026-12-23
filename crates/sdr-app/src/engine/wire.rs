//! The messages between the page and the radio's Web Worker (docs/specs/web-worker.md). A batch
//! crosses `postMessage` as a JSON head plus byte blocks: every sample array (spectrum rows, sound,
//! IQ, file bytes) is lifted out of the JSON into its own block, which the browser transfers
//! without copying. The head keeps an empty array in its place, and decoding puts it back.

use super::JobSpec;
use sdr_core::{Command, DeviceInfo, Event};
use serde_json::Value;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Page to worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ToWorker {
    Cmd(Command),
    /// The tab's master volume (0 when muted).
    Master(f32),
    /// The page has speakers: send the mix.
    Speakers,
    /// Start (true) or stop sending one kind of data.
    Sub(Sub, bool),
    /// Sound to play through the mix (interleaved stereo at the engine's audio rate); `end` once
    /// the sound has no more.
    Play { samples: Vec<f32>, end: bool },
    /// Stop playing now.
    PlayStop,
    /// A file the user opened, so the worker can play it as a radio.
    File { name: String, bytes: Vec<u8> },
    FileGone(String),
    /// Start a tool on the radio; its messages come back as [`FromWorker::Job`] with this id.
    Job(u64, JobSpec),
    /// Stop that tool.
    StopJob(u64),
    /// The tool's live list (the watch ranges) changed.
    Live(u64, Vec<(f64, f64)>),
    /// Open the USB radio the page was granted (the page keeps the chooser, which needs a click).
    Usb { vid: u16, pid: u16, serial: Option<String> },
    /// Mix a marked box down to its signal (`super::mix`), IQ as interleaved I, Q.
    Mix { id: u64, iq: Vec<f32>, off_hz: f64, rate: f64, bw: f64 },
    /// Run a flowgraph over marked IQ (`super::run_flow`), IQ as interleaved I, Q.
    Flow { id: u64, graph: sdr_ch_flow::Graph, iq: Vec<f32>, rate: f64 },
}

/// What the page can subscribe to; the data comes back as [`FromWorker`] messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Sub {
    /// The raw IQ, by tap name.
    Iq(String),
    /// One channel's own IQ.
    ChannelIq(u32),
    /// The speaker mix, for recording.
    Recorder,
    /// Every channel's own audio, for recording.
    Channels,
    /// The raw IQ for the last-minute history.
    History,
}

/// Where a block of IQ goes on the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IqTo {
    Tap(String),
    Channel(u32),
    History,
}

/// One channel's sound (`sdr_session::ChannelAudio`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chan {
    pub id: u32,
    pub rate: f64,
    pub stereo: bool,
    pub samples: Vec<f32>,
}

/// Worker to page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FromWorker {
    /// One engine step's events.
    Events(Vec<Event>),
    /// The speaker mix, master volume applied.
    Speakers(Vec<f32>),
    /// IQ as interleaved I, Q.
    Iq { to: IqTo, hz: f64, rate: f64, iq: Vec<f32> },
    Recorder(Vec<f32>),
    Channels(Vec<Chan>),
    /// A tool's messages (each its tab's own message type, as JSON); `done` once the job is gone.
    // shortcut: JSON, so a monitor's IQ snippets (up to 256 k samples each) cross as text; lift them into blocks if that shows.
    Job { id: u64, msgs: Vec<Value>, done: bool },
    /// The USB radio is open and listed, or why not.
    Usb(Result<DeviceInfo, String>),
    /// A mixed box: its narrow IQ (interleaved I, Q), rate and measurement.
    Mixed { id: u64, iq: Vec<f32>, rate: f64, meas: Value },
    /// A flowgraph's run over marked IQ: its events, or why it cannot run.
    Flowed { id: u64, run: super::FlowRun },
}

/// A batch of messages as it crosses `postMessage`.
#[derive(Debug, Clone, PartialEq)]
pub struct Wire {
    pub head: String,
    pub blocks: Vec<Vec<u8>>,
}

/// A sample array inside a message, lifted out into a block.
pub enum Slot<'a> {
    F32(&'a mut Vec<f32>),
    U8(&'a mut Vec<u8>),
}

pub trait Bulk: Serialize + DeserializeOwned {
    /// The message's sample arrays, always in the same order.
    fn slots(&mut self) -> Vec<Slot<'_>>;
}

impl Bulk for ToWorker {
    fn slots(&mut self) -> Vec<Slot<'_>> {
        match self {
            ToWorker::Play { samples, .. } => vec![Slot::F32(samples)],
            ToWorker::File { bytes, .. } => vec![Slot::U8(bytes)],
            ToWorker::Mix { iq, .. } | ToWorker::Flow { iq, .. } => vec![Slot::F32(iq)],
            _ => Vec::new(),
        }
    }
}

impl Bulk for FromWorker {
    fn slots(&mut self) -> Vec<Slot<'_>> {
        match self {
            FromWorker::Events(ev) => ev
                .iter_mut()
                .filter_map(|e| match e {
                    Event::Spectrum { db, .. } => Some(Slot::F32(db)),
                    _ => None,
                })
                .collect(),
            FromWorker::Speakers(s) | FromWorker::Recorder(s) | FromWorker::Iq { iq: s, .. } | FromWorker::Mixed { iq: s, .. } => vec![Slot::F32(s)],
            FromWorker::Channels(chs) => chs.iter_mut().map(|c| Slot::F32(&mut c.samples)).collect(),
            FromWorker::Job { .. } | FromWorker::Usb(_) | FromWorker::Flowed { .. } => Vec::new(),
        }
    }
}

pub fn encode<T: Bulk>(mut msgs: Vec<T>) -> Wire {
    let blocks = msgs
        .iter_mut()
        .flat_map(|m| m.slots())
        .map(|s| match s {
            Slot::F32(v) => std::mem::take(v).iter().flat_map(|x| x.to_le_bytes()).collect(),
            Slot::U8(v) => std::mem::take(v),
        })
        .collect();
    // Non-finite floats would turn into null and fail to decode; the engine's events have none.
    Wire { head: serde_json::to_string(&msgs).unwrap_or_default(), blocks }
}

pub fn decode<T: Bulk>(w: Wire) -> Result<Vec<T>, String> {
    let mut msgs: Vec<T> = serde_json::from_str(&w.head).map_err(|e| format!("radio worker message: {e}"))?;
    let mut blocks = w.blocks.into_iter();
    for s in msgs.iter_mut().flat_map(|m| m.slots()) {
        let b = blocks.next().ok_or("radio worker message: a block is missing")?;
        match s {
            Slot::F32(v) => *v = b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect(),
            Slot::U8(v) => *v = b,
        }
    }
    match blocks.next() {
        Some(_) => Err("radio worker message: a block too many".into()),
        None => Ok(msgs),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn samples_travel_as_blocks_and_come_back() {
        let spectrum = |db: Vec<f32>| Event::Spectrum { center_hz: 100e6, sample_rate: 2.4e6, db };
        let msgs = vec![
            FromWorker::Events(vec![spectrum(vec![-80.0, -20.5]), Event::Running(true), spectrum(vec![1.0])]),
            FromWorker::Speakers(vec![0.25, -0.25]),
            FromWorker::Iq { to: IqTo::Tap("record".into()), hz: 1e6, rate: 2e6, iq: vec![1.0, 2.0] },
            FromWorker::Channels(vec![Chan { id: 3, rate: 48e3, stereo: false, samples: vec![0.5] }]),
        ];
        let w = encode(msgs.clone());
        assert_eq!(w.blocks.len(), 5);
        assert_eq!(w.blocks[0].len(), 8, "two f32 bins");
        assert!(!w.head.contains("-20.5"), "sample arrays stay out of the JSON: {}", w.head);
        assert_eq!(decode::<FromWorker>(w), Ok(msgs));

        let to = vec![ToWorker::Cmd(Command::SetRunning(true)), ToWorker::File { name: "a.wav".into(), bytes: vec![1, 2, 3] }, ToWorker::Sub(Sub::Iq("udp".into()), true)];
        assert_eq!(decode::<ToWorker>(encode(to.clone())), Ok(to));
    }

    #[test]
    fn radio_jobs_usb_and_marked_boxes_cross() {
        use crate::ui::scan::ScanSpec;
        let monitor: crate::ui::activity::MonitorSpec = serde_json::from_value(serde_json::json!({
            "range": [118e6, 137e6], "links": true, "dwell_s": 0.2, "snip": false, "heat": [[118e6, 119e6]], "watch": [[118e6, 137e6]]
        }))
        .unwrap();
        let mut to = vec![
            ToWorker::Job(1, JobSpec::Sweep(crate::ui::sweep::SweepSpec)),
            ToWorker::Job(2, JobSpec::Monitor(monitor)),
            ToWorker::Job(3, JobSpec::Calibrate(crate::ui::calibrate::FmSpec)),
            ToWorker::Job(6, JobSpec::Vna(crate::ui::vna_radio::ScalarSpec { span: sdr_vna::Span { start_hz: 13_900_000, stop_hz: 14_500_000, points: 201 } })),
            ToWorker::StopJob(2),
            ToWorker::Live(2, vec![(118e6, 120e6)]),
            ToWorker::Usb { vid: 0x0bda, pid: 0x2838, serial: Some("00000001".into()) },
            ToWorker::Usb { vid: 0x1d50, pid: 0x6089, serial: None },
            ToWorker::Mix { id: 4, iq: vec![0.5, -0.5, 0.25, 0.0], off_hz: 25e3, rate: 2.4e6, bw: 12.5e3 },
            ToWorker::Flow { id: 5, graph: sdr_ch_flow::examples().remove(0).1, iq: vec![1.0, 0.0], rate: 48e3 },
        ];
        let scans = [ScanSpec::Dab, ScanSpec::Dvbt, ScanSpec::Cells(3.84e6), ScanSpec::Fpv, ScanSpec::Survey(446e6, 446.2e6), ScanSpec::Band("pager".into(), vec![json!({ "preset": "pocsag" })]), ScanSpec::Fm];
        // The LoRa (a LoRaWAN channel's null preset too), Bluetooth, Zigbee and HF band-hopping scans.
        let more = [
            ScanSpec::Band("lora".into(), vec![json!({ "preset": "LongFast" }), json!({ "preset": null, "sf": 7, "bw_hz": 125e3, "sync_word": 0x34 })]),
            ScanSpec::Band("ble_adv".into(), vec![json!({}); 3]),
            ScanSpec::Band("zigbee".into(), vec![json!({}); 16]),
            ScanSpec::Band("ft8".into(), vec![json!({ "preset": "FT8" }), json!({ "preset": "FT4" })]),
            ScanSpec::Band("wspr".into(), vec![json!({})]),
            ScanSpec::Band("dsc".into(), vec![json!({ "preset": "VHF" }), json!({ "preset": "MF/HF" })]),
        ];
        let scans = scans.into_iter().chain(more);
        to.extend(scans.into_iter().enumerate().map(|(i, s)| ToWorker::Job(10 + i as u64, JobSpec::Scan(s))));
        let w = encode(to.clone());
        let bytes = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!(w.blocks, vec![bytes(&[0.5, -0.5, 0.25, 0.0]), bytes(&[1.0, 0.0])], "the boxes' IQ are blocks");
        assert_eq!(decode::<ToWorker>(w), Ok(to));

        let info = DeviceInfo { driver: "rtlsdr".into(), id: "00000001".into(), label: "RTL-SDR".into() };
        let from = vec![
            FromWorker::Job { id: 1, msgs: vec![json!({ "Done": null }), json!({ "Note": "Sweeping…" })], done: true },
            FromWorker::Usb(Ok(info)),
            FromWorker::Usb(Err("no radio".into())),
            FromWorker::Mixed { id: 4, iq: vec![1.0, 2.0], rate: 48e3, meas: json!({ "snr_db": 20.0 }) },
            FromWorker::Flowed { id: 5, run: Ok(vec![("flow_probe".into(), json!({ "block": "scope1" }))]) },
            FromWorker::Flowed { id: 6, run: Err("an input is not connected".into()) },
        ];
        let w = encode(from.clone());
        assert_eq!(w.blocks.len(), 1, "the mixed IQ is a block");
        assert_eq!(decode::<FromWorker>(w), Ok(from));
    }

    #[test]
    fn a_monitor_spec_carries_its_watch_list() {
        let m: crate::ui::activity::MonitorSpec = serde_json::from_value(json!({ "range": [1e6, 2e6], "links": false, "dwell_s": 0.1, "snip": true, "heat": [], "watch": [[1.1e6, 1.2e6]] })).unwrap();
        let live = crate::engine::Spec::live(&m).unwrap();
        assert_eq!(*live.lock().unwrap(), vec![(1.1e6, 1.2e6)]);
        assert_eq!(serde_json::to_value(&m).unwrap()["watch"], json!([[1.1e6, 1.2e6]]));
        assert!(serde_json::from_value::<crate::ui::activity::MonitorSpec>(json!({ "range": [1e6, 2e6] })).is_err(), "a spec missing its fields");
    }

    #[test]
    fn a_damaged_batch_is_an_error() {
        let mut w = encode(vec![FromWorker::Speakers(vec![1.0])]);
        w.blocks.push(Vec::new());
        assert!(decode::<FromWorker>(w.clone()).is_err(), "a block too many");
        w.blocks.clear();
        assert!(decode::<FromWorker>(w).is_err(), "a block missing");
        assert!(decode::<ToWorker>(Wire { head: "[{\"Nope\":1}]".into(), blocks: Vec::new() }).is_err());
    }
}
