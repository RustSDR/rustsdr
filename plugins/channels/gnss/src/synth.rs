//! Synthetic GNSS baseband, for tests and the demo radio. No hardware: a known code is spread onto
//! a carrier with a chosen code phase and Doppler, optionally data-modulated, with added noise.

use crate::code::{Code, Sys};
use num_complex::{Complex32, Complex64};

/// Simple xorshift noise, reproducible from `seed`.
struct Noise(u64);
impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u32 << 24) as f32 - 0.5
    }
}

/// `periods` code periods of `code` at `fs`: spread code shifted by `code_phase_samples`, carrier
/// Doppler `doppler` Hz, amplitude `amp`, data bits `nav_bits` (`±1` per 20 ms symbol; empty = all
/// `+1`), with complex noise of standard deviation `noise`.
#[allow(clippy::too_many_arguments)]
pub fn signal(
    code: &Code,
    fs: f64,
    periods: usize,
    code_phase_samples: usize,
    doppler: f64,
    amp: f32,
    nav_bits: &[i8],
    noise: f32,
    seed: u64,
) -> Vec<Complex32> {
    const L1_HZ: f64 = 1_575_420_000.0;
    let spp = code.replica(fs).len();
    let periods_per_bit = (0.020 / code.period_s()).round().max(1.0) as usize;
    // Code Doppler stretches the chipping rate with the carrier (so a carrier-aided DLL sees ~zero
    // steady error), and the code is delayed by `code_phase_samples`.
    let code_rate = code.chip_rate * (1.0 + doppler / L1_HZ);
    let delay_chips = code_phase_samples as f64 * code.chip_rate / fs;
    let mut rng = Noise(seed | 1);
    (0..periods * spp)
        .map(|n| {
            let chip = code.at(n as f64 * code_rate / fs - delay_chips);
            let period_ix = n / spp;
            let nav = if nav_bits.is_empty() {
                1.0
            } else {
                nav_bits[(period_ix / periods_per_bit) % nav_bits.len()] as f32
            };
            let ph = std::f64::consts::TAU * doppler * n as f64 / fs;
            let carrier = Complex32::new(ph.cos() as f32, ph.sin() as f32);
            carrier * (amp * chip * nav) + Complex32::new(rng.next() * noise, rng.next() * noise)
        })
        .collect()
}

/// GLONASS L1OF on FDMA channel `k` of a capture centred on 1602 MHz, at `fs`: the shared 511-chip
/// code delayed by `code_phase_samples`, carrier Doppler `doppler` Hz on top of the channel offset,
/// one `±1` symbol per 10 ms from `symbols` (meander and time marks included, e.g. from
/// [`crate::glonass::string_symbols`]; looped), unit amplitude, complex noise of standard
/// deviation `noise`. Lasts `symbols.len()` × 10 ms.
pub fn glonass(k: i8, fs: f64, code_phase_samples: usize, doppler: f64, symbols: &[i8], noise: f32, seed: u64) -> Vec<Complex32> {
    let code = crate::code::glo_code();
    let carrier = crate::glonass::offset_hz(k) + doppler;
    let code_rate = code.chip_rate * (1.0 + doppler / (crate::glonass::BASE_HZ + crate::glonass::offset_hz(k)));
    let delay_chips = code_phase_samples as f64 * code.chip_rate / fs;
    let mut rng = Noise(seed | 1);
    let n = (symbols.len() as f64 * 0.010 * fs).round() as usize;
    (0..n)
        .map(|i| {
            let chips = i as f64 * code_rate / fs - delay_chips;
            let sym = symbols[((chips / 5110.0).floor() as i64).rem_euclid(symbols.len() as i64) as usize] as f32;
            let ph = std::f64::consts::TAU * carrier * i as f64 / fs;
            let c = Complex32::new(ph.cos() as f32, ph.sin() as f32);
            c * (code.at(chips) * sym) + Complex32::new(rng.next() * noise, rng.next() * noise)
        })
        .collect()
}

