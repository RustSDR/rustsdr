//! Acoustic Doppler position: where an audio recording was made, or where the microphone is, from
//! the Doppler curves of propeller aircraft and helicopter tones matched against known aircraft
//! tracks. Meant for your own recordings: audio can reveal where it was made.
//!
//! The pipeline: [`audio`] makes a whitened 40–450 Hz spectrogram; [`detect`] and [`fit`] find
//! flyovers in it and fit the ideal straight-pass curve of [`doppler`] (f0, speed, CPA distance,
//! CPA time); [`tracks`] reads aircraft tracks (the app's own ADS-B log, readsb/tar1090 traces,
//! adsb.lol history, AIS); [`search`] joins flight pairs, lays lens lattices and scores the curve
//! each ground point would hear; [`verdict`] judges the winner against the wrong pairs.
//!
//! The method and much of the code are ported from dopplertrack
//! (https://github.com/mjshiggins/dopplertrack), under this notice:
//!
//! MIT License
//!
//! Copyright (c) 2026 MacCallister Higgins
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

pub mod audio;
pub mod detect;
pub mod doppler;
#[cfg(not(target_arch = "wasm32"))]
pub mod fetch;
pub mod fit;
pub mod geo;
pub mod score;
pub mod search;
pub mod tracks;
pub mod verdict;

/// Shown wherever the method is offered.
pub const NOTICE: &str = "Use on your own recordings: audio can reveal where it was made.";

/// `f` over `items`, on every core with the `parallel` feature, else in order on this thread.
pub(crate) fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync + Send) -> Vec<R> {
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        items.par_iter().map(f).collect()
    }
    #[cfg(not(feature = "parallel"))]
    items.iter().map(f).collect()
}

/// `n` evenly spaced values from `a` to `b` inclusive.
pub(crate) fn linspace(a: f64, b: f64, n: usize) -> Vec<f64> {
    if n == 1 {
        return vec![a];
    }
    (0..n).map(|i| a + (b - a) * i as f64 / (n - 1) as f64).collect()
}

/// `a, a + step, …` below `b`, as numpy's arange.
pub(crate) fn arange(a: f64, b: f64, step: f64) -> Vec<f64> {
    let n = ((b - a) / step).ceil().max(0.0) as usize;
    (0..n).map(|i| a + step * i as f64).collect()
}

/// `n` values from `a` to `b` evenly spaced on a log scale, as numpy's geomspace.
pub(crate) fn geomspace(a: f64, b: f64, n: usize) -> Vec<f64> {
    linspace(a.ln(), b.ln(), n).into_iter().map(f64::exp).collect()
}

/// Median of the values (the mean of the two middle ones for an even count); 0 for none.
pub(crate) fn median(v: &mut [f32]) -> f32 {
    let n = v.len();
    if n == 0 {
        return 0.0;
    }
    let (_, &mut hi, _) = v.select_nth_unstable_by(n / 2, f32::total_cmp);
    if n % 2 == 1 {
        return hi;
    }
    let lo = v[..n / 2].iter().copied().fold(f32::NEG_INFINITY, f32::max);
    (lo + hi) / 2.0
}
