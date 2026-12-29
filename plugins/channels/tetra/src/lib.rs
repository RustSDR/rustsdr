//! TETRA (TMO) **receive-only** downlink decoder. π/4-DQPSK, 18 ksym/s, 25 kHz. Follows the continuous
//! downlink slot by slot with the real EN 300 392-2 burst layouts, scrambling, RCPC coding, interleaving,
//! CRC and AACH Reed-Muller code (ported from osmo-tetra, see the module docs), so it reads real cells.
//! It recovers unencrypted content only: cell / network information (MCC/MNC/colour code/LA/main
//! carrier, the D-NWRK-BROADCAST neighbour cells, and whether air-interface encryption is on), CMCE call control (setup / tx-grant / release),
//! SDS status/text and LIP positions. Real TCH/S speech is not decoded; the demo cell's own speech
//! frames play through the ACELP-style synthesiser.
//!
//! # Encryption — HARD RULE (enforced here, never relaxed)
//!
//! TEA1–TEA4 are **never implemented, approximated or bypassed**, and **no TETRA key** (SCK/CCK/DCK/
//! GCK/E2EE) is ever derived, loaded or applied — there is no cipher or key routine anywhere in this
//! crate. Air-interface encryption is only *detected* from clear signalling and *flagged*:
//!
//! - a MAC-RESOURCE with a nonzero encryption-mode field never has its TM-SDU parsed
//!   ([`pdu::Resource::encrypted`]); a traffic assignment in it is reported as an encrypted call;
//! - a call marked encrypted (D-SETUP basic service / D-TX GRANTED encryption control) keeps its speech
//!   **silent** — its traffic is routed to [`acelp::Acelp::mute`], never to the synthesiser
//!   (see [`Receiver::traffic`]).
//!
//! The SYSINFO air-interface-encryption flag is surfaced in the cell panel (`aie`).

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Labels, Registry, RxChannel, RxChannelPlugin, round_1km};
use serde_json::{json, Value};
use std::collections::HashMap;

pub mod acelp;
pub mod burst;
pub mod coding;
pub mod pdu;
pub mod synth;

use burst::{Demod, Slot, SlotKind};
use coding::{BSCH, BSCH_SEED, FULL, HALF};
use pdu::{Cell, Cmce, Resource};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(TetraPlugin);
}

/// Audio sample rate of synthesised TETRA speech (EN 300 395-2: 8 kHz narrowband).
const AUDIO_RATE: f64 = 8_000.0;

/// A call that holds a traffic usage marker, and whether it is encrypted (so its traffic stays silent).
#[derive(Clone, Copy)]
struct CallInfo {
    call_id: Option<u16>,
    encrypted: bool,
}

/// The TETRA downlink state machine: slots → logical blocks → network info, call control, SDS and
/// speech. It owns no cipher and no key.
#[derive(Default)]
pub struct Receiver {
    /// Cell identity needed for descrambling everything but SYNC: (mcc, mnc, colour code).
    cell_id: Option<(u16, u16, u8)>,
    cell: Cell,
    shown: Option<Cell>,
    /// (timeslot, frame) of the last slot, from SYNC on.
    time: Option<(u8, u8)>,
    calls: HashMap<u8, CallInfo>,
    voice: acelp::Acelp,
    events: Vec<PluginEvent>,
    audio: Vec<f32>,
    labels: Labels,
    /// SYNC and SYSINFO PDUs decoded, and signalling blocks that passed their CRC.
    pub syncs: usize,
    pub sysinfos: usize,
    pub blocks: usize,
}

impl Receiver {
    /// Subscriber identities are shown as per-session labels, never raw.
    // shortcut: group SSIs (talkgroups) are labelled too; keep GSSIs numeric once group addressing
    // is told apart (it needs the MM group attachments).
    fn ssi(&mut self, n: Option<u32>) -> Value {
        n.map_or(Value::Null, |n| format!("SSI #{}", self.labels.number(&n.to_le_bytes())).into())
    }

    fn emit(&mut self, kind: &'static str, payload: Value) {
        self.events.push(PluginEvent { source: 0, kind: kind.into(), payload });
    }

    fn cell_seed(&self) -> Option<u32> {
        self.cell_id.map(|(mcc, mnc, cc)| coding::colour_seed(mcc, mnc, cc))
    }

    /// Steps the TDMA time over this slot (and any missed before it); unknown again after a gap.
    fn advance(&mut self, gap: Option<usize>) {
        self.time = match (self.time, gap) {
            (Some((tn, frame)), Some(g)) => {
                let n = (tn as usize - 1) + (frame as usize - 1) * 4 + 1 + g;
                Some(((n % 4) as u8 + 1, (n / 4 % 18) as u8 + 1))
            }
            _ => None,
        };
    }

