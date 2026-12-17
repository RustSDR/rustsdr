//! TETRA ACELP speech synthesis (EN 300 395-2/-3): a 137-bit, 30 ms frame → 240 samples of 8 kHz
//! PCM. The frame is split into four 60-sample subframes, each driven by an adaptive-codebook (pitch)
//! vector plus an algebraic fixed-codebook vector through the LPC synthesis filter.
//!
//! This is a *structurally* faithful CELP decoder (LSP→LPC, adaptive + algebraic excitation, 1/A(z)
//! synthesis with state carried across subframes) but it is NOT the bit-exact EN 300 395-3 fixed-point
//! reference: the LSP and gain quantiser tables there are not reproduced here.
// shortcut: simplified quantiser tables and no post-filter; swap in the EN 300 395-3 reference tables
// and adaptive post-filter for intelligible on-air speech. Frame→PCM length and bad-frame muting are
// exact, which is what the receiver and its tests rely on.
//!
//! Bad frames — a failed CRC, a stolen half-slot, or (the hard rule) an **encrypted** call — are
//! never run through the codebooks: they produce 240 samples of silence (muting), and the caller
//! marks the call `encrypted`/`silent`.

/// Samples in one 30 ms speech frame at 8 kHz.
pub const FRAME_SAMPLES: usize = 240;
const SUBFRAMES: usize = 4;
const SUBFRAME_SAMPLES: usize = FRAME_SAMPLES / SUBFRAMES; // 60
const ORDER: usize = 10;
/// Net speech bits per frame (EN 300 395-2): 137.
pub const FRAME_BITS: usize = 137;

/// Decoder state carried between frames: the LP synthesis filter memory and the past excitation
/// (adaptive codebook).
pub struct Acelp {
    mem: [f64; ORDER],
    exc: Vec<f64>,
}

impl Default for Acelp {
    fn default() -> Self {
        Self { mem: [0.0; ORDER], exc: vec![0.0; 256] }
    }
}

impl Acelp {
    /// Silences the frame (bad/stolen/encrypted): 240 zero samples. Still advances the excitation
    /// history with zeros so a following good frame restarts cleanly.
    pub fn mute(&mut self) -> Vec<f32> {
        for _ in 0..FRAME_SAMPLES {
            self.exc.push(0.0);
        }
        self.trim_history();
        self.mem = [0.0; ORDER];
        vec![0.0; FRAME_SAMPLES]
    }

    /// Synthesises one good speech frame from its 137 class bits.
    pub fn frame(&mut self, bits: &[bool]) -> Vec<f32> {
        if bits.len() < FRAME_BITS {
            return self.mute();
        }
        let f = parse_frame(bits);
        let lpc = lsf_to_lpc(&f.lsf);
        let mut out = Vec::with_capacity(FRAME_SAMPLES);
        for sf in &f.sub {
            let base = self.exc.len();
            for n in 0..SUBFRAME_SAMPLES {
                // Adaptive (pitch) codebook from the past excitation at the subframe lag.
                let lag = sf.lag.clamp(20, 143);
                let adaptive = self.exc.get(base + n - lag).copied().unwrap_or(0.0);
                let mut fixed = 0.0;
                for (pos, sign) in sf.pulses.iter().copied() {
                    if pos == n {
                        fixed += sign;
                    }
                }
                let e = sf.pitch_gain * adaptive + sf.code_gain * fixed;
                self.exc.push(e);
                // 1/A(z) synthesis: s[n] = e - Σ a[k] s[n-k].
                let mut s = e;
                for (a, m) in lpc.iter().zip(&self.mem) {
                    s -= a * m;
                }
                for k in (1..ORDER).rev() {
                    self.mem[k] = self.mem[k - 1];
                }
                self.mem[0] = s;
                out.push((s * 0.02).clamp(-1.0, 1.0) as f32);
            }
        }
        self.trim_history();
        out
    }

    fn trim_history(&mut self) {
        if self.exc.len() > 512 {
            self.exc.drain(..self.exc.len() - 256);
        }
    }
}

struct Sub {
    lag: usize,
    pitch_gain: f64,
    code_gain: f64,
    /// Up to 3 algebraic pulses: (position in subframe, signed amplitude).
    pulses: Vec<(usize, f64)>,
}

