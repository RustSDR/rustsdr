//! Transmitter side, for tests, the demo radio and later HackRF TX (nothing here transmits): test
//! patterns, an RGB → 625/50 PAL or SECAM or 525/60 NTSC composite encoder and FM / AM-VSB modulators to
//! complex baseband. Timing and levels come from the same BT.470 / BT.1700 tables as the receiver;
//! the patterns are this project's own drawings of the classic card types.

use super::{S525, S625, Standard, Std, US};
use num_complex::Complex32;
use std::f64::consts::{PI, TAU};

/// A picture, row-major RGB in 0..1. Any pixel size; it is stretched over the 4:3 active area.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[f32; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pattern<'a> {
    /// EBU 100/0/75/0 colour bars: white, yellow, cyan, green, magenta, red, blue, black.
    Bars,
    /// Circle test card in the PM5544 tradition (own layout) with this station name in a box.
    Card(&'a str),
    /// Continuous grey ramp (top) over 11 grey steps (bottom).
    Grey,
    /// White grid on black, square cells on a 4:3 screen.
    Crosshatch,
    /// White and black reference, then 0.5, 1, 2, 3, 4 and 4.8 MHz gratings on a 52 µs line.
    Multiburst,
}

impl Image {
    pub fn pattern(p: Pattern, w: usize, h: usize) -> Self {
        // Half the grid line width, in pixels.
        let lw = (h as f64 / 200.0).max(0.5);
        let px = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f64 + 0.5, (i / w) as f64 + 0.5);
                let (u, v) = (x / w as f64, y / h as f64);
                let grid = || on_grid(x, w, 16.0, lw) || on_grid(y, h, 12.0, lw);
                let c = match p {
                    Pattern::Bars => bars(u),
                    Pattern::Card(name) => card(u, v, name, grid()),
                    Pattern::Grey => {
                        [if v < 0.5 {
                            u
                        } else {
                            ((u * 11.0).floor() / 10.0).min(1.0)
                        }; 3]
                    }
                    Pattern::Crosshatch => [grid() as u8 as f64; 3],
                    Pattern::Multiburst => [multiburst(u); 3],
                };
                c.map(|c| c as f32)
            })
            .collect();
        Self { w, h, px }
    }

    /// Nearest pixel at (u, v) in 0..1; black for an empty image.
    fn at(&self, u: f64, v: f64) -> [f64; 3] {
        let x = ((u * self.w as f64) as usize).min(self.w.saturating_sub(1));
        let y = ((v * self.h as f64) as usize).min(self.h.saturating_sub(1));
        self.px
            .get(y * self.w + x)
            .map_or([0.0; 3], |p| p.map(|c| c as f64))
    }
}

fn bars(u: f64) -> [f64; 3] {
    let i = ((u * 8.0) as usize).min(7);
    if i == 0 {
        return [1.0; 3];
    }
    // R on bars 0, 1, 4, 5; G on 0..3; B on the even ones.
    [i & 2 == 0, i & 4 == 0, i & 1 == 0].map(|on| if on { 0.75 } else { 0.0 })
}

/// Within `lw` pixels of one of the `n` equal divisions of `size` (edges included).
fn on_grid(p: f64, size: usize, n: f64, lw: f64) -> bool {
    let c = size as f64 / n;
    let d = p.rem_euclid(c);
    d <= lw || c - d <= lw
}

fn multiburst(u: f64) -> f64 {
    const MHZ: [f64; 6] = [0.5, 1.0, 2.0, 3.0, 4.0, 4.8];
    if u < 0.07 {
        return 1.0;
    } else if u < 0.14 {
        return 0.0;
    }
    let k = (((u - 0.14) / 0.143) as usize).min(5);
    let x = u - 0.14 - k as f64 * 0.143;
    if x < 0.01 {
        0.5
    } else {
        // Cycles over the whole line = MHz × 52 µs.
        0.5 + 0.4 * (TAU * MHZ[k] * 52.0 * x).sin()
    }
}

