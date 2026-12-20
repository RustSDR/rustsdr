//! P25 Phase 1 (TIA-102.BAAA common air interface, TIA-102.AABB trunking control channel): C4FM
//! at 4800 symbols/s. Every frame starts with frame sync and the NID (NAC 12 + DUID 4 bits,
//! BCH(63,16)); a status symbol follows every 35 dibits. A voice call is an HDU (MI, ALGID, KID,
//! TGID), LDU1 (link control: talkgroup or unit, source) / LDU2 (encryption sync) pairs and a TDU
//! or TDULC. Control channels send TSDUs of 1–3 TSBKs (rate ½ trellis).
//!
//! The Hamming (10,6) and rate ½ trellis tables match SDRTrunk's `edac/Hamming10` and
//! `edac/trellis/P25_1_2_Node` (test `tables_match_sdrtrunk`); the Motorola and L3Harris TSBK
//! names are ported from SDRTrunk `module/decode/p25/phase1/message/tsbk/Opcode` (GPL-3.0-or-later,
//! © Dennis Sheirer). Control channels and a voice channel recorded off air decode with them (the
//! ignored test `real_recording`).

use crate::dmr::id3;
use crate::fec::*;
use crate::p25p2::{self, D_2V, D_4V, D_FACCH, D_FACCH_CLEAR, D_SACCH, D_SACCH_CLEAR};
use crate::{Digital, Found, Front, HANG, Jobs, Levels, RATE, Voice, air, bits_of, dibits_of, secs};

pub const SYNC: u64 = 0x5575_F5FF_77FF;
/// Data unit IDs.
pub const HDU: u8 = 0x0;
pub const TDU: u8 = 0x3;
pub const LDU1: u8 = 0x5;
pub const TSDU: u8 = 0x7;
pub const LDU2: u8 = 0xA;
pub const TDULC: u8 = 0xF;
/// ALGID of clear (unencrypted) traffic.
pub const ALGID_CLEAR: u8 = 0x80;
/// TSBK opcodes (TIA-102.AABB).
pub const GRP_V_CH_GRANT: u8 = 0x00;
pub const GRP_V_CH_GRANT_UPDT: u8 = 0x02;
pub const GRP_V_CH_GRANT_UPDT_EXP: u8 = 0x03;
pub const UU_V_CH_GRANT: u8 = 0x04;
pub const UU_V_CH_GRANT_UPDT: u8 = 0x06;
pub const U_REG_RSP: u8 = 0x2C;
pub const IDEN_UP_VU: u8 = 0x34;
pub const IDEN_UP_TDMA: u8 = 0x33;
pub const RFSS_STS_BCST: u8 = 0x3A;
pub const NET_STS_BCST: u8 = 0x3B;
pub const ADJ_STS_BCST: u8 = 0x3C;
pub const IDEN_UP: u8 = 0x3D;
/// Longest frame read: an LDU, 864 symbols with its status symbols.
const MAX_SYMS: i64 = 864;
/// A Phase 2 decode job: four timeslots from an S-ISCH (docs/specs/p25p2.md §3.3).
const P2_SYMS: i64 = 4 * p25p2::SLOT_SYMS as i64;
/// Bit offsets (status symbols removed) of an LDU's six 40-bit link control / encryption fields,
/// its nine 144-bit voice frames and the 32 low speed data bits.
pub const LDU_LC: [usize; 6] = [400, 584, 768, 952, 1136, 1320];
pub const LDU_VOICE: [usize; 9] = [112, 256, 440, 624, 808, 992, 1176, 1360, 1536];
pub const LDU_BITS: usize = 1680;
/// Status symbol we send (the receiver drops them).
const STATUS: u8 = 0b10;

/// BCH(63,16,23) generator, octal.
const BCH_G: u64 = 0o6331_1413_6723_5453;

/// Hamming (10,6,3) of the LDU link control and encryption sync words.
pub const HAMMING_10_6: Code = Code {
    k: 6,
    r: 4,
    parity: &[0b1110, 0b1101, 0b1011, 0b0111, 0b0011, 0b1100],
};

/// NID: NAC, DUID, 47 BCH parity bits and a parity bit.
pub fn nid(nac: u16, duid: u8) -> Vec<bool> {
    let mut b = bits(((nac as u64) & 0xFFF) << 4 | (duid & 15) as u64, 16);
    b.extend(bits(crc(&b, BCH_G & ((1 << 47) - 1), 47, 0), 47));
    // shortcut: the 64th bit is sent as 0 and not checked; it carries no information.
    b.push(false);
    b
}

/// The 63-bit codeword of 16 information bits (NAC ‖ DUID).
fn bch_word(info: u16) -> u64 {
    val(&nid(info >> 4, info as u8 & 15)[..63])
}

/// Nearest NID codeword (all 65536, walked in Gray-code order): (NAC, DUID) within 11 errors.
pub fn nid_decode(b: &[bool]) -> Option<(u16, u8)> {
    let w = val(&b[..63]);
    let rows: Vec<u64> = (0..16).map(|j| bch_word(1 << j)).collect();
    let (mut cw, mut best) = (0u64, (w.count_ones(), 0u64));
    for i in 1u64..1 << 16 {
        cw ^= rows[i.trailing_zeros() as usize];
        let d = (cw ^ w).count_ones();
        if d < best.0 {
            best = (d, i ^ i >> 1);
        }
    }
    (best.0 <= 11).then_some(((best.1 >> 4) as u16, (best.1 & 15) as u8))
}

/// Frame bits → dibits with a status symbol after every 35 (padded with zeros to fill the last).
pub fn with_status(b: &[bool]) -> Vec<u8> {
    let mut d = dibits_of(b);
    d.resize(d.len().div_ceil(35) * 35, 0);
    d.chunks(35)
        .flat_map(|c| c.iter().copied().chain([STATUS]))
        .collect()
}

fn without_status(d: &[u8]) -> Vec<bool> {
    d.iter()
        .enumerate()
        .filter(|(i, _)| (i + 1) % 36 != 0)
        .flat_map(|(_, &x)| [x >> 1 == 1, x & 1 == 1])
        .collect()
}

/// A whole frame: sync, NID, body.
pub fn frame(nac: u16, duid: u8, body: &[bool]) -> Vec<u8> {
    let mut b = bits(SYNC, 48);
    b.extend(nid(nac, duid));
    b.extend_from_slice(body);
    with_status(&b)
}

// ---------- Hex words: RS over GF(2^6), each symbol (or pair) in a block code ----------

pub(crate) fn hexes(b: &[bool]) -> Vec<u8> {
    b.chunks(6).map(|c| val(c) as u8).collect()
}

pub(crate) fn unhex(h: &[u8]) -> Vec<bool> {
    h.iter().flat_map(|&x| bits(x as u64, 6)).collect()
}

fn words_encode(data: &[bool], code: &Code) -> Vec<bool> {
    data.chunks(code.k)
        .flat_map(|c| bits(code.encode(val(c) as u32) as u64, code.k + code.r))
        .collect()
}

/// Data bits of each word: (as corrected by the word code, as received).
fn words_decode(b: &[bool], code: &Code) -> (Vec<bool>, Vec<bool>) {
    let (mut fixed, mut raw) = (Vec::new(), Vec::new());
    for c in b.chunks(code.k + code.r) {
        let w = val(c) as u32;
        let d = if code.r >= 12 {
            code.golay(w)
        } else {
            code.correct(w).map(|f| f >> code.r)
        };
        fixed.extend(bits(d.unwrap_or(w >> code.r) as u64, code.k));
        raw.extend(bits((w >> code.r) as u64, code.k));
    }
    (fixed, raw)
}

/// `data` → RS with `np` parity hex symbols → word code.
fn rs_encode(data: &[u8], np: usize, code: &Code) -> Vec<bool> {
    words_encode(&unhex(&rs64_encode(&hexes(&bytes_to_bits(data)), np)), code)
}

