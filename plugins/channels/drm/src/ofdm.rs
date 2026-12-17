//! DRM OFDM modulator and receiver at the 12 kHz baseband (docs/specs/drm.md §2, §3). The modulator
//! builds whole transmission super frames (3 × 400 ms) for every robustness mode; the receiver syncs
//! by guard correlation, estimates the channel from the scattered pilots (frequency interpolation),
//! demaps the QAM cells to soft bits and recovers FAC → SDC → MSC.
//!
//! shortcut: channel estimation assumes a frequency-flat / smoothly-varying channel (pilot frequency
//! interpolation, adequate for AWGN, ground wave and the synthetic signal); full 2-D Wiener
//! interpolation across the scattered-pilot lattice is the upgrade for fast, deeply dispersive HF.

use crate::fec::{self, Qam};
use crate::frame::{self, Fac, Station, FAC_INFO_BITS};
use crate::modes::{Cell, Grid, Mode};
use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

// Protection (puncturing keep-streams) and the SDC's fixed information-block size.
const FAC_KEEP: usize = 3;
const SDC_KEEP: usize = 2;
const MSC_KEEP: usize = 2;
const SDC_INFO_BITS: usize = 320;

fn bin(k: i32, fft: usize) -> usize {
    (k.rem_euclid(fft as i32)) as usize
}

/// Cells (symbol, carrier-index) of one region in one frame, in canonical (symbol, carrier) order.
fn region_coords(grid: &Grid, want: Cell, super_first: bool) -> Vec<(usize, usize)> {
    let ns = grid.mode.symbols_per_frame();
    (0..ns).flat_map(|s| grid.cells_of(s, want, super_first).into_iter().map(move |i| (s, i))).collect()
}

/// Encodes `info` and maps it onto exactly `cells` QAM cells (convolutional code + interleave).
fn encode_region(info: &[u8], keep: usize, qam: Qam, cells: usize) -> Vec<Complex32> {
    let coded = fec::encode(info, keep);
    let mut bits = fec::interleave(&coded);
    let cap = cells * qam.bits();
    assert!(bits.len() <= cap, "region holds {cap} bits, need {}", bits.len());
    bits.resize(cap, 0);
    bits.chunks(qam.bits()).map(|c| fec::map(c, qam)).collect()
}

/// Inverse of [`encode_region`]: soft-demaps the cells and Viterbi-decodes `info_len` bits.
fn decode_region(cells: &[Complex32], keep: usize, qam: Qam, info_len: usize, snr: f32) -> Vec<u8> {
    let mut soft = Vec::with_capacity(cells.len() * qam.bits());
    for &c in cells {
        fec::demap(c, qam, snr, &mut soft);
    }
    soft.truncate((info_len + 6) * keep);
    let de = fec::deinterleave(&soft);
    fec::viterbi(&de, keep, info_len)
}

/// Length-prefixes `content` (12-bit length) and zero-pads to `fixed` bits, so the SDC can be
/// Viterbi-decoded before its real length is known.
fn len_prefixed(content: &[u8], fixed: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(fixed);
    let n = content.len() as u64;
    out.extend((0..12).map(|i| ((n >> (11 - i)) & 1) as u8));
    out.extend_from_slice(content);
    out.resize(fixed, 0);
    out
}

/// Reads back a [`len_prefixed`] block: the content bits, or `None` if the length is impossible.
fn un_prefixed(info: &[u8]) -> Option<&[u8]> {
    let n = info.get(..12)?.iter().fold(0usize, |a, &b| (a << 1) | b as usize);
    info.get(12..12 + n)
}

// ---------- Modulator ----------

