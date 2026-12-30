//! The receiver (`c/rx.inc`): streaming acquisition on the pilot chirps, tracking, the channel
//! estimate and MMSE equalizer, the end marker and the station ID.

use crate::{Decoder, FRAME, FS, Fft, ID_BLOCK, K0, NC, NCP, ND, NF, NFFT, NSLOT, NSYM, NV, NWIN, Smoother, bessel_i0, end_marker, pilot, slot_carrier, smoothers};
use num_complex::Complex32 as C;
use std::f64::consts::PI;

const RX_TAPS: usize = 65;
const RX_CAP: usize = 40 * FRAME;
const DF_HZ: f64 = 50.0;
/// Acquisition windows of 2, 4, 8 and 16 frames; the short ones need a higher peak.
const ACQ_FRAMES: usize = 16;
const ACQ_KEEP: usize = 8;
const ACQ_STEP: i64 = (FRAME / 2) as i64;
const ACQ_T2: f32 = 18.0;
const ACQ_T4: f32 = 12.0;
const ACQ_T8: f32 = 9.0;
const ACQ_THRESHOLD: f32 = 9.0;
const JUMP_TOL: i64 = 48;
const VERIFY_TRIES: u32 = 8;
const VERIFY_FRAMES: usize = 8;
const PERIOD: usize = 2 * FRAME;
const PI_: i64 = PERIOD as i64;
/// The FFT window starts 0.5 ms early.
const ADV: i64 = 4;
const LOST_DB: f32 = -8.5;
const LOST_FRAMES: u32 = 12;
const KAPPA: f64 = (NFFT as f64 / NC as f64) / 50.0;
const ESN0_PER_SNR: f32 = 3000.0 * NFFT as f32 / FS as f32 / NC as f32;
const EARLY_PEAK: f32 = 3.2;
const EARLY_MIN: i64 = 6;
const PILOT_NONE: f32 = 0.3;
const PILOT_SURE: f32 = 0.6;
const PILOT_STRONG: f32 = 30.0;
const PILOT_WEAK: f32 = 4.0;
const AVG_OFF: f32 = 0.12;
const AVG_ON: f32 = 0.22;
const SILENT_FRAMES: u32 = 16;
const CLEAR_DB: f32 = -3.0;

/// Points of the displays: the impulse response (0.125 ms apart from −1.5 ms) and the search
/// correlation (1 ms bins over a 240 ms frame pair, as a ratio to its mean; a lock needs about 9).
pub const IMPULSE_POINTS: usize = 64;
pub const SEARCH_POINTS: usize = 240;
pub const SEARCH_THRESHOLD: f32 = ACQ_THRESHOLD;

/// What the receiver reports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub sync: bool,
    /// SNR in 3 kHz, dB.
    pub snr_db: f32,
    /// Tuning offset, Hz.
    pub freq_offset_hz: f32,
    /// The station ID decoded from this signal, empty until then.
    pub callsign: String,
    pub grid: String,
}

pub struct Receiver {
    dec: Option<Decoder>,
    fft: Fft,
    pilot: [[C; NC]; 2],
    eoo: [C; NC],
    bank: [Smoother; 4],
    fir: [C; RX_TAPS],
    hist: [C; RX_TAPS],
    buf: Vec<C>,
    base: i64,
    ptime: [[C; NFFT]; 2],
    metric: Vec<f32>,

    sync: bool,
    lost: u32,
    frame: usize,
    have_prev: bool,
    pilot_now: f32,
    usual: f32,
    vol: f32,
    avg: f32,
    watch_at: i64,
    w_fstart: i64,
    w_fo: f64,
    w_n: bool,
    verify_n: usize,
    gone: u32,
    silent: u32,
    mute: bool,
    fstart: i64,
    last_search: i64,
    searches: u32,
    fresh: i64,
    last_probe: i64,
    cand_fstart: i64,
    prev_cand: i64,
    cand_fo: f64,
    probe_n: bool,
    verify_at: i64,
    verify_left: u32,
    fo: f64,
    nco_ph: f64,
    nco_n: i64,
    s2: f32,
    sig: f32,
    hprev: [C; NC],
    prof: [f32; 64],
    early: [f32; 64],
    early_n: u32,
    slip_votes: i32,
    bad: u32,
    bad_n: i64,
    cp_n: u32,
    far: u32,
    cp_re: f64,
    cp_im: f64,
    cp_last: f64,
    prof2: [[f32; 64]; 2],
    ended: u64,

