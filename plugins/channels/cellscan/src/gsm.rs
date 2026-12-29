//! GSM downlink, C0 timeslot 0 only: FCCH (frequency offset), SCH (BSIC, frame number) and the
//! BCCH blocks of frames 2–5 of the 51-multiframe (System Information 3/4). Written from
//! 3GPP TS 45.002 (bursts, multiframe), 45.003 (coding), 45.004 (GMSK) and 44.018 (SI messages).

use num_complex::Complex32;
use std::f64::consts::TAU;

pub const SYMBOL_RATE: f64 = 1_625_000.0 / 6.0;
/// The FCCH tone above the carrier: all-zero bits make GMSK a steady +1/4 symbol rate.
pub const FCCH_HZ: f64 = SYMBOL_RATE / 4.0;
/// Working rate: 2 samples per symbol.
pub const RATE: f64 = SYMBOL_RATE * 2.0;
/// Symbols per TDMA frame (8 timeslots of 156.25).
pub const FRAME: usize = 1250;

const fn bits<const N: usize>(s: &str) -> [u8; N] {
    let b = s.as_bytes();
    assert!(b.len() == N);
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        out[i] = b[i] - b'0';
        i += 1;
    }
    out
}

/// Extended training sequence of the SCH (TS 45.002 §5.2.5).
pub const SCH_TRAINING: [u8; 64] = bits("1011100101100010000001000000111100101101010001010111011000011011");

/// Normal-burst training sequences, TSC 0–7 (TS 45.002 §5.2.3); BCCH uses TSC = BCC.
pub const TSC: [[u8; 26]; 8] = [
    bits("00100101110000100010010111"),
    bits("00101101110111100010110111"),
    bits("01000011101110100100001110"),
    bits("01000111101101000100011110"),
    bits("00011010111001000001101011"),
    bits("01001110101100000100111010"),
    bits("10100111110110001010011111"),
    bits("11101111000100101110111100"),
];

/// Fire code (D^23+1)(D^17+D^3+1) of the control channels (TS 45.003 §4.1.2).
const FIRE: u64 = 1 << 40 | 1 << 26 | 1 << 23 | 1 << 17 | 1 << 3 | 1;
/// SCH parity D^10+D^8+D^6+D^5+D^4+D^2+1 (TS 45.003 §4.7).
const SCH_POLY: u64 = 0x575;

/// Remainder of the polynomial `bits` (first bit = highest power) modulo `poly` of degree `deg`.
fn rem(bits: impl IntoIterator<Item = u8>, poly: u64, deg: u32) -> u64 {
    let mut r = 0u64;
    for b in bits {
        r = r << 1 | b as u64;
        if r >> deg & 1 == 1 {
            r ^= poly;
        }
    }
    r
}

/// Parity bits p(0..deg): the remainder of d·D^deg, inverted (the spec's remainder is all ones).
fn parity(d: &[u8], poly: u64, deg: u32) -> Vec<u8> {
    let r = !rem(d.iter().copied().chain(std::iter::repeat_n(0, deg as usize)), poly, deg);
    (0..deg).rev().map(|i| (r >> i & 1) as u8).collect()
}

fn parity_ok(dp: &[u8], poly: u64, deg: u32) -> bool {
    rem(dp.iter().copied(), poly, deg) == (1 << deg) - 1
}

/// Rate 1/2, K=5 code G0 = 1+D^3+D^4, G1 = 1+D+D^3+D^4 (TS 45.003 §4.1.3).
pub fn conv_encode(u: &[u8]) -> Vec<u8> {
    let mut s = 0u8; // bit i = u(k-1-i)
    let mut out = Vec::with_capacity(u.len() * 2);
    for &b in u {
        out.push(b ^ (s >> 2 & 1) ^ (s >> 3 & 1));
        out.push(b ^ (s & 1) ^ (s >> 2 & 1) ^ (s >> 3 & 1));
        s = (s << 1 | b) & 0xF;
    }
    out
}

