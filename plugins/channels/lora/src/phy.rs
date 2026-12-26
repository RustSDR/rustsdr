//! LoRa PHY receiver at one sample per chip (sample rate = bandwidth).
//!
//! Dechirp + FFT; preamble = consecutive upchirp windows on the same bin; integer and fractional
//! CFO/STO from the preamble upchirps (bin, phase step) and the SFD downchirps; sync-word check;
//! explicit or implicit header (the first 8 symbols at reduced rate, CR 4/8); soft decisions: per-bit
//! log-likelihood ratios through the Gray demapping (with the -1 shift) and the diagonal
//! deinterleaving, then maximum-likelihood Hamming decoding; dewhitening; payload CRC-16. Sources in
//! KNOWLEDGE.md § Provenance.

use num_complex::Complex64;
use rustfft::{Fft, FftPlanner};
use sdr_core::Complex32;
use std::f64::consts::{PI, TAU};
use std::sync::Arc;

/// Consecutive upchirp windows on (about, ±2 for fractional offsets) the same bin that count as a preamble.
const DETECT: usize = 4;
/// Windows after detection in which the SFD downchirps must show up.
const MAX_SYNC_WINDOWS: u64 = 80;
/// Half-length of the fractional-delay filter.
const TAPS: i64 = 16;

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub payload: Vec<u8>,
    /// Coding rate 4/(4+cr), cr 1..=4.
    pub cr: u8,
    /// `None` when the header says the packet carries no CRC.
    pub crc_ok: Option<bool>,
    pub snr_db: f32,
    /// Mean power over the packet, dB full scale.
    pub rssi_db: f32,
    /// Carrier offset from the channel centre in FFT bins (bandwidth / 2^SF each).
    pub cfo_bins: f64,
}

#[derive(Clone, Copy)]
enum State {
    Search {
        pos: u64,
    },
    /// Preamble seen; `g0` is the first preamble window moved onto the chirp grid.
    Sync {
        g0: u64,
        resume: u64,
    },
    /// Header starts at `start + frac` samples; the CFO `cfo` (bins) is removed from every symbol.
    Packet {
        start: u64,
        frac: f64,
        cfo: f64,
    },
}

/// A sync search under way, kept while samples come in: the next window to look at, the preamble
/// windows so far and how many weak windows in a row.
#[derive(Default)]
struct SyncScan {
    g0: u64,
    next: u64,
    pre: Vec<(u64, f64, [Complex32; 3])>,
    weak: u32,
}

/// What a packet's header said (or the implicit-header setting), kept while the rest of the packet
/// comes in; `nibs` are the payload nibbles of the first block.
struct Header {
    start: u64,
    nibs: Vec<u8>,
    len: usize,
    cr: usize,
    has_crc: bool,
    blocks: usize,
    n_sym: usize,
    /// Signal and noise power summed over the header's symbols.
    sig: f64,
    noise: f64,
}

pub struct Receiver {
    sf: usize,
    n: usize,
    sync_word: u8,
    ldro: bool,
    fft: Arc<dyn Fft<f32>>,
    /// Base upchirp u[k] = exp(j2π(k²/2N - k/2)).
    up: Vec<Complex32>,
    buf: Vec<Complex32>,
    /// Absolute sample index of `buf[0]`.
    base: u64,
    state: State,
    /// Recent strong search windows: (position, bin).
    hist: Vec<(u64, usize)>,
    /// Bandwidth over carrier frequency, when the carrier is known: the transmitter's carrier and
    /// chip clock come from one crystal, so a carrier off by `cfo` bins means its symbols drift by
    /// `cfo × clock` chips each. 0: not known, no drift correction.
    pub clock: f64,
    /// Packets found (preamble and sync word), headers that failed their checksum, and preambles
    /// with another sync word (another LoRa network or preset): shows on-air reception even when
    /// nothing decodes.
    pub found: u64,
    pub bad_headers: u64,
    pub other_sync: u64,
    /// Search resumes no earlier than here (past a preamble already turned down).
    skip: u64,
    scan: SyncScan,
    header: Option<Header>,
    /// Implicit-header mode: (payload length, coding rate 1..=4, CRC present) for every frame.
    pub implicit: Option<(usize, usize, bool)>,
    /// Hard decisions (the peak bin only), to measure what the soft decisions gain.
    hard: bool,
}

/// Low data rate optimisation is mandatory when a symbol lasts longer than 16 ms.
pub fn ldro_needed(sf: u8, bw_hz: f64) -> bool {
    (1u64 << sf) as f64 / bw_hz > 0.016
}