/// The circle card. Distances are in picture heights from the centre of a 4:3 screen.
fn card(u: f64, v: f64, name: &str, grid: bool) -> [f64; 3] {
    const R: f64 = 0.42;
    let (dx, dy) = ((u - 0.5) * 4.0 / 3.0, v - 0.5);
    let r = dx.hypot(dy);
    if r > R {
        return [if grid { 1.0 } else { 0.45 }; 3];
    }
    if r > R - 0.008 {
        return [1.0; 3];
    }
    let cx = (dx + R) / (2.0 * R);
    match dy {
        d if d < -0.29 => bars(cx),
        d if d < -0.21 => [((cx * 6.0).floor() / 5.0).min(1.0); 3],
        d if d < -0.03 => name_box(dx, dy, name),
        d if d < 0.03 => [(dx.abs() < 0.004 || dy.abs() < 0.004) as u8 as f64; 3],
        d if d < 0.15 => [multiburst(cx); 3],
        d if d < 0.27 => [cx; 3],
        _ => [(dx < 0.0) as u8 as f64; 3],
    }
}

/// Black box with `name` in white 5×7 letters, as large as fits.
fn name_box(dx: f64, dy: f64, name: &str) -> [f64; 3] {
    let (x0, x1, y0, y1) = (-0.34, 0.34, -0.20, -0.04);
    if !(x0..x1).contains(&dx) || !(y0..y1).contains(&dy) {
        return [0.45; 3];
    }
    // 6 font columns per letter (one is spacing) and one cell of margin around; 9 rows.
    let n = name.chars().count().max(1) as f64;
    let s = ((x1 - x0) / (6.0 * n + 1.0)).min((y1 - y0) / 9.0);
    let fx = (dx - (x0 + x1) / 2.0) / s + (6.0 * n - 1.0) / 2.0;
    let fy = (dy - (y0 + y1) / 2.0) / s + 3.5;
    let lit = fx >= 0.0
        && (0.0..7.0).contains(&fy)
        && (fx % 6.0) < 5.0
        && name
            .chars()
            .nth((fx / 6.0) as usize)
            .is_some_and(|c| glyph(c)[fy as usize] >> (4 - (fx % 6.0) as u32) & 1 == 1);
    [lit as u8 as f64; 3]
}

