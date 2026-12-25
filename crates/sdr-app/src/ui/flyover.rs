//! Aircraft Doppler, a page of the Workbench: where a recording was made, or where the
//! microphone is, from the Doppler curves of propeller aircraft and helicopters it caught, matched
//! against aircraft tracks (`sdr-flyover`). Tracks come from what this app heard (ADS-B and AIS,
//! kept for the last hours in memory), track files, or a day of adsb.lol history downloaded on
//! request. The fix goes to the Position tab as the method "Acoustic Doppler" and stays local like
//! the others. Desktop only: the work runs on threads.

use super::theme;
use crate::app::App;
use crate::platform::{Got, Pending, open_file};
use eframe::egui::{self, Color32, RichText, Stroke};
use sdr_flyover::audio::{SpecParams, Spectrogram};
use sdr_flyover::detect::{DetectOpts, detect_events};
use sdr_flyover::fit::{Band, EventFit, Harmonics};
use sdr_flyover::search::{self, DayIndex, RefineOpts, SearchOpts};
use sdr_flyover::tracks::{Track, TrackPoint, Types};
use sdr_flyover::verdict::{Outcome, verdict};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

/// How long heard aircraft and ships are kept.
const KEEP_S: f64 = 6.0 * 3600.0;
/// The longest microphone recording kept (at 4 kHz: about 230 MB).
const MIC_MAX_S: f64 = 4.0 * 3600.0;

#[derive(Clone, Copy, PartialEq, Default)]
enum Source {
    #[default]
    Heard,
    Files,
    AdsbLol,
}

enum Done {
    Analysed(Spectrogram, Vec<(EventFit, Harmonics)>),
    Tracks(Vec<Track>, String),
    Found(Found),
    Failed(String),
}

#[derive(Clone)]
struct Found {
    outcome: Outcome,
    text: String,
    lat: f64,
    lon: f64,
    spread_m: f64,
}

struct Mic {
    stop: Arc<AtomicBool>,
    buf: Arc<Mutex<Vec<f32>>>,
    err: Arc<Mutex<Option<String>>>,
}

