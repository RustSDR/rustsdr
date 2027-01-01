//! Passive radar view. Live with the tab's own radio (one antenna, an FM or GSM station as the
//! transmitter, the reference rebuilt from the received signal), or with a coherent two-channel
//! receiver, or a `rustsdr record --coherent` recording, through `sdr_radar::Pipeline`, the same
//! processing as `rustsdr radar`.
//! Shows the delay-Doppler map (or the Doppler-only waterfall), CFAR detections, confirmed tracks,
//! and where the aircraft this tab's ADS-B decoder hears should appear. Channel 0 is the
//! reference (pointed at the transmitter), channel 1 the surveillance channel. Receive only.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText, Vec2};
use sdr_core::{Command, Complex32, MultiDevice};
use sdr_radar::geometry::Geo;
use sdr_radar::pipeline::{Truth, Waterfall};
use sdr_radar::recording::{self, Sidecar};
use sdr_radar::{Cpi, Params, Pipeline};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Doppler-only waterfall rows kept (one per CPI).
const WATERFALL_ROWS: usize = 120;
/// A Doppler-only peak that keeps to one speed for this many pictures (about 5 s at 0.5 s) is a
/// steady line: interference, a spur or the transmitter's own pattern, not something moving.
const STEADY: u32 = 10;
/// A Doppler-only peak counts as a mover from this count (see `count_peaks`): three pictures out of
/// about four, so a noise peak that comes back once is not one.
const MOVER: u32 = 5;

enum Msg {
    Note(String),
    Cpi(Box<Cpi>),
    Done(Option<String>),
}

enum Source {
    File(PathBuf),
    Live(sdr_dev_coherent::Config),
    /// One receiver: this tab's radio (its last-minute IQ cache), at `freq_hz`.
    Single { history: Arc<Mutex<sdr_session::history::IqHistory>>, centre_hz: f64, rate: f64, freq_hz: f64 },
}

/// Rate the one-radio radar works at: an FM station and a GSM carrier are about 200 kHz wide.
const SINGLE_RATE: f64 = 200e3;
/// Speed of light, m/s.
const C: f64 = 299_792_458.0;
/// GSM time slots repeat 1733 times a second; the carrier's small dips between them show as a
/// fake mover at ±1733 Hz, so a GSM radar's automatic speed range stops below it.
const GSM_MAX_DOPPLER_HZ: f64 = 1600.0;

/// The kind of transmitter whose echoes are used. Both send a constant-envelope signal all the
/// time, so one radio can rebuild the clean transmitted signal from what it hears (x/|x|).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Illum {
    Fm,
    Gsm,
}

impl Illum {
    fn band(self) -> (f64, f64) {
        match self {
            Illum::Fm => (87.5e6, 108e6),
            Illum::Gsm => (935e6, 960e6),
        }
    }
    /// Channel raster: FM stations sit on 100 kHz steps, GSM carriers on 200 kHz.
    fn raster(self) -> f64 {
        match self {
            Illum::Fm => 100e3,
            Illum::Gsm => 200e3,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Illum::Fm => "FM broadcast station (87.5–108 MHz)",
            Illum::Gsm => "GSM phone mast (935–960 MHz)",
        }
    }
    fn explain(self) -> &'static str {
        match self {
            Illum::Fm => "FM stations are strong, on all the time and on high masts, so they are the best start: aircraft echoes come from tens of kilometres away. Their 3 m wavelength sees aircraft and large vehicles best.",
            Illum::Gsm => "A GSM base station (2G) sends one carrier at full power all the time. Its 32 cm wavelength sees smaller things (cars, drones, people) and measures speed about ten times more finely than FM, but the masts are lower and weaker, so the reach is a few kilometres. Speeds above about 1,800 km/h are not shown: GSM's time slots repeat 1,733 times a second and would show there as a fake mover. 2G is being switched off in many countries: if none is found, use FM.",
        }
    }
}

/// Stepping across a band to find its strongest station: (centres to look at, which one now,
/// when the radio was sent there, best so far as (dB above the noise, frequency)).
struct Find {
    centres: Vec<f64>,
    i: usize,
    since: Instant,
    best: Option<(f32, f64)>,
}

pub(crate) struct Run {
    stop: Arc<AtomicBool>,
    params: Arc<Mutex<Params>>,
    rx: Receiver<Msg>,
}

pub(crate) struct Radar {
    pub(crate) open: bool,
    /// The one-radio radar reads the receiver's last-minute cache, so it is kept while this is set.
    pub(crate) uses_history: bool,
    path: String,
    /// Live: "kraken" or device ids (channel 0 first), and the frequency.
    ids: String,
    mhz: f64,
    params: Params,
    /// Transmitter position "lat,lon" for the ADS-B overlay (the receiver is Settings › Location).
    tx: String,
    doppler_only: bool,
    illum: Illum,
    find: Option<Find>,
    /// Tuned to the found station: start when the radio reports this centre (centre, station).
    start_at: Option<(f64, f64, Instant)>,
    /// The transmitter frequency in use, for the explanations.
    freq: f64,
    /// Per Doppler bin: how many recent pictures had a peak there (+2 per hit, −1 per miss).
    steady: (Vec<u32>, Vec<u32>),
    pub(crate) run: Option<Run>,
    note: String,
    last: Option<(Box<Cpi>, Vec<Truth>)>,
    waterfall: Waterfall,
    tex: Option<egui::TextureHandle>,
    /// The tab in front: 0 the radar, 1 its settings, 2 "How to read it", 3 the LD2450 sensor.
    tab: u8,
    pub(crate) ld2450: super::ld2450::Ld2450,
}

