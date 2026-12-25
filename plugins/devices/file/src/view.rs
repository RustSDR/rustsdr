//! The recording viewer's logic (the app's Workbench tab, Recording page): the spectrogram of a
//! stretch of a [`Recording`] read in chunks, a channel cut out of it (mixed to 0 Hz, decimated and
//! low-passed), its amplitude, frequency, phase and I/Q traces, a slicer, the symbol rate between
//! two cursors, a level trigger that captures a channel each time a burst starts, and float WAV
//! files for exports. Receive only.

use crate::Recording;
use sdr_core::{Complex32, Result};
use sdr_dsp::{Decimator, Fir, Nco, Spectrum};
use std::collections::VecDeque;
use std::f64::consts::TAU;

/// The strongest of up to this many FFTs makes one column when a column spans more samples than
/// one FFT, so a short burst still shows when zoomed out.
const PER_COLUMN: u64 = 4;
/// A column past the end of the file (dB).
const EMPTY_DB: f32 = -200.0;
/// Taps of the channel's final low-pass.
const TAPS: usize = 63;

/// `cols` columns of `fft` bins each (dB, negative frequencies first, full-scale tone 0 dB), one
/// column per `step` samples from sample `start`. Only the samples the FFTs need are read.
pub fn spectrogram(rec: &mut Recording, start: u64, step: u64, cols: usize, fft: usize) -> Result<Vec<Vec<f32>>> {
    spectrogram_max(rec, start, step, cols, fft, PER_COLUMN)
}

/// [`spectrogram`] with the strongest of up to `per_column` FFTs a column: as many as a column
/// holds makes every sample count (nothing between the FFTs is missed).
pub fn spectrogram_max(rec: &mut Recording, start: u64, step: u64, cols: usize, fft: usize, per_column: u64) -> Result<Vec<Vec<f32>>> {
    let mut spec = Spectrum::new(fft, fft);
    spec.alpha = 1.0;
    let mut buf = vec![Complex32::default(); fft];
    let k = (step / fft as u64).clamp(1, per_column.max(1));
    let mut out = Vec::with_capacity(cols);
    for c in 0..cols as u64 {
        let mut col = vec![EMPTY_DB; fft];
        for j in 0..k {
            let n = rec.read_at(start + c * step + j * step / k, &mut buf)?;
            if n == 0 {
                break;
            }
            buf[n..].fill(Complex32::default());
            if let Some(f) = spec.push(&buf) {
                col.iter_mut().zip(f).for_each(|(a, b)| *a = a.max(b));
            }
        }
        out.push(col);
    }
    Ok(out)
}

/// A channel: its centre relative to the recording's centre, and its width (Hz).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Channel {
    pub offset_hz: f64,
    pub bandwidth_hz: f64,
}

/// A channel cut out of a stream: mixed to 0 Hz, decimated to at least twice its width, then
/// low-passed to its width.
pub struct Channelizer {
    nco: Nco,
    dec: Decimator,
    fir: Fir,
    tmp: Vec<Complex32>,
    /// The output's sample rate.
    pub rate: f64,
}

impl Channelizer {
    pub fn new(ch: Channel, rate: f64) -> Self {
        let factor = (rate / (2.0 * ch.bandwidth_hz.max(1.0))).floor().max(1.0) as usize;
        let out = rate / factor as f64;
        Self { nco: Nco::new(ch.offset_hz, rate), dec: Decimator::new(factor), fir: Fir::lowpass(TAPS, (ch.bandwidth_hz / 2.0 / out).min(0.49)), tmp: Vec::new(), rate: out }
    }

    /// Input samples per output sample.
    pub fn factor(&self) -> usize {
        self.dec.factor()
    }

    /// Output samples by which the output lags the input (both filters' group delay).
    pub fn delay(&self) -> usize {
        (TAPS - 1) / 2 + if self.factor() > 1 { 4 } else { 0 }
    }

