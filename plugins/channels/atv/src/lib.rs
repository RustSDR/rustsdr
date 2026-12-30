//! Analog TV receiver: composite video from FM (5.8 GHz FPV, amateur ATV) or AM-VSB with negative
//! modulation, 625/50 and 525/60 line timing (auto-detected from the field rate), PAL and NTSC colour.
//! Written from the ITU-R BT.470 / BT.1700 timing tables and the public descriptions of PAL and NTSC.
//!
//! Pipeline: demodulate → smoothed sync slicer → H flywheel (phase + line length loop) → V sync from
//! broad pulses → per line: clamp to the back porch, scale by the sync amplitude, optional burst-locked
//! chroma demodulation → weave both fields (or double lines when only one field parity arrives).
//! Emits `video` {width, height, format: gray8 | rgb8, fps, pixels_b64} and `atv_status` events.
//!
//! Weak-signal help once the line timing is locked: the H flywheel follows a matched filter (the
//! ideal sync pulse correlated over ±1.5 µs) instead of the slicer, field syncs are found from whole
//! broad-pulse averages, lines with a missing sync or wrong levels keep the previous frame's
//! (dropout concealment), and pixels are averaged over a few frames. An FM sound subcarrier
//! (6.5 MHz by default) in the demodulated composite becomes channel audio at 48 kHz.
//! [`synth`] is the transmitter side: test patterns, composite encoder, FM and AM-VSB modulators.

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::Decimator;
use sdr_dsp::audio::{Biquad, Deemphasis, FmDiscriminator};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f64::consts::{PI, TAU};

pub mod synth;
#[cfg(test)]
mod tests;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(AtvPlugin);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Demod {
    #[default]
    Fm,
    /// AM-VSB, negative modulation (sync tips = maximum carrier).
    Am,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Standard {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "625")]
    S625,
    #[serde(rename = "525")]
    S525,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub demod: Demod,
    pub standard: Standard,
    pub colour: bool,
    /// Peak deviation (sync tip to peak white spans twice this). Only scales the discriminator:
    /// levels are taken from the sync pulses.
    pub fm_deviation_hz: f64,
    /// FM video de-emphasis (14 dB shelf), for transmitters that pre-emphasise.
    pub deemphasis: bool,
    /// Swap black and white (inverted FM spectrum, positive AM modulation).
    pub invert: bool,
    pub max_fps: u32,
    /// Temporal noise reduction: each pixel averages about this many frames (1 = off, up to 4);
    /// large changes (motion) pass straight through.
    pub nr_frames: u32,
    /// FM sound subcarrier above the video (6.5 MHz FPV, 6.0 or 5.5 MHz in some systems), 0 = off.
    /// Needs a sample rate above twice this (about 14 MS/s for 6.5 MHz).
    pub audio_subcarrier_hz: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            demod: Demod::Fm,
            standard: Standard::Auto,
            colour: true,
            fm_deviation_hz: 5_000_000.0,
            deemphasis: false,
            invert: false,
            max_fps: 10,
            nr_frames: 2,
            audio_subcarrier_hz: 6_500_000.0,
        }
    }
}

/// Line and field timing of one system (ITU-R BT.470 / BT.1700). Levels in IRE: blanking 0, white 100.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Std {
    name: &'static str,
    line_us: f64,
    lines: f64,
    sync_ire: f64,
    setup_ire: f64,
    /// From the 50 % point of the sync leading edge (0H).
    active_start_us: f64,
    active_us: f64,
    /// Lines from the field's first broad pulse to its first picture line.
    first_line: f64,
    rows_per_field: usize,
    fsc: f64,
    burst_start_us: f64,
    burst_us: f64,
    burst_ire: f64,
    pal: bool,
}

const S625: Std = Std {
    name: "625/50",
    line_us: 64.0,
    lines: 625.0,
    sync_ire: 300.0 / 7.0,
    setup_ire: 0.0,
    active_start_us: 10.5,
    active_us: 52.0,
    first_line: 22.0,
    rows_per_field: 288,
    fsc: 4_433_618.75,
    burst_start_us: 5.6,
    burst_us: 2.25,
    burst_ire: 150.0 / 7.0,
    pal: true,
};

const S525: Std = Std {
    name: "525/60",
    line_us: 286.0 / 4.5,
    lines: 525.0,
    sync_ire: 40.0,
    setup_ire: 7.5,
    active_start_us: 9.4,
    active_us: 52.6,
    first_line: 18.0,
    rows_per_field: 240,
    fsc: 315e6 / 88.0,
    burst_start_us: 5.3,
    burst_us: 2.5,
    burst_ire: 20.0,
    pal: false,
};

const US: f64 = 1e-6;
const MAX_W: usize = 720;
const AUDIO_RATE: f64 = 48_000.0;

struct AtvPlugin;

