//! Cell scanner: GSM, LTE, UMTS and 5G NR base stations as a frequency reference and a list of
//! cells. Base stations hold their carrier to 0.05 ppm, so the offset at which the receiver sees
//! one is the receiver's own clock error. Four channels: `cellscan` (GSM, one 200 kHz carrier),
//! `cellscan_lte` (LTE, the centre 1.08 MHz, and the whole cell for SIB1 when the input rate
//! covers it), `cellscan_umts` and `cellscan_nr`; [`detect`] looks once at a capture for a band
//! scan (LTE, UMTS or NR).
//!
//! Scope, deliberately narrow: only broadcast cell information and the carrier offset. On GSM it
//! reads timeslot 0 of the beacon carrier in frames 0–5 of the 51-multiframe (FCCH, SCH, BCCH
//! System Information 3/4); on LTE PSS/SSS, the reference signals, the PBCH (MIB) and, for SIB1,
//! the PCFICH, the PDCCH's common search space for the SI-RNTI only and the PDSCH it points to; on
//! UMTS the synchronisation channels and the CPICH; on NR the PSS/SSS and PBCH (MIB) of the
//! SS/PBCH block. It never demodulates paging, dedicated or traffic channels, assignments to
//! any other RNTI, voice or anything encrypted, and never outputs subscriber identities (SIB1
//! holds none).
//!
//! Events: `cell` (one per cell, refreshed: tech, arfcn/freq_hz, power_db, offset_hz, ppm, and
//! bsic/mcc/mnc/lac/cid, or pci with earfcn/band/rsrp_db, the MIB fields and from SIB1
//! mcc/mnc/tac/cid/enb_id/cell_barred/freq_band (plmns when shared), or psc on UMTS),
//! and on GSM and LTE `rx_time_us`, a frame start of the cell by the receive clock (samples since
//! the channel started over the rate) modulo the frame period (GSM 4.615 ms from the SCH burst,
//! LTE 10 ms from the PSS/SSS), with `rx_at_s` that frame start unwrapped, and on GSM `power_dbfs`),
//! `calibration` {ppm, stddev, samples, min, max} and, on GSM, `gsm_block` (each decoded BCCH
//! block, hex) for GSMTAP export by the host.
//!
//! `ppm` is offset / carrier: positive when cells appear above their nominal frequency, i.e. the
//! receiver's clock runs slow; the correction to apply to the receiver is its negative.

