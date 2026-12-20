//! DMR trunking PDUs, field extraction only: Tier III (ETSI TS 102 361-4, feature set 0),
//! Motorola Capacity Plus (0x10) and Connect Plus (0x06), Hytera XPT (0x68), and the Short LCs
//! of the CACH. `Dmr` turns them into `grant`/`release`/`site` events.
//!
//! Vendor field positions checked against and ported from SDRTrunk
//! `module/decode/dmr/message/data/{csbk,lc}/{motorola,hytera,shorty}` (GPL-3.0-or-later,
//! © Dennis Sheirer).

use crate::Digital;

/// `n` bits from bit `at` (bit 0 = MSB of octet 0), MSB first.
pub fn field(b: &[u8], at: usize, n: usize) -> u64 {
    (at..at + n).fold(0, |v, i| v << 1 | (b[i / 8] >> (7 - i % 8) & 1) as u64)
}

pub const FID_CAPPLUS: u8 = 0x10;
pub const FID_CONPLUS: u8 = 0x06;
pub const FID_XPT: u8 = 0x68;

/// A trunking CSBK (or MBC), as far as following needs it.
#[derive(Debug, PartialEq)]
pub enum Pdu {
    /// kind "grant": call, src, dst, channel (LPCN/LCN), slot (target), emergency, late_entry,
    /// trunk; info names it.
    Grant(Digital),
    /// kind "release": channel to go to (P_CLEAR: 0 = the TSCC), dst.
    Release(Digital),
    Aloha {
        syscode: u16,
    },
    Bcast {
        kind: u8,
        p1: u16,
        p2: u32,
        syscode: u16,
    },
    /// The TSCC moved to this LPCN.
    Move(u16),
    /// Cap+ site status fragment: (fragment indicator, rest LSN, octets of this block).
    CapStatus(u8, u8, Vec<u8>),
    /// XPT site status: sequence, free repeater, six (state, address) by LSN.
    XptStatus(u8, u8, [(u8, u8); 6]),
}

fn ev(kind: &str, trunk: &str) -> Digital {
    Digital {
        protocol: "DMR".into(),
        kind: kind.into(),
        trunk: Some(trunk.into()),
        ..Default::default()
    }
}

/// Gateway and all-call addresses (TS 102 361-4 A.4) by name.
pub fn address(a: u32) -> String {
    const GW: [&str; 24] = [
        "PSTNI", "PABXI", "LINEI", "IPI", "SUPLI", "SDMI", "REGI", "MSI", "", "DIVERTI", "TSI",
        "DISPATI", "STUNI", "AUTHI", "GPI", "KILLI", "PSTNDI", "PABXDI", "LINEDI", "DISPATDI",
        "ALLMSI", "IPDI", "DGNAI", "TATTSI",
    ];
    match a {
        0xFFFEC0..=0xFFFED7 if !GW[(a - 0xFFFEC0) as usize].is_empty() => {
            GW[(a - 0xFFFEC0) as usize].into()
        }
        0xFFFFFD => "ALLMSIDL".into(),
        0xFFFFFE => "ALLMSIDZ".into(),
        0xFFFFFF => "ALLMSID".into(),
        _ => a.to_string(),
    }
}

