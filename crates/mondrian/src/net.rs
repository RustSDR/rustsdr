//! The speech network (`c/mondrian.c`, decoder and weights file): every 30 ms, 44 equalized voice
//! values and their carriers' log10 SNR in, 480 samples of 16 kHz speech out. ConvNeXt blocks, an
//! inverse-STFT head and, for voiced frames, harmonics of the stated pitch plus noise.

use crate::{Fft, NV};
use num_complex::Complex32;
use std::f64::consts::PI;

const DWK: usize = 7;
const HOP: usize = 160;
const AWIN: usize = 640;
const NBIN: usize = AWIN / 2 + 1;
const NFEAT: usize = 3 * NBIN;
const RATIO: usize = 3;
const NBANK: usize = 4;
const NC: usize = crate::NC;
/// Pitch classes, 20 cents apart from 55 Hz.
const PBINS: usize = 181;
const PSTEP: f32 = 1.0 / 60.0;
const LF0_MIN: f32 = 5.781_36;
const SRC_TOP: f32 = 7600.0;
const SRC_NH: usize = 138;

/// A ConvNeXt block's weights (offsets into the weights) and its history of `DWK` frames.
struct Block {
    dim: usize,
    hid: usize,
    dw: usize,
    dwb: usize,
    nw: usize,
    nb: usize,
    w1: usize,
    b1: usize,
    w2: usize,
    b2: usize,
    gamma: usize,
    hist: Vec<f32>,
}

/// Hands out consecutive pieces of the weights.
struct Take(usize);

impl Take {
    fn take(&mut self, n: usize) -> usize {
        self.0 += n;
        self.0 - n
    }
    fn block(&mut self, dim: usize, mult: usize) -> Block {
        let hid = dim * mult;
        Block {
            dim,
            hid,
            dw: self.take(dim * DWK),
            dwb: self.take(dim),
            nw: self.take(dim),
            nb: self.take(dim),
            w1: self.take(hid * dim),
            b1: self.take(hid),
            w2: self.take(dim * hid),
            b2: self.take(dim),
            gamma: self.take(dim),
            hist: vec![0.0; DWK * dim],
        }
    }
}

fn block_len(dim: usize, mult: usize) -> usize {
    dim * (DWK + 5) + 2 * dim * dim * mult + dim * mult
}

/// The decoder half of a Mondrian weights file.
pub struct Decoder {
    w: Vec<f32>,
    d: usize,
    d2: usize,
    inp: usize,
    inpb: usize,
    db1: Vec<Block>,
    up: usize,
    upb: usize,
    db2: Vec<Block>,
    nw: usize,
    nb: usize,
    out: usize,
    outb: usize,
    /// Pitch, harmonic and voicing heads (weights file version 3 and later).
    harm: Option<[usize; 6]>,
    f640: Fft,
    win: Vec<f32>,
    dhist: [[f32; 3 * NV]; 3],
    ola: Vec<f32>,
    skip: usize,
    rng: u32,
    srcbuf: Vec<f32>,
    src_ph: f64,
    src_prev: f32,
}

