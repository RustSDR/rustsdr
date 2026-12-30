//! A generic OFDM receiver: symbol timing and the fractional carrier offset from the cyclic
//! prefix's correlation with the symbol's end (`sdr_dsp::acf::ofdm_cp_ml`), one FFT a symbol, a
//! channel estimate from pilot carriers (magnitude and phase interpolated between them), and the
//! data carriers' symbols out, equalised and as the nearest constellation point.

use crate::blocks::Block;
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use sdr_dsp::acf::ofdm_cp_ml;
use sdr_dsp::cis;
use sdr_dsp::constellation::Constellation;
use sdr_plugin_api::ChannelOutput;
use std::f64::consts::{PI, TAU};
use std::sync::Arc;

type Made = Result<(Box<dyn Block>, f64), String>;

/// Symbols the timing is measured over, and how many are read before it is measured again (so a
/// sample clock a little off is followed).
const ACQUIRE: usize = 8;
const TRACK: usize = 64;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let id = &spec.id;
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "ofdm_rx" => {
            let n = (spec.num("fft_size") as usize).clamp(16, 8_192);
            let l = (spec.num("cp_len") as usize).clamp(1, n);
            let bad = |what: &str| format!("{id}: {what} must be carrier numbers or ranges (-26..-1, 1..26) between -{} and {}", n / 2, n / 2 - 1);
            let active = carriers(&spec.text("carriers"), n).ok_or_else(|| bad("Carriers"))?;
            let pilots = carriers(&spec.text("pilots"), n).ok_or_else(|| bad("Pilots"))?;
            let data: Vec<i32> = active.into_iter().filter(|c| !pilots.contains(c)).collect();
            if data.is_empty() {
                return Err(format!("{id}: no data carriers left once the pilots are taken out"));
            }
            let out_rate = rate / (n + l) as f64 * data.len() as f64;
            let o = Ofdm {
                n,
                l,
                // A quarter of the prefix early, so a timing error of a few samples stays inside it.
                back: l / 4,
                fft: FftPlanner::new().plan_fft_forward(n),
                data,
                pilots,
                c: Constellation::new(spec.choice("type")),
                buf: Vec::new(),
                pos: None,
                cfo: 0.0,
                left: 0,
                win: Vec::with_capacity(n),
            };
            (Box::new(o), out_rate)
        }
        _ => return crate::wavelet::make(spec, rate),
    };
    Ok(b)
}

