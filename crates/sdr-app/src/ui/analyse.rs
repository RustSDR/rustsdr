//! Workbench tab, Analyse page: open an IQ recording (or capture a few seconds from the receiver)
//! and every emission in it is found, boxed in an overview spectrogram, listed, grouped by the
//! emitter it seems to come from and analysed: its class, its numbers, why, its bits and what may
//! use it. The modulation views come from the analysis, never from the live radio. Detection,
//! analysis, exports and the zoomed pictures run on a worker thread (in the browser one piece per
//! frame), and what was found is kept per file. The manual tools stay in the Measure panel
//! (`iqview`). Receive only. The engine is `sdr_ch_analyser::{detect, report, group}`.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, Color32, Rect, RichText, Stroke, pos2, text::LayoutJob, vec2};
use sdr_ch_analyser::detect::{self, Emission};
use sdr_ch_analyser::group::{self, Group};
use sdr_ch_analyser::report::{self, Report};
use sdr_core::Complex32;
use sdr_dev_file::view::{self, Channel};
use sdr_dev_file::{FileDevices, Recording};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Columns and FFT size of the whole-file picture detection works on.
const OV_COLS: usize = 1024;
const OV_FFT: usize = 1024;
const OV_H: f32 = 220.0;
const AXIS_W: f32 = 78.0;
const AXIS_H: f32 = 18.0;
const PLOT_H: f32 = 200.0;
/// Samples of one emission read for its analysis at most.
const MAX_SPAN: usize = 1 << 22;
/// Emissions analysed by themselves once found, strongest first; "Analyse all" does the rest.
const AUTO: usize = 40;
const MAX_ROWS: usize = 500;
/// Decoders tried on one emission at most.
const MAX_DECODERS: usize = 3;
const CLASSES: [&str; 17] = ["2-FSK", "GFSK", "MSK", "OOK", "ASK", "BPSK", "QPSK", "8PSK", "16QAM", "AM", "FM", "SSB", "OFDM", "chirp", "CW carrier", "noise-like", "unknown"];
/// What the file picker and the recent list offer.
const IQ_EXTS: [&str; 13] = ["wav", "sigmf-meta", "sigmf-data", "sdriq", "cu8", "cs8", "cs16", "cf32", "cf64", "raw", "iq", "bin", "cfile"];

/// The whole-file picture: `cols[c][b]` dB, time across, frequency lowest first.
struct Overview {
    cols: Vec<Vec<f32>>,
    bin_hz: f64,
    f_lo: f64,
    rate: f64,
    dur_s: f64,
    /// The median and highest cell (dB), for the colours.
    floor_db: f32,
    top_db: f32,
}

/// One emission's analysis, and what decoders read in it.
#[derive(Clone, Default)]
struct Found {
    report: Report,
    identify: Vec<String>,
}

/// What is known about one file.
#[derive(Default)]
struct FileState {
    ov: Option<Arc<Overview>>,
    emissions: Vec<Emission>,
    found: Vec<Option<Found>>,
    /// Queued for analysis (and not back yet).
    asked: Vec<bool>,
    groups: Vec<Group>,
}

/// (file, first sample, samples per column, columns, FFT size) of a zoomed picture.
type TileKey = (String, u64, u64, usize, usize);

enum Done {
    Overview(String, Arc<Overview>, Vec<Emission>),
    Tile(TileKey, Vec<Vec<f32>>),
    Found(String, usize, Box<Found>),
    Export(Vec<(String, Vec<u8>)>),
    Failed(String, String),
}

type Task = Box<dyn FnOnce() -> Done + Send>;

/// Runs tasks in order off the UI thread: a thread on the desktop (started when there is work,
/// gone when there is none), one task per frame in the browser.
#[derive(Default)]
struct Worker {
    queue: Arc<Mutex<VecDeque<Task>>>,
    out: Arc<Mutex<Vec<Done>>>,
    #[cfg(not(target_arch = "wasm32"))]
    running: Arc<AtomicBool>,
    /// Tests hold the queue to see the page while work is pending.
    hold: Arc<AtomicBool>,
}

impl Worker {
    fn push(&self, ctx: &egui::Context, front: bool, t: Task) {
        {
            let mut q = self.queue.lock().unwrap();
            if front { q.push_front(t) } else { q.push_back(t) }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !self.running.swap(true, Ordering::SeqCst) {
            let (q, run, hold, out, ctx) = (self.queue.clone(), self.running.clone(), self.hold.clone(), self.out.clone(), ctx.clone());
            std::thread::spawn(move || {
                loop {
                    while hold.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    let next = q.lock().unwrap().pop_front();
                    match next {
                        Some(t) => {
                            let d = t();
                            out.lock().unwrap().push(d);
                            ctx.request_repaint();
                        }
                        None => {
                            run.store(false, Ordering::SeqCst);
                            // A task pushed between the pop and the store started no thread: take it.
                            if q.lock().unwrap().is_empty() || run.swap(true, Ordering::SeqCst) {
                                break;
                            }
                        }
                    }
                }
            });
        }
        #[cfg(target_arch = "wasm32")]
        ctx.request_repaint();
    }

    /// What is done so far. In the browser one task runs first, so a frame shows the pending state.
    fn poll(&self, ctx: &egui::Context) -> Vec<Done> {
        #[cfg(target_arch = "wasm32")]
        if !self.hold.load(Ordering::Relaxed) {
            let next = self.queue.lock().unwrap().pop_front();
            if let Some(t) = next {
                let d = t();
                self.out.lock().unwrap().push(d);
                ctx.request_repaint();
            }
        }
        let _ = ctx;
        std::mem::take(&mut *self.out.lock().unwrap())
    }

    fn clear(&self) {
        self.queue.lock().unwrap().clear();
    }
}

/// The modulation views under the signal card.
#[derive(Clone, Copy, PartialEq, Default)]
enum Plot {
    #[default]
    Spectrum,
    Time,
    Constellation,
    Eye,
    Histograms,
    Powers,
    Cyclo,
    Acf,
}

impl Plot {
    const ALL: [Plot; 8] = [Plot::Spectrum, Plot::Time, Plot::Constellation, Plot::Eye, Plot::Histograms, Plot::Powers, Plot::Cyclo, Plot::Acf];

    fn name(self) -> &'static str {
        match self {
            Plot::Spectrum => "Spectrum",
            Plot::Time => "Time",
            Plot::Constellation => "Constellation",
            Plot::Eye => "Eye",
            Plot::Histograms => "Histograms",
            Plot::Powers => "Power spectra",
            Plot::Cyclo => "Cyclostationary",
            Plot::Acf => "Autocorrelation",
        }
    }

    fn help(self) -> &'static str {
        match self {
            Plot::Spectrum => "The averaged spectrum around the centre. The shaded band holds 99 % of the power (the occupied bandwidth); the dashed lines are where it is 26 dB down.",
            Plot::Time => "The signal over time: its envelope shows amplitude keying (OOK, ASK), its instantaneous frequency shows FSK tones, its phase shows PSK steps. The ticks along the bottom are the symbol clock.",
            Plot::Constellation => "The recovered symbols in the I/Q plane, brighter where they pile up. Tight clusters mean a clean PSK or QAM signal; the number of clusters is its order.",
            Plot::Eye => "The demodulated signal cut into two-symbol pieces laid over each other. A wide open eye means clean symbols and the right symbol rate; a closed one, noise or a wrong rate.",
            Plot::Histograms => "How often each frequency (left) and each amplitude (right) occurs. Two frequency peaks are 2-FSK, four are 4-FSK; two amplitude peaks are OOK or ASK.",
            Plot::Powers => "The spectrum of the signal raised to the power n. A spectral line first at n = 2 means BPSK, at n = 4 QPSK, at n = 8 8PSK; where the line sits gives the carrier offset.",
            Plot::Cyclo => "The cyclic spectrum: a spike at a cycle frequency is the symbol rate, even when the plain spectrum hides it.",
            Plot::Acf => "How alike the signal is to itself after a delay. Peaks are where it repeats: frame periods, preamble lengths, OFDM symbols.",
        }
    }
}

/// Settings the user gives when the automatic analysis is wrong. Zero or empty: found by itself.
#[derive(Clone, Default)]
struct Over {
    centre_hz: f64,
    bw_hz: f64,
    class: String,
    rate: f64,
}

pub(crate) struct Analyse {
    /// The open file's id ("" before one is opened).
    pub(crate) id: String,
    cur: FileState,
    /// Other files looked at before, with what was found in them.
    cache: HashMap<String, FileState>,
    worker: Worker,
    /// Analyses (done, asked) since the queue was last empty: the progress bar.
    batch: (usize, usize),
    error: String,
    sel: Option<usize>,
    group_hl: Option<usize>,
    /// (first s, last s, lowest Hz, highest Hz) shown; None: the whole file.
    view: Option<[f64; 4]>,
    /// None: from the picture.
    db: Option<(f32, f32)>,
    tex: Option<(egui::TextureHandle, String, (f32, f32))>,
    tile: Option<(TileKey, Vec<Vec<f32>>)>,
    tile_tex: Option<(egui::TextureHandle, TileKey, (f32, f32))>,
    tile_asked: Option<TileKey>,
    /// Column and descending.
    sort: (usize, bool),
    plot: Plot,
    /// 0 envelope, 1 frequency, 2 phase.
    time_as: usize,
    over: Over,
    pub(crate) capture: bool,
    /// The Measure panel is open.
    measure: bool,
    /// Beside the card: the groups instead of the emissions table.
    groups_tab: bool,
    #[cfg(not(target_arch = "wasm32"))]
    recent: Option<Vec<String>>,
}

impl Default for Analyse {
    fn default() -> Self {
        Self {
            id: String::new(),
            cur: FileState::default(),
            cache: HashMap::new(),
            worker: Worker::default(),
            batch: (0, 0),
            error: String::new(),
            sel: None,
            group_hl: None,
            view: None,
            db: None,
            tex: None,
            tile: None,
            tile_tex: None,
            tile_asked: None,
            sort: (0, false),
            plot: Plot::Spectrum,
            time_as: 0,
            over: Over::default(),
            capture: false,
            measure: false,
            groups_tab: false,
            #[cfg(not(target_arch = "wasm32"))]
            recent: None,
        }
    }
}

/// What the page asks the app to do once drawn.
enum Act {
    Browse,
    Open(String),
    Demo,
    Select(usize),
    Analyse(usize),
    AnalyseAll,
    Fit,
    ExportReport,
    ExportEmission,
    BitsToProtocol,
    Reanalyse,
    FromMarked,
    #[cfg(not(target_arch = "wasm32"))]
    SigidDownload,
    #[cfg(not(target_arch = "wasm32"))]
    SigidOpen(std::path::PathBuf),
}

/// What the app knows around an emission's frequency: the services there, the band plan, how
/// often the Monitor heard it, and the Signal ID wiki's candidates.
#[derive(Default)]
struct Around {
    services: Vec<String>,
    bands: Vec<String>,
    seen: Option<String>,
    /// None: no database (offer the download).
    #[cfg(not(target_arch = "wasm32"))]
    sigid: Option<Vec<(String, String, std::path::PathBuf)>>,
    #[cfg(not(target_arch = "wasm32"))]
    downloading: bool,
}

fn centre(e: &Emission) -> f64 {
    (e.f_lo_hz + e.f_hi_hz) / 2.0
}

/// A tick spacing near a sixth of `span` (1, 2 or 5 times a power of ten).
fn tick(span: f64) -> f64 {
    let raw = (span / 6.0).max(1e-12);
    let p = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * p).find(|&t| t >= raw).unwrap_or(10.0 * p)
}

fn decimals(step: f64) -> usize {
    (-step.log10().floor()).max(0.0) as usize
}