/// Inverse of [`rs_encode`]: tries the word-corrected bits, then the raw ones.
fn rs_decode(b: &[bool], np: usize, code: &Code) -> Option<Vec<u8>> {
    let (fixed, raw) = words_decode(b, code);
    [fixed, raw].into_iter().find_map(|d| {
        let mut h = hexes(&d);
        let k = h.len() - np;
        rs64_decode(&mut h, np).then(|| bits_to_bytes(&unhex(&h[..k])))
    })
}

/// HDU body: MI, MFID, ALGID, KID, TGID → RS(36,20,17) → Golay (18,6) = 648 bits.
pub fn hdu_body(mi: &[u8; 9], algid: u8, kid: u16, tgid: u16) -> Vec<bool> {
    let mut d = mi.to_vec();
    d.extend([0, algid]);
    d.extend(kid.to_be_bytes());
    d.extend(tgid.to_be_bytes());
    rs_encode(&d, 16, &GOLAY_18_6)
}

/// Link control (9 octets) → RS(24,12,13) → Hamming (10,6): the 240 bits of an LDU1.
pub fn lc_ldu(lc: &[u8; 9]) -> Vec<bool> {
    rs_encode(lc, 12, &HAMMING_10_6)
}

/// Encryption sync (MI, ALGID, KID) → RS(24,16,9) → Hamming (10,6): the 240 bits of an LDU2.
pub fn es_ldu(mi: &[u8; 9], algid: u8, kid: u16) -> Vec<bool> {
    let mut d = mi.to_vec();
    d.push(algid);
    d.extend(kid.to_be_bytes());
    rs_encode(&d, 8, &HAMMING_10_6)
}

/// TDULC body: link control → RS(24,12,13) → Golay (24,12) = 288 bits.
pub fn lc_tdulc(lc: &[u8; 9]) -> Vec<bool> {
    rs_encode(lc, 12, &GOLAY_24_12)
}

/// An LDU body (after the NID): voice frames, the 240 LC/ES bits and low speed data.
pub fn ldu_body(lc240: &[bool], voice: &[bool]) -> Vec<bool> {
    let mut b = vec![false; LDU_BITS];
    for (k, &at) in LDU_VOICE.iter().enumerate() {
        b[at..at + 144].copy_from_slice(&voice[144 * k..144 * k + 144]);
    }
    for (k, &at) in LDU_LC.iter().enumerate() {
        b[at..at + 40].copy_from_slice(&lc240[40 * k..40 * k + 40]);
    }
    b.split_off(112)
}

fn ldu_lc_bits(b: &[bool]) -> Vec<bool> {
    LDU_LC
        .iter()
        .flat_map(|&at| b[at..at + 40].to_vec())
        .collect()
}

/// Manufacturer and the name of a vendor TSBK (MFID 0x90 Motorola, 0xA4 L3Harris), as SDRTrunk's
/// `p25/phase1/message/tsbk/Opcode` names them; "" for an opcode it does not name.
fn vendor_tsbk(mfid: u8, op: u8) -> Option<(&'static str, &'static str)> {
    Some(match mfid {
        0x90 => (
            "Motorola",
            match op {
                0 => "group regroup add (patch)",
                1 => "group regroup delete",
                2 => "patch group voice grant",
                3 => "patch group voice grant update",
                4 => "extended function",
                5 => "traffic channel ID",
                6 => "queued",
                7 => "deny",
                8 => "acknowledge",
                9 => "system loading",
                10 => "emergency alarm",
                11 => "control channel base station ID",
                14 => "control channel planned shutdown",
                22 => "TDMA data channel",
                _ => "",
            },
        ),
        0xA4 => ("L3Harris", if op == 48 { "group regroup command" } else { "" }),
        _ => return None,
    })
}

// ---------- TSBK: rate ½ trellis, 49 constellation points interleaved ----------

/// Constellation point by (state = last input dibit, input dibit).
const TRELLIS: [[u8; 4]; 4] = [[0, 15, 12, 3], [4, 11, 8, 7], [13, 2, 1, 14], [9, 6, 5, 10]];

/// 10 octets (LB/P/opcode, MFID, 8 argument octets) + CRC-CCITT.
pub fn tsbk(last: bool, opcode: u8, args: [u8; 8]) -> [u8; 12] {
    let mut t = [0u8; 12];
    t[0] = (last as u8) << 7 | opcode & 0x3F;
    t[2..10].copy_from_slice(&args);
    let c = crc_ccitt(&t[..10]);
    t[10..].copy_from_slice(&c.to_be_bytes());
    t
}

pub fn tsbk_encode(t: &[u8; 12]) -> Vec<bool> {
    let mut state = 0usize;
    let pts: Vec<u8> = dibits_of(&bytes_to_bits(t))
        .into_iter()
        .chain([0])
        .map(|d| {
            let p = POINTS[TRELLIS[state][d as usize] as usize];
            state = d as usize;
            p
        })
        .collect();
    point_order().flat_map(|i| bits(pts[i] as u64, 4)).collect()
}

/// 196 received bits → the TSBK if the Viterbi path's CRC holds.
pub fn tsbk_decode(b: &[bool]) -> Option<[u8; 12]> {
    let mut rx = [0u8; 49];
    for (k, i) in point_order().enumerate() {
        rx[i] = val(&b[4 * k..4 * k + 4]) as u8;
    }
    let mut cost = [0, u32::MAX / 2, u32::MAX / 2, u32::MAX / 2];
    let mut hist = Vec::with_capacity(49);
    for &r in &rx {
        let mut next = [u32::MAX; 4];
        let mut from = [0u8; 4];
        for (s, &c) in cost.iter().enumerate() {
            for (u, n) in next.iter_mut().enumerate() {
                let m = c + (POINTS[TRELLIS[s][u] as usize] ^ r).count_ones();
                if m < *n {
                    *n = m;
                    from[u] = s as u8;
                }
            }
        }
        cost = next;
        hist.push(from);
    }
    // The flush dibit ends the path in state 0.
    let (mut s, mut d) = (0usize, [0u8; 49]);
    for i in (0..49).rev() {
        d[i] = s as u8;
        s = hist[i][s] as usize;
    }
    let b: Vec<bool> = d[..48]
        .iter()
        .flat_map(|&x| [x >> 1 == 1, x & 1 == 1])
        .collect();
    let t: [u8; 12] = bits_to_bytes(&b).try_into().ok()?;
    (crc_ccitt(&t[..10]).to_be_bytes() == t[10..]).then_some(t)
}

// ---------- Receiver ----------

pub fn algorithm(algid: u8) -> String {
    match algid {
        0x81 => "DES-OFB".into(),
        0x83 => "Triple DES".into(),
        0x84 => "AES-256".into(),
        0x89 => "AES-128".into(),
        0xAA => "ADP (RC4)".into(),
        a => format!("ALGID {a:02X}"),
    }
}

struct Call {
    group: bool,
    src: u32,
    dst: u32,
    encrypted: bool,
    /// ALGID and KID once heard.
    key: Option<(u8, u16)>,
    emergency: bool,
    start: i64,
    last: i64,
}

/// A channel plan: base, spacing, uplink offset (Hz), TDMA channel type.
type Plan = (f64, f64, f64, Option<u8>);