    /// Appends the channel of `input` to `out`.
    pub fn process(&mut self, input: &[Complex32], out: &mut Vec<Complex32>) {
        self.tmp.clear();
        self.tmp.extend_from_slice(input);
        self.nco.mix(&mut self.tmp);
        let from = out.len();
        self.dec.process(&self.tmp, out);
        self.fir.process(&mut out[from..]);
    }
}

/// The channel of one stretch of IQ at `rate`, lined up with it (output sample k is input sample
/// k × factor), and the channel's sample rate.
pub fn channel(iq: &[Complex32], rate: f64, ch: Channel) -> (Vec<Complex32>, f64) {
    let mut c = Channelizer::new(ch, rate);
    let (factor, delay) = (c.factor(), c.delay());
    let mut out = Vec::with_capacity(iq.len() / factor + delay + 1);
    c.process(iq, &mut out);
    c.process(&vec![Complex32::default(); delay * factor + factor], &mut out);
    out.drain(..delay.min(out.len()));
    out.truncate(iq.len().div_ceil(factor));
    (out, c.rate)
}

/// What a trace shows of the channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Trace {
    #[default]
    Amplitude,
    /// Instantaneous frequency (Hz).
    Frequency,
    /// Phase (radians).
    Phase,
    I,
    Q,
}

impl Trace {
    pub const ALL: [Trace; 5] = [Trace::Amplitude, Trace::Frequency, Trace::Phase, Trace::I, Trace::Q];

    pub fn name(self) -> &'static str {
        match self {
            Trace::Amplitude => "Amplitude",
            Trace::Frequency => "Frequency",
            Trace::Phase => "Phase",
            Trace::I => "I",
            Trace::Q => "Q",
        }
    }
}

/// One trace of a channel at `rate`.
pub fn trace(ch: &[Complex32], rate: f64, t: Trace) -> Vec<f32> {
    match t {
        Trace::Amplitude => ch.iter().map(|z| z.norm()).collect(),
        Trace::Frequency => (0..ch.len()).map(|k| if k == 0 { 0.0 } else { ((ch[k] * ch[k - 1].conj()).arg() as f64 * rate / TAU) as f32 }).collect(),
        Trace::Phase => ch.iter().map(|z| z.arg()).collect(),
        Trace::I => ch.iter().map(|z| z.re).collect(),
        Trace::Q => ch.iter().map(|z| z.im).collect(),
    }
}

/// The slicing level between the two levels of `v` (on/off, mark/space): two-means, starting from
/// halfway between the lowest and highest value.
pub fn threshold(v: &[f32]) -> f32 {
    let (lo, hi) = v.iter().fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
    if v.is_empty() {
        return 0.0;
    }
    let mut t = (lo + hi) / 2.0;
    for _ in 0..10 {
        let (mut a, mut na, mut b, mut nb) = (0.0f64, 0usize, 0.0f64, 0usize);
        for &x in v {
            if x > t {
                (b, nb) = (b + x as f64, nb + 1);
            } else {
                (a, na) = (a + x as f64, na + 1);
            }
        }
        if na == 0 || nb == 0 {
            break;
        }
        t = ((a / na as f64 + b / nb as f64) / 2.0) as f32;
    }
    t
}

/// Above the level: true.
pub fn slice(v: &[f32], level: f32) -> Vec<bool> {
    v.iter().map(|&x| x > level).collect()
}

/// Sliced samples at `rate` as a pulse train for the burst table: µs, mark first, gap and mark
/// alternating, ending with a gap of at least `closing_us`. Empty without a mark.
pub fn pulses_us(bits: &[bool], rate: f64, closing_us: u32) -> Vec<u32> {
    let Some(first) = bits.iter().position(|&b| b) else { return Vec::new() };
    let mut runs: Vec<usize> = Vec::new();
    let mut level = !bits[first];
    for &b in &bits[first..] {
        if b != level {
            level = b;
            runs.push(0);
        }
        *runs.last_mut().unwrap() += 1;
    }
    let mut p: Vec<u32> = runs.iter().map(|&n| (n as f64 * 1e6 / rate).round().max(1.0) as u32).collect();
    if level {
        p.push(closing_us);
    } else if let Some(g) = p.last_mut() {
        *g = (*g).max(closing_us);
    }
    p
}