/// Whole-file columns in which every FFT counts (the strongest per bin), so no short burst falls
/// between them. A file shorter than two FFTs per column uses overlapping FFTs instead.
fn overview_cols(rec: &mut Recording, cols: usize, fft: usize) -> sdr_core::Result<Vec<Vec<f32>>> {
    let cols = cols.min(rec.len.div_ceil(fft as u64 / 4).max(1) as usize).max(1);
    let step = rec.len as f64 / cols as f64;
    if step < 2.0 * fft as f64 {
        return view::spectrogram(rec, 0, step.ceil().max(1.0) as u64, cols, fft);
    }
    let mut spec = sdr_dsp::Spectrum::new(fft, fft);
    spec.alpha = 1.0;
    let mut out = vec![vec![-200.0f32; fft]; cols];
    let mut buf = vec![Complex32::default(); fft * 64];
    let mut at = 0u64;
    loop {
        let n = rec.read_at(at, &mut buf)?;
        for (k, chunk) in buf[..n].chunks_exact(fft).enumerate() {
            if let Some(f) = spec.push(chunk) {
                let c = (((at + (k * fft) as u64) as f64 / step) as usize).min(cols - 1);
                out[c].iter_mut().zip(f).for_each(|(a, b)| *a = a.max(b));
            }
        }
        if n < buf.len() {
            break;
        }
        at += n as u64;
    }
    Ok(out)
}

fn overview_task(mem: FileDevices, id: String) -> Task {
    Box::new(move || {
        let r = (|| -> Result<(Overview, Vec<Emission>), String> {
            let mut rec = mem.recording(&id).map_err(|e| e.to_string())?;
            let cols = overview_cols(&mut rec, OV_COLS, OV_FFT).map_err(|e| e.to_string())?;
            let dur_s = rec.len as f64 / rec.rate;
            let col_s = dur_s / cols.len().max(1) as f64;
            let (bin_hz, f_lo) = (rec.rate / OV_FFT as f64, rec.freq - rec.rate / 2.0);
            let emissions = detect::detect(&cols, col_s, bin_hz, f_lo);
            let mut all: Vec<f32> = cols.iter().flatten().copied().filter(|d| *d > -199.0).collect();
            all.sort_by(f32::total_cmp);
            let floor_db = all.get(all.len() / 2).copied().unwrap_or(-100.0);
            let top_db = all.last().copied().unwrap_or(0.0).max(floor_db + 10.0);
            Ok((Overview { cols, bin_hz, f_lo, rate: rec.rate, dur_s, floor_db, top_db }, emissions))
        })();
        match r {
            Ok((ov, e)) => Done::Overview(id, Arc::new(ov), e),
            Err(e) => Done::Failed(id, e),
        }
    })
}

/// An emission cut out of the file: the samples from `pad_s` before to `pad_s` after it (at most
/// [`MAX_SPAN`]), the file's rate and centre, and that stretch mixed to `centre_hz` and filtered
/// to `bw_hz` with its rate.
#[allow(clippy::type_complexity)]
fn cut(mem: &FileDevices, id: &str, e: &Emission, centre_hz: f64, bw_hz: f64, pad_s: f64) -> Result<(Vec<Complex32>, f64, f64, Vec<Complex32>, f64), String> {
    let mut rec = mem.recording(id).map_err(|e| e.to_string())?;
    let a = ((e.t0_s - pad_s).max(0.0) * rec.rate) as u64;
    let n = (((e.t1_s - e.t0_s + 2.0 * pad_s) * rec.rate) as usize).clamp(256, MAX_SPAN);
    let mut raw = vec![Complex32::default(); n];
    let got = rec.read_at(a, &mut raw).map_err(|e| e.to_string())?;
    raw.truncate(got);
    let (ch, r) = view::channel(&raw, rec.rate, Channel { offset_hz: centre_hz - rec.freq, bandwidth_hz: bw_hz.max(rec.rate / OV_FFT as f64) });
    Ok((raw, rec.rate, rec.freq, ch, r))
}

/// The decoders that read the services at `hz` (a few, those the file's rate allows).
fn decoders_for(hz: f64, rate: f64) -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = Vec::new();
    for s in sdr_catalog::services_at(sdr_catalog::services(), hz).into_iter().filter(|s| !s.generic()) {
        for d in &s.decode {
            if let Some(&(id, _)) = crate::plugins::decoder_names().iter().find(|n| n.0 == d.id)
                && !ids.contains(&id)
                && crate::plugins::min_rate(id) <= rate * 1.001
            {
                ids.push(id);
            }
        }
    }
    ids.truncate(MAX_DECODERS);
    ids
}

fn analyse_task(mem: FileDevices, id: String, idx: usize, e: Emission, over: Option<Over>) -> Task {
    Box::new(move || {
        let o = over.unwrap_or_default();
        let c = if o.centre_hz > 0.0 { o.centre_hz } else { centre(&e) };
        let bw = if o.bw_hz > 0.0 { o.bw_hz } else { e.f_hi_hz - e.f_lo_hz } * 1.5;
        let pad = ((e.t1_s - e.t0_s) * 0.1).min(0.01);
        let (_, _, _, ch, r) = match cut(&mem, &id, &e, c, bw, pad) {
            Ok(x) => x,
            // Still an answer, so the progress bar goes on.
            Err(err) => return Done::Found(id, idx, Box::new(Found { report: Report { class: "unknown".into(), evidence: vec![format!("It could not be read: {err}")], ..Default::default() }, identify: Vec::new() })),
        };
        let mut report = report::analyse(&ch, r, c);
        // shortcut: a class or rate set by hand replaces the found one but the bits are not demodulated again; pass them to the engine once it takes them.
        if !o.class.is_empty() {
            (report.class, report.confidence) = (o.class.clone(), 1.0);
            report.evidence.insert(0, "The class was set by hand.".into());
        }
        if o.rate > 0.0 {
            report.symbol_rate = Some(o.rate);
            report.evidence.insert(0, format!("The symbol rate was set by hand to {:.1} Bd.", o.rate));
        }
        let mut identify = Vec::new();
        if super::iqview::in_ism_band(c)
            && let Some((name, sure)) = super::iqview::ism_name_iq(&ch, r)
        {
            identify.push(format!("433/868 MHz identifier: {name} ({:.0} % sure)", sure * 100.0));
        }
        // The decoders get more of the file around the emission, as a radio would give them.
        let names = crate::plugins::decoder_names();
        if let Ok((raw, rate, freq, ..)) = cut(&mem, &id, &e, c, bw, ((e.t1_s - e.t0_s) * 0.5).clamp(0.02, 0.5)) {
            let reg = crate::plugins::decoders();
            let mut nothing = Vec::new();
            for d in decoders_for(c, rate) {
                let name = names.iter().find(|n| n.0 == d).map_or(d, |n| n.1);
                let lines: Vec<String> = match sdr_session::offline::decode_iq(&reg, d, serde_json::Value::Null, &raw, rate, c - freq) {
                    Ok(ev) => ev.iter().filter(|p| sdr_dev_node::proto::is_message(&p.kind)).map(|p| format!("{name}: {} {}", p.kind, p.payload)).collect(),
                    Err(err) => vec![format!("{name}: {err}")],
                };
                if lines.is_empty() {
                    nothing.push(name);
                }
                let mut seen: Vec<String> = Vec::new();
                for l in lines {
                    if seen.len() < 5 && !seen.contains(&l) {
                        seen.push(l);
                    }
                }
                identify.extend(seen.into_iter().map(|l| if l.chars().count() > 160 { format!("{}…", l.chars().take(160).collect::<String>()) } else { l }));
            }
            if !nothing.is_empty() {
                identify.push(format!("tried {}, read nothing", nothing.join(", ")));
            }
        }
        Done::Found(id, idx, Box::new(Found { report, identify }))
    })
}

fn tile_task(mem: FileDevices, key: TileKey) -> Task {
    Box::new(move || {
        let cols = mem.recording(&key.0).and_then(|mut rec| view::spectrogram(&mut rec, key.1, key.2, key.3, key.4)).unwrap_or_default();
        Done::Tile(key, cols)
    })
}

/// The report as a Markdown page.
fn markdown(file: &str, i: usize, e: &Emission, r: &Report) -> String {
    let mut s = format!("# Emission {} of {file}\n\n", i + 1);
    s += &format!("**{}** ({:.0} % sure)", r.class, r.confidence * 100.0);
    if !r.alternatives.is_empty() {
        s += &format!(", or {}", r.alternatives.iter().map(|(c, p)| format!("{c} {:.0} %", p * 100.0)).collect::<Vec<_>>().join(", "));
    }
    s += "\n\n| | |\n|---|---|\n";
    for (k, v) in tiles(e, r) {
        s += &format!("| {k} | {v} |\n");
    }
    if !r.evidence.is_empty() {
        s += "\n## Why\n\n";
        for l in &r.evidence {
            s += &format!("- {l}\n");
        }
    }
    if !r.bits.is_empty() {
        s += &format!("\n## Bits\n\n```\n{}\n```\n\nHex: `{}`\n", r.bits, r.hex);
    }
    s
}

/// The key numbers: (name, value), only those known.
fn tiles(e: &Emission, r: &Report) -> Vec<(&'static str, String)> {
    let mut t = vec![
        ("Centre", fmt_hz(r.centre_hz)),
        ("OBW 99 %", fmt_hz(r.obw99_hz)),
        ("-26 dB width", fmt_hz(r.bw26_hz)),
        ("SNR", format!("{:.1} dB", r.snr_db)),
        ("Start", format!("{:.4} s", e.t0_s)),
        ("Duration", if r.duration_s < 0.1 { format!("{:.2} ms", r.duration_s * 1e3) } else { format!("{:.3} s", r.duration_s) }),
    ];
    if let Some(b) = r.symbol_rate {
        t.push(("Symbol rate", format!("{b:.1} Bd")));
    }
    if let Some(s) = r.fsk_shift_hz {
        t.push(("Shift", fmt_hz(s)));
    }
    if let Some(d) = r.fm_dev_hz {
        t.push(("Deviation", fmt_hz(d)));
    }
    if let Some(m) = r.mod_index {
        t.push(("Mod. index", format!("{m:.2}")));
    }
    if let Some(l) = r.levels {
        t.push(("Levels", l.to_string()));
    }
    if let Some(p) = r.psk_order {
        t.push(("PSK order", p.to_string()));
    }
    if let Some(v) = r.evm_pct {
        t.push(("EVM", format!("{v:.1} %")));
    }
    if let Some(c) = r.carrier_offset_hz {
        t.push(("Carrier offset", fmt_hz(c)));
    }
    if let Some(o) = &r.ofdm {
        t.push(("OFDM", format!("{} carriers, {} apart, guard {:.0} %", o.carriers, fmt_hz(o.spacing_hz), o.guard_frac * 100.0)));
    }
    if let Some(sb) = &r.sideband {
        t.push(("Sideband", sb.clone()));
    }
    if let Some(c) = &r.coding {
        t.push(("Coding", c.clone()));
    }
    if let Some(p) = &r.preamble {
        t.push(("Preamble", p.clone()));
    }
    if let Some(s) = &r.sync_word {
        t.push(("Sync word", s.clone()));
    }
    t
}

fn tile_help(name: &str) -> &'static str {
    match name {
        "Centre" => "The emission's centre frequency, refined from its spectrum",
        "OBW 99 %" => "The width that holds 99 % of its power (occupied bandwidth)",
        "-26 dB width" => "The width between the points 26 dB below the peak",
        "SNR" => "How far it stands above the noise",
        "Symbol rate" => "Symbols per second; hover the class for each method's estimate",
        "Shift" => "The distance between the FSK tones",
        "Deviation" => "The largest frequency swing from the centre",
        "PSK order" => "Phase states: 2 BPSK, 4 QPSK, 8 8PSK",
        "EVM" => "How far the symbols lie from their ideal points (lower is cleaner)",
        "Sideband" => "Which sideband carries the signal (SSB)",
        "Coding" => "How bits become symbols: NRZ, Manchester, PWM, PPM or differential",
        "Preamble" => "The training pattern at the start",
        "Sync word" => "The fixed word after the preamble that marks the frame start",
        _ => "",
    }
}

