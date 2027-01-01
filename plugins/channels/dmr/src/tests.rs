//! Synthesised transmissions through the whole channel: FM, noise, carrier offset, both polarities.

use super::synth::*;
use super::*;
use std::f32::consts::TAU;

/// 4-FSK at 48 kS/s with 0.2 s of carrier before and after, a carrier offset and Gaussian-ish noise
/// (`noise` 0.25 is about 20 dB carrier-to-noise in 12.5 kHz).
fn modulate(
    dibits: &[u8],
    baud: f64,
    dev: f64,
    offset: f32,
    noise: f32,
    inverted: bool,
) -> Vec<Complex32> {
    fm(&fsk4(dibits, baud, dev, RATE), offset, noise, inverted)
}

/// A frequency track (Hz at [`RATE`]) as FM with carrier around it, offset and noise.
fn fm(track: &[f32], offset: f32, noise: f32, inverted: bool) -> Vec<Complex32> {
    let mut f = vec![0.0; 9_600];
    f.extend_from_slice(track);
    f.extend(vec![0.0; 9_600]);
    let (mut ph, mut x) = (0f32, 0x2468_ACE1u32);
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as f32 / u32::MAX as f32 - 0.5
    };
    f.into_iter()
        .map(|hz| {
            let hz = if inverted { -hz } else { hz };
            ph = (ph + TAU * (hz + offset) / RATE as f32) % TAU;
            let mut g = || (0..4).map(|_| rnd()).sum::<f32>() * noise;
            Complex32::from_polar(1.0, ph) + Complex32::new(g(), g())
        })
        .collect()
}

fn decode(iq: &[Complex32], settings: Value) -> Vec<Digital> {
    let mut ch = DigitalPlugin.create(settings, RATE).unwrap();
    let mut out = ChannelOutput::default();
    for c in iq.chunks(4096) {
        ch.process(c, &mut out);
    }
    assert!(out.events.iter().all(|e| matches!(e.kind.as_str(), "digital" | "digital_symbols" | "decoder_probe")));
    out.events
        .iter()
        .filter(|e| e.kind == "digital")
        .map(|e| serde_json::from_value(e.payload.clone()).unwrap())
        .collect()
}

fn kinds<'a>(ev: &'a [Digital], kind: &str) -> Vec<&'a Digital> {
    ev.iter().filter(|e| e.kind == kind).collect()
}

fn dmr_transmission() -> Vec<u8> {
    let call = DmrCall {
        cc: 1,
        src: 2_620_123,
        dst: 262,
        group: true,
        encrypted: false,
        alias: Some("OZ1RST Demo".into()),
        gps: Some((55.6761, 12.5683)),
        superframes: 8,
    };
    let private = DmrCall {
        cc: 1,
        src: 2_620_456,
        dst: 2_620_789,
        group: false,
        encrypted: true,
        alias: None,
        gps: None,
        superframes: 3,
    };
    let mut slot2 = dmr_sms(1, 2_620_456, 2_620_123, false, "Hej fra DMR – 73!");
    slot2.extend(vec![dmr_idle(1); 4]);
    slot2.extend(dmr_voice(&private, 9));
    dmr_bs(1, &dmr_voice(&call, 7), &slot2)
}

fn check_dmr(ev: &[Digital]) {
    let starts = kinds(ev, "voice_start");
    let s1 = starts
        .iter()
        .find(|e| e.slot == Some(1))
        .expect("slot 1 call");
    assert_eq!(
        (
            s1.protocol.as_str(),
            s1.call.as_str(),
            s1.src,
            s1.dst,
            s1.color_code
        ),
        ("DMR", "group", 2_620_123, 262, Some(1))
    );
    assert!(!s1.encrypted);
    let s2 = starts
        .iter()
        .find(|e| e.slot == Some(2))
        .expect("slot 2 call: {ev:?}");
    assert_eq!(
        (s2.call.as_str(), s2.src, s2.dst, s2.encrypted),
        ("private", 2_620_456, 2_620_789, true)
    );
    let upd = kinds(ev, "voice");
    assert!(
        upd.iter()
            .any(|e| e.alias.as_deref() == Some("OZ1RST Demo")),
        "{ev:?}"
    );
    let g = upd.iter().find_map(|e| e.gps.clone()).expect("gps");
    assert!(
        (g.lat - 55.6761).abs() < 1e-4 && (g.lon - 12.5683).abs() < 1e-4,
        "{g:?}"
    );
    let ends = kinds(ev, "voice_end");
    let e1 = ends.iter().find(|e| e.slot == Some(1)).expect("slot 1 end");
    // 8 superframes of 360 ms.
    assert!((e1.duration_s.unwrap() - 2.9).abs() < 0.3, "{e1:?}");
    // Strong signal: the vocoder FEC finds (almost) no bit errors.
    assert!(e1.ber.unwrap() < 0.5, "{e1:?}");
    assert!(ends.iter().any(|e| e.slot == Some(2)));
    let sms = kinds(ev, "data");
    assert_eq!(sms.len(), 1, "{ev:?}");
    assert_eq!(sms[0].text.as_deref(), Some("Hej fra DMR – 73!"));
    assert_eq!(
        (sms[0].slot, sms[0].src, sms[0].dst),
        (Some(2), 2_620_456, 2_620_123)
    );
    let csbk = kinds(ev, "csbk");
    assert_eq!(csbk.len(), 1, "preambles reported once: {csbk:?}");
    assert_eq!(csbk[0].info.as_deref(), Some("preamble"));
}

#[test]
fn dmr_both_slots_alias_gps_sms() {
    let d = dmr_transmission();
    let ev = decode(
        &modulate(&d, 4800.0, DEV_DMR, 400.0, 0.25, false),
        Value::Null,
    );
    check_dmr(&ev);
}

#[test]
fn dmr_inverted_polarity() {
    let d = dmr_transmission();
    let iq = modulate(&d, 4800.0, DEV_DMR, -300.0, 0.1, true);
    check_dmr(&decode(
        &iq,
        serde_json::json!({"protocol": "dmr", "invert": true}),
    ));
    // The wrong polarity decodes nothing.
    assert!(decode(&iq, serde_json::json!({"protocol": "dmr"})).is_empty());
}

#[test]
fn dpmr_call() {
    let c = DpmrCall {
        cc: 1,
        called: 0x12_FFFF,
        own: 1_234_567,
        all_call: false,
        superframes: 5,
    };
    let d = dpmr_voice(&c, 3);
    for (noise, inv) in [(0.25, false), (0.1, true)] {
        let s = serde_json::json!({"invert": inv});
        let ev = decode(&modulate(&d, 2400.0, DEV_DPMR, 250.0, noise, inv), s);
        let st = kinds(&ev, "voice_start");
        assert_eq!(st.len(), 1, "{ev:?}");
        assert_eq!(
            (
                st[0].protocol.as_str(),
                st[0].call.as_str(),
                st[0].src,
                st[0].dst,
                st[0].color_code
            ),
            ("dPMR", "group", 1_234_567, 0x12_FFFF, Some(1))
        );
        let end = kinds(&ev, "voice_end");
        assert_eq!(end.len(), 1, "{ev:?}");
        // Header + 5 superframes of 320 ms.
        assert!(
            (end[0].duration_s.unwrap() - 1.6).abs() < 0.2,
            "{:?}",
            end[0]
        );
    }
}

#[test]
fn dpmr_late_entry_from_superframes() {
    let c = DpmrCall {
        cc: 40,
        called: 7_654_321,
        own: 1_000_001,
        all_call: false,
        superframes: 4,
    };
    // Cut off the preamble and header (36 + 156 symbols).
    let d = dpmr_voice(&c, 5)[192..].to_vec();
    let ev = decode(
        &modulate(&d, 2400.0, DEV_DPMR, 0.0, 0.1, false),
        Value::Null,
    );
    let st = kinds(&ev, "voice_start");
    assert_eq!(st.len(), 1, "{ev:?}");
    assert_eq!(
        (st[0].call.as_str(), st[0].src, st[0].dst, st[0].color_code),
        ("private", 1_000_001, 7_654_321, Some(40))
    );
}

#[test]
fn nxdn_both_rates() {
    for (baud, dev, name) in [
        (2400.0, DEV_NXDN48, "NXDN48"),
        (4800.0, DEV_NXDN96, "NXDN96"),
    ] {
        let c = NxdnCall {
            ran: 12,
            src: 1001,
            dst: 42,
            group: true,
            cipher: 0,
            superframes: 3,
        };
        let ev = decode(
            &modulate(&nxdn_voice(&c, 1), baud, dev, 300.0, 0.25, false),
            Value::Null,
        );
        let st = kinds(&ev, "voice_start");
        assert_eq!(st.len(), 1, "{name}: {ev:?}");
        assert_eq!(
            (
                st[0].protocol.as_str(),
                st[0].call.as_str(),
                st[0].src,
                st[0].dst,
                st[0].ran
            ),
            (name, "group", 1001, 42, Some(12))
        );
        assert_eq!(kinds(&ev, "voice_end").len(), 1, "{name}: {ev:?}");
        let p = NxdnCall {
            ran: 1,
            src: 7,
            dst: 9,
            group: false,
            cipher: 3,
            superframes: 2,
        };
        let s = serde_json::json!({"protocol": name.to_lowercase(), "invert": true});
        let ev = decode(&modulate(&nxdn_voice(&p, 2), baud, dev, 0.0, 0.1, true), s);
        let st = kinds(&ev, "voice_start");
        assert_eq!(st.len(), 1, "{name}: {ev:?}");
        assert_eq!(
            (st[0].call.as_str(), st[0].src, st[0].dst, st[0].encrypted),
            ("private", 7, 9, true)
        );
    }
}