impl Decoder {
    /// Reads a weights file (versions 2 to 5: floats, or tables of 32-bit or 8-bit rows).
    pub fn from_bytes(b: &[u8]) -> Result<Self, String> {
        let bad = || "not a Mondrian weights file, or a damaged one".to_string();
        let int = |i: usize| b.get(4 * i..4 * i + 4).map(|c| i32::from_le_bytes(c.try_into().unwrap()));
        if b.get(..4) != Some(b"MDRN") {
            return Err(bad());
        }
        let h: Vec<usize> = (1..9).map(|i| int(i).filter(|&v| v > 0).map(|v| v as usize)).collect::<Option<_>>().ok_or_else(bad)?;
        let version = h[0];
        if !(2..=5).contains(&version) || h[1..].iter().any(|&v| v > 100_000) {
            return Err(format!("weights file version {version} is not one this receiver reads"));
        }
        let (e, en1, en2, d, dn1, dn2, mult) = (h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        let d2 = if version == 5 { int(9).filter(|&v| v > 0).ok_or_else(bad)? as usize } else { d };
        let harm = version >= 3;
        let enc = 3 * e * NFEAT + e + (en1 + en2) * block_len(e, mult) + 3 * e * e + e + 2 * e + 2 * NV * e + 2 * NV;
        let n = enc
            + 3 * d * 3 * NV
            + d
            + dn1 * block_len(d, mult)
            + dn2 * block_len(d2, mult)
            + 3 * d2 * d
            + d2
            + 2 * d2
            + 2 * NBIN * d2
            + 2 * NBIN
            + if harm { (PBINS + 2 * NBIN + 1) * (d2 + 1) } else { 0 }
            + NBANK * NC * NC * 2;
        let body = &b[if version == 5 { 40 } else { 36 }..];
        let mut w = if version >= 4 { tables(body, n).ok_or_else(bad)? } else { floats(body, n).ok_or_else(bad)? };
        // The encoder comes first and is not needed here.
        w.drain(..enc);
        let mut t = Take(0);
        let (inp, inpb) = (t.take(3 * d * 3 * NV), t.take(d));
        let db1 = (0..dn1).map(|_| t.block(d, mult)).collect();
        let (up, upb) = (t.take(3 * d2 * d), t.take(d2));
        let db2 = (0..dn2).map(|_| t.block(d2, mult)).collect();
        let (nw, nb, out, outb) = (t.take(d2), t.take(d2), t.take(2 * NBIN * d2), t.take(2 * NBIN));
        let harm = harm.then(|| [t.take(PBINS * d2), t.take(PBINS), t.take(2 * NBIN * d2), t.take(2 * NBIN), t.take(d2), t.take(1)]);
        let win = (0..AWIN).map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / AWIN as f64).cos()) as f32).collect();
        let mut dec = Self {
            w,
            d,
            d2,
            inp,
            inpb,
            db1,
            up,
            upb,
            db2,
            nw,
            nb,
            out,
            outb,
            harm,
            f640: Fft::new(AWIN),
            win,
            dhist: [[0.0; 3 * NV]; 3],
            ola: vec![0.0; AWIN],
            skip: 0,
            rng: 1,
            srcbuf: vec![0.0; AWIN],
            src_ph: 0.0,
            src_prev: -1.0,
        };
        dec.reset();
        Ok(dec)
    }

    /// Starts afresh (a new signal).
    pub fn reset(&mut self) {
        self.srcbuf.fill(0.0);
        (self.src_ph, self.src_prev, self.rng) = (0.0, -1.0, 1);
        self.dhist = [[0.0; 3 * NV]; 3];
        self.ola.fill(0.0);
        self.skip = AWIN / HOP - 1;
        self.db1.iter_mut().chain(&mut self.db2).for_each(|b| b.hist.fill(0.0));
    }

    /// For tests: no random phases in the noise part, so the output repeats.
    pub fn quiet_noise(&mut self) {
        self.rng = 0;
    }

    /// One data symbol: 44 complex voice values (88 floats) and 44 log10 SNRs. Appends 480 samples
    /// of 16 kHz speech (none for the first frame after a reset).
    pub fn frame(&mut self, sym: &[f32; 2 * NV], csi: &[f32; NV], out: &mut Vec<f32>) {
        let (d, d2) = (self.d, self.d2);
        self.dhist.rotate_left(1);
        self.dhist[2][..2 * NV].copy_from_slice(sym);
        for (h, c) in self.dhist[2][2 * NV..].iter_mut().zip(csi) {
            *h = 0.5 * c;
        }
        let mut lat = self.w[self.inpb..self.inpb + d].to_vec();
        for t in 0..3 {
            matvec(&self.w[self.inp + t * d * 3 * NV..], &self.dhist[t], &mut lat);
        }
        for b in &mut self.db1 {
            step(&self.w, b, &mut lat);
        }
        let mut z = vec![0.0; d2];
        let mut o = vec![0.0; 2 * NBIN];
        let mut spec = vec![Complex32::default(); AWIN];
        for h in 0..RATIO {
            let mut x = self.w[self.upb..self.upb + d2].to_vec();
            matvec(&self.w[self.up + h * d2 * d..], &lat, &mut x);
            for b in &mut self.db2 {
                step(&self.w, b, &mut x);
            }
            layernorm(&self.w[self.nw..], &self.w[self.nb..], &x, &mut z);
            o.copy_from_slice(&self.w[self.outb..self.outb + 2 * NBIN]);
            matvec(&self.w[self.out..], &z, &mut o);
            // Voiced: harmonics from the source, and the first head keeps its magnitudes but gets
            // random phases, so it adds noise only. Unvoiced: the first head alone.
            let voiced = self.harm.is_some_and(|[.., voi, voib]| self.w[voib] + dot(&self.w[voi..voi + d2], &z) > 0.0);
            for k in 0..NBIN {
                let mag = o[k].min(7.0).exp() - 1e-2;
                let mut ph = o[NBIN + k];
                if voiced && self.rng != 0 {
                    self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223).max(1);
                    ph += (self.rng >> 8) as f32 * (2.0 * PI / 16_777_216.0) as f32;
                }
                spec[k] = Complex32::from_polar(mag, ph);
            }
            if let Some([pit, pitb, hout, houtb, ..]) = self.harm {
                let mut q = self.w[pitb..pitb + PBINS].to_vec();
                matvec(&self.w[pit..], &z, &mut q);
                // Always: keeps the source's phase running.
                let e = self.source(pitch_of(&q));
                if voiced {
                    let mut g = self.w[houtb..houtb + 2 * NBIN].to_vec();
                    matvec(&self.w[hout..], &z, &mut g);
                    for k in 0..NBIN {
                        spec[k] += Complex32::from_polar(g[k].min(7.0).exp() - 1e-2, g[NBIN + k]) * e[k];
                    }
                }
            }
            spec[0].im = 0.0;
            spec[AWIN / 2].im = 0.0;
            for k in 1..AWIN / 2 {
                spec[AWIN - k] = spec[k].conj();
            }
            self.f640.inv(&mut spec);
            for ((a, s), w) in self.ola.iter_mut().zip(&spec).zip(&self.win) {
                *a += s.re * w * (0.5 / AWIN as f32);
            }
            if self.skip > 0 {
                self.skip -= 1;
            } else {
                out.extend_from_slice(&self.ola[..HOP]);
            }
            self.ola.copy_within(HOP.., 0);
            self.ola[AWIN - HOP..].fill(0.0);
        }
    }

    /// One hop of the harmonic source at pitch `f0` (gliding from the last frame's), then its
    /// windowed spectrum over the last 640 samples.
    fn source(&mut self, f0: f32) -> Vec<Complex32> {
        let prev = if self.src_prev < 0.0 { f0 } else { self.src_prev };
        self.srcbuf.copy_within(HOP.., 0);
        for i in 0..HOP {
            let fs = prev + (f0 - prev) * (i + 1) as f32 / HOP as f32;
            self.src_ph += 2.0 * PI * fs as f64 / 16_000.0;
            if self.src_ph >= 2.0 * PI {
                self.src_ph -= 2.0 * PI;
            }
            let nh = (0..SRC_NH).take_while(|&n| (n + 1) as f32 * fs < SRC_TOP).count();
            // The sum of cos(k·ph), k = 1..nh, by rotating a unit vector.
            let (c1, s1) = (self.src_ph.cos(), self.src_ph.sin());
            let (mut c, mut s, mut acc) = (1.0f64, 0.0f64, 0.0f64);
            for _ in 0..nh {
                (c, s) = (c * c1 - s * s1, s * c1 + c * s1);
                acc += c;
            }
            self.srcbuf[AWIN - HOP + i] = acc as f32 * (4.0 / AWIN as f32);
        }
        self.src_prev = f0;
        let mut e: Vec<Complex32> = self.srcbuf.iter().zip(&self.win).map(|(s, w)| Complex32::new(s * w, 0.0)).collect();
        self.f640.fwd(&mut e);
        e
    }
}