impl Default for Radar {
    fn default() -> Self {
        Self {
            open: false,
            path: String::new(),
            ids: "0,1".into(),
            mhz: 100.0,
            params: Params {
                cpi_s: 0.5,
                ..Default::default()
            },
            tx: String::new(),
            doppler_only: false,
            illum: Illum::Fm,
            find: None,
            start_at: None,
            freq: 100e6,
            steady: Default::default(),
            uses_history: false,
            run: None,
            note: String::new(),
            last: None,
            waterfall: Waterfall::default(),
            tex: None,
            tab: 0,
            ld2450: Default::default(),
        }
    }
}

/// The strongest station of `illum`'s band in a spectrum `db` centred on `centre`: its average
/// level over the middle of its channel above the noise floor, and its raster frequency.
/// The radio's centre spike and the outer tenth on each side (filter roll-off) are skipped.
fn strongest(db: &[f32], centre: f64, rate: f64, illum: Illum) -> Option<(f32, f64)> {
    let n = db.len();
    if n == 0 {
        return None;
    }
    let floor = sdr_session::activity::noise_floor(db);
    let (lo, hi) = illum.band();
    let ras = illum.raster();
    let bin = |hz: f64| ((hz - centre) / rate + 0.5) * n as f64;
    let (view_lo, view_hi) = (centre - rate * 0.4, centre + rate * 0.4);
    let first = (lo.max(view_lo) / ras).ceil() as i64;
    let last = (hi.min(view_hi) / ras).floor() as i64;
    (first..=last)
        .map(|k| k as f64 * ras)
        .filter(|hz| (hz - centre).abs() > ras)
        .filter_map(|hz| {
            let (a, b) = (bin(hz - ras * 0.3) as usize, (bin(hz + ras * 0.3) as usize).min(n));
            (b > a).then(|| (db[a..b].iter().sum::<f32>() / (b - a) as f32 - floor, hz))
        })
        .max_by(|x, y| x.0.total_cmp(&y.0))
}

/// Per Doppler bin, two counts of the pictures with a peak there. `steady`: +2 for a peak at most
/// two bins away, −1 without; a steady line from `2 * STEADY`. `track`: follows a peak as its speed
/// drifts (+2 on the best count within three bins of the last picture, −1 without), so a mover
/// counts from `MOVER` (three pictures out of about four) however fast its speed changes.
fn count_peaks(counts: &mut (Vec<u32>, Vec<u32>), n: usize, peaks: &[sdr_radar::Detection]) {
    let (steady, track) = counts;
    if steady.len() != n || track.len() != n {
        (*steady, *track) = (vec![0; n], vec![0; n]);
    }
    for (k, c) in steady.iter_mut().enumerate() {
        let hit = peaks.iter().any(|d| d.doppler.abs_diff(k) <= 2);
        *c = if hit { (*c + 2).min(4 * STEADY) } else { c.saturating_sub(1) };
    }
    let old = track.clone();
    for (k, c) in track.iter_mut().enumerate() {
        *c = if peaks.iter().any(|d| d.doppler.abs_diff(k) <= 1) {
            (old[k.saturating_sub(3)..(k + 4).min(n)].iter().copied().max().unwrap_or(0) + 2).min(4 * STEADY)
        } else {
            c.saturating_sub(1)
        };
    }
}

/// Seconds per picture, from its Doppler step (one over the listening time).
fn cpi_s(cpi: &Cpi) -> f64 {
    1.0 / cpi.doppler.doppler_step.max(1e-9)
}

/// At most `max` columns wide (a texture's limit): each group of neighbouring columns becomes its
/// brightest pixel, so a single-bin echo still shows. GSM's fine Doppler makes ~2300 columns.
fn narrow(img: &sdr_radar::render::Image, max: usize) -> (usize, Vec<u8>) {
    let k = img.width.div_ceil(max);
    if k == 1 {
        return (img.width, img.rgb.clone());
    }
    let w = img.width.div_ceil(k);
    let mut out = Vec::with_capacity(w * img.height * 3);
    for row in img.rgb.chunks(img.width * 3) {
        for g in row.chunks(k * 3) {
            let px = g.chunks(3).max_by_key(|p| p.iter().map(|&v| v as u32).sum::<u32>()).unwrap_or(&[0, 0, 0]);
            out.extend_from_slice(px);
        }
    }
    (w, out)
}

/// A `rustsdr record --coherent` file (its sidecar says so).
pub(crate) fn is_recording(path: &str) -> bool {
    sidecar(Path::new(path)).is_ok()
}

fn sidecar(path: &Path) -> Result<Sidecar, String> {
    let side = recording::sidecar_path(path);
    let meta: Sidecar = serde_json::from_slice(
        &std::fs::read(&side).map_err(|e| format!("{}: {e}", side.display()))?,
    )
    .map_err(|e| format!("{}: {e}", side.display()))?;
    if meta.format != recording::FORMAT {
        return Err(format!(
            "{}: unsupported format {}",
            side.display(),
            meta.format
        ));
    }
    if meta.channels < 2 {
        return Err("the recording needs two channels (reference and surveillance)".into());
    }
    Ok(meta)
}