#[test]
fn protocol_setting_filters() {
    let c = DpmrCall {
        cc: 3,
        called: 1,
        own: 2,
        all_call: true,
        superframes: 2,
    };
    let iq = modulate(&dpmr_voice(&c, 1), 2400.0, DEV_DPMR, 0.0, 0.05, false);
    assert!(decode(&iq, serde_json::json!({"protocol": "dmr"})).is_empty());
    assert!(!decode(&iq, serde_json::json!({"protocol": "dpmr"})).is_empty());
}

/// Every event is of `protocol`; the call starts.
fn only<'a>(ev: &'a [Digital], protocol: &str) -> Vec<&'a Digital> {
    assert!(ev.iter().all(|e| e.protocol == protocol), "{ev:?}");
    let st = kinds(ev, "voice_start");
    assert_eq!(st.len(), 1, "{ev:?}");
    st
}

fn p25_call(group: bool, algid: u8) -> P25Call {
    P25Call {
        nac: 0x293,
        src: 1_234_567,
        dst: if group { 101 } else { 7_654_321 },
        group,
        algid,
        kid: 0x0042,
        emergency: false,
        superframes: 4,
    }
}

#[test]
fn p25_conventional_calls() {
    let d = p25_voice(&p25_call(true, 0x80), 1);
    let ev = decode(
        &modulate(&d, 4800.0, DEV_P25, 350.0, 0.25, false),
        Value::Null,
    );
    let st = only(&ev, "P25");
    assert_eq!(
        (
            st[0].call.as_str(),
            st[0].src,
            st[0].dst,
            st[0].nac,
            st[0].encrypted
        ),
        ("group", 1_234_567, 101, Some(0x293), false)
    );
    let end = kinds(&ev, "voice_end");
    assert_eq!(end.len(), 1, "{ev:?}");
    // HDU + 4 × 360 ms.
    assert!(
        (end[0].duration_s.unwrap() - 1.44).abs() < 0.2,
        "{:?}",
        end[0]
    );
    assert!(end[0].ber.unwrap() < 0.5, "{:?}", end[0]);
    // Encrypted unit-to-unit call, inverted receiver.
    let d = p25_voice(&p25_call(false, 0x84), 2);
    let s = serde_json::json!({"protocol": "p25", "invert": true});
    let ev = decode(&modulate(&d, 4800.0, DEV_P25, -200.0, 0.1, true), s);
    let st = only(&ev, "P25");
    assert_eq!(
        (st[0].call.as_str(), st[0].src, st[0].dst, st[0].encrypted),
        ("private", 1_234_567, 7_654_321, true)
    );
    assert_eq!(st[0].info.as_deref(), Some("AES-256 key 0042"));
    assert_eq!(kinds(&ev, "voice_end").len(), 1, "{ev:?}");
}

#[test]
fn p25_late_entry_learns_encryption_from_ldu2() {
    let d = p25_voice(&p25_call(true, 0x81), 3);
    // Skip the HDU (396 symbols): the call starts at the first LDU1.
    let ev = decode(
        &modulate(&d[396..], 4800.0, DEV_P25, 0.0, 0.1, false),
        Value::Null,
    );
    let st = only(&ev, "P25");
    assert!(st[0].encrypted, "service options say protected: {ev:?}");
    assert!(
        kinds(&ev, "voice")
            .iter()
            .any(|e| e.info.as_deref() == Some("DES-OFB key 0042")),
        "{ev:?}"
    );
}

/// A Phase 2 carrier of the demo system (WACN BEE00, system 3A1, NAC 293) with a call per slot.
fn p25p2_transmission(slot1: &P25Call, slot2: &P25Call) -> Vec<Complex32> {
    let d = p25p2_voice(0xBEE00, 0x3A1, [Some(slot1), Some(slot2)], 5);
    modulate(&d, 6000.0, DEV_P25P2, 300.0, 0.15, false)
}

fn p2_call(dst: u32, algid: u8, kid: u16) -> P25Call {
    P25Call {
        nac: 0x293,
        src: 1_234_567 + dst,
        dst,
        group: true,
        algid,
        kid,
        emergency: false,
        superframes: 4,
    }
}

/// Runs the channel; per block the events, the voice frames found (speech off) and the audio
/// (speech on).
fn run(iq: &[Complex32], settings: Value) -> (Vec<Digital>, Vec<Voice>, Vec<f32>) {
    let s: Settings = serde_json::from_value(settings).unwrap();
    let mut ch = DigitalChannel::new(s.clone(), RATE);
    let mut quiet = DigitalChannel::new(Settings { voice: false, ..s }, RATE);
    let (mut out, mut sink, mut frames) = (ChannelOutput::default(), ChannelOutput::default(), Vec::new());
    for c in iq.chunks(4096) {
        ch.process(c, &mut out);
        quiet.process(c, &mut sink);
        frames.append(&mut quiet.voice);
    }
    let ev = out.events.iter().filter(|e| e.kind == "digital").map(|e| serde_json::from_value(e.payload.clone()).unwrap()).collect();
    (ev, frames, out.audio)
}

/// Two talkgroups on the two slots of one Phase 2 carrier, with noise and a frequency offset,
/// the scrambling seed given as the follower gives it: per-slot calls, 18 frames per superframe
/// per slot, speech on the chosen slot.
#[test]
fn p25_phase2_two_slots_end_to_end() {
    let iq = p25p2_transmission(&p2_call(1001, 0x80, 0), &p2_call(2002, 0x80, 0));
    let seed = 0xBEE00u64 << 24 | 0x3A1 << 12 | 0x293;
    let (ev, frames, audio) = run(&iq, serde_json::json!({"protocol": "p25", "slot": 2, "p25_seed": seed}));
    let mut calls: Vec<_> = ev
        .iter()
        .filter(|e| e.kind.starts_with("voice"))
        .map(|e| (e.kind.as_str(), e.slot, e.dst, e.src, e.encrypted, e.info.as_deref(), e.nac))
        .collect();
    calls.sort_by_key(|c| c.1);
    let s = |kind, slot, dst| (kind, Some(slot), dst, 1_234_567 + dst, false, Some("Phase 2"), Some(0x293));
    assert_eq!(
        calls,
        [s("voice_start", 1, 1001), s("voice_end", 1, 1001), s("voice_start", 2, 2002), s("voice_end", 2, 2002)],
        "{ev:?}"
    );
    let end = kinds(&ev, "voice_end");
    assert!(end.iter().all(|e| (e.duration_s.unwrap() - 1.8).abs() < 0.4), "{end:?}");
    for slot in [1, 2] {
        let f: Vec<_> = frames.iter().filter(|v| v.slot == slot).collect();
        assert_eq!(f.len(), 4 * 18, "slot {slot}");
        assert!(f.iter().all(|v| v.protocol == "P25" && v.frame.len() == 72 && !v.encrypted));
        // The frames are the test signal's: no FEC errors left.
        let errs: u32 = f.iter().map(|v| sdr_vocoder::ambe2450(&v.frame.iter().map(|&b| b == 1).collect::<Vec<_>>()).et).sum();
        assert!(errs < 10, "slot {slot}: {errs} bit errors");
    }
    assert!(rms(&audio) > 0.005, "no speech on slot 2");
}

/// An encrypted call on slot 2 beside a clear one on slot 1, received inverted and with no seed
/// given (it comes from the network status on the idle SACCH): slot 2 is flagged and stays
/// silent, slot 1 is heard.
#[test]
fn p25_phase2_encrypted_slot_stays_muted() {
    let d = p25p2_voice(0xBEE00, 0x3A1, [Some(&p2_call(1001, 0x80, 0)), Some(&p2_call(2002, 0x84, 0x1234))], 7);
    let iq = modulate(&d, 6000.0, DEV_P25P2, -250.0, 0.1, true);
    let (ev, frames, audio) = run(&iq, serde_json::json!({"slot": 2}));
    let st = kinds(&ev, "voice_start");
    let s2 = st.iter().find(|e| e.slot == Some(2)).expect("slot 2 call");
    assert_eq!((s2.dst, s2.encrypted, s2.info.as_deref()), (2002, true, Some("Phase 2 · AES-256 key 1234")));
    assert!(st.iter().any(|e| e.slot == Some(1) && !e.encrypted), "{ev:?}");
    assert!(frames.iter().filter(|v| v.slot == 2).all(|v| v.encrypted));
    assert!(frames.iter().any(|v| v.slot == 1 && !v.encrypted));
    assert!(rms(&audio) < 1e-4, "encrypted slot 2 was played");
    let (_, _, audio) = run(&iq, serde_json::json!({"slot": 1}));
    assert!(rms(&audio) > 0.005, "clear slot 1 not heard");
}