/// Bits with the preamble (leading alternating run of 8 or more) and the sync word marked.
fn bits_job(bits: &str, sync_hex: Option<&str>) -> LayoutJob {
    let b = bits.as_bytes();
    let run = 1 + b.windows(2).take_while(|w| w[0] != w[1]).count();
    let pre = if b.len() >= 8 && run >= 8 { run.min(b.len()) } else { 0 };
    let sync: Option<String> = sync_hex.and_then(|h| {
        let h = h.trim().trim_start_matches("0x");
        h.chars().map(|c| c.to_digit(16).map(|v| format!("{v:04b}"))).collect::<Option<String>>()
    });
    let sync_at = sync.as_deref().filter(|s| !s.is_empty()).and_then(|s| bits.get(pre.saturating_sub(4)..)?.find(s).map(|i| (i + pre.saturating_sub(4), s.len())));
    let mut job = LayoutJob::default();
    let font = egui::FontId::monospace(12.0);
    let mut add = |text: &str, bg: Color32| job.append(text, 0.0, egui::TextFormat { font_id: font.clone(), color: *theme::TEXT, background: bg, ..Default::default() });
    let shown = &bits[..bits.len().min(2048)];
    let (s0, s1) = sync_at.map_or((usize::MAX, usize::MAX), |(a, n)| (a, a + n));
    let mut k = 0;
    while k < shown.len() {
        let (end, bg) = if k < pre {
            (pre, theme::ACCENT.gamma_multiply(0.35))
        } else if k >= s0 && k < s1 {
            (s1, theme::GOOD.gamma_multiply(0.35))
        } else {
            (if k < s0 { s0 } else { usize::MAX }, Color32::TRANSPARENT)
        };
        let end = end.min(shown.len());
        add(&shown[k..end], bg);
        k = end;
    }
    job
}

/// The 16-bit IQ export of the channelised emission: SigMF data (cf32_le) and metadata with the
/// report as an annotation.
fn sigmf(stem: &str, ch: &[Complex32], rate: f64, r: &Report) -> Vec<(String, Vec<u8>)> {
    let data: Vec<u8> = view::interleave(ch).flat_map(f32::to_le_bytes).collect();
    let summary = format!("{} at {}, {} wide", r.class, fmt_hz(r.centre_hz), fmt_hz(r.obw99_hz));
    let mut meta: serde_json::Value = serde_json::from_slice(&sdr_dev_file::sigmf_meta_bytes(rate, r.centre_hz, &summary)).unwrap_or_default();
    meta["annotations"] = serde_json::json!([{
        "core:sample_start": 0,
        "core:sample_count": ch.len(),
        "core:freq_lower_edge": r.centre_hz - r.obw99_hz / 2.0,
        "core:freq_upper_edge": r.centre_hz + r.obw99_hz / 2.0,
        "core:label": r.class,
        "core:comment": serde_json::to_string(r).unwrap_or_default(),
    }]);
    vec![(format!("{stem}.sigmf-data"), data), (format!("{stem}.sigmf-meta"), serde_json::to_vec_pretty(&meta).unwrap_or_default())]
}

/// A short synthetic 868 MHz recording (a float IQ WAV) with an OOK remote, a 2-FSK sensor, a
/// QPSK burst and a carrier, so the page can be tried without a radio.
pub(crate) fn demo_wav() -> Vec<u8> {
    use std::f64::consts::TAU;
    let rate = 1e6;
    let n = 600_000usize;
    let mut iq = vec![Complex32::default(); n];
    // Noise from a fixed linear congruential generator (Box-Muller), so every run is the same.
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut uni = move || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((seed >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    };
    for s in iq.iter_mut() {
        let (r, a) = ((-2.0 * uni().ln()).sqrt() * 0.01, TAU * uni());
        *s = Complex32::new((r * a.cos()) as f32, (r * a.sin()) as f32);
    }
    // A burst's baseband at `at`, smoothed twice over `smooth` samples (soft edges, as a real
    // transmitter's filter makes them), moved to `f_hz`.
    let mut put = |at: usize, f_hz: f64, mut base: Vec<Complex32>, smooth: usize| {
        for _ in 0..2 {
            let mut acc = Complex32::default();
            let mut out = Vec::with_capacity(base.len() + smooth);
            for k in 0..base.len() + smooth {
                acc += base.get(k).copied().unwrap_or_default();
                if k >= smooth {
                    acc -= base[k - smooth];
                }
                out.push(acc / smooth as f32);
            }
            base = out;
        }
        for (k, v) in base.into_iter().enumerate().filter(|(k, _)| at + k < n) {
            iq[at + k] += v * Complex32::from_polar(1.0, (TAU * f_hz * (at + k) as f64 / rate) as f32);
        }
    };
    // A carrier at -380 kHz all the way through.
    put(0, -380e3, vec![Complex32::new(0.02, 0.0); n], 1);
    // An OOK remote at +150 kHz: 24 bits of 1 ms, a 1 is 750 us on, a 0 250 us; three presses.
    let code: Vec<bool> = (0..24).map(|i| (0x00A5_C396_u32 >> (23 - i)) & 1 == 1).collect();
    let ook: Vec<Complex32> = (0..24_000).map(|k| Complex32::new(if k % 1000 < if code[k / 1000] { 750 } else { 250 } { 0.15 } else { 0.0 }, 0.0)).collect();
    for at in [50_000, 250_000, 450_000] {
        put(at, 150e3, ook.clone(), 20);
    }
    // A 2-FSK sensor at -200 kHz, 38.4 kBd, +-20 kHz: preamble 1010 x 16, sync 0x2DD4, 8 bytes.
    let mut bits: Vec<bool> = (0..32).map(|i| i % 2 == 0).collect();
    for byte in [0x2Du8, 0xD4, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0] {
        bits.extend((0..8).map(|i| (byte >> (7 - i)) & 1 == 1));
    }
    let per = rate / 38_400.0;
    let mut ph = 0.0;
    let fsk: Vec<Complex32> = (0..(bits.len() as f64 * per) as usize)
        .map(|k| {
            ph += TAU * if bits[((k as f64 / per) as usize).min(bits.len() - 1)] { 20e3 } else { -20e3 } / rate;
            Complex32::from_polar(0.12, ph as f32)
        })
        .collect();
    for at in [100_000, 300_000, 500_000] {
        put(at, -200e3, fsk.clone(), 6);
    }
    // A QPSK burst at +330 kHz, 25 kBd, 400 symbols.
    let mut x = 0x1234_5678u32;
    let sym: Vec<Complex32> = (0..400)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            Complex32::from_polar(0.1, ((x % 4) as f64 * TAU / 4.0 + TAU / 8.0) as f32)
        })
        .collect();
    put(180_000, 330e3, (0..16_000).map(|k| sym[k / 40]).collect(), 30);
    view::wav(2, rate, view::interleave(&iq))
}

impl App {
    /// Opens a recording on the Analyse page: the Measure panel's viewer opens it too, and what
    /// was found in it before comes back from the cache. `fresh`: its bytes are new (forget the cache).
    pub(crate) fn an_open(&mut self, id: &str, fresh: bool) {
        self.iq_open(id);
        let ctx = self.ctx.clone();
        let wb = &mut self.workbench;
        let an = &mut wb.an;
        if wb.iq.rec.is_none() {
            an.error = wb.iq.error.clone();
            return;
        }
        an.error.clear();
        an.worker.clear();
        an.batch = (0, 0);
        let old = std::mem::take(&mut an.cur);
        if !an.id.is_empty() && old.ov.is_some() {
            an.cache.insert(std::mem::take(&mut an.id), old);
        }
        if fresh {
            an.cache.remove(id);
        }
        an.id = id.to_string();
        an.capture = false; // a recording is loaded; fold the capture panel away from the signal
        (an.sel, an.group_hl, an.view, an.db, an.tex, an.tile, an.tile_tex, an.tile_asked) = (None, None, None, None, None, None, None, None);
        match an.cache.remove(id) {
            Some(mut fs) => {
                fs.asked.iter_mut().for_each(|a| *a = false);
                an.sel = (!fs.emissions.is_empty()).then_some(0);
                an.cur = fs;
            }
            None => an.worker.push(&ctx, false, overview_task(wb.iq.mem.clone(), id.to_string())),
        }
    }

    /// Builds the demo recording in memory and opens it.
    fn an_demo(&mut self) {
        let name = "demo_868000000Hz.wav";
        self.workbench.iq.mem.add_bytes(name, demo_wav());
        self.an_open(name, false);
    }

    /// Queues analyses of `idx` (again if `force`, with the Measure panel's settings if `over`).
    fn an_queue(&mut self, idx: &[usize], force: bool, over: bool) {
        let ctx = self.ctx.clone();
        let wb = &mut self.workbench;
        let an = &mut wb.an;
        for &i in idx {
            let Some(e) = an.cur.emissions.get(i).cloned() else { continue };
            if an.cur.asked[i] || (!force && an.cur.found[i].is_some()) {
                continue;
            }
            an.cur.asked[i] = true;
            an.batch.1 += 1;
            an.worker.push(&ctx, false, analyse_task(wb.iq.mem.clone(), an.id.clone(), i, e, over.then(|| an.over.clone())));
        }
    }

    fn an_poll(&mut self) {
        let done = self.workbench.an.worker.poll(&self.ctx);
        let mut regroup = false;
        let mut save = Vec::new();
        for d in done {
            let an = &mut self.workbench.an;
            match d {
                Done::Overview(id, ov, e) if id == an.id => {
                    let n = e.len();
                    an.cur = FileState { ov: Some(ov), emissions: e, found: vec![None; n], asked: vec![false; n], groups: Vec::new() };
                    an.sel = (n > 0).then_some(0);
                    let first: Vec<usize> = (0..n.min(AUTO)).collect();
                    self.an_queue(&first, false, false);
                }
                Done::Found(id, i, f) if id == an.id && i < an.cur.found.len() => {
                    an.cur.found[i] = Some(*f);
                    an.cur.asked[i] = false;
                    an.batch.0 += 1;
                    regroup = true;
                }
                Done::Tile(key, cols) => {
                    if an.tile_asked.as_ref() == Some(&key) {
                        an.tile_asked = None;
                    }
                    if key.0 == an.id && !cols.is_empty() {
                        an.tile = Some((key, cols));
                    }
                }
                Done::Export(files) => save = files,
                Done::Failed(id, e) if id == an.id => an.error = e,
                _ => {}
            }
        }
        let an = &mut self.workbench.an;
        if an.batch.0 >= an.batch.1 {
            an.batch = (0, 0);
        }
        if regroup {
            let reports: Vec<Report> = an.cur.found.iter().map(|f| f.as_ref().map(|f| f.report.clone()).unwrap_or_default()).collect();
            an.cur.groups = group::group(&an.cur.emissions, &reports);
            if an.group_hl.is_some_and(|g| g >= an.cur.groups.len()) {
                an.group_hl = None;
            }
        }
        if !save.is_empty() {
            self.an_save(save);
        }
    }