/// 5×7 dot-matrix letters, one byte per row, bit 4 = leftmost column.
const FONT: [[u8; 7]; 36] = [
    [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11], // A
    [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
    [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
    [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
    [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
    [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
    [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
    [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
    [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
    [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
    [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
    [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
    [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
    [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
    [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
    [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
    [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
    [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
    [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F], // Z
    [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E], // 0
    [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
    [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
    [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
    [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
    [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
    [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C], // 9
];

fn glyph(c: char) -> [u8; 7] {
    match c.to_ascii_uppercase() {
        c @ 'A'..='Z' => FONT[c as usize - 'A' as usize],
        c @ '0'..='9' => FONT[26 + c as usize - '0' as usize],
        '-' => [0, 0, 0, 0x1F, 0, 0, 0],
        '.' => [0, 0, 0, 0, 0, 0x0C, 0x0C],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        _ => [0; 7],
    }
}

/// `seconds` of composite video of `img` at `fs`, through a 4× box filter so edges fall between
/// samples like a band-limited source. t = 0 is the start of line 1. Levels: 0 = sync tip,
/// 1 = peak white (blanking 0.30 for 625, 0.29 for 525). `colour` adds PAL (625) or NTSC (525)
/// chroma and burst; without it the signal is monochrome. `Standard::Auto` means 625.
/// SECAM is [`secam`].
/// shortcut: no luma / chroma band-limiting filters; add them before real TX.
pub fn composite(img: &Image, standard: Standard, colour: bool, fs: f64, seconds: f64) -> Vec<f32> {
    let std = if standard == Standard::S525 {
        S525
    } else {
        S625
    };
    (0..(seconds * fs) as usize)
        .map(|n| {
            let ire = (0..4)
                .map(|j| level(img, &std, colour, (n as f64 + j as f64 / 4.0) / fs))
                .sum::<f64>()
                / 4.0;
            ((ire + std.sync_ire) / (100.0 + std.sync_ire)) as f32
        })
        .collect()
}

/// Composite level in IRE at time `t` (seconds).
fn level(img: &Image, std: &Std, colour: bool, t: f64) -> f64 {
    let l = std.line_us * US;
    let frame = std.lines * l;
    let half = frame / 2.0;
    let ft = t.rem_euclid(frame);
    // Equalising, broad and equalising pulse groups (half-lines each) and their widths in µs.
    let (pre, broad, post, eq_us, broad_us) = if std.pal {
        (5.0, 5.0, 5.0, 2.35, 27.3)
    } else {
        (6.0, 6.0, 6.0, 2.3, 27.1)
    };
    // Field 1's first broad pulse; field 2's half a line later.
    let tv1 = tv1(std);
    let sync = -std.sync_ire;
    for tv in [tv1 - frame, tv1 - half, tv1, tv1 + half, tv1 + frame] {
        let h = (ft - tv) / (l / 2.0);
        let slot = h.floor();
        if slot >= -pre && slot < broad + post {
            let tau = (h - slot) * l / 2.0 / US;
            let low = if (0.0..broad).contains(&slot) {
                tau < broad_us
            } else {
                tau < eq_us
            };
            return if low { sync } else { 0.0 };
        }
    }
    let ls = (ft / l).floor() * l;
    let tl = (ft - ls) / US;
    if tl < 4.7 {
        return sync;
    }
    let sw = if std.pal && (t / l).floor() as i64 % 2 != 0 {
        -1.0
    } else {
        1.0
    };
    let wt = TAU * std.fsc * t;
    if colour && tl >= std.burst_start_us && tl < std.burst_start_us + std.burst_us {
        // PAL burst at ±135° (swinging with the V switch), NTSC at 180°.
        return if std.pal {
            std.burst_ire / 2f64.sqrt() * (-wt.sin() + sw * wt.cos())
        } else {
            -std.burst_ire * wt.sin()
        };
    }
    if tl >= std.active_start_us
        && tl < std.active_start_us + std.active_us
        && let Some(rgb) = row(std, ls).map(|row| pixel(img, std, row, tl))
    {
        let y = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2];
        let k = 100.0 - std.setup_ire;
        let mut ire = std.setup_ire + k * y;
        if colour {
            let (u, v) = (0.493 * (rgb[2] - y), 0.877 * (rgb[0] - y));
            ire += k * (u * wt.sin() + sw * v * wt.cos());
        }
        return ire;
    }
    0.0
}

/// Field-1 broad-pulse start in frame time: line 1 (625) or line 4 (525).
fn tv1(std: &Std) -> f64 {
    if std.pal { 0.0 } else { 3.0 * std.line_us * US }
}

/// Picture row (both fields interleaved) of the line starting at frame time `ls`, if it has one.
fn row(std: &Std, ls: f64) -> Option<f64> {
    let l = std.line_us * US;
    let (tv1, half) = (tv1(std), std.lines * l / 2.0);
    let tv = [tv1 - half, tv1, tv1 + half]
        .into_iter()
        .filter(|&tv| tv <= ls + 1e-12)
        .fold(f64::MIN, f64::max);
    let row = (2.0 * ((ls - tv) / l - std.first_line)).round();
    (0.0..2.0 * std.rows_per_field as f64).contains(&row).then_some(row)
}

/// The pixel of `img` under picture row `row` at `tl` µs into the line.
fn pixel(img: &Image, std: &Std, row: f64, tl: f64) -> [f64; 3] {
    let rows = 2.0 * std.rows_per_field as f64;
    img.at((tl - std.active_start_us) / std.active_us, (row + 0.5) / rows)
}

/// SECAM rest frequencies (Hz) of the D'R and D'B lines, and their nominal deviations (BT.470 Table 2).
pub const SECAM_F0: [f64; 2] = [4_406_250.0, 4_250_000.0];
const SECAM_DEV: [f64; 2] = [280e3, 230e3];

/// [`composite`] 625/50 with SECAM colour (ITU-R BT.470 Table 2): D'R = −1.902 (R'−Y') and
/// D'B = 1.505 (B'−Y') on alternate lines, each low-frequency pre-emphasised (f1 = 85 kHz), frequency
/// modulating its own subcarrier (4.40625 MHz ± 280 kHz, 4.25 MHz ± 230 kHz, held within 3.9 to
/// 4.75625 MHz). Amplitude follows the "bell" G = M0 (1 + j16F) / (1 + j1.26F), F = f/f0 − f0/f,
/// f0 = 4.286 MHz, 2 M0 = 23 % of white, at the instantaneous frequency f, as the table defines it.
/// Line identification: the subcarrier runs at its rest frequency on the back porch from 5.6 µs. Its
/// initial phase steps 0°, 0°, 180° from line to line and flips every frame.
/// shortcut: no frame identification lines (7–15, 320–328); BT.470 prefers line identification.
pub fn secam(img: &Image, fs: f64, seconds: f64) -> Vec<f32> {
    let std = S625;
    let (l, frame) = (std.line_us * US, std.lines * std.line_us * US);
    let mut video = composite(img, Standard::S625, false, fs, seconds);
    // Bilinear (1 + s/w1) / (1 + s/3w1): y = b0 x + b1 x' − a1 y'.
    let (c, w1) = (2.0 * fs, TAU * 85e3);
    let (b0, b1, a1) = (3.0 * (c + w1) / (c + 3.0 * w1), 3.0 * (w1 - c) / (c + 3.0 * w1), (3.0 * w1 - c) / (c + 3.0 * w1));
    let (mut line, mut ph, mut x1, mut y1) = (-1i64, 0.0f64, 0.0f64, 0.0f64);
    for (n, v) in video.iter_mut().enumerate() {
        let t = n as f64 / fs;
        let k = (t / l).floor() as i64;
        let (ft, tl) = (t.rem_euclid(frame), (t - k as f64 * l) / US);
        let ls = ft - tl * US;
        let r = (k % 2) as usize;
        if k != line {
            line = k;
            let flip = (k % 3 == 2) != ((t / frame).floor() as i64 % 2 == 1);
            (ph, x1, y1) = (if flip { PI } else { 0.0 }, 0.0, 0.0);
        }
        let Some(row) = row(&std, ls).filter(|_| (5.6..std.active_start_us + std.active_us).contains(&tl)) else {
            continue;
        };
        let d = if tl >= std.active_start_us {
            let [cr, cg, cb] = pixel(img, &std, row, tl);
            let y = 0.299 * cr + 0.587 * cg + 0.114 * cb;
            if r == 0 { -1.902 * (cr - y) } else { 1.505 * (cb - y) }
        } else {
            0.0
        };
        let dp = b0 * d + b1 * x1 - a1 * y1;
        (x1, y1) = (d, dp);
        let f = (SECAM_F0[r] + SECAM_DEV[r] * dp).clamp(3.9e6, 4_756_250.0);
        ph = (ph + TAU * f / fs) % TAU;
        let big_f = f / 4.286e6 - 4.286e6 / f;
        let g = Complex32::new(1.0, (16.0 * big_f) as f32) / Complex32::new(1.0, (1.26 * big_f) as f32);
        let sc = 11.5 * (g * Complex32::from_polar(1.0, ph as f32)).re as f64;
        *v += (sc / (100.0 + std.sync_ire)) as f32;
    }
    video
}

/// FM with positive white, as amateur ATV and FPV: sync tip at −`dev_hz`, peak white at +`dev_hz`.
pub fn fm(video: &[f32], fs: f64, dev_hz: f64) -> Vec<Complex32> {
    let mut ph = 0.0f64;
    video
        .iter()
        .map(|&v| {
            ph = (ph + TAU * dev_hz * (2.0 * v as f64 - 1.0) / fs) % TAU;
            Complex32::from_polar(1.0, ph as f32)
        })
        .collect()
}

/// AM with negative modulation (sync tip 100 % carrier, blanking ~74 %, peak white 12.5 %) and the
/// lower sideband cut beyond a 0.75 MHz vestige by a 63-tap windowed-sinc filter.
/// shortcut: 0.75 MHz vestige (systems B, G and M); I and L use 1.25 MHz.
pub fn am_vsb(video: &[f32], fs: f64) -> Vec<Complex32> {
    const VESTIGE_HZ: f64 = 0.75e6;
    let dsb: Vec<Complex32> = video
        .iter()
        .map(|&v| Complex32::new((1.0 - 0.875 * v).max(0.0), 0.0))
        .collect();
    if fs / 2.0 <= VESTIGE_HZ {
        return dsb;
    }
    // Pass −VESTIGE_HZ..fs/2: a low-pass of half-width `b` shifted up by `fc`.
    let (b, fc) = ((fs / 2.0 + VESTIGE_HZ) / 2.0, (fs / 2.0 - VESTIGE_HZ) / 2.0);
    const N: usize = 63;
    let m = (N / 2) as i64;
    let taps: Vec<Complex32> = (0..N)
        .map(|i| {
            let t = (i as i64 - m) as f64;
            let sinc = if t == 0.0 {
                2.0 * b / fs
            } else {
                (TAU * b / fs * t).sin() / (PI * t)
            };
            let a = TAU * i as f64 / (N - 1) as f64;
            let blackman = 0.42 - 0.5 * a.cos() + 0.08 * (2.0 * a).cos();
            Complex32::from_polar((sinc * blackman) as f32, (TAU * fc / fs * t) as f32)
        })
        .collect();
    (0..dsb.len() as i64)
        .map(|k| {
            taps.iter()
                .enumerate()
                .filter_map(|(i, h)| {
                    dsb.get(usize::try_from(k + m - i as i64).ok()?)
                        .map(|x| h * x)
                })
                .sum()
        })
        .collect()
}

/// Xorshift64 with Box–Muller: repeatable Gaussian noise for tests and the demo radio.
pub struct Rng(pub u64);

impl Rng {
    pub fn gauss(&mut self) -> f64 {
        let mut u = || {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        };
        let (a, b) = (u().max(1e-300), u());
        (-2.0 * a.ln()).sqrt() * (TAU * b).cos()
    }
}

/// Adds complex white noise: `cnr_db` is a unit-amplitude carrier's power over the noise in the
/// whole sample band.
pub fn add_noise(iq: &mut [Complex32], cnr_db: f64, rng: &mut Rng) {
    let sigma = (0.5 / 10f64.powf(cnr_db / 10.0)).sqrt();
    for x in iq {
        *x += Complex32::new((sigma * rng.gauss()) as f32, (sigma * rng.gauss()) as f32);
    }
}

/// Carrier dropouts, as when an FPV antenna turns away: the first `len` samples of every `period`
/// are gone (add noise afterwards to fill them).
pub fn dropouts(iq: &mut [Complex32], period: usize, len: usize) {
    for c in iq.chunks_mut(period) {
        let n = len.min(c.len());
        c[..n].fill(Complex32::default());
    }
}

/// Adds an FM sound subcarrier to composite `video` (before the FM modulator): centre `fsc`,
/// amplitude `level` (video spans 0..1), peak deviation `dev_hz`, carrying a `tone_hz` sine.
pub fn sound_subcarrier(
    video: &mut [f32],
    fs: f64,
    fsc: f64,
    level: f32,
    dev_hz: f64,
    tone_hz: f64,
) {
    let mut ph = 0.0f64;
    for (n, v) in video.iter_mut().enumerate() {
        let f = fsc + dev_hz * (TAU * tone_hz * n as f64 / fs).sin();
        ph = (ph + TAU * f / fs) % TAU;
        *v += level * ph.cos() as f32;
    }
}

/// The pre-emphasis matching the receiver's `deemphasis` setting.
pub fn pre_emphasis(video: &mut [f32], fs: f64) {
    super::Shelf::pre(fs).run(video);
}
