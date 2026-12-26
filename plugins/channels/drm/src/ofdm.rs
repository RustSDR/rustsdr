//! DRM OFDM modulator and receiver at the 12 kHz baseband (ETSI ES 201 980 §7, §8). The modulator
//! builds whole transmission super frames (3 × 400 ms) for every robustness mode with the real cell
//! tables and coding. The receiver notches strong steady tones, then finds the mode and symbol
//! timing by guard correlation, the fractional frequency offset from its phase, the integer carrier
//! offset from the frequency reference cells and the frame start from the time reference cells; it
//! estimates the channel from the gain references and decodes FAC → SDC → MSC (cell
//! deinterleaving, multilevel Viterbi).
//!
//! The coding layouts (FAC/SDC rates and interleavers, the MSC protection profiles of Tables 30–32,
//! the UEP split and the cell deinterleaver) are ported from SDRangel `modemdrm/drmfac.cpp`,
//! `drmsdc.cpp` and `drmmsc.cpp` (GPL-3.0-or-later), © Jon Beniston, M7RCE.
//!
//! shortcut: the channel estimate interpolates the gain references linearly, first in time and
//! then in frequency, not with a 2-D Wiener filter; fine for ground wave and moderate sky wave,
//! upgrade for fast, deeply fading HF paths.

use crate::fec::{self, Level, Punct, Qam, Rate};
use crate::frame::{self, Fac, FacService, Mux, Sdc, Station};
use crate::modes::{self, Grid, Mode, FRAMES, RATE};
use num_complex::{Complex32, Complex64};
use rustfft::{Fft, FftPlanner};
use std::collections::VecDeque;
use std::f64::consts::TAU;
use std::sync::Arc;

fn bin(k: i32, fft: usize) -> usize {
    k.rem_euclid(fft as i32) as usize
}

// ---------- Coding layouts ----------

/// FAC: 72 bits at rate 3/5 (the pattern continues over the tail), bit interleaver 21, 4-QAM.
fn fac_level() -> Level {
    Level::eep(Rate::R3_5, frame::FAC_BITS, None, 21)
}

/// SDC levels for SDC mode 0 (16-QAM: rates 1/3 and 2/3) or 1 (4-QAM: rate 1/2) over `cells`.
fn sdc_levels(sdc_mode: u8, cells: usize) -> (Qam, Vec<Level>) {
    let avail = 2 * cells - 12;
    if sdc_mode == 1 {
        (Qam::Q4, vec![Level::eep(Rate::R1_2, avail / 2, Some(0), 21)])
    } else {
        let (u, r) = (avail / 3, avail % 3);
        (Qam::Q16, vec![Level::eep(Rate::R1_3, u, Some(r), 13), Level::eep(Rate::R2_3, 2 * u, Some(r), 21)])
    }
}

/// QAM, (rate, bit-interleaver multiplier) per level, and the number of levels.
type Profile = (Qam, [(Rate, usize); 3], usize);

/// Level rates and bit-interleaver multipliers for an MSC mode and protection level (Tables 30, 32).
/// shortcut: hierarchical 64-QAM (MSC modes 1 and 2) is not decoded; rare on air, add if one shows up.
fn msc_profile(msc_mode: u8, prot: u8) -> Option<Profile> {
    use Rate::*;
    let none = (R1_6, 0);
    Some(match (msc_mode, prot) {
        (3, 0) => (Qam::Q16, [(R1_3, 13), (R2_3, 21), none], 2),
        (3, 1) => (Qam::Q16, [(R1_2, 13), (R3_4, 21), none], 2),
        (0, 0) => (Qam::Q64, [(R1_4, 0), (R1_2, 13), (R3_4, 21)], 3),
        (0, 1) => (Qam::Q64, [(R1_3, 0), (R2_3, 13), (R4_5, 21)], 3),
        (0, 2) => (Qam::Q64, [(R1_2, 0), (R3_4, 13), (R7_8, 21)], 3),
        (0, 3) => (Qam::Q64, [(R2_3, 0), (R4_5, 13), (R8_9, 21)], 3),
        _ => return None,
    })
}

/// MSC levels for a multiplex frame of `n` cells: part A (the streams' higher-protected bytes) in
/// the first N1 cells, part B in the rest (§7.2.1).
fn msc_levels(msc_mode: u8, mux: &Mux, n: usize) -> Option<(Qam, Vec<Level>)> {
    let (q, lo, nl) = msc_profile(msc_mode, mux.prot_b)?;
    let part_a: usize = mux.streams.iter().map(|s| s.0 as usize).sum();
    let (hi, n1) = if part_a > 0 {
        let (_, hi, _) = msc_profile(msc_mode, mux.prot_a)?;
        let lcm = hi[..nl].iter().fold(1, |a, r| lcm(a, r.0.frac().1));
        let per: usize = hi[..nl].iter().map(|r| 2 * r.0.frac().0 * (lcm / r.0.frac().1)).sum();
        let n1 = (8 * part_a).div_ceil(per) * lcm;
        if n1 + 20 > n {
            return None;
        }
        (hi, n1)
    } else {
        (lo, 0)
    };
    let avail = 2 * (n - n1) - 12;
    let levels = (0..nl)
        .map(|l| {
            let ((hr, t0), (lr, _)) = (hi[l], lo[l]);
            let ((hn, hd), (ln, ld)) = (hr.frac(), lr.frac());
            let punct = Punct { hi: hr, n_hi: 2 * n1 * hn / hd, lo: lr, n_lo: ln * (avail / ld), tail: Some(avail % ld) };
            Level { punct, t0, split: 2 * n1 }
        })
        .collect();
    Some((q, levels))
}

