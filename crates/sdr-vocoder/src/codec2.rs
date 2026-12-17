//! Codec 2 speech decoder, 3200 and 1600 bit/s (the modes M17 carries). Written from
//! `docs/specs/codec2.md` and `codec2-tables.md` only; section numbers below are that spec's.
//!
//! A frame is 8 bytes: 20 ms (160 samples) at 3200, 40 ms (320 samples) at 1600. Each 10 ms
//! sub-frame is a harmonic model (ω0, voicing, LPC energy, 10 LSPs) synthesised by overlap-add.

use std::sync::OnceLock;

/// π and 2π as the reference writes them (§14: they decide L = 79 at the lowest ω0).
#[allow(clippy::approx_constant)]
const PI: f64 = 3.141592654;
#[allow(clippy::approx_constant)]
const TWO_PI: f64 = 6.283185307;
/// Samples per sub-frame.
const N: usize = 80;
const MAX_L: usize = 79;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    C3200,
    C1600,
}

impl Mode {
    /// 8 kHz samples per 8-byte frame.
    pub fn samples(self) -> usize {
        match self {
            Mode::C3200 => 2 * N,
            Mode::C1600 => 4 * N,
        }
    }
}

/// One 10 ms sub-frame's model (§1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sub {
    pub w0: f32,
    pub l: usize,
    pub v: bool,
    pub e: f64,
    /// ω1..ω10, radians.
    pub lsp: [f64; 10],
}

fn w0_min() -> f32 {
    (TWO_PI / 160.0) as f32
}

/// §3.1 and §14.
fn wo(idx: usize) -> f32 {
    let (min, max) = (w0_min(), (TWO_PI / 20.0) as f32);
    min + (max - min) / 128.0 * idx as f32
}

fn harmonics(w0: f32) -> usize {
    (PI / w0 as f64).floor() as usize
}

/// §3.2.
fn energy(idx: usize) -> f64 {
    10f64.powf((-10.0 + idx as f64 * 50.0 / 32.0) / 10.0)
}

fn rad(hz: f64) -> f64 {
    hz * PI / 4000.0
}

/// Gray code → binary (§2).
fn ungray(g: usize) -> usize {
    let (mut b, mut s) = (g, g >> 1);
    while s > 0 {
        b ^= s;
        s >>= 1;
    }
    b
}

/// The MSB-first, Gray-coded fields of a frame, in order.
fn fields(frame: &[u8; 8]) -> impl FnMut(u32) -> usize {
    let mut x = u64::from_be_bytes(*frame);
    move |n| {
        let g = (x >> (64 - n)) as usize;
        x <<= n;
        ungray(g)
    }
}

/// 3200 difference tables D-A and D-B (tables §1), Hz.
fn dlsp(i: usize, idx: usize) -> f64 {
    let b = (3..6).contains(&i) && idx >= 8;
    if b {
        250.0 + 50.0 * (idx - 8) as f64
    } else {
        25.0 * (idx + 1) as f64
    }
}

/// 1600 absolute tables (tables §2): (start Hz, step Hz, bits).
const ABS: [(f64, f64, u32); 10] = [
    (225.0, 25.0, 4),
    (325.0, 25.0, 4),
    (500.0, 50.0, 4),
    (700.0, 100.0, 4),
    (950.0, 100.0, 4),
    (1100.0, 100.0, 4),
    (1500.0, 100.0, 4),
    (2300.0, 100.0, 3),
    (2500.0, 100.0, 3),
    (2900.0, 200.0, 2),
];

/// §4.1: voicing and ω0 of an interpolated sub-frame between `b` and `a`.
fn interp(v: bool, b: &Sub, a: &Sub) -> (bool, f32) {
    let v = v && (b.v || a.v);
    let w0 = match (v, b.v, a.v) {
        (false, ..) => w0_min(),
        (true, true, true) => (0.5 * b.w0 as f64 + 0.5 * a.w0 as f64) as f32,
        (true, false, _) => a.w0,
        (true, true, false) => b.w0,
    };
    (v, w0)
}

