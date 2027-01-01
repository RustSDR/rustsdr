//! The transmit gate (TRANSMISSION.md, "HackRF transmit for learning"). Every SDR transmission goes
//! through [`Transmitter::transmit`]: it checks the plan, opens the radio, sends, and turns it off.
//!
//! - Enable is per session ([`Transmitter::enable`]), never saved; a new `Transmitter` is off.
//! - In every mode: no part of the signal (centre ± half its width) in a protected band
//!   (`sdr_core::tx::protected`), and no transmission longer than the timeout (60 s by default).
//! - Conducted (dummy load, ≥ 40 dB attenuator or shielded box): any other frequency, amplifier off,
//!   gain at most [`CONDUCTED_GAIN_CAP_DB`].
//! - Per signal, TRANSMISSION.md's table ([`Plan::refused`]): the amateur modes, wide FM and
//!   spectrum painting not in SRD mode, frames for your own devices not in amateur mode, broadcast
//!   test signals (DAB, DVB-T) in conducted mode only.
//! - SRD: `sdr_core::tx::check` with no licence, the gain capped so the estimated radiated power
//!   ([`max_dbm`] plus the antenna gain) stays under the segment's `max_mw`, and its duty cycle per hour.
//! - Amateur: `sdr_core::tx::check` with the amateur licence, and a callsign.

use sdr_core::Complex32;
use sdr_core::tx::{self, Licence, Protected, Segment};
pub use sdr_dsp::siggen::Refused;
use sdr_plugin_api::{TxDevice, TxSettings};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use web_time::{Instant, SystemTime, UNIX_EPOCH};

/// Where the signal goes.
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    /// Into a dummy load, a cable with at least 40 dB attenuation, or a shielded box.
    Conducted,
    /// Over the air in the licence-free SRD segments, from an antenna of this gain (dBi).
    Srd { antenna_dbi: f64 },
    /// Over the air on the amateur bands, under this callsign.
    Amateur { callsign: String },
}

impl Mode {
    pub fn name(&self) -> &'static str {
        match self {
            Mode::Conducted => "conducted",
            Mode::Srd { .. } => "SRD",
            Mode::Amateur { .. } => "amateur",
        }
    }
}

/// One transmission asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The radio's centre frequency, Hz.
    pub freq_hz: f64,
    pub rate: f64,
    /// The signal lies within `freq_hz` ± half this. Mirror images and the radio's own carrier
    /// leak sit around the centre, so offsets count both ways.
    pub width_hz: f64,
    /// TX gain, dB (HackRF 0–47).
    pub gain_db: u32,
    pub amp: bool,
    pub seconds: f64,
    /// The over-the-air modes that may not send the signal (`sdr_txmodes::refused`, `Signal::refused`).
    pub refused: Refused,
}

/// Why a plan may go out.
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    /// The band-plan segment it lies in (none in conducted mode).
    pub segment: Option<String>,
    pub gain_cap_db: u32,
    /// Estimated output at the antenna port at the asked gain (full-scale IQ), dBm.
    pub est_dbm: f64,
    /// SRD: the segment's limit less the antenna gain, dBm.
    pub limit_dbm: Option<f64>,
    /// SRD with a duty cycle: seconds used in the last hour and allowed per hour.
    pub duty: Option<(f64, f64)>,
}

impl std::fmt::Display for Verdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}; gain cap {} dB; about {:.0} dBm at the antenna port", self.segment.as_deref().unwrap_or("conducted"), self.gain_cap_db, self.est_dbm)?;
        if let Some(l) = self.limit_dbm {
            write!(f, " (limit {l:.1} dBm)")?;
        }
        if let Some((used, allowed)) = self.duty {
            write!(f, "; {used:.1} s of {allowed:.0} s used this hour")?;
        }
        Ok(())
    }
}

/// How a transmission ended.
#[derive(Debug, Clone, PartialEq)]
pub enum End {
    Done,
    Stopped,
    Timeout,
    Failed(String),
}

/// One line of the transmit log.
#[derive(Debug, Clone, PartialEq)]
pub struct TxLog {
    /// When it started, seconds since 1970 (UTC).
    pub unix_s: f64,
    pub freq_hz: f64,
    pub width_hz: f64,
    pub mode: &'static str,
    pub gain_db: u32,
    pub amp: bool,
    /// How long it was on air, s.
    pub seconds: f64,
    pub end: End,
    /// Times the radio ran out of samples (its USB queue ran empty), as the radio counts them.
    pub underflows: u64,
}

impl std::fmt::Display for TxLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:.0} {} ±{} {} gain {} dB{} {:.2} s {:?} {} underflows",
            self.unix_s,
            sdr_core::format_hz(self.freq_hz),
            sdr_core::format_hz(self.width_hz / 2.0),
            self.mode,
            self.gain_db,
            if self.amp { " +amp" } else { "" },
            self.seconds,
            self.end,
            self.underflows
        )
    }
}

