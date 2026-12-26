//! Everything the analyser can say about one emission from its channelised IQ: the modulation
//! class with the evidence for it, the symbol rate by every method, FSK shift and index, PSK order,
//! constellation and EVM, OFDM carrier spacing and guard, the bits with their preamble, sync word
//! and line coding, and the plots behind each number. Receive only.
//!
//! The features are the textbook ones (see docs/decoders/analyser.md):
//! - envelope: its variance beyond what the noise explains, and the normalised amplitude kurtosis;
//!   two well-separated levels with the lower at the noise make on-off keying;
//! - instantaneous frequency: its levels at the symbol centres (2 or 4 → FSK), their distance (the
//!   shift), the shift over the symbol rate (the modulation index; 0.5 is MSK) and how fast the
//!   spectrum falls outside the tones (Gaussian filtering makes GFSK);
//! - spectral lines of xⁿ: a line in x is a carrier; the lowest n of 2, 4, 8 with a line gives the
//!   PSK order and the carrier; after timing and carrier recovery the symbols' scatter tells
//!   16QAM from QPSK and gives the EVM;
//! - the autocorrelation peak a cyclic prefix makes: OFDM, its carrier spacing and guard;
//! - a linear frequency slope: a chirp;
//! - for analog speech: a carrier line with a varying envelope (AM), a constant envelope with a
//!   wandering frequency (FM), a lopsided spectrum without a carrier (SSB).

use crate::detect::quantile;
use num_complex::{Complex32, Complex64};
use rustfft::FftPlanner;
use sdr_ch_ism::bench::{self, Coding, Demod};
use sdr_dev_file::view;
use sdr_dsp::baud::{BaudEstimator, BaudMethod, feature_line};
use sdr_dsp::constellation::Constellation;
use sdr_dsp::{Decimator, Nco, acf, cyclo, lowpass_taps, rrc_taps};
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

/// The most samples the slower features look at.
const HEAVY: usize = 1 << 18;
/// The most samples looked at in all (after the analyser's own decimation).
const MAX_LEN: usize = 1 << 20;
/// The most points in a trace plot.
const PLOT: usize = 4096;
/// The most points in a spectrum plot.
const PLOT_SPECTRUM: usize = 1024;
/// The most symbols and bits kept.
const MAX_SYMBOLS: usize = 4096;
/// Below this in-band SNR (dB) there is no signal to classify.
const MIN_SNR_DB: f32 = 6.0;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Report {
    /// Absolute RF of the emission's centre (refined).
    pub centre_hz: f64,
    /// 99 % occupied bandwidth, and -26 dB bandwidth.
    pub obw99_hz: f64,
    pub bw26_hz: f64,
    pub snr_db: f32,
    pub duration_s: f64,
    /// "2-FSK", "4-FSK", "GFSK", "MSK", "OOK", "ASK", "BPSK", "QPSK", "8PSK", "16QAM", "AM", "FM",
    /// "SSB", "OFDM", "chirp", "CW carrier", "noise-like", "unknown".
    pub class: String,
    /// 0..1.
    pub confidence: f32,
    pub alternatives: Vec<(String, f32)>,
    /// One plain sentence per feature that decided it.
    pub evidence: Vec<String>,
    /// Baud.
    pub symbol_rate: Option<f64>,
    /// ("FAC", 4800.2), ("nonlinear", 4799.8), ("cyclo", ...) ...
    pub symbol_rate_methods: Vec<(String, f64)>,
    pub fsk_shift_hz: Option<f64>,
    pub fm_dev_hz: Option<f64>,
    pub mod_index: Option<f64>,
    /// 2/4 for FSK or ASK.
    pub levels: Option<usize>,
    pub psk_order: Option<u32>,
    pub carrier_offset_hz: Option<f64>,
    /// Carrier spacing and guard, when OFDM.
    pub ofdm: Option<Ofdm>,
    /// "NRZ", "Manchester", "PWM", "PPM", "differential".
    pub coding: Option<String>,
    /// E.g. "1010… ×32".
    pub preamble: Option<String>,
    /// Hex, if a word follows the preamble.
    pub sync_word: Option<String>,
    /// Demodulated bits ('0'/'1'), at most 4096.
    pub bits: String,
    pub hex: String,
    /// For PSK/QAM after recovery.
    pub evm_pct: Option<f32>,
    /// OOK/pulse timing clusters.
    pub burst_on_us: Vec<f64>,
    pub burst_off_us: Vec<f64>,
    pub plots: Plots,
    /// "USB" or "LSB" for SSB.
    #[serde(default)]
    pub sideband: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Ofdm {
    pub spacing_hz: f64,
    pub guard_frac: f64,
    pub carriers: usize,
    /// Cyclic-prefix ML (Van de Beek) symbol start, a sample offset within one symbol period.
    #[serde(default)]
    pub sym_start: Option<usize>,
    /// Cyclic-prefix ML fractional carrier-frequency offset, in subcarrier spacings.
    #[serde(default)]
    pub cfo_subcarriers: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Plots {
    /// Averaged, centred on centre_hz.
    pub spectrum_db: Vec<f32>,
    pub spectrum_span_hz: f64,
    pub envelope: Vec<f32>,
    pub inst_freq_hz: Vec<f32>,
    pub inst_phase: Vec<f32>,
    pub plot_rate: f64,
    /// Recovered symbols (<= 4096).
    pub constellation: Vec<(f32, f32)>,
    /// Traces, 2 symbols each, of the demodulated signal.
    pub eye: Vec<Vec<f32>>,
    pub freq_hist: Vec<(f32, u32)>,
    pub amp_hist: Vec<(f32, u32)>,
    /// (n, spectrum dB) for n = 1, 2, 4, 8.
    pub xn_spectra: Vec<(u32, Vec<f32>)>,
    pub cyclo: Vec<f32>,
    pub cyclo_span_hz: f64,
    pub acf_ms: Vec<(f64, f32)>,
}

/// An averaged spectrum and what it says.
struct Psd {
    /// Linear, 0 Hz in the middle.
    p: Vec<f32>,
    bin: f64,
    /// Noise per bin (linear).
    noise: f32,
    /// Power above the noise per bin.
    excess: Vec<f32>,
    /// The 99 % band (bins, inclusive).
    lo: usize,
    hi: usize,
    obw: f64,
    bw26: f64,
    snr_db: f32,
    /// Power-weighted centre (Hz from 0).
    centroid: f64,
    /// Share of the power in the strongest bin and the two either side.
    carrier: f32,
    /// Skewness of the power over frequency within the 99 % band.
    skew: f32,
    /// Spectral flatness (geometric over arithmetic mean) of the middle 80 % of that band.
    flatness: f32,
}

fn psd(x: &[Complex32], rate: f64) -> Psd {
    let n = (x.len() / 16).clamp(64, 4096);
    let n = 1usize << (usize::BITS - 1 - n.leading_zeros());
    let frames = x.len() / n;
    let p = cyclo::averaged(x.iter().copied(), n);
    let bin = rate / n as f64;
    // The noise: the lowest dense cluster of bin levels (a flat floor), above a filter's stopband.
    let db: Vec<f32> = p.iter().map(|v| 10.0 * v.max(1e-30).log10()).collect();
    let top = db.iter().copied().fold(f32::MIN, f32::max);
    let mut v: Vec<f32> = db.iter().copied().filter(|&d| d > top - 60.0).collect();
    v.sort_by(f32::total_cmp);
    let k = (v.len() / 32).max(4).min(v.len());
    let spreads: Vec<f32> = (0..=v.len() - k).map(|i| v[i + k - 1] - v[i]).collect();
    let smin = spreads.iter().copied().fold(f32::MAX, f32::min);
    let i = spreads
        .iter()
        .position(|&s| s <= smin + smin.max(1.0))
        .unwrap_or(0);
    let noise = 10f32.powf(v[i + k / 2] / 10.0);
    let sig = 1.0 + 3.0 / (frames.max(1) as f32).sqrt();
    let excess: Vec<f32> = p
        .iter()
        .map(|&v| if v > noise * sig { v - noise } else { 0.0 })
        .collect();
    let tot: f64 = excess.iter().map(|&e| e as f64).sum();
    let mut out = Psd {
        p,
        bin,
        noise,
        excess,
        lo: n / 2,
        hi: n / 2,
        obw: 0.0,
        bw26: 0.0,
        snr_db: -30.0,
        centroid: 0.0,
        carrier: 0.0,
        skew: 0.0,
        flatness: 0.0,
    };
    if tot <= 0.0 {
        return out;
    }
    let mut cum = 0.0;
    let (mut lo, mut hi) = (None, n - 1);
    for (b, &e) in out.excess.iter().enumerate() {
        cum += e as f64;
        if lo.is_none() && cum >= 0.005 * tot {
            lo = Some(b);
        }
        if cum >= 0.995 * tot {
            hi = b;
            break;
        }
    }
    let lo = lo.unwrap_or(0).min(hi);
    let hz = |b: usize| (b as f64 - n as f64 / 2.0) * bin;
    let band = &out.excess[lo..=hi];
    let s: f64 = band.iter().map(|&e| e as f64).sum();
    let centroid = band
        .iter()
        .enumerate()
        .map(|(i, &e)| e as f64 * hz(lo + i))
        .sum::<f64>()
        / s.max(1e-30);
    let var = band
        .iter()
        .enumerate()
        .map(|(i, &e)| e as f64 * (hz(lo + i) - centroid).powi(2))
        .sum::<f64>()
        / s.max(1e-30);
    let m3 = band
        .iter()
        .enumerate()
        .map(|(i, &e)| e as f64 * (hz(lo + i) - centroid).powi(3))
        .sum::<f64>()
        / s.max(1e-30);
    let emax = out.excess.iter().copied().fold(0.0, f32::max);
    let kmax = out.excess.iter().position(|&e| e == emax).unwrap_or(0);
    let above: Vec<usize> = (0..n)
        .filter(|&b| out.excess[b] > emax * 10f32.powf(-2.6))
        .collect();
    out.carrier = (out.excess[kmax.saturating_sub(2)..(kmax + 3).min(n)]
        .iter()
        .map(|&e| e as f64)
        .sum::<f64>()
        / tot) as f32;
    out.bw26 = above
        .last()
        .zip(above.first())
        .map_or(0.0, |(h, l)| (h - l + 1) as f64 * bin);
    out.lo = lo;
    out.hi = hi;
    out.obw = (hi - lo + 1) as f64 * bin;
    out.snr_db = 10.0
        * (s / (noise as f64 * (hi - lo + 1) as f64))
            .max(1e-3)
            .log10() as f32;
    out.centroid = centroid;
    out.skew = if var > 0.0 {
        (m3 / var.powf(1.5)) as f32
    } else {
        0.0
    };
    let w = hi - lo + 1;
    let mid = &out.p[lo + w / 10..=hi - w / 10];
    let am = mid.iter().map(|&v| v as f64).sum::<f64>() / mid.len() as f64;
    let gm =
        (mid.iter().map(|&v| (v.max(1e-30) as f64).ln()).sum::<f64>() / mid.len() as f64).exp();
    out.flatness = (gm / am.max(1e-30)) as f32;
    out
}

/// `x` through real low-pass `taps`, lined up with it (the filter's delay taken out).
fn filt(x: &[Complex32], taps: &[f32]) -> Vec<Complex32> {
    let d = (taps.len() - 1) / 2;
    let mut v = x.to_vec();
    v.extend(std::iter::repeat_n(Complex32::default(), d));
    sdr_dsp::Fir::new(taps.iter().map(|&t| Complex32::new(t, 0.0)).collect()).process(&mut v);
    v.drain(..d);
    v
}

/// Every `d`th sample after a low-pass, lined up with the input.
fn decimate(x: &[Complex32], d: usize) -> Vec<Complex32> {
    let mut dec = Decimator::new(d);
    let mut out = Vec::with_capacity(x.len() / d + 8);
    dec.process(x, &mut out);
    dec.process(&vec![Complex32::default(); 4 * d + d], &mut out);
    out.drain(..4.min(out.len()));
    out.truncate(x.len() / d);
    out
}

/// Centred moving average over `l` samples.
fn movavg(v: &[f32], l: usize) -> Vec<f32> {
    if l <= 1 || v.is_empty() {
        return v.to_vec();
    }
    let mut pre = Vec::with_capacity(v.len() + 1);
    pre.push(0f64);
    for &x in v {
        pre.push(pre.last().unwrap() + x as f64);
    }
    let h = l / 2;
    (0..v.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(h), (i + l - h).min(v.len()));
            ((pre[b] - pre[a]) / (b - a) as f64) as f32
        })
        .collect()
}