fn lcm(a: usize, b: usize) -> usize {
    let (mut x, mut y) = (a, b);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    a / x * b
}

/// Splits a block of information bits over the levels: every level's part A bits, then part B.
fn split_levels(levels: &[Level], bits: &[u8]) -> Vec<Vec<u8>> {
    let mut it = bits.iter().copied();
    let mut out: Vec<Vec<u8>> = levels.iter().map(|l| it.by_ref().take(l.punct.n_hi).collect()).collect();
    for (o, l) in out.iter_mut().zip(levels) {
        o.extend(it.by_ref().take(l.punct.n_lo));
    }
    out
}

/// Inverse of [`split_levels`].
fn join_levels(levels: &[Level], info: &[Vec<u8>]) -> Vec<u8> {
    let mut out: Vec<u8> = levels.iter().zip(info).flat_map(|(l, i)| i[..l.punct.n_hi].to_vec()).collect();
    out.extend(levels.iter().zip(info).flat_map(|(l, i)| i[l.punct.n_hi..].to_vec()));
    out
}

/// Cell deinterleaver (§7.6): within a multiplex frame by the multiplier-5 permutation, and for long
/// interleaving cell i of a frame from the frame i mod 5 before.
#[derive(Default)]
struct CellDeint {
    frames: VecDeque<Vec<(Complex32, f32)>>,
}

impl CellDeint {
    fn push(&mut self, cells: Vec<(Complex32, f32)>, long: bool) -> Option<Vec<(Complex32, f32)>> {
        let depth = if long { 5 } else { 1 };
        if self.frames.front().is_some_and(|f| f.len() != cells.len()) {
            self.frames.clear();
        }
        self.frames.push_back(cells);
        while self.frames.len() > depth {
            self.frames.pop_front();
        }
        if self.frames.len() < depth {
            return None;
        }
        let n = self.frames[0].len();
        let mut out = vec![(Complex32::default(), 0.0); n];
        for (i, &p) in fec::permutation(n, 5).iter().enumerate() {
            out[p] = self.frames[i % depth][i];
        }
        Some(out)
    }
}

// ---------- Modulator ----------

/// Synthetic transmitter settings: 10 kHz, 64-QAM MSC at protection level 1, 16-QAM SDC, short
/// interleaving.
const TX_SO: u8 = 3;
const TX_MSC_MODE: u8 = 0;
const TX_PROT: u8 = 1;
const TX_SDC_MODE: u8 = 0;