/// Soft-decision Viterbi for [`conv_encode`], ending in state 0 (tail bits). `soft` > 0 means 0.
pub fn viterbi(soft: &[f32]) -> Vec<u8> {
    let mut t = sdr_dsp::viterbi::Trellis::newest_low(5, |s, bit| {
        let (s, bit) = (s as u8, bit as u8);
        let c0 = bit ^ (s >> 2 & 1) ^ (s >> 3 & 1);
        let c1 = bit ^ (s & 1) ^ (s >> 2 & 1) ^ (s >> 3 & 1);
        c0 | c1 << 1
    });
    t.start_at(0);
    let mut bm = [0f32; 4];
    for pair in soft.as_chunks::<2>().0 {
        sdr_dsp::viterbi::Trellis::branch_metrics(pair, &mut bm);
        t.step(&bm);
    }
    let mut out = Vec::new();
    t.traceback(0, 0, &mut out);
    out
}

/// SCH contents (TS 44.018 §9.1.30): BSIC and the reduced frame number T1, T2, T3'.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sch {
    pub bsic: u8,
    pub t1: u16,
    pub t2: u8,
    pub t3p: u8,
}

impl Sch {
    pub fn from_fn(bsic: u8, fn_: u32) -> Self {
        let t3 = fn_ % 51;
        Self { bsic, t1: (fn_ / 1326 % 2048) as u16, t2: (fn_ % 26) as u8, t3p: (t3.saturating_sub(1) / 10) as u8 }
    }

    /// TDMA frame number of the frame carrying this SCH.
    pub fn frame_number(&self) -> u32 {
        let t3 = 10 * self.t3p as i32 + 1;
        (51 * (t3 - self.t2 as i32).rem_euclid(26) + t3) as u32 + 1326 * self.t1 as u32
    }

    /// The 25 information bits d(0..24): the SCH information octets sent bit 1 first.
    fn bits(&self) -> [u8; 25] {
        let (t1, t2, t3p, bsic) = (self.t1 as u32, self.t2 as u32, self.t3p as u32, self.bsic as u32);
        let mut d = [0u8; 25];
        d[0] = (t1 >> 9 & 1) as u8;
        d[1] = (t1 >> 10 & 1) as u8;
        for i in 0..6 {
            d[2 + i] = (bsic >> i & 1) as u8;
        }
        for i in 0..8 {
            d[8 + i] = (t1 >> (1 + i) & 1) as u8;
        }
        d[16] = (t3p >> 1 & 1) as u8;
        d[17] = (t3p >> 2 & 1) as u8;
        for i in 0..5 {
            d[18 + i] = (t2 >> i & 1) as u8;
        }
        d[23] = (t1 & 1) as u8;
        d[24] = (t3p & 1) as u8;
        d
    }

    fn from_bits(d: &[u8]) -> Self {
        let f = |idx: &[usize]| idx.iter().fold(0u32, |a, &i| a << 1 | d[i] as u32);
        Self {
            bsic: f(&[7, 6, 5, 4, 3, 2]) as u8,
            t1: f(&[1, 0, 15, 14, 13, 12, 11, 10, 9, 8, 23]) as u16,
            t2: f(&[22, 21, 20, 19, 18]) as u8,
            t3p: f(&[17, 16, 24]) as u8,
        }
    }
}

/// The 78 coded SCH bits (TS 45.003 §4.7).
pub fn sch_encode(s: &Sch) -> Vec<u8> {
    let d = s.bits();
    let mut u = d.to_vec();
    u.extend(parity(&d, SCH_POLY, 10));
    u.extend([0; 4]);
    conv_encode(&u)
}

pub fn sch_decode(soft: &[f32]) -> Option<Sch> {
    let u = viterbi(soft);
    parity_ok(&u[..35], SCH_POLY, 10).then(|| Sch::from_bits(&u))
}