impl RxChannelPlugin for AtvPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "atv",
            name: "Analog TV video (FPV / ATV)",
            min_sample_rate: 2_000_000.0,
        }
    }

    /// Horizontal resolution follows the sample rate, so take everything up to HackRF's 20 MS/s.
    fn max_sample_rate(&self) -> Option<f64> {
        Some(20_000_000.0)
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Atv::new(s, input_rate)))
    }
}

pub struct Atv {
    s: Settings,
    fs: f64,
    std: Std,
    prev_iq: Complex32,
    /// Demodulated video; `buf[0]` is absolute sample `buf_start`.
    buf: Vec<f32>,
    buf_start: u64,
    pos: u64,
    // Sync slicer on a ~0.5 µs moving average.
    sm_len: usize,
    sm_sum: f64,
    sm_prev: f32,
    low: bool,
    fall_t: f64,
    /// Per-line-window (min, max, count) of the smoothed signal, and their running averages.
    win: (f32, f32, usize),
    est: Option<(f32, f32)>,
    sync_lvl: f32,
    blank_lvl: f32,
    noise_var: f32,
    // Horizontal flywheel, in absolute samples.
    line_start: f64,
    line_len: f64,
    hit: bool,
    h_score: f32,
    line_no: u64,
    // Vertical.
    t_v: f64,
    last_broad: f64,
    last_real_v: f64,
    vote: Option<bool>,
    detected: Option<Std>,
    v_score: f32,
    // Chroma: subcarrier phase offset (cycles), previous burst error, PAL switch, colour gain.
    psi: f64,
    e_prev: Option<(u64, f64)>,
    last_sw: f64,
    acc: f64,
    burst_score: f32,
    /// Line number of the last burst measured and whether it was steady.
    steady_prev: (u64, bool),
    // Frame.
    w: usize,
    h: usize,
    luma: Vec<u8>,
    rgb: Vec<u8>,
    /// Fields since a row of each parity was drawn.
    age: [u32; 2],
    frame_colour: bool,
    last_emit: u64,
    last_status: u64,
    scratch: [Vec<f32>; 5],
    /// Weak-signal path (matched-filter sync, broad-pulse averages, concealment); tests turn it
    /// off to compare with the plain slicer.
    mf: bool,
    prefix: Vec<f64>,
    vid: Vec<f32>,
    shelf: Shelf,
    sound: Option<Sound>,
}

impl Atv {
    pub fn new(s: Settings, fs: f64) -> Self {
        let std = if s.standard == Standard::S525 {
            S525
        } else {
            S625
        };
        let mut a = Self {
            fs,
            std,
            prev_iq: Complex32::default(),
            buf: Vec::new(),
            buf_start: 0,
            pos: 0,
            sm_len: ((0.5 * US * fs).round() as usize).max(1),
            sm_sum: 0.0,
            sm_prev: 0.0,
            low: false,
            fall_t: 0.0,
            win: (f32::MAX, f32::MIN, 0),
            est: None,
            sync_lvl: 0.0,
            blank_lvl: 0.0,
            noise_var: 0.0,
            line_start: 0.0,
            line_len: std.line_us * US * fs,
            hit: false,
            h_score: 0.0,
            line_no: 0,
            t_v: 0.0,
            last_broad: f64::MIN,
            last_real_v: f64::MIN,
            vote: None,
            detected: None,
            v_score: 0.0,
            psi: 0.0,
            e_prev: None,
            last_sw: 1.0,
            acc: 1.0,
            burst_score: 0.0,
            steady_prev: (u64::MAX, false),
            w: 0,
            h: 0,
            luma: Vec::new(),
            rgb: Vec::new(),
            age: [100; 2],
            frame_colour: false,
            last_emit: 0,
            last_status: 0,
            scratch: Default::default(),
            mf: true,
            prefix: Vec::new(),
            vid: Vec::new(),
            shelf: Shelf::de(fs),
            sound: Sound::new(fs, s.audio_subcarrier_hz),
            s,
        };
        a.alloc_frame();
        a
    }

    fn alloc_frame(&mut self) {
        self.w = ((self.std.active_us * US * self.fs).round() as usize).clamp(16, MAX_W);
        self.h = 2 * self.std.rows_per_field;
        self.luma = vec![0; self.w * self.h];
        self.rgb = vec![0; self.w * self.h * 3];
    }

    fn h_locked(&self) -> bool {
        self.h_score > 0.6
    }

    fn colour_capable(&self) -> bool {
        self.fs >= 2.5 * self.std.fsc
    }

