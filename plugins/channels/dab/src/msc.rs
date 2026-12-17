//! Main Service Channel: one sub-channel out of each CIF, time de-interleaving (EN 300 401 §12),
//! depuncturing, Viterbi and energy dispersal → logical frames. [`Encoder`] is the transmitter side.

use crate::fec::{Profile, conv_encode, pack, prbs, unpack, viterbi};
use crate::fic::Subchannel;
use std::collections::VecDeque;

/// Time-interleaving delay (in CIFs) of bit i, by i mod 16.
const DELAY: [usize; 16] = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];

pub struct Decoder {
    pub sub: Subchannel,
    profile: Profile,
    /// The sub-channel's slice of the last 16 CIFs, oldest first.
    hist: VecDeque<Vec<f32>>,
    prbs: Vec<u8>,
}

impl Decoder {
    pub fn new(sub: Subchannel) -> Option<Self> {
        let profile = sub.prot.profile()?;
        (profile.coded_len() == sub.prot.size_cu() as usize * 64).then(|| Self {
            sub,
            prbs: prbs(profile.bits),
            profile,
            hist: VecDeque::new(),
        })
    }

    /// Logical frame bytes, once 16 CIFs have been seen.
    pub fn cif(&mut self, cif: &[f32]) -> Option<Vec<u8>> {
        let (a, n) = (self.sub.start as usize * 64, self.profile.coded_len());
        let slice = cif.get(a..a + n)?;
        if self.hist.len() == 16 {
            self.hist.pop_front();
        }
        self.hist.push_back(slice.to_vec());
        if self.hist.len() < 16 {
            return None;
        }
        let soft: Vec<f32> = (0..n).map(|i| self.hist[DELAY[i % 16]][i]).collect();
        let mut bits = viterbi(&self.profile.depuncture(&soft));
        for (b, p) in bits.iter_mut().zip(&self.prbs) {
            *b ^= p;
        }
        Some(pack(&bits))
    }
}

/// Transmitter side of one sub-channel: logical frame → its CIF bits.
pub struct Encoder {
    profile: Profile,
    hist: VecDeque<Vec<u8>>,
    prbs: Vec<u8>,
}

impl Encoder {
    pub fn new(sub: &Subchannel) -> Self {
        let profile = sub.prot.profile().expect("valid protection");
        Self {
            prbs: prbs(profile.bits),
            hist: (0..16).map(|_| vec![0; profile.coded_len()]).collect(),
            profile,
        }
    }

    /// Logical frame (bit rate × 3 bytes) → the sub-channel's CIF bits.
    pub fn frame(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut bits = unpack(bytes);
        bits.resize(self.profile.bits, 0);
        for (b, p) in bits.iter_mut().zip(&self.prbs) {
            *b ^= p;
        }
        self.hist.pop_front();
        self.hist
            .push_back(self.profile.puncture(&conv_encode(&bits)));
        // c(r, i) = b(r − d(i), i): the newest is at the back.
        (0..self.profile.coded_len())
            .map(|i| self.hist[15 - DELAY[i % 16]][i])
            .collect()
    }
}