    id_acc: [f32; ID_BLOCK],
    id_n: usize,
    call: String,
    grid: String,
    prof_now: [f32; IMPULSE_POINTS],
    acq: [f32; SEARCH_POINTS],
    acq_serial: u64,
    scope: [C; ND * NC],
    car_snr: [f32; NC],
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl Receiver {
    pub fn new() -> Self {
        // Complex band-pass on 1500 Hz ± 1450 Hz: real audio in gives the analytic signal.
        let fir = std::array::from_fn(|i| {
            let n = i as f64 - (RX_TAPS - 1) as f64 / 2.0;
            let a = 2.0 * i as f64 / (RX_TAPS - 1) as f64 - 1.0;
            let fc = 1450.0;
            let lp = if n == 0.0 { 2.0 * fc / FS } else { (2.0 * PI * fc / FS * n).sin() / (PI * n) } * bessel_i0(3.0 * (1.0 - a * a).sqrt()) / bessel_i0(3.0);
            C::from_polar((2.0 * lp) as f32, (2.0 * PI * 1500.0 / FS * n) as f32)
        });
        let fft = Fft::new(NFFT);
        let pilot = [pilot(0), pilot(1)];
        let ptime = std::array::from_fn(|r| {
            let mut f = [C::default(); NFFT];
            f[K0..K0 + NC].copy_from_slice(&pilot[r]);
            fft.inv(&mut f);
            f
        });
        let mut r = Self {
            dec: None,
            fft,
            pilot,
            eoo: end_marker(),
            bank: smoothers(),
            fir,
            hist: [C::default(); RX_TAPS],
            buf: Vec::with_capacity(RX_CAP),
            base: 0,
            ptime,
            metric: vec![0.0; 2 * PERIOD],
            sync: false,
            lost: 0,
            frame: 0,
            have_prev: false,
            pilot_now: 0.0,
            usual: 0.0,
            vol: 1.0,
            avg: 0.3,
            watch_at: 0,
            w_fstart: 0,
            w_fo: 0.0,
            w_n: false,
            verify_n: 0,
            gone: 0,
            silent: 0,
            mute: false,
            fstart: 0,
            last_search: 0,
            searches: 0,
            fresh: 0,
            last_probe: 0,
            cand_fstart: 0,
            prev_cand: 0,
            cand_fo: 0.0,
            probe_n: false,
            verify_at: 0,
            verify_left: 0,
            fo: 0.0,
            nco_ph: 0.0,
            nco_n: 0,
            s2: 0.0,
            sig: 0.0,
            hprev: [C::default(); NC],
            prof: [0.0; 64],
            early: [0.0; 64],
            early_n: 0,
            slip_votes: 0,
            bad: 0,
            bad_n: 0,
            cp_n: 0,
            far: 0,
            cp_re: 0.0,
            cp_im: 0.0,
            cp_last: 0.0,
            prof2: [[0.0; 64]; 2],
            ended: 0,
            id_acc: [0.0; ID_BLOCK],
            id_n: 0,
            call: String::new(),
            grid: String::new(),
            prof_now: [0.0; IMPULSE_POINTS],
            acq: [0.0; SEARCH_POINTS],
            acq_serial: 0,
            scope: [C::default(); ND * NC],
            car_snr: [0.0; NC],
        };
        r.reset();
        r
    }

    /// Forgets everything heard (after transmitting or changing frequency).
    pub fn reset(&mut self) {
        self.hist = [C::default(); RX_TAPS];
        self.buf.clear();
        (self.base, self.sync, self.lost, self.last_search, self.fresh, self.searches, self.last_probe, self.probe_n, self.verify_left) = (0, false, 0, 0, 0, 0, 0, false, 0);
        self.forget_id();
    }

    /// The speech network to decode the voice with (`None`: station ID and displays only).
    pub fn set_decoder(&mut self, dec: Option<Decoder>) {
        self.dec = dec;
    }

    pub fn has_decoder(&self) -> bool {
        self.dec.is_some()
    }

    fn dec_reset(&mut self) {
        if let Some(d) = &mut self.dec {
            d.reset();
        }
    }

    fn forget_id(&mut self) {
        self.id_acc = [0.0; ID_BLOCK];
        self.id_n = 0;
        self.call.clear();
        self.grid.clear();
    }

    pub fn status(&self) -> Status {
        Status {
            sync: self.sync,
            snr_db: if self.sync { self.snr_raw_db(ESN0_PER_SNR) } else { -99.0 },
            freq_offset_hz: self.fo as f32,
            callsign: self.call.clone(),
            grid: self.grid.clone(),
        }
    }

    fn snr_raw_db(&self, per: f32) -> f32 {
        10.0 * (((self.sig - self.s2) / self.s2).max(1e-3) / per).log10()
    }

    /// Transmissions that ended with their end marker since the receiver was made.
    pub fn ends(&self) -> u64 {
        self.ended
    }

    /// The last frame's equalized symbols (4 data symbols × 47 carriers) and each carrier's SNR
    /// in dB; `None` while unlocked.
    pub fn scope(&self) -> Option<(&[C], &[f32; NC])> {
        self.sync.then_some((&self.scope[..], &self.car_snr))
    }

    /// The channel's impulse response at the latest pilot (power), while locked.
    pub fn impulse(&self) -> Option<&[f32; IMPULSE_POINTS]> {
        self.sync.then_some(&self.prof_now)
    }

    /// The last search's pilot correlation, and how many searches were made (to tell a new one).
    pub fn search(&self) -> (&[f32; SEARCH_POINTS], u64) {
        (&self.acq, self.acq_serial)
    }

    /// Feeds 8 kHz complex baseband (or real audio as `im = 0`); appends 16 kHz speech while
    /// locked with a decoder set (up to ten frames' worth at the moment of lock).
    pub fn push(&mut self, mut input: &[C], out: &mut Vec<f32>) {
        while !input.is_empty() {
            let chunk = input.len().min(FRAME);
            if self.buf.len() + chunk > RX_CAP {
                let keep_from = if self.sync { self.fstart } else { self.base + self.buf.len() as i64 } - ((ACQ_FRAMES + 3) * FRAME) as i64;
                let drop = ((keep_from - self.base).min(self.buf.len() as i64).max(chunk as i64)) as usize;
                self.buf.drain(..drop.min(self.buf.len()));
                self.base += drop as i64;
            }
            for &x in &input[..chunk] {
                self.hist.copy_within(1.., 0);
                self.hist[RX_TAPS - 1] = x;
                let y = self.hist.iter().enumerate().map(|(k, h)| self.fir[RX_TAPS - 1 - k] * h).sum();
                self.buf.push(y);
            }
            input = &input[chunk..];
            let end = self.base + self.buf.len() as i64;
            if !self.sync && end - self.last_search >= ACQ_STEP {
                self.last_search = end;
                self.searches += 1;
                let full = self.searches.is_multiple_of((PERIOD as i64 / ACQ_STEP) as u32);
                if self.acquire(2, ACQ_T2, false) || self.acquire(4, ACQ_T4, false) || (full && (self.acquire(8, ACQ_T8, false) || self.acquire(ACQ_FRAMES, ACQ_THRESHOLD, false))) {
                    self.sync = true;
                    self.dec_reset();
                    // A new signal: its station ID is read afresh.
                    self.forget_id();
                }
                self.last_probe = end;
            }
            if self.sync && end - self.last_probe >= ACQ_STEP {
                self.probe(end);
            }
            if self.sync {
                self.watch();
            }
            while self.sync && self.fstart + (FRAME + NSYM + NFFT + 8) as i64 <= self.base + self.buf.len() as i64 {
                if self.fstart + NCP as i64 - ADV < self.base {
                    self.fstart += PI_;
                    continue;
                }
                self.process_frame(out);
            }
        }
    }

    /// While locked: a strong signal with other frame timing, seen twice, is a new transmission;
    /// and a lock from a short window is checked against a longer one.
    fn probe(&mut self, end: i64) {
        self.last_probe = end;
        let mine = self.fstart - (self.frame & 1) as i64 * FRAME as i64;
        if self.acquire(2, ACQ_T2, true) && (frame_gap(self.cand_fstart, mine) > JUMP_TOL || (frame_gap(self.cand_fstart, mine) > 8 && self.lost >= 2)) {
            if self.probe_n && frame_gap(self.cand_fstart, self.prev_cand) <= 8 {
                self.commit(self.cand_fstart, self.cand_fo);
                self.verify_left = VERIFY_TRIES;
                self.verify_n = VERIFY_FRAMES;
                self.verify_at = self.cand_fstart + (VERIFY_FRAMES * FRAME + NFFT + PERIOD) as i64;
                self.dec_reset();
            } else {
                self.prev_cand = self.cand_fstart;
                self.probe_n = true;
            }
        } else {
            self.probe_n = false;
        }
        if self.sync && self.verify_left > 0 && self.base + self.buf.len() as i64 >= self.verify_at {
            self.verify_left -= 1;
            self.verify_at += PI_;
            let t = if self.verify_n == ACQ_FRAMES { ACQ_THRESHOLD } else { ACQ_T8 };
            if self.acquire(self.verify_n, t, true) && frame_gap(self.cand_fstart, mine) <= JUMP_TOL {
                self.verify_left = 0;
                if (self.cand_fo - self.fo).abs() > 25.0 {
                    // Same signal, other frequency: restart on it at the frame now due.
                    let k = (self.fstart - self.cand_fstart + PI_ / 2).div_euclid(PI_);
                    self.commit(self.cand_fstart + k * PI_, self.cand_fo);
                    self.dec_reset();
                } else if (self.cand_fo - self.fo).abs() > 2.0 {
                    self.fo = self.cand_fo;
                    (self.cp_re, self.cp_im, self.cp_n, self.far) = (0.0, 0.0, 0, 0);
                }
            }
        }
    }

    fn commit(&mut self, fstart: i64, fo: f64) {
        self.fo = fo;
        self.fstart = fstart;
        self.nco_n = fstart;
        self.nco_ph = 0.0;
        (self.frame, self.have_prev, self.lost, self.slip_votes, self.bad, self.cp_re, self.cp_im, self.cp_n, self.far) = (0, false, 0, 0, 0, 0.0, 0.0, 0, 0);
        (self.s2, self.sig) = (0.0, 0.0);
        (self.usual, self.vol, self.avg, self.gone, self.silent, self.mute) = (0.0, 1.0, 0.3, 0, 0, false);
        self.prof = [0.0; 64];
        self.prof2 = [[0.0; 64]; 2];
        self.bad_n = 0;
        self.early = [0.0; 64];
        self.early_n = 0;
        self.probe_n = false;
        self.w_n = false;
        self.watch_at = fstart + (ACQ_FRAMES * FRAME + NFFT + PERIOD) as i64;
    }

    /// Searches the last `frames` frames for a pilot peak `thresh` times the mean. On success sets
    /// the candidate (an even frame start and the offset) and, unless `probe`, locks to it.
    fn acquire(&mut self, frames: usize, thresh: f32, probe: bool) -> bool {
        let tail = if frames == ACQ_FRAMES || (frames == VERIFY_FRAMES && probe) { PERIOD } else { 0 };
        let n = frames * FRAME;
        let off = self.buf.len() as i64 - (n + NFFT + tail) as i64;
        if off < 0 || self.base + off < self.fresh {
            return false;
        }
        let off = off as usize;
        let y = &self.buf[off..];
        let (m0, m1) = self.metric.split_at_mut(PERIOD);
        m0.fill(0.0);
        m1.fill(0.0);
        let mut mean = 0.0;
        for (root, m) in [m0, m1].into_iter().enumerate() {
            let p = &self.ptime[root];
            for i in 0..n {
                m[i % PERIOD] += corr(&y[i..i + NFFT], p);
            }
            mean += m.iter().sum::<f32>() / PERIOD as f32;
        }
        let (m0, m1) = self.metric.split_at(PERIOD);
        let at = |m: &[f32], t: i64| m[t.rem_euclid(PI_) as usize];
        // An offset f moves the two pilots' peaks by ±KAPPA·f: only the shift lining up every path wins.
        let mut best = (f64::MIN, 0i64);
        for d in -14..=14i64 {
            let s: f64 = (0..PI_).map(|t| at(m0, t - d) as f64 * at(m1, t + FRAME as i64 + d) as f64).sum();
            if s > best.0 {
                best = (s, d);
            }
        }
        let d = best.1;
        let msum = |t: i64| at(m0, t - d) + at(m1, t + FRAME as i64 + d);
        let (mut pk, mut peak) = (0i64, 0.0f32);
        for t in 0..PI_ {
            if msum(t) > peak {
                (peak, pk) = (msum(t), t);
            }
        }
        let mean = mean + 1e-20;
        if frames == ACQ_FRAMES {
            let w = (PERIOD / SEARCH_POINTS) as i64;
            for (i, a) in self.acq.iter_mut().enumerate() {
                *a = (i as i64 * w..(i as i64 + 1) * w).map(msum).fold(0.0, f32::max) / mean;
            }
            self.acq_serial += 1;
        }
        if peak / mean < thresh {
            return false;
        }
        // Both pilots must be there, or the frequency would be a guess.
        let (a, b) = (at(m0, pk - d), at(m1, pk + FRAME as i64 + d));
        if a.min(b) < 0.25 * (a + b) {
            return false;
        }
        if let Some(back) = (1..=36).rev().find(|&back| msum(pk - back) > 0.35 * peak) {
            pk = (pk - back).rem_euclid(PI_);
        }
        let t0 = (pk - NCP as i64).rem_euclid(PI_) as usize;
        let mut fo = d as f64 / KAPPA;
        // Fine frequency from the cyclic prefix, ±25 Hz around the coarse value.
        let (mut ar, mut ai) = (0.0f64, 0.0f64);
        let mut s = t0 % NSYM;
        while s + NSYM + NFFT < n + NFFT + tail {
            for i in NWIN..NCP {
                let p = y[s + i + NFFT] * y[s + i].conj();
                ar += p.re as f64;
                ai += p.im as f64;
            }
            s += NSYM;
        }
        let w = 2.0 * PI * fo * NFFT as f64 / FS;
        let (cr, ci) = (ar * w.cos() + ai * w.sin(), ai * w.cos() - ar * w.sin());
        fo += ci.atan2(cr) / (2.0 * PI * NFFT as f64 / FS);
        self.cand_fstart = self.base + (off + t0) as i64;
        self.cand_fo = fo;
        if !probe {
            let keep = if frames > ACQ_KEEP { ((frames - ACQ_KEEP) * FRAME) as i64 } else { 0 };
            self.commit(self.cand_fstart + keep, fo);
            self.verify_left = if frames == ACQ_FRAMES { 0 } else { VERIFY_TRIES };
            self.verify_n = if frames < VERIFY_FRAMES { VERIFY_FRAMES } else { ACQ_FRAMES };
            self.verify_at = self.cand_fstart + (self.verify_n * FRAME + NFFT + PERIOD) as i64;
        }
        true
    }

    /// One OFDM symbol whose prefix starts at absolute sample `s`: the 47 carriers.
    fn symbol(&self, s: i64) -> [C; NC] {
        let from = s + NCP as i64 - ADV;
        let y = &self.buf[(from - self.base) as usize..][..NFFT];
        let ph = self.nco_ph + 2.0 * PI * self.fo * (from - self.nco_n) as f64 / FS;
        let dph = 2.0 * PI * self.fo / FS;
        let mut rot = C::from_polar(1.0, -ph as f32);
        let step = C::from_polar(1.0, -dph as f32);
        let mut x = [C::default(); NFFT];
        for (xi, &yi) in x.iter_mut().zip(y) {
            *xi = yi * rot;
            rot *= step;
        }
        self.fft.fwd(&mut x);
        let g = (NC as f32).sqrt() / NFFT as f32;
        std::array::from_fn(|k| x[K0 + k] * g)
    }

    /// A pilot symbol: the smoothed channel estimate (and the bare one), updating noise and level.
    fn pilot(&mut self, s: i64, root: usize) -> ([C; NC], [C; NC]) {
        let y = self.symbol(s);
        let p = &self.pilot[root];
        let hls: [C; NC] = std::array::from_fn(|k| y[k] * p[k].conj());
        let sig = hls.iter().map(|h| h.norm_sqr()).sum::<f32>() / NC as f32;
        let w0 = &self.bank[1];
        let (mut res, mut tr) = (0.0, 0.0);
        for (j, w) in w0.iter().enumerate() {
            let h: C = hls.iter().zip(w).map(|(a, b)| a * b).sum();
            res += (hls[j] - h).norm_sqr();
            tr += w[j].re;
        }
        let s2 = res / NC as f32 / (1.0 - tr / NC as f32);
        self.pilot_now = (sig - s2) / (s2 + 1e-20);
        if self.s2 <= 0.0 {
            (self.s2, self.sig) = (s2, sig);
        } else {
            self.s2 += 0.15 * (s2 - self.s2);
            self.sig += 0.15 * (sig - self.sig);
        }
        let snr_db = self.snr_raw_db(1.0);
        let idx = if snr_db < 4.0 { 0 } else if snr_db < 12.0 { 1 } else if snr_db < 21.0 { 2 } else { 3 };
        let h = std::array::from_fn(|j| hls.iter().zip(&self.bank[idx][j]).map(|(a, b)| a * b).sum());
        (h, hls)
    }

    /// The delay of the earliest strong path, relative to the FFT window start (ADV when right).
    fn delay(&mut self, h: &[C; NC], parity: usize) -> f32 {
        let mut peak = 0.0f32;
        for t in 0..64 {
            let tau = t as f64 - 12.0;
            let (mut s, mut ws) = (C::default(), C::default());
            for (k, hk) in h.iter().enumerate() {
                let x = hk * C::from_polar(1.0, (2.0 * PI * (K0 + k) as f64 * tau / NFFT as f64) as f32);
                let w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * (k as f32 + 0.5) / NC as f32).cos();
                s += x;
                ws += x * w;
            }
            self.prof_now[t] = ws.norm_sqr();
            self.prof[t] += 0.1 * (s.norm_sqr() - self.prof[t]);
            self.prof2[parity][t] += 0.4 * (s.norm_sqr() - self.prof2[parity][t]);
            peak = peak.max(self.prof[t]);
        }
        self.prof.iter().position(|&p| p > 0.35 * peak).map_or(ADV as f32, |t| t as f32 - 12.0)
    }