    fn push(&mut self, v: f32, out: &mut ChannelOutput) {
        self.buf.push(v);
        self.pos += 1;
        let n = self.buf.len();
        self.sm_sum += v as f64;
        if n > self.sm_len {
            self.sm_sum -= self.buf[n - 1 - self.sm_len] as f64;
        }
        let sm = (self.sm_sum / self.sm_len as f64) as f32;
        // Time of the smoothed sample: the moving average delays by (len - 1) / 2.
        let t = (self.pos - 1) as f64 - (self.sm_len as f64 - 1.0) / 2.0;

        self.win = (self.win.0.min(sm), self.win.1.max(sm), self.win.2 + 1);
        if self.win.2 as f64 >= self.line_len {
            let (mn, mx, _) = self.win;
            self.est = Some(match self.est {
                Some((a, b)) => (a + 0.2 * (mn - a), b + 0.2 * (mx - b)),
                None => (mn, mx),
            });
            self.win = (f32::MAX, f32::MIN, 0);
        }

        if self.est.is_some() {
            let thr = 0.5 * (self.sync_lvl + self.blank_lvl);
            let hyst = 0.1 * (self.blank_lvl - self.sync_lvl).abs();
            let cross = |c: f32| t - 1.0 + ((c - self.sm_prev) / (sm - self.sm_prev)) as f64;
            if !self.low && sm < thr {
                self.low = true;
                self.fall_t = cross(thr);
            } else if self.low && sm > thr + hyst {
                self.low = false;
                let rise = cross(thr + hyst);
                self.pulse(self.fall_t, rise - self.fall_t, out);
            }
        }
        self.sm_prev = sm;

        while self.pos as f64 > self.line_start + 1.25 * self.line_len {
            self.end_line(out);
        }
    }

    /// A sync-level pulse starting at `te` (samples) lasting `width` samples.
    fn pulse(&mut self, te: f64, width: f64, out: &mut ChannelOutput) {
        if self.mf && self.h_locked() {
            return;
        }
        let w_us = width / self.fs / US;
        let hsync = (3.5..8.0).contains(&w_us);
        let broad = (12.0..40.0).contains(&w_us);
        if !(hsync || broad || (1.2..3.5).contains(&w_us)) {
            return;
        }
        if broad {
            if te - self.last_broad > 10.0 * self.line_len {
                self.vsync(te, out);
            }
            self.last_broad = te;
        }
        // Every pulse type starts on the line grid or half-way; those on the grid steer the flywheel.
        let k = ((te - self.line_start) / self.line_len).round();
        let err = te - (self.line_start + k * self.line_len);
        if err.abs() < 1.5 * US * self.fs {
            self.line_start += 0.3 * err;
            self.line_len =
                (self.line_len + 0.01 * err).clamp(62.0 * US * self.fs, 66.0 * US * self.fs);
            self.hit = true;
        } else if hsync && self.h_score < 0.3 {
            self.line_start += err;
        }
    }

    /// First broad pulse of a field.
    fn vsync(&mut self, te: f64, out: &mut ChannelOutput) {
        // Snap to the half-line grid: on a line start for one field, half-way for the other.
        let tv = if self.h_locked() {
            let half = (2.0 * (te - self.line_start) / self.line_len).round();
            self.line_start + half * self.line_len / 2.0
        } else {
            te
        };
        let dt_ms = (tv - self.last_real_v) / self.fs * 1e3;
        if (15.5..22.0).contains(&dt_ms) {
            let is625 = dt_ms > 18.3;
            if self.vote == Some(is625) {
                self.detected = Some(if is625 { S625 } else { S525 });
            }
            self.vote = Some(is625);
        }
        let field_len = self.std.lines / 2.0 * self.line_len;
        let expected = (tv - (self.t_v + field_len)).abs() < 2.0 * self.line_len;
        self.v_score = 0.7 * self.v_score + if expected { 0.3 } else { 0.0 };
        self.last_real_v = tv;
        self.new_field(tv, out);
    }

    fn new_field(&mut self, tv: f64, out: &mut ChannelOutput) {
        for a in &mut self.age {
            *a = (*a + 1).min(100);
        }
        if (self.pos - self.last_emit) as f64 >= self.fs / self.s.max_fps.clamp(1, 60) as f64 {
            self.emit_frame(out);
            self.last_emit = self.pos;
        }
        self.t_v = tv;
    }

