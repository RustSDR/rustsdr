//! The whitened low-band spectrogram: a high-resolution STFT of 40–450 Hz with each frequency bin's
//! running median taken off, so mains hum and steady machinery flatten and only changing tones (an
//! aircraft sweeping past) stand out.
// Ported from dopplertrack (audio.py), Copyright (c) 2026 MacCallister Higgins, MIT License (notice in lib.rs).

use rustfft::FftPlanner;
use rustfft::num_complex::Complex32;

/// Audio is resampled to this rate first: the band ends at 450 Hz.
pub const RATE: f64 = 4000.0;

#[derive(Clone, Debug)]
pub struct SpecParams {
    /// FFT length at [`RATE`] (8192: 0.49 Hz bins, 2 s windows).
    pub nperseg: usize,
    pub hop_s: f64,
    pub fmin: f64,
    pub fmax: f64,
    /// Running-median window of the whitening, s; None for one median over the whole recording.
    pub whiten_window_s: Option<f64>,
}

impl Default for SpecParams {
    fn default() -> Self {
        Self { nperseg: 8192, hop_s: 0.25, fmin: 40.0, fmax: 450.0, whiten_window_s: Some(600.0) }
    }
}

/// Whitened power in dB above each bin's median, frame-major: `s[ti * nf + fi]` is the frame at
/// `t0 + ti·dt` (centre time, s from the recording's start) and the bin at `f0 + fi·df` Hz.
#[derive(Clone, Debug, PartialEq)]
pub struct Spectrogram {
    pub t0: f64,
    pub dt: f64,
    pub f0: f64,
    pub df: f64,
    pub nt: usize,
    pub nf: usize,
    pub s: Vec<f32>,
}

impl Spectrogram {
    pub fn t(&self, i: usize) -> f64 {
        self.t0 + i as f64 * self.dt
    }

    pub fn f(&self, j: usize) -> f64 {
        self.f0 + j as f64 * self.df
    }

    pub fn t_last(&self) -> f64 {
        self.t(self.nt.saturating_sub(1))
    }

    pub fn f_last(&self) -> f64 {
        self.f(self.nf.saturating_sub(1))
    }

    pub fn frame(&self, i: usize) -> &[f32] {
        &self.s[i * self.nf..(i + 1) * self.nf]
    }

    /// Bilinear sample at (t, f); 0 outside the grid or for NaN.
    pub fn sample(&self, t: f64, f: f64) -> f32 {
        let ti = (t - self.t0) / self.dt;
        let fi = (f - self.f0) / self.df;
        if !(ti >= 0.0 && ti <= (self.nt - 1) as f64 && fi >= 0.0 && fi <= (self.nf - 1) as f64) {
            return 0.0;
        }
        let (i0, j0) = (ti as usize, fi as usize);
        let (i1, j1) = ((i0 + 1).min(self.nt - 1), (j0 + 1).min(self.nf - 1));
        let (wt, wf) = ((ti - i0 as f64) as f32, (fi - j0 as f64) as f32);
        let at = |i: usize, j: usize| self.s[i * self.nf + j];
        at(i0, j0) * (1.0 - wt) * (1.0 - wf) + at(i1, j0) * wt * (1.0 - wf) + at(i0, j1) * (1.0 - wt) * wf + at(i1, j1) * wt * wf
    }

    /// The window sampled at times `tq` (bins unchanged): `tq.len() × nf`, 0 outside. A curve's
    /// samples at those times then only need a linear interpolation along frequency ([`Self::row_at`]).
    pub fn time_sampled(&self, tq: &[f64]) -> Vec<f32> {
        let mut out = vec![0.0; tq.len() * self.nf];
        for (k, &t) in tq.iter().enumerate() {
            let ti = (t - self.t0) / self.dt;
            if !(ti >= 0.0 && ti <= (self.nt - 1) as f64) {
                continue;
            }
            let i0 = ti as usize;
            let i1 = (i0 + 1).min(self.nt - 1);
            let w = (ti - i0 as f64) as f32;
            let (a, b) = (self.frame(i0), self.frame(i1));
            for (o, (x, y)) in out[k * self.nf..(k + 1) * self.nf].iter_mut().zip(a.iter().zip(b)) {
                *o = x * (1.0 - w) + y * w;
            }
        }
        out
    }

