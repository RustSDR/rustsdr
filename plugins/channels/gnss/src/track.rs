//! One tracking channel per acquired PRN (spec §4): E/P/L correlators driven by a carrier NCO and a
//! carrier-aided code NCO, a non-coherent E−L DLL, and an FLL-assisted Costas PLL. Bit sync by the
//! transition-histogram method. A GLONASS channel ([`Channel::fdma`]) also wipes off its FDMA
//! offset from the 1602 MHz centre and syncs to the 10 ms meander symbols instead of 20 ms bits. A
//! BeiDou channel finds its bit edges by the Neumann-Hoffman code over each 20 ms bit instead.

use crate::code::{Code, Sys};
use num_complex::{Complex32, Complex64};

const L1_HZ: f64 = 1_575_420_000.0;

/// Prompt correlator output and loop state after one integration period (one code period).
#[derive(Clone, Copy, Debug, Default)]
pub struct Epoch {
    pub i_p: f64,
    pub q_p: f64,
    /// Carrier-lock indicator `(I²−Q²)/(I²+Q²)`, near +1 when locked (spec §4).
    pub lock: f64,
    /// The secondary-code chip (`±1`) this period carries once bit-synced: BeiDou's Neumann-Hoffman
    /// code, else 1.
    pub sec: f64,
    /// Current carrier Doppler estimate, Hz.
    pub doppler: f64,
}

pub struct Channel {
    code: Code,
    fs: f64,
    // Carrier NCO: FDMA offset from the tuned centre (GLONASS) plus the tracked Doppler.
    if_hz: f64,
    /// RF carrier, for code-Doppler aiding.
    rf_hz: f64,
    carr_phase: f64,
    doppler: f64,
    pll_v: f64, // integrated frequency (Hz)
    // Code NCO (phase in chips).
    code_phase: f64,
    dll_bias: f64, // chips/s correction
    // Accumulators for the current period.
    acc: [Complex32; 3], // early, prompt, late
    // Loop bandwidths.
    bn_pll: f64,
    bn_fll: f64,
    bn_dll: f64,
    prev_prompt: Option<Complex32>,
    /// Running narrow/wide power for a C/N0 estimate.
    pub cn0: f64,
    pub epochs: u64,
    // Bit sync: transition counts per symbol phase (20 ms bit, or 10 ms GLONASS meander symbol).
    sym_ms: u32,
    hist: [u32; 20],
    ms_index: u32,
    last_ip_sign: f64,
    pub bit_phase: Option<u32>,
    // BeiDou: the last 20 prompt I by period, and the summed NH correlation per bit phase.
    ring: [f64; 20],
    nh_sum: [f64; 20],
}

impl Channel {
    /// Starts a channel from an acquisition result: the code phase at the first sample it will be
    /// fed, in samples, and the Doppler in Hz.
    pub fn new(code: Code, fs: f64, code_phase_samples: f64, doppler: f64) -> Self {
        Self {
            // GPS 20 ms bits, GLONASS 10 ms meander halves; Galileo E1-B one symbol per 4 ms code,
            // SBAS one per two codes.
            sym_ms: match code.sys {
                Sys::Glonass => 10,
                Sys::Galileo => 1,
                Sys::Sbas => 2,
                _ => 20,
            },
            if_hz: 0.0,
            rf_hz: if code.sys == Sys::Beidou { crate::beidou::B1I_HZ } else { L1_HZ },
            code_phase: code_phase_from_samples(&code, fs, code_phase_samples),
            code,
            fs,
            carr_phase: 0.0,
            doppler,
            pll_v: doppler,
            dll_bias: 0.0,
            acc: [Complex32::default(); 3],
            bn_pll: 18.0,
            bn_fll: 5.0,
            bn_dll: 1.5,
            prev_prompt: None,
            cn0: 0.0,
            epochs: 0,
            hist: [0; 20],
            ms_index: 0,
            last_ip_sign: 0.0,
            bit_phase: None,
            ring: [0.0; 20],
            nh_sum: [0.0; 20],
        }
    }

    /// A GLONASS channel on FDMA channel `k` of a capture centred on FDMA channel `centre`.
    pub fn fdma(mut self, k: i8, centre: i8) -> Self {
        self.if_hz = crate::glonass::if_hz(k, centre);
        self.rf_hz = crate::glonass::BASE_HZ + crate::glonass::offset_hz(k);
        self
    }

    /// Code periods per data symbol for bit sync: 20 ms bits, 10 ms GLONASS meander symbols.
    pub fn sym_ms(&self) -> u32 {
        self.sym_ms
    }

    /// Seconds since the current code period began (code phase over chip rate).
    pub fn code_time(&self) -> f64 {
        self.code_phase / self.code.chip_rate
    }

    /// One code period, seconds.
    pub fn period_s(&self) -> f64 {
        self.code.period_s()
    }