/// BeiDou B1I PRN `prn` at baseband (capture centred on 1561.098 MHz), at `fs`: its code delayed by
/// `code_phase_samples`, carrier Doppler `doppler` Hz, one D1 bit per 20 ms from `bits` (0/1, e.g.
/// from [`crate::beidou::synth::frame`]; looped) under the Neumann-Hoffman code, unit amplitude,
/// complex noise of standard deviation `noise`. Lasts `bits.len()` × 20 ms; yields samples one by
/// one, so tests of many seconds need not hold them all.
pub fn beidou(prn: u8, fs: f64, code_phase_samples: usize, doppler: f64, bits: &[u8], noise: f32, seed: u64) -> impl Iterator<Item = Complex32> + '_ {
    let code = crate::code::b1i_code(prn);
    let code_rate = code.chip_rate * (1.0 + doppler / crate::beidou::B1I_HZ);
    let delay_chips = code_phase_samples as f64 * code.chip_rate / fs;
    let mut rng = Noise(seed | 1);
    let n = (bits.len() as f64 * 0.020 * fs).round() as usize;
    let step = Complex64::from_polar(1.0, std::f64::consts::TAU * doppler / fs);
    let mut carrier = Complex64::new(1.0, 0.0);
    (0..n).map(move |i| {
        let chips = i as f64 * code_rate / fs - delay_chips;
        let ms = (chips / 2046.0).floor() as i64;
        let bit = bits[ms.div_euclid(20).rem_euclid(bits.len() as i64) as usize];
        let sym = crate::beidou::NH[ms.rem_euclid(20) as usize] as f32 * if bit == 0 { 1.0 } else { -1.0 };
        let c = Complex32::new(carrier.re as f32, carrier.im as f32);
        carrier *= step;
        c * (code.at(chips) * sym) + Complex32::new(rng.next() * noise, rng.next() * noise)
    })
}

/// SBAS PRN `prn` at baseband on L1, at `fs`: its code delayed by `code_phase_samples`, carrier
/// Doppler `doppler` Hz, one `±1` symbol per 2 ms (two code periods) from `symbols` (e.g. from
/// [`crate::sbas::synth::encode`]; looped), unit amplitude, complex noise of standard deviation
/// `noise`. Lasts `symbols.len()` × 2 ms; yields samples one by one.
pub fn sbas(prn: u8, fs: f64, code_phase_samples: usize, doppler: f64, symbols: &[i8], noise: f32, seed: u64) -> impl Iterator<Item = Complex32> + '_ {
    let code = crate::code::sbas_code(prn);
    let code_rate = code.chip_rate * (1.0 + doppler / L1_HZ);
    let delay_chips = code_phase_samples as f64 * code.chip_rate / fs;
    let mut rng = Noise(seed | 1);
    let n = (symbols.len() as f64 * 0.002 * fs).round() as usize;
    let step = Complex64::from_polar(1.0, std::f64::consts::TAU * doppler / fs);
    let mut carrier = Complex64::new(1.0, 0.0);
    (0..n).map(move |i| {
        let chips = i as f64 * code_rate / fs - delay_chips;
        let sym = symbols[(chips / 2046.0).floor().rem_euclid(symbols.len() as f64) as usize] as f32;
        let c = Complex32::new(carrier.re as f32, carrier.im as f32);
        carrier *= step;
        c * (code.at(chips) * sym) + Complex32::new(rng.next() * noise, rng.next() * noise)
    })
}

/// A 20 ms looping GPS + Galileo baseband scene for the demo radio, at `fs`. A handful of GPS and
/// Galileo satellites and one SBAS satellite (no messages), each at a distinct code phase and
/// Doppler, summed. The demo device scales it
/// and adds its own noise, so this is clean and loud. The constant data bit keeps every code period
/// coherent, so acquisition is immediate — enough to populate the sky plot.
pub fn scene(fs: f64) -> Vec<Complex32> {
    let n = (fs * 0.020).round() as usize;
    let mut buf = vec![Complex32::default(); n];
    // (system, PRN, code-phase offset in µs, Doppler Hz).
    let plan = [
        (Sys::Gps, 5i8, 0.0, 800.0),
        (Sys::Gps, 12, 180.0, -1700.0),
        (Sys::Gps, 20, 420.0, 2600.0),
        (Sys::Gps, 25, 650.0, -3200.0),
        (Sys::Galileo, 1, 300.0, 1200.0),
        (Sys::Galileo, 7, 900.0, -2100.0),
        (Sys::Sbas, 23, 540.0, 300.0), // PRN 123
    ];
    for (sys, prn, us, doppler) in plan {
        let code = crate::make_code(sys, prn, &[]);
        let phase = (us * 1e-6 * fs).round() as usize;
        let periods = (n as f64 / (code.period_s() * fs)).ceil() as usize + 1;
        let s = signal(&code, fs, periods, phase, doppler, 1.0, &[], 0.0, prn as u64 + 1);
        for (b, v) in buf.iter_mut().zip(&s) {
            *b += *v;
        }
    }
    buf
}