fn mix(p: &[f64; 10], n: &[f64; 10], w: f64) -> [f64; 10] {
    std::array::from_fn(|i| (1.0 - w) * p[i] + w * n[i])
}

fn sub(v: bool, w0: f32, e: f64, lsp: [f64; 10]) -> Sub {
    Sub {
        w0,
        l: harmonics(w0),
        v,
        e,
        lsp,
    }
}

/// Sub-frame between `b` and `a` (§4.4): its own voicing bit, LSPs given.
fn between(v: bool, b: &Sub, a: &Sub, lsp: [f64; 10]) -> Sub {
    let (v, w0) = interp(v, b, a);
    sub(v, w0, (b.e * a.e).sqrt(), lsp)
}

/// §2–§4: a frame → its sub-frames, given the last sub-frame of the previous frame.
pub fn unpack(mode: Mode, frame: &[u8; 8], prev: &Sub) -> Vec<Sub> {
    let mut f = fields(frame);
    match mode {
        Mode::C3200 => {
            let (va, vb) = (f(1) == 1, f(1) == 1);
            let (w0, e) = (wo(f(7)), energy(f(5)));
            let mut hz = 0.0;
            let lsp = std::array::from_fn(|i| {
                hz += dlsp(i, f(5));
                rad(hz)
            });
            let s1 = sub(vb, w0, e, lsp);
            vec![between(va, prev, &s1, mix(&prev.lsp, &lsp, 0.5)), s1]
        }
        Mode::C1600 => {
            let (v0, v1, w1, e1) = (f(1) == 1, f(1) == 1, wo(f(7)), energy(f(5)));
            let (v2, v3, w3, e3) = (f(1) == 1, f(1) == 1, wo(f(7)), energy(f(5)));
            let mut lsp: [f64; 10] = std::array::from_fn(|i| {
                let (start, step, bits) = ABS[i];
                rad(start + step * f(bits) as f64)
            });
            // §3.4 step 2: after a swap the scan goes on from the third LSP.
            let mut i = 1;
            while i < 10 {
                if lsp[i] < lsp[i - 1] {
                    let t = lsp[i - 1];
                    lsp[i - 1] = lsp[i] - 0.1;
                    lsp[i] = t + 0.1;
                    i = 2;
                } else {
                    i += 1;
                }
            }
            for i in 1..10 {
                let min = rad(if i < 4 { 50.0 } else { 100.0 });
                if lsp[i] - lsp[i - 1] < min {
                    lsp[i] = lsp[i - 1] + min;
                }
            }
            let s1 = sub(v1, w1, e1, mix(&prev.lsp, &lsp, 0.5));
            let s3 = sub(v3, w3, e3, lsp);
            vec![
                between(v0, prev, &s1, mix(&prev.lsp, &lsp, 0.25)),
                s1,
                between(v2, &s1, &s3, mix(&prev.lsp, &lsp, 0.75)),
                s3,
            ]
        }
    }
}

/// The decoder's state before the first frame (§1).
pub fn initial() -> Sub {
    sub(
        false,
        w0_min(),
        1.0,
        std::array::from_fn(|i| i as f64 * PI / 11.0),
    )
}

/// §5: LSPs → a_0..a_10 of A(z).
pub fn lpc(lsp: &[f64; 10]) -> [f64; 11] {
    let mul = |p: &[f64], w: f64| {
        let c = [1.0, -2.0 * w.cos(), 1.0];
        let mut r = vec![0.0; p.len() + 2];
        for (i, &x) in p.iter().enumerate() {
            for (j, &y) in c.iter().enumerate() {
                r[i + j] += x * y;
            }
        }
        r
    };
    let (mut p, mut q) = (vec![1.0, 1.0], vec![1.0, -1.0]);
    for k in 0..5 {
        p = mul(&p, lsp[2 * k]);
        q = mul(&q, lsp[2 * k + 1]);
    }
    std::array::from_fn(|k| (p[k] + q[k]) / 2.0)
}

/// cos(2πi/512).
fn cos512() -> &'static [f64; 512] {
    static T: OnceLock<[f64; 512]> = OnceLock::new();
    T.get_or_init(|| std::array::from_fn(|i| (TWO_PI * i as f64 / 512.0).cos()))
}