/// Coded bit k → (burst, position) (TS 45.003 §4.1.4, block-diagonal over 4 bursts).
fn interleave(k: usize) -> (usize, usize) {
    (k % 4, 2 * (49 * k % 57) + (k % 8) / 4)
}

/// One 23-octet control block → the 114 data bits of each of its 4 bursts (TS 45.003 §4.1).
pub fn block_encode(msg: &[u8; 23]) -> [[u8; 114]; 4] {
    let d: Vec<u8> = (0..184).map(|k| msg[k / 8] >> (k % 8) & 1).collect();
    let mut u = d.clone();
    u.extend(parity(&d, FIRE, 40));
    u.extend([0; 4]);
    let c = conv_encode(&u);
    let mut b = [[0u8; 114]; 4];
    for (k, &bit) in c.iter().enumerate() {
        let (n, j) = interleave(k);
        b[n][j] = bit;
    }
    b
}

/// Soft burst data (> 0 means 0) → the block, if the fire code checks.
pub fn block_decode(soft: &[[f32; 114]; 4]) -> Option<[u8; 23]> {
    let c: Vec<f32> = (0..456)
        .map(|k| {
            let (n, j) = interleave(k);
            soft[n][j]
        })
        .collect();
    let u = viterbi(&c);
    // shortcut: no fire-code error correction, only detection; add burst-error trapping if weak cells matter.
    parity_ok(&u[..224], FIRE, 40).then(|| std::array::from_fn(|i| (0..8).fold(0, |a, b| a | u[i * 8 + b] << b)))
}

/// Location and cell identity from System Information 3 or 4 (TS 44.018 §9.1.35/36, 24.008 §10.5.1.3).
#[derive(Clone, Debug, PartialEq)]
pub struct SysInfo {
    pub mcc: String,
    pub mnc: String,
    pub lac: u16,
    /// Only in SI3.
    pub cid: Option<u16>,
}

pub fn parse_si(m: &[u8; 23]) -> Option<SysInfo> {
    if m[1] & 0x0F != 0x06 {
        return None;
    }
    let (lai, cid) = match m[2] {
        0x1B => (&m[5..10], Some(u16::from_be_bytes([m[3], m[4]]))),
        0x1C => (&m[3..8], None),
        _ => return None,
    };
    let digits = |ds: &[u8]| ds.iter().all(|&d| d <= 9).then(|| ds.iter().map(|d| (b'0' + d) as char).collect::<String>());
    let mcc = digits(&[lai[0] & 0xF, lai[0] >> 4, lai[1] & 0xF])?;
    let mnc = if lai[1] >> 4 == 0xF { digits(&[lai[2] & 0xF, lai[2] >> 4])? } else { digits(&[lai[2] & 0xF, lai[2] >> 4, lai[1] >> 4])? };
    Some(SysInfo { mcc, mnc, lac: u16::from_be_bytes([lai[3], lai[4]]), cid })
}

/// What a CCCH downlink block carries, by its RR message type (TS 44.018 §10.4). Only the message
/// *class* is ever read — never the Mobile Identities (IMSI/TMSI) a paging request carries — so no
/// subscriber identity leaves this module: [`Found::Ccch`] reports the class alone, never the octets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ccch {
    /// Paging Request (type 1/2/3): the network looking for a phone.
    Paging,
    /// Immediate Assignment (plain, extended or reject): a phone moved to a dedicated channel.
    Assignment,
    /// Any other RR message on the common channel.
    Other,
}

/// The class of a decoded CCCH block, or `None` if it is not an RR message (an L2 fill frame).
/// Reads only the protocol-discriminator and message-type octets, never the identity payload.
/// shortcut: an idle "Paging Request Type 1" fill frame counts as paging; a page-mode read would
/// tell true pages from idle fill.
pub fn ccch_kind(m: &[u8; 23]) -> Option<Ccch> {
    if m[1] & 0x0F != 0x06 {
        return None; // not RR (e.g. an L2 fill frame): no activity to count
    }
    Some(match m[2] {
        0x21 | 0x22 | 0x24 => Ccch::Paging,
        0x3F | 0x39 | 0x3A => Ccch::Assignment,
        _ => Ccch::Other,
    })
}