impl Receiver {
    pub fn new(sf: u8, sync_word: u8, ldro: bool) -> Self {
        let n = 1usize << sf;
        let up = (0..n)
            .map(|k| {
                let k = k as f64;
                let ph = TAU * (k * k / (2.0 * n as f64) - k / 2.0);
                Complex32::new(ph.cos() as f32, ph.sin() as f32)
            })
            .collect();
        Self {
            sf: sf as usize,
            n,
            sync_word,
            ldro,
            fft: FftPlanner::new().plan_fft_forward(n),
            up,
            buf: Vec::new(),
            base: 0,
            state: State::Search { pos: 0 },
            hist: Vec::new(),
            clock: 0.0,
            found: 0,
            bad_headers: 0,
            other_sync: 0,
            skip: 0,
            scan: SyncScan::default(),
            header: None,
            implicit: None,
            hard: false,
        }
    }

    /// Feeds samples at the LoRa bandwidth; returns the frames completed by them.
    pub fn process(&mut self, x: &[Complex32]) -> Vec<Frame> {
        self.buf.extend_from_slice(x);
        let mut frames = Vec::new();
        while self.step(&mut frames) {}
        let anchor = match self.state {
            State::Search { pos } => self.hist.first().map_or(pos, |h| h.0),
            State::Sync { g0, .. } => g0,
            State::Packet { start, .. } => start,
        };
        let keep = anchor
            .saturating_sub(self.n as u64)
            .clamp(self.base, self.end());
        self.buf.drain(..(keep - self.base) as usize);
        self.base = keep;
        frames
    }

    fn end(&self) -> u64 {
        self.base + self.buf.len() as u64
    }

    fn signed(&self, k: usize) -> i64 {
        let k = k % self.n;
        if k > self.n / 2 {
            k as i64 - self.n as i64
        } else {
            k as i64
        }
    }

    fn dist(&self, a: usize, b: usize) -> usize {
        self.signed(a + self.n - b % self.n).unsigned_abs() as usize
    }

    /// Dechirped spectrum of the window starting `frac` (0..1) samples after `at`, with a tone of
    /// `tone` bins removed first.
    fn spectrum(&self, at: u64, frac: f64, tone: f64, down: bool) -> Vec<Complex32> {
        let i0 = (at - self.base) as usize;
        let x: Vec<Complex32> = if frac == 0.0 {
            self.buf[i0..i0 + self.n].to_vec()
        } else {
            // Fractional delay by windowed sinc: a timing error would put a phase step at the chirp's wrap.
            let h: Vec<f32> = (1 - TAPS..=TAPS)
                .map(|k| {
                    let x = k as f64 - frac;
                    let w = 0.42
                        + 0.5 * (PI * x / TAPS as f64).cos()
                        + 0.08 * (TAU * x / TAPS as f64).cos();
                    (if x == 0.0 {
                        1.0
                    } else {
                        (PI * x).sin() / (PI * x)
                    } * w) as f32
                })
                .collect();
            (0..self.n)
                .map(|i| {
                    self.buf[i0 + i + 1 - TAPS as usize..=i0 + i + TAPS as usize]
                        .iter()
                        .zip(&h)
                        .map(|(a, b)| a * b)
                        .sum()
                })
                .collect()
        };
        let mut v: Vec<Complex32> = x
            .iter()
            .zip(&self.up)
            .enumerate()
            .map(|(i, (x, u))| {
                let ph = -TAU * tone * i as f64 / self.n as f64;
                x * if down { *u } else { u.conj() }
                    * Complex32::new(ph.cos() as f32, ph.sin() as f32)
            })
            .collect();
        self.fft.process(&mut v);
        v
    }

    /// Fractional offset of a tone from bin `k` (Candan's estimator for a rectangular window).
    fn frac(&self, s: &[Complex32], k: usize) -> f64 {
        let n = self.n;
        let (a, b, c) = (s[(k + n - 1) % n], s[k], s[(k + 1) % n]);
        let d = b * 2.0 - a - c;
        if d.norm_sqr() == 0.0 {
            return 0.0;
        }
        let x = PI / n as f64;
        (x.tan() / x * ((a - c) / d).re as f64).clamp(-0.5, 0.5)
    }

