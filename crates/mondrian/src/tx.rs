//! The modem's transmit side (`c/mondrian.c`, transmitter): the encoder's voice values in, the
//! 8 kHz complex envelope out, whose real part is the audio for a USB transmitter. Used by the tests and the demo radio; RustSDR has no speech
//! encoder and nothing here reaches a transmitter.

use crate::{Fft, ID_BLOCK, K0, NC, NCP, ND, NFFT, NSLOT, NSYM, NV, NWIN, bessel_i0, end_marker, pilot, slot_carrier};
use num_complex::Complex32;
use std::f64::consts::PI;

const TX_TAPS: usize = 71;
const NBIG: usize = 4 * NFFT;
/// Modem audio = real(envelope) · TX_GAIN, peaks near 0.8.
const TX_GAIN: f32 = 0.5;

pub struct Transmitter {
    f160: Fft,
    f640: Fft,
    pilot: [[Complex32; NC]; 2],
    eoo: [Complex32; NC],
    fir: [f32; TX_TAPS],
    hist: [Complex32; TX_TAPS],
    carry: [Complex32; NWIN],
    sym: usize,
    frame: usize,
    id: Option<[f32; ID_BLOCK]>,
    id_pos: usize,
}

impl Default for Transmitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Transmitter {
    pub fn new() -> Self {
        let (lo, hi, beta) = (235.0, 2765.0, 2.4);
        let fir = std::array::from_fn(|i| {
            let n = i as f64 - (TX_TAPS - 1) as f64 / 2.0;
            let a = 2.0 * i as f64 / (TX_TAPS - 1) as f64 - 1.0;
            let lp = |f: f64| if n == 0.0 { 2.0 * f / crate::FS } else { (2.0 * PI * f / crate::FS * n).sin() / (PI * n) };
            ((lp(hi) - lp(lo)) * bessel_i0(beta * (1.0 - a * a).sqrt()) / bessel_i0(beta)) as f32
        });
        Self { f160: Fft::new(NFFT), f640: Fft::new(NBIG), pilot: [pilot(0), pilot(1)], eoo: end_marker(), fir, hist: [Complex32::default(); TX_TAPS], carry: [Complex32::default(); NWIN], sym: 0, frame: 0, id: None, id_pos: 0 }
    }

    /// The station ID sent on the slow-data carriers; `None` if the callsign cannot be sent.
    pub fn set_id(&mut self, call: &str, grid: &str) -> Option<()> {
        self.id = Some(crate::id::encode(call, grid)?);
        self.id_pos = 0;
        Some(())
    }

    /// One data symbol: 44 complex voice values (88 floats, as the encoder gives them); the
    /// frame's pilot goes first. Appends 192 or 384 samples.
    pub fn push(&mut self, voice: &[f32; 2 * NV], out: &mut Vec<Complex32>) {
        let j = self.sym;
        if j == 0 {
            let p = self.pilot[self.frame & 1];
            self.emit(&p, out);
        }
        let mut v: Vec<Complex32> = voice.as_chunks::<2>().0.iter().map(|&[re, im]| Complex32::new(re, im)).collect();
        normalize(&mut v);
        let mut x = [Complex32::default(); NC];
        let slots: Vec<usize> = (0..NSLOT).map(|i| slot_carrier(j, i)).collect();
        let mut vi = v.into_iter();
        for (k, c) in x.iter_mut().enumerate() {
            if !slots.contains(&k) {
                *c = vi.next().unwrap_or_default();
            }
        }
        for (i, &k) in slots.iter().enumerate() {
            let b = (i + j) % NSLOT;
            x[k] = Complex32::new(self.id.map_or(1.0, |id| id[(self.id_pos + b) % ID_BLOCK]), 0.0);
        }
        self.shape(&mut x);
        self.emit(&x, out);
        self.sym += 1;
        if self.sym == ND {
            self.sym = 0;
            self.frame += 1;
            self.id_pos = (self.id_pos + NSLOT) % ID_BLOCK;
        }
    }

    /// Ends the transmission: silence to the end of the frame, the closing pilot and the end marker.
    pub fn end(&mut self, out: &mut Vec<Complex32>) {
        while self.sym != 0 {
            self.push(&[0.0; 2 * NV], out);
        }
        let (p, e) = (self.pilot[self.frame & 1], self.eoo);
        self.emit(&p, out);
        self.emit(&e, out);
        self.emit(&e, out);
        for i in 0..NWIN + TX_TAPS - 1 {
            let x = if i < NWIN { self.carry[i] } else { Complex32::default() };
            out.push(self.filter(x));
        }
        self.carry = [Complex32::default(); NWIN];
    }

    fn filter(&mut self, x: Complex32) -> Complex32 {
        self.hist.copy_within(1.., 0);
        self.hist[TX_TAPS - 1] = x;
        self.fir.iter().zip(&self.hist).map(|(a, b)| b * *a).sum::<Complex32>() * TX_GAIN
    }

    /// Unit power, then four times: clip the envelope at 1 dB over RMS at 4× oversampling and keep
    /// only the carriers.
    fn shape(&self, x: &mut [Complex32; NC]) {
        let (a, s) = (10f32.powf(1.0 / 20.0), 1.0 / (NC as f32).sqrt());
        normalize(x);
        let mut f = vec![Complex32::default(); NBIG];
        for _ in 0..4 {
            f.fill(Complex32::default());
            f[K0..K0 + NC].copy_from_slice(x);
            self.f640.inv(&mut f);
            for v in &mut f {
                *v *= s;
                let m = v.norm();
                if m > a {
                    *v *= a / m;
                }
            }
            self.f640.fwd(&mut f);
            x.copy_from_slice(&f[K0..K0 + NC]);
            normalize(x);
        }
    }

    /// One OFDM symbol: prefix, raised-cosine edges overlapping the neighbours, band-pass.
    fn emit(&mut self, x: &[Complex32; NC], out: &mut Vec<Complex32>) {
        let mut f = [Complex32::default(); NFFT];
        f[K0..K0 + NC].copy_from_slice(x);
        self.f160.inv(&mut f);
        let s = 1.0 / (NC as f32).sqrt();
        let t = |i: usize| f[i % NFFT] * s;
        let mut ext = [Complex32::default(); NSYM + NWIN];
        for (i, e) in ext.iter_mut().enumerate() {
            *e = t(i + NFFT - NCP);
        }
        for i in 0..NWIN {
            let r = 0.5 - 0.5 * (std::f32::consts::PI * (i as f32 + 0.5) / NWIN as f32).cos();
            ext[i] = ext[i] * r + self.carry[i];
            self.carry[i] = ext[NSYM + i] * (1.0 - r);
        }
        for &e in &ext[..NSYM] {
            let y = self.filter(e);
            out.push(y);
        }
    }
}

fn normalize(x: &mut [Complex32]) {
    let p: f32 = x.iter().map(|c| c.norm_sqr()).sum::<f32>() / x.len() as f32;
    let g = 1.0 / (p + 1e-9).sqrt();
    x.iter_mut().for_each(|c| *c *= g);
}