#[derive(Default)]
pub(crate) struct Flyover {
    /// Aircraft and ships this app heard: id → (type, points), the last [`KEEP_S`].
    heard: BTreeMap<String, (Option<&'static str>, Vec<TrackPoint>)>,
    pushes: usize,
    job: Option<(&'static str, Receiver<Done>)>,
    audio: Option<Pending<(String, Vec<u8>)>>,
    files_pending: Option<Pending<(String, Vec<u8>)>>,
    mic: Option<Mic>,
    name: String,
    sp: Option<Arc<Spectrogram>>,
    tex: Option<egui::TextureHandle>,
    /// Detected flyovers, their harmonics and whether they are used.
    events: Vec<(EventFit, Harmonics, bool)>,
    heli: bool,
    source: Source,
    files: (Vec<Track>, String),
    day: (Vec<Track>, String),
    date: String,
    bbox: String,
    found: Option<Found>,
    status: Option<String>,
}

impl Flyover {
    /// A decoder event: aircraft and ship positions are kept with the time they came.
    pub(crate) fn hear(&mut self, kind: &str, p: &serde_json::Value, now: f64) {
        let Some((id, typ, pt)) = sdr_flyover::tracks::position_of(kind, p, now) else {
            return;
        };
        let e = self.heard.entry(id).or_insert((typ, Vec::new()));
        if e.1.last().is_none_or(|l| (l.1, l.2) != (pt.1, pt.2)) {
            e.1.push(pt);
        }
        self.pushes += 1;
        if self.pushes.is_multiple_of(2000) {
            self.heard.retain(|_, v| {
                v.1.retain(|q| now - q.0 <= KEEP_S);
                !v.1.is_empty()
            });
        }
    }

    fn heard_tracks(&self) -> Vec<Track> {
        self.heard.iter().map(|(id, (typ, pts))| Track { icao: id.clone(), typ: typ.map(str::to_string), points: pts.clone() }).collect()
    }

    fn tracks(&self) -> Vec<Track> {
        match self.source {
            Source::Heard => {
                let types = Types::default();
                self.heard_tracks().into_iter().filter(|t| types.keep(t)).collect()
            }
            Source::Files => self.files.0.clone(),
            Source::AdsbLol => self.day.0.clone(),
        }
    }

    fn run(&mut self, ctx: &egui::Context, what: &'static str, f: impl FnOnce() -> Done + Send + 'static) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
        (self.job, self.status) = (Some((what, rx)), None);
    }

    fn analyse(&mut self, ctx: &egui::Context, x: Vec<f32>, rate: f64) {
        let heli = self.heli;
        (self.sp, self.tex, self.events, self.found) = (None, None, Vec::new(), None);
        self.run(ctx, "Analysing the recording…", move || {
            let sp = match sdr_flyover::audio::compute(&x, rate, &SpecParams::default()) {
                Ok(s) => s,
                Err(e) => return Done::Failed(e),
            };
            let c = sdr_flyover::doppler::default_c();
            let mut ev: Vec<(EventFit, Harmonics)> =
                detect_events(&sp, &Band::prop(60.0, 300.0, 1), c, &DetectOpts { top: 8, ..Default::default() }).into_iter().map(|e| (e, Harmonics::ONE)).collect();
            if heli {
                ev.extend(detect_events(&sp, &Band::helicopter(), c, &DetectOpts { top: 4, ..Default::default() }).into_iter().map(|e| (e, Harmonics::ROTOR)));
            }
            Done::Analysed(sp, ev)
        });
    }

    fn search(&mut self, ctx: &egui::Context) {
        let Some(sp) = self.sp.clone() else { return };
        let mut used: Vec<(EventFit, Harmonics)> = self.events.iter().filter(|e| e.2).map(|e| (e.0.clone(), e.1)).collect();
        used.sort_by(|a, b| a.0.t_cpa.total_cmp(&b.0.t_cpa));
        let tracks = self.tracks();
        self.found = None;
        self.run(ctx, "Searching the tracks…", move || {
            let c = sdr_flyover::doppler::default_c();
            let idx = DayIndex::build(&tracks, 10.0);
            let (e1, e2, extra) = (&used[0], &used[1], &used[2..]);
            let o = SearchOpts { harmonics: [e1.1, e2.1], ..Default::default() };
            let mut rows = match search::run_search(&sp, &e1.0, Some(&e2.0), &idx, &o) {
                Ok(r) => r,
                Err(e) => return Done::Failed(e),
            };
            if !extra.is_empty() && !rows.is_empty() {
                rows = search::rescore_with_extra(&sp, &e1.0, extra, &idx, &rows, 200, c, o.max_range_m);
            }
            let v = verdict(&rows);
            let Some(best) = rows.first() else {
                return Done::Found(Found { outcome: Outcome::NoMatch, text: v.to_string(), lat: f64::NAN, lon: f64::NAN, spread_m: f64::NAN });
            };
            let ro = RefineOpts { harmonics: [e1.1, e2.1], ..Default::default() };
            let (lat, lon, spread_m) = match search::refine(&sp, &e1.0, &e2.0, &idx, best, extra, &ro) {
                Ok(f) => (f.rows[0].lat, f.rows[0].lon, f.spread_m),
                Err(_) => (best.lat, best.lon, 200.0),
            };
            Done::Found(Found { outcome: v.outcome, text: v.to_string(), lat, lon, spread_m })
        });
    }

    fn texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        let sp = self.sp.as_ref()?;
        if self.tex.is_none() {
            let w = sp.nt.min(1600);
            let mut img = egui::ColorImage::filled([w, sp.nf], Color32::BLACK);
            for x in 0..w {
                let (a, b) = (x * sp.nt / w, ((x + 1) * sp.nt / w).max(x * sp.nt / w + 1));
                for j in 0..sp.nf {
                    let v = (a..b).map(|i| sp.s[i * sp.nf + j]).fold(f32::NEG_INFINITY, f32::max);
                    let k = (v / 12.0).clamp(0.0, 1.0);
                    img[(x, sp.nf - 1 - j)] = Color32::from_rgb((20.0 + 235.0 * k) as u8, (20.0 + 200.0 * k * k) as u8, (60.0 * (1.0 - k)) as u8 + 20);
                }
            }
            self.tex = Some(ctx.load_texture("flyover_spectrogram", img, egui::TextureOptions::LINEAR));
        }
        self.tex.clone()
    }
}