/// Builds `super_frames` transmission super frames of mode `mode` at 12 kHz: the FAC describes the
/// channel and the services, the SDC the station, and the MSC carries one stream per service
/// (`msc_streams`, the same logical frame every 400 ms). A service with `text` set gets the next
/// 4-byte piece of `text` (see [`frame::text_pieces`]) appended to each of its frames.
pub fn modulate(mode: Mode, station: &Station, msc_streams: &[Vec<u8>], text: &[[u8; 4]], super_frames: usize) -> Vec<Complex32> {
    let grid = Grid::new(mode, TX_SO).expect("SO 3 exists in every mode");
    let (fft, guard, ns) = (mode.fft(), mode.guard(), mode.symbols_per_frame());
    let mut st = station.clone();
    let with_text = |piece: &[u8; 4]| -> Vec<Vec<u8>> {
        let text = |i: usize| station.services.get(i).is_some_and(|s| s.text);
        msc_streams.iter().enumerate().map(|(i, s)| if text(i) { [&s[..], piece].concat() } else { s.clone() }).collect()
    };
    let frames: Vec<Vec<Vec<u8>>> = if text.is_empty() { vec![with_text(&[0; 4])] } else { text.iter().map(with_text).collect() };
    st.mux = Mux { prot_a: 0, prot_b: TX_PROT, streams: frames[0].iter().map(|s| (0, s.len() as u16)).collect() };
    for (i, s) in st.services.iter_mut().enumerate() {
        s.stream = i.min(3) as u8;
    }

    // SDC.
    let (sq, slv) = sdc_levels(TX_SDC_MODE, grid.sdc.len());
    let info: usize = slv.iter().map(|l| l.punct.info_len()).sum();
    let data = modes::sdc_data_bytes(mode, TX_SO, TX_SDC_MODE).expect("SDC length");
    let mut bits = frame::sdc_bits(&st, data, info);
    fec::disperse(&mut bits);
    let sdc_cells = fec::mlc_encode(sq, &slv, &split_levels(&slv, &bits));

    // MSC: one multiplex frame, cell-interleaved, three per super frame, then the dummy cells.
    let (nsfa, nmux) = modes::msc_capacity(mode, TX_SO).expect("MSC capacity");
    let (mq, mlv) = msc_levels(TX_MSC_MODE, &st.mux, nmux).expect("MSC levels");
    let info: usize = mlv.iter().map(|l| l.punct.info_len()).sum();
    let tx: Vec<Vec<Complex32>> = frames
        .iter()
        .map(|streams| {
            let mut bits = fec::unpack(&streams.concat());
            assert!(bits.len() <= info, "MSC streams too long: {} > {info} bits", bits.len());
            bits.resize(info, 0);
            fec::disperse(&mut bits);
            fec::interleave(&fec::mlc_encode(mq, &mlv, &split_levels(&mlv, &bits)), 5)
        })
        .collect();

    let count = st.services.len().clamp(1, 4);
    let services_code = if count == 4 { 0 } else { (count as u8) << 2 };
    let ifft = FftPlanner::new().plan_fft_inverse(fft);
    let mut out = Vec::new();
    let mut frame_no = 0usize;
    for _ in 0..super_frames {
        let mut msc_cells: Vec<Complex32> = (0..FRAMES).flat_map(|f| tx[(frame_no + f) % tx.len()].iter().copied()).collect();
        msc_cells.resize(nsfa, Complex32::new(std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2));
        let mut msc_it = msc_cells.iter();
        for f in 0..FRAMES {
            let svc = st.services.get(frame_no % count);
            let fac = Fac {
                identity: f as u8,
                so: TX_SO,
                short_interleave: true,
                msc_mode: TX_MSC_MODE,
                sdc_mode: TX_SDC_MODE,
                services_code,
                service: FacService {
                    id: svc.map_or(0, |s| s.id),
                    short_id: (frame_no % count) as u8,
                    data: svc.is_some_and(|s| !s.audio),
                    language: 0,
                },
            };
            frame_no += 1;
            let mut bits = fac.to_bits();
            fec::disperse(&mut bits);
            let fac_cells = fec::mlc_encode(Qam::Q4, &[fac_level()], &[bits]);
            let mut spec = vec![vec![Complex32::default(); fft]; ns];
            for (s, row) in spec.iter_mut().enumerate() {
                for k in grid.kmin..=grid.kmax {
                    if let Some(v) = grid.reference(s, k) {
                        row[bin(k, fft)] = v;
                    }
                }
            }
            for (&(s, k), &v) in grid.fac.iter().zip(&fac_cells) {
                spec[s][bin(k, fft)] = v;
            }
            if f == 0 {
                for (&(s, k), &v) in grid.sdc.iter().zip(&sdc_cells) {
                    spec[s][bin(k, fft)] = v;
                }
            }
            for &(s, k) in &grid.msc[f] {
                spec[s][bin(k, fft)] = *msc_it.next().expect("MSC cells");
            }
            for mut sym in spec {
                ifft.process(&mut sym);
                out.extend_from_slice(&sym[fft - guard..]); // cyclic-prefix guard
                out.extend_from_slice(&sym);
            }
        }
    }
    out
}

// ---------- Receiver ----------

/// What the receiver recovered from a completed super frame.
pub struct Decoded {
    pub station: Station,
    /// Per multiplex frame (400 ms each), per service of `station`: its logical frame, part A
    /// bytes then part B bytes.
    pub frames: Vec<Vec<Vec<u8>>>,
    pub constellation: Vec<[f32; 2]>,
    pub mer_db: f32,
}

/// Blocks decoded since the start: FAC and SDC with a good CRC, MSC multiplex frames.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub fac: u32,
    pub sdc: u32,
    pub mux: u32,
}

/// One received symbol: its index in the frame and its FFT bins.
struct Sym {
    s: usize,
    spec: Vec<Complex32>,
}

/// One frame of equalised cells: `cells[s][k − kmin]` and the channel gain |H|.
struct EqFrame {
    cells: Vec<Vec<Complex32>>,
    gain: Vec<Vec<f32>>,
}

impl EqFrame {
    fn take(&self, grid: &Grid, at: &[(usize, i32)]) -> (Vec<Complex32>, Vec<f32>) {
        at.iter().map(|&(s, k)| (self.cells[s][(k - grid.kmin) as usize], self.gain[s][(k - grid.kmin) as usize])).unzip()
    }
}

enum Sync {
    /// Looking for a DRM signal (mode and symbol timing).
    Search,
    /// Collecting symbols to find the integer carrier offset.
    Freq(Vec<Vec<Complex32>>),
    /// Looking for the time reference symbol; the time-reference metric of the recent symbols.
    Frame(VecDeque<f32>),
    Locked,
}

/// Finds strong steady tones (an AM carrier, a spur) in an averaged power spectrum and notches them
/// out of the input: a tone correlates at every guard lag, which hides the mode, timing and offset.
struct Tones {
    fft: Arc<dyn Fft<f32>>,
    win: Vec<f32>,
    blk: Vec<Complex32>,
    psd: Vec<f32>,
    blocks: u32,
    held: Vec<Complex32>,
    /// One-pole complex notches: e^{jω} of the tone, the previous input and output.
    notches: Vec<(Complex32, Complex32, Complex32)>,
}

