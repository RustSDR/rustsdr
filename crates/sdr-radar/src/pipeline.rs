//! One coherent processing interval end to end (cancellation, map, CFAR, tracker), and where the
//! ADS-B aircraft should appear in it. Shared by `rustsdr radar` and the app's radar view.

use crate::geometry::{Geo, expected};
use crate::{C, Detection, Map, Track, Tracker, caf, cfar, eca, nlms};
use sdr_ch_adsb::Aircraft;
use sdr_core::Complex32;

#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    /// Coherent processing interval, s.
    pub cpi_s: f64,
    /// Largest bistatic range to search, m.
    pub max_range_m: f64,
    /// Largest |Doppler| to search, Hz; `None`: what 350 m/s gives at the carrier.
    pub max_doppler_hz: Option<f64>,
    /// Clutter-cancellation taps.
    pub taps: usize,
    /// NLMS step instead of ECA.
    pub nlms: Option<f32>,
    /// CFAR threshold above the local noise, dB.
    pub threshold_db: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            cpi_s: 1.0,
            max_range_m: 100e3,
            max_doppler_hz: None,
            taps: 32,
            nlms: None,
            threshold_db: 13.0,
        }
    }
}

pub struct Pipeline {
    pub fs: f64,
    pub freq: f64,
    pub params: Params,
    /// Samples per batch (sets the Doppler span ±fs/(2·batch)) and delays searched.
    pub batch: usize,
    pub delays: usize,
    /// Samples per CPI (whole batches).
    pub cpi_n: usize,
    tracker: Tracker,
    /// The Doppler-only row averaged over the last few CPIs, for its detections.
    doppler_avg: Vec<f32>,
}

/// What one CPI gives.
pub struct Cpi {
    pub map: Map,
    pub detections: Vec<Detection>,
    /// Confirmed tracks that were updated by this CPI's detections.
    pub tracks: Vec<Track>,
    /// Doppler only (URSI paper notes): the zero-delay row, i.e. the spectrum of surveillance ·
    /// reference* after cancellation, as a one-row map; and its CFAR peaks.
    pub doppler: Map,
    pub doppler_peaks: Vec<Detection>,
    /// Metres per delay bin, and the carrier (for range rate and expected positions).
    pub bin_m: f64,
    pub freq: f64,
}

/// An ADS-B aircraft where this map expects it.
#[derive(Debug, Clone, PartialEq)]
pub struct Truth {
    pub icao: String,
    pub callsign: Option<String>,
    pub range_m: f64,
    pub doppler_hz: f64,
    /// Map cell (delay, Doppler bin), fractional.
    pub cell: (f64, f64),
    /// A detection within 3 delay and 2 Doppler bins.
    pub matched: bool,
}

impl Pipeline {
    pub fn new(fs: f64, freq: f64, params: Params) -> Self {
        let max_dop = params.max_doppler_hz.unwrap_or(2.0 * 350.0 * freq / C);
        let batch = (fs / (2.0 * max_dop)).floor().max(16.0) as usize;
        let delays = ((params.max_range_m / (C / fs)).ceil() as usize).max(8);
        let cpi_n = ((params.cpi_s * fs) as usize / batch).max(4) * batch;
        let tracker = Tracker::new(0.5, 0.2, 5.0 * C / fs);
        Self {
            fs,
            freq,
            params,
            batch,
            delays,
            cpi_n,
            tracker,
            doppler_avg: Vec::new(),
        }
    }

    pub fn cpi_s(&self) -> f64 {
        self.cpi_n as f64 / self.fs
    }

    /// "100.000 MHz at 1.000 MS/s: range bin 300 m, out to 100 km; …"
    pub fn describe(&self) -> String {
        let bin_m = C / self.fs;
        format!(
            "{:.3} MHz at {:.3} MS/s: range bin {bin_m:.0} m, out to {:.0} km; Doppler ±{:.0} Hz in {:.2} Hz bins; CPI {:.2} s",
            self.freq / 1e6,
            self.fs / 1e6,
            self.delays as f64 * bin_m / 1e3,
            self.fs / (2.0 * self.batch as f64),
            self.fs / self.cpi_n as f64,
            self.cpi_s()
        )
    }

