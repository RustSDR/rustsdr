//! Modulators for the transmitter: voice, a digital mode's audio or a keyed carrier made into a
//! complex baseband at a low working rate, which [`crate::siggen::Generator`] resamples to the IQ
//! rate. Each one knows how wide it is, so the transmit gate can check the whole signal.

use crate::filter::FftFilter;
use crate::{Resampler, bandpass_taps, lowpass_taps};
use num_complex::Complex32;
use std::f64::consts::TAU;
use std::sync::Arc;

/// Working rate of the narrow modes (AM, NFM, SSB, CW and the digital modes' audio).
pub const NARROW_RATE: f64 = 12_000.0;
/// Working rate of broadcast FM's multiplex (stereo reaches 53 kHz).
pub const MPX_RATE: f64 = 192_000.0;
/// Taps of the band-limiting filters.
const TAPS: usize = 1023;
/// Rise and fall of a keyed carrier (raised cosine).
pub const CW_EDGE_S: f64 = 5e-3;
/// Working rate of OOK frames: 10 µs steps.
pub const OOK_RATE: f64 = 100_000.0;
/// Rise and fall of an OOK mark (raised cosine): short beside a remote's 300 µs and longer pulses.
const OOK_EDGE_S: f64 = 40e-6;
/// Where a keyed carrier's sidebands fall 40 dB below its peak at 10 Hz resolution: 190 Hz measured
/// at 40–60 WPM, plus margin.
const CW_HALF_WIDTH_HZ: f64 = 250.0;

/// Past its corner a band-limiting filter passes nothing above −74 dB (Blackman: 5.5 / taps).
fn edge(rate: f64) -> f64 {
    5.5 * rate / TAPS as f64
}

/// A modulated signal at its working rate.
#[derive(Clone, PartialEq)]
pub struct Baseband {
    /// What it is, for messages: `nfm:talk.wav`.
    pub name: String,
    pub rate: f64,
    /// The complex envelope (AM, SSB, CW), or for FM the modulating signal in `re`, within ±1.
    pub samples: Arc<[Complex32]>,
    /// `Some`: FM, ±1 in `samples` swings the carrier this many Hz.
    pub fm_deviation_hz: Option<f64>,
    /// The signal lies within the centre ± this, Hz (40 dB down).
    pub half_width_hz: f64,
    /// The over-the-air transmit modes that may not send it.
    pub refused: Refused,
}

/// The over-the-air transmit modes that may not send a signal (TRANSMISSION.md's table, "What the
/// HackRF can send"); conducted mode takes every signal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Refused {
    /// Not for the licence-free SRD segments: the amateur modes, wide FM, spectrum painting.
    pub srd: bool,
    /// Not for the amateur bands: frames for your own devices.
    pub amateur: bool,
}

impl Refused {
    /// Broadcast test signals (DAB, DVB-T): into a cable or dummy load only.
    pub const CONDUCTED_ONLY: Self = Self { srd: true, amateur: true };

    /// Two signals sent together: each mode either refuses.
    pub fn or(self, other: Self) -> Self {
        Self { srd: self.srd || other.srd, amateur: self.amateur || other.amateur }
    }
}

impl std::fmt::Debug for Baseband {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({:.1} s)", self.name, self.duration_s())
    }
}

impl Baseband {
    pub fn duration_s(&self) -> f64 {
        self.samples.len() as f64 / self.rate
    }

    /// AM: `audio` at [`NARROW_RATE`] low-passed to `audio_hz`, 90 % modulation at its loudest.
    pub fn am(name: &str, audio: &[f32], audio_hz: f64) -> Self {
        let m = normalise(filter(audio, &lowpass(audio_hz, NARROW_RATE)).iter().map(|c| c.re).collect());
        let samples = m.iter().map(|m| Complex32::new(0.5 + 0.45 * m, 0.0)).collect();
        Self { name: name.into(), rate: NARROW_RATE, samples, fm_deviation_hz: None, half_width_hz: audio_hz + edge(NARROW_RATE), refused: Refused::default() }
    }