    /// Saves exported files: on the desktop into the recordings folder's `Analysis` folder, in the
    /// browser as downloads.
    fn an_save(&mut self, files: Vec<(String, Vec<u8>)>) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(dir) = self.recordings_dir().map(|d| d.join("Analysis")) else {
                return self.toast("No home folder to save in", true);
            };
            let r = std::fs::create_dir_all(&dir).and_then(|()| files.iter().try_for_each(|(n, b)| std::fs::write(dir.join(n), b)));
            match r {
                Ok(()) => self.toast(format!("Saved {} in {}", files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>().join(", "), dir.display()), false),
                Err(e) => self.toast(format!("Could not save in {}: {e}", dir.display()), true),
            }
        }
        #[cfg(target_arch = "wasm32")]
        for (n, b) in files {
            self.save_as(&n, &b);
        }
    }

    /// The selected emission and its analysis, if any.
    fn an_selected(&self) -> Option<(usize, &Emission, Option<&Found>)> {
        let an = &self.workbench.an;
        let i = an.sel?;
        Some((i, an.cur.emissions.get(i)?, an.cur.found.get(i)?.as_ref()))
    }

    /// The file's name without its extension, for exported files.
    fn an_stem(&self) -> String {
        let n = self.workbench.iq.rec.as_ref().map_or("recording", |r| r.name.as_str());
        n.rsplit_once('.').map_or(n, |s| s.0).to_string()
    }

    fn an_act(&mut self, a: Act) {
        match a {
            Act::Browse => {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(p) = rfd::FileDialog::new().add_filter("IQ recordings", &IQ_EXTS).pick_file() {
                    self.an_open(&p.display().to_string(), false);
                }
                #[cfg(target_arch = "wasm32")]
                self.choose_file("IQ recordings", &IQ_EXTS, |app, name, bytes| {
                    app.workbench.iq.mem.add_bytes(&name, bytes);
                    app.an_open(&name, true);
                });
            }
            Act::Open(p) => self.an_open(&p, false),
            Act::Demo => self.an_demo(),
            Act::Select(i) => {
                let rate = self.workbench.iq.rec.as_ref().map_or(1.0, |r| r.rate);
                let freq = self.workbench.iq.rec.as_ref().map_or(0.0, |r| r.freq);
                let an = &mut self.workbench.an;
                an.sel = Some(i);
                if let Some(e) = an.cur.emissions.get(i) {
                    self.workbench.iq.focus(e.t0_s, e.t1_s, centre(e) - freq, e.f_hi_hz - e.f_lo_hz, rate);
                }
                self.an_queue(&[i], false, false);
            }
            Act::Analyse(i) => self.an_queue(&[i], true, false),
            Act::AnalyseAll => {
                let all: Vec<usize> = (0..self.workbench.an.cur.emissions.len()).collect();
                self.an_queue(&all, false, false);
            }
            Act::Fit => self.workbench.an.view = None,
            Act::Reanalyse => {
                if let Some(i) = self.workbench.an.sel {
                    self.an_queue(&[i], true, true);
                }
            }
            Act::FromMarked => {
                let freq = self.workbench.iq.rec.as_ref().map_or(0.0, |r| r.freq);
                match self.workbench.iq.marked() {
                    Some(c) => (self.workbench.an.over.centre_hz, self.workbench.an.over.bw_hz) = (freq + c.offset_hz, c.bandwidth_hz),
                    None => self.toast("Mark a channel in the viewer below first", true),
                }
            }
            Act::ExportReport => {
                let Some((i, e, Some(f))) = self.an_selected() else { return self.toast("Pick an analysed emission first", true) };
                let (md, json) = (markdown(&self.an_stem(), i, e, &f.report), serde_json::json!({ "emission": e, "report": f.report, "identify": f.identify }));
                let stem = format!("{}_{:.0}Hz_{}", self.an_stem(), f.report.centre_hz, i + 1);
                self.an_save(vec![(format!("{stem}_report.md"), md.into_bytes()), (format!("{stem}_report.json"), serde_json::to_vec_pretty(&json).unwrap_or_default())]);
            }
            Act::ExportEmission => {
                let Some((i, e, Some(f))) = self.an_selected() else { return self.toast("Pick an analysed emission first", true) };
                let (e, r) = (e.clone(), f.report.clone());
                let stem = format!("{}_{:.0}Hz_{}", self.an_stem(), r.centre_hz, i + 1);
                let (mem, id) = (self.workbench.iq.mem.clone(), self.workbench.an.id.clone());
                let ctx = self.ctx.clone();
                self.workbench.an.worker.push(
                    &ctx,
                    true,
                    Box::new(move || match cut(&mem, &id, &e, r.centre_hz, (e.f_hi_hz - e.f_lo_hz).max(r.obw99_hz) * 1.5, ((e.t1_s - e.t0_s) * 0.1).min(0.01)) {
                        Ok((.., ch, rate)) => Done::Export(sigmf(&stem, &ch, rate, &r)),
                        Err(err) => Done::Failed(id, err),
                    }),
                );
            }
            Act::BitsToProtocol => {
                let Some((i, _, Some(f))) = self.an_selected() else { return };
                let bits: Vec<bool> = f.report.bits.chars().map(|c| c == '1').collect();
                if bits.is_empty() {
                    return self.toast("No bits were recovered from this emission", true);
                }
                let us = f.report.symbol_rate.map_or(100, |b| (1e6 / b).round().max(1.0) as u32);
                let p = sdr_ch_ism::bench::import::nrz_pulses(&bits, us);
                self.workbench_pulses(format!("emission {}", i + 1), vec![p], vec![bits]);
            }
            #[cfg(not(target_arch = "wasm32"))]
            Act::SigidDownload => self.sigid_download(),
            #[cfg(not(target_arch = "wasm32"))]
            Act::SigidOpen(dir) => {
                if let Some((_, _, Some(f))) = self.an_selected() {
                    let m = sigid_measurement(&f.report);
                    self.sigid_open_match(f.report.centre_hz, &m, Some(dir));
                }
            }
        }
    }

    /// The context lines for the selected emission (see [`Around`]).
    fn an_around(&mut self) -> Around {
        let Some((_, e, f)) = self.an_selected() else { return Around::default() };
        let hz = f.map_or(centre(e), |f| f.report.centre_hz);
        let width = f.map_or(e.f_hi_hz - e.f_lo_hz, |f| f.report.obw99_hz);
        let (fit, other): (Vec<&sdr_catalog::Service>, Vec<&sdr_catalog::Service>) =
            sdr_catalog::services_at(sdr_catalog::services(), hz).into_iter().filter(|s| !s.generic()).partition(|s| width >= s.width_hz[0] * 0.5 && width <= s.width_hz[1] * 2.0);
        let mut services: Vec<String> = fit.iter().take(4).map(|s| format!("{} ({}, {}, {}–{} wide)", s.name, s.group, s.modulation, fmt_hz(s.width_hz[0]), fmt_hz(s.width_hz[1]))).collect();
        if !other.is_empty() {
            services.push(format!("listed here but of another width: {}", other.iter().take(4).map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")));
        }
        let plans: Vec<&sdr_catalog::BandPlan> = match self.band_plan() {
            Some(p) => vec![p],
            None => super::overlays::plans().iter().collect(),
        };
        let mut bands: Vec<String> = plans.iter().flat_map(|p| p.bands_in(hz, hz).map(move |b| format!("{} ({}, {})", b.name, b.kind, p.name))).collect();
        bands.dedup();
        bands.truncate(4);
        let near = self.rig.activity.log.iter().chain(&self.rig.activity.active).filter(|s| (s.center_hz() - hz).abs() < (s.width_hz() / 2.0).max(5e3)).count();
        let seen = (near > 0).then(|| format!("The Monitor heard a signal here {near} time{} in its log", if near == 1 { "" } else { "s" }));
        #[cfg(not(target_arch = "wasm32"))]
        let (sigid, downloading) = match f {
            Some(f) => (self.sigid_matches(hz, &sigid_measurement(&f.report), 5), self.sigid_downloading()),
            None => (Some(Vec::new()), self.sigid_downloading()),
        };
        Around {
            services,
            bands,
            seen,
            #[cfg(not(target_arch = "wasm32"))]
            sigid,
            #[cfg(not(target_arch = "wasm32"))]
            downloading,
        }
    }

    pub(crate) fn analyse_body(&mut self, ui: &mut egui::Ui) {
        self.an_poll();
        let mut acts = Vec::new();
        self.an_keys(ui, &mut acts);
        self.an_source_bar(ui, &mut acts);
        if self.workbench.an.capture {
            theme::card().show(ui, |ui| self.iq_capture(ui));
        }
        if self.workbench.an.id.is_empty() {
            onboarding(ui, &mut acts);
        } else {
            let around = self.an_around();
            let wb = &mut self.workbench;
            let an = &mut wb.an;
            status(ui, an);
            overview(ui, an, &wb.iq.mem, &mut acts);
            ui.add_space(6.0);
            // Split workspace: the spectrogram above, then the emission list on the left with the
            // picked emission's card and modulation views together on the right. Narrow: stacked.
            if ui.available_width() >= 1100.0 {
                ui.columns(2, |c| {
                    lists(&mut c[0], an, &mut acts);
                    card(&mut c[1], an, &around, &mut acts);
                    theme::more(&mut c[1], "modulation views", |ui| plots(ui, an));
                });
            } else {
                lists(ui, an, &mut acts);
                ui.add_space(6.0);
                card(ui, an, &around, &mut acts);
                theme::more(ui, "modulation views", |ui| plots(ui, an));
            }
            ui.add_space(6.0);
            let an = &mut self.workbench.an;
            ui.separator();
            // Set, not toggled: a pass egui runs twice would toggle it back.
            ui.horizontal(|ui| {
                if ui.selectable_label(an.measure, RichText::new("Measure by hand").size(15.0).strong()).on_hover_text("The manual tools: a channel, cursors, a slicer and demodulation by hand, and re-analysis with your own settings").clicked() {
                    an.measure = true;
                }
                if an.measure && ui.button("Hide").on_hover_text("Close the manual tools").clicked() {
                    an.measure = false;
                }
            });
            if an.measure {
                steps(ui, &["Mark the signal's band", "Set cursors over its symbols", "Slice, copy the bits or export"], "For when the automatic analysis is wrong: drag a channel over the signal, set cursors over a number of symbols, slice and demodulate by hand, then re-analyse with your own settings.");
                self.iq_measure(ui);
                let an = &mut self.workbench.an;
                theme::more(ui, "re-analysis settings", |ui| {
                    if theme::advanced() && !theme::fold(ui, "Re-analyse", "Analyse the picked emission again with your own centre, width, class or symbol rate, e.g. from the marked channel.") {
                        return;
                    }
                    over_form(ui, an, &mut acts);
                });
            }
        }
        for a in acts {
            self.an_act(a);
        }
    }

    fn an_source_bar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        #[cfg(not(target_arch = "wasm32"))]
        let dir = self.recordings_dir();
        let wb = &mut self.workbench;
        theme::card().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if ui.add(super::analysis::primary("📂  Open a recording…")).on_hover_text("An IQ recording: WAV, SigMF, .sdriq or raw (.cu8, .cs16, .cf32…). It is read in pieces, never whole.").clicked() {
                    acts.push(Act::Browse);
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let r = ui.menu_button("Recent", |ui| {
                        let list = wb.an.recent.get_or_insert_with(|| dir.as_deref().map(recent).unwrap_or_default());
                        if list.is_empty() {
                            ui.label(RichText::new("No recordings in the recordings folder yet").color(theme::TEXT_DIM));
                        }
                        for p in list.iter() {
                            let name = p.rsplit(['/', '\\']).next().unwrap_or(p);
                            if ui.button(name).on_hover_text(p.as_str()).clicked() {
                                acts.push(Act::Open(p.clone()));
                                ui.close();
                            }
                        }
                    });
                    r.response.on_hover_text("The newest IQ recordings in the recordings folder");
                    if r.inner.is_none() {
                        wb.an.recent = None;
                    }
                }
                let cap = if wb.an.capture { "Hide capture" } else { "📡  Capture from receiver" };
                if ui.button(cap).on_hover_text("Keep a few seconds of the selected receiver's channel each time a burst starts, then analyse it here").clicked() {
                    wb.an.capture = !wb.an.capture;
                }
                if ui.button("Try a demo signal").on_hover_text("A short made-up 868 MHz recording with a remote control, a sensor, a QPSK burst and a carrier, to explore the page without a radio").clicked() {
                    acts.push(Act::Demo);
                }
                let r = ui.add(egui::TextEdit::singleline(&mut wb.iq.path).hint_text("or type a path; raw files: add ?rate=<Hz>").desired_width(260.0)).on_hover_text("A recording's path; a raw file needs its rate, e.g. capture.cu8?rate=2400000&freq=433920000");
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    acts.push(Act::Open(wb.iq.path.clone()));
                }
            });
            if let Some(rec) = &wb.iq.rec {
                let ann = if rec.annotations.is_empty() { String::new() } else { format!("  ·  {} annotations", rec.annotations.len()) };
                ui.label(RichText::new(format!("{}  ·  {}  ·  {:.3} MS/s  ·  {:.3} s  ·  {} samples{ann}", rec.name, fmt_hz(rec.freq), rec.rate / 1e6, rec.len as f64 / rec.rate, rec.len)).strong());
            }
            if !wb.an.error.is_empty() {
                ui.label(RichText::new(&wb.an.error).color(theme::BAD));
            }
        });
    }

    /// Arrows move between emissions in the table's order, F fits, Enter analyses again.
    fn an_keys(&mut self, ui: &egui::Ui, acts: &mut Vec<Act>) {
        if ui.ctx().egui_wants_keyboard_input() || ui.ctx().memory(|m| m.focused().is_some()) {
            return;
        }
        let (next, prev, fit, enter) = ui.input(|i| {
            use egui::Key::*;
            (i.key_pressed(ArrowDown) || i.key_pressed(ArrowRight), i.key_pressed(ArrowUp) || i.key_pressed(ArrowLeft), i.key_pressed(F), i.key_pressed(Enter))
        });
        let an = &self.workbench.an;
        if next || prev {
            let order = sorted(an);
            if !order.is_empty() {
                let at = an.sel.and_then(|s| order.iter().position(|&i| i == s));
                let k = match at {
                    Some(k) if next => (k + 1).min(order.len() - 1),
                    Some(k) => k.saturating_sub(1),
                    None => 0,
                };
                acts.push(Act::Select(order[k]));
            }
        }
        if fit {
            acts.push(Act::Fit);
        }
        if let (true, Some(i)) = (enter, an.sel) {
            acts.push(Act::Analyse(i));
        }
    }

    /// Tests: (emissions, analysed, groups, selected emission, its class).
    #[doc(hidden)]
    pub fn analyse_state(&self) -> (usize, usize, usize, Option<usize>, Option<String>) {
        let c = &self.workbench.an.cur;
        let class = self.an_selected().and_then(|s| s.2.map(|f| f.report.class.clone()));
        (c.emissions.len(), c.found.iter().flatten().count(), c.groups.len(), self.workbench.an.sel, class)
    }

    /// Tests: holds the analysis worker (nothing starts while held).
    #[doc(hidden)]
    pub fn hold_analysis(&mut self, hold: bool) {
        self.workbench.an.worker.hold.store(hold, Ordering::Relaxed);
    }
}