#[derive(Default)]
pub struct P25 {
    jobs: Jobs,
    nac: Option<u16>,
    call: Option<Call>,
    /// Phase 2 traffic, one call per LCH (index 0 = slot 1, index 1 = slot 2).
    p2: [Option<Call>; 2],
    /// Phase 2 decodes (on the 6000 Bd front end) and where the last decoded burst started.
    p2_jobs: Jobs,
    p2_last: Option<i64>,
    /// Phase 2 scrambling seed (WACN ‖ SYSID ‖ NAC) and its sequence.
    seed: Option<u64>,
    seq: Option<(u64, Vec<bool>)>,
    /// Per LCH: 4Vs since the last 2V and the ESS-B hexbits they carried.
    ess: [(usize, [u8; 16]); 2],
    /// ALGID/KID from an HDU or LDU2 not yet tied to a call, and when.
    key: Option<(u8, u16, i64)>,
    /// Channel plans of this site by identifier: (base, spacing, uplink offset) in Hz, and the
    /// IDEN_UP_TDMA channel type (`None` for an FDMA plan).
    idens: [Option<Plan>; 16],
    /// WACN and system from NET_STS_BCST, RFSS and site from RFSS_STS_BCST.
    net: Option<(u32, u16)>,
    rfss: Option<(u8, u8)>,
    /// Grants whose identifier had no channel plan yet (resolved when the IDEN_UP comes).
    unresolved: Vec<Digital>,
    /// Control messages reported lately (they repeat every second or so).
    seen: Vec<(String, i64)>,
    pub voice: Vec<Voice>,
}

/// Carriers' slots of a channel plan: FDMA plans and TDMA types 0–2 have one, type 4 four.
// shortcut: reserved types 6–15 are taken as two slots (one reference; the other has none).
fn slots(tdma: Option<u8>) -> u32 {
    match tdma {
        None | Some(0..=2) => 1,
        Some(4) => 4,
        _ => 2,
    }
}

impl P25 {
    pub fn on_sync(&mut self, f: &Front, s: &Found) {
        // Sync id 0 is Phase 1 (4800 Bd); 1 and 2 are the Phase 2 S-ISCH, upright and inverted.
        if s.id == 0 {
            self.jobs.add(f, s, s.start, MAX_SYMS);
        } else {
            self.p2_jobs.add(f, s, s.start, P2_SYMS);
        }
    }

    pub fn tick(&mut self, f: &Front, out: &mut Vec<Digital>) {
        for (s, _, lv) in self.jobs.due(f) {
            self.frame(f, s, &lv, out);
        }
        let now = f.now();
        if now % 480 == 0 {
            if self.call.as_ref().is_some_and(|c| now - c.last > HANG) {
                self.end(out);
            }
            for sl in 0..2 {
                if self.p2[sl].as_ref().is_some_and(|c| now - c.last > HANG) {
                    self.p2_end(sl, out);
                }
            }
        }
    }

    /// The Phase 2 jobs whose samples are in (`f` is the 6000 Bd front end).
    pub fn tick_p2(&mut self, f: &Front, out: &mut Vec<Digital>) {
        for (s, id, lv) in self.p2_jobs.due(f) {
            self.phase2(f, s, id == 2, &lv, out);
        }
    }

    /// The Phase 2 scrambling seed, e.g. from the grant that tuned this receiver.
    pub fn set_seed(&mut self, seed: u64) {
        self.seed = Some(seed);
        self.nac = Some(seed as u16 & 0xFFF);
    }

    fn ev(&self, kind: &str) -> Digital {
        let mut d = Digital {
            protocol: "P25".into(),
            kind: kind.into(),
            nac: self.nac,
            ..Default::default()
        };
        if let Some(c) = &self.call {
            d.call = if c.group { "group" } else { "private" }.into();
            (d.src, d.dst, d.encrypted) = (c.src, c.dst, c.encrypted);
            d.duration_s = Some(secs(c.last - c.start) + 0.18);
            let mut info: Vec<String> = Vec::new();
            if c.emergency {
                info.push("emergency".into());
            }
            if let Some((a, k)) = c.key {
                info.push(format!("{} key {k:04X}", algorithm(a)));
            }
            d.info = (!info.is_empty()).then(|| info.join(" · "));
        }
        d
    }

    fn end(&mut self, out: &mut Vec<Digital>) {
        if self.call.is_some() {
            out.push(self.ev("voice_end"));
        }
        self.call = None;
    }

    /// A Phase 2 event for LCH `sl` (0 = slot 1, 1 = slot 2).
    fn p2_ev(&self, sl: usize, kind: &str) -> Digital {
        let mut info = vec![match self.seed.or(self.p2_seed()) {
            Some(_) => "Phase 2".to_string(),
            None => "Phase 2 (scrambling parameters unknown)".into(),
        }];
        let mut d = Digital {
            protocol: "P25".into(),
            kind: kind.into(),
            nac: self.nac,
            slot: Some(sl as u8 + 1),
            ..Default::default()
        };
        if let Some(c) = &self.p2[sl] {
            d.call = if c.group { "group" } else { "private" }.into();
            (d.src, d.dst, d.encrypted, d.emergency) = (c.src, c.dst, c.encrypted, c.emergency);
            d.duration_s = Some(secs(c.last - c.start) + 0.36);
            if c.emergency {
                info.push("emergency".into());
            }
            if let Some((a, k)) = c.key {
                info.push(format!("{} key {k:04X}", algorithm(a)));
            }
        }
        d.info = Some(info.join(" · "));
        d
    }

    fn p2_end(&mut self, sl: usize, out: &mut Vec<Digital>) {
        if self.p2[sl].is_some() {
            out.push(self.p2_ev(sl, "voice_end"));
            self.p2[sl] = None;
        }
    }

    /// A call heard on LCH `sl` (MAC_PTT, or a voice channel user message joining late): new,
    /// or a refresh of the one in progress (a source of 0 keeps the known one).
    #[allow(clippy::too_many_arguments)]
    fn p2_call(
        &mut self,
        s: i64,
        sl: usize,
        group: bool,
        src: u32,
        dst: u32,
        key: Option<(u8, u16)>,
        encrypted: bool,
        emergency: bool,
        out: &mut Vec<Digital>,
    ) {
        let encrypted = encrypted || key.is_some();
        if let Some(c) = &mut self.p2[sl]
            && (c.group, c.dst) == (group, dst)
            && (src == 0 || c.src == src)
        {
            c.last = s;
            // Never back to clear within a call.
            if encrypted && !c.encrypted || key.is_some() && c.key.is_none() {
                (c.encrypted, c.key) = (true, c.key.or(key));
                out.push(self.p2_ev(sl, "voice"));
            }
            return;
        }
        self.p2_end(sl, out);
        self.p2[sl] = Some(Call {
            group,
            src,
            dst,
            encrypted,
            key,
            emergency,
            start: s,
            last: s,
        });
        out.push(self.p2_ev(sl, "voice_start"));
    }

    /// Four timeslots from an S-ISCH at `s`: the first I-ISCH numbers them (§3.3); bursts already
    /// decoded by the job of an earlier S-ISCH are skipped.
    fn phase2(&mut self, f: &Front, s: i64, inverted: bool, lv: &Levels, out: &mut Vec<Digital>) {
        let Some(mut d) = f.dibits(s, P2_SYMS as usize, lv) else {
            return;
        };
        if inverted {
            d.iter_mut().for_each(|x| *x ^= 0b10);
        }
        let b = bits_of(&d);
        let Some((ji, ts)) = (1..4).find_map(|j| {
            let i = p25p2::isch_decode(val(&b[360 * j..360 * j + 40]))?;
            Some((j, p25p2::isch_slot(i)))
        }) else {
            return;
        };
        for j in 0..4 {
            let at = s + (180 * j as i64 + 20) * f.sps;
            if self.p2_last.is_some_and(|l| at < l + 90 * f.sps) {
                continue;
            }
            self.p2_last = Some(at);
            let burst = &b[360 * j + 40..360 * j + 360];
            self.burst(at, (ts + 12 + j - ji) % 12, burst, out);
        }
    }