fn ramp(x: f32, lo: f32, hi: f32) -> f32 {
    ((x - lo) / (hi - lo)).clamp(0.0, 1.0)
}

fn mean(v: &[f32]) -> f32 {
    v.iter().sum::<f32>() / v.len().max(1) as f32
}

/// `v` at fractional index `t` (linear).
fn at(v: &[f32], t: f64) -> Option<f32> {
    let i = t.floor();
    if i < 0.0 || i as usize + 1 >= v.len() {
        return None;
    }
    let (i, mu) = (i as usize, (t - i) as f32);
    Some(v[i] + (v[i + 1] - v[i]) * mu)
}

/// `y` at fractional index `t` (cubic).
fn at_c(y: &[Complex32], t: f64) -> Option<Complex32> {
    let i = t.floor();
    if i < 1.0 || i as usize + 2 >= y.len() {
        return None;
    }
    Some(sdr_dsp::psk::cubic(
        &y[i as usize - 1..i as usize + 3],
        (t - i) as f32,
    ))
}

/// The line of feature `g` near `f0` Hz, refined: (frequency, the sample where its impulses fall).
/// Looks ±3 % around `f0` in 0.1 % steps, then in 0.01 % steps, then between them.
fn line_fit(g: &[f32], rate: f64, f0: f64) -> Option<(f64, f64)> {
    if f0.is_nan() || f0 <= 0.0 || g.len() < 64 {
        return None;
    }
    // Long enough for 0.01 % steps, short enough that the line spans a few of them.
    let n = g
        .len()
        .min(MAX_LEN)
        .min((600.0 * rate / f0) as usize)
        .max(64.min(g.len()));
    let m = g[..n].iter().map(|&x| x as f64).sum::<f64>() / n as f64;
    let tone = |f: f64| {
        let step = Complex64::from_polar(1.0, -TAU * f / rate);
        let (mut ph, mut acc) = (Complex64::new(1.0, 0.0), Complex64::default());
        for (i, &x) in g[..n].iter().enumerate() {
            acc += ph * (x as f64 - m);
            ph *= step;
            if i % 1024 == 1023 {
                ph /= ph.norm();
            }
        }
        acc
    };
    let best = |c: f64, step: f64, k: i32| {
        (-k..=k)
            .map(|i| c * (1.0 + i as f64 * step))
            .map(|f| (f, tone(f).norm()))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
    };
    let (c, _) = best(f0, 1e-3, 30);
    let (f, _) = best(c, 1e-4, 10);
    let (a, b, cc) = (
        tone(f * (1.0 - 1e-4)).norm(),
        tone(f).norm(),
        tone(f * (1.0 + 1e-4)).norm(),
    );
    let d = 0.5 * (a - cc) / (a - 2.0 * b + cc);
    let f = f
        * (1.0
            + 1e-4
                * if d.is_finite() {
                    d.clamp(-0.5, 0.5)
                } else {
                    0.0
                });
    let z = tone(f);
    let period = rate / f;
    Some((f, (-z.arg() / TAU * period).rem_euclid(period)))
}

/// A histogram of `v` in `bins` bins over `lo..hi`: (bin centre, count).
fn hist(v: impl Iterator<Item = f32>, lo: f32, hi: f32, bins: usize) -> Vec<(f32, u32)> {
    let mut h = vec![0u32; bins];
    let w = (hi - lo).max(1e-12) / bins as f32;
    for x in v {
        let b = ((x - lo) / w).floor();
        if b >= 0.0 && (b as usize) < bins {
            h[b as usize] += 1;
        }
    }
    h.iter()
        .enumerate()
        .map(|(i, &c)| (lo + (i as f32 + 0.5) * w, c))
        .collect()
}

