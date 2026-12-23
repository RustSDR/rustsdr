//! Pictures heard on voice channels: SSTV (VIS code; Robot 36/72, Martin M1/M2, Scottie
//! S1/S2/DX, PD 50/90/120/180, Wraase SC2-180) and HF weather fax (120 LPM, IOC 576/288).
//! The channel is demodulated as USB (LSB on 40 and 80 m, or FM for VHF FM SSTV) and turned into the audio's
//! instantaneous frequency, which both decoders read at once.
//!
//! Events:
//! - `picture` `{ mode, status: "started" | "done", width, height }` (fax: height 0 when started).
//! - `sstv_line` `{ row, width, pixels_b64 }`: one RGB row (3 bytes a pixel).
//! - `fax_line` `{ row, width, pixels_b64 }`: one 8-bit grey row.

mod fax;
mod sstv;

pub use sstv::{MODES, Mode, Part, mode_by_name};

use base64::Engine;
use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::audio::FmDiscriminator;
use sdr_dsp::{Decimator, Fir};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(PicturesPlugin);
}

pub const BLACK: f32 = 1500.0;
pub const WHITE: f32 = 2300.0;
pub const SYNC: f32 = 1200.0;
/// Audio band kept for the discriminator: VIS bits at 1100 Hz up to white, with margin.
const BAND: (f64, f64) = (700.0, 2900.0);
/// Seconds of frequency history kept (longest line: Scottie DX, 1.05 s).
const KEEP_S: f64 = 4.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// "usb" (HF), "lsb" (HF below 10 MHz) or "fm" (VHF FM SSTV, e.g. the ISS).
    pub demod: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            demod: "usb".into(),
        }
    }
}

/// Audio frequency history (Hz) with running sums, for exact means between fractional sample
/// positions. Positions are absolute sample counts since the channel started.
pub(crate) struct Freqs {
    base: usize,
    f: Vec<f32>,
    cum: Vec<f64>,
}

impl Freqs {
    fn new() -> Self {
        Self {
            base: 0,
            f: Vec::new(),
            cum: vec![0.0],
        }
    }

    fn push(&mut self, v: f32) {
        let c = self.cum[self.f.len()] + v as f64;
        self.f.push(v);
        self.cum.push(c);
    }

    pub fn start(&self) -> f64 {
        self.base as f64
    }

    pub fn end(&self) -> f64 {
        (self.base + self.f.len()) as f64
    }

    pub fn at(&self, i: usize) -> f32 {
        self.f[i - self.base]
    }

    fn cum_at(&self, x: f64) -> f64 {
        let x = (x - self.base as f64).clamp(0.0, self.f.len() as f64);
        let i = x as usize;
        self.cum[i] + self.f.get(i).map_or(0.0, |&v| (x - i as f64) * v as f64)
    }

    /// Mean frequency over the positions `a..b`.
    pub fn mean(&self, a: f64, b: f64) -> f32 {
        if b - a < 1e-9 {
            return self
                .f
                .get((a - self.base as f64).max(0.0) as usize)
                .copied()
                .unwrap_or(0.0);
        }
        ((self.cum_at(b) - self.cum_at(a)) / (b - a)) as f32
    }

    /// Keeps at least the last `keep` positions. Trimmed only once twice that piled up, so the
    /// history moves once per `keep` samples instead of on every block.
    fn trim(&mut self, keep: usize) {
        if self.f.len() < 2 * keep {
            return;
        }
        let drop = self.f.len() - keep;
        self.f.drain(..drop);
        self.cum.drain(..drop);
        self.base += drop;
    }
}

/// What the decoders found.
pub(crate) enum Out {
    Started {
        mode: String,
        width: usize,
        height: usize,
    },
    Row {
        kind: &'static str,
        row: usize,
        width: usize,
        px: Vec<u8>,
    },
    Done {
        mode: String,
        width: usize,
        height: usize,
    },
}

struct PicturesPlugin;

impl RxChannelPlugin for PicturesPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "sstv",
            name: "Pictures (SSTV, weather fax)",
            min_sample_rate: 24_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Pictures::new(s, input_rate)?))
    }
}

struct Pictures {
    settings: Settings,
    input_rate: f64,
    fm: Option<FmDiscriminator>,
    dec: Decimator,
    band: Fir,
    disc: FmDiscriminator,
    iq: Vec<Complex32>,
    audio: Vec<f32>,
    freqs: Freqs,
    keep: usize,
    sstv: sstv::Decoder,
    fax: fax::Decoder,
    outs: Vec<Out>,
}