/// Pitch from the class scores: the best class, refined by the weighted mean of those within 4.
fn pitch_of(s: &[f32]) -> f32 {
    let b = (0..PBINS).max_by(|&x, &y| s[x].total_cmp(&s[y]).then(y.cmp(&x))).unwrap_or(0);
    let (mut sw, mut sx) = (0.0, 0.0);
    for (i, &v) in s.iter().enumerate().take((b + 4).min(PBINS - 1) + 1).skip(b.saturating_sub(4)) {
        let w = (v - s[b]).exp();
        sw += w;
        sx += w * (LF0_MIN + PSTEP * i as f32);
    }
    (sx / sw).exp2()
}

/// One frame through a ConvNeXt block, in place.
fn step(w: &[f32], b: &mut Block, x: &mut [f32]) {
    let d = b.dim;
    b.hist.copy_within(d.., 0);
    b.hist[(DWK - 1) * d..].copy_from_slice(x);
    let y: Vec<f32> = (0..d).map(|c| w[b.dwb + c] + (0..DWK).map(|t| w[b.dw + c * DWK + t] * b.hist[t * d + c]).sum::<f32>()).collect();
    let mut z = vec![0.0; d];
    layernorm(&w[b.nw..], &w[b.nb..], &y, &mut z);
    let mut h = w[b.b1..b.b1 + b.hid].to_vec();
    matvec(&w[b.w1..], &z, &mut h);
    for v in &mut h {
        *v = 0.5 * *v * (1.0 + libm::erff(*v * std::f32::consts::FRAC_1_SQRT_2));
    }
    let mut y = w[b.b2..b.b2 + d].to_vec();
    matvec(&w[b.w2..], &h, &mut y);
    for (c, xc) in x.iter_mut().enumerate() {
        *xc += y[c] * w[b.gamma + c];
    }
}