const TONE_FFT: usize = 512;
/// Blocks averaged before the first estimate, and between re-estimates.
const TONE_BLOCKS: u32 = 4;
/// A tone stands this far (15 dB) above the spectrum on both sides of it.
const TONE_RATIO: f32 = 31.6;
const MAX_TONES: usize = 4;
/// Notch pole radius: about 75 Hz wide at 12 kHz, so a slightly misplaced tone is still removed.
const NOTCH_R: f32 = 0.98;

impl Default for Tones {
    fn default() -> Self {
        let win = (0..TONE_FFT).map(|i| (0.5 - 0.5 * (TAU * i as f64 / TONE_FFT as f64).cos()) as f32).collect();
        Self {
            fft: FftPlanner::new().plan_fft_forward(TONE_FFT),
            win,
            blk: Vec::with_capacity(TONE_FFT),
            psd: vec![0.0; TONE_FFT],
            blocks: 0,
            held: Vec::new(),
            notches: Vec::new(),
        }
    }
}

impl Tones {
    fn ready(&self) -> bool {
        self.blocks >= TONE_BLOCKS
    }

    /// Notches `x` into `out`. The samples before the first estimate are held, then notched too.
    fn push(&mut self, x: Complex32, out: &mut Vec<Complex32>) {
        self.blk.push(x);
        if self.blk.len() == TONE_FFT {
            self.analyse();
        }
        self.held.push(x);
        if self.ready() {
            for x in std::mem::take(&mut self.held) {
                let y = self.notches.iter_mut().fold(x, |x, (w, x1, y1)| {
                    // H(z) = (1 − w·z⁻¹) / (1 − r·w·z⁻¹): a zero on the tone, unity gain away from it.
                    let y = x - *w * *x1 + NOTCH_R * *w * *y1;
                    (*x1, *y1) = (x, y);
                    y
                });
                out.push(y);
            }
        }
    }

    fn analyse(&mut self) {
        let mut s: Vec<Complex32> = self.blk.drain(..).zip(&self.win).map(|(x, &w)| x * w).collect();
        self.fft.process(&mut s);
        // A plain mean over the first blocks, then an exponential average.
        let a = if self.ready() { 0.1 } else { 1.0 / (self.blocks + 1) as f32 };
        for (p, x) in self.psd.iter_mut().zip(&s) {
            *p += a * (x.norm_sqr() - *p);
        }
        self.blocks += 1;
        if !self.blocks.is_multiple_of(TONE_BLOCKS) {
            return;
        }
        let n = TONE_FFT as isize;
        let p = |i: isize| self.psd[i.rem_euclid(n) as usize];
        // Median of bins 3..=12 away on one side (past the Hann main lobe).
        let side = |i: isize, dir: isize| {
            let mut v: Vec<f32> = (3..=12).map(|d| p(i + dir * d)).collect();
            v.sort_by(f32::total_cmp);
            v[v.len() / 2]
        };
        let mut found: Vec<(f32, f32)> = (0..n)
            .filter(|&i| p(i) > p(i - 1) && p(i) >= p(i + 1) && p(i) > TONE_RATIO * side(i, -1).max(side(i, 1)))
            .map(|i| {
                // Parabolic interpolation of the log spectrum for the fractional bin.
                let (l, c, r) = (p(i - 1).max(1e-30).ln(), p(i).ln(), p(i + 1).max(1e-30).ln());
                let den = l - 2.0 * c + r;
                let d = if den < 0.0 { 0.5 * (l - r) / den } else { 0.0 };
                (p(i), i as f32 + d)
            })
            .collect();
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        found.truncate(MAX_TONES);
        let old = std::mem::take(&mut self.notches);
        self.notches = found
            .iter()
            .enumerate()
            .map(|(k, &(_, b))| {
                let w = Complex32::from_polar(1.0, (TAU * b as f64 / TONE_FFT as f64) as f32);
                // Keep the filter state when the tone set is unchanged, so a re-estimate does not click.
                old.get(k).map_or((w, Complex32::default(), Complex32::default()), |&(_, x1, y1)| (w, x1, y1))
            })
            .collect();
    }
}

/// DRM receiver fed 12 kHz complex baseband.
pub struct Demod {
    mode: Option<Mode>,
    tones: Tones,
    fft: Option<Arc<dyn Fft<f32>>>,
    buf: Vec<Complex32>,
    nco_hz: f64,
    nco_ph: f64,
    /// Index in `buf` of the next symbol's guard start (fractional, tracked).
    pos: f64,
    /// Guard correlation around `pos`, averaged over symbols.
    corr: Vec<f32>,
    sync: Sync,
    syms: VecDeque<Sym>,
    next_s: usize,
    grid: Option<Grid>,
    /// Equalised frames of the super frame being collected, with their FAC.
    sf: Vec<(EqFrame, Fac)>,
    deint: CellDeint,
    sdc: Sdc,
    fac_services: [Option<FacService>; 4],
    misses: u32,
    pub fac: Option<Fac>,
    pub fac_locked: bool,
    pub snr_db: f32,
    pub freq_hz: f64,
    pub stats: Stats,
    pub decoded: Vec<Decoded>,
}