    /// FM: `audio` at `rate`, pre-emphasised with `tau_s` (0: none), low-passed to `audio_hz`, its
    /// loudest sample at `deviation_hz`.
    // shortcut: peak-normalised, no compressor or clipper; add one if speech comes out too quiet.
    pub fn fm(name: &str, audio: &[f32], rate: f64, deviation_hz: f64, audio_hz: f64, tau_s: f64) -> Self {
        let m = normalise(band(audio, rate, audio_hz, tau_s));
        Self::fm_of(name, m, rate, deviation_hz, audio_hz)
    }

    fn fm_of(name: &str, m: Vec<f32>, rate: f64, deviation_hz: f64, audio_hz: f64) -> Self {
        let samples = m.into_iter().map(|m| Complex32::new(m, 0.0)).collect();
        Self { name: name.into(), rate, samples, fm_deviation_hz: Some(deviation_hz), half_width_hz: fm_half_width(deviation_hz, audio_hz + edge(rate)), refused: Refused::default() }
    }

    /// Broadcast FM, 75 kHz deviation and 50 µs pre-emphasis, audio at [`MPX_RATE`]: mono, or stereo
    /// with the 19 kHz pilot when there is a right channel; with `rds` (PI, station name) an RDS
    /// subcarrier at 57 kHz, 5 % of the deviation, carrying the name in groups 0A.
    pub fn wfm(name: &str, left: &[f32], right: Option<&[f32]>, rds: Option<(u16, [u8; 8])>) -> Self {
        const DEV: f64 = 75e3;
        const AUDIO: f64 = 15e3;
        let rds = rds.map(|(pi, ps)| rds_subcarrier(pi, &ps, left.len()));
        let (programme, top) = match (right, &rds) {
            (None, None) => return Self::fm(name, left, MPX_RATE, DEV, AUDIO, 50e-6),
            (None, Some(_)) => (normalise(band(left, MPX_RATE, AUDIO, 50e-6)), AUDIO),
            (Some(right), _) => {
                let (l, r) = (band(left, MPX_RATE, AUDIO, 50e-6), band(right, MPX_RATE, AUDIO, 50e-6));
                let peak = l.iter().chain(&r).fold(1e-9f32, |p, s| p.max(s.abs()));
                // 90 % programme (sum plus the 38 kHz difference) and a 10 % pilot: never above full deviation.
                let mpx = l
                    .iter()
                    .zip(&r)
                    .enumerate()
                    .map(|(i, (l, r))| {
                        let th = TAU * 19e3 * i as f64 / MPX_RATE;
                        let (l, r) = (l / peak, r / peak);
                        0.9 * ((l + r) / 2.0 + (l - r) / 2.0 * (2.0 * th).sin() as f32) + 0.1 * th.sin() as f32
                    })
                    .collect();
                (mpx, 38e3 + AUDIO)
            }
        };
        let Some(rds) = rds else {
            return Self::fm_of(name, programme, MPX_RATE, DEV, top);
        };
        // The programme gives up the 5 % the subcarrier takes.
        let mpx = programme.iter().zip(&rds).map(|(p, r)| 0.95 * p + 0.05 * r).collect();
        Self::fm_of(name, mpx, MPX_RATE, DEV, RDS_HZ + RDS_HALF_HZ)
    }

    /// SSB: `audio` at [`NARROW_RATE`] between `lo` and `hi` Hz, above the carrier (USB) or below it.
    pub fn ssb(name: &str, audio: &[f32], lo: f64, hi: f64, upper: bool) -> Self {
        let r = NARROW_RATE;
        let taps = if upper { bandpass_taps(TAPS, lo / r, hi / r) } else { bandpass_taps(TAPS, -hi / r, -lo / r) };
        let x = filter(audio, &taps);
        let peak = x.iter().fold(1e-9f32, |p, s| p.max(s.norm()));
        let samples = x.iter().map(|s| s / peak).collect();
        Self { name: name.into(), rate: r, samples, fm_deviation_hz: None, half_width_hz: hi + edge(r), refused: Refused::default() }
    }