/// Late entry: the ESS alone (no MAC_PTT heard) marks a call encrypted once the call is named
/// by MAC_ACTIVE.
#[test]
fn p25_phase2_late_entry_learns_encryption_from_ess() {
    let d = p25p2_voice(0xBEE00, 0x3A1, [None, Some(&p2_call(2002, 0x81, 0x42))], 3);
    // Skip the idle superframe and the first one (MAC_PTTs): 2 × 2160 symbols.
    let iq = modulate(&d[4320..], 6000.0, DEV_P25P2, 0.0, 0.1, false);
    let seed = 0xBEE00u64 << 24 | 0x3A1 << 12 | 0x293;
    let ev = decode(&iq, serde_json::json!({"p25_seed": seed}));
    let st = kinds(&ev, "voice_start");
    assert!(st.iter().all(|e| e.slot == Some(2) && e.encrypted), "{ev:?}");
    assert!(!st.is_empty(), "{ev:?}");
    assert!(
        ev.iter().any(|e| e.info.as_deref() == Some("Phase 2 · DES-OFB key 0042")),
        "{ev:?}"
    );
}

#[test]
fn p25_control_channel() {
    let base = 851_006_250u32 / 5;
    let b = base.to_be_bytes();
    // Identifier 1: 6.25 kHz spacing (50 × 125 Hz).
    let iden = [0x10, 0x00, 0x00, 50, b[0], b[1], b[2], b[3]];
    let msgs = [
        (p25::IDEN_UP, iden),
        (
            p25::NET_STS_BCST,
            [1, 0xBE, 0xE0, 0x02, 0x93, 0x10, 0x01, 0x70],
        ),
        (p25::RFSS_STS_BCST, [1, 0x02, 0x93, 3, 7, 0x10, 0x01, 0x70]),
        (p25::ADJ_STS_BCST, [1, 0x02, 0x93, 3, 8, 0x10, 0x05, 0x70]),
        (
            p25::U_REG_RSP,
            [0x02, 0x93, 0x12, 0xD6, 0x87, 0x12, 0xD6, 0x87],
        ),
        (
            p25::GRP_V_CH_GRANT,
            [0, 0x10, 0x0A, 0x00, 101, 0x12, 0xD6, 0x87],
        ),
    ];
    let mut d = p25_control(0x293, &msgs);
    // Control channels repeat themselves; repeats are reported once.
    d.extend(d.clone());
    let ev = decode(
        &modulate(&d, 4800.0, DEV_P25, 300.0, 0.25, false),
        Value::Null,
    );
    assert!(ev.iter().all(|e| e.nac == Some(0x293)), "{ev:?}");
    let k: Vec<&str> = ev.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(k, ["site", "site", "site", "control", "control", "grant"]);
    assert_eq!(ev[5].system.as_deref(), Some("P25 BEE00-293 3/7"));
    let infos: Vec<&str> = ev.iter().filter_map(|e| e.info.as_deref()).collect();
    assert_eq!(
        infos,
        [
            "channel plan 1: base 851.00625 MHz, spacing 6.25 kHz",
            "network status: WACN BEE00 system 293, control on 851.01250 MHz",
            "RFSS status: system 293 RFSS 3 site 7, control on 851.01250 MHz",
            "adjacent site: system 293 RFSS 3 site 8 on 851.03750 MHz",
            "registration accepted: unit 1234567 (system 293)",
            "group voice grant: TG 101 from 1234567 on 851.06875 MHz",
        ]
    );
    let g = &ev[5];
    assert_eq!(
        (g.channel, g.freq_hz, g.dst, g.src),
        (Some(0x100A), Some(851_068_750.0), 101, 1_234_567)
    );
}

/// Vectors L1–L3 of the trunking spec: the demo's LRRP report, its IP/UDP packet and DMR blocks.
#[test]
fn lrrp_packet_vectors_l1_l2_l3() {
    let l1 = lrrp_location((2026, 12, 13, 10, 15, 30), 55.6761, 12.5683, 90.0);
    assert_eq!(
        l1,
        [
            0x07, 0x19, 0x22, 0x03, 0x00, 0x00, 0x01, 0x34, 0x1F, 0xAB, 0x1A, 0xA3, 0xDE, 0x66,
            0x4F, 0x2F, 0x0C, 0xA5, 0x08, 0xEF, 0xFD, 0x3C, 0x56, 0x2D, 0x6C, 0x01, 0x2C
        ]
    );
    let ip = ipv4_udp(radio_ip(2_380_101), [12, 0, 0, 100], 4001, 4001, &l1);
    assert_eq!(
        ip[..28],
        [
            0x45, 0x00, 0x00, 0x37, 0x00, 0x01, 0x00, 0x00, 0x40, 0x11, 0x10, 0xE9, 0x0C, 0x24,
            0x51, 0x45, 0x0C, 0x00, 0x00, 0x64, 0x0F, 0xA1, 0x0F, 0xA1, 0x00, 0x23, 0x00, 0x00
        ]
    );
    let b = ip_data_blocks(2_380_101, 100, false, &ip);
    assert_eq!(
        b[0],
        [
            0x02, 0x41, 0x00, 0x00, 0x64, 0x24, 0x51, 0x45, 0x85, 0x00, 0x90, 0xF7
        ]
    );
    assert_eq!(b.len(), 6);
    assert_eq!(
        b[5],
        [
            0xFD, 0x3C, 0x56, 0x2D, 0x6C, 0x01, 0x2C, 0x00, 0x4D, 0x88, 0x1F, 0x57
        ]
    );
}

/// A Tier III control channel (C_SYS_Parms in the CACH, C_ALOHA, an MBC absolute grant and its
/// late-entry repeats) with an LRRP report on the other slot.
#[test]
fn dmr_tier3_control_channel_and_lrrp() {
    let sys = 0x528D;
    let mut s1 = vec![dmr_csbk(1, &tier3_aloha(sys)); 6];
    s1.extend(dmr_mbc(
        1,
        &tier3_grant(0x31, 4095, 2, false, 9, 2_380_101),
        &cg_ap(0x31, 1, 5, 438_662_500.0, 431_062_500.0),
    ));
    s1.extend(vec![
        dmr_csbk(
            1,
            &tier3_grant(0x31, 5, 2, true, 9, 2_380_101)
        );
        4
    ]);
    s1.extend(vec![dmr_csbk(1, &tier3_clear()); 2]);
    let ip = ipv4_udp(
        radio_ip(2_380_101),
        [12, 0, 0, 100],
        4001,
        4001,
        &lrrp_location((2026, 12, 13, 10, 15, 30), 55.6761, 12.5683, 90.0),
    );
    let mut s2 = vec![dmr_idle(1); 4];
    s2.extend(dmr_ip_data(1, 2_380_101, 100, false, &ip));
    let d = dmr_bs_slc(1, &s1, &s2, &[sys_parms_slc(true, sys, 100)]);
    let ev = decode(
        &modulate(&d, 4800.0, DEV_DMR, 300.0, 0.25, false),
        Value::Null,
    );
    let site = kinds(&ev, "site");
    assert!(
        site.iter()
            .any(|e| e.system.as_deref() == Some("DMR T3 small 37/3")
                && e.trunk.as_deref() == Some("tier3")),
        "{ev:?}"
    );
    let g = kinds(&ev, "grant");
    assert_eq!(g.len(), 1, "late-entry repeats are one grant: {ev:?}");
    assert_eq!(
        (g[0].channel, g[0].slot, g[0].freq_hz, g[0].dst, g[0].src),
        (Some(5), Some(2), Some(438_662_500.0), 9, 2_380_101)
    );
    assert_eq!(g[0].system.as_deref(), Some("DMR T3 small 37/3"));
    let r = kinds(&ev, "release");
    assert_eq!((r.len(), r[0].channel), (1, Some(0)));
    let data = kinds(&ev, "data");
    let gps = data
        .iter()
        .find_map(|e| e.gps.clone())
        .expect("LRRP position");
    assert!((gps.lat - 55.6761).abs() < 1e-6 && (gps.lon - 12.5683).abs() < 1e-6);
    assert_eq!(
        (data[0].src, data[0].heading_deg, data[0].info.as_deref()),
        (2_380_101, Some(90.0), Some("LRRP location"))
    );
}

/// Capacity Plus rest channel: activity appears as a grant per active LSN and a release when it
/// goes; the rest channel is reported as a site event.
#[test]
fn capacity_plus_rest_channel() {
    let mut s1 = vec![dmr_csbk(1, &capplus_status(1, &[])); 4];
    s1.extend(vec![dmr_csbk(1, &capplus_status(1, &[(3, 11)])); 4]);
    let mut d = dmr_bs_slc(1, &s1, &[], &[capplus_rest_slc(1, 1)]);
    d.extend(dmr_bs_slc(
        1,
        &vec![dmr_csbk(1, &capplus_status(2, &[])); 4],
        &[],
        &[capplus_rest_slc(2, 1)],
    ));
    let ev = decode(
        &modulate(&d, 4800.0, DEV_DMR, 300.0, 0.25, false),
        Value::Null,
    );
    let g = kinds(&ev, "grant");
    assert_eq!(g.len(), 1, "{ev:?}");
    assert_eq!(
        (g[0].channel, g[0].slot, g[0].dst, g[0].system.as_deref()),
        (Some(2), Some(1), 11, Some("Cap+ CC 1"))
    );
    assert_eq!(kinds(&ev, "release").len(), 1);
    let rest: Vec<_> = kinds(&ev, "site")
        .iter()
        .filter_map(|e| e.channel.zip(e.slot))
        .collect();
    assert_eq!(rest, [(1, 1), (1, 2)]);
}

