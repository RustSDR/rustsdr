//! Wideband power sweep: hop the device across a range wider than its sample rate and average
//! power spectra at each hop. Used by `rustsdr power`; call [`Sweeper::sweep`] again and again for
//! continuous monitoring ([`crate::activity`]).

use crate::classify::Capture;
use sdr_core::{Complex32, Device, Error, Narrow, Result};
use sdr_dsp::{PowerAverager, hann};
use web_time::SystemTime;

/// How long each hop listens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Integration {
    /// Seconds of samples per hop (rounded up to whole spectra).
    Seconds(f64),
    /// Number of spectra averaged per hop.
    Spectra(usize),
}

#[derive(Clone, Debug)]
pub struct SweepConfig {
    /// Range to cover, Hz. `from_hz == to_hz` means one hop centred there.
    pub from_hz: f64,
    pub to_hz: f64,
    /// FFT size per hop.
    pub bins: usize,
    /// Minimum overlap between neighbouring hops, 0..1.
    pub overlap: f64,
    /// Share of each hop's edges to throw away (half on each side), 0..1. Hops overlap at least this
    /// much so the range stays covered.
    pub crop: f64,
    pub integration: Integration,
    /// Window of `bins` values; `None` = Hann.
    pub window: Option<Vec<f32>>,
    /// dB to subtract, one value per output bin of a full sweep.
    pub baseline: Option<Vec<f32>>,
    /// Linear power instead of dB.
    pub linear: bool,
    /// Time thrown away after each retune while the tuner settles, in seconds; on top of it go the
    /// samples that arrived while retuning and the transfer the radio was filling.
    pub settle_s: f64,
}

impl SweepConfig {
    pub fn new(from_hz: f64, to_hz: f64, bins: usize) -> Self {
        Self { from_hz, to_hz, bins, overlap: 0.0, crop: 0.0, integration: Integration::Spectra(16), window: None, baseline: None, linear: false, settle_s: 0.01 }
    }
}

/// One tuning step of a sweep.
#[derive(Clone, Debug, PartialEq)]
pub struct Hop {
    pub center_hz: f64,
    /// First FFT bin kept (0 = lowest frequency).
    pub first_bin: usize,
    /// Bins kept.
    pub count: usize,
    /// Position of the first kept bin within a full sweep.
    pub index: usize,
    /// Centre frequency of the first kept bin.
    pub start_hz: f64,
}

/// Measured power for one hop.
#[derive(Clone, Debug)]
pub struct Row {
    /// Centre frequency of the first value; value `k` is at `start_hz + k * step_hz`.
    pub start_hz: f64,
    pub step_hz: f64,
    /// dB (full-scale tone = 0 dB), or linear power if asked for.
    pub values: Vec<f32>,
    /// Samples averaged.
    pub samples: usize,
    pub started: SystemTime,
    pub ended: SystemTime,
}

/// Zero-IF tuners (FC2580, HackRF, …) leave a spike at the hop centre (bin `len/2`), which the
/// activity monitor would log as a signal: replace the centre bin and its neighbours by the mean
/// of the bins just outside them.
fn hide_dc(mean: &mut [f32]) {
    let c = mean.len() / 2;
    if c >= 3 && c + 3 <= mean.len() {
        let fill = (mean[c - 2] + mean[c + 2]) / 2.0;
        mean[c - 1..=c + 1].fill(fill);
    }
}

/// Hops that tile `from..to` with bins of `rate / bins`: bin `j` of the sweep covers
/// `from + j*step ..= from + (j+1)*step`, and the last bin reaches `to` (or just past it).
pub fn plan(cfg: &SweepConfig, rate: f64) -> Vec<Hop> {
    layout(cfg, rate, false)
}

/// [`plan`]; `even`: the hops are all the same distance apart, as a firmware sweep steps, and the
/// last one keeps only the bins it needs. Otherwise the bins are shared out evenly.
fn layout(cfg: &SweepConfig, rate: f64, even: bool) -> Vec<Hop> {
    let bins = cfg.bins;
    let step = rate / bins as f64;
    let keep_max = ((bins as f64 * (1.0 - cfg.overlap.max(cfg.crop))).floor() as usize).clamp(1, bins);
    let hop = |index: usize, count: usize, first_bin: usize, start_hz: f64| {
        // FFT bin m sits at centre + (m - bins/2) * step.
        Hop { center_hz: start_hz + (bins / 2) as f64 * step - first_bin as f64 * step, first_bin, count, index, start_hz }
    };
    let span = cfg.to_hz - cfg.from_hz;
    if span <= 0.0 {
        let first_bin = (bins - keep_max) / 2;
        return vec![hop(0, keep_max, first_bin, cfg.from_hz + (first_bin as f64 - (bins / 2) as f64) * step)];
    }
    let total = ((span / step - 1e-9).ceil() as usize).max(1);
    let n = total.div_ceil(keep_max);
    (0..n)
        .map(|i| {
            let (a, b) = if even { (i * keep_max, ((i + 1) * keep_max).min(total)) } else { (i * total / n, (i + 1) * total / n) };
            let first_bin = (bins - if even { keep_max } else { b - a }) / 2;
            hop(a, b - a, first_bin, cfg.from_hz + (a as f64 + 0.5) * step)
        })
        .collect()
}

