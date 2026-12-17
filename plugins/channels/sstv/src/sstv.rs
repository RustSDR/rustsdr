//! Slow-scan TV: a VIS code names the mode, then lines of colour scans follow, each frequency
//! between 1500 Hz (black) and 2300 Hz (white), with 1200 Hz line syncs. Mode timings are the
//! published SSTV mode specifications. Each line is cut at its sync; a line fitted through the
//! sync times corrects slant (sound-card clock error), and the sync frequency tracks mistuning.

use crate::{BLACK, Freqs, Out, SYNC, WHITE};
use Part::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    /// 1200 Hz line sync.
    Sync,
    /// A fixed tone: porch or separator.
    Tone(f32),
    R,
    G,
    B,
    /// Luminance; `Y2` is the second image line's (PD modes send two per line).
    Y,
    Y2,
    /// R−Y and B−Y.
    Cr,
    Cb,
    /// Robot 36: R−Y on even lines, B−Y on odd ones, each after a `ChromaSep` of 1500 / 2300 Hz.
    Chroma,
    ChromaSep,
}

pub struct Mode {
    pub name: &'static str,
    pub vis: u8,
    pub width: usize,
    pub height: usize,
    /// Extra sync before the first line (Scottie), ms.
    pub pre_ms: f64,
    /// One transmitted line: (part, ms).
    pub line: &'static [(Part, f64)],
}

impl Mode {
    pub fn line_ms(&self) -> f64 {
        self.line.iter().map(|p| p.1).sum()
    }

    /// Image rows per transmitted line (PD sends two).
    pub fn rows_per_line(&self) -> usize {
        if self.line.iter().any(|p| p.0 == Y2) {
            2
        } else {
            1
        }
    }

    /// Transmitted lines per picture.
    pub fn lines(&self) -> usize {
        self.height / self.rows_per_line()
    }

    /// Offset of the sync within a line and its length, ms.
    fn sync(&self) -> (f64, f64) {
        let mut t = 0.0;
        for &(p, ms) in self.line {
            if p == Sync {
                return (t, ms);
            }
            t += ms;
        }
        (0.0, 0.0)
    }
}

const P: Part = Tone(BLACK);

const fn martin(ms: f64) -> [(Part, f64); 8] {
    [
        (Sync, 4.862),
        (P, 0.572),
        (G, ms),
        (P, 0.572),
        (B, ms),
        (P, 0.572),
        (R, ms),
        (P, 0.572),
    ]
}

const fn scottie(ms: f64) -> [(Part, f64); 7] {
    [
        (P, 1.5),
        (G, ms),
        (P, 1.5),
        (B, ms),
        (Sync, 9.0),
        (P, 1.5),
        (R, ms),
    ]
}

const fn pd(ms: f64) -> [(Part, f64); 6] {
    [
        (Sync, 20.0),
        (P, 2.08),
        (Y, ms),
        (Cr, ms),
        (Cb, ms),
        (Y2, ms),
    ]
}

const fn mode(
    name: &'static str,
    vis: u8,
    width: usize,
    height: usize,
    line: &'static [(Part, f64)],
) -> Mode {
    Mode {
        name,
        vis,
        width,
        height,
        pre_ms: 0.0,
        line,
    }
}

const M1: [(Part, f64); 8] = martin(146.432);
const M2: [(Part, f64); 8] = martin(73.216);
const S1: [(Part, f64); 7] = scottie(138.24);
const S2: [(Part, f64); 7] = scottie(88.064);
const DX: [(Part, f64); 7] = scottie(345.6);
const PD50: [(Part, f64); 6] = pd(91.52);
const PD90: [(Part, f64); 6] = pd(170.24);
const PD120: [(Part, f64); 6] = pd(121.6);
const PD180: [(Part, f64); 6] = pd(183.04);