/// Builds `super_frames` transmission super frames of mode `mode` at 12 kHz: the FAC describes the
/// channel, the SDC the station, and the MSC carries one stream per service (`msc_streams`).
pub fn modulate(mode: Mode, station: &Station, msc_streams: &[Vec<u8>], super_frames: usize) -> Vec<Complex32> {
    let grid = Grid::new(mode);
    let fft = mode.fft();
    let guard = mode.guard();
    let ns = mode.symbols_per_frame();
    let (sdc_qam, msc_qam) = (Qam::Q16, Qam::Q16);

    // Fill the per-service stream lengths into the station the SDC advertises.
    let mut station = station.clone();
    for (s, stream) in station.services.iter_mut().zip(msc_streams) {
        s.stream_bytes = stream.len() as u16;
    }

    let fac_tmpl = Fac {
        frame_index: 0,
        so: 3,
        interleaver_long: false,
        msc_qam,
        sdc_qam,
        service_ids: station.services.iter().map(|s| s.id).collect(),
    };

    // Region cell coordinates (same every super frame).
    let sdc_coords = region_coords(&grid, Cell::Sdc, true);
    let msc_coords: Vec<Vec<(usize, usize)>> =
        (0..3).map(|f| region_coords(&grid, Cell::Msc, f == 0)).collect();
    let fac_coords = region_coords(&grid, Cell::Fac, false);

    // Encoded cell streams.
    let sdc_info = len_prefixed(&frame::sdc_to_bits(&station), SDC_INFO_BITS);
    let sdc_cells = encode_region(&sdc_info, SDC_KEEP, sdc_qam, sdc_coords.len());
    let msc_info = fec::unpack(&msc_streams.concat());
    let msc_total: usize = msc_coords.iter().map(Vec::len).sum();
    let msc_cells = encode_region(&msc_info, MSC_KEEP, msc_qam, msc_total);

    let mut planner = FftPlanner::new();
    let ifft = planner.plan_fft_inverse(fft);
    let mut out = Vec::new();
    for _ in 0..super_frames {
        let mut sdc_it = sdc_cells.iter();
        let mut msc_it = msc_cells.iter();
        for f in 0..3usize {
            let mut fac = fac_tmpl.clone();
            fac.frame_index = f as u8;
            let fac_cells = encode_region(&fac.to_bits(), FAC_KEEP, Qam::Q4, fac_coords.len());
            let mut fac_it = fac_cells.iter();
            for s in 0..ns {
                let mut spec = vec![Complex32::default(); fft];
                for (i, &k) in grid.carriers.iter().enumerate() {
                    let v = match grid.cell(s, i, f == 0) {
                        Cell::Pilot => grid.pilot_value(s, i),
                        Cell::Fac => *fac_it.next().expect("fac cells"),
                        Cell::Sdc => *sdc_it.next().expect("sdc cells"),
                        Cell::Msc => *msc_it.next().expect("msc cells"),
                    };
                    spec[bin(k, fft)] = v;
                }
                ifft.process(&mut spec);
                out.extend_from_slice(&spec[fft - guard..]); // cyclic-prefix guard
                out.extend_from_slice(&spec);
            }
        }
    }
    out
}

// ---------- Receiver ----------

/// Per-symbol channel-equalised cells plus a pilot-based SNR estimate.
struct EqSym {
    /// Equalised value of each active carrier.
    eq: Vec<Complex32>,
    snr: f32,
}

/// What the receiver recovered from a completed super frame.
pub struct Decoded {
    pub station: Station,
    /// One MSC stream per service (the audio super frames).
    pub streams: Vec<Vec<u8>>,
    pub constellation: Vec<[f32; 2]>,
    pub mer_db: f32,
}

/// DRM receiver fed 12 kHz complex baseband.
pub struct Demod {
    mode: Option<Mode>,
    grid: Option<Grid>,
    fft: Option<Arc<dyn Fft<f32>>>,
    buf: Vec<Complex32>,
    /// Symbol index (within a frame) of the next symbol, once frame-locked.
    next_s: Option<usize>,
    /// Raw spectra of the frame being assembled.
    frame_buf: Vec<Vec<Complex32>>,
    /// Raw spectra of the frames collected for the current super frame.
    sf: Vec<Vec<Vec<Complex32>>>,
    misses: u32,
    pub fac: Option<Fac>,
    pub fac_locked: bool,
    pub snr_db: f32,
    pub freq_hz: f64,
    pub decoded: Option<Decoded>,
}