/// Burst found by its training sequence: 148 soft symbols (> 0 means bit 0) and how clean it was.
pub struct Burst {
    pub soft: [f32; 148],
    /// Sample index of symbol 0 (fractional).
    pub start: f64,
    /// Training-sequence correlation over its energy, 0..1.
    pub quality: f32,
}

/// Finds a burst near sample `approx` (±`search`) of `d` (FCCH-derotated, carrier offset removed,
/// 2 samples per symbol) by `train` at symbol `pos`, then slices it.
///
/// Derotating GMSK by -π/2 per symbol leaves ≈ ±1 per bit (the differential encoding of
/// TS 45.004 cancels), so one complex gain from the training sequence demodulates the burst.
// shortcut: no equaliser (MLSE), so strong multipath costs bits; add a Viterbi equaliser over the training-sequence channel estimate if decodes fail on real cells.
pub fn find_burst(d: &[Complex32], approx: isize, search: isize, train: &[u8], pos: usize) -> Option<Burst> {
    let at = |x: f64| -> Option<Complex32> {
        let i = x.floor();
        let f = (x - i) as f32;
        let i = i as isize;
        (i >= 0 && (i as usize) + 1 < d.len()).then(|| d[i as usize] * (1.0 - f) + d[i as usize + 1] * f)
    };
    let corr = |s: f64| -> Option<Complex32> { train.iter().enumerate().map(|(i, &t)| at(s + 2.0 * (pos + i) as f64).map(|y| y * (1.0 - 2.0 * t as f32))).sum() };
    let mags: Vec<(isize, f32)> = (approx - search..=approx + search).filter_map(|s| corr(s as f64).map(|c| (s, c.norm()))).collect();
    let k = (0..mags.len()).max_by(|&a, &b| mags[a].1.total_cmp(&mags[b].1))?;
    let mut start = mags[k].0 as f64;
    if k > 0 && k + 1 < mags.len() {
        let (a, b, c) = (mags[k - 1].1, mags[k].1, mags[k + 1].1);
        let den = a - 2.0 * b + c;
        if den < 0.0 {
            start += (0.5 * (a - c) / den).clamp(-0.5, 0.5) as f64;
        }
    }
    let ys: Vec<Complex32> = (0..148).map(|k| at(start + 2.0 * k as f64)).collect::<Option<_>>()?;
    let h = corr(start)? / train.len() as f32;
    let energy: f32 = (pos..pos + train.len()).map(|i| ys[i].norm_sqr()).sum::<f32>() / train.len() as f32;
    let g = h.norm_sqr().max(1e-20);
    Some(Burst { soft: std::array::from_fn(|k| (ys[k] * h.conj()).re / g), start, quality: g / energy.max(1e-20) })
}

/// One finished FCCH: centre sample and carrier offset.
pub struct Fcch {
    pub center: u64,
    pub offset_hz: f64,
}

/// What the receiver decoded.
pub enum Found {
    Fcch(Fcch),
    /// The SCH and where its burst starts, the start of its TDMA frame: in samples at [`RATE`]
    /// since the receiver started (fractional).
    Sch(Sch, f64),
    /// A BCCH block (frames 2–5) and the frame number of its first burst.
    Block([u8; 23], u32),
    /// A CCCH block (frames 6–9) by its RR message class, and the frame number of its first burst.
    /// Carries only the class — never the block's octets, which may hold a Mobile Identity.
    Ccch(Ccch, u32),
}

enum Job {
    Sch { start: f64, offset: f64 },
    Bcch { start: f64, offset: f64, bcc: u8, fn_: u32 },
    Ccch { start: f64, offset: f64, bcc: u8, fn_: u32 },
}