    /// Feeds one received slot through the chain.
    pub fn slot(&mut self, s: &Slot) {
        self.advance(s.gap);
        let half = |at: usize| &s.soft[at..at + 216];
        match s.kind {
            SlotKind::Sync => {
                if let Some(t1) = coding::decode_block(&s.soft[burst::SB_BLK1..burst::SB_BLK1 + 120], BSCH, BSCH_SEED)
                    && let Some(sync) = pdu::parse_sync(&t1)
                {
                    self.syncs += 1;
                    self.cell_id = Some((sync.mcc, sync.mnc, sync.colour_code));
                    self.time = Some((sync.tn, sync.frame));
                    if (self.cell.mcc, self.cell.mnc, self.cell.colour_code) != (sync.mcc, sync.mnc, sync.colour_code) {
                        self.cell = Cell { mcc: sync.mcc, mnc: sync.mnc, colour_code: sync.colour_code, ..Default::default() };
                    }
                }
                self.signalling(half(burst::SB_BLK2), HALF);
            }
            SlotKind::Full => {
                let Some(seed) = self.cell_seed() else { return };
                let frame18 = self.time.is_some_and(|t| t.1 == 18);
                let traffic = coding::decode_aach(&burst::ndb_aach(&s.soft), seed)
                    .and_then(|info| pdu::access_assign_traffic(info, frame18));
                let block = [half(burst::NDB_BLK1), half(burst::NDB_BLK2)].concat();
                match traffic {
                    Some(um) => self.traffic(um, &block, seed),
                    None => self.signalling(&block, FULL),
                }
            }
            SlotKind::Half => {
                self.signalling(half(burst::NDB_BLK1), HALF);
                self.signalling(half(burst::NDB_BLK2), HALF);
            }
        }
        if self.cell_id.is_some() && self.shown.as_ref() != Some(&self.cell) {
            self.shown = Some(self.cell.clone());
            self.emit("tetra_cell", serde_json::to_value(&self.cell).unwrap_or_default());
        }
    }

    /// One signalling block: the MAC PDUs in it, in order.
    fn signalling(&mut self, type5: &[f32], kind: coding::BlockKind) {
        let Some(seed) = self.cell_seed() else { return }; // need a SYNC first
        let Some(t1) = coding::decode_block(type5, kind, seed) else {
            return; // CRC failed: noise, or a block this receiver cannot place
        };
        self.blocks += 1;
        let mut off = 0;
        while off < t1.len() {
            let b = &t1[off..];
            match (b[0], b.get(1).copied().unwrap_or(false)) {
                (true, false) => {
                    if let Some(si) = pdu::parse_sysinfo(b) {
                        self.sysinfos += 1;
                        (self.cell.carrier, self.cell.la, self.cell.aie) = (si.carrier, si.la, si.aie);
                    }
                    return; // other broadcasts (ACCESS-DEFINE, SYSINFO-DA) are not read
                }
                (false, false) => {
                    let Some(res) = pdu::parse_resource(b) else { return };
                    self.resource(&res);
                    match res.length {
                        Some(n) => off += n,
                        None => return,
                    }
                }
                // shortcut: MAC-FRAG/MAC-END and MAC-D-BLCK are skipped (no fragment reassembly); add it
                // for SDS and setups longer than one block.
                _ => return,
            }
        }
    }

    fn resource(&mut self, res: &Resource) {
        if res.encrypted {
            // HARD RULE: the TM-SDU is ciphertext and was never read. A traffic assignment (usage marker)
            // is reported as an encrypted call and its traffic kept silent.
            if let Some(um) = res.usage_marker {
                self.calls.insert(um, CallInfo { call_id: None, encrypted: true });
                let to_ssi = self.ssi(res.ssi);
                self.emit(
                    "tetra_call",
                    json!({ "event": "encrypted", "to_ssi": to_ssi, "usage_marker": um, "encrypted": true,
                            "cell": self.cell_tag() }),
                );
            }
            return;
        }
        let tl_sdu = pdu::llc_tl_sdu(&res.sdu);
        if let Some(cmce) = tl_sdu.and_then(pdu::parse_mle) {
            self.cmce(cmce, res);
        } else if let Some(neighbours) = tl_sdu.and_then(pdu::parse_nwrk) {
            self.cell.neighbours = neighbours; // emitted by the cell-changed check in process()
        }
    }