/// Reads `n` aligned samples per channel (fewer at the end of a recording).
type Reader = Box<dyn FnMut(usize) -> Result<Vec<Vec<Complex32>>, String>>;

fn open(src: Source) -> Result<(Reader, f64, f64, bool), String> {
    match src {
        Source::File(p) => {
            let meta = sidecar(&p)?;
            let mut f = BufReader::new(
                std::fs::File::open(&p).map_err(|e| format!("{}: {e}", p.display()))?,
            );
            let (ch, fs, ref_hz) = (meta.channels, meta.sample_rate, meta.frequencies[0]);
            let read: Reader = Box::new(move |n| {
                let mut bufs = recording::read_block(&mut f, ch, n).map_err(|e| e.to_string())?;
                sdr_radar::gmsk::clean_reference(&mut bufs, fs, ref_hz);
                Ok(bufs)
            });
            Ok((read, meta.sample_rate, meta.frequencies[1], true))
        }
        Source::Single { history, centre_hz, rate, freq_hz } => {
            let factor = ((rate / SINGLE_RATE).floor() as usize).max(1);
            let (mut nco, mut dec) = (sdr_dsp::Nco::new(freq_hz - centre_hz, rate), sdr_dsp::Decimator::new(factor));
            let (mut last, mut heard, mut buf, mut got) = (Instant::now(), Instant::now(), Vec::new(), false);
            let read: Reader = Box::new(move |n| {
                while buf.len() < n {
                    std::thread::sleep(Duration::from_millis(50));
                    let now = Instant::now();
                    let taken = history.lock().map_err(|e| e.to_string())?.take(last, now);
                    last = now;
                    match taken.slice(usize::MAX) {
                        // Blocks from before the radio settled at the station are skipped.
                        Some(s) if (s.centre_hz != centre_hz || s.rate != rate) && !got => {}
                        Some(s) if s.centre_hz != centre_hz || s.rate != rate => {
                            return Err("The radio was retuned, so the radar stopped. Press Start radar again.".into());
                        }
                        Some(s) => {
                            (heard, got) = (now, true);
                            let mut iq = s.iq;
                            nco.mix(&mut iq);
                            dec.process(&iq, &mut buf);
                        }
                        None if now.duration_since(heard) > Duration::from_secs(5) => {
                            return Err("No samples from the radio for 5 s. Is it running?".into());
                        }
                        None => {}
                    }
                }
                let x: Vec<Complex32> = buf.drain(..n).collect();
                // The reference is rebuilt from the received signal: balance it first, or it carries the mirror too.
                let mut x = x;
                sdr_radar::iq::balance(&mut x);
                Ok(vec![sdr_radar::regenerate_fm(&x), x])
            });
            Ok((read, rate / factor as f64, freq_hz, false))
        }
        Source::Live(cfg) => {
            let mut dev = sdr_dev_coherent::open(&cfg).map_err(|e| format!("Could not open the receivers ({e}). This needs a KrakenSDR (type kraken) or two clock-shared RTL-SDRs (their numbers from Sources, the one at the transmitter first). With one radio, use Start radar with this radio at the top: it shows speeds (Doppler) without distance."))?;
            if dev.channels() < 2 {
                return Err("live radar needs two or more coherent channels".into());
            }
            let (fs, freq) = (dev.sample_rate(), dev.frequency());
            let read: Reader = Box::new(move |n| {
                let mut bufs = vec![vec![Complex32::default(); n]; dev.channels()];
                let mut got = 0;
                while got < n {
                    let mut refs: Vec<&mut [Complex32]> =
                        bufs.iter_mut().map(|b| &mut b[got..]).collect();
                    match dev.read(&mut refs).map_err(|e| e.to_string())? {
                        0 => return Err("the receiver returned no samples".into()),
                        k => got += k,
                    }
                }
                sdr_radar::gmsk::clean_reference(&mut bufs, fs, freq);
                Ok(bufs)
            });
            Ok((read, fs, freq, false))
        }
    }
}

