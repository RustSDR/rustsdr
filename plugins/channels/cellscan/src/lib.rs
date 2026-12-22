//! Cell scanner: GSM and LTE base stations as a frequency reference. Base stations hold their
//! carrier to 0.05 ppm, so the offset at which the receiver sees one is the receiver's own clock
//! error. Two channels: `cellscan` (GSM, one 200 kHz carrier) and `cellscan_lte` (LTE, the centre
//! 1.08 MHz).
//!
//! Scope, deliberately narrow: only broadcast cell information and the carrier offset. On GSM it
//! reads timeslot 0 of the beacon carrier in frames 0–5 of the 51-multiframe (FCCH, SCH, BCCH
//! System Information 3/4); on LTE only PSS/SSS. It never demodulates CCCH/paging, dedicated or
//! traffic channels, voice or anything encrypted, and never outputs subscriber identities.
//!
//! Events: `cell` (one per cell, refreshed: tech, arfcn/freq_hz, power_db, offset_hz, ppm, and
//! bsic/mcc/mnc/lac/cid or pci), `calibration` {ppm, stddev, samples, min, max} and, on GSM,
//! `gsm_block` (each decoded BCCH block, hex) for GSMTAP export by the host.
//!
//! `ppm` is offset / carrier: positive when cells appear above their nominal frequency, i.e. the
//! receiver's clock runs slow; the correction to apply to the receiver is its negative.

pub mod calibrate;
pub mod gsm;
pub mod lte;
pub mod synth;

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::{Decimator, Fir, Resampler};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(CellScan { lte: false });
    reg.add_rx_channel(CellScan { lte: true });
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// RF frequency of the channel, set by the host: gives ppm and the ARFCN. 0 = unknown.
    pub freq_hz: f64,
}

/// Offset measurements; the summary ignores outliers (false detections) far from the median.
#[derive(Default)]
pub struct Stats(Vec<f64>);

impl Stats {
    pub fn push(&mut self, x: f64) {
        self.0.push(x);
        if self.0.len() > 400 {
            self.0.remove(0);
        }
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// (mean, stddev, min, max, count) of the values within `tol` of the median.
    pub fn summary(&self, tol: f64) -> Option<(f64, f64, f64, f64, usize)> {
        let mut v = self.0.clone();
        v.sort_by(f64::total_cmp);
        let med = *v.get(v.len() / 2)?;
        v.retain(|x| (x - med).abs() <= tol);
        let n = v.len() as f64;
        let mean = v.iter().sum::<f64>() / n;
        let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n).sqrt();
        Some((mean, sd, v[0], v[v.len() - 1], v.len()))
    }
}

/// `cell` fields shared by both technologies, and the `calibration` event.
fn report(tech: &str, stats: &Stats, tol: f64, freq_hz: f64, power_db: f64) -> Option<(Value, Value)> {
    let (mean, sd, min, max, n) = stats.summary(tol)?;
    let ppm = |hz: f64| (freq_hz > 0.0).then(|| hz / freq_hz * 1e6);
    let cell = json!({"tech": tech, "freq_hz": freq_hz, "power_db": power_db, "offset_hz": mean, "ppm": ppm(mean)});
    let cal = json!({"tech": tech, "ppm": ppm(mean), "stddev": ppm(sd), "min": ppm(min), "max": ppm(max), "offset_hz": mean, "samples": n});
    Some((cell, cal))
}

fn event(kind: &str, payload: Value) -> PluginEvent {
    PluginEvent { source: 0, kind: kind.into(), payload }
}

fn db(power: f64) -> f64 {
    10.0 * power.max(1e-20).log10()
}

/// Any input rate → the working rate: integer decimation, then a fractional resampler.
struct Front {
    dec: Decimator,
    re: Resampler,
    im: Resampler,
    fir: Option<Fir>,
    tmp: Vec<Complex32>,
    parts: [Vec<f32>; 4],
}

impl Front {
    fn new(input: f64, out: f64, fir: Option<Fir>) -> Self {
        let factor = ((input / out).floor() as usize).max(1);
        let r = input / factor as f64;
        Self { dec: Decimator::new(factor), re: Resampler::new(r, out), im: Resampler::new(r, out), fir, tmp: Vec::new(), parts: Default::default() }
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
        if let Some(f) = &mut self.fir {
            f.process(&mut out[start..]);
        }
    }
}

#[derive(Default)]
struct GsmState {
    rx: gsm::GsmRx,
    stats: Stats,
    /// FCCH bursts seen (the stats keep only the last 400, so their length stops counting).
    bursts: usize,
    power: (f64, usize),
    sch: Option<gsm::Sch>,
    si: Option<gsm::SysInfo>,
    cid: Option<u16>,
}