pub static MODES: [Mode; 12] = [
    mode(
        "Robot 36",
        8,
        320,
        240,
        &[
            (Sync, 9.0),
            (P, 3.0),
            (Y, 88.0),
            (ChromaSep, 4.5),
            (Tone(1900.0), 1.5),
            (Chroma, 44.0),
        ],
    ),
    mode(
        "Robot 72",
        12,
        320,
        240,
        &[
            (Sync, 9.0),
            (P, 3.0),
            (Y, 138.0),
            (P, 4.5),
            (Tone(1900.0), 1.5),
            (Cr, 69.0),
            (Tone(WHITE), 4.5),
            (Tone(1900.0), 1.5),
            (Cb, 69.0),
        ],
    ),
    mode("Martin M1", 44, 320, 256, &M1),
    mode("Martin M2", 40, 320, 256, &M2),
    Mode {
        pre_ms: 9.0,
        ..mode("Scottie S1", 60, 320, 256, &S1)
    },
    Mode {
        pre_ms: 9.0,
        ..mode("Scottie S2", 56, 320, 256, &S2)
    },
    Mode {
        pre_ms: 9.0,
        ..mode("Scottie DX", 76, 320, 256, &DX)
    },
    mode("PD 50", 93, 320, 256, &PD50),
    mode("PD 90", 99, 320, 256, &PD90),
    mode("PD 120", 95, 640, 496, &PD120),
    mode("PD 180", 96, 640, 496, &PD180),
    mode(
        "Wraase SC2-180",
        55,
        320,
        256,
        &[(Sync, 5.5225), (P, 0.5), (R, 235.0), (G, 235.0), (B, 235.0)],
    ),
];

pub fn mode_by_name(name: &str) -> Option<&'static Mode> {
    MODES.iter().find(|m| m.name == name)
}

/// Full-range BT.601, as the Robot and PD modes send it: RGB → (Y, R−Y, B−Y), 0..255.
pub fn ycc([r, g, b]: [u8; 3]) -> [f32; 3] {
    let (r, g, b) = (r as f32, g as f32, b as f32);
    let y = 0.299 * r + 0.587 * g + 0.114 * b;
    [y, 128.0 + (r - y) / 1.402, 128.0 + (b - y) / 1.772]
}

fn rgb(y: f32, cr: f32, cb: f32) -> [u8; 3] {
    let (cr, cb) = (cr - 128.0, cb - 128.0);
    [
        y + 1.402 * cr,
        y - 0.344_136 * cb - 0.714_136 * cr,
        y + 1.772 * cb,
    ]
    .map(|v| v.round().clamp(0.0, 255.0) as u8)
}

/// Brightness 0..255 (unrounded) of a frequency.
fn level(f: f32) -> f32 {
    ((f - BLACK) / (WHITE - BLACK) * 255.0).clamp(0.0, 255.0)
}

/// VIS: start bit, 7 data bits LSB first (1100 Hz = 1, 1300 Hz = 0), even parity, stop bit.
pub const VIS_BITS: usize = 10;
pub const VIS_BIT_MS: f64 = 30.0;

#[derive(Clone, Copy)]
struct Vis {
    /// Where the start bit begins (sample).
    s: f64,
    code: u8,
    leader: f32,
    /// Leader → start bit step (Hz); largest at the true edge.
    edge: f32,
}

struct Image {
    mode: &'static Mode,
    /// Nominal line period, samples.
    per: f64,
    /// Mistuning, Hz.
    offset: f32,
    /// Next transmitted line.
    line: usize,
    /// (line, start sample) of every sync found; `a + b × line` is the fitted line start.
    pts: Vec<(f64, f64)>,
    a: f64,
    b: f64,
    misses: usize,
    rows: usize,
    /// Robot 36: the even line's luminance and R−Y, waiting for the odd line's B−Y.
    pending: Option<(Vec<f32>, Vec<f32>)>,
}

impl Image {
    fn fit(&mut self) {
        let n = self.pts.len() as f64;
        let mk = self.pts.iter().map(|p| p.0).sum::<f64>() / n;
        let mt = self.pts.iter().map(|p| p.1).sum::<f64>() / n;
        let mut b = self.per;
        // A slope from a few neighbouring lines is noise; wait for a longer baseline.
        if self.pts.last().map_or(0.0, |p| p.0) - self.pts[0].0 >= 8.0 {
            let sxx: f64 = self.pts.iter().map(|p| (p.0 - mk).powi(2)).sum();
            let sxy: f64 = self.pts.iter().map(|p| (p.0 - mk) * (p.1 - mt)).sum();
            let slope = sxy / sxx;
            if (slope / self.per - 1.0).abs() < 0.01 {
                b = slope;
            }
        }
        (self.a, self.b) = (mt - b * mk, b);
    }