fn worker(
    src: Source,
    params: Arc<Mutex<Params>>,
    stop: Arc<AtomicBool>,
    tx: Sender<Msg>,
    ctx: egui::Context,
) {
    let send = |m: Msg| {
        _ = tx.send(m);
        ctx.request_repaint();
    };
    let go = || -> Result<(), String> {
        let (mut read, fs, freq, paced) = open(src)?;
        let current = || params.lock().map(|p| p.clone()).unwrap_or_default();
        let mut pipe = Pipeline::new(fs, freq, current());
        send(Msg::Note(pipe.describe()));
        let (start, mut played) = (Instant::now(), 0.0);
        while !stop.load(Ordering::Relaxed) {
            let p = current();
            if p != pipe.params {
                pipe = Pipeline::new(fs, freq, p);
                send(Msg::Note(pipe.describe()));
            }
            let block = read(pipe.cpi_n)?;
            if block[0].len() < pipe.cpi_n {
                send(Msg::Note("End of the recording.".into()));
                break;
            }
            send(Msg::Cpi(Box::new(pipe.process(&block[0], &block[1]))));
            played += pipe.cpi_s();
            // A recording plays in real time, as it was received.
            while paced && !stop.load(Ordering::Relaxed) && start.elapsed().as_secs_f64() < played {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        Ok(())
    };
    let err = go().err();
    send(Msg::Done(err));
}

impl App {
    /// Opens the radar view on a coherent recording and plays it.
    pub(crate) fn radar_play(&mut self, path: String) {
        let r = &mut self.radar;
        (r.open, r.path) = (true, path.clone());
        self.radar_start(Source::File(path.into()));
    }

    fn radar_start(&mut self, src: Source) {
        self.claim_radio("radar");
        self.radar_stop();
        let r = &mut self.radar;
        let stop = Arc::new(AtomicBool::new(false));
        let params = Arc::new(Mutex::new(r.params.clone()));
        let (tx, rx) = std::sync::mpsc::channel();
        let (flag, shared, ctx) = (stop.clone(), params.clone(), self.ctx.clone());
        std::thread::Builder::new()
            .name("radar".into())
            .spawn(move || worker(src, shared, flag, tx, ctx))
            .expect("spawn radar thread");
        (r.run, r.last, r.note) = (Some(Run { stop, params, rx }), None, "Starting…".into());
        r.waterfall = Waterfall::default();
    }

    pub(super) fn radar_stop(&mut self) {
        if let Some(run) = &self.radar.run {
            run.stop.store(true, Ordering::Relaxed);
        }
        (self.radar.find, self.radar.start_at) = (None, None);
        self.radar.uses_history = false;
    }

    /// The selected receiver's frequency.
    fn radar_at(&self) -> Option<f64> {
        self.selected_channel().map(|c| self.rig.center_hz + c.offset_hz)
    }

    /// Start radar: on the receiver's station if it is already in the chosen band, otherwise
    /// after stepping across the band for the strongest one.
    fn radar_go(&mut self) {
        self.claim_radio("radar");
        let (lo, hi) = self.radar.illum.band();
        if let Some(hz) = self.radar_at().filter(|f| (lo..=hi).contains(f)) {
            return self.radar_single(hz);
        }
        let step = self.rig.rate * 0.8;
        let centres: Vec<f64> = (0..).map(|k| lo + step * (k as f64 + 0.5)).take_while(|c| c - step / 2.0 < hi).collect();
        self.rig.engine.send(Command::SetFrequency { hz: centres[0] });
        self.radar.find = Some(Find { centres, i: 0, since: Instant::now(), best: None });
        self.radar.note = String::new();
    }

    /// Runs the one-radio radar on the station at `hz` (the radio stays where it is).
    fn radar_single(&mut self, hz: f64) {
        let r = &mut self.radar;
        (r.doppler_only, r.freq) = (true, hz);
        if r.illum == Illum::Gsm && r.params.max_doppler_hz.is_none() {
            r.params.max_doppler_hz = Some(GSM_MAX_DOPPLER_HZ);
        }
        self.radar_start(Source::Single { history: self.rig.mark.history.clone(), centre_hz: self.rig.center_hz, rate: self.rig.rate, freq_hz: hz });
        self.radar.uses_history = true;
        self.mark_sync();
    }

    /// One step of the band search, each frame while it runs.
    fn radar_find_step(&mut self) {
        if let Some((centre, hz, t)) = self.radar.start_at {
            if (self.rig.center_hz - centre).abs() < 1.0 && t.elapsed() > Duration::from_millis(500) {
                self.radar.start_at = None;
                self.radar_single(hz);
            }
            return;
        }
        let illum = self.radar.illum;
        let Some(f) = &mut self.radar.find else { return };
        let want = f.centres[f.i];
        // Once the spectrum shows the new place, keep its strongest station over a few frames
        // (bursts and a flickering spectrum), then move on.
        let (db, rate) = (&self.rig.spectrum, self.rig.rate);
        if (self.rig.center_hz - want).abs() > 1.0 || f.since.elapsed() < Duration::from_millis(400) {
            return;
        }
        if let Some(best) = strongest(db, want, rate, illum)
            && f.best.is_none_or(|b| best.0 > b.0)
        {
            f.best = Some(best);
        }
        if f.since.elapsed() < Duration::from_millis(1000) {
            return;
        }
        f.i += 1;
        if let Some(&next) = f.centres.get(f.i) {
            f.since = Instant::now();
            self.rig.engine.send(Command::SetFrequency { hz: next });
            return;
        }
        let best = f.best;
        self.radar.find = None;
        match best {
            Some((snr, hz)) if snr >= 15.0 => {
                // Keep the station clear of the radio's centre spike, as tune_beside_centre does.
                let side = (rate / 4.0).max(150e3);
                self.rig.engine.send(Command::SetFrequency { hz: hz - side });
                if let Some(id) = self.rig.selected {
                    self.set_offset(id, side);
                }
                self.rig.view.center = 0.0;
                self.radar.start_at = Some((hz - side, hz, Instant::now()));
            }
            _ => {
                let (lo, hi) = illum.band();
                self.radar.note = format!("No station strong enough between {:.1} and {:.1} MHz (at least 15 dB above the noise is needed). Try the other transmitter kind, a better antenna, or tune a receiver to a station yourself.", lo / 1e6, hi / 1e6);
            }
        }
    }

    /// Polls the processing thread and shows the view while it is open.
    pub(crate) fn radar_frame(&mut self, ctx: &egui::Context) {
        self.radar_find_step();
        self.ld2450_poll();
        let msgs: Vec<Msg> = self
            .radar
            .run
            .as_ref()
            .map(|r| r.rx.try_iter().collect())
            .unwrap_or_default();
        for m in msgs {
            match m {
                Msg::Note(n) => self.radar.note = n,
                Msg::Cpi(cpi) => self.radar_show(cpi),
                Msg::Done(err) => {
                    self.radar.run = None;
                    if let Some(e) = err {
                        self.radar.note = e;
                    }
                }
            }
        }
        if !self.radar.open {
            self.radar_stop();
            return;
        }
        let mut open = true;
        self.managed_window(
            ctx,
            "radar",
            "📡  Passive radar",
            &mut open,
            [760.0, 680.0],
            |app, ui| app.radar_body(ui),
        );
        if !open {
            self.radar.open = false;
        }
    }

    /// A new CPI: expected aircraft positions and the picture.
    fn radar_show(&mut self, cpi: Box<Cpi>) {
        let rx = self.prefs.location.map(|(lat, lon)| Geo {
            lat,
            lon,
            alt_m: 0.0,
        });
        let r = &mut self.radar;
        let truth = match (Geo::parse(&r.tx), rx) {
            (Some(tx), Some(rx)) => cpi.truth(tx, rx, self.rig.aircraft.values().map(|p| &p.a)),
            _ => Vec::new(),
        };
        r.waterfall.push(&cpi.doppler, WATERFALL_ROWS);
        r.freq = cpi.freq;
        count_peaks(&mut r.steady, cpi.doppler.dopplers, &cpi.doppler_peaks);
        r.last = Some((cpi, truth));
        self.radar_picture();
    }

    fn radar_picture(&mut self) {
        let r = &mut self.radar;
        let Some((cpi, truth)) = &r.last else { return };
        let img = if r.doppler_only {
            let mut img = sdr_radar::render::render(&r.waterfall.map(), 30.0);
            for d in &cpi.doppler_peaks {
                img.mark(
                    r.waterfall.rows.len() as f64 - 1.0,
                    d.doppler as f64,
                    [0, 255, 255],
                );
            }
            img
        } else {
            let mut img = sdr_radar::render::render(&cpi.map, 30.0);
            for d in &cpi.detections {
                img.mark(d.delay as f64, d.doppler as f64, [0, 255, 255]);
            }
            for t in truth {
                img.mark(t.cell.0, t.cell.1, [0, 255, 0]);
            }
            img
        };
        if img.width == 0 || img.height == 0 {
            return;
        }
        let (w, rgb) = narrow(&img, 2048);
        let pic = egui::ColorImage::from_rgb([w, img.height], &rgb);
        match &mut r.tex {
            Some(t) => t.set(pic, egui::TextureOptions::NEAREST),
            None => {
                r.tex = Some(
                    self.ctx
                        .load_texture("radar", pic, egui::TextureOptions::NEAREST),
                )
            }
        }
    }

    pub(crate) fn radar_body(&mut self, ui: &mut egui::Ui) {
        // Small grey text under a control: what it does, in plain words.
        // Its first sentence; all of it on hover.
        let explain = |ui: &mut egui::Ui, text: &str| {
            super::catalogue::summary_label(ui, text);
            ui.add_space(6.0);
        };
        theme::page(ui, "Passive radar", "See things that move (aircraft, cars, ships) by their echoes. Your radio only listens: nothing is transmitted.", "A strong transmitter you can already hear lights up everything around it. Things that move send back faint echoes whose pitch is shifted by their speed (the Doppler effect, like a passing siren). The radar compares the echoes with the station itself and shows what moves and how fast.");
        theme::tabs(
            ui,
            &mut self.radar.tab,
            &[
                (0, "Radar", "Start it and see what moves"),
                (1, "Radar settings", "Listening time, clutter removal, two receivers or a recording"),
                (2, "How to read it", "Pictures of what the radar shows and what it leaves out"),
                (3, "LD2450 sensor", "A 24 GHz HLK-LD2450 radar sensor on a serial port: people moving in front of it"),
            ],
        );
        if self.radar.tab == 3 {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.ld2450_body(ui));
            return;
        }
        let running = self.radar.run.is_some();
        let searching = self.radar.find.is_some() || self.radar.start_at.is_some();
        if self.radar.tab == 1 {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.radar_settings(ui, running, searching));
            return;
        }
        if self.radar.tab == 2 {
            let edge = self.radar.last.as_ref().map(|(cpi, _)| cpi.map.doppler_step * (cpi.map.dopplers / 2) as f64 * C / self.radar.freq.max(1.0) * 3.6);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| super::radar_guide::guide(ui, edge));
            return;
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let mut illum = self.radar.illum;
        ui.horizontal(|ui| {
            ui.label("Transmitter to use");
            egui::ComboBox::from_id_salt("radar_illum").selected_text(illum.label()).show_ui(ui, |ui| {
                for k in [Illum::Fm, Illum::Gsm] {
                    ui.selectable_value(&mut illum, k, k.label());
                }
            }).response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Transmitter kind"));
        });
        explain(ui, illum.explain());
        if illum != self.radar.illum {
            self.radar.illum = illum;
            self.radar.freq = (illum.band().0 + illum.band().1) / 2.0;
        }
        let at = self.radar_at();
        let (lo, hi) = illum.band();
        ui.horizontal(|ui| {
            let can = self.rig.running && at.is_some() && !running && !searching;
            if running || searching {
                if ui.button("■  Stop radar").clicked() {
                    self.radar_stop();
                }
                if let Some(f) = &self.radar.find {
                    ui.spinner();
                    ui.label(format!("Looking for the strongest station: {} of {}…", f.i + 1, f.centres.len()));
                } else if self.radar.start_at.is_some() {
                    ui.spinner();
                    ui.label("Tuning to it…");
                }
            } else if ui
                .add_enabled(can, super::sweep::primary("▶  Start radar with this radio (speeds only)", false))
                .on_disabled_hover_text("Open a radio first (Sources), with a receiver selected")
                .clicked()
            {
                self.radar_go();
            }
        });
        let how = match at {
            Some(f) if (lo..=hi).contains(&f) => format!("Uses the station your receiver is on, {}. To find the strongest one instead, tune the receiver outside the band first.", crate::app::fmt_hz(f)),
            _ => format!("Steps your radio across {:.1}–{:.1} MHz{}, picks the strongest station and listens to it live. Works with one radio, such as your Mini SDR: it receives the Doppler (speed) of the echoes, not their distance. Or tune a receiver to a station first and that one is used.", lo / 1e6, hi / 1e6, if self.rig.rate > 0.0 { format!(" (about {:.0} s)", ((hi - lo) / (self.rig.rate * 0.8)).ceil() * 1.1) } else { String::new() }),
        };
        explain(ui, &how);
        if !self.radar.note.is_empty() {
            ui.label(RichText::new(&self.radar.note).small().color(if running { theme::TEXT_DIM } else { theme::WARN }));
        }

        // What it shows, then what moves, in words.
        let r = &self.radar;
        let lambda = C / r.freq.max(1.0);
        if let (Some(tex), Some((cpi, truth))) = (&r.tex, &r.last)
            && theme::fold(ui, "What it sees", "")
        {
            let size = Vec2::new(ui.available_width(), 260.0);
            ui.add(egui::Image::new((tex.id(), size)).fit_to_exact_size(size));
            let span = cpi.map.doppler_step * (cpi.map.dopplers / 2) as f64;
            let kmh = span * lambda * 3.6;
            if r.doppler_only {
                explain(ui, &format!("Speed across, time downwards (newest at the top). The middle is standing still: the station and echoes from buildings and hills are removed there. Something moving draws a trace beside it: right of the middle it is coming closer, left it is moving away, and the further out the faster, up to {kmh:.0} km/h at the edges. Cyan marks are the strongest movers."));
            } else {
                explain(ui, &format!("Speed across (right: coming closer, left: moving away, edges ±{kmh:.0} km/h), distance upwards (0 … {:.0} km of extra path). The middle column is everything standing still. Cyan: echoes found; green: aircraft from ADS-B where their echo should be.", cpi.map.delays as f64 * cpi.bin_m / 1e3));
            }
            let step = cpi.doppler.doppler_step;
            let count = |d: &sdr_radar::Detection| r.steady.0.get(d.doppler).copied().unwrap_or(0);
            let tracked = |d: &sdr_radar::Detection| r.steady.1.get(d.doppler).copied().unwrap_or(0);
            let is_steady = |d: &sdr_radar::Detection| count(d) >= 2 * STEADY;
            let lines = if r.doppler_only { cpi.doppler_peaks.iter().filter(|d| is_steady(d)).count() } else { 0 };
            let moving: Vec<String> = if r.doppler_only {
                cpi.doppler_peaks
                    .iter()
                    // Seen in three pictures out of about four near this speed (noise is not), and
                    // not a steady line.
                    .filter(|d| tracked(d) >= MOVER && !is_steady(d))
                    .map(|d| cpi.doppler.doppler_hz(cpi.doppler.peak_bin(0, d.doppler)))
                    .filter(|fd| fd.abs() > 1.5 * step)
                    .map(|fd| {
                        let kmh = (fd * lambda).abs() * 3.6;
                        format!("Something {} at {kmh:.0} km/h: probably {}", if fd > 0.0 { "coming closer" } else { "moving away" }, super::radar_guide::what_moves(kmh))
                    })
                    .collect()
            } else {
                let tracks = cpi.tracks.iter().map(|t| format!("Track {}: {:.1} km of extra path, {} at {:.0} km/h, seen {} times", t.id, t.range_m / 1e3, if t.rate_m_s < 0.0 { "coming closer" } else { "moving away" }, t.rate_m_s.abs() * 3.6, t.hits));
                let echoes = cpi.detections.iter().map(|d| {
                    let fd = cpi.map.doppler_hz(cpi.map.peak_bin(d.delay, d.doppler));
                    format!("Echo at {:.2} km of extra path, {} at {:.0} km/h, {:.0} dB above the noise", cpi.range_m(d) / 1e3, if fd > 0.0 { "coming closer" } else { "moving away" }, (fd * lambda).abs() * 3.6, d.snr_db)
                });
                tracks.chain(echoes).collect()
            };
            if moving.is_empty() {
                ui.label(RichText::new("Nothing moving right now.").color(theme::TEXT_DIM));
            }
            for m in moving.iter().take(8) {
                ui.label(RichText::new(m).color(theme::ACCENT));
            }
            if lines > 0 {
                ui.label(RichText::new(format!("{lines} steady line(s) left out: they have stayed at one speed for {:.0} s or more, so they are interference, a spur or the transmitter's own pattern, not something moving.", STEADY as f64 * cpi_s(cpi))).small().color(theme::TEXT_DIM));
            }
            for t in truth {
                let name = t.callsign.as_deref().unwrap_or(&t.icao);
                ui.label(RichText::new(format!("✈ {name}: {:.1} km of extra path, {}", t.range_m / 1e3, if t.matched { "its echo is seen" } else { "no echo seen yet" })).color(theme::TEXT_DIM));
            }
            explain(ui, "Speeds are how fast the echo's path (station ➡ thing ➡ you) changes: about twice the thing's own speed when it heads straight at you with the station behind you, less when it moves sideways.");
        } else if r.last.is_none() && !running && !searching {
            ui.add_space(8.0);
            ui.label(RichText::new("Nothing to show yet: press Start radar above. The picture of what moves appears here.").color(theme::TEXT_DIM));
        }
        });
    }

    /// The radar's settings, and two receivers or a recording instead of one radio.
    fn radar_settings(&mut self, ui: &mut egui::Ui, running: bool, searching: bool) {
        let explain = |ui: &mut egui::Ui, text: &str| {
            super::catalogue::summary_label(ui, text);
            ui.add_space(6.0);
        };
        let before = (self.radar.params.clone(), self.radar.doppler_only);
        if theme::fold(ui, "Picture", "How each picture is made and what it marks") {
        let f = self.radar.freq;
        let p = &mut self.radar.params;
        let speed_step = C / f / p.cpi_s * 3.6;
        ui.horizontal(|ui| {
            ui.label("Listening time per picture");
            ui.add(egui::DragValue::new(&mut p.cpi_s).range(0.1..=2.0).speed(0.01).fixed_decimals(2).suffix(" s"));
        });
        explain(ui, &format!("Each picture is made from this much signal. Longer finds weaker echoes and measures speed more finely (now in steps of {speed_step:.1} km/h), but fast movers smear and the picture updates less often. 0.5 s suits cars and aircraft, 0.1–0.2 s landing aircraft, 1–2 s ships."));
        let bin_m = C / SINGLE_RATE;
        ui.horizontal(|ui| {
            ui.label("Station removal");
            ui.add(egui::DragValue::new(&mut p.taps).range(1..=256).suffix(" taps"));
        });
        explain(ui, &format!("The station itself is millions of times stronger than any echo, and so are echoes from hills and buildings. This removes them, out to {:.0} km of extra path with one radio (each tap is {:.1} km). More taps clean up more of the standing-still clutter but take more computing; too few leave a bright smear in the middle.", p.taps as f64 * bin_m / 1e3, bin_m / 1e3));
        let mut dop = p.max_doppler_hz.unwrap_or(0.0);
        ui.horizontal(|ui| {
            ui.label("Fastest speed shown");
            ui.add(egui::DragValue::new(&mut dop).range(0.0..=2000.0).speed(1.0).suffix(" Hz"));
            ui.label(RichText::new(if dop > 0.0 { format!("= {:.0} km/h", dop * C / f * 3.6) } else { "automatic".into() }).color(theme::TEXT_DIM));
        });
        p.max_doppler_hz = (dop > 0.0).then_some(dop);
        explain(ui, &format!("How far left and right the picture reaches, as a Doppler shift. 0 = automatic: enough for a jet heading straight at you ({:.0} Hz on this frequency). Lower it to spread out slow things: {:.0} Hz is 100 km/h of path change here. With GSM it is set to {GSM_MAX_DOPPLER_HZ:.0} Hz, below the time-slot line.", 2.0 * 350.0 / (C / f), 27.8 / (C / f)));
        ui.horizontal(|ui| {
            ui.label("How sure before marking");
            ui.add(egui::DragValue::new(&mut p.threshold_db).range(6.0..=30.0).speed(0.1).suffix(" dB"));
        });
        explain(ui, "How much stronger than the background noise a spot must be to be marked and listed as a mover. Lower finds weaker echoes but also marks noise; raise it when the list fills with things that come and go at random.");
        ui.checkbox(&mut self.radar.doppler_only, "Speed only (no distance)");
        explain(ui, "On: speed against time, the view for one radio and for close movers such as cars and people. Off: distance and speed together, which needs two receivers (below), because with one antenna the station drowns the distance information.");
        }
        let after = (self.radar.params.clone(), self.radar.doppler_only);
        if after != before {
            if let Some(run) = &self.radar.run
                && let Ok(mut p) = run.params.lock()
            {
                *p = after.0;
            }
            self.radar_picture();
        }

        let mut start = None;
        if theme::fold(ui, "Two receivers, or a recording", "Distance and tracks too, with two receivers on one clock") {
            explain(ui, "With two receivers that share one clock, each with its own antenna (one pointed at the transmitter, one at the area to watch), the radar also measures distance and follows tracks. That is a KrakenSDR, or two RTL-SDRs fed from one clock. These also work with DAB and DVB-T transmitters.");
            let r = &mut self.radar;
            ui.horizontal(|ui| {
                ui.label("Receivers");
                ui.add(egui::TextEdit::singleline(&mut r.ids).desired_width(120.0));
                ui.label("Transmitter");
                ui.add(egui::DragValue::new(&mut r.mhz).range(26.3..=1766.0).speed(0.1).fixed_decimals(3).suffix(" MHz"));
                if ui.add_enabled(!running && !searching, egui::Button::new("▶  Start with two receivers")).clicked() {
                    let (ids, noise) = sdr_dev_coherent::Config::parse_ids(&r.ids);
                    r.freq = r.mhz * 1e6;
                    start = Some(Source::Live(sdr_dev_coherent::Config { ids, rate: 2.4e6, freqs: vec![r.mhz * 1e6], gains: vec![None], sync_hz: None, noise }));
                }
            });
            explain(ui, "Receivers: kraken (a KrakenSDR's five tuners), or the radios' numbers from Sources, comma-separated, the one at the transmitter first. Transmitter: the station's frequency.");
            ui.horizontal(|ui| {
                ui.label("Recording");
                ui.add(egui::TextEdit::singleline(&mut r.path).hint_text("a rustsdr record --coherent file").desired_width(320.0));
                if ui.add_enabled(!running && !searching && !r.path.trim().is_empty(), egui::Button::new("▶  Play")).clicked() {
                    start = Some(Source::File(r.path.trim().into()));
                }
            });
            explain(ui, "Plays a two-receiver recording in real time, as it was received.");
            ui.horizontal(|ui| {
                ui.label("Transmitter position");
                ui.add(egui::TextEdit::singleline(&mut r.tx).hint_text("lat,lon").desired_width(160.0));
            });
            let why = match (self.prefs.location, self.rig.aircraft.len()) {
                (None, _) => "Your location is not set (Map tab), so aircraft cannot be placed.".to_string(),
                (_, 0) => "No ADS-B aircraft decoded in this tab yet.".to_string(),
                (_, n) => format!("{n} ADS-B aircraft decoded."),
            };
            explain(ui, &format!("Where the station's mast is. With your own location, the aircraft this tab's ADS-B decoder hears are marked green where their echoes should appear, to check what the radar sees. {why}"));
        }
        if let Some(src) = start {
            self.radar_start(src);
            self.radar.tab = 0;
        }
    }
}

