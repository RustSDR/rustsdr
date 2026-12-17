//! End-to-end tests: synthetic bursts through the whole receive chain, and the encryption hard rule.

use super::*;
use pdu::Neighbour;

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

/// Modulates a sequence of bursts (each its own preamble/training/payload) back-to-back, with a
/// tuning offset and light noise, and runs it through a `Tetra` channel. Returns the events and the
/// audio it produced.
fn run(bursts: &[Vec<u8>], rate: f64) -> (Vec<PluginEvent>, Vec<f32>) {
    let mut iq = Vec::new();
    for b in bursts {
        iq.extend(synth::modulate(b, rate, 800.0));
    }
    let mut x = 1u32;
    let mut noise = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        (x as f32 / u32::MAX as f32 - 0.5) * 0.04
    };
    let iq: Vec<Complex32> = iq.iter().map(|&s| s + Complex32::new(noise(), noise())).collect();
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

/// A full unencrypted scene — SYNC/SYSINFO, an SDS text, a LIP position, a call setup+grant — plus
/// an encrypted-and-flagged call, decodes end to end at a realistic (non-multiple) sample rate.
#[test]
fn scene_decodes_end_to_end() {
    let speech = rand_bits(42, acelp::FRAME_BITS);
    let neigh = vec![Neighbour { carrier: 3700, la: 43 }];
    let bursts = vec![
        synth::sb_burst(CC, MCC, MNC, CARRIER, LA, true, &neigh),
        synth::ndb_resource(MCC, MNC, CC, 0, 0, &pdu::cmce_sds_text(16_000_101, 238, 0x82, 0x01, "NET DOWN AT 1500")),
        synth::ndb_resource(MCC, MNC, CC, 0, 0, &pdu::cmce_lip(16_000_101, 55.6761, 12.5683)),
        synth::ndb_resource(MCC, MNC, CC, 0, 0, &pdu::cmce_setup(16_000_202, 238, 3, false)),
        synth::ndb_resource(MCC, MNC, CC, 0, 0, &pdu::cmce_tx_granted(16_000_202, 3, false)),
        synth::tch_burst(MCC, MNC, CC, 3, false, &speech),
        // An encrypted call: set up with the security flag, its traffic flagged and silent.
        synth::ndb_resource(MCC, MNC, CC, 0, 0, &pdu::cmce_setup(16_000_303, 238, 5, true)),
        synth::tch_burst(MCC, MNC, CC, 5, true, &speech),
    ];
    let (events, audio) = run(&bursts, 96_000.0);

    let cells = by_kind(&events, "tetra_cell");
    assert!(!cells.is_empty(), "a cell was decoded");
    let cell = cells[0];
    assert_eq!(cell["mcc"], MCC);
    assert_eq!(cell["mnc"], MNC);
    assert_eq!(cell["colour_code"], CC);
    assert_eq!(cell["la"], LA);
    assert_eq!(cell["aie"], true, "air-interface encryption flag surfaced");

    let sds = by_kind(&events, "tetra_sds");
    assert!(sds.iter().any(|s| s["text"] == "NET DOWN AT 1500"), "SDS text decoded: {sds:?}");
    // Identities are per-session labels: 16 000 101 is "SSI #1" (in the SDS and the LIP), 238 "SSI #2".
    assert!(sds.iter().any(|s| s["from_ssi"] == "SSI #1" && s["to_ssi"] == "SSI #2"), "{sds:?}");

    let lip = by_kind(&events, "tetra_lip");
    assert!(
        lip.iter().any(|l| l["lat"].as_f64() == Some(55.68) && l["lon"].as_f64() == Some(12.57)),
        "LIP position decoded: {lip:?}"
    );

    let calls = by_kind(&events, "tetra_call");
    assert!(
        calls.iter().any(|c| c["event"] == "setup" && c["encrypted"] == false && c["from_ssi"] == "SSI #3"),
        "clear call setup: {calls:?}"
    );
    assert!(
        calls.iter().any(|c| c["event"] == "setup" && c["encrypted"] == true && c["from_ssi"] == "SSI #4"),
        "encrypted call flagged: {calls:?}"
    );

    assert!(audio.iter().any(|&s| s != 0.0), "the clear call produced speech");
}

/// The encryption hard rule: an encrypted call's traffic is routed to silence, never the synthesiser,
/// even though the demo bits would decode. A clear call on the same cell does produce audio.
#[test]
fn encrypted_traffic_is_silent() {
    let speech = rand_bits(7, acelp::FRAME_BITS);
    let mut rx = Receiver::default();
    // Learn the cell so NDB/TCH can be descrambled.
    let sb = synth::sb_burst(CC, MCC, MNC, CARRIER, LA, false, &[]);
    feed(&mut rx, &sb);
    assert!(rx.cell_id.is_some(), "cell learned from SYNC");

    // An encrypted call (usage 5) then its traffic → appended audio must be all zeros.
    feed(&mut rx, &synth::ndb_resource(MCC, MNC, CC, 0, 0, &pdu::cmce_setup(1, 238, 5, true)));
    rx.audio.clear();
    feed(&mut rx, &synth::tch_burst(MCC, MNC, CC, 5, true, &speech));
    assert_eq!(rx.audio.len(), acelp::FRAME_SAMPLES, "one frame of audio emitted");
    assert!(rx.audio.iter().all(|&s| s == 0.0), "encrypted speech stays silent");

    // A clear call (usage 3) then its traffic → audio has sound.
    feed(&mut rx, &synth::ndb_resource(MCC, MNC, CC, 0, 0, &pdu::cmce_setup(2, 238, 3, false)));
    rx.audio.clear();
    feed(&mut rx, &synth::tch_burst(MCC, MNC, CC, 3, false, &speech));
    assert!(rx.audio.iter().any(|&s| s != 0.0), "clear speech is audible");
}

/// A MAC-RESOURCE whose encryption-mode field is set is flagged as an encrypted call and its TM-SDU
/// is never parsed.
#[test]
fn encryption_mode_flagged_never_parsed() {
    let mut rx = Receiver::default();
    feed(&mut rx, &synth::sb_burst(CC, MCC, MNC, CARRIER, LA, true, &[]));
    rx.events.clear();
    // enc_mode = 1: the TM-SDU (an SDS text here) must never surface as plaintext.
    feed(&mut rx, &synth::ndb_resource(MCC, MNC, CC, 4242, 1, &pdu::cmce_sds_text(1, 2, 0x02, 0x01, "SECRET")));
    let calls = by_kind(&rx.events, "tetra_call");
    assert!(
        calls.iter().any(|c| c["event"] == "encrypted" && c["encrypted"] == true),
        "encrypted MAC flagged: {calls:?}"
    );
    assert!(by_kind(&rx.events, "tetra_sds").is_empty(), "no SDS plaintext from an encrypted MAC");
}

/// Feeds the dibits of one burst straight into a `Receiver` (no modem) for deterministic tests.
fn feed(rx: &mut Receiver, dibits: &[u8]) {
    // Strip the preamble + training to recover the payload type-5 bits, then route by burst kind.
    for kind in BurstKind::ALL {
        let tr = kind.training();
        let plen = kind.payload_bits();
        if dibits.len() >= burst::PREAMBLE.len() + tr.len() + plen / 2
            && dibits[burst::PREAMBLE.len()..burst::PREAMBLE.len() + tr.len()] == *tr
        {
            let start = burst::PREAMBLE.len() + tr.len();
            let payload = burst::dibits_to_bits(&dibits[start..start + plen / 2]);
            rx.burst(kind, &payload);
            return;
        }
    }
    panic!("no known training sequence in burst");
}