/// Conducted mode's TX gain cap. With the amplifier off, [`max_dbm`] − [`AMP_DB`] − (47 − 20) is
/// at most −23 dBm (5 µW) anywhere: −63 dBm after the 40 dB attenuator, harmless to a receiver.
pub const CONDUCTED_GAIN_CAP_DB: u32 = 20;
/// The HackRF's highest TX gain, dB.
pub const GAIN_MAX_DB: u32 = 47;
/// The least the RF amplifier is assumed to add, dB (it adds about 11–14): with it off, the output
/// is assumed this much below [`max_dbm`], so the estimate errs high.
pub const AMP_DB: f64 = 11.0;
/// Default per-transmission timeout, s.
pub const TIMEOUT_S: f64 = 60.0;

/// The HackRF One's highest output, dBm (gain 47, amplifier on, full-scale IQ): the top of each
/// range Great Scott Gadgets documents (1 MHz–2.75 GHz up to 15 dBm; 2.75–4 GHz up to 5 dBm;
/// 4–6 GHz up to 0 dBm). The real output is usually lower, so caps built on it err low.
pub fn max_dbm(hz: f64) -> f64 {
    match hz {
        h if h < 2.75e9 => 15.0,
        h if h < 4e9 => 5.0,
        _ => 0.0,
    }
}

/// Estimated output, dBm, for a signal spanning `lo`–`hi` Hz.
fn est_dbm(lo: f64, hi: f64, gain_db: u32, amp: bool) -> f64 {
    max_dbm(lo).max(max_dbm(hi)) - if amp { 0.0 } else { AMP_DB } - (GAIN_MAX_DB - gain_db.min(GAIN_MAX_DB)) as f64
}

/// A callsign: 3–10 letters, digits and `/`, with at least one of each of letter and digit.
fn callsign_ok(c: &str) -> bool {
    (3..=10).contains(&c.len()) && c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '/') && c.chars().any(|ch| ch.is_ascii_digit()) && c.chars().any(|ch| ch.is_ascii_alphabetic())
}

const HOUR_S: f64 = 3600.0;

pub struct Transmitter {
    mode: Option<Mode>,
    segments: Vec<Segment>,
    protected: Vec<Protected>,
    /// Longest transmission, s.
    pub timeout_s: f64,
    /// (segment, start, seconds on air), starts in seconds since `epoch`, the last hour only.
    on_air_by_segment: Vec<(String, f64, f64)>,
    log: Vec<TxLog>,
    on_air: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    epoch: Instant,
}

impl Default for Transmitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Transmitter {
    /// Off until [`Transmitter::enable`]; the built-in band plan and protected list.
    pub fn new() -> Self {
        Self {
            mode: None,
            segments: tx::europe(),
            protected: tx::protected(),
            timeout_s: TIMEOUT_S,
            on_air_by_segment: Vec::new(),
            log: Vec::new(),
            on_air: Arc::default(),
            stop: Arc::default(),
            epoch: Instant::now(),
        }
    }

    /// Enables transmit for this session in `mode`; `None` disables it.
    pub fn enable(&mut self, mode: Option<Mode>) {
        self.mode = mode;
    }

    pub fn mode(&self) -> Option<&Mode> {
        self.mode.as_ref()
    }

    /// True while a transmission is on air (readable from another thread).
    pub fn on_air(&self) -> Arc<AtomicBool> {
        self.on_air.clone()
    }

    /// Setting it ends the transmission on air at once (from another thread: the Stop button, Ctrl-C).
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    pub fn log(&self) -> &[TxLog] {
        &self.log
    }

    fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    /// Whether `plan` may go out now, and on what terms; or why not.
    pub fn check(&self, plan: &Plan) -> Result<Verdict, String> {
        self.check_at(plan, self.now())
    }