/// Tier III / Cap+ / Con+ / XPT trunking CSBK of 10 octets. `tier3`: this carrier is Tier III
/// (decides opcode 0x38).
pub fn csbk(b: &[u8], tier3: bool) -> Option<Pdu> {
    let (op, fid) = (b[0] & 0x3F, b[1]);
    let f = |at, n| field(b, at, n);
    Some(match (fid, op) {
        (0, 0x30..=0x37) | (0, 0x38) if op != 0x38 || tier3 => {
            let (call, name) = match op {
                0x30 | 0x35 => ("private", "private voice grant"),
                0x31 => ("group", "talkgroup voice grant"),
                0x32 => ("group", "broadcast voice grant"),
                0x33 | 0x36 | 0x37 => ("data", "private data grant"),
                _ => ("data", "talkgroup data grant"),
            };
            let mut d = ev("grant", "tier3");
            d.call = call.into();
            d.channel = Some(f(16, 12) as u16);
            d.slot = Some(f(28, 1) as u8 + 1);
            d.late_entry = matches!(op, 0x31 | 0x32) && f(29, 1) == 1;
            d.emergency = f(30, 1) == 1;
            (d.dst, d.src) = (f(32, 24) as u32, f(56, 24) as u32);
            d.info = Some(name.into());
            Pdu::Grant(d)
        }
        (0, 0x2E) => {
            let mut d = ev("release", "tier3");
            d.channel = Some(f(16, 12) as u16);
            d.call = if f(31, 1) == 1 { "group" } else { "private" }.into();
            (d.dst, d.src) = (f(32, 24) as u32, f(56, 24) as u32);
            d.info = Some(format!("channel cleared ({})", address(d.dst)));
            Pdu::Release(d)
        }
        (0, 0x19) => Pdu::Aloha {
            syscode: f(40, 16) as u16,
        },
        (0, 0x28) => Pdu::Bcast {
            kind: f(16, 5) as u8,
            p1: f(21, 14) as u16,
            p2: f(56, 24) as u32,
            syscode: f(40, 16) as u16,
        },
        (0, 0x39) => Pdu::Move(f(44, 12) as u16),
        // Segment indicator 16–17, rest LSN 19–23 (SDRTrunk `CapacityPlusSiteStatus`).
        (FID_CAPPLUS, 0x3E) => Pdu::CapStatus(f(16, 2) as u8, f(19, 5) as u8, b[..10].to_vec()),
        // Source 16–39, talkgroup 40–63, LSN + 1 at 64–68 (= LCN 64–67, slot 68) as in SDRTrunk
        // `ConnectPlusVoiceChannelUser`.
        // shortcut: octet 9 = 3 for a private call comes from one capture (SDRTrunk leaves the
        // octet unknown and takes every call as a talkgroup); check against more captures.
        (FID_CONPLUS, 0x03) => {
            let mut d = ev("grant", "conplus");
            (d.src, d.dst) = (f(16, 24) as u32, f(40, 24) as u32);
            d.channel = Some(f(64, 4) as u16);
            d.slot = Some(f(68, 1) as u8 + 1);
            d.call = if f(72, 8) == 3 { "private" } else { "group" }.into();
            d.info = Some("voice channel grant".into());
            Pdu::Grant(d)
        }
        (FID_CONPLUS, 0x06) => {
            let mut d = ev("grant", "conplus");
            d.dst = f(16, 24) as u32;
            d.channel = Some(f(40, 4) as u16);
            d.slot = Some(f(44, 1) as u8 + 1);
            d.call = "data".into();
            d.info = Some("data channel grant".into());
            Pdu::Grant(d)
        }
        (FID_CONPLUS, 0x0C) => {
            let mut d = ev("release", "conplus");
            d.dst = f(16, 24) as u32;
            d.info = Some("terminate channel grant".into());
            Pdu::Release(d)
        }
        // shortcut: [U] per spec §5.2, XPT site status: the only other decoder's layout of this block
        // differs and has no source we may use; check against a real capture.
        (FID_XPT, 0x0A) => Pdu::XptStatus(
            f(0, 2) as u8,
            f(16, 4) as u8,
            std::array::from_fn(|i| (f(20 + 2 * i, 2) as u8, f(32 + 8 * i, 8) as u8)),
        ),
        _ => return None,
    })
}

