//! DMR Tier II (ETSI TS 102 361-1/-2/-3): 30 ms slots of 12 CACH symbols + a 132-symbol burst
//! (54 payload, 24 sync/embedded, 54 payload). Both slots, CACH TACT and Short LC, slot type,
//! BPTC(196,96) headers, terminators, CSBKs, MBCs and data headers, embedded LC (talker alias,
//! GPS), short data, packet data (rate ½, ¾ and 1, confirmed or not) with IP/UDP and LRRP. Trunking
//! (Tier III, Capacity Plus, Connect Plus, XPT) is reported as `grant`/`release`/`site` events.
//!
//! Vendor voice LCs, rate 1 data and the confirmed-block CRC-9 vectors are ported from SDRTrunk
//! `module/decode/dmr/message/{lc/full,data/block,data/packet}` and its tests (GPL-3.0-or-later,
//! © Dennis Sheirer); the call alert, radio check and emergency CSBKs from MMDVMHost
//! `DMRCSBK.cpp` (GPL-2.0-or-later, © Jonathan Naylor G4KLX).

use crate::fec::*;
use crate::trunk_dmr::{self as trunk, Pdu, Slc};
use crate::{Digital, Found, Front, Gps, HANG, Levels, RATE, Voice, air, lrrp, secs};

/// BS voice, BS data, MS voice, MS data, direct TS1 voice/data, direct TS2 voice/data (table 9.2).
pub const SYNCS: [u64; 8] = [
    0x755F_D7DF_75F7,
    0xDFF5_7D75_DF5D,
    0x7F7D_5DD5_7DFD,
    0xD5D7_F77F_D757,
    0x5D57_7F77_57FF,
    0xF7FD_D5DD_FD55,
    0x7DFF_D5F5_5D5F,
    0xD755_7F5F_F7F5,
];
/// Symbols per slot (CACH + burst).
pub const SLOT_SYMS: i64 = 144;
/// Data types (table 9.22).
pub const DT_PI: u8 = 0;
pub const DT_VOICE_LC: u8 = 1;
pub const DT_TERMINATOR: u8 = 2;
pub const DT_CSBK: u8 = 3;
pub const DT_MBC_HEADER: u8 = 4;
pub const DT_MBC_CONT: u8 = 5;
pub const DT_DATA_HEADER: u8 = 6;
pub const DT_RATE_HALF: u8 = 7;
pub const DT_RATE_34: u8 = 8;
pub const DT_IDLE: u8 = 9;
pub const DT_RATE_1: u8 = 10;
/// CRC masks (table B.21).
pub const MASK_VOICE_LC: u32 = 0x96_9696;
pub const MASK_TERMINATOR: u32 = 0x99_9999;
pub const MASK_CSBK: u16 = 0xA5A5;
pub const MASK_DATA_HEADER: u16 = 0xCCCC;
pub const MASK_MBC_HEADER: u16 = 0xAAAA;
/// Full LC opcodes (TS 102 361-2 table B.1).
pub const FLCO_GROUP: u8 = 0;
pub const FLCO_PRIVATE: u8 = 3;
pub const FLCO_ALIAS_HEADER: u8 = 4;
pub const FLCO_GPS: u8 = 8;
/// Data packet formats (table 9.30).
pub const DPF_UDT: u8 = 0b0000;
pub const DPF_UNCONFIRMED: u8 = 0b0010;
pub const DPF_CONFIRMED: u8 = 0b0011;
pub const DPF_DEFINED_SHORT: u8 = 0b1101;
pub const DPF_RAW_SHORT: u8 = 0b1110;
/// CACH bit positions of AT, TC, LCSS(1), LCSS(0), H(2), H(1), H(0) (figure B.9).
const TACT_POS: [usize; 7] = [0, 4, 8, 12, 14, 18, 22];

// ---------- Burst layout (both directions) ----------

/// 12 octets of a BPTC(196,96) block: 9 or 10 octets + CRC (with `mask`) in the last 2 or 3.
pub fn lc_block(lc: &[u8; 9], mask: u32) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[..9].copy_from_slice(lc);
    let p = rs129_parity(lc);
    let m = mask.to_be_bytes();
    for i in 0..3 {
        b[9 + i] = p[i] ^ m[1 + i];
    }
    b
}

pub fn crc_block(body: &[u8; 10], mask: u16) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[..10].copy_from_slice(body);
    b[10..].copy_from_slice(&(crc_ccitt(body) ^ mask).to_be_bytes());
    b
}

/// General data burst: info (98) ‖ slot type (10) ‖ sync (48) ‖ slot type (10) ‖ info (98).
pub fn data_burst(cc: u8, dt: u8, block: &[u8; 12], sync: u64) -> Vec<bool> {
    let info = bptc196_encode(&bytes_to_bits(block));
    let st = bits(GOLAY_20_8.encode(((cc & 15) << 4 | dt) as u32) as u64, 20);
    let mut b = info[..98].to_vec();
    b.extend_from_slice(&st[..10]);
    b.extend(bits(sync, 48));
    b.extend_from_slice(&st[10..]);
    b.extend_from_slice(&info[98..]);
    b
}

/// Voice burst: 108 vocoder bits ‖ centre (sync or EMB + embedded) ‖ 108 vocoder bits.
pub fn voice_burst(vocoder: &[bool], centre: &[bool]) -> Vec<bool> {
    let mut b = vocoder[..108].to_vec();
    b.extend_from_slice(centre);
    b.extend_from_slice(&vocoder[108..216]);
    b
}

/// EMB (CC, PI, LCSS, QR parity) around a 32-bit embedded fragment.
pub fn emb_centre(cc: u8, lcss: u8, frag: &[bool]) -> Vec<bool> {
    let e = bits(
        QR_16_7.encode(((cc & 15) << 3 | (lcss & 3)) as u32) as u64,
        16,
    );
    let mut c = e[..8].to_vec();
    c.extend_from_slice(frag);
    c.extend_from_slice(&e[8..]);
    c
}

/// CACH with TACT (AT, TC, LCSS) and 17 signalling bits (a Short LC fragment, or 0).
pub fn cach(at: bool, tc: u8, lcss: u8, payload: u32) -> Vec<bool> {
    let t = bits(
        HAMMING_7_4.encode((at as u32) << 3 | ((tc & 1) as u32) << 2 | (lcss & 3) as u32) as u64,
        7,
    );
    let mut p = bits(payload as u64, 17).into_iter();
    let mut c = vec![false; 24];
    for (i, x) in c.iter_mut().enumerate() {
        *x = match TACT_POS.iter().position(|&q| q == i) {
            Some(k) => t[k],
            None => p.next().unwrap_or(false),
        };
    }
    c
}

// ---------- Link control content ----------

