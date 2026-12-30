//! DVB-T, written from ETSI EN 300 744 (DVB-T), EN 302 755 §9.8 (DVB-T2 P1, detection only),
//! EN 300 468 (SDT) and ITU-T H.222.0 (TS, PAT, PMT). See docs/specs/dvbt.md.
//!
//! One channel, `dvbt`, centred on a multiplex:
//! - **Finder** (any radio, from about 1 MS/s): every 0.3 s it reports what is on the channel from
//!   the part of it in view: DVB-T or DVB-T2 (P1 preamble), FFT size and guard interval from the
//!   cyclic prefix, and for DVB-T the TPS (constellation, code rates, hierarchy, cell id) and MER.
//! - **Receiver** (input ≥ the elementary rate, 64/7 MS/s for 8 MHz: HackRF and other wideband
//!   radios): the full chain down to MPEG-TS packets, the service list from PAT/PMT/SDT, and the
//!   selected service written to a .ts file (`record`), which VLC and ffmpeg play.
//!
//! Events: `dvbt_channel` {channel, freq_hz, power_db, kind, mode, guard, constellation,
//! code_rate, hierarchy, lp_code_rate, cell_id, snr_db, offset_hz}; with the receiver also
//! `dvbt_status` {locked, packets, errors, corrected, mer_db, offset_hz, full, recorded_bytes}
//! and `dvbt_services` {services: [{id, name, provider, type, pmt_pid, streams: [{pid, codec, lang}]}]},
//! and `dvbt_sfn` {channel, freq_hz, cell_id, paths: [{delay_us, level_db}]} once a second: the
//! distinct paths of the channel impulse response from the scattered pilots, each delay after the
//! earliest. In a single-frequency network every transmitter is one path, but the cell id names no
//! site, so the paths carry no transmitter names (the Position tab's TDOA takes them as
//! `<MHz>-<n>` once the user lists the sites).
//!
//! Pictures and sound are not decoded: see the open questions in docs/specs/dvbt.md.

pub mod fec;
pub mod finder;
pub mod inner;
pub mod ofdm;
pub mod p1;
pub mod rx;
pub mod synth;
pub mod tps;
pub mod ts;
#[cfg(test)]
mod tests;

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::{Decimator, Resampler};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(DvbtPlugin);
}

/// Seconds of signal per finder report (a DVB-T2 frame is at most 250 ms; two 8K DVB-T frames
/// with 1/4 guard take 152 ms).
pub const BLOCK_S: f64 = 0.3;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// RF centre of the channel (for the channel number); 0 = unknown.
    pub freq_hz: f64,
    /// Channel bandwidth: 8 MHz (UHF) or 7 MHz (VHF band III). 0 = from the channel number.
    pub bw_hz: f64,
    /// Service (program number) to record.
    pub service: Option<u16>,
    /// File to write the selected service to (native builds only); `None` = not recording.
    pub record: Option<String>,
    /// Show the probes inside the decoder (see `sdr_plugin_api::Probe`); off costs nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub probes: bool,
}

impl Settings {
    fn bw(&self) -> f64 {
        if self.bw_hz > 0.0 {
            self.bw_hz
        } else {
            ofdm::channel_of(self.freq_hz).and_then(ofdm::channel_hz).map_or(8e6, |c| c.1)
        }
    }
}

/// Whether a radio running at `rate` can receive the whole multiplex.
pub fn full_capable(rate: f64, bw_hz: f64) -> bool {
    rate >= ofdm::elementary_rate(bw_hz) * 0.999
}

/// The finder on samples read straight from a radio at `rate` (e.g. during a scan): resampled to
/// the working rate and analysed. Give it at least [`BLOCK_S`] seconds.
pub fn find(iq: &[Complex32], rate: f64, bw_hz: f64) -> finder::Finding {
    let fw = finder::working_rate(rate, bw_hz).1;
    let mut x = Vec::with_capacity((iq.len() as f64 * fw / rate) as usize + 16);
    Front::new(rate, fw).process(iq, &mut x);
    finder::analyse(&x, fw, bw_hz)
}

/// The sample rate to ask a radio for: the smallest that receives a whole multiplex if it has one,
/// else the widest view up to 2.4 MS/s (an RTL-SDR's highest rate without dropped samples).
pub fn best_rate(rates: &[f64], bw_hz: f64) -> Option<f64> {
    let full = rates.iter().copied().filter(|&r| full_capable(r, bw_hz) && r <= 20e6).reduce(f64::min);
    full.or(rates.iter().copied().filter(|&r| r <= 2.4e6).reduce(f64::max))
}

struct DvbtPlugin;

impl RxChannelPlugin for DvbtPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "dvbt", name: "DVB-T channel finder and receiver", min_sample_rate: 1_000_000.0 }
    }

    fn max_sample_rate(&self) -> Option<f64> {
        Some(20_000_000.0)
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Channel::new(s, input_rate)))
    }
}