/// At most `max` points of `v`: block means. Returns them and the block length.
fn shrink(v: &[f32], max: usize) -> (Vec<f32>, usize) {
    let k = v.len().div_ceil(max.max(1)).max(1);
    (v.chunks(k).map(mean).collect(), k)
}

/// At most `max` points of a spectrum: block maxima, in dB.
fn spectrum_db(p: &[f32], max: usize) -> Vec<f32> {
    let k = p.len().div_ceil(max).max(1);
    p.chunks(k)
        .map(|c| 10.0 * c.iter().copied().fold(1e-30, f32::max).log10())
        .collect()
}

fn bits_text(b: &[bool]) -> String {
    b.iter()
        .take(MAX_SYMBOLS)
        .map(|&x| if x { '1' } else { '0' })
        .collect()
}

fn hex_text(b: &[bool]) -> String {
    let row: Vec<Option<bool>> = b.iter().take(MAX_SYMBOLS).map(|&x| Some(x)).collect();
    bench::show(&row, bench::View::Hex).trim_end().to_string()
}

/// Manchester: nearly every pair (at one of the two alignments) is 01 or 10.
fn manchester(b: &[bool]) -> bool {
    b.len() >= 32
        && (0..2).any(|o| {
            let pairs = b[o..].as_chunks::<2>().0;
            pairs.iter().filter(|p| p[0] != p[1]).count() * 100 >= pairs.len() * 95
        })
}

/// Preamble ("1010… ×N") and the 16-bit word after it.
fn preamble_and_sync(b: &[bool]) -> (Option<String>, Option<String>) {
    let Some(end) = bench::preamble_end(b) else {
        return (None, None);
    };
    let start = (0..16.min(b.len()))
        .find(|&s| b[s..end].windows(2).all(|w| w[0] != w[1]))
        .unwrap_or(0);
    let pre = format!(
        "{}… ×{}",
        if b[start] { "1010" } else { "0101" },
        end - start
    );
    let sync = b
        .get(end..end + 16)
        .filter(|w| w.windows(2).any(|p| p[0] == p[1]))
        .map(hex_text);
    (Some(pre), sync)
}

/// What the FSK view of the signal found.
struct FskFit {
    levels: Vec<f32>,
    /// Smallest level distance over twice the spread around the levels.
    separation: f32,
    shift: f64,
    baud: f64,
    /// Sample of the first symbol centre.
    t0: f64,
    bits: Vec<bool>,
    /// Share of the power outside the tones ± one symbol rate.
    outside: f32,
    /// The frequency's share of its level 0.2 symbol before a change (square ~1, Gaussian ~0.4).
    sharp: f32,
}