pub fn id3(b: &[u8]) -> u32 {
    (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32
}

fn sign_extend(v: u64, n: u32) -> i64 {
    ((v << (64 - n)) as i64) >> (64 - n)
}

/// GPS Info LC payload (TS 102 361-2 table 7.3): position error 3, longitude 25, latitude 24 bits.
pub fn gps_of(lc: &[u8; 9]) -> Gps {
    let v = val(&bytes_to_bits(&lc[2..9]));
    let lat = sign_extend(v & 0xFF_FFFF, 24) as f64 * 180.0 / (1u64 << 24) as f64;
    let lon = sign_extend(v >> 24 & 0x1FF_FFFF, 25) as f64 * 360.0 / (1u64 << 25) as f64;
    Gps { lat, lon }
}

/// Talker alias from the header and block LCs (data octets 2..8 of each), once complete.
pub fn alias_of(parts: &[Option<[u8; 7]>; 4]) -> Option<String> {
    let h = parts[0]?;
    let (fmt, len) = (h[0] >> 6, (h[0] >> 1 & 0x1F) as usize);
    let mut b = vec![h[0] & 1 == 1];
    b.extend(bytes_to_bits(&h[1..]));
    let need = match fmt {
        0 => len * 7,
        3 => 1 + len * 16,
        _ => 1 + len * 8,
    };
    for p in &parts[1..] {
        if b.len() >= need {
            break;
        }
        b.extend(bytes_to_bits(&(*p)?));
    }
    if b.len() < need {
        return None;
    }
    let s: String = match fmt {
        0 => b[..need].chunks(7).map(|c| val(c) as u8 as char).collect(),
        1 => bits_to_bytes(&b[1..need])
            .iter()
            .map(|&c| c as char)
            .collect(),
        2 => String::from_utf8_lossy(&bits_to_bytes(&b[1..need])).into_owned(),
        _ => {
            let u: Vec<u16> = bits_to_bytes(&b[1..need])
                .chunks(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&u)
        }
    };
    Some(s.trim_end_matches(['\0', ' ']).to_string())
}

/// Short data text by its Defined Data format (table 9.50).
pub fn text_of(dd: u8, b: &[u8]) -> Option<String> {
    let utf16 = |be: bool| {
        let u: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| {
                if be {
                    u16::from_be_bytes(c)
                } else {
                    u16::from_le_bytes(c)
                }
            })
            .collect();
        String::from_utf16_lossy(&u)
    };
    let s = match dd {
        2 => b.iter().map(|&c| (c & 0x7F) as char).collect(),
        // ISO 8859 parts 1–11, then 13–16 (there is no part 12); part 16 is read as Latin-1.
        3..=0x11 => {
            let part = if dd <= 0x0D { dd - 2 } else { dd - 1 } as usize;
            b.iter().filter_map(|&c| sdr_dsp::text::iso8859(part, c)).collect()
        }
        0x12 => String::from_utf8_lossy(b).into_owned(),
        0x13 if b.starts_with(&[0xFF, 0xFE]) => utf16(false),
        0x13 | 0x14 => utf16(true),
        0x15 => utf16(false),
        _ => return None,
    };
    Some(
        s.trim_start_matches('\u{FEFF}')
            .trim_end_matches('\0')
            .to_string(),
    )
}

// ---------- Receiver ----------

#[derive(Default)]
struct Call {
    known: bool,
    group: bool,
    src: u32,
    dst: u32,
    encrypted: bool,
    start: i64,
    last: i64,
    alias_parts: [Option<[u8; 7]>; 4],
    alias: Option<String>,
    gps: Option<Gps>,
}

struct DataRx {
    group: bool,
    src: u32,
    dst: u32,
    dd: Option<u8>,
    blocks: usize,
    got: usize,
    bytes: Vec<u8>,
    info: String,
    /// Service access point (IP = 4, compressed UDP/IP = 3), pad octets, confirmed blocks.
    sap: u8,
    pad: usize,
    confirmed: bool,
    /// Tier III UDT format (5 = NMEA), when this is a UDT.
    udt: Option<u8>,
}

struct Slot {
    /// Voice bursts since the last voice sync; 6 or more = not in a voice superframe.
    voice_n: u8,
    frags: Vec<bool>,
    call: Option<Call>,
    data: Option<DataRx>,
    cc: Option<u8>,
    /// A PI header (privacy) was heard for the current call.
    privacy: bool,
    last_csbk: Option<(Vec<u8>, i64)>,
    /// MBC being received: header octets, then each continuation block's 10 octets.
    mbc: Option<(Vec<u8>, Vec<u8>)>,
    /// Cap+ multi-block site status so far.
    cap: Vec<u8>,
    /// LC of the last terminator, which repeaters repeat through their hang time.
    term: Option<[u8; 9]>,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            voice_n: 6,
            frags: Vec::new(),
            call: None,
            data: None,
            cc: None,
            privacy: false,
            last_csbk: None,
            mbc: None,
            cap: Vec::new(),
            term: None,
        }
    }
}

pub struct Dmr {
    lv: Levels,
    /// First sync symbol of the next burst to decode (from a sync, or one slot after the last).
    /// Next burst's sync position and its correlation (0 when flywheeling).
    pending: Option<(i64, f32)>,
    misses: u32,
    last_slot: usize,
    slots: [Slot; 2],
    pub voice: Vec<Voice>,
    /// Short LC fragments from the CACH (both slots share it).
    slc: Vec<bool>,
    /// This carrier is Tier III (an SLC 2/3 or a C_ALOHA was heard).
    tier3: bool,
    /// System key from the CACH or C_ALOHA.
    system: Option<String>,
    /// Channels learned from absolute parameters: LPCN → downlink Hz.
    lpcn: Vec<(u16, f64)>,
    /// Trunk events reported lately, with when they were last seen (they repeat).
    seen: Vec<(String, i64)>,
    /// Cap+/XPT: what the last site status showed active: (LSN, address, group).
    active: Vec<(u8, u32, bool)>,
    /// Cap+ rest LSN last reported.
    rest: Option<u8>,
    /// CSBKs whose CRC failed, with when (kept 10 s): see [`Dmr::repeated`].
    odd: Vec<(Vec<u8>, i64)>,
    /// The last sync heard was a mobile station's (no CACH).
    ms: bool,
}

impl Default for Dmr {
    fn default() -> Self {
        Self {
            lv: Levels { dc: 0.0, gain: 1.0 },
            pending: None,
            misses: 0,
            last_slot: 1,
            slots: Default::default(),
            voice: Vec::new(),
            slc: Vec::new(),
            tier3: false,
            system: None,
            lpcn: Vec::new(),
            seen: Vec::new(),
            active: Vec::new(),
            rest: None,
            odd: Vec::new(),
            ms: false,
        }
    }
}

impl Dmr {
    /// Some sites send every CSBK with a checksum that is not the standard one (a Capacity Max
    /// site recorded off air does). A block whose CRC fails is taken as read when the same block
    /// came within 10 s, as SDRTrunk's `DMRCrcMaskManager` takes a residual seen twice per opcode.
    fn repeated(&mut self, s: i64, b: &[u8]) -> bool {
        self.odd.retain(|(_, t)| s - t < 10 * RATE as i64);
        if self.odd.iter().any(|(o, _)| o == b) {
            return true;
        }
        self.odd.push((b.to_vec(), s));
        false
    }

    pub fn on_sync(&mut self, f: &Front, s: &Found) {
        // While locked, only syncs on the slot grid count; a clear one elsewhere re-times.
        // Near the expected position the best-correlating phase wins.
        let near = self
            .pending
            .is_none_or(|(p, c)| (s.start - p).abs() <= 2 * f.sps && s.score > c);
        let far = self
            .pending
            .is_some_and(|(p, _)| (s.start - p).abs() > 2 * f.sps);
        if near || far && (self.misses >= 12 || s.score > 0.92) {
            self.pending = Some((s.start, s.score));
            self.lv = s.lv;
        }
    }