/// Period (s) and rate (symbols/s) of `n` symbols between cursors at `a` and `b` seconds.
pub fn symbol_rate(a: f64, b: f64, n: usize) -> Option<(f64, f64)> {
    let period = (b - a).abs() / n.max(1) as f64;
    (n > 0 && period > 0.0).then(|| (period, 1.0 / period))
}

/// The value of `v` (`rate` samples a second, its first sample at 0 s) in the middle of each of
/// the `n` symbols between `a` and `b` seconds; symbols outside `v` are left out.
pub fn symbol_values(v: &[f32], rate: f64, a: f64, b: f64, n: usize) -> Vec<f32> {
    let Some((period, _)) = symbol_rate(a, b, n) else { return Vec::new() };
    let from = a.min(b);
    (0..n).map(|k| from + (k as f64 + 0.5) * period).filter(|&t| t >= 0.0).filter_map(|t| v.get((t * rate) as usize).copied()).collect()
}

/// Symbols demodulated from the span between the cursors.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Symbols {
    /// Each symbol's value: the trace's, or its phase in degrees (0–360) for PSK.
    pub values: Vec<f32>,
    /// The levels the symbols sit at, lowest first.
    pub levels: Vec<f32>,
    /// The slicing levels between them.
    pub slicing: Vec<f32>,
    /// RMS distance of the values from their levels.
    pub noise: f32,
    /// log2(levels) bits a symbol, highest first: the level's number (the lowest, or 0°, is all zeros).
    pub bits: Vec<bool>,
}

impl Symbols {
    /// Bits for `idx` (the level of each symbol) out of `n` levels.
    fn with_bits(mut self, idx: &[usize], n: usize) -> Self {
        let per = n.max(2).trailing_zeros();
        self.bits = idx.iter().flat_map(|&i| (0..per).rev().map(move |b| i >> b & 1 == 1)).collect();
        self
    }
}

/// `values` (one per symbol, from [`symbol_values`]) as `n` levels (2 or 4): the levels by
/// k-means from the quantiles, sliced halfway between them, or at `level` for 2 levels when given.
pub fn levels(values: &[f32], n: usize, level: Option<f32>) -> Symbols {
    let n = n.clamp(2, 8);
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    if sorted.is_empty() {
        return Symbols::default();
    }
    let mut c: Vec<f32> = (0..n).map(|k| sorted[(2 * k + 1) * sorted.len() / (2 * n)]).collect();
    for _ in 0..20 {
        let mut sum = vec![(0.0f64, 0usize); n];
        for &v in values {
            let k = (0..n).min_by(|&a, &b| (v - c[a]).abs().total_cmp(&(v - c[b]).abs())).unwrap_or(0);
            sum[k] = (sum[k].0 + v as f64, sum[k].1 + 1);
        }
        c.iter_mut().zip(&sum).filter(|(_, s)| s.1 > 0).for_each(|(c, s)| *c = (s.0 / s.1 as f64) as f32);
        c.sort_by(f32::total_cmp);
    }
    let slicing: Vec<f32> = match level {
        Some(l) if n == 2 => vec![l],
        _ => c.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect(),
    };
    let idx: Vec<usize> = values.iter().map(|&v| slicing.iter().filter(|&&s| v > s).count()).collect();
    let noise = (idx.iter().zip(values).map(|(&i, &v)| (v - c[i]).powi(2)).sum::<f32>() / values.len() as f32).sqrt();
    Symbols { values: values.to_vec(), levels: c, slicing, noise, bits: Vec::new() }.with_bits(&idx, n)
}