    fn check_at(&self, plan: &Plan, now: f64) -> Result<Verdict, String> {
        let mode = self.mode.as_ref().ok_or("transmit is not enabled for this session")?;
        match mode {
            Mode::Srd { .. } | Mode::Amateur { .. } if plan.refused == Refused::CONDUCTED_ONLY => {
                return Err(format!("this signal goes only into a cable or dummy load (conducted mode), never over the air ({} mode): broadcast test signals are for your own receivers", mode.name()));
            }
            Mode::Srd { .. } if plan.refused.srd => {
                return Err("this signal is not for licence-free SRD use, which takes test signals, narrow voice (AM, NFM, SSB) and frames for your own devices: send it in amateur or conducted mode".into());
            }
            Mode::Amateur { .. } if plan.refused.amateur => {
                return Err("frames for your own devices are not amateur radio: send them in SRD or conducted mode".into());
            }
            _ => {}
        }
        if !(plan.seconds > 0.0 && plan.seconds.is_finite()) {
            return Err("a transmission needs a length".into());
        }
        if plan.seconds > self.timeout_s {
            return Err(format!("{:.1} s is longer than the {:.0} s timeout", plan.seconds, self.timeout_s));
        }
        if plan.gain_db > GAIN_MAX_DB {
            return Err(format!("the transmit gain is 0–{GAIN_MAX_DB} dB"));
        }
        tx::check_protected(plan.freq_hz, plan.width_hz, &self.protected)?;
        let (lo, hi) = (plan.freq_hz - plan.width_hz / 2.0, plan.freq_hz + plan.width_hz / 2.0);
        let est = est_dbm(lo, hi, plan.gain_db, plan.amp);
        let mut v = Verdict { segment: None, gain_cap_db: GAIN_MAX_DB, est_dbm: est, limit_dbm: None, duty: None };
        match mode {
            Mode::Conducted => {
                if plan.amp {
                    return Err("the amplifier stays off in conducted mode".into());
                }
                v.gain_cap_db = CONDUCTED_GAIN_CAP_DB;
            }
            Mode::Srd { antenna_dbi } => {
                let seg = tx::check(plan.freq_hz, plan.width_hz, &[Licence::None], &self.segments)?;
                let limit = 10.0 * seg.max_mw.unwrap_or(1.0).log10() - antenna_dbi;
                let headroom = limit - est_dbm(lo, hi, GAIN_MAX_DB, plan.amp);
                if headroom < -(GAIN_MAX_DB as f64) {
                    return Err(format!("{} allows {limit:.1} dBm from a {antenna_dbi} dBi antenna, below what the HackRF{} may send at its lowest gain", seg.name, if plan.amp { " with the amplifier" } else { "" }));
                }
                v.gain_cap_db = (GAIN_MAX_DB as f64 + headroom.min(0.0)).floor() as u32;
                v.limit_dbm = Some(limit);
                if let Some(d) = seg.duty {
                    let used = self.used_s(&seg.name, now);
                    let allowed = d * HOUR_S;
                    if used + plan.seconds > allowed {
                        return Err(format!(
                            "{} allows {:.0} s an hour ({} % duty cycle): {used:.1} s used in the last hour, this needs {:.1} s more",
                            seg.name,
                            allowed,
                            d * 100.0,
                            plan.seconds
                        ));
                    }
                    v.duty = Some((used, allowed));
                }
                v.segment = Some(seg.name.clone());
            }
            Mode::Amateur { callsign } => {
                if !callsign_ok(callsign.trim()) {
                    return Err("amateur mode needs your callsign".into());
                }
                v.segment = Some(tx::check(plan.freq_hz, plan.width_hz, &[Licence::Amateur], &self.segments)?.name.clone());
            }
        }
        if plan.gain_db > v.gain_cap_db {
            return Err(format!("gain {} dB is above the {} dB cap here ({} mode)", plan.gain_db, v.gain_cap_db, mode.name()));
        }
        Ok(v)
    }

    /// Seconds on air in `segment` during the hour before `now`.
    fn used_s(&self, segment: &str, now: f64) -> f64 {
        self.on_air_by_segment.iter().filter(|(s, ..)| s == segment).map(|(_, t, len)| (t + len).min(now) - t.max(now - HOUR_S)).filter(|d| *d > 0.0).sum()
    }

    /// Checks `plan`, opens the radio with `open`, sends `seconds` of what `source` gives (it
    /// fills a block and returns how many samples it wrote, 0 when it has no more), and turns the
    /// radio off. Ends early on the stop flag or the timeout. Every transmission is logged.
    /// Blocks until it ends: [`Transmitter::start`] and [`Transmitter::finish`] are the same in
    /// two halves, so [`Sending::run`] can run on another thread.
    pub fn transmit(&mut self, plan: &Plan, open: impl FnOnce() -> sdr_core::Result<Box<dyn TxDevice>>, source: &mut dyn FnMut(&mut [Complex32]) -> usize) -> Result<TxLog, String> {
        let sending = self.start(plan, open)?;
        let sent = sending.run(source);
        self.finish(sent)
    }

    /// Checks `plan` and opens the radio with `open`: ON AIR from here until the [`Sending`]
    /// has run (or is dropped). Hand what it returns to [`Transmitter::finish`].
    pub fn start(&mut self, plan: &Plan, open: impl FnOnce() -> sdr_core::Result<Box<dyn TxDevice>>) -> Result<Sending, String> {
        let v = self.check(plan)?;
        let dev = open().map_err(|e| e.to_string())?;
        self.stop.store(false, Ordering::Relaxed);
        self.on_air.store(true, Ordering::Relaxed);
        let mode = self.mode.as_ref().map_or("", Mode::name);
        Ok(Sending { dev: Some(dev), plan: plan.clone(), segment: v.segment, mode, t0: self.now(), timeout_s: self.timeout_s, stop: self.stop.clone(), on_air: self.on_air.clone() })
    }