const L1_HZ: f64 = 1_575_420_000.0;
const OMEGA_E: f64 = 7.2921151467e-5; // Earth rotation rate, rad/s (matches pvt)

/// One satellite's observables at a reception instant: what the generator puts on air and what a
/// receiver measures. `pseudorange` is the Sagnac-corrected geometric range (m); `code_phase` is
/// the signal travel time (s), whose sub-millisecond part sets the C/A code delay.
#[derive(Clone, Copy, Debug)]
pub struct Observable {
    pub prn: u8,
    pub pseudorange: f64,
    pub doppler: f64,
    pub code_phase: f64,
    pub elevation: f64,
}

/// Geometric range (m, with Earth-rotation/Sagnac correction) and the satellite's ECEF position at
/// transmit time, for a signal arriving at receiver `rx` at GPS second-of-week `t_rx`. Solves the
/// light-time by iteration (three passes converge to millimetres).
fn geo_range(e: &crate::nav::Ephemeris, rx: [f64; 3], t_rx: f64) -> (f64, [f64; 3]) {
    let mut t_tx = t_rx;
    let (mut rho, mut rot) = (0.0, [0.0; 3]);
    for _ in 0..3 {
        let p = crate::pvt::sv_state(e, t_tx).pos;
        let th = OMEGA_E * (t_rx - t_tx);
        let (s, c) = th.sin_cos();
        rot = [c * p[0] + s * p[1], -s * p[0] + c * p[1], p[2]];
        let d = [rot[0] - rx[0], rot[1] - rx[1], rot[2] - rx[2]];
        rho = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        t_tx = t_rx - rho / crate::pvt::C;
    }
    (rho, rot)
}

/// The observables for each GPS ephemeris seen from ECEF `rx` at GPS second-of-week `t_rx`,
/// satellites below `mask_deg` elevation dropped. Doppler is the range rate projected on the
/// line of sight (a 0.5 s finite difference); the satellite clock's sub-chip effect on the code
/// phase is not modelled. shortcut: geometry only — no ionosphere or troposphere delay; add them
/// here (and to the solver's expectations) before comparing against an off-air capture.
pub fn observe(ephs: &[crate::nav::Ephemeris], rx: [f64; 3], t_rx: f64, mask_deg: f64) -> Vec<Observable> {
    ephs.iter()
        .filter_map(|e| {
            let (rho, sv) = geo_range(e, rx, t_rx);
            let (_, el) = crate::pvt::az_el(&rx, &sv);
            if el < mask_deg {
                return None;
            }
            let (rho1, _) = geo_range(e, rx, t_rx + 0.5);
            Some(Observable {
                prn: e.prn,
                pseudorange: rho,
                doppler: -L1_HZ / crate::pvt::C * (rho1 - rho) / 0.5,
                code_phase: rho / crate::pvt::C,
                elevation: el,
            })
        })
        .collect()
}