    pub fn sys(&self) -> Sys {
        self.code.sys
    }

    pub fn prn(&self) -> u8 {
        self.code.prn
    }

    /// Current code-NCO phase in chips (0..code length), for transmit-time / pseudorange formation.
    pub fn code_phase(&self) -> f64 {
        self.code_phase
    }

    /// Current carrier Doppler estimate, Hz.
    pub fn doppler_hz(&self) -> f64 {
        self.doppler
    }

    /// Replica chip value (`±1`, with BOC subcarrier) at a code phase offset in chips.
    fn replica(&self, offset: f64) -> f32 {
        let phase = self.code_phase + offset;
        // `code_phase` is within one code length and the offset within a chip: one wrap at most.
        let (f, n) = (phase.floor(), self.code.len() as f64);
        let idx = (if f < 0.0 { f + n } else if f >= n { f - n } else { f }) as usize;
        let chip = self.code.chips[idx];
        if self.code.boc {
            let sub = if (phase * 2.0).floor() as i64 & 1 == 0 { 1.0 } else { -1.0 };
            chip * sub
        } else {
            chip
        }
    }

    /// Carrier-aided code rate (chips/s): nominal, stretched by carrier Doppler, plus DLL bias.
    fn code_rate(&self) -> f64 {
        self.code.chip_rate * (1.0 + self.doppler / self.rf_hz) + self.dll_bias
    }

    /// The carrier wipe-off phasor e^(−i·phase) and its turn per sample, then the carrier and code
    /// steps per sample: fixed until the loops update at the end of a period.
    fn ncos(&self) -> (Complex64, Complex64, f64, f64) {
        let step = std::f64::consts::TAU * (self.if_hz + self.doppler) / self.fs;
        (Complex64::from_polar(1.0, -self.carr_phase), Complex64::from_polar(1.0, -step), step, self.code_rate() / self.fs)
    }

    /// Feeds one block of IQ; returns a completed [`Epoch`] for each code period that finished.
    pub fn process(&mut self, iq: &[Complex32]) -> Vec<Epoch> {
        let mut out = Vec::new();
        let len = self.code.len() as f64;
        // A turning phasor (re-anchored to the exact phase each period) instead of a sine per sample.
        let (mut carr, mut turn, mut carr_step, mut code_step) = self.ncos();
        for &x in iq {
            // Carrier wipe-off.
            let wiped = x * Complex32::new(carr.re as f32, carr.im as f32);
            let (e, p, l) = (self.replica(-0.5), self.replica(0.0), self.replica(0.5));
            self.acc[0] += wiped * e;
            self.acc[1] += wiped * p;
            self.acc[2] += wiped * l;
            carr *= turn;
            self.carr_phase += carr_step;
            self.code_phase += code_step;
            if self.code_phase >= len {
                self.code_phase -= len;
                out.push(self.close_period());
                (carr, turn, carr_step, code_step) = self.ncos();
            }
        }
        out
    }