    /// One state-machine step; false when it needs more samples.
    fn step(&mut self, frames: &mut Vec<Frame>) -> bool {
        let n = self.n as u64;
        match self.state {
            State::Search { pos } => {
                if pos + n > self.end() {
                    return false;
                }
                let s = self.spectrum(pos, 0.0, 0.0, false);
                let (k, p, tot) = peak(&s);
                let close = self.hist.last().is_some_and(|&(_, j)| self.dist(j, k) <= 2);
                if !strong(p, tot, self.n, 8.0) || !close {
                    self.hist.clear();
                }
                if strong(p, tot, self.n, 8.0) {
                    self.hist.push((pos, k));
                }
                self.state = State::Search { pos: pos + n };
                if self.hist.len() == DETECT {
                    // Move the window grid so the preamble lands on bin 0 (median bin, to shrug off a ±1 outlier).
                    let k0 = self.hist[0].1;
                    let mut rel: Vec<i64> = self
                        .hist
                        .iter()
                        .map(|h| self.signed(h.1 + self.n - k0))
                        .collect();
                    rel.sort_unstable();
                    let a = self
                        .signed((k0 as i64 + rel[DETECT / 2]).rem_euclid(self.n as i64) as usize);
                    let mut g0 = self.hist[0].0 as i64 - a;
                    if g0 < self.base as i64 {
                        g0 += n as i64; // stream start: skip the first (partial) preamble window
                    }
                    self.state = State::Sync {
                        g0: g0 as u64,
                        resume: pos + n,
                    };
                    self.hist.clear();
                }
                true
            }
            State::Sync { g0, resume } => match self.sync(g0) {
                None => false,
                Some(None) => {
                    self.state = State::Search { pos: resume.max(self.skip) };
                    true
                }
                Some(Some((start, frac, cfo))) => {
                    self.found += 1;
                    self.state = State::Packet { start, frac, cfo };
                    true
                }
            },
            State::Packet { start, frac, cfo } => {
                if start + 8 * n + TAPS as u64 > self.end() {
                    return false;
                }
                // The header once; then wait for the rest of the packet.
                if self.header.as_ref().is_none_or(|h| h.start != start) {
                    self.header = self.read_header(start, frac, cfo);
                    if self.header.is_none() {
                        self.bad_headers += 1;
                        self.state = State::Search { pos: start };
                        return true;
                    }
                }
                let h = self.header.as_ref().expect("read above");
                let Some((frame, n_sym)) = self.packet(frac, cfo, h) else {
                    return false;
                };
                self.header = None;
                frames.push(frame);
                self.state = State::Search {
                    pos: start + n_sym as u64 * n,
                };
                true
            }
        }
    }

    /// Finds the SFD after a detected preamble and estimates the offsets.
    /// None: need more samples; Some(None): not a packet; Some(Some((header start, fraction, cfo))).
    #[allow(clippy::type_complexity)]
    fn sync(&mut self, g0: u64) -> Option<Option<(u64, f64, f64)>> {
        let (n, nf) = (self.n as u64, self.n as f64);
        // Preamble windows: (index, fractional bin, spectrum at bins -1, 0, 1); carried over from
        // the last call while it waited for samples.
        let mut scan = std::mem::take(&mut self.scan);
        if scan.g0 != g0 {
            scan = SyncScan { g0, ..SyncScan::default() };
        }
        let mut found = None;
        for k in scan.next..MAX_SYNC_WINDOWS {
            let w = g0 + k * n;
            if w + n > self.end() {
                scan.next = k;
                self.scan = scan;
                return None;
            }
            let su = self.spectrum(w, 0.0, 0.0, false);
            let sd = self.spectrum(w, 0.0, 0.0, true);
            let (ku, pu, tu) = peak(&su);
            let (kd, pd, td) = peak(&sd);
            if k >= 2 && pd > pu && strong(pd, td, self.n, 8.0) {
                found = Some((k, self.signed(kd) as f64 + self.frac(&sd, kd)));
                break;
            }
            scan.weak = if strong(pu, tu, self.n, 4.0) || strong(pd, td, self.n, 4.0) {
                0
            } else {
                scan.weak + 1
            };
            if scan.weak >= 3 {
                return Some(None);
            }
            let ks = self.signed(ku);
            if ks.abs() <= 1 {
                scan.pre.push((
                    k,
                    ks as f64 + self.frac(&su, ku),
                    [su[self.n - 1], su[0], su[1]],
                ));
            }
        }
        let Some((kw, b)) = found else {
            return Some(None);
        };
        let mut pre = scan.pre;
        // Keep windows clear of the sync word (the grid may be up to half a symbol off).
        pre.retain(|p| p.0 + 4 <= kw);
        if pre.len() < 2 {
            return Some(None);
        }
        // Upchirp windows peak at e = d + f, downchirps at b = f - d (d: grid offset, f: CFO).
        let e = pre.iter().map(|p| p.1).sum::<f64>() / pre.len() as f64;
        let r = (e.round() + 1.0).clamp(0.0, 2.0) as usize;
        // The CFO turns the phase of the same bin by 2πf per window: that gives frac(f) precisely.
        let rot: Complex64 = pre
            .windows(2)
            .filter(|w| w[1].0 == w[0].0 + 1)
            .map(|w| {
                let (a, b) = (w[1].2[r], w[0].2[r]);
                Complex64::new(a.re as f64, a.im as f64) * Complex64::new(b.re as f64, -b.im as f64)
            })
            .sum();
        let f_frac = rot.arg() / TAU;
        // With a drifting clock the grid offset grows by `slope` chips a window: `e` holds it at
        // the preamble's middle `km`, `b` at the down-chirp `kw`; carry it forward to each.
        let km = pre.iter().map(|p| p.0 as f64).sum::<f64>() / pre.len() as f64;
        let rough = f_frac + ((e + b) / 2.0 - f_frac).round();
        let slope = rough * self.clock;
        let f = f_frac + ((e + b) / 2.0 + slope * (kw as f64 - km) / 2.0 - f_frac).round();
        let slope = f * self.clock;
        let d = e - f + slope * (kw as f64 - km);
        let down1 = (g0 + kw * n) as f64 - d;
        let sym = |at: f64| peak(&self.spectrum(at.floor() as u64, at - at.floor(), f, false)).0;
        let sw = self.sync_word as usize;
        if self.dist(sym(down1 - 2.0 * nf), (sw >> 4) * 8) > 2
            || self.dist(sym(down1 - nf), (sw & 0xF) * 8) > 2
        {
            self.other_sync += 1;
            self.skip = down1 as u64; // its other preamble windows would count it again
            return Some(None);
        }
        let x = down1 + 2.25 * nf - 2.25 * slope;
        Some(Some((x.floor() as u64, x - x.floor(), f)))
    }