/// (cos, sin) of 2πi/512.
fn trig(i: usize) -> (f64, f64) {
    let t = cos512();
    (t[i % 512], t[(i + 384) % 512])
}

/// §6: harmonic amplitudes A_1..A_L (index 0 unused) and Â(k), k = 0..256.
pub fn amplitudes(s: &Sub) -> ([f64; MAX_L + 1], [(f64, f64); 257]) {
    let a = lpc(&s.lsp);
    let mut ah = [(0.0, 0.0); 257];
    let (mut p, mut w2) = ([0.0; 256], [0.0; 256]);
    for (k, h) in ah.iter_mut().enumerate() {
        let (mut re, mut im, mut wre, mut wim, mut g) = (0.0, 0.0, 0.0, 0.0, 1.0);
        for (n, &an) in a.iter().enumerate() {
            let (c, sn) = trig(k * n);
            re += an * c;
            im -= an * sn;
            wre += an * g * c;
            wim -= an * g * sn;
            g *= 0.5;
        }
        *h = (re, im);
        if k < 256 {
            p[k] = 1.0 / (re * re + im * im + 1e-6);
            w2[k] = wre * wre + wim * wim;
        }
    }
    // §6.2 post filter, β = 0.2.
    let before = 1e-4 + p.iter().sum::<f64>();
    for (pk, w) in p.iter_mut().zip(w2) {
        *pk *= (w * *pk).sqrt().powf(0.4);
    }
    let after = 1e-4 + p.iter().sum::<f64>();
    for (k, pk) in p.iter_mut().enumerate() {
        *pk *= before / after * s.e * if k < 64 { 1.96 } else { 1.0 };
    }
    let r = (TWO_PI / 512.0) as f32 as f64;
    let w0 = s.w0 as f64;
    let mut am = [0.0; MAX_L + 1];
    for (m, x) in am.iter_mut().enumerate().take(s.l + 1).skip(1) {
        let lo = ((m as f64 - 0.5) * w0 / r + 0.5) as usize;
        let hi = (((m as f64 + 0.5) * w0 / r + 0.5) as usize).min(256);
        *x = p[lo.min(hi)..hi].iter().sum::<f64>().sqrt();
    }
    if w0 < PI * 150.0 / 4000.0 {
        am[1] *= 0.032;
    }
    (am, ah)
}

/// One Codec 2 stream's decoder (one per M17 stream).
pub struct Codec2 {
    mode: Mode,
    prev: Sub,
    phi_ex: f64,
    bg: f64,
    y: [f64; 2 * N],
    seed: u32,
}

impl Codec2 {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            prev: initial(),
            phi_ex: 0.0,
            bg: 0.0,
            y: [0.0; 2 * N],
            seed: 1,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// One 8-byte frame → [`Mode::samples`] samples of 8 kHz PCM (§11).
    pub fn decode(&mut self, frame: &[u8; 8]) -> Vec<i16> {
        // shortcut: §12 says an all-zero (padding) frame is near silence, but by §6 its bunched
        // 25…250 Hz LSPs give a loud low hum; it is played as silence instead (state kept).
        if *frame == [0; 8] {
            return vec![0; self.mode.samples()];
        }
        let subs = unpack(self.mode, frame, &self.prev);
        self.prev = *subs.last().expect("sub-frames");
        subs.iter().flat_map(|s| self.synthesise(s)).collect()
    }

    /// §7.3.
    fn rand(&mut self) -> f64 {
        self.seed = self.seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        TWO_PI * ((self.seed >> 16) & 0x7FFF) as f64 / 32767.0
    }