    /// Logs a transmission [`Sending::run`] ended and counts it against its segment's duty cycle.
    pub fn finish(&mut self, sent: Sent) -> Result<TxLog, String> {
        let Sent { plan, segment, mode, t0, seconds, end, underflows } = sent;
        if let Some(s) = segment {
            self.on_air_by_segment.retain(|(_, t, len)| t + len > t0 - HOUR_S);
            self.on_air_by_segment.push((s, t0, seconds));
        }
        let unix_s = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0) - seconds;
        let log = TxLog { unix_s, freq_hz: plan.freq_hz, width_hz: plan.width_hz, mode, gain_db: plan.gain_db, amp: plan.amp, seconds, end: end.clone(), underflows };
        self.log.push(log.clone());
        match end {
            End::Done | End::Stopped => Ok(log),
            End::Timeout => Err(format!("stopped by the {:.0} s timeout", self.timeout_s)),
            End::Failed(e) => Err(format!("transmit stopped: {e}")),
        }
    }
}

/// A transmission the gate let through, with its radio open: [`Sending::run`] sends it (on any
/// thread), then [`Transmitter::finish`] logs it. Dropped unrun, the radio turns off.
pub struct Sending {
    dev: Option<Box<dyn TxDevice>>,
    plan: Plan,
    segment: Option<String>,
    mode: &'static str,
    t0: f64,
    timeout_s: f64,
    stop: Arc<AtomicBool>,
    on_air: Arc<AtomicBool>,
}

/// What [`Sending::run`] did, for [`Transmitter::finish`].
pub struct Sent {
    plan: Plan,
    segment: Option<String>,
    mode: &'static str,
    t0: f64,
    seconds: f64,
    end: End,
    underflows: u64,
}

impl Drop for Sending {
    fn drop(&mut self) {
        // A drop turns the radio off whatever state it is in (after Stop, a timeout or an error).
        self.dev.take();
        self.on_air.store(false, Ordering::Relaxed);
    }
}

impl Sending {
    /// Sends what `source` gives until the plan's length, Stop or the timeout, and turns the radio off.
    pub fn run(mut self, source: &mut dyn FnMut(&mut [Complex32]) -> usize) -> Sent {
        let started = Instant::now();
        let (end, underflows) = match self.dev.take() {
            Some(mut dev) => (self.send(&mut *dev, source, started), dev.underflows()),
            None => (End::Failed("no radio".into()), 0),
        };
        self.on_air.store(false, Ordering::Relaxed);
        Sent { plan: self.plan.clone(), segment: self.segment.take(), mode: self.mode, t0: self.t0, seconds: started.elapsed().as_secs_f64(), end, underflows }
    }

    /// Prebuffers the first [`PREBUFFER_S`] before the transmitter turns on, fades in from zero to
    /// the first sample and out from the last one over [`FADE_S`] (added around the signal, which
    /// stays whole), and dithers every sample for the 8-bit DAC. Stop fades out and drains what is
    /// queued (at most the radio's few USB transfers); a timeout or an error turns it off at once.
    fn send(&self, dev: &mut dyn TxDevice, source: &mut dyn FnMut(&mut [Complex32]) -> usize, started: Instant) -> End {
        let plan = &self.plan;
        let total = ((plan.seconds * plan.rate).round() as usize).max(1);
        // 10 ms blocks, so Stop acts within one.
        let block = (plan.rate / 100.0).ceil().max(1.0) as usize;
        let fade_len = (plan.rate * FADE_S).ceil() as usize;
        let mut buf = vec![Complex32::default(); ((plan.rate * PREBUFFER_S).ceil() as usize).clamp(block, total.max(block))];
        let want = buf.len().min(total);
        let mut n = source(&mut buf[..want]).min(want);
        let mut dither = Dither::default();
        if let Err(e) = dev.start(&TxSettings { freq_hz: plan.freq_hz, rate: plan.rate, gain_db: plan.gain_db, amp: plan.amp }) {
            return End::Failed(e.to_string());
        }
        let mut first = fade(buf.first().copied().filter(|_| n > 0).unwrap_or_default(), fade_len, true);
        first.extend_from_slice(&buf[..n]);
        let (mut out, mut sent, mut last) = (first, n, Complex32::default());
        let mut stopped = false;
        while !out.is_empty() {
            last = out.last().copied().unwrap_or_default();
            dither.apply(&mut out);
            if let Err(e) = dev.write(&out) {
                return End::Failed(e.to_string());
            }
            if started.elapsed().as_secs_f64() > self.timeout_s {
                return End::Timeout;
            }
            if self.stop.load(Ordering::Relaxed) {
                stopped = true;
                break;
            }
            if sent >= total || n == 0 {
                break;
            }
            let want = block.min(total - sent);
            n = source(&mut buf[..want]).min(want);
            sent += n;
            out.clear();
            out.extend_from_slice(&buf[..n]);
        }
        let mut tail = fade(last, fade_len, false);
        dither.apply(&mut tail);
        if let Err(e) = dev.write(&tail) {
            return End::Failed(e.to_string());
        }
        match dev.stop() {
            Ok(()) if stopped => End::Stopped,
            Ok(()) => End::Done,
            Err(e) => End::Failed(e.to_string()),
        }
    }
}