    /// One CPI of reference `x` and surveillance `s` (`cpi_n` samples each).
    pub fn process(&mut self, x: &[Complex32], s: &[Complex32]) -> Cpi {
        let clean = match self.params.nlms {
            Some(mu) => nlms(x, s, self.params.taps, mu),
            None => eca(x, s, self.params.taps),
        };
        let map = caf(x, &clean, self.fs, self.batch, self.delays);
        let detections = real_echoes(&map, cfar(&map, (2, 2), (6, 8), self.params.threshold_db));
        let (bin_m, lambda) = (C / self.fs, C / self.freq);
        let meas: Vec<(f64, f64)> = detections
            .iter()
            .map(|d| {
                (
                    d.delay as f64 * bin_m,
                    -map.doppler_hz(d.doppler as f64) * lambda,
                )
            })
            .collect();
        let cpi_s = self.cpi_s();
        let tracks = self
            .tracker
            .update(&meas, cpi_s)
            .iter()
            .filter(|t| t.confirmed && t.misses == 0)
            .cloned()
            .collect();
        let doppler = Map {
            delays: 1,
            dopplers: map.dopplers,
            doppler_step: map.doppler_step,
            power: map.power[..map.dopplers].to_vec(),
        };
        // Non-coherent integration: noise averages down, an echo (which moves slowly between
        // CPIs) stays; a new Doppler grid starts over.
        let row = &doppler.power;
        if self.doppler_avg.len() == row.len() {
            for (a, p) in self.doppler_avg.iter_mut().zip(row) {
                *a = 0.5 * *a + 0.5 * p;
            }
        } else {
            self.doppler_avg = row.clone();
        }
        let avg = Map { power: self.doppler_avg.clone(), ..doppler.clone() };
        let doppler_peaks = real_echoes(&avg, cfar(&avg, (0, 2), (0, 8), self.params.threshold_db));
        Cpi {
            map,
            detections,
            tracks,
            doppler,
            doppler_peaks,
            bin_m,
            freq: self.freq,
        }
    }
}

/// Drops what cannot be a moving echo:
/// - peaks in the three outermost Doppler bins (the filter's edge, where aliases fold in);
/// - images: a peak whose mirror speed (same delay, opposite Doppler) is within 3 dB of it.
///   One echo moves one way; equal power both ways is IQ imbalance or a symmetric modulation of
///   the station (GSM slots, hum), and of a real echo and its weaker image only the echo stays.
fn real_echoes(map: &Map, found: Vec<Detection>) -> Vec<Detection> {
    let w = map.dopplers;
    found
        .into_iter()
        .filter(|d| {
            let k = d.doppler;
            if k < 3 || k + 3 >= w {
                return false;
            }
            let mirror = w - k; // bin w/2 is 0 Hz
            let image = (mirror.saturating_sub(1)..=(mirror + 1).min(w - 1)).map(|m| map.at(d.delay, m)).fold(0.0f32, f32::max);
            mirror == k || image < 0.5 * map.at(d.delay, k)
        })
        .collect()
}

impl Cpi {
    pub fn range_m(&self, d: &Detection) -> f64 {
        d.delay as f64 * self.bin_m
    }

    /// Where each aircraft should be in this map (those inside it), transmitter at `tx`, receiver at `rx`.
    pub fn truth<'a>(
        &self,
        tx: Geo,
        rx: Geo,
        aircraft: impl IntoIterator<Item = &'a Aircraft>,
    ) -> Vec<Truth> {
        let m = &self.map;
        aircraft
            .into_iter()
            .filter_map(|ac| {
                let (range_m, doppler_hz) = expected(tx, rx, ac, self.freq)?;
                let (dbin, kbin) = (
                    range_m / self.bin_m,
                    doppler_hz / m.doppler_step + (m.dopplers / 2) as f64,
                );
                if dbin >= m.delays as f64 || !(0.0..m.dopplers as f64).contains(&kbin) {
                    return None;
                }
                let matched = self.detections.iter().any(|d| {
                    (d.delay as f64 - dbin).abs() <= 3.0 && (d.doppler as f64 - kbin).abs() <= 2.0
                });
                Some(Truth {
                    icao: ac.icao.clone(),
                    callsign: ac.callsign.clone(),
                    range_m,
                    doppler_hz,
                    cell: (dbin, kbin),
                    matched,
                })
            })
            .collect()
    }
}

/// Doppler-versus-time waterfall: one Doppler-only row per CPI, newest last.
#[derive(Default, Clone)]
pub struct Waterfall {
    pub rows: Vec<Vec<f32>>,
    pub doppler_step: f64,
}