/// How far apart neighbouring hops of `cfg` at `rate` are tuned; `None` for a single hop. A spur at
/// a fixed offset from the tuner repeats at this spacing across a sweep.
pub fn tuning_step(cfg: &SweepConfig, rate: f64) -> Option<f64> {
    let h = plan(cfg, rate);
    (h.len() > 1).then(|| (h[h.len() - 1].center_hz - h[0].center_hz) / (h.len() - 1) as f64)
}

/// Runs sweeps on a device. Keeps its FFT and buffers between sweeps.
pub struct Sweeper {
    cfg: SweepConfig,
    rate: f64,
    hops: Vec<Hop>,
    avg: PowerAverager,
    buf: Vec<Complex32>,
    short_reads: usize,
    /// Where the sweep in progress is (see [`Sweeper::poll`]).
    at: Progress,
}

/// A sweep in progress: the hop, and how far its settling and averaging have got.
#[derive(Default)]
struct Progress {
    hop: usize,
    tuned: bool,
    started: Option<SystemTime>,
    /// Samples still to drop after tuning.
    settle: usize,
    /// Spectra averaged, and samples waiting in `buf` for the next spectrum.
    done: usize,
    fill: usize,
    rows: Vec<Row>,
    /// Whether this sweep has asked the radio for a firmware sweep yet.
    asked: bool,
    /// A firmware sweep under way: its evenly spaced hops and their spacing, Hz.
    firmware: Option<(Vec<Hop>, f64)>,
    /// Firmware blocks read since one belonged to the hop being measured.
    idle: usize,
    /// A narrow radio's sweep: its dial step and count, and the step under way.
    narrow: Option<(f64, usize, Option<Capture>)>,
}

/// Most dial steps in a narrow radio's sweep (each takes it a second or two).
// shortcut: a wide range gets steps wider than the radio's passband, so a signal between two steps can be missed; let the user pick the step if that matters.
pub const NARROW_STEPS: usize = 200;

/// A narrow radio's sweep of `from..to`: its dial step (its passband, or wider to keep within
/// [`NARROW_STEPS`]) and how many steps.
pub fn narrow_steps(from: f64, to: f64, n: &Narrow) -> (f64, usize) {
    let step = n.width().max((to - from) / (NARROW_STEPS - 1) as f64);
    (step, ((to - from) / step).ceil() as usize + 1)
}

impl Sweeper {
    pub fn new(cfg: SweepConfig, rate: f64) -> Result<Self> {
        let bad = |m: String| Err(Error::InvalidArgument(m));
        if !(4..=1 << 20).contains(&cfg.bins) {
            return bad(format!("bins must be 4..1048576, not {}", cfg.bins));
        }
        if !(0.0..1.0).contains(&cfg.overlap) || !(0.0..1.0).contains(&cfg.crop) {
            return bad("overlap and crop must be at least 0 % and below 100 %".into());
        }
        if cfg.to_hz < cfg.from_hz {
            return bad(format!("range end {} Hz is below its start {} Hz", cfg.to_hz, cfg.from_hz));
        }
        let window = cfg.window.clone().unwrap_or_else(|| hann(cfg.bins));
        if window.len() != cfg.bins || window.iter().sum::<f32>() <= 0.0 {
            return bad(format!("the window needs {} values with a positive sum, got {}", cfg.bins, window.len()));
        }
        let hops = plan(&cfg, rate);
        let total = hops.iter().map(|h| h.count).sum::<usize>();
        if let Some(b) = &cfg.baseline
            && b.len() != total
        {
            return bad(format!("the baseline needs {total} values (one per output bin), got {}", b.len()));
        }
        let chunk = cfg.bins * (16_384 / cfg.bins).max(1);
        Ok(Self { avg: PowerAverager::new(&window), buf: vec![Complex32::default(); chunk], cfg, rate, hops, short_reads: 0, at: Progress::default() })
    }

    /// The rows of the sweep under way, lowest hop first (empty between sweeps).
    pub fn rows_so_far(&self) -> &[Row] {
        &self.at.rows
    }

    pub fn hops(&self) -> &[Hop] {
        &self.hops
    }