/// The fade in at the start and out at the end, s: no click (a splatter of sidebands) when the
/// carrier switches.
pub const FADE_S: f64 = 0.005;
/// Samples made before the transmitter turns on, s, so they flow from its first moment.
pub const PREBUFFER_S: f64 = 0.1;

/// A linear ramp of `n` samples from zero up to `to` (`up`), or from `to` down to zero.
fn fade(to: Complex32, n: usize, up: bool) -> Vec<Complex32> {
    (0..n).map(|i| to * if up { (i + 1) as f32 } else { (n - 1 - i) as f32 } / n as f32).collect()
}

/// TPDF dither for the 8-bit DAC (full scale 127 steps): the sum of two uniform ±½-step noises,
/// so rounding leaves no distortion tied to the signal. Exact zeros stay zero (a keyed gap stays off).
struct Dither(u32);

impl Default for Dither {
    fn default() -> Self {
        Self(0x2545_F491)
    }
}

impl Dither {
    /// Uniform in [0, 1) (xorshift32).
    fn uniform(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }

    /// Triangular in (−1, 1) step of 1/127.
    fn tpdf(&mut self) -> f32 {
        (self.uniform() - self.uniform()) / 127.0
    }

    fn apply(&mut self, iq: &mut [Complex32]) {
        for s in iq.iter_mut().filter(|s| s.re != 0.0 || s.im != 0.0) {
            *s += Complex32::new(self.tpdf(), self.tpdf());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sdr_core::{DeviceInfo, Result};
    use std::sync::Mutex;

    /// What a mock radio was asked to do.
    #[derive(Debug, Default)]
    pub struct Calls {
        pub started: Option<TxSettings>,
        pub samples: usize,
        pub stopped: bool,
        pub dropped: bool,
    }

    pub struct MockTx {
        pub info: DeviceInfo,
        pub calls: Arc<Mutex<Calls>>,
        /// Sleep this long per write (a slow radio).
        pub slow: std::time::Duration,
    }

    impl TxDevice for MockTx {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn start(&mut self, s: &TxSettings) -> Result<()> {
            self.calls.lock().unwrap().started = Some(s.clone());
            Ok(())
        }
        fn write(&mut self, iq: &[Complex32]) -> Result<()> {
            std::thread::sleep(self.slow);
            self.calls.lock().unwrap().samples += iq.len();
            Ok(())
        }
        fn stop(&mut self) -> Result<()> {
            self.calls.lock().unwrap().stopped = true;
            Ok(())
        }
    }

    impl Drop for MockTx {
        fn drop(&mut self) {
            self.calls.lock().unwrap().dropped = true;
        }
    }

    pub fn mock(calls: &Arc<Mutex<Calls>>) -> MockTx {
        MockTx { info: DeviceInfo { driver: "mock".into(), id: String::new(), label: String::new() }, calls: calls.clone(), slow: std::time::Duration::ZERO }
    }

    fn plan(freq_hz: f64, width_hz: f64) -> Plan {
        Plan { freq_hz, rate: 2e6, width_hz, gain_db: 0, amp: false, seconds: 0.05, refused: Refused::default() }
    }

    fn with(mode: Mode) -> Transmitter {
        let mut t = Transmitter::new();
        t.enable(Some(mode));
        t
    }

    fn carrier(b: &mut [Complex32]) -> usize {
        b.fill(Complex32::new(0.5, 0.0));
        b.len()
    }

    #[test]
    fn off_until_enabled() {
        let mut t = Transmitter::new();
        assert!(t.check(&plan(433.92e6, 0.0)).unwrap_err().contains("not enabled"));
        t.enable(Some(Mode::Conducted));
        assert!(t.check(&plan(433.92e6, 0.0)).is_ok());
        t.enable(None);
        assert!(t.check(&plan(433.92e6, 0.0)).is_err());
    }

    #[test]
    fn protected_bands_refused_even_conducted() {
        let t = with(Mode::Conducted);
        for f in [1090e6, 121.5e6, 1575.42e6, 162.0e6, 406.05e6, 947e6, 3500e6] {
            assert!(t.check(&plan(f, 10e3)).unwrap_err().contains("never transmitted"), "{f}");
        }
        // A wide signal centred outside but reaching into the air band.
        assert!(t.check(&plan(107e6, 2.5e6)).is_err());
        // Conducted lifts the band plan elsewhere, with the amplifier off and the gain capped.
        let ok = t.check(&plan(100e6, 1e6)).unwrap();
        assert_eq!((ok.segment, ok.gain_cap_db), (None, CONDUCTED_GAIN_CAP_DB));
        assert!(ok.est_dbm <= -40.0, "{}", ok.est_dbm);
        assert!(t.check(&Plan { amp: true, ..plan(100e6, 0.0) }).unwrap_err().contains("amplifier"));
        assert!(t.check(&Plan { gain_db: 21, ..plan(100e6, 0.0) }).unwrap_err().contains("cap"));
        // At the cap, the estimate stays well under 0 dBm at any frequency.
        for f in [1e6, 433e6, 2.4e9, 3e9, 5.8e9] {
            assert!(est_dbm(f, f, CONDUCTED_GAIN_CAP_DB, false) <= -23.0, "{f}");
        }
    }

    #[test]
    fn srd_segment_edges_and_power_cap() {
        let t = with(Mode::Srd { antenna_dbi: 0.0 });
        let v = t.check(&plan(433.92e6, 50e3)).unwrap();
        assert_eq!(v.segment.as_deref(), Some("433 MHz SRD"));
        // 10 mW = 10 dBm; amplifier off, the HackRF is assumed to reach 4 dBm: no cap below 47.
        assert_eq!((v.gain_cap_db, v.limit_dbm), (47, Some(10.0)));
        // A signal whose edge runs out of the segment.
        assert!(t.check(&plan(868.59e6, 50e3)).unwrap_err().contains("edge"));
        assert!(t.check(&plan(434.78e6, 50e3)).is_err(), "past 434.79 MHz");
        assert!(t.check(&plan(446e6, 10e3)).is_err(), "PMR446 is not SRD here");
        assert!(t.check(&plan(7.074e6, 3e3)).unwrap_err().contains("licence"), "amateur bands need amateur mode");
        // A 12 dBi antenna: limit -2 dBm; amplifier off the HackRF may reach 4 dBm, so 6 dB off the top.
        let t = with(Mode::Srd { antenna_dbi: 12.0 });
        let v = t.check(&plan(433.92e6, 0.0)).unwrap();
        assert_eq!(v.gain_cap_db, 41);
        assert!(t.check(&Plan { gain_db: 42, ..plan(433.92e6, 0.0) }).unwrap_err().contains("41 dB cap"));
        // The amplifier with that antenna: 15 dBm against -2 dBm, 17 dB off.
        assert_eq!(t.check(&Plan { amp: true, ..plan(433.92e6, 0.0) }).unwrap().gain_cap_db, 30);
    }

    #[test]
    fn duty_cycle_counted_per_segment() {
        let mut t = with(Mode::Srd { antenna_dbi: 0.0 });
        let p = Plan { seconds: 10.0, ..plan(868.3e6, 100e3) };
        // 1 % of an hour is 36 s: 30 s were sent a minute ago.
        t.on_air_by_segment.push(("868 MHz SRD (1 % duty cycle)".into(), 1000.0, 30.0));
        let e = t.check_at(&p, 1090.0).unwrap_err();
        assert!(e.contains("duty cycle") && e.contains("30.0 s used"), "{e}");
        assert!(t.check_at(&Plan { seconds: 6.0, ..p.clone() }, 1090.0).is_ok());
        // An hour later it is free again; the 433 MHz segment has its own 10 %.
        assert_eq!(t.check_at(&p, 1000.0 + 30.0 + HOUR_S).unwrap().duty, Some((0.0, 36.0)));
        assert_eq!(t.check_at(&plan(433.92e6, 0.0), 1090.0).unwrap().duty, Some((0.0, 360.0)));
        // A real transmission counts.
        let calls = Arc::default();
        t.transmit(&Plan { seconds: 0.02, ..p.clone() }, || Ok(Box::new(mock(&calls))), &mut carrier).unwrap();
        let now = t.now();
        assert!(t.used_s("868 MHz SRD (1 % duty cycle)", now) > 0.0);
    }

    #[test]
    fn broadcast_test_signals_go_only_into_a_cable() {
        let dab = Plan { refused: Refused::CONDUCTED_ONLY, ..plan(433.92e6, 1.6e6) };
        assert!(with(Mode::Conducted).check(&dab).is_ok());
        for mode in [Mode::Srd { antenna_dbi: 0.0 }, Mode::Amateur { callsign: "OZ1ABC".into() }] {
            assert!(with(mode.clone()).check(&dab).unwrap_err().contains("conducted"), "{mode:?}");
            assert!(with(mode).check(&Plan { refused: Refused::default(), ..dab.clone() }).is_ok(), "the same plan without the flag");
        }
    }

    #[test]
    fn amateur_needs_a_callsign_and_a_band() {
        assert!(with(Mode::Amateur { callsign: String::new() }).check(&plan(144.3e6, 3e3)).unwrap_err().contains("callsign"));
        assert!(with(Mode::Amateur { callsign: "hello".into() }).check(&plan(144.3e6, 3e3)).is_err());
        let t = with(Mode::Amateur { callsign: "OZ1ABC".into() });
        assert_eq!(t.check(&plan(144.3e6, 3e3)).unwrap().segment.as_deref(), Some("2 m"));
        assert!(t.check(&plan(433.92e6, 3e3)).is_ok(), "70 cm");
        assert!(t.check(&plan(150e6, 3e3)).is_err());
        assert!(t.check(&plan(1296e6, 3e3)).unwrap_err().contains("GNSS"), "23 cm lies in a protected band");
    }

    #[test]
    fn sends_then_turns_off_and_logs() {
        let calls = Arc::default();
        let mut t = with(Mode::Conducted);
        let p = Plan { gain_db: 10, ..plan(100e6, 0.0) };
        let log = t.transmit(&p, || Ok(Box::new(mock(&calls))), &mut carrier).unwrap();
        let c = calls.lock().unwrap();
        assert_eq!(c.started, Some(TxSettings { freq_hz: 100e6, rate: 2e6, gain_db: 10, amp: false }));
        // 50 ms at 2 MS/s, with a 5 ms fade on each side.
        assert_eq!(c.samples, 120_000);
        assert!(c.stopped && c.dropped);
        assert_eq!((log.end, log.mode, log.gain_db), (End::Done, "conducted", 10));
        assert_eq!(t.log().len(), 1);
        assert!(!t.on_air().load(Ordering::Relaxed));
        // A refused plan never opens the radio.
        let opened = std::cell::Cell::new(false);
        assert!(t.transmit(&plan(1090e6, 0.0), || { opened.set(true); Ok(Box::new(mock(&calls))) }, &mut carrier).is_err());
        assert!(!opened.get() && t.log().len() == 1);
    }

    #[test]
    fn stop_fades_out_and_drains() {
        let calls = Arc::default();
        let mut t = with(Mode::Conducted);
        let stop = t.stop_flag();
        let on_air = t.on_air();
        let mut blocks = 0;
        let mut src = |b: &mut [Complex32]| {
            assert!(on_air.load(Ordering::Relaxed), "ON AIR while sending");
            blocks += 1;
            if blocks == 3 {
                stop.store(true, Ordering::Relaxed);
            }
            carrier(b)
        };
        let log = t.transmit(&Plan { seconds: 1.0, ..plan(100e6, 0.0) }, || Ok(Box::new(mock(&calls))), &mut src).unwrap();
        let c = calls.lock().unwrap();
        assert_eq!(log.end, End::Stopped);
        // The fade in, the 100 ms prebuffer, two 10 ms blocks, the fade out, then the queue drained.
        assert_eq!((c.samples, c.stopped, c.dropped), (260_000, true, true));
        assert!(!t.on_air().load(Ordering::Relaxed));
    }

    #[test]
    fn timeout_refuses_and_stops() {
        let mut t = with(Mode::Conducted);
        assert!(t.check(&Plan { seconds: 61.0, ..plan(100e6, 0.0) }).unwrap_err().contains("timeout"));
        // A radio that takes 60 ms per write runs past a 50 ms timeout.
        t.timeout_s = 0.05;
        let calls = Arc::default();
        let slow = || {
            let mut m = mock(&calls);
            m.slow = std::time::Duration::from_millis(60);
            Ok(Box::new(m) as Box<dyn TxDevice>)
        };
        let e = t.transmit(&Plan { seconds: 0.05, ..plan(100e6, 0.0) }, slow, &mut carrier).unwrap_err();
        assert!(e.contains("timeout"), "{e}");
        let c = calls.lock().unwrap();
        // The fade in and the prebuffer went out; no fade out, no drain: the drop turned it off.
        assert!(c.dropped && !c.stopped && c.samples == 110_000);
        assert_eq!(t.log()[0].end, End::Timeout);
    }

    #[test]
    fn fades_are_linear_and_meet_the_signal() {
        let to = Complex32::new(0.5, -0.25);
        let up = fade(to, 4, true);
        assert_eq!(up, [to * 0.25, to * 0.5, to * 0.75, to]);
        let down = fade(to, 4, false);
        assert_eq!(down, [to * 0.75, to * 0.5, to * 0.25, Complex32::default()]);
    }

    #[test]
    fn dither_is_triangular_within_one_step_and_zero_mean() {
        let mut d = Dither::default();
        let lsb = 1.0 / 127.0;
        let n = 200_000;
        let xs: Vec<f32> = (0..n).map(|_| d.tpdf()).collect();
        assert!(xs.iter().all(|x| x.abs() < lsb), "within ±1 LSB");
        let mean = xs.iter().sum::<f32>() / n as f32;
        assert!(mean.abs() < 0.01 * lsb, "mean {}", mean / lsb);
        // Triangular: variance (1/6) LSB², and most values near zero.
        let var = xs.iter().map(|x| x * x).sum::<f32>() / n as f32 / (lsb * lsb);
        assert!((var - 1.0 / 6.0).abs() < 0.01, "variance {var}");
        // A level between two steps comes out as the right mix of both: 0.3 LSB on average.
        let mut iq = vec![Complex32::new(0.3 * lsb, 0.0); n];
        d.apply(&mut iq);
        let q: f32 = iq.iter().map(|s| (s.re * 127.0).round()).sum::<f32>() / n as f32;
        assert!((q - 0.3).abs() < 0.01, "{q}");
        // Silence stays silent.
        let mut zero = [Complex32::default(); 8];
        d.apply(&mut zero);
        assert!(zero.iter().all(|s| *s == Complex32::default()));
    }

    /// A half-duplex radio: it refuses to transmit while it is open for receiving.
    #[derive(Clone, Default)]
    struct Radio {
        rx_open: Arc<std::sync::atomic::AtomicUsize>,
        calls: Arc<Mutex<Calls>>,
    }

    struct Rx(Radio, DeviceInfo, f64);

    impl sdr_core::Device for Rx {
        fn info(&self) -> &DeviceInfo {
            &self.1
        }
        fn sample_rate(&self) -> f64 {
            2e6
        }
        fn set_sample_rate(&mut self, _: f64) -> Result<()> {
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.2
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            self.2 = hz;
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            buf.fill(Complex32::default());
            Ok(buf.len())
        }
    }

    impl Drop for Rx {
        fn drop(&mut self) {
            self.0.rx_open.fetch_sub(1, Ordering::Relaxed);
        }
    }

    impl sdr_plugin_api::DevicePlugin for Radio {
        fn id(&self) -> &'static str {
            "mock"
        }
        fn enumerate(&self) -> Vec<DeviceInfo> {
            Vec::new()
        }
        fn open(&self, info: &DeviceInfo) -> Result<Box<dyn sdr_core::Device>> {
            self.rx_open.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(Rx(self.clone(), info.clone(), 100e6)))
        }
        fn open_tx(&self, _: &DeviceInfo) -> Result<Box<dyn TxDevice>> {
            if self.rx_open.load(Ordering::Relaxed) > 0 {
                return Err(sdr_core::Error::Device("busy receiving".into()));
            }
            Ok(Box::new(mock(&self.calls)))
        }
    }