    /// Symbol `i` of the packet whose header starts at `start + frac`: (bit LLRs, signal power,
    /// noise power); `reduced` for a reduced-rate symbol.
    fn symbol(&self, start: u64, frac: f64, cfo: f64, i: usize, reduced: bool) -> (Vec<f32>, f64, f64) {
        let (n, nu) = (self.n as i64, self.n);
        // A fast transmitter clock (positive offset) brings each symbol that share of a symbol early.
        let at = frac - cfo * self.clock * i as f64;
        let whole = at.floor();
        let s = self.spectrum((start as i64 + i as i64 * n + whole as i64) as u64, at - whole, cfo, false);
        let (k, p, tot) = peak(&s);
        let nb = (tot - p) / (nu - 1) as f32;
        (self.llrs(&s, k, reduced), (p - nb) as f64, (nb * nu as f32) as f64)
    }

    /// Max-log bit LLRs (positive: bit 1, most significant first) from the dechirped spectrum: the
    /// strongest bin whose demapped value has the bit set against the strongest without. The
    /// magnitude stands in for the noncoherent likelihood ln I0(2√Es·|X|/N0), nearly linear in |X|
    /// at the SNRs where frames decode; its scale is the same over a packet, so it cannot change
    /// the codeword decision.
    fn llrs(&self, s: &[Complex32], k: usize, reduced: bool) -> Vec<f32> {
        let (nu, bits) = (self.n, if reduced { self.sf - 2 } else { self.sf });
        let value = |b: usize| if reduced { reduced_value(b, nu) } else { gray((b + nu - 1) % nu) };
        let bit = |v: usize, j: usize| (v >> (bits - 1 - j)) & 1;
        if self.hard {
            let v = value(k);
            return (0..bits).map(|j| bit(v, j) as f32 * 2.0 - 1.0).collect();
        }
        let mut best = vec![[0f32; 2]; bits];
        for (b, c) in s.iter().enumerate() {
            let (m, v) = (c.norm(), value(b));
            for (j, x) in best.iter_mut().enumerate() {
                let x = &mut x[bit(v, j)];
                *x = x.max(m);
            }
        }
        best.iter().map(|x| x[1] - x[0]).collect()
    }

    /// Demodulates the first block and checks the explicit header (or takes the implicit-header
    /// setting); None: bad header.
    fn read_header(&self, start: u64, frac: f64, cfo: f64) -> Option<Header> {
        let sf = self.sf;
        let (mut sig, mut noise) = (0.0, 0.0);
        let hdr: Vec<Vec<f32>> = (0..8)
            .map(|i| {
                let (l, s, z) = self.symbol(start, frac, cfo, i, true);
                (sig, noise) = (sig + s, noise + z);
                l
            })
            .collect();
        let mut nibs: Vec<u8> = deinterleave(&hdr, sf - 2)
            .iter()
            .map(|c| hamming_decode(c, 4))
            .collect();
        let (len, cr, has_crc) = match self.implicit {
            Some(h) => h,
            None => {
                let len = (nibs[0] << 4 | nibs[1]) as usize;
                let cr = (nibs[2] >> 1) as usize;
                if header_checksum(nibs[0], nibs[1], nibs[2]) != (nibs[3] & 1) << 4 | nibs[4]
                    || !(1..=4).contains(&cr)
                    || len == 0
                {
                    return None;
                }
                let has_crc = nibs[2] & 1 == 1;
                nibs.drain(..5);
                (len, cr, has_crc)
            }
        };
        let sf_app = if self.ldro { sf - 2 } else { sf };
        let total = 2 * (len + 2 * has_crc as usize);
        let blocks = total.saturating_sub(nibs.len()).div_ceil(sf_app);
        let n_sym = 8 + blocks * (4 + cr);
        Some(Header { start, nibs, len, cr, has_crc, blocks, n_sym, sig, noise })
    }

