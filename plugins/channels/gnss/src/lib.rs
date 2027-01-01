//! GNSS (satellite navigation) receiver: GPS L1 C/A and Galileo E1-B/C on 1575.42 MHz, GLONASS
//! L1OF on 1602 MHz (the `glonass` preset) or BeiDou B1I on 1561.098 MHz (the `beidou` preset; MEO
//! and IGSO satellites, D1 message). The centres are too far apart for one capture, so the systems
//! of different bands never mix in one fix. Acquisition (parallel
//! code-phase FFT + Doppler search), tracking (DLL + FLL-assisted Costas PLL), LNAV decode,
//! satellite position from ephemeris (Keplerian, or PZ-90 Runge-Kutta for GLONASS), pseudorange
//! and a least-squares position/time fix.
//!
//! Built clean-room from `docs/specs/gnss.md` and public standards/textbook material; no GPL
//! receiver source was read (see `KNOWLEDGE.md` § Provenance). Several LNAV constants (parity masks,
//! ephemeris scale factors, subframe field layout) are flagged `shortcut:` and must be reconciled
//! with IS-GPS-200 and a live capture before a real fix is trusted (spec open question 4).
//!
//! Receive-only: it computes the user's OWN position. The live UI shows it in full; MCP/CLI output
//! is coarsened to ~1 km (like operator positions) outside this crate.
//!
//! L-band needs an active antenna: turn the device `bias_tee` setting on, or the C/N0 is too low to
//! acquire.
//!
//! On L1 it also listens for SBAS satellites (PRN 120–158, a few after each pass over the others)
//! and applies their corrections to the fix; every fix gets the MOPS troposphere model.
//!
//! Emits one `gnss` snapshot event about once a second: the tracked satellites with their C/N0, and
//! the fix and clock when enough has been decoded.

pub mod acquire;
pub mod beidou;
pub mod code;
pub mod glonass;
pub mod inav;
pub mod nav;
pub mod pvt;
pub mod sbas;
pub mod synth;
pub mod track;

use code::{Code, Sys};
use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(GnssPlugin);
}

/// Detection threshold on the acquisition peak/second-peak ratio (spec §3).
const GAMMA_TH: f32 = 2.5;
/// Minimum C/N0 (dB-Hz) to promote an acquisition to tracking (spec §11).
const CN0_ACQ: f32 = 35.0;
const MAX_TRACKED: usize = 14;
/// Satellites enough for a fix; with these tracked, acquisition searches one window in `ACQ_SLOW`.
const FIX_SATS: usize = 4;
const ACQ_SLOW: u64 = 10;
/// SBAS PRNs searched after each pass over the navigation satellites, and the most tracked.
const SBAS_PER_PASS: usize = 3;
const MAX_SBAS: usize = 2;

/// `id` is the PRN, the FDMA channel k for GLONASS (all its satellites share one code), or PRN − 100
/// for SBAS (its RINEX number, as PRN 120–158 do not fit an `i8`). `e1` is
/// the downloaded Galileo E1-B table (PRN 1 first); without it Galileo gets the stand-in codes.
fn make_code(sys: Sys, id: i8, e1: &[Vec<f32>]) -> Code {
    match sys {
        Sys::Gps => code::ca_code(id as u8),
        Sys::Galileo => match e1.get(id as usize - 1) {
            Some(c) => code::e1_code_from(id as u8, c.clone()),
            None => code::e1_code(id as u8),
        },
        Sys::Glonass => code::glo_code(),
        Sys::Beidou => code::b1i_code(id as u8),
        Sys::Sbas => code::sbas_code(id as u8 + 100),
    }
}

/// Per-satellite tracking state plus its navigation-message collector.
struct Sat {
    ch: track::Channel,
    /// PRN, or the FDMA channel k for GLONASS.
    id: i8,
    lnav: nav::Lnav,
    inav: inav::Inav,
    d1: beidou::D1,
    eph: Option<nav::Ephemeris>,
    glo_nav: glonass::Nav,
    glo_eph: Option<glonass::Ephemeris>,
    sbas: sbas::Sbas,
    /// Satellite time at the last decoded boundary: GPS/Galileo seconds of week, BeiDou BDT seconds
    /// of week, GLONASS seconds of the Moscow day.
    tow: Option<f64>,
    week: u32,
    /// Code periods elapsed since `tow` was set (for the transmit time).
    periods_since_tow: u64,
    // Bit integration (once bit-synced): running sum of prompt I over the 20 ms bit.
    bit_sum: f64,
    epoch_ix: u64,
    /// Smoothed carrier-lock indicator (I²−Q²)/(I²+Q²): near 1 locked, near 0 on noise.
    lock: f32,
}

impl Sat {
    fn new(code: Code, id: i8, fs: f64, code_phase: f64, doppler: f64, centre: i8) -> Self {
        let sys = code.sys;
        let ch = track::Channel::new(code, fs, code_phase, doppler);
        Self {
            ch: if sys == Sys::Glonass { ch.fdma(id, centre) } else { ch },
            id,
            lnav: nav::Lnav::default(),
            inav: inav::Inav::default(),
            d1: beidou::D1::default(),
            eph: None,
            glo_nav: glonass::Nav::default(),
            glo_eph: None,
            sbas: sbas::Sbas::default(),
            tow: None,
            week: 0,
            periods_since_tow: 0,
            bit_sum: 0.0,
            epoch_ix: 0,
            lock: 1.0,
        }
    }
}

pub struct Gnss {
    fs: f64,
    /// GLONASS, with the FDMA channel the capture is centred on; None is L1 (GPS + Galileo) or B1I.
    glonass: Option<i8>,
    /// BeiDou B1I instead of L1.
    beidou: bool,
    /// The downloaded Galileo E1-B codes as `±1` chips, PRN 1 first; empty without them.
    e1: Vec<Vec<f32>>,
    scan: Vec<(Sys, i8)>,
    scan_ix: usize,
    /// SBAS ids (PRN − 100) on L1, searched `SBAS_PER_PASS` at a time after each pass of `scan`.
    sbas_scan: Vec<i8>,
    sbas_ix: usize,
    sbas_due: usize,
    /// Seconds of signal processed, the clock SBAS corrections age by.
    now: f64,
    acq_buf: Vec<Complex32>,
    acq_n: usize,
    /// Acquisition windows filled so far.
    windows: u64,
    sats: Vec<Sat>,
    samples: u64,
    emit_every: u64,
    reported: bool,
}