fn layernorm(w: &[f32], b: &[f32], x: &[f32], y: &mut [f32]) {
    let n = x.len() as f32;
    let mean = x.iter().sum::<f32>() / n;
    let var = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
    let inv = 1.0 / (var + 1e-5).sqrt();
    for (i, yi) in y.iter_mut().enumerate() {
        *yi = (x[i] - mean) * inv * w[i] + b[i];
    }
}

/// y += W x, W row-major with `y.len()` rows of `x.len()`.
fn matvec(w: &[f32], x: &[f32], y: &mut [f32]) {
    for (o, yo) in y.iter_mut().enumerate() {
        *yo += dot(&w[o * x.len()..(o + 1) * x.len()], x);
    }
}

/// Eight running sums, so the compiler can vectorize.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut s = [0.0f32; 8];
    let (ac, ar) = a.as_chunks::<8>();
    let (bc, br) = b.as_chunks::<8>();
    for (p, q) in ac.iter().zip(bc) {
        for l in 0..8 {
            s[l] += p[l] * q[l];
        }
    }
    s.iter().sum::<f32>() + ar.iter().zip(br).map(|(p, q)| p * q).sum::<f32>()
}

fn floats(b: &[u8], n: usize) -> Option<Vec<f32>> {
    Some(b.get(..4 * n)?.as_chunks::<4>().0.iter().map(|&c| f32::from_le_bytes(c)).collect())
}