    pub fn step_hz(&self) -> f64 {
        self.rate / self.cfg.bins as f64
    }

    /// Output bins per full sweep.
    pub fn bins_per_sweep(&self) -> usize {
        self.hops.iter().map(|h| h.count).sum()
    }

    /// Spectra averaged per hop.
    pub fn spectra_per_hop(&self) -> usize {
        match self.cfg.integration {
            Integration::Seconds(s) => ((s * self.rate / self.cfg.bins as f64).ceil() as usize).max(1),
            Integration::Spectra(n) => n.max(1),
        }
    }

    /// Reads that returned fewer samples than asked for, since the sweeper was made.
    // shortcut: the Device port has no dropped-sample counter, so short reads are the only sign of loss; add one to the port when a driver can report USB overruns.
    pub fn short_reads(&self) -> usize {
        self.short_reads
    }

    /// One full sweep: one row per hop, lowest frequency first. For a device whose reads wait for
    /// samples; one that has none is an error.
    pub fn sweep(&mut self, dev: &mut dyn Device) -> Result<Vec<Row>> {
        self.poll(dev, usize::MAX)?.ok_or_else(|| Error::Device("the device returned no samples".into()))
    }

    /// Carries the sweep on with at most `budget` samples, and returns its rows once it is
    /// complete. `None`: not complete yet, because the budget is used up or the device has no
    /// samples waiting (a browser radio delivers them between frames); call again to go on.
    pub fn poll(&mut self, dev: &mut dyn Device, budget: usize) -> Result<Option<Vec<Row>>> {
        if !self.at.asked {
            self.at.asked = true;
            if let Some(n) = Narrow::of(&dev.settings()) {
                let (step, count) = narrow_steps(self.cfg.from_hz, self.cfg.to_hz, &n);
                self.at.narrow = Some((step, count, None));
            } else {
                self.at.firmware = self.start_firmware(dev);
            }
        }
        if self.at.narrow.is_some() {
            return self.poll_narrow(dev, budget);
        }
        if self.at.firmware.is_some() {
            let r = self.poll_firmware(dev, budget);
            if r.is_err() {
                self.at = Progress::default();
                _ = dev.stop_sweep();
            }
            return r;
        }
        let (bins, blocks) = (self.cfg.bins, self.spectra_per_hop());
        let mut left = budget;
        loop {
            let at = &mut self.at;
            let Some(hop) = self.hops.get(at.hop).cloned() else {
                let rows = std::mem::take(&mut self.at).rows;
                return Ok(Some(rows));
            };
            if !at.tuned {
                let t0 = web_time::Instant::now();
                match dev.set_frequency(hop.center_hz) {
                    // Past the top (or bottom) of the radio's range: keep the part that was swept.
                    Err(Error::InvalidArgument(_)) if !at.rows.is_empty() => {
                        at.hop = self.hops.len();
                        continue;
                    }
                    r => r?,
                }
                (at.tuned, at.started) = (true, Some(SystemTime::now()));
                // The samples that arrived while it retuned, and the transfer it was filling, are
                // still from the old frequency: they go too.
                at.settle = ((self.cfg.settle_s + t0.elapsed().as_secs_f64()) * self.rate) as usize + dev.stale_after_retune();
            }
            if at.settle > 0 || at.done < blocks {
                let (from, want) = if at.settle > 0 {
                    (0, at.settle.min(self.buf.len()))
                } else {
                    (at.fill, ((blocks - at.done) * bins - at.fill).min(self.buf.len() - at.fill))
                };
                let want = want.min(left);
                if want == 0 {
                    return Ok(None);
                }
                let n = self.read(dev, from..from + want)?;
                if n == 0 {
                    return Ok(None);
                }
                left -= n;
                let at = &mut self.at;
                if at.settle > 0 {
                    at.settle -= n.min(at.settle);
                    continue;
                }
                at.fill += n;
                let full = at.fill / bins;
                for k in 0..full {
                    self.avg.add(&self.buf[k * bins..(k + 1) * bins]);
                }
                at.done += full;
                self.buf.copy_within(full * bins..at.fill, 0);
                at.fill -= full * bins;
                continue;
            }
            let started = self.at.started.take();
            let row = self.finish(&hop, started);
            let at = &mut self.at;
            at.rows.push(row);
            (at.hop, at.tuned, at.done, at.fill) = (at.hop + 1, false, 0, 0);
        }
    }