/// NXDN Type-C control channel: a voice call assignment and its duplicates are one grant.
#[test]
fn nxdn_type_c_control_channel() {
    let a = [0x04, 0x00, 0x20, 0x03, 0xE9, 0x00, 0xC8, 0x10, 0x11];
    let mut dup = a;
    dup[0] = 0x05;
    let d = nxdn_control(5, &[a, dup, dup, dup]);
    let ev = decode(
        &modulate(&d, 2400.0, DEV_NXDN48, 200.0, 0.2, false),
        Value::Null,
    );
    let g = kinds(&ev, "grant");
    assert_eq!(g.len(), 1, "{ev:?}");
    assert_eq!(
        (
            g[0].protocol.as_str(),
            g[0].src,
            g[0].dst,
            g[0].channel,
            g[0].ran
        ),
        ("NXDN48", 1001, 200, Some(17), Some(5))
    );
}

/// NXDN Type-C control channel end to end: SITE_INFO (single format) and a VCALL_ASSGN of a
/// 9600 bit/s call (dual format, docs/specs/nxdn-cc.md W1/W2 with the grant on channel 100);
/// inbound frames (LICH 0x08, 0x18) are not decoded.
#[test]
fn nxdn_control_channel_site_and_assignment() {
    let site = [
        0x18, 0x00, 0x50, 0x11, 0x49, 0x01, 0x93, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
        0x2A, 0x95, 0x3C,
    ];
    let grant = [
        0x04, 0x80, 0x22, 0x03, 0xE9, 0x00, 0xC8, 0x10, 0x64, 0x1B, 0x00, 0x50, 0x12, 0x09, 0x3C,
        0x00, 0x00, 0x00,
    ];
    let mut d = Vec::new();
    for _ in 0..3 {
        d.extend(nxdn_cac(0x01, 0x91, &site));
        d.extend(nxdn_cac(0x01, 0x51, &grant));
    }
    // Inbound CAC (direction 0) with an assignment of its own: ignored.
    let mut other = grant;
    other[8] = 0x65;
    d.extend(nxdn_cac(0x08, 0x51, &other));
    d.extend(nxdn_cac(0x18, 0x51, &other));
    for (baud, dev) in [(2400.0, DEV_NXDN48), (4800.0, DEV_NXDN96)] {
        let ev = decode(&modulate(&d, baud, dev, 200.0, 0.1, false), Value::Null);
        let s = kinds(&ev, "site");
        assert_eq!(s.len(), 1, "{ev:?}");
        assert_eq!(
            (s[0].channel, s[0].system.as_deref(), s[0].ran),
            (Some(677), Some("NXDN G 5"), Some(17))
        );
        let g = kinds(&ev, "grant");
        assert_eq!(g.len(), 1, "{ev:?}");
        assert_eq!(
            (
                g[0].protocol.as_str(),
                g[0].src,
                g[0].dst,
                g[0].channel,
                g[0].emergency,
                g[0].system.as_deref(),
                g[0].trunk.as_deref()
            ),
            (
                "NXDN96",
                1001,
                200,
                Some(100),
                true,
                Some("NXDN G 5"),
                Some("nxdn")
            )
        );
    }
}

fn ysf_call(mode: u8) -> YsfCall {
    YsfCall {
        src: "OZ9TST".into(),
        dst: "ALL".into(),
        down: "OZ0RPT".into(),
        up: "OZ0RPT".into(),
        mode,
        frames: 12,
        dt: Vec::new(),
    }
}

#[test]
fn ysf_calls_and_late_entry() {
    for mode in [ysf::VD2, ysf::VD1] {
        let d = ysf_voice(&ysf_call(mode), 4);
        let ev = decode(
            &modulate(&d, 4800.0, DEV_YSF, 300.0, 0.25, false),
            Value::Null,
        );
        let st = only(&ev, "YSF");
        assert_eq!(
            (
                st[0].src_call.as_deref(),
                st[0].dst_call.as_deref(),
                st[0].call.as_str()
            ),
            (Some("OZ9TST"), Some("ALL"), "group")
        );
        let mode_name = if mode == ysf::VD2 {
            "V/D mode 2"
        } else {
            "V/D mode 1"
        };
        assert_eq!(
            st[0].info.as_deref(),
            Some(format!("{mode_name} · DL OZ0RPT · UL OZ0RPT").as_str())
        );
        let end = kinds(&ev, "voice_end");
        assert_eq!(end.len(), 1, "{ev:?}");
        // Header + 12 frames + terminator of 100 ms.
        assert!(
            (end[0].duration_s.unwrap() - 1.4).abs() < 0.15,
            "{:?}",
            end[0]
        );
    }
    // Without the header: the callsigns come from the rolling frames.
    let d = ysf_voice(&ysf_call(ysf::VD2), 5);
    let ev = decode(
        &modulate(&d[480 * 2..], 4800.0, DEV_YSF, 0.0, 0.1, false),
        Value::Null,
    );
    let st = only(&ev, "YSF");
    assert_eq!(st[0].src_call.as_deref(), Some("OZ9TST"), "{ev:?}");
}

#[test]
fn ysf_gps_and_text_in_the_data_part() {
    let gps = ysf_gps(55.6761, 12.5683);
    for (mode, dt, frames) in [(ysf::VD2, gps.clone(), 16), (ysf::VD1, gps.clone(), 12), (DFR, gps, 4), (DFR, b"Hej fra OZ9TST".to_vec(), 4)] {
        let c = YsfCall { dt: dt.clone(), frames, ..ysf_call(mode) };
        let ev = decode(&modulate(&ysf_voice(&c, 3), 4800.0, DEV_YSF, 200.0, 0.2, false), Value::Null);
        let st = only(&ev, "YSF");
        assert_eq!(st[0].src_call.as_deref(), Some("OZ9TST"), "{ev:?}");
        let end = kinds(&ev, "voice_end");
        assert_eq!(end.len(), 1, "mode {mode}: {ev:?}");
        if dt[0] == 0 {
            let g = end[0].gps.clone().unwrap_or_else(|| panic!("mode {mode}: {ev:?}"));
            assert!((g.lat - 55.6761).abs() < 2e-4 && (g.lon - 12.5683).abs() < 2e-4, "{g:?}");
            assert!(end[0].text.is_none());
        } else {
            assert_eq!(end[0].text.as_deref(), Some("Hej fra OZ9TST"), "{ev:?}");
        }
        // Reported once, in a `voice` event, not every cycle.
        assert_eq!(kinds(&ev, "voice").len(), 1, "mode {mode}: {ev:?}");
    }
}

#[test]
fn dstar_call_with_message_and_dprs() {
    let c = DstarCall {
        my: "OZ9TST".into(),
        suffix: "ID51".into(),
        ur: "CQCQCQ".into(),
        rpt1: "OZ0DS  B".into(),
        rpt2: "OZ0DS  G".into(),
        message: Some("Hej fra RustSDR".into()),
        dprs: Some((55.6761, 12.5683)),
        superframes: 6,
    };
    let b = dstar_voice(&c, 6);
    for (inv, noise, offset) in [(false, 0.25, 400.0), (true, 0.1, -250.0)] {
        let iq = fm(&gmsk(&b, 4800.0, DEV_DSTAR, RATE), offset, noise, inv);
        let ev = decode(&iq, serde_json::json!({"invert": inv}));
        let st = only(&ev, "D-Star");
        assert_eq!(
            (
                st[0].src_call.as_deref(),
                st[0].dst_call.as_deref(),
                st[0].info.as_deref()
            ),
            (
                Some("OZ9TST/ID51"),
                Some("CQCQCQ"),
                Some("RPT1 OZ0DS B · RPT2 OZ0DS G")
            )
        );
        let upd = kinds(&ev, "voice");
        assert!(
            upd.iter()
                .any(|e| e.text.as_deref() == Some("Hej fra RustSDR")),
            "{ev:?}"
        );
        let g = upd.iter().find_map(|e| e.gps.clone()).expect("D-PRS");
        assert!(
            (g.lat - 55.6761).abs() < 1e-3 && (g.lon - 12.5683).abs() < 1e-3,
            "{g:?}"
        );
        let end = kinds(&ev, "voice_end");
        assert_eq!(end.len(), 1, "{ev:?}");
        assert!(
            (end[0].duration_s.unwrap() - 2.6).abs() < 0.2,
            "{:?}",
            end[0]
        );
    }
}

fn m17_call() -> M17Call {
    M17Call {
        src: "OZ9TST".into(),
        dst: "@ALL".into(),
        can: 3,
        encrypted: false,
        text: Some("RustSDR M17 demo, 73 de OZ9TST".into()),
        gps: None,
        frames: 60,
    }
}