    /// Locked on a late path while the first was faded: samples to move back, from the bare pilot.
    fn early(&mut self, hls: &[C; NC]) -> i64 {
        let (mut peak, mut mean) = (0.0f32, 0.0f32);
        for t in 0..64 {
            let a0 = 2.0 * PI * (t as f64 - 40.0) / NFFT as f64;
            let mut s = C::default();
            for (k, h) in hls.iter().enumerate() {
                let w = 0.5 - 0.5 * (2.0 * PI * (k as f64 + 0.5) / NC as f64).cos();
                s += h * C::from_polar(w as f32, (a0 * (K0 + k) as f64) as f32);
            }
            self.early[t] += 0.1 * (s.norm_sqr() - self.early[t]);
            peak = peak.max(self.early[t]);
            mean += self.early[t] / 64.0;
        }
        if peak < EARLY_PEAK * mean {
            self.early_n = 0;
            return 0;
        }
        let mut t = self.early.iter().position(|&e| e >= 0.35 * peak).unwrap_or(0);
        while t < 63 && self.early[t + 1] > self.early[t] {
            t += 1;
        }
        let back = ADV - (t as i64 - 40);
        self.early_n = if back >= EARLY_MIN { self.early_n + 1 } else { 0 };
        if self.early_n >= 6 { back } else { 0 }
    }

