//! Test and demo signals: DVB-S and DVB-S2 transmitters' symbols, RRC-shaped (roll-off 0.35).

use crate::pl::Pls;
use crate::{dvbs, s2};
use num_complex::Complex32;
use sdr_ch_dvbt::ofdm::CodeRate;
use sdr_ch_dvbt::synth::test_packet;
use sdr_dsp::{Fir, rrc_taps};

/// Symbols → baseband at `sps` samples per symbol. `cyclic`: shaped as if the symbols repeat,
/// so the result loops without a seam.
pub fn shape(sym: &[Complex32], sps: usize, cyclic: bool) -> Vec<Complex32> {
    let reps = if cyclic { 2 } else { 1 };
    let mut x: Vec<Complex32> = std::iter::repeat_n(sym, reps)
        .flatten()
        .flat_map(|&s| std::iter::once(s * sps as f32).chain(std::iter::repeat_n(Complex32::default(), sps - 1)))
        .collect();
    Fir::new(rrc_taps(sps as f32, 0.35, 6.0).into_iter().map(|t| Complex32::new(t, 0.0)).collect()).process(&mut x);
    x.split_off(x.len() - sym.len() * sps)
}

/// A packet source over the test stream (two services, "RustSDR One" and "RustSDR Radio").
pub fn packets() -> impl FnMut() -> [u8; 188] {
    let mut i = 0;
    move || {
        i += 1;
        test_packet(i - 1)
    }
}

/// `frames` DVB-S2 PLFRAMEs of the test stream.
pub fn dvbs2(pls: Pls, frames: usize) -> Vec<Complex32> {
    let mut tx = s2::Tx::new(pls);
    let mut next = packets();
    (0..frames).flat_map(|_| tx.frame(&mut next)).collect()
}

/// `n` DVB-S symbols of the test stream.
pub fn dvbs(rate: CodeRate, n: usize) -> Vec<Complex32> {
    dvbs::Tx::new(rate).symbols(n, &mut packets())
}

/// The demo radio's QO-100 wideband beacon stand-in: DVB-S2 QPSK 4/5 short frames with pilots at
/// 1.5 MS/s (the real beacon's rate), four samples per symbol; 24 frames (0.13 s) loop.
pub fn demo_beacon() -> (f64, Vec<Complex32>) {
    let sym = dvbs2(Pls { modcod: 8, short: true, pilots: true }, 24);
    (6e6, shape(&sym, 4, true))
}