impl Default for Demod {
    fn default() -> Self {
        Self {
            mode: None,
            tones: Tones::default(),
            fft: None,
            buf: Vec::new(),
            nco_hz: 0.0,
            nco_ph: 0.0,
            pos: 0.0,
            corr: Vec::new(),
            sync: Sync::Search,
            syms: VecDeque::new(),
            next_s: 0,
            grid: None,
            sf: Vec::new(),
            deint: CellDeint::default(),
            sdc: Sdc::default(),
            fac_services: [None; 4],
            misses: 0,
            fac: None,
            fac_locked: false,
            snr_db: 0.0,
            freq_hz: 0.0,
            stats: Stats::default(),
            decoded: Vec::new(),
        }
    }
}

/// Symbols averaged when searching for the robustness mode and symbol timing.
const DETECT_SYMS: usize = 8;
const MAX_SYMBOL: usize = 320;
/// Integer carrier offset search range (Hz).
const SEARCH_HZ: f64 = 2_000.0;

impl Demod {
    pub fn mode(&self) -> Option<Mode> {
        self.mode
    }

    pub fn push(&mut self, iq: &[Complex32]) {
        let step = TAU * self.nco_hz / RATE;
        let mut notched = Vec::with_capacity(iq.len());
        for &x in iq {
            self.tones.push(x, &mut notched);
        }
        for x in notched {
            self.buf.push(x * Complex32::from_polar(1.0, -self.nco_ph as f32));
            self.nco_ph = (self.nco_ph + step) % TAU;
        }
        loop {
            match self.mode {
                None => {
                    if self.buf.len() < (DETECT_SYMS + 1) * MAX_SYMBOL {
                        return;
                    }
                    if !self.detect() {
                        self.buf.drain(..DETECT_SYMS * MAX_SYMBOL / 2);
                        return;
                    }
                }
                Some(mode) => {
                    let w = Self::window(mode);
                    if self.buf.len() < self.pos.round() as usize + w + mode.symbol_len() + mode.fft() + 2 {
                        return;
                    }
                    self.step(mode);
                }
            }
        }
    }

    /// Changes the mixer frequency by `dhz`, also for the samples already buffered.
    fn retune(&mut self, dhz: f64) {
        let n = self.buf.len() as f64;
        for (i, x) in self.buf.iter_mut().enumerate() {
            *x *= Complex32::from_polar(1.0, (-TAU * dhz * (i as f64 - n) / RATE) as f32);
        }
        self.nco_hz += dhz;
        self.freq_hz = self.nco_hz;
    }

    /// Timing search half-width (samples) around the expected guard start.
    fn window(mode: Mode) -> usize {
        (mode.guard() / 4).max(2)
    }

    /// Finds the robustness mode, the symbol start and the fractional frequency offset from the
    /// normalised guard correlation (≈1 at the true mode's guard start, small otherwise).
    fn detect(&mut self) -> bool {
        let mut best: Option<(Mode, usize, f32, Complex32)> = None;
        for mode in Mode::ALL {
            let (sl, g, u) = (mode.symbol_len(), mode.guard(), mode.fft());
            let mut peak = (0, 0f32, Complex32::default());
            for phi in 0..sl {
                let (mut acc, mut sum) = (0f32, Complex32::default());
                for k in 0..DETECT_SYMS {
                    let base = phi + k * sl;
                    let (mut c, mut e) = (Complex32::default(), 0f32);
                    for j in 0..g {
                        let (a, b) = (self.buf[base + j], self.buf[base + j + u]);
                        c += a * b.conj();
                        e += 0.5 * (a.norm_sqr() + b.norm_sqr());
                    }
                    acc += if e > 0.0 { c.norm() / e } else { 0.0 };
                    sum += c;
                }
                let m = acc / DETECT_SYMS as f32;
                if m > peak.1 {
                    peak = (phi, m, sum);
                }
            }
            if best.is_none_or(|b| peak.1 > b.2) {
                best = Some((mode, peak.0, peak.1, peak.2));
            }
        }
        let Some((mode, phi, score, c)) = best else { return false };
        if score < 0.35 {
            return false;
        }
        self.mode = Some(mode);
        self.fft = Some(FftPlanner::new().plan_fft_forward(mode.fft()));
        self.pos = if phi < Self::window(mode) { phi + mode.symbol_len() } else { phi } as f64;
        self.corr = vec![0.0; 2 * Self::window(mode) + 1];
        self.sync = Sync::Freq(Vec::new());
        self.retune(-(c.arg() as f64) * mode.spacing_hz() / TAU);
        true
    }