    /// The mean of what was averaged for `hop`, as its row.
    fn finish(&mut self, hop: &Hop, started: Option<SystemTime>) -> Row {
        let mut mean = self.avg.take_mean();
        hide_dc(&mut mean);
        let base = self.cfg.baseline.as_ref().map(|b| &b[hop.index..hop.index + hop.count]);
        let values = mean[hop.first_bin..hop.first_bin + hop.count]
            .iter()
            .enumerate()
            .map(|(k, &p)| {
                let b = base.map_or(0.0, |b| b[k]);
                if self.cfg.linear { p / 10f32.powf(b / 10.0) } else { 10.0 * p.max(1e-20).log10() - b }
            })
            .collect();
        let bins = self.cfg.bins;
        Row { start_hz: hop.start_hz, step_hz: self.rate / bins as f64, values, samples: self.spectra_per_hop() * bins, started: started.unwrap_or_else(SystemTime::now), ended: SystemTime::now() }
    }

    /// Asks a radio that can step itself through the hops (the HackRF's firmware sweep) to do so.
    /// `None`: it cannot, a spectrum does not fit one of its blocks, or there is only one hop.
    fn start_firmware(&mut self, dev: &mut dyn Device) -> Option<(Vec<Hop>, f64)> {
        let (block, bins) = (dev.sweep_block(), self.cfg.bins);
        let hops = layout(&self.cfg, self.rate, true);
        if block < bins || hops.len() < 2 {
            return None;
        }
        let spacing = hops[1].center_hz - hops[0].center_hz;
        dev.start_sweep(hops[0].center_hz, spacing, hops.len(), self.spectra_per_hop().div_ceil(block / bins)).ok()?;
        if self.buf.len() < block {
            self.buf.resize(block, Complex32::default());
        }
        Some((hops, spacing))
    }

    /// [`Sweeper::poll`] for a firmware sweep: each block is tagged with its centre, so there is
    /// no retune to wait for and nothing to throw away. Spectra come from the end of each block.
    fn poll_firmware(&mut self, dev: &mut dyn Device, budget: usize) -> Result<Option<Vec<Row>>> {
        let (block, bins, spectra) = (dev.sweep_block(), self.cfg.bins, self.spectra_per_hop());
        let per_block = block / bins;
        let mut left = budget;
        loop {
            let (hops, spacing) = self.at.firmware.as_ref().expect("a firmware sweep");
            let (first, spacing, steps) = (hops[0].center_hz, *spacing, hops.len());
            let Some(hop) = hops.get(self.at.hop).cloned() else {
                dev.stop_sweep()?;
                return Ok(Some(std::mem::take(&mut self.at).rows));
            };
            if left == 0 {
                return Ok(None);
            }
            let centre = dev.read_sweep(&mut self.buf[..block])?;
            left = left.saturating_sub(block);
            let at = &mut self.at;
            if ((centre - first) / spacing).round() != at.hop as f64 {
                // A whole pass of the radio (with the steps it may add above 1 MHz) went by without it.
                at.idle += 1;
                if at.idle > 2 * (steps + (1e6 / spacing) as usize + 2) * spectra.div_ceil(per_block) + 64 {
                    return Err(Error::Device(format!("the radio's sweep never reached {:.3} MHz", hop.center_hz / 1e6)));
                }
                continue;
            }
            at.idle = 0;
            at.started.get_or_insert_with(SystemTime::now);
            let take = per_block.min(spectra - at.done);
            for j in (1..=take).rev() {
                self.avg.add(&self.buf[block - j * bins..block - (j - 1) * bins]);
            }
            let at = &mut self.at;
            at.done += take;
            if at.done == spectra {
                let started = at.started.take();
                let row = self.finish(&hop, started);
                let at = &mut self.at;
                at.rows.push(row);
                (at.hop, at.done) = (at.hop + 1, 0);
            }
        }
    }

    /// [`Sweeper::poll`] for a narrow radio ([`Narrow`]): it steps the dial and reads the radio's
    /// own signal meter at each step, one step per call. The sweep is one row.
    fn poll_narrow(&mut self, dev: &mut dyn Device, budget: usize) -> Result<Option<Vec<Row>>> {
        let from = self.cfg.from_hz;
        let at = &mut self.at;
        let Some((step, count, capture)) = &mut at.narrow else { unreachable!("a narrow sweep") };
        let done = at.rows.first().map_or(0, |r| r.values.len());
        if done < *count {
            let hz = from + done as f64 * *step;
            let settle = self.cfg.settle_s;
            match capture.get_or_insert_with(|| Capture::new(hz, 0).settle(settle)).poll(dev, budget) {
                Ok(None) => return Ok(None),
                Ok(Some(_)) => {
                    let level = Narrow::of(&dev.settings()).and_then(|n| n.level_db).ok_or_else(|| Error::Device("the radio does not say its signal level".into()))?;
                    *capture = None;
                    let now = SystemTime::now();
                    if at.rows.is_empty() {
                        at.rows.push(Row { start_hz: from, step_hz: *step, values: Vec::new(), samples: 0, started: now, ended: now });
                    }
                    let row = &mut at.rows[0];
                    (row.ended, row.samples) = (now, row.samples + 1);
                    row.values.push(level as f32);
                    if row.values.len() < *count {
                        return Ok(None);
                    }
                }
                // Past the top (or bottom) of the radio's range: keep the part that was swept.
                Err(Error::InvalidArgument(_)) if done > 0 => {}
                Err(e) => {
                    self.at = Progress::default();
                    return Err(e);
                }
            }
        }
        Ok(Some(std::mem::take(&mut self.at).rows))
    }