    /// The payload after header `h`, once all its symbols are buffered (None: need more samples).
    fn packet(&self, frac: f64, cfo: f64, h: &Header) -> Option<(Frame, usize)> {
        let (n, nu, start, cr, len, n_sym) = (self.n as u64, self.n, h.start, h.cr, h.len, h.n_sym);
        let drift = -cfo * self.clock;
        if start + n_sym as u64 * n + TAPS as u64 + (drift.abs() * n_sym as f64).ceil() as u64 > self.end() {
            return None;
        }
        let sf_app = if self.ldro { self.sf - 2 } else { self.sf };
        let (mut sig, mut noise) = (h.sig, h.noise);
        let mut nibbles = h.nibs.clone();
        for blk in 0..h.blocks {
            let syms: Vec<Vec<f32>> = (0..4 + cr)
                .map(|i| {
                    let (l, s, z) = self.symbol(start, frac, cfo, 8 + blk * (4 + cr) + i, self.ldro);
                    (sig, noise) = (sig + s, noise + z);
                    l
                })
                .collect();
            nibbles.extend(deinterleave(&syms, sf_app).iter().map(|c| hamming_decode(c, cr)));
        }
        let bytes: Vec<u8> = nibbles
            .chunks(2)
            .map(|c| c[0] | c.get(1).copied().unwrap_or(0) << 4)
            .collect();
        let payload: Vec<u8> = bytes[..len]
            .iter()
            .zip(whitening())
            .map(|(a, w)| a ^ w)
            .collect();
        let crc_ok = h
            .has_crc
            .then(|| u16::from_le_bytes([bytes[len], bytes[len + 1]]) == payload_crc(&payload));
        let i0 = (start - self.base) as usize;
        let span = &self.buf[i0..i0 + n_sym * nu];
        let power = span.iter().map(|c| c.norm_sqr() as f64).sum::<f64>() / span.len() as f64;
        let db = |x: f64| (10.0 * x.max(1e-20).log10()) as f32;
        Some((
            Frame {
                payload,
                cr: cr as u8,
                crc_ok,
                snr_db: db(sig.max(0.0) / noise.max(1e-20)),
                rssi_db: db(power),
                cfo_bins: cfo,
            },
            n_sym,
        ))
    }
}

/// A reduced-rate symbol (header, or payload with low data rate optimisation) from its bin.
fn reduced_value(b: usize, nu: usize) -> usize {
    gray(((b + 1) % nu) >> 2)
}

/// (bin, power, total power) of the strongest bin.
fn peak(s: &[Complex32]) -> (usize, f32, f32) {
    let mut best = (0, 0.0);
    let mut tot = 0.0;
    for (i, c) in s.iter().enumerate() {
        let p = c.norm_sqr();
        tot += p;
        if p > best.1 {
            best = (i, p);
        }
    }
    (best.0, best.1, tot)
}

/// Peak at least `ratio` times the mean of the other bins.
fn strong(p: f32, tot: f32, n: usize, ratio: f32) -> bool {
    p > ratio * (tot - p) / (n - 1) as f32
}

pub(crate) fn gray(x: usize) -> usize {
    x ^ (x >> 1)
}

/// Codeword bits, first transmitted bit first (most significant): d0 d1 d2 d3 then parity.
/// CR 4/5 uses a single even parity bit; 4/6..4/8 are a punctured/extended Hamming(7,4).
pub(crate) fn hamming_encode(nib: u8, cr: usize) -> u8 {
    let d = |i: u8| (nib >> i) & 1;
    let (d0, d1, d2, d3) = (d(0), d(1), d(2), d(3));
    let p0 = if cr == 1 {
        d0 ^ d1 ^ d2 ^ d3
    } else {
        d0 ^ d1 ^ d2
    };
    let bits = [d0, d1, d2, d3, p0, d1 ^ d2 ^ d3, d0 ^ d1 ^ d3, d0 ^ d2 ^ d3];
    bits[..4 + cr].iter().fold(0, |a, b| (a << 1) | b)
}

/// Soft maximum likelihood over the 16 codewords: the nibble whose codeword agrees best with the
/// bit LLRs (first transmitted bit first). Even 4/5 and 4/6, which cannot correct a hard error,
/// gain from it: a failed parity flips the least reliable bit.
pub(crate) fn hamming_decode(llr: &[f32], cr: usize) -> u8 {
    let score = |v: u8| -> f32 {
        let cw = hamming_encode(v, cr);
        llr.iter()
            .enumerate()
            .map(|(i, l)| if (cw >> (3 + cr - i)) & 1 == 1 { *l } else { -*l })
            .sum()
    };
    (0..16).max_by(|&a, &b| score(a).total_cmp(&score(b))).unwrap()
}