    pub fn tick(&mut self, f: &Front, out: &mut Vec<Digital>) {
        let now = f.now();
        if let Some((s, _)) = self.pending
            && now >= s + 78 * f.sps
        {
            self.burst(f, s, out);
            self.pending = (self.misses < 14).then_some((s + SLOT_SYMS * f.sps, 0.0));
        }
        if now % 480 == 0 {
            for slot in 0..2 {
                if self.slots[slot]
                    .call
                    .as_ref()
                    .is_some_and(|c| now - c.last > HANG)
                {
                    self.end(slot, out);
                }
            }
        }
    }

    fn ev(&self, slot: usize, kind: &str) -> Digital {
        let st = &self.slots[slot];
        let mut d = Digital {
            protocol: "DMR".into(),
            kind: kind.into(),
            slot: Some(slot as u8 + 1),
            color_code: st.cc,
            ..Default::default()
        };
        if let Some(c) = &st.call {
            d.call = if c.group { "group" } else { "private" }.into();
            (d.src, d.dst, d.encrypted) = (c.src, c.dst, c.encrypted || st.privacy);
            d.alias = c.alias.clone();
            d.gps = c.gps.clone();
            d.duration_s = Some(secs(c.last - c.start) + 0.03);
        }
        d
    }

    fn end(&mut self, slot: usize, out: &mut Vec<Digital>) {
        if self.slots[slot].call.as_ref().is_some_and(|c| c.known) {
            out.push(self.ev(slot, "voice_end"));
        }
        let st = &mut self.slots[slot];
        (st.call, st.privacy, st.voice_n) = (None, false, 6);
    }

    fn burst(&mut self, f: &Front, s: i64, out: &mut Vec<Digital>) {
        let Some(b) = f.bits(s - 66 * f.sps, SLOT_SYMS as usize, &self.lv) else {
            return;
        };
        let (cach, burst) = b.split_at(24);
        let sync = val(&burst[108..156]);
        let dist = |i: usize| (SYNCS[i] ^ sync).count_ones();
        let mut kind = (0..8).find(|&i| dist(i) <= 4);
        // Radios (MS syncs, as in direct mode) send no CACH: any 7 bits pass Hamming (7,4), so
        // its slot bit would be noise. Their slots alternate.
        match kind {
            Some(2 | 3) => self.ms = true,
            Some(0 | 1) => self.ms = false,
            _ => {}
        }
        let word = HAMMING_7_4.correct(val(&TACT_POS.map(|i| cach[i])) as u32).filter(|_| !self.ms);
        let tact = word.map(|t| (t >> 5 & 1) as usize);
        self.short_lc(s, word.map(|t| (t >> 3 & 3) as u8), cach, out);
        // In a call the next voice sync is expected: accept it with more errors.
        if kind.is_none() {
            let slot = tact.unwrap_or(1 - self.last_slot);
            kind = (0..8)
                .step_by(2)
                .find(|&i| self.slots[slot].voice_n == 5 && dist(i) <= 12);
        }
        let slot = match kind {
            Some(4 | 5) => 0,
            Some(6 | 7) => 1,
            _ => tact.unwrap_or(1 - self.last_slot),
        };
        self.last_slot = slot;
        match kind {
            Some(k) if k % 2 == 0 => {
                self.misses = 0;
                let st = &mut self.slots[slot];
                st.voice_n = 0;
                st.frags.clear();
                let c = st.call.get_or_insert_with(|| Call {
                    start: s,
                    ..Default::default()
                });
                c.last = s;
                self.speech(slot, burst);
            }
            Some(_) => {
                self.misses = 0;
                self.data(slot, s, burst, out);
            }
            None => {
                self.misses += 1;
                if self.slots[slot].voice_n < 5 {
                    self.slots[slot].voice_n += 1;
                    self.embedded(slot, s, burst, out);
                    self.speech(slot, burst);
                }
            }
        }
    }

    /// The three AMBE+2 frames of a voice burst (108 bits either side of the centre), once the
    /// call is known: an unknown call might be encrypted, so it stays muted until its LC is heard.
    fn speech(&mut self, slot: usize, burst: &[bool]) {
        let st = &self.slots[slot];
        let Some(c) = st.call.as_ref().filter(|c| c.known) else {
            return;
        };
        let v: Vec<bool> = burst[..108].iter().chain(&burst[156..]).copied().collect();
        for f in v.chunks(72) {
            self.voice.push(Voice {
                protocol: "DMR",
                slot: slot as u8 + 1,
                frame: air(f),
                encrypted: c.encrypted || st.privacy,
            });
        }
    }

    fn embedded(&mut self, slot: usize, s: i64, burst: &[bool], out: &mut Vec<Digital>) {
        let e = val(&[&burst[108..116], &burst[148..156]].concat()) as u32;
        let Some(emb) = QR_16_7.nearest(e, 2) else {
            return;
        };
        let st = &mut self.slots[slot];
        st.cc = Some((emb >> 3) as u8);
        if let Some(c) = &mut st.call {
            c.last = s;
        }
        let frag = &burst[116..148];
        match emb & 3 {
            1 => {
                st.frags.clear();
                st.frags.extend_from_slice(frag);
            }
            3 if !st.frags.is_empty() => st.frags.extend_from_slice(frag),
            2 if st.frags.len() == 96 => {
                st.frags.extend_from_slice(frag);
                let lc = embedded_decode(&st.frags);
                st.frags.clear();
                if let Some(lc) = lc {
                    self.lc(slot, s, &lc, false, out);
                }
            }
            _ => st.frags.clear(),
        }
    }