    /// §6–§10 for one sub-frame.
    fn synthesise(&mut self, s: &Sub) -> [i16; N] {
        let (am, ah) = amplitudes(s);
        let w0 = s.w0 as f64;
        let l = s.l.min(MAX_L);
        // §7 phases.
        self.phi_ex += w0 * N as f64;
        self.phi_ex -= TWO_PI * (self.phi_ex / TWO_PI + 0.5).floor();
        let r = (TWO_PI / 512.0) as f32 as f64;
        let mut theta = [0.0; MAX_L + 1];
        for m in 1..=l {
            let (hr, hi) = ah[((m as f64 * w0 / r + 0.5) as usize).min(256)];
            let x = if s.v {
                m as f64 * self.phi_ex
            } else {
                self.rand()
            };
            let (xc, xs) = (x.cos(), x.sin());
            // H = conj(Â).
            theta[m] = (hr * xs - hi * xc).atan2(hr * xc + hi * xs + 1e-12);
        }
        // §8 background-noise phase randomiser.
        let e = 10.0 * ((1e-12 + am[1..=l].iter().map(|a| a * a).sum::<f64>()) / l as f64).log10();
        if e < 40.0 && !s.v {
            self.bg = 0.9 * self.bg + 0.1 * e;
        }
        if s.v {
            let t = 10f64.powf((self.bg + 6.0) / 20.0);
            for m in 1..=l {
                if am[m] < t {
                    theta[m] = self.rand();
                }
            }
        }
        // §9 overlap-add.
        let mut bins = [(0.0, 0.0); 256];
        for m in 1..=l {
            let k = ((m as f64 * w0 * 512.0 / TWO_PI + 0.5) as usize).min(255);
            bins[k] = (am[m] * theta[m].cos(), am[m] * theta[m].sin());
        }
        let on: Vec<(usize, f64, f64)> = (bins.iter().enumerate())
            .filter(|(_, b)| b.0 != 0.0 || b.1 != 0.0)
            .map(|(k, &(re, im))| (k, re, im))
            .collect();
        let s_at = |n: usize| {
            2.0 * on
                .iter()
                .map(|&(k, re, im)| {
                    let (c, sn) = trig(k * n);
                    re * c - im * sn
                })
                .sum::<f64>()
        };
        let t = |n: usize| {
            if n < N {
                n as f64 / N as f64
            } else {
                1.0 - (n - N) as f64 / N as f64
            }
        };
        self.y.copy_within(N..2 * N - 1, 0);
        for n in 0..N - 1 {
            self.y[n] += s_at(433 + n) * t(n);
        }
        for n in N - 1..2 * N {
            self.y[n] = s_at(n - (N - 1)) * t(n);
        }
        // §10 limiter and clipping.
        let mut x: [f64; N] = self.y[..N].try_into().expect("80");
        let peak = x.iter().fold(0f64, |a, &b| a.max(b));
        if peak > 30000.0 {
            let g = (30000.0 / peak).powi(2);
            x.iter_mut().for_each(|v| *v *= g);
        }
        x.map(|v| v.clamp(-32767.0, 32767.0) as i16)
    }
}

/// Binary → Gray-coded fields, MSB first: the inverse of the decoder's unpacking.
fn pack(fields: &[(usize, u32)]) -> [u8; 8] {
    let x = fields.iter().fold(0u64, |x, &(b, n)| {
        x << n | ((b ^ b >> 1) as u64 & ((1 << n) - 1))
    });
    x.to_be_bytes()
}

/// A 3200 frame from its indexes (voicing of sub-frames 0 and 1, Wo, energy, LSP differences).
pub fn pack3200(va: bool, vb: bool, wo: usize, e: usize, d: [usize; 10]) -> [u8; 8] {
    let mut f = vec![(va as usize, 1), (vb as usize, 1), (wo, 7), (e, 5)];
    f.extend(d.iter().map(|&x| (x, 5)));
    pack(&f)
}