/// FCCH sliding window, in samples (the burst is 296).
const WIN: usize = 240;
/// In samples; its unambiguous range is ±RATE / (2 LAG) = ±67.7 kHz.
const LAG: u64 = 4;
const MAX_OFFSET_HZ: f64 = 60_000.0;

/// Streaming C0 receiver at [`RATE`].
pub struct GsmRx {
    /// Samples derotated by the FCCH tone, so the FCCH is at DC plus the carrier offset.
    buf: Vec<Complex32>,
    /// Absolute index of `buf[0]`.
    base: u64,
    sp: num_complex::Complex64,
    se: f64,
    above: Option<(u64, u64)>,
    jobs: Vec<Job>,
}

impl Default for GsmRx {
    fn default() -> Self {
        Self { buf: Vec::new(), base: 0, sp: Default::default(), se: 0.0, above: None, jobs: Vec::new() }
    }
}

impl GsmRx {
    fn end(&self) -> u64 {
        self.base + self.buf.len() as u64
    }

    fn get(&self, n: u64) -> Complex32 {
        self.buf[(n - self.base) as usize]
    }

    /// Lag-2-symbol product: the FCCH gives a steady phasor, GMSK data averages out (at a lag of
    /// one symbol, filtered GMSK keeps some correlation and looks tone-like).
    fn lag(&self, n: u64) -> num_complex::Complex64 {
        let p = self.get(n) * self.get(n - LAG).conj();
        num_complex::Complex64::new(p.re as f64, p.im as f64)
    }

    /// Carrier-offset-corrected copy of samples `from..to` (absolute), timing relative to `from`.
    fn corrected(&self, from: u64, to: u64, offset: f64) -> Vec<Complex32> {
        let w = -TAU * offset / RATE;
        (from..to).map(|n| self.get(n) * Complex32::from_polar(1.0, (w * n as f64 % TAU) as f32)).collect()
    }

    pub fn process(&mut self, x: &[Complex32], found: &mut Vec<Found>) {
        let rot = [0, 1, 2, 3, 4, 5, 6, 7].map(|k| Complex32::from_polar(1.0, (-TAU * k as f64 / 8.0) as f32));
        for &s in x {
            let n = self.end();
            self.buf.push(s * rot[(n % 8) as usize]);
            let w = WIN as u64;
            self.se += self.get(n).norm_sqr() as f64;
            if n >= w {
                self.se -= self.get(n - w).norm_sqr() as f64;
            }
            if n >= LAG {
                self.sp += self.lag(n);
            }
            if n < w + LAG {
                continue;
            }
            self.sp -= self.lag(n - w);
            if self.sp.norm() > 0.7 * self.se.max(1e-12) {
                self.above = Some(self.above.map_or((n, n), |(a, _)| (a, n)));
            } else if let Some((a, b)) = self.above.take()
                && (100..400).contains(&(b - a))
            {
                let center = (a + b) / 2 - (WIN as u64 - 1) / 2;
                if let Some(f) = self.fcch(center) {
                    self.jobs.push(Job::Sch { start: center as f64 - 147.0 + 2.0 * FRAME as f64, offset: f.offset_hz });
                    found.push(Found::Fcch(f));
                }
            }
            // Drift of the running sums.
            if n.is_multiple_of(1 << 16) {
                self.sp = (n - WIN as u64 + 1..=n).map(|i| self.lag(i)).sum();
                self.se = (n - WIN as u64 + 1..=n).map(|i| self.get(i).norm_sqr() as f64).sum();
            }
        }
        self.run_jobs(found);
        // Room for the running sums and the FCCH refinement around a burst found ~250 samples ago.
        let mut keep = self.end().saturating_sub(1024);
        for j in &self.jobs {
            let (Job::Sch { start, .. } | Job::Bcch { start, .. } | Job::Ccch { start, .. }) = j;
            keep = keep.min((*start as u64).saturating_sub(64));
        }
        let drop = (keep.max(self.base) - self.base) as usize;
        self.buf.drain(..drop);
        self.base += drop as u64;
    }