    /// Linear interpolation of one time-sampled row at frequency `f`; 0 outside or for NaN.
    #[inline]
    pub fn row_at(&self, row: &[f32], f: f64) -> f32 {
        let fi = (f - self.f0) / self.df;
        if !(fi >= 0.0 && fi <= (self.nf - 1) as f64) {
            return 0.0;
        }
        let j0 = fi as usize;
        let j1 = (j0 + 1).min(self.nf - 1);
        let w = (fi - j0 as f64) as f32;
        row[j0] * (1.0 - w) + row[j1] * w
    }

    /// Frames with t0 ≤ t ≤ t1 and bins with f0 ≤ f ≤ f1.
    pub fn crop(&self, t0: f64, t1: f64, f0: f64, f1: f64) -> Spectrogram {
        let range = |a: f64, b: f64, start: f64, step: f64, n: usize| {
            let lo = ((a - start) / step).ceil().max(0.0) as usize;
            let hi = (((b - start) / step).floor() + 1.0).clamp(0.0, n as f64) as usize;
            lo.min(hi)..hi
        };
        let ti = range(t0, t1, self.t0, self.dt, self.nt);
        let fi = range(f0, f1, self.f0, self.df, self.nf);
        let mut s = Vec::with_capacity(ti.len() * fi.len());
        for i in ti.clone() {
            s.extend_from_slice(&self.frame(i)[fi.clone()]);
        }
        Spectrogram { t0: self.t(ti.start), dt: self.dt, f0: self.f(fi.start), df: self.df, nt: ti.len(), nf: fi.len(), s }
    }

    /// Takes off the tones that are steady over this window (each bin's median), clipped at `floor`.
    pub fn local_whiten(&self, floor: f32) -> Spectrogram {
        let mut out = self.clone();
        let mut col = vec![0.0f32; self.nt];
        for j in 0..self.nf {
            col.iter_mut().enumerate().for_each(|(i, c)| *c = self.s[i * self.nf + j]);
            let m = crate::median(&mut col);
            for i in 0..self.nt {
                let v = &mut out.s[i * self.nf + j];
                *v = (*v - m).max(floor);
            }
        }
        out
    }

    /// A small binary file: magic, t0, dt, f0, df, nt, nf, then the values (little endian).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = MAGIC.to_vec();
        for x in [self.t0, self.dt, self.f0, self.df] {
            b.extend_from_slice(&x.to_le_bytes());
        }
        b.extend_from_slice(&(self.nt as u64).to_le_bytes());
        b.extend_from_slice(&(self.nf as u64).to_le_bytes());
        self.s.iter().for_each(|v| b.extend_from_slice(&v.to_le_bytes()));
        b
    }

    pub fn from_bytes(b: &[u8]) -> Result<Spectrogram, String> {
        let bad = || "not a flyover spectrogram file".to_string();
        let rest = b.strip_prefix(MAGIC).ok_or_else(bad)?;
        if rest.len() < 48 {
            return Err(bad());
        }
        let f = |k: usize| f64::from_le_bytes(rest[k * 8..k * 8 + 8].try_into().unwrap());
        let u = |k: usize| u64::from_le_bytes(rest[k * 8..k * 8 + 8].try_into().unwrap()) as usize;
        let (nt, nf) = (u(4), u(5));
        let data = &rest[48..];
        if nt.checked_mul(nf).and_then(|n| n.checked_mul(4)) != Some(data.len()) || nt < 2 || nf < 2 {
            return Err(bad());
        }
        let s = data.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect();
        Ok(Spectrogram { t0: f(0), dt: f(1), f0: f(2), df: f(3), nt, nf, s })
    }
}

const MAGIC: &[u8] = b"RSDRFLY1";

