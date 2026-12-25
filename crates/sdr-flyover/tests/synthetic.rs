//! End to end on synthetic data: flyover tones made with the Doppler model plus noise, aircraft
//! tracks around a known observer, and the search that must find it.

use sdr_flyover::audio::{self, SpecParams, Spectrogram};
use sdr_flyover::detect::{DetectOpts, detect_events};
use sdr_flyover::doppler::{curve_from_trajectory, interp};
use sdr_flyover::fit::{Band, EventFit, FitOpts, Harmonics, Objective, fit_event};
use sdr_flyover::geo::{Enu, ecef_to_geodetic, geodetic_to_ecef, haversine_m};
use sdr_flyover::search::{DayIndex, RefineOpts, SearchOpts, refine, run_search};
use sdr_flyover::tracks::Track;
use sdr_flyover::verdict::{Outcome, verdict};
use std::sync::OnceLock;

const LAT0: f64 = 40.8765;
const LON0: f64 = -73.525;
/// The recording starts at this unix time.
const T0: f64 = 1_700_000_000.0;
const C: f64 = 340.0;
const SR: f64 = 4000.0;

/// xorshift64*, for deterministic noise and scenes.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.next()
    }

    fn gauss(&mut self) -> f64 {
        let (u, v) = (self.next().max(1e-300), self.next());
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
    }
}

/// A track sampled every 5 s over `t`, from east-north-up metres around the observer.
fn track(icao: &str, t: impl Iterator<Item = f64>, enu: impl Fn(f64) -> [f64; 3]) -> Track {
    let f = Enu::new(LAT0, LON0, 0.0);
    let points = t
        .map(|t| {
            let p = f.to_ecef(enu(t));
            let (la, lo, al) = ecef_to_geodetic(p[0], p[1], p[2]);
            (t, la, lo, al)
        })
        .collect();
    Track { icao: icao.into(), typ: Some("C172".into()), points }
}

fn steps(a: f64, b: f64) -> impl Iterator<Item = f64> {
    (0..((b - a) / 5.0) as usize).map(move |i| a + 5.0 * i as f64)
}

/// Flight 1: east-bound 2.5 km north at 1500 m, 110 m/s, emission CPA at T0+300. Flight 2:
/// north-bound with a turn, about 3 km east at 1200 m, 95 m/s, CPA about T0+1220. The turn matters:
/// two straight passes have a mirror-image observer that scores the same.
fn true_tracks() -> Vec<Track> {
    vec![
        track("aaa001", steps(T0, T0 + 900.0), |t| [110.0 * (t - (T0 + 300.0)), 2500.0, 1500.0]),
        track("aaa002", steps(T0 + 900.0, T0 + 1800.0), |t| {
            let tau = t - (T0 + 1220.0);
            [3000.0 + 0.1 * tau * tau, 95.0 * tau, 1200.0]
        }),
    ]
}

/// Straight distractor flights in a box of ±`half` m, all passing at least 8 km from the observer
/// (so none breaks the silence between the true events), at times over `span` s.
fn distractors(n: usize, half: f64, span: f64, seed: u64) -> Vec<Track> {
    let mut r = Rng(seed);
    let mut out = Vec::new();
    while out.len() < n {
        let (x, y) = (r.uniform(-half, half), r.uniform(-half, half));
        let hd = r.uniform(0.0, std::f64::consts::TAU);
        let (dx, dy) = (hd.sin(), hd.cos());
        if (x * dy - y * dx).abs() < 8000.0 {
            continue; // the line passes too close to the observer
        }
        let (v, alt, tm) = (r.uniform(70.0, 150.0), r.uniform(500.0, 3000.0), T0 + r.uniform(0.0, span));
        out.push(track(&format!("d{:05x}", out.len()), steps(tm - 600.0, tm + 600.0), move |t| [x + dx * v * (t - tm), y + dy * v * (t - tm), alt]));
    }
    out
}

