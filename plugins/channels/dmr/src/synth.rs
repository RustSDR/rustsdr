//! Transmitter side: valid DMR bursts, dPMR, NXDN, P25, YSF, D-STAR and M17 frames from our own
//! encoders, for the tests and the demo radio. Voice payload is real codec frames: the vocoder
//! test signal (1.8 s of speech-like sound, looped); M17's is Codec 2 3200 (its sung test signal).

use crate::fec::*;
pub use crate::ysf::{DFR, VD1, VD2, VFR};
use crate::{dibits_of, dmr, dpmr, dstar, m17, nxdn, p25, p25p2, symbol, ysf};

/// ±3 deviation (Hz) of each protocol.
pub const DEV_DMR: f64 = 1_944.0;
pub const DEV_DPMR: f64 = 1_050.0;
pub const DEV_NXDN48: f64 = 1_050.0;
pub const DEV_NXDN96: f64 = 2_400.0;
pub const DEV_P25: f64 = 1_800.0;
/// P25 Phase 2 H-DQPSK: ±135° per symbol at 6000 symbols/s, as a discriminator sees it.
pub const DEV_P25P2: f64 = 2_250.0;
pub const DEV_YSF: f64 = 2_100.0;
pub const DEV_M17: f64 = 2_400.0;
/// D-STAR GMSK: peak deviation (h = 0.5 at 4800 bit/s).
pub const DEV_DSTAR: f64 = 1_200.0;

/// 4-FSK frequency track (Hz) at `rate`: each symbol held for its period, edges smoothed over
/// half a symbol.
pub fn fsk4(dibits: &[u8], baud: f64, dev3: f64, rate: f64) -> Vec<f32> {
    let n = (dibits.len() as f64 * rate / baud) as usize;
    let raw: Vec<f32> = (0..n)
        .map(|i| symbol(dibits[(i as f64 * baud / rate) as usize]) * (dev3 / 3.0) as f32)
        .collect();
    let w = ((rate / baud / 2.0).round() as usize).max(1);
    let mut sum = 0.0;
    (0..n)
        .map(|i| {
            sum += raw[i] - if i >= w { raw[i - w] } else { 0.0 };
            sum / w as f32
        })
        .collect()
}

/// Pseudo-random bits standing in for vocoder frames.
fn noise_bits(seed: &mut u32, n: usize) -> Vec<bool> {
    (0..n)
        .map(|_| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            *seed & 1 == 1
        })
        .collect()
}

/// Vocoder frames standing in for speech, starting `seed` frames into the test signal.
struct Speech {
    frames: Vec<Vec<bool>>,
    k: usize,
}

impl Speech {
    fn new(codec: sdr_vocoder::Codec, seed: u32) -> Self {
        Self {
            frames: sdr_vocoder::sample_frames(codec),
            k: seed as usize,
        }
    }

    fn next(&mut self) -> &[bool] {
        self.k += 1;
        &self.frames[(self.k - 1) % self.frames.len()]
    }

    /// `n` frames, each through `encode`, as one bit string.
    fn air(&mut self, n: usize, encode: fn(&[bool]) -> Vec<bool>) -> Vec<bool> {
        (0..n).flat_map(|_| encode(self.next())).collect()
    }
}

use sdr_vocoder::fec::{ambe2450_encode, imbe_encode, vd2_encode};

fn be3(v: u32) -> [u8; 3] {
    let b = v.to_be_bytes();
    [b[1], b[2], b[3]]
}

// ---------- DMR ----------

pub struct DmrCall {
    pub cc: u8,
    pub src: u32,
    pub dst: u32,
    pub group: bool,
    pub encrypted: bool,
    /// Talker alias, sent as 8-bit characters (up to 27).
    pub alias: Option<String>,
    /// GPS position (lat, lon) sent as embedded GPS Info LC.
    pub gps: Option<(f64, f64)>,
    /// Voice superframes (360 ms each).
    pub superframes: usize,
}