    /// Frequency error left, from the prefixes of the frame at `s`: angle 2π f / 50 Hz.
    fn cp_corr(&self, s: i64) -> (f64, f64) {
        let (mut ar, mut ai) = (0.0f64, 0.0f64);
        for l in 0..5 {
            let y = &self.buf[(s + (l * NSYM) as i64 - self.base) as usize..];
            for i in 8..NCP {
                let p = y[i + NFFT] * y[i].conj();
                ar += p.re as f64;
                ai += p.im as f64;
            }
        }
        let w = 2.0 * PI * self.fo * NFFT as f64 / FS;
        (ar * w.cos() + ai * w.sin(), ai * w.cos() - ar * w.sin())
    }

    /// Mutes when the pilots are gone (a strong signal at once, a weak one after the average
    /// drops); true when it has been gone long enough to give up the lock.
    fn gate(&mut self, now: f32, out: &mut [f32]) -> bool {
        self.avg += 0.25 * (now.min(2.0) - self.avg);
        if now < PILOT_NONE {
            self.gone += 1;
        } else {
            self.gone = 0;
            self.usual += 0.15 * (now - self.usual);
        }
        if self.mute {
            if now > PILOT_SURE || self.avg > AVG_ON {
                self.mute = false;
            }
        } else if if self.usual > PILOT_WEAK { self.gone >= if self.usual > PILOT_STRONG { 1 } else { 2 } } else { self.avg < AVG_OFF } {
            self.mute = true;
            self.avg = self.avg.min(AVG_OFF);
        }
        self.silent = if self.mute { self.silent + 1 } else { 0 };
        let (to, by) = (if self.mute { 0.0 } else { 1.0 }, 1.0 / 160.0);
        for o in out {
            self.vol = if self.vol < to { (self.vol + by).min(to) } else { (self.vol - by).max(to) };
            *o *= self.vol;
        }
        self.silent >= SILENT_FRAMES
    }