/// What the Signal ID search reads from a report.
#[cfg(not(target_arch = "wasm32"))]
fn sigid_measurement(r: &Report) -> serde_json::Value {
    serde_json::json!({ "occupied_bw_hz": r.obw99_hz, "acf_ms": r.plots.acf_ms.first().map(|a| vec![a.0]).unwrap_or_default(), "local_guess": r.class })
}

/// The newest IQ recordings in `dir` and its folders one level down, newest first.
#[cfg(not(target_arch = "wasm32"))]
fn recent(dir: &std::path::Path) -> Vec<String> {
    let mut files: Vec<(std::time::SystemTime, String)> = Vec::new();
    let mut look = |d: &std::path::Path, deeper: &mut Vec<std::path::PathBuf>| {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                deeper.push(p);
                continue;
            }
            let name = p.to_string_lossy().to_lowercase();
            // An IQ WAV has two channels; audio recordings sit in the same folder and fail to open with a clear error.
            if IQ_EXTS.iter().filter(|x| **x != "sigmf-data").any(|x| name.ends_with(&format!(".{x}"))) {
                let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                files.push((t, p.display().to_string()));
            }
        }
    };
    let mut deeper = Vec::new();
    look(dir, &mut deeper);
    for d in std::mem::take(&mut deeper) {
        look(&d, &mut Vec::new());
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files.into_iter().take(12).map(|f| f.1).collect()
}

/// "How this works" in one line: numbered steps, the full story on hover.
pub(crate) fn steps(ui: &mut egui::Ui, steps: &[&str], help: &str) {
    ui.horizontal_wrapped(|ui| {
        for (i, s) in steps.iter().enumerate() {
            if i > 0 {
                ui.label(RichText::new("›").color(theme::TEXT_FAINT));
            }
            ui.label(RichText::new(format!("{}", i + 1)).strong().color(theme::ACCENT));
            ui.label(*s);
        }
        ui.label(RichText::new("ℹ").color(theme::TEXT_FAINT)).on_hover_text(help);
    })
    .response
    .on_hover_text(help);
}

/// The empty page: three numbered steps and the ways in.
fn onboarding(ui: &mut egui::Ui, acts: &mut Vec<Act>) {
    ui.add_space(12.0);
    theme::card().show(ui, |ui| {
        ui.label(RichText::new("Analyse a signal in three steps").size(20.0).strong());
        ui.add_space(8.0);
        for (n, title, text) in [
            ("1", "Open or capture", "Open an IQ recording, or capture a few seconds from the receiver with the buttons above."),
            ("2", "Pick a signal", "Every emission found is boxed in the overview and listed in the table; emissions that look like one emitter are grouped."),
            ("3", "Read the card", "What it is and how sure, its bandwidth, symbol rate and levels, why, its bits, and which decoders and services fit."),
        ] {
            ui.horizontal(|ui| {
                ui.label(RichText::new(n).size(28.0).strong().color(theme::ACCENT));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).size(16.0).strong());
                    ui.label(RichText::new(text).color(theme::TEXT_DIM));
                });
            });
            ui.add_space(6.0);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(RichText::new("Try a demo signal").size(16.0)).min_size(vec2(180.0, 32.0))).on_hover_text("A short made-up recording with a few kinds of emission, made in memory").clicked() {
                acts.push(Act::Demo);
            }
            if ui.add(egui::Button::new(RichText::new("📂  Open a recording…").size(16.0)).min_size(vec2(180.0, 32.0))).on_hover_text("An IQ recording: WAV, SigMF, .sdriq or raw").clicked() {
                acts.push(Act::Browse);
            }
        });
        ui.label(RichText::new("Keyboard shortcuts  ℹ").small().color(theme::TEXT_DIM))
            .on_hover_text("The arrows move between emissions, F shows the whole recording, Enter analyses the selected one again.");
    });
}

/// The work going on: finding emissions, or analyses with a progress bar.
fn status(ui: &mut egui::Ui, an: &Analyse) {
    if an.cur.ov.is_none() && an.error.is_empty() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Finding emissions…").strong());
        });
    } else if an.batch.1 > 0 {
        let (d, n) = an.batch;
        ui.add(egui::ProgressBar::new(d as f32 / n.max(1) as f32).text(format!("Analysing… {d} of {n}")).desired_width(360.0));
    } else if let Some(ov) = &an.cur.ov {
        let n = an.cur.emissions.len();
        let done = an.cur.found.iter().flatten().count();
        let text = if n == 0 { "No emissions found above the noise. Open another recording, or capture again with more gain.".to_string() } else { format!("{n} emissions found, {done} analysed. Click one in the list or the picture to read its card.") };
        ui.label(RichText::new(text).color(theme::TEXT_DIM)).on_hover_text(format!("Searched {} columns of {} each across {}", ov.cols.len(), fmt_hz(ov.bin_hz), fmt_hz(ov.rate)));
    }
}

fn texture(ctx: &egui::Context, name: &str, cols: &[Vec<f32>], db: (f32, f32)) -> egui::TextureHandle {
    let (w, h) = (cols.len().max(1), cols.first().map_or(1, Vec::len).max(1));
    let mut px = vec![Color32::BLACK; w * h];
    for (c, col) in cols.iter().enumerate() {
        for (b, d) in col.iter().enumerate() {
            px[(h - 1 - b) * w + c] = theme::colormap(((d - db.0) / (db.1 - db.0).max(1.0)).clamp(0.0, 1.0));
        }
    }
    ctx.load_texture(name, egui::ColorImage::new([w, h], px), egui::TextureOptions::LINEAR)
}

