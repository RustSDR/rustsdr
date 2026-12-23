//! DJI DroneID receiver (OcuSync 2 generation): the 9 MHz wide OFDM burst DJI drones send a few
//! times a second on 2.4 and 5.8 GHz with their position, the take-off point and the phone app's
//! position. Opt-in: the channel does nothing unless its settings say `{"opt_in": true}`, which
//! the app sends only once the user switched DroneID on in Settings.
//!
//! The burst at 15.36 MS/s: nine OFDM symbols of 1024 samples, cyclic prefixes of 80, 72 × 7 and
//! 80 samples, 600 used carriers 15 kHz apart (no DC carrier). Symbols 4 and 6 (1-based) are
//! Zadoff-Chu sequences of roots 600 and 147, mapped straight onto the carriers; symbol 1 is the
//! first 1200 bits of the scrambler, and the other six carry 7200 QPSK bits: the record, LTE
//! turbo coded (K = 1408) and rate matched (redundancy version 0), scrambled by the LTE Gold
//! sequence with c_init 0x12345678.
//!
//! The frame structure, the ZC roots, the scrambler seed and the coding are ported from
//! RUB-SysSec/DroneSecurity `src/Packet.py`, `src/qpsk.py`, `src/goldgen.py`, `src/helpers.py`
//! (AGPL-3.0, © Ruhr University Bochum) and proto17/dji_droneid `create_burst.m`, `create_zc.m`,
//! `generate_scrambler_seq.m`, `to_qpsk.m` (MIT, © proto17). Where DroneSecurity reads only the
//! systematic bits, this one turbo decodes (`sdr_dsp::turbo`). The synchronisation is our own:
//! cyclic-prefix correlation for the timing and the fractional carrier offset, the ZC symbols
//! for the whole-carrier offset and the channel, their phase difference for what is left.
//!
//! The serial number never leaves: each drone becomes "DJI device #N" for this session.

use crate::Labels;
use rustfft::{Fft, FftPlanner};
use sdr_core::{Complex32, PluginEvent, Result};
use sdr_plugin_api::{ChannelOutput, RxChannel};
use sdr_remoteid::dji;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::sync::Arc;

/// LTE's 10 MHz sample rate: 1024 samples per symbol at 15 kHz spacing.
pub const RATE: f64 = 15.36e6;
const N: usize = 1024;
const CP: [usize; 9] = [80, 72, 72, 72, 72, 72, 72, 72, 80];
const FRAME: usize = 9 * N + 80 * 2 + 72 * 7;
/// (symbol, ZC root) of the two reference symbols.
const ZC: [(usize, u32); 2] = [(3, 600), (5, 147)];
/// The data symbols, in the order their bits were sent.
const DATA: [usize; 6] = [1, 2, 4, 6, 7, 8];
const CARRIERS: usize = 600;
const BITS: usize = 7200;
const K: usize = 1408;
const SEED: u32 = 0x1234_5678;
/// Cyclic-prefix correlation (normalised) that marks an OFDM symbol; noise gives about 0.12.
const DETECT: f32 = 0.55;
/// Normalised ZC correlation a reference symbol needs; noise gives about 0.04.
const ZC_MIN: f32 = 0.3;
/// The FFT window starts this many samples into the cyclic prefix: a few samples of timing
/// error then only turn each carrier's phase, which the ZC channel estimate takes out.
const EARLY: usize = 6;

/// Start of symbol `i` (its cyclic prefix) from the start of the frame.
fn sym_start(i: usize) -> usize {
    (0..i).map(|j| CP[j] + N).sum()
}

/// FFT bin of used carrier `i` (0..600): carriers -300..-1 then 1..300.
fn bin(i: usize, shift: i32) -> usize {
    let c = if i < 300 {
        i as i32 - 300
    } else {
        i as i32 - 299
    };
    (c + shift).rem_euclid(N as i32) as usize
}

/// The ZC sequence of `root`, 601 long, its middle element dropped (the DC carrier).
fn zc(root: u32) -> Vec<Complex32> {
    (0..601u64)
        .filter(|&n| n != 300)
        .map(|n| {
            let ph = -PI * root as f64 * (n * (n + 1)) as f64 / 601.0;
            Complex32::new(ph.cos() as f32, ph.sin() as f32)
        })
        .collect()
}