    fn end_line(&mut self, out: &mut ChannelOutput) {
        self.update_std();
        let weak = self.mf && self.h_locked();
        // Matched-filter sync quality; below 0.6 the line is concealed.
        let mut q = 1.0;
        if weak {
            q = self.match_sync();
            // Equalising and broad pulses half fill the template: still a sync, but not steering.
            self.hit = q >= 0.4;
            self.broad_pulses(out);
        }
        let ts = self.line_start;
        let at = |us: f64| ts + us * US * self.fs;
        if let (Some(tip), Some(bl)) = (
            self.mean_var(at(1.0), at(3.7)),
            self.mean_var(at(8.0), at(9.2)),
        ) {
            if self.h_locked() {
                let depth = self.blank_lvl - self.sync_lvl;
                if (tip.0 - self.sync_lvl).abs() > 0.5 * depth
                    || (bl.0 - self.blank_lvl).abs() > 0.5 * depth
                {
                    q = 0.0;
                }
                // Clamp and AGC only from ordinary lines (not equalising / broad pulses).
                if bl.0 - tip.0 > 0.5 * depth {
                    self.sync_lvl += 0.05 * (tip.0 - self.sync_lvl);
                    self.blank_lvl += 0.2 * (bl.0 - self.blank_lvl);
                    self.noise_var += 0.05 * (tip.1 - self.noise_var);
                }
            } else if let Some((mn, mx)) = self.est {
                self.sync_lvl = mn;
                self.blank_lvl = mn + 0.3 * (mx - mn);
            }
        }

        let row =
            (2.0 * (ts - self.t_v) / self.line_len).round() as i64 - 2 * self.std.first_line as i64;
        // Dropout concealment: a bad line keeps what the previous frame had there.
        let good = !weak || q >= 0.6;
        if good && (0..self.h as i64).contains(&row) && self.blank_lvl > self.sync_lvl {
            self.render(ts, row as usize);
        }
        self.h_score = 0.9 * self.h_score + if self.hit { 0.1 } else { 0.0 };
        self.hit = false;

        // Vertical flywheel when a field sync is missed.
        let field_len = self.std.lines / 2.0 * self.line_len;
        if ts - self.t_v > 1.1 * field_len {
            let tv = self.t_v + field_len * ((ts - self.t_v) / field_len).floor();
            self.v_score *= 0.7;
            self.new_field(tv, out);
        }
        self.line_start += self.line_len;
        self.line_no += 1;
    }