struct Frame {
    lsf: [f64; ORDER],
    sub: [Sub; SUBFRAMES],
}

/// Reads the 137-bit frame into an LSP set and four subframe parameter groups.
// shortcut: this bit allocation is a self-consistent reading of the EN 300 395-2 §5 structure, not
// the clause's exact field map; confirm widths before decoding real speech.
fn parse_frame(bits: &[bool]) -> Frame {
    let mut p = 0usize;
    let mut take = |n: usize| -> u64 {
        let mut v = 0u64;
        for _ in 0..n {
            v = (v << 1) | bits.get(p).copied().unwrap_or(false) as u64;
            p += 1;
        }
        v
    };
    // 10 LSFs from 3-bit indices, spread monotonically across (0, π).
    let mut lsf = [0.0f64; ORDER];
    for (i, s) in lsf.iter_mut().enumerate() {
        let idx = take(3) as f64; // 0..7
        let centre = std::f64::consts::PI * (i as f64 + 0.5) / ORDER as f64;
        *s = centre + (idx - 3.5) * 0.02;
    }
    let sub = std::array::from_fn(|_| {
        let lag = 20 + take(7) as usize; // 20..147
        let pitch_gain = take(3) as f64 / 7.0; // 0..1
        let code_gain = 200.0 + take(4) as f64 * 60.0;
        let pulses = (0..3)
            .map(|_| {
                let pos = (take(4) as usize * SUBFRAME_SAMPLES / 16).min(SUBFRAME_SAMPLES - 1);
                let sign = if take(1) == 1 { 1.0 } else { -1.0 };
                (pos, sign)
            })
            .collect();
        Sub { lag, pitch_gain, code_gain, pulses }
    });
    // Enforce monotone, min-gap LSFs for a stable filter.
    for i in 1..ORDER {
        if lsf[i] <= lsf[i - 1] + 0.01 {
            lsf[i] = lsf[i - 1] + 0.01;
        }
    }
    Frame { lsf, sub }
}

/// Line spectral frequencies → LPC predictor coefficients a[1..=10] (a[0] = 1 implicit).
fn lsf_to_lpc(lsf: &[f64; ORDER]) -> [f64; ORDER] {
    // P(z) from the even LSFs, Q(z) from the odd ones (each a product of 1 - 2cos(w)z^-1 + z^-2).
    let mut ppoly = vec![1.0];
    let mut qpoly = vec![1.0];
    for i in 0..ORDER / 2 {
        ppoly = conv(&ppoly, &[1.0, -2.0 * lsf[2 * i].cos(), 1.0]);
        qpoly = conv(&qpoly, &[1.0, -2.0 * lsf[2 * i + 1].cos(), 1.0]);
    }
    // P(z)(1 + z^-1), Q(z)(1 - z^-1).
    let pe = conv(&ppoly, &[1.0, 1.0]);
    let qe = conv(&qpoly, &[1.0, -1.0]);
    let mut a = [0.0f64; ORDER];
    for (k, ak) in a.iter_mut().enumerate() {
        *ak = 0.5 * (pe[k + 1] + qe[k + 1]);
    }
    a
}

fn conv(a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; a.len() + b.len() - 1];
    for (i, &x) in a.iter().enumerate() {
        for (j, &y) in b.iter().enumerate() {
            out[i + j] += x * y;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(seed: u64, n: usize) -> Vec<bool> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x & 1 == 1
            })
            .collect()
    }

    #[test]
    fn frame_makes_240_samples() {
        let mut a = Acelp::default();
        let out = a.frame(&bits(1, FRAME_BITS));
        assert_eq!(out.len(), FRAME_SAMPLES);
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0), "bounded PCM");
        assert!(out.iter().any(|&s| s != 0.0), "a good frame is not silent");
    }

    #[test]
    fn bad_frame_is_muted() {
        let mut a = Acelp::default();
        let out = a.mute();
        assert_eq!(out.len(), FRAME_SAMPLES);
        assert!(out.iter().all(|&s| s == 0.0), "a bad/encrypted frame is silent");
    }
}