    /// A full LC from a voice header (`header`) or the embedded signalling.
    fn lc(&mut self, slot: usize, s: i64, lc: &[u8; 9], header: bool, out: &mut Vec<Digital>) {
        let (flco, fid) = (lc[0] & 0x3F, lc[1]);
        let f = |at, n| trunk::field(lc, at, n) as u32;
        // Vendor layouts as SDRTrunk's full LC classes read them: Hytera private calls (and XPT)
        // carry 16-bit IDs at 32 and 56, every other voice user 24-bit IDs at 24 and 48.
        // shortcut: a conventional Hytera private call with IDs above 65535 is cut to 16 bits
        // (SDRTrunk does the same); check against a capture of one.
        let call = match (flco, fid) {
            (FLCO_PRIVATE, trunk::FID_XPT) => Some((false, f(32, 16), f(56, 16))),
            // Manufacturer feature sets keep this layout for voice calls too; Capacity Max group
            // voice (FLCO 16) has it as well.
            (FLCO_GROUP | FLCO_PRIVATE, _) | (16, trunk::FID_CAPPLUS) => {
                Some((flco != FLCO_PRIVATE, id3(&lc[3..6]), id3(&lc[6..9])))
            }
            // Linked Capacity Plus wide-area group voice: 8-bit TG, 16-bit source.
            (4, trunk::FID_CAPPLUS) => Some((true, f(40, 8), f(56, 16))),
            _ => None,
        };
        if flco == 9 && fid == trunk::FID_XPT {
            // XPT channel grant: the call continues on this repeater.
            let mut d = Digital {
                protocol: "DMR".into(),
                kind: "grant".into(),
                trunk: Some("xpt".into()),
                call: "group".into(),
                channel: Some(f(16, 4) as u16),
                dst: f(32, 16),
                src: f(56, 16),
                color_code: self.slots[slot].cc,
                ..Default::default()
            };
            d.system = Some(format!("XPT CC {}", d.color_code.unwrap_or(0)));
            d.info = Some(format!("call continues on repeater {}", f(16, 4)));
            self.report(s, d, 2 * HANG, out);
            return;
        }
        match flco {
            _ if call.is_some() => {
                let (group, dst, src) = call.unwrap();
                let encrypted = lc[2] & 0x40 != 0;
                let same = self.slots[slot]
                    .call
                    .as_ref()
                    .is_some_and(|c| c.known && (c.src, c.dst, c.group) == (src, dst, group));
                if !same {
                    if self.slots[slot].call.as_ref().is_some_and(|c| c.known) {
                        self.end(slot, out);
                    }
                    let st = &mut self.slots[slot];
                    let c = st.call.get_or_insert_with(|| Call {
                        start: s,
                        ..Default::default()
                    });
                    (c.known, c.group, c.src, c.dst, c.encrypted, c.last) =
                        (true, group, src, dst, encrypted, s);
                    if header {
                        st.voice_n = 6;
                    }
                    out.push(self.ev(slot, "voice_start"));
                }
            }
            4..=7 if fid == 0 => {
                let Some(c) = self.slots[slot].call.as_mut() else {
                    return;
                };
                let i = (flco - FLCO_ALIAS_HEADER) as usize;
                c.alias_parts[i] = lc[2..9].try_into().ok();
                if let Some(a) = alias_of(&c.alias_parts)
                    && c.alias.as_ref() != Some(&a)
                {
                    c.alias = Some(a);
                    if c.known {
                        out.push(self.ev(slot, "voice"));
                    }
                }
            }
            FLCO_GPS if fid == 0 => {
                let Some(c) = self.slots[slot].call.as_mut() else {
                    return;
                };
                let g = gps_of(lc);
                if c.gps.as_ref() != Some(&g) {
                    c.gps = Some(g);
                    if c.known {
                        out.push(self.ev(slot, "voice"));
                    }
                }
            }
            _ => {}
        }
    }

    fn data(&mut self, slot: usize, s: i64, burst: &[bool], out: &mut Vec<Digital>) {
        let st = val(&[&burst[98..108], &burst[156..166]].concat()) as u32;
        let Some(d) = GOLAY_20_8.golay(st) else {
            return;
        };
        let (cc, dt) = ((d >> 4) as u8, (d & 15) as u8);
        let info: Vec<bool> = burst[..98].iter().chain(&burst[166..]).copied().collect();
        if dt == DT_RATE_34 {
            self.slots[slot].cc = Some(cc);
            self.data_block(slot, &trellis34_decode(&info), 0x1FF, out);
            return;
        }
        // Rate 1: block bits 0–95, 4 pad bits, bits 96–191 (TS 102 361-1 B.2.5; as SDRTrunk's
        // `DataBlock1Rate` and its `ConfirmedDataBlockCRCTest` lay it out).
        if dt == DT_RATE_1 {
            self.slots[slot].cc = Some(cc);
            let b: Vec<bool> = info[..96].iter().chain(&info[100..]).copied().collect();
            self.data_block(slot, &bits_to_bytes(&b), 0x10F, out);
            return;
        }
        let Some(i) = bptc196_decode(&info) else {
            return;
        };
        let b = bits_to_bytes(&i);
        self.slots[slot].cc = Some(cc);
        let crc_ok = |mask: u16| crc_ccitt(&b[..10]) ^ mask == u16::from_be_bytes([b[10], b[11]]);
        match dt {
            DT_PI => self.slots[slot].privacy = true,
            DT_VOICE_LC | DT_TERMINATOR => {
                let mask = if dt == DT_VOICE_LC {
                    MASK_VOICE_LC
                } else {
                    MASK_TERMINATOR
                };
                let lc: [u8; 9] = b[..9].try_into().unwrap_or_default();
                // shortcut: RS(12,9) only checks (BPTC already corrected); add RS erasure decoding if weak signals need it.
                if lc_block(&lc, mask) != b[..] {
                    return;
                }
                if dt == DT_VOICE_LC {
                    self.lc(slot, s, &lc, true, out);
                } else if self.slots[slot].call.is_some() || self.slots[slot].term != Some(lc) {
                    // Repeaters repeat the terminator through their hang time: a call joined
                    // there is reported once, not once per terminator.
                    self.slots[slot].term = Some(lc);
                    if let Some(c) = &mut self.slots[slot].call {
                        c.last = s;
                    }
                    self.lc(slot, s, &lc, true, out);
                    self.end(slot, out);
                }
            }
            DT_CSBK if crc_ok(MASK_CSBK) || self.repeated(s, &b) => self.csbk(slot, s, &b, out),
            DT_MBC_HEADER if crc_ok(MASK_MBC_HEADER) => {
                self.slots[slot].mbc = Some((b[..10].to_vec(), Vec::new()));
            }
            DT_MBC_CONT => {
                let Some((h, mut c)) = self.slots[slot].mbc.take() else {
                    return;
                };
                c.extend_from_slice(&b[..10]);
                if b[0] & 0x80 == 0 {
                    self.slots[slot].mbc = Some((h, c));
                } else if crc_ccitt(&c) == u16::from_be_bytes([b[10], b[11]]) {
                    // The last block's CRC covers every continuation block, header excluded.
                    let abs = trunk::absolute(&c[c.len() - 10..]);
                    if let Some(p) = trunk::csbk(&h, self.tier3) {
                        self.trunk(slot, s, p, abs, out);
                    }
                }
            }
            DT_DATA_HEADER if crc_ok(MASK_DATA_HEADER) => self.data_header(slot, &b, out),
            DT_RATE_HALF => self.data_block(slot, &b, 0x0F0, out),
            _ => {}
        }
    }

    /// A rate ½, ¾ or 1 data block (`mask`: its CRC-9 mask) of the packet being received.
    fn data_block(&mut self, slot: usize, b: &[u8], mask: u16, out: &mut Vec<Digital>) {
        let Some(rx) = &mut self.slots[slot].data else {
            return;
        };
        rx.got += 1;
        if rx.confirmed {
            // DBSN (7) and CRC-9 first; a block failing it is left out (the message CRC then fails).
            let c = ((b[0] & 1) as u16) << 8 | b[1] as u16;
            if crc9(&b[2..], b[0] >> 1, mask) == c {
                rx.bytes.extend_from_slice(&b[2..]);
            }
        } else {
            rx.bytes.extend_from_slice(b);
        }
        if rx.got >= rx.blocks {
            let rx = self.slots[slot].data.take().unwrap();
            self.data_done(slot, rx, out);
        }
    }