    /// Matched filter for this line's H sync: correlates with the ideal pulse (1.5 µs porch, 4.7 µs
    /// tip, 2 µs porch) within ±1.5 µs of the flywheel's line start, steers the flywheel on a clear
    /// peak and returns the peak's depth as a fraction of the sync amplitude.
    fn match_sync(&mut self) -> f32 {
        let depth = self.blank_lvl - self.sync_lvl;
        let n = |us: f64| ((us * US * self.fs).round() as usize).max(1);
        let (fp, w, bp, r) = (n(1.5), n(4.7), n(2.0), n(1.5));
        let a = self.line_start.round() as i64 - self.buf_start as i64 - (r + fp) as i64;
        let len = 2 * r + fp + w + bp;
        if depth <= 0.0 || a < 0 || a as usize + len > self.buf.len() {
            return 0.0;
        }
        let a = a as usize;
        self.prefix.clear();
        self.prefix.push(0.0);
        // Clipped a sync depth above blanking, so bright picture next to the porches cannot pull the
        // peak.
        let clip = self.blank_lvl + depth;
        let mut acc = 0.0;
        for &x in &self.buf[a..a + len] {
            acc += x.min(clip) as f64;
            self.prefix.push(acc);
        }
        let p = &self.prefix;
        let mean = |i: usize, j: usize| (p[j] - p[i]) / (j - i) as f64;
        // Template edge at index t = between samples t - 1 and t.
        let d = |k: usize| {
            let t = fp + k;
            0.5 * (mean(t - fp, t) + mean(t + w, t + w + bp)) - mean(t, t + w)
        };
        let (k, peak) = (0..=2 * r)
            .map(|k| (k, d(k)))
            .fold((0, f64::MIN), |m, x| if x.1 > m.1 { x } else { m });
        let q = (peak / depth as f64) as f32;
        if q >= 0.6 {
            let frac = if k > 0 && k < 2 * r {
                let (l, rr) = (d(k - 1), d(k + 1));
                let den = l - 2.0 * peak + rr;
                if den < 0.0 {
                    (0.5 * (l - rr) / den).clamp(-0.5, 0.5)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let te = (self.buf_start + (a + fp + k) as u64) as f64 + frac - 0.5;
            let err = te - self.line_start;
            self.line_start += 0.3 * err;
            self.line_len =
                (self.line_len + 0.01 * err).clamp(62.0 * US * self.fs, 66.0 * US * self.fs);
        }
        q
    }

    /// Field sync from the 22 µs average of each half of the line: a broad pulse sits at sync level.
    fn broad_pulses(&mut self, out: &mut ChannelOutput) {
        let thr = 0.5 * (self.sync_lvl + self.blank_lvl);
        for half in [0.0, 0.5] {
            let tb = self.line_start + half * self.line_len;
            let m = self.mean_var(tb + 3.0 * US * self.fs, tb + 25.0 * US * self.fs);
            if m.is_some_and(|(m, _)| m < thr) {
                if tb - self.last_broad > 10.0 * self.line_len {
                    self.vsync(tb, out);
                }
                self.last_broad = tb;
            }
        }
    }

    fn update_std(&mut self) {
        let std = match self.s.standard {
            Standard::S625 => S625,
            Standard::S525 => S525,
            Standard::Auto => self
                .detected
                .unwrap_or(if self.line_len / self.fs / US < 63.78 {
                    S525
                } else {
                    S625
                }),
        };
        if std != self.std {
            self.std = std;
            self.alloc_frame();
        }
    }

    /// Mean and variance of the samples between absolute times `a` and `b`.
    fn mean_var(&self, a: f64, b: f64) -> Option<(f32, f32)> {
        let i0 = (a.ceil() - self.buf_start as f64).max(0.0) as usize;
        let i1 = ((b.floor() - self.buf_start as f64 + 1.0).max(0.0) as usize).min(self.buf.len());
        let s = self.buf.get(i0..i1).filter(|s| !s.is_empty())?;
        let mean = s.iter().sum::<f32>() / s.len() as f32;
        Some((
            mean,
            s.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>() / s.len() as f32,
        ))
    }

    fn render(&mut self, ts: f64, row: usize) {
        let (std, fs, w) = (self.std, self.fs, self.w);
        let blank = self.blank_lvl;
        let scale = std.sync_ire / (self.blank_lvl - self.sync_lvl) as f64;
        let ky = 1.0 / (100.0 - std.setup_ire);
        let x0 = ts + std.active_start_us * US * fs;
        let step = std.active_us * US * fs / w as f64;
        self.age[row & 1] = 0;
        let o = row * w;

        let mut chroma = false;
        if self.colour_capable() {
            self.burst(ts, scale);
            chroma = self.burst_score > 0.5;
        }
        // Samples covering the active line plus the chroma filter's reach.
        let m = ((2.0 * fs / std.fsc).round() as usize) | 1;
        let n0 = x0.floor() as i64 - m as i64 - 1;
        let n1 = (x0 + step * w as f64).ceil() as i64 + m as i64 + 2;
        let (i0, i1) = (n0 - self.buf_start as i64, n1 - self.buf_start as i64);
        if i0 < 0 || i1 > self.buf.len() as i64 {
            return;
        }
        let [y, u, v, sn, cs] = &mut self.scratch;
        y.clear();
        y.extend(self.buf[i0 as usize..i1 as usize].iter().map(|s| s - blank));
        if chroma {
            // Product detector against the burst-locked subcarrier, box low-pass, then remodulate and
            // subtract the chroma to leave luma.
            sn.clear();
            cs.clear();
            let (mut s, mut c) = (TAU * (std.fsc / fs * n0 as f64 + self.psi).fract()).sin_cos();
            let (ds, dc) = (TAU * std.fsc / fs).sin_cos();
            for _ in 0..y.len() {
                sn.push(s as f32);
                cs.push(c as f32);
                (s, c) = (s * dc + c * ds, c * dc - s * ds);
            }
            boxcar(y.iter().zip(sn.iter()).map(|(d, s)| 2.0 * d * s), m, u);
            boxcar(y.iter().zip(cs.iter()).map(|(d, c)| 2.0 * d * c), m, v);
            for i in 0..y.len() {
                y[i] -= u[i] * sn[i] + v[i] * cs[i];
            }
        }
        let colour = chroma && self.s.colour;
        self.frame_colour |= colour;
        let kc = scale * self.acc * ky;
        let nr = 256 / self.s.nr_frames.clamp(1, 4) as u16;
        // Motion threshold: three noise sigmas above a fixed step, in 8-bit pixel units.
        let sigma = self.noise_var.max(0.0).sqrt() as f64 * scale * ky * 255.0;
        let thr = (32.0 + 3.0 * sigma).min(255.0) as u8;
        for x in 0..w {
            let f = x0 + (x as f64 + 0.5) * step - n0 as f64;
            let yn = (lerp(y, f) as f64 * scale - std.setup_ire) * ky;
            let l = &mut self.luma[o + x];
            *l = temporal(*l, to_u8(yn), nr, thr);
            let px = if colour {
                let un = lerp(u, f) as f64 * kc;
                let vn = lerp(v, f) as f64 * kc * self.last_sw;
                let r = yn + vn / 0.877;
                let b = yn + un / 0.493;
                let g = (yn - 0.299 * r - 0.114 * b) / 0.587;
                [to_u8(r), to_u8(g), to_u8(b)]
            } else {
                [to_u8(yn); 3]
            };
            for (p, n) in self.rgb[3 * (o + x)..3 * (o + x) + 3].iter_mut().zip(px) {
                *p = temporal(*p, n, nr, thr);
            }
        }
    }

    /// Measures the colour burst of the line at `ts`: steers the subcarrier phase, colour gain,
    /// colour killer and (PAL) the V switch.
    fn burst(&mut self, ts: f64, scale: f64) {
        let std = self.std;
        let b0 = (ts + std.burst_start_us * US * self.fs).ceil();
        let n = (std.burst_us * US * self.fs) as usize;
        let i0 = b0 as i64 - self.buf_start as i64;
        let Some(seg) = usize::try_from(i0)
            .ok()
            .and_then(|i| self.buf.get(i..i + n))
        else {
            return;
        };
        let (mut s, mut c) = (TAU * (std.fsc / self.fs * b0 + self.psi).fract()).sin_cos();
        let (ds, dc) = (TAU * std.fsc / self.fs).sin_cos();
        // Each half of the burst on its own: their phase difference gives its frequency offset.
        let mut z = [(0.0, 0.0); 2];
        for (i, &x) in seg.iter().enumerate() {
            let d = (x - self.blank_lvl) as f64;
            let h = &mut z[(2 * i >= n) as usize];
            h.0 += d * s;
            h.1 += d * c;
            (s, c) = (s * dc + c * ds, c * dc - s * ds);
        }
        let (zu, zv) = (2.0 * (z[0].0 + z[1].0) / n as f64, 2.0 * (z[0].1 + z[1].1) / n as f64);
        let amp = zu.hypot(zv) * scale;
        let df = wrap(z[1].1.atan2(z[1].0) - z[0].1.atan2(z[0].0)) / (PI * n as f64 / self.fs);
        // SECAM's back porch carries 4.40625 and 4.25 MHz on alternate lines; only the first is
        // within 60 kHz of 4.43 MHz, so asking for two steady lines in a row keeps colour off.
        let steady = amp > 0.4 * std.burst_ire && amp < 3.0 * std.burst_ire && df.abs() < 60e3;
        let present = steady && std::mem::replace(&mut self.steady_prev, (self.line_no, steady)) == (self.line_no.wrapping_sub(1), true);
        self.burst_score += 0.05 * (present as u8 as f32 - self.burst_score);
        // Undetermined lines keep alternating.
        self.last_sw = if std.pal { -self.last_sw } else { 1.0 };
        if !present {
            return;
        }
        // Burst sits at 180° (NTSC) or alternates 135° / 225° (PAL, ±V); the two-line mean is 180°.
        let e = wrap(zv.atan2(zu) - PI);
        let prev = self
            .e_prev
            .filter(|(ln, _)| ln + 1 == self.line_no)
            .map(|(_, ep)| ep);
        self.e_prev = Some((self.line_no, e));
        let mean = if std.pal {
            prev.map(|ep| wrap(ep + wrap(e - ep) / 2.0))
        } else {
            Some(e)
        };
        if let Some(mean) = mean {
            // shortcut: first-order loop (phase only), fine for sample clocks within ~50 ppm.
            self.psi = (self.psi + 0.3 * mean / TAU).rem_euclid(1.0);
            if std.pal {
                self.last_sw = if wrap(e - mean) < 0.0 { 1.0 } else { -1.0 };
            }
            self.acc += 0.1 * (std.burst_ire / amp - self.acc);
        }
    }

    fn emit_frame(&mut self, out: &mut ChannelOutput) {
        let (w, h) = (self.w, self.h);
        if self.age.iter().all(|&a| a > 3) {
            return;
        }
        // Only one field parity arriving (progressive camera or lost field sync): double its lines.
        for p in 0..2 {
            if self.age[p] > 3 {
                for r in (p..h).step_by(2).filter(|r| r ^ 1 < h) {
                    let src = r ^ 1;
                    self.luma.copy_within(src * w..(src + 1) * w, r * w);
                    self.rgb
                        .copy_within(3 * src * w..3 * (src + 1) * w, 3 * r * w);
                }
            }
        }
        let colour = std::mem::take(&mut self.frame_colour);
        let px = if colour { &self.rgb } else { &self.luma };
        let fps = self.fs / (self.line_len * self.std.lines);
        out.events.push(PluginEvent {
            source: 0,
            kind: "video".into(),
            payload: json!({
                "width": w,
                "height": h,
                "format": if colour { "rgb8" } else { "gray8" },
                "fps": (fps * 100.0).round() / 100.0,
                "pixels_b64": base64(px),
            }),
        });
    }

    fn status(&self) -> Value {
        let h_locked = self.h_locked();
        let amp = (self.blank_lvl - self.sync_lvl) as f64;
        let pp = amp * (100.0 + self.std.sync_ire) / self.std.sync_ire;
        let snr = (self.noise_var > 0.0 && amp > 0.0)
            .then(|| (20.0 * (pp / (self.noise_var as f64).sqrt()).log10() * 10.0).round() / 10.0);
        json!({
            "standard": h_locked.then_some(self.std.name),
            "h_locked": h_locked,
            "v_locked": h_locked && self.v_score > 0.5,
            "colour": self.s.colour && self.colour_capable() && self.burst_score > 0.5,
            "line_hz": (self.fs / self.line_len * 10.0).round() / 10.0,
            "snr_db": snr,
        })
    }
}

impl RxChannel for Atv {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let k = (self.fs / (TAU * self.s.fm_deviation_hz)) as f32;
        let sign = if self.s.invert { -1.0 } else { 1.0 };
        let mut vid = std::mem::take(&mut self.vid);
        vid.clear();
        for &x in iq {
            vid.push(match self.s.demod {
                Demod::Fm => {
                    let d = x * self.prev_iq.conj();
                    self.prev_iq = x;
                    sign * fast_atan2(d.im, d.re) * k
                }
                // Negative modulation: more carrier = blacker, so sync ends up lowest.
                Demod::Am => -sign * x.norm(),
            });
        }
        if let Some(snd) = &mut self.sound {
            snd.process(&vid, &mut out.audio);
            // Keep the subcarrier out of the picture (it would show as a fine dot pattern).
            snd.notch.process(&mut vid);
        }
        if self.s.deemphasis {
            self.shelf.run(&mut vid);
        }
        for &v in &vid {
            self.push(v, out);
        }
        self.vid = vid;
        // Keep the current line onwards, with the matched filter's reach before it (and what the
        // moving average still needs).
        let keep = (self.line_start.max(0.0) as u64)
            .saturating_sub(16 + (4.0 * US * self.fs) as u64)
            .min(self.pos.saturating_sub(self.sm_len as u64 + 2));
        if keep > self.buf_start + self.line_len as u64 {
            self.buf.drain(..(keep - self.buf_start) as usize);
            self.buf_start = keep;
        }
        if (self.pos - self.last_status) as f64 >= self.fs / 4.0 {
            self.last_status = self.pos;
            out.events.push(PluginEvent {
                source: 0,
                kind: "atv_status".into(),
                payload: self.status(),
            });
        }
    }

    fn audio_rate(&self) -> Option<f64> {
        self.sound.as_ref().map(|_| AUDIO_RATE)
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.s).unwrap_or_default()
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        let s: Settings =
            serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if s.fm_deviation_hz.is_nan() || s.fm_deviation_hz <= 0.0 {
            return Err(Error::InvalidArgument(
                "fm_deviation_hz must be positive".into(),
            ));
        }
        if !(s.audio_subcarrier_hz >= 0.0 && s.audio_subcarrier_hz < 1e9) {
            return Err(Error::InvalidArgument(
                "audio_subcarrier_hz must be 0 (off) or a frequency".into(),
            ));
        }
        if s.standard != self.s.standard {
            (self.detected, self.vote) = (None, None);
        }
        if s.audio_subcarrier_hz != self.s.audio_subcarrier_hz {
            self.sound = Sound::new(self.fs, s.audio_subcarrier_hz);
        }
        self.s = s;
        Ok(())
    }
}