    /// Reads up to `at.len()` samples into that part of the buffer.
    fn read(&mut self, dev: &mut dyn Device, at: std::ops::Range<usize>) -> Result<usize> {
        let n = at.len();
        let got = dev.read(&mut self.buf[at])?;
        if got > 0 && got < n {
            self.short_reads += 1;
        }
        Ok(got)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dc_spike_is_hidden() {
        let mut m = vec![1.0; 8];
        m[4] = 100.0;
        hide_dc(&mut m);
        assert_eq!(m, vec![1.0; 8]);
    }
    use sdr_core::DeviceInfo;

    /// A receiver hearing one tone of amplitude `amp` at `tone_hz`, nothing else; short reads on demand.
    struct Tone {
        info: DeviceInfo,
        freq: f64,
        rate: f64,
        tone_hz: f64,
        amp: f32,
        t: u64,
        max_read: usize,
    }

    impl Tone {
        fn new(tone_hz: f64, amp: f32) -> Self {
            Self { info: DeviceInfo { driver: "tone".into(), id: String::new(), label: String::new() }, freq: 100e6, rate: 2.048e6, tone_hz, amp, t: 0, max_read: usize::MAX }
        }
    }

    impl Device for Tone {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            self.rate = hz;
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            if hz > 103e6 && self.tone_hz < 0.0 {
                return Err(Error::InvalidArgument("above the range".into()));
            }
            self.freq = hz;
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            let off = self.tone_hz - self.freq;
            let amp = if off.abs() < self.rate / 2.0 { self.amp } else { 0.0 };
            let n = buf.len().min(self.max_read);
            for s in &mut buf[..n] {
                *s = Complex32::from_polar(amp, (std::f64::consts::TAU * off * self.t as f64 / self.rate).rem_euclid(std::f64::consts::TAU) as f32);
                self.t += 1;
            }
            Ok(n)
        }
    }

