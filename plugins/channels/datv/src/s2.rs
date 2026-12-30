//! DVB-S2 (EN 302 307-1) for amateur TV: QPSK, 8PSK, 16APSK and 32APSK in short and normal
//! frames, with or without pilots; one input stream of several, as a transport stream or GSE. Frame sync on the SOF and PLS code by
//! differential correlation; the header gives the phase and level, the data its own ring scale, a
//! decision-directed loop (pilots and header as known symbols) follows the phase through the
//! frame; then LDPC, BCH, BB descrambling and the stream's deframer.

use crate::bb::{self, Framer, Streams};
use crate::bch::Bch;
use crate::ldpc::Code;
use crate::pl::{self, Pls, SLOT};
use num_complex::Complex32;
use sdr_ch_dvbt::fec::TS;
use sdr_dsp::ldpc::MinSum;
use sdr_dsp::psk::loop_gains;
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_4, TAU};

/// BCH errors corrected for normal frames by code rate (short frames: always 12).
const T_NORMAL: [usize; 11] = [12, 12, 12, 12, 12, 10, 12, 12, 10, 8, 8];
/// Correlation (0..1) that counts as a header when searching, and when checking a locked one.
const FIND: f32 = 0.45;
const KEEP: f32 = 0.25;
const LDPC_ITER: usize = 50;

/// One FEC frame type: LDPC (encoder and decoder) and BCH.
struct Fec {
    code: Code,
    dec: MinSum,
    bch: Bch,
    kbch: usize,
}

impl Fec {
    fn new(short: bool, rate: usize) -> Option<Self> {
        let code = Code::new(short, rate)?;
        let t = if short { 12 } else { T_NORMAL[rate] };
        let bch = Bch::new(short, t);
        Some(Self { kbch: code.k - bch.parity, dec: code.decoder(), bch, code })
    }
}

#[derive(Default)]
struct Codes(HashMap<(bool, usize), Option<Fec>>);

impl Codes {
    fn get(&mut self, pls: Pls) -> Option<&Fec> {
        let rate = pls.rate()?;
        self.0.entry((pls.short, rate)).or_insert_with(|| Fec::new(pls.short, rate)).as_ref()
    }
}

/// Transmitter: TS packets → PLFRAMEs (symbols, one per output).
pub struct Tx {
    pub pls: Pls,
    framer: Framer,
    codes: Codes,
}

impl Tx {
    pub fn new(pls: Pls) -> Self {
        Self { pls, framer: Framer::default(), codes: Codes::default() }
    }

    pub fn frame(&mut self, next: &mut dyn FnMut() -> [u8; TS]) -> Vec<Complex32> {
        let kbch = self.kbch();
        let bytes = self.framer.frame(kbch, next);
        self.encode(bytes)
    }

    /// Bytes in a BBFRAME (header included) times 8.
    pub fn kbch(&mut self) -> usize {
        self.codes.get(self.pls).expect("a MODCOD with a code").kbch
    }

    /// One BBFRAME of `kbch / 8` unscrambled bytes → its PLFRAME.
    pub fn encode(&mut self, mut bytes: Vec<u8>) -> Vec<Complex32> {
        let pls = self.pls;
        let fec = self.codes.get(pls).expect("a MODCOD with a code");
        bb::scramble(&mut bytes);
        let mut bits: Vec<u8> = bytes.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1)).collect();
        bits.extend(fec.bch.encode(&bits));
        pl::frame(pls, &pl::map(pls, &fec.code.encode(&bits)))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub frames: u64,
    /// Frames LDPC or BCH could not correct.
    pub bad_frames: u64,
    pub packets: u64,
    pub errors: u64,
    pub mer_db: f32,
    pub pls: Option<Pls>,
    pub locked: bool,
}

pub struct Rx {
    /// Symbols from the start of the next header (or the search window).
    buf: Vec<Complex32>,
    locked: bool,
    misses: usize,
    /// Carrier: frequency in radians per symbol, and the loop gains.
    freq: f32,
    gains: (f32, f32),
    codes: Codes,
    /// The input streams, the one followed and its packets or PDUs.
    pub bb: Streams,
    /// The pilot-bit-0 differential of each PLS symbol pair (the PLS code cancels out).
    pair_ref: [Complex32; 32],
    sof_ref: [Complex32; 25],
    pub stats: Stats,
}

impl Default for Rx {
    fn default() -> Self {
        let h = &pl::headers()[0];
        Self {
            buf: Vec::new(),
            locked: false,
            misses: 0,
            freq: 0.0,
            gains: loop_gains(0.004),
            codes: Codes::default(),
            bb: Streams::default(),
            pair_ref: std::array::from_fn(|i| h[27 + 2 * i] * h[26 + 2 * i].conj()),
            sof_ref: std::array::from_fn(|n| h[n + 1] * h[n].conj()),
            stats: Stats::default(),
        }
    }
}