/// The overview: the whole recording's spectrogram with every emission boxed and labelled.
fn overview(ui: &mut egui::Ui, an: &mut Analyse, mem: &FileDevices, acts: &mut Vec<Act>) {
    // The spectrogram tracks the window height (bounded), so a tall window gives a taller picture.
    let ov_h = (ui.ctx().content_rect().height() * 0.40).clamp(OV_H, 520.0);
    let Some(ov) = an.cur.ov.clone() else {
        ui.allocate_exact_size(vec2(ui.available_width(), ov_h + AXIS_H), egui::Sense::hover());
        return;
    };
    let full = [0.0, ov.dur_s, ov.f_lo, ov.f_lo + ov.rate];
    let auto = (ov.floor_db - 3.0, ov.top_db);
    ui.horizontal(|ui| {
        if ui.button("Fit").on_hover_text("Show the whole recording (F)").clicked() {
            acts.push(Act::Fit);
        }
        ui.menu_button("Colours", |ui| {
            let (mut lo, mut hi) = an.db.unwrap_or(auto);
            ui.horizontal(|ui| {
                ui.label("from");
                let a = ui.add(egui::DragValue::new(&mut lo).range(-200.0..=hi - 1.0).suffix(" dB")).on_hover_text("The level drawn darkest");
                ui.label("to");
                let b = ui.add(egui::DragValue::new(&mut hi).range(lo + 1.0..=40.0).suffix(" dB")).on_hover_text("The level drawn brightest");
                if a.changed() || b.changed() {
                    an.db = Some((lo, hi));
                }
            });
            if ui.button("Automatic").on_hover_text("From the noise floor to the strongest signal").clicked() {
                an.db = None;
            }
        })
        .response
        .on_hover_text("The colour range of the picture");
        ui.label(RichText::new("Click a box to read its card  ℹ").small().color(theme::TEXT_DIM))
            .on_hover_text("Wheel: zoom time  ·  Ctrl + wheel: zoom frequency  ·  drag: pan  ·  click a box: pick it  ·  double-click: zoom to it");
    });
    let db = an.db.unwrap_or(auto);
    let width = ui.available_width().max(200.0);
    let (outer, resp) = ui.allocate_exact_size(vec2(width, ov_h + AXIS_H), egui::Sense::click_and_drag());
    let rect = Rect::from_min_max(pos2(outer.left() + AXIS_W, outer.top()), pos2(outer.right(), outer.bottom() - AXIS_H));
    let [mut t0, mut t1, mut f0, mut f1] = an.view.unwrap_or(full);

    // Zoom around the pointer and pan by dragging.
    if resp.hovered()
        && let Some(p) = resp.hover_pos()
    {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let tz = (-scroll as f64 * 0.003).exp();
        if tz != 1.0 && zoom == 1.0 {
            let at = t0 + ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64 * (t1 - t0);
            (t0, t1) = (at - (at - t0) * tz, at + (t1 - at) * tz);
        }
        if zoom != 1.0 {
            let at = f1 - ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0) as f64 * (f1 - f0);
            let z = 1.0 / zoom as f64;
            (f0, f1) = (at - (at - f0) * z, at + (f1 - at) * z);
        }
        if scroll != 0.0 || zoom != 1.0 {
            ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
        }
    }
    if resp.dragged() {
        let d = resp.drag_delta();
        let (dt, df) = (-(d.x / rect.width()) as f64 * (t1 - t0), (d.y / rect.height()) as f64 * (f1 - f0));
        (t0, t1, f0, f1) = (t0 + dt, t1 + dt, f0 + df, f1 + df);
    }
    let clamp = |a: f64, b: f64, lo: f64, hi: f64, min: f64| {
        let span = (b - a).clamp(min, hi - lo);
        let a = a.clamp(lo, hi - span);
        (a, a + span)
    };
    (t0, t1) = clamp(t0, t1, full[0], full[1], (ov.dur_s * 1e-4).max(4.0 / ov.rate));
    (f0, f1) = clamp(f0, f1, full[2], full[3], ov.bin_hz * 4.0);
    let x_of = |t: f64| rect.left() + ((t - t0) / (t1 - t0)) as f32 * rect.width();
    let y_of = |f: f64| rect.top() + ((f1 - f) / (f1 - f0)) as f32 * rect.height();

    // The box under the pointer: the smallest one around it.
    let boxes: Vec<Rect> = an.cur.emissions.iter().map(|e| Rect::from_min_max(pos2(x_of(e.t0_s), y_of(e.f_hi_hz)), pos2(x_of(e.t1_s).max(x_of(e.t0_s) + 3.0), y_of(e.f_lo_hz).max(y_of(e.f_hi_hz) + 3.0)))).collect();
    let hit = resp.hover_pos().filter(|p| rect.contains(*p)).and_then(|p| {
        boxes.iter().enumerate().filter(|(_, b)| b.expand(3.0).contains(p)).min_by(|a, b| a.1.area().total_cmp(&b.1.area())).map(|(i, _)| i)
    });
    if resp.clicked()
        && let Some(i) = hit
    {
        acts.push(Act::Select(i));
    }
    // A double-click shows from the next frame on.
    let mut next = [t0, t1, f0, f1];
    if resp.double_clicked() {
        next = match hit.and_then(|i| an.cur.emissions.get(i)) {
            Some(e) => {
                let (pt, pf) = ((e.t1_s - e.t0_s) * 0.5, (e.f_hi_hz - e.f_lo_hz) * 1.5);
                let (a, b) = clamp(e.t0_s - pt, e.t1_s + pt, full[0], full[1], 1e-6);
                let (c, d) = clamp(e.f_lo_hz - pf, e.f_hi_hz + pf, full[2], full[3], ov.bin_hz * 4.0);
                [a, b, c, d]
            }
            None => full,
        };
    }
    an.view = (next != full).then_some(next);

    // The picture: a sharper tile of the time on screen once zoomed in, else the whole file's.
    let painter = ui.painter_at(outer);
    painter.rect_filled(rect, 0.0, Color32::BLACK);
    if an.tex.as_ref().is_none_or(|t| t.1 != an.id || t.2 != db) {
        an.tex = Some((texture(ui.ctx(), "an_overview", &ov.cols, db), an.id.clone(), db));
    }
    let ftop = full[3];
    let v = |f: f64| ((ftop - f) / ov.rate) as f32;
    let mut drawn = false;
    if t1 - t0 < ov.dur_s * 0.5 {
        let cols = (rect.width() as usize).clamp(64, 2048);
        let fft = ((OV_FFT as f64 * (ov.rate / (f1 - f0)).sqrt()) as usize).next_power_of_two().clamp(256, 4096);
        let step = (((t1 - t0) * ov.rate) / cols as f64).max(1.0) as u64;
        let want: TileKey = (an.id.clone(), (t0 * ov.rate) as u64, step, cols, fft);
        if an.tile.as_ref().is_none_or(|t| t.0 != want) && an.tile_asked.is_none() {
            an.tile_asked = Some(want.clone());
            an.worker.push(ui.ctx(), true, tile_task(mem.clone(), want.clone()));
        }
        if let Some((key, cols)) = &an.tile {
            let (tt0, tt1) = (key.1 as f64 / ov.rate, (key.1 + key.2 * key.3 as u64) as f64 / ov.rate);
            if key.0 == an.id && tt0 <= t0 + 1e-9 && tt1 >= t1 - 1e-9 && (tt1 - tt0) <= 2.5 * (t1 - t0) {
                if an.tile_tex.as_ref().is_none_or(|t| &t.1 != key || t.2 != db) {
                    an.tile_tex = Some((texture(ui.ctx(), "an_tile", cols, db), key.clone(), db));
                }
                if let Some((tex, ..)) = &an.tile_tex {
                    let u = |t: f64| ((t - tt0) / (tt1 - tt0)) as f32;
                    painter.image(tex.id(), rect, Rect::from_min_max(pos2(u(t0), v(f1)), pos2(u(t1), v(f0))), Color32::WHITE);
                    drawn = true;
                }
            }
        }
    }
    if !drawn && let Some((tex, ..)) = &an.tex {
        let u = |t: f64| (t / ov.dur_s) as f32;
        painter.image(tex.id(), rect, Rect::from_min_max(pos2(u(t0), v(f1)), pos2(u(t1), v(f0))), Color32::WHITE);
    }

    // The boxes, labelled with their class and frequency.
    let members: Vec<usize> = an.group_hl.and_then(|g| an.cur.groups.get(g)).map(|g| g.members.clone()).unwrap_or_default();
    let font = egui::FontId::proportional(11.0);
    let clip = painter.with_clip_rect(rect);
    for (i, (e, b)) in an.cur.emissions.iter().zip(&boxes).enumerate() {
        if !b.intersects(rect) {
            continue;
        }
        let (stroke, colour) = if an.sel == Some(i) {
            (2.5, *theme::ACCENT)
        } else if members.contains(&i) {
            (2.0, *theme::GOOD)
        } else if hit == Some(i) {
            (1.5, Color32::WHITE)
        } else {
            (1.0, theme::WARN.gamma_multiply(0.85))
        };
        clip.rect_stroke(*b, 0.0, Stroke::new(stroke, colour), egui::StrokeKind::Outside);
        if i < 200 || an.sel == Some(i) {
            let class = an.cur.found[i].as_ref().map_or("…", |f| f.report.class.as_str());
            let text = format!("{} {}{}", class, short_mhz(centre(e)), if e.continuous { " · continuous" } else { "" });
            let g = clip.layout_no_wrap(text, font.clone(), colour);
            let at = pos2(b.left(), (b.top() - g.size().y - 1.0).max(rect.top()));
            clip.rect_filled(Rect::from_min_size(at, g.size()).expand(1.0), 0.0, Color32::from_black_alpha(170));
            clip.galley(at, g, colour);
        }
    }

    // Axes: MHz up the left, seconds along the bottom.
    let dim = *theme::TEXT_DIM;
    let fs = tick(f1 - f0);
    let fd = decimals(fs / 1e6);
    let mut f = (f0 / fs).ceil() * fs;
    while f <= f1 {
        let y = y_of(f);
        painter.hline(rect.left() - 4.0..=rect.left(), y, Stroke::new(1.0, dim));
        painter.text(pos2(rect.left() - 6.0, y), egui::Align2::RIGHT_CENTER, format!("{:.fd$} MHz", f / 1e6), font.clone(), dim);
        f += fs;
    }
    let ts = tick(t1 - t0);
    let td = decimals(ts);
    let mut t = (t0 / ts).ceil() * ts;
    while t <= t1 {
        let x = x_of(t);
        painter.vline(x, rect.bottom()..=rect.bottom() + 4.0, Stroke::new(1.0, dim));
        painter.text(pos2(x, rect.bottom() + 4.0), egui::Align2::CENTER_TOP, format!("{t:.td$} s"), font.clone(), dim);
        t += ts;
    }
    if let Some(i) = hit
        && let Some(e) = an.cur.emissions.get(i)
    {
        let class = an.cur.found[i].as_ref().map_or("not analysed yet".to_string(), |f| format!("{} ({:.0} % sure)", f.report.class, f.report.confidence * 100.0));
        resp.on_hover_ui_at_pointer(|ui| {
            ui.label(RichText::new(format!("Emission {}: {class}", i + 1)).strong());
            ui.label(format!("{}, {} wide", fmt_hz(centre(e)), fmt_hz(e.f_hi_hz - e.f_lo_hz)));
            ui.label(format!("{} {:.4} s to {:.4} s, {:.1} dB over the noise", if e.continuous { "A continuous signal, on from" } else { "A burst from" }, e.t0_s, e.t1_s, e.snr_db));
            ui.label(RichText::new("Click to pick, double-click to zoom to it").small().color(theme::TEXT_DIM));
        });
    }
}

fn short_mhz(hz: f64) -> String {
    format!("{:.3} MHz", hz / 1e6)
}

/// The emissions in the table's order.
fn sorted(an: &Analyse) -> Vec<usize> {
    let c = &an.cur;
    let rate = |i: usize| c.found[i].as_ref().and_then(|f| f.report.symbol_rate).unwrap_or(-1.0);
    let class = |i: usize| c.found[i].as_ref().map_or(String::new(), |f| f.report.class.clone());
    let group = |i: usize| c.groups.iter().position(|g| g.members.contains(&i)).unwrap_or(usize::MAX);
    let mut order: Vec<usize> = (0..c.emissions.len()).collect();
    let e = &c.emissions;
    order.sort_by(|&a, &b| {
        let o = match an.sort.0 {
            1 => centre(&e[a]).total_cmp(&centre(&e[b])),
            2 => (e[a].f_hi_hz - e[a].f_lo_hz).total_cmp(&(e[b].f_hi_hz - e[b].f_lo_hz)),
            3 => (e[a].t1_s - e[a].t0_s).total_cmp(&(e[b].t1_s - e[b].t0_s)),
            4 => class(a).cmp(&class(b)),
            5 => rate(a).total_cmp(&rate(b)),
            6 => e[a].snr_db.total_cmp(&e[b].snr_db),
            7 => group(a).cmp(&group(b)),
            _ => e[a].t0_s.total_cmp(&e[b].t0_s),
        };
        if an.sort.1 { o.reverse() } else { o }
    });
    order
}

/// Beside the card: the emissions table or the groups, one at a time, so the rows show without scrolling.
fn lists(ui: &mut egui::Ui, an: &mut Analyse, acts: &mut Vec<Act>) {
    let (e, g) = (format!("Emissions ({})", an.cur.emissions.len()), format!("Groups ({})", an.cur.groups.len()));
    theme::tabs(
        ui,
        &mut an.groups_tab,
        &[
            (false, e.as_str(), "Every emission found: click one to read its card, click a column to sort"),
            (true, g.as_str(), "Emissions that look like one emitter: click a group to mark its members"),
        ],
    );
    if an.groups_tab {
        groups(ui, an, acts);
    } else {
        table(ui, an, acts);
    }
}

/// The groups: emissions that look like one emitter (signal OSINT).
fn groups(ui: &mut egui::Ui, an: &mut Analyse, acts: &mut Vec<Act>) {
    if an.cur.groups.is_empty() {
        ui.label(RichText::new("No repeating emitter yet: emissions with the same frequency and kind group here once analysed.").small().color(theme::TEXT_DIM));
        return;
    }
    let mut pick = None;
    for (g, gr) in an.cur.groups.iter().enumerate() {
        // The engine label already says "same bits" when it applies.
        let text = format!("G{}  {}", g + 1, gr.label);
        let tip = if gr.same_bits { "Every member carries the same bits: a fixed ID, a beacon or a fixed-code remote. Click to mark its members." } else { "Click to mark its members in the overview and the table" };
        if ui.selectable_label(an.group_hl == Some(g), RichText::new(text).size(14.0)).on_hover_text(tip).clicked() {
            pick = Some(g);
        }
    }
    if let Some(g) = pick {
        an.group_hl = if an.group_hl == Some(g) { None } else { Some(g) };
        if let Some(&first) = an.group_hl.and_then(|g| an.cur.groups.get(g)).and_then(|g| g.members.first()) {
            acts.push(Act::Select(first));
        }
    }
}

fn table(ui: &mut egui::Ui, an: &mut Analyse, acts: &mut Vec<Act>) {
    if an.cur.emissions.is_empty() {
        return;
    }
    let order = sorted(an);
    let members: Vec<usize> = an.group_hl.and_then(|g| an.cur.groups.get(g)).map(|g| g.members.clone()).unwrap_or_default();
    let mut sort = an.sort;
    egui::ScrollArea::both().id_salt("an_table").max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
        egui::Grid::new("an_rows").striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
            for (k, h) in ["Time", "Frequency", "Bandwidth", "Duration", "Class", "Rate", "SNR", "Group"].iter().enumerate() {
                let on = sort.0 == k;
                let text = RichText::new(*h).strong().color(if on { *theme::ACCENT } else { *theme::TEXT_DIM });
                let tip = if on { if sort.1 { "Sorted highest first; click for lowest first" } else { "Sorted lowest first; click for highest first" } } else { "Click to sort by this column" };
                if ui.add(egui::Label::new(text).sense(egui::Sense::click())).on_hover_text(tip).clicked() {
                    sort = if on { (k, !sort.1) } else { (k, false) };
                }
            }
            ui.end_row();
            for &i in order.iter().take(MAX_ROWS) {
                let e = &an.cur.emissions[i];
                let f = an.cur.found[i].as_ref().map(|f| &f.report);
                let g = an.cur.groups.iter().position(|g| g.members.contains(&i));
                let cells = [
                    format!("{:.4} s", e.t0_s),
                    short_mhz(f.map_or(centre(e), |r| r.centre_hz)),
                    fmt_hz(f.map_or(e.f_hi_hz - e.f_lo_hz, |r| r.obw99_hz)),
                    if e.continuous { "continuous".into() } else { format!("{:.2} ms", (e.t1_s - e.t0_s) * 1e3) },
                    f.map_or(if an.cur.asked[i] { "analysing…".into() } else { "–".into() }, |r| r.class.clone()),
                    f.and_then(|r| r.symbol_rate).map_or("–".into(), |b| format!("{b:.0} Bd")),
                    format!("{:.1} dB", e.snr_db),
                    g.map_or("–".into(), |g| format!("G{}", g + 1)),
                ];
                let selected = an.sel == Some(i);
                let colour = if members.contains(&i) { *theme::GOOD } else { *theme::TEXT };
                for c in cells {
                    if ui.selectable_label(selected, RichText::new(c).color(colour)).clicked() {
                        acts.push(Act::Select(i));
                    }
                }
                ui.end_row();
            }
        });
    });
    an.sort = sort;
    if order.len() > MAX_ROWS {
        ui.label(RichText::new(format!("The first {MAX_ROWS} of {} shown", order.len())).small().color(theme::TEXT_DIM));
    }
}