    /// One frame: pilot, four data symbols, next pilot.
    fn process_frame(&mut self, out: &mut Vec<f32>) {
        let root = self.frame & 1;
        if !self.have_prev {
            self.hprev = self.pilot(self.fstart, root).0;
            self.have_prev = true;
        }
        // The end of a transmission: two marker symbols after the closing pilot.
        let marks = (1..=2)
            .filter(|&j| {
                let y = self.symbol(self.fstart + (j * NSYM) as i64);
                let (mut cr, mut py, mut ph) = (0.0, 0.0, 0.0);
                for ((yk, e), h) in y.iter().zip(&self.eoo).zip(&self.hprev) {
                    let e = e * h;
                    cr += (yk * e.conj()).re;
                    py += yk.norm_sqr();
                    ph += e.norm_sqr();
                }
                cr > 0.45 * (py * ph + 1e-20f32).sqrt()
            })
            .count();
        if marks == 2 {
            self.sync = false;
            self.last_search = self.fstart + 3 * NSYM as i64;
            self.fresh = self.fstart + 4 * NSYM as i64;
            self.ended += 1;
            self.dec_reset();
            return;
        }
        let (hn, hb) = self.pilot(self.fstart + FRAME as i64, root ^ 1);
        let now = self.pilot_now;
        let rot: C = hn.iter().zip(&self.hprev).map(|(a, b)| a * b.conj()).sum();
        let phi = rot.im.atan2(rot.re);
        let s2 = self.s2.max(1e-6);
        let mut llr = [0.0f32; NSLOT];
        let start = out.len();
        for j in 0..ND {
            let w = (j + 1) as f32 / NF as f32;
            let (ra, rb) = (C::from_polar(1.0, phi * w), C::from_polar(1.0, -phi * (1.0 - w)));
            let y = self.symbol(self.fstart + ((j + 1) * NSYM) as i64);
            let (mut voice, mut csi, mut i) = ([0.0f32; 2 * NV], [0.0f32; NV], 0);
            for k in 0..NC {
                let h = self.hprev[k] * ra * (1.0 - w) + hn[k] * rb * w;
                let p = h.norm_sqr();
                let z = y[k] * h.conj();
                self.scope[j * NC + k] = z / (p + s2);
                if let Some(q) = (0..NSLOT).find(|&q| slot_carrier(j, q) == k) {
                    llr[(q + j) % NSLOT] += z.re / s2;
                    continue;
                }
                (voice[2 * i], voice[2 * i + 1]) = (z.re / (p + s2), z.im / (p + s2));
                csi[i] = (p / s2).clamp(1e-2, 1e4).log10();
                i += 1;
            }
            if let Some(d) = &mut self.dec {
                d.frame(&voice, &csi, out);
            }
        }
        let over = self.gate(now, &mut out[start..]);
        for (c, h) in self.car_snr.iter_mut().zip(&hn) {
            *c = 10.0 * (h.norm_sqr() / s2 + 1e-6).log10();
        }
        for (b, l) in llr.iter().enumerate() {
            self.id_acc[(self.id_n + b) % ID_BLOCK] += l;
        }
        self.id_n += NSLOT;
        if self.id_n >= ID_BLOCK && (self.id_n / NSLOT).is_multiple_of(10)
            && let Some((c, g)) = crate::id::decode(&self.id_acc)
        {
            (self.call, self.grid) = (c, g);
        }
        self.track(now, phi, hn, hb);
        if self.lost > LOST_FRAMES || over {
            self.sync = false;
            self.last_search = self.base + self.buf.len() as i64;
            self.fresh = self.fstart;
            self.dec_reset();
        }
    }