    fn csbk(&mut self, slot: usize, s: i64, b: &[u8], out: &mut Vec<Digital>) {
        let (op, fid) = (b[0] & 0x3F, b[1]);
        let st = &mut self.slots[slot];
        // Repeated blocks (preambles counting down) are reported once; grants keep octets 2–3
        // (channel, slot), so the same talkgroup moving to another channel is a new block.
        let wide = matches!((fid, op), (0, 0x2E..=0x39)) || fid != 0 && op != 0x3D;
        let key = if wide {
            b[..10].to_vec()
        } else {
            [&b[..2], &b[4..10]].concat()
        };
        if st
            .last_csbk
            .as_ref()
            .is_some_and(|(p, t)| *p == key && s - t < 2 * HANG)
        {
            st.last_csbk = Some((key, s));
            return;
        }
        st.last_csbk = Some((key, s));
        if let Some(p) = trunk::csbk(&b[..10], self.tier3) {
            self.trunk(slot, s, p, None, out);
            return;
        }
        let st = &self.slots[slot];
        // Call alert, radio check, emergency, ACKU and MAINT as MMDVMHost's `DMRCSBK.cpp` reads
        // them (any feature set there; here the standard one and Motorola's, as SDRTrunk names
        // Motorola's 0x1F/0x20). On a Tier III carrier 0x1F/0x20 are other PDUs.
        let moto = fid == 0 || fid == trunk::FID_CAPPLUS;
        let name = match (fid, op) {
            (0, 0x04) => Some("unit-to-unit voice request"),
            (0, 0x05) => Some("unit-to-unit answer"),
            (0, 0x07) => Some("channel timing"),
            // Capacity Max, as SDRTrunk's CSBK `Opcode` names them.
            (trunk::FID_CAPPLUS, 25) => Some("Capacity Max ALOHA"),
            (trunk::FID_CAPPLUS, 33) => Some("Capacity Max channel update (open mode)"),
            (trunk::FID_CAPPLUS, 34) => Some("Capacity Max channel update (advantage mode)"),
            (_, 0x1F) if moto && !self.tier3 => Some("call alert"),
            (_, 0x20) if moto && !self.tier3 => Some("call alert acknowledge"),
            (0, 0x21) => Some("acknowledge"),
            (_, 0x24) if moto && b[3] == 0x80 => Some("radio check"),
            (_, 0x24) if moto => Some("radio check answer"),
            (0, 0x26) => Some("negative acknowledge"),
            (_, 0x27) if moto => Some("emergency"),
            (0, 0x2A) => Some("maintenance"),
            (0, 0x38) => Some("BS outbound activation"),
            (0, 0x3D) => Some("preamble"),
            _ => None,
        };
        let mut d = Digital {
            protocol: "DMR".into(),
            kind: "csbk".into(),
            slot: Some(slot as u8 + 1),
            color_code: st.cc,
            info: Some(name.map(str::to_string).unwrap_or_else(|| {
                if fid == 0 {
                    format!("csbk opcode {op}")
                } else {
                    format!("csbk opcode {op} (feature set {fid})")
                }
            })),
            ..Default::default()
        };
        let ids = matches!((fid, op), (0, 0x04 | 0x05 | 0x21 | 0x26 | 0x2A | 0x38 | 0x3D))
            || name.is_some() && moto && matches!(op, 0x1F | 0x20 | 0x24 | 0x27);
        if ids {
            (d.dst, d.src) = (id3(&b[4..7]), id3(&b[7..10]));
            // NACK and a radio check answer name the sender first.
            if op == 0x26 || op == 0x24 && b[3] != 0x80 {
                (d.dst, d.src) = (d.src, d.dst);
            }
            d.call = if op == 0x3D && b[2] & 0x40 != 0 || op == 0x38 || op == 0x27 {
                "group"
            } else {
                "private"
            }
            .into();
            d.emergency = op == 0x27;
        }
        out.push(d);
    }

    fn data_header(&mut self, slot: usize, b: &[u8], out: &mut Vec<Digital>) {
        let dpf = b[0] & 15;
        let group = b[0] & 0x80 != 0;
        let (dst, src) = (id3(&b[2..5]), id3(&b[5..8]));
        let appended = ((b[0] >> 4 & 3) << 4 | b[1] & 15) as usize;
        let (blocks, dd, info) = match dpf {
            DPF_DEFINED_SHORT => (appended, Some(b[8] >> 2), "short data"),
            DPF_RAW_SHORT => (appended, None, "raw short data"),
            DPF_UNCONFIRMED => ((b[8] & 0x7F) as usize, None, "data packet"),
            DPF_CONFIRMED => ((b[8] & 0x7F) as usize, None, "confirmed data packet"),
            DPF_UDT => ((b[8] & 3) as usize + 1, None, "UDT"),
            _ => (0, None, "data header"),
        };
        let rx = DataRx {
            group,
            src,
            dst,
            dd,
            blocks,
            got: 0,
            bytes: Vec::new(),
            info: info.into(),
            sap: b[1] >> 4,
            pad: ((b[0] >> 4 & 1) << 4 | b[1] & 15) as usize,
            confirmed: dpf == DPF_CONFIRMED,
            udt: (dpf == DPF_UDT).then_some(b[1] & 15),
        };
        if blocks == 0 {
            self.data_done(slot, rx, out);
        } else {
            self.slots[slot].data = Some(rx);
        }
    }

    fn data_done(&mut self, slot: usize, rx: DataRx, out: &mut Vec<Digital>) {
        let mut d = Digital {
            protocol: "DMR".into(),
            kind: "data".into(),
            slot: Some(slot as u8 + 1),
            color_code: self.slots[slot].cc,
            call: if rx.group { "group" } else { "private" }.into(),
            src: rx.src,
            dst: rx.dst,
            ..Default::default()
        };
        if let Some(fmt) = rx.udt {
            // shortcut: the UDT appended blocks' CRC is not checked (its mask is not in the spec);
            // the NMEA ranges are.
            let r = (fmt == 5).then(|| lrrp::nmea_udt(&rx.bytes)).flatten();
            d.info = Some(
                r.as_ref()
                    .map_or(format!("UDT format {fmt}"), |r| r.what.clone()),
            );
            located(&mut d, r);
            out.push(d);
            return;
        }
        let n = rx.bytes.len();
        let ok = n >= 4
            && crc32_dmr(&rx.bytes[..n - 4])
                == u32::from_le_bytes(rx.bytes[n - 4..].try_into().unwrap());
        let text = rx
            .dd
            .filter(|_| ok)
            .and_then(|dd| text_of(dd, &rx.bytes[..n - 4]));
        let mut info = match (n, ok) {
            (0, _) => rx.info,
            (_, true) => format!("{} · {} bytes", rx.info, n - 4),
            (_, false) => format!("{} · CRC error", rx.info),
        };
        let user = &rx.bytes[..if ok { n - 4 - rx.pad.min(n - 4) } else { 0 }];
        let udp = match rx.sap {
            4 => lrrp::ipv4_udp(user),
            3 => lrrp::compressed_udp(user),
            _ => None,
        };
        if let Some((sp, dp, payload)) = udp {
            let port = if lrrp::port_name(dp).is_some() {
                dp
            } else {
                sp
            };
            let r = match port {
                4001 => lrrp::lrrp(payload),
                5017 => lrrp::lip(payload),
                _ => None,
            };
            info = match &r {
                Some(r) => r.what.clone(),
                None => format!(
                    "UDP {} · {} bytes",
                    lrrp::port_name(port).unwrap_or("port"),
                    payload.len()
                ),
            };
            located(&mut d, r);
        }
        (d.text, d.info) = (text, Some(info));
        out.push(d);
    }

