//! End-to-end tests: synthetic slots through the whole receive chain, the encryption hard rule, and an
//! optional real recording.

use super::*;

const MCC: u16 = 238;
const MNC: u16 = 1000;
const CC: u8 = 5;
const CARRIER: u16 = 3600;
const LA: u16 = 42;

fn rand_bits(seed: u64, n: usize) -> Vec<bool> {
    let mut x = seed | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x & 1 == 1
        })
        .collect()
}

fn sb(aie: bool) -> Vec<u8> {
    synth::sb_burst(CC, MCC, MNC, CARRIER, LA, aie)
}

fn ndb(ssi: u32, um: Option<u8>, enc_mode: u8, cmce: &[bool]) -> Vec<u8> {
    synth::ndb_resource(MCC, MNC, CC, ssi, um, enc_mode, cmce)
}

/// Modulates slots back to back (a continuous downlink) with a tuning offset and light noise, runs them
/// through a `Tetra` channel and returns its events and audio.
fn run(slots: &[Vec<u8>], rate: f64) -> (Vec<PluginEvent>, Vec<f32>) {
    let mut dibits: Vec<u8> = slots.concat();
    dibits.extend(ndb(0, None, 0, &pdu::cmce_release(0))); // the receiver reads a slot once the next has begun
    let mut x = 1u32;
    let mut noise = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        (x as f32 / u32::MAX as f32 - 0.5) * 0.04
    };
    let iq: Vec<Complex32> =
        synth::modulate(&dibits, rate, 800.0).iter().map(|&s| s + Complex32::new(noise(), noise())).collect();
    let mut ch = Tetra::new(rate);
    let mut out = ChannelOutput::default();
    for chunk in iq.chunks(2048) {
        ch.process(chunk, &mut out);
    }
    (out.events, out.audio)
}

fn by_kind<'a>(events: &'a [PluginEvent], kind: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e.kind == kind).map(|e| &e.payload).collect()
}

#[test]
fn conformance() {
    sdr_plugin_api::test_rx_channel(&TetraPlugin);
}

/// A full unencrypted scene — SYNC/SYSINFO, an SDS text, a LIP position, a call setup + grant with
/// traffic — plus an encrypted-and-flagged call, decodes end to end at a realistic sample rate.
#[test]
fn scene_decodes_end_to_end() {
    let speech = rand_bits(42, acelp::FRAME_BITS);
    let slots = vec![
        sb(true),
        ndb(238, None, 0, &pdu::cmce_sds_text(16_000_101, 130, 1, "NET DOWN AT 1500")),
        ndb(0, None, 0, &pdu::cmce_lip(16_000_101, 55.6761, 12.5683)),
        ndb(238, Some(6), 0, &pdu::cmce_setup(1, 16_000_202, false)),
        ndb(238, Some(6), 0, &pdu::cmce_tx_granted(1, 16_000_202, false)),
        synth::tch_burst(MCC, MNC, CC, 6, &speech),
        // An encrypted call: set up with the end-to-end encryption flag, its traffic silent.
        ndb(238, Some(7), 0, &pdu::cmce_setup(2, 16_000_303, true)),
        synth::tch_burst(MCC, MNC, CC, 7, &speech),
    ];
    let (events, audio) = run(&slots, 96_000.0);

    let cells = by_kind(&events, "tetra_cell");
    assert_eq!(cells.len(), 1, "one cell, shown once: {cells:?}");
    let cell = cells[0];
    assert_eq!((cell["mcc"].as_u64(), cell["mnc"].as_u64(), cell["colour_code"].as_u64()), (Some(238), Some(1000), Some(5)));
    assert_eq!((cell["la"].as_u64(), cell["carrier"].as_u64()), (Some(42), Some(3600)));
    assert_eq!(cell["aie"], true, "air-interface encryption flag surfaced");

    let sds = by_kind(&events, "tetra_sds");
    // Identities are per-session labels: 238 is "SSI #1", 16 000 101 "SSI #2".
    assert!(
        sds.iter().any(|s| s["text"] == "NET DOWN AT 1500" && s["from_ssi"] == "SSI #2" && s["to_ssi"] == "SSI #1"),
        "SDS text decoded: {sds:?}"
    );
    let lip = by_kind(&events, "tetra_lip");
    assert!(
        lip.iter().any(|l| l["lat"].as_f64() == Some(55.68) && l["lon"].as_f64() == Some(12.57)),
        "LIP position decoded: {lip:?}"
    );
    let calls = by_kind(&events, "tetra_call");
    assert!(
        calls.iter().any(|c| c["event"] == "setup" && c["encrypted"] == false && c["usage_marker"] == 6),
        "clear call setup: {calls:?}"
    );
    assert!(calls.iter().any(|c| c["event"] == "grant"), "grant: {calls:?}");
    assert!(
        calls.iter().any(|c| c["event"] == "setup" && c["encrypted"] == true && c["usage_marker"] == 7),
        "encrypted call flagged: {calls:?}"
    );
    assert_eq!(audio.len(), 2 * acelp::FRAME_SAMPLES, "one frame per traffic slot");
    assert!(audio[..acelp::FRAME_SAMPLES].iter().any(|&s| s != 0.0), "the clear call produced speech");
    assert!(audio[acelp::FRAME_SAMPLES..].iter().all(|&s| s == 0.0), "the encrypted call stayed silent");
}