/// Mono samples and their rate from a WAV or Ogg Vorbis file's bytes.
fn decode(name: &str, b: Vec<u8>) -> Result<(Vec<f32>, f64), String> {
    let mono = |ch: usize, v: Vec<f32>| -> Vec<f32> { v.chunks(ch.max(1)).map(|f| f.iter().sum::<f32>() / f.len() as f32).collect() };
    let err = |e: &dyn std::fmt::Display| format!("{name}: {e}");
    if name.to_ascii_lowercase().ends_with(".ogg") {
        let mut r = lewton::inside_ogg::OggStreamReader::new(std::io::Cursor::new(b)).map_err(|e| err(&e))?;
        let (rate, ch) = (r.ident_hdr.audio_sample_rate as f64, r.ident_hdr.audio_channels as usize);
        let mut v = Vec::new();
        while let Some(p) = r.read_dec_packet_itl().map_err(|e| err(&e))? {
            v.extend(p.into_iter().map(|s| s as f32 / 32768.0));
        }
        return Ok((mono(ch, v), rate));
    }
    let r = hound::WavReader::new(std::io::Cursor::new(b)).map_err(|e| err(&e))?;
    let spec = r.spec();
    let v: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.into_samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let full = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.into_samples::<i32>().map(|s| s.map(|s| s as f32 / full)).collect()
        }
    }
    .map_err(|e| err(&e))?;
    Ok((mono(spec.channels as usize, v), spec.sample_rate as f64))
}