/// Temporal noise reduction: moves `old` the fraction `w`/256 of the way to `new`; changes above
/// `thr` (motion, a new scene) are taken at once.
#[inline]
fn temporal(old: u8, new: u8, w: u16, thr: u8) -> u8 {
    if old.abs_diff(new) > thr {
        new
    } else {
        ((old as u16 * (256 - w) + new as u16 * w + 128) >> 8) as u8
    }
}

/// First-order shelf for FM video emphasis: 14 dB between 0.34 and 1.7 MHz, around the 0.76 MHz
/// crossover of CCIR Rec. 405. De-emphasis has unity gain at DC, so sync levels stay put.
/// shortcut: one pole/zero pair, not the exact Rec. 405 network; refine if a real transmitter's
/// pictures show smeared or ringing edges with de-emphasis on.
struct Shelf {
    b0: f32,
    b1: f32,
    a1: f32,
    x1: f32,
    y1: f32,
}

const EMPH_LO: f64 = 0.34e6;
const EMPH_HI: f64 = 1.7e6;

impl Shelf {
    /// H(s) = (1 + s/ωz) / (1 + s/ωp), bilinear transform.
    fn new(fs: f64, f_zero: f64, f_pole: f64) -> Self {
        let (z, p) = (fs / (PI * f_zero), fs / (PI * f_pole));
        let a0 = 1.0 + p;
        Self {
            b0: ((1.0 + z) / a0) as f32,
            b1: ((1.0 - z) / a0) as f32,
            a1: ((1.0 - p) / a0) as f32,
            x1: 0.0,
            y1: 0.0,
        }
    }