impl Waterfall {
    /// Adds a CPI's row (a new Doppler grid starts the waterfall over); keeps the last `keep`.
    pub fn push(&mut self, row: &Map, keep: usize) {
        if self.rows.first().is_some_and(|r| r.len() != row.dopplers)
            || self.doppler_step != row.doppler_step
        {
            self.rows.clear();
        }
        self.doppler_step = row.doppler_step;
        self.rows.push(row.power[..row.dopplers].to_vec());
        let extra = self.rows.len().saturating_sub(keep);
        self.rows.drain(..extra);
    }

    /// As a map (one "delay" per CPI, oldest at 0), for `render`: newest on top.
    pub fn map(&self) -> Map {
        Map {
            delays: self.rows.len(),
            dopplers: self.rows.first().map_or(0, Vec::len),
            doppler_step: self.doppler_step,
            power: self.rows.concat(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::scene;

    #[test]
    fn one_receiver_sees_an_echo_with_a_regenerated_reference() {
        // An FM broadcast (constant envelope, noise-like modulation) heard on one antenna with an
        // echo 30 dB down, 25 samples late, moving at 40 Hz, and noise 50 dB down.
        let fs = 200e3;
        let p = Params { cpi_s: 0.5, max_range_m: 60e3, max_doppler_hz: Some(200.0), taps: 16, ..Default::default() };
        let mut pl = Pipeline::new(fs, 100e6, p);
        let n = pl.cpi_n;
        let mut rng = crate::synth::Rng(5);
        let (mut ph, mut f) = (0.0f64, 0.0f64);
        let d: Vec<Complex32> = (0..n)
            .map(|_| {
                f = 0.95 * f + 0.05 * (rng.uniform() as f64 - 0.5) * 4.0;
                ph += f;
                Complex32::from_polar(1.0, ph as f32)
            })
            .collect();
        let (delay, dop) = (25, 40.0);
        let x: Vec<Complex32> = (0..n)
            .map(|i| {
                let echo = if i >= delay { d[i - delay] * Complex32::from_polar(0.0316, (std::f64::consts::TAU * dop * i as f64 / fs) as f32) } else { Complex32::default() };
                d[i] + echo + rng.cgauss() * 0.00316
            })
            .collect();
        let cpi = pl.process(&crate::regenerate_fm(&x), &x);
        let hit = cpi.detections.iter().any(|det| {
            det.delay.abs_diff(delay) <= 1 && (cpi.map.doppler_hz(det.doppler as f64) - dop).abs() <= 2.0 * cpi.map.doppler_step
        });
        assert!(hit, "{:?}", cpi.detections);
    }

    /// A tone at +f and an equal one at −f (an image, or the station's symmetric modulation) is no
    /// echo; a strong tone with a 10 dB weaker image is, on its own side only; the edge bins never are.
    #[test]
    fn mirror_pairs_and_edges_are_not_echoes() {
        let w = 64;
        let mut m = Map { delays: 1, dopplers: w, doppler_step: 1.0, power: vec![1.0; w] };
        let d = |k| Detection { delay: 0, doppler: k, snr_db: 20.0 };
        m.power[w / 2 + 10] = 100.0;
        m.power[w / 2 - 10] = 90.0;
        m.power[w / 2 + 20] = 100.0;
        m.power[w / 2 - 20] = 10.0;
        m.power[1] = 100.0;
        let kept = real_echoes(&m, vec![d(w / 2 + 10), d(w / 2 - 10), d(w / 2 + 20), d(w / 2 - 20), d(1)]);
        assert_eq!(kept, vec![d(w / 2 + 20)]);
    }

    #[test]
    fn doppler_only_finds_a_close_mover() {
        // A target at zero delay moving at 30 Hz: the Doppler-only row peaks there.
        let fs = 1e6;
        let p = Params {
            cpi_s: 0.25,
            max_range_m: 3e3,
            max_doppler_hz: Some(200.0),
            taps: 8,
            ..Default::default()
        };
        let mut pl = Pipeline::new(fs, 100e6, p);
        let (x, s) = scene(pl.cpi_n, fs, 0, 30.0, 9);
        let cpi = pl.process(&x, &s);
        assert_eq!(cpi.doppler_peaks.len(), 1, "{:?}", cpi.doppler_peaks);
        let hz = cpi.doppler.doppler_hz(cpi.doppler_peaks[0].doppler as f64);
        assert!((hz - 30.0).abs() <= cpi.doppler.doppler_step, "{hz}");
        let mut w = Waterfall::default();
        w.push(&cpi.doppler, 2);
        w.push(&cpi.doppler, 2);
        w.push(&cpi.doppler, 2);
        let m = w.map();
        assert_eq!((m.delays, m.dopplers), (2, cpi.doppler.dopplers));
    }
}