    /// OOK: the carrier keyed by `pulses_us` (µs: mark, gap, mark, …), as a remote control sends a
    /// frame, each edge a short raised cosine. Its width is the working rate's, past which the
    /// resampler passes nothing.
    pub fn ook(name: &str, pulses_us: &[u32]) -> Self {
        // Edges at the nearest sample to each pulse's start in time, so lengths never drift.
        let at = |us: u64| (us as f64 * 1e-6 * OOK_RATE).round() as usize;
        let mut t = 0u64;
        let on = pulses_us.iter().enumerate().flat_map(|(i, &us)| {
            let from = at(t);
            t += u64::from(us);
            std::iter::repeat_n(i % 2 == 0, at(t) - from)
        });
        let samples = shaped(on, OOK_EDGE_S, OOK_RATE).into_iter().map(|e| Complex32::new(e, 0.0)).collect();
        Self { name: name.into(), rate: OOK_RATE, samples, fm_deviation_hz: None, half_width_hz: OOK_RATE / 2.0, refused: Refused::default() }
    }

    /// CW: the carrier keyed by `text` at `wpm`.
    pub fn cw(name: &str, text: &str, wpm: f64) -> Self {
        let samples = keyed(text, wpm, NARROW_RATE).into_iter().map(|e| Complex32::new(e, 0.0)).collect();
        Self { name: name.into(), rate: NARROW_RATE, samples, fm_deviation_hz: None, half_width_hz: CW_HALF_WIDTH_HZ, refused: Refused::default() }
    }
}

/// Voice from a live source such as a microphone, modulated as it comes and resampled to the IQ
/// rate: the filters and widths of [`Baseband::am`], [`Baseband::fm`] and [`Baseband::ssb`], at a
/// fixed gain with a clipper in place of their peak normalising (the loudest sound is not known
/// ahead). Full-scale input swings the carrier fully.
// shortcut: no compressor or microphone gain; add one if quiet microphones come out too weak.
pub struct Live {
    mode: LiveMode,
    to_work: Resampler,
    filter: FftFilter,
    /// Pre-emphasis coefficient (0: none) and the last input.
    pre: (f32, f32),
    up: (Resampler, Resampler),
    /// FM: radians per IQ sample at full swing, and the phase.
    step: f64,
    phase: f64,
    /// The signal lies within the centre ± this, Hz (40 dB down).
    pub half_width_hz: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum LiveMode {
    Am,
    Fm,
    Ssb,
}

impl Live {
    fn new(mode: LiveMode, audio_rate: f64, iq_rate: f64, rate: f64, taps: &[Complex32], half_width_hz: f64) -> Self {
        Self {
            mode,
            to_work: Resampler::new(audio_rate, rate),
            filter: FftFilter::new(taps),
            pre: (0.0, 0.0),
            up: (Resampler::new(rate, iq_rate), Resampler::new(rate, iq_rate)),
            step: 0.0,
            phase: 0.0,
            half_width_hz,
        }
    }

    /// AM as [`Baseband::am`]: audio at `audio_rate` low-passed to `audio_hz`, 90 % at full scale.
    pub fn am(audio_rate: f64, iq_rate: f64, audio_hz: f64) -> Self {
        Self::new(LiveMode::Am, audio_rate, iq_rate, NARROW_RATE, &lowpass(audio_hz, NARROW_RATE), audio_hz + edge(NARROW_RATE))
    }

    /// FM as [`Baseband::fm`] at the working `rate` (pre-emphasis `tau_s`, then the clipper, then the
    /// low-pass at `audio_hz`), full scale at `deviation_hz`.
    pub fn fm(audio_rate: f64, iq_rate: f64, rate: f64, deviation_hz: f64, audio_hz: f64, tau_s: f64) -> Self {
        let mut l = Self::new(LiveMode::Fm, audio_rate, iq_rate, rate, &lowpass(audio_hz, rate), fm_half_width(deviation_hz, audio_hz + edge(rate)));
        if tau_s > 0.0 {
            l.pre.0 = (1.0 - (-1.0 / (rate * tau_s)).exp()) as f32;
        }
        l.step = TAU * deviation_hz / iq_rate;
        l
    }

