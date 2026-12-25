//! `rustsdr flyover`: where a recording was made, from the Doppler curves of propeller aircraft and
//! helicopters it caught, matched against aircraft tracks (`sdr-flyover`).

use sdr_flyover::audio::{self, SpecParams, Spectrogram};
use sdr_flyover::detect::{DetectOpts, detect_events};
use sdr_flyover::fit::{Band, EventFit, FitOpts, Harmonics, Objective, fit_event, read_events, write_event, write_events};
use sdr_flyover::search::{self, DayIndex, RefineOpts, SearchOpts};
use sdr_flyover::tracks::{self, Types};
use sdr_flyover::verdict::verdict;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(clap::Args)]
pub struct FlyoverArgs {
    #[command(subcommand)]
    cmd: Sub,
    /// Air temperature for the speed of sound, °C.
    #[arg(long, default_value_t = 15.0, global = true)]
    temp: f64,
}

#[derive(clap::Subcommand)]
enum Sub {
    /// Audio file (WAV or Ogg Vorbis) to a whitened 40–450 Hz spectrogram file.
    Spectrogram {
        audio: PathBuf,
        out: PathBuf,
        /// Seconds between frames.
        #[arg(long, default_value_t = 0.25)]
        hop: f64,
        #[arg(long, default_value_t = 40.0)]
        fmin: f64,
        #[arg(long, default_value_t = 450.0)]
        fmax: f64,
    },
    /// Scan a whole spectrogram for flyovers and rank them.
    Detect {
        spec: PathBuf,
        #[command(flatten)]
        band: BandArgs,
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Scan window, s.
        #[arg(long, default_value_t = 240.0)]
        window: f64,
        /// Write the ranked events as a JSON list.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Drop events whose surroundings are mostly broadband burst (a train or truck sweeps like an aircraft), e.g. 0.15.
        #[arg(long)]
        max_burst: Option<f64>,
    },
    /// Fit the ideal Doppler curve inside a time and frequency window you chose.
    Fit {
        spec: PathBuf,
        #[arg(long, num_args = 2, value_names = ["T0", "T1"], required = true)]
        window: Vec<f64>,
        #[command(flatten)]
        band: BandArgs,
        /// brightness: mean brightness under the curve; contrast: the sweep-weighted ridge contrast detect uses.
        #[arg(long, default_value = "brightness", value_parser = ["brightness", "contrast"])]
        objective: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// One UTC day of adsb.lol history in a box, streamed (about 4 GB read, only the box kept), jets dropped.
    Fetch {
        /// YYYY-MM-DD (UTC day).
        date: String,
        /// Track file to write (gzipped JSON lines).
        out: PathBuf,
        #[arg(long, num_args = 4, value_names = ["LATMIN", "LATMAX", "LONMIN", "LONMAX"], required = true, allow_negative_numbers = true)]
        bbox: Vec<f64>,
        /// Read an extracted day archive or readsb trace folder instead of downloading.
        #[arg(long)]
        archive: Option<PathBuf>,
        /// Your aircraft type list (CSV with a Designator column, or `C172,Piston` lines); without it jets are told by speed and height.
        #[arg(long)]
        types: Option<PathBuf>,
        #[arg(long)]
        keep_jets: bool,
        #[arg(long, default_value = sdr_flyover::fetch::DEFAULT_POD)]
        pod: String,
    },
    /// Rank candidate locations: flight-pair join, lens lattices, locked scoring, and a verdict.
    Search {
        spec: PathBuf,
        /// Two events, or one with --utc.
        #[arg(long, num_args = 1..=2, required = true)]
        events: Vec<PathBuf>,
        #[command(flatten)]
        day: DayArgs,
        /// Results table (CSV).
        #[arg(long)]
        out: PathBuf,
        /// One event only: its heard CPA time, unix seconds or ISO-8601 UTC.
        #[arg(long)]
        utc: Option<String>,
        /// Only flights in this box.
        #[arg(long, num_args = 4, value_names = ["LATMIN", "LATMAX", "LONMIN", "LONMAX"], allow_negative_numbers = true)]
        bbox: Option<Vec<f64>>,
        /// Score this one known point instead of searching.
        #[arg(long, num_args = 2, value_names = ["LAT", "LON"], allow_negative_numbers = true)]
        point: Option<Vec<f64>>,
        /// Harmonics per event: a count (2) or a range (4-11 for a helicopter rotor).
        #[arg(long, num_args = 1..=2, default_values = ["1", "1"])]
        harmonics: Vec<Harmonics>,
        /// Heard-gap tolerance, s (default 6; 30 with --utc).
        #[arg(long)]
        tol: Option<f64>,
        /// Speed gate, as a fraction of each event's fitted speed.
        #[arg(long, default_value_t = 0.35)]
        v_tol: f64,
        /// Distance gate, as multiples of each event's fitted CPA distance.
        #[arg(long, num_args = 2, value_names = ["LO", "HI"], default_values = ["0.4", "2.5"])]
        d_tol: Vec<f64>,
        #[arg(long, default_value_t = 12000.0)]
        max_range: f64,
        #[arg(long, default_value_t = 200.0)]
        spacing: f64,
        #[arg(long, default_value_t = 1000.0)]
        coarse: f64,
        #[arg(long)]
        no_silence: bool,
        /// Microphone height above sea level, m (no terrain model).
        #[arg(long, default_value_t = 0.0)]
        elevation: f64,
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Further events: the best pairs are rescored with them on the same clock.
        #[arg(long, num_args = 0..)]
        extra: Vec<PathBuf>,
        #[arg(long, num_args = 0..)]
        extra_harmonics: Vec<Harmonics>,
        /// How many of the best pairs to rescore with --extra.
        #[arg(long, default_value_t = 200)]
        top_pairs: usize,
        /// Where the rescored pairs go (default: OUT with _extra before .csv).
        #[arg(long)]
        out_extra: Option<PathBuf>,
    },
    /// A fine grid around one search result, optionally with more events; prints the error circle.
    Refine {
        spec: PathBuf,
        /// The CSV `search` wrote.
        results: PathBuf,
        #[arg(long, num_args = 2, required = true, value_names = ["EV1", "EV2"])]
        events: Vec<PathBuf>,
        #[command(flatten)]
        day: DayArgs,
        #[arg(long)]
        out: PathBuf,
        /// Which flight pair, by rank in the results (1 = best).
        #[arg(long, default_value_t = 1)]
        rank: usize,
        #[arg(long, default_value_t = 50.0)]
        spacing: f64,
        /// Half-width of the grid, m.
        #[arg(long, default_value_t = 600.0)]
        half: f64,
        #[arg(long, num_args = 2, default_values = ["1", "1"])]
        harmonics: Vec<Harmonics>,
        #[arg(long, num_args = 0..)]
        extra: Vec<PathBuf>,
        #[arg(long, num_args = 0..)]
        extra_harmonics: Vec<Harmonics>,
        #[arg(long, default_value_t = 0.0)]
        elevation: f64,
    },
}

#[derive(clap::Args)]
struct BandArgs {
    /// Range of the fundamental, Hz.
    #[arg(long, num_args = 2, value_names = ["FLO", "FHI"], required_unless_present = "heli")]
    band: Option<Vec<f64>>,
    /// A helicopter: 10–30 Hz rotor blade pass, scored on harmonics 4-11 (unless given).
    #[arg(long)]
    heli: bool,
    /// A count (2: the fundamental and the second harmonic) or a range (4-11).
    #[arg(long)]
    harmonics: Option<Harmonics>,
}

impl BandArgs {
    fn band(&self) -> Band {
        let mut b = match &self.band {
            Some(v) => Band::prop(v[0], v[1], 1),
            None => Band::helicopter(),
        };
        if let (Some(v), true) = (&self.band, self.heli) {
            b = Band { f_lo: v[0], f_hi: v[1], ..Band::helicopter() };
        }
        if let Some(h) = self.harmonics {
            b.harmonics = h;
        }
        b
    }
}

#[derive(clap::Args)]
struct DayArgs {
    /// Track files: from `fetch`, readsb/tar1090 traces (a file or folder), or decoder logs with aircraft or AIS positions
    /// (`rustsdr listen --decode adsb` output, the app's Recordings/Decoded/adsb-*.jsonl). Give the same ones to refine.
    #[arg(long, num_args = 1.., required = true)]
    day: Vec<PathBuf>,
}

impl DayArgs {
    fn index(&self) -> Result<DayIndex, String> {
        let mut all = Vec::new();
        for p in &self.day {
            all.extend(tracks::file::load(p)?);
        }
        let idx = DayIndex::build(&all, 10.0);
        eprintln!("{} tracks, {} airborne stretches", all.len(), idx.len());
        Ok(idx)
    }
}

fn read(p: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn write(p: &Path, b: impl AsRef<[u8]>) -> Result<(), String> {
    std::fs::write(p, b).map_err(|e| format!("{}: {e}", p.display()))
}

fn load_spec(p: &Path) -> Result<Spectrogram, String> {
    Spectrogram::from_bytes(&read(p)?).map_err(|e| format!("{}: {e} (make one with `rustsdr flyover spectrogram`)", p.display()))
}

fn load_event(p: &Path) -> Result<EventFit, String> {
    let text = String::from_utf8_lossy(&read(p)?).into_owned();
    read_events(&text).map_err(|e| format!("{}: {e}", p.display()))?.into_iter().next().ok_or_else(|| format!("{}: no event", p.display()))
}

/// A clip (WAV or Ogg Vorbis) as mono samples and its rate.
fn load_audio(path: &Path) -> Result<(Vec<f32>, f64), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let mono = |ch: usize, v: Vec<f32>| -> Vec<f32> { v.chunks(ch.max(1)).map(|f| f.iter().sum::<f32>() / f.len() as f32).collect() };
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ogg")) {
        let f = std::fs::File::open(path).map_err(|e| err(&e))?;
        let mut r = lewton::inside_ogg::OggStreamReader::new(f).map_err(|e| err(&e))?;
        let (rate, ch) = (r.ident_hdr.audio_sample_rate as f64, r.ident_hdr.audio_channels as usize);
        let mut v = Vec::new();
        while let Some(p) = r.read_dec_packet_itl().map_err(|e| err(&e))? {
            v.extend(p.into_iter().map(|s| s as f32 / 32768.0));
        }
        return Ok((mono(ch, v), rate));
    }
    let r = hound::WavReader::open(path).map_err(|e| err(&e))?;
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

/// Pairs repeated per event: `harmonics` padded with 1 to `n`.
fn per_event(h: &[Harmonics], n: usize) -> Vec<Harmonics> {
    (0..n).map(|k| h.get(k).copied().unwrap_or(Harmonics::ONE)).collect()
}

fn print_pairs(rows: &[search::ResultRow], top: usize) {
    println!("{:>4} {:>10} {:>11} {:>7} {:>7} {:>8} {:>8} {:>8} {:>6}", "rank", "lat", "lon", "icao1", "icao2", "score", "s1", "s2", "shift");
    for (i, r) in search::best_per_pair(rows).into_iter().take(top).enumerate() {
        println!("{:>4} {:>10.5} {:>11.5} {:>7} {:>7} {:>8.2} {:>8.2} {:>8.2} {:>6.1}", i + 1, r.lat, r.lon, r.icao1, r.icao2, r.score, r.s1, r.s2, r.shift);
    }
}

pub fn run(a: &FlyoverArgs, stop: &AtomicBool) -> Result<(), String> {
    eprintln!("{}", sdr_flyover::NOTICE);
    let c = sdr_flyover::doppler::speed_of_sound(a.temp);
    match &a.cmd {
        Sub::Spectrogram { audio, out, hop, fmin, fmax } => {
            let (x, rate) = load_audio(audio)?;
            let sp = audio::compute(&x, rate, &SpecParams { hop_s: *hop, fmin: *fmin, fmax: *fmax, ..Default::default() })?;
            write(out, sp.to_bytes())?;
            println!("wrote {}: {} bins x {} frames ({:.0} s)", out.display(), sp.nf, sp.nt, sp.t_last());
        }
        Sub::Detect { spec, band, top, window, out, max_burst } => {
            let sp = load_spec(spec)?;
            let mut evs = detect_events(&sp, &band.band(), c, &DetectOpts { top: *top, window_s: *window, step_s: window / 2.0, ..Default::default() });
            if let Some(m) = max_burst {
                evs.retain(|e| e.burst <= *m);
            }
            println!("{:>4} {:>9} {:>7} {:>6} {:>7} {:>6} {:>5}", "rank", "t_cpa s", "f0 Hz", "v m/s", "d m", "score", "burst");
            for (i, e) in evs.iter().enumerate() {
                println!("{:>4} {:>9.1} {:>7.1} {:>6.0} {:>7.0} {:>6.2} {:>5.2}", i + 1, e.t_cpa, e.f0, e.v, e.d, e.score, e.burst);
            }
            if let Some(o) = out {
                write(o, write_events(&evs))?;
            }
        }
        Sub::Fit { spec, window, band, objective, out } => {
            let sp = load_spec(spec)?;
            let objective = if objective == "contrast" { Objective::Contrast } else { Objective::Brightness };
            let ev = fit_event(&sp, window[0], window[1], &band.band(), c, &FitOpts { objective, ..Default::default() });
            let js = write_event(&ev);
            println!("{js}");
            if let Some(o) = out {
                write(o, js)?;
            }
        }
        Sub::Fetch { date, out, bbox, archive, types, keep_jets, pod } => {
            let bbox = [bbox[0], bbox[1], bbox[2], bbox[3]];
            let started = std::time::Instant::now();
            let mut all = match archive {
                Some(dir) => tracks::file::load(dir)?.into_iter().filter(|t| t.touches(bbox)).collect(),
                None => {
                    eprintln!("Streaming adsb.lol {date} ({pod}) from GitHub, keeping flights in the box…");
                    sdr_flyover::fetch::fetch_day(date, bbox, pod, |n, bytes| eprint!("\r{n} trace files, {:.2} GB", bytes as f64 / 1e9), || stop.load(Ordering::Relaxed))?
                }
            };
            eprintln!("\r{} tracks touch the box ({:.0} s)", all.len(), started.elapsed().as_secs_f64());
            if !keep_jets {
                let list = match types {
                    Some(p) => Types::parse(&String::from_utf8_lossy(&read(p)?)),
                    None => Types::default(),
                };
                all.retain(|t| list.keep(t));
                eprintln!("{} after dropping jets ({} types listed)", all.len(), list.len());
            }
            tracks::file::save(out, &all)?;
            println!("wrote {}: {} tracks", out.display(), all.len());
        }
        Sub::Search { spec, events, day, out, utc, bbox, point, harmonics, tol, v_tol, d_tol, max_range, spacing, coarse, no_silence, elevation, top, extra, extra_harmonics, top_pairs, out_extra } => {
            if (events.len() == 1) != utc.is_some() {
                return Err("give two events, or one event with --utc".into());
            }
            let sp = load_spec(spec)?;
            let evs: Vec<EventFit> = events.iter().map(|p| load_event(p)).collect::<Result<_, _>>()?;
            let idx = day.index()?;
            let h = per_event(harmonics, 2);
            let o = SearchOpts {
                harmonics: [h[0], h[1]],
                tol_s: *tol,
                v_tol: *v_tol,
                d_tol: (d_tol[0], d_tol[1]),
                silence_d_m: (!no_silence).then_some(6000.0),
                max_range_m: *max_range,
                spacing_m: *spacing,
                coarse_m: *coarse,
                elev_m: *elevation,
                c,
                bbox: bbox.as_ref().map(|b| [b[0], b[1], b[2], b[3]]),
                points: point.as_ref().map(|p| vec![(p[0], p[1])]).unwrap_or_default(),
                t_heard_unix: match utc {
                    Some(s) => Some(tracks::parse_time(s).ok_or_else(|| format!("--utc {s:?}: give unix seconds or an ISO-8601 time"))?),
                    None => None,
                },
            };
            let started = std::time::Instant::now();
            let rows = search::run_search(&sp, &evs[0], evs.get(1), &idx, &o)?;
            write(out, search::to_csv(&rows))?;
            eprintln!("{} rows in {:.0} s, wrote {}", rows.len(), started.elapsed().as_secs_f64(), out.display());
            print_pairs(&rows, *top);
            println!("{}", verdict(&rows));
            if !extra.is_empty() && !rows.is_empty() {
                let xh = per_event(extra_harmonics, extra.len());
                let xs: Vec<(EventFit, Harmonics)> = extra.iter().zip(xh).map(|(p, h)| load_event(p).map(|e| (e, h))).collect::<Result<_, _>>()?;
                let rows = search::rescore_with_extra(&sp, &evs[0], &xs, &idx, &rows, *top_pairs, c, *max_range);
                let path = out_extra.clone().unwrap_or_else(|| {
                    let s = out.to_string_lossy();
                    PathBuf::from(s.strip_suffix(".csv").map_or(format!("{s}_extra.csv"), |b| format!("{b}_extra.csv")))
                });
                write(&path, search::to_csv(&rows))?;
                eprintln!("wrote {}", path.display());
                print_pairs(&rows, *top);
                println!("{}", verdict(&rows));
            }
        }
        Sub::Refine { spec, results, events, day, out, rank, spacing, half, harmonics, extra, extra_harmonics, elevation } => {
            let sp = load_spec(spec)?;
            let (ev1, ev2) = (load_event(&events[0])?, load_event(&events[1])?);
            let rows = search::from_csv(&String::from_utf8_lossy(&read(results)?))?;
            let best = search::best_per_pair(&rows);
            let row = best.get(rank.max(&1) - 1).ok_or_else(|| format!("{} has fewer than {rank} flight pairs", results.display()))?;
            let idx = day.index()?;
            let fits = |i: usize, icao: &str| idx.segs.get(i).is_some_and(|s| s.icao == icao);
            if !fits(row.seg1, &row.icao1) || !row.seg2.is_some_and(|s| fits(s, &row.icao2)) {
                return Err(format!("{} was not made from these track files (give the same --day files as the search)", results.display()));
            }
            let xh = per_event(extra_harmonics, extra.len());
            let xs: Vec<(EventFit, Harmonics)> = extra.iter().zip(xh).map(|(p, h)| load_event(p).map(|e| (e, h))).collect::<Result<_, _>>()?;
            let h = per_event(harmonics, 2);
            println!("refining rank {rank}: {}/{} at {:.5}, {:.5} (score {:.2})", row.icao1, row.icao2, row.lat, row.lon, row.score);
            let o = RefineOpts { spacing_m: *spacing, half_m: *half, harmonics: [h[0], h[1]], elev_m: *elevation, c, ..Default::default() };
            let fine = search::refine(&sp, &ev1, &ev2, &idx, row, &xs, &o)?;
            let mut csv = String::from("lat,lon,score,s1,s2,extra,shift\n");
            for r in &fine.rows {
                let x: Vec<String> = r.extra.iter().map(|v| format!("{v:.4}")).collect();
                csv += &format!("{:.6},{:.6},{:.4},{:.4},{:.4},{},{}\n", r.lat, r.lon, r.score, r.s1, r.s2, x.join(" "), r.shift);
            }
            write(out, csv)?;
            let b = &fine.rows[0];
            println!("peak score {:.2} at {:.6}, {:.6}; within {:.0} m (points within 2 % of the peak)", b.score, b.lat, b.lon, fine.spread_m);
            if !fine.extra_icao.is_empty() {
                println!("extra events matched to {}", fine.extra_icao.join(", "));
            }
        }
    }
    Ok(())
}