#[test]
fn m17_stream_text_late_entry_and_encryption() {
    let d = m17_voice(&m17_call(), 7);
    let ev = decode(
        &modulate(&d, 4800.0, DEV_M17, 300.0, 0.25, false),
        Value::Null,
    );
    let st = only(&ev, "M17");
    assert_eq!(
        (
            st[0].src_call.as_deref(),
            st[0].dst_call.as_deref(),
            st[0].info.as_deref()
        ),
        (Some("OZ9TST"), Some("@ALL"), Some("voice · CAN 3"))
    );
    // The 30-character text needs 3 META blocks, one per superframe.
    assert!(
        kinds(&ev, "voice")
            .iter()
            .any(|e| e.text.as_deref() == Some("RustSDR M17 demo, 73 de OZ9TST")),
        "{ev:?}"
    );
    let end = kinds(&ev, "voice_end");
    assert_eq!(end.len(), 1, "{ev:?}");
    assert!(
        (end[0].duration_s.unwrap() - 2.44).abs() < 0.1,
        "{:?}",
        end[0]
    );
    // Late entry: no preamble or LSF; the LICH gives the LSF back.
    let ev = decode(
        &modulate(&d[192 * 2 + 192 * 3..], 4800.0, DEV_M17, 0.0, 0.1, false),
        Value::Null,
    );
    let st = only(&ev, "M17");
    assert_eq!(st[0].src_call.as_deref(), Some("OZ9TST"));
    // Encrypted, with a position instead (positions are only sent in the clear).
    let enc = M17Call {
        encrypted: true,
        text: None,
        frames: 12,
        ..m17_call()
    };
    let ev = decode(
        &modulate(&m17_voice(&enc, 8), 4800.0, DEV_M17, 0.0, 0.1, false),
        Value::Null,
    );
    let st = only(&ev, "M17");
    assert!(st[0].encrypted);
    assert_eq!(st[0].info.as_deref(), Some("voice · AES-128 · CAN 3"));
    let pos = M17Call {
        text: None,
        gps: Some((55.6761, 12.5683)),
        frames: 12,
        ..m17_call()
    };
    let ev = decode(
        &modulate(&m17_voice(&pos, 9), 4800.0, DEV_M17, 0.0, 0.1, false),
        Value::Null,
    );
    let g = only(&ev, "M17")[0].gps.clone().expect("GNSS");
    assert!(
        (g.lat - 55.6761).abs() < 1e-4 && (g.lon - 12.5683).abs() < 1e-4,
        "{g:?}"
    );
}

#[test]
fn m17_packet_sms() {
    let text = "Hej fra M17 packet mode! A message longer than one 25-octet frame.";
    let d = m17_sms("OZ9TST", "OZ1RST", 0, text);
    let ev = decode(
        &modulate(&d, 4800.0, DEV_M17, 300.0, 0.25, false),
        Value::Null,
    );
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(
        (
            ev[0].kind.as_str(),
            ev[0].protocol.as_str(),
            ev[0].text.as_deref(),
            ev[0].src_call.as_deref()
        ),
        ("data", "M17", Some(text), Some("OZ9TST"))
    );
}

#[test]
fn m17_lost_frames_play_as_silence() {
    let c = M17Call {
        frames: 30,
        ..m17_call()
    };
    let mut iq = modulate(&m17_voice(&c, 5), 4800.0, DEV_M17, 300.0, 0.05, false);
    // A fade of about two frames in the middle of the call.
    let mid = iq.len() / 2;
    let fade = (0.08 * RATE) as usize;
    iq[mid..mid + fade].iter_mut().for_each(|x| *x = Complex32::new(0.0, 0.0));
    let v = frames_of(&iq, "m17");
    let lost = v.iter().filter(|f| f.frame.is_empty()).count();
    assert!((1..=3).contains(&lost), "{lost} silent frames");
    assert!((28..=30).contains(&v.len()), "{} frames in all", v.len());
    let mut pcm = Vec::new();
    Mbe::default().decode("M17", &[], &mut pcm);
    assert_eq!(pcm, vec![0; 320], "a lost frame is 40 ms of silence");
}

#[test]
fn m17_codec2_voice_plays() {
    let c = M17Call {
        frames: 30,
        ..m17_call()
    };
    let iq = modulate(&m17_voice(&c, 5), 4800.0, DEV_M17, 300.0, 0.1, false);
    // The stream payloads come back (P2 depunctured, Viterbi decoded) as sent, in order.
    let sample = sdr_vocoder::codec2::sample_frames();
    let sent = |k: usize| [sample[2 * k % 80], sample[(2 * k + 1) % 80]].concat();
    let v = frames_of(&iq, "m17");
    assert!(v.len() >= 28, "{} frames", v.len());
    let mut at = 0;
    for f in &v {
        assert!(f.protocol == "M17" && !f.encrypted);
        at = (at..30).find(|&k| sent(k) == f.frame).expect("in order") + 1;
    }
    let a = audio(&iq, Value::Null);
    assert!(
        rms(&a) > 0.02 && a.iter().all(|x| x.abs() < 1.0),
        "{}",
        rms(&a)
    );
    // Encrypted M17 is never heard.
    let enc = M17Call {
        encrypted: true,
        text: None,
        ..c
    };
    let iq = modulate(&m17_voice(&enc, 5), 4800.0, DEV_M17, 0.0, 0.1, false);
    assert!(frames_of(&iq, "m17").iter().all(|f| f.encrypted));
    assert!(audio(&iq, Value::Null).iter().all(|&x| x == 0.0));
    // Voice + data (1600): 8 octets give 40 ms.
    let mut pcm = Vec::new();
    Mbe::default().decode(
        "M17",
        &[0x48, 0xF6, 0x63, 0x4E, 0x70, 0x4C, 0x60, 0xDF],
        &mut pcm,
    );
    assert_eq!(pcm.len(), 320);
}

#[test]
fn auto_mode_keeps_protocols_apart() {
    let p25 = modulate(
        &p25_voice(&p25_call(true, 0x80), 1),
        4800.0,
        DEV_P25,
        0.0,
        0.25,
        false,
    );
    let ysf = modulate(
        &ysf_voice(&ysf_call(ysf::VD2), 2),
        4800.0,
        DEV_YSF,
        0.0,
        0.25,
        false,
    );
    let m17 = modulate(
        &m17_voice(&m17_call(), 3),
        4800.0,
        DEV_M17,
        0.0,
        0.25,
        false,
    );
    let dmr = modulate(&dmr_transmission(), 4800.0, DEV_DMR, 0.0, 0.25, false);
    for (iq, name) in [(p25, "P25"), (ysf, "YSF"), (m17, "M17")] {
        only(&decode(&iq, Value::Null), name);
        // And the protocol setting picks it alone.
        let s = serde_json::json!({"protocol": name.to_lowercase()});
        assert!(!decode(&iq, s).is_empty(), "{name}");
        assert!(
            decode(&iq, serde_json::json!({"protocol": "dstar"})).is_empty(),
            "{name}"
        );
    }
    let ev = decode(&dmr, Value::Null);
    assert!(ev.iter().all(|e| e.protocol == "DMR"), "{ev:?}");
}

/// The symbol diagram: four bands at ±1 and ±1/3 while an M17 or DMR call decodes, none on noise.
#[test]
fn m17_symbol_diagram() {
    let iq = modulate(&m17_voice(&m17_call(), 7), 4800.0, DEV_M17, 300.0, 0.05, false);
    let scopes = |iq: &[Complex32], protocol: &str| {
        let mut ch = DigitalPlugin.create(serde_json::json!({ "protocol": protocol }), RATE).unwrap();
        let mut out = ChannelOutput::default();
        for c in iq.chunks(4096) {
            ch.process(c, &mut out);
        }
        out.events.into_iter().filter(|e| e.kind == "digital_symbols").map(|e| e.payload).collect::<Vec<_>>()
    };
    let s = scopes(&iq, "m17");
    assert!(!s.is_empty() && s.iter().all(|p| p["protocol"] == "M17"), "{s:?}");
    let v: Vec<f64> = s.iter().flat_map(|p| p["symbols"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap())).collect();
    assert_eq!(v.len() % SCOPE, 0);
    let near = |x: f64| [-1.0, -1.0 / 3.0, 1.0 / 3.0, 1.0].iter().any(|l| (x - l).abs() < 0.15);
    assert!(v.iter().filter(|&&x| near(x)).count() * 10 >= v.len() * 9, "{v:?}");
    for l in [-1.0, -1.0 / 3.0, 1.0 / 3.0, 1.0] {
        assert!(v.iter().any(|x| (x - l).abs() < 0.15), "no symbols at {l}");
    }
    // The same for the other protocols, DMR here.
    let d = scopes(&modulate(&dmr_transmission(), 4800.0, DEV_DMR, 400.0, 0.1, false), "dmr");
    assert!(!d.is_empty() && d.iter().all(|p| p["protocol"] == "DMR"), "{d:?}");
    // Noise: syncs may match by chance, but nothing decodes, so no diagram.
    let mut x = 0x1357_9BDFu32;
    let noise: Vec<Complex32> = (0..2 * RATE as usize)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            Complex32::from_polar(1.0, x as f32 / u32::MAX as f32 * TAU)
        })
        .collect();
    assert!(scopes(&noise, "auto").is_empty());
}

#[test]
fn noise_alone_decodes_nothing() {
    let mut x = 0x1357_9BDFu32;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as f32 / u32::MAX as f32 - 0.5
    };
    let iq: Vec<Complex32> = (0..3 * RATE as usize)
        .map(|_| Complex32::new(rnd(), rnd()))
        .collect();
    assert!(decode(&iq, Value::Null).is_empty());
}

#[test]
fn conformance() {
    sdr_plugin_api::test_rx_channel(&DigitalPlugin);
}

// ---------- Speech ----------

/// The vocoder frames the protocol decoders found (speech off, so they are left in the channel).
fn frames_of(iq: &[Complex32], protocol: &str) -> Vec<Voice> {
    let s = Settings {
        protocol: protocol.into(),
        voice: false,
        ..Default::default()
    };
    let mut ch = DigitalChannel::new(s, RATE);
    let mut out = ChannelOutput::default();
    let mut v = Vec::new();
    for c in iq.chunks(4096) {
        ch.process(c, &mut out);
        v.append(&mut ch.voice);
    }
    assert!(out.audio.is_empty());
    v
}