fn voice_lc(c: &DmrCall) -> [u8; 9] {
    let flco = if c.group {
        dmr::FLCO_GROUP
    } else {
        dmr::FLCO_PRIVATE
    };
    let mut lc = [
        flco,
        0,
        if c.encrypted { 0x40 } else { 0 },
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    lc[3..6].copy_from_slice(&be3(c.dst));
    lc[6..9].copy_from_slice(&be3(c.src));
    lc
}

/// Talker alias header + blocks (8-bit format).
fn alias_lcs(alias: &str) -> Vec<[u8; 9]> {
    let text: Vec<u8> = alias.bytes().take(27).collect();
    let mut b = vec![false];
    b.extend(bytes_to_bits(&text));
    let blocks = (b.len().saturating_sub(49)).div_ceil(56);
    b.resize(49 + 56 * blocks, false);
    let mut h = [
        dmr::FLCO_ALIAS_HEADER,
        0,
        1 << 6 | (text.len() as u8) << 1 | b[0] as u8,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    h[3..].copy_from_slice(&bits_to_bytes(&b[1..49]));
    let mut v = vec![h];
    for k in 0..blocks {
        let mut lc = [dmr::FLCO_ALIAS_HEADER + 1 + k as u8, 0, 0, 0, 0, 0, 0, 0, 0];
        lc[2..].copy_from_slice(&bits_to_bytes(&b[49 + 56 * k..105 + 56 * k]));
        v.push(lc);
    }
    v
}

fn gps_lc(lat: f64, lon: f64) -> [u8; 9] {
    let la = ((lat * (1u64 << 24) as f64 / 180.0).round() as i64 as u64) & 0xFF_FFFF;
    let lo = ((lon * (1u64 << 25) as f64 / 360.0).round() as i64 as u64) & 0x1FF_FFFF;
    // Reserved 0000, position error 010 (< 200 m).
    let v = 0b010u64 << 49 | lo << 24 | la;
    let mut lc = [dmr::FLCO_GPS, 0, 0, 0, 0, 0, 0, 0, 0];
    lc[2..].copy_from_slice(&v.to_be_bytes()[1..]);
    lc
}

/// One slot's bursts for a voice call: 3 voice LC headers, superframes (embedded LC cycling
/// through the call LC, talker alias and GPS) and a terminator.
pub fn dmr_voice(c: &DmrCall, seed: u32) -> Vec<Vec<bool>> {
    let mut speech = Speech::new(sdr_vocoder::Codec::Ambe2450, seed);
    let lc = voice_lc(c);
    let data_sync = dmr::SYNCS[1];
    let mut v = vec![
        dmr::data_burst(
            c.cc,
            dmr::DT_VOICE_LC,
            &dmr::lc_block(&lc, dmr::MASK_VOICE_LC),
            data_sync
        );
        3
    ];
    let mut embedded = vec![lc];
    if let Some(a) = &c.alias {
        embedded.extend(alias_lcs(a));
    }
    if let Some((la, lo)) = c.gps {
        embedded.push(gps_lc(la, lo));
    }
    for k in 0..c.superframes {
        let e = embedded_encode(&embedded[k % embedded.len()]);
        for n in 0..6 {
            let centre = match n {
                0 => bits(dmr::SYNCS[0], 48),
                1..=4 => dmr::emb_centre(c.cc, [1, 3, 3, 2][n - 1], &e[32 * (n - 1)..32 * n]),
                _ => dmr::emb_centre(c.cc, 0, &[false; 32]),
            };
            v.push(dmr::voice_burst(&speech.air(3, ambe2450_encode), &centre));
        }
    }
    v.push(dmr::data_burst(
        c.cc,
        dmr::DT_TERMINATOR,
        &dmr::lc_block(&lc, dmr::MASK_TERMINATOR),
        data_sync,
    ));
    v
}

/// One slot's bursts for a short text message: 2 preamble CSBKs, a defined-data header (UTF-16BE)
/// and rate ½ blocks ending with the message CRC.
pub fn dmr_sms(cc: u8, src: u32, dst: u32, group: bool, text: &str) -> Vec<Vec<bool>> {
    let sync = dmr::SYNCS[1];
    let mut data: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    while !(data.len() + 4).is_multiple_of(12) {
        data.push(0);
    }
    let crc = crc32_dmr(&data);
    data.extend(crc.to_le_bytes());
    let blocks = data.len() / 12;
    let mut v = Vec::new();
    for left in (1..=2u8).rev() {
        let mut body = [
            0x80 | 0x3D,
            0,
            0x80 | if group { 0x40 } else { 0 },
            left,
            0,
            0,
            0,
            0,
            0,
            0,
        ];
        body[4..7].copy_from_slice(&be3(dst));
        body[7..10].copy_from_slice(&be3(src));
        v.push(dmr::data_burst(
            cc,
            dmr::DT_CSBK,
            &dmr::crc_block(&body, dmr::MASK_CSBK),
            sync,
        ));
    }
    let ab = blocks as u8;
    let mut h = [
        (group as u8) << 7 | (ab >> 4 & 3) << 4 | dmr::DPF_DEFINED_SHORT,
        0b1010 << 4 | (ab & 15),
        0,
        0,
        0,
        0,
        0,
        0,
        0x14 << 2 | 1,
        0,
    ];
    h[2..5].copy_from_slice(&be3(dst));
    h[5..8].copy_from_slice(&be3(src));
    v.push(dmr::data_burst(
        cc,
        dmr::DT_DATA_HEADER,
        &dmr::crc_block(&h, dmr::MASK_DATA_HEADER),
        sync,
    ));
    for b in data.chunks(12) {
        v.push(dmr::data_burst(
            cc,
            dmr::DT_RATE_HALF,
            b.try_into().unwrap(),
            sync,
        ));
    }
    v
}

pub fn dmr_idle(cc: u8) -> Vec<bool> {
    dmr::data_burst(cc, dmr::DT_IDLE, &[0; 12], dmr::SYNCS[1])
}

/// A repeater (BS) transmission as dibits: both slots interleaved with CACH, the shorter slot
/// filled with idle bursts.
pub fn dmr_bs(cc: u8, slot1: &[Vec<bool>], slot2: &[Vec<bool>]) -> Vec<u8> {
    dmr_bs_slc(cc, slot1, slot2, &[])
}

/// [`dmr_bs`] with the Short LCs `slc` sent in turn in the CACH (four bursts each).
pub fn dmr_bs_slc(cc: u8, slot1: &[Vec<bool>], slot2: &[Vec<bool>], slc: &[u32]) -> Vec<u8> {
    let n = slot1.len().max(slot2.len());
    let idle = dmr_idle(cc);
    let frags: Vec<u32> = slc
        .iter()
        .flat_map(|&v| {
            slc_encode(v)
                .chunks(17)
                .map(|c| val(c) as u32)
                .collect::<Vec<_>>()
        })
        .collect();
    let mut bits = Vec::with_capacity(n * 576);
    for k in 0..n {
        for (tc, s) in [slot1, slot2].into_iter().enumerate() {
            let i = 2 * k + tc;
            bits.extend(match frags.len() {
                0 => dmr::cach(true, tc as u8, 0, 0),
                m => dmr::cach(true, tc as u8, [1, 3, 3, 2][i % 4], frags[i % m]),
            });
            bits.extend_from_slice(s.get(k).unwrap_or(&idle));
        }
    }
    dibits_of(&bits)
}

/// Writes `v` into `n` bits from bit `at` (bit 0 = MSB of octet 0).
fn put(b: &mut [u8], at: usize, n: usize, v: u64) {
    for i in 0..n {
        let (o, m) = ((at + i) / 8, 0x80 >> ((at + i) % 8));
        if v >> (n - 1 - i) & 1 == 1 {
            b[o] |= m;
        } else {
            b[o] &= !m;
        }
    }
}

/// A CSBK burst (10 octets + CRC with the CSBK mask).
pub fn dmr_csbk(cc: u8, body: &[u8; 10]) -> Vec<bool> {
    dmr::data_burst(
        cc,
        dmr::DT_CSBK,
        &dmr::crc_block(body, dmr::MASK_CSBK),
        dmr::SYNCS[1],
    )
}

/// A two-block MBC: header (MBC header mask) and last block (CRC unmasked).
pub fn dmr_mbc(cc: u8, header: &[u8; 10], last: &[u8; 10]) -> Vec<Vec<bool>> {
    vec![
        dmr::data_burst(
            cc,
            dmr::DT_MBC_HEADER,
            &dmr::crc_block(header, dmr::MASK_MBC_HEADER),
            dmr::SYNCS[1],
        ),
        dmr::data_burst(
            cc,
            dmr::DT_MBC_CONT,
            &dmr::crc_block(last, 0),
            dmr::SYNCS[1],
        ),
    ]
}

/// Tier III voice grant (TS 102 361-4 §7.1.1): `op` 0x30–0x32, LPCN (4095 = absolute block
/// follows), target slot 1/2, late entry, talkgroup or target, source.
pub fn tier3_grant(op: u8, lpcn: u16, slot: u8, late: bool, dst: u32, src: u32) -> [u8; 10] {
    let mut b = [0x80 | op, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    put(&mut b, 16, 12, lpcn as u64);
    put(&mut b, 28, 1, (slot == 2) as u64);
    put(&mut b, 29, 1, late as u64);
    put(&mut b, 32, 24, dst as u64);
    put(&mut b, 56, 24, src as u64);
    b
}

/// CG_AP last block, Cdeftype 0: colour code and LPCN with its frequencies.
pub fn cg_ap(op: u8, cc: u8, lpcn: u16, rx_hz: f64, tx_hz: f64) -> [u8; 10] {
    let mut b = [0x80 | op, cc & 15, 0, 0, 0, 0, 0, 0, 0, 0];
    let split = |hz: f64| ((hz / 1e6) as u64, ((hz % 1e6) / 125.0).round() as u64);
    put(&mut b, 22, 12, lpcn as u64);
    let (tm, tk) = split(tx_hz);
    let (rm, rk) = split(rx_hz);
    put(&mut b, 34, 10, tm);
    put(&mut b, 44, 13, tk);
    put(&mut b, 57, 10, rm);
    put(&mut b, 67, 13, rk);
    b
}

/// C_ALOHA with the system code (and the site time-synchronised, active connection).
pub fn tier3_aloha(syscode: u16) -> [u8; 10] {
    let mut b = [0x80 | 0x19, 0, 0x25, 0, 0, 0, 0, 0, 0, 0];
    put(&mut b, 40, 16, syscode as u64);
    b
}

/// P_CLEAR to everyone, back to the TSCC.
pub fn tier3_clear() -> [u8; 10] {
    [0x80 | 0x2E, 0, 0, 0, 0xFF, 0xFE, 0xD4, 0xFF, 0xFE, 0xCA]
}

/// C_SYS_Parms (control) or P_SYS_Parms (payload) Short LC for `syscode` (PAR dropped).
pub fn sys_parms_slc(control: bool, syscode: u16, counter: u16) -> u32 {
    let slco = if control { 2 } else { 3 };
    slco << 24 | ((syscode >> 2) as u32) << 10 | (counter as u32 & 0x1FF)
}

/// Capacity Plus site status (single block): rest LSN and the active (LSN, TG) pairs.
pub fn capplus_status(rest: u8, active: &[(u8, u8)]) -> [u8; 10] {
    let mut b = [0x80 | 0x3E, 0x10, 0xC0 | (rest & 31), 0, 0, 0, 0, 0, 0, 0];
    let mut a: Vec<_> = active.iter().filter(|a| (1..=8).contains(&a.0)).collect();
    a.sort();
    for (at, &&(lsn, tg)) in (4..).zip(&a) {
        b[3] |= 0x80 >> (lsn - 1);
        b[at] = tg;
    }
    b
}

/// Capacity Plus rest channel Short LC.
pub fn capplus_rest_slc(rest: u8, site: u8) -> u32 {
    0xF10 << 16 | ((rest as u32) & 31) << 8 | ((site as u32) & 31) << 3
}

/// IPv4 (no options) + UDP around `payload`, with the header checksum (UDP checksum 0).
pub fn ipv4_udp(src: [u8; 4], dst: [u8; 4], sport: u16, dport: u16, payload: &[u8]) -> Vec<u8> {
    let total = (28 + payload.len()) as u16;
    let mut h = vec![0x45, 0, 0, 0, 0, 1, 0, 0, 64, 17, 0, 0];
    h[2..4].copy_from_slice(&total.to_be_bytes());
    h.extend(src);
    h.extend(dst);
    let sum = h
        .chunks(2)
        .map(|w| u16::from_be_bytes([w[0], w[1]]) as u32)
        .sum::<u32>();
    let sum = (sum & 0xFFFF) + (sum >> 16);
    h[10..12].copy_from_slice(&(!(sum as u16 + (sum >> 16) as u16)).to_be_bytes());
    h.extend(sport.to_be_bytes());
    h.extend(dport.to_be_bytes());
    h.extend((8 + payload.len() as u16).to_be_bytes());
    h.extend([0, 0]);
    h.extend_from_slice(payload);
    h
}

/// A MOTOTRBO radio's address on the radio network: 12.x.y.z from its 24-bit ID.
pub fn radio_ip(id: u32) -> [u8; 4] {
    let b = id.to_be_bytes();
    [12, b[1], b[2], b[3]]
}

/// An LRRP immediate location response (request ID 1) with time, position and heading.
pub fn lrrp_location(
    time: (u16, u8, u8, u8, u8, u8),
    lat: f64,
    lon: f64,
    heading_deg: f32,
) -> Vec<u8> {
    let (y, mo, d, h, mi, s) = time;
    let t = (y as u64) << 26
        | (mo as u64) << 22
        | (d as u64) << 17
        | (h as u64) << 12
        | (mi as u64) << 6
        | s as u64;
    let la = ((lat.abs() * 4_294_967_296.0 / 180.0).round() as u32 & 0x7FFF_FFFF)
        | ((lat < 0.0) as u32) << 31;
    let lo = (lon * 4_294_967_296.0 / 360.0).round() as i64 as u32;
    let mut b = vec![0x07, 0, 0x22, 0x03, 0, 0, 1, 0x34];
    b.extend(&t.to_be_bytes()[3..]);
    b.push(0x66);
    b.extend(la.to_be_bytes());
    b.extend(lo.to_be_bytes());
    b.extend([0x56, (heading_deg / 2.0).round() as u8, 0x6C, 0x01, 0x2C]);
    b[1] = (b.len() - 2) as u8;
    b
}

/// Unconfirmed IP packet data (SAP 4) as bursts: data header, rate ½ blocks, message CRC.
pub fn dmr_ip_data(cc: u8, src: u32, dst: u32, group: bool, ip: &[u8]) -> Vec<Vec<bool>> {
    let b = ip_data_blocks(src, dst, group, ip);
    let burst = |dt, x: &[u8; 12]| dmr::data_burst(cc, dt, x, dmr::SYNCS[1]);
    let mut v = vec![burst(dmr::DT_DATA_HEADER, &b[0])];
    v.extend(b[1..].iter().map(|x| burst(dmr::DT_RATE_HALF, x)));
    v
}

/// The 12-octet blocks of [`dmr_ip_data`]: header (with its CRC), then the data blocks.
pub fn ip_data_blocks(src: u32, dst: u32, group: bool, ip: &[u8]) -> Vec<[u8; 12]> {
    let pad = (12 - (ip.len() + 4) % 12) % 12;
    let mut data = ip.to_vec();
    data.resize(ip.len() + pad, 0);
    data.extend(crc32_dmr(&data).to_le_bytes());
    let blocks = data.len() / 12;
    let mut h = [
        (group as u8) << 7 | ((pad >> 4) as u8 & 1) << 4 | dmr::DPF_UNCONFIRMED,
        4 << 4 | (pad as u8 & 15),
        0,
        0,
        0,
        0,
        0,
        0,
        0x80 | blocks as u8,
        0,
    ];
    h[2..5].copy_from_slice(&be3(dst));
    h[5..8].copy_from_slice(&be3(src));
    let mut v = vec![dmr::crc_block(&h, dmr::MASK_DATA_HEADER)];
    v.extend(data.chunks(12).map(|b| <[u8; 12]>::try_from(b).unwrap()));
    v
}

// ---------- dPMR ----------

pub struct DpmrCall {
    /// Channel code number 0–63.
    pub cc: u8,
    pub called: u32,
    pub own: u32,
    pub all_call: bool,
    /// Superframes of 320 ms.
    pub superframes: usize,
}

/// Header, voice superframes and End frame as dibits.
pub fn dpmr_voice(c: &DpmrCall, seed: u32) -> Vec<u8> {
    let mut speech = Speech::new(sdr_vocoder::Codec::Ambe2450, seed);
    let cc = bits(dpmr::CHANNEL_CODES[c.cc as usize & 63] as u64, 24);
    let format = if c.all_call { 0 } else { 1 };
    let mut hi = bits(0, 4);
    hi.extend(bits(c.called as u64, 24));
    hi.extend(bits(c.own as u64, 24));
    hi.extend(bits(format << 2, 9)); // M = 000 (voice), V = 00, F, RES = 00
    hi.extend(bits(0, 11)); // CI: normal header
    let hi = dpmr::encode_field(&hi, dpmr::CRC8, 8, 10);
    let mut b: Vec<bool> = (0..dpmr::PREAMBLE_BITS / 8)
        .flat_map(|_| bits(0x5F, 8))
        .collect();
    b.extend(bits(dpmr::SYNCS[0].0, 48));
    b.extend_from_slice(&hi);
    b.extend_from_slice(&cc);
    b.extend_from_slice(&hi);
    let ids = [c.called >> 12, c.called, c.own >> 12, c.own];
    for _ in 0..c.superframes {
        for (fn_, id) in ids.iter().enumerate() {
            b.extend(if fn_ % 2 == 0 {
                bits(dpmr::SYNCS[1].0, 24)
            } else {
                cc.clone()
            });
            let mut cch = bits(fn_ as u64, 2);
            cch.extend(bits((id & 0xFFF) as u64, 12));
            cch.extend(bits(format << 2, 9));
            cch.extend(bits(0, 18)); // no slow data
            b.extend(dpmr::encode_field(&cch, dpmr::CRC7, 7, 6));
            b.extend(speech.air(4, ambe2450_encode));
        }
    }
    b.extend(bits(dpmr::SYNCS[2].0, 24));
    let end = dpmr::encode_field(&[false; 17], dpmr::CRC7, 7, 0);
    b.extend_from_slice(&end);
    b.extend_from_slice(&end);
    dibits_of(&b)
}

// ---------- NXDN ----------

pub struct NxdnCall {
    pub ran: u8,
    pub src: u16,
    pub dst: u16,
    pub group: bool,
    /// Cipher type (0 = clear, 1 scramble, 2 DES, 3 AES).
    pub cipher: u8,
    /// Superframes of 4 frames.
    pub superframes: usize,
}

fn nxdn_frame(lich: u8, sacch: &[bool], body: &[bool]) -> Vec<u8> {
    let mut d = dibits_of(&bits(nxdn::FSW, 20));
    let mut rest: Vec<u8> = nxdn::lich_bits(lich)
        .into_iter()
        .map(|b| if b { 0b11 } else { 0b01 })
        .collect();
    rest.extend(dibits_of(&[sacch, body].concat()));
    for (x, inv) in rest.iter_mut().zip(nxdn_scramble_seq(182)) {
        *x ^= (inv as u8) << 1;
    }
    d.extend(rest);
    d
}

/// A conventional repeater's outbound voice call: preamble, a frame with two FACCH1 VCALLs,
/// superframes with VCALL in the SACCH, and a TX_REL frame. Dibits.
pub fn nxdn_voice(c: &NxdnCall, seed: u32) -> Vec<u8> {
    let mut speech = Speech::new(sdr_vocoder::Codec::Ambe2450, seed);
    let call_type = if c.group { 1 } else { 4 };
    let msg = |t: u8| {
        let mut m = [
            t,
            0,
            call_type << 5,
            0,
            0,
            0,
            0,
            if t == nxdn::VCALL { c.cipher << 6 } else { 0 },
            0,
            0,
        ];
        m[3..5].copy_from_slice(&c.src.to_be_bytes());
        m[5..7].copy_from_slice(&c.dst.to_be_bytes());
        m
    };
    let single = |m: &[u8; 10]| {
        let f = nxdn::facch1_encode(m);
        nxdn_frame(
            0b1000001,
            &nxdn::sacch_encode(c.ran & 0x3F, &[false; 18]),
            &[f.clone(), f].concat(),
        )
    };
    let vcall = msg(nxdn::VCALL);
    let mut d = dibits_of(&bits(0x5775FD, 24));
    d.extend(single(&vcall));
    let sacch = bytes_to_bits(&vcall[..9]);
    for _ in 0..c.superframes {
        for q in 0..4 {
            let sr = (3 - q as u8) << 6 | c.ran & 0x3F;
            let s = nxdn::sacch_encode(sr, &sacch[18 * q..18 * q + 18]);
            d.extend(nxdn_frame(0b1010111, &s, &speech.air(4, ambe2450_encode)));
        }
    }
    d.extend(single(&msg(nxdn::TX_REL)));
    d
}

/// One RCCH frame: `lich` (0x01 = outbound normal CAC), SR (bit 7 superframe head, bit 6 dual
/// format, RAN) and 18 octets of layer 3. Dibits.
pub fn nxdn_cac(lich: u8, sr: u8, l3: &[u8; 18]) -> Vec<u8> {
    nxdn_frame(lich, &nxdn::cac_encode(sr, l3), &[false; 48])
}

/// A Type-C control channel (RCCH): dual-format CAC frames carrying `msgs` two at a time. Dibits.
pub fn nxdn_control(ran: u8, msgs: &[[u8; 9]]) -> Vec<u8> {
    msgs.chunks(2)
        .flat_map(|m| {
            let mut l3 = [0u8; 18];
            l3[..9].copy_from_slice(&m[0]);
            l3[9..].copy_from_slice(m.get(1).unwrap_or(&m[0]));
            nxdn_cac(0b0000001, 0x40 | ran & 0x3F, &l3)
        })
        .collect()
}

// ---------- P25 ----------

pub struct P25Call {
    pub nac: u16,
    pub src: u32,
    /// Talkgroup (group call) or unit ID.
    pub dst: u32,
    pub group: bool,
    /// 0x80 for clear, e.g. 0x84 for AES-256.
    pub algid: u8,
    pub kid: u16,
    pub emergency: bool,
    /// LDU1 + LDU2 pairs (360 ms each).
    pub superframes: usize,
}

/// A conventional call: HDU, LDU1/LDU2 pairs, TDU. Dibits.
pub fn p25_voice(c: &P25Call, seed: u32) -> Vec<u8> {
    let mut speech = Speech::new(sdr_vocoder::Codec::Imbe, seed);
    let mut seed = seed | 1;
    let encrypted = c.algid != p25::ALGID_CLEAR;
    let mi: [u8; 9] = if encrypted {
        bits_to_bytes(&noise_bits(&mut seed, 72))
            .try_into()
            .unwrap()
    } else {
        [0; 9]
    };
    let tg = if c.group { c.dst as u16 } else { 0 };
    let mut d = p25::frame(c.nac, p25::HDU, &p25::hdu_body(&mi, c.algid, c.kid, tg));
    let mut lc = [0u8; 9];
    lc[2] = (c.emergency as u8) << 7 | (encrypted as u8) << 6;
    if c.group {
        lc[4..6].copy_from_slice(&tg.to_be_bytes());
    } else {
        lc[0] = 0x03;
        lc[3..6].copy_from_slice(&be3(c.dst));
    }
    lc[6..9].copy_from_slice(&be3(c.src));
    for _ in 0..c.superframes {
        for (duid, f) in [
            (p25::LDU1, p25::lc_ldu(&lc)),
            (p25::LDU2, p25::es_ldu(&mi, c.algid, c.kid)),
        ] {
            let body = p25::ldu_body(&f, &speech.air(9, imbe_encode));
            d.extend(p25::frame(c.nac, duid, &body));
        }
    }
    // Group calls end with a plain TDU, unit-to-unit calls with call termination link control.
    d.extend(if c.group {
        p25::frame(c.nac, p25::TDU, &[])
    } else {
        p25::frame(
            c.nac,
            p25::TDULC,
            &p25::lc_tdulc(&[0x0F, 0, 0, 0, 0, 0, 0, 0, 0]),
        )
    });
    d
}

/// A P25 Phase 2 traffic carrier of system `wacn`/`sysid` (NAC of the calls) with `calls[l]` on
/// LCH l (slot l + 1), or MAC_IDLE there (docs/specs/p25p2.md §11). One superframe of idle
/// carrying the network status (MAC 0x7B) unscrambled comes first, so a receiver without the
/// scrambling seed learns it; then per call two FACCH MAC_PTT (offset 1, 0), `superframes` × (4V
/// ×4 + 2V) with its ESS and SACCH MAC_ACTIVE (group voice channel user), MAC_END_PTT, idle.
/// Group calls; AMBE+2 voice from the test signal. Dibits at 6000 symbols/s, for
/// `fsk4(…, 6000.0, DEV_P25P2, rate)`.
pub fn p25p2_voice(wacn: u32, sysid: u16, calls: [Option<&P25Call>; 2], seed: u32) -> Vec<u8> {
    use p25p2::*;
    let nac = calls.iter().flatten().next().map_or(0x293, |c| c.nac);
    let seq = sequence((wacn as u64) << 24 | (sysid as u64) << 12 | nac as u64);
    let net = net_status(wacn, sysid, nac);
    let idle_facch = mac_burst(&mac_pdu(MAC_IDLE, 0, &net, false), D_FACCH_CLEAR);
    let idle_sacch = mac_burst(&mac_pdu(MAC_IDLE, 0, &net, true), D_SACCH_CLEAR);
    let mut speech = Speech::new(sdr_vocoder::Codec::Ambe2450, seed);
    let mut nseed = seed | 1;
    // Per LCH: the bursts of its five voice timeslots per superframe, and its SACCH.
    let lanes: Vec<_> = calls
        .iter()
        .map(|c| {
            let mut v = vec![idle_facch.clone(); 5];
            let Some(c) = c else {
                return (v, None);
            };
            let encrypted = c.algid != p25::ALGID_CLEAR;
            let mi: [u8; 9] = if encrypted {
                bits_to_bytes(&noise_bits(&mut nseed, 72)).try_into().unwrap()
            } else {
                [0; 9]
            };
            let (group, so) = (c.dst as u16, (c.emergency as u8) << 7 | (encrypted as u8) << 6);
            for off in [1, 0] {
                let ptt = mac_pdu(MAC_PTT, off, &ptt_body(&mi, c.algid, c.kid, c.src, group), false);
                v.push(mac_burst(&ptt, D_FACCH));
            }
            let ess = ess_encode(c.algid, c.kid, &mi);
            for _ in 0..c.superframes {
                for n in 0..4 {
                    let f: Vec<Vec<bool>> = (0..4).map(|_| ambe2450_encode(speech.next())).collect();
                    v.push(voice_burst(&f, &ess[4 * n..4 * n + 4]));
                }
                let f: Vec<Vec<bool>> = (0..2).map(|_| ambe2450_encode(speech.next())).collect();
                v.push(voice_burst(&f, &ess[16..]));
            }
            let end = mac_pdu(MAC_END_PTT, 0, &end_ptt_body(nac, c.src, group), false);
            v.push(mac_burst(&end, D_FACCH));
            let active = mac_pdu(MAC_ACTIVE, 0, &group_user(so, group, c.src), true);
            (v, Some(mac_burst(&active, D_SACCH)))
        })
        .collect();
    let n = lanes.iter().map(|l| l.0.len()).max().unwrap_or(0).div_ceil(5) + 1;
    let mut out = Vec::new();
    for sf in 0..n {
        let mut bursts: Vec<Vec<bool>> = (0..10)
            .map(|ts| (lanes[ts % 2].0.get(5 * sf + ts / 2)).unwrap_or(&idle_facch).clone())
            .collect();
        // Timeslot 10 is LCH 1's SACCH, 11 LCH 0's; MAC_ACTIVE while its call is on.
        for l in [1, 0] {
            let (v, active) = &lanes[l];
            // Off from the superframe of its MAC_END_PTT (the last burst).
            let on = sf > 0 && 5 * sf + 5 < v.len();
            bursts.push(active.as_ref().filter(|_| on).unwrap_or(&idle_sacch).clone());
        }
        out.extend(superframe(&bursts, &seq, sf));
    }
    dibits_of(&out)
}

/// A control channel: TSDUs of up to three TSBKs (opcode, 8 argument octets) each. Dibits.
pub fn p25_control(nac: u16, msgs: &[(u8, [u8; 8])]) -> Vec<u8> {
    msgs.chunks(3)
        .flat_map(|c| {
            let body: Vec<bool> = c
                .iter()
                .enumerate()
                .flat_map(|(i, &(op, a))| p25::tsbk_encode(&p25::tsbk(i + 1 == c.len(), op, a)))
                .collect();
            p25::frame(nac, p25::TSDU, &body)
        })
        .collect()
}

// ---------- YSF ----------

pub struct YsfCall {
    pub src: String,
    pub dst: String,
    pub down: String,
    pub up: String,
    /// [`VD1`], [`VD2`], [`VFR`] (voice full rate, IMBE) or [`DFR`] (data full rate, no voice).
    pub mode: u8,
    /// Communication frames (100 ms each).
    pub frames: usize,
    /// DT octets sent in every cycle (V/D mode 2: up to 20), e.g. [`ysf_gps`].
    pub dt: Vec<u8>,
}

/// A short GPS DT sentence for (lat, lon) as Yaesu radios send it (see `ysf.rs`); octets 0 and 3
/// are unknown and sent as 0, the radio type is 0x30.
pub fn ysf_gps(lat: f64, lon: f64) -> Vec<u8> {
    let hund = |v: f64| (v.abs() * 6000.0).round() as u32;
    let (la, lo) = (hund(lat), hund(lon));
    let (ld, lm, lh) = (lo / 6000, lo / 100 % 60, (lo % 100) as u8);
    let digits = format!("{:02}{:02}{:02}", la / 6000, la / 100 % 60, la % 100);
    let flags = [false, false, false, lat >= 0.0, !(10..100).contains(&ld), lon < 0.0];
    let mut b = vec![0, 0x22, 0x62, 0, 0x30];
    b.extend(digits.bytes().zip(flags).map(|(d, f)| d + if f { 0x20 } else { 0 }));
    b.push(match ld {
        0..=9 => ld + 118,
        10..=99 => ld + 28,
        100..=109 => ld + 8,
        _ => ld - 72,
    } as u8);
    b.push((if lm < 10 { lm + 88 } else { lm + 28 }) as u8);
    b.push(lh + 28);
    b.push(0x03);
    b.push(b.iter().fold(0u8, |a, &x| a.wrapping_add(x)));
    b
}

/// Header, communication frames rolling through the callsigns, terminator. Dibits.
pub fn ysf_voice(c: &YsfCall, seed: u32) -> Vec<u8> {
    let codec = if c.mode == VFR {
        sdr_vocoder::Codec::Imbe
    } else {
        sdr_vocoder::Codec::Ambe2450
    };
    let mut speech = Speech::new(codec, seed);
    let pad = |s: &str| {
        let mut v: Vec<u8> = s.bytes().take(10).collect();
        v.resize(10, b' ');
        v
    };
    let csd1 = [pad(&c.dst), pad(&c.src)].concat();
    let csd2 = [pad(&c.down), pad(&c.up)].concat();
    let via = !(c.down.is_empty() && c.up.is_empty());
    let fich = |fi, fn_, ft| ysf::Fich {
        fi,
        cs: 2,
        fn_,
        ft,
        mr: via as u8,
        dt: c.mode,
        sql: true,
        ..Default::default()
    };
    let edge = |fi| {
        ysf::frame(
            &fich(fi, 0, 0),
            &ysf::dch_encode(&csd1),
            &ysf::dch_encode(&csd2),
            &[],
        )
    };
    let mut d = edge(ysf::HC);
    // DT units of `n` octets, padded with spaces.
    let dt = |n: usize| -> Vec<Vec<u8>> {
        c.dt.chunks(n).map(|u| {
            let mut u = u.to_vec();
            u.resize(n, b' ');
            u
        }).collect()
    };
    if c.mode == DFR {
        let mut units = vec![[csd1.clone(), csd2.clone()].concat()];
        units.extend(dt(40));
        let ft = units.len() as u8 - 1;
        for k in 0..c.frames {
            let fn_ = (k % units.len()) as u8;
            let u = &units[fn_ as usize];
            d.extend(ysf::frame(&fich(ysf::CC, fn_, ft), &ysf::dch_encode(&u[..20]), &ysf::dch_encode(&u[20..]), &[]));
        }
        d.extend(edge(ysf::TC));
        return d;
    }
    let mut units: Vec<Vec<u8>> = if c.mode == ysf::VD2 {
        let blank = pad("");
        [
            &csd1[..10],
            &csd1[10..],
            &csd2[..10],
            &csd2[10..],
            &blank,
            &blank,
        ]
        .map(<[u8]>::to_vec)
        .to_vec()
    } else if c.mode == VFR {
        // Voice FR frames carry no DCH (FT 0: no sub-header frame).
        vec![vec![b' '; 20]]
    } else {
        vec![csd1.clone(), csd2.clone(), vec![b' '; 20]]
    };
    if c.mode != VFR {
        units.extend(dt(units[0].len()));
    }
    let ft = units.len() as u8 - 1;
    for k in 0..c.frames {
        let fn_ = (k % units.len()) as u8;
        let voice = match c.mode {
            VD2 => speech.air(5, vd2_encode),
            VFR => speech.air(5, imbe_encode),
            _ => speech.air(5, ambe2450_encode),
        };
        d.extend(ysf::frame(
            &fich(ysf::CC, fn_, ft),
            &ysf::dch_encode(&units[fn_ as usize]),
            &[],
            &voice,
        ));
    }
    d.extend(edge(ysf::TC));
    d
}

// ---------- D-STAR ----------

pub struct DstarCall {
    pub my: String,
    pub suffix: String,
    pub ur: String,
    pub rpt1: String,
    pub rpt2: String,
    /// Slow-data message (20 characters).
    pub message: Option<String>,
    /// D-PRS position (lat, lon).
    pub dprs: Option<(f64, f64)>,
    /// Superframes of 21 frames (420 ms).
    pub superframes: usize,
}

fn aprs_lat_lon(lat: f64, lon: f64) -> String {
    let dm = |v: f64, w: usize, h: [char; 2]| {
        let a = v.abs();
        let m = (a.fract() * 60.0 * 100.0).round() / 100.0;
        format!("{:0w$}{m:05.2}{}", a.trunc() as u32, h[(v < 0.0) as usize])
    };
    format!("{}/{}", dm(lat, 2, ['N', 'S']), dm(lon, 3, ['E', 'W']))
}

/// Bit sync, frame sync, header, voice frames with slow data, end pattern. Bits (1 = +dev).
pub fn dstar_voice(c: &DstarCall, seed: u32) -> Vec<bool> {
    let mut speech = Speech::new(sdr_vocoder::Codec::Ambe2400, seed);
    let from = |p: &str| p.bytes().map(|b| b == b'1').collect::<Vec<_>>();
    let mut b: Vec<bool> = (0..64).map(|i| i % 2 == 0).collect();
    b.extend(from("111011001010000"));
    let h = dstar::header(&c.rpt2, &c.rpt1, &c.ur, &c.my, &c.suffix);
    b.extend(dstar::header_encode(&h));
    let mut blocks: Vec<[u8; 6]> = Vec::new();
    if let Some(m) = &c.message {
        let m = format!("{m:<20}");
        for (n, chunk) in m.as_bytes()[..20].chunks(5).enumerate() {
            let mut blk = [0x40 | n as u8, 0, 0, 0, 0, 0];
            blk[1..].copy_from_slice(chunk);
            blocks.push(blk);
        }
    }
    if let Some((la, lo)) = c.dprs {
        let aprs = format!(
            "{}>API51,DSTAR*:!{}>RustSDR\r",
            c.my.trim(),
            aprs_lat_lon(la, lo)
        );
        let line = format!("$$CRC{:04X},{aprs}", dstar::crc_x25(aprs.as_bytes()));
        for chunk in line.as_bytes().chunks(5) {
            let mut blk = [0x66; 6];
            blk[0] = 0x30 | chunk.len() as u8;
            blk[1..1 + chunk.len()].copy_from_slice(chunk);
            blocks.push(blk);
        }
    }
    if blocks.is_empty() {
        blocks.push([0x66; 6]);
    }
    for sf in 0..c.superframes {
        for fr in 0..21 {
            b.extend(dstar::lsb_bits(&sdr_vocoder::fec::dstar_encode(
                speech.next(),
            )));
            let data = if fr == 0 {
                dstar::RESYNC
            } else {
                let blk = blocks[(sf * 10 + (fr - 1) / 2) % blocks.len()];
                let half = &blk[3 * ((fr - 1) % 2)..][..3];
                std::array::from_fn(|i| half[i] ^ dstar::SLOW_SCRAMBLE[i])
            };
            b.extend(dstar::lsb_bits(&data));
        }
    }
    b.extend((0..32).map(|i| i % 2 == 0));
    b.extend(from("0001001101011110"));
    b
}

/// GMSK frequency track (Hz) at `rate`: NRZ through a Gaussian filter of BT = 0.5.
pub fn gmsk(bits: &[bool], baud: f64, dev: f64, rate: f64) -> Vec<f32> {
    let sps = rate / baud;
    let sigma = 2f64.ln().sqrt() / (2.0 * std::f64::consts::PI * 0.5) * sps;
    let half = (2.0 * sps) as i64;
    let taps: Vec<f64> = (-half..=half)
        .map(|i| (-(i * i) as f64 / (2.0 * sigma * sigma)).exp())
        .collect();
    let norm: f64 = taps.iter().sum();
    let n = (bits.len() as f64 * sps) as usize;
    let nrz: Vec<f64> = (0..n)
        .map(|i| {
            if bits[(i as f64 / sps) as usize] {
                dev
            } else {
                -dev
            }
        })
        .collect();
    (0..n as i64)
        .map(|i| {
            let s: f64 = taps
                .iter()
                .enumerate()
                .map(|(k, t)| t * nrz[(i + k as i64 - half).clamp(0, n as i64 - 1) as usize])
                .sum();
            (s / norm) as f32
        })
        .collect()
}

// ---------- M17 ----------

pub struct M17Call {
    pub src: String,
    pub dst: String,
    /// Channel access number 0–15.
    pub can: u8,
    /// AES-128 (no key: the payload is noise).
    pub encrypted: bool,
    /// Text META, up to 52 characters (one 13-character block per superframe).
    pub text: Option<String>,
    /// GNSS META (lat, lon); takes the place of the text.
    pub gps: Option<(f64, f64)>,
    /// Stream frames (40 ms each).
    pub frames: usize,
}

fn m17_preamble() -> Vec<u8> {
    dibits_of(&bytes_to_bits(&[m17::PREAMBLE; 48]))
}

fn m17_eot() -> Vec<u8> {
    dibits_of(&bits(m17::EOT as u64, 16).repeat(24))
}

fn i24(v: f64, full: f64) -> [u8; 3] {
    let x = (v / full * ((1 << 23) - 1) as f64).round() as i32;
    let b = x.to_be_bytes();
    [b[1], b[2], b[3]]
}

/// Preamble, LSF, stream frames (LICH cycling through the LSF), end of transmission. Dibits.
pub fn m17_voice(c: &M17Call, seed: u32) -> Vec<u8> {
    let mut seed = seed | 1;
    let mut metas: Vec<(u16, [u8; 14])> = Vec::new();
    if c.encrypted {
        let nonce: [u8; 14] = bits_to_bytes(&noise_bits(&mut seed, 112))
            .try_into()
            .unwrap();
        metas.push((2 << 3, nonce));
    } else if let Some((la, lo)) = c.gps {
        let mut m = [0u8; 14];
        (m[0], m[1]) = (0x02, 0x80);
        m[3..6].copy_from_slice(&i24(la, 90.0));
        m[6..9].copy_from_slice(&i24(lo, 180.0));
        metas.push((1 << 5, m));
    } else if let Some(t) = &c.text {
        let blocks: Vec<&[u8]> = t.as_bytes().chunks(13).take(4).collect();
        let used = (1u8 << blocks.len()) - 1;
        for (k, b) in blocks.iter().enumerate() {
            let mut m = [b' '; 14];
            m[0] = used << 4 | 1 << k;
            m[1..1 + b.len()].copy_from_slice(b);
            metas.push((0, m));
        }
    } else {
        metas.push((0, [0; 14]));
    }
    let typ = |extra: u16| 1 | 2 << 1 | extra | (c.can as u16 & 15) << 7;
    let lsfs: Vec<[u8; 30]> = metas
        .iter()
        .map(|(e, m)| m17::lsf(&c.dst, &c.src, typ(*e), m))
        .collect();
    let mut d = m17_preamble();
    d.extend(m17::lsf_frame(&lsfs[0]));
    let speech = sdr_vocoder::codec2::sample_frames();
    for k in 0..c.frames {
        let l = &lsfs[(k / 6) % lsfs.len()];
        let fn_ = k as u16 & 0x7FFF | if k + 1 == c.frames { 0x8000 } else { 0 };
        let payload: [u8; 16] = if c.encrypted {
            bits_to_bytes(&noise_bits(&mut seed, 128))
                .try_into()
                .unwrap()
        } else {
            // Two 20 ms frames, the earlier first.
            let at = |i: usize| speech[(2 * k + i) % speech.len()];
            [at(0), at(1)].concat().try_into().unwrap()
        };
        d.extend(m17::stream_frame(l, k % 6, fn_, &payload));
    }
    d.extend(m17_eot());
    d
}

/// A packet-mode text message (protocol 0x05). Dibits.
pub fn m17_sms(src: &str, dst: &str, can: u8, text: &str) -> Vec<u8> {
    let l = m17::lsf(dst, src, (can as u16 & 15) << 7, &[0; 14]);
    let mut data = vec![0x05];
    data.extend(text.as_bytes());
    data.push(0);
    let mut d = m17_preamble();
    d.extend(m17::lsf_frame(&l));
    d.extend(m17::packet_frames(&data).concat());
    d.extend(m17_eot());
    d
}