impl Default for Demod {
    fn default() -> Self {
        Self {
            mode: None,
            grid: None,
            fft: None,
            buf: Vec::new(),
            next_s: None,
            frame_buf: Vec::new(),
            sf: Vec::new(),
            misses: 0,
            fac: None,
            fac_locked: false,
            snr_db: 0.0,
            freq_hz: 0.0,
            decoded: None,
        }
    }
}

/// Symbols averaged when searching for the robustness mode and symbol timing.
const DETECT_SYMS: usize = 4;
const MAX_SYMBOL: usize = 320;

impl Demod {
    pub fn locked(&self) -> bool {
        self.fac_locked
    }

    pub fn mode(&self) -> Option<Mode> {
        self.mode
    }

    pub fn push(&mut self, iq: &[Complex32]) {
        self.buf.extend_from_slice(iq);
        self.decoded = None;
        loop {
            match self.mode {
                None => {
                    if self.buf.len() < (DETECT_SYMS + 1) * MAX_SYMBOL {
                        return;
                    }
                    if !self.detect() {
                        // Drop a chunk and try again later.
                        self.buf.drain(..MAX_SYMBOL);
                        return;
                    }
                }
                Some(mode) => {
                    let need = mode.symbol_len() + mode.fft();
                    if self.buf.len() < need {
                        return;
                    }
                    self.step(mode);
                }
            }
        }
    }

    /// Finds the robustness mode and the symbol start from the normalised guard correlation
    /// (|Σ x·x*(delayed)| / energy ∈ [0,1], ≈1 at the true mode's guard start, small otherwise).
    fn detect(&mut self) -> bool {
        let mut best: Option<(Mode, usize, f32)> = None;
        for &mode in &Mode::ALL {
            let (sl, g, u) = (mode.symbol_len(), mode.guard(), mode.fft());
            if self.buf.len() < (DETECT_SYMS + 1) * sl {
                continue;
            }
            let mut metric = vec![0f32; sl];
            for (phi, m) in metric.iter_mut().enumerate() {
                let mut acc = 0f32;
                for k in 0..DETECT_SYMS {
                    let base = phi + k * sl;
                    let (mut c, mut p1, mut p2) = (Complex32::default(), 0f32, 0f32);
                    for j in 0..g {
                        let (a, b) = (self.buf[base + j], self.buf[base + j + u]);
                        c += a * b.conj();
                        p1 += a.norm_sqr();
                        p2 += b.norm_sqr();
                    }
                    let e = 0.5 * (p1 + p2);
                    acc += if e > 0.0 { c.norm() / e } else { 0.0 };
                }
                *m = acc / DETECT_SYMS as f32;
            }
            let (peak_i, peak) = metric.iter().enumerate().fold((0, 0f32), |a, (i, &v)| if v > a.1 { (i, v) } else { a });
            if best.is_none_or(|b| peak > b.2) {
                best = Some((mode, peak_i, peak));
            }
        }
        let Some((mode, phi, score)) = best else { return false };
        if score < 0.4 {
            return false;
        }
        self.mode = Some(mode);
        self.grid = Some(Grid::new(mode));
        self.fft = Some(FftPlanner::new().plan_fft_forward(mode.fft()));
        self.buf.drain(..phi); // buf[0] is now a symbol (guard) start
        true
    }