/// CG_AP / MV_AP / BC_AP appended block, Cdeftype 0: (LPCN, colour code, downlink Hz, uplink Hz).
pub fn absolute(blk: &[u8]) -> Option<(u16, u8, f64, f64)> {
    let f = |at, n| field(blk, at, n);
    if f(16, 4) != 0 {
        return None;
    }
    let hz = |mhz: u64, k: u64| mhz as f64 * 1e6 + k as f64 * 125.0;
    let (tx, rx) = (hz(f(34, 10), f(44, 13)), hz(f(57, 10), f(67, 13)));
    (50e6..1e9)
        .contains(&rx)
        .then_some((f(22, 12) as u16, f(12, 4) as u8, rx, tx))
}

/// Tier III system identity code: "DMR T3 small 37/3" (model, NET, SITE; PAR left out).
pub fn system_key(syscode: u16) -> String {
    let model = syscode >> 14;
    let net_bits = [9, 7, 4, 2][model as usize];
    let ns = syscode >> 2 & 0xFFF;
    format!(
        "DMR T3 {} {}/{}",
        ["tiny", "small", "large", "huge"][model as usize],
        ns >> (12 - net_bits),
        ns & ((1 << (12 - net_bits)) - 1)
    )
}

/// LSN → (LCN, slot).
pub fn lsn(l: u8) -> (u16, u8) {
    ((l as u16).div_ceil(2), 2 - l % 2)
}

/// Cap+ site status (all blocks joined): (LSN, TG or radio, group) for every active LSN. As
/// SDRTrunk `CapacityPlusSiteStatus` reads it: both voice bitmaps (LSN 1–8, 9–16) always take an
/// octet, each followed by an 8-bit TG per set bit; then an octet whose first bit flags a bitmap of
/// LSN 1–8 with private or data calls, each followed by a 16-bit radio ID.
// shortcut: joining continuation blocks (octets 3–9 each) is per spec §4.2 only; SDRTrunk reads
// each block alone. Check against a real multi-block capture.
pub fn capplus_active(m: &[u8]) -> Vec<(u8, u32, bool)> {
    let mut v = Vec::new();
    let mut at = 3;
    let mut next = || {
        let x = m.get(at).copied();
        at += 1;
        x
    };
    for base in [0u8, 8] {
        let Some(map) = next() else { return v };
        for i in 0..8 {
            if map >> (7 - i) & 1 == 1 {
                let Some(tg) = next() else { return v };
                v.push((base + i + 1, tg as u32, true));
            }
        }
    }
    if next().is_some_and(|flag| flag & 0x80 != 0) {
        let Some(map) = next() else { return v };
        for i in 0..8 {
            if map >> (7 - i) & 1 == 1 {
                let (Some(h), Some(l)) = (next(), next()) else {
                    return v;
                };
                v.retain(|e| e.0 != i + 1);
                v.push((i + 1, u16::from_be_bytes([h, l]) as u32, false));
            }
        }
    }
    v
}

/// A Short LC in the CACH (28 bits), as far as trunking needs it.
#[derive(Debug, PartialEq)]
pub enum Slc {
    /// C_SYS_Parms / P_SYS_Parms: the 16-bit SYScode with PAR = 0.
    SysParms(u16),
    /// Cap+ rest channel: rest LSN, site.
    CapRest(u8, u8),
    /// Con+ control (true) or traffic channel: NET, SITE.
    ConPlus(bool, u16, u8),
    /// XPT: free repeater.
    Xpt(u8),
    Other,
}