impl Gnss {
    /// A receiver on L1 (GPS + Galileo), with `glonass` on the GLONASS L1OF band, the capture
    /// centred on that FDMA channel, or with `beidou` on B1I.
    pub fn new(fs: f64, glonass: Option<i8>, beidou: bool, e1: Vec<Vec<f32>>) -> Self {
        // Every Galileo PRN with the real codes; the stand-in codes only exist in the demo.
        let gal = if e1.is_empty() { 10 } else { e1.len() as i8 };
        let scan: Vec<(Sys, i8)> = if let Some(c) = glonass {
            glonass::channels_in(fs, c).into_iter().map(|k| (Sys::Glonass, k)).collect()
        } else if beidou {
            // The D1 (MEO/IGSO) PRNs; the GEO ones send D2, which is not decoded.
            (6..=58).map(|p| (Sys::Beidou, p)).collect()
        } else {
            (1..=32).map(|p| (Sys::Gps, p)).chain((1..=gal).map(|p| (Sys::Galileo, p))).collect()
        };
        Self {
            fs,
            glonass,
            beidou,
            e1,
            scan,
            scan_ix: 0,
            sbas_scan: if glonass.is_none() && !beidou { (20..=58).collect() } else { Vec::new() },
            sbas_ix: 0,
            sbas_due: 0,
            now: 0.0,
            acq_buf: Vec::new(),
            acq_n: (fs * 0.010).round() as usize, // ten GPS code periods, two Galileo ones
            windows: 0,
            sats: Vec::new(),
            samples: 0,
            emit_every: fs as u64, // ~1 s
            reported: false,
        }
    }

    /// Runs acquisition on the buffered window for the current scan target, then advances.
    fn try_acquire(&mut self) {
        let (sys, id) = if self.sbas_due > 0 {
            self.sbas_due -= 1;
            let id = self.sbas_scan[self.sbas_ix];
            self.sbas_ix = (self.sbas_ix + 1) % self.sbas_scan.len();
            (Sys::Sbas, id)
        } else {
            let next = self.scan[self.scan_ix];
            self.scan_ix = (self.scan_ix + 1) % self.scan.len();
            // SBAS satellites do not range here, so they wait until the others have had a turn.
            let sbas = self.sats.iter().filter(|s| s.ch.sys() == Sys::Sbas).count();
            if self.scan_ix == 0 && !self.sbas_scan.is_empty() && sbas < MAX_SBAS {
                self.sbas_due = SBAS_PER_PASS;
            }
            next
        };
        let already = self.sats.iter().any(|s| s.ch.sys() == sys && s.id == id);
        if already || self.sats.len() >= MAX_TRACKED {
            return;
        }
        let code = make_code(sys, id, &self.e1);
        // Every whole code period of the 10 ms window, powers added (ten GPS/GLONASS periods, two
        // Galileo ones). One period alone puts noise's strongest cell ~8x over the mean, which
        // reads as ~39 dB-Hz and passes CN0_ACQ; ten bring noise down to ~31 dB-Hz. GLONASS: its
        // FDMA channel mixed to baseband first.
        let one = (self.fs * code.period_s()).round() as usize;
        let periods = (self.acq_buf.len() / one).max(1);
        let win = &self.acq_buf[..(periods * one).min(self.acq_buf.len())];
        let mixed: Vec<Complex32>;
        let win = if sys == Sys::Glonass {
            mixed = acquire::mix(win, glonass::if_hz(id, self.glonass.unwrap_or(0)), self.fs).collect();
            &mixed
        } else {
            win
        };
        if let Some(a) = acquire::acquire(win, self.fs, &code, 5000.0, 500.0)
            && a.metric >= GAMMA_TH
            && a.cn0 >= CN0_ACQ
        {
            // The peak is the code delay at the window start; tracking starts at the window end.
            let phase = self.acq_buf.len() as f64 - a.code_phase;
            self.sats.push(Sat::new(code, id, self.fs, phase, a.doppler, self.glonass.unwrap_or(0)));
        }
    }

    /// Feeds tracked channels, collecting nav bits and ephemerides.
    fn track(&mut self, iq: &[Complex32]) {
        let now = self.now;
        for sat in &mut self.sats {
            for ep in sat.ch.process(iq) {
                sat.epoch_ix += 1;
                sat.lock += 0.01 * (ep.lock as f32 - sat.lock);
                sat.periods_since_tow += 1;
                // Once bit-synced, integrate prompt I over each symbol (20 ms bit, or 10 ms GLONASS
                // meander half) and feed the collector.
                if let Some(bp) = sat.ch.bit_phase {
                    sat.bit_sum += ep.i_p * ep.sec;
                    if sat.epoch_ix % sat.ch.sym_ms() as u64 == bp as u64 {
                        let sym = std::mem::take(&mut sat.bit_sum);
                        if sat.ch.sys() == Sys::Sbas {
                            sat.sbas.push(sym, now);
                        } else if sat.ch.sys() == Sys::Glonass {
                            if let Some(m) = sat.glo_nav.push(sym)
                                && let Some(tk) = sat.glo_nav.tk
                            {
                                // The time mark just ended string m: satellite time tk + 2·m s.
                                sat.tow = Some((tk + 2.0 * m as f64) % 86_400.0);
                                sat.periods_since_tow = 0;
                                sat.glo_eph = sat.glo_nav.ephemeris().or(sat.glo_eph.take());
                            }
                        } else if sat.ch.sys() == Sys::Beidou {
                            if let Some((week, tow, eph)) = sat.d1.push(sym) {
                                sat.week = week;
                                sat.tow = Some(tow);
                                sat.periods_since_tow = 0;
                                sat.eph = eph.or(sat.eph.take());
                            }
                        } else if sat.ch.sys() == Sys::Galileo {
                            if let Some((week, tow, eph)) = sat.inav.push(sym) {
                                sat.week = week;
                                sat.tow = Some(tow);
                                sat.periods_since_tow = 0;
                                sat.eph = eph.or(sat.eph.take());
                            }
                        } else if let Some((week, tow, mut eph)) = sat.lnav.push((sym >= 0.0) as u8) {
                            eph.prn = sat.ch.prn();
                            sat.week = week;
                            sat.tow = Some(nav::tow_at_frame_end(tow));
                            sat.periods_since_tow = 0;
                            sat.eph = Some(eph);
                        }
                    }
                }
            }
        }
        // A channel that never held the carrier (a false acquisition) or lost it: free the slot so
        // the scan can find it, or another satellite, again. Pull-in gets 1000 code periods.
        self.sats.retain(|s| s.epoch_ix < 1000 || s.lock > 0.2);
    }