    /// SSB as [`Baseband::ssb`]: `lo`–`hi` Hz above the carrier (USB) or below it.
    pub fn ssb(audio_rate: f64, iq_rate: f64, lo: f64, hi: f64, upper: bool) -> Self {
        let r = NARROW_RATE;
        let taps = if upper { bandpass_taps(TAPS, lo / r, hi / r) } else { bandpass_taps(TAPS, -hi / r, -lo / r) };
        Self::new(LiveMode::Ssb, audio_rate, iq_rate, r, &taps, hi + edge(r))
    }

    /// Modulates `audio` (at the audio rate, ±1 full scale) and appends its IQ, peak `level`, to
    /// `out`. The filters hold back a little, so the IQ comes a block behind the audio.
    pub fn push(&mut self, audio: &[f32], level: f32, out: &mut Vec<Complex32>) {
        let mut work = Vec::new();
        self.to_work.process(audio, &mut work);
        let (a, prev) = &mut self.pre;
        let clipped: Vec<Complex32> = work
            .into_iter()
            .map(|mut s| {
                if *a > 0.0 {
                    (s, *prev) = (*prev + (s - *prev) / *a, s);
                }
                Complex32::new(s.clamp(-1.0, 1.0), 0.0)
            })
            .collect();
        let mut filtered = Vec::new();
        self.filter.process(&clipped, &mut filtered);
        // The filters may overshoot the clipper a little: FM and SSB keep 10 % in hand.
        let (re, im): (Vec<f32>, Vec<f32>) = filtered
            .iter()
            .map(|c| match self.mode {
                LiveMode::Am => (0.5 + 0.45 * c.re, 0.0),
                LiveMode::Fm => (0.9 * c.re, 0.0),
                // A one-sided filter keeps half of a real tone's amplitude.
                LiveMode::Ssb => (1.8 * c.re, 1.8 * c.im),
            })
            .unzip();
        let (mut i, mut q) = (Vec::new(), Vec::new());
        self.up.0.process(&re, &mut i);
        if self.mode == LiveMode::Fm {
            for m in i {
                self.phase = (self.phase + self.step * f64::from(m)) % TAU;
                out.push(Complex32::from_polar(level, self.phase as f32));
            }
            return;
        }
        self.up.1.process(&im, &mut q);
        out.extend(i.into_iter().zip(q).map(|(i, q)| {
            let c = Complex32::new(i, q);
            c / c.norm().max(1.0) * level
        }));
    }
}

/// RDS: the subcarrier, and the half-width its biphase data is held to (IEC 62106: 2.4 kHz).
const RDS_HZ: f64 = 57e3;
const RDS_HALF_HZ: f64 = 2.4e3;

/// `n` samples at [`MPX_RATE`] of an RDS subcarrier (peak about 1) sending groups 0A with `pi` and
/// the station name `ps` over and over, band-limited to 57 ± 2.4 kHz.
fn rds_subcarrier(pi: u16, ps: &[u8; 8], n: usize) -> Vec<f32> {
    // 104 bits a group at 1187.5 bit/s; one group more than the length, for the filter's tail.
    let groups = (n as f64 / MPX_RATE * 1187.5 / 104.0).ceil() as usize + 1;
    // Block B: group 0A, segment 0–3; block C: no alternative frequencies.
    let g: Vec<[u16; 4]> = (0..4u16).cycle().take(groups).map(|s| [pi, s, 0xE0CD, u16::from_be_bytes([ps[2 * s as usize], ps[2 * s as usize + 1]])]).collect();
    let chips = crate::rds::modulate(&g, MPX_RATE, 1.0);
    let taps = bandpass_taps(TAPS, (RDS_HZ - RDS_HALF_HZ) / MPX_RATE, (RDS_HZ + RDS_HALF_HZ) / MPX_RATE);
    // One-sided taps keep the positive half of the real signal: twice its real part is all of it.
    let mut x: Vec<f32> = filter(&chips, &taps).iter().map(|c| 2.0 * c.re).collect();
    x.resize(n, 0.0);
    normalise(x)
}

/// The key-down envelope (0–1) of `text` at `wpm`, each edge a [`CW_EDGE_S`] raised cosine.
pub fn keyed(text: &str, wpm: f64, rate: f64) -> Vec<f32> {
    shaped(crate::cw::keying(&text.to_uppercase(), wpm, rate), CW_EDGE_S, rate)
}

/// An on/off key, one value a sample, as an envelope (0–1) whose edges are `edge_s` raised cosines,
/// each starting where the key changes.
fn shaped(on: impl IntoIterator<Item = bool>, edge_s: f64, rate: f64) -> Vec<f32> {
    let step = 1.0 / (edge_s * rate);
    let mut p = 0.0f64;
    on.into_iter()
        .map(|on| {
            p = if on { (p + step).min(1.0) } else { (p - step).max(0.0) };
            (0.5 - 0.5 * (std::f64::consts::PI * p).cos()) as f32
        })
        .collect()
}

/// `text` in Morse as a `tone_hz` audio tone at `rate`, peak `level`: a CW identification to add
/// after a mode's audio.
pub fn cw_audio(text: &str, wpm: f64, tone_hz: f64, rate: f64, level: f32) -> Vec<f32> {
    keyed(text, wpm, rate).into_iter().enumerate().map(|(i, e)| e * level * (TAU * tone_hz * i as f64 / rate).sin() as f32).collect()
}

/// `x` at `from` S/s resampled to `to`, the same length in time.
pub fn resample(x: &[f32], from: f64, to: f64) -> Vec<f32> {
    let mut r = Resampler::new(from, to);
    let mut out = Vec::new();
    r.process(x, &mut out);
    // The kernel's right half needs samples past the end.
    r.process(&[0.0; 64], &mut out);
    out.truncate((x.len() as f64 * to / from).round() as usize);
    out
}

/// A tone per sample (Hz) at `rate` as phase-continuous audio, peak 1.
pub fn tones(freq: impl IntoIterator<Item = f64>, rate: f64) -> Vec<f32> {
    let mut ph = 0.0f64;
    freq.into_iter()
        .map(|f| {
            ph = (ph + TAU * f / rate) % TAU;
            ph.sin() as f32
        })
        .collect()
}

/// FM's half-width 40 dB down: the worst case over sine modulation at full `deviation_hz` with any
/// tone up to `audio_hz` (Bessel sidebands; Carson's rule is only the 98 % power width).
pub fn fm_half_width(deviation_hz: f64, audio_hz: f64) -> f64 {
    (1..=200)
        .map(|k| {
            let f = audio_hz * k as f64 / 200.0;
            let j = bessel_j(deviation_hz / f, (deviation_hz / f) as usize + 60);
            let peak = j.iter().fold(0.0f64, |p, v| p.max(v.abs()));
            // Power 40 dB down is amplitude 1 %.
            f * j.iter().rposition(|v| v.abs() >= 0.01 * peak).unwrap_or(0) as f64
        })
        .fold(0.0, f64::max)
}

/// J₀(x) … Jₙ(x) by Miller's backward recurrence, normalised by J₀ + 2(J₂ + J₄ + …) = 1.
fn bessel_j(x: f64, n: usize) -> Vec<f64> {
    if x == 0.0 {
        return (0..=n).map(|k| (k == 0) as u8 as f64).collect();
    }
    let m = 2 * ((n + x as usize + 30) / 2);
    let mut j = vec![0.0; m + 2];
    j[m] = 1e-30;
    for k in (1..=m).rev() {
        j[k - 1] = 2.0 * k as f64 / x * j[k] - j[k + 1];
        if j[k - 1].abs() > 1e250 {
            j.iter_mut().for_each(|v| *v *= 1e-250);
        }
    }
    let norm = j[0] + 2.0 * j.iter().skip(2).step_by(2).sum::<f64>();
    j.truncate(n + 1);
    j.iter().map(|v| v / norm).collect()
}

/// Pre-emphasis (the exact inverse of [`crate::audio::Deemphasis`]) then a low-pass at `audio_hz`.
fn band(audio: &[f32], rate: f64, audio_hz: f64, tau_s: f64) -> Vec<f32> {
    let mut x = audio.to_vec();
    if tau_s > 0.0 {
        let a = (1.0 - (-1.0 / (rate * tau_s)).exp()) as f32;
        let mut prev = 0.0;
        for s in &mut x {
            (*s, prev) = (prev + (*s - prev) / a, *s);
        }
    }
    filter(&x, &lowpass(audio_hz, rate)).iter().map(|c| c.re).collect()
}

fn lowpass(hz: f64, rate: f64) -> Vec<Complex32> {
    lowpass_taps(TAPS, hz / rate).into_iter().map(|t| Complex32::new(t, 0.0)).collect()
}

/// `x` through the linear-phase `taps`, delay removed: the same length out.
fn filter(x: &[f32], taps: &[Complex32]) -> Vec<Complex32> {
    let mut f = FftFilter::new(taps);
    let mut out = Vec::new();
    let input: Vec<Complex32> = x.iter().map(|&s| Complex32::new(s, 0.0)).collect();
    f.process(&input, &mut out);
    // Zeros push the last samples (and the filter's own block) through.
    f.process(&vec![Complex32::default(); 4 * taps.len() + 64], &mut out);
    out.drain(..(taps.len() - 1) / 2);
    out.truncate(x.len());
    out
}

fn normalise(mut x: Vec<f32>) -> Vec<f32> {
    let peak = x.iter().fold(1e-9f32, |p, s| p.max(s.abs()));
    x.iter_mut().for_each(|s| *s /= peak);
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bessel_matches_tables() {
        // J0(1), J1(1), J2(1); J0(2.405) is near its first zero; J5(5).
        let j = bessel_j(1.0, 2);
        assert!((j[0] - 0.765_197_7).abs() < 1e-6 && (j[1] - 0.440_050_6).abs() < 1e-6 && (j[2] - 0.114_903_5).abs() < 1e-6, "{j:?}");
        assert!(bessel_j(2.404_825_6, 0)[0].abs() < 1e-6);
        assert!((bessel_j(5.0, 5)[5] - 0.261_140_5).abs() < 1e-6);
        assert!(bessel_j(400.0, 500).iter().all(|v| v.is_finite()));
    }

    #[test]
    fn fm_width_grows_past_carson() {
        // 2.5 kHz deviation, 3 kHz audio: Carson's 5.5 kHz is not 40 dB down; the third sideband
        // of a 3 kHz tone (9 kHz) still is above it.
        let w = fm_half_width(2500.0, 3000.0);
        assert!((9000.0..12_000.0).contains(&w), "{w}");
        assert!(fm_half_width(75e3, 15e3) > 75e3 + 15e3);
    }

    #[test]
    fn resample_keeps_length_and_tone() {
        let x = tones(std::iter::repeat_n(1000.0, 48_000), 48_000.0);
        let y = resample(&x, 48_000.0, NARROW_RATE);
        assert_eq!(y.len(), 12_000);
        // Full level up to the end: the kernel's tail was pushed through.
        let peak = |s: &[f32]| s.iter().fold(0.0f32, |p, v| p.max(v.abs()));
        assert!((peak(&y[100..200]) - 1.0).abs() < 0.02 && (peak(&y[11_980..]) - 1.0).abs() < 0.02);
    }

    #[test]
    fn keyed_edges_are_raised_cosines() {
        let e = keyed("E", 20.0, NARROW_RATE);
        let rise = (CW_EDGE_S * NARROW_RATE) as usize;
        assert!(e[0] < 0.01);
        assert!((e[rise / 2 - 1] - 0.5).abs() < 0.02 && e[rise] > 0.999, "{} {}", e[rise / 2], e[rise]);
        assert!(e.iter().all(|v| (0.0..=1.0).contains(v)));
        assert_eq!(*e.last().unwrap(), 0.0);
    }
}