pub fn slc(v: u32) -> Slc {
    let f = |at: u32, n: u32| (v >> (28 - at - n) & ((1 << n) - 1)) as u16;
    match f(0, 4) {
        2 | 3 => Slc::SysParms(f(4, 14) << 2),
        // Field positions as SDRTrunk's `CapacityPlusRestChannel`, `HyteraXPTChannel` and
        // `ConnectPlus*Channel` read them.
        15 if f(4, 8) == 0x10 => Slc::CapRest(f(15, 5) as u8, f(20, 5) as u8),
        8 if matches!(f(4, 8), 0 | 0x68) => Slc::Xpt(f(12, 4) as u8),
        9 | 10 => Slc::ConPlus(f(0, 4) == 10, f(4, 12), f(16, 8) as u8),
        _ => Slc::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dmr::{MASK_CSBK, MASK_TERMINATOR, lc_block};
    use crate::fec::crc_ccitt;

    fn checked(b: &[u8; 12], mask: u16) -> &[u8] {
        assert_eq!(
            crc_ccitt(&b[..10]) ^ mask,
            u16::from_be_bytes([b[10], b[11]])
        );
        &b[..10]
    }

    fn grant(p: Option<Pdu>) -> Digital {
        match p {
            Some(Pdu::Grant(d)) => d,
            p => panic!("{p:?}"),
        }
    }

    #[test]
    fn t1_tv_grant() {
        let b = [0xB1, 0, 0, 0x58, 0, 0, 0x09, 0x24, 0x51, 0x45, 0x89, 0x14];
        let d = grant(csbk(checked(&b, MASK_CSBK), true));
        assert_eq!(
            (d.channel, d.slot, d.dst, d.src),
            (Some(5), Some(2), 9, 2_380_101)
        );
        assert!(!d.late_entry && !d.emergency);
        assert_eq!(d.call, "group");
    }

    #[test]
    fn t2_mbc_absolute_grant() {
        let h = [
            0x31, 0, 0xFF, 0xF0, 0, 0, 0x09, 0x24, 0x51, 0x45, 0xA0, 0xC2,
        ];
        let d = grant(csbk(checked(&h, 0xAAAA), true));
        assert_eq!((d.channel, d.slot), (Some(4095), Some(1)));
        let blk = [
            0xB1, 0x01, 0, 0x01, 0x5A, 0xF0, 0xFA, 0x36, 0xD4, 0xB4, 0xFD, 0xC8,
        ];
        let (lpcn, cc, down, up) = absolute(checked(&blk, 0)).unwrap();
        assert_eq!((lpcn, cc, down, up), (5, 1, 438_662_500.0, 431_062_500.0));
    }

    #[test]
    fn t3_t4_t5_aloha_bcast_clear() {
        let b = [0x99, 0, 0x25, 0, 0, 0x52, 0x8D, 0, 0, 0, 0x89, 0x2F];
        assert_eq!(
            csbk(checked(&b, MASK_CSBK), false),
            Some(Pdu::Aloha { syscode: 0x528D })
        );
        assert_eq!(system_key(0x528D), "DMR T3 small 37/3");
        let b = [0xA8, 0, 0, 0x08, 0, 0x52, 0x8D, 0, 0x10, 0, 0xE8, 0xF9];
        let Some(Pdu::Bcast {
            kind: 0,
            p1,
            p2,
            syscode: 0x528D,
        }) = csbk(checked(&b, MASK_CSBK), true)
        else {
            panic!()
        };
        // Colour code CH1 = 1, add; BCAST_CH1 = LPCN 1, CH2 none.
        assert_eq!(
            (p1 >> 6 & 15, p1 >> 1 & 1, p2 >> 12, p2 & 0xFFF),
            (1, 0, 1, 0)
        );
        let b = [
            0xAE, 0, 0, 0, 0xFF, 0xFE, 0xD4, 0xFF, 0xFE, 0xCA, 0xFF, 0x8F,
        ];
        let Some(Pdu::Release(d)) = csbk(checked(&b, MASK_CSBK), true) else {
            panic!()
        };
        assert_eq!(
            (d.channel, address(d.dst), address(d.src)),
            (Some(0), "ALLMSI".into(), "TSI".into())
        );
    }

    #[test]
    fn opcode_0x38_by_tier() {
        let b = [0x38, 0, 0, 0x58, 0, 0, 0x09, 0x24, 0x51, 0x45];
        assert_eq!(grant(csbk(&b, true)).call, "data");
        assert_eq!(csbk(&b, false), None);
    }

    #[test]
    fn c1_c2_capplus_site_status() {
        let b = [0xBE, 0x10, 0xE1, 0, 0, 0, 0, 0, 0, 0, 0x4E, 0x15];
        assert_eq!(
            csbk(checked(&b, MASK_CSBK), false),
            Some(Pdu::CapStatus(3, 1, b[..10].to_vec()))
        );
        assert_eq!(capplus_active(&b[..10]), []);
        assert_eq!(lsn(1), (1, 1));
        let b = [0xBE, 0x10, 0xC3, 0xA0, 0x0B, 0x16, 0, 0, 0, 0, 0x75, 0xA9];
        let Some(Pdu::CapStatus(3, 3, m)) = csbk(checked(&b, MASK_CSBK), false) else {
            panic!()
        };
        assert_eq!(capplus_active(&m), [(1, 11, true), (3, 22, true)]);
        assert_eq!(lsn(3), (2, 1));
    }

    /// Layouts as SDRTrunk reads them: a 5-bit rest LSN, and the private/data list flagged by the
    /// first bit of its octet with one bitmap (LSN 1–8) of 16-bit radio IDs.
    #[test]
    fn capplus_rest_lsn_16_and_private_list() {
        let b = [0xBE, 0x10, 0xD0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(csbk(&b, false), Some(Pdu::CapStatus(3, 16, b.to_vec())));
        let m = [0xBE, 0x10, 0xC1, 0x80, 5, 0, 0x90, 0x40, 0x12, 0x34];
        assert_eq!(capplus_active(&m), [(1, 5, true), (2, 0x1234, false)]);
        assert_eq!(slc(0x800_3000), Slc::Xpt(3));
        assert_eq!(slc(0x868_3000), Slc::Xpt(3));
    }

    #[test]
    fn n1_n2_connect_plus_grants() {
        let b = [
            0x83, 0x06, 0x01, 0xB9, 0xDA, 0x00, 0x04, 0xC0, 0x28, 0x02, 0xAA, 0xFF,
        ];
        let d = grant(csbk(checked(&b, MASK_CSBK), false));
        assert_eq!(
            (d.src, d.dst, d.channel, d.slot, d.call.as_str()),
            (113_114, 1216, Some(2), Some(2), "group")
        );
        let b = [
            0x83, 0x06, 0x02, 0x4D, 0xE7, 0x01, 0xD0, 0x77, 0x10, 0x03, 0xC2, 0xCA,
        ];
        let d = grant(csbk(checked(&b, MASK_CSBK), false));
        assert_eq!(
            (d.src, d.dst, d.channel, d.slot, d.call.as_str()),
            (151_015, 118_903, Some(1), Some(1), "private")
        );
    }

    #[test]
    fn x1_x2_xpt() {
        let b = [0x0A, 0x68, 0x23, 0, 0, 0x34, 0, 0, 0, 0, 0x29, 0xB4];
        let Some(Pdu::XptStatus(0, 2, e)) = csbk(checked(&b, MASK_CSBK), false) else {
            panic!()
        };
        assert_eq!(e[1], (3, 52));
        assert!(e.iter().enumerate().all(|(i, x)| i == 1 || x.0 == 0));
        assert_eq!(lsn(2), (1, 2));
        let lc = [0x49, 0x68, 0x50, 0x10, 0x00, 0x34, 0x00, 0x2A, 0xF9];
        assert_eq!(lc_block(&lc, MASK_TERMINATOR)[9..], [0x1A, 0x77, 0x0C]);
        assert_eq!(
            (field(&lc, 16, 4), field(&lc, 32, 16), field(&lc, 56, 16)),
            (5, 52, 11001)
        );
    }

    #[test]
    fn short_lc_contents() {
        assert_eq!(slc(0x2528C64), Slc::SysParms(0x528C));
        assert_eq!(system_key(0x528C), "DMR T3 small 37/3");
        assert_eq!(slc(0xF100308), Slc::CapRest(3, 1));
    }
}
