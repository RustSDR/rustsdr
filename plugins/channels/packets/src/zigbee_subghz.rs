//! IEEE 802.15.4 BPSK PHYs below 1 GHz (IEEE 802.15.4-2006 § 6.6, -2015 § 11): 868.3 MHz
//! (channel 0) at 300 kchip/s, 20 kbit/s, and 906–924 MHz (channels 1–10, 906 + 2(k − 1) MHz) at
//! 600 kchip/s, 40 kbit/s; both at once on the channel centre, into the MAC decoder of `zigbee`.
//!
//! Each bit is differentially encoded (E_n = R_n ⊕ E_(n−1), E_(−1) = 0), then spread to 15 chips:
//! 0 › 111101011001000 (c0 first), 1 › its inverse; BPSK with raised-cosine pulses (roll-off 1).
//! PPDU: preamble 32 zero bits, SFD 0xA7, PHR (bits 6–0 frame length), PSDU, all LSB first.
//!
//! The shared BPSK receiver (`sdr_dsp::psk::Psk`: RRC matched filter with roll-off 1, Gardner clock, Costas loop)
//! gives soft chips; each chip ends a 15-chip correlation with symbol 0 for one of the 15 chip
//! phases, and the sign of its product with the previous one of the same phase is the bit (so
//! the Costas loop's 180° ambiguity does not matter). A phase whose bits end in 16 preamble zeros
//! and the SFD starts a frame; of the phases that match within 15 chips the loudest is taken,
//! and a later sync at least half as loud takes over a frame (noise read as one). Frames whose
//! FCS fails are not reported. Extended addresses become "device #N" as in `zigbee`.

use crate::thread::Thread;
use crate::{Labels, bytes_lsb, zigbee};
use sdr_core::{Complex32, PluginEvent};
use sdr_dsp::psk::Psk;
use sdr_plugin_api::{ChannelOutput, RxChannel};
use serde_json::{Value, json};

/// 4 samples per chip at 600 kchip/s.
pub const MIN_RATE: f64 = 2.4e6;
/// (chip rate, bit rate) of the 868 and 915 MHz PHYs.
pub const PHYS: [(f64, f64); 2] = [(300e3, 20e3), (600e3, 40e3)];
/// Roll-off of the receiver's matched filter.
const ROLLOFF: f32 = 1.0;
/// Symbol 0's chips c0…c14.
pub const CHIPS0: [bool; 15] = {
    let b = 0b111101011001000u16;
    let mut c = [false; 15];
    let mut i = 0;
    while i < 15 {
        c[i] = b >> (14 - i) & 1 == 1;
        i += 1;
    }
    c
};
/// 16 preamble zeros, then the SFD 0xA7 sent LSB first, newest bit lowest (24 bits): the
/// receiver locks on within about 8 of the 32 preamble bits.
const SYNC: u32 = 0b1110_0101;
const SYNC_MASK: u32 = 0xFF_FFFF;

/// One PHY: the demodulator and the bits of each chip phase.
struct Phy {
    psk: Psk,
    /// The last 15 soft chips, oldest first, and how many chips have come.
    chips: [f32; 15],
    n: usize,
    /// Per chip phase: the last correlation and the bits so far (newest lowest).
    last: [f32; 15],
    reg: [u32; 15],
    /// Phases next to the frame's see the same bits, less clearly: the loudest phase matching the
    /// sync within 15 chips of the first is taken (phase, |correlation|, chips left).
    pending: Option<(usize, f32, usize)>,
    /// The phase of the frame being read, its sync's |correlation| and its bits after the SFD.
    frame: Option<(usize, f32, Vec<bool>)>,
    soft: Vec<f32>,
}

impl Phy {
    fn new(rate: f64, chip_rate: f64) -> Self {
        Self { psk: Psk::bpsk_rolloff(rate, chip_rate, ROLLOFF), chips: [0.0; 15], n: 0, last: [0.0; 15], reg: [0; 15], pending: None, frame: None, soft: Vec::new() }
    }

    /// Demodulates `iq`; complete PSDUs (FCS included) go to `out`.
    fn process(&mut self, iq: &[Complex32], out: &mut Vec<Vec<u8>>) {
        self.soft.clear();
        self.psk.process(iq, &mut self.soft);
        // BPSK: (I, Q) per chip, the data in I.
        for k in 0..self.soft.len() / 2 {
            self.chip(self.soft[2 * k], out);
        }
    }

