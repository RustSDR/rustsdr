//! Main Service Channel: one sub-channel out of each CIF, time de-interleaving (EN 300 401 §12),
//! depuncturing, Viterbi and energy dispersal → logical frames. [`Encoder`] is the transmitter side.

use crate::fec::{Profile, conv_encode, crc_ok, crc16, pack, prbs, unpack, viterbi};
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

/// Largest data group collected from packets.
const MAX_GROUP: usize = 64 * 1024;

/// Packet mode (EN 300 401 §5.3.2): the packets of one address joined into MSC data groups.
/// Ported from SDRangel `modemdab/dabmsc` (GPL-3.0-or-later, © Jon Beniston, M7RCE).
// shortcut: packet-mode FEC (FIG 0/14, RS over the packets) is not applied; a damaged packet
// loses its data group until the carousel repeats it.
#[derive(Default)]
pub struct Packets {
    pub address: u16,
    group: Option<Vec<u8>>,
    continuity: Option<u8>,
}

impl Packets {
    pub fn new(address: u16) -> Self {
        Self { address, ..Default::default() }
    }

    /// One logical frame; returns the data groups it completes.
    pub fn frame(&mut self, mut d: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while d.len() >= 3 {
            let len = [24, 48, 72, 96][(d[0] >> 6) as usize];
            let Some(p) = d.get(..len) else { break };
            d = &d[len..];
            if ((p[0] as u16 & 3) << 8 | p[1] as u16) != self.address {
                continue;
            }
            if !crc_ok(p) {
                self.group = None;
                continue;
            }
            let cont = (p[0] >> 4) & 3;
            let continuous = self.continuity.is_some_and(|c| (c + 1) & 3 == cont);
            self.continuity = Some(cont);
            let (first, last) = (p[0] & 8 != 0, p[0] & 4 != 0);
            if p[2] & 0x80 != 0 {
                continue; // command packet
            }
            let useful = &p[3..3 + (p[2] as usize & 0x7F).min(len - 5)];
            if first {
                self.group = Some(useful.to_vec());
            } else if let (Some(g), true) = (&mut self.group, continuous) {
                g.extend_from_slice(useful);
            } else {
                self.group = None;
            }
            if self.group.as_ref().is_some_and(|g| g.len() > MAX_GROUP) {
                self.group = None;
            }
            if last && let Some(g) = self.group.take() {
                out.push(g);
            }
        }
        out
    }
}

/// Packets of `len` bytes (24, 48, 72 or 96) at `address` carrying `group`, for tests.
pub fn packets(address: u16, group: &[u8], len: usize, continuity: &mut u8) -> Vec<u8> {
    let parts: Vec<&[u8]> = group.chunks(len - 5).collect();
    let mut out = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let (first, last) = (i == 0, i + 1 == parts.len());
        let mut p = vec![
            ((len / 24 - 1) as u8) << 6 | (*continuity & 3) << 4 | (first as u8) << 3 | (last as u8) << 2 | (address >> 8) as u8,
            address as u8,
            part.len() as u8,
        ];
        *continuity = continuity.wrapping_add(1);
        p.extend_from_slice(part);
        p.resize(len - 2, 0);
        let c = crc16(&p);
        p.extend(c.to_be_bytes());
        out.extend(p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_join_into_data_groups() {
        let g1: Vec<u8> = (0..150u8).collect();
        let g2 = vec![7u8; 10];
        let mut c = 0;
        let mut stream = packets(0x101, &g1, 48, &mut c);
        stream.extend(packets(0x002, &g2, 24, &mut 0)); // another address
        stream.extend(packets(0x101, &g2, 24, &mut c));
        let mut p = Packets::new(0x101);
        let (a, b) = stream.split_at(96);
        let mut got = p.frame(a);
        got.extend(p.frame(b));
        assert_eq!(got, [g1.clone(), g2.clone()]);
        // A packet with a bad CRC loses its data group.
        let mut bad = packets(0x101, &g1, 48, &mut c);
        bad[50] ^= 1;
        assert!(Packets::new(0x101).frame(&bad).is_empty());
    }
}