/// What a microphone at the observer records over `dur` s: noise plus each track's tone (rest
/// frequency f0, harmonic amplitudes `amps`) through the Doppler model.
fn record(tracks: &[(Track, f64, &[f64])], dur: f64, seed: u64) -> Vec<f32> {
    let obs = geodetic_to_ecef(LAT0, LON0, 0.0);
    let mut r = Rng(seed);
    let n = (dur * SR) as usize;
    let mut x: Vec<f32> = (0..n).map(|_| (0.4 * r.gauss()) as f32).collect();
    for (t, f0, amps) in tracks {
        let seg = &t.segments(20)[0];
        let (to, ratio) = curve_from_trajectory(&seg.t, &seg.pos, obs, C);
        let mut ph = 0.0;
        for (i, s) in x.iter_mut().enumerate() {
            let f = interp(T0 + i as f64 / SR, &to, &ratio) * f0;
            if f.is_finite() {
                ph += std::f64::consts::TAU * f / SR;
                *s += amps.iter().enumerate().map(|(h, a)| a * (ph * (h + 1) as f64).sin()).sum::<f64>() as f32;
            }
        }
    }
    x
}

fn spectrogram(x: &[f32]) -> Spectrogram {
    audio::compute(x, SR, &SpecParams::default()).unwrap()
}

fn brightness() -> FitOpts {
    FitOpts { objective: Objective::Brightness, ..Default::default() }
}

/// The two-flyover recording and its two fitted events.
fn scene() -> &'static (Spectrogram, EventFit, EventFit) {
    static S: OnceLock<(Spectrogram, EventFit, EventFit)> = OnceLock::new();
    S.get_or_init(|| {
        let tr = true_tracks();
        let sp = spectrogram(&record(&[(tr[0].clone(), 120.0, &[0.05]), (tr[1].clone(), 130.0, &[0.05])], 1800.0, 1));
        let ev1 = fit_event(&sp, 230.0, 400.0, &Band::prop(90.0, 170.0, 1), C, &brightness());
        let ev2 = fit_event(&sp, 1150.0, 1310.0, &Band::prop(100.0, 180.0, 1), C, &brightness());
        (sp, ev1, ev2)
    })
}

#[test]
fn a_synthetic_flyover_is_detected_and_fitted() {
    let tr = &true_tracks()[0];
    let sp = spectrogram(&record(&[(tr.clone(), 120.0, &[0.05])], 900.0, 2));
    let slant = (2500.0f64.powi(2) + 1500.0f64.powi(2)).sqrt();
    let heard = 300.0 + slant / C;
    let found = detect_events(&sp, &Band::prop(90.0, 180.0, 1), C, &DetectOpts::default());
    assert!(!found.is_empty() && (found[0].t_cpa - heard).abs() < 15.0, "{found:?}");
    // the default (contrast) objective, as detect refines with
    let ev = fit_event(&sp, 230.0, 400.0, &Band::prop(90.0, 170.0, 1), C, &FitOpts::default());
    assert!((ev.v - 110.0).abs() / 110.0 < 0.02, "speed {}", ev.v);
    assert!((ev.d - slant).abs() / slant < 0.10, "CPA distance {} vs {slant}", ev.d);
    assert!((ev.f0 - 120.0).abs() < 1.2 && (ev.t_cpa - heard).abs() < 3.0, "{ev:?}");
    // brightness (the `fit` default for a hand-picked window) weighs the flat ends as much as the sweep: coarser
    let evb = fit_event(&sp, 230.0, 400.0, &Band::prop(90.0, 170.0, 1), C, &brightness());
    assert!((evb.v - 110.0).abs() / 110.0 < 0.12 && (evb.d - slant).abs() / slant < 0.2, "{evb:?}");
}

