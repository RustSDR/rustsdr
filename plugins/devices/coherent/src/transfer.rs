//! The transfer function from channel 0 to channel 1 across a range wider than the sample rate:
//! at each tuning step the Welch cross-spectrum B·A* over the auto-spectrum |A|², per FFT bin,
//! with each step's edges (where the tuners' filters roll off) left out. With a return-loss
//! bridge's forward port on channel 0 and its reflected port on channel 1, a noise source
//! feeding the bridge, this is the reflection coefficient up to the bridge's error terms (the
//! antenna analyser corrects them with a short/open/load calibration).

use rustfft::FftPlanner;
use sdr_core::{Complex32, Error, MultiDevice, Result};

/// (Hz, B·A*/|A|²) for every bin kept, lowest step first. `frames` spectra of `bins` are averaged
/// per step; `crop` is the share of each step's bins left out, half at each edge.
pub fn transfer(
    dev: &mut dyn MultiDevice,
    from_hz: f64,
    to_hz: f64,
    bins: usize,
    crop: f64,
    frames: usize,
) -> Result<Vec<(f64, Complex32)>> {
    if dev.channels() < 2 || bins < 4 || !(0.0..1.0).contains(&crop) || to_hz < from_hz {
        return Err(Error::InvalidArgument(
            "two channels, at least 4 bins, crop below 1 and a rising range".into(),
        ));
    }
    let rate = dev.sample_rate();
    let step = rate / bins as f64;
    let width = ((bins as f64 * (1.0 - crop)).floor().max(1.0)) * step;
    let hops = ((to_hz - from_hz) / width).ceil().max(1.0) as usize;
    let fft = FftPlanner::<f32>::new().plan_fft_forward(bins);
    let win: Vec<f32> = (0..bins)
        .map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / bins as f64).cos()) as f32)
        .collect();
    let n = bins * frames.max(1);
    let mut out = Vec::new();
    for h in 0..hops {
        let centre = from_hz + width * (h as f64 + 0.5);
        dev.set_frequency(centre)?;
        let mut bufs = vec![vec![Complex32::default(); n]; dev.channels()];
        let mut got = 0;
        while got < n {
            let mut refs: Vec<&mut [Complex32]> = bufs.iter_mut().map(|b| &mut b[got..]).collect();
            match dev.read(&mut refs)? {
                0 => return Err(Error::Device("the receivers returned no samples".into())),
                k => got += k,
            }
        }
        let (mut sab, mut saa) = (vec![Complex32::default(); bins], vec![0f32; bins]);
        for f in 0..n / bins {
            let frame = |c: usize| {
                let mut x: Vec<Complex32> = bufs[c][f * bins..(f + 1) * bins]
                    .iter()
                    .zip(&win)
                    .map(|(s, w)| s * w)
                    .collect();
                fft.process(&mut x);
                x
            };
            let (a, b) = (frame(0), frame(1));
            for k in 0..bins {
                sab[k] += b[k] * a[k].conj();
                saa[k] += a[k].norm_sqr();
            }
        }
        for m in 0..bins {
            // Bin m of the shifted spectrum sits (m − bins/2)·step from the centre.
            let hz = centre + (m as f64 - (bins / 2) as f64) * step;
            if (hz - centre).abs() <= width / 2.0 && hz >= from_hz - step && hz <= to_hz + step {
                let k = (m + bins / 2) % bins;
                out.push((hz, sab[k] / saa[k].max(1e-30)));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::gauss;
    use sdr_vna::{C64, Span, radio, rf};

    /// Two coherent receivers on a bridge: channel 0 the noise on the forward port, channel 1 the
    /// reflected port, `m` times the forward noise `delay` samples later, plus each receiver's own noise.
    struct Bridge {
        m: Complex32,
        delay: u64,
        pos: u64,
        freq: f64,
    }

    impl MultiDevice for Bridge {
        fn channels(&self) -> usize {
            2
        }
        fn sample_rate(&self) -> f64 {
            1e6
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            self.freq = hz;
            Ok(())
        }
        fn read(&mut self, bufs: &mut [&mut [Complex32]]) -> Result<usize> {
            let [a, b] = bufs else { unreachable!("two channels") };
            for (x, y) in a.iter_mut().zip(b.iter_mut()) {
                let t = self.pos + 100;
                *x = gauss(1, t) + gauss(2, t) * 0.01;
                *y = gauss(1, t - self.delay) * self.m + gauss(3, t) * 0.01;
                self.pos += 1;
            }
            Ok(a.len().min(b.len()))
        }
    }

    #[test]
    fn recovers_a_known_reflection_through_an_error_box() {
        // The bridge's error terms: leak (directivity), source match and tracking; the reflected
        // port's cable delays it by 3 samples, which turns its phase across each step.
        let (e00, e11, t) = (
            C64::new(0.05, 0.02),
            C64::new(0.1, -0.05),
            C64::from_polar(0.3, 0.7),
        );
        let measure = |g: C64| {
            let m = e00 + t * g / (1.0 - e11 * g);
            let mut dev = Bridge {
                m: Complex32::new(m.re as f32, m.im as f32),
                delay: 3,
                pos: 0,
                freq: 0.0,
            };
            let span = Span {
                start_hz: 100_000_000,
                stop_hz: 102_000_000,
                points: 41,
            };
            let bins = transfer(&mut dev, 100e6, 102e6, 256, 0.25, 64).unwrap();
            let bins: Vec<(f64, C64)> = bins
                .into_iter()
                .map(|(f, z)| (f, C64::new(z.re.into(), z.im.into())))
                .collect();
            radio::stitch(&bins, &span, 1e6 / 256.0).unwrap()
        };
        let span = Span {
            start_hz: 100_000_000,
            stop_hz: 102_000_000,
            points: 41,
        };
        let cal = rf::Sol {
            span,
            short: measure(C64::new(-1.0, 0.0)),
            open: measure(C64::new(1.0, 0.0)),
            load: measure(C64::new(0.0, 0.0)),
        };
        let truth = rf::gamma(C64::new(100.0, 50.0));
        let dut = measure(truth);
        for (i, &m) in dut.iter().enumerate() {
            let g = cal.correct(i, m);
            assert!((g - truth).norm() < 0.02, "{i}: {g} vs {truth}");
        }
        let z = rf::z(cal.correct(20, dut[20]));
        assert!(
            (z.re - 100.0).abs() < 3.0 && (z.im - 50.0).abs() < 3.0,
            "{z}"
        );
        // Uncorrected, the bridge's raw ratio is far off.
        assert!((dut[20] - truth).norm() > 0.1);
    }

    #[test]
    fn one_channel_is_refused() {
        let mut dev = Bridge {
            m: Complex32::new(1.0, 0.0),
            delay: 0,
            pos: 0,
            freq: 0.0,
        };
        assert!(transfer(&mut dev, 2e6, 1e6, 256, 0.2, 4).is_err());
        assert!(transfer(&mut dev, 1e6, 2e6, 256, 1.0, 4).is_err());
    }
}