    /// Offset of the FCCH centred at `c`: coarse from the 2-symbol lag, refined over half the burst.
    fn fcch(&self, c: u64) -> Option<Fcch> {
        const H: u64 = 130;
        if c < self.base + H + LAG || c + H >= self.end() {
            return None;
        }
        let coarse: num_complex::Complex64 = (c - H + LAG..=c + H).map(|n| self.lag(n)).sum();
        let coarse = coarse.arg() / (TAU * LAG as f64 / RATE);
        let fine: Complex32 = (c - H..c).map(|n| self.get(n + H) * self.get(n).conj()).sum();
        let period = RATE / H as f64;
        let base = fine.arg() as f64 / TAU * period;
        let offset_hz = base + period * ((coarse - base) / period).round();
        (offset_hz.abs() < MAX_OFFSET_HZ).then_some(Fcch { center: c, offset_hz })
    }

    /// Decode the 4-burst CS-1 block whose first burst starts at `start` (its frames are 2·FRAME
    /// apart), using the BCC training sequence. The 23 octets if the fire code checks. Shared by the
    /// BCCH and CCCH jobs.
    fn read_block(&self, start: f64, offset: f64, bcc: u8) -> Option<[u8; 23]> {
        const SEARCH: isize = 6;
        let mut soft = [[0f32; 114]; 4];
        for (k, s) in soft.iter_mut().enumerate() {
            let st = start + (2 * FRAME * k) as f64;
            let from = (st as u64).saturating_sub(SEARCH as u64 + 2).max(self.base);
            let d = self.corrected(from, (st as u64 + 300 + SEARCH as u64).min(self.end()), offset);
            let b = find_burst(&d, (st - from as f64) as isize, SEARCH, &TSC[bcc as usize], 61)?;
            s[..57].copy_from_slice(&b.soft[3..60]);
            s[57..].copy_from_slice(&b.soft[88..145]);
        }
        block_decode(&soft)
    }

    fn run_jobs(&mut self, found: &mut Vec<Found>) {
        let end = self.end() as f64;
        let mut i = 0;
        while i < self.jobs.len() {
            let ready = match &self.jobs[i] {
                Job::Sch { start, .. } => start + 340.0 < end,
                Job::Bcch { start, .. } | Job::Ccch { start, .. } => start + 3.0 * 2.0 * FRAME as f64 + 320.0 < end,
            };
            if !ready {
                i += 1;
                continue;
            }
            match self.jobs.remove(i) {
                Job::Sch { start, offset } => {
                    const SEARCH: isize = 20;
                    let from = (start as u64).saturating_sub(SEARCH as u64 + 2).max(self.base);
                    let d = self.corrected(from, (start as u64 + 300 + SEARCH as u64).min(self.end()), offset);
                    let Some(b) = find_burst(&d, (start - from as f64) as isize, SEARCH, &SCH_TRAINING, 42) else { continue };
                    let soft: Vec<f32> = b.soft[3..42].iter().chain(&b.soft[106..145]).copied().collect();
                    if let Some(s) = sch_decode(&soft) {
                        found.push(Found::Sch(s, from as f64 + b.start));
                        if s.t3p == 0 {
                            // The BCCH block (frames 2–5) and, 4 frames on, the first CCCH block
                            // (frames 6–9) that follows it in this multiframe quarter.
                            let bcch = from as f64 + b.start + 2.0 * FRAME as f64;
                            let (bcc, fn_) = (s.bsic & 7, s.frame_number() + 1);
                            self.jobs.push(Job::Bcch { start: bcch, offset, bcc, fn_ });
                            self.jobs.push(Job::Ccch { start: bcch + 4.0 * 2.0 * FRAME as f64, offset, bcc, fn_: fn_ + 4 });
                        }
                    }
                }
                Job::Bcch { start, offset, bcc, fn_ } => {
                    if let Some(m) = self.read_block(start, offset, bcc) {
                        found.push(Found::Block(m, fn_));
                    }
                }
                Job::Ccch { start, offset, bcc, fn_ } => {
                    // Classify the block's RR message type only; its octets (which may hold an
                    // identity) are dropped here and never leave this module.
                    if let Some(kind) = self.read_block(start, offset, bcc).as_ref().and_then(ccch_kind) {
                        found.push(Found::Ccch(kind, fn_));
                    }
                }
            }
        }
    }
}