    fn cmce(&mut self, c: Cmce, res: &Resource) {
        let to_ssi = self.ssi(res.ssi);
        match c {
            Cmce::Setup { call_id, calling, encrypted } | Cmce::TxGranted { call_id, party: calling, encrypted } => {
                let event = if matches!(c, Cmce::Setup { .. }) { "setup" } else { "grant" };
                let um = res.usage_marker;
                if let Some(um) = um {
                    self.calls.insert(um, CallInfo { call_id: Some(call_id), encrypted });
                }
                let from_ssi = self.ssi(calling);
                self.emit(
                    "tetra_call",
                    json!({ "event": event, "from_ssi": from_ssi, "to_ssi": to_ssi, "call_id": call_id,
                            "usage_marker": um, "encrypted": encrypted, "cell": self.cell_tag() }),
                );
            }
            Cmce::Release { call_id } => {
                self.calls.retain(|_, c| c.call_id != Some(call_id));
                self.emit(
                    "tetra_call",
                    json!({ "event": "release", "to_ssi": to_ssi, "call_id": call_id, "cell": self.cell_tag() }),
                );
            }
            Cmce::SdsText { calling, pid, coding, text } => {
                let from_ssi = self.ssi(calling);
                self.emit(
                    "tetra_sds",
                    json!({ "from_ssi": from_ssi, "to_ssi": to_ssi, "pid": pid, "coding": coding,
                            "text": text, "encrypted": false }),
                )
            }
            Cmce::Status { calling, value } => {
                let from_ssi = self.ssi(calling);
                self.emit(
                    "tetra_sds",
                    json!({ "from_ssi": from_ssi, "to_ssi": to_ssi, "pid": 0,
                            "text": format!("Status 0x{value:04X}"), "encrypted": false }),
                )
            }
            Cmce::Lip { calling, lat, lon } => {
                // Rounded to about 1 km: a radio's track must not pin down a person.
                let from_ssi = self.ssi(calling);
                self.emit(
                    "tetra_lip",
                    json!({ "from_ssi": from_ssi, "lat": round_1km(lat), "lon": round_1km(lon), "accuracy_m": 1000.0 }),
                )
            }
        }
    }

    /// A traffic slot of the call on `um`: speech **only** for an unencrypted call; anything else muted.
    /// Only the demo's own speech format (a frame on the SCH/F coding) decodes; real TCH/S speech coding
    /// is not done, so a real cell's traffic stays silent.
    fn traffic(&mut self, um: u8, type5: &[f32], seed: u32) {
        let encrypted = self.calls.get(&um).is_some_and(|c| c.encrypted);
        let speech = coding::decode_block(type5, FULL, seed);
        let pcm = match speech {
            // HARD RULE: never run enciphered speech through the codec, even if the bits decoded.
            Some(bits) if !encrypted => self.voice.frame(&bits[..acelp::FRAME_BITS]),
            _ => self.voice.mute(),
        };
        self.audio.extend(pcm);
    }

    fn cell_tag(&self) -> Value {
        match self.cell_id {
            Some((mcc, mnc, cc)) => json!({ "mcc": mcc, "mnc": mnc, "colour_code": cc }),
            None => Value::Null,
        }
    }
}

/// One TETRA downlink channel: matched-filter differential demod, slot sync and the receive state machine.
struct Tetra {
    demod: Demod,
    rx: Receiver,
}

impl Tetra {
    fn new(input_rate: f64) -> Self {
        Self { demod: Demod::new(input_rate), rx: Receiver::default() }
    }
}

struct TetraPlugin;

impl RxChannelPlugin for TetraPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "tetra",
            name: "TETRA (professional radio, receive-only, unencrypted)",
            // ≥ ~50 kS/s after channelisation (spec §5); the receiver resamples to 8×18 ksym/s.
            min_sample_rate: 54_000.0,
        }
    }

    fn create(&self, _settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Tetra::new(input_rate)))
    }
}

impl RxChannel for Tetra {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        for slot in self.demod.process(iq) {
            self.rx.slot(&slot);
        }
        out.events.append(&mut self.rx.events);
        out.audio.append(&mut self.rx.audio);
    }

    fn audio_rate(&self) -> Option<f64> {
        Some(AUDIO_RATE)
    }

    fn settings(&self) -> Value {
        Value::Null
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        match settings {
            Value::Null => Ok(()),
            Value::Object(m) if m.is_empty() => Ok(()),
            _ => Err(Error::InvalidArgument("tetra takes no settings".into())),
        }
    }
}

#[cfg(test)]
mod tests;