/// The frames decode (errors corrected) to frames of the vocoder test signal, in order.
fn check_frames(v: &[Voice], codec: sdr_vocoder::Codec, min: usize) {
    assert!(v.len() >= min, "{} frames", v.len());
    // D-STAR's d24 is B's parity bit as received, which the encoder recomputes: not compared.
    let unused = |mut d: Vec<bool>| {
        if codec == sdr_vocoder::Codec::Ambe2400 {
            d[24] = false;
        }
        d
    };
    let sample: Vec<Vec<bool>> = sdr_vocoder::sample_frames(codec)
        .into_iter()
        .map(unused)
        .collect();
    let info: Vec<sdr_vocoder::fec::Info> = v
        .iter()
        .map(|f| {
            let b: Vec<bool> = f.frame.iter().map(|&x| x != 0).collect();
            match (codec, f.frame.len()) {
                (sdr_vocoder::Codec::Ambe2400, _) => sdr_vocoder::dstar(&f.frame),
                (_, 144) => sdr_vocoder::imbe(&b),
                (_, 104) => sdr_vocoder::vd2(&b),
                _ => sdr_vocoder::ambe2450(&b),
            }
        })
        .map(|i| sdr_vocoder::fec::Info {
            d: unused(i.d),
            ..i
        })
        .collect();
    // Frames 0 and 3 of the signal are equal: find the start from two frames.
    let k0 = (0..sample.len())
        .find(|&k| sample[k] == info[0].d && sample[(k + 1) % sample.len()] == info[1].d)
        .expect("first frames are from the test signal");
    // In order, allowing a few frames lost to noise (a missed sync loses a whole burst).
    let mut at = k0;
    for (i, f) in info.iter().enumerate() {
        at = (at..at + 9)
            .find(|&k| sample[k % sample.len()] == f.d)
            .unwrap_or_else(|| panic!("frame {i} out of order"))
            + 1;
    }
}

/// Channel audio with these settings.
fn audio(iq: &[Complex32], settings: Value) -> Vec<f32> {
    let mut ch = DigitalPlugin.create(settings, RATE).unwrap();
    assert_eq!(ch.audio_rate(), Some(RATE));
    let mut out = ChannelOutput::default();
    for c in iq.chunks(4096) {
        ch.process(c, &mut out);
    }
    out.audio
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

#[test]
fn speech_frames_per_protocol() {
    use sdr_vocoder::Codec::*;
    let dmr = modulate(&dmr_transmission(), 4800.0, DEV_DMR, 200.0, 0.1, false);
    let v = frames_of(&dmr, "dmr");
    let s1: Vec<Voice> = v
        .iter()
        .filter(|f| f.slot == 1)
        .map(|f| Voice {
            frame: f.frame.clone(),
            ..*f
        })
        .collect();
    // 8 superframes of 18 frames.
    check_frames(&s1, Ambe2450, 8 * 18);
    assert!(s1.iter().all(|f| !f.encrypted));
    assert!(v.iter().filter(|f| f.slot == 2).all(|f| f.encrypted));

    let c = DpmrCall {
        cc: 1,
        called: 0x12_FFFF,
        own: 1_234_567,
        all_call: false,
        superframes: 5,
    };
    let v = frames_of(
        &modulate(&dpmr_voice(&c, 3), 2400.0, DEV_DPMR, 250.0, 0.1, false),
        "dpmr",
    );
    check_frames(&v, Ambe2450, 5 * 16);

    for (baud, dev, name) in [
        (2400.0, DEV_NXDN48, "nxdn48"),
        (4800.0, DEV_NXDN96, "nxdn96"),
    ] {
        let c = NxdnCall {
            ran: 12,
            src: 1001,
            dst: 42,
            group: true,
            cipher: 0,
            superframes: 3,
        };
        let v = frames_of(
            &modulate(&nxdn_voice(&c, 1), baud, dev, 300.0, 0.1, false),
            name,
        );
        check_frames(&v, Ambe2450, 2 * 16);
        let c = NxdnCall { cipher: 3, ..c };
        let v = frames_of(
            &modulate(&nxdn_voice(&c, 1), baud, dev, 300.0, 0.1, false),
            name,
        );
        assert!(!v.is_empty() && v.iter().all(|f| f.encrypted), "{name}");
    }

    let v = frames_of(
        &modulate(
            &p25_voice(&p25_call(true, 0x80), 1),
            4800.0,
            DEV_P25,
            350.0,
            0.1,
            false,
        ),
        "p25",
    );
    check_frames(&v, Imbe, 4 * 18);
    let v = frames_of(
        &modulate(
            &p25_voice(&p25_call(false, 0x84), 1),
            4800.0,
            DEV_P25,
            350.0,
            0.1,
            false,
        ),
        "p25",
    );
    assert!(!v.is_empty() && v.iter().all(|f| f.encrypted));

    for (mode, codec) in [(ysf::VD1, Ambe2450), (ysf::VD2, Ambe2450), (ysf::VFR, Imbe)] {
        let v = frames_of(
            &modulate(
                &ysf_voice(&ysf_call(mode), 4),
                4800.0,
                DEV_YSF,
                300.0,
                0.1,
                false,
            ),
            "ysf",
        );
        check_frames(&v, codec, 12 * 5);
    }

    let c = DstarCall {
        my: "OZ9TST".into(),
        suffix: "".into(),
        ur: "CQCQCQ".into(),
        rpt1: "DIRECT".into(),
        rpt2: "DIRECT".into(),
        message: None,
        dprs: None,
        superframes: 4,
    };
    let iq = fm(
        &gmsk(&dstar_voice(&c, 6), 4800.0, DEV_DSTAR, RATE),
        300.0,
        0.1,
        false,
    );
    check_frames(&frames_of(&iq, "dstar"), Ambe2400, 4 * 21);
}

#[test]
fn speech_audio_and_slot_choice() {
    let dmr = modulate(&dmr_transmission(), 4800.0, DEV_DMR, 0.0, 0.1, false);
    let n = dmr.len();
    // Default: the slot with the current call (slot 1; slot 2 is encrypted and stays muted).
    let a = audio(&dmr, Value::Null);
    assert!(n - a.len() < 100, "{} of {n}", a.len());
    assert!(
        rms(&a) > 0.02 && a.iter().all(|x| x.abs() < 1.0),
        "{}",
        rms(&a)
    );
    assert_eq!(audio(&dmr, serde_json::json!({"slot": 1})), a);
    assert!(
        audio(&dmr, serde_json::json!({"slot": 2}))
            .iter()
            .all(|&x| x == 0.0)
    );
    assert_eq!(audio(&dmr, serde_json::json!({"slot": 3})), a);
    assert!(audio(&dmr, serde_json::json!({"voice": false})).is_empty());

    let c = DpmrCall {
        cc: 1,
        called: 0x12_FFFF,
        own: 1_234_567,
        all_call: false,
        superframes: 5,
    };
    let a = audio(
        &modulate(&dpmr_voice(&c, 3), 2400.0, DEV_DPMR, 250.0, 0.25, false),
        Value::Null,
    );
    assert!(rms(&a) > 0.02, "dPMR {}", rms(&a));
    // Encrypted P25 is never heard.
    let p = modulate(
        &p25_voice(&p25_call(false, 0x84), 1),
        4800.0,
        DEV_P25,
        0.0,
        0.1,
        false,
    );
    assert!(audio(&p, Value::Null).iter().all(|&x| x == 0.0));
}

#[test]
fn directory_lockout_priority_and_colour_code() {
    use serde_json::json;
    let dmr = modulate(&dmr_transmission(), 4800.0, DEV_DMR, 0.0, 0.1, false);
    let silent = |s: Value| audio(&dmr, s).iter().all(|&x| x == 0.0);
    assert!(silent(
        json!({"rules": [{"protocol": "DMR", "group": true, "id": 262, "lockout": true}]})
    ));
    assert!(silent(
        json!({"rules": [{"protocol": "DMR", "id": 2_620_123, "lockout": true}]})
    ));
    assert!(silent(json!({"color_code": 2})));
    // Another system's entry, or the right colour code, changes nothing.
    let a = audio(&dmr, Value::Null);
    let other = json!({"rules": [{"protocol": "DMR", "network": 2, "group": true, "id": 262, "lockout": true}], "color_code": 1});
    assert_eq!(audio(&dmr, other), a);

    // Two unencrypted calls: slot 1 is heard first, unless slot 2's talkgroup has a priority.
    let call = |src, dst| DmrCall {
        cc: 1,
        src,
        dst,
        group: true,
        encrypted: false,
        alias: None,
        gps: None,
        superframes: 8,
    };
    let both = dmr_bs(
        1,
        &dmr_voice(&call(2_620_123, 262), 7),
        &dmr_voice(&call(2_620_456, 263), 9),
    );
    let both = modulate(&both, 4800.0, DEV_DMR, 0.0, 0.1, false);
    let (first, second) = (audio(&both, Value::Null), audio(&both, json!({"slot": 2})));
    let prio = audio(
        &both,
        json!({"rules": [{"protocol": "DMR", "group": true, "id": 263, "priority": 1}]}),
    );
    let tail = first.len() / 3;
    assert!(rms(&second[tail..]) > 0.02);
    assert_ne!(first[tail..], second[tail..]);
    assert_eq!(prio[tail..], second[tail..]);
}

#[test]
fn speech_runs_in_real_time() {
    // 30 s of speech on both DMR slots must decode much faster than it plays.
    let frames = sdr_vocoder::sample_frames(sdr_vocoder::Codec::Ambe2450);
    let mut sp = speech::Speech::default();
    let t = std::time::Instant::now();
    let mut out = Vec::new();
    for k in 0..3000 {
        sp.frame(
            Voice {
                protocol: "DMR",
                slot: 1 + (k % 2) as u8,
                frame: air(&sdr_vocoder::fec::ambe2450_encode(
                    &frames[k % frames.len()],
                )),
                encrypted: false,
            },
            Some(0),
        );
        if k % 2 == 1 {
            sp.play(960, 3, &mut out);
        }
    }
    eprintln!("{:?} for 30 s of two-slot speech", t.elapsed());
    assert!(t.elapsed().as_secs_f64() < 10.0, "{:?}", t.elapsed());
}

/// The survey's protocol identification on 1.5 s from the middle of each synthesised
/// transmission (late entry), an idle DMR repeater (syncs only) and noise (nothing).
#[test]
fn identify_names_protocols() {
    let mid = |iq: Vec<Complex32>| {
        let m = iq.len() / 2;
        let w = (1.5 * RATE) as usize;
        identify(
            &iq[m.saturating_sub(w / 2)..(m + w / 2).min(iq.len())],
            RATE,
        )
    };
    let nxdn = NxdnCall {
        ran: 12,
        src: 1001,
        dst: 42,
        group: true,
        cipher: 0,
        superframes: 6,
    };
    let dstar = DstarCall {
        my: "OZ9TST".into(),
        suffix: String::new(),
        ur: "CQCQCQ".into(),
        rpt1: "OZ0DS  B".into(),
        rpt2: "OZ0DS  G".into(),
        message: None,
        dprs: None,
        superframes: 6,
    };
    let dpmr = DpmrCall {
        cc: 1,
        called: 0x12_FFFF,
        own: 1_234_567,
        all_call: false,
        superframes: 8,
    };
    let idle = dmr_bs(1, &vec![dmr_idle(1); 40], &vec![dmr_idle(1); 40]);
    let cases = [
        (
            modulate(&dmr_transmission(), 4800.0, DEV_DMR, 300.0, 0.25, false),
            "DMR",
        ),
        (modulate(&idle, 4800.0, DEV_DMR, 0.0, 0.25, false), "DMR"),
        (
            modulate(&dpmr_voice(&dpmr, 3), 2400.0, DEV_DPMR, 250.0, 0.25, false),
            "dPMR",
        ),
        (
            modulate(
                &nxdn_voice(&nxdn, 1),
                4800.0,
                DEV_NXDN96,
                300.0,
                0.25,
                false,
            ),
            "NXDN96",
        ),
        (
            modulate(
                &p25_voice(&p25_call(true, 0x80), 1),
                4800.0,
                DEV_P25,
                0.0,
                0.25,
                false,
            ),
            "P25",
        ),
        (
            modulate(
                &ysf_voice(&ysf_call(ysf::VD2), 2),
                4800.0,
                DEV_YSF,
                0.0,
                0.25,
                false,
            ),
            "YSF",
        ),
        (
            fm(
                &gmsk(&dstar_voice(&dstar, 6), 4800.0, DEV_DSTAR, RATE),
                0.0,
                0.25,
                false,
            ),
            "D-Star",
        ),
        (
            modulate(
                &m17_voice(&m17_call(), 3),
                4800.0,
                DEV_M17,
                0.0,
                0.25,
                false,
            ),
            "M17",
        ),
    ];
    let mut got = Vec::new();
    for (iq, name) in cases {
        let id = mid(iq).unwrap_or_else(|| panic!("{name}: nothing"));
        assert_eq!(id.protocol, name, "{id:?}");
        got.push(id);
    }
    // Codes from decoded frames; the idle repeater is named from its syncs alone.
    assert_eq!(got[0].color_code, Some(1));
    assert_eq!(
        (got[1].frames, got[1].syncs > 10),
        (0, true),
        "{:?}",
        got[1]
    );
    assert_eq!(got[2].color_code, Some(1));
    assert_eq!(got[3].ran, Some(12));
    assert_eq!(got[4].nac, Some(0x293));
    let mut x = 0x1357_9BDFu32;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as f32 / u32::MAX as f32 - 0.5
    };
    let noise: Vec<Complex32> = (0..15 * RATE as usize)
        .map(|_| Complex32::new(rnd(), rnd()))
        .collect();
    for c in noise.chunks(2 * RATE as usize) {
        assert_eq!(identify(c, RATE), None);
    }
}