    /// One integration period finished: run the discriminators and loop filters.
    fn close_period(&mut self) -> Epoch {
        let t = self.code.period_s();
        self.carr_phase = self.carr_phase.rem_euclid(std::f64::consts::TAU); // stay precise at MHz offsets
        let [ea, pa, la] = self.acc;
        self.acc = [Complex32::default(); 3];
        let (i_p, q_p) = (pa.re as f64, pa.im as f64);

        // DLL: non-coherent normalised early-minus-late (spec §4).
        let (e, l) = (ea.norm() as f64, la.norm() as f64);
        if e + l > 0.0 {
            let d_code = 0.5 * (e - l) / (e + l);
            // First-order DLL, ω0 = 4·Bn: proportional code-rate correction (chips/s) under carrier
            // aiding (spec §4). A positive E−L means the local code is early, so the rate is slowed
            // (negative correction) to retard it.
            self.dll_bias = -4.0 * self.bn_dll * d_code;
        }

        // Carrier: FLL pull-in blended with the Costas PLL (spec §4 loop filters, ζ=0.707). The
        // two-quadrant arctangent Q/I is the data-bit-insensitive Costas discriminator (a data-bit
        // sign flip changes both I and Q, leaving the ratio unchanged); it locks to ±π, not ±π/2.
        let d_phase = if i_p.abs() > 1e-9 {
            (q_p / i_p).atan() / std::f64::consts::TAU
        } else {
            0.25 * q_p.signum()
        }; // cycles
        let mut d_freq = 0.0;
        if let Some(prev) = self.prev_prompt {
            let cross = prev.re as f64 * q_p - i_p * prev.im as f64;
            let dot = prev.re as f64 * i_p + prev.im as f64 * q_p;
            // GLONASS's meander flips the sign every 10 ms, Galileo's symbols every 4 ms and
            // BeiDou's NH code every few ms; the four-quadrant form would read each flip as a
            // half-cycle and bias the loop, so fold it to two quadrants there.
            let flips = self.sym_ms < 20 || self.code.sys == Sys::Beidou;
            let (cross, dot) = if flips && dot < 0.0 { (-cross, -dot) } else { (cross, dot) };
            d_freq = cross.atan2(dot) / (std::f64::consts::TAU * t);
        }
        self.prev_prompt = Some(pa);
        let w0 = self.bn_pll / 0.53;
        let w0f = 4.0 * self.bn_fll;
        // FLL assists only during pull-in; afterwards the type-2 PLL alone holds zero steady-state
        // phase error (spec §4: "FLL first, then PLL").
        let fll = if self.epochs < 250 { w0f * d_freq } else { 0.0 };
        self.pll_v += (w0 * w0 * d_phase + fll) * t;
        self.doppler = self.pll_v + 1.414 * w0 * d_phase;

        // C/N0 from the prompt power (narrowband over wideband), smoothed.
        let power = i_p * i_p + q_p * q_p;
        let inst = if power > 0.0 { (i_p * i_p / power).max(1e-6) } else { 1e-6 };
        let cn0 = 10.0 * (inst / t / (1.0 - inst).max(1e-6)).log10();
        self.cn0 = if self.epochs == 0 { cn0 } else { self.cn0 + 0.05 * (cn0 - self.cn0) };
        self.epochs += 1;

        // Bit-sync histogram: count I_P sign changes at each of the 20 ms phases.
        let m = self.ms_index as usize;
        let sign = if i_p >= 0.0 { 1.0 } else { -1.0 };
        if self.last_ip_sign != 0.0 && sign != self.last_ip_sign {
            self.hist[m] += 1;
        }
        self.last_ip_sign = sign;
        if self.code.sys == Sys::Beidou {
            // NH correlation if this period ends a bit; a bit ending here means the next begins
            // at phase m + 1, which is what `bit_phase` names.
            self.ring[m] = i_p;
            let c: f64 = (0..20).map(|k| self.ring[(m + 1 + k) % 20] * crate::beidou::NH[k]).sum();
            self.nh_sum[(m + 1) % 20] += c.abs();
        }
        self.ms_index = (self.ms_index + 1) % self.sym_ms;
        if self.epochs > 400 {
            let score: Vec<f64> = if self.code.sys == Sys::Beidou { self.nh_sum.to_vec() } else { self.hist[..self.sym_ms as usize].iter().map(|&c| c as f64).collect() };
            let (best, _) = score.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
            self.bit_phase = Some(best as u32);
        }
        let sec = match self.bit_phase {
            Some(bp) if self.code.sys == Sys::Beidou => crate::beidou::NH[(m + 20 - bp as usize) % 20],
            _ => 1.0,
        };

        let lock = if power > 0.0 { (i_p * i_p - q_p * q_p) / power } else { 0.0 };
        Epoch { i_p, q_p, lock, doppler: self.doppler, sec }
    }
}

/// The initial code phase in chips from an acquisition code phase in input samples.
fn code_phase_from_samples(code: &Code, fs: f64, samples: f64) -> f64 {
    (samples * code.chip_rate / fs).rem_euclid(code.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::ca_code;
    use crate::synth;

    #[test]
    fn carrier_and_code_loops_lock() {
        let fs = 2_046_000.0;
        let code = ca_code(11);
        let true_doppler = 1200.0;
        // 800 ms of a clean signal, constant data bit, code phase zero.
        let iq = synth::signal(&code, fs, 800, 0, true_doppler, 1.0, &[], 0.05, 7);
        // Start with a deliberate Doppler error and a third-of-a-chip code error (acquisition hands
        // tracking a code phase within a chip; the DLL pull-in range is ±½ chip).
        let mut ch = Channel::new(ca_code(11), fs, 0.6, true_doppler - 150.0);
        let mut eps = Vec::new();
        for chunk in iq.chunks(4096) {
            eps.extend(ch.process(chunk));
        }
        // Average over the last 200 ms (past pull-in): the phase is steady, so I accumulates while
        // the noisy Q averages toward zero.
        let tail = &eps[eps.len() - 200..];
        let doppler = tail.iter().map(|e| e.doppler).sum::<f64>() / tail.len() as f64;
        let si: f64 = tail.iter().map(|e| e.i_p).sum();
        let sq: f64 = tail.iter().map(|e| e.q_p).sum();
        let lock = tail.iter().map(|e| e.lock).sum::<f64>() / tail.len() as f64;
        assert!((doppler - true_doppler).abs() < 5.0, "doppler {doppler}");
        assert!(lock > 0.8, "carrier not locked: {lock}");
        assert!(si.abs() > 10.0 * sq.abs(), "I {si} Q {sq}");
    }
}