    /// The scrambling sequence: the seed given or heard on the traffic channel, else the one of
    /// the control channel this receiver was on (single-receiver following).
    fn sequence(&mut self) -> Option<&[bool]> {
        let seed = self.seed.or(self.p2_seed())?;
        if self.seq.as_ref().is_none_or(|q| q.0 != seed) {
            self.seq = Some((seed, p25p2::sequence(seed)));
        }
        self.seq.as_ref().map(|q| q.1.as_slice())
    }

    /// One burst in timeslot `ts`: classified by its DUID, descrambled if the DUID says so.
    fn burst(&mut self, s: i64, ts: usize, raw: &[bool], out: &mut Vec<Digital>) {
        // Timeslots 10 and 11 (the SACCHs) are swapped.
        let sl = match ts {
            10 => 1,
            11 => 0,
            t => t % 2,
        };
        let Some(duid) = p25p2::duid_decode(raw) else {
            return;
        };
        let mut b = raw.to_vec();
        if p25p2::scrambled(duid) {
            // Without WACN/SYSID/NAC only the unscrambled channels decode (until MAC 0x7B).
            let Some(seq) = self.sequence() else {
                return;
            };
            p25p2::descramble(&mut b, seq, ts);
        }
        match duid {
            D_4V | D_2V => self.p2_voice(s, sl, duid == D_4V, &b, out),
            D_SACCH | D_SACCH_CLEAR | D_FACCH | D_FACCH_CLEAR => {
                let facch = matches!(duid, D_FACCH | D_FACCH_CLEAR);
                if let Some(pdu) = p25p2::mac_decode(&b, facch) {
                    self.mac(s, sl, &pdu, out);
                }
            }
            // DATCH, LCCH (TDMA control) and reserved DUIDs are out of scope.
            _ => {}
        }
    }

    /// 4V / 2V: the AMBE+2 frames of LCH `sl`'s call, and its ESS once a 4V ×4 + 2V run is in.
    fn p2_voice(&mut self, s: i64, sl: usize, four: bool, b: &[bool], out: &mut Vec<Digital>) {
        // shortcut: voice before the call is named (MAC_PTT, or MAC_ACTIVE within a superframe
        // on late entry) is dropped, so an encrypted call never leaks a frame as clear.
        let Some(c) = &mut self.p2[sl] else {
            return;
        };
        c.last = s;
        let encrypted = c.encrypted;
        for &at in &p25p2::VOICE_AT[..if four { 4 } else { 2 }] {
            self.voice.push(Voice {
                protocol: "P25",
                slot: sl as u8 + 1,
                frame: air(&b[at..at + 72]),
                encrypted,
            });
        }
        let (n, ess) = &mut self.ess[sl];
        if four {
            if *n < 4 {
                ess[4 * *n..4 * *n + 4].copy_from_slice(&p25p2::ess_of(b, true));
            }
            *n += 1;
            return;
        }
        // shortcut: the 4Vs are numbered by counting from the last 2V or MAC_PTT, not from the
        // MAC_PTT offset; an incomplete run is skipped.
        let full = std::mem::take(n) == 4;
        let word = [&ess[..], &p25p2::ess_of(b, false)].concat();
        if full
            && let Some((algid, kid)) = p25p2::ess_decode(&word)
            && algid != ALGID_CLEAR
            && let Some(c) = &self.p2[sl]
        {
            let (group, src, dst) = (c.group, c.src, c.dst);
            self.p2_call(s, sl, group, src, dst, Some((algid, kid)), true, false, out);
        }
    }

    /// A FACCH or SACCH MAC PDU of LCH `sl` (§8).
    fn mac(&mut self, s: i64, sl: usize, pdu: &[u8], out: &mut Vec<Digital>) {
        if pdu[0] & 1 == 1 {
            let mut d = self.p2_ev(sl, "control");
            d.info = Some("Phase 2 protected MAC".into());
            self.report(s, d, out);
            return;
        }
        let u16at = |i: usize| u16::from_be_bytes([pdu[i], pdu[i + 1]]);
        match pdu[0] >> 5 {
            p25p2::MAC_PTT => {
                let (algid, kid) = (pdu[10], u16at(11));
                let key = (algid != ALGID_CLEAR).then_some((algid, kid));
                self.ess[sl].0 = 0;
                let (src, dst) = (id3(&pdu[13..16]), u16at(16) as u32);
                self.p2_call(s, sl, true, src, dst, key, false, false, out);
            }
            p25p2::MAC_END_PTT => self.p2_end(sl, out),
            typ @ (p25p2::MAC_IDLE | p25p2::MAC_ACTIVE | p25p2::MAC_HANGTIME) => {
                // Idle: no call on this LCH; hangtime: the call is over, the channel held.
                if typ != p25p2::MAC_ACTIVE {
                    self.p2_end(sl, out);
                }
                let mut i = 1;
                while i < pdu.len() && pdu[i] != 0 {
                    let Some(n) = p25p2::mac_len(&pdu[i..]).filter(|n| i + n <= pdu.len()) else {
                        break;
                    };
                    self.mac_message(s, sl, &pdu[i..i + n], out);
                    i += n;
                }
            }
            _ => {}
        }
    }

    /// One MAC message (§8.5); the Phase-1-derived ones go through [`P25::tsbk`].
    fn mac_message(&mut self, s: i64, sl: usize, m: &[u8], out: &mut Vec<Digital>) {
        let u16at = |i: usize| u16::from_be_bytes([m[i], m[i + 1]]);
        let (enc, emer) = (m[1] & 0x40 != 0, m[1] & 0x80 != 0);
        match m[0] {
            0x01 | 0x21 => {
                let (dst, src) = (u16at(2) as u32, id3(&m[4..7]));
                self.p2_call(s, sl, true, src, dst, None, enc, emer, out);
            }
            0x02 | 0x22 => {
                let (dst, src) = (id3(&m[2..5]), id3(&m[5..8]));
                self.p2_call(s, sl, false, src, dst, None, enc, emer, out);
            }
            0x05 => (0..3).for_each(|k| {
                let e = 1 + 5 * k;
                self.grant_update(s, m[e], u16at(e + 1), u16at(e + 3), out);
            }),
            0x25 => (0..2).for_each(|k| {
                let e = 1 + 7 * k;
                self.grant_update(s, m[e], u16at(e + 3), u16at(e + 5), out);
            }),
            0xC3 => self.grant_update(s, m[1], u16at(4), u16at(6), out),
            0x42 => {
                self.grant_update(s, 0, u16at(1), u16at(3), out);
                self.grant_update(s, 0, u16at(5), u16at(7), out);
            }
            0x31 => {
                let mut d = self.p2_ev(sl, "release");
                (d.trunk, d.system) = (Some("p25".into()), self.system());
                out.push(d);
                self.p2_end(sl, out);
            }
            0x7B => {
                let f = |at, n| crate::trunk_dmr::field(m, at, n);
                let (wacn, sysid, nac) = (f(16, 20), f(36, 12), f(76, 12));
                self.net = Some((wacn as u32, sysid as u16));
                self.set_seed(wacn << 24 | sysid << 12 | nac);
            }
            op @ (0x40 | 0x44 | 0x46 | 0x73 | 0x74 | 0x7D) => {
                // Abbreviated: the TSBK without its MFID octet.
                let mut t = [0u8; 12];
                t[0] = op & 0x3F;
                t[2..10].copy_from_slice(&m[1..9]);
                self.tsbk(s, &t, out);
            }
            _ => {}
        }
    }

    /// A talkgroup active on (downlink) channel `ch`, as TSBK GRP_V_CH_GRANT_UPDT_EXP.
    fn grant_update(&mut self, s: i64, so: u8, ch: u16, group: u16, out: &mut Vec<Digital>) {
        if group == 0 {
            return;
        }
        let mut t = [0u8; 12];
        t[0] = GRP_V_CH_GRANT_UPDT_EXP;
        t[2] = so;
        t[4..6].copy_from_slice(&ch.to_be_bytes());
        t[8..10].copy_from_slice(&group.to_be_bytes());
        self.tsbk(s, &t, out);
    }