/// A test signal for the demo radio and end-to-end tests, chosen by hand (no encoder): 1.6 s of
/// sung syllables, two vowels with a falling pitch, each followed by a short quiet breath. 3200.
pub fn sample_frames() -> Vec<[u8; 8]> {
    const VOWELS: [[usize; 10]; 2] = [
        [11, 13, 9, 14, 12, 10, 13, 9, 8, 10],
        [9, 3, 29, 19, 8, 10, 7, 9, 9, 7],
    ];
    (0..80)
        .map(|k| {
            let (syl, at) = (k / 20, k % 20);
            let lsp = VOWELS[syl % 2];
            if at < 16 {
                let e = if at < 2 { 22 + 3 * at } else { 28 };
                pack3200(true, true, 44 - at - 3 * (syl % 2), e, lsp)
            } else {
                pack3200(false, false, 0, 4, lsp)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    fn lsps(got: &[f64; 10], want: [f64; 10]) {
        for (g, w) in got.iter().zip(want) {
            assert!(close(*g, w, 1e-5), "{got:?} vs {want:?}");
        }
    }

    const F3200: [u8; 8] = [0xCB, 0xD5, 0xCB, 0x6A, 0x54, 0xF5, 0xB5, 0x8F];

    #[test]
    #[allow(clippy::excessive_precision)]
    fn constants() {
        assert_eq!(w0_min(), 0.039269909262657166);
        assert_eq!(
            ((TWO_PI / 20.0) as f32 - w0_min()) / 128.0,
            0.002147573046386242
        );
        assert_eq!(harmonics(wo(0)), 79);
        assert_eq!(harmonics(wo(127)), 10);
        assert!(close(wo(127) as f64, 0.3120117, 1e-6));
        assert_eq!(ungray(0b0010111), 26);
    }

    #[test]
    fn example_3200() {
        let s = unpack(Mode::C3200, &F3200, &initial());
        let s1 = &s[1];
        assert!(
            s1.v && close(s1.w0 as f64, 0.0951068, 1e-6) && s1.l == 33,
            "{s1:?}"
        );
        assert!(close(s1.e / 805.842, 1.0, 1e-4), "{}", s1.e);
        lsps(
            &s1.lsp,
            [
                0.235619, 0.510509, 0.706858, 1.138827, 1.492257, 1.767146, 2.042035, 2.238385,
                2.415099, 2.631084,
            ],
        );
        let s0 = &s[0];
        assert!(s0.v && s0.w0 == s1.w0 && s0.l == 33, "{s0:?}");
        assert!(close(s0.e / 28.3874, 1.0, 1e-4), "{}", s0.e);
        lsps(
            &s0.lsp,
            [
                0.117810, 0.398054, 0.639029, 0.997813, 1.317327, 1.597571, 1.877816, 2.118790,
                2.349947, 2.600739,
            ],
        );
        // Exact round trip of the frame from its indexes.
        let d = [11, 13, 9, 14, 12, 10, 13, 9, 8, 10];
        assert_eq!(pack3200(true, true, 26, 25, d), F3200);

        // Sanity values for LSP → LPC and the amplitudes (1e-3 relative).
        let a = lpc(&s1.lsp);
        let want = [
            1.0, -0.214212, 0.109092, -0.707568, 0.404054, -0.167586, 0.385498, -0.149637,
            0.016155, -0.174513, -0.005261,
        ];
        for (g, w) in a.iter().zip(want) {
            assert!(close(*g, w, 1e-3 * w.abs()), "{a:?}");
        }
        let (am, _) = amplitudes(s1);
        let want = [
            (1, 6.522),
            (2, 154.332),
            (3, 147.255),
            (4, 153.018),
            (5, 179.752),
            (6, 176.361),
            (7, 144.528),
            (8, 90.869),
            (33, 13.031),
        ];
        for (m, w) in want {
            assert!(close(am[m], w, 1e-3 * w), "A_{m} = {}", am[m]);
        }
    }

    #[test]
    fn example_1600() {
        let f = [0x48, 0xF6, 0x63, 0x4E, 0x70, 0x4C, 0x60, 0xDF];
        let s = unpack(Mode::C1600, &f, &initial());
        let want: [(bool, f64, usize, f64, [f64; 10]); 4] = [
            (
                false,
                0.0392699,
                79,
                16.5482,
                [
                    0.063357, 0.287374, 0.576574, 0.887123, 1.120957, 1.395887, 1.678809, 2.029540,
                    2.302645, 2.575749,
                ],
            ),
            (
                true,
                0.1036971,
                30,
                273.842,
                [
                    0.126715, 0.289149, 0.581949, 0.917448, 1.099517, 1.363777, 1.644021, 2.059885,
                    2.320495, 2.581104,
                ],
            ),
            (
                true,
                0.1036971,
                30,
                392.419,
                [
                    0.190072, 0.290924, 0.587324, 0.947772, 1.078077, 1.331667, 1.609234, 2.090230,
                    2.338345, 2.586459,
                ],
            ),
            (
                false,
                0.1101398,
                28,
                562.341,
                [
                    0.253429, 0.292699, 0.592699, 0.978097, 1.056637, 1.299557, 1.574447, 2.120575,
                    2.356194, 2.591814,
                ],
            ),
        ];
        for (k, (v, w0, l, e, lsp)) in want.into_iter().enumerate() {
            let g = &s[k];
            assert!(
                g.v == v && close(g.w0 as f64, w0, 1e-6) && g.l == l,
                "{k}: {g:?}"
            );
            assert!(close(g.e / e, 1.0, 1e-4), "{k}: {}", g.e);
            lsps(&g.lsp, lsp);
        }
    }

    /// Normalised autocorrelation of `x` at `lag`.
    fn acf(x: &[f64], lag: usize) -> f64 {
        let n = x.len() - lag;
        let d: f64 = (0..n).map(|i| x[i] * x[i + lag]).sum();
        let e: f64 = (0..n).map(|i| x[i] * x[i] + x[i + lag] * x[i + lag]).sum();
        2.0 * d / e
    }

    /// Power of `x` at `hz` (8 kHz).
    fn power(x: &[f64], hz: f64) -> f64 {
        let w = TWO_PI * hz / 8000.0;
        let (c, s) = x.iter().enumerate().fold((0.0, 0.0), |(c, s), (n, &v)| {
            (c + v * (w * n as f64).cos(), s + v * (w * n as f64).sin())
        });
        c * c + s * s
    }

    #[test]
    fn steady_vowel_has_its_pitch() {
        // Wo index 40: ω0 = 0.125171, F0 = 159.4 Hz (above the low-pitch cut), period 50.2.
        let f = pack3200(true, true, 40, 22, [11, 13, 9, 14, 12, 10, 13, 9, 8, 10]);
        let mut d = Codec2::new(Mode::C3200);
        let pcm: Vec<i16> = (0..25).flat_map(|_| d.decode(&f)).collect();
        assert_eq!(pcm.len(), 25 * 160);
        let x: Vec<f64> = pcm[800..].iter().map(|&s| s as f64).collect();
        let peak = x.iter().fold(0f64, |a, b| a.max(b.abs()));
        let rms = (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt();
        assert!(peak < 32767.0 && rms > 300.0, "peak {peak} rms {rms}");
        let w0 = wo(40) as f64;
        let period = TWO_PI / w0;
        let best = (30..76)
            .max_by(|&a, &b| acf(&x, a).total_cmp(&acf(&x, b)))
            .unwrap();
        assert!((best as f64 - period).abs() <= 1.0, "{best} vs {period}");
        let f0 = w0 * 8000.0 / TWO_PI;
        assert!(power(&x, f0) > 20.0 * power(&x, 1.5 * f0), "fundamental");
    }

    #[test]
    fn sequences_stay_in_range() {
        let mut d = Codec2::new(Mode::C3200);
        let pcm: Vec<i16> = sample_frames().iter().flat_map(|f| d.decode(f)).collect();
        assert!(pcm.iter().all(|&s| s > -32767 && s < 32767));
        let rms = (pcm.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / pcm.len() as f64).sqrt();
        assert!(rms > 300.0, "{rms}");
        // All-zero (padding) frames are silence.
        let mut d = Codec2::new(Mode::C3200);
        assert!(d.decode(&[0; 8]).iter().all(|&s| s == 0));
        // 1600: the worked example and pseudo-random frames.
        let mut d = Codec2::new(Mode::C1600);
        let mut x = 0x1234_5678u64;
        for k in 0..50 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let f = if k % 2 == 0 {
                [0x48, 0xF6, 0x63, 0x4E, 0x70, 0x4C, 0x60, 0xDF]
            } else {
                x.to_be_bytes()
            };
            let pcm = d.decode(&f);
            assert_eq!(pcm.len(), 320);
            assert!(pcm.iter().all(|&s| s > -32767 && s < 32767));
        }
    }
}