    /// Frequency from the pilot-to-pilot rotation and the prefixes, timing from the delay profile.
    fn track(&mut self, now: f32, phi: f32, hn: [C; NC], hb: [C; NC]) {
        let next = self.fstart + FRAME as i64;
        self.nco_ph = (self.nco_ph + 2.0 * PI * self.fo * (next - self.nco_n) as f64 / FS) % (2.0 * PI);
        self.nco_n = next;
        let snr_db = self.snr_raw_db(1.0);
        let (cr, ci) = self.cp_corr(self.fstart);
        self.cp_re = 0.75 * self.cp_re + cr;
        self.cp_im = 0.75 * self.cp_im + ci;
        self.cp_n += 1;
        let hz = 2.0 * PI * NFFT as f64 / FS;
        let cpf = self.cp_im.atan2(self.cp_re) / hz;
        let cp1 = ci.atan2(cr) / hz;
        // Frequency and timing only follow this frame while there is a signal to go by.
        let clear = snr_db > CLEAR_DB && now > PILOT_SURE;
        let fphi = phi as f64 / (2.0 * PI * FRAME as f64 / FS);
        let rep = FS / FRAME as f64;
        let agree = (fphi - cp1 - rep * ((fphi - cp1) / rep).round()).abs();
        let off = cpf.abs() > 3.5 && cp1.abs() > 3.5 && cp1 * cpf > 0.0 && (self.far == 0 || (cp1 - self.cp_last).abs() < 4.0) && (cpf.abs() > 8.0 || agree < 2.0);
        self.far = if off { self.far + 1 } else { 0 };
        if clear && self.cp_n >= 3 && self.far >= if cpf.abs() > 8.0 { 2 } else { 3 } {
            self.fo += 0.5 * (cp1 + self.cp_last);
            (self.cp_re, self.cp_im, self.cp_n, self.bad, self.far) = (0.0, 0.0, 0, 0, 0);
            self.prof2 = [[0.0; 64]; 2];
        } else {
            self.fo += 0.15 * fphi * now.clamp(0.0, 1.0) as f64;
        }
        self.cp_last = cp1;
        let dly = self.delay(&hn, (self.frame + 1) & 1);
        self.slip_votes += if dly > ADV as f32 + 2.5 {
            1
        } else if dly < ADV as f32 - 2.5 {
            -1
        } else {
            -((self.slip_votes > 0) as i32) + (self.slip_votes < 0) as i32
        };
        self.hprev = hn;
        self.fstart = next;
        self.frame += 1;
        if snr_db <= CLEAR_DB {
            self.slip_votes = 0;
        }
        if self.slip_votes.abs() >= 8 {
            let step = self.slip_votes.signum();
            self.fstart += step as i64;
            if step > 0 {
                self.prof.copy_within(1.., 0);
            } else {
                self.prof.copy_within(..63, 1);
            }
            self.slip_votes = 0;
            self.hprev = self.pilot(self.fstart, self.frame & 1).0;
        }
        let back = self.early(&hb);
        if back != 0 && self.fstart - back + NCP as i64 - ADV >= self.base {
            self.fstart -= back;
            self.prof = [0.0; 64];
            self.prof2 = [[0.0; 64]; 2];
            self.early = [0.0; 64];
            (self.early_n, self.slip_votes) = (0, 0);
            self.s2 = 0.0;
            self.hprev = self.pilot(self.fstart, self.frame & 1).0;
        }
        // Off by a whole carrier or more: the two chirps see the channel at different delays.
        let (mut best, mut lag) = (0.0f32, 0i64);
        for l in -15..=15i64 {
            let c: f32 = (15..49).map(|t| self.prof2[0][t] * self.prof2[1][(t as i64 + l) as usize]).sum();
            if c > best {
                (best, lag) = (c, l);
            }
        }
        let n = (lag as f64 / (2.0 * KAPPA * DF_HZ)).round() as i64;
        self.bad = if n != 0 && n == self.bad_n { self.bad + 1 } else { 0 };
        self.bad_n = n;
        if clear && self.bad >= 3 {
            self.fo += n as f64 * DF_HZ;
            (self.bad, self.cp_re, self.cp_im, self.cp_n) = (0, 0.0, 0.0, 0);
            self.prof2 = [[0.0; 64]; 2];
        }
        self.lost = if snr_db < LOST_DB { self.lost + 1 } else { 0 };
    }