    fn done(&self) -> Out {
        Out::Done {
            mode: self.mode.name.into(),
            width: self.mode.width,
            height: self.rows,
        }
    }

    fn emit(&mut self, row: usize, px: Vec<u8>, out: &mut Vec<Out>) {
        self.rows = self.rows.max(row + 1);
        out.push(Out::Row {
            kind: "sstv_line",
            row,
            width: self.mode.width,
            px,
        });
    }
}

pub struct Decoder {
    /// Samples per ms.
    ms: f64,
    /// Next VIS start-bit position to test.
    next: usize,
    cand: Option<Vis>,
    img: Option<Image>,
}

impl Decoder {
    pub fn new(rate: f64) -> Self {
        Self {
            ms: rate / 1000.0,
            next: 0,
            cand: None,
            img: None,
        }
    }

    pub fn process(&mut self, fr: &Freqs, out: &mut Vec<Out>) {
        let ms = self.ms;
        let mut s = self.next.max((fr.start() + 260.0 * ms) as usize);
        while s as f64 + VIS_BITS as f64 * VIS_BIT_MS * ms <= fr.end() {
            if let Some(v) = self.vis_at(fr, s as f64)
                && self.cand.is_none_or(|c| v.edge > c.edge)
            {
                self.cand = Some(v);
            }
            match self.cand {
                Some(c) if s as f64 > c.s + 15.0 * ms => {
                    self.cand = None;
                    self.start(c, out);
                    s = (c.s + VIS_BITS as f64 * VIS_BIT_MS * ms) as usize;
                }
                _ => s += 1,
            }
        }
        self.next = s;
        self.lines(fr, out);
    }

    /// A VIS code whose start bit begins at sample `s`, if there is one.
    fn vis_at(&self, fr: &Freqs, s: f64) -> Option<Vis> {
        let ms = self.ms;
        let m = |a: f64, b: f64| fr.mean(s + a * ms, s + b * ms);
        let leader = m(-240.0, -10.0);
        // Up to ±150 Hz of mistuning.
        if (leader - 1900.0).abs() > 150.0
            || (0..7).any(|j| {
                (m(-240.0 + 30.0 * j as f64, -210.0 + 30.0 * j as f64) - leader).abs() > 60.0
            })
        {
            return None;
        }
        let sync = leader - 700.0;
        let bit = |k: usize| {
            m(
                VIS_BIT_MS * k as f64 + 4.0,
                VIS_BIT_MS * (k + 1) as f64 - 4.0,
            ) - sync
        };
        if bit(0).abs() > 60.0 || bit(9).abs() > 60.0 {
            return None;
        }
        let (mut code, mut ones) = (0u8, 0);
        for k in 1..=8 {
            let v = bit(k);
            if !(40.0..180.0).contains(&v.abs()) {
                return None;
            }
            if v < 0.0 {
                ones += 1;
                if k <= 7 {
                    code |= 1 << (k - 1);
                }
            }
        }
        (ones % 2 == 0).then(|| Vis {
            s,
            code,
            leader,
            edge: m(-8.0, 0.0) - m(0.0, 8.0),
        })
    }

    fn start(&mut self, v: Vis, out: &mut Vec<Out>) {
        let Some(mode) = MODES.iter().find(|m| m.vis == v.code) else {
            return;
        };
        if let Some(img) = self.img.take() {
            out.push(img.done());
        }
        out.push(Out::Started {
            mode: mode.name.into(),
            width: mode.width,
            height: mode.height,
        });
        let per = mode.line_ms() * self.ms;
        self.img = Some(Image {
            mode,
            per,
            offset: v.leader - 1900.0,
            line: 0,
            pts: Vec::new(),
            a: v.s + (VIS_BITS as f64 * VIS_BIT_MS + mode.pre_ms) * self.ms,
            b: per,
            misses: 0,
            rows: 0,
            pending: None,
        });
    }