/// Version 4 and 5 bodies: tables of (rows, columns, bits), then 32-bit floats, or a float scale
/// per row and the rows as signed bytes.
fn tables(mut b: &[u8], n: usize) -> Option<Vec<f32>> {
    let mut w = Vec::with_capacity(n);
    while w.len() < n {
        let h: Vec<i32> = b.get(..12)?.as_chunks::<4>().0.iter().map(|&c| i32::from_le_bytes(c)).collect();
        b = &b[12..];
        let (rows, cols) = (usize::try_from(h[0]).ok().filter(|&r| r > 0)?, usize::try_from(h[1]).ok().filter(|&c| c > 0)?);
        let k = rows.checked_mul(cols).filter(|&k| k <= n - w.len())?;
        match h[2] {
            32 => {
                w.extend(floats(b, k)?);
                b = &b[4 * k..];
            }
            8 => {
                let scale = floats(b, rows)?;
                let q = b.get(4 * rows..4 * rows + k)?;
                w.extend(q.iter().enumerate().map(|(i, &v)| scale[i / cols] * v as i8 as f32));
                b = &b[4 * rows + k..];
            }
            _ => return None,
        }
    }
    Some(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny version-5 weights file in 8-bit and 32-bit tables: it loads, and every frame after
    /// the first gives 480 finite samples.
    #[test]
    fn reads_a_small_weights_file_and_decodes() {
        let (e, d, d2, mult) = (2usize, 3usize, 4usize, 2usize);
        let mut f = b"MDRN".to_vec();
        for v in [5, e, 1, 1, d, 1, 1, mult, d2] {
            f.extend((v as i32).to_le_bytes());
        }
        let n = 3 * e * NFEAT + e + 2 * block_len(e, mult) + 3 * e * e + e + 2 * e + 2 * NV * e + 2 * NV
            + 3 * d * 3 * NV + d + block_len(d, mult) + block_len(d2, mult) + 3 * d2 * d + d2 + 2 * d2 + 2 * NBIN * d2 + 2 * NBIN
            + (PBINS + 2 * NBIN + 1) * (d2 + 1) + NBANK * NC * NC * 2;
        // One 8-bit table of rows of 7 for most of it, the rest as 32-bit floats.
        let rows = n / 2 / 7;
        for v in [rows as i32, 7, 8] {
            f.extend(v.to_le_bytes());
        }
        f.extend((0..rows).flat_map(|_| 0.01f32.to_le_bytes()));
        f.extend((0..rows * 7).map(|i| (i % 7) as u8));
        let rest = n - rows * 7;
        for v in [1, rest as i32, 32] {
            f.extend(v.to_le_bytes());
        }
        f.extend((0..rest).flat_map(|i| ((i % 5) as f32 * 0.002).to_le_bytes()));
        let mut dec = Decoder::from_bytes(&f).expect("loads");
        let mut out = Vec::new();
        for _ in 0..3 {
            dec.frame(&[0.1; 2 * NV], &[1.0; NV], &mut out);
        }
        assert_eq!(out.len(), 3 * 480 - 3 * HOP, "the first three hops fill the overlap");
        assert!(out.iter().all(|v| v.is_finite()));
        assert!(Decoder::from_bytes(&f[..f.len() - 1]).is_err(), "a cut file is refused");
        assert!(Decoder::from_bytes(b"MDRX").is_err());
    }

    /// The decoder matches the C library's reference output (`c/testdata`): needs the weights
    /// file and the test vectors, so run by hand with `RUSTSDR_MONDRIAN_WEIGHTS` and
    /// `RUSTSDR_MONDRIAN_TESTDATA` set.
    #[test]
    #[ignore = "needs the weights and the reference vectors on disk"]
    fn matches_the_reference_decoder() {
        let read = |p: std::path::PathBuf| std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        let dir = std::path::PathBuf::from(std::env::var("RUSTSDR_MONDRIAN_TESTDATA").expect("RUSTSDR_MONDRIAN_TESTDATA"));
        let f32s = |name: &str| {
            let b = read(dir.join(name));
            floats(&b, b.len() / 4).unwrap()
        };
        let mut dec = Decoder::from_bytes(&read(std::env::var("RUSTSDR_MONDRIAN_WEIGHTS").expect("RUSTSDR_MONDRIAN_WEIGHTS").into())).unwrap();
        dec.quiet_noise();
        let (z, csi, want) = (f32s("dec_z.f32"), f32s("dec_csi.f32"), f32s("dec_out.f32"));
        let mut got = Vec::new();
        for (s, c) in z.as_chunks::<{ 2 * NV }>().0.iter().zip(csi.as_chunks::<NV>().0) {
            dec.frame(s, c, &mut got);
        }
        let n = got.len().min(want.len());
        let snr = |r: std::ops::Range<usize>| {
            let (s, e) = r.fold((0.0, 0.0), |(s, e), i| (s + (want[i] as f64).powi(2), e + (want[i] as f64 - got[i] as f64).powi(2)));
            10.0 * (s / (e + 1e-30)).log10()
        };
        // As the C test: in pieces of 0.1 s too, since a harmonic crossing the source's 7600 Hz edge
        // may switch off a sample earlier or later after rounding and spoil one or two pieces.
        let mut pieces: Vec<f64> = (0..n / 1600).map(|k| snr(k * 1600..(k + 1) * 1600)).collect();
        pieces.sort_by(f64::total_cmp);
        let (all, median, worst) = (snr(0..n), pieces[pieces.len() / 2], pieces[0]);
        eprintln!("decoder match {all:.1} dB over {n} samples; 0.1 s pieces: median {median:.1}, worst {worst:.1} dB");
        assert!(median > 60.0 && worst > 25.0, "{all:.1} dB, median {median:.1}, worst {worst:.1}");
    }
}