pub mod calibrate;
pub mod gsm;
pub mod lte;
pub mod nr;
pub mod synth;
pub mod umts;

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::{Decimator, Fir, Resampler};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    for kind in ["gsm", "lte", "umts", "nr"] {
        reg.add_rx_channel(CellScan { kind });
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// RF frequency of the channel, set by the host: gives ppm and the ARFCN. 0 = unknown.
    pub freq_hz: f64,
    /// `cellscan_nr`: subcarrier spacing of the SS/PBCH block, 15 or 30 kHz (n78), read when
    /// the channel starts. 0 = 15.
    pub scs_khz: f64,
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

/// EARFCN, band, RSRP and the MIB fields of an LTE `cell`; `no_mib` when only its PSS and SSS
/// were read (a weak cell, or its PBCH lost under a neighbour's).
fn lte_fields(cell: &mut Value, freq_hz: f64, mib: Option<&lte::Mib>, rsrp_db: Option<f64>) {
    let earfcn = lte::hz_earfcn(freq_hz);
    cell["earfcn"] = json!(earfcn);
    cell["band"] = json!(earfcn.and_then(lte::earfcn_hz).map(|e| e.0));
    cell["rsrp_db"] = json!(rsrp_db.map(|r| (r * 10.0).round() / 10.0));
    if mib.is_none() {
        cell["no_mib"] = true.into();
    }
    if let Some(m) = mib {
        cell["n_rb"] = m.n_rb.into();
        cell["bandwidth_mhz"] = json!([1.4, 3.0, 5.0, 10.0, 15.0, 20.0][[6, 15, 25, 50, 75, 100].iter().position(|&n| n == m.n_rb).unwrap_or(0)]);
        cell["ports"] = m.ports.into();
        cell["sfn"] = m.sfn.into();
        cell["phich"] = format!("{}, Ng {}", if m.phich_extended { "extended" } else { "normal" }, ["1/6", "1/2", "1", "2"][[1, 3, 6, 12].iter().position(|&n| n == m.phich_ng_sixths).unwrap_or(0)]).into();
    }
}

/// The MIB fields of an NR `cell`.
pub fn nr_fields(cell: &mut Value, mib: Option<&nr::Mib>) {
    if let Some(m) = mib {
        for (k, v) in [
            ("sfn", json!(m.sfn)),
            ("ssb_index", json!(m.ssb_index)),
            ("scs_common_khz", json!(m.scs_common_khz)),
            ("k_ssb", json!(m.k_ssb)),
            ("dmrs_typea_pos", json!(m.dmrs_typea_pos)),
            ("coreset0", json!(m.coreset0)),
            ("searchspace0", json!(m.searchspace0)),
            ("cell_barred", json!(m.cell_barred)),
            ("intra_freq_reselection", json!(m.intra_freq_reselection)),
        ] {
            cell[k] = v;
        }
    }
}

/// The SIB1 fields of an LTE `cell`: network(s), tracking area, cell identity.
fn sib1_fields(cell: &mut Value, s: &lte::Sib1) {
    let (mcc, mnc) = &s.plmns[0];
    for (k, v) in [
        ("mcc", json!(mcc)),
        ("mnc", json!(mnc)),
        ("tac", json!(s.tac)),
        ("cid", json!(s.cid)),
        ("enb_id", json!(s.cid >> 8)),
        ("cell_barred", json!(s.barred)),
        ("freq_band", json!(s.band)),
    ] {
        cell[k] = v;
    }
    if s.plmns.len() > 1 {
        cell["plmns"] = s.plmns.iter().map(|(c, n)| format!("{c}-{n}")).collect();
    }
}

/// `iq` at `rate` brought to `out` after the resampler's start-up (its first 64 samples).
fn resample(iq: &[Complex32], rate: f64, out: f64) -> Vec<Complex32> {
    let mut x = Vec::new();
    Front::new(rate, out, None).process(iq, &mut x);
    x.split_off(64.min(x.len()))
}

/// The cell in an LTE capture `iq` at `rate`, and its SIB1 when the capture is as wide as the
/// cell and holds subframe 5 of an even frame (35 ms always does).
fn lte_capture(rx: &lte::LteRx, iq: &[Complex32], rate: f64) -> Option<(lte::Found, Option<lte::Sib1>)> {
    let x = resample(iq, rate, lte::RATE);
    let f = rx.search(x.get(..lte::BLOCK)?)?;
    let Some(mib) = f.pbch.and_then(|p| p.mib) else { return Some((f, None)) };
    let nfft = lte::nfft_for(mib.n_rb);
    let w = nfft as f64 * 15e3;
    if rate < w * 0.999 {
        return Some((f, None));
    }
    // The same instant in the wide resampling: through both fronts' delays back to the input.
    let input = (f.sf0 + 64) as f64 * rate / lte::RATE - Front::delay(rate, lte::RATE);
    let guess = (((input + Front::delay(rate, w)) * w / rate).round() - 64.0).max(0.0) as usize;
    let tw = |n: usize| Complex32::from_polar(1.0, (-std::f64::consts::TAU * f.exact_hz * n as f64 / w % std::f64::consts::TAU) as f32);
    let y: Vec<Complex32> = resample(iq, rate, w).into_iter().enumerate().map(|(n, v)| v * tw(n)).collect();
    // Settle the PSS window to the wide sample.
    let n_rb = mib.n_rb as usize;
    let mut planner = rustfft::FftPlanner::new();
    let mut pss = vec![Complex32::default(); nfft];
    for (n, v) in lte::pss(f.pci % 3).iter().enumerate() {
        pss[lte::bin_rb(6 * n_rb - 31 + n, n_rb, nfft)] = *v;
    }
    planner.plan_fft_inverse(nfft).process(&mut pss);
    let reach = nfft / lte::NFFT + 2;
    let corr = |t: usize| y.get(t..t + nfft).map_or(0.0, |s| s.iter().zip(&pss).map(|(a, b)| a * b.conj()).sum::<Complex32>().norm());
    let t = (guess.saturating_sub(reach)..=guess + reach).max_by(|&a, &b| corr(a).total_cmp(&corr(b)))?;
    // Subframe 5 of the frame with this subframe 0, the one before or the one after: an even one.
    let (frame, sf0) = ((w / 100.0) as isize, t as isize - (nfft * 13 / 2) as isize);
    let fft = planner.plan_fft_forward(nfft);
    let sib1 = [0isize, -1, 1].into_iter().find_map(|j| {
        let sfn = (mib.sfn as isize + j).rem_euclid(1024) as u16;
        let start = usize::try_from(sf0 + j * frame + frame / 2).ok()?;
        sfn.is_multiple_of(2).then(|| lte::sib1(fft.as_ref(), &y, start, f.pci, &mib, sfn)).flatten()
    });
    Some((f, sib1))
}

/// The broadcast searches that report a whole `cell` per block: UMTS and NR.
enum Look {
    Umts(Box<umts::UmtsRx>),
    Nr(Box<nr::NrRx>, f64),
}

impl Look {
    fn new(tech: &str) -> Option<Self> {
        match tech {
            "umts" => Some(Self::Umts(Default::default())),
            "nr15" | "nr30" => {
                let scs = if tech == "nr30" { 30e3 } else { 15e3 };
                Some(Self::Nr(Box::new(nr::NrRx::new(scs)), scs))
            }
            _ => None,
        }
    }

    fn rate(&self) -> f64 {
        match self {
            Self::Umts(_) => umts::RATE,
            Self::Nr(_, scs) => nr::rate(*scs),
        }
    }

    fn block(&self) -> usize {
        match self {
            Self::Umts(_) => umts::BLOCK,
            Self::Nr(rx, _) => rx.block(),
        }
    }

    /// The cell in one block at [`Self::rate`].
    fn search(&self, x: &[Complex32], freq_hz: f64) -> Option<Value> {
        let ppm = |hz: f64| (freq_hz > 0.0).then(|| hz / freq_hz * 1e6);
        let r = |v: f64| (v * 10.0).round() / 10.0;
        match self {
            Self::Umts(rx) => {
                let f = rx.search(x)?;
                let uarfcn = umts::hz_uarfcn(freq_hz);
                Some(json!({"tech": "umts", "freq_hz": freq_hz, "psc": f.psc, "offset_hz": f.offset_hz, "ppm": ppm(f.offset_hz), "uarfcn": uarfcn, "band": uarfcn.and_then(umts::uarfcn_hz).map(|u| u.0), "rscp_db": r(f.rscp_db), "ec_no_db": r(f.ec_no_db)}))
            }
            Self::Nr(rx, scs) => {
                let f = rx.search(x)?;
                let mut cell = json!({"tech": "nr", "freq_hz": freq_hz, "pci": f.pci, "offset_hz": f.offset_hz, "ppm": ppm(f.offset_hz), "scs_khz": scs / 1e3, "ss_rsrp_db": r(f.ss_rsrp_db)});
                nr_fields(&mut cell, f.mib.as_ref());
                Some(cell)
            }
        }
    }
}

/// One look at a capture `iq` at `rate`, tuned to the carrier (LTE, UMTS) or SSB reference
/// frequency (NR) `freq_hz`: the `cell` found, if any. `tech`: "lte", "umts", "nr15" or "nr30"
/// (NR by SSB subcarrier spacing). Needs about 25 ms of samples (NR, UMTS) or 12 ms (LTE; 35 ms
/// and the cell's whole bandwidth for its SIB1).
pub fn detect(tech: &str, iq: &[Complex32], rate: f64, freq_hz: f64) -> Option<Value> {
    if tech == "lte" {
        let (f, sib1) = lte_capture(&lte::LteRx::default(), iq, rate)?;
        let ppm = (freq_hz > 0.0).then(|| f.exact_hz / freq_hz * 1e6);
        let mut cell = json!({"tech": "lte", "freq_hz": freq_hz, "pci": f.pci, "offset_hz": f.exact_hz, "ppm": ppm});
        lte_fields(&mut cell, freq_hz, f.pbch.and_then(|p| p.mib).as_ref(), f.pbch.map(|p| p.rsrp_db));
        if let Some(s) = &sib1 {
            sib1_fields(&mut cell, s);
        }
        return Some(cell);
    }
    let look = Look::new(tech)?;
    let x = resample(iq, rate, look.rate());
    look.search(x.get(..look.block())?, freq_hz)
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
    /// Input samples by which the output lags: the decimator's half length.
    fn delay(input: f64, out: f64) -> f64 {
        let factor = ((input / out).floor() as usize).max(1);
        if factor > 1 { 4.0 * factor as f64 } else { 0.0 }
    }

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
    /// Start of the last SCH's frame, in samples at [`gsm::RATE`] since the channel started.
    sch_at: Option<f64>,
    si: Option<gsm::SysInfo>,
    cid: Option<u16>,
}

#[derive(Default)]
struct LteState {
    rx: lte::LteRx,
    buf: Vec<Complex32>,
    skip: usize,
    exact: Stats,
    pci: Option<u16>,
    /// Searches that found this PCI (the stats keep only the last 400).
    found: usize,
    mib: Option<lte::Mib>,
    rsrp_db: Option<f64>,
    /// Start of the last frame found, in samples at [`lte::RATE`] since the channel started.
    frame_at: Option<f64>,
    /// Samples at [`lte::RATE`] since the channel started.
    pos: u64,
    sib1: Option<lte::Sib1>,
    /// Input samples being kept for a SIB1 look, when the radio's rate covers the cell.
    raw: Option<Vec<Complex32>>,
}

/// UMTS or NR: one search per period, a report every few finds.
struct LookState {
    look: Look,
    buf: Vec<Complex32>,
    skip: usize,
    stats: Stats,
    /// The cell number (PSC or PCI) the stats are for.
    id: Option<u64>,
    found: usize,
}

enum Tech {
    Gsm(Box<GsmState>),
    Lte(Box<LteState>),
    Look(Box<LookState>),
}

struct CellScan {
    /// "gsm", "lte", "umts" or "nr".
    kind: &'static str,
}

impl RxChannelPlugin for CellScan {
    fn descriptor(&self) -> ChannelDescriptor {
        match self.kind {
            "lte" => ChannelDescriptor { id: "cellscan_lte", name: "Cell scanner · LTE", min_sample_rate: lte::RATE },
            "umts" => ChannelDescriptor { id: "cellscan_umts", name: "Cell scanner · UMTS", min_sample_rate: umts::RATE },
            "nr" => ChannelDescriptor { id: "cellscan_nr", name: "Cell scanner · 5G NR", min_sample_rate: nr::rate(15e3) },
            _ => ChannelDescriptor { id: "cellscan", name: "Cell scanner · GSM (clock calibration)", min_sample_rate: gsm::RATE },
        }
    }

    /// LTE keeps the radio's whole rate (up to a 20 MHz cell's 19.2 MS/s, and a HackRF's 20 MS/s
    /// undecimated) for SIB1; the others want only their minimum.
    fn max_sample_rate(&self) -> Option<f64> {
        (self.kind == "lte").then_some(20e6)
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let settings: Settings = serde_json::from_value(settings).unwrap_or_default();
        let look = |tech: &str| {
            let look = Look::new(tech).expect("a known look");
            (Front::new(input_rate, look.rate(), None), Tech::Look(Box::new(LookState { look, buf: Vec::new(), skip: 0, stats: Stats::default(), id: None, found: 0 })))
        };
        let (front, tech) = match self.kind {
            "lte" => (Front::new(input_rate, lte::RATE, None), Tech::Lte(Default::default())),
            "umts" => look("umts"),
            "nr" => look(if settings.scs_khz == 30.0 { "nr30" } else { "nr15" }),
            // ~±114 kHz: the 200 kHz channel, keeping the FCCH tone (+67.7 kHz) up to ~45 kHz off.
            _ => (Front::new(input_rate, gsm::RATE, Some(Fir::lowpass(65, 0.21))), Tech::Gsm(Default::default())),
        };
        Ok(Box::new(Channel { settings, front, x: Vec::new(), tech, rate: input_rate }))
    }
}

struct Channel {
    settings: Settings,
    front: Front,
    x: Vec<Complex32>,
    tech: Tech,
    /// Input sample rate.
    rate: f64,
}

/// FCCH bursts between reports (~1 s; 5 per 235 ms multiframe).
const GSM_REPORT: usize = 20;
/// LTE: one search per 100 ms, a report every 5.
const LTE_PERIOD: usize = 192_000;
const LTE_REPORT: usize = 5;
/// NR: one search per 0.5 s. Each costs about 60 ms of a core at 30 kHz SCS (±100 kHz in 21
/// offsets), too much for every 100 ms beside the rest of the receiver at 8 MS/s.
const NR_PERIOD_S: f64 = 0.5;
/// Input kept for a SIB1 look: subframe 5 of an even frame after the 12 ms search block.
const SIB1_CAPTURE_S: f64 = 0.035;

impl RxChannel for Channel {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.x.clear();
        self.front.process(iq, &mut self.x);
        let freq = self.settings.freq_hz;
        if let Tech::Lte(l) = &mut self.tech
            && let Some(raw) = &mut l.raw
        {
            raw.extend_from_slice(iq);
            if raw.len() as f64 >= SIB1_CAPTURE_S * self.rate {
                if let Some((f, Some(s))) = lte_capture(&l.rx, raw, self.rate)
                    && Some(f.pci) == l.pci
                {
                    l.sib1 = Some(s);
                }
                l.raw = None;
            }
        }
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
                                    ("power_dbfs", cell["power_db"].clone()),
                                    ("rx_time_us", json!(g.sch_at.map(gsm::frame_time_us))),
                                    ("rx_at_s", json!(g.sch_at.map(|a| a / gsm::RATE))),
                                ] {
                                    cell[k] = v;
                                }
                                out.events.push(event("cell", cell));
                                out.events.push(event("calibration", cal));
                            }
                        }
                        gsm::Found::Sch(s, at) => (g.sch, g.sch_at) = (Some(s), Some(at)),
                        gsm::Found::Block(m, fn_) => {
                            if let Some(si) = gsm::parse_si(&m) {
                                g.cid = si.cid.or(g.cid);
                                g.si = Some(si);
                            }
                            let data: String = m.iter().map(|b| format!("{b:02x}")).collect();
                            out.events.push(event("gsm_block", json!({"arfcn": band.map(|b| b.1), "band": band.map(|b| b.0), "fn": fn_, "ts": 0, "channel": "bcch", "data": data})));
                        }
                        // The calibration scanner does not report paging-channel activity.
                        gsm::Found::Ccch(..) => {}
                    }
                }
            }
            Tech::Lte(l) => {
                for &s in &self.x {
                    l.pos += 1;
                    if l.skip > 0 {
                        l.skip -= 1;
                        continue;
                    }
                    l.buf.push(s);
                    if l.buf.len() < lte::BLOCK {
                        continue;
                    }
                    if let Some(f) = l.rx.search(&l.buf) {
                        // Subframe 0 starts 6.5 symbols before its PSS window.
                        l.frame_at = Some((l.pos - lte::BLOCK as u64 + f.sf0 as u64) as f64 + f.sf0_frac - (lte::NFFT * 13 / 2) as f64);
                        if l.pci != Some(f.pci) {
                            (l.pci, l.exact, l.found, l.mib, l.sib1) = (Some(f.pci), Stats::default(), 0, None, None);
                        }
                        if let Some(p) = f.pbch {
                            l.rsrp_db = Some(p.rsrp_db);
                            l.mib = p.mib.or(l.mib);
                        }
                        l.found += 1;
                        l.exact.push(f.exact_hz);
                        let power = db(l.buf.iter().map(|s| s.norm_sqr() as f64).sum::<f64>() / l.buf.len() as f64);
                        if l.found.is_multiple_of(LTE_REPORT)
                            && let Some((mut cell, cal)) = report("lte", &Stats(lte::resolve(&l.exact.0)), 50.0, freq, power)
                        {
                            cell["pci"] = f.pci.into();
                            cell["rx_time_us"] = json!(l.frame_at.map(|a| (a / lte::RATE * 1e6).rem_euclid(10_000.0)));
                            cell["rx_at_s"] = json!(l.frame_at.map(|a| a / lte::RATE));
                            lte_fields(&mut cell, freq, l.mib.as_ref(), l.rsrp_db);
                            if let Some(s) = &l.sib1 {
                                sib1_fields(&mut cell, s);
                            }
                            out.events.push(event("cell", cell));
                            out.events.push(event("calibration", cal));
                            // Once the MIB gives the bandwidth: a SIB1 look, if the radio's rate covers it.
                            if l.sib1.is_none() && l.mib.is_some_and(|m| self.rate >= lte::nfft_for(m.n_rb) as f64 * 15e3 * 0.999) {
                                l.raw = Some(Vec::new());
                            }
                        }
                    }
                    l.buf.clear();
                    l.skip = LTE_PERIOD - lte::BLOCK;
                }
            }
            Tech::Look(s) => {
                let every = if matches!(s.look, Look::Nr(..)) { NR_PERIOD_S } else { 0.1 };
                let (block, period) = (s.look.block(), (s.look.rate() * every) as usize);
                for &v in &self.x {
                    if s.skip > 0 {
                        s.skip -= 1;
                        continue;
                    }
                    s.buf.push(v);
                    if s.buf.len() < block {
                        continue;
                    }
                    if let Some(mut cell) = s.look.search(&s.buf, freq) {
                        let id = cell["psc"].as_u64().or(cell["pci"].as_u64());
                        if s.id != id {
                            (s.id, s.stats, s.found) = (id, Stats::default(), 0);
                        }
                        s.stats.push(cell["offset_hz"].as_f64().unwrap_or(0.0));
                        s.found += 1;
                        let power = db(s.buf.iter().map(|v| v.norm_sqr() as f64).sum::<f64>() / block as f64);
                        let tech = cell["tech"].as_str().unwrap_or("").to_owned();
                        if s.found.is_multiple_of(LTE_REPORT)
                            && let Some((avg, cal)) = report(&tech, &s.stats, 300.0, freq, power)
                        {
                            for (k, v) in avg.as_object().into_iter().flatten() {
                                cell[k] = v.clone();
                            }
                            out.events.push(event("cell", cell));
                            out.events.push(event("calibration", cal));
                        }
                    }
                    s.buf.clear();
                    s.skip = period - block;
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
        let ev = run(CellScan { kind: "gsm" }, freq, rate, &iq);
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
        assert!(run(CellScan { kind: "gsm" }, freq, rate, &noise).is_empty());
    }

    /// Two cells in one run, one starting its frames a known time after the other: the
    /// difference of their frame times by the receive clock.
    #[test]
    fn gsm_frame_timing_between_two_cells() {
        let (freq, rate) = (935.2e6, 2.0e6);
        let rx_time = |iq: &[Complex32]| {
            let ev = run(CellScan { kind: "gsm" }, freq, rate, iq);
            let cell = &ev.iter().rev().find(|e| e.kind == "cell").expect("a cell").payload;
            assert_eq!(cell["power_dbfs"], cell["power_db"]);
            cell["rx_time_us"].as_f64().expect("rx_time_us")
        };
        let a = rx_time(&synth::c0(0x2D, &[gsm::tests::si3()], 51 * 5, rate, 1_500.0, 15.0, 7));
        // Half-microsecond steps: a fraction of a working-rate sample (1.85 µs).
        for d in [2_475, 5_001, 6_666] {
            let mut rng = synth::Rng::new(d as u64);
            let mut b: Vec<Complex32> = (0..d).map(|_| rng.gauss(0.01)).collect();
            b.extend(synth::c0(0x11, &[gsm::tests::si3()], 51 * 5, rate, -2_500.0, 15.0, 8));
            let want = (d as f64 / rate * 1e6).rem_euclid(4_615.385);
            let got = (rx_time(&b) - a).rem_euclid(4_615.385);
            assert!((got - want).abs() < 0.5, "{d} samples late: {got} µs, want {want}");
        }
        // No SCH heard: no frame time.
        let mut rng = synth::Rng::new(3);
        let noise: Vec<Complex32> = (0..300_000).map(|_| rng.gauss(0.1)).collect();
        assert!(run(CellScan { kind: "gsm" }, freq, rate, &noise).is_empty());
    }

    #[test]
    fn lte_pci_and_offset() {
        let freq = 1842.5e6;
        let mut first = None;
        for (pci, off, cut) in [(0, 7_400.0, 4321), (1, -12_345.0, 1000), (152, 3_000.0, 9_999), (302, 25_100.0, 19_000), (503, -800.0, 77)] {
            let mut iq = synth::lte(pci, 52, off, 10.0, pci as u64 + 1);
            iq.drain(..cut);
            let ev = run(CellScan { kind: "lte" }, freq, lte::RATE, &iq);
            let cell = &ev.iter().rev().find(|e| e.kind == "cell").unwrap_or_else(|| panic!("PCI {pci}: no cell")).payload;
            assert_eq!(cell["pci"], pci, "{cell}");
            let got = cell["offset_hz"].as_f64().unwrap();
            assert!((got - off).abs() < 30.0, "PCI {pci}: {got} Hz, want {off}");
            assert!((cell["ppm"].as_f64().unwrap() - off / freq * 1e6).abs() < 0.02);
            assert_eq!((cell["earfcn"].as_u64(), cell["band"].as_str()), (Some(1575), Some("B3")));
            assert_eq!((cell["n_rb"].as_u64(), cell["bandwidth_mhz"].as_f64(), cell["ports"].as_u64()), (Some(50), Some(10.0), Some(1)), "{cell}");
            assert!(cell["rsrp_db"].is_f64());
            // The frames start every 19 200 samples from sample 0 before the cut.
            let late = cell["rx_time_us"].as_f64().unwrap() - (-(cut as f64) / lte::RATE * 1e6).rem_euclid(10_000.0);
            let first = *first.get_or_insert(late);
            assert!(((late - first + 5_000.0).rem_euclid(10_000.0) - 5_000.0).abs() < 0.5, "PCI {pci}: {late} µs late, the first {first}");
        }
    }

    /// A cell whose PBCH cannot be read (overwritten every frame with what subframe 5 carries in
    /// the same place; in this receiver the PBCH outlasts the PSS and SSS in plain noise) is still
    /// reported from its PSS and SSS, with RSRP and offset, marked as having no MIB.
    #[test]
    fn lte_cell_without_a_mib() {
        let (freq, off) = (1842.5e6, 2_500.0);
        let mut iq = synth::lte(152, 52, off, 3.0, 5);
        for f in (0..iq.len() - 19_200).step_by(19_200) {
            for i in f + 960..f + 1509 {
                iq[i] = iq[i + 9_600];
            }
        }
        let ev = run(CellScan { kind: "lte" }, freq, lte::RATE, &iq);
        let cell = &ev.iter().rev().find(|e| e.kind == "cell").expect("a cell").payload;
        assert_eq!((cell["pci"].as_u64(), cell["no_mib"].as_bool()), (Some(152), Some(true)), "{cell}");
        assert!(cell["n_rb"].is_null() && cell["rsrp_db"].as_f64().is_some_and(|r| r > -60.0), "{cell}");
        assert!((cell["offset_hz"].as_f64().unwrap() - off).abs() < 30.0, "{cell}");
        let one = detect("lte", &iq[..(0.035 * lte::RATE) as usize], lte::RATE, freq).expect("one look");
        assert_eq!((one["pci"].as_u64(), one["no_mib"].as_bool()), (Some(152), Some(true)), "{one}");
    }

    #[test]
    fn one_look_finds_lte_umts_and_nr() {
        let mib = lte::Mib { n_rb: 25, phich_extended: false, phich_ng_sixths: 6, sfn: 0, ports: 2 };
        let lte_iq = synth::lte_cell(77, &mib, 500, 3, 4_000.0, 10.0, 1);
        let cell = detect("lte", &lte_iq, lte::RATE, 806e6).expect("LTE cell");
        assert_eq!((cell["pci"].as_u64(), cell["earfcn"].as_u64(), cell["n_rb"].as_u64(), cell["ports"].as_u64()), (Some(77), Some(6300), Some(25), Some(2)), "{cell}");
        let cell = detect("umts", &synth::umts(200, 3, -5_000.0, 0.0, 2), umts::RATE, 2140e6).expect("UMTS cell");
        assert_eq!((cell["psc"].as_u64(), cell["uarfcn"].as_u64(), cell["band"].as_str()), (Some(200), Some(10700), Some("B1")), "{cell}");
        let nr_mib = nr::Mib { sfn: 40, scs_common_khz: 30, k_ssb: 2, dmrs_typea_pos: 2, coreset0: 6, searchspace0: 0, intra_freq_reselection: true, ..Default::default() };
        let cell = detect("nr30", &synth::nr(333, 30e3, &nr_mib, 2, 9_000.0, 0.0, 3), nr::rate(30e3), nr::gscn_hz(7846)).expect("NR cell");
        assert_eq!((cell["pci"].as_u64(), cell["sfn"].as_u64(), cell["coreset0"].as_u64(), cell["cell_barred"].as_bool()), (Some(333), Some(40), Some(6), Some(false)), "{cell}");
        // Noise, too short a capture, an unknown technology: nothing.
        let mut rng = synth::Rng::new(4);
        let noise: Vec<Complex32> = (0..120_000).map(|_| rng.gauss(1.0)).collect();
        for tech in ["lte", "umts", "nr15"] {
            assert_eq!(detect(tech, &noise, umts::RATE, 1e9), None, "{tech}");
        }
        assert_eq!(detect("lte", &lte_iq[..1000], lte::RATE, 806e6), None);
        assert_eq!(detect("tetra", &lte_iq, lte::RATE, 806e6), None);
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

    fn sib1_cell(n_rb: u16, rnti: u16, frames: usize) -> Vec<Complex32> {
        let sib = lte::Sib1 { plmns: vec![("238".into(), "02".into())], tac: 0x0F01, cid: 0x123_4567, barred: false, band: 20 };
        let mib = lte::Mib { n_rb, phich_extended: false, phich_ng_sixths: 1, sfn: 0, ports: 2 };
        let tx = synth::Sib1Tx { tb: sib.encode(328), dci: lte::Dci::new(n_rb as usize, false, true, 1, 5, 7, 0), rnti, cfi: 2, cces: 4 };
        synth::lte_sib1(301, &mib, &tx, 501, frames, 1_500.0, 12.0, 9)
    }

    #[test]
    fn one_look_reads_sib1_when_the_capture_covers_the_cell() {
        let want = |cell: &Value| (cell["mcc"].as_str().map(str::to_owned), cell["mnc"].as_str().map(str::to_owned), cell["tac"].as_u64(), cell["cid"].as_u64(), cell["enb_id"].as_u64());
        let found = (Some("238".to_owned()), Some("02".to_owned()), Some(0x0F01), Some(0x123_4567), Some(0x1_2345));
        // 3 MHz at its own 3.84 MS/s; 5 MHz (5.76 MS/s) seen by a radio at 7.68 MS/s.
        let x15 = sib1_cell(15, lte::SI_RNTI, 4);
        let cell = detect("lte", &x15[7_000..], 3.84e6, 806e6).expect("LTE cell");
        assert_eq!(want(&cell), found, "{cell}");
        let x25 = resample(&sib1_cell(25, lte::SI_RNTI, 4), 5.76e6, 7.68e6);
        let cell = detect("lte", &x25[12_345..], 7.68e6, 806e6).expect("LTE cell");
        assert_eq!((cell["n_rb"].as_u64(), want(&cell)), (Some(25), found), "{cell}");
        // Too narrow a capture still has the MIB but no SIB1; nor has another RNTI's assignment.
        let cell = detect("lte", &resample(&x15, 3.84e6, 1.92e6), 1.92e6, 806e6).expect("LTE cell");
        assert_eq!((cell["n_rb"].as_u64(), cell["mcc"].as_str()), (Some(15), None), "{cell}");
        let cell = detect("lte", &sib1_cell(15, 0x003D, 4), 3.84e6, 806e6).expect("LTE cell");
        assert_eq!((cell["n_rb"].as_u64(), cell["tac"].as_u64()), (Some(15), None), "{cell}");
    }

    #[test]
    fn live_channels_report_sib1_umts_and_nr() {
        let lte_iq = sib1_cell(6, lte::SI_RNTI, 120);
        let ev = run(CellScan { kind: "lte" }, 806e6, lte::RATE, &lte_iq);
        let cell = &ev.iter().rev().find(|e| e.kind == "cell").expect("LTE cell").payload;
        assert_eq!((cell["pci"].as_u64(), cell["tac"].as_u64(), cell["mnc"].as_str()), (Some(301), Some(0x0F01), Some("02")), "{cell}");
        let ev = run(CellScan { kind: "umts" }, 2140e6, umts::RATE, &synth::umts(200, 70, -5_000.0, 0.0, 2));
        let cell = &ev.iter().rev().find(|e| e.kind == "cell").expect("UMTS cell").payload;
        assert_eq!((cell["psc"].as_u64(), cell["uarfcn"].as_u64()), (Some(200), Some(10700)), "{cell}");
        assert!((cell["offset_hz"].as_f64().unwrap() + 5_000.0).abs() < 100.0, "{cell}");
        assert!(ev.iter().any(|e| e.kind == "calibration"));
        let mib = nr::Mib { sfn: 8, ..Default::default() };
        let mut ch = CellScan { kind: "nr" }.create(json!({ "freq_hz": nr::gscn_hz(7846), "scs_khz": 30.0 }), nr::rate(30e3)).unwrap();
        let mut out = ChannelOutput::default();
        for c in synth::nr(333, 30e3, &mib, 130, 9_000.0, 0.0, 3).chunks(8192) {
            ch.process(c, &mut out);
        }
        let cell = &out.events.iter().rev().find(|e| e.kind == "cell").expect("NR cell").payload;
        assert_eq!((cell["pci"].as_u64(), cell["scs_khz"].as_f64(), cell["cell_barred"].as_bool()), (Some(333), Some(30.0), Some(false)), "{cell}");
        assert!((cell["offset_hz"].as_f64().unwrap() - 9_000.0).abs() < 300.0, "{cell}");
    }

    #[test]
    fn lte_channel_keeps_the_rate_sib1_needs() {
        // The host decimates by the smallest factor that brings the rate to or below the maximum.
        let input = |p: &CellScan, rate: f64| rate / p.max_sample_rate().map_or((rate / p.descriptor().min_sample_rate).floor(), |m| (rate / m).ceil());
        let wide = |n_rb| lte::nfft_for(n_rb) as f64 * 15e3;
        let lte = CellScan { kind: "lte" };
        assert!(input(&lte, 16e6) >= wide(50) && input(&lte, 20e6) >= wide(100));
        assert!(input(&CellScan { kind: "gsm" }, 16e6) < 1e6);
    }

    /// A HackRF `.cs8` recording of an LTE cell through the live channel at the recording's rate:
    /// `LTE_CAPTURE=<file.cs8> LTE_RATE=16000000 LTE_FREQ=796000000 cargo test --release -p
    /// sdr-ch-cellscan lte_recording -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a capture file"]
    fn lte_recording() {
        let path = std::env::var("LTE_CAPTURE").expect("LTE_CAPTURE");
        let env = |k: &str, d: f64| std::env::var(k).map_or(d, |v| v.parse().unwrap());
        let (rate, freq) = (env("LTE_RATE", 16e6), env("LTE_FREQ", 796e6));
        let raw = std::fs::read(path).unwrap();
        let iq: Vec<Complex32> = raw.as_chunks::<2>().0.iter().map(|&[i, q]| Complex32::new(i as i8 as f32 / 128.0, q as i8 as f32 / 128.0)).collect();
        println!("one look: {}", detect("lte", &iq[..(0.035 * rate) as usize], rate, freq).expect("LTE cell"));
        let ev = run(CellScan { kind: "lte" }, freq, rate, &iq);
        let cell = &ev.iter().rev().find(|e| e.kind == "cell").expect("LTE cell").payload;
        println!("live: {cell}");
        assert!(cell["mcc"].is_string() && cell["tac"].is_u64(), "no SIB1");
    }

    #[test]
    fn conformance() {
        for kind in ["gsm", "lte", "umts", "nr"] {
            sdr_plugin_api::test_rx_channel(&CellScan { kind });
        }
    }
}