    fn peak(rows: &[Row]) -> (f64, f32) {
        rows.iter()
            .flat_map(|r| r.values.iter().enumerate().map(move |(k, &v)| (r.start_hz + k as f64 * r.step_hz, v)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
    }

    /// A browser radio: reads give what has arrived, nothing on every third call. Sliced into small
    /// budgets, the sweep comes out as one done in a single call, and "no samples" is no error.
    #[test]
    fn poll_resumes_across_empty_reads_and_budgets() {
        struct Gappy(Tone, u32);
        impl Device for Gappy {
            fn info(&self) -> &DeviceInfo { self.0.info() }
            fn sample_rate(&self) -> f64 { self.0.sample_rate() }
            fn set_sample_rate(&mut self, hz: f64) -> Result<()> { self.0.set_sample_rate(hz) }
            fn frequency(&self) -> f64 { self.0.frequency() }
            fn set_frequency(&mut self, hz: f64) -> Result<()> { self.0.set_frequency(hz) }
            fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
                self.1 += 1;
                if self.1.is_multiple_of(3) { Ok(0) } else { self.0.read(buf) }
            }
        }
        let cfg = || {
            let mut c = SweepConfig::new(99e6, 105e6, 256);
            c.integration = Integration::Spectra(8);
            c
        };
        let whole = Sweeper::new(cfg(), 2.048e6).unwrap().sweep(&mut Tone::new(101.3e6, 0.5)).unwrap();
        let mut s = Sweeper::new(cfg(), 2.048e6).unwrap();
        let mut dev = Gappy(Tone::new(101.3e6, 0.5), 0);
        let mut polls = 0;
        let rows = loop {
            polls += 1;
            assert!(polls < 10_000, "never finished");
            if let Some(r) = s.poll(&mut dev, 700).unwrap() {
                break r;
            }
        };
        assert!(polls > 20, "budget not respected: {polls} polls");
        assert_eq!(rows.len(), whole.len());
        assert!((peak(&rows).0 - peak(&whole).0).abs() < 1.0);
        assert!((peak(&rows).1 - peak(&whole).1).abs() < 0.5);
        // The next poll starts a fresh sweep.
        assert!(s.poll(&mut dev, 10).unwrap().is_none());
    }

    /// A USB radio: after a retune it still hands out a transfer of samples from the old
    /// frequency (here a strong tone), and retuning takes 20 ms. The sweep throws those away, so
    /// the old tone does not show up in the next hop.
    #[test]
    fn samples_from_before_a_retune_are_thrown_away() {
        struct Laggy(Tone, usize, f64);
        const STALE: usize = 20_000;
        impl Device for Laggy {
            fn info(&self) -> &DeviceInfo { self.0.info() }
            fn sample_rate(&self) -> f64 { self.0.sample_rate() }
            fn set_sample_rate(&mut self, hz: f64) -> Result<()> { self.0.set_sample_rate(hz) }
            fn frequency(&self) -> f64 { self.0.frequency() }
            fn set_frequency(&mut self, hz: f64) -> Result<()> {
                std::thread::sleep(std::time::Duration::from_millis(20));
                // What it was filling, and what arrived meanwhile, is from the old frequency.
                (self.1, self.2) = (STALE + (0.02 * self.0.rate) as usize, self.0.freq);
                self.0.set_frequency(hz)
            }
            fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
                let n = buf.len().min(self.1);
                if n > 0 {
                    let now = std::mem::replace(&mut self.0.freq, self.2);
                    self.0.read(&mut buf[..n])?;
                    self.0.freq = now;
                    self.1 -= n;
                    return Ok(n);
                }
                self.0.read(buf)
            }
            fn stale_after_retune(&self) -> usize { STALE }
        }
        // Hops of 2.048 MHz: the tone sits in the first one only.
        let mut cfg = SweepConfig::new(99e6, 105e6, 256);
        cfg.integration = Integration::Spectra(8);
        let rows = Sweeper::new(cfg, 2.048e6).unwrap().sweep(&mut Laggy(Tone::new(99.5e6, 0.5), 0, 0.0)).unwrap();
        let first_end = rows[0].start_hz + rows[0].values.len() as f64 * rows[0].step_hz;
        let leaked = rows[1..].iter().flat_map(|r| r.values.iter()).fold(f32::MIN, |a, &b| a.max(b));
        assert!(rows[0].values.iter().any(|&v| v > -20.0), "the tone is missing from its own hop");
        assert!(leaked < -60.0, "the old tone leaked into later hops at {leaked} dB (first hop ends {first_end})");
    }

    /// A radio with a firmware sweep (as the HackRF's): it starts part-way through its steps, runs
    /// two steps past the last hop and tags each block. The sweep uses only tagged blocks, never
    /// retunes, ends the firmware sweep, and finds the tone where a retuned sweep does.
    #[test]
    fn firmware_sweep_uses_tagged_blocks_in_order() {
        struct Firmware {
            tone: Tone,
            plan: Option<(f64, f64, usize, usize)>,
            step: usize,
            block: usize,
            retunes: usize,
        }
        impl Device for Firmware {
            fn info(&self) -> &DeviceInfo { self.tone.info() }
            fn sample_rate(&self) -> f64 { self.tone.sample_rate() }
            fn set_sample_rate(&mut self, hz: f64) -> Result<()> { self.tone.set_sample_rate(hz) }
            fn frequency(&self) -> f64 { self.tone.frequency() }
            fn set_frequency(&mut self, hz: f64) -> Result<()> {
                self.retunes += 1;
                self.tone.set_frequency(hz)
            }
            fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> { self.tone.read(buf) }
            fn sweep_block(&self) -> usize { 8187 }
            fn start_sweep(&mut self, first_hz: f64, step_hz: f64, hops: usize, blocks: usize) -> Result<()> {
                (self.plan, self.step, self.block) = (Some((first_hz.round(), step_hz.round(), hops, blocks)), 3, 0);
                Ok(())
            }
            fn read_sweep(&mut self, buf: &mut [Complex32]) -> Result<f64> {
                let (first, step, hops, blocks) = self.plan.expect("a sweep running");
                let centre = first + (self.step % (hops + 2)) as f64 * step;
                self.tone.freq = centre;
                self.tone.read(&mut buf[..8187])?;
                self.block += 1;
                if self.block == blocks {
                    (self.step, self.block) = (self.step + 1, 0);
                }
                Ok(centre)
            }
            fn stop_sweep(&mut self) -> Result<()> {
                self.plan = None;
                Ok(())
            }
        }
        let mut cfg = SweepConfig::new(95e6, 105e6, 256);
        (cfg.crop, cfg.integration) = (0.2, Integration::Spectra(64));
        let retuned = Sweeper::new(cfg.clone(), 2.048e6).unwrap().sweep(&mut Tone::new(101.234e6, 0.5)).unwrap();
        let mut dev = Firmware { tone: Tone::new(101.234e6, 0.5), plan: None, step: 0, block: 0, retunes: 0 };
        let mut sw = Sweeper::new(cfg, 2.048e6).unwrap();
        let mut polls = 0;
        let rows = loop {
            polls += 1;
            if let Some(r) = sw.poll(&mut dev, 20_000).unwrap() {
                break r;
            }
        };
        assert!(polls > 10, "the budget was not kept: {polls} poll(s)");
        assert_eq!((dev.retunes, dev.plan), (0, None));
        assert_eq!(rows.len(), sw.hops().len());
        assert_eq!(rows.iter().map(|r| r.values.len()).sum::<usize>(), sw.bins_per_sweep());
        for w in rows.windows(2) {
            assert!((w[1].start_hz - (w[0].start_hz + w[0].values.len() as f64 * w[0].step_hz)).abs() < 1e-3);
        }
        let ((hz, db), (want_hz, want_db)) = (peak(&rows), peak(&retuned));
        assert!((hz - want_hz).abs() < 1.0 && (db - want_db).abs() < 0.5, "{hz} {db} vs {want_hz} {want_db}");
        // 64 spectra of 256 from blocks of 8187 samples: 31 a block, so 3 blocks a step.
        sw.poll(&mut dev, 1).unwrap();
        assert_eq!(dev.plan.map(|p| p.3), Some(3));
    }