/// The microphone, resampled to the spectrogram's rate on its own thread (the stream stays there).
fn start_mic() -> Mic {
    let (stop, buf, err) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(None)));
    let (s, b, e) = (stop.clone(), buf.clone(), err.clone());
    std::thread::spawn(move || match sdr_audio::capture(None) {
        Ok((_stream, mut cons, rate)) => {
            let mut rs = sdr_dsp::resample::Resampler::new(rate, sdr_flyover::audio::RATE);
            let mut chunk = Vec::new();
            while !s.load(Ordering::Relaxed) {
                chunk.clear();
                while let Ok(v) = cons.pop() {
                    chunk.push(v);
                }
                if let Ok(mut b) = b.lock()
                    && (b.len() as f64) < MIC_MAX_S * sdr_flyover::audio::RATE
                {
                    rs.process(&chunk, &mut b);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        Err(x) => *e.lock().unwrap_or_else(|p| p.into_inner()) = Some(x),
    });
    Mic { stop, buf, err }
}

fn clock(t: f64) -> String {
    format!("{}:{:02}", (t / 60.0) as u64, (t % 60.0) as u64)
}

impl App {
    /// Tests: an acoustic fix as if a search had found it.
    pub fn inject_acoustic_fix(&mut self, lat: f64, lon: f64, radius95_m: f64) {
        self.position.acoustic = Some((sdr_position::Fix::circle(lat, lon, radius95_m), 2));
        self.position.dirty = true;
    }

    fn flyover_poll(&mut self, ctx: &egui::Context) {
        let f = &mut self.workbench.flyover;
        let done = match f.job.as_ref().map(|j| j.1.try_recv()) {
            Some(Ok(d)) => Some(d),
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => Some(Done::Failed("the work stopped".into())),
            _ => None,
        };
        if let Some(d) = done {
            f.job = None;
            match d {
                Done::Analysed(sp, ev) => {
                    f.status = Some(format!("{}: {:.0} min, {} flyovers found", f.name, sp.t_last() / 60.0, ev.len()));
                    let mut ev: Vec<(EventFit, Harmonics, bool)> = ev.into_iter().map(|(e, h)| (e, h, false)).collect();
                    ev.iter_mut().take(2).for_each(|e| e.2 = true); // the two best
                    ev.sort_by(|a, b| a.0.t_cpa.total_cmp(&b.0.t_cpa));
                    (f.sp, f.events) = (Some(Arc::new(sp)), ev);
                }
                Done::Tracks(t, label) => {
                    let n = t.len();
                    match f.source {
                        Source::AdsbLol => f.day = (t, label),
                        _ => f.files = (t, label),
                    }
                    f.status = Some(format!("{n} tracks"));
                }
                Done::Found(x) => {
                    if x.outcome == Outcome::Located {
                        self.position.acoustic = Some((sdr_position::Fix::circle(x.lat, x.lon, x.spread_m), 2));
                        self.position.dirty = true;
                    }
                    self.workbench.flyover.found = Some(x);
                }
                Done::Failed(e) => f.status = Some(e),
            }
        }
        let f = &mut self.workbench.flyover;
        if let Some(Got::Done((name, bytes))) = f.audio.as_ref().map(Pending::check) {
            f.audio = None;
            match decode(&name, bytes) {
                Ok((x, rate)) => {
                    f.name = name;
                    f.analyse(ctx, x, rate);
                }
                Err(e) => f.status = Some(e),
            }
        }
        if let Some(Got::Done((name, bytes))) = f.files_pending.as_ref().map(Pending::check) {
            f.files_pending = None;
            match sdr_flyover::tracks::file::parse_bytes(&bytes) {
                Ok(t) => f.files = (t, name),
                Err(e) => f.status = Some(format!("{name}: {e}")),
            }
        }
    }

    pub(crate) fn flyover_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.flyover_poll(&ctx);
        let dim = |t: &str| RichText::new(t.to_string()).small().color(theme::TEXT_DIM);
        super::sweep::page_intro(
            ui,
            "Find where a recording was made from the tones of aircraft flying over.",
            "Where a recording was made, or where the microphone is: propeller aircraft and helicopters passing leave faint tones that sweep down as they pass, and the shape of each sweep depends on where the listener was. Outdoors works best; two flyovers are needed, at least one low and to the side. Matched against aircraft tracks; the result stays here unless you share your position.",
        );
        ui.label(RichText::new(sdr_flyover::NOTICE).small().color(theme::WARN));
        let busy = self.workbench.flyover.job.is_some();
        ui.horizontal_wrapped(|ui| {
            let f = &mut self.workbench.flyover;
            if ui.add_enabled(!busy && f.mic.is_none(), egui::Button::new("Open recording…").fill(theme::ACCENT.linear_multiply(0.5))).on_hover_text("A WAV or Ogg Vorbis file").clicked() {
                f.audio = Some(open_file(&ctx, "Recording", &["wav", "ogg"]));
            }
            match &f.mic {
                None => {
                    if ui
                        .add_enabled(!busy, egui::Button::new("Record from the microphone"))
                        .on_hover_text("Live: record here, then analyse against the aircraft this app heard (start ADS-B on a radio)")
                        .clicked()
                    {
                        f.mic = Some(start_mic());
                    }
                }
                Some(m) => {
                    let secs = m.buf.lock().map_or(0, |b| b.len()) as f64 / sdr_flyover::audio::RATE;
                    let err = m.err.lock().ok().and_then(|e| e.clone());
                    ui.label(err.unwrap_or_else(|| format!("Recording {}", clock(secs))));
                    if ui.button("Stop and analyse").clicked() {
                        m.stop.store(true, Ordering::Relaxed);
                        let x = std::mem::take(&mut *m.buf.lock().unwrap_or_else(|p| p.into_inner()));
                        f.mic = None;
                        f.name = "Microphone".into();
                        f.analyse(&ctx, x, sdr_flyover::audio::RATE);
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(500));
                }
            }
            ui.checkbox(&mut f.heli, "Helicopters too").on_hover_text("Also look for rotor blade-pass tones (10–30 Hz, heard through their harmonics)");
        });
        if let Some((what, _)) = &self.workbench.flyover.job {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(dim(what));
            });
        }
        self.flyover_spectrogram_ui(ui);
        self.flyover_tracks_ui(ui);
        let f = &mut self.workbench.flyover;
        let used = f.events.iter().filter(|e| e.2).count();
        let have = match f.source {
            Source::Heard => f.heard.len(),
            Source::Files => f.files.0.len(),
            Source::AdsbLol => f.day.0.len(),
        };
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy && used >= 2 && have > 0, egui::Button::new("Search"))
                .on_hover_text(
                    "Pairs of flights that fit the two first ticked flyovers, scored at every place they could have been heard; further ticked flyovers rescore the best pairs",
                )
                .clicked()
            {
                f.search(&ctx);
            }
            if used < 2 {
                ui.label(dim("Tick two flyovers or more."));
            } else if have == 0 {
                ui.label(dim("No tracks from the chosen source yet."));
            }
        });
        if let Some(s) = &f.status {
            ui.label(dim(s));
        }
        let Some(x) = f.found.clone() else { return };
        ui.label(RichText::new(&x.text).strong());
        if x.lat.is_finite() {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Best place {}, within {:.0} m", crate::ui::location::format(x.lat, x.lon), x.spread_m));
                if x.outcome != Outcome::Located && ui.button("Use as a fix anyway").on_hover_text("The verdict is not 'located': the match may be a wrong pair").clicked() {
                    self.position.acoustic = Some((sdr_position::Fix::circle(x.lat, x.lon, x.spread_m), 2));
                    self.position.dirty = true;
                }
                if self.position.acoustic.is_some() {
                    if ui.button("🎯 Open in Position").on_hover_text("The acoustic fix with the others, combined, and on the Map").clicked() {
                        self.go_to("position");
                    }
                    if ui.button("Remove the acoustic fix").clicked() {
                        self.position.acoustic = None;
                        self.position.dirty = true;
                    }
                }
            });
        }
    }

    fn flyover_spectrogram_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let f = &mut self.workbench.flyover;
        let (Some(tex), Some(sp)) = (f.texture(&ctx), f.sp.clone()) else {
            return;
        };
        let size = egui::vec2(ui.available_width().min(1200.0), 260.0);
        let r = ui.add(egui::Image::new((tex.id(), size)));
        let rect = r.rect;
        let (t0, t1, f0, f1) = (sp.t0, sp.t_last(), sp.f0, sp.f_last());
        let pt = |t: f64, fr: f64| egui::pos2(rect.left() + ((t - t0) / (t1 - t0)) as f32 * rect.width(), rect.bottom() - ((fr - f0) / (f1 - f0)) as f32 * rect.height());
        let painter = ui.painter_at(rect);
        let c = sdr_flyover::doppler::default_c();
        for (e, h, used) in &f.events {
            let tt = sdr_flyover::doppler::shape(e.v, e.d, c, 150.0, 200).0.into_iter().map(|x| x + e.t_cpa_emit).collect::<Vec<_>>();
            let curve = sdr_flyover::doppler::ideal_curve(&tt, e.f0, e.v, e.d, e.t_cpa_emit, c);
            let colour = if *used { Color32::from_rgb(80, 220, 255) } else { Color32::from_gray(150) };
            for k in h.iter() {
                let line: Vec<egui::Pos2> = tt.iter().zip(&curve).filter(|(_, f)| f.is_finite() && k * **f >= f0 && k * **f <= f1).map(|(&t, &f)| pt(t, k * f)).collect();
                if line.len() > 1 {
                    painter.add(egui::Shape::line(line, Stroke::new(1.2, colour)));
                }
            }
        }
        ui.label(RichText::new(format!("{}  ·  {:.0}–{:.0} Hz, whitened  ·  curves: fitted flyovers (blue: used)", clock(t1), f0, f1)).small().color(theme::TEXT_DIM));
        egui::Grid::new("flyover_events").num_columns(6).spacing([14.0, 3.0]).striped(true).show(ui, |ui| {
            for h in ["Use", "Heard at", "Tone f0", "Speed", "Closest", "Kind"] {
                ui.label(RichText::new(h).small().strong());
            }
            ui.end_row();
            for (e, h, used) in &mut f.events {
                ui.checkbox(used, "");
                ui.label(clock(e.t_cpa));
                ui.label(format!("{:.1} Hz", e.f0));
                ui.label(format!("{:.0} km/h", e.v * 3.6));
                ui.label(format!("{:.1} km", e.d / 1000.0));
                ui.label(if h.first > 1 { "rotor" } else { "propeller" });
                ui.end_row();
            }
        });
    }

    fn flyover_tracks_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let busy = self.workbench.flyover.job.is_some();
        let location = self.prefs.location;
        let f = &mut self.workbench.flyover;
        ui.label(RichText::new("Aircraft tracks").strong());
        let ships = f.heard.values().filter(|v| v.0 == Some("ship")).count();
        ui.radio_value(&mut f.source, Source::Heard, format!("Heard by this app in the last 6 hours: {} aircraft, {ships} ships", f.heard.len() - ships))
            .on_hover_text("ADS-B and AIS positions with their times, from any tab. Ships are slow, so their curves barely sweep: expect weak results.");
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut f.source, Source::Files, "Track files");
            if ui
                .button("Open…")
                .on_hover_text("readsb or tar1090 trace JSON, a decode log (Recordings/Decoded/adsb-….jsonl, ais-….jsonl), or a day from `rustsdr flyover fetch`")
                .clicked()
            {
                f.source = Source::Files;
                f.files_pending = Some(open_file(&ctx, "Tracks", &["json", "jsonl", "gz"]));
            }
            if !f.files.1.is_empty() {
                ui.label(RichText::new(format!("{}: {} tracks", f.files.1, f.files.0.len())).small());
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut f.source, Source::AdsbLol, "adsb.lol history");
            if f.bbox.is_empty()
                && let Some((la, lo)) = location
            {
                f.bbox = format!("{:.1}, {:.1}, {:.1}, {:.1}", la - 0.7, la + 0.7, lo - 1.0, lo + 1.0);
            }
            let r = ui.add(egui::TextEdit::singleline(&mut f.date).hint_text("UTC day, YYYY-MM-DD").desired_width(130.0));
            theme::named(r, "Day");
            let r = ui.add(egui::TextEdit::singleline(&mut f.bbox).hint_text("lat min, lat max, lon min, lon max").desired_width(230.0));
            theme::named(r, "Box");
            let bbox: Vec<f64> = f.bbox.split(',').filter_map(|s| s.trim().parse().ok()).collect();
            let ok = bbox.len() == 4 && f.date.trim().len() == 10;
            if ui
                .add_enabled(ok && !busy, egui::Button::new("Download the day"))
                .on_hover_text("Streams that UTC day's archive from adsb.lol on GitHub (about 4 GB read, only the flights in the box kept, jets dropped by speed and height)")
                .clicked()
            {
                let (date, bb) = (f.date.trim().to_string(), [bbox[0], bbox[1], bbox[2], bbox[3]]);
                f.source = Source::AdsbLol;
                f.run(&ctx, "Downloading the day from adsb.lol (several minutes)…", move || {
                    match sdr_flyover::fetch::fetch_day(&date, bb, sdr_flyover::fetch::DEFAULT_POD, |_, _| {}, || false) {
                        Ok(mut t) => {
                            let types = Types::default();
                            t.retain(|x| types.keep(x));
                            Done::Tracks(t, format!("adsb.lol {date}"))
                        }
                        Err(e) => Done::Failed(e),
                    }
                });
            }
            if !f.day.1.is_empty() {
                ui.label(RichText::new(format!("{}: {} tracks", f.day.1, f.day.0.len())).small());
            }
        });
    }
}