    /// Demodulates one symbol: refine timing, correct fractional frequency, FFT, and feed the
    /// frame/super-frame assembly. The guard start is expected near `buf[w]`.
    fn step(&mut self, mode: Mode) {
        let (sl, g, u) = (mode.symbol_len(), mode.guard(), mode.fft());
        let w = (g / 4).max(1);
        // Refine the guard-correlation peak over candidates 0..=2w.
        let mut best = (0usize, 0f32, Complex32::default());
        for cand in 0..=2 * w {
            if cand + g + u > self.buf.len() {
                break;
            }
            let mut c = Complex32::default();
            for j in 0..g {
                c += self.buf[cand + j] * self.buf[cand + j + u].conj();
            }
            if c.norm() > best.1 {
                best = (cand, c.norm(), c);
            }
        }
        let cand = best.0;
        // Fractional carrier offset from the correlation phase.
        let cfo = -best.2.arg() as f64 / (std::f64::consts::TAU * u as f64);
        self.freq_hz = cfo * crate::modes::RATE;
        let gstart = cand + g; // useful-part start
        if gstart + u > self.buf.len() {
            return;
        }
        let mut win: Vec<Complex32> = (0..u)
            .map(|i| {
                let rot = Complex32::from_polar(1.0, (-std::f64::consts::TAU * cfo * i as f64) as f32);
                self.buf[gstart + i] * rot
            })
            .collect();
        self.fft.as_ref().unwrap().clone().process(&mut win);
        // Advance one symbol, keeping the next guard start near buf[w].
        let advance = (cand + sl).saturating_sub(w).max(1);
        self.buf.drain(..advance.min(self.buf.len()));

        self.assemble(win);
    }

    /// Adds a symbol spectrum to the frame being built; on a full frame, decode its FAC and, when a
    /// super frame completes, decode SDC + MSC.
    fn assemble(&mut self, spec: Vec<Complex32>) {
        let mode = self.mode.unwrap();
        let ns = mode.symbols_per_frame();
        match self.next_s {
            None => {
                // Not frame-locked: buffer and search for the frame rotation each symbol.
                self.frame_buf.push(spec);
                if self.frame_buf.len() > ns {
                    self.frame_buf.remove(0);
                }
                if self.frame_buf.len() == ns
                    && let Some(o) = self.search_rotation()
                {
                    // The newest buffered symbol has s = (o + ns - 1) mod ns; the next is o.
                    self.next_s = Some(o % ns);
                    self.frame_buf.clear();
                    self.sf.clear();
                }
            }
            Some(s) => {
                if s == 0 {
                    self.frame_buf.clear();
                }
                self.frame_buf.push(spec);
                self.next_s = Some((s + 1) % ns);
                if self.frame_buf.len() == ns {
                    self.complete_frame();
                }
            }
        }
    }

    /// Searches the buffered frame for the rotation whose FAC CRC passes.
    fn search_rotation(&mut self) -> Option<usize> {
        let mode = self.mode.unwrap();
        let ns = mode.symbols_per_frame();
        for o in 0..ns {
            // Interpret buffered symbol p as s = (o + p) mod ns.
            let frame: Vec<&Vec<Complex32>> = (0..ns)
                .map(|s| {
                    let p = (s + ns - o % ns) % ns; // position with that s
                    &self.frame_buf[p]
                })
                .collect();
            if let Some(fac) = self.decode_fac(&frame) {
                self.fac = Some(fac);
                self.fac_locked = true;
                self.misses = 0;
                return Some(o);
            }
        }
        None
    }

    /// Decodes and CRC-checks the FAC from a frame's ordered symbol spectra.
    fn decode_fac(&self, frame: &[&Vec<Complex32>]) -> Option<Fac> {
        let grid = self.grid.as_ref().unwrap();
        let mut cells = Vec::new();
        let mut snr_acc = 0.0;
        let mut syms = 0;
        for (s, spec) in frame.iter().enumerate() {
            let want = grid.cells_of(s, Cell::Fac, false);
            if want.is_empty() {
                continue;
            }
            let eq = self.equalize(s, spec);
            for &i in &want {
                cells.push(eq.eq[i]);
            }
            snr_acc += eq.snr;
            syms += 1;
        }
        let snr = if syms > 0 { snr_acc / syms as f32 } else { 1.0 };
        let bits = decode_region(&cells, FAC_KEEP, Qam::Q4, FAC_INFO_BITS, snr);
        Fac::parse(&bits)
    }