    /// The SBAS satellite whose corrections cover the most: satellites first, then grid points.
    fn sbas_source(&self) -> Option<&Sat> {
        self.sats
            .iter()
            .filter(|s| s.ch.sys() == Sys::Sbas)
            .map(|s| (s.sbas.corr.counts(self.now), s))
            .filter(|(c, _)| *c != (0, 0))
            .max_by_key(|(c, _)| *c)
            .map(|(_, s)| s)
    }

    /// Best-effort fix from satellites that have an ephemeris and a transmit time (spec §8–§9),
    /// with SBAS corrections where current and the troposphere model; also how many satellites
    /// got SBAS corrections. `None` unless ≥ 4 satellites solve with a small post-fit residual,
    /// so a demo without real timing never emits a bogus position.
    fn fix(&self) -> Option<(pvt::Fix, usize)> {
        // Common receiver time: the latest transmit time plus a nominal ~70 ms transit (spec §8).
        let states: Vec<(&Sat, f64, pvt::SvState)> = self.sats.iter().filter_map(|s| s.state().map(|(t, st)| (s, t, st))).collect();
        if states.len() < 4 {
            return None;
        }
        let t_rx = states.iter().map(|(_, t, _)| *t).fold(f64::MIN, f64::max) + 0.07;
        let meas: Vec<pvt::Meas> = states
            .iter()
            .map(|(s, t, st)| pvt::Meas {
                gps: (s.ch.sys() == Sys::Gps).then(|| s.eph.as_ref().map(|e| (s.ch.prn(), e.iode))).flatten(),
                t: *t,
                sv: *st,
                pr: pvt::C * (t_rx - t),
            })
            .collect();
        // The season for the troposphere; GLONASS keeps no date here, which costs centimetres.
        let week = self.sats.iter().map(|s| s.week).max().unwrap_or(0);
        let (week, sow) = if self.beidou { bdt_to_gps(week, t_rx) } else { (week, t_rx) };
        let corr = self.sbas_source().map(|s| (&s.sbas.corr, self.now));
        let (fix, n, rms) = pvt::solve_corrected(&meas, corr, sbas::day_of_year(week, sow))?;
        // Residual gate: reject anything that did not converge to a tight solution.
        (rms < 100.0 && fix.pdop < 6.0).then_some((fix, n))
    }

    fn snapshot(&self) -> Value {
        let solved = self.fix();
        let fix = solved.as_ref().map(|f| &f.0);
        let fix_pos = fix.map(|f| f.pos);
        let week = self.sats.iter().map(|s| s.week).max().unwrap_or(0);
        let tow = self.sats.iter().filter_map(|s| s.tow).fold(0.0f64, f64::max);
        // BeiDou keeps BDT; the clock panel shows GPS time.
        let (week, tow) = if self.beidou && tow > 0.0 { bdt_to_gps(week, tow) } else { (week, tow) };
        let svs: Vec<Value> = self
            .sats
            .iter()
            .filter(|s| s.ch.sys() != Sys::Sbas)
            .map(|s| {
                let (az, el) = match (fix_pos, s.state()) {
                    (Some(rx), Some((_, st))) => {
                        let (a, e) = pvt::az_el(&rx, &st.pos);
                        (json!(a), json!(e))
                    }
                    _ => (Value::Null, Value::Null),
                };
                let mut sv = json!({
                    "sys": s.ch.sys().as_str(),
                    "prn": s.ch.prn(),
                    "cn0": (s.ch.cn0 * 10.0).round() / 10.0,
                    "doppler": s.ch.doppler_hz().round(),
                    "state": if s.state().is_some() { "used" } else { "track" },
                    "az": az,
                    "el": el,
                });
                if s.ch.sys() == Sys::Glonass {
                    // The slot number once string 4 says it, else the FDMA channel k.
                    let slot = s.glo_eph.as_ref().map_or(0, |e| e.slot);
                    sv["prn"] = if slot > 0 { json!(slot) } else { json!(s.id) };
                    sv["k"] = json!(s.id);
                }
                sv
            })
            .collect();
        let used = self.sats.iter().filter(|s| s.state().is_some()).count();
        let svs_len = svs.len();
        // With a fix, every satellite's Doppler is known: what is left over is the radio's own
        // frequency error, the same for all of them (calibration).
        let mut each: Vec<f64> = fix_pos.map_or(Vec::new(), |rx| self.sats.iter().filter_map(|s| s.doppler_error_ppm(&rx)).collect());
        let n_freq = each.len();
        let freq_ppm = freq_error_ppm(&mut each);
        let source = self.sbas_source();
        let fix_json = match &solved {
            Some((f, n)) => {
                let (lat, lon, alt) = pvt::ecef_to_geodetic(f.pos[0], f.pos[1], f.pos[2]);
                let sbas = *n > 0;
                json!({
                    "lat": lat, "lon": lon, "alt_m": alt, "mode": "3D",
                    "corrections": if sbas { "SBAS" } else { "autonomous" },
                    "sbas_prn": if sbas { source.map(|s| s.ch.prn()) } else { None },
                    "n_corrected": n,
                })
            }
            None => Value::Null,
        };
        let sbas_sats: Vec<Value> = self
            .sats
            .iter()
            .filter(|s| s.ch.sys() == Sys::Sbas)
            .map(|s| {
                let (sats, igps) = s.sbas.corr.counts(self.now);
                json!({
                    "prn": s.ch.prn(),
                    "provider": sbas::provider(s.ch.prn()),
                    "cn0": (s.ch.cn0 * 10.0).round() / 10.0,
                    "messages": s.sbas.counts.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>(),
                    "sats_corrected": sats,
                    "grid_points": igps,
                })
            })
            .collect();
        json!({
            "svs": svs,
            "fix": fix_json,
            "sbas": { "sats": sbas_sats, "source": source.map(|s| s.ch.prn()) },
            "clock": {
                "gps_week": (week > 0).then_some(week),
                "tow_s": (self.glonass.is_none() && tow > 0.0).then_some(tow),
                // GLONASS time: seconds of the Moscow day (UTC(SU) + 3 h).
                "glo_tod_s": (self.glonass.is_some() && tow > 0.0).then_some(tow),
                "n_tracked": svs_len,
                "n_used": used,
                "pdop": fix.map(|f| (f.pdop * 10.0).round() / 10.0),
                "hdop": fix.map(|f| (f.hdop * 10.0).round() / 10.0),
                "vdop": fix.map(|f| (f.vdop * 10.0).round() / 10.0),
                "clock_bias_m": fix.map(|f| f.clock_bias.round()),
                "freq_error_ppm": freq_ppm.map(|p| (p * 1000.0).round() / 1000.0),
                "freq_error_n": freq_ppm.map(|_| n_freq),
            }
        })
    }
}