/// Any input rate → the working rate: integer decimation, then a fractional resampler (skipped
/// when the rates already match).
struct Front {
    dec: Decimator,
    re: Option<(Resampler, Resampler)>,
    tmp: Vec<Complex32>,
    parts: [Vec<f32>; 4],
}

impl Front {
    fn new(input: f64, out: f64) -> Self {
        let factor = ((input / out * 1.0001).floor() as usize).max(1);
        let r = input / factor as f64;
        let re = ((r - out).abs() > 1e-6 * out).then(|| (Resampler::new(r, out), Resampler::new(r, out)));
        Self { dec: Decimator::new(factor), re, tmp: Vec::new(), parts: Default::default() }
    }

    fn process(&mut self, iq: &[Complex32], out: &mut Vec<Complex32>) {
        let Some((rr, ri)) = &mut self.re else {
            self.dec.process(iq, out);
            return;
        };
        self.tmp.clear();
        self.dec.process(iq, &mut self.tmp);
        let [re, im, ro, io] = &mut self.parts;
        re.clear();
        im.clear();
        ro.clear();
        io.clear();
        re.extend(self.tmp.iter().map(|s| s.re));
        im.extend(self.tmp.iter().map(|s| s.im));
        rr.process(re, ro);
        ri.process(im, io);
        out.extend(ro.iter().zip(io.iter()).map(|(&a, &b)| Complex32::new(a, b)));
    }
}

fn event(kind: &str, payload: Value) -> PluginEvent {
    PluginEvent { source: 0, kind: kind.into(), payload }
}

struct Channel {
    s: Settings,
    bw: f64,
    full: bool,
    fw: f64,
    front: Front,
    x: Vec<Complex32>,
    block: Vec<Complex32>,
    /// Working-rate samples to let pass unsearched: at the full rate one search of a 0.3 s block
    /// takes about 0.35 s, so after a search that found nothing to lock (a DVB-T2 multiplex) the
    /// next two blocks are skipped and the radio's thread keeps up.
    idle: usize,
    rx: Option<Box<rx::Rx>>,
    last: Option<finder::Finding>,
    demux: ts::Demux,
    filter: Option<ts::ServiceFilter>,
    #[cfg(not(target_arch = "wasm32"))]
    file: Option<std::io::BufWriter<std::fs::File>>,
    recorded: u64,
    /// Working-rate samples since the last status, and since the last good packet.
    since_status: usize,
    since_good: usize,
    error: Option<String>,
    /// The equalised data cells (one in 8), before the demapper.
    cells: sdr_plugin_api::Probe,
}

impl Channel {
    fn new(s: Settings, input_rate: f64) -> Self {
        let bw = s.bw();
        let full = full_capable(input_rate, bw);
        let fw = if full { ofdm::elementary_rate(bw) } else { finder::working_rate(input_rate, bw).1 };
        let mut c = Self {
            bw,
            full,
            fw,
            front: Front::new(input_rate, fw),
            x: Vec::new(),
            block: Vec::new(),
            idle: 0,
            rx: None,
            last: None,
            demux: ts::Demux::default(),
            filter: None,
            #[cfg(not(target_arch = "wasm32"))]
            file: None,
            recorded: 0,
            since_status: 0,
            since_good: 0,
            error: None,
            cells: sdr_plugin_api::Probe::new("cells", "constellation", fw / 8.0, 1.0),
            s: Settings::default(),
        };
        c.apply(s);
        c
    }