/// The signal card: what the selected emission is, its numbers, why, its bits and what may use it.
fn card(ui: &mut egui::Ui, an: &mut Analyse, around: &Around, acts: &mut Vec<Act>) {
    let Some(i) = an.sel.filter(|&i| i < an.cur.emissions.len()) else {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Pick an emission in the overview or the table to read its card.").color(theme::TEXT_DIM));
        });
        return;
    };
    let e = &an.cur.emissions[i];
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(format!("Emission {}  ·  {:.4} s  ·  {}", i + 1, e.t0_s, short_mhz(centre(e)))).color(theme::TEXT_DIM));
        let Some(f) = &an.cur.found[i] else {
            if an.cur.asked[i] {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Analysing…").size(18.0));
                });
            } else if ui.button("Analyse (Enter)").on_hover_text("Work out what it is").clicked() {
                acts.push(Act::Analyse(i));
            }
            return;
        };
        let r = &f.report;
        ui.horizontal_wrapped(|ui| {
            let methods = r.symbol_rate_methods.iter().map(|(m, b)| format!("{m}: {b:.1} Bd")).collect::<Vec<_>>().join("\n");
            ui.label(RichText::new(&r.class).size(30.0).strong().color(theme::ACCENT)).on_hover_text(if methods.is_empty() { "The modulation class".to_string() } else { format!("Symbol rate by method:\n{methods}") });
            let sure = if r.confidence >= 0.7 { *theme::GOOD } else if r.confidence >= 0.4 { *theme::TEXT } else { *theme::WARN };
            ui.label(RichText::new(format!("{:.0} % sure", r.confidence * 100.0)).size(16.0).strong().color(sure)).on_hover_text("How well the measured features fit this class; the reasons are under Why");
            if !r.alternatives.is_empty() {
                let alt = r.alternatives.iter().take(3).map(|(c, p)| format!("{c} {:.0} %", p * 100.0)).collect::<Vec<_>>().join(", ");
                ui.label(RichText::new(format!("or {alt}")).color(theme::TEXT_DIM));
            }
        });
        ui.add_space(4.0);
        // A grid, not a wrapped row: frames do not wrap.
        let per_row = ((ui.available_width() / 172.0) as usize).max(1);
        egui::Grid::new("an_tiles").spacing(vec2(6.0, 6.0)).show(ui, |ui| {
            for (n, (k, v)) in tiles(e, r).into_iter().enumerate() {
                egui::Frame::new().fill(*theme::PANEL).stroke(Stroke::new(1.0, theme::BORDER)).inner_margin(8).show(ui, |ui| {
                    ui.set_width(150.0);
                    ui.label(RichText::new(k).small().color(theme::TEXT_DIM));
                    ui.add(egui::Label::new(RichText::new(v).size(16.0).strong()).truncate());
                })
                .response
                .on_hover_text(tile_help(k));
                if (n + 1) % per_row == 0 {
                    ui.end_row();
                }
            }
        });
        if !r.evidence.is_empty() && theme::fold(ui, "Why", "What in the measurements points to this class") {
            for l in &r.evidence {
                ui.label(format!("•  {l}"));
            }
        }
        if !r.bits.is_empty() && theme::fold(ui, "Bits", "The bits recovered from the emission, its preamble and sync word marked") {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Preamble").small().background_color(theme::ACCENT.gamma_multiply(0.35)));
                ui.label(RichText::new("Sync word").small().background_color(theme::GOOD.gamma_multiply(0.35)));
                if ui.small_button("Copy bits").on_hover_text("Copy the bits as 0 and 1").clicked() {
                    ui.ctx().copy_text(r.bits.clone());
                }
                if ui.small_button("Copy hex").on_hover_text("Copy the bits as hex").clicked() {
                    ui.ctx().copy_text(r.hex.clone());
                }
                ui.label(RichText::new(format!("{} bits", r.bits.len())).small().color(theme::TEXT_DIM));
            });
            ui.add(egui::Label::new(bits_job(&r.bits, r.sync_word.as_deref())).wrap());
            if !r.hex.is_empty() {
                ui.add(egui::Label::new(RichText::new(format!("0x{}", &r.hex[..r.hex.len().min(512)])).monospace()).wrap());
            }
        }
        if theme::fold(ui, "Identify", "Which decoders, services and bands fit, whether it was heard before, and the Signal ID wiki's candidates") {
            let line = |ui: &mut egui::Ui, head: &str, text: &str| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(head).strong());
                    ui.label(text);
                });
            };
            if f.identify.is_empty() {
                line(ui, "Decoders:", "none in RustSDR is listed for this band");
            }
            for l in &f.identify {
                line(ui, "Decoders:", l);
            }
            for s in &around.services {
                line(ui, "Service:", s);
            }
            for b in &around.bands {
                line(ui, "Band:", b);
            }
            if let Some(s) = &around.seen {
                line(ui, "Seen before:", s);
            }
            #[cfg(not(target_arch = "wasm32"))]
            match &around.sigid {
                None if around.downloading => _ = ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Downloading the Signal ID wiki…");
                }),
                None => {
                    if ui.button("Download Signal ID wiki").on_hover_text("Fetches the signal identification wiki's database once, to look up signals like this one by frequency, width and timing").clicked() {
                        acts.push(Act::SigidDownload);
                    }
                }
                Some(list) if list.is_empty() => line(ui, "Signal ID wiki:", "no close match"),
                Some(list) => {
                    for (title, why, dir) in list {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Signal ID wiki:").strong());
                            if ui.link(title).on_hover_text("Open it in Identify").clicked() {
                                acts.push(Act::SigidOpen(dir.clone()));
                            }
                            ui.label(RichText::new(why).small().color(theme::TEXT_DIM));
                        });
                    }
                }
            }
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Export report").on_hover_text("The card as Markdown and JSON").clicked() {
                acts.push(Act::ExportReport);
            }
            if ui.button("Export emission").on_hover_text("The emission's IQ, mixed to its centre and filtered, as a SigMF recording with the report as its annotation").clicked() {
                acts.push(Act::ExportEmission);
            }
            if ui.add_enabled(!r.bits.is_empty(), egui::Button::new("Send bits to Protocol")).on_hover_text("These bits as a message on the Protocol page, to line up, decode step by step and search for a checksum").on_disabled_hover_text("No bits were recovered from this emission").clicked() {
                acts.push(Act::BitsToProtocol);
            }
            if ui.button("Analyse all").on_hover_text("Analyse every emission in the file, in the background").clicked() {
                acts.push(Act::AnalyseAll);
            }
        });
    });
}

/// The modulation views of the selected emission's report.
fn plots(ui: &mut egui::Ui, an: &mut Analyse) {
    let Some(r) = an.sel.and_then(|i| an.cur.found.get(i)?.as_ref()).map(|f| &f.report) else { return };
    if theme::advanced() && !theme::fold(ui, "Modulation views", "") {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for p in Plot::ALL {
            ui.selectable_value(&mut an.plot, p, RichText::new(p.name()).size(14.0)).on_hover_text(p.help());
        }
    });
    ui.label(RichText::new(an.plot.help()).small().color(theme::TEXT_DIM));
    let p = &r.plots;
    let khz = |x: f64| format!("{:+.2} kHz", x / 1e3);
    let empty = |ui: &mut egui::Ui| _ = ui.label(RichText::new("Nothing to show: the analysis made no data for this view.").color(theme::TEXT_DIM));
    match an.plot {
        Plot::Spectrum => {
            let n = p.spectrum_db.len();
            if n < 2 {
                return empty(ui);
            }
            let pts: Vec<[f64; 2]> = p.spectrum_db.iter().enumerate().map(|(k, &d)| [(k as f64 / (n - 1) as f64 - 0.5) * p.spectrum_span_hz, d as f64]).collect();
            let shade = Some((-r.obw99_hz / 2.0, r.obw99_hz / 2.0));
            line_plot(ui, &[(pts, *theme::ACCENT, "")], &khz, &|y| format!("{y:.1} dB"), shade, &[-r.bw26_hz / 2.0, r.bw26_hz / 2.0], &[]);
        }
        Plot::Time => {
            ui.horizontal(|ui| {
                for (k, name, tip) in [(0, "Envelope", "The amplitude"), (1, "Frequency", "The instantaneous frequency"), (2, "Phase", "The phase, wrapped to ±180°")] {
                    ui.selectable_value(&mut an.time_as, k, name).on_hover_text(tip);
                }
            });
            let (v, unit): (&Vec<f32>, &str) = match an.time_as {
                1 => (&p.inst_freq_hz, "Hz"),
                2 => (&p.inst_phase, "rad"),
                _ => (&p.envelope, ""),
            };
            if v.len() < 2 || p.plot_rate <= 0.0 {
                return empty(ui);
            }
            let pts: Vec<[f64; 2]> = v.iter().enumerate().map(|(k, &y)| [k as f64 / p.plot_rate, y as f64]).collect();
            let dur = v.len() as f64 / p.plot_rate;
            let ticks: Vec<f64> = r.symbol_rate.filter(|b| dur * b < 400.0).map(|b| (0..(dur * b) as usize).map(|k| k as f64 / b).collect()).unwrap_or_default();
            line_plot(ui, &[(pts, *theme::ACCENT, "")], &|x| format!("{:.3} ms", x * 1e3), &|y| format!("{y:.3} {unit}"), None, &[], &ticks);
        }
        Plot::Constellation => {
            if p.constellation.is_empty() {
                return empty(ui);
            }
            constellation(ui, &p.constellation);
        }
        Plot::Eye => {
            if p.eye.is_empty() {
                return empty(ui);
            }
            let series: Vec<(Vec<[f64; 2]>, Color32, &str)> = p.eye.iter().take(300).map(|t| (t.iter().enumerate().map(|(k, &y)| [2.0 * k as f64 / t.len().max(2) as f64, y as f64]).collect(), theme::ACCENT.gamma_multiply(0.25), "")).collect();
            line_plot(ui, &series, &|x| format!("{x:.2} symbols"), &|y| format!("{y:.3}"), None, &[1.0], &[]);
        }
        Plot::Histograms => {
            if p.freq_hist.is_empty() && p.amp_hist.is_empty() {
                return empty(ui);
            }
            ui.columns(2, |c| {
                bars(&mut c[0], &p.freq_hist, &|x| format!("{:+.2} kHz", x / 1e3));
                bars(&mut c[1], &p.amp_hist, &|x| format!("{x:.3}"));
            });
        }
        Plot::Powers => {
            if p.xn_spectra.is_empty() {
                return empty(ui);
            }
            let span = if p.plot_rate > 0.0 { p.plot_rate } else { p.spectrum_span_hz };
            let colours = [*theme::ACCENT, *theme::GOOD, *theme::WARN, *theme::BAD];
            let names = ["n = 1", "n = 2", "n = 4", "n = 8", "n"];
            let series: Vec<(Vec<[f64; 2]>, Color32, &str)> = p
                .xn_spectra
                .iter()
                .enumerate()
                .map(|(k, (n, s))| {
                    let len = s.len().max(2);
                    let name = match n {
                        1 => names[0],
                        2 => names[1],
                        4 => names[2],
                        8 => names[3],
                        _ => names[4],
                    };
                    (s.iter().enumerate().map(|(j, &d)| [(j as f64 / (len - 1) as f64 - 0.5) * span, d as f64]).collect(), colours[k % 4], name)
                })
                .collect();
            line_plot(ui, &series, &khz, &|y| format!("{y:.1} dB"), None, &[], &[]);
        }
        Plot::Cyclo => {
            let n = p.cyclo.len();
            if n < 2 {
                return empty(ui);
            }
            let pts: Vec<[f64; 2]> = p.cyclo.iter().enumerate().map(|(k, &d)| [k as f64 / (n - 1) as f64 * p.cyclo_span_hz, d as f64]).collect();
            let marks: Vec<f64> = r.symbol_rate.into_iter().collect();
            line_plot(ui, &[(pts, *theme::ACCENT, "")], &|x| format!("{:.1} Hz", x), &|y| format!("{y:.2}"), None, &marks, &[]);
        }
        Plot::Acf => {
            if p.acf_ms.len() < 2 {
                if p.acf_ms.is_empty() {
                    return empty(ui);
                }
                ui.label(format!("It repeats every {:.3} ms.", p.acf_ms[0].0));
                return;
            }
            let pts: Vec<[f64; 2]> = p.acf_ms.iter().map(|&(x, y)| [x, y as f64]).collect();
            line_plot(ui, &[(pts, *theme::ACCENT, "")], &|x| format!("{x:.3} ms"), &|y| format!("{y:.3}"), None, &[], &[]);
        }
    }
}