    /// The control channel's Phase 2 scrambling seed: WACN ‖ SYSID ‖ NAC.
    fn p2_seed(&self) -> Option<u64> {
        let (wacn, sys) = self.net?;
        Some((wacn as u64) << 24 | (sys as u64) << 12 | self.nac? as u64)
    }

    /// A grant on a TDMA channel plan: its slot and label. Channel type 3 (two-slot H-DQPSK) is
    /// followed, with the scrambling seed; type 1 is a Phase 1 channel; any other type keeps no
    /// frequency, so the grant is shown but not tuned (§10.1).
    fn mark_phase2(&self, d: &mut Digital) {
        if d.kind != "grant" {
            return;
        }
        let Some(ch) = d.channel else {
            return;
        };
        let Some((.., Some(ty))) = self.idens[(ch >> 12) as usize] else {
            return;
        };
        d.slot = self.tdma_slot(ch);
        let label = match ty {
            1 => return,
            3 => {
                d.p25_seed = self.p2_seed();
                "Phase 2".to_string()
            }
            5 => "H-D8PSK (not supported)".into(),
            t => format!("Phase 2 channel type {t} (not followed)"),
        };
        if ty != 3 {
            d.freq_hz = None;
        }
        if let Some(i) = &d.info
            && !i.contains(&label)
        {
            d.info = Some(format!("{i} · {label}"));
        }
    }

    /// The slot (LCH + 1) a channel on a TDMA plan addresses, or `None` for one slot per carrier.
    fn tdma_slot(&self, ch: u16) -> Option<u8> {
        let n = slots(self.idens[(ch >> 12) as usize]?.3);
        (n > 1).then(|| ((ch & 0xFFF) as u32 % n) as u8 + 1)
    }

    fn frame(&mut self, f: &Front, s: i64, lv: &Levels, out: &mut Vec<Digital>) {
        let Some(d) = f.dibits(s, MAX_SYMS as usize, lv) else {
            return;
        };
        let b = without_status(&d);
        let Some((nac, duid)) = nid_decode(&b[48..112]) else {
            return;
        };
        self.nac = Some(nac);
        if matches!(duid, LDU1 | LDU2)
            && let Some(c) = &mut self.call
        {
            c.last = s;
        }
        match duid {
            HDU => {
                if let Some(h) = rs_decode(&b[112..760], 16, &GOLAY_18_6) {
                    self.end(out);
                    self.key = Some((h[10], u16::from_be_bytes([h[11], h[12]]), s));
                }
            }
            LDU1 => {
                if let Some(lc) = rs_decode(&ldu_lc_bits(&b), 12, &HAMMING_10_6) {
                    self.link_control(s, &lc, out);
                }
            }
            LDU2 => {
                if let Some(es) = rs_decode(&ldu_lc_bits(&b), 8, &HAMMING_10_6) {
                    self.encryption_sync(s, es[9], u16::from_be_bytes([es[10], es[11]]), out);
                }
            }
            TDULC => {
                if let Some(lc) = rs_decode(&b[112..400], 12, &GOLAY_24_12)
                    && lc[0] & 0x3F == 0x0F
                {
                    let mut d = self.ev("release");
                    (d.trunk, d.system) = (Some("p25".into()), self.system());
                    d.info = Some("call termination".into());
                    out.push(d);
                }
                self.end(out);
            }
            TDU => self.end(out),
            TSDU => {
                for k in 0..3 {
                    let at = 112 + 196 * k;
                    let Some(t) = tsbk_decode(&b[at..at + 196]) else {
                        break;
                    };
                    self.tsbk(s, &t, out);
                    if t[0] & 0x80 != 0 {
                        break;
                    }
                }
            }
            _ => {}
        }
        // Nine IMBE frames per LDU, once the call (and whether it is encrypted) is known.
        if matches!(duid, LDU1 | LDU2)
            && let Some(c) = &self.call
        {
            for at in LDU_VOICE {
                self.voice.push(Voice {
                    protocol: "P25",
                    slot: 0,
                    frame: air(&b[at..at + 144]),
                    encrypted: c.encrypted,
                });
            }
        }
    }

    fn link_control(&mut self, s: i64, lc: &[u8], out: &mut Vec<Digital>) {
        // Protected (encrypted) link control carries nothing readable.
        if lc[0] & 0x80 != 0 {
            return;
        }
        let (group, dst, src) = match lc[0] & 0x3F {
            // Group voice channel update: other talkgroups active elsewhere (as TSBK 0x02).
            0x02 => {
                let mut t = [0u8; 12];
                t[0] = GRP_V_CH_GRANT_UPDT;
                t[2..10].copy_from_slice(&lc[1..9]);
                self.tsbk(s, &t, out);
                return;
            }
            0x00 => (
                true,
                u16::from_be_bytes([lc[4], lc[5]]) as u32,
                id3(&lc[6..9]),
            ),
            0x03 => (false, id3(&lc[3..6]), id3(&lc[6..9])),
            _ => return,
        };
        if self
            .call
            .as_ref()
            .is_some_and(|c| (c.group, c.src, c.dst) == (group, src, dst))
        {
            return;
        }
        self.end(out);
        let key = self
            .key
            .take()
            .filter(|k| s - k.2 < HANG && k.0 != ALGID_CLEAR)
            .map(|k| (k.0, k.1));
        self.call = Some(Call {
            group,
            src,
            dst,
            // Service options: emergency, protected (encrypted).
            encrypted: lc[2] & 0x40 != 0 || key.is_some(),
            emergency: lc[2] & 0x80 != 0,
            key,
            start: s,
            last: s,
        });
        out.push(self.ev("voice_start"));
    }

    fn encryption_sync(&mut self, s: i64, algid: u8, kid: u16, out: &mut Vec<Digital>) {
        if algid == ALGID_CLEAR {
            return;
        }
        match &mut self.call {
            Some(c) if c.key.is_none() => {
                c.key = Some((algid, kid));
                c.encrypted = true;
                out.push(self.ev("voice"));
            }
            Some(_) => {}
            None => self.key = Some((algid, kid, s)),
        }
    }

    fn freq(&self, ch: u16) -> Option<f64> {
        let (base, spacing, _, tdma) = self.idens[(ch >> 12) as usize]?;
        // TDMA: the slots of a carrier are consecutive channel numbers.
        let carrier = (ch & 0xFFF) as u32 / slots(tdma);
        Some(base + carrier as f64 * spacing)
    }

    /// "P25 BEE00-3A1 1/4": WACN-system, RFSS/site.
    fn system(&self) -> Option<String> {
        let (wacn, sys) = self.net?;
        Some(match self.rfss {
            Some((r, st)) => format!("P25 {wacn:05X}-{sys:03X} {r}/{st}"),
            None => format!("P25 {wacn:05X}-{sys:03X}"),
        })
    }

    fn channel(&self, ch: u16) -> String {
        match self.freq(ch) {
            Some(f) => format!("{:.5} MHz", f / 1e6),
            None => format!("channel {}-{}", ch >> 12, ch & 0xFFF),
        }
    }