/// Carrier numbers from "a" and "a..b" (both ends included) with commas between them, each from
/// −N/2 to N/2 − 1; sorted, each once. Empty text is no carriers; None when one does not parse.
fn carriers(s: &str, n: usize) -> Option<Vec<i32>> {
    let half = (n / 2) as i32;
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once("..") {
            Some((a, b)) => (a.trim().parse::<i32>().ok()?, b.trim().parse::<i32>().ok()?),
            None => (part.parse().ok()?, part.parse().ok()?),
        };
        if a.min(b) < -half || a.max(b) >= half {
            return None;
        }
        out.extend(a.min(b)..=a.max(b));
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

struct Ofdm {
    n: usize,
    l: usize,
    back: usize,
    fft: Arc<dyn Fft<f32>>,
    data: Vec<i32>,
    pilots: Vec<i32>,
    c: Constellation,
    /// Samples not yet read; `pos` is where the next FFT window starts in it, once timed.
    buf: Vec<Complex32>,
    pos: Option<usize>,
    /// The carrier offset, in carrier spacings (within ±½).
    cfo: f64,
    left: usize,
    win: Vec<Complex32>,
}

impl Ofdm {
    /// One symbol: FFT the window from `pos`, estimate the channel at the pilots (which carry 1)
    /// and give out each data carrier divided by it.
    fn symbol(&mut self, pos: usize, outs: &mut [Buf]) {
        let n = self.n;
        let turn = -TAU * self.cfo / n as f64;
        self.win.clear();
        self.win.extend(self.buf[pos..pos + n].iter().enumerate().map(|(k, &s)| s * cis(turn * k as f64)));
        self.fft.process(&mut self.win);
        let scale = 1.0 / (n as f32).sqrt();
        // The window starts `back` samples early, which turns carrier c by −2π·c·back/N: undone here.
        let bin = |c: i32| self.win[c.rem_euclid(n as i32) as usize] * cis(TAU * (c as f64) * self.back as f64 / n as f64) * scale;
        let est: Vec<(i32, f32, f32)> = self.pilots.iter().map(|&p| (p, bin(p).norm(), bin(p).arg())).collect();
        for &c in &self.data {
            let h = channel(&est, c);
            let z = if h.norm_sqr() > 1e-20 { bin(c) / h } else { Complex32::default() };
            outs[0].c.push(z);
            outs[1].b.push(self.c.nearest(z) as u8);
        }
    }
}

/// The channel at carrier `c` from the pilots' (carrier, magnitude, phase): magnitude and phase
/// each interpolated in a straight line between the pilots either side (the phase the short way
/// round), the nearest pilot's beyond the outer ones, 1 with no pilots.
fn channel(est: &[(i32, f32, f32)], c: i32) -> Complex32 {
    let j = est.partition_point(|e| e.0 <= c);
    match (j.checked_sub(1).map(|i| est[i]), est.get(j).copied()) {
        (Some(a), Some(b)) => {
            let w = (c - a.0) as f32 / (b.0 - a.0) as f32;
            let d = ((b.2 - a.2) as f64 + PI).rem_euclid(TAU) - PI;
            Complex32::from_polar(a.1 + w * (b.1 - a.1), a.2 + w * d as f32)
        }
        (Some(e), None) | (None, Some(e)) => Complex32::from_polar(e.1, e.2),
        (None, None) => Complex32::new(1.0, 0.0),
    }
}

impl Block for Ofdm {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let (n, l, period) = (self.n, self.l, self.n + self.l);
        self.buf.extend_from_slice(&ins[0].c);
        loop {
            let pos = match self.pos {
                Some(p) => p,
                None => {
                    let need = ACQUIRE * period + n;
                    let Some((start, cfo)) = self.buf.get(..need).and_then(|b| ofdm_cp_ml(b, n, l)) else { break };
                    (self.cfo, self.left) = (cfo, TRACK);
                    *self.pos.insert(start + l - self.back)
                }
            };
            if pos + n > self.buf.len() {
                break;
            }
            self.symbol(pos, outs);
            self.pos = Some(pos + period);
            self.left -= 1;
            if self.left == 0 {
                // Measure again from half a symbol before the next one's prefix, so a small drift
                // either way still lands on that symbol.
                let cut = (pos + period - (l - self.back)).saturating_sub(period / 2);
                self.buf.drain(..cut);
                self.pos = None;
            }
        }
        if let Some(p) = self.pos {
            // The next window may start past what has come in so far.
            let k = p.min(self.buf.len());
            self.buf.drain(..k);
            self.pos = Some(p - k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{cplx, runs, spec};
    use serde_json::json;

    /// A unit-power OFDM signal: per symbol, QPSK on the data carriers (from `next`), 1 on the
    /// pilots, a unitary inverse FFT, and the last `l` samples copied in front.
    fn ofdm(symbols: usize, n: usize, l: usize, data: &[i32], pilots: &[i32], next: &mut impl FnMut() -> u32) -> (Vec<Complex32>, Vec<u8>) {
        let ifft = FftPlanner::new().plan_fft_inverse(n);
        let qpsk = Constellation::new(1);
        let (mut x, mut sent) = (Vec::new(), Vec::new());
        for _ in 0..symbols {
            let mut f = vec![Complex32::default(); n];
            for &p in pilots {
                f[p.rem_euclid(n as i32) as usize] = Complex32::new(1.0, 0.0);
            }
            for &c in data {
                let k = (next() % 4) as u8;
                sent.push(k);
                f[c.rem_euclid(n as i32) as usize] = qpsk.points()[k as usize];
            }
            ifft.process(&mut f);
            f.iter_mut().for_each(|s| *s /= (n as f32).sqrt());
            x.extend_from_slice(&f[n - l..]);
            x.extend_from_slice(&f);
        }
        (x, sent)
    }

    #[test]
    fn carrier_lists_parse() {
        assert_eq!(carriers("-2..-1, 1..2", 64), Some(vec![-2, -1, 1, 2]));
        assert_eq!(carriers(" 3, 1, 3 ", 64), Some(vec![1, 3]));
        assert_eq!(carriers("", 64), Some(vec![]));
        assert_eq!(carriers("-32..31", 64).map(|v| v.len()), Some(64));
        assert_eq!(carriers("32", 64), None);
        assert_eq!(carriers("1..x", 64), None);
    }

    #[test]
    fn ofdm_rx_reads_a_synthetic_signal_through_a_channel() {
        let (n, l) = (64, 16);
        let pilots = [-21, -7, 7, 21];
        let data: Vec<i32> = (-26..=26).filter(|c| *c != 0 && !pilots.contains(c)).collect();
        let mut next = crate::tests::rng(5);
        let (sig, sent) = ofdm(150, n, l, &data, &pilots, &mut next);
        // 37 samples of nothing first, then an echo 2 samples late, a carrier offset of 0.2
        // carrier spacings and noise 20 dB down.
        let mut x = vec![Complex32::default(); 37];
        x.extend(sig.iter().enumerate().map(|(i, &s)| s + if i >= 2 { sig[i - 2] * Complex32::new(0.0, 0.3) } else { Complex32::default() }));
        let mut noise = crate::stream::Rng::default();
        for (i, s) in x.iter_mut().enumerate() {
            *s = *s * cis(TAU * 0.2 * i as f64 / n as f64) + noise.gauss() * 0.1;
        }
        let p = json!({ "fft_size": n, "cp_len": l, "carriers": "-26..-1, 1..26", "pilots": "-21, -7, 7, 21", "type": "qpsk" });
        let (_, rate) = crate::blocks::make(&spec("ofdm_rx", p.clone()), 80_000.0).unwrap();
        assert_eq!(rate, 48_000.0);
        let pieces: Vec<Vec<Buf>> = x.chunks(1_000).map(|c| vec![cplx(c)]).collect();
        let ins: Vec<&[Buf]> = pieces.iter().map(|v| v.as_slice()).collect();
        let (mut soft, mut hard) = (Vec::new(), Vec::new());
        for mut o in runs("ofdm_rx", p, 80_000.0, &ins) {
            soft.append(&mut o[0].c);
            hard.append(&mut o[1].b);
        }
        // Every symbol in order, past the re-timing after 64: all but the last few read, none wrong.
        assert_eq!(soft.len(), hard.len());
        assert!(hard.len() >= 140 * data.len() && hard.len() % data.len() == 0, "{}", hard.len() / data.len());
        let wrong = hard.iter().zip(&sent).filter(|(a, b)| a != b).count();
        assert_eq!(wrong, 0);
        // Equalised onto the points: the error left is the noise, made larger on the carriers the
        // echo fades and by the straight line between pilots (about 0.054).
        let evm = soft.iter().zip(&hard).map(|(z, &k)| (z - Constellation::new(1).points()[k as usize]).norm_sqr()).sum::<f32>() / soft.len() as f32;
        assert!(evm < 0.08, "{evm}");
    }

    #[test]
    fn ofdm_rx_refuses_bad_carriers_and_stays_quiet_on_silence() {
        let make = |p| crate::blocks::make(&spec("ofdm_rx", p), 48e3);
        assert!(make(json!({ "carriers": "1..40" })).is_err());
        assert!(make(json!({ "carriers": "7", "pilots": "7" })).is_err());
        let out = runs("ofdm_rx", json!({}), 48e3, &[&[cplx(&vec![Complex32::default(); 5_000])]]);
        assert!(out[0][0].c.iter().all(|z| z.norm() == 0.0));
    }
}