    /// While locked and muted, the long window looks again about once a second; the signal found
    /// elsewhere twice running in the same place is followed there.
    fn watch(&mut self) {
        if self.silent < 6 || self.base + (self.buf.len() as i64) < self.watch_at {
            if self.silent < 6 {
                self.w_n = false;
            }
            return;
        }
        self.watch_at = self.base + self.buf.len() as i64 + 2 * FRAME as i64;
        let mine = self.fstart - (self.frame & 1) as i64 * FRAME as i64;
        if !self.acquire(ACQ_FRAMES, ACQ_THRESHOLD, true) {
            return;
        }
        let (c, f) = (self.cand_fstart, self.cand_fo);
        if (f - self.fo).abs() < 4.0 && frame_gap(c, mine) <= 12 {
            self.w_n = false;
            return;
        }
        if self.w_n && frame_gap(c, self.w_fstart) <= 24 && (f - self.w_fo).abs() < 4.0 {
            let k = (self.fstart - c + PI_ / 2).div_euclid(PI_);
            self.commit(c + k * PI_, f);
            self.dec_reset();
        } else {
            (self.w_n, self.w_fstart, self.w_fo) = (true, c, f);
        }
    }
}

/// Circular distance between two even-frame starts, in samples.
fn frame_gap(a: i64, b: i64) -> i64 {
    let d = (a - b).rem_euclid(PI_);
    if d > PI_ / 2 { PI_ - d } else { d }
}