    fn tsbk(&mut self, s: i64, t: &[u8; 12], out: &mut Vec<Digital>) {
        if t[1] != 0 {
            // Manufacturer TSBKs, named as SDRTrunk's `tsbk/{motorola,harris}` classes name them.
            // shortcut: only named, their fields (patch groups, base station ID) are not read; add
            // them when a capture with them is available.
            let (op, name) = (t[0] & 0x3F, vendor_tsbk(t[1], t[0] & 0x3F));
            let Some((maker, name)) = name else { return };
            let d = Digital {
                protocol: "P25".into(),
                kind: "control".into(),
                nac: self.nac,
                info: Some(match name {
                    "" => format!("{maker} TSBK opcode {op}"),
                    n => format!("{maker}: {n}"),
                }),
                ..Default::default()
            };
            self.report(s, d, out);
            return;
        }
        let a = &t[2..10];
        let u16at = |i: usize| u16::from_be_bytes([a[i], a[i + 1]]);
        let sysid = |i: usize| (a[i] as u16 & 0xF) << 8 | a[i + 1] as u16;
        let mut d = Digital {
            protocol: "P25".into(),
            kind: "control".into(),
            nac: self.nac,
            ..Default::default()
        };
        // Service options: emergency, encrypted.
        let opts =
            |d: &mut Digital, o: u8| (d.emergency, d.encrypted) = (o & 0x80 != 0, o & 0x40 != 0);
        let mut second = None;
        let info = match t[0] & 0x3F {
            GRP_V_CH_GRANT => {
                (d.call, d.dst, d.src) = ("group".into(), u16at(3) as u32, id3(&a[5..8]));
                opts(&mut d, a[0]);
                let ch = self.on_channel(&mut d, u16at(1));
                format!("group voice grant: TG {} from {} on {ch}", d.dst, d.src)
            }
            GRP_V_CH_GRANT_UPDT => {
                (d.call, d.dst) = ("group".into(), u16at(2) as u32);
                // The second half may repeat the first.
                if (u16at(4), u16at(6)) != (u16at(0), u16at(2)) {
                    let mut b = d.clone();
                    b.dst = u16at(6) as u32;
                    let ch = self.on_channel(&mut b, u16at(4));
                    b.info = Some(format!("grant update: TG {} on {ch}", b.dst));
                    second = Some(b);
                }
                let ch = self.on_channel(&mut d, u16at(0));
                format!("grant update: TG {} on {ch}", d.dst)
            }
            GRP_V_CH_GRANT_UPDT_EXP => {
                (d.call, d.dst) = ("group".into(), u16at(6) as u32);
                opts(&mut d, a[0]);
                let ch = self.on_channel(&mut d, u16at(2));
                format!("grant update: TG {} on {ch}", d.dst)
            }
            op @ (UU_V_CH_GRANT | UU_V_CH_GRANT_UPDT) => {
                (d.call, d.dst, d.src) = ("private".into(), id3(&a[2..5]), id3(&a[5..8]));
                let ch = self.on_channel(&mut d, u16at(0));
                let what = if op == UU_V_CH_GRANT {
                    "grant"
                } else {
                    "grant update"
                };
                format!("unit-to-unit {what}: {} to {} on {ch}", d.src, d.dst)
            }
            U_REG_RSP => {
                let rv = ["accepted", "failed", "denied", "refused"][(a[0] >> 4 & 3) as usize];
                d.src = id3(&a[2..5]);
                format!(
                    "registration {rv}: unit {} (system {:03X})",
                    d.src,
                    sysid(0)
                )
            }
            RFSS_STS_BCST => {
                let (sys, rfss, site) = (sysid(1), a[3], a[4]);
                if self
                    .rfss
                    .replace((rfss, site))
                    .is_some_and(|r| r != (rfss, site))
                {
                    // Another site: its channel plans may differ.
                    self.idens = Default::default();
                }
                d.kind = "site".into();
                let ch = self.on_channel(&mut d, u16at(5));
                format!("RFSS status: system {sys:03X} RFSS {rfss} site {site}, control on {ch}")
            }
            NET_STS_BCST => {
                let wacn = (a[1] as u32) << 12 | (a[2] as u32) << 4 | (a[3] >> 4) as u32;
                self.net = Some((wacn, sysid(3)));
                d.kind = "site".into();
                let ch = self.on_channel(&mut d, u16at(5));
                format!(
                    "network status: WACN {wacn:05X} system {:03X}, control on {ch}",
                    sysid(3)
                )
            }
            ADJ_STS_BCST => {
                let ch = self.on_channel(&mut d, u16at(5));
                let (sys, rfss, site) = (sysid(1), a[3], a[4]);
                format!("adjacent site: system {sys:03X} RFSS {rfss} site {site} on {ch}")
            }
            op @ (IDEN_UP | IDEN_UP_VU | IDEN_UP_TDMA) => {
                let iden = a[0] >> 4;
                let f = |at, n| crate::trunk_dmr::field(t, at, n);
                let spacing = f(38, 10) as f64 * 125.0;
                let base = f(48, 32) as f64 * 5.0;
                // IDEN_UP_VU and IDEN_UP_TDMA share the offset layout (in units of the spacing);
                // plain IDEN_UP gives the offset in 250 kHz steps.
                let (sign, off) = if op == IDEN_UP {
                    (f(29, 1), f(30, 8) as f64 * 250e3)
                } else {
                    (f(24, 1), f(25, 13) as f64 * spacing)
                };
                let offset = if sign == 1 { off } else { -off };
                let tdma = (op == IDEN_UP_TDMA).then(|| f(20, 4) as u8);
                self.idens[iden as usize] = Some((base, spacing, offset, tdma));
                d.kind = "site".into();
                let kind = match tdma {
                    Some(t) => format!(" (TDMA, channel type {t})"),
                    None if op == IDEN_UP_VU => " (VHF/UHF)".into(),
                    None => String::new(),
                };
                let up = if off == 0.0 {
                    String::new()
                } else {
                    format!(", uplink {offset:+.3} MHz", offset = offset / 1e6)
                };
                format!(
                    "channel plan {iden}{kind}: base {:.5} MHz, spacing {:.2} kHz{up}",
                    base / 1e6,
                    spacing / 1e3
                )
            }
            _ => return,
        };
        d.info = Some(info);
        let iden = matches!(t[0] & 0x3F, IDEN_UP | IDEN_UP_VU | IDEN_UP_TDMA);
        for mut d in [Some(d), second].into_iter().flatten() {
            if d.channel.is_some() && matches!(d.call.as_str(), "group" | "private") {
                d.kind = "grant".into();
            }
            if matches!(d.kind.as_str(), "grant" | "site") {
                (d.trunk, d.system) = (Some("p25".into()), self.system());
            }
            self.mark_phase2(&mut d);
            if d.kind == "grant" && d.channel.and_then(|c| self.freq(c)).is_none() {
                self.unresolved.retain(|u| u.info != d.info);
                self.unresolved.truncate(15);
                self.unresolved.push(d.clone());
            }
            self.report(s, d, out);
        }
        // Grants waiting for this channel plan.
        if iden {
            for mut g in std::mem::take(&mut self.unresolved) {
                match g.channel.and_then(|c| self.freq(c)) {
                    Some(hz) => {
                        g.freq_hz = Some(hz);
                        g.info = g.info.map(|i| {
                            i.replace(
                                &self.channel_unplanned(g.channel.unwrap()),
                                &self.channel(g.channel.unwrap()),
                            )
                        });
                        self.mark_phase2(&mut g);
                        self.report(s, g, out);
                    }
                    None => self.unresolved.push(g),
                }
            }
        }
    }

    /// Sets the event's channel and frequency; the channel in words.
    fn on_channel(&self, d: &mut Digital, ch: u16) -> String {
        d.channel = Some(ch);
        d.freq_hz = self.freq(ch);
        self.channel(ch)
    }

    fn channel_unplanned(&self, ch: u16) -> String {
        format!("channel {}-{}", ch >> 12, ch & 0xFFF)
    }