    /// Takes new settings: a new service or file starts (or stops) a recording.
    fn apply(&mut self, s: Settings) {
        let rec_changed = s.record != self.s.record || s.service != self.s.service;
        self.cells.on = s.probes;
        if let Some(rx) = &mut self.rx {
            rx.cells = s.probes.then(Vec::new);
        }
        self.s = s;
        if !rec_changed {
            return;
        }
        self.filter = self.s.service.map(ts::ServiceFilter::new);
        self.recorded = 0;
        self.error = None;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.file = None;
            if let (Some(path), Some(_)) = (&self.s.record, self.s.service) {
                match std::fs::File::create(path) {
                    Ok(f) => self.file = Some(std::io::BufWriter::new(f)),
                    Err(e) => self.error = Some(format!("cannot write {path}: {e}")),
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        if self.s.record.is_some() {
            self.error = Some("recording is not available in the browser".into());
        }
    }

    fn status(&self) -> Value {
        let st = self.rx.as_ref().map(|r| r.stats).unwrap_or_default();
        json!({
            "full": self.full,
            "locked": st.locked,
            "packets": st.packets,
            "errors": st.errors,
            "corrected": st.corrected,
            "mer_db": (self.rx.is_some() && st.mer_db != 0.0).then(|| (st.mer_db * 10.0).round() / 10.0),
            "offset_hz": self.rx.as_ref().map(|_| st.offset_hz.round()),
            "recording": self.s.record.is_some() && self.error.is_none(),
            "recorded_bytes": self.recorded,
            "error": self.error,
        })
    }

    /// The `dvbt_sfn` event, when the receiver sees at least one path.
    fn sfn(&self) -> Option<PluginEvent> {
        let paths = self.rx.as_ref()?.paths();
        if paths.is_empty() {
            return None;
        }
        let r = |x: f64, k: f64| (x * k).round() / k;
        let list: Vec<Value> = paths.iter().map(|p| json!({ "delay_us": r(p.delay_us, 1000.0), "level_db": r(p.level_db, 10.0) })).collect();
        let freq = (self.s.freq_hz > 0.0).then_some(self.s.freq_hz);
        Some(event("dvbt_sfn", json!({ "channel": freq.and_then(ofdm::channel_of), "freq_hz": freq, "cell_id": self.last.as_ref().and_then(|f| f.cell_id), "paths": list })))
    }

    fn packet(&mut self, p: &[u8; fec::TS]) {
        self.demux.push(p);
        let Some(f) = &mut self.filter else { return };
        let out = f.filter(p, &self.demux);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(file) = &mut self.file {
            use std::io::Write;
            for q in &out {
                if let Err(e) = file.write_all(q) {
                    self.error = Some(e.to_string());
                    self.file = None;
                    break;
                }
                self.recorded += q.len() as u64;
            }
        }
        let _ = out;
    }
}

impl RxChannel for Channel {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.x.clear();
        self.front.process(iq, &mut self.x);
        let block_len = (BLOCK_S * self.fw) as usize;
        if let Some(mut rx) = self.rx.take() {
            let mut pkts = Vec::new();
            rx.push(&self.x, &mut |p, ok| pkts.push((*p, ok)));
            if let Some(cells) = &mut rx.cells {
                self.cells.iq(cells, out);
                cells.clear();
            }
            self.rx = Some(rx);
            self.since_status += self.x.len();
            self.since_good += self.x.len();
            for (p, ok) in pkts {
                self.since_good = if ok { 0 } else { self.since_good };
                self.packet(&p);
            }
            if std::mem::take(&mut self.demux.changed) {
                let list: Vec<Value> = self.demux.services.values().map(|s| s.json()).collect();
                out.events.push(event("dvbt_services", json!({ "services": list })));
            }
            if self.since_status as f64 >= self.fw {
                self.since_status = 0;
                if let Some(f) = &self.last {
                    let mut e = f.event(self.s.freq_hz);
                    if let Some(st) = self.rx.as_ref().map(|r| r.stats).filter(|s| s.mer_db != 0.0) {
                        e["snr_db"] = json!((st.mer_db * 10.0).round() / 10.0);
                    }
                    out.events.push(event("dvbt_channel", e));
                }
                out.events.push(event("dvbt_status", self.status()));
                out.events.extend(self.sfn());
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(f) = &mut self.file {
                    use std::io::Write;
                    let _ = f.flush();
                }
            }
            // Lost: no correctable packet for 3 s → search again.
            if self.since_good as f64 > 3.0 * self.fw {
                self.rx = None;
                self.since_good = 0;
            }
            return;
        }
        let skip = self.idle.min(self.x.len());
        self.idle -= skip;
        self.block.extend_from_slice(&self.x[skip..]);
        if self.block.len() < block_len {
            return;
        }
        let f = finder::analyse(&self.block, self.fw, self.bw);
        out.events.push(event("dvbt_channel", f.event(self.s.freq_hz)));
        if self.full {
            if let Some(mut rx) = rx::Rx::new(&f, self.fw).map(Box::new) {
                rx.cells = self.s.probes.then(Vec::new);
                let block = std::mem::take(&mut self.block);
                let mut pkts = Vec::new();
                rx.push(&block, &mut |p, _| pkts.push(*p));
                self.rx = Some(rx);
                pkts.iter().for_each(|p| self.packet(p));
            } else {
                self.idle = 2 * block_len;
            }
            out.events.push(event("dvbt_status", self.status()));
        }
        self.last = Some(f);
        if self.rx.is_some() {
            out.events.extend(self.sfn()); // just locked
        }
        self.block.clear();
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.s).unwrap_or_default()
    }

    fn set_settings(&mut self, mut settings: Value) -> Result<()> {
        if let Some(on) = sdr_plugin_api::probes_only(&settings) {
            self.apply(Settings { probes: on, ..self.s.clone() });
            return Ok(());
        }
        sdr_plugin_api::keep_probes(&mut settings, self.s.probes);
        let s: Settings = serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        self.apply(s);
        Ok(())
    }
}
