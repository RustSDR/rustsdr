//! Amateur digital TV (DATV): DVB-S (ETSI EN 300 421) and DVB-S2 (EN 302 307-1) at the symbol
//! rates hams use, 66k–2M symbols/s: the QO-100 wideband transponder through an LNB, and
//! terrestrial DATV on 437 and 1255 MHz.
//!
//! One channel, `datv`, centred on the signal, with its symbol rate in the settings. The front end
//! (`demod`) gives symbols; the DVB-S2 receiver looks for PL headers and the DVB-S receiver for
//! sync bytes under every code rate and phase, so the standard and the MODCOD or code rate are
//! found by themselves. Out come MPEG-TS packets: the service list (PAT/PMT/SDT, from
//! `sdr_ch_dvbt::ts`) and, when asked, the whole stream written to a .ts file. Pictures and sound
//! are not decoded (H.264/H.265 need a licence-compatible decoder).
//!
//! A DVB-S2 signal can carry several input streams (MIS): the setting `isi` picks one, else the
//! first seen is followed. A generic stream carrying GSE gives its PDUs as events instead of TS.
//!
//! Events: `datv_status` {standard, locked, symbol_rate, modulation, frame, frames, bad_frames,
//! packets, errors, mer_db, offset_hz, isi, isis, stream, pdus, recording, recorded_bytes, error}
//! four times a second, `datv_services` {services: [{id, name, provider, type, pmt_pid, streams}]}
//! when it changes, and `datv_gse` {isi, protocol, protocol_type, label, length, src, dst} for
//! each GSE PDU.

pub mod bb;
pub mod bch;
pub mod demod;
pub mod dvbs;
pub mod gse;
pub mod ldpc;
mod ldpc_tables;
pub mod pl;
pub mod s2;
pub mod synth;
#[cfg(test)]
mod tests;

use num_complex::Complex32;
use sdr_ch_dvbt::fec::TS;
use sdr_ch_dvbt::ts;
use sdr_core::{Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(DatvPlugin);
}

/// Symbols per second when the settings give none (a common QO-100 rate).
pub const DEFAULT_SYMBOL_RATE: f64 = 333_000.0;
/// GSE PDU events per block of input at most (an IP stream can carry hundreds a second).
const GSE_EVENTS: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Symbols per second; 0 = 333k.
    pub symbol_rate: f64,
    /// File to write the transport stream to (native builds only); `None` = not recording.
    pub record: Option<String>,
    /// The input stream to follow when a DVB-S2 signal carries several; `None` = the first seen.
    pub isi: Option<u8>,
}

impl Settings {
    fn symbol_rate(&self) -> f64 {
        if self.symbol_rate > 0.0 { self.symbol_rate } else { DEFAULT_SYMBOL_RATE }
    }
}

struct DatvPlugin;

impl RxChannelPlugin for DatvPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "datv", name: "Amateur digital TV (DVB-S/S2)", min_sample_rate: 250_000.0 }
    }

    fn max_sample_rate(&self) -> Option<f64> {
        Some(10_000_000.0)
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Channel::new(s, input_rate)))
    }
}

fn event(kind: &str, payload: Value) -> PluginEvent {
    PluginEvent { source: 0, kind: kind.into(), payload }
}

struct Channel {
    s: Settings,
    input_rate: f64,
    /// `None` when the input is too slow for the symbol rate.
    front: Option<demod::Front>,
    syms: Vec<Complex32>,
    s2: Box<s2::Rx>,
    dvbs: Box<dvbs::Rx>,
    demux: ts::Demux,
    #[cfg(not(target_arch = "wasm32"))]
    file: Option<std::io::BufWriter<std::fs::File>>,
    recorded: u64,
    since_status: usize,
    error: Option<String>,
}

impl Channel {
    fn new(s: Settings, input_rate: f64) -> Self {
        let mut c = Self {
            s: Settings::default(),
            input_rate,
            front: None,
            syms: Vec::new(),
            s2: Box::default(),
            dvbs: Box::new(dvbs::Rx::new(DEFAULT_SYMBOL_RATE, None)),
            demux: ts::Demux::default(),
            #[cfg(not(target_arch = "wasm32"))]
            file: None,
            recorded: 0,
            since_status: 0,
            error: None,
        };
        c.restart(s.symbol_rate());
        c.apply(s);
        c
    }

    fn restart(&mut self, sr: f64) {
        self.front = demod::Front::new(self.input_rate, sr);
        (self.s2, self.dvbs, self.demux) = (Box::default(), Box::new(dvbs::Rx::new(sr, None)), ts::Demux::default());
        self.s2.bb.set_wanted(self.s.isi);
        self.error = self.front.is_none().then(|| format!("{:.0} kS/s needs the radio at {:.2} MS/s or more", sr / 1e3, 1.5 * sr / 1e6));
    }