    /// A frame is complete: refresh the FAC and collect frames into a super frame.
    fn complete_frame(&mut self) {
        let frame: Vec<&Vec<Complex32>> = self.frame_buf.iter().collect();
        let Some(fac) = self.decode_fac(&frame) else {
            self.misses += 1;
            if self.misses >= 3 {
                self.lose();
            }
            return;
        };
        self.misses = 0;
        self.snr_db = self.frame_snr();
        let fi = fac.frame_index as usize;
        self.fac = Some(fac);
        self.fac_locked = true;
        if fi == self.sf.len() {
            self.sf.push(self.frame_buf.clone());
        } else if fi == 0 {
            self.sf = vec![self.frame_buf.clone()];
        } else {
            self.sf.clear();
        }
        if self.sf.len() == 3 {
            self.decoded = self.decode_super();
            self.sf.clear();
        }
    }

    fn frame_snr(&self) -> f32 {
        let mut acc = 0.0;
        for (s, spec) in self.frame_buf.iter().enumerate() {
            acc += self.equalize(s, spec).snr;
        }
        let m = acc / self.frame_buf.len().max(1) as f32;
        (10.0 * m.max(1e-3).log10()).clamp(-10.0, 60.0)
    }

    fn lose(&mut self) {
        self.next_s = None;
        self.fac_locked = false;
        self.sf.clear();
        self.frame_buf.clear();
    }

    /// Decodes SDC (station) and MSC (service streams) from the three collected frames.
    fn decode_super(&self) -> Option<Decoded> {
        let grid = self.grid.as_ref().unwrap();
        let fac = self.fac.as_ref()?;
        let ns = grid.mode.symbols_per_frame();

        // SDC: frame 0, the first SDC symbols.
        let (mut sdc_cells, mut snr_acc, mut syms) = (Vec::new(), 0.0f32, 0);
        for (s, spec) in self.sf[0].iter().enumerate() {
            let want = grid.cells_of(s, Cell::Sdc, true);
            if want.is_empty() {
                continue;
            }
            let eq = self.equalize(s, spec);
            sdc_cells.extend(want.iter().map(|&i| eq.eq[i]));
            snr_acc += eq.snr;
            syms += 1;
        }
        let sdc_snr = if syms > 0 { snr_acc / syms as f32 } else { 1.0 };
        let sdc_bits = decode_region(&sdc_cells, SDC_KEEP, fac.sdc_qam, SDC_INFO_BITS, sdc_snr);
        let content = un_prefixed(&sdc_bits)?;
        let mut station = frame::sdc_parse(content)?;
        if let Some(first) = station.services.first() {
            station.label = first.label.clone();
        }

        // MSC: all MSC cells across the three frames.
        let (mut msc_cells, mut cons) = (Vec::new(), Vec::new());
        let (mut m_snr, mut m_syms) = (0.0f32, 0);
        for (f, frame) in self.sf.iter().enumerate() {
            for (s, spec) in frame.iter().enumerate() {
                let want = grid.cells_of(s, Cell::Msc, f == 0);
                if want.is_empty() {
                    continue;
                }
                let eq = self.equalize(s, spec);
                for &i in &want {
                    msc_cells.push(eq.eq[i]);
                    if cons.len() < 256 {
                        cons.push([eq.eq[i].re, eq.eq[i].im]);
                    }
                }
                m_snr += eq.snr;
                m_syms += 1;
            }
        }
        let msc_snr = if m_syms > 0 { m_snr / m_syms as f32 } else { 1.0 };
        let msc_bits_len: usize = station.services.iter().map(|s| s.stream_bytes as usize * 8).sum();
        let msc_bits = decode_region(&msc_cells, MSC_KEEP, fac.msc_qam, msc_bits_len, msc_snr);
        let bytes = fec::pack(&msc_bits);
        let mut streams = Vec::new();
        let mut p = 0;
        for s in &station.services {
            let n = s.stream_bytes as usize;
            streams.push(bytes.get(p..p + n).unwrap_or(&[]).to_vec());
            p += n;
        }
        let mer_db = mer(&cons, fac.msc_qam);
        let _ = ns;
        Some(Decoded { station, streams, constellation: cons, mer_db })
    }