impl Rx {
    /// How much a header at `k` looks like one (0..1), and its turn per symbol (the argument).
    fn score(&self, k: usize) -> (f32, Complex32) {
        let s = &self.buf[k..k + SLOT];
        let d = |n: usize| s[n] * s[n - 1].conj();
        let (mut sof, mut pairs, mut norm) = (Complex32::default(), Complex32::default(), 0f32);
        for n in 1..26 {
            let v = d(n);
            sof += v * self.sof_ref[n - 1].conj();
            norm += v.norm();
        }
        for i in 0..32 {
            let v = d(27 + 2 * i);
            pairs += v * self.pair_ref[i].conj();
            norm += v.norm();
        }
        // The pairs' sign is the pilot bit: take the one that agrees with the SOF.
        let pairs = if (pairs * sof.conj()).re < 0.0 { -pairs } else { pairs };
        ((sof.norm() + pairs.norm()) / norm.max(1e-12), sof + pairs)
    }

    /// The best header position in `from..to` and its score.
    fn best(&self, from: usize, to: usize) -> Option<(usize, f32)> {
        (from..to.min(self.buf.len().saturating_sub(SLOT))).map(|k| (k, self.score(k).0)).max_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// The header at `k` with the carrier `freq` (radians per symbol) turned out.
    fn header(&self, k: usize, freq: f32) -> [Complex32; SLOT] {
        std::array::from_fn(|n| self.buf[k + n] * Complex32::from_polar(1.0, -freq * n as f32))
    }

    /// The PLS field of the header at `k`, from the phase of its SOF.
    fn pls(&self, k: usize, freq: f32) -> Pls {
        let h = pl::headers();
        let s = self.header(k, freq);
        let ph = s[..26].iter().zip(&h[0][..26]).map(|(a, b)| a * b.conj()).sum::<Complex32>();
        let ph = ph.conj() / ph.norm().max(1e-12);
        let code = (0..128).max_by(|&a, &b| {
            let c = |c: usize| s[26..].iter().zip(&h[c][26..]).map(|(x, r)| (x * ph * r.conj()).re).sum::<f32>();
            c(a).total_cmp(&c(b))
        });
        Pls::from_code(code.unwrap_or(0) as u8)
    }

    /// The turn over 13 symbols across the two halves of the SOF at `k`, after `freq`.
    fn sof_turn(&self, k: usize, freq: f32) -> Complex32 {
        let s = self.header(k, freq);
        let z = |n: usize| s[n] * pl::headers()[0][n].conj();
        (0..13).map(|n| z(n + 13) * z(n).conj()).sum()
    }

    /// The carrier frequency at the headers at 0 and `l`: `coarse` (from their differentials)
    /// refined on their known SOFs, then on the whole header at 0 once its PLS field is read.
    fn header_freq(&self, coarse: f32, l: usize) -> f32 {
        let coarse = coarse + (self.sof_turn(0, coarse) + self.sof_turn(l, coarse)).arg() / 13.0;
        let pls = self.pls(0, coarse);
        let h = &pl::headers()[pls.code() as usize];
        let s = self.header(0, coarse);
        let z = |n: usize| s[n] * h[n].conj();
        coarse + (0..SLOT / 2).map(|n| z(n + SLOT / 2) * z(n).conj()).sum::<Complex32>().arg() / (SLOT / 2) as f32
    }

    /// The carrier offset it follows, radians per symbol.
    pub fn freq(&self) -> f32 {
        self.freq
    }

    /// Symbols at one per symbol → TS packets.
    pub fn push(&mut self, sym: &[Complex32], out: &mut dyn FnMut(&[u8; TS], bool)) {
        self.buf.extend_from_slice(sym);
        loop {
            if !self.locked {
                // A window holding a whole frame of any length and the next header.
                let need = 2 * (SLOT + pl::MAX_PAYLOAD) + SLOT;
                if self.buf.len() < need {
                    return;
                }
                let Some((k, _)) = self.best(0, SLOT + pl::MAX_PAYLOAD).filter(|b| b.1 > FIND) else {
                    self.buf.drain(..SLOT + pl::MAX_PAYLOAD);
                    continue;
                };
                let len = self.pls(k, self.score(k).1.arg()).symbols();
                // Confirmed by the next header where the first says it is.
                if let Some(l) = len.filter(|&l| self.best(k + l - 1, k + l + 2).is_some_and(|b| b.1 > FIND)) {
                    self.buf.drain(..k);
                    (self.locked, self.misses) = (true, 0);
                    self.freq = self.header_freq((self.score(0).1 + self.score(l).1).arg(), l);
                } else {
                    self.buf.drain(..k + 1);
                }
                continue;
            }
            // Locked: the header is at 0 (give or take a symbol).
            if self.buf.len() < 2 * SLOT + 2 {
                return;
            }
            let k = match self.best(0, 3) {
                Some((k, sc)) if sc > KEEP => {
                    self.misses = 0;
                    k
                }
                _ => {
                    self.misses += 1;
                    0
                }
            };
            if self.misses > 3 {
                (self.locked, self.stats.locked) = (false, false);
                continue;
            }
            let pls = self.pls(k, self.freq);
            let Some(len) = pls.symbols() else {
                self.misses += 1;
                self.buf.drain(..1);
                continue;
            };
            if self.buf.len() < k + len + 2 {
                return;
            }
            self.frame(k, pls, len, out);
            self.buf.drain(..k + len - 1);
        }
    }

    /// Carrier tracking, demapping and FEC of the frame whose header is at `k`.
    fn frame(&mut self, k: usize, pls: Pls, len: usize, out: &mut dyn FnMut(&[u8; TS], bool)) {
        self.stats.pls = Some(pls);
        let s = &self.buf[k..k + len];
        let h = &pl::headers()[pls.code() as usize];
        // Header: phase and amplitude at its start, and MER, on the known symbols.
        let z: Complex32 = s[..SLOT].iter().zip(h).enumerate().map(|(n, (x, r))| x * r.conj() * Complex32::from_polar(1.0, -self.freq * n as f32)).sum();
        let (amp, mut phase) = (z.norm() / SLOT as f32, z.arg());
        let err: f32 = s[..SLOT].iter().zip(h).enumerate().map(|(n, (x, r))| (x * Complex32::from_polar(1.0 / amp.max(1e-12), -phase - self.freq * n as f32) - r).norm_sqr()).sum();
        self.stats.mer_db = 10.0 * (SLOT as f32 / err.max(1e-9)).log10();
        let Some(bits) = pls.bits().filter(|_| pls.modcod != 0) else {
            return; // dummy frames carry nothing
        };
        // The data's own scale: its mean power less the header's noise. Transmitters differ in
        // where the APSK rings sit against the unit-amplitude header (unit energy, or outer ring 1).
        let (pw, n) = s[SLOT..].iter().enumerate().filter(|(i, _)| !pl::is_pilot(pls, *i)).fold((0f32, 0usize), |(p, n), (_, x)| (p + x.norm_sqr(), n + 1));
        let amp = amp * (pw / (n.max(1) as f32 * amp * amp).max(1e-12) - err / SLOT as f32).max(0.05).sqrt();
        // Data symbols: turned back, descrambled, pilots set aside.
        let (kp, ki) = self.gains;
        let r = pl::scrambling();
        let mut data = Vec::with_capacity(len - SLOT);
        phase += self.freq * SLOT as f32;
        let points = pl::points(pls);
        let snap = |y: Complex32| -> Complex32 {
            match bits {
                2 => Complex32::new(y.re.signum(), y.im.signum()) * std::f32::consts::FRAC_1_SQRT_2,
                3 => Complex32::from_polar(1.0, (y.arg() / FRAC_PI_4).round() * FRAC_PI_4),
                // APSK: the nearest point (the set survives the scrambling's quarter turns).
                _ => *points.iter().min_by(|a, b| (y - *a).norm_sqr().total_cmp(&(y - *b).norm_sqr())).unwrap_or(&y),
            }
        };
        for (i, x) in s[SLOT..].iter().enumerate() {
            let y = x * Complex32::from_polar(1.0 / amp.max(1e-12), -phase);
            let pilot = pl::is_pilot(pls, i);
            let want = if pilot { pl::pilot() * pl::quarter(r[i]) } else { snap(y) };
            let e = (y * want.conj()).im / (y.norm() * want.norm()).max(1e-12);
            self.freq = (self.freq + ki * e).clamp(-0.5, 0.5);
            phase = (phase + self.freq + kp * e) % TAU;
            if !pilot {
                data.push(y * pl::quarter(r[i]).conj());
            }
        }
        debug_assert_eq!(data.len() * bits, pls.n());
        self.stats.frames += 1;
        let Some(fec) = self.codes.get(pls) else {
            self.stats.bad_frames += 1;
            return;
        };
        let Some(mut cw) = fec.dec.decode(&pl::demap(pls, &data), LDPC_ITER) else {
            self.stats.bad_frames += 1;
            return;
        };
        let kbch = fec.kbch;
        if fec.bch.decode(&mut cw[..fec.code.k]).is_none() {
            self.stats.bad_frames += 1;
            return;
        }
        let mut bytes: Vec<u8> = cw[..kbch].chunks(8).map(|b| b.iter().fold(0, |a, &v| a << 1 | v)).collect();
        bb::scramble(&mut bytes);
        let st = &mut self.stats;
        st.locked = true;
        if !self.bb.push(&bytes, &mut |p, ok| {
            st.packets += 1;
            st.errors += u64::from(!ok);
            out(p, ok)
        }) {
            st.bad_frames += 1;
        }
    }
}