/// A line plot of `series` ((x, y) points sorted by x, colour, legend name), a shaded x span,
/// dashed marks and small ticks along the bottom; the pointer reads out x and y.
#[allow(clippy::too_many_arguments)]
fn line_plot(ui: &mut egui::Ui, series: &[(Vec<[f64; 2]>, Color32, &str)], fx: &dyn Fn(f64) -> String, fy: &dyn Fn(f64) -> String, shade: Option<(f64, f64)>, marks: &[f64], ticks: &[f64]) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), PLOT_H), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, *theme::PANEL);
    let all = series.iter().flat_map(|s| s.0.iter());
    let (mut x0, mut x1, mut y0, mut y1) = all.fold((f64::MAX, f64::MIN, f64::MAX, f64::MIN), |(a, b, c, d), q| (a.min(q[0]), b.max(q[0]), c.min(q[1]), d.max(q[1])));
    if x1 <= x0 {
        (x0, x1) = (x0 - 1.0, x0 + 1.0);
    }
    if y1 <= y0 {
        (y0, y1) = (y0 - 1.0, y0 + 1.0);
    }
    let pad = (y1 - y0) * 0.06;
    (y0, y1) = (y0 - pad, y1 + pad);
    let inner = rect.shrink2(vec2(6.0, 14.0));
    let x_of = |x: f64| inner.left() + ((x - x0) / (x1 - x0)) as f32 * inner.width();
    let y_of = |y: f64| inner.bottom() - ((y - y0) / (y1 - y0)) as f32 * inner.height();
    if let Some((a, b)) = shade {
        p.rect_filled(Rect::from_x_y_ranges(x_of(a)..=x_of(b), inner.y_range()), 0.0, theme::GOOD.gamma_multiply(0.15));
    }
    for &m in marks {
        let x = x_of(m);
        p.extend(egui::Shape::dashed_line(&[pos2(x, inner.top()), pos2(x, inner.bottom())], Stroke::new(1.0, *theme::WARN), 4.0, 3.0));
    }
    for &t in ticks {
        p.vline(x_of(t), inner.bottom() - 5.0..=inner.bottom(), Stroke::new(1.0, *theme::TEXT_DIM));
    }
    for (pts, colour, _) in series {
        // Many points: per pixel column the lowest and highest, so nothing is lost.
        let line: Vec<egui::Pos2> = if pts.len() > 2 * inner.width() as usize {
            let mut out = Vec::new();
            let per = pts.len() as f64 / inner.width() as f64;
            for c in 0..inner.width() as usize {
                let s = &pts[(c as f64 * per) as usize..(((c + 1) as f64 * per) as usize).min(pts.len())];
                let (lo, hi) = s.iter().fold((f64::MAX, f64::MIN), |(a, b), q| (a.min(q[1]), b.max(q[1])));
                if let Some(q) = s.first() {
                    out.push(pos2(x_of(q[0]), y_of(lo)));
                    out.push(pos2(x_of(q[0]), y_of(hi)));
                }
            }
            out
        } else {
            pts.iter().map(|q| pos2(x_of(q[0]), y_of(q[1]))).collect()
        };
        p.add(egui::Shape::line(line, Stroke::new(1.2, *colour)));
    }
    let font = egui::FontId::proportional(11.0);
    let dim = *theme::TEXT_DIM;
    p.text(pos2(rect.left() + 4.0, rect.bottom() - 2.0), egui::Align2::LEFT_BOTTOM, fx(x0), font.clone(), dim);
    p.text(pos2(rect.right() - 4.0, rect.bottom() - 2.0), egui::Align2::RIGHT_BOTTOM, fx(x1), font.clone(), dim);
    p.text(pos2(rect.left() + 4.0, rect.top() + 2.0), egui::Align2::LEFT_TOP, fy(y1 - pad), font.clone(), dim);
    let named: Vec<&(Vec<[f64; 2]>, Color32, &str)> = series.iter().filter(|s| !s.2.is_empty()).collect();
    for (k, s) in named.iter().enumerate() {
        p.text(pos2(rect.right() - 6.0, rect.top() + 2.0 + 13.0 * k as f32), egui::Align2::RIGHT_TOP, s.2, font.clone(), s.1);
    }
    if let (Some(pos), Some(first)) = (resp.hover_pos(), series.first()) {
        let x = x0 + ((pos.x - inner.left()) / inner.width()) as f64 * (x1 - x0);
        let k = first.0.partition_point(|q| q[0] < x).min(first.0.len().saturating_sub(1));
        if let Some(q) = first.0.get(k) {
            p.vline(x_of(q[0]), inner.y_range(), Stroke::new(1.0, Color32::from_white_alpha(80)));
            p.circle_filled(pos2(x_of(q[0]), y_of(q[1])), 3.0, Color32::WHITE);
            let text = format!("{}  ·  {}", fx(q[0]), fy(q[1]));
            let g = p.layout_no_wrap(text, font.clone(), *theme::TEXT);
            let at = pos2(rect.center().x - g.size().x / 2.0, rect.top() + 2.0);
            p.rect_filled(Rect::from_min_size(at, g.size()).expand(2.0), 0.0, Color32::from_black_alpha(180));
            p.galley(at, g, *theme::TEXT);
        }
    }
}

/// Symbols in the I/Q plane as a density picture; the pointer reads out I and Q.
fn constellation(ui: &mut egui::Ui, pts: &[(f32, f32)]) {
    const N: usize = 72;
    let side = ui.available_width().min(PLOT_H + 80.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, *theme::PANEL);
    let m = pts.iter().fold(1e-9f32, |a, &(i, q)| a.max(i.abs()).max(q.abs())) * 1.15;
    let mut grid = vec![0u32; N * N];
    for &(i, q) in pts {
        let (x, y) = ((((i / m) + 1.0) / 2.0 * N as f32) as usize, ((1.0 - q / m) / 2.0 * N as f32) as usize);
        if x < N && y < N {
            grid[y * N + x] += 1;
        }
    }
    let top = grid.iter().copied().max().unwrap_or(1).max(1) as f32;
    let cell = side / N as f32;
    for (k, &c) in grid.iter().enumerate().filter(|(_, c)| **c > 0) {
        let r = Rect::from_min_size(rect.min + vec2((k % N) as f32 * cell, (k / N) as f32 * cell), vec2(cell, cell));
        p.rect_filled(r, 0.0, theme::colormap(0.3 + 0.7 * (c as f32).ln_1p() / top.ln_1p()));
    }
    let axis = Stroke::new(1.0, Color32::from_white_alpha(40));
    p.hline(rect.x_range(), rect.center().y, axis);
    p.vline(rect.center().x, rect.y_range(), axis);
    if let Some(pos) = resp.hover_pos() {
        let (i, q) = (((pos.x - rect.left()) / side * 2.0 - 1.0) * m, (1.0 - (pos.y - rect.top()) / side * 2.0) * m);
        p.text(rect.left_top() + vec2(4.0, 2.0), egui::Align2::LEFT_TOP, format!("I {i:+.3}  ·  Q {q:+.3}"), egui::FontId::proportional(11.0), *theme::TEXT);
    }
}

/// A histogram as bars; the pointer reads out the bin and its count.
fn bars(ui: &mut egui::Ui, h: &[(f32, u32)], fx: &dyn Fn(f64) -> String) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), PLOT_H), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, *theme::PANEL);
    if h.is_empty() {
        return;
    }
    let top = h.iter().map(|b| b.1).max().unwrap_or(1).max(1) as f32;
    let w = rect.width() / h.len() as f32;
    let inner_h = rect.height() - 16.0;
    for (k, &(_, c)) in h.iter().enumerate() {
        let bh = c as f32 / top * inner_h;
        p.rect_filled(Rect::from_min_max(pos2(rect.left() + k as f32 * w + 1.0, rect.bottom() - 14.0 - bh), pos2(rect.left() + (k + 1) as f32 * w - 1.0, rect.bottom() - 14.0)), 0.0, theme::ACCENT.gamma_multiply(0.8));
    }
    let font = egui::FontId::proportional(11.0);
    p.text(pos2(rect.left() + 2.0, rect.bottom() - 1.0), egui::Align2::LEFT_BOTTOM, fx(h[0].0 as f64), font.clone(), *theme::TEXT_DIM);
    p.text(pos2(rect.right() - 2.0, rect.bottom() - 1.0), egui::Align2::RIGHT_BOTTOM, fx(h[h.len() - 1].0 as f64), font.clone(), *theme::TEXT_DIM);
    if let Some(pos) = resp.hover_pos() {
        let k = (((pos.x - rect.left()) / w) as usize).min(h.len() - 1);
        p.text(rect.left_top() + vec2(4.0, 2.0), egui::Align2::LEFT_TOP, format!("{}  ·  {} samples", fx(h[k].0 as f64), h[k].1), font, *theme::TEXT);
    }
}

/// "Re-analyse with these settings": centre, bandwidth, class and rate given by hand.
fn over_form(ui: &mut egui::Ui, an: &mut Analyse, acts: &mut Vec<Act>) {
    let o = &mut an.over;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.label("Centre");
        let mut mhz = o.centre_hz / 1e6;
        if ui.add(egui::DragValue::new(&mut mhz).speed(0.0001).max_decimals(6).suffix(" MHz")).on_hover_text("0: the found centre").changed() {
            o.centre_hz = mhz * 1e6;
        }
        ui.label("Width");
        let mut khz = o.bw_hz / 1e3;
        if ui.add(egui::DragValue::new(&mut khz).range(0.0..=100_000.0).speed(0.1).suffix(" kHz")).on_hover_text("0: the found width").changed() {
            o.bw_hz = khz * 1e3;
        }
        ui.label("Class");
        egui::ComboBox::from_id_salt("an_over_class").selected_text(if o.class.is_empty() { "found by itself" } else { o.class.as_str() }).show_ui(ui, |ui| {
            ui.selectable_value(&mut o.class, String::new(), "found by itself");
            for c in CLASSES {
                ui.selectable_value(&mut o.class, c.to_string(), c);
            }
        });
        ui.label("Rate");
        ui.add(egui::DragValue::new(&mut o.rate).range(0.0..=10_000_000.0).speed(1.0).suffix(" Bd")).on_hover_text("0: found by itself");
    });
    ui.horizontal_wrapped(|ui| {
        if ui.button("From the marked channel").on_hover_text("The centre and width of the channel marked in the picture above").clicked() {
            acts.push(Act::FromMarked);
        }
        if ui.button("Clear").on_hover_text("Everything back to found by itself").clicked() {
            an.over = Over::default();
        }
        if ui.add_enabled(an.sel.is_some(), egui::Button::new(RichText::new("Re-analyse with these settings").strong())).on_disabled_hover_text("Pick an emission first").clicked() {
            acts.push(Act::Reanalyse);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_mark_preamble_and_sync() {
        let bits = format!("{}{}{}", "10".repeat(8), "0010110111010100", "1111");
        let job = bits_job(&bits, Some("2DD4"));
        let marked: Vec<(String, bool)> = job.sections.iter().map(|s| (job.text[s.byte_range.start.0..s.byte_range.end.0].to_string(), s.format.background != Color32::TRANSPARENT)).collect();
        assert_eq!(marked[0], ("10".repeat(8), true));
        assert_eq!(marked[1], ("0010110111010100".to_string(), true));
        assert_eq!(marked[2], ("1111".to_string(), false));
        // No preamble and no sync: one plain run.
        assert_eq!(bits_job("0011", None).sections.len(), 1);
    }

    #[test]
    fn demo_holds_its_emissions() {
        let mem = FileDevices::default();
        mem.add_bytes("demo_868000000Hz.wav", demo_wav());
        let Done::Overview(_, ov, e) = overview_task(mem, "demo_868000000Hz.wav".into())() else { panic!("no overview") };
        assert!((ov.dur_s - 0.6).abs() < 1e-6);
        assert!((4..=20).contains(&e.len()), "{} emissions: {e:?}", e.len());
    }
}