/// The encryption hard rule: a MAC-RESOURCE with its encryption mode set is flagged as an encrypted
/// call, its TM-SDU is never read, and that call's traffic is silent.
#[test]
fn encryption_mode_flagged_never_parsed() {
    let speech = rand_bits(7, acelp::FRAME_BITS);
    let mut rx = Receiver::default();
    feed(&mut rx, &sb(true));
    assert!(rx.cell_id.is_some(), "cell learned from SYNC");
    rx.events.clear();
    feed(&mut rx, &ndb(4242, Some(9), 1, &pdu::cmce_sds_text(1, 2, 1, "SECRET")));
    let calls = by_kind(&rx.events, "tetra_call");
    assert!(calls.iter().any(|c| c["event"] == "encrypted" && c["encrypted"] == true), "{calls:?}");
    assert!(by_kind(&rx.events, "tetra_sds").is_empty(), "no SDS plaintext from an encrypted MAC");
    feed(&mut rx, &synth::tch_burst(MCC, MNC, CC, 9, &speech));
    assert_eq!(rx.audio.len(), acelp::FRAME_SAMPLES);
    assert!(rx.audio.iter().all(|&s| s == 0.0), "encrypted call stays silent");
}

/// Feeds one slot's dibits straight into a `Receiver` (no modem), told apart by its training sequence.
fn feed(rx: &mut Receiver, dibits: &[u8]) {
    let bits = burst::dibits_to_bits(dibits);
    let sb = sb(false);
    let kind = if burst::dibits_to_bits(&sb)[214..252] == bits[214..252] { SlotKind::Sync } else { SlotKind::Full };
    let soft = bits.iter().map(|&b| if b { 1.0 } else { -1.0 }).collect();
    rx.slot(&Slot { kind, soft, gap: Some(0) });
}

/// A real recording: `RUSTSDR_TETRA_IQ` names a headerless IQ file of a TETRA downlink,
/// `RUSTSDR_TETRA_RATE` its sample rate (default 50000) and `RUSTSDR_TETRA_FORMAT` `cs16` (default) or
/// `cu8`. Prints the cell and how many SYNC / SYSINFO PDUs and CRC-clean blocks decoded.
#[test]
#[ignore]
fn real_tetra_recording() {
    let Ok(path) = std::env::var("RUSTSDR_TETRA_IQ") else { return };
    let rate: f64 = std::env::var("RUSTSDR_TETRA_RATE").ok().and_then(|v| v.parse().ok()).unwrap_or(50_000.0);
    let raw = std::fs::read(&path).expect("read recording");
    let iq: Vec<Complex32> = match std::env::var("RUSTSDR_TETRA_FORMAT").as_deref() {
        Ok("cu8") => raw.chunks(2).map(|c| Complex32::new(c[0] as f32 - 127.5, c[1] as f32 - 127.5) / 128.0).collect(),
        _ => raw
            .chunks(4)
            .map(|c| {
                let s = |i: usize| i16::from_le_bytes([c[i], c[i + 1]]) as f32 / 32768.0;
                Complex32::new(s(0), s(2))
            })
            .collect(),
    };
    let mut ch = Tetra::new(rate);
    let mut out = ChannelOutput::default();
    for chunk in iq.chunks((rate / 100.0) as usize) {
        ch.process(chunk, &mut out);
    }
    for e in &out.events {
        println!("{} {}", e.kind, e.payload);
    }
    let rx = &ch.rx;
    println!(
        "cell {:?}: {} SYNC, {} SYSINFO, {} CRC-clean signalling blocks in {:.1} s",
        rx.cell_id,
        rx.syncs,
        rx.sysinfos,
        rx.blocks,
        iq.len() as f64 / rate
    );
    assert!(rx.syncs > 0, "no SYNC decoded");
}