impl Radar {
    /// Stepping across the band, waiting to start, or running (`ui::radio_use`).
    pub(super) fn busy(&self) -> bool {
        self.run.is_some() || self.find.is_some() || self.start_at.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A peak at one speed for 5 s becomes a steady line; one that moves along stays a mover; a lone
    /// spike is neither.
    #[test]
    fn steady_lines_and_movers() {
        let at = |doppler| sdr_radar::Detection { delay: 0, doppler, snr_db: 20.0 };
        let mut c = Default::default();
        count_peaks(&mut c, 64, &[at(10)]);
        assert!(c.1[10] < MOVER, "one picture is not a mover yet");
        count_peaks(&mut c, 64, &[]);
        count_peaks(&mut c, 64, &[at(10)]);
        assert!(c.1[10] < MOVER, "two pictures out of three are not a mover yet");
        count_peaks(&mut c, 64, &[at(10)]);
        assert!(c.1[10] >= MOVER, "three out of four are");
        // A mover drifting 2 bins a picture, beside a line at one speed.
        for k in 0..STEADY {
            count_peaks(&mut c, 64, &[at(10), at(30 + 2 * k as usize)]);
        }
        assert!(c.0[10] >= 2 * STEADY, "a line at one speed is steady");
        let at_mover = 30 + 2 * (STEADY as usize - 1);
        assert!(c.1[at_mover] >= MOVER && c.0[at_mover] < 2 * STEADY, "a peak that changes speed stays a mover: {:?}", (c.0[at_mover], c.1[at_mover]));
        // A lone spike now and then elsewhere is not.
        count_peaks(&mut c, 64, &[at(10), at(5)]);
        assert!(c.1[5] < MOVER);
    }

    #[test]
    fn narrow_keeps_a_lone_bright_column() {
        let mut img = sdr_radar::render::Image { width: 2275, height: 2, rgb: vec![10; 2275 * 2 * 3] };
        img.rgb[1500 * 3..1500 * 3 + 3].copy_from_slice(&[255, 255, 255]);
        let (w, rgb) = narrow(&img, 2048);
        assert_eq!((w, rgb.len()), (1138, 1138 * 2 * 3));
        assert_eq!(&rgb[750 * 3..750 * 3 + 3], &[255, 255, 255]);
    }

    #[test]
    fn strongest_picks_the_station_not_the_centre_spike() {
        // 2 MHz around 947.5 MHz: a carrier on 947.0 MHz, a spike at the centre, noise elsewhere.
        let (n, rate, centre) = (4096, 2e6, 947.5e6);
        let mut db = vec![-80.0f32; n];
        let k = |hz: f64| (((hz - centre) / rate + 0.5) * n as f64) as usize;
        db[k(946.95e6)..k(947.05e6)].fill(-40.0);
        db[n / 2] = -20.0;
        let (snr, hz) = strongest(&db, centre, rate, Illum::Gsm).unwrap();
        assert_eq!(hz, 947.0e6);
        assert!(snr > 30.0, "{snr}");
    }
}