    #[test]
    fn tuning_step_of_a_room_sweep_band() {
        // 1.2–1.3 GHz at 3.2 MS/s in 512-bin hops: 32 hops, 3.125 MHz apart (seen as a spur comb on an RTL-SDR).
        let step = tuning_step(&SweepConfig::new(1200e6, 1300e6, 512), 3.2e6).unwrap();
        assert!((step - 3.125e6).abs() < 10e3, "{step}");
        assert_eq!(tuning_step(&SweepConfig::new(100e6, 101e6, 512), 3.2e6), None);
    }

    #[test]
    fn hops_tile_the_range_exactly_with_the_overlap_asked_for() {
        let rate = 2.4e6;
        for (overlap, crop) in [(0.0, 0.0), (0.2, 0.0), (0.1, 0.3), (0.5, 0.5)] {
            let mut cfg = SweepConfig::new(88e6, 108e6, 500);
            (cfg.overlap, cfg.crop) = (overlap, crop);
            let hops = plan(&cfg, rate);
            let step = rate / 500.0;
            assert!((hops[0].start_hz - step / 2.0 - 88e6).abs() < 1e-3);
            let last = hops.last().unwrap();
            let end = last.start_hz + (last.count as f64 - 0.5) * step;
            assert!(end >= 108e6 - 1e-3 && end < 108e6 + step, "{end}");
            for w in hops.windows(2) {
                assert_eq!(w[1].index, w[0].index + w[0].count);
                assert!((w[1].start_hz - (w[0].start_hz + w[0].count as f64 * step)).abs() < 1e-3);
                // Full FFT spans overlap by at least the larger of overlap and crop.
                let shared = 1.0 - (w[1].center_hz - w[0].center_hz) / rate;
                assert!(shared >= overlap.max(crop) - 1e-9, "{shared} < {overlap}/{crop}");
            }
            for h in &hops {
                assert!(h.first_bin as f64 >= 500.0 * crop / 2.0 - 1.0);
            }
        }
        // Evenly spaced, as a firmware sweep steps: the same bins, the same tiling.
        let cfg = SweepConfig::new(88e6, 108e6, 500);
        let (even, shared) = (layout(&cfg, rate, true), plan(&cfg, rate));
        assert_eq!(even.len(), shared.len());
        assert_eq!(even.iter().map(|h| h.count).sum::<usize>(), shared.iter().map(|h| h.count).sum::<usize>());
        for w in even.windows(3) {
            assert!((w[2].center_hz - 2.0 * w[1].center_hz + w[0].center_hz).abs() < 1e-3);
            assert_eq!(w[1].index, w[0].index + w[0].count);
        }
        // A zero-width range is one hop centred on that frequency.
        let one = plan(&SweepConfig::new(100e6, 100e6, 512), rate);
        assert_eq!(one.len(), 1);
        assert_eq!((one[0].center_hz, one[0].count, one[0].first_bin), (100e6, 512, 0));
    }

    #[test]
    fn finds_tone_in_the_right_bin_across_hops() {
        let mut dev = Tone::new(101.234e6, 0.5);
        dev.max_read = 1000; // short reads must not lose or misplace samples
        let mut cfg = SweepConfig::new(95e6, 105e6, 256);
        cfg.crop = 0.2;
        let mut sw = Sweeper::new(cfg, dev.rate).unwrap();
        assert!(sw.hops().len() > 4);
        let rows = sw.sweep(&mut dev).unwrap();
        assert_eq!(rows.len(), sw.hops().len());
        let (hz, db) = peak(&rows);
        assert!((hz - 101.234e6).abs() <= sw.step_hz() / 2.0, "{hz}");
        assert!(db > -10.0 && db < -5.0, "{db}");
        assert!(sw.short_reads() > 0);
    }

