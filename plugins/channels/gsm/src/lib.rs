//! GSM downlink **broadcast** decoder (receive-only) and the GSMTAP/pcap export sink.
//!
//! This decodes only the unencrypted downlink control channels — FCCH (tone lock), SCH (frame
//! number + BSIC) and BCCH (System Information) — and reports **network/cell identity only**:
//! ARFCN, BSIC (NCC/BCC), MCC, MNC, LAC, Cell ID and the SI3/SI2 broadcast parameters (CCCH
//! config, T3212, access-min level, neighbour ARFCN list). This is the exact boundary
//! RustSDR's `cellscan` already respects.
//!
//! Hard privacy rules (spec §0, enforced in code):
//! - **Broadcast/signalling only.** No voice, no SMS, no dedicated channels, no A5 — there is no
//!   TCH/speech path in this crate at all.
//! - **No subscriber identities.** The broadcast path carries no IMSI/TMSI, so the decoder never
//!   sees one. The optional CCCH-statistics path counts paging-channel activity by RR *message
//!   class* only (how many paging requests and immediate assignments) and never reads the identity
//!   octets a paging request carries; the [`privacy`] module stays ready to salted-hash or drop any
//!   Mobile Identity should that ever change, and [`export::exportable`] refuses to write any paging
//!   (PCH) frame to pcap or the loopback. A self-check test asserts no cleartext identity reaches
//!   output.
//!
//! The GSM physical layer, channel coding and MCC/MNC/LAC/CI parse are reused from the clean-room
//! implementation in `cellscan` (`sdr_ch_cellscan::gsm`); this crate adds the extra SI parsing
//! ([`si`]), the cell-info event, and the export framing ([`export`]).
//!
//! Events: `gsm` (one merged cell record, refreshed, with `power_dbfs` and `rx_time_us`: the start
//! of the last SCH's frame by the receive clock, samples since the channel started over the rate,
//! modulo the 4.615 ms frame; `rx_at_s` unwrapped; and, once any CCCH block is seen, the
//! `paging`/`immediate_assignment`/`ccch_blocks` activity counts) and `gsm_block` (each decoded
//! BCCH block as hex, for GSMTAP export by the host).

pub mod export;
pub mod privacy;
pub mod si;

use num_complex::Complex32;
use sdr_ch_cellscan::gsm;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::{Decimator, Fir, Resampler};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(GsmPlugin);
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// RF frequency of the channel, set by the host: gives the ARFCN/band. 0 = unknown.
    pub freq_hz: f64,
}

/// Any input rate → GSM working rate (2 samples/symbol): integer decimation then a fractional
/// resampler, with a low-pass that keeps the FCCH tone (+67.7 kHz). Same front end as `cellscan`.
struct Front {
    dec: Decimator,
    re: Resampler,
    im: Resampler,
    fir: Fir,
    tmp: Vec<Complex32>,
    parts: [Vec<f32>; 4],
}

impl Front {
    fn new(input: f64) -> Self {
        let factor = ((input / gsm::RATE).floor() as usize).max(1);
        let r = input / factor as f64;
        Self {
            dec: Decimator::new(factor),
            re: Resampler::new(r, gsm::RATE),
            im: Resampler::new(r, gsm::RATE),
            fir: Fir::lowpass(65, 0.21),
            tmp: Vec::new(),
            parts: Default::default(),
        }
    }

    fn process(&mut self, iq: &[Complex32], out: &mut Vec<Complex32>) {
        self.tmp.clear();
        self.dec.process(iq, &mut self.tmp);
        let [re, im, ro, io] = &mut self.parts;
        re.clear();
        im.clear();
        ro.clear();
        io.clear();
        re.extend(self.tmp.iter().map(|s| s.re));
        im.extend(self.tmp.iter().map(|s| s.im));
        self.re.process(re, ro);
        self.im.process(im, io);
        let start = out.len();
        out.extend(ro.iter().zip(io.iter()).map(|(&a, &b)| Complex32::new(a, b)));
        self.fir.process(&mut out[start..]);
    }
}

struct GsmPlugin;

impl RxChannelPlugin for GsmPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "gsm", name: "GSM cell info (broadcast)", min_sample_rate: gsm::RATE }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let settings: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Channel { settings, front: Front::new(input_rate), x: Vec::new(), rx: gsm::GsmRx::default(), cell: Map::new(), sch: None, sch_at: None, power: (0.0, 0), blocks: 0, ccch: Default::default() }))
    }
}

struct Channel {
    settings: Settings,
    front: Front,
    x: Vec<Complex32>,
    rx: gsm::GsmRx,
    /// The merged cell record, built up as SI messages arrive.
    cell: Map<String, Value>,
    sch: Option<gsm::Sch>,
    /// Start of the last SCH's frame, in samples at [`gsm::RATE`] since the channel started.
    sch_at: Option<f64>,
    /// (sum of |x|², count) for the power readout.
    power: (f64, usize),
    blocks: u32,
    /// Paging-channel activity: (paging requests, immediate assignments, CCCH blocks seen). Counts
    /// of RR message classes only — never any subscriber identity (see [`privacy`]).
    ccch: (u32, u32, u32),
}

