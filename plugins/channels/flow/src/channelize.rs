//! Channel filters for wide inputs: the frequency-translating FFT filter (shift, fast-convolution
//! low-pass, keep one in N) and the polyphase channelizer (N equal channels at once, each at the
//! N-th of the rate).

use crate::blocks::Block;
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use sdr_dsp::filter::FftFilter;
use sdr_dsp::{Nco, lowpass_taps};
use sdr_plugin_api::ChannelOutput;
use std::sync::Arc;

type Made = Result<(Box<dyn Block>, f64), String>;

/// The most channels a channelizer splits into (its outputs).
pub const MAX_CHANNELS: usize = 32;

/// A channelizer's channel count, from its parameters.
pub fn channels(spec: &BlockSpec) -> usize {
    (spec.num("channels") as usize).clamp(2, MAX_CHANNELS)
}

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let n = |k: &str| spec.num(k);
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "fft_xlating" => {
            let factor = (n("factor") as usize).clamp(1, 1_000);
            let taps = (n("taps") as usize).clamp(9, 16_383) | 1;
            let t: Vec<Complex32> = lowpass_taps(taps, (n("cutoff_hz") / rate).min(0.5)).into_iter().map(|t| Complex32::new(t, 0.0)).collect();
            let x = Xlating { nco: Nco::new(n("freq_hz"), rate), fft: FftFilter::new(&t), factor, phase: 0, buf: Vec::new(), out: Vec::new() };
            (Box::new(x), rate / factor as f64)
        }
        "channelizer" => {
            let m = channels(spec);
            let k = (n("taps") as usize).clamp(2, 64);
            // A low-pass to the channel's edge, split into the M branches of the polyphase bank.
            let h = lowpass_taps(m * k, 0.5 / m as f64);
            let ifft = FftPlanner::new().plan_fft_inverse(m);
            let c = Channelizer { m, h, hist: vec![Complex32::default(); m * k], at: 0, fill: 0, u: vec![Complex32::default(); m], ifft };
            (Box::new(c), rate / m as f64)
        }
        _ => return crate::cpm::make(spec, rate),
    };
    Ok(b)
}

struct Xlating {
    nco: Nco,
    fft: FftFilter,
    factor: usize,
    phase: usize,
    buf: Vec<Complex32>,
    out: Vec<Complex32>,
}
impl Block for Xlating {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.buf.clear();
        self.buf.extend_from_slice(&ins[0].c);
        self.nco.mix(&mut self.buf);
        self.out.clear();
        self.fft.process(&self.buf, &mut self.out);
        for &s in &self.out {
            if self.phase == 0 {
                outs[0].c.push(s);
            }
            self.phase = (self.phase + 1) % self.factor;
        }
    }
}