/// GPS week and seconds of week from a BDT week (0: not known yet) and seconds of week.
fn bdt_to_gps(week: u32, sow: f64) -> (u32, f64) {
    let t = sow + beidou::GPS_SECONDS_AHEAD;
    let (dw, t) = if t >= 604_800.0 { (1, t - 604_800.0) } else { (0, t) };
    (if week > 0 { week + beidou::GPS_WEEK_OFFSET + dw } else { 0 }, t)
}

/// The Doppler (Hz) a receiver at rest at `rx` should see from a satellite that moves from
/// `a` to `b` over one second (ECEF, so the receiver's own turn with the Earth is in it), on a
/// carrier of `f` Hz: the range rate, plus the satellite clock's own rate.
fn predicted_doppler(rx: &[f64; 3], a: &pvt::SvState, b: &pvt::SvState, f: f64) -> f64 {
    let mid = [(a.pos[0] + b.pos[0]) / 2.0, (a.pos[1] + b.pos[1]) / 2.0, (a.pos[2] + b.pos[2]) / 2.0];
    let los = [mid[0] - rx[0], mid[1] - rx[1], mid[2] - rx[2]];
    let r = (los[0] * los[0] + los[1] * los[1] + los[2] * los[2]).sqrt();
    let rate: f64 = (0..3).map(|i| (b.pos[i] - a.pos[i]) * los[i] / r).sum();
    -rate * f / pvt::C + (b.clock - a.clock) * f
}

/// The median of each satellite's (measured − predicted) Doppler as ppm of its carrier: how far
/// high the radio sees every signal. At least 4 satellites.
fn freq_error_ppm(each: &mut [f64]) -> Option<f64> {
    each.sort_by(f64::total_cmp);
    (each.len() >= 4).then(|| each[each.len() / 2])
}

impl Sat {
    fn sv_at(&self, t: f64) -> Option<pvt::SvState> {
        Some(match self.ch.sys() {
            Sys::Glonass => glonass::sv_state(self.glo_eph.as_ref()?, t),
            _ => pvt::sv_state(self.eph.as_ref()?, t),
        })
    }

    fn carrier_hz(&self) -> f64 {
        match self.ch.sys() {
            Sys::Glonass => glonass::BASE_HZ + glonass::offset_hz(self.id),
            Sys::Beidou => beidou::B1I_HZ,
            _ => 1_575_420_000.0,
        }
    }

    /// This satellite's (measured − predicted) Doppler in ppm of its carrier, with a fix at `rx`.
    fn doppler_error_ppm(&self, rx: &[f64; 3]) -> Option<f64> {
        let (t, _) = self.state()?;
        let f = self.carrier_hz();
        let predicted = predicted_doppler(rx, &self.sv_at(t - 0.5)?, &self.sv_at(t + 0.5)?, f);
        Some((self.ch.doppler_hz() - predicted) / f * 1e6)
    }

    /// Transmit time (satellite clock) now, and the satellite's position and clock there, once
    /// both a time and an ephemeris have decoded (spec §8).
    fn state(&self) -> Option<(f64, pvt::SvState)> {
        let t = self.tow? + self.periods_since_tow as f64 * self.ch.period_s() + self.ch.code_time();
        let st = match self.ch.sys() {
            Sys::Glonass => glonass::sv_state(self.glo_eph.as_ref()?, t),
            _ => pvt::sv_state(self.eph.as_ref()?, t),
        };
        Some((t, st))
    }
}

struct GnssPlugin;

impl RxChannelPlugin for GnssPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "gnss",
            name: "Satellite navigation (GPS L1 + Galileo E1, GLONASS L1OF or BeiDou B1I)",
            min_sample_rate: 2_000_000.0,
        }
    }

    fn max_sample_rate(&self) -> Option<f64> {
        // Galileo E1 wants the whole ~4 MHz lobe; take it when the device offers it.
        Some(4_100_000.0)
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let (glonass, beidou, e1) = parse_settings(&settings)?;
        Ok(Box::new(Gnss::new(input_rate, glonass, beidou, e1)))
    }
}

/// `{"preset": "glonass"}` selects the GLONASS band centred on 1602 MHz (`glonass-low` and
/// `glonass-high`: its lower and upper seven channels), `"beidou"` B1I on 1561.098 MHz; no settings
/// (or `"l1"`) is L1. `"e1_codes"`: the downloaded Galileo E1-B codes, one ICD hex string per PRN
/// from 1.
fn parse_settings(settings: &Value) -> Result<(Option<i8>, bool, Vec<Vec<f32>>)> {
    let bad = || Error::InvalidArgument("gnss takes {\"preset\": \"l1\" | \"glonass\" | \"glonass-low\" | \"glonass-high\" | \"beidou\", \"e1_codes\": [hex, …]}".into());
    let (preset, codes) = match settings {
        Value::Null => (None, None),
        Value::Object(m) if m.keys().all(|k| k == "preset" || k == "e1_codes") => (m.get("preset"), m.get("e1_codes")),
        _ => return Err(bad()),
    };
    let e1 = match codes {
        None => Vec::new(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|h| h.as_str().and_then(code::e1_from_hex))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| Error::InvalidArgument("gnss: e1_codes must be ICD hex strings of 4092 chips".into()))?,
        Some(_) => return Err(bad()),
    };
    let preset = match preset.map(Value::as_str) {
        None => None,
        Some(Some(p)) => Some(p),
        _ => return Err(bad()),
    };
    let glonass = match preset {
        None | Some("l1" | "beidou") => None,
        Some(p) => Some(glonass::CENTRES.iter().find(|c| c.0 == p).ok_or_else(bad)?.1),
    };
    Ok((glonass, preset == Some("beidou"), e1))
}