#[derive(Default)]
struct LteState {
    rx: lte::LteRx,
    buf: Vec<Complex32>,
    skip: usize,
    coarse: Stats,
    exact: Stats,
    pci: Option<u16>,
    /// Searches that found this PCI (the stats keep only the last 400).
    found: usize,
}

enum Tech {
    Gsm(Box<GsmState>),
    Lte(Box<LteState>),
}

struct CellScan {
    lte: bool,
}

impl RxChannelPlugin for CellScan {
    fn descriptor(&self) -> ChannelDescriptor {
        if self.lte {
            ChannelDescriptor { id: "cellscan_lte", name: "Cell scanner · LTE", min_sample_rate: lte::RATE }
        } else {
            ChannelDescriptor { id: "cellscan", name: "Cell scanner · GSM (clock calibration)", min_sample_rate: gsm::RATE }
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let settings: Settings = serde_json::from_value(settings).unwrap_or_default();
        let (front, tech) = if self.lte {
            (Front::new(input_rate, lte::RATE, None), Tech::Lte(Default::default()))
        } else {
            // ~±114 kHz: the 200 kHz channel, keeping the FCCH tone (+67.7 kHz) up to ~45 kHz off.
            (Front::new(input_rate, gsm::RATE, Some(Fir::lowpass(65, 0.21))), Tech::Gsm(Default::default()))
        };
        Ok(Box::new(Channel { settings, front, x: Vec::new(), tech }))
    }
}

struct Channel {
    settings: Settings,
    front: Front,
    x: Vec<Complex32>,
    tech: Tech,
}

/// FCCH bursts between reports (~1 s; 5 per 235 ms multiframe).
const GSM_REPORT: usize = 20;
/// LTE: one search per 100 ms, a report every 5.
const LTE_PERIOD: usize = 192_000;
const LTE_REPORT: usize = 5;

impl RxChannel for Channel {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.x.clear();
        self.front.process(iq, &mut self.x);
        let freq = self.settings.freq_hz;
        match &mut self.tech {
            Tech::Gsm(g) => {
                g.power.0 += self.x.iter().map(|s| s.norm_sqr() as f64).sum::<f64>();
                g.power.1 += self.x.len();
                let mut found = Vec::new();
                g.rx.process(&self.x, &mut found);
                let band = gsm::hz_arfcn(freq);
                for f in found {
                    match f {
                        gsm::Found::Fcch(f) => {
                            g.stats.push(f.offset_hz);
                            g.bursts += 1;
                            if g.bursts.is_multiple_of(GSM_REPORT)
                                && let Some((mut cell, cal)) = report("gsm", &g.stats, 300.0, freq, db(g.power.0 / g.power.1.max(1) as f64))
                            {
                                g.power = (0.0, 0);
                                let si = g.si.as_ref();
                                for (k, v) in [
                                    ("arfcn", json!(band.map(|b| b.1))),
                                    ("band", json!(band.map(|b| b.0))),
                                    ("bsic", json!(g.sch.map(|s| s.bsic))),
                                    ("fn", json!(g.sch.map(|s| s.frame_number()))),
                                    ("mcc", json!(si.map(|s| &s.mcc))),
                                    ("mnc", json!(si.map(|s| &s.mnc))),
                                    ("lac", json!(si.map(|s| s.lac))),
                                    ("cid", json!(g.cid)),
                                ] {
                                    cell[k] = v;
                                }
                                out.events.push(event("cell", cell));
                                out.events.push(event("calibration", cal));
                            }
                        }
                        gsm::Found::Sch(s) => g.sch = Some(s),
                        gsm::Found::Block(m, fn_) => {
                            if let Some(si) = gsm::parse_si(&m) {
                                g.cid = si.cid.or(g.cid);
                                g.si = Some(si);
                            }
                            let data: String = m.iter().map(|b| format!("{b:02x}")).collect();
                            out.events.push(event("gsm_block", json!({"arfcn": band.map(|b| b.1), "band": band.map(|b| b.0), "fn": fn_, "ts": 0, "channel": "bcch", "data": data})));
                        }
                    }
                }
            }
            Tech::Lte(l) => {
                for &s in &self.x {
                    if l.skip > 0 {
                        l.skip -= 1;
                        continue;
                    }
                    l.buf.push(s);
                    if l.buf.len() < lte::BLOCK {
                        continue;
                    }
                    if let Some(f) = l.rx.search(&l.buf) {
                        if l.pci != Some(f.pci) {
                            (l.pci, l.coarse, l.exact, l.found) = (Some(f.pci), Stats::default(), Stats::default(), 0);
                        }
                        l.found += 1;
                        l.coarse.push(f.coarse_hz);
                        l.exact.push(f.exact_hz);
                        let power = db(l.buf.iter().map(|s| s.norm_sqr() as f64).sum::<f64>() / l.buf.len() as f64);
                        if l.found.is_multiple_of(LTE_REPORT)
                            && let Some((mut cell, cal)) = report("lte", &Stats(lte::resolve(&l.coarse.0, &l.exact.0)), 50.0, freq, power)
                        {
                            cell["pci"] = f.pci.into();
                            out.events.push(event("cell", cell));
                            out.events.push(event("calibration", cal));
                        }
                    }
                    l.buf.clear();
                    l.skip = LTE_PERIOD - lte::BLOCK;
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

    fn run(plugin: CellScan, freq_hz: f64, rate: f64, iq: &[Complex32]) -> Vec<PluginEvent> {
        let mut ch = plugin.create(json!({ "freq_hz": freq_hz }), rate).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(8192) {
            ch.process(c, &mut out);
        }
        out.events
    }

    #[test]
    fn gsm_fcch_ppm_and_cell_identity() {
        let si4 = {
            let mut m = [0x2B; 23];
            m[..8].copy_from_slice(&[0x31, 0x06, 0x1C, 0x32, 0xF8, 0x10, 0x12, 0x34]);
            m
        };
        let (freq, ppm, rate) = (935.2e6, 12.3, 1.0e6);
        let iq = synth::c0(0x2D, &[gsm::tests::si3(), si4], 51 * 5, rate, freq * ppm / 1e6, 15.0, 7);
        let ev = run(CellScan { lte: false }, freq, rate, &iq);
        let cal = ev.iter().rev().find(|e| e.kind == "calibration").expect("calibration event");
        let got = cal.payload["ppm"].as_f64().unwrap();
        assert!((got - ppm).abs() < 0.2, "{got} ppm: {}", cal.payload);
        assert!(cal.payload["samples"].as_u64().unwrap() >= 15);
        let cell = &ev.iter().rev().find(|e| e.kind == "cell").unwrap().payload;
        assert_eq!(cell["arfcn"], 1);
        assert_eq!(cell["bsic"], 0x2D);
        assert_eq!((cell["mcc"].as_str(), cell["mnc"].as_str()), (Some("238"), Some("01")));
        assert_eq!((cell["lac"].as_u64(), cell["cid"].as_u64()), (Some(0x1234), Some(0xBEEF)));
        let blocks = ev.iter().filter(|e| e.kind == "gsm_block").count();
        assert!(blocks >= 3, "{blocks} BCCH blocks");
        // Pure noise finds nothing.
        let mut rng = synth::Rng::new(3);
        let noise: Vec<Complex32> = (0..500_000).map(|_| rng.gauss(0.1)).collect();
        assert!(run(CellScan { lte: false }, freq, rate, &noise).is_empty());
    }

    #[test]
    fn lte_pci_and_offset() {
        let freq = 1842.5e6;
        for (pci, off) in [(0, 7_400.0), (1, -12_345.0), (152, 3_000.0), (302, 25_100.0), (503, -800.0)] {
            let mut iq = synth::lte(pci, 52, off, 10.0, pci as u64 + 1);
            iq.drain(..4321);
            let ev = run(CellScan { lte: true }, freq, lte::RATE, &iq);
            let cell = &ev.iter().rev().find(|e| e.kind == "cell").unwrap_or_else(|| panic!("PCI {pci}: no cell")).payload;
            assert_eq!(cell["pci"], pci, "{cell}");
            let got = cell["offset_hz"].as_f64().unwrap();
            assert!((got - off).abs() < 30.0, "PCI {pci}: {got} Hz, want {off}");
            assert!((cell["ppm"].as_f64().unwrap() - off / freq * 1e6).abs() < 0.02);
        }
    }

    #[test]
    fn stats_ignore_outliers() {
        let mut s = Stats::default();
        for x in [100.0, 102.0, 98.0, 5000.0, 101.0, 99.0] {
            s.push(x);
        }
        let (mean, sd, min, max, n) = s.summary(300.0).unwrap();
        assert_eq!((mean, min, max, n), (100.0, 98.0, 102.0, 5));
        assert!((sd - 2f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&CellScan { lte: false });
        sdr_plugin_api::test_rx_channel(&CellScan { lte: true });
    }
}
