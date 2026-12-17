//! TETRA (TMO) **receive-only** downlink decoder. π/4-DQPSK, 18 ksym/s, 25 kHz. Built clean-room from
//! `docs/specs/tetra.md` (the public ETSI standards) — no GPL decoder source was read. It recovers
//! unencrypted content only: cell / network information (MCC/MNC/colour code/LA/neighbours, and
//! whether air-interface encryption is on), CMCE call control (setup / tx-grant / release with SSI),
//! SDS status/text and LIP positions, and unencrypted ACELP voice synthesised to 8 kHz PCM.
//!
//! # Encryption — HARD RULE (enforced here, never relaxed)
//!
//! TEA1–TEA4 are **never implemented, approximated or bypassed**, and **no TETRA key** (SCK/CCK/DCK/
//! GCK/E2EE) is ever derived, loaded or applied — there is no cipher or key routine anywhere in this
//! crate. Air-interface encryption is only *detected* from clear signalling and *flagged*:
//!
//! - a MAC-RESOURCE with a nonzero encryption-mode field never has its TM-SDU parsed
//!   (`pdu::Block::Encrypted`), and is reported as an encrypted call event, left silent;
//! - a call marked encrypted (D-SETUP / D-TX-GRANTED security flag) keeps its speech **silent** —
//!   its traffic frames are routed to [`acelp::Acelp::mute`], never to the synthesiser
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

use burst::{BurstKind, Demod};
use coding::Rate;
use pdu::{Block, Cell, Cmce, BSCH_LEN, SCH_F_LEN, SCH_HD_LEN};

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(TetraPlugin);
}

/// Audio sample rate of synthesised TETRA speech (EN 300 395-2: 8 kHz narrowband).
const AUDIO_RATE: f64 = 8_000.0;

/// Whether the call on a given usage marker is encrypted (so its traffic must stay silent).
#[derive(Clone, Copy)]
struct CallInfo {
    encrypted: bool,
}

/// The TETRA downlink state machine: bursts → logical blocks → network info, call control, SDS and
/// speech. It owns no cipher and no key.
#[derive(Default)]
pub struct Receiver {
    /// Cell identity needed for descrambling non-BSCH blocks: (mcc, mnc, colour code).
    cell_id: Option<(u16, u16, u8)>,
    cell: Option<Cell>,
    calls: HashMap<u8, CallInfo>,
    voice: acelp::Acelp,
    events: Vec<PluginEvent>,
    audio: Vec<f32>,
    labels: Labels,
}

impl Receiver {
    /// Subscriber identities are shown as per-session labels, never raw.
    // shortcut: the parsed PDUs carry no address type, so group SSIs (talkgroups) are labelled
    // too; keep GSSIs numeric once the address-type field is parsed.
    fn ssi(&mut self, n: u32) -> String {
        format!("SSI #{}", self.labels.number(&n.to_le_bytes()))
    }

    fn emit(&mut self, kind: &'static str, payload: Value) {
        self.events.push(PluginEvent { source: 0, kind: kind.into(), payload });
    }

    /// The scrambling seed for the current cell (needed before NDB/TCH can be read).
    fn cell_seed(&self) -> Option<u32> {
        self.cell_id.map(|(mcc, mnc, cc)| coding::colour_seed(mcc, mnc, cc))
    }

    /// Feeds one decoded burst (its type-5 payload bits) through the chain.
    pub fn burst(&mut self, kind: BurstKind, type5: &[bool]) {
        match kind {
            BurstKind::Sb => self.sync_burst(type5),
            BurstKind::Ndb => self.signalling(type5),
            BurstKind::Tch => self.traffic(type5),
        }
    }

    /// SB burst: BSCH (SYNC, colour-code-0 scramble) then BNCH (SYSINFO, cell scramble).
    fn sync_burst(&mut self, type5: &[bool]) {
        let bsch_len = coding::type5_len(BSCH_LEN, Rate::R23);
        if type5.len() < bsch_len {
            return;
        }
        let Some(sync) =
            coding::decode_block(&type5[..bsch_len], BSCH_LEN, Rate::R23, coding::colour_seed(0, 0, 0))
        else {
            return;
        };
        let Some(Block::Sync { colour_code, mcc, mnc }) = pdu::parse_block(&sync) else {
            return;
        };
        self.cell_id = Some((mcc, mnc, colour_code));
        let mut cell = Cell { mcc, mnc, colour_code, ..Default::default() };
        // BNCH (SYSINFO) with the now-known cell colour code.
        let bnch = &type5[bsch_len..];
        if bnch.len() >= coding::type5_len(SCH_HD_LEN, Rate::R23)
            && let Some(seed) = self.cell_seed()
            && let Some(si) = coding::decode_block(bnch, SCH_HD_LEN, Rate::R23, seed)
            && let Some(Block::SysInfo { carrier, la, aie, neighbours }) = pdu::parse_block(&si)
        {
            cell.carrier = carrier;
            cell.la = la;
            cell.aie = aie;
            cell.neighbours = neighbours;
        }
        self.cell = Some(cell.clone());
        self.emit("tetra_cell", serde_json::to_value(&cell).unwrap_or_default());
    }

