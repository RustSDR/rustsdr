//! Synthetic GNSS baseband, for tests and the demo radio. No hardware: a known code is spread onto
//! a carrier with a chosen code phase and Doppler, optionally data-modulated, with added noise.

use crate::code::{Code, Sys};
use num_complex::Complex32;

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

/// A 20 ms looping GPS + Galileo baseband scene for the demo radio, at `fs`. A handful of GPS and
/// Galileo satellites, each at a distinct code phase and Doppler, summed. The demo device scales it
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acquire::acquire;
    use crate::code::ca_code;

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