/// Mono PCM at any rate to a whitened spectrogram of the low band (resampled to [`RATE`] first).
pub fn compute(x: &[f32], sample_rate: f64, p: &SpecParams) -> Result<Spectrogram, String> {
    let resampled;
    let x = if (sample_rate - RATE).abs() > 1e-6 {
        let mut r = sdr_dsp::resample::Resampler::new(sample_rate, RATE);
        let mut out = Vec::with_capacity((x.len() as f64 * RATE / sample_rate) as usize + 16);
        x.chunks(1 << 20).for_each(|c| r.process(c, &mut out));
        resampled = out;
        &resampled[..]
    } else {
        x
    };
    let sr = RATE;
    let n = p.nperseg;
    let hop = ((p.hop_s * sr).round() as usize).max(1);
    if x.len() < n + hop {
        return Err(format!("the recording is too short: at least {:.0} s are needed", (n + hop) as f64 / sr));
    }
    let nt = (x.len() - n) / hop + 1;
    let df = sr / n as f64;
    let j0 = (p.fmin / df).ceil() as usize;
    let j1 = ((p.fmax / df).floor() as usize).min(n / 2);
    if j1 <= j0 + 1 {
        return Err("empty frequency band".into());
    }
    let nf = j1 - j0 + 1;
    let win = sdr_dsp::spectrum::hann(n);
    let fft = FftPlanner::new().plan_fft_forward(n);
    let mut buf = vec![Complex32::default(); n];
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut s = Vec::with_capacity(nt * nf);
    for k in 0..nt {
        for (b, (v, w)) in buf.iter_mut().zip(x[k * hop..k * hop + n].iter().zip(&win)) {
            *b = Complex32::new(v * w, 0.0);
        }
        fft.process_with_scratch(&mut buf, &mut scratch);
        s.extend(buf[j0..=j1].iter().map(|z| 10.0 * (z.norm_sqr() as f64 + 1e-20).log10() as f32));
    }
    let mut sp = Spectrogram { t0: n as f64 / 2.0 / sr, dt: hop as f64 / sr, f0: j0 as f64 * df, df, nt, nf, s };
    whiten(&mut sp, p.whiten_window_s);
    Ok(sp)
}

/// Each bin minus its median: one over the whole recording, or block medians over `window_s`
/// blended linearly between block centres (cheap, and adequate for slow drifts).
fn whiten(sp: &mut Spectrogram, window_s: Option<f64>) {
    let (nt, nf) = (sp.nt, sp.nf);
    let w = window_s.map_or(usize::MAX, |w| ((w / sp.dt) as usize).max(1));
    let blocks: Vec<(usize, usize)> = if w >= nt { vec![(0, nt)] } else { (0..nt.div_ceil(w)).map(|b| (b * w, ((b + 1) * w).min(nt))).collect() };
    let centres: Vec<f64> = blocks.iter().map(|&(a, b)| (a + b) as f64 / 2.0).collect();
    let mut col = Vec::with_capacity(w.min(nt));
    for j in 0..nf {
        let meds: Vec<f64> = blocks
            .iter()
            .map(|&(a, b)| {
                col.clear();
                col.extend((a..b).map(|i| sp.s[i * nf + j]));
                crate::median(&mut col) as f64
            })
            .collect();
        for i in 0..nt {
            let m = if meds.len() == 1 {
                meds[0]
            } else {
                // np.interp: clamped to the first and last block outside the centres
                crate::doppler::interp((i as f64).clamp(centres[0], centres[centres.len() - 1]), &centres, &meds)
            };
            sp.s[i * nf + j] -= m as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_stands_out_and_hum_flattens() {
        let sr = 8000.0;
        let x: Vec<f32> = (0..(sr as usize * 120))
            .map(|i| {
                let t = i as f64 / sr;
                let hum = (std::f64::consts::TAU * 60.0 * t).sin();
                let tone = if t > 90.0 { 0.1 * (std::f64::consts::TAU * 200.0 * t).sin() } else { 0.0 };
                (hum + tone) as f32
            })
            .collect();
        let sp = compute(&x, sr, &SpecParams { whiten_window_s: None, ..Default::default() }).unwrap();
        assert!((sp.df - 4000.0 / 8192.0).abs() < 1e-12 && sp.f0 >= 40.0 && sp.f_last() <= 450.0);
        assert!(sp.sample(30.0, 60.0).abs() < 1.0, "steady hum whitened away");
        assert!(sp.sample(105.0, 200.0) > 20.0, "the new tone stands out: {}", sp.sample(105.0, 200.0));
        let back = Spectrogram::from_bytes(&sp.to_bytes()).unwrap();
        assert_eq!(back, sp);
        assert!(Spectrogram::from_bytes(b"RSDRFLY1short").is_err());
        let c = sp.crop(10.0, 20.0, 100.0, 120.0);
        assert!(c.t0 >= 10.0 && c.t_last() <= 20.0 && c.f0 >= 100.0 && c.f_last() <= 120.0);
        assert!((c.sample(15.0, 110.0) - sp.sample(15.0, 110.0)).abs() < 1e-3);
    }
}