    /// One CACH: collects the Short LC fragments (LCSS 1 first, 3 continue, 2 last).
    fn short_lc(&mut self, s: i64, lcss: Option<u8>, cach: &[bool], out: &mut Vec<Digital>) {
        let p = (0..24).filter(|i| !TACT_POS.contains(i)).map(|i| cach[i]);
        match lcss {
            Some(1) => self.slc = p.collect(),
            Some(3) if (17..51).contains(&self.slc.len()) => self.slc.extend(p),
            Some(2) if self.slc.len() == 51 => {
                self.slc.extend(p);
                if let Some(v) = slc_decode(&self.slc) {
                    self.slc_heard(s, trunk::slc(v), out);
                }
                self.slc.clear();
            }
            _ => self.slc.clear(),
        }
    }

    fn slc_heard(&mut self, s: i64, slc: Slc, out: &mut Vec<Digital>) {
        let cc = self.slots[self.last_slot].cc.unwrap_or(0);
        let (system, channel, info) = match slc {
            Slc::SysParms(code) => {
                self.tier3 = true;
                let k = trunk::system_key(code);
                (k.clone(), None, format!("Tier III site {k}"))
            }
            Slc::CapRest(rest, site) => {
                let sys = format!("Cap+ CC {cc}");
                self.rest_heard(s, &sys, rest, out);
                (sys, None, format!("Capacity Plus site {site}"))
            }
            Slc::ConPlus(control, net, site) => {
                let what = if control { "control" } else { "traffic" };
                (
                    format!("Con+ {net}/{site}"),
                    None,
                    format!("Connect Plus {what} channel"),
                )
            }
            Slc::Xpt(free) => (
                format!("XPT CC {cc}"),
                None,
                format!("XPT free repeater {free}"),
            ),
            Slc::Other => return,
        };
        self.system = Some(system.clone());
        self.site(s, Some(system), channel, info, out);
    }

    /// Reports a trunk event unless the same one was seen within `window` samples (they repeat
    /// for as long as they hold).
    fn report(&mut self, s: i64, d: Digital, window: i64, out: &mut Vec<Digital>) {
        let key = format!(
            "{} {:?} {} {} {:?} {:?} {:?}",
            d.kind, d.system, d.src, d.dst, d.channel, d.slot, d.info
        );
        self.seen.retain(|(_, t)| s - t < 10 * RATE as i64);
        match self.seen.iter_mut().find(|(k, _)| *k == key) {
            Some((_, t)) => {
                let stale = s - *t >= window;
                *t = s;
                if !stale {
                    return;
                }
            }
            None => self.seen.push((key, s)),
        }
        out.push(d);
    }

    fn site(
        &mut self,
        s: i64,
        system: Option<String>,
        channel: Option<u16>,
        info: String,
        out: &mut Vec<Digital>,
    ) {
        let trunk = system.as_deref().and_then(|k| {
            [
                ("DMR T3", "tier3"),
                ("Cap+", "capplus"),
                ("Con+", "conplus"),
                ("XPT", "xpt"),
            ]
            .into_iter()
            .find(|(p, _)| k.starts_with(p))
            .map(|(_, t)| t.to_string())
        });
        let d = Digital {
            protocol: "DMR".into(),
            kind: "site".into(),
            trunk,
            freq_hz: channel.and_then(|c| self.learned(c)),
            channel,
            system,
            info: Some(info),
            ..Default::default()
        };
        self.report(s, d, 10 * RATE as i64, out);
    }

    /// Cap+: the rest channel (where idle radios wait) is reported each time it moves.
    fn rest_heard(&mut self, s: i64, sys: &str, rest: u8, out: &mut Vec<Digital>) {
        if self.rest.replace(rest) != Some(rest) {
            let (lcn, sl) = trunk::lsn(rest);
            let d = Digital {
                protocol: "DMR".into(),
                kind: "site".into(),
                trunk: Some("capplus".into()),
                system: Some(sys.into()),
                channel: Some(lcn),
                slot: Some(sl),
                info: Some(format!("rest channel LCN {lcn} slot {sl}")),
                ..Default::default()
            };
            self.report(s, d, 0, out);
        }
    }

    fn learned(&self, lpcn: u16) -> Option<f64> {
        self.lpcn.iter().find(|e| e.0 == lpcn).map(|e| e.1)
    }

    fn learn(&mut self, lpcn: u16, hz: f64) {
        self.lpcn.retain(|e| e.0 != lpcn);
        self.lpcn.push((lpcn, hz));
    }