    /// Demodulates one symbol: tracks timing and frequency on the guard correlation, takes the FFT
    /// and passes the spectrum on.
    fn step(&mut self, mode: Mode) {
        let (sl, g, n) = (mode.symbol_len(), mode.guard(), mode.fft());
        let w = Self::window(mode) as isize;
        let base = self.pos.round() as isize;
        let mut cs = Vec::with_capacity(self.corr.len());
        for (d, avg) in (-w..=w).zip(self.corr.iter_mut()) {
            let c0 = (base + d).max(0) as usize;
            let (mut c, mut e) = (Complex32::default(), 0f32);
            for j in 0..g {
                let (a, b) = (self.buf[c0 + j], self.buf[c0 + j + n]);
                c += a * b.conj();
                e += 0.5 * (a.norm_sqr() + b.norm_sqr());
            }
            *avg = 0.9 * *avg + 0.1 * if e > 0.0 { c.norm() / e } else { 0.0 };
            cs.push(c);
        }
        let dbest = (0..self.corr.len()).max_by(|&a, &b| self.corr[a].total_cmp(&self.corr[b])).unwrap_or(0);
        // Frequency: the guard correlation phase is −2π·Δf·Tu.
        let err_hz = -(cs[dbest].arg() as f64) * mode.spacing_hz() / TAU;
        self.nco_hz += 0.05 * err_hz;
        self.freq_hz = self.nco_hz;
        // Timing: move slowly towards the averaged peak; keep the average aligned to the new base.
        self.pos += 0.1 * (dbest as f64 - w as f64);
        let shift = self.pos.round() as isize - base;
        if shift > 0 {
            self.corr.rotate_left(shift as usize);
        } else if shift < 0 {
            self.corr.rotate_right((-shift) as usize);
        }

        // FFT from a little before the end of the guard, phase-corrected to the tracked timing so
        // whole-sample window steps do not show up in the channel estimate.
        let tu = self.pos + g as f64;
        let st = (tu - (g / 8) as f64).round().max(0.0) as usize;
        let mut win = self.buf[st..st + n].to_vec();
        self.fft.as_ref().unwrap().process(&mut win);
        let dt = st as f64 - tu;
        for (b, x) in win.iter_mut().enumerate() {
            let k = if b < n / 2 { b as f64 } else { b as f64 - n as f64 };
            *x *= Complex32::from_polar(1.0, (-TAU * k * dt / n as f64) as f32);
        }
        self.pos += sl as f64;
        if self.pos > (2 * MAX_SYMBOL) as f64 {
            let d = self.pos as usize - MAX_SYMBOL;
            self.buf.drain(..d);
            self.pos -= d as f64;
        }
        self.symbol(mode, win);
    }

    fn symbol(&mut self, mode: Mode, spec: Vec<Complex32>) {
        let ns = mode.symbols_per_frame();
        match &mut self.sync {
            Sync::Search => {}
            Sync::Freq(specs) => {
                specs.push(spec);
                if specs.len() >= ns {
                    let specs = std::mem::take(specs);
                    match int_offset(mode, &specs) {
                        Some(o) => {
                            self.retune(o as f64 * mode.spacing_hz());
                            self.sync = Sync::Frame(VecDeque::new());
                        }
                        None => self.lose(),
                    }
                }
            }
            Sync::Frame(metrics) => {
                metrics.push_back(time_ref_metric(mode, &spec));
                self.syms.push_back(Sym { s: 0, spec });
                if metrics.len() > ns {
                    metrics.pop_front();
                }
                while self.syms.len() > 2 * ns {
                    self.syms.pop_front();
                }
                if metrics.len() == ns {
                    let mut sorted: Vec<f32> = metrics.iter().copied().collect();
                    sorted.sort_by(|a, b| b.total_cmp(a));
                    if sorted[0] > 0.5 && sorted[0] > 1.6 * sorted[1] {
                        let j = metrics.iter().position(|&m| m == sorted[0]).unwrap();
                        // Symbol j of the window is s = 0; number the buffered symbols back from it.
                        let newest = ns - 1 - j;
                        let len = self.syms.len();
                        for (t, sym) in self.syms.iter_mut().enumerate() {
                            sym.s = (newest + ns * len - (len - 1 - t)) % ns;
                        }
                        self.next_s = (newest + 1) % ns;
                        self.grid = Grid::new(mode, 3);
                        self.sync = Sync::Locked;
                    }
                }
            }
            Sync::Locked => {
                self.syms.push_back(Sym { s: self.next_s, spec });
                self.next_s = (self.next_s + 1) % ns;
                self.try_frame(mode);
            }
        }
    }

    /// Equalises and decodes a frame once its symbols and the gain references after it are in.
    fn try_frame(&mut self, mode: Mode) {
        let ns = mode.symbols_per_frame();
        let Some(y) = self.grid.as_ref().map(|g| g.pilot_period()) else { return };
        let Some(p) = self.syms.iter().position(|s| s.s == 0) else { return };
        if p + ns + y - 1 > self.syms.len() {
            return;
        }
        self.frame(p);
        // Keep the frame's last y − 1 symbols for the next frame's interpolation (none if lock was lost).
        let keep_from = (p + ns - (y - 1)).min(self.syms.len());
        self.syms.drain(..keep_from);
    }

