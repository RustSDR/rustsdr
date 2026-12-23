//! DVB-S2 base band (EN 302 307-1 §5.1–5.2) for a single transport stream in normal mode: the
//! BBHEADER with its CRC-8, user packets whose sync byte carries the CRC-8 of the packet before,
//! and BB scrambling. The framer and deframer follow leandvb (`leansdr/dvbs2.h`, `s2_framer`,
//! `s2_deframer`; © Pierre Brugere (pabr), GPL-3.0).

use sdr_ch_dvbt::fec::{Prbs15, TS};

/// CRC-8, polynomial x⁸+x⁷+x⁶+x⁴+x²+1, MSB first, start 0 (§5.1.4).
pub fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |c, &b| (0..8).fold(c ^ b, |c, _| if c & 0x80 != 0 { c << 1 ^ 0xD5 } else { c << 1 }))
}

/// BB scrambling (the same PRBS as DVB energy dispersal, restarted every frame). Its own inverse.
pub fn scramble(frame: &mut [u8]) {
    let mut p = Prbs15::new("100101010000000");
    frame.iter_mut().for_each(|b| *b ^= p.byte());
}

/// Transmit side: TS packets → BBFRAMEs (unscrambled bytes).
#[derive(Default)]
pub struct Framer {
    crc: u8,
    /// The rest of the packet the last frame cut.
    rest: Vec<u8>,
}

impl Framer {
    /// One frame of `kbch / 8` bytes, pulling packets from `next`.
    pub fn frame(&mut self, kbch: usize, next: &mut dyn FnMut() -> [u8; TS]) -> Vec<u8> {
        let len = kbch / 8;
        let dfl = (len - 10) * 8;
        let syncd = self.rest.len() * 8;
        // MATYPE-1: transport stream, single stream, constant coding, roll-off 0.35.
        let mut f = vec![0xF0, 0, (1504 >> 8) as u8, 1504u16 as u8, (dfl >> 8) as u8, dfl as u8, 0x47, (syncd >> 8) as u8, syncd as u8];
        f.push(crc8(&f));
        f.append(&mut self.rest);
        while f.len() < len {
            let p = next();
            f.push(self.crc);
            self.crc = crc8(&p[1..]);
            let take = (len - f.len()).min(TS - 1);
            f.extend_from_slice(&p[1..1 + take]);
            self.rest = p[1 + take..].to_vec();
        }
        f
    }
}

/// Receive side: descrambled BBFRAMEs → TS packets.
#[derive(Default)]
pub struct Deframer {
    /// The start of a packet the last frame cut (its first byte is the CRC of the one before).
    part: Vec<u8>,
    synced: bool,
}

impl Deframer {
    /// Whether the BBHEADER was good; calls `out` with each packet and whether its CRC held.
    pub fn push(&mut self, frame: &[u8], out: &mut dyn FnMut(&[u8; TS], bool)) -> bool {
        if frame.len() < 10 || crc8(&frame[..9]) != frame[9] {
            self.synced = false;
            return false;
        }
        let h = &frame[..10];
        let upl = u16::from_be_bytes([h[2], h[3]]) as usize;
        let dfl = u16::from_be_bytes([h[4], h[5]]) as usize;
        let syncd = u16::from_be_bytes([h[7], h[8]]) as usize;
        if h[0] >> 6 != 3 || upl != 8 * TS || !dfl.is_multiple_of(8) || !syncd.is_multiple_of(8) || 10 + dfl / 8 > frame.len() {
            // shortcut: generic streams (GSE) and other packet lengths are not read; none are used for amateur TV.
            self.synced = false;
            return true;
        }
        let data = &frame[10..10 + dfl / 8];
        let mut pos = 0;
        if !self.synced || syncd / 8 != TS - self.part.len() {
            if syncd / 8 > data.len() {
                self.synced = false;
                return true;
            }
            (pos, self.synced) = (syncd / 8, true);
            self.part.clear();
        }
        while pos + (TS - self.part.len()) < data.len() {
            let need = TS - self.part.len();
            let mut p = [0u8; TS];
            p[..self.part.len()].copy_from_slice(&self.part);
            p[self.part.len()..].copy_from_slice(&data[pos..pos + need]);
            p[0] = h[6];
            let ok = data[pos + need] == crc8(&p[1..]);
            if !ok {
                p[1] |= 0x80;
            }
            out(&p, ok);
            pos += need;
            self.part.clear();
        }
        self.part.extend_from_slice(&data[pos..]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc8_check_value() {
        // CRC-8/DVB-S2 of "123456789".
        assert_eq!(crc8(b"123456789"), 0xBC);
    }

    #[test]
    fn framer_deframer_round_trip_and_damage() {
        let pkt = |i: u64| sdr_ch_dvbt::synth::test_packet(i);
        let (mut tx, mut rx) = (Framer::default(), Deframer::default());
        let mut i = 0;
        let mut got = Vec::new();
        for kbch in [7032, 7032, 3072, 7032, 7032] {
            let mut f = tx.frame(kbch, &mut || {
                i += 1;
                pkt(i - 1)
            });
            assert_eq!(f.len(), kbch / 8);
            scramble(&mut f);
            scramble(&mut f);
            assert!(rx.push(&f, &mut |p, ok| got.push((*p, ok))));
        }
        // The first frame starts on a packet; every packet whose CRC has arrived comes out whole.
        assert!(got.len() >= 15, "{}", got.len());
        for (n, (p, ok)) in got.iter().enumerate() {
            assert!(ok, "{n}");
            assert_eq!(*p, pkt(n as u64), "{n}");
        }
        // A bad header is refused; a damaged byte fails its packet's CRC and sets the error flag.
        let mut f = tx.frame(7032, &mut || pkt(0));
        f[0] ^= 1;
        assert!(!rx.push(&f, &mut |_, _| {}));
        let mut f = tx.frame(7032, &mut || pkt(0));
        f[300] ^= 0x10;
        let mut bad = Vec::new();
        assert!(rx.push(&f, &mut |p, ok| bad.push((p[1] & 0x80 != 0, ok))));
        assert!(bad.iter().any(|&(tei, ok)| tei && !ok));
    }
}