    /// A trunking PDU heard on `slot`; `abs` = the absolute channel of its MBC block.
    fn trunk(
        &mut self,
        slot: usize,
        s: i64,
        p: Pdu,
        abs: Option<(u16, u8, f64, f64)>,
        out: &mut Vec<Digital>,
    ) {
        let cc = self.slots[slot].cc;
        let vendor = |t: &str| match t {
            "capplus" => format!("Cap+ CC {}", cc.unwrap_or(0)),
            "xpt" => format!("XPT CC {}", cc.unwrap_or(0)),
            _ => format!("Con+ CC {}", cc.unwrap_or(0)),
        };
        let system = |me: &Self, t: &str| match t {
            "tier3" => me.system.clone(),
            "conplus" if me.system.as_ref().is_some_and(|k| k.starts_with("Con+")) => {
                me.system.clone()
            }
            t => Some(vendor(t)),
        };
        match p {
            Pdu::Grant(mut d) => {
                if let Some((lpcn, ccx, down, _)) = abs {
                    self.learn(lpcn, down);
                    (d.channel, d.color_code) = (Some(lpcn), Some(ccx));
                }
                d.freq_hz = d.channel.and_then(|c| self.learned(c));
                d.color_code = d.color_code.or(cc);
                d.system = system(self, d.trunk.as_deref().unwrap_or(""));
                let to = if d.call == "group" { "TG " } else { "" };
                d.info = Some(format!(
                    "{}: {} › {to}{} on channel {} slot {}",
                    d.info.take().unwrap_or_default(),
                    trunk::address(d.src),
                    trunk::address(d.dst),
                    d.channel.unwrap_or(0),
                    d.slot.unwrap_or(0)
                ));
                self.report(s, d, 2 * HANG, out);
            }
            Pdu::Release(mut d) => {
                (d.slot, d.color_code) = (Some(slot as u8 + 1), cc);
                d.system = system(self, d.trunk.as_deref().unwrap_or(""));
                self.report(s, d, 2 * HANG, out);
            }
            Pdu::Aloha { syscode } => {
                self.tier3 = true;
                let k = trunk::system_key(syscode);
                self.system = Some(k.clone());
                self.site(
                    s,
                    Some(k.clone()),
                    None,
                    format!("Tier III control channel of {k} (SYScode {syscode:04X})"),
                    out,
                );
            }
            Pdu::Bcast {
                kind,
                p1,
                p2,
                syscode,
            } => {
                self.tier3 = true;
                let info = match kind {
                    0 => {
                        let ch = |lpcn: u32, ccx: u16, w: u16| {
                            (lpcn != 0).then(|| {
                                format!(
                                    "{} LPCN {lpcn} (CC {ccx})",
                                    if w == 1 { "withdrawn" } else { "added" }
                                )
                            })
                        };
                        let v: Vec<String> = [
                            ch(p2 >> 12, p1 >> 6 & 15, p1 >> 1 & 1),
                            ch(p2 & 0xFFF, p1 >> 2 & 15, p1 & 1),
                        ]
                        .into_iter()
                        .flatten()
                        .collect();
                        format!("control channels: {}", v.join(", "))
                    }
                    1 => "call timers".into(),
                    2 => format!("vote now: LPCN {}", p2 & 0xFFF),
                    3 => "local time".into(),
                    4 => "mass registration".into(),
                    5 => match abs {
                        Some((lpcn, _, down, _)) => {
                            self.learn(lpcn, down);
                            format!("LPCN {lpcn} is {:.5} MHz", down / 1e6)
                        }
                        None => format!("channel frequency of LPCN {}", p2 & 0xFFF),
                    },
                    6 => format!(
                        "neighbour {} on LPCN {}",
                        trunk::system_key(p1 << 2),
                        p2 & 0xFFF
                    ),
                    7 => "site parameters".into(),
                    k => format!("announcement {k}"),
                };
                let k = trunk::system_key(syscode);
                self.system.get_or_insert(k.clone());
                self.site(s, Some(k), None, info, out);
            }
            Pdu::Move(lpcn) => {
                let lpcn = match abs {
                    Some((l, _, down, _)) => {
                        self.learn(l, down);
                        l
                    }
                    None => lpcn,
                };
                self.site(
                    s,
                    self.system.clone(),
                    Some(lpcn),
                    format!("control channel moved to LPCN {lpcn}"),
                    out,
                );
            }
            Pdu::CapStatus(frag, rest, b) => {
                let st = &mut self.slots[slot];
                match frag {
                    3 | 2 => st.cap = b,
                    _ if st.cap.is_empty() => return,
                    _ => st.cap.extend_from_slice(&b[3..]),
                }
                if frag == 2 || frag == 0 {
                    return;
                }
                let m = std::mem::take(&mut st.cap);
                let now = trunk::capplus_active(&m);
                let sys = vendor("capplus");
                self.activity(s, "capplus", &sys, now, cc, out);
                self.rest_heard(s, &sys, rest, out);
            }
            Pdu::XptStatus(seq, free, e) => {
                let lsns = 6 * seq + 1..6 * seq + 7;
                let mut now: Vec<_> = self
                    .active
                    .iter()
                    .filter(|a| !lsns.contains(&a.0))
                    .copied()
                    .collect();
                for (i, &(state, addr)) in e.iter().enumerate() {
                    // shortcut: [U] per spec §5.2, state 3 with address 0 = repeater not present
                    // (no usable second source for the XPT site status); check against a capture.
                    if state == 2 || state == 3 && addr != 0 {
                        now.push((6 * seq + i as u8 + 1, addr as u32, state == 3));
                    }
                }
                let sys = vendor("xpt");
                self.activity(s, "xpt", &sys, now, cc, out);
                self.site(s, Some(sys), None, format!("free repeater {free}"), out);
            }
        }
    }

    /// Cap+/XPT: a new list of active LSNs → grants for new calls, releases for ended ones.
    fn activity(
        &mut self,
        s: i64,
        t: &str,
        sys: &str,
        now: Vec<(u8, u32, bool)>,
        cc: Option<u8>,
        out: &mut Vec<Digital>,
    ) {
        let before = std::mem::replace(&mut self.active, now.clone());
        let ev = |kind: &str, &(l, id, group): &(u8, u32, bool)| {
            let (lcn, slot) = trunk::lsn(l);
            Digital {
                protocol: "DMR".into(),
                kind: kind.into(),
                trunk: Some(t.into()),
                system: Some(sys.into()),
                call: if group { "group" } else { "private" }.into(),
                dst: id,
                channel: Some(lcn),
                slot: Some(slot),
                color_code: cc,
                info: Some(format!(
                    "{} {id} {} on LCN {lcn} slot {slot}",
                    if group { "TG" } else { "radio" },
                    if kind == "grant" { "active" } else { "ended" }
                )),
                ..Default::default()
            }
        };
        for a in before.iter().filter(|a| !now.contains(a)) {
            self.report(s, ev("release", a), 0, out);
        }
        for a in now.iter().filter(|a| !before.contains(a)) {
            self.report(s, ev("grant", a), 0, out);
        }
    }
}