/// |Σ y·conj(p)|², with four running sums so the compiler can vectorize.
fn corr(y: &[C], p: &[C]) -> f32 {
    let (mut re, mut im) = ([0.0f32; 4], [0.0f32; 4]);
    for (yc, pc) in y.as_chunks::<4>().0.iter().zip(p.as_chunks::<4>().0) {
        for l in 0..4 {
            re[l] += yc[l].re * pc[l].re + yc[l].im * pc[l].im;
            im[l] += yc[l].im * pc[l].re - yc[l].re * pc[l].im;
        }
    }
    let (r, i): (f32, f32) = (re.iter().sum(), im.iter().sum());
    r * r + i * i
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tx::Transmitter;

    fn f32s(b: &[u8]) -> Vec<f32> {
        b.as_chunks::<4>().0.iter().map(|&c| f32::from_le_bytes(c)).collect()
    }

    fn reference() -> (Vec<f32>, Vec<f32>) {
        (f32s(include_bytes!("../testdata/enc_out.f32")), f32s(include_bytes!("../testdata/tx_audio.f32")))
    }

    fn run(rx: &mut Receiver, audio: &[f32]) -> Vec<Status> {
        let mut out = Vec::new();
        audio.chunks(160).map(|b| {
            rx.push(&b.iter().map(|&x| C::new(x, 0.0)).collect::<Vec<_>>(), &mut out);
            rx.status()
        }).collect()
    }

    /// The envelope moved by `hz`, as real audio with white noise for `snr_db` in 3 kHz.
    fn channel(s: &[C], hz: f64, snr_db: f64) -> Vec<f32> {
        let ps = s.iter().map(|v| v.re * v.re).sum::<f32>() / s.len() as f32;
        let sigma = (ps as f64 / 10f64.powf(snr_db / 10.0) / 0.75).sqrt();
        let mut seed = 1u64;
        let mut unif = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        s.iter().enumerate().map(|(i, v)| {
            let g = (-2.0 * unif().ln()).sqrt() * (2.0 * PI * unif()).cos();
            (v * C::from_polar(1.0, (2.0 * PI * hz * i as f64 / FS) as f32)).re + (sigma * g) as f32
        }).collect()
    }

    /// The modem port gives the reference's transmit audio from the reference's voice values.
    #[test]
    fn transmit_matches_the_reference() {
        let (voice, want) = reference();
        let mut tx = Transmitter::new();
        let mut got = Vec::new();
        for v in voice.as_chunks::<{ 2 * NV }>().0 {
            tx.push(v, &mut got);
        }
        tx.end(&mut got);
        let got: Vec<f32> = got.iter().map(|c| c.re).collect();
        assert_eq!(got.len(), want.len() + 2 * NSYM, "the end marker's two symbols come on top");
        let n = want.len() - 160;
        let (s, e) = (0..n).fold((0.0, 0.0), |(s, e), i| (s + (want[i] as f64).powi(2), e + (want[i] as f64 - 2.0 * got[i] as f64).powi(2)));
        let match_db = 10.0 * (s / e).log10();
        assert!(match_db > 50.0, "{match_db:.1} dB");
    }

    /// The reference's own transmission locks on tune, clean, with no station ID (none was set).
    #[test]
    fn locks_on_the_reference_vector() {
        let (_, audio) = reference();
        let mut rx = Receiver::new();
        let st = run(&mut rx, &audio);
        let locked = st.iter().position(|s| s.sync).expect("locks");
        assert!(locked * 160 < 4000, "within half a second: {locked}");
        let last = st.last().unwrap();
        assert!(last.sync && last.freq_offset_hz.abs() < 1.0 && last.snr_db > 20.0, "{last:?}");
        assert!(last.callsign.is_empty());
        let (iq, snr) = rx.scope().unwrap();
        assert!(snr.iter().all(|&s| s > 15.0), "{snr:?}");
        assert!(iq.iter().all(|z| z.norm() < 5.0));
    }

    /// Our own transmission with a station ID, 120 Hz off tune at 0 dB: lock, tune, ID, and the
    /// end marker drops the lock at once.
    #[test]
    fn reads_the_station_id_off_tune_and_stops_at_the_end_marker() {
        let mut tx = Transmitter::new();
        tx.set_id("W1AW", "FN31").unwrap();
        let mut seed = 7u32;
        let mut audio = vec![C::default(); 4000];
        for _ in 0..4 * 60 {
            let v: [f32; 2 * NV] = std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
            });
            tx.push(&v, &mut audio);
        }
        tx.end(&mut audio);
        let signal_end = audio.len();
        audio.extend(vec![C::default(); 8000]);
        let st = run(&mut Receiver::new(), &channel(&audio, 120.0, 0.0));
        let named = st.iter().position(|s| s.callsign == "W1AW").expect("the station ID decodes");
        assert_eq!(st[named].grid, "FN31");
        assert!(named * 160 < 4000 + 2 * 40 * FRAME, "within two ID blocks: {} s", named as f64 * 0.02);
        assert!((st[named].freq_offset_hz - 120.0).abs() < 3.0, "{:?}", st[named]);
        let dropped = st.iter().rposition(|s| s.sync).unwrap();
        assert!(dropped * 160 < signal_end + 2 * FRAME, "unlocked at the end marker");
        assert!(!st.last().unwrap().sync);
    }
}