    #[test]
    fn a_band_running_past_the_radio_keeps_the_part_it_swept() {
        let mut dev = Tone::new(-1.0, 0.5); // a negative tone marks this radio's top at 103 MHz
        let mut sw = Sweeper::new(SweepConfig::new(95e6, 105e6, 256), dev.rate).unwrap();
        let rows = sw.sweep(&mut dev).unwrap();
        assert!(!rows.is_empty() && rows.len() < sw.hops().len());
        assert!(rows.iter().all(|r| r.start_hz < 103e6));
        let mut low = Tone::new(-1.0, 0.5);
        assert!(Sweeper::new(SweepConfig::new(104e6, 105e6, 256), low.rate).unwrap().sweep(&mut low).is_err());
    }

    #[test]
    fn full_scale_tone_on_a_bin_is_zero_db_or_one_linear() {
        let step = 2.048e6 / 512.0;
        let mut dev = Tone::new(100e6 + 10.0 * step, 1.0);
        let mut cfg = SweepConfig::new(100e6, 100e6, 512);
        let (hz, db) = peak(&Sweeper::new(cfg.clone(), dev.rate).unwrap().sweep(&mut dev).unwrap());
        assert_eq!(hz, 100e6 + 10.0 * step);
        assert!(db.abs() < 0.01, "{db}");
        cfg.linear = true;
        let (_, p) = peak(&Sweeper::new(cfg, dev.rate).unwrap().sweep(&mut dev).unwrap());
        assert!((p - 1.0).abs() < 1e-3, "{p}");
    }

    #[test]
    fn baseline_is_subtracted_per_bin() {
        let cfg = SweepConfig::new(99e6, 101e6, 128);
        let mut dev = Tone::new(100.3e6, 0.3);
        let mut plain = Sweeper::new(cfg.clone(), dev.rate).unwrap();
        let n = plain.bins_per_sweep();
        let before = plain.sweep(&mut dev).unwrap();
        let baseline: Vec<f32> = (0..n).map(|i| i as f32 * 0.1).collect();
        assert!(Sweeper::new(SweepConfig { baseline: Some(vec![0.0; n + 1]), ..cfg.clone() }, dev.rate).is_err());
        let after = Sweeper::new(SweepConfig { baseline: Some(baseline.clone()), ..cfg }, dev.rate).unwrap().sweep(&mut dev).unwrap();
        let flat = |rows: &[Row]| rows.iter().flat_map(|r| r.values.clone()).collect::<Vec<_>>();
        for ((b, a), base) in flat(&before).iter().zip(flat(&after)).zip(baseline) {
            assert!((b - a - base).abs() < 1e-3, "{b} - {a} != {base}");
        }
    }

    /// A narrow radio is stepped across the range at its passband, waiting for it at each step,
    /// and its own meter makes one row; past its range the part swept is kept.
    #[test]
    fn a_narrow_radio_is_stepped_and_its_meter_read() {
        use crate::classify::tests::Slow;
        let mut sw = Sweeper::new(SweepConfig::new(7.0e6, 7.009e6, 512), 10e3).unwrap();
        let mut dev = Slow::new(4_000, None);
        let rows = loop {
            if let Some(rows) = sw.poll(&mut dev, 3_000).unwrap() {
                break rows;
            }
        };
        // 3 kHz steps: 7.000, 7.003, 7.006 and 7.009 MHz; the test radio's meter reads its dial in MHz.
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].start_hz, rows[0].step_hz, &rows[0].values[..]), (7.0e6, 3e3, &[7.0f32; 4][..]));
        assert_eq!(dev.1, 7.009e6);
        // A wide range keeps to 200 steps.
        let n = Narrow { passband_hz: (0.0, 3e3), tuning: false, tunable: true, level_db: None, snr_db: None };
        assert_eq!(narrow_steps(87.5e6, 108e6, &n).1, NARROW_STEPS);
        // A radio that never gets there: the sweep says so.
        let mut sw = Sweeper::new(SweepConfig::new(7.0e6, 7.009e6, 512), 10e3).unwrap();
        let mut dev = Slow::new(u64::MAX, None);
        let e = loop {
            match sw.poll(&mut dev, 50_000) {
                Ok(None) => continue,
                r => break r.unwrap_err(),
            }
        };
        assert!(e.to_string().contains("within 20 s"), "{e}");
    }
}