impl Pictures {
    fn new(settings: Settings, input_rate: f64) -> Result<Self> {
        let fm = match settings.demod.as_str() {
            "usb" | "lsb" => None,
            // The deviation only scales the audio; the tone frequencies are what count.
            "fm" => Some(FmDiscriminator::new(input_rate, 5_000.0)),
            d => {
                return Err(Error::InvalidArgument(format!(
                    "demod must be usb, lsb or fm, not {d}"
                )));
            }
        };
        let factor = ((input_rate / 12_000.0).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        Ok(Self {
            settings,
            input_rate,
            fm,
            dec: Decimator::new(factor),
            // One-sided: the upper sideband of the IQ, or the analytic signal of FM audio.
            band: Fir::bandpass(129, BAND.0 / rate, BAND.1 / rate),
            // Unit deviation: the output is in Hz.
            disc: FmDiscriminator::new(rate, 1.0),
            iq: Vec::new(),
            audio: Vec::new(),
            freqs: Freqs::new(),
            keep: (KEEP_S * rate) as usize,
            sstv: sstv::Decoder::new(rate),
            fax: fax::Decoder::new(rate),
            outs: Vec::new(),
        })
    }
}

impl RxChannel for Pictures {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.iq.clear();
        if let Some(fm) = &mut self.fm {
            self.audio.clear();
            fm.process(iq, &mut self.audio);
            let real: Vec<Complex32> = self.audio.iter().map(|&a| Complex32::new(a, 0.0)).collect();
            self.dec.process(&real, &mut self.iq);
        } else {
            self.dec.process(iq, &mut self.iq);
            // LSB: the mirror of the band below the centre is the upper sideband's audio.
            if self.settings.demod == "lsb" {
                self.iq.iter_mut().for_each(|z| *z = z.conj());
            }
        }
        self.band.process(&mut self.iq);
        self.audio.clear();
        self.disc.process(&self.iq, &mut self.audio);
        for &f in &self.audio {
            self.freqs.push(f);
        }
        self.sstv.process(&self.freqs, &mut self.outs);
        self.fax.process(&self.freqs, &mut self.outs);
        self.freqs.trim(self.keep);
        for o in self.outs.drain(..) {
            let (kind, payload) = match o {
                Out::Started {
                    mode,
                    width,
                    height,
                } => (
                    "picture",
                    json!({ "mode": mode, "status": "started", "width": width, "height": height }),
                ),
                Out::Done {
                    mode,
                    width,
                    height,
                } => (
                    "picture",
                    json!({ "mode": mode, "status": "done", "width": width, "height": height }),
                ),
                Out::Row {
                    kind,
                    row,
                    width,
                    px,
                } => (
                    kind,
                    json!({ "row": row, "width": width, "pixels_b64": base64::engine::general_purpose::STANDARD.encode(px) }),
                ),
            };
            out.events.push(PluginEvent {
                source: 0,
                kind: kind.into(),
                payload,
            });
        }
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings =
            serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if s != self.settings {
            *self = Pictures::new(s, self.input_rate)?;
        }
        Ok(())
    }
}

/// Transmitter side, for tests and the demo radio: pictures as lists of (audio Hz, seconds).
pub mod synth {
    use super::*;
    use crate::fax::{LINE_S, PULSE, START_288, START_576, STOP, width};
    use crate::sstv::{Part, VIS_BIT_MS, ycc};

    pub type Tones = Vec<(f32, f64)>;

    fn freq_of(v: f32) -> f32 {
        BLACK + (WHITE - BLACK) * v.clamp(0.0, 255.0) / 255.0
    }

    /// Leader, break, leader, then the VIS code with even parity.
    pub fn vis(code: u8) -> Tones {
        let bit = VIS_BIT_MS / 1000.0;
        let mut t = vec![(1900.0, 0.3), (SYNC, 0.01), (1900.0, 0.3), (SYNC, bit)];
        let ones = (code & 0x7F).count_ones();
        t.extend((0..7).map(|i| (if code >> i & 1 == 1 { 1100.0 } else { 1300.0 }, bit)));
        t.push((if ones % 2 == 1 { 1100.0 } else { 1300.0 }, bit));
        t.push((SYNC, bit));
        t
    }