#[test]
fn a_helicopter_rotor_is_fitted_on_its_harmonics() {
    // 20 Hz blade pass, below the band; harmonics 4–11 carry it. 50 m/s, 1 km to the side at 300 m.
    let heli = track("hhh001", steps(T0, T0 + 600.0), |t| [50.0 * (t - (T0 + 300.0)), 1000.0, 300.0]);
    let amps = [0.0, 0.0, 0.0, 0.03, 0.03, 0.03, 0.025, 0.025, 0.02, 0.02, 0.02];
    let sp = spectrogram(&record(&[(heli, 20.0, &amps)], 600.0, 3));
    let slant = (1000.0f64.powi(2) + 300.0f64.powi(2)).sqrt();
    let ev = fit_event(&sp, 250.0, 370.0, &Band::helicopter(), C, &FitOpts::default());
    assert!((ev.f0 - 20.0).abs() < 0.4, "{ev:?}");
    assert!((ev.v - 50.0).abs() / 50.0 < 0.05 && (ev.d - slant).abs() / slant < 0.15, "{ev:?}");
    let found = detect_events(&sp, &Band::helicopter(), C, &DetectOpts { top: 3, ..Default::default() });
    assert!(found.iter().any(|e| (e.t_cpa - (300.0 + slant / C)).abs() < 15.0), "{found:?}");
}

#[test]
fn two_known_tracks_among_fifty_distractors_locate_the_observer() {
    let (sp, ev1, ev2) = scene();
    let mut tracks = true_tracks();
    tracks.extend(distractors(50, 40_000.0, 1800.0, 7));
    let idx = DayIndex::build(&tracks, 10.0);
    let o = SearchOpts { c: C, ..Default::default() };
    let rows = run_search(sp, ev1, Some(ev2), &idx, &o).unwrap();
    let best = &rows[0];
    assert_eq!((best.icao1.as_str(), best.icao2.as_str()), ("aaa001", "aaa002"));
    let off = haversine_m(best.lat, best.lon, LAT0, LON0);
    assert!(off < 200.0, "best point {off:.0} m from the truth");
    let v = verdict(&rows);
    assert_eq!(v.outcome, Outcome::Located, "{v}");
    let fine = refine(sp, ev1, ev2, &idx, best, &[(ev2.clone(), Harmonics::ONE)], &RefineOpts { c: C, ..Default::default() }).unwrap();
    assert_eq!(fine.extra_icao, ["aaa002"], "the extra event is matched to flight 2");
    let off = haversine_m(fine.rows[0].lat, fine.rows[0].lon, LAT0, LON0);
    assert!(off < 200.0 && fine.spread_m < 1000.0, "refined peak {off:.0} m off, spread {:.0} m", fine.spread_m);
    // a known point scores the true pair alone
    let at = run_search(sp, ev1, Some(ev2), &idx, &SearchOpts { points: vec![(LAT0, LON0)], ..o.clone() }).unwrap();
    assert_eq!(at.len(), 1, "{at:?}");
    assert_eq!(at[0].icao1, "aaa001");
}

#[test]
fn an_empty_scene_is_no_match() {
    let (sp, ev1, ev2) = scene();
    let o = SearchOpts { c: C, ..Default::default() };
    let none = run_search(sp, ev1, Some(ev2), &DayIndex::build(&[], 10.0), &o).unwrap();
    assert!(none.is_empty());
    assert_eq!(verdict(&none).outcome, Outcome::NoMatch);
    // only distractors: whatever wins is not located
    let rows = run_search(sp, ev1, Some(ev2), &DayIndex::build(&distractors(50, 40_000.0, 1800.0, 7), 10.0), &o).unwrap();
    let v = verdict(&rows);
    assert_ne!(v.outcome, Outcome::Located, "{v}");
}

#[test]
fn a_search_over_a_thousand_tracks_is_quick() {
    let (sp, ev1, ev2) = scene();
    let mut tracks = true_tracks();
    tracks.extend(distractors(1000, 100_000.0, 3600.0, 11));
    let started = std::time::Instant::now();
    let idx = DayIndex::build(&tracks, 10.0);
    let rows = run_search(sp, ev1, Some(ev2), &idx, &SearchOpts { c: C, ..Default::default() }).unwrap();
    let secs = started.elapsed().as_secs_f64();
    eprintln!("1002 tracks: index and search in {secs:.1} s, {} rows", rows.len());
    assert_eq!((rows[0].icao1.as_str(), rows[0].icao2.as_str()), ("aaa001", "aaa002"));
    // the limit holds for a release build with threads (`--release --features parallel`, as the app and command line use)
    if cfg!(feature = "parallel") && !cfg!(debug_assertions) {
        assert!(secs < 30.0, "{secs:.1} s");
    }
}