    /// NDB signalling: a MAC-RESOURCE carrying a CMCE call-control or SDS PDU.
    fn signalling(&mut self, type5: &[bool]) {
        let Some(seed) = self.cell_seed() else { return }; // need a SYNC first
        let Some(t1) = coding::decode_block(type5, SCH_F_LEN, Rate::R23, seed) else {
            return; // CRC failed (noise or ciphertext) — nothing to show
        };
        match pdu::parse_block(&t1) {
            // HARD RULE: encryption-mode set → the TM-SDU was never parsed; report, stay silent.
            Some(Block::Encrypted { from_ssi }) => {
                let from_ssi = self.ssi(from_ssi);
                self.emit(
                    "tetra_call",
                    json!({ "event": "encrypted", "from_ssi": from_ssi, "encrypted": true,
                            "cell": self.cell_tag() }),
                )
            }
            Some(Block::Cmce(c)) => self.cmce(c),
            _ => {}
        }
    }

    fn cmce(&mut self, c: Cmce) {
        match c {
            Cmce::Setup { from_ssi, to_ssi, usage_marker, encrypted } => {
                let (from_ssi, to_ssi) = (self.ssi(from_ssi), self.ssi(to_ssi));
                self.calls.insert(usage_marker, CallInfo { encrypted });
                self.emit(
                    "tetra_call",
                    json!({ "event": "setup", "from_ssi": from_ssi, "to_ssi": to_ssi,
                            "usage_marker": usage_marker, "encrypted": encrypted, "cell": self.cell_tag() }),
                );
            }
            Cmce::TxGranted { from_ssi, usage_marker, encrypted } => {
                let from_ssi = self.ssi(from_ssi);
                self.calls.insert(usage_marker, CallInfo { encrypted });
                self.emit(
                    "tetra_call",
                    json!({ "event": "grant", "from_ssi": from_ssi, "usage_marker": usage_marker,
                            "encrypted": encrypted, "cell": self.cell_tag() }),
                );
            }
            Cmce::Release { usage_marker } => {
                self.calls.remove(&usage_marker);
                self.emit(
                    "tetra_call",
                    json!({ "event": "release", "usage_marker": usage_marker, "cell": self.cell_tag() }),
                );
            }
            Cmce::SdsText { from_ssi, to_ssi, pid, coding, text } => {
                let (from_ssi, to_ssi) = (self.ssi(from_ssi), self.ssi(to_ssi));
                self.emit(
                    "tetra_sds",
                    json!({ "from_ssi": from_ssi, "to_ssi": to_ssi, "pid": pid, "coding": coding,
                            "text": text, "encrypted": false }),
                )
            }
            Cmce::Status { from_ssi, to_ssi, value } => {
                let (from_ssi, to_ssi) = (self.ssi(from_ssi), self.ssi(to_ssi));
                self.emit(
                    "tetra_sds",
                    json!({ "from_ssi": from_ssi, "to_ssi": to_ssi, "pid": 0,
                            "text": format!("Status 0x{value:04X}"), "encrypted": false }),
                )
            }
            Cmce::Lip { from_ssi, lat, lon } => {
                // Rounded to about 1 km: a radio's track must not pin down a person.
                let from_ssi = self.ssi(from_ssi);
                self.emit(
                    "tetra_lip",
                    json!({ "from_ssi": from_ssi, "lat": round_1km(lat), "lon": round_1km(lon), "accuracy_m": 1000.0 }),
                )
            }
        }
    }

    /// TCH traffic: synthesise speech **only** for an unencrypted call; enciphered traffic is muted.
    fn traffic(&mut self, type5: &[bool]) {
        let Some(seed) = self.cell_seed() else { return };
        let Some(t1) = coding::decode_block(type5, SCH_F_LEN, Rate::R23, seed) else {
            // Undecodable traffic (ciphertext or noise): one muted frame keeps the timeline aligned.
            let silent = self.voice.mute();
            self.audio.extend(silent);
            return;
        };
        let Some(Block::Traffic { usage_marker, encrypted, speech }) = pdu::parse_block(&t1) else {
            return;
        };
        let call_encrypted = self.calls.get(&usage_marker).is_some_and(|c| c.encrypted);
        let pcm = if encrypted || call_encrypted {
            // HARD RULE: never run enciphered speech through the codec, even if the bits decoded.
            self.voice.mute()
        } else {
            self.voice.frame(&speech)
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

/// One TETRA downlink channel: differential demod/sync and the receive state machine. The host
/// delivers the channelised 25 kHz IQ already band-limited, so no extra channel filter is applied.
// shortcut: no matched root-raised-cosine receive filter (it would distort this constant-envelope
// rendering); add one with real RRC π/4-DQPSK for weak on-air signals (spec §5.4).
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
        for (kind, type5) in self.demod.process(iq) {
            self.rx.burst(kind, &type5);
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