/// Symbol `i` bit `j` (MSB first) carries bit `i` of codeword `(i - j - 1) mod sf_app`: the
/// codewords' bit LLRs from the symbols'.
pub(crate) fn deinterleave(syms: &[Vec<f32>], sf_app: usize) -> Vec<Vec<f32>> {
    let mut cw = vec![vec![0.0; syms.len()]; sf_app];
    for (i, s) in syms.iter().enumerate() {
        for (j, l) in s.iter().enumerate() {
            cw[(i + 2 * sf_app - j - 1) % sf_app][i] = *l;
        }
    }
    cw
}

/// Payload whitening sequence: LFSR x^8+x^6+x^5+x^4+1 from 0xFF.
pub(crate) fn whitening() -> impl Iterator<Item = u8> {
    let mut w = 0xFFu8;
    std::iter::repeat_with(move || {
        let o = w;
        w = (w << 1) | ((w & 0xB8).count_ones() as u8 & 1);
        o
    })
}

/// Explicit-header checksum over the first three nibbles.
pub(crate) fn header_checksum(n0: u8, n1: u8, n2: u8) -> u8 {
    let b = |x: u8, i: u8| (x >> i) & 1;
    let c4 = b(n0, 3) ^ b(n0, 2) ^ b(n0, 1) ^ b(n0, 0);
    let c3 = b(n0, 3) ^ b(n1, 3) ^ b(n1, 2) ^ b(n1, 1) ^ b(n2, 0);
    let c2 = b(n0, 2) ^ b(n1, 3) ^ b(n1, 0) ^ b(n2, 3) ^ b(n2, 1);
    let c1 = b(n0, 1) ^ b(n1, 2) ^ b(n1, 0) ^ b(n2, 2) ^ b(n2, 1) ^ b(n2, 0);
    let c0 = b(n0, 0) ^ b(n1, 1) ^ b(n2, 3) ^ b(n2, 2) ^ b(n2, 1) ^ b(n2, 0);
    c4 << 4 | c3 << 3 | c2 << 2 | c1 << 1 | c0
}

/// CRC-16/CCITT (poly 0x1021, init 0) over all but the last two payload bytes, XORed with those two.
pub(crate) fn payload_crc(p: &[u8]) -> u16 {
    let crc = |d: &[u8]| sdr_dsp::crc::crc16(d, 0x1021, 0);
    match p.len() {
        0 | 1 => crc(p),
        k => crc(&p[..k - 2]) ^ p[k - 1] as u16 ^ (p[k - 2] as u16) << 8,
    }
}

/// Transmitter written from the same description as the receiver, for tests and the demo radio.
pub mod synth {
    use super::*;

    pub struct Tx {
        pub sf: u8,
        pub cr: u8,
        pub bw: f64,
        pub sync_word: u8,
        pub preamble: usize,
        pub crc: bool,
    }

    fn gray_inv(mut v: usize) -> usize {
        let mut x = v;
        while v > 1 {
            v >>= 1;
            x ^= v;
        }
        x
    }

    fn interleave(cw: &[u8], cr_app: usize) -> Vec<u16> {
        let sf_app = cw.len();
        (0..cr_app)
            .map(|i| {
                (0..sf_app).fold(0u16, |a, j| {
                    (a << 1)
                        | ((cw[(i + 2 * sf_app - j - 1) % sf_app] >> (cr_app - 1 - i)) & 1) as u16
                })
            })
            .collect()
    }

    impl Tx {
        /// Header and payload symbols (FFT bins).
        pub fn symbols(&self, payload: &[u8]) -> Vec<usize> {
            self.encode(payload, false)
        }

        /// As [`Tx::symbols`]; `implicit`: no header, the first block carries payload instead.
        pub fn encode(&self, payload: &[u8], implicit: bool) -> Vec<usize> {
            let (sf, cr, n) = (self.sf as usize, self.cr as usize, 1usize << self.sf);
            let ldro = ldro_needed(self.sf, self.bw);
            let mut data: Vec<u8> = payload
                .iter()
                .zip(whitening())
                .map(|(a, w)| a ^ w)
                .collect();
            if self.crc {
                data.extend(payload_crc(payload).to_le_bytes());
            }
            let mut nibs: Vec<u8> = data.iter().flat_map(|b| [b & 0xF, b >> 4]).collect();
            let len = payload.len() as u8;
            let n2 = (self.cr << 1) | self.crc as u8;
            let chk = header_checksum(len >> 4, len & 0xF, n2);
            let mut first = if implicit { Vec::new() } else { vec![len >> 4, len & 0xF, n2, chk >> 4, chk & 0xF] };
            let take = nibs.len().min(sf - 2 - first.len());
            first.extend(nibs.drain(..take));
            first.resize(sf - 2, 0);
            let reduced = |v: u16| (4 * gray_inv(v as usize) + 1) % n;
            let mut out: Vec<usize> = interleave(
                &first
                    .iter()
                    .map(|x| hamming_encode(*x, 4))
                    .collect::<Vec<_>>(),
                8,
            )
            .into_iter()
            .map(reduced)
            .collect();
            let sf_app = if ldro { sf - 2 } else { sf };
            for chunk in nibs.chunks(sf_app) {
                let mut c: Vec<u8> = chunk.iter().map(|x| hamming_encode(*x, cr)).collect();
                c.resize(sf_app, hamming_encode(0, cr));
                out.extend(interleave(&c, 4 + cr).into_iter().map(|v| {
                    if ldro {
                        reduced(v)
                    } else {
                        (gray_inv(v as usize) + 1) % n
                    }
                }));
            }
            out
        }