    fn de(fs: f64) -> Self {
        Self::new(fs, EMPH_HI, EMPH_LO)
    }

    fn pre(fs: f64) -> Self {
        Self::new(fs, EMPH_LO, EMPH_HI)
    }

    fn run(&mut self, xs: &mut [f32]) {
        for x in xs {
            let y = self.b0 * *x + self.b1 * self.x1 - self.a1 * self.y1;
            (self.x1, self.y1) = (*x, y);
            *x = y;
        }
    }
}

/// FM sound subcarrier in the demodulated composite: mixed to 0 Hz, CIC (order 2) to ~1.25 MS/s,
/// FIR to ~250 kS/s, discriminator (±50 kHz deviation = ±0.5), 50 µs de-emphasis, 48 kHz.
/// Muted while the envelope there is not constant (only video or noise, no carrier).
struct Sound {
    n1: usize,
    i: usize,
    osc: Complex32,
    rot: Complex32,
    /// This block's plain and index-weighted sums, and the previous block's.
    s: Complex32,
    r: Complex32,
    prev: (Complex32, Complex32),
    cic: Vec<Complex32>,
    dec: Decimator,
    narrow: Vec<Complex32>,
    disc: FmDiscriminator,
    deemph: Deemphasis,
    rs: sdr_dsp::Resampler,
    fm: Vec<f32>,
    /// Running mean of |z| and |z|².
    m1: f32,
    m2: f32,
    open: bool,
    notch: Biquad,
}