/// The analog receiver's digital mute: trips on a DMR transmission, never on noise or on an
/// analog FM voice-band tone.
#[test]
fn digital_watch_trips_on_digital_only() {
    let run = |iq: &[Complex32]| {
        let mut w = DigitalWatch::new(RATE);
        iq.chunks(4_800).filter(|c| w.push(c)).count()
    };
    let dmr = modulate(&dmr_transmission(), 4800.0, DEV_DMR, 300.0, 0.25, false);
    assert!(run(&dmr) > 5, "missed DMR");
    let idle = dmr_bs(1, &vec![dmr_idle(1); 40], &vec![dmr_idle(1); 40]);
    assert!(run(&modulate(&idle, 4800.0, DEV_DMR, 0.0, 0.25, false)) > 5, "missed an idle DMR repeater");
    let ysf = modulate(&ysf_voice(&ysf_call(ysf::VD2), 2), 4800.0, DEV_YSF, 0.0, 0.25, false);
    assert!(run(&ysf) > 3, "missed YSF");
    let mut x = 0x1357_9BDFu32;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as f32 / u32::MAX as f32 - 0.5
    };
    let noise: Vec<Complex32> = (0..15 * RATE as usize)
        .map(|_| Complex32::new(rnd(), rnd()))
        .collect();
    assert_eq!(run(&noise), 0, "noise");
    // Analog FM: a warbling 300-2700 Hz tone at 3 kHz deviation.
    let track: Vec<f32> = (0..10 * RATE as usize)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let f = 1_500.0 + 1_200.0 * (TAU * 0.7 * t).sin();
            3_000.0 * (TAU * f * t).sin()
        })
        .collect();
    assert_eq!(run(&fm(&track, 0.0, 0.1, false)), 0, "analog FM");
}

/// A real recording through the whole channel, with a summary per protocol printed. Env:
/// `RUSTSDR_DV_IQ` (path), `RUSTSDR_DV_FORMAT` (cu8, cs16 or cf32; default cu8), `RUSTSDR_DV_RATE`
/// (Hz, default 48000), `RUSTSDR_DV_PROTOCOL` (default auto), `RUSTSDR_DV_INVERT` (1 = inverted).
/// `RUSTSDR_DV_EXPECT` (optional) is text every event's JSON taken together must contain, e.g.
/// `"src":3191868`.
#[test]
#[ignore = "needs a recording: RUSTSDR_DV_IQ"]
fn real_recording() {
    let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.into());
    let raw = std::fs::read(env("RUSTSDR_DV_IQ", "")).expect("RUSTSDR_DV_IQ");
    let iq: Vec<Complex32> = match env("RUSTSDR_DV_FORMAT", "cu8").as_str() {
        "cu8" => (raw.as_chunks::<2>().0.iter())
            .map(|c| Complex32::new(c[0] as f32 - 127.5, c[1] as f32 - 127.5) / 127.5)
            .collect(),
        "cs16" => (raw.as_chunks::<4>().0.iter())
            .map(|c| {
                let s = |k: usize| i16::from_le_bytes([c[k], c[k + 1]]) as f32 / 32768.0;
                Complex32::new(s(0), s(2))
            })
            .collect(),
        "cf32" => (raw.as_chunks::<8>().0.iter())
            .map(|c| {
                let s = |k: usize| f32::from_le_bytes(c[k..k + 4].try_into().unwrap());
                Complex32::new(s(0), s(4))
            })
            .collect(),
        f => panic!("RUSTSDR_DV_FORMAT {f}"),
    };
    let rate: f64 = env("RUSTSDR_DV_RATE", "48000").parse().unwrap();
    let settings = Settings {
        protocol: env("RUSTSDR_DV_PROTOCOL", "auto"),
        invert: env("RUSTSDR_DV_INVERT", "0") == "1",
        voice: false,
        ..Default::default()
    };
    let mut ch = DigitalChannel::new(settings, rate);
    ch.rx.syncs = Some(Vec::new());
    let mut out = ChannelOutput::default();
    let (mut frames, mut errs, mut bits) = (std::collections::BTreeMap::new(), 0, 0);
    // 2 s of silence (a squelched receiver) after it, so calls still open end with their BER.
    let tail = vec![Complex32::new(0.0, 0.0); 2 * rate as usize];
    for c in iq.chunks(4096).chain(tail.chunks(4096)) {
        ch.process(c, &mut out);
        for v in &ch.voice {
            *frames.entry(v.protocol).or_insert(0) += 1;
            if let Some((e, n)) = speech::frame_errors(v) {
                (errs, bits) = (errs + e, bits + n);
            }
        }
    }
    let mut syncs = std::collections::BTreeMap::new();
    for (p, _, _) in ch.rx.syncs.take().unwrap() {
        *syncs.entry(format!("{p:?}")).or_insert(0) += 1;
    }
    let ev: Vec<Digital> = (out.events.iter())
        .map(|e| serde_json::from_value(e.payload.clone()).unwrap())
        .collect();
    println!(
        "{:.2} s, syncs {syncs:?}, voice frames {frames:?}",
        iq.len() as f64 / rate
    );
    if bits > 0 {
        println!(
            "FEC bit errors {errs}/{bits} = {:.2} %",
            100.0 * errs as f64 / bits as f64
        );
    }
    for e in &ev {
        println!("{}", serde_json::to_string(e).unwrap());
    }
    let all: String = ev
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect();
    let want = env("RUSTSDR_DV_EXPECT", "");
    assert!(all.contains(&want), "no {want}");
}