/// A TDMA frame start at sample `at` (see [`Found::Sch`]) as receive-clock time modulo the frame
/// period (4.615 ms), in µs.
pub fn frame_time_us(at: f64) -> f64 {
    (at / RATE * 1e6).rem_euclid(FRAME as f64 / SYMBOL_RATE * 1e6)
}

/// GSM bands: (name, first ARFCN, last ARFCN, downlink MHz of the first). E-GSM is two rows.
pub const BANDS: [(&str, u16, u16, f64); 6] = [
    ("GSM850", 128, 251, 869.2),
    ("GSM900", 1, 124, 935.2),
    ("EGSM", 975, 1023, 925.2),
    ("EGSM", 0, 0, 935.0),
    ("DCS", 512, 885, 1805.2),
    ("PCS", 512, 810, 1930.2),
];

/// Downlink frequency of an ARFCN in a band.
pub fn arfcn_hz(band: &str, n: u16) -> Option<f64> {
    BANDS.iter().find(|b| b.0 == band && (b.1..=b.2).contains(&n)).map(|b| (b.3 * 1e6 + 200e3 * (n - b.1) as f64).round())
}

/// (band, ARFCN) whose downlink is within 1 kHz of `hz`.
pub fn hz_arfcn(hz: f64) -> Option<(&'static str, u16)> {
    BANDS.iter().find_map(|b| {
        let k = ((hz / 1e6 - b.3) / 0.2).round();
        let n = b.1 as f64 + k;
        (k >= 0.0 && n <= b.2 as f64 && (hz - b.3 * 1e6 - 200e3 * k).abs() < 1e3).then_some((b.0, n as u16))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn training_sequences_are_cyclic() {
        // Each TSC is a 16-bit core with 5 bits of cyclic extension on both sides.
        for t in &TSC {
            assert_eq!(t[..5], t[16..21]);
            assert_eq!(t[21..], t[5..10]);
        }
    }

    #[test]
    fn interleaving_is_a_permutation() {
        let mut seen = [[false; 114]; 4];
        for k in 0..456 {
            let (b, j) = interleave(k);
            assert!(!seen[b][j]);
            seen[b][j] = true;
        }
    }

    #[test]
    fn viterbi_corrects_errors() {
        let u: Vec<u8> = (0..60).map(|i| (i * 7 % 5 == 1) as u8).chain([0; 4]).collect();
        let mut soft: Vec<f32> = conv_encode(&u).iter().map(|&c| 1.0 - 2.0 * c as f32).collect();
        for i in [3, 20, 50, 90] {
            soft[i] = -soft[i];
        }
        assert_eq!(viterbi(&soft), u);
    }

    #[test]
    fn sch_round_trip() {
        for (bsic, fn_) in [(0x2D, 1), (0, 1326 * 2047 + 41), (63, 51 * 19608 + 31), (7, 51 * 7 + 21), (9, 11)] {
            let s = Sch::from_fn(bsic, fn_);
            let mut soft: Vec<f32> = sch_encode(&s).iter().map(|&c| 1.0 - 2.0 * c as f32).collect();
            soft[10] = -soft[10];
            let got = sch_decode(&soft).unwrap();
            assert_eq!(got, s);
            assert_eq!(got.frame_number(), fn_, "{bsic}");
            soft[30] = -soft[30];
            soft[31] = -soft[31];
            soft[32] = -soft[32];
            soft[33] = -soft[33];
            assert!(sch_decode(&soft).is_none_or(|g| g == s));
        }
    }

    pub(crate) fn si3() -> [u8; 23] {
        // SI3: MCC 238, MNC 01, LAC 0x1234, CI 0xBEEF; the rest filler.
        let mut m = [0x2B; 23];
        m[..10].copy_from_slice(&[0x49, 0x06, 0x1B, 0xBE, 0xEF, 0x32, 0xF8, 0x10, 0x12, 0x34]);
        m
    }

    #[test]
    fn block_round_trip_and_si() {
        let m = si3();
        let b = block_encode(&m);
        let mut soft = b.map(|x| x.map(|c| 1.0 - 2.0 * c as f32));
        soft[1][7] *= -1.0;
        soft[3][100] *= -1.0;
        soft[0][40] *= -0.2;
        assert_eq!(block_decode(&soft), Some(m));
        assert_eq!(parse_si(&m), Some(SysInfo { mcc: "238".into(), mnc: "01".into(), lac: 0x1234, cid: Some(0xBEEF) }));
        let mut si4 = [0x2B; 23];
        si4[..8].copy_from_slice(&[0x31, 0x06, 0x1C, 0x13, 0x00, 0x62, 0xAB, 0xCD]);
        assert_eq!(parse_si(&si4), Some(SysInfo { mcc: "310".into(), mnc: "260".into(), lac: 0xABCD, cid: None }));
        // One lost burst is corrected, two are not.
        soft[2] = [0.1; 114];
        assert_eq!(block_decode(&soft), Some(m));
        soft[3] = soft[3].map(|v| -v);
        assert_eq!(block_decode(&soft), None);
    }

    #[test]
    fn ccch_blocks_classify_by_message_type() {
        let mk = |pd: u8, mtype: u8| {
            let mut m = [0x2Bu8; 23];
            (m[1], m[2]) = (pd, mtype);
            m
        };
        // RR protocol discriminator (low nibble 6) + message type (TS 44.018 §10.4).
        assert_eq!(ccch_kind(&mk(0x06, 0x21)), Some(Ccch::Paging)); // Paging Request Type 1
        assert_eq!(ccch_kind(&mk(0x06, 0x22)), Some(Ccch::Paging)); // Type 2
        assert_eq!(ccch_kind(&mk(0x06, 0x24)), Some(Ccch::Paging)); // Type 3
        assert_eq!(ccch_kind(&mk(0x06, 0x3F)), Some(Ccch::Assignment)); // Immediate Assignment
        assert_eq!(ccch_kind(&mk(0x06, 0x3A)), Some(Ccch::Assignment)); // Reject
        assert_eq!(ccch_kind(&mk(0x06, 0x13)), Some(Ccch::Other));
        assert_eq!(ccch_kind(&mk(0x03, 0x21)), None); // an L2 fill frame is not RR
    }

    #[test]
    fn arfcn_frequencies() {
        assert_eq!(arfcn_hz("GSM900", 1), Some(935.2e6));
        assert_eq!(hz_arfcn(935.2e6), Some(("GSM900", 1)));
        assert_eq!(hz_arfcn(959.8e6), Some(("GSM900", 124)));
        assert_eq!(hz_arfcn(925.2e6), Some(("EGSM", 975)));
        assert_eq!(hz_arfcn(935.0e6), Some(("EGSM", 0)));
        assert_eq!(hz_arfcn(1805.2e6), Some(("DCS", 512)));
        assert_eq!(hz_arfcn(1989.8e6), Some(("PCS", 810)));
        assert_eq!(hz_arfcn(869.2e6), Some(("GSM850", 128)));
        assert_eq!(hz_arfcn(935.3e6), None);
        for b in BANDS {
            for n in b.1..=b.2 {
                assert_eq!(hz_arfcn(arfcn_hz(b.0, n).unwrap()), Some((b.0, n)));
            }
        }
    }
}