fn event(kind: &str, payload: Value) -> PluginEvent {
    PluginEvent { source: 0, kind: kind.into(), payload }
}

fn db(power: f64) -> f64 {
    10.0 * power.max(1e-20).log10()
}

impl Channel {
    /// Merge the decodable fields of one BCCH System Information block into the cell record.
    fn merge_si(&mut self, m: &[u8; 23]) {
        let c = &mut self.cell;
        if let Some(info) = gsm::parse_si(m) {
            c.insert("mcc".into(), json!(info.mcc));
            c.insert("mnc".into(), json!(info.mnc));
            c.insert("lac".into(), json!(info.lac));
            if let Some(cid) = info.cid {
                c.insert("cid".into(), json!(cid));
            }
        }
        if let Some(p) = si::parse_si3(m) {
            c.insert("ccch_combined".into(), json!(p.ccch_combined));
            c.insert("bs_ag_blks_res".into(), json!(p.bs_ag_blks_res));
            c.insert("bs_pa_mfrms".into(), json!(p.bs_pa_mfrms));
            c.insert("t3212_min".into(), json!(p.t3212_min));
            c.insert("ms_txpwr_max_cch".into(), json!(p.ms_txpwr_max_cch));
            c.insert("rxlev_access_min".into(), json!(p.rxlev_access_min));
            c.insert("rxlev_access_min_dbm".into(), json!(p.rxlev_access_min_dbm()));
        }
        if let Some(n) = si::parse_si2_neighbours(m) {
            c.insert("neighbours".into(), json!(n));
        }
    }

    /// The cell record to emit: the merged SI fields plus the physical-layer context.
    fn cell_event(&self) -> Value {
        let mut c = self.cell.clone();
        let band = gsm::hz_arfcn(self.settings.freq_hz);
        c.insert("freq_hz".into(), json!(self.settings.freq_hz));
        c.insert("arfcn".into(), json!(band.map(|b| b.1)));
        c.insert("band".into(), json!(band.map(|b| b.0)));
        if let Some(s) = self.sch {
            c.insert("bsic".into(), json!(s.bsic));
            c.insert("ncc".into(), json!(s.bsic >> 3 & 7));
            c.insert("bcc".into(), json!(s.bsic & 7));
            c.insert("fn".into(), json!(s.frame_number()));
        }
        if let Some(at) = self.sch_at {
            c.insert("rx_time_us".into(), json!(gsm::frame_time_us(at)));
            c.insert("rx_at_s".into(), json!(at / gsm::RATE));
        }
        if self.power.1 > 0 {
            c.insert("power_db".into(), json!(db(self.power.0 / self.power.1 as f64)));
            c.insert("power_dbfs".into(), json!(db(self.power.0 / self.power.1 as f64)));
        }
        let (paging, assign, ccch_blocks) = self.ccch;
        if ccch_blocks > 0 {
            c.insert("ccch_blocks".into(), json!(ccch_blocks));
            c.insert("paging".into(), json!(paging));
            c.insert("immediate_assignment".into(), json!(assign));
        }
        Value::Object(c)
    }
}