    /// Channel estimation and equalisation for one symbol (pilot frequency interpolation).
    fn equalize(&self, s: usize, spec: &[Complex32]) -> EqSym {
        let grid = self.grid.as_ref().unwrap();
        let fft = grid.mode.fft();
        let n = grid.carriers.len();
        let y: Vec<Complex32> = grid.carriers.iter().map(|&k| spec[bin(k, fft)]).collect();
        // Raw channel at the pilots.
        let pilots = grid.cells_of(s, Cell::Pilot, false);
        let (mut idx, mut hp) = (Vec::new(), Vec::new());
        for &i in &pilots {
            let pv = grid.pilot_value(s, i);
            if pv.norm() > 0.0 {
                idx.push(i);
                hp.push(y[i] / pv);
            }
        }
        let h = interp(&idx, &hp, n);
        // SNR from the pilot residual.
        let (mut sp, mut np) = (0.0f32, 0.0f32);
        for &i in &idx {
            let ideal = h[i] * grid.pilot_value(s, i);
            sp += ideal.norm_sqr();
            np += (y[i] - ideal).norm_sqr();
        }
        let snr = if np > 0.0 { sp / np } else { 1e3 };
        let eq: Vec<Complex32> = (0..n)
            .map(|i| if h[i].norm() > 1e-9 { y[i] / h[i] } else { Complex32::default() })
            .collect();
        EqSym { eq, snr }
    }
}

/// Linear interpolation of sparse samples `(idx, val)` (idx sorted ascending) over `0..n`, with flat
/// extrapolation beyond the ends.
fn interp(idx: &[usize], val: &[Complex32], n: usize) -> Vec<Complex32> {
    if idx.is_empty() {
        return vec![Complex32::new(1.0, 0.0); n];
    }
    let mut out = vec![Complex32::default(); n];
    for (i, o) in out.iter_mut().enumerate() {
        match idx.binary_search(&i) {
            Ok(p) => *o = val[p],
            Err(p) => {
                if p == 0 {
                    *o = val[0];
                } else if p >= idx.len() {
                    *o = val[idx.len() - 1];
                } else {
                    let (a, b) = (idx[p - 1], idx[p]);
                    let t = (i - a) as f32 / (b - a) as f32;
                    *o = val[p - 1] + (val[p] - val[p - 1]) * t;
                }
            }
        }
    }
    out
}

/// Modulation error ratio (dB) over equalised cells vs their nearest constellation point.
fn mer(cons: &[[f32; 2]], qam: Qam) -> f32 {
    if cons.is_empty() {
        return 0.0;
    }
    let (mut sig, mut err) = (0.0f32, 0.0f32);
    for &[re, im] in cons {
        let c = Complex32::new(re, im);
        let ideal = nearest(c, qam);
        sig += ideal.norm_sqr();
        err += (c - ideal).norm_sqr();
    }
    if err <= 0.0 {
        return 60.0;
    }
    (10.0 * (sig / err).log10()).clamp(-10.0, 60.0)
}

/// Nearest constellation point of `c` for `qam` (per-axis slicing).
fn nearest(c: Complex32, qam: Qam) -> Complex32 {
    let m = qam.bits_per_axis();
    let scale = {
        let pam = 1i32 << m;
        1.0 / (2.0 * ((pam * pam - 1) as f32 / 3.0)).sqrt()
    };
    let slice = |x: f32| {
        let mut best = (f32::INFINITY, 0.0f32);
        for v in 0..(1i32 << m) {
            let amp = (2 * v + 1 - (1 << m)) as f32 * scale;
            let d = (x - amp).abs();
            if d < best.0 {
                best = (d, amp);
            }
        }
        best.1
    };
    Complex32::new(slice(c.re), slice(c.im))
}