/// A physically-correct GPS L1 C/A baseband (centred on L1, so each carrier is pure Doppler) for
/// `ephs` seen from ECEF `rx` at GPS time (`week`, `t_rx` seconds of week): every visible
/// satellite's C/A code at its own code delay and Doppler, data-modulated by the LNAV frame built
/// from its ephemeris, summed, then complex noise of standard deviation `noise`. `periods` C/A
/// periods (1 ms each) long. Feed it to the channel to get a fix that should match `rx`.
/// shortcut: the nav-bit edges are not aligned to each satellite's true transmit time, so a decoded
/// TOW is good to ~1 ms; align them (and model the satellite clock in the code phase) for metre-true
/// timing.
pub fn constellation(ephs: &[crate::nav::Ephemeris], rx: [f64; 3], week: u32, t_rx: f64, fs: f64, periods: usize, noise: f32) -> Vec<Complex32> {
    let spp = (fs * 0.001).round() as usize;
    let mut buf = vec![Complex32::default(); periods * spp];
    for o in observe(ephs, rx, t_rx, 5.0) {
        let Some(e) = ephs.iter().find(|e| e.prn == o.prn) else { continue };
        let code = crate::code::ca_code(o.prn);
        let phase = ((o.code_phase.rem_euclid(0.001) * fs).round() as usize) % spp;
        let frame = crate::nav::build_frame(week, (t_rx / 6.0) as u32, e);
        let nav: Vec<i8> = frame.iter().map(|&b| if b == 0 { 1 } else { -1 }).collect();
        let s = signal(&code, fs, periods, phase, o.doppler, 1.0, &nav, 0.0, o.prn as u64 + 1);
        for (b, v) in buf.iter_mut().zip(&s) {
            *b += *v;
        }
    }
    if noise > 0.0 {
        let mut rng = Noise(0x6e55 ^ (t_rx as u64).wrapping_mul(2654435761));
        for b in &mut buf {
            *b += Complex32::new(rng.next() * noise, rng.next() * noise);
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acquire::acquire;
    use crate::code::ca_code;
    use crate::pvt::{geodetic_to_ecef, solve};

    /// A spread of near-circular GPS ephemerides (varied RAAN and mean anomaly) at epoch `toe`,
    /// enough of them that several are always above the horizon.
    fn constellation_ephemerides(toe: f64) -> Vec<crate::nav::Ephemeris> {
        (1..=12u8)
            .map(|prn| crate::nav::Ephemeris {
                prn,
                sqrt_a: 5153.6,
                e: 0.001,
                i0: 0.96,
                omega0: prn as f64 * 0.53,
                m0: prn as f64 * 1.37,
                omega: 0.3,
                toe,
                toc: toe,
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn generated_geometry_fixes_back_to_the_truth() {
        let rx = geodetic_to_ecef(48.0, 11.0, 300.0);
        let t_rx = 230_400.0;
        let obs = observe(&constellation_ephemerides(t_rx), rx, t_rx, 5.0);
        assert!(obs.len() >= 4, "only {} satellites visible", obs.len());
        // The Sagnac-corrected geometric ranges are the SV-clock-corrected pseudoranges for a
        // zero-bias receiver, so the real solver must recover rx (clock bias ~0) to well under a metre.
        let sv: Vec<[f64; 3]> = obs
            .iter()
            .map(|o| {
                // Rebuild the SV ECEF the solver expects (transmit-time position, un-rotated).
                let e = constellation_ephemerides(t_rx).into_iter().find(|e| e.prn == o.prn).unwrap();
                crate::pvt::sv_state(&e, t_rx - o.pseudorange / crate::pvt::C).pos
            })
            .collect();
        let pr: Vec<f64> = obs.iter().map(|o| o.pseudorange).collect();
        let fix = solve(&sv, &pr, None).expect("a fix");
        for (k, (&got, &want)) in fix.pos.iter().zip(rx.iter()).enumerate() {
            assert!((got - want).abs() < 1.0, "axis {k}: {got} vs {want}");
        }
        assert!(fix.clock_bias.abs() < 1.0, "clock bias {}", fix.clock_bias);
    }

    #[test]
    fn a_generated_satellite_acquires_at_its_code_phase_and_doppler() {
        let fs = 4_000_000.0;
        let rx = geodetic_to_ecef(48.0, 11.0, 300.0);
        let t_rx = 230_400.0;
        let ephs = constellation_ephemerides(t_rx);
        let obs = observe(&ephs, rx, t_rx, 20.0);
        let o = obs.first().expect("a high satellite");
        let iq = constellation(&ephs, rx, 2448, t_rx, fs, 16, 0.0);
        let a = acquire(&iq, fs, &ca_code(o.prn), 6000.0, 250.0).expect("acquisition");
        assert!(a.metric >= 2.5, "metric {}", a.metric);
        assert!((a.doppler - o.doppler).abs() < 200.0, "doppler {} vs {}", a.doppler, o.doppler);
        // Code phase in samples, with the 1 ms (one C/A period) wrap.
        let spp = fs * 0.001;
        let want = (o.code_phase.rem_euclid(0.001) * fs).round();
        let err = ((a.code_phase - want).rem_euclid(spp)).min((want - a.code_phase).rem_euclid(spp));
        assert!(err < 8.0, "code phase {} vs {} (err {err} samples)", a.code_phase, want);
    }

    #[test]
    fn scene_is_acquirable() {
        let fs = 4_000_000.0;
        let iq = scene(fs);
        // PRN 5 is in the scene at +800 Hz; a PRN that is not should stay below threshold.
        let present = acquire(&iq, fs, &ca_code(5), 5000.0, 500.0).unwrap();
        assert!(present.metric >= 2.5, "PRN5 metric {}", present.metric);
        let absent = acquire(&iq, fs, &ca_code(9), 5000.0, 500.0).unwrap();
        assert!(absent.metric < present.metric, "PRN9 {} vs PRN5 {}", absent.metric, present.metric);
    }
}