/// M-PSK (`m` = 2, 4 or 8) of the channel `ch` (`rate`, its first sample at 0 s): the sample in
/// the middle of each of the `n` symbols between `a` and `b` seconds, with the carrier's turn per
/// symbol (from x^m, symbol to symbol) and its constant phase (from the mean of x^m) taken out, so
/// the symbols sit at k × 360/m degrees.
// shortcut: the turn per symbol is found within ±180/m degrees only (a channel centred on the signal); add a coarse x^m spectral line first for signals further off.
pub fn psk(ch: &[Complex32], rate: f64, a: f64, b: f64, n: usize, m: usize) -> Symbols {
    let m = m.clamp(2, 8);
    let Some((period, _)) = symbol_rate(a, b, n) else { return Symbols::default() };
    let from = a.min(b);
    let s: Vec<Complex32> = (0..n).map(|k| from + (k as f64 + 0.5) * period).filter(|&t| t >= 0.0).filter_map(|t| ch.get((t * rate) as usize).copied()).collect();
    let pow = |z: Complex32| z.powu(m as u32);
    let turn = s.windows(2).map(|w| pow(w[1]) * pow(w[0]).conj()).sum::<Complex32>().arg() / m as f32;
    let s: Vec<Complex32> = s.iter().enumerate().map(|(k, z)| z * Complex32::from_polar(1.0, -turn * k as f32)).collect();
    let phase0 = s.iter().map(|&z| pow(z)).sum::<Complex32>().arg() / m as f32;
    let step = 360.0 / m as f32;
    let values: Vec<f32> = s.iter().map(|z| (z.arg() - phase0).to_degrees().rem_euclid(360.0)).collect();
    let idx: Vec<usize> = values.iter().map(|&v| (v / step).round() as usize % m).collect();
    let err = |v: f32, i: usize| (v - i as f32 * step + 180.0).rem_euclid(360.0) - 180.0;
    let noise = (idx.iter().zip(&values).map(|(&i, &v)| err(v, i).powi(2)).sum::<f32>() / values.len().max(1) as f32).sqrt();
    let levels = (0..m).map(|k| k as f32 * step).collect();
    let slicing = (0..m).map(|k| (k as f32 + 0.5) * step).collect();
    Symbols { values, levels, slicing, noise, bits: Vec::new() }.with_bits(&idx, m)
}

/// A channel window taken by the [`Trigger`].
#[derive(Clone, Debug)]
pub struct Capture {
    pub iq: Vec<Complex32>,
    pub rate: f64,
    /// The channel's frequency (Hz).
    pub freq: f64,
    /// Seconds since the trigger was armed, at the start of the window.
    pub at_s: f64,
    /// The highest level in the window (dBFS).
    pub peak_db: f32,
}

/// Level trigger: watches one channel of the radio and captures a time window of it (some time
/// before the trigger and some after) each time its level rises above `level_db`.
pub struct Trigger {
    ch: Channel,
    pub level_db: f32,
    pre_s: f64,
    post_s: f64,
    /// (radio centre, radio rate) the channelizer is set up for.
    tuned: (f64, f64),
    chan: Option<Channelizer>,
    ring: VecDeque<Complex32>,
    taking: Option<(Capture, usize)>,
    power: f32,
    /// The level fell below the trigger level since the last capture.
    ready: bool,
    /// Channel samples seen since armed.
    seen: u64,
    out: Vec<Complex32>,
}

impl Trigger {
    pub fn new(ch: Channel, level_db: f32, pre_s: f64, post_s: f64) -> Self {
        Self { ch, level_db, pre_s, post_s, tuned: (0.0, 0.0), chan: None, ring: VecDeque::new(), taking: None, power: 0.0, ready: false, seen: 0, out: Vec::new() }
    }

    /// The channel's level now (dBFS), averaged over about half a millisecond.
    pub fn now_db(&self) -> f32 {
        10.0 * self.power.max(1e-20).log10()
    }