/// The LTE Gold sequence (TS 36.211 § 7.2) of `len` bits for `c_init`.
fn gold(c_init: u32, len: usize) -> Vec<u8> {
    let (mut x1, mut x2) = (1u32, c_init & 0x7FFF_FFFF);
    let mut out = Vec::with_capacity(len);
    for n in 0..1600 + len {
        if n >= 1600 {
            out.push(((x1 ^ x2) & 1) as u8);
        }
        let f1 = (x1 ^ x1 >> 3) & 1;
        let f2 = (x2 ^ x2 >> 1 ^ x2 >> 2 ^ x2 >> 3) & 1;
        x1 = x1 >> 1 | f1 << 30;
        x2 = x2 >> 1 | f2 << 30;
    }
    out
}

pub struct Rx {
    opt_in: bool,
    /// Input rate over [`RATE`] and the position between input samples (linear interpolation).
    step: f64,
    frac: f64,
    last: Complex32,
    buf: Vec<Complex32>,
    /// Next sample to look at for a burst.
    pos: usize,
    fft: Arc<dyn Fft<f32>>,
    zc: [Vec<Complex32>; 2],
    gold: Vec<u8>,
    labels: Labels,
}

impl Rx {
    pub fn new(rate: f64, settings: &Value) -> Self {
        Self {
            opt_in: settings["opt_in"] == true,
            step: rate / RATE,
            frac: 0.0,
            last: Complex32::default(),
            buf: Vec::new(),
            pos: 2 * N,
            fft: FftPlanner::new().plan_fft_forward(N),
            zc: [zc(ZC[0].1), zc(ZC[1].1)],
            gold: gold(SEED, BITS),
            labels: Labels::default(),
        }
    }

    /// Normalised cyclic-prefix correlation of a 72-sample prefix ending at `end` (exclusive),
    /// the correlation itself and the energy.
    fn cp_metric(&self, end: usize) -> (f32, Complex32, f32) {
        let (mut p, mut e) = (Complex32::default(), 0f32);
        for k in end - 72..end {
            let (a, b) = (self.buf[k], self.buf[k - N]);
            p += a * b.conj();
            e += 0.5 * (a.norm_sqr() + b.norm_sqr());
        }
        (p.norm() / e.max(1e-20), p, e)
    }

    /// The frequency-domain carriers of symbol `i` of a frame at `f0`, mixed down by `cfo`
    /// (radians per sample).
    fn symbol(&self, f0: usize, i: usize, cfo: f64) -> Vec<Complex32> {
        let s = f0 + sym_start(i) + CP[i] - EARLY;
        let mut x: Vec<Complex32> = (0..N)
            .map(|k| {
                let ph = -cfo * (s + k) as f64;
                self.buf[s + k] * Complex32::new(ph.cos() as f32, ph.sin() as f32)
            })
            .collect();
        self.fft.process(&mut x);
        x
    }

    /// How well symbol `y` matches ZC sequence `z` at whole-carrier shift `q`: differential, so a
    /// timing error (a phase slope over the carriers) does not matter.
    fn zc_match(y: &[Complex32], z: &[Complex32], q: i32) -> f32 {
        let a: Vec<Complex32> = (0..CARRIERS).map(|i| y[bin(i, q)] * z[i].conj()).collect();
        let (mut s, mut e) = (Complex32::default(), 0f32);
        for w in a.windows(2) {
            s += w[1] * w[0].conj();
            e += w[0].norm() * w[1].norm();
        }
        s.norm() / e.max(1e-20)
    }