/// An MPT 1327 control channel: preamble and SYNC, then slots of a system codeword (CCSC) and
/// an address codeword, as FFSK at 2 kHz peak deviation with noise and both polarities.
#[test]
fn mpt1327_control_channel() {
    let ccsc = 0x1234_4221_AAAA_C4D7u64;
    // GTC: prefix 12, called 345, calling 678, channel 123; then an ALOHA.
    let gtc = mpt1327::encode(1 << 47 | 12 << 40 | 345 << 27 | 123 << 15 | 678 << 2);
    let aloha = 0x8000_0402_B800_565Eu64;
    let mut bits: Vec<bool> = (0..32).map(|k| k % 2 == 0).collect();
    bits.extend((0..16).rev().map(|k| mpt1327::SYNC >> k & 1 == 1));
    for w in [gtc, ccsc, aloha, ccsc, gtc, ccsc] {
        bits.extend((0..64).rev().map(|k| w >> k & 1 == 1));
    }
    let track: Vec<f32> = sdr_dsp::ffsk::modulate(bits, RATE).iter().map(|a| a * 2_000.0).collect();
    for inverted in [false, true] {
        let ev = decode(&fm(&track, 700.0, 0.25, inverted), Value::Null);
        let k: Vec<&str> = ev.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(k, ["grant", "site", "control"], "{ev:?}");
        let g = &ev[0];
        assert_eq!((g.protocol.as_str(), g.src, g.dst, g.channel), ("MPT1327", 12 << 13 | 678, 12 << 13 | 345, Some(123)));
        assert_eq!(ev[2].system.as_deref(), Some("MPT1327 1234"));
        assert_eq!(ev[2].info.as_deref(), Some("ALH 0/0 channel 10"));
        assert!(decode(&fm(&track, 700.0, 0.25, inverted), serde_json::json!({ "protocol": "dmr" })).is_empty());
    }
}

/// An EDACS control channel at both rates: idle site frames, a group assignment, idle again,
/// as 2-FSK with noise, a frequency offset and both polarities.
#[test]
fn edacs_control_channel() {
    use edacs::synth::{frame, group_assignment, site};
    let idle = frame(site(1, 1), site(1, 1));
    let (a, b) = group_assignment(765, 0x1234, 9);
    let bits: Vec<bool> = [vec![idle.clone(); 8], vec![frame(a, b)], vec![idle; 8]].concat().concat();
    for (baud, dev) in [(9600.0, 3_000.0), (4800.0, 1_800.0)] {
        let sps = (RATE / baud) as usize;
        let track: Vec<f32> = bits.iter().flat_map(|&b| [if b { dev } else { -dev }; 10].into_iter().take(sps)).collect();
        for inverted in [false, true] {
            let ev = decode(&fm(&track, 500.0, 0.25, inverted), Value::Null);
            let k: Vec<&str> = ev.iter().map(|e| e.kind.as_str()).collect();
            assert_eq!(k, ["site", "grant"], "{baud} {ev:?}");
            assert_eq!(ev[0].system.as_deref(), Some("EDACS site 1"));
            let g = &ev[1];
            assert_eq!((g.protocol.as_str(), g.call.as_str(), g.dst, g.src, g.channel), ("EDACS", "group", 765, 0x1234, Some(9)));
            assert_eq!(g.system.as_deref(), Some("EDACS site 1"));
            assert!(decode(&fm(&track, 500.0, 0.25, inverted), serde_json::json!({ "protocol": "dmr" })).is_empty());
        }
    }
}

/// The sigidwiki MPT 1327 recordings as 48 kHz mono f32 discriminator audio
/// (`ffmpeg -i <file> -ac 1 -ar 48000 -f f32le <stem>.f32`) in `RUSTSDR_MPT1327_DIR`:
/// `RUSTSDR_MPT1327_DIR=dir cargo test -p sdr-ch-dmr real_mpt1327 -- --ignored --nocapture`.
#[test]
#[ignore]
fn real_mpt1327_recordings() {
    let dir = std::env::var("RUSTSDR_MPT1327_DIR").expect("RUSTSDR_MPT1327_DIR");
    for (stem, system) in [("Pitlaptop2", Some("MPT1327 5009")), ("MPT1327_Sound", Some("MPT1327 5109")), ("MPT1327_423.6_1", None)] {
        let raw = std::fs::read(format!("{dir}/{stem}.f32")).expect(stem);
        let mut rx = Receiver::new("mpt1327");
        let mut ev = Vec::new();
        for b in raw.as_chunks::<4>().0 {
            rx.push(f32::from_le_bytes(*b), &mut ev);
        }
        for e in &ev {
            println!("{stem}: {} {:?} {:?} {}>{} {:?}", e.kind, e.system, e.info, e.src, e.dst, e.channel);
        }
        println!("{stem}: {} events", ev.len());
        assert!(!ev.is_empty(), "{stem}");
        assert_eq!(ev.iter().find(|e| e.kind == "site").and_then(|e| e.system.as_deref()), system, "{stem}");
    }
}

/// Per-call WAV files: a DMR call heard with `wav_dir` set leaves one finished file of its speech.
#[test]
fn a_dmr_call_is_saved_as_its_own_wav() {
    let dir = std::env::temp_dir().join(format!("rustsdr-dmr-calls-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&dir);
    let iq = modulate(&dmr_transmission(), 4800.0, DEV_DMR, 400.0, 0.25, false);
    let mut ch = DigitalPlugin.create(serde_json::json!({ "wav_dir": dir }), RATE).unwrap();
    let mut out = ChannelOutput::default();
    for c in iq.chunks(4096) {
        ch.process(c, &mut out);
    }
    drop(ch);
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().path()).collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.ends_with("_DMR_slot1_TG262_from2620123.wav"), "{name}");
    let wav = std::fs::read(&files[0]).unwrap();
    assert!(wav.len() > 44 + 1_000 && u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize == wav.len() - 44);
    _ = std::fs::remove_dir_all(&dir);
}

/// The eye probe: the four FSK levels at 10 samples a symbol while it is on, nothing while off;
/// the call decodes either way.
#[test]
fn eye_probe_only_when_on() {
    use serde_json::json;
    let iq = modulate(&dmr_transmission(), 4800.0, DEV_DMR, 400.0, 0.25, false);
    check_dmr(&decode(&iq, json!({ "probes": true })));
    let mut ch = DigitalPlugin.create(json!({ "probes": true }), RATE).unwrap();
    let mut out = ChannelOutput::default();
    for c in iq.chunks(4096) {
        ch.process(c, &mut out);
    }
    let eyes: Vec<&Value> = out.events.iter().filter(|e| e.kind == "decoder_probe").map(|e| &e.payload).collect();
    assert!(eyes.len() > 10 && eyes.iter().all(|p| p["probe"] == "eye" && p["sps"] == 10.0), "{}", eyes.len());
    // Other settings keep the probes; off again: no more probes.
    ch.set_settings(json!({ "voice": false, "slot": 2 })).unwrap();
    assert_eq!(ch.settings()["probes"], true);
    ch.set_settings(json!({ "probes": false })).unwrap();
    let mut out = ChannelOutput::default();
    ch.process(&iq[..48_000], &mut out);
    assert!(out.events.iter().all(|e| e.kind != "decoder_probe"));
}

#[test]
fn squelch_gate_pre_roll_and_hang() {
    let (pre, hang) = ((Gate::PREROLL_S * RATE) as usize, (Gate::HANG_S * RATE) as usize);
    let (mut g, mut out) = (Gate::default(), Vec::new());
    // Quiet: nothing searched, only the last 0.5 s kept.
    for i in 0..30 {
        g.pass(false, &[i as f32; 4_800], &mut out);
        assert!(out.is_empty());
    }
    // Opening: the pre-roll first (the newest 0.5 s), then the block.
    g.pass(true, &[99.0; 100], &mut out);
    assert_eq!(out.len(), pre + 100);
    assert_eq!(out[0], 25.0);
    assert_eq!(out[pre..], [99.0; 100]);
    // Quiet again: searched for the 1.5 s hang, then not.
    let mut searched = 0;
    for _ in 0..30 {
        g.pass(false, &[0.0; 4_800], &mut out);
        searched += out.len();
    }
    assert_eq!(searched, hang);
}

#[test]
fn squelch_in_front_of_the_decoder() {
    // Two quiet seconds, then the call: a squelch under the signal still decodes it all, one over
    // it lets nothing through to the frame search.
    let mut iq = vec![Complex32::new(0.001, 0.0); 96_000];
    iq.extend(modulate(&dmr_transmission(), 4800.0, DEV_DMR, 300.0, 0.05, false));
    check_dmr(&decode(&iq, serde_json::json!({ "squelch_db": -10.0 })));
    assert!(decode(&iq, serde_json::json!({ "squelch_db": 10.0 })).is_empty());
}