    /// Takes new settings: a new symbol rate restarts the receivers, a new file the recording.
    fn apply(&mut self, s: Settings) {
        if s.symbol_rate() != self.s.symbol_rate() {
            self.restart(s.symbol_rate());
        }
        self.s2.bb.set_wanted(s.isi);
        if s.record != self.s.record {
            self.recorded = 0;
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.file = None;
                if let Some(path) = &s.record {
                    match std::fs::File::create(path) {
                        Ok(f) => self.file = Some(std::io::BufWriter::new(f)),
                        Err(e) => self.error = Some(format!("cannot write {path}: {e}")),
                    }
                }
            }
            #[cfg(target_arch = "wasm32")]
            if s.record.is_some() {
                self.error = Some("recording is not available in the browser".into());
            }
        }
        self.s = s;
    }

    fn status(&self) -> Value {
        let s2 = &self.s2.stats;
        let (standard, modulation, frame, packets, errors, mer, offset) = if s2.locked {
            let p = s2.pls.unwrap_or(pl::Pls { modcod: 0, short: false, pilots: false });
            let frame = format!("{}{}", if p.short { "short" } else { "normal" }, if p.pilots { ", pilots" } else { "" });
            (Some("DVB-S2"), Some(p.name()), Some(frame), s2.packets, s2.errors, Some(s2.mer_db), Some(self.s2.freq()))
        } else if self.dvbs.locked() {
            let (p, e) = self.dvbs.counts();
            (Some("DVB-S"), self.dvbs.code_rate().map(|r| format!("QPSK {r}")), None, p, e, self.dvbs.mer_db(), Some(self.dvbs.freq()))
        } else {
            (None, None, None, 0, 0, None, None)
        };
        json!({
            "standard": standard,
            "locked": standard.is_some(),
            "symbol_rate": self.s.symbol_rate(),
            "modulation": modulation,
            "frame": frame,
            "frames": s2.frames,
            "bad_frames": s2.bad_frames,
            "packets": packets,
            "errors": errors,
            "mer_db": mer.map(|m| (m * 10.0).round() / 10.0),
            "offset_hz": offset.map(|w| (w as f64 * self.s.symbol_rate() / std::f64::consts::TAU).round()),
            "isi": self.s2.bb.isi,
            "isis": self.s2.bb.isis,
            "stream": match standard {
                Some("DVB-S2") => self.s2.bb.kind,
                Some(_) => Some("TS"),
                None => None,
            },
            "pdus": self.s2.bb.pdu_count,
            "recording": self.s.record.is_some() && self.error.is_none(),
            "recorded_bytes": self.recorded,
            "error": self.error,
        })
    }

    fn packet(&mut self, p: &[u8; TS]) {
        self.demux.push(p);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(file) = &mut self.file {
            use std::io::Write;
            match file.write_all(p) {
                Ok(()) => self.recorded += TS as u64,
                Err(e) => {
                    self.error = Some(e.to_string());
                    self.file = None;
                }
            }
        }
    }
}

impl RxChannel for Channel {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let Some(front) = &mut self.front else { return };
        self.syms.clear();
        front.process(iq, &mut self.syms);
        let mut pkts: Vec<[u8; TS]> = Vec::new();
        // Each receiver runs unless the other one holds the signal.
        if !self.dvbs.locked() {
            self.s2.push(&self.syms, &mut |p, _| pkts.push(*p));
        }
        if !self.s2.stats.locked {
            self.dvbs.push(&self.syms, &mut |p, _| pkts.push(*p));
        }
        pkts.iter().for_each(|p| self.packet(p));
        let isi = self.s2.bb.isi;
        for pdu in self.s2.bb.pdus.drain(..).take(GSE_EVENTS) {
            let mut j = pdu.json();
            j["isi"] = json!(isi);
            out.events.push(event("datv_gse", j));
        }
        if std::mem::take(&mut self.demux.changed) {
            let list: Vec<Value> = self.demux.services.values().map(|s| s.json()).collect();
            out.events.push(event("datv_services", json!({ "services": list })));
        }
        self.since_status += self.syms.len();
        if self.since_status as f64 >= 0.25 * self.s.symbol_rate() {
            self.since_status = 0;
            out.events.push(event("datv_status", self.status()));
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(f) = &mut self.file {
                use std::io::Write;
                let _ = f.flush();
            }
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.s).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings = serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        self.apply(s);
        Ok(())
    }
}