    /// Tries a frame starting at `f0`: the record, if one decodes.
    fn frame(&self, f0: usize) -> Option<dji::Frame> {
        // Fractional carrier offset from every cyclic prefix of the frame.
        let p: Complex32 = (0..9)
            .map(|i| self.cp_metric(f0 + sym_start(i) + CP[i] + N).1)
            .sum();
        let cfo = p.arg() as f64 / N as f64;
        let ys: Vec<Vec<Complex32>> = (0..9).map(|i| self.symbol(f0, i, cfo)).collect();
        let (q, m) = (-4..=4)
            .map(|q| {
                (
                    q,
                    Self::zc_match(&ys[ZC[0].0], &self.zc[0], q)
                        + Self::zc_match(&ys[ZC[1].0], &self.zc[1], q),
                )
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        if m < 2.0 * ZC_MIN {
            return None;
        }
        // Channel from both reference symbols; their phase difference is the offset left over.
        let h: [Vec<Complex32>; 2] = std::array::from_fn(|r| {
            (0..CARRIERS)
                .map(|i| ys[ZC[r].0][bin(i, q)] / self.zc[r][i])
                .collect()
        });
        let turn: Complex32 = h[1].iter().zip(&h[0]).map(|(b, a)| b * a.conj()).sum();
        let phi = turn.arg();
        let back = Complex32::from_polar(1.0, -phi);
        let raw: Vec<Complex32> = h[0]
            .iter()
            .zip(&h[1])
            .map(|(a, b)| 0.5 * (a + b * back))
            .collect();
        // Five carriers averaged: the channel is flat over 75 kHz, the noise is not.
        let h0: Vec<Complex32> = (0..CARRIERS)
            .map(|i| {
                raw[i.saturating_sub(2)..(i + 3).min(CARRIERS)]
                    .iter()
                    .sum::<Complex32>()
            })
            .collect();
        let (t3, t5) = (sym_start(ZC[0].0) as f32, sym_start(ZC[1].0) as f32);
        // Per symbol: carriers times the conjugate channel, so strong carriers count more.
        let z: Vec<Vec<Complex32>> = (0..9)
            .map(|s| {
                let rot = Complex32::from_polar(1.0, phi * (sym_start(s) as f32 - t3) / (t5 - t3));
                (0..CARRIERS)
                    .map(|i| ys[s][bin(i, q)] * (h0[i] * rot).conj())
                    .collect()
            })
            .collect();
        let scale = 2.0
            / (z.iter()
                .flatten()
                .map(|v| v.re.abs() + v.im.abs())
                .sum::<f32>()
                / (18 * CARRIERS) as f32)
                .max(1e-20);
        // Symbol 1 is the scrambler itself: the quarter turn that matches it best goes first.
        let agree = |r: i32| {
            let j = Complex32::new(0.0, 1.0).powi(r);
            z[0].iter()
                .enumerate()
                .map(|(i, v)| {
                    let v = v * j;
                    (u8::from(v.re < 0.0) == self.gold[2 * i]) as u32
                        + (u8::from(v.im < 0.0) == self.gold[2 * i + 1]) as u32
                })
                .sum::<u32>()
        };
        let mut rots = [0i32, 1, 2, 3];
        rots.sort_by_key(|&r| std::cmp::Reverse(agree(r)));
        for r in rots {
            let j = Complex32::new(0.0, 1.0).powi(r);
            let mut e = Vec::with_capacity(BITS);
            for &s in &DATA {
                for v in &z[s] {
                    let v = v * j * scale;
                    e.extend([v.re, v.im]);
                }
            }
            // Positive means bit 0; a scrambler 1 flips it.
            for (v, g) in e.iter_mut().zip(&self.gold) {
                if *g == 1 {
                    *v = -*v;
                }
            }
            let d = sdr_dsp::turbo::rate_recover(&e, K, 0, 0);
            let record = |c: &[u8]| dji::decode(&crate::bytes_msb(&to_bools(&c[..8 * dji::LEN])));
            if let Some(c) =
                sdr_dsp::turbo::decode([&d[0], &d[1], &d[2]], 8, |c| record(c).is_some())
            {
                return record(&c);
            }
        }
        None
    }

    /// Looks for bursts in what is buffered; returns records found.
    fn scan(&mut self) -> Vec<dji::Frame> {
        let mut found = Vec::new();
        // Up to three symbols before the one detected may have been missed.
        let back = sym_start(3) + 80 + N;
        // The prefix correlation and energy of the window ending at `pos`, kept running.
        let mut run: Option<(Complex32, f32)> = None;
        while self.pos + FRAME + N < self.buf.len() {
            let m = self.pos;
            let (p, e) = match run {
                // Summed afresh now and then, so rounding does not pile up.
                Some(r) if !m.is_multiple_of(4096) => r,
                _ => {
                    let (_, p, e) = self.cp_metric(m);
                    (p, e)
                }
            };
            // A symbol's prefix, and not a steady tone (which correlates everywhere).
            if p.norm() <= DETECT * e.max(1e-12) || self.cp_metric(m - N / 2).0 > DETECT / 2.0 {
                let (a, b, c, d) = (
                    self.buf[m],
                    self.buf[m - N],
                    self.buf[m - 72],
                    self.buf[m - 72 - N],
                );
                let de = 0.5 * (a.norm_sqr() + b.norm_sqr() - c.norm_sqr() - d.norm_sqr());
                run = Some((p + a * b.conj() - c * d.conj(), e + de));
                self.pos += 1;
                continue;
            }
            run = None;
            // The peak, within the next prefix length; it ends the prefix copy of symbol j.
            let m = (m..m + 80)
                .max_by(|&a, &b| self.cp_metric(a).0.total_cmp(&self.cp_metric(b).0))
                .unwrap_or(m);
            let hit = (0..4)
                .filter_map(|j| m.checked_sub(sym_start(j) + CP[j] + N))
                .find_map(|f0| self.frame(f0).map(|f| (f0, f)));
            match hit {
                Some((f0, f)) => {
                    found.push(f);
                    self.pos = f0 + FRAME + N;
                }
                None => self.pos = m + N / 2,
            }
        }
        // Keep what a frame found from `pos` on could still need.
        let keep = self.pos.saturating_sub(back + 2 * N);
        if keep > 0 {
            self.buf.drain(..keep);
            self.pos -= keep;
        }
        found
    }
}

fn to_bools(c: &[u8]) -> Vec<bool> {
    c.iter().map(|&b| b == 1).collect()
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        if !self.opt_in {
            return;
        }
        // shortcut: linear interpolation without an anti-alias filter; set the radio to 15.36 MS/s
        // (the band presets do) and this is a plain copy.
        if (self.step - 1.0).abs() < 1e-6 {
            self.buf.extend_from_slice(iq);
        } else {
            for &x in iq {
                while self.frac < 1.0 {
                    self.buf
                        .push(self.last + (x - self.last) * self.frac as f32);
                    self.frac += self.step;
                }
                self.frac -= 1.0;
                self.last = x;
            }
        }
        for f in self.scan() {
            let label = format!("DJI {}", self.labels.label(&f.serial));
            let mut p = dji::to_json(&f, &label);
            p["source"] = json!("SDR");
            p["device"] = json!(label);
            out.events.push(PluginEvent {
                source: 0,
                kind: "remote_id".into(),
                payload: p,
            });
        }
    }

    fn settings(&self) -> Value {
        json!({ "opt_in": self.opt_in })
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        if let Some(v) = settings.get("opt_in") {
            self.opt_in = v == true;
        }
        Ok(())
    }
}

/// Test signals: one DroneID burst at 15.36 MS/s.
pub mod synth {
    use super::*;