        /// Continuous-phase baseband at `fs`, starting `lead_s` in, with a carrier offset and AWGN
        /// (SNR measured in the LoRa bandwidth, signal power 1).
        #[allow(clippy::too_many_arguments)]
        pub fn iq(&self, payload: &[u8], fs: f64, cfo_hz: f64, lead_s: f64, tail_s: f64, snr_db: f64, seed: u64) -> Vec<Complex32> {
            self.iq_clock(payload, fs, cfo_hz, 0.0, lead_s, tail_s, snr_db, seed)
        }

        /// As [`Tx::iq`], from a transmitter whose clock runs `ppm` fast: its chips come that much
        /// quicker (its carrier is off by the same share; pass that as `cfo_hz`).
        #[allow(clippy::too_many_arguments)]
        pub fn iq_clock(
            &self,
            payload: &[u8],
            fs: f64,
            cfo_hz: f64,
            ppm: f64,
            lead_s: f64,
            tail_s: f64,
            snr_db: f64,
            seed: u64,
        ) -> Vec<Complex32> {
            self.iq_symbols(&self.symbols(payload), fs, cfo_hz, ppm, lead_s, tail_s, snr_db, seed)
        }

        /// As [`Tx::iq_clock`], for the given header and payload symbols.
        #[allow(clippy::too_many_arguments)]
        pub fn iq_symbols(
            &self,
            symbols: &[usize],
            fs: f64,
            cfo_hz: f64,
            ppm: f64,
            lead_s: f64,
            tail_s: f64,
            snr_db: f64,
            seed: u64,
        ) -> Vec<Complex32> {
            let chip_rate = self.bw * (1.0 + ppm * 1e-6);
            let nf = (1u64 << self.sf) as f64;
            // (start chip, length in chips, Some(symbol) for an upchirp / None for a downchirp)
            let mut segs: Vec<(f64, f64, Option<usize>)> = Vec::new();
            let mut at = 0.0;
            let mut push = |len: f64, s: Option<usize>| {
                segs.push((at, len, s));
                at += len;
            };
            for _ in 0..self.preamble {
                push(nf, Some(0));
            }
            push(nf, Some((self.sync_word as usize >> 4) * 8));
            push(nf, Some((self.sync_word as usize & 0xF) * 8));
            push(2.25 * nf, None);
            for &s in symbols {
                push(nf, Some(s));
            }
            let dur = at / chip_rate;
            let total = ((lead_s + dur + tail_s) * fs) as usize;
            let sigma = (fs / self.bw / 10f64.powf(snr_db / 10.0) / 2.0).sqrt();
            let mut rng = seed.max(1);
            let mut uniform = move || {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                ((rng >> 11) as f64 + 0.5) / (1u64 << 53) as f64
            };
            let mut seg = 0;
            (0..total)
                .map(|k| {
                    let t = k as f64 / fs - lead_s;
                    let mut x = Complex32::default();
                    if t >= 0.0 && t < dur {
                        let tau = t * chip_rate;
                        while tau >= segs[seg].0 + segs[seg].1 {
                            seg += 1;
                        }
                        // Exact phase (cycles) since the segment start; every segment ends on a whole cycle.
                        let l = tau - segs[seg].0;
                        let cycles = match segs[seg].2 {
                            Some(s) => {
                                (s as f64 * l + l * l / 2.0) / nf
                                    - l / 2.0
                                    - (l - (nf - s as f64)).max(0.0)
                            }
                            None => {
                                let r = l % nf;
                                r / 2.0 - r * r / (2.0 * nf)
                            }
                        };
                        let ph = TAU * ((cycles + cfo_hz * t) % 1.0);
                        x = Complex32::new(ph.cos() as f32, ph.sin() as f32);
                    }
                    let (u1, u2) = (uniform(), uniform());
                    let r = sigma * (-2.0 * u1.ln()).sqrt();
                    x + Complex32::new((r * (TAU * u2).cos()) as f32, (r * (TAU * u2).sin()) as f32)
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coding_round_trips() {
        for cr in 1..=4 {
            for v in 0..16 {
                let cw = hamming_encode(v, cr);
                // Hard bits as ±1 LLRs, first transmitted first.
                let hard = |cw: u8| -> Vec<f32> { (0..4 + cr).map(|i| ((cw >> (3 + cr - i)) & 1) as f32 * 2.0 - 1.0).collect() };
                assert_eq!(hamming_decode(&hard(cw), cr), v);
                if cr >= 3 {
                    for bit in 0..4 + cr {
                        assert_eq!(
                            hamming_decode(&hard(cw ^ (1 << bit)), cr),
                            v,
                            "cr {cr} v {v} bit {bit}"
                        );
                    }
                }
                // A soft decision keeps 4/5 and 4/6 too: the flipped bit is the least reliable.
                let mut l = hard(cw ^ 1);
                l[3 + cr] *= 0.2;
                assert_eq!(hamming_decode(&l, cr), v, "soft cr {cr} v {v}");
            }
        }
        // Known start of the whitening sequence.
        assert_eq!(
            whitening().take(8).collect::<Vec<_>>(),
            [0xFF, 0xFE, 0xFC, 0xF8, 0xF0, 0xE1, 0xC2, 0x85]
        );
    }

    #[test]
    fn fractional_bin_estimate() {
        let mut rx = Receiver::new(8, 0x12, false);
        let n = rx.n;
        rx.buf = (0..n)
            .map(|i| {
                rx.up[i] * Complex32::from_polar(1.0, (TAU * 10.3 * i as f64 / n as f64) as f32)
            })
            .collect();
        let s = rx.spectrum(0, 0.0, 0.0, false);
        let (k, ..) = peak(&s);
        assert_eq!(k, 10);
        assert!((rx.frac(&s, k) - 0.3).abs() < 0.02, "{}", rx.frac(&s, k));
    }

    fn tx(sf: u8, cr: u8) -> synth::Tx {
        synth::Tx { sf, cr, bw: 125e3, sync_word: 0x12, preamble: 8, crc: true }
    }

    fn decoded(mut rx: Receiver, iq: &[Complex32], payload: &[u8]) -> bool {
        rx.process(iq).iter().any(|f| f.crc_ok == Some(true) && f.payload == payload)
    }

    /// The same noisy frames through hard and soft decisions, at known timing so that only the
    /// demodulation differs (the preamble search gives up first at these SNRs): the soft path
    /// reaches the same success rate at least 1 dB lower.
    #[test]
    fn soft_decisions_gain() {
        let (sf, payload) = (8u8, b"soft decision test");
        let t = tx(sf, 4);
        let start = ((t.preamble as f64 + 4.25) * (1u64 << sf) as f64) as u64;
        let rate = |snr: f64, hard: bool| {
            (0..32u64)
                .filter(|&seed| {
                    let rx = Receiver { hard, buf: t.iq(payload, t.bw, 0.0, 0.0, 0.01, snr, seed + 1), ..Receiver::new(sf, 0x12, false) };
                    rx.read_header(start, 0.0, 0.0)
                        .and_then(|h| rx.packet(0.0, 0.0, &h))
                        .is_some_and(|(f, _)| f.crc_ok == Some(true) && f.payload == payload)
                })
                .count()
        };
        let snrs: Vec<f64> = (0..14).map(|i| -16.0 + 0.5 * i as f64).collect();
        let (soft, hard): (Vec<usize>, Vec<usize>) = snrs.iter().map(|&s| (rate(s, false), rate(s, true))).unzip();
        // Lowest SNR from which on at least 24 of 32 decode.
        let threshold = |r: &[usize]| snrs[r.iter().rposition(|&k| k < 24).map_or(0, |i| i + 1).min(snrs.len() - 1)];
        let (ts, th) = (threshold(&soft), threshold(&hard));
        assert!(ts <= th - 1.0, "soft {ts} dB, hard {th} dB: {snrs:?} soft {soft:?} hard {hard:?}");
        eprintln!("24/32 decoded: soft {ts} dB, hard {th} dB; soft {soft:?} hard {hard:?}");
    }

    /// An implicit-header frame (no header, payload from the first block on) decodes with the
    /// setting, and not without it.
    #[test]
    fn implicit_header_round_trip() {
        for (sf, cr) in [(7u8, 1u8), (9, 3), (12, 4)] {
            let payload: Vec<u8> = (0..23).map(|i| (i * 29 + sf as usize) as u8).collect();
            let t = tx(sf, cr);
            let iq = t.iq_symbols(&t.encode(&payload, true), t.bw, -1_200.0, 0.0, 0.01, 0.05, 0.0, sf as u64);
            let rx = Receiver { implicit: Some((payload.len(), cr as usize, true)), ..Receiver::new(sf, 0x12, sf == 12) };
            assert!(decoded(rx, &iq, &payload), "SF{sf} CR4/{}", 4 + cr);
            assert!(!decoded(Receiver::new(sf, 0x12, sf == 12), &iq, &payload), "SF{sf} without the setting");
        }
    }
}