    /// Feeds a block of the radio tuned to `centre` at `rate`; returns the windows that finished.
    pub fn push(&mut self, centre: f64, rate: f64, block: &[Complex32]) -> Vec<Capture> {
        if self.tuned != (centre, rate) || self.chan.is_none() {
            // Retuned: start over.
            (self.tuned, self.chan, self.taking, self.ready) = ((centre, rate), Some(Channelizer::new(self.ch, rate)), None, false);
            self.ring.clear();
        }
        let chan = self.chan.as_mut().unwrap();
        let (r, delay) = (chan.rate, chan.delay() as u64);
        self.out.clear();
        chan.process(block, &mut self.out);
        let (pre, post) = ((self.pre_s * r) as usize, ((self.post_s * r) as usize).max(2));
        let alpha = (1.0 / (5e-4 * r)).min(1.0) as f32;
        let mut done = Vec::new();
        for &z in &self.out {
            self.power += alpha * (z.norm_sqr() - self.power);
            let db = self.now_db();
            self.seen += 1;
            if let Some((c, left)) = &mut self.taking {
                c.iq.push(z);
                c.peak_db = c.peak_db.max(db);
                *left -= 1;
                if *left == 0 {
                    done.push(self.taking.take().unwrap().0);
                }
            } else if db < self.level_db {
                self.ready = true;
            } else if self.ready {
                self.ready = false;
                let mut iq: Vec<Complex32> = self.ring.iter().copied().collect();
                iq.push(z);
                // The filters' delay: the window starts this much earlier on air.
                let at_s = self.seen.saturating_sub(iq.len() as u64 + delay) as f64 / r;
                // The trigger sample is the first of the `post` after it.
                self.taking = Some((Capture { iq, rate: r, freq: centre + self.ch.offset_hz, at_s, peak_db: db }, post - 1));
            }
            self.ring.push_back(z);
            if self.ring.len() > pre {
                self.ring.pop_front();
            }
        }
        done
    }
}