impl RxChannel for Channel {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.x.clear();
        self.front.process(iq, &mut self.x);
        self.power.0 += self.x.iter().map(|s| s.norm_sqr() as f64).sum::<f64>();
        self.power.1 += self.x.len();
        let band = gsm::hz_arfcn(self.settings.freq_hz);
        let mut found = Vec::new();
        self.rx.process(&self.x, &mut found);
        for f in found {
            match f {
                gsm::Found::Fcch(_) => {}
                gsm::Found::Sch(s, at) => (self.sch, self.sch_at) = (Some(s), Some(at)),
                // Paging-channel activity: count the RR message class, never an identity (§0).
                gsm::Found::Ccch(kind, _) => {
                    self.ccch.2 += 1;
                    match kind {
                        gsm::Ccch::Paging => self.ccch.0 += 1,
                        gsm::Ccch::Assignment => self.ccch.1 += 1,
                        gsm::Ccch::Other => {}
                    }
                }
                gsm::Found::Block(m, fn_) => {
                    self.blocks += 1;
                    self.merge_si(&m);
                    // Raw block for GSMTAP export (channel is always BCCH on this path; §0.5).
                    let data: String = m.iter().map(|b| format!("{b:02x}")).collect();
                    out.events.push(event(
                        "gsm_block",
                        json!({"arfcn": band.map(|b| b.1), "band": band.map(|b| b.0), "fn": fn_, "ts": 0, "channel": "bcch", "data": data}),
                    ));
                    // The refreshed cell record (identity-free; a tripwire guards that below).
                    let cell = self.cell_event();
                    debug_assert!(!privacy::leaks_identity(&cell), "a subscriber identity reached the cell output");
                    out.events.push(event("gsm", cell));
                    self.power = (0.0, 0);
                }
            }
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        self.settings = serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_ch_cellscan::synth;

    /// SI3: MCC 238, MNC 01, LAC 0x1234, CI 0xBEEF (same vector as cellscan's test).
    fn si3() -> [u8; 23] {
        let mut m = [0x2Bu8; 23];
        m[..10].copy_from_slice(&[0x49, 0x06, 0x1B, 0xBE, 0xEF, 0x32, 0xF8, 0x10, 0x12, 0x34]);
        m
    }

    fn run(freq_hz: f64, rate: f64, iq: &[Complex32]) -> Vec<PluginEvent> {
        let mut ch = GsmPlugin.create(json!({ "freq_hz": freq_hz }), rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(8192) {
            ch.process(c, &mut out);
        }
        out.events
    }

    /// An SI2 whose neighbour bitmap lists a few ARFCNs (for the panel's neighbour list).
    fn si2(neighbours: &[u16]) -> [u8; 23] {
        let mut m = [0x2Bu8; 23];
        m[1] = 0x06;
        m[2] = si::TYPE_SI2;
        m[3..19].copy_from_slice(&si::set_bitmap0(neighbours));
        m
    }

    #[test]
    fn decodes_broadcast_cell_and_exports_pcap() {
        let (freq, rate) = (947.0e6, 1.0e6); // GSM900 ARFCN 60
        let neighbours = vec![1u16, 60, 124];
        let si = [si3(), si2(&neighbours)];
        let iq = synth::c0(0x2D, &si, 51 * 6, rate, 1500.0, 20.0, 9);
        let ev = run(freq, rate, &iq);

        let cell = &ev.iter().rev().find(|e| e.kind == "gsm").expect("gsm cell event").payload;
        assert_eq!(cell["arfcn"], 60);
        assert_eq!((cell["mcc"].as_str(), cell["mnc"].as_str()), (Some("238"), Some("01")));
        assert_eq!((cell["lac"].as_u64(), cell["cid"].as_u64()), (Some(0x1234), Some(0xBEEF)));
        assert_eq!((cell["bsic"].as_u64(), cell["ncc"].as_u64(), cell["bcc"].as_u64()), (Some(0x2D), Some(5), Some(5)));
        assert_eq!(cell["neighbours"], json!(neighbours));
        assert!(cell["power_db"].as_f64().is_some());
        assert_eq!(cell["power_dbfs"], cell["power_db"]);
        assert!((0.0..4615.4).contains(&cell["rx_time_us"].as_f64().unwrap()), "{cell}");
        // The CCCH carried Paging Request Type 1s: counted as paging activity, no identity read.
        assert!(cell["paging"].as_u64().unwrap() >= 1, "paging activity counted: {cell}");
        assert!(cell["ccch_blocks"].as_u64().unwrap() >= 1);
        assert_eq!(cell["immediate_assignment"], 0);

        // Privacy self-check: no cleartext subscriber identity anywhere in the output.
        for e in &ev {
            assert!(!privacy::leaks_identity(&e.payload), "{}: {}", e.kind, e.payload);
        }

        // Every decoded BCCH block can be framed and written to a Wireshark-readable pcap.
        let frames: Vec<(f64, export::Frame)> = ev
            .iter()
            .filter(|e| e.kind == "gsm_block")
            .map(|e| {
                let l3 = hex23(e.payload["data"].as_str().unwrap());
                let tap = export::Gsmtap::bcch(e.payload["arfcn"].as_u64().unwrap() as u16, e.payload["fn"].as_u64().unwrap() as u32, -70, 9);
                (0.0, export::Frame::Gsm { tap, l3 })
            })
            .collect();
        assert!(frames.len() >= 2, "{} blocks", frames.len());
        let pcap = export::pcap_bytes(export::Mode::GsmtapUm, false, &frames);
        assert_eq!(&pcap[0..4], &0xa1b2_c3d4u32.to_le_bytes(), "pcap magic");
        assert_eq!(&pcap[20..24], &217u32.to_le_bytes(), "GSMTAP-UM link type");
        assert_eq!(pcap[24 + 16], 0x02, "first record is a GSMTAP packet");

        // Pure noise decodes nothing.
        let mut rng = synth::Rng::new(5);
        let noise: Vec<Complex32> = (0..500_000).map(|_| rng.gauss(0.1)).collect();
        assert!(run(freq, rate, &noise).iter().all(|e| e.kind != "gsm"));
    }

    fn hex23(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&GsmPlugin);
    }
}