impl Sound {
    fn new(fs: f64, fsc: f64) -> Option<Self> {
        if fsc <= 0.0 || fsc + 300e3 > fs / 2.0 {
            return None;
        }
        let n1 = (fs / 1.25e6).round().max(1.0) as usize;
        let fs1 = fs / n1 as f64;
        let n2 = (fs1 / 250e3).round().max(1.0) as usize;
        let fs2 = fs1 / n2 as f64;
        let zero = Complex32::default();
        Some(Self {
            n1,
            i: 0,
            osc: Complex32::new(1.0, 0.0),
            rot: Complex32::from_polar(1.0, (-TAU * fsc / fs) as f32),
            s: zero,
            r: zero,
            prev: (zero, zero),
            cic: Vec::new(),
            dec: Decimator::new(n2),
            narrow: Vec::new(),
            disc: FmDiscriminator::new(fs2, 50e3),
            deemph: Deemphasis::new(fs2, 50e-6),
            rs: sdr_dsp::Resampler::new(fs2, AUDIO_RATE),
            fm: Vec::new(),
            m1: 0.0,
            m2: 1.0,
            open: false,
            notch: Biquad::notch(fs, fsc, 4.0),
        })
    }

    fn process(&mut self, v: &[f32], audio: &mut Vec<f32>) {
        self.cic.clear();
        let n = self.n1 as f32;
        for &x in v {
            let z = self.osc * x;
            self.s += z;
            self.r += z * self.i as f32;
            self.osc *= self.rot;
            self.i += 1;
            if self.i == self.n1 {
                // Order-2 CIC = triangle over this block and the last: weights i + 1, then N - 1 - i.
                let (ps, pr) = self.prev;
                let y = (self.r + self.s + ps * (n - 1.0) - pr) / (n * n);
                self.cic.push(y);
                self.prev = (self.s, self.r);
                (self.s, self.r, self.i) = (Complex32::default(), Complex32::default(), 0);
                self.osc /= self.osc.norm();
            }
        }
        self.narrow.clear();
        self.dec.process(&self.cic, &mut self.narrow);
        // mean(|z|)² / mean(|z|²) is π/4 for noise and 1 for a steady carrier.
        for z in &self.narrow {
            let a = z.norm();
            self.m1 += 0.002 * (a - self.m1);
            self.m2 += 0.002 * (a * a - self.m2);
        }
        let flat = self.m1 * self.m1 / self.m2.max(1e-30);
        self.open = flat > if self.open { 0.88 } else { 0.92 };
        self.fm.clear();
        self.disc.process(&self.narrow, &mut self.fm);
        self.deemph.process(&mut self.fm);
        let start = audio.len();
        self.rs.process(&self.fm, audio);
        let g = if self.open { 0.5 } else { 0.0 };
        audio[start..].iter_mut().for_each(|a| *a *= g);
    }
}

/// Centred moving average of length `m` (odd) over `xs` into `out`; edges average what exists.
fn boxcar(xs: impl Iterator<Item = f32>, m: usize, out: &mut Vec<f32>) {
    out.clear();
    out.extend(xs);
    let n = out.len();
    let mut prefix = Vec::with_capacity(n + 1);
    prefix.push(0.0f64);
    for &x in out.iter() {
        prefix.push(prefix[prefix.len() - 1] + x as f64);
    }
    let h = m / 2;
    for (i, o) in out.iter_mut().enumerate() {
        let (a, b) = (i.saturating_sub(h), (i + h + 1).min(n));
        *o = ((prefix[b] - prefix[a]) / (b - a) as f64) as f32;
    }
}

fn lerp(xs: &[f32], f: f64) -> f32 {
    let i = (f.floor().max(0.0) as usize).min(xs.len().saturating_sub(2));
    let fr = (f - i as f64).clamp(0.0, 1.0) as f32;
    xs[i] + (xs[i + 1] - xs[i]) * fr
}

fn to_u8(x: f64) -> u8 {
    (x.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn wrap(a: f64) -> f64 {
    (a + PI).rem_euclid(TAU) - PI
}

/// atan2 to ~1e-5 rad (polynomial on [0, 1] plus octant folding); the FM discriminator's hot path.
fn fast_atan2(y: f32, x: f32) -> f32 {
    use std::f32::consts::{FRAC_PI_2, PI};
    let (ax, ay) = (x.abs(), y.abs());
    if ax == 0.0 && ay == 0.0 {
        return 0.0;
    }
    let a = ax.min(ay) / ax.max(ay);
    let s = a * a;
    let mut r = ((-0.046_496_475 * s + 0.159_314_22) * s - 0.327_622_76) * s * a + a;
    if ay > ax {
        r = FRAC_PI_2 - r;
    }
    if x < 0.0 {
        r = PI - r;
    }
    if y < 0.0 { -r } else { r }
}

/// Standard base64 (RFC 4648) with padding.
fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() {
                A[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    s
}