    /// The VIS and the first `lines` transmitted lines of a picture; `px(x, y)` is RGB.
    pub fn sstv(mode: &Mode, lines: usize, px: impl Fn(usize, usize) -> [u8; 3]) -> Tones {
        let mut t = vis(mode.vis);
        if mode.pre_ms > 0.0 {
            t.push((SYNC, mode.pre_ms / 1000.0));
        }
        let (w, h, rpl) = (mode.width, mode.height, mode.rows_per_line());
        let robot36 = mode.line.iter().any(|p| p.0 == Part::Chroma);
        for k in 0..lines.min(mode.lines()) {
            // Rows sharing this line's chroma.
            let (r0, r1) = match (rpl, robot36) {
                (2, _) => (2 * k, 2 * k + 1),
                (_, true) => (k & !1, (k | 1).min(h - 1)),
                _ => (k, k),
            };
            let row = |y: usize| (0..w).map(|x| ycc(px(x, y))).collect::<Vec<_>>();
            let (a, b) = (row(r0), row(r1));
            let chroma = |x: usize, c: usize| (a[x][c] + b[x][c]) / 2.0;
            for &(p, ms) in mode.line {
                let d = ms / 1000.0;
                let vals: Vec<f32> = match p {
                    Part::Sync => {
                        t.push((SYNC, d));
                        continue;
                    }
                    Part::Tone(f) => {
                        t.push((f, d));
                        continue;
                    }
                    Part::ChromaSep => {
                        t.push((if k % 2 == 0 { BLACK } else { WHITE }, d));
                        continue;
                    }
                    Part::R | Part::G | Part::B => {
                        let c = [Part::R, Part::G, Part::B]
                            .iter()
                            .position(|&q| q == p)
                            .unwrap_or(0);
                        (0..w).map(|x| px(x, k)[c] as f32).collect()
                    }
                    Part::Y => (0..w)
                        .map(|x| if rpl == 2 { a[x][0] } else { ycc(px(x, k))[0] })
                        .collect(),
                    Part::Y2 => (0..w).map(|x| b[x][0]).collect(),
                    Part::Cr => (0..w).map(|x| chroma(x, 1)).collect(),
                    Part::Cb => (0..w).map(|x| chroma(x, 2)).collect(),
                    Part::Chroma => (0..w)
                        .map(|x| chroma(x, if k % 2 == 0 { 1 } else { 2 }))
                        .collect(),
                };
                t.extend(vals.into_iter().map(|v| (freq_of(v), d / w as f64)));
            }
        }
        t
    }

    /// A weather-fax chart: 5 s start tone, `phasing_s` of phasing lines, `rows` image rows
    /// (`px(x in 0..1, row)`), 5 s stop tone, 10 s black.
    pub fn fax(ioc: u32, phasing_s: f64, rows: usize, px: impl Fn(f64, usize) -> u8) -> Tones {
        let mut t = Vec::new();
        let alternate = |t: &mut Tones, hz: f32, secs: f64| {
            let half = 0.5 / hz as f64;
            t.extend(
                (0..(secs / half) as usize).map(|i| (if i % 2 == 0 { BLACK } else { WHITE }, half)),
            );
        };
        alternate(&mut t, if ioc == 288 { START_288 } else { START_576 }, 5.0);
        for _ in 0..(phasing_s / LINE_S) as usize {
            t.extend([(WHITE, LINE_S * PULSE), (BLACK, LINE_S * (1.0 - PULSE))]);
        }
        let w = width(ioc);
        for y in 0..rows {
            t.extend((0..w).map(|x| {
                (
                    freq_of(px(x as f64 / w as f64, y) as f32),
                    LINE_S / w as f64,
                )
            }));
        }
        alternate(&mut t, STOP, 5.0);
        t.push((BLACK, 10.0));
        t
    }

    /// The audio frequency at each sample of `rate`.
    pub fn freq(tones: &[(f32, f64)], rate: f64) -> Vec<f32> {
        let n = (tones.iter().map(|t| t.1).sum::<f64>() * rate) as usize;
        let (mut i, mut end) = (0, tones.first().map_or(0.0, |t| t.1));
        (0..n)
            .map(|k| {
                let t = k as f64 / rate;
                while t >= end && i + 1 < tones.len() {
                    i += 1;
                    end += tones[i].1;
                }
                tones[i].0
            })
            .collect()
    }

    /// A smooth colour test card: hue across, brightness down, a soft-edged disc in the middle.
    pub fn test_card(x: usize, y: usize, w: usize, h: usize) -> [u8; 3] {
        let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
        let tau = std::f32::consts::TAU;
        let r = ((u - 0.5).powi(2) + (v - 0.5).powi(2)).sqrt();
        let disc = ((0.3 - r) / 0.05).clamp(0.0, 1.0);
        let base = [0.0, 1.0 / 3.0, 2.0 / 3.0]
            .map(|p: f32| 0.5 + 0.45 * (tau * (u + p)).cos() * (1.0 - 0.6 * v));
        let c = base.map(|b| b * (1.0 - disc) + 0.92 * disc);
        c.map(|c| (c * 255.0) as u8)
    }
}

#[cfg(test)]
mod tests;