    /// One soft chip. The hunt for the sync goes on during a frame: a sync at least half as
    /// loud takes over (noise was being read as a frame). The phases next to a frame's see its
    /// bits a symbol early or late, much weaker, so they cannot.
    fn chip(&mut self, c: f32, out: &mut Vec<Vec<u8>>) {
        self.chips.rotate_left(1);
        self.chips[14] = c;
        let ph = self.n % 15;
        self.n += 1;
        let corr: f32 = self.chips.iter().zip(CHIPS0).map(|(&x, s)| if s { x } else { -x }).sum();
        let bit = corr * self.last[ph] < 0.0;
        self.last[ph] = corr;
        if let Some((p, _, bits)) = &mut self.frame
            && *p == ph
        {
            bits.push(bit);
            match (bits.len() >= 8).then(|| bytes_lsb(&bits[..8])[0] as usize) {
                // PHR bit 7 is reserved; fewer than 5 bytes is not a MAC frame.
                Some(l) if !(5..=127).contains(&l) => self.frame = None,
                Some(l) if bits.len() == 8 + 8 * l => {
                    out.push(bytes_lsb(&bits[8..]));
                    self.frame = None;
                    self.reg = [0; 15];
                }
                _ => {}
            }
        }
        self.reg[ph] = (self.reg[ph] << 1 | bit as u32) & SYNC_MASK;
        let loud = self.frame.as_ref().is_none_or(|f| corr.abs() > 0.5 * f.1);
        if self.reg[ph] == SYNC && loud && self.pending.is_none_or(|(_, a, _)| corr.abs() > a) {
            let left = self.pending.map_or(14, |p| p.2);
            self.pending = Some((ph, corr.abs(), left));
        }
        if let Some((p, a, left)) = self.pending {
            self.pending = (left > 0).then(|| (p, a, left - 1));
            if left == 0 {
                self.frame = Some((p, a, Vec::new()));
            }
        }
    }
}

pub struct Rx {
    phys: Vec<Phy>,
    labels: Labels,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        Self { phys: PHYS.iter().map(|&(c, _)| Phy::new(rate, c)).collect(), labels: Labels::default() }
    }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        for (k, phy) in self.phys.iter_mut().enumerate() {
            let mut frames = Vec::new();
            phy.process(iq, &mut frames);
            for f in frames {
                // Frames that fail their check are left out: each PHY now and then syncs on the
                // other's frames.
                let Some(mut p) = zigbee::psdu(&f, &mut self.labels, &mut Thread::default()) else { continue };
                if p["crc_ok"] != true {
                    continue;
                }
                p["rate"] = json!(format!("{} kbit/s", PHYS[k].1 / 1e3));
                out.events.push(PluginEvent { source: 0, kind: "zigbee_subghz".into(), payload: p });
            }
        }
    }

    fn settings(&self) -> Value {
        crate::no_settings()
    }

    fn set_settings(&mut self, v: Value) -> sdr_core::Result<()> {
        crate::check_settings(&v)
    }
}

/// Transmitter side, for tests.
pub mod synth {
    use super::*;
    use std::f64::consts::PI;

    /// PPDU bits: preamble, SFD, PHR, the MPDU with its FCS, LSB first.
    pub fn ppdu_bits(mpdu: &[u8]) -> Vec<bool> {
        let mut b = vec![0, 0, 0, 0, 0xA7, mpdu.len() as u8 + 2];
        b.extend(mpdu);
        b.extend(zigbee::fcs(mpdu).to_le_bytes());
        b.iter().flat_map(|&x| (0..8).map(move |i| x >> i & 1 == 1)).collect()
    }

    /// Differential encoding, spreading and raised-cosine BPSK at `chip_rate`, shifted by `offset` Hz.
    pub fn bpsk(bits: &[bool], chip_rate: f64, rate: f64, offset: f64) -> Vec<Complex32> {
        let mut e = false;
        let chips: Vec<f64> = bits
            .iter()
            .flat_map(|&r| {
                e ^= r;
                CHIPS0.map(|c| if c ^ e { 1.0 } else { -1.0 })
            })
            .collect();
        let sps = rate / chip_rate;
        // Raised cosine, roll-off 1: sinc(x) cos(πx) / (1 − 4x²), 0.5 at x = ±½; 4 chips each side.
        let rc = |x: f64| {
            if (x.abs() - 0.5).abs() < 1e-9 {
                0.5
            } else {
                let s = if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) };
                s * (PI * x).cos() / (1.0 - 4.0 * x * x)
            }
        };
        let n = ((chips.len() + 4) as f64 * sps) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / sps;
                let k0 = (t - 4.0).ceil().max(0.0) as usize;
                let k1 = ((t + 4.0).floor() as usize).min(chips.len() - 1);
                let v: f64 = (k0..=k1).map(|k| chips[k] * rc(t - k as f64)).sum();
                Complex32::from_polar(v as f32, (2.0 * PI * offset * i as f64 / rate) as f32)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    /// A Zigbee frame on each PHY, with noise and a carrier offset, through the shared MAC decoder.
    #[test]
    fn round_trip_both_phys() {
        let rate = MIN_RATE;
        let mpdu = zigbee::synth::zigbee_data(0x1A62, 0x1234, 0x0000, false, 0x0006);
        for (k, (&(chip_rate, bit_rate), off)) in PHYS.iter().zip([7e3, -15e3]).enumerate() {
            let sig = bpsk(&ppdu_bits(&mpdu), chip_rate, rate, off);
            let x = crate::phy::synth::noisy(&sig, 20_000, 0.4, k as u32 + 3);
            let mut rx = Rx::new(rate);
            let mut out = ChannelOutput::default();
            for c in x.chunks(8192) {
                rx.process(c, &mut out);
            }
            assert_eq!(out.events.len(), 1, "{chip_rate}: {:?}", out.events);
            let p = &out.events[0].payload;
            assert_eq!(p["summary"], "data › 0x0000 · NWK 0x1234 › 0x0000 · On/Off");
            assert_eq!(p["rate"], format!("{} kbit/s", bit_rate / 1e3));
        }
    }

    #[test]
    fn chip_sequence() {
        let s: String = CHIPS0.iter().map(|&c| if c { '1' } else { '0' }).collect();
        assert_eq!(s, "111101011001000");
    }
}