    /// Control messages repeat every second or so: each is reported once per 10 s.
    fn report(&mut self, s: i64, d: Digital, out: &mut Vec<Digital>) {
        let key = d.info.clone().unwrap_or_default();
        self.seen.retain(|(_, t)| s - t < 10 * RATE as i64);
        if !self.seen.iter().any(|(k, _)| *k == key) {
            self.seen.push((key, s));
            out.push(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SDRTrunk `Hamming10.CHECKSUMS` and `P25_1_2_Node.TRANSITION_MATRIX` (GPL-3.0-or-later,
    /// © Dennis Sheirer): the parity of each data bit and the transmitted 4-bit value by
    /// [state][input dibit].
    #[test]
    fn tables_match_sdrtrunk() {
        assert_eq!(HAMMING_10_6.parity, [0xE, 0xD, 0xB, 0x7, 0x3, 0xC]);
        let sdrtrunk = [[2, 12, 1, 15], [14, 0, 13, 3], [9, 7, 10, 4], [5, 11, 6, 8]];
        for (s, row) in sdrtrunk.iter().enumerate() {
            for (u, &v) in row.iter().enumerate() {
                assert_eq!(POINTS[TRELLIS[s][u] as usize], v);
            }
        }
    }

    /// The rate ½ encoder test of kchmck/p25.rs `coding/trellis.rs` (MIT, © Mick Koch): input
    /// dibits and the two dibits sent for each.
    #[test]
    fn trellis_vector_from_p25rs() {
        let mut state = 0;
        for (u, want) in [(0, 0b0010), (0, 0b0010), (1, 0b1100), (1, 0b0000), (2, 0b1101), (2, 0b1010), (3, 0b0100), (3, 0b1000)] {
            assert_eq!(POINTS[TRELLIS[state][u] as usize], want, "input {u}");
            state = u;
        }
    }

    #[test]
    fn vendor_tsbks_are_named_once() {
        let mut p = P25::default();
        let mut out = Vec::new();
        let mut t = tsbk(true, 9, [0; 8]);
        t[1] = 0x90;
        p.tsbk(0, &t, &mut out);
        p.tsbk(1, &t, &mut out);
        t[1] = 0x55;
        p.tsbk(2, &t, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].info.as_deref(), Some("Motorola: system loading"));
    }

    #[test]
    fn bch_nid_has_distance_23_and_corrects_11() {
        let rows: Vec<u64> = (0..16).map(|j| bch_word(1 << j)).collect();
        let (mut cw, mut min) = (0u64, 64);
        for i in 1u64..1 << 16 {
            cw ^= rows[i.trailing_zeros() as usize];
            min = min.min(cw.count_ones());
        }
        assert_eq!(min, 23);
        let mut b = nid(0x293, LDU1);
        for i in [0, 5, 9, 17, 22, 30, 41, 50, 55, 60, 62] {
            b[i] ^= true;
        }
        assert_eq!(nid_decode(&b), Some((0x293, LDU1)));
    }

    #[test]
    fn status_symbols_every_36th() {
        let b: Vec<bool> = (0..140).map(|i| i % 3 == 0).collect();
        let d = with_status(&b);
        assert_eq!(d.len(), 72);
        assert_eq!((d[35], d[71]), (STATUS, STATUS));
        assert_eq!(without_status(&d), b);
    }

    #[test]
    fn header_lc_es_round_trip_with_errors() {
        assert_eq!(
            (1..64u32)
                .map(|d| HAMMING_10_6.encode(d).count_ones())
                .min(),
            Some(3)
        );
        let mi = [1, 2, 3, 4, 5, 6, 7, 8, 9];
        let mut h = hdu_body(&mi, 0x84, 0x1234, 0x0101);
        assert_eq!(h.len(), 648);
        for i in [3, 40, 41, 42, 300, 640] {
            h[i] ^= true;
        }
        let d = rs_decode(&h, 16, &GOLAY_18_6).unwrap();
        assert_eq!(d, [&mi[..], &[0, 0x84, 0x12, 0x34, 1, 1]].concat());
        let lc = [0, 0, 0x40, 0, 0x01, 0x01, 0x12, 0x34, 0x56];
        let mut b = lc_ldu(&lc);
        assert_eq!(b.len(), 240);
        // Two whole hex words lost, plus single bit errors elsewhere.
        for i in (0..20).chain([77, 150, 239]) {
            b[i] ^= true;
        }
        assert_eq!(rs_decode(&b, 12, &HAMMING_10_6).unwrap(), lc);
        let es = es_ldu(&mi, 0x84, 0xBEEF);
        assert_eq!(
            rs_decode(&es, 8, &HAMMING_10_6).unwrap()[9..],
            [0x84, 0xBE, 0xEF]
        );
        let mut t = lc_tdulc(&lc);
        assert_eq!(t.len(), 288);
        t[100] ^= true;
        assert_eq!(rs_decode(&t, 12, &GOLAY_24_12).unwrap(), lc);
    }

    /// Trunking spec vectors P1–P7, fed as decoded TSBKs.
    #[test]
    fn trunking_vectors_p1_to_p7() {
        let v = |h: [u8; 12]| {
            assert_eq!(
                tsbk(h[0] & 0x80 != 0, h[0] & 0x3F, h[2..10].try_into().unwrap()),
                h
            );
            h
        };
        let (mut p, mut out) = (P25::default(), Vec::new());
        let p7 = [
            0xBB, 0, 0x01, 0xBE, 0xE0, 0x03, 0xA1, 0x10, 0x02, 0x70, 0x68, 0x45,
        ];
        let p1 = [
            0x3D, 0, 0x13, 0x22, 0xD0, 0x64, 0x0A, 0x25, 0x10, 0xA2, 0x86, 0xA3,
        ];
        let p6 = [
            0xBA, 0, 0x01, 0x13, 0xA1, 0x01, 0x04, 0x10, 0x02, 0x70, 0x15, 0x05,
        ];
        let p2 = [
            0x80, 0, 0x00, 0x10, 0x0A, 0x03, 0xE9, 0x12, 0xD6, 0x87, 0x40, 0x10,
        ];
        let p4 = [
            0x82, 0, 0x10, 0x0A, 0x03, 0xE9, 0x20, 0x28, 0x07, 0xD2, 0x3C, 0xAA,
        ];
        let p3 = [
            0x34, 0, 0x25, 0x86, 0x40, 0x64, 0x05, 0x5D, 0x4A, 0x80, 0xEF, 0xC4,
        ];
        let p5 = [
            0x84, 0, 0x20, 0x28, 0x74, 0xCB, 0xB1, 0x12, 0xD6, 0x87, 0x58, 0x3F,
        ];
        for t in [p7, p1, p6, p2, p4, p3, p5] {
            p.tsbk(0, &v(t), &mut out);
        }
        assert_eq!(p.idens[1], Some((851_006_250.0, 12_500.0, -45e6, None)));
        assert_eq!(p.idens[2], Some((450_000_000.0, 12_500.0, 5e6, None)));
        let sys = Some("P25 BEE00-3A1 1/4".to_string());
        let site: Vec<_> = out.iter().filter(|e| e.kind == "site").collect();
        assert_eq!(site[2].freq_hz, Some(851_031_250.0), "{site:?}");
        assert_eq!(site[2].system, sys);
        let g: Vec<(u32, Option<f64>)> = out
            .iter()
            .filter(|e| e.kind == "grant")
            .map(|e| (e.dst, e.freq_hz))
            .collect();
        assert_eq!(
            g,
            [
                (1001, Some(851_131_250.0)),
                (1001, Some(851_131_250.0)),
                (2002, None),
                (2002, Some(450_500_000.0)),
                (7_654_321, Some(450_500_000.0)),
            ]
        );
        assert!(
            out.iter()
                .filter(|e| e.kind == "grant")
                .all(|e| e.system == sys)
        );
    }

    /// T15 and §10: IDEN_UP_TDMA channel types → carrier, slot, label, seed; MAC grant updates.
    #[test]
    fn phase2_grant_resolves_frequency_and_slot() {
        let (mut p, mut out) = (P25::default(), Vec::new());
        p.nac = Some(0x293);
        p.tsbk(0, &tsbk(false, NET_STS_BCST, [1, 0xBE, 0xE0, 0x03, 0xA1, 0x10, 0x02, 0x70]), &mut out);
        // IDEN_UP_TDMA: id 3, channel type 3, base 851.0 MHz, spacing 12.5 kHz.
        let iden = tsbk(false, IDEN_UP_TDMA, [0x33, 0x80, 0x00, 0x64, 0x0A, 0x25, 0x0B, 0xC0]);
        p.tsbk(0, &iden, &mut out);
        assert_eq!(p.idens[3], Some((851_000_000.0, 12_500.0, 0.0, Some(3))));
        assert_eq!((p.freq(0x3011), p.tdma_slot(0x3011)), (Some(851_100_000.0), Some(2)));
        assert_eq!((p.freq(0x3012), p.tdma_slot(0x3012)), (Some(851_112_500.0), Some(1)));
        // Grant on channel 3-17 (carrier 8, slot 2) → 851.1 MHz, labelled Phase 2, with the seed.
        let grant = tsbk(false, GRP_V_CH_GRANT, [0x00, 0x30, 0x11, 0x07, 0xD2, 0x12, 0xD6, 0x87]);
        out.clear();
        p.tsbk(0, &grant, &mut out);
        let g = out.iter().find(|e| e.kind == "grant").expect("grant");
        assert_eq!((g.freq_hz, g.slot, g.dst), (Some(851_100_000.0), Some(2), 2002));
        assert_eq!(g.p25_seed, Some(0xBEE00 << 24 | 0x3A1 << 12 | 0x293));
        assert!(g.info.as_deref().unwrap().contains("Phase 2"), "{:?}", g.info);
        // Type 4 (four slots, 25 kHz) and type 5 (H-D8PSK): shown, not followed.
        for (ty, label) in [(4, "type 4 (not followed)"), (5, "H-D8PSK (not supported)")] {
            let iden = tsbk(false, IDEN_UP_TDMA, [0x40 | ty, 0x80, 0x00, 0xC8, 0x0A, 0x25, 0x0B, 0xC0]);
            p.tsbk(0, &iden, &mut out);
            let grant = tsbk(false, GRP_V_CH_GRANT, [0x00, 0x40, 0x11, 0x07, 0xD2 + ty, 0, 0, 1]);
            out.clear();
            p.tsbk(0, &grant, &mut out);
            let g = out.iter().find(|e| e.kind == "grant").expect("grant");
            assert_eq!(g.freq_hz, None, "{g:?}");
            assert!(g.info.as_deref().unwrap().contains(label), "{:?}", g.info);
        }
        // Type 1 is a Phase 1 (FDMA) carrier.
        p.tsbk(0, &tsbk(false, IDEN_UP_TDMA, [0x51, 0x80, 0x00, 0x64, 0x0A, 0x25, 0x0B, 0xC0]), &mut out);
        let grant = tsbk(false, GRP_V_CH_GRANT, [0x00, 0x50, 0x11, 0x07, 0xD9, 0, 0, 1]);
        out.clear();
        p.tsbk(0, &grant, &mut out);
        let g = out.iter().find(|e| e.kind == "grant").expect("grant");
        assert_eq!((g.freq_hz, g.slot), (Some(851_212_500.0), None));
    }

    /// Example D: MAC_HANGTIME with grant update multiple (0x05) on the traffic channel.
    #[test]
    fn phase2_mac_grant_updates() {
        let (mut p, mut out) = (P25::default(), Vec::new());
        let iden = tsbk(false, IDEN_UP_TDMA, [0x33, 0x80, 0x00, 0x64, 0x0A, 0x25, 0x0B, 0xC0]);
        p.tsbk(0, &iden, &mut out);
        out.clear();
        let pdu = [
            0xC0, 0x05, 0x00, 0x30, 0x11, 0x07, 0xD2, 0x40, 0x30, 0x12, 0x0B, 0xBB, 0, 0, 0, 0, 0, 0,
        ];
        let b = p25p2::mac_burst(&pdu, D_FACCH_CLEAR);
        p.burst(0, 0, &b, &mut out);
        let g: Vec<_> = out
            .iter()
            .filter(|e| e.kind == "grant")
            .map(|e| (e.dst, e.freq_hz, e.slot, e.encrypted))
            .collect();
        assert_eq!(
            g,
            [
                (2002, Some(851_100_000.0), Some(2), false),
                (3003, Some(851_112_500.0), Some(1), true)
            ],
            "{out:?}"
        );
    }

    /// Examples A, E, F, B through the receiver: per-slot call events.
    #[test]
    fn phase2_mac_call_events() {
        let (mut p, mut out) = (P25::default(), Vec::new());
        p.set_seed(0xBEE00 << 24 | 0x3A1 << 12 | 0x293);
        let seq = p25p2::sequence(p.seed.unwrap());
        let send = |p: &mut P25, pdu: Vec<u8>, ts: usize, out: &mut Vec<Digital>| {
            let duid = if pdu.len() == 18 { D_FACCH } else { D_SACCH };
            let mut b = p25p2::mac_burst(&pdu, duid);
            p25p2::descramble(&mut b, &seq, ts);
            p.burst(0, ts, &b, out);
        };
        use p25p2::*;
        let mi = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x00];
        send(&mut p, mac_pdu(MAC_PTT, 1, &ptt_body(&[0; 9], 0x80, 0, 1_234_567, 1001), false), 2, &mut out);
        send(&mut p, mac_pdu(MAC_PTT, 0, &ptt_body(&[0; 9], 0x80, 0, 1_234_567, 1001), false), 4, &mut out);
        send(&mut p, mac_pdu(MAC_PTT, 0, &ptt_body(&mi, 0x84, 0x1234, 1_234_567, 2002), false), 1, &mut out);
        // MAC_ACTIVE on LCH 1's SACCH (timeslot 10) refreshes; END_PTT ends LCH 0's call.
        send(&mut p, mac_pdu(MAC_ACTIVE, 0, &group_user(0x40, 2002, 1_234_567), true), 10, &mut out);
        send(&mut p, mac_pdu(MAC_END_PTT, 0, &end_ptt_body(0x293, 1_234_567, 1001), false), 6, &mut out);
        let ev: Vec<_> = out
            .iter()
            .map(|e| (e.kind.as_str(), e.slot, e.dst, e.encrypted, e.info.as_deref()))
            .collect();
        assert_eq!(
            ev,
            [
                ("voice_start", Some(1), 1001, false, Some("Phase 2")),
                ("voice_start", Some(2), 2002, true, Some("Phase 2 · AES-256 key 1234")),
                ("voice_end", Some(1), 1001, false, Some("Phase 2")),
            ]
        );
        assert!(out.iter().all(|e| e.nac == Some(0x293) && e.src == 1_234_567));
        // MAC_IDLE carrying the network status: a seed from the traffic channel itself.
        let mut q = P25::default();
        let b = mac_burst(&mac_pdu(MAC_IDLE, 0, &net_status(0x00001, 0x018, 0x293), true), D_SACCH_CLEAR);
        q.burst(0, 11, &b, &mut out);
        assert_eq!(q.seed, Some(0x00001 << 24 | 0x018 << 12 | 0x293));
    }

    #[test]
    fn tsbk_trellis_round_trip_with_errors() {
        assert_eq!(
            (0..16)
                .map(|i| POINTS[i])
                .collect::<std::collections::HashSet<_>>()
                .len(),
            16
        );
        let t = tsbk(
            true,
            NET_STS_BCST,
            [1, 0xBE, 0xE0, 0x02, 0x93, 0x10, 0x01, 0x70],
        );
        let mut b = tsbk_encode(&t);
        assert_eq!(b.len(), 196);
        assert_eq!(tsbk_decode(&b), Some(t));
        for i in [7, 60, 150] {
            b[i] ^= true;
        }
        assert_eq!(tsbk_decode(&b), Some(t));
    }
}