    /// Channel estimate and equalisation of the frame starting at `syms[p]`: each gain-reference
    /// carrier is interpolated in time between its observations y symbols apart, then the channel is
    /// interpolated in frequency over all carriers.
    fn equalize(&self, p: usize) -> EqFrame {
        let grid = self.grid.as_ref().unwrap();
        let (n, ns, y) = (grid.mode.fft(), grid.mode.symbols_per_frame(), grid.pilot_period());
        let width = (grid.kmax - grid.kmin + 1) as usize;
        let obs = |j: isize, k: i32| -> Option<Complex32> {
            let sym = self.syms.get(usize::try_from(j).ok()?)?;
            grid.reference(sym.s, k).map(|v| sym.spec[bin(k, n)] / v)
        };
        let mut cells = vec![vec![Complex32::default(); width]; ns];
        let mut gain = vec![vec![0f32; width]; ns];
        for s in 0..ns {
            let idx = (p + s) as isize;
            let mut pts: Vec<(i32, Complex32)> = Vec::new();
            for k in grid.kmin..=grid.kmax {
                let Some(r) = grid.gain_phase_of(k) else { continue };
                let back = (s % y + y - r) % y;
                let fwd = (y - back) % y;
                let h = match (obs(idx - back as isize, k), obs(idx + fwd as isize, k)) {
                    (Some(a), Some(b)) if fwd > 0 => a + (b - a) * (back as f32 / y as f32),
                    (Some(a), _) => a,
                    (None, Some(b)) => b,
                    (None, None) => continue,
                };
                pts.push((k, h));
            }
            let spec = &self.syms[p + s].spec;
            let mut j = 0;
            for k in grid.kmin..=grid.kmax {
                while j + 1 < pts.len() && pts[j + 1].0 <= k {
                    j += 1;
                }
                let h = match (pts.get(j), pts.get(j + 1)) {
                    (Some(&(k0, h0)), Some(&(k1, h1))) if k > k0 => h0 + (h1 - h0) * ((k - k0) as f32 / (k1 - k0) as f32),
                    (Some(&(_, h0)), _) => h0,
                    _ => Complex32::new(1.0, 0.0),
                };
                let i = (k - grid.kmin) as usize;
                if h.norm_sqr() > 1e-12 {
                    cells[s][i] = spec[bin(k, n)] / h;
                    gain[s][i] = h.norm();
                }
            }
        }
        EqFrame { cells, gain }
    }

    /// Decodes and checks the FAC of an equalised frame.
    fn decode_fac(&self, eq: &EqFrame) -> Option<Fac> {
        let grid = self.grid.as_ref()?;
        let (cells, rel) = eq.take(grid, &grid.fac);
        let mut bits = fec::mlc_decode(Qam::Q4, &[fac_level()], &cells, &rel, false, 0)?.pop()?;
        fec::disperse(&mut bits);
        Fac::parse(&bits).filter(|f| modes::spectrum(grid.mode, f.so).is_some())
    }

    fn frame(&mut self, p: usize) {
        let mode = self.mode.unwrap();
        let mut eq = self.equalize(p);
        let Some(fac) = self.decode_fac(&eq) else {
            self.misses += 1;
            self.sf.clear();
            self.deint = CellDeint::default();
            if self.misses >= 3 {
                self.fac_locked = false;
            }
            if self.misses >= 8 {
                self.lose();
            }
            return;
        };
        if self.grid.as_ref().is_some_and(|g| g.so != fac.so) {
            self.grid = Grid::new(mode, fac.so);
            eq = self.equalize(p);
        }
        self.misses = 0;
        self.stats.fac += 1;
        self.fac_locked = true;
        self.fac = Some(fac);
        self.fac_services[fac.service.short_id as usize] = Some(fac.service);
        let grid = self.grid.as_ref().unwrap();
        let (cells, _) = eq.take(grid, &grid.fac);
        self.snr_db = mer(&cells, Qam::Q4);

        let fi = fac.frame_index();
        if fi == 0 {
            self.sf.clear();
            self.decode_sdc(&eq, &fac);
        }
        if fi != self.sf.len() {
            self.sf.clear();
            self.deint = CellDeint::default();
            return;
        }
        self.sf.push((eq, fac));
        if self.sf.len() == FRAMES {
            self.decode_msc();
            self.sf.clear();
        }
    }

    fn decode_sdc(&mut self, eq: &EqFrame, fac: &Fac) {
        let grid = self.grid.as_ref().unwrap();
        let Some(data) = modes::sdc_data_bytes(grid.mode, fac.so, fac.sdc_mode) else { return };
        let (cells, rel) = eq.take(grid, &grid.sdc);
        let (q, levels) = sdc_levels(fac.sdc_mode, cells.len());
        let Some(info) = fec::mlc_decode(q, &levels, &cells, &rel, false, 0) else { return };
        let mut bits = join_levels(&levels, &info);
        fec::disperse(&mut bits);
        if self.sdc.merge(&bits, data) {
            self.stats.sdc += 1;
        }
    }