/// What the PSK/QAM view found.
struct PskFit {
    order: u32,
    /// |mean of s^order| over mean |s|^order at the symbol centres.
    coherence: f32,
    offset_hz: f64,
    symbols: Vec<Complex32>,
    /// (name, constellation kind, EVM %), best first.
    evm: Vec<(&'static str, usize, f32)>,
    baud: f64,
    t0: f64,
    sps: f64,
    phase: f64,
    turn: f64,
}

/// `iq` is the emission already mixed to ~0 Hz and filtered to ~1.5x its width; `rate` its rate;
/// `centre_hz` the RF the 0 Hz point is at. Never panics; short or weak input gives class "unknown".
pub fn analyse(iq: &[Complex32], rate: f64, centre_hz: f64) -> Report {
    let mut r = Report {
        centre_hz,
        class: "unknown".into(),
        duration_s: iq.len() as f64 / rate.max(1e-9),
        ..Default::default()
    };
    if iq.len() < 256 || !(rate.is_finite() && rate > 0.0) {
        r.evidence.push("Too short to analyse.".into());
        return r;
    }
    let clean: Vec<Complex32> = iq
        .iter()
        .map(|z| {
            if z.re.is_finite() && z.im.is_finite() {
                *z
            } else {
                Complex32::default()
            }
        })
        .collect();

    // Where the signal is and how wide: then mix it to 0 Hz and keep about 4 to 8 times its width.
    let coarse = psd(&clean[..clean.len().min(4 * MAX_LEN)], rate);
    let mut off = if coarse.snr_db >= MIN_SNR_DB {
        coarse.centroid
    } else {
        0.0
    };
    let width = coarse.obw.max(8.0 * coarse.bin);
    let d = ((rate / (4.0 * width)).floor() as usize).clamp(1, (clean.len() / 4096).max(1));
    let mut x = clean;
    Nco::new(off, rate).mix(&mut x);
    if d > 1 {
        x = decimate(&x, d);
    }
    let rate = rate / d as f64;
    x.truncate(MAX_LEN);
    let mut sp = psd(&x, rate);
    if sp.snr_db >= MIN_SNR_DB && sp.centroid.abs() > sp.bin {
        Nco::new(sp.centroid, rate).mix(&mut x);
        off += sp.centroid;
        sp = psd(&x, rate);
    }
    r.centre_hz = centre_hz + off;
    r.obw99_hz = sp.obw;
    r.bw26_hz = sp.bw26;
    r.snr_db = (sp.snr_db * 10.0).round() / 10.0;
    r.plots.spectrum_db = spectrum_db(&sp.p, PLOT_SPECTRUM);
    r.plots.spectrum_span_hz = rate;
    r.evidence.push(format!(
        "In-band SNR {:.1} dB; 99 % of the power within {}.",
        sp.snr_db,
        khz(sp.obw)
    ));
    if sp.snr_db < MIN_SNR_DB {
        r.class = "noise-like".into();
        r.confidence = 0.1;
        r.evidence.push(format!(
            "Nothing stands {MIN_SNR_DB:.0} dB above the noise, so there is no signal to classify."
        ));
        return r;
    }
    let snr = 10f32.powf(sp.snr_db / 10.0);

    // Our own low-pass to the signal's band, so the time-domain features see the in-band noise.
    let obw = sp.obw.max(4.0 * sp.bin);
    let cutoff = 0.6 * obw / rate;
    let taps = ((4.0 / cutoff).round() as usize | 1).max(63);
    let filtered = cutoff < 0.4 && taps <= 255;
    let y = if filtered {
        filt(&x, &lowpass_taps(taps, cutoff))
    } else {
        x.clone()
    };
    let n = y.len();

    // Envelope, and whether it switches between the noise and a level (bursts, on-off keying).
    let l = ((rate / obw).round() as usize).clamp(1, 64);
    let a: Vec<f32> = y.iter().map(|z| z.norm()).collect();
    let a_s = movavg(&a, l);
    let sigma2 = sp.noise as f64 * sp.p.len() as f64 / 1.5
        * if filtered {
            (1.2 * obw / rate).min(1.0)
        } else {
            1.0
        };
    let noise_amp = (std::f64::consts::FRAC_PI_4 * sigma2).sqrt() as f32;
    let t = view::threshold(&a_s);
    let (lo_m, hi_m) = {
        let (lo, hi): (Vec<f32>, Vec<f32>) = a_s.iter().partition(|&&v| v <= t);
        (mean(&lo), mean(&hi))
    };
    let near = a_s
        .iter()
        .filter(|&&v| (v - lo_m).abs().min((v - hi_m).abs()) < 0.3 * (hi_m - lo_m))
        .count() as f32
        / n as f32;
    let bursty = hi_m > 2.5 * lo_m.max(1e-30) && hi_m > 3.0 * noise_amp && near > 0.65;
    // A Schmitt trigger between the two levels.
    let (t_on, t_off) = (lo_m + 0.6 * (hi_m - lo_m), lo_m + 0.4 * (hi_m - lo_m));
    let mut state = false;
    let mut on: Vec<bool> = if bursty {
        a_s.iter()
            .map(|&v| {
                state = if state { v > t_off } else { v > t_on };
                state
            })
            .collect()
    } else {
        vec![true; n]
    };
    // Runs shorter than the band allows are noise flicker, and so are runs far shorter than most:
    // they join their neighbours.
    let debounce = |on: &mut Vec<bool>, min: usize| {
        let mut i = 0;
        while i < n {
            let j = (i..n).find(|&j| on[j] != on[i]).unwrap_or(n);
            if j - i < min && i > 0 && j < n {
                let v = on[i - 1];
                on[i..j].iter_mut().for_each(|o| *o = v);
            }
            i = j;
        }
    };
    debounce(&mut on, l.max(2));
    if bursty {
        let mut lens: Vec<f32> = Vec::new();
        let mut i = 0;
        while i < n {
            let j = (i..n).find(|&j| on[j] != on[i]).unwrap_or(n);
            if i > 0 && j < n {
                lens.push((j - i) as f32);
            }
            i = j;
        }
        if lens.len() >= 8 {
            let q = quantile(&mut lens, 0.25);
            debounce(&mut on, ((0.4 * q) as usize).max(l.max(2)));
        }
    }
    let on_n = on.iter().filter(|&&o| o).count().max(1);
    let duty = on_n as f32 / n as f32;
    // Inside a burst, away from its edges.
    let core: Vec<bool> = {
        let mut c = on.clone();
        if bursty {
            for i in 0..n {
                if !on[i] {
                    for c in &mut c[i.saturating_sub(l)..(i + l + 1).min(n)] {
                        *c = false;
                    }
                }
            }
        }
        c
    };
    let runs = on.windows(2).filter(|w| !w[0] && w[1]).count() + usize::from(on[0]);
    if bursty {
        let first = on.iter().position(|&o| o).unwrap_or(0);
        let last = on.iter().rposition(|&o| o).unwrap_or(n - 1);
        r.duration_s = (last - first + 1) as f64 / rate;
        r.evidence.push(format!("The envelope switches between the noise and a level {:.0} dB above it {runs} times; on {:.0} % of the time.", 20.0 * (hi_m / lo_m.max(1e-30)).log10(), duty * 100.0));
    }
    let snr_on = snr / duty.max(0.05);
    if bursty {
        // The SNR while it transmits, not averaged over the gaps.
        r.snr_db = (10.0 * snr_on.log10() * 10.0).round() / 10.0;
    }
    let a_core: Vec<f32> = a_s
        .iter()
        .zip(&core)
        .filter(|(_, c)| **c)
        .map(|(v, _)| *v)
        .collect();
    let mu = mean(&a_core).max(1e-30);
    let env_var =
        a_core.iter().map(|v| (v / mu - 1.0).powi(2)).sum::<f32>() / a_core.len().max(1) as f32;
    let ev = (env_var - 0.4 / snr_on).max(0.0);
    let kurt = {
        let m4 =
            a_core.iter().map(|v| (v / mu - 1.0).powi(4)).sum::<f32>() / a_core.len().max(1) as f32;
        m4 / (env_var * env_var).max(1e-12)
    };
    r.evidence.push(if ev < 0.03 {
        format!("The envelope is constant (variance {ev:.3} beyond the noise): the information is in frequency or phase.")
    } else {
        format!("The envelope varies (variance {ev:.3} beyond the noise, amplitude kurtosis {kurt:.1}).")
    });

    // Instantaneous frequency.
    // Instantaneous frequency from the turn per sample summed over `l` samples (weighted by the
    // amplitude, so the noise of the weak samples does not spike it).
    let f_s: Vec<f32> = {
        let mut pre = vec![Complex64::default(); n + 1];
        for k in 1..n {
            let d = y[k] * y[k - 1].conj();
            pre[k + 1] = pre[k] + Complex64::new(d.re as f64, d.im as f64);
        }
        pre[1] = pre[0];
        let h = l / 2;
        (0..n)
            .map(|k| {
                ((pre[(k + l - h).min(n)] - pre[k.saturating_sub(h)]).arg() * rate / TAU) as f32
            })
            .collect()
    };
    let f_core: Vec<f32> = f_s
        .iter()
        .zip(&core)
        .filter(|(_, c)| **c)
        .map(|(v, _)| *v)
        .collect();

    // Spectral lines of x, x², x⁴, x⁸ (on the band-limited signal).
    // The longest stretch inside a burst (all of it when continuous): the symbol-level views look
    // only there, so the bursts' own rhythm is not taken for a symbol rate.
    let seg = {
        let (mut best, mut start) = (0..0, None);
        for (i, &c) in core.iter().chain([&false]).enumerate() {
            match (c, start) {
                (true, None) => start = Some(i),
                (false, Some(s0)) => {
                    if i - s0 > best.len() {
                        best = s0..i;
                    }
                    start = None;
                }
                _ => {}
            }
        }
        if best.len() < 64 { 0..n } else { best }
    };
    let y_seg = &y[seg.clone()];
    let f_seg = &f_s[seg.clone()];
    let heavy = &y_seg[..y_seg.len().min(HEAVY)];
    let size = cyclo::size_for(heavy.len());
    let xn: Vec<(u32, Vec<f32>)> = [1u32, 2, 4, 8]
        .iter()
        .map(|&k| {
            (
                k,
                cyclo::averaged(heavy.iter().map(|&z| cyclo::power(z, k)), size),
            )
        })
        .collect();
    let lines: Vec<Option<cyclo::Line>> = xn
        .iter()
        .map(|(_, p)| cyclo::strongest(p, rate, 0))
        .collect();
    r.plots.xn_spectra = xn.iter().map(|(k, p)| (*k, spectrum_db(p, 512))).collect();
    let carrier_line = lines[0].is_some() || sp.carrier > 0.5;

    // Symbol rate by every method.
    let mut methods: Vec<(String, f64)> = Vec::new();
    let est = |m: BaudMethod| {
        let size = (heavy.len() / 4).clamp(1024, 65_536);
        let mut e = BaudEstimator::new(m, 1 << (usize::BITS - 1 - size.leading_zeros()), rate);
        let mut out = None;
        e.push(heavy, |b| out = b.or(out));
        out
    };
    let (fac, nonlinear) = (est(BaudMethod::Fac), est(BaudMethod::Nonlinear));
    let cyc = cyclo::cycle_frequency(heavy, rate);
    let g_if: Vec<f32> = (0..f_seg.len())
        .map(|k| {
            if k > 0 {
                (f_seg[k] - f_seg[k - 1]).powi(2)
            } else {
                0.0
            }
        })
        .collect();
    let if_line = feature_line(&g_if, rate);
    let g_env: Vec<f32> = (0..n)
        .map(|k| {
            if k > 0 {
                (a_s[k] - a_s[k - 1]).max(0.0).powi(2)
            } else {
                0.0
            }
        })
        .collect();
    let env_line = feature_line(&g_env, rate);
    for (name, v) in [
        ("FAC", fac),
        ("nonlinear", nonlinear),
        ("cyclo", cyc),
        ("IF transitions", if_line),
        ("envelope edges", env_line),
    ] {
        if let Some(v) = v.filter(|v| v.is_finite() && *v > 0.0) {
            methods.push((name.into(), (v * 10.0).round() / 10.0));
        }
    }

    // The FSK view: frequency levels at the symbol centres.
    let fsk = if_line.and_then(|b| fsk_fit(f_seg, &g_if, rate, b, &sp));
    // The PSK view: timing and carrier recovery, then the constellation.
    let psk_rate = nonlinear.or(cyc).filter(|_| !carrier_line);
    let psk = psk_rate.and_then(|b| psk_fit(y_seg, rate, b));
    // The OOK view: the pulse train.
    let pulses: Vec<u32> = if bursty && runs >= 4 {
        view::pulses_us(&on, rate, 0)
            .into_iter()
            .take(2000)
            .collect()
    } else {
        Vec::new()
    };
    let ook_demod = (pulses.len() >= 12).then(|| {
        let mut p = pulses.clone();
        let longest = p.iter().copied().max().unwrap_or(1000);
        if let Some(last) = p.last_mut() {
            *last = (*last).max(longest * 4);
        }
        let d = Demod::auto(&p);
        let msgs = d.demodulate(&p);
        let best = msgs
            .into_iter()
            .max_by_key(|m| m.bits.len())
            .map(|m| m.bits)
            .unwrap_or_default();
        (d, best, p)
    });
    // Chirp: a steady frequency slope.
    let chirp = chirp_fit(&f_core, rate, obw);
    // OFDM: the cyclic prefix's autocorrelation peak.
    let (acf_curve, ofdm) = ofdm_fit(heavy, rate, obw);
    r.plots.acf_ms = acf_curve;
    let off_level = lo_m / hi_m.max(1e-30);

    // Scores: how well each class fits, 0..1.
    let constant = 1.0 - ramp(ev, 0.05, 0.15);
    let mut cand: Vec<(&str, f32)> = Vec::new();
    let line1 = if lines[0].is_some() { 1.0 } else { 0.0 };
    // The share in the strongest bins is a carrier only when it is a line.
    let carrier = sp.carrier * line1;
    cand.push((
        "CW carrier",
        line1
            * ramp(sp.carrier, 0.7, 0.9)
            * (1.0 - ramp(ev, 0.02, 0.08))
            * (1.0 - ramp(sp.obw as f32, 20.0 * sp.bin as f32, 100.0 * sp.bin as f32)),
    ));
    let ook_fit = if bursty && runs >= 4 {
        ramp(runs as f32, 3.0, 8.0) * near
    } else {
        0.0
    };
    // Off at the noise is on-off keying; a level well above the noise is amplitude-shift keying.
    let off_noise = lo_m / noise_amp.max(1e-30);
    cand.push((
        "OOK",
        ook_fit
            * (1.0 - ramp(off_noise, 2.0, 4.0))
            * if fsk.as_ref().is_some_and(|f| f.separation > 2.0) {
                0.3
            } else {
                1.0
            },
    ));
    cand.push((
        "ASK",
        ook_fit * ramp(off_noise, 3.0, 5.0) * (1.0 - ramp(off_level, 0.7, 0.85)),
    ));
    let fsk_score = fsk
        .as_ref()
        .map_or(0.0, |f| constant * ramp(f.separation, 1.5, 2.3));
    let chirp_score = chirp.map_or(0.0, |c| constant * ramp(c.1, 0.45, 0.75));
    let psk_score = psk.as_ref().map_or(0.0, |p| {
        ramp(p.coherence, 0.12, 0.35) * (1.0 - ramp(carrier, 0.1, 0.4))
    });
    // OFDM: a prefix peak, many carriers, a Gaussian-like envelope and a flat top.
    let ofdm_score = ofdm.as_ref().map_or(0.0, |o| {
        ramp(o.3, 0.06, 0.15) * ramp(o.2 as f32, 12.0, 24.0)
    }) * ramp(env_var, 0.1, 0.18)
        * ramp(sp.flatness, 0.5, 0.75)
        * if carrier_line { 0.3 } else { 1.0 };
    let am_score = line1
        * ramp(sp.carrier, 0.2, 0.4)
        * ramp(ev, 0.01, 0.04)
        * (1.0 - ook_fit)
        * (1.0 - ramp(sp.carrier, 0.97, 0.995));
    let digital = fsk_score.max(psk_score).max(chirp_score).max(ofdm_score);
    let fm_score = constant
        * (1.0 - digital)
        * (1.0 - ook_fit)
        * (1.0 - ramp(carrier, 0.4, 0.8))
        * ramp(sp.obw as f32, 10.0 * sp.bin as f32, 30.0 * sp.bin as f32);
    let ssb_score = ramp(ev, 0.04, 0.12)
        * ramp(sp.skew.abs(), 0.25, 0.6)
        * (1.0 - ramp(carrier, 0.1, 0.3))
        * (1.0 - digital);
    let noise_score = 0.5
        * ramp(env_var, 0.12, 0.2)
        * (1.0 - ramp(sp.skew.abs(), 0.25, 0.6))
        * (1.0 - digital)
        * (1.0 - ramp(carrier, 0.1, 0.3));
    let fsk_class = fsk.as_ref().map(|f| {
        let h = f.shift / f.baud;
        if f.levels.len() == 4 {
            "4-FSK"
        } else if (h - 0.5).abs() < 0.1 {
            "MSK"
        } else if f.sharp < 0.6 {
            "GFSK"
        } else {
            "2-FSK"
        }
    });
    if let Some(c) = fsk_class {
        cand.push((c, fsk_score));
    }
    let psk_class = psk.as_ref().map(|p| p.evm[0].0);
    if let Some(c) = psk_class {
        cand.push((c, psk_score));
    }
    cand.extend([
        ("chirp", chirp_score),
        ("OFDM", ofdm_score),
        ("AM", am_score),
        ("FM", fm_score),
        ("SSB", ssb_score),
        ("noise-like", noise_score),
    ]);
    cand.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (top, best) = (cand[0].0, cand[0].1);
    let second = cand.get(1).map_or(0.0, |c| c.1);
    let snr_factor = ramp(sp.snr_db, MIN_SNR_DB, 15.0) * 0.5 + 0.5;
    if best < 0.2 {
        r.class = "unknown".into();
        r.confidence = 0.1;
        r.evidence.push("No class fits well.".into());
    } else {
        r.class = top.into();
        r.confidence = ((best * best / (best + second)) * snr_factor * 100.0).round() / 100.0;
    }
    r.alternatives = cand
        .iter()
        .skip(usize::from(best >= 0.2))
        .filter(|c| c.1 >= 0.1)
        .take(4)
        .map(|c| (c.0.to_string(), (c.1 * snr_factor * 100.0).round() / 100.0))
        .collect();

    // Evidence for the deciding features, and what each class can tell.
    if let Some(l) = &lines[0] {
        r.evidence.push(format!(
            "The spectrum has a carrier line at {:+.0} Hz holding {:.0} % of the power.",
            l.hz,
            sp.carrier * 100.0
        ));
    } else if let Some((k, l)) = [2u32, 4, 8]
        .iter()
        .zip(&lines[1..])
        .find_map(|(k, l)| l.map(|l| (k, l)))
    {
        r.evidence.push(format!("x has no spectral line but x^{k} has one at {:+.0} Hz: {k}-fold phase symmetry, as {k}-PSK has.", l.hz));
    }
    r.symbol_rate_methods = methods;
    r.plots.freq_hist = {
        let mut v = f_core.clone();
        let (lo, hi) = (quantile(&mut v, 0.005), quantile(&mut v, 0.995));
        hist(f_core.iter().copied(), lo, hi.max(lo + 1.0), 64)
    };
    r.plots.amp_hist = {
        let mut v: Vec<f32> = a_s.iter().map(|x| x / mu).collect();
        let hi = quantile(&mut v, 0.995).max(0.1) * 1.1;
        hist(a_s.iter().map(|x| x / mu), 0.0, hi, 64)
    };
    let (env_plot, k) = shrink(&a_s, PLOT);
    r.plots.envelope = env_plot;
    r.plots.inst_freq_hz = shrink(&f_s, PLOT).0;
    r.plots.inst_phase = y.iter().step_by(k).map(|z| z.arg()).collect();
    r.plots.plot_rate = rate / k as f64;
    r.plots.cyclo = spectrum_db(&cyclo::cyclic_spectrum(heavy, 1, size), 512);
    r.plots.cyclo_span_hz = rate;

    match r.class.as_str() {
        "2-FSK" | "4-FSK" | "GFSK" | "MSK" => {
            let f = fsk.as_ref().unwrap();
            let h = f.shift / f.baud;
            r.levels = Some(f.levels.len());
            r.fsk_shift_hz = Some(f.shift.round());
            r.fm_dev_hz = Some(((f.levels[f.levels.len() - 1] - f.levels[0]) as f64 / 2.0).round());
            r.mod_index = Some((h * 1000.0).round() / 1000.0);
            r.symbol_rate = Some((f.baud * 10.0).round() / 10.0);
            r.symbol_rate_methods
                .push(("timing recovery".into(), (f.baud * 10.0).round() / 10.0));
            r.evidence.push(format!("At the symbol centres the frequency sits at {} levels {} apart (separation {:.1}).", f.levels.len(), khz(f.shift), f.separation));
            r.evidence.push(format!("Symbol rate {:.1} Bd from the frequency's transitions; modulation index {h:.2} (shift over rate).", f.baud));
            r.evidence.push(match r.class.as_str() {
                "MSK" => format!("Index 0.5 is minimum-shift keying{}.", if f.sharp < 0.6 { ", Gaussian-filtered (GMSK)" } else { "" }),
                "GFSK" => format!(
                    "The frequency glides between levels (at {:.0} % of its level 0.2 symbol before a change) and {:.2} % of the power lies beyond the tones: Gaussian-filtered.",
                    f.sharp * 100.0,
                    f.outside * 100.0
                ),
                "2-FSK" => format!(
                    "The frequency steps between levels (still at {:.0} % of its level 0.2 symbol before a change; {:.1} % of the power beyond the tones): not Gaussian-filtered.",
                    f.sharp * 100.0,
                    f.outside * 100.0
                ),
                _ => "Four levels: 4-FSK, two bits a symbol.".into(),
            });
            r.plots.eye = eye(f_seg, f.t0, rate / f.baud);
            set_bits(&mut r, &f.bits);
        }
        "BPSK" | "QPSK" | "8PSK" | "16QAM" => {
            let p = psk.as_ref().unwrap();
            let (name, kind, evm) = p.evm[0];
            r.psk_order = (name != "16QAM").then_some(p.order);
            r.carrier_offset_hz = Some(p.offset_hz.round());
            r.evm_pct = Some((evm * 10.0).round() / 10.0);
            r.symbol_rate = Some((p.baud * 10.0).round() / 10.0);
            r.symbol_rate_methods
                .push(("timing recovery".into(), (p.baud * 10.0).round() / 10.0));
            r.evidence.push(format!("Symbol rate {:.1} Bd; at the symbol centres s^{} is coherent ({:.2}), carrier {:+.0} Hz.", p.baud, p.order, p.coherence, p.offset_hz));
            let others: Vec<String> = p.evm[1..]
                .iter()
                .map(|e| format!("{} {:.0} %", e.0, e.2))
                .collect();
            r.evidence.push(format!(
                "After carrier and timing recovery the symbols sit on {name} with EVM {evm:.1} %{}.",
                if others.is_empty() { String::new() } else { format!(" ({})", others.join(", ")) }
            ));
            r.plots.constellation = p
                .symbols
                .iter()
                .take(MAX_SYMBOLS)
                .map(|s| (s.re, s.im))
                .collect();
            let c = Constellation::new(kind);
            let mut bits = Vec::new();
            for s in p.symbols.iter().take(MAX_SYMBOLS) {
                c.hard(*s, &mut bits);
            }
            let bits: Vec<bool> = bits.iter().map(|&b| b == 1).collect();
            // The eye of I after recovery.
            let i_trace: Vec<f32> = (0..y_seg.len())
                .map(|k| {
                    (y_seg[k]
                        * Complex32::from_polar(
                            1.0,
                            -(p.phase + p.turn * (k as f64 - p.t0) / p.sps) as f32,
                        ))
                    .re
                })
                .collect();
            r.plots.eye = eye(&i_trace, p.t0, p.sps);
            set_bits(&mut r, &bits);
            r.coding = None;
        }
        "OOK" | "ASK" => {
            r.levels = Some(2);
            let marks: Vec<f64> = pulses.iter().step_by(2).map(|&v| v as f64).collect();
            let gaps: Vec<f64> = pulses
                .iter()
                .skip(1)
                .step_by(2)
                .map(|&v| v as f64)
                .filter(|&g| g < 50_000.0)
                .collect();
            r.burst_on_us = crate::clusters(marks).iter().map(|c| c.us).collect();
            r.burst_off_us = crate::clusters(gaps).iter().map(|c| c.us).collect();
            r.evidence.push(format!(
                "Off at {:.0} % of the on level ({:.0} dB down).",
                off_level * 100.0,
                -20.0 * off_level.max(1e-6).log10()
            ));
            if let Some((d, bits, p)) = &ook_demod {
                // The mean period within messages (sample steps average out), outliers left out.
                let period = {
                    let mut per: Vec<f32> = p
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .filter(|c| c[1] < d.pause_us)
                        .map(|c| (c[0] + c[1]) as f32)
                        .collect();
                    let m = quantile(&mut per, 0.5);
                    let near: Vec<f32> = per
                        .into_iter()
                        .filter(|v| (v - m).abs() < 0.2 * m)
                        .collect();
                    mean(&near) as f64
                };
                let (coding, unit) = match d.coding {
                    Coding::Pwm => ("PWM", period),
                    Coding::Ppm => ("PPM", period),
                    Coding::Nrz if manchester(bits) => ("Manchester", d.symbol_us),
                    Coding::Nrz => ("NRZ", d.symbol_us),
                };
                r.coding = Some(coding.into());
                if unit > 0.0 {
                    let baud = 1e6 / unit;
                    r.symbol_rate_methods
                        .push(("pulse widths".into(), (baud * 10.0).round() / 10.0));
                    r.symbol_rate = Some((baud * 10.0).round() / 10.0);
                    r.plots.eye = eye(&a_s, 0.0, rate / baud);
                }
                r.evidence.push(match d.coding {
                    Coding::Pwm => format!("Marks come in two widths ({} µs) with a steady period: pulse-width coding.", r.burst_on_us.iter().map(|v| format!("{v:.0}")).collect::<Vec<_>>().join(", ")),
                    Coding::Ppm => format!("Marks are all one width and gaps come in two ({} µs): pulse-position coding.", r.burst_off_us.iter().map(|v| format!("{v:.0}")).collect::<Vec<_>>().join(", ")),
                    Coding::Nrz => format!("Runs are whole multiples of {:.1} µs: {} coding.", d.symbol_us, coding),
                });
                let bits = bits.clone();
                set_bits(&mut r, &bits);
            }
        }
        "chirp" => {
            let (slope, share) = chirp.unwrap();
            let per_s = slope.abs() / obw;
            r.symbol_rate_methods
                .push(("chirp slope".into(), (per_s * 10.0).round() / 10.0));
            r.symbol_rate = Some((per_s * 10.0).round() / 10.0);
            r.evidence.push(format!("The frequency sweeps linearly at {:+.3} MHz/s ({:.0} % of the time): a {} sweep every {:.3} ms.", slope / 1e6, share * 100.0, if slope > 0.0 { "rising" } else { "falling" }, 1e3 / per_s));
        }
        "OFDM" => {
            let (spacing, guard, carriers, peak) = ofdm.unwrap();
            // Beside the autocorrelation: the Van de Beek cyclic-prefix ML symbol start and
            // fractional carrier offset, once N (useful length) and L (guard) are known.
            let n_fft = (rate / spacing).round() as usize;
            let l_cp = (guard * n_fft as f64).round() as usize;
            let ml = acf::ofdm_cp_ml(heavy, n_fft, l_cp);
            r.ofdm = Some(Ofdm {
                spacing_hz: spacing.round(),
                guard_frac: (guard * 1000.0).round() / 1000.0,
                carriers,
                sym_start: ml.map(|(s, _)| s),
                cfo_subcarriers: ml.map(|(_, c)| (c * 1000.0).round() / 1000.0),
            });
            let sym = spacing / (1.0 + guard);
            r.symbol_rate_methods
                .push(("cyclic prefix".into(), (sym * 10.0).round() / 10.0));
            r.symbol_rate = Some((sym * 10.0).round() / 10.0);
            r.evidence.push(format!(
                "The autocorrelation peaks at {:.1} µs ({peak:.2}), a cyclic prefix: OFDM with {} carrier spacing, guard {:.3}, about {carriers} carriers.",
                1e6 / spacing,
                khz(spacing),
                guard
            ));
            if let Some((start, cfo)) = ml {
                r.evidence.push(format!(
                    "The cyclic-prefix ML estimate (Van de Beek) puts the symbol start at {start} samples ({:.1} µs) with a fractional carrier offset of {cfo:+.3} subcarriers.",
                    start as f64 / rate * 1e6,
                ));
            }
        }
        "AM" => {
            let mut v = a_core.clone();
            let (q1, q99) = (quantile(&mut v, 0.01), quantile(&mut v, 0.99));
            r.mod_index =
                Some((((q99 - q1) / (q99 + q1).max(1e-30)) as f64 * 100.0).round() / 100.0);
            r.evidence.push(format!("A carrier holds {:.0} % of the power and the envelope varies around it: amplitude modulation, symmetric about the carrier.", sp.carrier * 100.0));
        }
        "FM" => {
            let mut v = f_core.clone();
            let m = quantile(&mut v, 0.5);
            let mut d: Vec<f32> = f_core.iter().map(|x| (x - m).abs()).collect();
            let dev = quantile(&mut d, 0.99) as f64;
            r.fm_dev_hz = Some(dev.round());
            r.evidence.push(format!("A constant envelope with a frequency that wanders without levels or a symbol rate (peak deviation {}): frequency modulation.", khz(dev)));
        }
        "SSB" => {
            let side = if sp.skew > 0.0 { "USB" } else { "LSB" };
            r.sideband = Some(side.into());
            r.evidence.push(format!(
                "No carrier, a varying envelope and a lopsided spectrum (skew {:+.2}, most power at its {} edge): single sideband, {side}.",
                sp.skew,
                if sp.skew > 0.0 { "lower" } else { "upper" }
            ));
        }
        "CW carrier" => {
            r.evidence.push(format!("One spectral line holds {:.0} % of the power with a steady envelope: an unmodulated carrier.", sp.carrier * 100.0));
        }
        "noise-like" => {
            r.evidence.push("A Rayleigh-like envelope, a flat symmetric spectrum, no lines and no cyclic prefix: noise-like (spread spectrum or wideband noise).".into());
        }
        _ => {}
    }
    r
}

fn khz(hz: f64) -> String {
    if hz.abs() >= 1e6 {
        format!("{:.3} MHz", hz / 1e6)
    } else if hz.abs() >= 1e3 {
        format!("{:.1} kHz", hz / 1e3)
    } else {
        format!("{hz:.0} Hz")
    }
}

/// Bits, hex, line coding, preamble and sync word.
fn set_bits(r: &mut Report, bits: &[bool]) {
    r.bits = bits_text(bits);
    r.hex = hex_text(bits);
    if r.coding.is_none() {
        r.coding = Some(
            if manchester(bits) {
                "Manchester"
            } else {
                "NRZ"
            }
            .into(),
        );
    }
    let (pre, sync) = preamble_and_sync(bits);
    if let Some(p) = &pre {
        r.evidence.push(format!(
            "The bits start with a preamble {p}{}.",
            sync.as_ref()
                .map(|s| format!(" and the word 0x{s} after it"))
                .unwrap_or_default()
        ));
    }
    (r.preamble, r.sync_word) = (pre, sync);
}

/// Up to 64 traces of `v`, two symbols each from half a symbol before a centre, 64 points.
fn eye(v: &[f32], t0: f64, sps: f64) -> Vec<Vec<f32>> {
    if sps.is_nan() || sps < 2.0 {
        return Vec::new();
    }
    let first = ((t0 - sps / 2.0) / sps).ceil().max(0.0);
    (0..64)
        .filter_map(|k| {
            let s = t0 + (first + 2.0 * k as f64 + 0.5) * sps - sps;
            (0..64)
                .map(|i| at(v, s + i as f64 * 2.0 * sps / 64.0))
                .collect::<Option<Vec<f32>>>()
        })
        .collect()
}

/// The middle of the best stretch of a score over 16 phases around the symbol (square pulses
/// give a flat top; its middle is the symbol centre).
fn best_phase(score: &[f32]) -> usize {
    let n = score.len();
    (0..n)
        .max_by(|&a, &b| {
            let w = |i: usize| (0..7).map(|j| score[(i + n + j - 3) % n]).sum::<f32>();
            w(a).total_cmp(&w(b))
        })
        .unwrap_or(0)
}

fn fsk_fit(f_s: &[f32], g_if: &[f32], rate: f64, coarse: f64, sp: &Psd) -> Option<FskFit> {
    let (baud, t_tr) = line_fit(g_if, rate, coarse)?;
    let sps = rate / baud;
    if sps < 2.0 {
        return None;
    }
    // Symbol centres: the phase with the widest spread, looked for around half a symbol after the
    // transitions the line's phase gives.
    let sample = |t0: f64| -> Vec<f32> {
        let mut out = Vec::new();
        let mut t = t0;
        while let Some(v) = at(f_s, t) {
            out.push(v);
            t += sps;
        }
        out
    };
    let var = |v: &[f32]| {
        let m = mean(v);
        v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len().max(1) as f32
    };
    let phases: Vec<f64> = (0..16)
        .map(|i| (t_tr + sps / 2.0 + i as f64 * sps / 16.0).rem_euclid(sps))
        .collect();
    let t0 = phases[best_phase(&phases.iter().map(|&t| var(&sample(t))).collect::<Vec<_>>())];
    let v = sample(t0);
    if v.len() < 16 {
        return None;
    }
    let fit = |k: usize| {
        let s = view::levels(&v, k, None);
        let gap = s
            .levels
            .windows(2)
            .map(|w| w[1] - w[0])
            .fold(f32::MAX, f32::min);
        let widest = s.levels.windows(2).map(|w| w[1] - w[0]).fold(0.0, f32::max);
        (gap / (2.0 * s.noise.max(1e-6)), widest / gap.max(1e-6), s)
    };
    let (sep2, _, s2) = fit(2);
    let (sep4, even4, s4) = fit(4);
    let four = sep4 > 1.5 && even4 < 1.6 && sep4 > 0.8 * sep2;
    let (sep, s) = if four { (sep4, s4) } else { (sep2, s2) };
    // Levels from steady symbols (the same before and after), free of the filter's overshoot loss.
    let idx: Vec<usize> = v
        .iter()
        .map(|&x| s.slicing.iter().filter(|&&t| x > t).count())
        .collect();
    let levels: Vec<f32> = (0..s.levels.len())
        .map(|k| {
            let mut w: Vec<f32> = (1..v.len().saturating_sub(1))
                .filter(|&i| idx[i - 1] == k && idx[i] == k && idx[i + 1] == k)
                .map(|i| v[i])
                .collect();
            if w.len() >= 3 {
                quantile(&mut w, 0.5)
            } else {
                s.levels[k]
            }
        })
        .collect();
    let shift = ((levels[levels.len() - 1] - levels[0]) / (levels.len() - 1) as f32) as f64;
    // Power beyond the outer tones plus one symbol rate.
    let edge = (levels[levels.len() - 1] - levels[0]) as f64 / 2.0 + baud;
    let n = sp.p.len();
    let tot: f64 = sp.excess.iter().map(|&e| e as f64).sum();
    let out: f64 = sp
        .excess
        .iter()
        .enumerate()
        .filter(|(b, _)| ((*b as f64 - n as f64 / 2.0) * sp.bin).abs() > edge)
        .map(|(_, &e)| e as f64)
        .sum();
    // How far the frequency still is from the middle 0.2 symbol before a change, as a share of its
    // level: square steps stay there (near 1), a Gaussian filter (BT 0.5) has left already (0.55).
    let mid = (levels[0] + levels[levels.len() - 1]) / 2.0;
    let u: Vec<f32> = (0..idx.len().saturating_sub(1))
        .filter(|&k| idx[k] != idx[k + 1] && levels.len() == 2)
        .filter_map(|k| {
            Some((at(f_s, t0 + (k as f64 + 0.3) * sps)? - mid) / (levels[idx[k]] - mid))
        })
        .collect();
    let mut u = u;
    let sharp = if u.len() >= 8 {
        quantile(&mut u, 0.5)
    } else {
        1.0
    };
    Some(FskFit {
        separation: sep,
        shift,
        baud,
        t0,
        bits: s.bits,
        outside: (out / tot.max(1e-30)) as f32,
        sharp,
        levels,
    })
}

fn psk_fit(y: &[Complex32], rate: f64, coarse: f64) -> Option<PskFit> {
    let g: Vec<f32> = (0..y.len())
        .map(|k| {
            if k > 0 {
                (y[k] - y[k - 1]).norm_sqr()
            } else {
                0.0
            }
        })
        .collect();
    let (baud, t_tr) = line_fit(&g, rate, coarse)?;
    let sps = rate / baud;
    if !(2.0..=64.0).contains(&sps) {
        return None;
    }
    let mf = filt(y, &rrc_taps(sps as f32, 0.35, 4.0));
    let take = |t0: f64| -> Vec<Complex32> {
        (0..)
            .map(|k| t0 + k as f64 * sps)
            .take_while(|&t| (t as usize) + 3 < mf.len())
            .filter_map(|t| at_c(&mf, t))
            .take(2 * MAX_SYMBOLS)
            .collect()
    };
    let energy =
        |v: &[Complex32]| v.iter().map(|z| z.norm_sqr()).sum::<f32>() / v.len().max(1) as f32;
    let phases: Vec<f64> = (0..16)
        .map(|i| (t_tr + sps / 2.0 + i as f64 * sps / 16.0).rem_euclid(sps) + sps)
        .collect();
    let t0 = phases[best_phase(&phases.iter().map(|&t| energy(&take(t))).collect::<Vec<_>>())];
    let s = take(t0);
    if s.len() < 64 {
        return None;
    }
    // The lowest order whose power is coherent from symbol to symbol, and its line (cycles/symbol).
    let size = (16 * s.len()).next_power_of_two();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(size);
    let coh = |m: u32| {
        let mut v: Vec<Complex32> = s.iter().map(|z| z.powu(m)).collect();
        let norm: f32 = v.iter().map(|z| z.norm()).sum();
        v.resize(size, Complex32::default());
        fft.process(&mut v);
        let (k, z) = v
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.norm().total_cmp(&b.1.norm()))
            .unwrap();
        let k = if k > size / 2 {
            k as f64 - size as f64
        } else {
            k as f64
        };
        (z.norm() / norm.max(1e-30), k / size as f64, z.arg() as f64)
    };
    let (order, (coherence, cyc, arg)) = [2u32, 4, 8]
        .iter()
        .map(|&m| (m, coh(m)))
        .find(|(_, c)| c.0 > 0.12)
        .unwrap_or((4, coh(4)));
    let turn = TAU * cyc / order as f64;
    // s^order is real and positive at k·360/order degrees; QPSK and 16QAM sit on the diagonals'
    // grid (45° on) and 8PSK at odd multiples of 22.5°, where `Constellation` has them.
    let phase = arg / order as f64
        - if order == 2 {
            0.0
        } else {
            std::f64::consts::PI / order as f64
        };
    let mut sym: Vec<Complex32> = s
        .iter()
        .enumerate()
        .map(|(k, z)| z * Complex32::from_polar(1.0, -(phase + turn * k as f64) as f32))
        .collect();
    let rms = (energy(&sym)).sqrt().max(1e-30);
    sym.iter_mut().for_each(|z| *z /= rms);
    let evm = |kind: usize| {
        let c = Constellation::new(kind);
        let e = sym
            .iter()
            .map(|&z| (z - c.points()[c.nearest(z)]).norm_sqr())
            .sum::<f32>()
            / sym.len() as f32;
        e.sqrt() * 100.0
    };
    let mut evms: Vec<(&'static str, usize, f32)> = match order {
        2 => vec![("BPSK", 0, evm(0))],
        4 => vec![("QPSK", 1, evm(1)), ("16QAM", 3, evm(3))],
        _ => vec![("8PSK", 2, evm(2))],
    };
    evms.sort_by(|a, b| a.2.total_cmp(&b.2));
    Some(PskFit {
        order,
        coherence,
        offset_hz: cyc / order as f64 * baud,
        symbols: sym,
        evm: evms,
        baud,
        t0,
        sps,
        phase,
        turn,
    })
}