    #[test]
    fn engine_hands_the_radio_over_and_back() {
        let radio = Radio::default();
        let mut reg = sdr_plugin_api::Registry::default();
        reg.add_device(radio.clone());
        let mut e = crate::Engine::new(reg);
        e.handle(sdr_core::Command::OpenDevice { driver: "mock".into(), id: "1".into() });
        e.handle(sdr_core::Command::SetFrequency { hz: 145e6 });
        e.handle(sdr_core::Command::SetRunning(true));
        let info = DeviceInfo { driver: "mock".into(), id: "1".into(), label: String::new() };
        // Not enabled: refused, and the receiver keeps the radio.
        assert!(e.transmit(&info, &plan(100e6, 0.0), &mut carrier).is_err());
        assert!(e.session().is_running());
        e.transmitter().enable(Some(Mode::Conducted));
        e.transmit(&info, &plan(100e6, 0.0), &mut carrier).unwrap();
        assert_eq!(radio.calls.lock().unwrap().samples, 120_000, "sent (with its fades) while the receiver was closed");
        assert_eq!(radio.rx_open.load(Ordering::Relaxed), 1, "reopened");
        assert!(e.session().is_running());
        assert_eq!(e.session_mut().take_device().unwrap().frequency(), 145e6, "at the frequency it had");
    }