/// Critically sampled polyphase filter bank: every M input samples, branch p sums
/// h[rM + p]·x[n − rM − p] over r, and an M-point inverse FFT of the branches gives channel k
/// (centred on k·rate/M; the upper half are the negative frequencies) for each k.
struct Channelizer {
    m: usize,
    h: Vec<f32>,
    /// The last M·K samples, a ring; `at` is where the next goes.
    hist: Vec<Complex32>,
    at: usize,
    /// Samples since the last output.
    fill: usize,
    u: Vec<Complex32>,
    ifft: Arc<dyn Fft<f32>>,
}
impl Block for Channelizer {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let len = self.hist.len();
        for &s in &ins[0].c {
            self.hist[self.at] = s;
            let newest = self.at;
            self.at = (self.at + 1) % len;
            self.fill += 1;
            if self.fill < self.m {
                continue;
            }
            self.fill = 0;
            for (p, u) in self.u.iter_mut().enumerate() {
                *u = (0..len / self.m).map(|r| self.h[r * self.m + p] * self.hist[(newest + len - r * self.m - p) % len]).sum();
            }
            self.ifft.process(&mut self.u);
            for (o, &y) in outs.iter_mut().zip(&self.u) {
                o.c.push(y);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{cplx, runs};
    use crate::{Buf, Flow, Graph, blocks};
    use num_complex::Complex32;
    use sdr_plugin_api::ChannelOutput;
    use serde_json::json;
    use std::f32::consts::TAU;

    fn tone(f: f32, rate: f32, n: usize) -> Vec<Complex32> {
        (0..n).map(|i| Complex32::from_polar(1.0, TAU * f * i as f32 / rate)).collect()
    }

    fn power(x: &[Complex32]) -> f32 {
        x.iter().map(|s| s.norm_sqr()).sum::<f32>() / x.len().max(1) as f32
    }

    #[test]
    fn fft_xlating_picks_the_channel_and_drops_the_rest() {
        let rate = 96_000.0;
        let p = json!({ "freq_hz": 10_000, "cutoff_hz": 2_000, "factor": 4, "taps": 255 });
        let (_, out_rate) = blocks::make(&crate::tests::spec("fft_xlating", p.clone()), rate as f64).unwrap();
        assert_eq!(out_rate, 24_000.0);
        let wanted = runs("fft_xlating", p.clone(), rate as f64, &[&[cplx(&tone(10_300.0, rate, 48_000))]]).remove(0).remove(0).c;
        assert!((11_000..13_000).contains(&wanted.len()), "{}", wanted.len());
        let tail = &wanted[1_000..];
        assert!((power(tail) - 1.0).abs() < 0.05, "{}", power(tail));
        // It sits at 300 Hz now: a quarter turn every 20 samples at 24 kS/s.
        let turn = (tail[20] * tail[0].conj()).arg();
        assert!((turn - TAU * 300.0 * 20.0 / 24_000.0).abs() < 0.05, "{turn}");
        let other = runs("fft_xlating", p, rate as f64, &[&[cplx(&tone(-20_000.0, rate, 48_000))]]).remove(0).remove(0).c;
        assert!(power(&other[1_000..]) < 1e-5, "{}", power(&other[1_000..]));
    }

    #[test]
    fn channelizer_splits_into_channels() {
        let rate = 80_000.0;
        let (m, n) = (8, 40_000);
        // Channel 1 (+10 kHz) and channel 6 (−20 kHz), each 1 kHz off its centre.
        let x: Vec<Complex32> = tone(11_000.0, rate, n).iter().zip(tone(-19_000.0, rate, n)).map(|(a, b)| a + b * 0.5).collect();
        let spec = crate::tests::spec("channelizer", json!({ "channels": m }));
        assert_eq!(crate::ports(&spec).1.len(), m);
        let (mut b, out_rate) = blocks::make(&spec, rate as f64).unwrap();
        assert_eq!(out_rate, 10_000.0);
        let mut outs: Vec<Buf> = (0..m).map(|_| Buf::default()).collect();
        for c in x.chunks(999) {
            b.work(&[], &[&cplx(c)], &mut outs, &mut ChannelOutput::default());
        }
        let p: Vec<f32> = outs.iter().map(|o| power(&o.c[100..])).collect();
        assert!(outs.iter().all(|o| o.c.len() == n / m));
        assert!((p[1] - 1.0).abs() < 0.05 && (p[6] - 0.25).abs() < 0.02, "{p:?}");
        assert!([0, 2, 3, 4, 5, 7].iter().all(|&k| p[k] < 1e-3), "{p:?}");
        // Channel 1's tone is 1 kHz above its centre.
        let o = &outs[1].c;
        let turn = (o[201] * o[200].conj()).arg();
        assert!((turn - TAU * 1_000.0 / 10_000.0).abs() < 0.02, "{turn}");
    }

    #[test]
    fn channelizer_bad_wiring_and_counts() {
        // An output it does not have is refused; a channel count out of range is clamped.
        let g: Graph = serde_json::from_value(json!({
            "blocks": [{ "id": "iq", "kind": "iq_in" }, { "id": "ch", "kind": "channelizer", "params": { "channels": 4 } }, { "id": "s", "kind": "spectrum" }],
            "edges": [["iq", 0, "ch", 0], ["ch", 4, "s", 0]]
        }))
        .unwrap();
        assert!(crate::check(&g).unwrap_err().contains("no such port"));
        let mut ok = g.clone();
        ok.edges[1].1 = 3;
        assert!(Flow::new(ok, 48e3).is_ok());
        assert_eq!(crate::ports(&crate::tests::spec("channelizer", json!({ "channels": 1000 }))).1.len(), super::MAX_CHANNELS);
        assert_eq!(crate::ports(&crate::tests::spec("channelizer", json!({ "channels": 0 }))).1.len(), 2);
    }
}