    /// Decodes the three multiplex frames of a completed super frame.
    fn decode_msc(&mut self) {
        let grid = self.grid.as_ref().unwrap();
        let fac = self.sf[FRAMES - 1].1;
        let Some((nsfa, nmux)) = modes::msc_capacity(grid.mode, fac.so) else { return };
        let (mut cells, mut rel) = (Vec::with_capacity(nsfa), Vec::with_capacity(nsfa));
        for (f, (eq, _)) in self.sf.iter().enumerate() {
            let (c, r) = eq.take(grid, &grid.msc[f]);
            cells.extend(c);
            rel.extend(r);
        }
        let Some(mux) = self.sdc.mux.clone() else { return };
        let Some((q, levels)) = msc_levels(fac.msc_mode, &mux, nmux) else { return };
        let station = self.sdc.station(&self.fac_services, fac.services());
        let mut frames = Vec::new();
        for m in 0..FRAMES {
            let r = m * nmux..(m + 1) * nmux;
            let tx: Vec<(Complex32, f32)> = cells[r.clone()].iter().copied().zip(rel[r].iter().copied()).collect();
            let Some(frame) = self.deint.push(tx, !fac.short_interleave) else { continue };
            let (c, r): (Vec<Complex32>, Vec<f32>) = frame.into_iter().unzip();
            let Some(info) = fec::mlc_decode(q, &levels, &c, &r, true, 4) else { continue };
            self.stats.mux += 1;
            let mut bits = join_levels(&levels, &info);
            fec::disperse(&mut bits);
            let bytes = fec::pack(&bits);
            // Every stream's part A, then every stream's part B.
            let total_a: usize = mux.streams.iter().map(|s| s.0 as usize).sum();
            let (mut pa, mut pb) = (0, total_a);
            let streams: Vec<Vec<u8>> = mux
                .streams
                .iter()
                .map(|&(a, b)| {
                    let mut v = bytes.get(pa..pa + a as usize).unwrap_or(&[]).to_vec();
                    v.extend_from_slice(bytes.get(pb..pb + b as usize).unwrap_or(&[]));
                    (pa, pb) = (pa + a as usize, pb + b as usize);
                    v
                })
                .collect();
            frames.push(station.services.iter().map(|s| streams.get(s.stream as usize).cloned().unwrap_or_default()).collect());
        }
        let constellation: Vec<[f32; 2]> = cells.iter().take(256).map(|c| [c.re, c.im]).collect();
        let mer_db = mer(&cells[..3 * nmux], q);
        self.decoded.push(Decoded { station, frames, constellation, mer_db });
    }

    fn lose(&mut self) {
        let old = std::mem::take(self);
        *self = Demod { stats: old.stats, tones: old.tones, ..Demod::default() };
    }
}

/// The integer carrier offset that puts the three frequency reference carriers on bins whose phase
/// stays constant from symbol to symbol (mode D's 7 and 21 alternate, which keeps the product
/// coherent too). `None` if no offset fits well.
fn int_offset(mode: Mode, specs: &[Vec<Complex32>]) -> Option<i32> {
    let n = mode.fft();
    let range = (SEARCH_HZ / mode.spacing_hz()) as i32;
    let metric = |o: i32| -> f32 {
        mode.freq_pilots()
            .iter()
            .map(|&k| {
                let b = bin(k + o, n);
                let (mut acc, mut e) = (Complex32::default(), 0f32);
                for t in 1..specs.len() {
                    acc += specs[t][b] * specs[t - 1][b].conj();
                    e += specs[t][b].norm() * specs[t - 1][b].norm();
                }
                if e > 0.0 { acc.norm() / e } else { 0.0 }
            })
            .sum()
    };
    let (o, m) = (-range..=range).map(|o| (o, metric(o))).max_by(|a, b| a.1.total_cmp(&b.1))?;
    (m > 1.5).then_some(o)
}

/// How well a symbol matches the time reference cells of symbol 0, from the products of nearby
/// cells (so the channel phase cancels): ≈1 on symbol 0, small elsewhere.
fn time_ref_metric(mode: Mode, spec: &[Complex32]) -> f32 {
    let n = mode.fft();
    let refs = modes::time_refs(mode);
    let (mut acc, mut e) = (Complex64::default(), 0f64);
    for (i, &(k1, p1)) in refs.iter().enumerate() {
        for &(k2, p2) in &refs[i + 1..] {
            if k2 - k1 > 2 {
                break;
            }
            let (a, b) = (spec[bin(k1, n)], spec[bin(k2, n)]);
            let want = Complex64::from_polar(1.0, TAU * (p1 - p2) as f64 / 1024.0);
            let got = Complex64::new(a.re as f64, a.im as f64) * Complex64::new(b.re as f64, -b.im as f64);
            acc += got * want.conj();
            e += got.norm();
        }
    }
    if e > 0.0 { (acc.norm() / e) as f32 } else { 0.0 }
}

/// Modulation error ratio (dB) of equalised cells against their nearest constellation point.
fn mer(cells: &[Complex32], q: Qam) -> f32 {
    let m = q.bits_per_axis();
    let slice = |x: f32| (0..1usize << m).map(|c| fec::amp(q, c)).min_by(|a, b| (x - a).abs().total_cmp(&(x - b).abs())).unwrap_or(0.0);
    let (mut sig, mut err) = (0f32, 0f32);
    for c in cells {
        let ideal = Complex32::new(slice(c.re), slice(c.im));
        sig += ideal.norm_sqr();
        err += (c - ideal).norm_sqr();
    }
    if cells.is_empty() {
        0.0
    } else if err <= 0.0 {
        60.0
    } else {
        (10.0 * (sig / err).log10()).clamp(-10.0, 60.0)
    }
}

#[cfg(test)]
pub(crate) fn test_layouts(mode: Mode, mux: &Mux) -> (Vec<Level>, usize) {
    let (_, nmux) = modes::msc_capacity(mode, 3).unwrap();
    (msc_levels(TX_MSC_MODE, mux, nmux).unwrap().1, nmux)
}