impl RxChannel for Gnss {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.track(iq);
        self.acq_buf.extend_from_slice(iq);
        while self.acq_buf.len() >= self.acq_n {
            // With a fix's worth tracked, look for more every 100 ms instead of every 10 ms.
            if self.sats.len() < FIX_SATS || self.windows.is_multiple_of(ACQ_SLOW) {
                self.try_acquire();
            }
            self.windows += 1;
            self.acq_buf.clear();
        }
        self.samples += iq.len() as u64;
        self.now += iq.len() as f64 / self.fs;
        if self.samples >= self.emit_every {
            self.samples = 0;
            // Silent until something is found; after that every second, so dropped channels leave
            // the view too.
            if !self.sats.is_empty() || self.reported {
                self.reported = true;
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "gnss".into(),
                    payload: self.snapshot(),
                });
            }
        }
    }

    fn settings(&self) -> Value {
        match glonass::CENTRES.iter().find(|c| Some(c.1) == self.glonass) {
            Some(c) => json!({ "preset": c.0 }),
            None if self.beidou => json!({ "preset": "beidou" }),
            None => Value::Null,
        }
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let (glonass, beidou, e1) = parse_settings(&settings)?;
        if glonass != self.glonass || beidou != self.beidou || e1 != self.e1 {
            *self = Gnss::new(self.fs, glonass, beidou, e1); // another band or codes: start over
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// A satellite 20 000 km straight up, falling towards the receiver at 500 m/s: +2.6 kHz on
    /// L1; one passing sideways: none. A radio 2 ppm low sees each 2 ppm of its carrier low.
    #[test]
    fn doppler_left_over_is_the_radio_error() {
        use super::{freq_error_ppm, predicted_doppler, pvt::SvState};
        let (rx, f) = ([6.371e6, 0.0, 0.0], 1_575_420_000.0);
        let at = |x: f64, y: f64| SvState { pos: [x, y, 0.0], clock: 0.0 };
        let down = predicted_doppler(&rx, &at(2.6371e7 + 250.0, 0.0), &at(2.6371e7 - 250.0, 0.0), f);
        assert!((down - 500.0 * f / super::pvt::C).abs() < 0.01, "{down}");
        let side = predicted_doppler(&rx, &at(2.6371e7, -250.0), &at(2.6371e7, 250.0), f);
        assert!(side.abs() < 0.01, "{side}");
        let mut each = vec![-2.01, -1.99, -2.0, -2.02, 15.0];
        assert_eq!(freq_error_ppm(&mut each), Some(-2.0));
        assert_eq!(freq_error_ppm(&mut [1.0, 2.0, 3.0]), None);
    }

    use super::*;
    use pvt::geodetic_to_ecef;

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&GnssPlugin);
    }

    /// The whole fix chain on self-generated data: build ephemerides for six satellites, encode and
    /// decode them through the LNAV framer, compute their positions, form exact pseudoranges from a
    /// known receiver + clock bias, and recover the position. No DSP, so it runs fast and proves
    /// nav-decode → SV-position → pseudorange → least-squares PVT end to end.
    /// True code phase (chips) of a [`synth::glonass`] signal after `n` samples.
    fn glo_phase(k: i8, fs: f64, delay_samples: usize, doppler: f64, n: usize) -> f64 {
        let rate = 511_000.0 * (1.0 + doppler / (glonass::BASE_HZ + glonass::offset_hz(k)));
        (n as f64 * rate / fs - delay_samples as f64 * 511_000.0 / fs).rem_euclid(511.0)
    }

    /// Two GLONASS satellites on FDMA channels −2 and +3 of one 4 MS/s capture: the receiver must
    /// acquire exactly those two channels (not the empty ones beside them) and track each to its
    /// true code phase and Doppler.
    #[test]
    fn glonass_two_fdma_channels_acquire_and_track() {
        let fs = 4_000_000.0;
        let plan = [(-2i8, 1234usize, 1500.0), (3, 2900, -2200.0)];
        let meander: Vec<i8> = (0..35).map(|i| if i % 2 == 0 { 1 } else { -1 }).collect();
        let mut iq = synth::glonass(plan[0].0, fs, plan[0].1, plan[0].2, &meander, 0.4, 3);
        for (v, w) in iq.iter_mut().zip(synth::glonass(plan[1].0, fs, plan[1].1, plan[1].2, &meander, 0.4, 4)) {
            *v += w;
        }
        let mut rx = Gnss::new(fs, Some(0), false, Vec::new());
        // Two empty channels next to the busy ones; scanning all seven only slows the debug test.
        rx.scan.retain(|&(_, k)| [-3, -2, 2, 3].contains(&k));
        let mut out = ChannelOutput::default();
        for chunk in iq.chunks(10_000) {
            rx.process(chunk, &mut out);
        }
        let mut ks: Vec<i8> = rx.sats.iter().map(|s| s.id).collect();
        ks.sort();
        assert_eq!(ks, plan.map(|p| p.0));
        for (k, delay, doppler) in plan {
            let s = rx.sats.iter().find(|s| s.id == k).unwrap();
            assert_eq!(s.ch.sys(), Sys::Glonass);
            let want = glo_phase(k, fs, delay, doppler, iq.len());
            let err = (s.ch.code_phase() - want + 255.5).rem_euclid(511.0) - 255.5;
            assert!(err.abs() < 0.2, "k {k}: code phase off by {err:.3} chips");
            assert!((s.ch.doppler_hz() - doppler).abs() < 20.0, "k {k}: doppler {}", s.ch.doppler_hz());
        }
    }

    /// With the low half (capture centred on channel −4), a satellite on channel −6, which the
    /// middle setting cannot hear, is acquired and tracked.
    #[test]
    fn glonass_low_half_hears_channel_minus_six() {
        let fs = 4_000_000.0;
        let (k, delay, doppler) = (-6i8, 777usize, 900.0);
        let meander: Vec<i8> = (0..35).map(|i| if i % 2 == 0 { 1 } else { -1 }).collect();
        let at_1602 = synth::glonass(k, fs, delay, doppler, &meander, 0.4, 5);
        // The same signal as a capture tuned to channel −4 sees it.
        let iq: Vec<Complex32> = acquire::mix(&at_1602, glonass::offset_hz(-4), fs).collect();
        assert!(!glonass::channels_in(fs, 0).contains(&k), "the middle setting cannot hear it");
        let mut rx = Gnss::new(fs, Some(-4), false, Vec::new());
        let mut out = ChannelOutput::default();
        for chunk in iq.chunks(10_000) {
            rx.process(chunk, &mut out);
        }
        let s = rx.sats.iter().find(|s| s.id == k).expect("channel −6 not acquired");
        let err = (s.ch.code_phase() - glo_phase(k, fs, delay, doppler, iq.len()) + 255.5).rem_euclid(511.0) - 255.5;
        assert!(err.abs() < 0.2, "code phase off by {err:.3} chips");
        assert!((s.ch.doppler_hz() - doppler).abs() < 20.0, "doppler {}", s.ch.doppler_hz());
    }

    /// One GLONASS satellite carrying strings 1–4 through the whole DSP chain: acquisition,
    /// tracking, meander-symbol sync, time-mark string sync, Hamming check, ephemeris decode, and a
    /// transmit time that matches the signal's own clock.
    #[test]
    fn glonass_strings_decode_through_tracking() {
        let fs = 2_000_000.0;
        let (k, delay, doppler) = (1i8, 777usize, 900.0);
        let eph = glonass::Ephemeris {
            slot: 17,
            tk: 3600.0 * 11.0 + 60.0 * 7.0 + 30.0,
            tb: 3600.0 * 11.0 + 900.0,
            pos: [10_123_456.0, -15_000_000.0, 18_500_000.0],
            vel: [1500.0, 2200.0, -1800.0],
            acc: [1e-6, 0.0, -2e-6],
            gamma: 0.0,
            tau: 1.5e-5,
        };
        // 0.6 s of meander-only lead-in (for acquisition and symbol sync), strings 1–4, and 0.1 s
        // more so the code delay does not cut off the last time mark.
        let meander = |n| (0..n).map(|i| if i % 2 == 0 { 1 } else { -1 });
        let mut syms: Vec<i8> = meander(60).collect();
        for st in glonass::strings(&eph) {
            syms.extend(glonass::string_symbols(&st));
        }
        syms.extend(meander(10));
        let iq = synth::glonass(k, fs, delay, doppler, &syms, 0.5, 9);
        let mut rx = Gnss::new(fs, Some(0), false, Vec::new());
        rx.scan.retain(|&(_, id)| id == k); // only the channel with a signal: keeps the test fast
        let mut out = ChannelOutput::default();
        for chunk in iq.chunks(8192) {
            rx.process(chunk, &mut out);
        }
        assert_eq!(rx.sats.len(), 1);
        let s = &rx.sats[0];
        let got = s.glo_eph.as_ref().expect("ephemeris decoded");
        assert_eq!((got.slot, got.tk, got.tb), (17, eph.tk, eph.tb));
        assert!((got.pos[0] - eph.pos[0]).abs() < 1.0);
        // Satellite time at the last sample: string 1 began at tk, 0.6 s after the signal's start.
        let chips = iq.len() as f64 * 511_000.0 * (1.0 + doppler / (glonass::BASE_HZ + glonass::offset_hz(k))) / fs
            - delay as f64 * 511_000.0 / fs;
        let want = eph.tk - 0.6 + chips / 511_000.0;
        let (t, _) = s.state().expect("time and ephemeris");
        assert!((t - want).abs() < 1e-6, "transmit time off by {:.3e} s", t - want);
        // The snapshot names it by slot, as a GLONASS satellite in use.
        let snap = rx.snapshot();
        let sv = &snap["svs"][0];
        assert_eq!((sv["sys"].as_str(), sv["prn"].as_u64(), sv["k"].as_i64()), (Some("GLO"), Some(17), Some(1)));
        assert_eq!(sv["state"], "used");
    }

    /// GLONASS-only fix: five ephemerides round-trip through the string encoder and framer, are
    /// integrated to a common time, and the least-squares solver recovers the receiver.
    #[test]
    fn glonass_fix_from_ephemerides() {
        let rx = geodetic_to_ecef(56.0, 10.0, 30.0);
        let bias = -3_000.0;
        let t = 3600.0 * 9.0 + 600.0; // 10 min after t_b
        let mut sv_pos = Vec::new();
        let mut pr = Vec::new();
        for (n, (lat, lon)) in [(70.0, 10.0), (40.0, 40.0), (45.0, -25.0), (20.0, 5.0), (60.0, 60.0)].into_iter().enumerate() {
            // Circular-ish orbit at GLONASS height through a point above the receiver's sky.
            let p = geodetic_to_ecef(lat, lon, 19_100_000.0);
            let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            let v = (3.986_004_418e14 / r).sqrt();
            // Velocity perpendicular to the radius, in the inertial sense (rotating frame: minus ω×r).
            let dir = [-p[1] / r, p[0] / r, 0.6];
            let dn = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
            let vel = [v * dir[0] / dn + 7.292115e-5 * p[1], v * dir[1] / dn - 7.292115e-5 * p[0], v * dir[2] / dn];
            let e = glonass::Ephemeris { slot: n as u8 + 1, tk: 3600.0 * 9.0, tb: 3600.0 * 9.0, pos: p, vel, ..Default::default() };
            let mut nav = glonass::Nav::default();
            for st in glonass::strings(&e) {
                for v in glonass::string_symbols(&st) {
                    nav.push(v as f64);
                }
            }
            let sv = glonass::sv_state(&nav.ephemeris().expect("decoded"), t).pos;
            let d = [sv[0] - rx[0], sv[1] - rx[1], sv[2] - rx[2]];
            sv_pos.push(sv);
            pr.push((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() + bias);
        }
        let fix = pvt::solve(&sv_pos, &pr, None).expect("a fix");
        // As in the GPS test, static ranges vs the solver's Sagnac term cost ~100 m.
        let err = ((fix.pos[0] - rx[0]).powi(2) + (fix.pos[1] - rx[1]).powi(2) + (fix.pos[2] - rx[2]).powi(2)).sqrt();
        assert!(err < 500.0, "fix off by {err:.0} m");
    }

    fn bds_sample(m0: f64, omega0: f64) -> nav::Ephemeris {
        nav::Ephemeris {
            beidou: true,
            toe: 230_400.0,
            toc: 230_400.0,
            sqrt_a: 5282.6,
            e: 0.002,
            m0,
            i0: 0.96,
            omega0,
            omega: 0.3,
            delta_n: 4.0e-9,
            af0: 1.0e-4,
            tgd: 3.0e-9,
            ..Default::default()
        }
    }

    /// One BeiDou MEO satellite carrying subframes 1–3 through the whole DSP chain: acquisition,
    /// tracking, Neumann-Hoffman bit sync, preamble framing, BCH, ephemeris decode, and a transmit
    /// time that matches the signal's own clock.
    #[test]
    fn beidou_d1_decodes_through_tracking() {
        let fs = 4_000_000.0;
        let (prn, delay, doppler) = (11u8, 1777usize, -1300.0);
        let eph = bds_sample(0.8, 1.1);
        let sow = 230_430u64;
        // 1 s of the previous frame's end (acquisition and bit sync), subframes 1–3, and 0.6 s more
        // so the next preamble frames subframe 3 and the code delay cuts nothing off.
        let prev = beidou::synth::frame(&eph, 1100, sow - 30);
        let frame = beidou::synth::frame(&eph, 1100, sow);
        let bits: Vec<u8> = prev[1450..].iter().chain(&frame[..930]).copied().collect();
        let mut rx = Gnss::new(fs, None, true, Vec::new());
        rx.scan.retain(|&(_, id)| id == prn as i8); // only the PRN with a signal: keeps the test fast
        let mut out = ChannelOutput::default();
        let mut sig = synth::beidou(prn, fs, delay, doppler, &bits, 0.5, 9);
        let mut n = 0usize;
        loop {
            let chunk: Vec<Complex32> = sig.by_ref().take(8192).collect();
            if chunk.is_empty() {
                break;
            }
            n += chunk.len();
            rx.process(&chunk, &mut out);
        }
        assert_eq!(rx.sats.len(), 1);
        let s = &rx.sats[0];
        assert_eq!((s.ch.sys(), s.ch.prn()), (Sys::Beidou, prn));
        let got = s.eph.as_ref().expect("ephemeris decoded");
        assert!(got.beidou && got.toe == eph.toe && (got.sqrt_a - eph.sqrt_a).abs() < 1e-5);
        assert_eq!(s.week, 1100);
        // Satellite time at the last sample: subframe 1 began at `sow`, 1 s after the signal's start.
        let chips = n as f64 * 2_046_000.0 * (1.0 + doppler / beidou::B1I_HZ) / fs - delay as f64 * 2_046_000.0 / fs;
        let want = sow as f64 - 1.0 + chips / 2_046_000.0;
        let (t, _) = s.state().expect("time and ephemeris");
        assert!((t - want).abs() < 1e-6, "transmit time off by {:.3e} s", t - want);
        let snap = rx.snapshot();
        assert_eq!((snap["svs"][0]["sys"].as_str(), snap["svs"][0]["state"].as_str()), (Some("BDS"), Some("used")));
        // The clock panel gets GPS time: BDT + 14 s, week + 1356.
        assert_eq!(snap["clock"]["gps_week"], 1100 + 1356);
        assert!((snap["clock"]["tow_s"].as_f64().unwrap() - (t.floor() + 14.0)).abs() < 1.0);
    }

    /// BeiDou-only fix: six MEO ephemerides round-trip through the D1 encoder and framer, and the
    /// solver recovers the receiver with the CGCS2000 constants.
    #[test]
    fn beidou_fix_from_ephemerides() {
        let rx = geodetic_to_ecef(52.0, 13.0, 80.0);
        let bias = -5_000.0;
        let mut sv_pos = Vec::new();
        let mut pr = Vec::new();
        for (om0, m0) in [(0.1, 0.2), (1.1, 1.0), (2.2, -0.5), (-1.3, 0.8), (-2.4, 1.7), (0.9, -1.2)] {
            let mut d1 = beidou::D1::default();
            let back = beidou::synth::frame(&bds_sample(m0, om0), 1100, 230_430)
                .iter()
                .filter_map(|&b| d1.push(if b == 1 { -1.0 } else { 1.0 }))
                .find_map(|r| r.2)
                .expect("ephemeris decoded");
            let sv = pvt::sv_state(&back, back.toe).pos;
            let d = [sv[0] - rx[0], sv[1] - rx[1], sv[2] - rx[2]];
            sv_pos.push(sv);
            pr.push((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() + bias);
        }
        let fix = pvt::solve(&sv_pos, &pr, None).expect("a fix");
        // As in the GPS test, static ranges vs the solver's Sagnac term cost ~100 m.
        let err = ((fix.pos[0] - rx[0]).powi(2) + (fix.pos[1] - rx[1]).powi(2) + (fix.pos[2] - rx[2]).powi(2)).sqrt();
        assert!(err < 500.0, "fix off by {err:.0} m");
    }

    /// One SBAS satellite carrying five real messages through the whole DSP chain: searched after
    /// a pass over the GPS PRNs, tracked, 2 ms symbol sync, Viterbi in the right pairing, preamble
    /// and CRC-24Q, and the corrections kept; the snapshot names it and keeps it out of the
    /// ranging satellites.
    #[test]
    fn sbas_messages_decode_through_tracking() {
        let fs = 2_046_000.0;
        let (prn, delay, doppler) = (123u8, 700usize, 350.0);
        // A null message first (acquisition and symbol sync), the five, and another to flush.
        let null = sbas::synth::message(0, 63, &[0; 212]);
        let mut bits = null.clone();
        for h in sbas::REAL {
            bits.extend(sbas::hex_bits(h));
        }
        bits.extend(&null);
        let syms = sbas::synth::encode(&bits);
        let mut rx = Gnss::new(fs, None, false, Vec::new());
        // One empty GPS PRN per pass and only the PRN with a signal: keeps the test fast.
        rx.scan.retain(|&(sys, id)| sys == Sys::Gps && id == 1);
        rx.sbas_scan = vec![prn as i8 - 100];
        let mut out = ChannelOutput::default();
        let mut sig = synth::sbas(prn, fs, delay, doppler, &syms, 0.5, 11);
        loop {
            let chunk: Vec<Complex32> = sig.by_ref().take(8192).collect();
            if chunk.is_empty() {
                break;
            }
            rx.process(&chunk, &mut out);
        }
        let s = rx.sats.iter().find(|s| s.ch.sys() == Sys::Sbas).expect("SBAS satellite tracked");
        assert_eq!(s.ch.prn(), prn);
        assert!((s.ch.doppler_hz() - doppler).abs() < 20.0, "doppler {}", s.ch.doppler_hz());
        for kind in [1u8, 2, 25, 18, 26] {
            assert_eq!(s.sbas.counts.get(&kind), Some(&1), "type {kind}: {:?}", s.sbas.counts);
        }
        let snap = rx.snapshot();
        let sb = &snap["sbas"]["sats"][0];
        assert_eq!((sb["prn"].as_u64(), sb["provider"].as_str()), (Some(123), Some("EGNOS")));
        assert_eq!((sb["messages"]["26"].as_u64(), sb["grid_points"].as_u64()), (Some(1), Some(11)));
        assert_eq!(snap["sbas"]["source"], 123);
        assert_eq!((snap["svs"].as_array().map(Vec::len), snap["clock"]["n_tracked"].as_u64()), (Some(0), Some(0)));
    }

    #[test]
    fn glonass_preset_settings() {
        let ch = GnssPlugin.create(json!({ "preset": "glonass" }), 4e6).unwrap();
        assert_eq!(ch.settings(), json!({ "preset": "glonass" }));
        assert!(GnssPlugin.create(json!({ "preset": "l1" }), 4e6).unwrap().settings().is_null());
        assert!(GnssPlugin.create(json!({ "preset": "nope" }), 4e6).is_err());
        assert!(GnssPlugin.create(json!({ "foo": 1 }), 4e6).is_err());
        let bds = GnssPlugin.create(json!({ "preset": "beidou" }), 4e6).unwrap();
        assert_eq!(bds.settings(), json!({ "preset": "beidou" }));
        assert_eq!(glonass::channels_in(4e6, 0), [-3, -2, -1, 0, 1, 2, 3]);
        assert_eq!(glonass::channels_in(4e6, -4), [-7, -6, -5, -4, -3, -2, -1]);
        assert_eq!(glonass::channels_in(4e6, 3), [0, 1, 2, 3, 4, 5, 6]);
        let high = GnssPlugin.create(json!({ "preset": "glonass-high" }), 4e6).unwrap();
        assert_eq!(high.settings(), json!({ "preset": "glonass-high" }));
        // Downloaded Galileo codes: every PRN in the table is scanned; a malformed one is refused.
        let codes = vec!["A5".repeat(511) + "A"; 36];
        let (_, _, e1) = parse_settings(&json!({ "e1_codes": codes })).unwrap();
        let rx = Gnss::new(4e6, None, false, e1);
        assert_eq!(rx.scan.iter().filter(|s| s.0 == Sys::Galileo).count(), 36);
        assert!(GnssPlugin.create(json!({ "e1_codes": ["123"] }), 4e6).is_err());
    }

    #[test]
    fn end_to_end_fix_from_ephemerides() {
        let rx = geodetic_to_ecef(52.0, 13.0, 80.0);
        let bias = 8_000.0; // receiver clock bias, metres
        // Six satellites spread across the sky, each a near-circular orbit at a different node.
        let mut sv_pos = Vec::new();
        let mut pr = Vec::new();
        for (k, (om0, m0)) in [
            (0.1, 0.2), (1.1, 1.0), (2.2, -0.5), (-1.3, 0.8), (-2.4, 1.7), (0.9, -1.2),
        ]
        .into_iter()
        .enumerate()
        {
            let eph = nav::Ephemeris {
                prn: k as u8 + 1,
                week: 300,
                toe: 200_000.0,
                toc: 200_000.0,
                sqrt_a: 5153.6,
                e: 0.004,
                m0,
                i0: 0.96,
                omega0: om0,
                omega: 0.3,
                delta_n: 4.0e-9,
                ..Default::default()
            };
            // Round-trip through the LNAV framer so the decoded ephemeris drives the fix.
            let frame = nav::build_frame(eph.week, (eph.toe / 6.0) as u32, &eph);
            let mut lnav = nav::Lnav::default();
            let mut decoded = None;
            for &b in &frame {
                if let Some(r) = lnav.push(b) {
                    decoded = Some(r);
                }
            }
            let (_, _, eph) = decoded.expect("ephemeris decoded");
            let sv = pvt::sv_state(&eph, eph.toe).pos;
            let d = [sv[0] - rx[0], sv[1] - rx[1], sv[2] - rx[2]];
            let range = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            sv_pos.push(sv);
            pr.push(range + bias); // clock-corrected pseudorange (clock set to 0 here)
        }
        let fix = pvt::solve(&sv_pos, &pr, None).expect("a fix");
        // The solver rotates for Earth rotation during travel; the static pseudoranges above do not,
        // which costs ~100 m. Proving the chain closes, not survey accuracy: within 500 m.
        let err = ((fix.pos[0] - rx[0]).powi(2) + (fix.pos[1] - rx[1]).powi(2) + (fix.pos[2] - rx[2]).powi(2)).sqrt();
        assert!(err < 500.0, "fix off by {err:.0} m");
        assert!(fix.pdop > 0.0 && fix.pdop < 10.0, "pdop {}", fix.pdop);
    }
}