/// A 32-bit float WAV with `channels` interleaved channels at `rate`: an IQ file (2 channels)
/// that RustSDR and other SDR programs open, or a trace (1).
pub fn wav(channels: u16, rate: f64, samples: impl IntoIterator<Item = f32>) -> Vec<u8> {
    let spec = hound::WavSpec { channels, sample_rate: rate.round().max(1.0) as u32, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut out = std::io::Cursor::new(Vec::new());
    {
        // Writing to memory cannot fail.
        let mut w = hound::WavWriter::new(&mut out, spec).expect("WAV header");
        for s in samples {
            w.write_sample(s).expect("WAV sample");
        }
        w.finalize().expect("WAV end");
    }
    out.into_inner()
}

/// IQ as the interleaved samples of a 2-channel WAV.
pub fn interleave(iq: &[Complex32]) -> impl Iterator<Item = f32> + '_ {
    iq.iter().flat_map(|z| [z.re, z.im])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileDevices;
    use std::path::PathBuf;

    /// A temp cf32 file of `iq`, removed when dropped.
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            _ = std::fs::remove_file(&self.0);
        }
    }
    fn temp(name: &str, iq: &[Complex32]) -> Temp {
        let p = std::env::temp_dir().join(format!("rustsdr-view-{}-{name}.cf32", std::process::id()));
        std::fs::write(&p, iq.iter().flat_map(|z| [z.re.to_le_bytes(), z.im.to_le_bytes()]).flatten().collect::<Vec<u8>>()).unwrap();
        Temp(p)
    }
    fn open(t: &Temp, rate: f64) -> Recording {
        FileDevices::default().recording(&format!("{}?rate={rate}", t.0.display())).unwrap()
    }
    fn tone(n: usize, hz: f64, rate: f64, amp: f32) -> Vec<Complex32> {
        (0..n).map(|k| Complex32::from_polar(amp, (TAU * hz * k as f64 / rate) as f32)).collect()
    }
    /// Silence with an on-off keyed tone at `hz` from `on` for `len` samples, then `bits` at `sps`.
    fn ook(n: usize, hz: f64, rate: f64, bits: &[bool], from: usize, sps: usize) -> Vec<Complex32> {
        let t = tone(n, hz, rate, 0.5);
        (0..n).map(|k| if k >= from && bits.get((k - from) / sps).copied().unwrap_or(false) { t[k] } else { Complex32::default() }).collect()
    }

    #[test]
    fn read_at_reads_a_chunk_anywhere() {
        let iq: Vec<Complex32> = (0..1000).map(|k| Complex32::new(k as f32, 0.0)).collect();
        let t = temp("read", &iq);
        let mut r = open(&t, 1000.0);
        assert_eq!((r.len, r.rate), (1000, 1000.0));
        let mut buf = [Complex32::default(); 8];
        assert_eq!(r.read_at(500, &mut buf).unwrap(), 8);
        assert_eq!(buf[0].re, 500.0);
        assert_eq!(r.read_at(996, &mut buf).unwrap(), 4, "short at the end, no looping");
        assert_eq!(r.read_at(5000, &mut buf).unwrap(), 0);
        assert!(FileDevices::default().recording("/does/not/exist.cf32?rate=1").is_err());
    }

    #[test]
    fn spectrogram_shows_the_tone_and_a_burst_when_zoomed_out() {
        let rate = 1e6;
        // A tone at +250 kHz everywhere, and a burst at -125 kHz only in samples 40000..40256.
        let mut iq = tone(100_000, 250e3, rate, 0.5);
        let burst = tone(256, -125e3, rate, 0.5);
        iq[40_000..40_256].iter_mut().zip(&burst).for_each(|(a, b)| *a += b);
        let t = temp("spec", &iq);
        let mut r = open(&t, rate);
        let cols = spectrogram(&mut r, 0, 10_000, 12, 256).unwrap();
        assert_eq!((cols.len(), cols[0].len()), (12, 256));
        let peak = |c: &[f32]| c.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert_eq!(peak(&cols[0]), 128 + 64, "+250 kHz is a quarter of the bins above the middle");
        // Column 4 covers 40000..50000; its four FFTs start at 40000, 42500, ...: the burst shows.
        let burst_bin = 128 - 32;
        assert!(cols[4][burst_bin] > -20.0, "the burst: {} dB", cols[4][burst_bin]);
        assert!(cols[3][burst_bin] < -60.0, "no burst before: {} dB", cols[3][burst_bin]);
        assert!(cols[11].iter().all(|&d| d == EMPTY_DB), "past the end");
    }

    #[test]
    fn channel_traces_show_the_signal_and_reject_its_neighbour() {
        let rate = 1e6;
        // Wanted: +100 kHz offset, a further +3 kHz inside the channel. Neighbour: -200 kHz.
        let iq: Vec<Complex32> = tone(50_000, 103e3, rate, 0.3).iter().zip(tone(50_000, -200e3, rate, 0.6)).map(|(a, b)| a + b).collect();
        let t = temp("chan", &iq);
        let mut r = open(&t, rate);
        let mut buf = vec![Complex32::default(); r.len as usize];
        r.read_at(0, &mut buf).unwrap();
        let (ch, out_rate) = channel(&buf, rate, Channel { offset_hz: 100e3, bandwidth_hz: 20e3 });
        assert_eq!((out_rate, ch.len()), (40e3, 2000));
        let mid = &ch[200..1800];
        let amp = trace(mid, out_rate, Trace::Amplitude);
        assert!(amp.iter().all(|a| (a - 0.3).abs() < 0.02), "only the wanted signal: {:?}", &amp[..4]);
        let f = trace(mid, out_rate, Trace::Frequency);
        assert!(f[1..].iter().all(|f| (f - 3e3).abs() < 50.0), "3 kHz in the channel: {}", f[1]);
        let (i, q) = (trace(mid, out_rate, Trace::I), trace(mid, out_rate, Trace::Q));
        let ph = trace(mid, out_rate, Trace::Phase);
        assert!((q[7].atan2(i[7]) - ph[7]).abs() < 1e-4, "phase is the angle of I and Q");
    }

    #[test]
    fn slicer_cursors_and_symbol_values() {
        let (rate, sps) = (1e6, 100);
        let bits = [true, false, true, true, false, false, true, false];
        let iq = ook(20_000, 50e3, rate, &bits, 5_000, sps * 10);
        let t = temp("slice", &iq);
        let mut r = open(&t, rate);
        let mut buf = vec![Complex32::default(); r.len as usize];
        r.read_at(0, &mut buf).unwrap();
        let (ch, out_rate) = channel(&buf, rate, Channel { offset_hz: 50e3, bandwidth_hz: 50e3 });
        let amp = trace(&ch, out_rate, Trace::Amplitude);
        let level = threshold(&amp);
        assert!((level - 0.25).abs() < 0.08, "halfway between 0 and 0.5: {level}");
        // Symbols are 1 ms long (1000 samples at 1 MS/s): cursors at 5 ms and 13 ms span 8.
        let (period, sym_rate) = symbol_rate(0.005, 0.013, 8).unwrap();
        assert!((period - 1e-3).abs() < 1e-12 && (sym_rate - 1000.0).abs() < 1e-6);
        let sliced: Vec<bool> = symbol_values(&amp, out_rate, 0.013, 0.005, 8).iter().map(|&v| v > level).collect();
        assert_eq!(sliced, bits, "cursors in either order");
        assert_eq!(symbol_values(&amp, out_rate, -0.002, 0.006, 8).len(), 6, "symbols before the trace are left out");
        assert_eq!(symbol_rate(0.1, 0.1, 8), None);
        assert_eq!(symbol_rate(0.0, 0.1, 0), None);
        // The pulse train for the burst table: 1 ms mark, 1 ms gap, 2 ms mark, 2 ms gap, 1 ms mark, closing gap.
        let p = pulses_us(&slice(&amp, level), out_rate, 10_000);
        assert_eq!(p.len(), 6, "{p:?}");
        for (got, want) in p.iter().zip([1000, 1000, 2000, 2000, 1000]) {
            assert!(got.abs_diff(want) <= 50, "{p:?}");
        }
        assert!(p[5] >= 10_000);
        assert!(pulses_us(&[false; 10], 1e3, 10_000).is_empty());
        assert_eq!(pulses_us(&[true, true, false], 1e3, 10_000), vec![2000, 10_000]);
    }

    /// 4-level FSK on the frequency trace: the levels at ±1, ±3 kHz, the slicing between them, the
    /// noise small, and the symbols' bits back; noise alone has a noise as big as its level spacing.
    #[test]
    fn four_levels_per_symbol() {
        let syms: Vec<usize> = (0..200).map(|k| (k * 7 + k / 3) % 4).collect();
        let values: Vec<f32> = syms.iter().enumerate().map(|(k, &s)| -3000.0 + 2000.0 * s as f32 + ((k * 37 % 11) as f32 - 5.0) * 40.0).collect();
        let s = levels(&values, 4, None);
        assert!(s.levels.iter().zip([-3000.0, -1000.0, 1000.0, 3000.0]).all(|(a, b)| (a - b).abs() < 50.0), "{:?}", s.levels);
        assert!(s.slicing.iter().zip([-2000.0, 0.0, 2000.0]).all(|(a, b)| (a - b).abs() < 50.0), "{:?}", s.slicing);
        assert!(s.noise < 200.0, "{}", s.noise);
        let want: Vec<bool> = syms.iter().flat_map(|&i| [i & 2 != 0, i & 1 != 0]).collect();
        assert_eq!(s.bits, want);
        // Two levels at a given slicing level.
        assert_eq!(levels(&[0.1, 0.9, 0.2, 0.8], 2, Some(0.5)).bits, [false, true, false, true]);
        assert_eq!(levels(&[], 4, None), Symbols::default());
        // Uniform noise: the levels are no better than the spread.
        let flat: Vec<f32> = (0..400).map(|k| (k * 7919 % 400) as f32).collect();
        let n = levels(&flat, 4, None);
        assert!(n.noise > 0.2 * (n.levels[1] - n.levels[0]), "{n:?}");
    }

    /// QPSK and 8PSK at 10 samples a symbol, a little off-centre with any phase: the symbols come
    /// back (up to the phase ambiguity: every symbol turned by the same step), with a small noise.
    #[test]
    fn psk_symbols_and_noise() {
        let rate = 48_000.0;
        for m in [2usize, 4, 8] {
            let syms: Vec<usize> = (0..300).map(|k| (k * 5 + k * k / 7) % m).collect();
            let ch: Vec<Complex32> = (0..3000).map(|i| Complex32::from_polar(1.0, (TAU * syms[i / 10] as f64 / m as f64) as f32 + 0.7 + 0.0004 * i as f32)).collect();
            let s = psk(&ch, rate, 0.0, 3000.0 / rate, 300, m);
            assert_eq!(s.values.len(), 300);
            assert!(s.noise < 2.0, "{m}-PSK noise {}°", s.noise);
            let got: Vec<usize> = s.bits.chunks(m.trailing_zeros() as usize).map(|c| c.iter().fold(0, |a, &b| a * 2 + b as usize)).collect();
            let shift = (got[0] + m - syms[0]) % m;
            assert!(got.iter().zip(&syms).all(|(g, w)| *g == (w + shift) % m), "{m}-PSK symbols differ");
            assert_eq!(s.levels.len(), m);
        }
        // Noise: the phase error is about as wide as a step.
        let mut x = 1u32;
        let noise: Vec<Complex32> = (0..3000).map(|_| { x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); Complex32::from_polar(1.0, x as f32 / u32::MAX as f32 * std::f32::consts::TAU) }).collect();
        assert!(psk(&noise, rate, 0.0, 3000.0 / rate, 300, 4).noise > 15.0);
    }

    #[test]
    fn trigger_captures_each_burst_with_its_lead_in() {
        let rate = 1e6;
        let mut iq = ook(200_000, -80e3, rate, &[true], 50_000, 2_000);
        iq[150_000..152_000].copy_from_slice(&ook(2_000, -80e3, rate, &[true], 0, 2_000));
        let t = temp("trig", &iq);
        let mut r = open(&t, rate);
        let mut trig = Trigger::new(Channel { offset_hz: -80e3, bandwidth_hz: 20e3 }, -20.0, 1e-3, 4e-3);
        let mut caps = Vec::new();
        let mut buf = vec![Complex32::default(); 8192];
        let mut at = 0;
        while let Ok(n @ 1..) = r.read_at(at, &mut buf) {
            caps.extend(trig.push(433.92e6, rate, &buf[..n]));
            at += n as u64;
        }
        assert_eq!(caps.len(), 2, "one capture per burst");
        for (c, start) in caps.iter().zip([0.050, 0.150]) {
            assert_eq!(c.rate, 40e3);
            assert_eq!(c.freq, 433.92e6 - 80e3);
            assert_eq!(c.iq.len(), 40 + 160, "1 ms before, 4 ms after");
            assert!((c.at_s + 1e-3 - start).abs() < 2e-4, "triggered at {} s", c.at_s + 1e-3);
            assert!(c.peak_db > -7.0, "peak {}", c.peak_db);
        }
        // Too high a level never triggers; a retune starts over.
        let mut quiet = Trigger::new(Channel { offset_hz: -80e3, bandwidth_hz: 20e3 }, 10.0, 1e-3, 4e-3);
        assert!(quiet.push(1e8, rate, &iq).is_empty());
        assert!(quiet.push(2e8, rate, &iq[..10]).is_empty());
    }

    #[test]
    fn wav_exports_open_again() {
        let iq = tone(1000, 1e3, 48e3, 0.5);
        let dev = FileDevices::default();
        dev.add_bytes("x_100000000Hz.wav", wav(2, 48e3, interleave(&iq)));
        let mut r = dev.recording("x_100000000Hz.wav").unwrap();
        assert_eq!((r.rate, r.freq, r.len), (48e3, 1e8, 1000));
        let mut buf = [Complex32::default(); 3];
        r.read_at(2, &mut buf).unwrap();
        assert_eq!(buf[0], iq[2]);
        dev.add_bytes("mono.wav", wav(1, 8e3, [0.5f32; 4]));
        assert!(dev.recording("mono.wav").is_err(), "a trace is not an IQ file");
    }
}