    /// The burst carrying `record` (91 bytes, from [`dji::encode`]): turbo coded, rate matched,
    /// scrambled, on QPSK carriers, with the two ZC symbols; unit power per used carrier.
    pub fn burst(record: &[u8]) -> Vec<Complex32> {
        let mut c: Vec<u8> = record
            .iter()
            .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1))
            .collect();
        c.resize(K, 0);
        let d = sdr_dsp::turbo::encode(&c).expect("1408 is a turbo block size");
        let g = gold(SEED, BITS);
        let e: Vec<u8> = sdr_dsp::turbo::rate_match(&d, 0, BITS, 0)
            .iter()
            .zip(&g)
            .map(|(a, b)| a ^ b)
            .collect();
        let zcs = [zc(ZC[0].1), zc(ZC[1].1)];
        let ifft = FftPlanner::new().plan_fft_inverse(N);
        let qpsk = |b: &[u8]| -> Vec<Complex32> {
            b.chunks(2)
                .map(|p| {
                    Complex32::new(1.0 - 2.0 * p[0] as f32, 1.0 - 2.0 * p[1] as f32)
                        * std::f32::consts::FRAC_1_SQRT_2
                })
                .collect()
        };
        let mut out = Vec::with_capacity(FRAME);
        for s in 0..9 {
            let carriers = match s {
                0 => qpsk(&g[..1200]),
                3 => zcs[0].clone(),
                5 => zcs[1].clone(),
                _ => {
                    let k = DATA.iter().position(|&d| d == s).unwrap_or(0);
                    qpsk(&e[k * 1200..(k + 1) * 1200])
                }
            };
            let mut x = vec![Complex32::default(); N];
            for (i, v) in carriers.into_iter().enumerate() {
                x[bin(i, 0)] = v;
            }
            ifft.process(&mut x);
            let x: Vec<Complex32> = x.into_iter().map(|v| v / (N as f32).sqrt()).collect();
            out.extend_from_slice(&x[N - CP[s]..]);
            out.extend_from_slice(&x);
        }
        out
    }

    /// A record of a drone over Copenhagen, for tests and examples.
    pub fn record(seq: u16) -> Vec<u8> {
        dji::encode(&dji::Frame {
            version: 2,
            seq,
            state: 0x3F07,
            serial: b"3NZCH7K0010ABC".to_vec(),
            lat: 55.6761,
            lon: 12.5683,
            altitude_m: 80.0,
            height_m: 60.0,
            yaw: 9000,
            app_lat: 55.6752,
            app_lon: 12.5661,
            home_lat: 55.6753,
            home_lon: 12.5662,
            product: 58,
            ..dji::Frame::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn noise(n: usize, sd: f32, seed: u32) -> Vec<Complex32> {
        let mut x = seed | 1;
        let mut u = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 + 1.0) / (u32::MAX as f32 + 2.0)
        };
        (0..n)
            .map(|_| {
                let (a, b) = (u(), u());
                let r = (-2.0 * a.ln()).sqrt() * sd * std::f32::consts::FRAC_1_SQRT_2;
                Complex32::from_polar(r, std::f32::consts::TAU * b)
            })
            .collect()
    }

    /// Bursts in noise at `snr_db` (per used carrier), with a carrier offset and a phase, through
    /// the channel at `rate`.
    fn run(snr_db: f32, cfo_hz: f64, rate: f64, opt_in: bool) -> Vec<Value> {
        let gap = 40_000;
        let mut x = noise(gap, 0.0, 1);
        for k in 0..3 {
            x.extend(synth::burst(&synth::record(100 + k)));
            x.extend(noise(gap, 0.0, 2));
        }
        // Signal power is 600/1024 per sample; noise in the whole band scaled to the SNR.
        let sd = (600.0 / 1024.0 / 10f32.powf(snr_db / 10.0)).sqrt();
        let n = noise(x.len(), sd, 7);
        let x: Vec<Complex32> = x
            .iter()
            .zip(&n)
            .enumerate()
            .map(|(k, (s, n))| {
                s * Complex32::from_polar(0.3, (TAU * cfo_hz * k as f64 / RATE + 1.0) as f32)
                    + n * 0.3
            })
            .collect();
        let x: Vec<Complex32> = if rate == RATE {
            x
        } else {
            (0..(x.len() as f64 * rate / RATE) as usize - 1)
                .map(|i| {
                    let t = i as f64 * RATE / rate;
                    let k = t as usize;
                    x[k] + (x[k + 1] - x[k]) * (t - k as f64) as f32
                })
                .collect()
        };
        let mut rx = Rx::new(rate, &json!({ "opt_in": opt_in }));
        let mut out = ChannelOutput::default();
        for c in x.chunks(50_000) {
            rx.process(c, &mut out);
        }
        out.events.into_iter().map(|e| e.payload).collect()
    }

    #[test]
    fn gold_matches_the_reference() {
        // First bits of the scrambler for c_init 0x12345678 (proto17's generate_scrambler_seq,
        // the same recursion written out bit by bit).
        let mut x1 = vec![0u8; 1600 + 64 + 31];
        let mut x2 = x1.clone();
        x1[0] = 1;
        for (n, x) in x2.iter_mut().take(31).enumerate() {
            *x = (SEED >> n & 1) as u8;
        }
        for n in 0..1600 + 64 {
            x1[n + 31] = x1[n + 3] ^ x1[n];
            x2[n + 31] = x2[n + 3] ^ x2[n + 2] ^ x2[n + 1] ^ x2[n];
        }
        let want: Vec<u8> = (0..64).map(|n| x1[n + 1600] ^ x2[n + 1600]).collect();
        assert_eq!(gold(SEED, 64), want);
    }

    #[test]
    fn decodes_bursts_with_noise_and_offset() {
        let ev = run(6.0, 23_400.0, RATE, true);
        assert_eq!(ev.len(), 3, "{ev:?}");
        let p = &ev[0];
        assert_eq!(
            (p["id"].as_str(), p["ua_type"].as_str()),
            (Some("DJI device #1"), Some("DJI Mavic Air 2"))
        );
        assert!((p["lat"].as_f64().unwrap() - 55.6761).abs() < 1e-5);
        assert!((p["home_lon"].as_f64().unwrap() - 12.5662).abs() < 1e-5);
        assert!((p["operator_lat"].as_f64().unwrap() - 55.6752).abs() < 1e-5);
        assert!(
            !ev.iter().any(|p| p.to_string().contains("3NZCH7K")),
            "the serial never leaves"
        );
        // Another sample rate goes through the resampler.
        assert_eq!(run(10.0, -5_000.0, 20e6, true).len(), 3);
    }

    #[test]
    fn nothing_without_opt_in_or_in_noise() {
        assert!(run(10.0, 0.0, RATE, false).is_empty(), "off by default");
        let mut rx = Rx::new(RATE, &json!({ "opt_in": true }));
        let mut out = ChannelOutput::default();
        rx.process(&noise(400_000, 1.0, 3), &mut out);
        // A burst too weak to decode: nothing rather than junk.
        assert!(out.events.is_empty());
        assert!(run(-12.0, 0.0, RATE, true).is_empty());
    }

    /// One burst of DroneSecurity's `samples/mavic_air_2` capture (AGPL-3.0), moved to the band
    /// centre, resampled to 15.36 MS/s and cut to 12 880 samples of signed 8-bit IQ. Its README
    /// gives the drone at (51.44633, 7.26722, 12.8 m) and the app at (51.44621, 7.26710), read
    /// with 174533 per degree where we use 10⁷ / (180 / π).
    #[test]
    fn decodes_a_real_mavic_air_2_burst() {
        let raw = include_bytes!("../testdata/dji_droneid_mavic_air_2.cs8");
        let iq: Vec<Complex32> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| Complex32::new(p[0] as i8 as f32 / 128.0, p[1] as i8 as f32 / 128.0))
            .collect();
        let mut rx = Rx::new(RATE, &json!({ "opt_in": true }));
        let mut out = ChannelOutput::default();
        rx.process(&iq, &mut out);
        rx.process(&vec![Complex32::default(); 4 * N], &mut out);
        assert_eq!(out.events.len(), 1);
        let p = &out.events[0].payload;
        let k = 174_533.0 * dji_deg();
        let near = |key: &str, want: f64| (p[key].as_f64().unwrap() / k - want).abs() < 1e-6;
        assert!(
            near("lat", 51.446_333_93) && near("lon", 7.267_215_94),
            "{p}"
        );
        assert!(
            near("operator_lat", 51.446_207_88) && near("operator_lon", 7.267_101_35),
            "{p}"
        );
        assert_eq!(
            (p["height_m"].as_f64(), p["ua_type"].as_str()),
            (Some(12.8), Some("DJI Mavic Air 2"))
        );
        assert!(p["home_lat"].is_f64());
    }

    /// Degrees per unit of the 10⁷-per-radian scale.
    fn dji_deg() -> f64 {
        1.0 / (1e7 / 57.295_779_513_082_32)
    }

    #[test]
    fn a_corrupted_record_is_dropped() {
        let mut r = synth::record(5);
        r[40] ^= 0x55;
        let mut x = vec![Complex32::default(); 20_000];
        x.extend(synth::burst(&r));
        x.extend(vec![Complex32::default(); 20_000]);
        let mut rx = Rx::new(RATE, &json!({ "opt_in": true }));
        let mut out = ChannelOutput::default();
        rx.process(&x, &mut out);
        assert!(out.events.is_empty());
    }
}