/// Puts a location report's position, heading, speed and time on a `data` event.
fn located(d: &mut Digital, r: Option<lrrp::Report>) {
    if let Some(r) = r {
        (d.gps, d.heading_deg, d.speed_raw, d.time) = (r.gps, r.heading_deg, r.speed_raw, r.time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syncs_are_complements_and_far_apart() {
        for p in SYNCS.chunks(2) {
            // Voice and data syncs are symbol-wise complements: every +3 becomes −3.
            assert_eq!(p[0] ^ p[1], 0xAAAA_AAAA_AAAA);
        }
        for (i, a) in SYNCS.iter().enumerate() {
            for b in &SYNCS[i + 1..] {
                assert!((a ^ b).count_ones() >= 10, "{a:x} {b:x}");
            }
        }
    }

    /// Confirmed blocks whose CRC-9 two other decoders computed (SDRTrunk
    /// `ConfirmedDataBlockCRCTest`): rate ½, ¾ and 1, each with its mask.
    #[test]
    fn confirmed_block_crc9_vectors() {
        let hex = |h: &str| -> Vec<u8> {
            (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect()
        };
        for (h, mask) in [
            ("743E6C892461F810A2A06879", 0x0F0),
            ("BF27070AD590BE8277BD154AC2DFFB053E37", 0x1FF),
            ("08D005CE2BE83E109A9297ACF682EEB125ACAB8B6FD3A15E", 0x10F),
            ("00C448454C4C4F21FCA6DD35", 0x0F0),
            ("00724500001C000100004011000055E670A4", 0x1FF),
        ] {
            let b = hex(h);
            let c = ((b[0] & 1) as u16) << 8 | b[1] as u16;
            assert_eq!(crc9(&b[2..], b[0] >> 1, mask), c, "{h}");
        }
    }

    /// A one-block confirmed packet at rate 1 through `data`: header, then the 24-octet block.
    #[test]
    fn rate_1_confirmed_block() {
        let mut d = Dmr::default();
        let mut out = Vec::new();
        let h = [0x03, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0xC8, 0x01, 0x00];
        d.data_header(0, &h, &mut out);
        let mut blk = vec![0u8; 24];
        blk[2..20].copy_from_slice(b"Rate one block 18!");
        let crc = crc32_dmr(&blk[2..20]);
        blk[20..].copy_from_slice(&crc.to_le_bytes());
        let c = crc9(&blk[2..], 0, 0x10F);
        (blk[0], blk[1]) = ((c >> 8) as u8, c as u8);
        let bits = bytes_to_bits(&blk);
        let mut burst = data_burst(1, DT_RATE_1, &[0; 12], SYNCS[1]);
        let info: Vec<bool> = bits[..96].iter().copied().chain([false; 4]).chain(bits[96..].iter().copied()).collect();
        burst[..98].copy_from_slice(&info[..98]);
        burst[166..].copy_from_slice(&info[98..]);
        d.data(0, 0, &burst, &mut out);
        let e = out.pop().unwrap();
        assert_eq!((e.kind.as_str(), e.src, e.dst), ("data", 200, 100));
        assert_eq!(e.info.as_deref(), Some("confirmed data packet · 18 bytes"));
    }

    /// A grant off a Capacity Max site whose CSBK checksums are not the standard ones: the
    /// first copy is dropped, the identical second one read.
    #[test]
    fn repeated_csbk_with_odd_checksum() {
        let mut d = Dmr::default();
        let mut out = Vec::new();
        let mut b = [0xB3, 0x00, 0x02, 0xA0, 0x00, 0x27, 0x0B, 0x00, 0x27, 0x0F, 0, 0];
        let crc = crc_ccitt(&b[..10]) ^ 0xEAAD;
        b[10..].copy_from_slice(&crc.to_be_bytes());
        let burst = data_burst(10, DT_CSBK, &b, SYNCS[0]);
        d.data(1, 0, &burst, &mut out);
        assert!(out.is_empty(), "{out:?}");
        d.data(1, 2880, &burst, &mut out);
        assert_eq!(out.first().and_then(|e| e.channel), Some(42), "{out:?}");
    }

    /// Terminators repeated through a repeater's hang time: the call joined there is reported
    /// once.
    #[test]
    fn repeated_terminators_report_one_call() {
        let mut d = Dmr::default();
        let mut out = Vec::new();
        let lc = [0, 0, 0, 0, 0, 24, 0x40, 0x39, 0x68];
        let b = lc_block(&lc, MASK_TERMINATOR);
        for k in 0..3 {
            d.data(0, k * 1440, &data_burst(12, DT_TERMINATOR, &b, SYNCS[0]), &mut out);
        }
        let kinds: Vec<&str> = out.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["voice_start", "voice_end"], "{out:?}");
    }

    /// CSBK names MMDVMHost knows: call alert (Motorola feature set), radio check and its answer
    /// (IDs swapped), emergency (a group call).
    #[test]
    fn csbk_alert_check_emergency() {
        let mut d = Dmr::default();
        let mut out = Vec::new();
        let mut b = [0x9F, 0x10, 0, 0, 0, 0, 100, 0, 0, 200];
        let mut said = |b: &[u8]| {
            d.csbk(0, 0, b, &mut out);
            let e = out.pop().unwrap();
            (e.info.unwrap(), e.src, e.dst, e.call, e.emergency)
        };
        assert_eq!(said(&b), ("call alert".into(), 200, 100, "private".into(), false));
        (b[0], b[3]) = (0x24, 0x80);
        assert_eq!(said(&b).0, "radio check");
        b[3] = 0;
        assert_eq!(said(&b), ("radio check answer".into(), 100, 200, "private".into(), false));
        b[0] = 0x27;
        assert_eq!(said(&b), ("emergency".into(), 200, 100, "group".into(), true));
    }

    /// Vendor voice LCs: SDRTrunk `LCMessageFactoryTest` (a Motorola call heard on air,
    /// encrypted) and the Hytera private and Capacity Max layouts.
    #[test]
    fn vendor_voice_lc_addresses() {
        let start = |lc: [u8; 9]| {
            let mut out = Vec::new();
            Dmr::default().lc(0, 0, &lc, true, &mut out);
            let d = out.pop().unwrap();
            (d.call, d.src, d.dst, d.encrypted)
        };
        let moto = [0x00, 0x10, 0x40, 0x58, 0x5C, 0xC4, 0x29, 0x83, 0x79];
        assert_eq!(start(moto), ("group".into(), 2_720_633, 5_790_916, true));
        let capmax = [0x10, 0x10, 0x00, 0x58, 0x5C, 0xC4, 0x29, 0x83, 0x79];
        assert_eq!(start(capmax), ("group".into(), 2_720_633, 5_790_916, false));
        let hytera_group = [0x00, 0x68, 0x00, 0x27, 0xFB, 0x5B, 0x27, 0xFB, 0x5C];
        assert_eq!(
            start(hytera_group),
            ("group".into(), 2_620_252, 2_620_251, false)
        );
        let hytera_private = [0x03, 0x68, 0x00, 0x10, 0x00, 0x34, 0x00, 0x2A, 0xF9];
        assert_eq!(start(hytera_private), ("private".into(), 11_001, 52, false));
    }

    #[test]
    fn cach_tact_round_trip() {
        for tc in 0..2 {
            let c = cach(true, tc, 2, 0x1_5A5A);
            let t = HAMMING_7_4
                .correct(val(&TACT_POS.map(|i| c[i])) as u32)
                .unwrap();
            assert_eq!(t >> 3, 0b1000 | (tc as u32) << 2 | 2);
        }
    }

    #[test]
    fn lc_block_checks_with_reed_solomon_and_mask() {
        let lc = [0, 0, 0x40, 0, 0, 9, 0x27, 0x10, 0xE1];
        let b = lc_block(&lc, MASK_VOICE_LC);
        assert_ne!(lc_block(&lc, MASK_TERMINATOR), b);
        assert_eq!(&b[..9], &lc);
    }

    #[test]
    fn alias_and_gps_formats() {
        // 8-bit alias "OZ1RST Demo" (11 octets): header holds 6, block 1 the rest.
        let text = b"OZ1RST Demo";
        let mut bits = vec![false];
        bits.extend(bytes_to_bits(text));
        bits.resize(1 + 48 + 56, false);
        let mut h = [0u8; 7];
        h[0] = 1 << 6 | (text.len() as u8) << 1 | bits[0] as u8;
        h[1..].copy_from_slice(&bits_to_bytes(&bits[1..49]));
        let blk: [u8; 7] = bits_to_bytes(&bits[49..105]).try_into().unwrap();
        assert_eq!(alias_of(&[Some(h), None, None, None]), None);
        assert_eq!(
            alias_of(&[Some(h), Some(blk), None, None]).unwrap(),
            "OZ1RST Demo"
        );
        let lc = [0, 0, 0x0F, 0x09, 0x1E, 0xB8, 0x4F, 0x2C, 0x5D];
        let g = gps_of(&lc);
        assert!(g.lat.abs() <= 90.0 && g.lon.abs() <= 180.0, "{g:?}");
        assert_eq!(text_of(0x14, &[0, b'H', 0, b'i', 0, 0]).unwrap(), "Hi");
        assert_eq!(text_of(0x15, &[b'H', 0, 0xE6, 0]).unwrap(), "Hæ");
        assert_eq!(text_of(3, b"K\xF8b\0").unwrap(), "Køb");
        // ISO 8859-2 (DD 4), -5 (DD 7, Cyrillic) and -15 (DD 0x10, after the missing part 12).
        assert_eq!(text_of(4, b"\xA3\xF3d\xBC").unwrap(), "Łódź");
        assert_eq!(text_of(7, b"\xBC\xD8\xE0").unwrap(), "Мир");
        assert_eq!(text_of(0x10, b"5\xA4").unwrap(), "5€");
    }
}