    #[test]
    fn engine_sends_on_another_thread() {
        let radio = Radio::default();
        let mut reg = sdr_plugin_api::Registry::default();
        reg.add_device(radio.clone());
        let mut e = crate::Engine::new(reg);
        e.handle(sdr_core::Command::OpenDevice { driver: "mock".into(), id: "1".into() });
        e.handle(sdr_core::Command::SetFrequency { hz: 145e6 });
        e.handle(sdr_core::Command::SetRunning(true));
        let info = DeviceInfo { driver: "mock".into(), id: "1".into(), label: String::new() };
        e.transmitter().enable(Some(Mode::Conducted));
        let sending = e.start_transmit(&info, &Plan { seconds: 50.0, ..plan(100e6, 0.0) }).unwrap();
        assert_eq!(radio.rx_open.load(Ordering::Relaxed), 0, "the receiver let go");
        let stop = e.transmitter().stop_flag();
        let on_air = e.transmitter().on_air();
        let th = std::thread::spawn(move || {
            sending.run(&mut |b: &mut [Complex32]| {
                std::thread::sleep(std::time::Duration::from_millis(1));
                carrier(b)
            })
        });
        // The engine and the gate go on while it sends.
        e.step(0.01);
        assert!(on_air.load(Ordering::Relaxed));
        assert!(e.transmitter().check(&plan(100e6, 0.0)).is_ok());
        stop.store(true, Ordering::Relaxed);
        let log = e.finish_transmit(th.join().unwrap()).unwrap();
        assert_eq!((log.end, log.mode), (End::Stopped, "conducted"));
        assert!(!on_air.load(Ordering::Relaxed) && radio.calls.lock().unwrap().dropped);
        assert_eq!(radio.rx_open.load(Ordering::Relaxed), 1, "reopened");
        assert!(e.session().is_running());
        // A refused plan keeps the receiver.
        assert!(e.start_transmit(&info, &plan(1090e6, 0.0)).is_err());
        assert_eq!(radio.rx_open.load(Ordering::Relaxed), 1);
    }
}