    fn lines(&mut self, fr: &Freqs, out: &mut Vec<Out>) {
        let ms = self.ms;
        while let Some(img) = &mut self.img {
            let m = img.mode;
            let (so, sl) = m.sync();
            let (so, sl) = (so * ms, sl * ms);
            let w = sl.max(4.0 * ms);
            let pred = img.a + img.b * img.line as f64;
            if pred + img.b + w + 1.0 > fr.end() {
                return;
            }
            // Line 0 trusts the VIS timing: its sync may run on from the 1200 Hz stop bit.
            if img.line > 0 {
                // Sync: the window of length `sl` most like 1200 Hz (1500 Hz and up count as 0 or less).
                let l = sl.round().max(1.0) as usize;
                let lo = (pred + so - w).floor().max(fr.start()) as usize;
                let hi = (pred + so + w).ceil() as usize;
                let off = img.offset;
                let g = |i: usize| ((BLACK - (fr.at(i) - off)) / (BLACK - SYNC)).clamp(-1.0, 1.0);
                let mut sum: f32 = (lo..lo + l).map(g).sum();
                let (mut best, mut at) = (sum, lo);
                for t in lo + 1..=hi {
                    sum += g(t + l - 1) - g(t - 1);
                    if sum > best {
                        (best, at) = (sum, t);
                    }
                }
                let found = at as f64 - so;
                if best / l as f32 > 0.5 && (img.pts.len() < 4 || (found - pred).abs() < 2.0 * ms) {
                    let f = fr.mean(at as f64 + 0.2 * sl, at as f64 + 0.8 * sl);
                    img.offset += 0.1 * (f - SYNC - img.offset);
                    img.pts.push((img.line as f64, found));
                    img.fit();
                    img.misses = 0;
                } else {
                    img.misses += 1;
                }
            }
            let mut t = img.a + img.b * img.line as f64;
            let scale = img.b / img.per;
            let wd = m.width;
            let mut scans: Vec<(Part, Vec<f32>)> = Vec::new();
            for &(p, d) in m.line {
                let d = d * ms * scale;
                if matches!(p, R | G | B | Y | Y2 | Cr | Cb | Chroma) {
                    let px = (0..wd)
                        .map(|i| {
                            level(
                                fr.mean(
                                    t + d * i as f64 / wd as f64,
                                    t + d * (i + 1) as f64 / wd as f64,
                                ) - img.offset,
                            )
                        })
                        .collect();
                    scans.push((p, px));
                }
                t += d;
            }
            let get = |p: Part| scans.iter().find(|s| s.0 == p).map(|s| s.1.clone());
            let k = img.line;
            let ycc_row = |y: &[f32], cr: &[f32], cb: &[f32]| {
                (0..wd)
                    .flat_map(|x| rgb(y[x], cr[x], cb[x]))
                    .collect::<Vec<u8>>()
            };
            if let (Some(r), Some(g), Some(b)) = (get(R), get(G), get(B)) {
                let px = (0..wd)
                    .flat_map(|x| [r[x], g[x], b[x]].map(|v| v.round() as u8))
                    .collect();
                img.emit(k, px, out);
            } else if let (Some(y), Some(c)) = (get(Y), get(Chroma)) {
                if k % 2 == 0 {
                    img.pending = Some((y, c));
                } else if let Some((y0, cr)) = img.pending.take() {
                    img.emit(k - 1, ycc_row(&y0, &cr, &c), out);
                    img.emit(k, ycc_row(&y, &cr, &c), out);
                } else {
                    img.emit(k, ycc_row(&y, &vec![128.0; wd], &c), out);
                }
            } else if let (Some(y), Some(cr), Some(cb)) = (get(Y), get(Cr), get(Cb)) {
                let rpl = m.rows_per_line();
                img.emit(k * rpl, ycc_row(&y, &cr, &cb), out);
                if let Some(y2) = get(Y2) {
                    img.emit(k * rpl + 1, ycc_row(&y2, &cr, &cb), out);
                }
            }
            img.line += 1;
            if img.line >= m.lines() || img.misses >= 10 {
                out.push(img.done());
                self.img = None;
            }
        }
    }
}