/// (slope Hz/s, share of the time it holds) of a frequency that sweeps linearly.
fn chirp_fit(f: &[f32], rate: f64, obw: f64) -> Option<(f64, f32)> {
    let w = ((16.0 * rate / obw).round() as usize).clamp(4, (f.len() / 8).max(4));
    if f.len() < 4 * w {
        return None;
    }
    let fw = movavg(f, w);
    let mut slopes: Vec<f32> = (0..f.len() - w)
        .step_by((w / 2).max(1))
        .map(|k| ((fw[k + w] - fw[k]) as f64 * rate / w as f64) as f32)
        .collect();
    let all = slopes.clone();
    let m = quantile(&mut slopes, 0.5);
    let mut span = f.to_vec();
    let range = quantile(&mut span, 0.95) - quantile(&mut span, 0.05);
    // A real sweep covers the band and moves by a good part of it within the window.
    if (m.abs() as f64) * (w as f64 / rate) < 0.02 * obw || (range as f64) < 0.4 * obw {
        return None;
    }
    let share = all
        .iter()
        .filter(|&&s| (s - m).abs() < 0.25 * m.abs())
        .count() as f32
        / all.len() as f32;
    Some((m as f64, share))
}

/// The autocorrelation |R(τ)| / R(0) as a plot (ms, value), and an OFDM fit when a cyclic prefix
/// makes a peak at the useful symbol length: (carrier spacing Hz, guard fraction, carriers, peak).
#[allow(clippy::type_complexity)]
fn ofdm_fit(
    y: &[Complex32],
    rate: f64,
    obw: f64,
) -> (Vec<(f64, f32)>, Option<(f64, f64, usize, f32)>) {
    let n = y.len();
    if n < 1024 {
        return (Vec::new(), None);
    }
    let size = (2 * n).next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let (fwd, inv) = (
        planner.plan_fft_forward(size),
        planner.plan_fft_inverse(size),
    );
    let acf = |v: &[Complex32]| {
        let mut b = v.to_vec();
        b.resize(size, Complex32::default());
        fwd.process(&mut b);
        b.iter_mut()
            .for_each(|z| *z = Complex32::new(z.norm_sqr(), 0.0));
        inv.process(&mut b);
        b
    };
    let rr = acf(y);
    let r0 = rr[0].re.max(1e-30);
    let r: Vec<f32> = (0..n / 2)
        .map(|t| rr[t].norm() / r0 * n as f32 / (n - t) as f32)
        .collect();
    let k = (r.len() / 512).max(1);
    let curve: Vec<(f64, f32)> = r
        .chunks(k)
        .enumerate()
        .map(|(i, c)| {
            (
                (i * k) as f64 / rate * 1e3,
                c.iter().copied().fold(0.0, f32::max),
            )
        })
        .collect();
    let lo = ((4.0 * rate / obw).ceil() as usize).max(8);
    let hi = n / 4;
    if lo + 4 >= hi {
        return (curve, None);
    }
    let tau = (lo..hi).max_by(|&a, &b| r[a].total_cmp(&r[b])).unwrap();
    let peak = r[tau];
    let mut rest: Vec<f32> = r[lo..hi].to_vec();
    let med = quantile(&mut rest, 0.5);
    if peak < 5.0 * med || peak < 0.05 {
        return (curve, None);
    }
    let (a, b, c) = (r[tau - 1], r[tau], r[tau + 1]);
    let d = 0.5 * (a - c) / (a - 2.0 * b + c);
    let tau_f = tau as f64
        + if d.is_finite() {
            d.clamp(-0.5, 0.5) as f64
        } else {
            0.0
        };
    // The guard: the prefix correlation repeats once per whole symbol (useful part plus guard).
    let rot = Complex32::from_polar(1.0, -rr[tau].arg());
    let m: Vec<f32> = (0..n - tau)
        .map(|i| (y[i] * y[i + tau].conj() * rot).re)
        .collect();
    let mm = mean(&m);
    let mc: Vec<Complex32> = m.iter().map(|v| Complex32::new(v - mm, 0.0)).collect();
    let rm = acf(&mc);
    let (g_lo, g_hi) = (
        (tau as f64 * 1.02) as usize,
        ((tau as f64 * 1.5) as usize).min(n / 2),
    );
    let guard = (g_lo < g_hi)
        .then(|| {
            (g_lo..g_hi)
                .max_by(|&a, &b| rm[a].re.total_cmp(&rm[b].re))
                .unwrap()
        })
        .map_or(0.0, |ts| (ts as f64 - tau_f) / tau_f);
    let spacing = rate / tau_f;
    (
        curve,
        Some((
            spacing,
            guard.max(0.0),
            (obw / spacing).round() as usize,
            peak,
        )),
    )
}

#[cfg(test)]
mod tests;
