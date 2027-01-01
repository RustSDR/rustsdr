//! Digital voice decoder: DMR (ETSI TS 102 361-1/-2/-3), dPMR (ETSI TS 102 490 /
//! TS 102 658), NXDN (NXDN TS 1-A), P25 Phase 1 (TIA-102.BAAA/AABB), Yaesu System Fusion, D-STAR
//! (JARL) and M17. Written from those public specifications alone; P25 Phase 2 (TDMA traffic
//! channels) from docs/specs/p25p2.md. Also MPT 1327 trunking control channels (1200 baud FFSK
//! on the same FM stream, see [`mpt1327`]) and EDACS control channels (see [`edacs`]).
//!
//! One shared front end: FM discriminator → 48 kS/s → a short boxcar → sync correlators that give
//! symbol timing and the ±1/±3 levels → slicer. 4800 symbols/s for DMR, NXDN96, P25, YSF and M17,
//! 2400 for dPMR and NXDN48, 6000 for P25 Phase 2 (its H-DQPSK phase steps are four frequencies
//! to a discriminator). D-STAR's GMSK is binary FM at 4800 bit/s: the same correlators with
//! ±3-only patterns and a sign slicer. Emits one `digital` event per call start/update/end, data
//! message or control block: [`Digital`]. Speech (AMBE+2, D-STAR AMBE, IMBE) is decoded by
//! [`sdr_vocoder`] through [`VoiceCodec`] and played as the channel's audio, as is M17's Codec 2;
//! encrypted calls are flagged and stay muted.

pub mod fec;
pub mod lrrp;
pub mod synth;

mod callwav;
mod dmr;
mod dpmr;
mod dstar;
mod edacs;
mod m17;
#[cfg(not(target_arch = "wasm32"))]
mod m17sig;
mod mpt1327;
mod nxdn;
mod p25;
pub mod p25p2;
mod speech;
mod trunk_dmr;
mod ysf;

pub use speech::Mbe;

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::audio::FmDiscriminator;
use sdr_dsp::{Decimator, Fir, Resampler};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(DigitalPlugin);
}

/// Sample rate of the demodulated stream: 10 samples per symbol at 4800 Bd, 20 at 2400 Bd.
pub const RATE: f64 = 48_000.0;
/// A call ends when nothing of it was heard for this long.
const HANG_S: f64 = 1.0;

/// Port for vocoder frames → audio. DMR, dPMR, NXDN, P25, YSF and D-STAR carry AMBE/IMBE-family
/// voice ([`Mbe`] decodes it in software); M17 carries Codec 2. One instance per stream.
pub trait VoiceCodec: Send {
    /// One vocoder frame (`protocol` as in [`Digital::protocol`]) → 8 kHz PCM appended to `pcm`.
    /// `frame` is the air bits in transmission order, one per byte: 72 (AMBE+2), 104 (YSF V/D
    /// mode 2) or 144 (IMBE); D-STAR passes its 9 voice bytes as received; M17 passes its Codec 2
    /// bytes: 16 (two 3200 frames, earlier first) or 8 (one 1600 frame).
    fn decode(&mut self, protocol: &str, frame: &[u8], pcm: &mut Vec<i16>);
}

/// A vocoder frame found by a protocol decoder.
pub(crate) struct Voice {
    /// As in [`Digital::protocol`].
    pub protocol: &'static str,
    /// DMR time slot 1 or 2; 0 for the other protocols.
    pub slot: u8,
    /// As [`VoiceCodec::decode`] takes it.
    pub frame: Vec<u8>,
    pub encrypted: bool,
}

/// Bits → one byte per bit.
pub(crate) fn air(b: &[bool]) -> Vec<u8> {
    b.iter().map(|&x| x as u8).collect()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// auto, dmr, dpmr, nxdn48, nxdn96, p25, ysf, dstar, m17, mpt1327, edacs or edacs-ea
    /// (extended addressing).
    pub protocol: String,
    /// Receivers whose FM output is upside down.
    pub invert: bool,
    /// Decode speech and play it.
    pub voice: bool,
    /// DMR time slot to hear: 1, 2, 3 = both mixed, 0 = the slot with the current call.
    pub slot: u8,
    /// Talkgroups and radios with a priority or locked out (the user's directory).
    pub rules: Vec<Rule>,
    /// DMR: only this colour code (a repeater picked from a list); calls with another are dropped.
    pub color_code: Option<u8>,
    /// P25 Phase 2 scrambling seed (WACN ‖ SYSID ‖ NAC), from the grant that tuned this receiver.
    pub p25_seed: Option<u64>,
    /// Show the probes inside the decoder (see `sdr_plugin_api::Probe`); off costs nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub probes: bool,
    /// M17 stream-signature public keys the user added: (signer callsign, hex of the secp256r1
    /// public key, 64 octets X‖Y). Empty unless any were entered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub m17_keys: Vec<(String, String)>,
    /// Save each call's speech as its own WAV file in this folder (needs `voice`); `None` = off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wav_dir: Option<String>,
    /// The feeding receiver's squelch level (dB, as its level meter): while the channel stays
    /// below it, frames are not searched for ([`Gate`]); `None` = always searched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub squelch_db: Option<f32>,
}

/// A directory entry the decoder acts on. [`rank`] works on any [`Digital`], so trunking
/// grants (control events with src/dst) can be ranked the same way as calls.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Rule {
    /// As in [`Digital::protocol`].
    pub protocol: String,
    /// Colour code, RAN or NAC the entry belongs to; `None` = any system.
    pub network: Option<u32>,
    /// A talkgroup (matches the called group) or a radio (the caller, or the called radio of a
    /// private call).
    pub group: bool,
    pub id: u32,
    /// 1 = most important … 99; 0 = none.
    pub priority: u32,
    /// Never played.
    pub lockout: bool,
}

impl Rule {
    pub fn matches(&self, d: &Digital) -> bool {
        let net = (d.color_code.map(u32::from))
            .or(d.ran.map(u32::from))
            .or(d.nac.map(u32::from));
        self.protocol == d.protocol
            && self.network.is_none_or(|n| net == Some(n))
            && if self.group {
                d.call == "group" && d.dst == self.id
            } else {
                d.src == self.id || (d.call == "private" && d.dst == self.id)
            }
    }
}

/// How much a call should be heard: `None` = locked out, else higher first (0 = no priority).
pub fn rank(rules: &[Rule], d: &Digital) -> Option<u32> {
    let hits = rules.iter().filter(|r| r.matches(d));
    let mut best = 0;
    for r in hits {
        if r.lockout {
            return None;
        }
        if r.priority > 0 {
            best = best.max(100 - r.priority.min(99));
        }
    }
    Some(best)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            protocol: "auto".into(),
            invert: false,
            voice: true,
            slot: 0,
            rules: Vec::new(),
            color_code: None,
            p25_seed: None,
            probes: false,
            m17_keys: Vec::new(),
            wav_dir: None,
            squelch_db: None,
        }
    }
}

/// Squelch in front of the frame search, so a quiet channel costs little: while the level is
/// below the squelch the demodulated samples only fill a 0.5 s pre-roll; when it opens the
/// pre-roll is searched first (a sync just before the level crossed is not lost), and the search
/// carries on 1.5 s after the level falls again.
#[derive(Default)]
struct Gate {
    preroll: VecDeque<f32>,
    /// Samples of hang left.
    hang: usize,
}

impl Gate {
    const PREROLL_S: f64 = 0.5;
    const HANG_S: f64 = 1.5;

    /// One block at [`RATE`], `open` when its level is at or over the squelch: what to search goes
    /// in `out` (nothing, the block, or the pre-roll and then the block).
    fn pass(&mut self, open: bool, block: &[f32], out: &mut Vec<f32>) {
        out.clear();
        if open {
            out.extend(self.preroll.drain(..));
            self.hang = (Self::HANG_S * RATE) as usize;
        }
        if open || self.hang > 0 {
            self.hang = self.hang.saturating_sub(if open { 0 } else { block.len() });
            out.extend_from_slice(block);
            return;
        }
        self.preroll.extend(block);
        let over = self.preroll.len().saturating_sub((Self::PREROLL_S * RATE) as usize);
        self.preroll.drain(..over);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Gps {
    pub lat: f64,
    pub lon: f64,
}

/// A `digital` event.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Digital {
    /// DMR, dPMR, NXDN48, NXDN96, P25, YSF, D-Star, M17, MPT1327 or EDACS.
    pub protocol: String,
    /// voice_start, voice (new alias/GPS/text during a call), voice_end, data, csbk/control, or
    /// for trunked systems grant (channel assignment), release (call cleared) and site.
    pub kind: String,
    /// DMR time slot 1 or 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
    /// DMR colour code or dPMR channel code number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_code: Option<u8>,
    /// NXDN radio access number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<u8>,
    /// P25 network access code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nac: Option<u16>,
    /// group, private or empty when not known.
    pub call: String,
    pub src: u32,
    pub dst: u32,
    /// Callsigns, for the amateur modes (YSF, D-Star, M17) that use them instead of numeric IDs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src_call: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dst_call: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub encrypted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gps: Option<Gps>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Voice heard so far (voice, voice_end).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f32>,
    /// What a control block or data header was, in words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<String>,
    /// Trunking (`grant`, `release`, `site`): the channel as the protocol numbers it: DMR LPCN
    /// or LCN, P25 channel (4-bit identifier, 12-bit number), NXDN channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u16>,
    /// Its downlink frequency, when the air interface gave it (P25 IDEN_UP, DMR absolute
    /// channel parameters); `None` leaves it to the user's channel table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freq_hz: Option<f64>,
    /// Trunked system key, e.g. "DMR T3 small 37/3", "P25 BEE00-3A1 1/4", "Cap+ CC 1".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// tier3, capplus, conplus, xpt, p25 or nxdn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trunk: Option<String>,
    /// P25 Phase 2 grants: the traffic channel's scrambling seed (WACN ‖ SYSID ‖ NAC), for the
    /// receiver that follows it ([`Settings::p25_seed`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p25_seed: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub emergency: bool,
    /// A grant repeated for radios joining a call already in progress.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub late_entry: bool,
    /// Location reports (LRRP, NMEA): heading in degrees, speed as sent, fix time (UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_deg: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_raw: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    /// Voice (voice, voice_end): bit errors the vocoder FEC corrected so far in the call, in % of
    /// the bits it checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ber: Option<f32>,
}

// ---------- 4-FSK front end ----------

#[derive(Clone, Copy, Debug)]
pub(crate) struct Levels {
    pub dc: f32,
    pub gain: f32,
}

impl Levels {
    /// Nearest of +3 (01), +1 (00), −1 (10), −3 (11).
    pub fn dibit(&self, x: f32) -> u8 {
        let v = (x - self.dc) / self.gain;
        if v >= 2.0 {
            0b01
        } else if v >= 0.0 {
            0b00
        } else if v >= -2.0 {
            0b10
        } else {
            0b11
        }
    }
}

/// Dibits → symbol values.
pub(crate) fn symbol(d: u8) -> f32 {
    [1.0, 3.0, -1.0, -3.0][d as usize & 3]
}

/// Bits (pairs) → dibits.
pub(crate) fn dibits_of(bits: &[bool]) -> Vec<u8> {
    bits.chunks(2)
        .map(|c| (c[0] as u8) << 1 | c.get(1).copied().unwrap_or(false) as u8)
        .collect()
}

/// Dibits → bits.
pub(crate) fn bits_of(d: &[u8]) -> Vec<bool> {
    d.iter().flat_map(|&x| [x >> 1 == 1, x & 1 == 1]).collect()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Proto {
    Dmr,
    Dpmr,
    Nxdn96,
    Nxdn48,
    P25,
    Ysf,
    Dstar,
    M17,
}

struct Pattern {
    owner: Proto,
    id: u8,
    /// Symbol values minus their mean.
    syms: Vec<f32>,
    mean: f32,
    energy: f32,
    threshold: f32,
    peak: Option<(f32, i64)>,
}

/// A sync found by a correlator: pattern `id` of `owner` starting (first symbol centre) at `start`.
pub(crate) struct Found {
    pub owner: Proto,
    pub id: u8,
    pub start: i64,
    pub lv: Levels,
    /// Normalised correlation, up to 1.
    pub score: f32,
}

/// Filtered discriminator samples at [`RATE`] and the sync correlators for one symbol rate.
pub(crate) struct Front {
    pub sps: i64,
    hist: VecDeque<f32>,
    sum: f32,
    buf: Vec<f32>,
    /// Absolute index of `buf[0]`.
    base: i64,
    pats: Vec<Pattern>,
    /// This sample's window sums (pattern length, Σx, Σx²): patterns of one length share them.
    sums: Vec<(usize, f32, f32)>,
}

impl Front {
    fn new(sps: i64) -> Self {
        Self {
            sps,
            hist: VecDeque::from(vec![0.0; (sps / 2) as usize]),
            sum: 0.0,
            buf: Vec::new(),
            base: 0,
            pats: Vec::new(),
            sums: Vec::new(),
        }
    }

    /// Adds a sync pattern (as dibits) to search for.
    fn watch(&mut self, owner: Proto, id: u8, dibits: &[u8]) {
        let s: Vec<f32> = dibits.iter().map(|&d| symbol(d)).collect();
        let mean = s.iter().sum::<f32>() / s.len() as f32;
        let syms: Vec<f32> = s.iter().map(|v| v - mean).collect();
        let energy = syms.iter().map(|v| v * v).sum();
        self.pats.push(Pattern {
            owner,
            id,
            threshold: if syms.len() >= 20 { 0.75 } else { 0.85 },
            syms,
            mean,
            energy,
            peak: None,
        });
    }

    /// Absolute index of the newest sample.
    pub fn now(&self) -> i64 {
        self.base + self.buf.len() as i64 - 1
    }

    fn at(&self, abs: i64) -> Option<f32> {
        self.buf
            .get(usize::try_from(abs - self.base).ok()?)
            .copied()
    }

    /// `n` dibits, the first centred at `start`.
    pub fn dibits(&self, start: i64, n: usize, lv: &Levels) -> Option<Vec<u8>> {
        (0..n as i64)
            .map(|k| self.at(start + k * self.sps).map(|x| lv.dibit(x)))
            .collect()
    }

    /// `n` symbols as 2n bits.
    pub fn bits(&self, start: i64, n: usize, lv: &Levels) -> Option<Vec<bool>> {
        Some(
            self.dibits(start, n, lv)?
                .into_iter()
                .flat_map(|d| [d >> 1 == 1, d & 1 == 1])
                .collect(),
        )
    }

    fn push(&mut self, x: f32, found: &mut Vec<Found>) {
        // Half-symbol boxcar: removes most of the noise, keeps the symbol centres flat.
        self.sum += x - self.hist.pop_front().unwrap_or(0.0);
        self.hist.push_back(x);
        self.buf.push(self.sum / self.hist.len() as f32);
        let len = self.buf.len() as i64;
        let now = self.now();
        let sps = self.sps;
        self.sums.clear();
        for p in &mut self.pats {
            let n = p.syms.len() as i64;
            let span = (n - 1) * sps;
            if len <= span {
                continue;
            }
            let i0 = (len - 1 - span) as usize;
            let window = (0..n as usize).map(|k| self.buf[i0 + k * sps as usize]);
            let (sx, sxx) = match self.sums.iter().find(|w| w.0 == n as usize) {
                Some(&(_, sx, sxx)) => (sx, sxx),
                None => {
                    let (sx, sxx) = window.clone().fold((0f32, 0f32), |(a, b), x| (a + x, b + x * x));
                    self.sums.push((n as usize, sx, sxx));
                    (sx, sxx)
                }
            };
            let ssx = window.zip(&p.syms).fold(0f32, |a, (x, s)| a + s * x);
            let var = sxx - sx * sx / n as f32;
            let c = if var > 1e-12 {
                ssx / (var * p.energy).sqrt()
            } else {
                0.0
            };
            let start = now - span;
            if c > p.threshold && p.peak.is_none_or(|(best, _)| c > best) {
                p.peak = Some((c, start));
            }
            // Report the best phase once the correlation has had half a symbol to peak.
            if let Some((score, s)) = p.peak
                && start - s >= sps / 2
            {
                p.peak = None;
                let i = (s - self.base) as usize;
                let xs = (0..n as usize).map(|k| self.buf[i + k * sps as usize]);
                let (mut sx, mut ssx) = (0f32, 0f32);
                for (x, s) in xs.zip(&p.syms) {
                    sx += x;
                    ssx += s * x;
                }
                let gain = ssx / p.energy;
                found.push(Found {
                    owner: p.owner,
                    id: p.id,
                    start: s,
                    score,
                    lv: Levels {
                        dc: sx / n as f32 - gain * p.mean,
                        gain,
                    },
                });
            }
        }
        // Keep about 2 s of history.
        if self.buf.len() > 4 * RATE as usize {
            let cut = self.buf.len() - 2 * RATE as usize;
            self.buf.drain(..cut);
            self.base += cut as i64;
        }
    }
}

/// Frame decodes waiting for their samples: (first symbol, sync id, levels, sample needed last).
#[derive(Default)]
pub(crate) struct Jobs(Vec<(i64, u8, Levels, i64)>);

impl Jobs {
    /// Queues a decode of `syms` symbols from `start`, unless the same sync is already queued.
    pub fn add(&mut self, f: &Front, s: &Found, start: i64, syms: i64) {
        if !self
            .0
            .iter()
            .any(|j| j.1 == s.id && (j.0 - start).abs() < 2 * f.sps)
        {
            let last = start + (syms - 1) * f.sps + f.sps / 2;
            self.0.push((start, s.id, s.lv, last));
        }
    }

    /// The queued decodes whose samples are all in, oldest first.
    pub fn due(&mut self, f: &Front) -> Vec<(i64, u8, Levels)> {
        let now = f.now();
        let mut v = Vec::new();
        self.0.retain(|&(s, id, lv, last)| {
            let ready = last <= now;
            if ready {
                v.push((s, id, lv));
            }
            !ready
        });
        v.sort_by_key(|j| j.0);
        v
    }
}

/// Sample count → seconds.
pub(crate) fn secs(n: i64) -> f32 {
    (n as f64 / RATE) as f32
}

pub(crate) const HANG: i64 = (HANG_S * RATE) as i64;

/// Decodes the demodulated stream at [`RATE`].
pub(crate) struct Receiver {
    fast: Front,
    slow: Front,
    /// 6000 Bd: P25 Phase 2.
    p2: Front,
    dmr: Option<dmr::Dmr>,
    dpmr: Option<dpmr::Dpmr>,
    nxdn96: Option<nxdn::Nxdn>,
    nxdn48: Option<nxdn::Nxdn>,
    p25: Option<p25::P25>,
    ysf: Option<ysf::Ysf>,
    dstar: Option<dstar::Dstar>,
    m17: Option<m17::M17>,
    mpt1327: Option<mpt1327::Mpt1327>,
    edacs: Option<edacs::Edacs>,
    found: Vec<Found>,
    /// Every sync found (owner, pattern, first symbol), when asked for by [`identify`].
    syncs: Option<Vec<(Proto, u8, i64)>>,
    /// The symbol diagram being filled: (front, first symbol, levels, protocol).
    scope_job: Option<(usize, i64, Levels, Proto)>,
    /// The latest symbol diagram, taken by the channel: protocol and [`SCOPE`] symbol values.
    pub scope: Option<(&'static str, Vec<f32>)>,
}

/// Symbols per symbol diagram (SDR++'s symbol view), from a sync on.
pub const SCOPE: usize = 96;
/// The sync correlation a symbol diagram starts from, at least.
const SCOPE_SYNC: f32 = 0.98;
/// The ±1 level of that sync, at least: about 60 Hz deviation (the protocols use 350 Hz or more).
const SCOPE_GAIN: f32 = 0.02;
/// Symbol diagrams per second at most.
const SCOPE_EVERY_S: f64 = 0.25;

impl Proto {
    fn name(self) -> &'static str {
        match self {
            Proto::Dmr => "DMR",
            Proto::Dpmr => "dPMR",
            Proto::Nxdn96 => "NXDN96",
            Proto::Nxdn48 => "NXDN48",
            Proto::P25 => "P25",
            Proto::Ysf => "YSF",
            Proto::Dstar => "D-Star",
            Proto::M17 => "M17",
        }
    }
}

impl Receiver {
    /// Moves the vocoder frames decoded so far to `out`, in protocol order.
    pub fn take_voice(&mut self, out: &mut Vec<Voice>) {
        self.dmr.iter_mut().for_each(|d| out.append(&mut d.voice));
        self.dpmr.iter_mut().for_each(|d| out.append(&mut d.voice));
        self.nxdn96
            .iter_mut()
            .for_each(|d| out.append(&mut d.voice));
        self.nxdn48
            .iter_mut()
            .for_each(|d| out.append(&mut d.voice));
        self.p25.iter_mut().for_each(|d| out.append(&mut d.voice));
        self.ysf.iter_mut().for_each(|d| out.append(&mut d.voice));
        self.dstar.iter_mut().for_each(|d| out.append(&mut d.voice));
        self.m17.iter_mut().for_each(|d| out.append(&mut d.voice));
    }
}

/// Hex string → bytes, or `None` if it is not clean hex of whole octets.
fn hex_bytes(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    s.len().is_multiple_of(2).then_some(())?;
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

impl Receiver {
    /// A Phase 2 scrambling seed for the P25 decoder; `None` keeps the one it has.
    pub fn p25_seed(&mut self, seed: Option<u64>) {
        if let (Some(s), Some(p)) = (seed, &mut self.p25) {
            p.set_seed(s);
        }
    }

    /// The M17 stream-signature public keys the user added: (signer callsign, hex of the key).
    pub fn set_m17_keys(&mut self, keys: &[(String, String)]) {
        if let Some(m) = &mut self.m17 {
            m.keys = keys.iter().filter_map(|(s, hex)| Some((s.clone(), hex_bytes(hex)?))).collect();
        }
    }

    pub fn new(protocol: &str) -> Self {
        const ALL: [&str; 11] = [
            "dmr", "dpmr", "nxdn48", "nxdn96", "p25", "ysf", "dstar", "m17", "mpt1327", "edacs", "edacs-ea",
        ];
        let on = |p: &str| protocol == p || !ALL.contains(&protocol);
        let mut r = Self {
            fast: Front::new((RATE / 4800.0) as i64),
            slow: Front::new((RATE / 2400.0) as i64),
            p2: Front::new((RATE / 6000.0) as i64),
            dmr: on("dmr").then(dmr::Dmr::default),
            dpmr: on("dpmr").then(dpmr::Dpmr::default),
            nxdn96: on("nxdn96").then(|| nxdn::Nxdn::new("NXDN96")),
            nxdn48: on("nxdn48").then(|| nxdn::Nxdn::new("NXDN48")),
            p25: on("p25").then(p25::P25::default),
            ysf: on("ysf").then(ysf::Ysf::default),
            dstar: on("dstar").then(dstar::Dstar::default),
            m17: on("m17").then(m17::M17::default),
            mpt1327: on("mpt1327").then(mpt1327::Mpt1327::default),
            edacs: (on("edacs") || protocol == "edacs-ea").then(|| edacs::Edacs::new(protocol == "edacs-ea")),
            found: Vec::new(),
            syncs: None,
            scope_job: None,
            scope: None,
        };
        if r.dmr.is_some() {
            for (i, &p) in dmr::SYNCS.iter().enumerate() {
                r.fast
                    .watch(Proto::Dmr, i as u8, &dibits_of(&fec::bits(p, 48)));
            }
        }
        if r.dpmr.is_some() {
            for (i, &(p, n)) in dpmr::SYNCS.iter().enumerate() {
                r.slow
                    .watch(Proto::Dpmr, i as u8, &dibits_of(&fec::bits(p, n)));
            }
        }
        let fsw = dibits_of(&fec::bits(nxdn::FSW, 20));
        if r.nxdn96.is_some() {
            r.fast.watch(Proto::Nxdn96, 0, &fsw);
        }
        if r.nxdn48.is_some() {
            r.slow.watch(Proto::Nxdn48, 0, &fsw);
        }
        if r.p25.is_some() {
            r.fast
                .watch(Proto::P25, 0, &dibits_of(&fec::bits(p25::SYNC, 48)));
            // Phase 2 S-ISCH (sync ids 1 and 2: upright and inverted).
            let s = fec::bits(p25p2::S_ISCH, 40);
            r.p2.watch(Proto::P25, 1, &dibits_of(&s));
            r.p2.watch(Proto::P25, 2, &dibits_of(&fec::bits(p25p2::S_ISCH ^ 0xAA_AAAA_AAAA, 40)));
        }
        if r.ysf.is_some() {
            r.fast
                .watch(Proto::Ysf, 0, &dibits_of(&fec::bits(ysf::SYNC, 40)));
        }
        if r.dstar.is_some() {
            for (i, p) in dstar::SYNCS.iter().enumerate() {
                r.fast.watch(Proto::Dstar, i as u8, &dstar::levels(p));
            }
        }
        if r.m17.is_some() {
            for (i, &(p, n)) in m17::SYNCS.iter().enumerate() {
                r.fast
                    .watch(Proto::M17, i as u8, &dibits_of(&fec::bits(p, n)));
            }
        }
        r
    }

    pub fn push(&mut self, x: f32, out: &mut Vec<Digital>) {
        if let Some(m) = &mut self.mpt1327 {
            m.push(x, out);
        }
        if let Some(e) = &mut self.edacs {
            e.push(x, out);
        }
        for k in 0..3 {
            let f = match k {
                0 => &mut self.fast,
                1 => &mut self.slow,
                _ => &mut self.p2,
            };
            if f.pats.is_empty() {
                continue;
            }
            f.push(x, &mut self.found);
            let f = [&self.fast, &self.slow, &self.p2][k];
            for s in self.found.drain(..) {
                if let Some(v) = &mut self.syncs {
                    v.push((s.owner, s.id, s.start));
                }
                // Near-perfect syncs of a real deviation only: chance matches (on a bare carrier
                // too) would scale the levels wrong.
                if self.scope_job.is_none() && s.score >= SCOPE_SYNC && s.lv.gain >= SCOPE_GAIN {
                    self.scope_job = Some((k, s.start, s.lv, s.owner));
                }
                match s.owner {
                    Proto::Dmr => self.dmr.iter_mut().for_each(|d| d.on_sync(f, &s)),
                    Proto::Dpmr => self.dpmr.iter_mut().for_each(|d| d.on_sync(f, &s)),
                    Proto::Nxdn96 => self.nxdn96.iter_mut().for_each(|d| d.on_sync(f, &s)),
                    Proto::Nxdn48 => self.nxdn48.iter_mut().for_each(|d| d.on_sync(f, &s)),
                    Proto::P25 => self.p25.iter_mut().for_each(|d| d.on_sync(f, &s)),
                    Proto::Ysf => self.ysf.iter_mut().for_each(|d| d.on_sync(f, &s)),
                    Proto::Dstar => self.dstar.iter_mut().for_each(|d| d.on_sync(f, &s)),
                    Proto::M17 => self.m17.iter_mut().for_each(|d| d.on_sync(f, &s)),
                }
            }
            if let Some((j, start, lv, owner)) = self.scope_job
                && j == k
                && f.now() >= start + SCOPE as i64 * f.sps
            {
                // Outer levels at ±1, inner at ±1/3.
                let v = (0..SCOPE as i64).filter_map(|i| f.at(start + i * f.sps)).map(|x| (x - lv.dc) / lv.gain / 3.0).collect();
                self.scope = Some((owner.name(), v));
                self.scope_job = None;
            }
            if k == 2 {
                self.p25.iter_mut().for_each(|d| d.tick_p2(f, out));
            } else if k == 0 {
                self.dmr.iter_mut().for_each(|d| d.tick(f, out));
                self.nxdn96.iter_mut().for_each(|d| d.tick(f, out));
                self.p25.iter_mut().for_each(|d| d.tick(f, out));
                self.ysf.iter_mut().for_each(|d| d.tick(f, out));
                self.dstar.iter_mut().for_each(|d| d.tick(f, out));
                self.m17.iter_mut().for_each(|d| d.tick(f, out));
            } else {
                self.dpmr.iter_mut().for_each(|d| d.tick(f, out));
                self.nxdn48.iter_mut().for_each(|d| d.tick(f, out));
            }
        }
    }
}

// ---------- Protocol identification ----------

/// What [`identify`] heard on a carrier.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Identified {
    /// As in [`Digital::protocol`].
    pub protocol: &'static str,
    /// Events from frames that decoded: calls, data, control blocks.
    pub frames: usize,
    /// Long syncs on the frame grid of an earlier one; 0 when no more than chance.
    pub syncs: usize,
    /// DMR colour code or dPMR channel code, NXDN RAN, P25 NAC: when a frame carrying it decoded.
    pub color_code: Option<u8>,
    pub ran: Option<u8>,
    pub nac: Option<u16>,
}

impl Identified {
    /// "CC 1", "RAN 12", "NAC 293" or empty.
    pub fn code(&self) -> String {
        match (self.color_code, self.ran, self.nac) {
            (Some(c), ..) => format!("CC {c}"),
            (_, Some(r), _) => format!("RAN {r}"),
            (.., Some(n)) => format!("NAC {n:03X}"),
            _ => String::new(),
        }
    }
}

/// Protocols whose sync is 20 symbols or longer (so chance matches on noise are rare), with their
/// frame grid in symbols: syncs of one transmission are a whole number of grid steps apart. DMR
/// bursts are 30 ms, P25 frames are built of 36-symbol status blocks, YSF frames are 100 ms,
/// D-Star voice frames 20 ms. The short syncs (dPMR FS2/FS3, NXDN, M17) match noise every few
/// milliseconds; those protocols are named only from frames that decoded.
const LONG_SYNCS: [(Proto, &str, i64); 4] = [
    (Proto::Dmr, "DMR", 144),
    (Proto::P25, "P25", 36),
    (Proto::Ysf, "YSF", 480),
    (Proto::Dstar, "D-Star", 96),
];

/// Names the digital-voice protocol of a capture (`rate` S/s, the carrier at 0 Hz; a second or
/// more). Frames that decoded (with their FEC checks) decide; without any, long syncs that sit on
/// their protocol's frame grid relative to an earlier one, clearly more often than chance would
/// put them there, still name an idle DMR repeater or a D-Star voice stream joined late. Receive only: nothing is played.
pub fn identify(iq: &[Complex32], rate: f64) -> Option<Identified> {
    let settings = Settings {
        voice: false,
        ..Default::default()
    };
    let mut ch = DigitalChannel::new(settings, rate);
    ch.rx.syncs = Some(Vec::new());
    let mut out = ChannelOutput::default();
    for c in iq.chunks(16_384) {
        ch.process(c, &mut out);
    }
    let syncs = ch.rx.syncs.take().unwrap_or_default();
    let events: Vec<Digital> = out
        .events
        .into_iter()
        .filter_map(|e| serde_json::from_value(e.payload).ok())
        .collect();
    let mut best: Option<Identified> = None;
    for name in [
        "DMR", "dPMR", "NXDN96", "NXDN48", "P25", "YSF", "D-Star", "M17",
    ] {
        let mine: Vec<&Digital> = events.iter().filter(|e| e.protocol == name).collect();
        let grid = LONG_SYNCS
            .iter()
            .find(|g| g.1 == name)
            .map_or(0, |&(p, _, grid)| {
                let g = grid * 10;
                let at: Vec<i64> = syncs.iter().filter(|s| s.0 == p).map(|s| s.2).collect();
                // Pairs up to 0.5 s apart; a chance pair lands on the grid (±5 samples) 11 times in g.
                let (mut pairs, mut hits) = (0, 0);
                for (i, &b) in at.iter().enumerate() {
                    let near = at[..i]
                        .iter()
                        .filter(|&&a| b - a > g / 2 && b - a <= RATE as i64 / 2);
                    pairs += near.clone().count();
                    hits += near.clone().any(|&a| {
                        let r = (b - a).rem_euclid(g);
                        r.min(g - r) <= 5
                    }) as usize;
                }
                let chance = pairs as f64 * 11.0 / g as f64;
                if hits as f64 > chance + 3.0 * chance.sqrt() + 1.0 {
                    hits
                } else {
                    0
                }
            });
        let (frames, syncs) = (mine.len(), grid);
        // Decoded frames outweigh any number of syncs.
        if frames + syncs > 0
            && best
                .as_ref()
                .is_none_or(|b| (frames, syncs) > (b.frames, b.syncs))
        {
            best = Some(Identified {
                protocol: name,
                frames,
                syncs,
                color_code: mine.iter().find_map(|e| e.color_code),
                ran: mine.iter().find_map(|e| e.ran),
                nac: mine.iter().find_map(|e| e.nac),
            });
        }
    }
    best
}

/// Tells an analog receiver that the channel carries digital voice (DMR, dPMR, NXDN, P25, YSF,
/// D-Star, M17), so it can mute the buzz. Receive only: it plays and decodes no speech.
pub struct DigitalWatch {
    ch: DigitalChannel,
    out: ChannelOutput,
    /// Recent long syncs (protocol, sample at [`RATE`]).
    recent: Vec<(Proto, i64)>,
    /// The protocol a frame that passed its checks named, until its call ends.
    confirmed: Option<String>,
    /// Input samples since digital was last seen.
    since: f64,
    input_rate: f64,
}

impl DigitalWatch {
    pub fn new(input_rate: f64) -> Self {
        let mut ch = DigitalChannel::new(
            Settings {
                voice: false,
                ..Default::default()
            },
            input_rate,
        );
        ch.rx.syncs = Some(Vec::new());
        Self {
            ch,
            out: ChannelOutput::default(),
            recent: Vec::new(),
            confirmed: None,
            since: f64::INFINITY,
            input_rate,
        }
    }

    /// Feeds the channel IQ; true while digital voice was heard in the last half second.
    pub fn push(&mut self, iq: &[Complex32]) -> bool {
        self.out.events.clear();
        self.out.audio.clear();
        self.ch.process(iq, &mut self.out);
        let syncs = self.ch.rx.syncs.as_mut().map(std::mem::take).unwrap_or_default();
        // Evidence, strongest first: a frame that passed its checks; any sync of the protocol
        // such a frame named; or DMR/P25 syncs on their frame grid (an idle repeater, a call
        // joined late). Other protocols' syncs alone also turn up in noise and analog tones.
        let mut seen = false;
        for e in &self.out.events {
            let d: Option<Digital> = serde_json::from_value(e.payload.clone()).ok();
            if let Some(d) = d {
                seen = d.kind != "voice_end";
                self.confirmed = seen.then_some(d.protocol);
            }
        }
        let name = |p: Proto| match p {
            Proto::Dmr => "DMR",
            Proto::Dpmr => "dPMR",
            Proto::Nxdn96 => "NXDN96",
            Proto::Nxdn48 => "NXDN48",
            Proto::P25 => "P25",
            Proto::Ysf => "YSF",
            Proto::Dstar => "D-Star",
            Proto::M17 => "M17",
        };
        seen |= syncs.iter().any(|s| self.confirmed.as_deref() == Some(name(s.0)));
        let mut hits = 0;
        // P25 Phase 2's 20-symbol S-ISCH (ids 1, 2) turns up in noise too often to count here.
        for &(p, id, at) in &syncs {
            let long = matches!(p, Proto::Dmr) || p == Proto::P25 && id == 0;
            if let Some(&(_, _, grid)) = LONG_SYNCS.iter().find(|g| g.0 == p && long) {
                let g = grid * 10;
                hits += self.recent.iter().any(|&(q, b)| {
                    let r = (at - b).rem_euclid(g);
                    q == p && at - b > g / 2 && r.min(g - r) <= 5
                }) as usize;
                self.recent.push((p, at));
            }
        }
        if let Some(&(_, last)) = self.recent.last() {
            self.recent.retain(|s| last - s.1 <= RATE as i64 / 2);
        }
        seen |= hits >= 2;
        self.since = if seen { 0.0 } else { self.since + iq.len() as f64 };
        self.since < self.input_rate / 2.0
    }
}

// ---------- Channel plugin ----------

struct DigitalPlugin;

impl RxChannelPlugin for DigitalPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "digital",
            name: "Digital voice with speech (DMR, dPMR, NXDN, P25, YSF, D-Star, M17)",
            min_sample_rate: RATE,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(DigitalChannel::new(s, input_rate)))
    }
}

struct DigitalChannel {
    settings: Settings,
    dec: Decimator,
    filter: Fir,
    fm: FmDiscriminator,
    resampler: Resampler,
    rx: Receiver,
    iq: Vec<Complex32>,
    audio: Vec<f32>,
    demod: Vec<f32>,
    events: Vec<Digital>,
    voice: Vec<Voice>,
    speech: speech::Speech,
    /// The last call heard per (protocol, DMR slot), kept after it ends so its last frames are
    /// still ranked as its own.
    calls: Vec<Digital>,
    /// Bit errors and bits checked in the current call per (protocol, DMR slot).
    errors: Vec<(&'static str, u8, u32, u32)>,
    /// Samples at [`RATE`] so far, when a frame last decoded and when a symbol diagram last went out.
    samples: u64,
    heard_at: Option<u64>,
    scope_at: u64,
    /// The eye of the filtered discriminator: the four FSK levels (4FSK has no IQ constellation).
    eye: sdr_plugin_api::Probe,
    /// The squelch in front of the frame search, and the samples it lets through.
    gate: Gate,
    search: Vec<f32>,
}

impl DigitalChannel {
    fn new(settings: Settings, input_rate: f64) -> Self {
        let factor = ((input_rate / RATE).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        let mut rx = Receiver::new(&settings.protocol);
        rx.p25_seed(settings.p25_seed);
        rx.set_m17_keys(&settings.m17_keys);
        let mut speech = speech::Speech::default();
        speech.wav = settings.wav_dir.as_ref().filter(|_| settings.voice).map(callwav::CallWavs::new);
        Self {
            // Keeps ±8 kHz: a 12.5 kHz channel with some tuning error.
            filter: Fir::lowpass(41, 8_000.0 / rate),
            dec: Decimator::new(factor),
            fm: FmDiscriminator::new(rate, 3_000.0),
            resampler: Resampler::new(rate, RATE),
            rx,
            settings,
            iq: Vec::new(),
            audio: Vec::new(),
            demod: Vec::new(),
            events: Vec::new(),
            voice: Vec::new(),
            speech,
            calls: Vec::new(),
            errors: Vec::new(),
            samples: 0,
            heard_at: None,
            scope_at: 0,
            eye: sdr_plugin_api::Probe::new("eye", "eye", RATE, RATE / 4_800.0),
            gate: Gate::default(),
            search: Vec::new(),
        }
    }
}

impl RxChannel for DigitalChannel {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        self.filter.process(&mut self.iq);
        self.audio.clear();
        self.fm.process(&self.iq, &mut self.audio);
        self.demod.clear();
        self.resampler.process(&self.audio, &mut self.demod);
        let sign = if self.settings.invert { -1.0 } else { 1.0 };
        self.eye.on = self.settings.probes;
        self.eye.real(&self.demod, out);
        let power = self.iq.iter().map(|s| s.norm_sqr()).sum::<f32>() / self.iq.len().max(1) as f32;
        let open = self.settings.squelch_db.is_none_or(|sq| 10.0 * power.max(1e-20).log10() >= sq);
        self.gate.pass(open, &self.demod, &mut self.search);
        for &x in &self.search {
            self.rx.push(sign * x, &mut self.events);
        }
        // shortcut: a call is identified per block (~85 ms), so a call joined late takes the
        // previous call's rank until its IDs are heard; track per burst if that matters.
        for e in &self.events {
            if matches!(e.kind.as_str(), "voice_start" | "voice") {
                let key = |d: &Digital| (d.protocol.clone(), d.slot);
                self.calls.retain(|c| key(c) != key(e));
                self.calls.push(e.clone());
            }
        }
        let cc = self.settings.color_code;
        let cc_ok = |d: &Digital| {
            d.protocol != "DMR"
                || d.color_code.is_none()
                || cc.is_none_or(|c| d.color_code == Some(c))
        };
        self.events.retain(cc_ok);
        // Frames of this block only (left in `voice` when speech is off).
        self.voice.clear();
        self.rx.take_voice(&mut self.voice);
        self.samples += self.demod.len() as u64;
        if !self.events.is_empty() || !self.voice.is_empty() {
            self.heard_at = Some(self.samples);
        }
        // The symbol diagram only while frames decode: syncs on noise are not shown.
        if let Some((protocol, v)) = self.rx.scope.take()
            && self.heard_at.is_some_and(|t| self.samples - t < RATE as u64)
            && (self.samples - self.scope_at) as f64 >= SCOPE_EVERY_S * RATE
        {
            self.scope_at = self.samples;
            let v: Vec<f32> = v.iter().map(|x| (x * 1000.0).round() / 1000.0).collect();
            out.events.push(PluginEvent { source: 0, kind: "digital_symbols".into(), payload: serde_json::json!({ "protocol": protocol, "symbols": v }) });
        }
        // BER per call. shortcut: the frames of the block (~85 ms) a call starts in are not
        // counted for it (they may end the call before); count per frame if that matters.
        for v in &self.voice {
            let Some((e, n)) = speech::frame_errors(v) else { continue };
            match self.errors.iter_mut().find(|t| (t.0, t.1) == (v.protocol, v.slot)) {
                Some(t) => (t.2, t.3) = (t.2 + e, t.3 + n),
                None => self.errors.push((v.protocol, v.slot, e, n)),
            }
        }
        for e in &mut self.events {
            let at = |t: &&mut (&str, u8, u32, u32)| (t.0, t.1) == (e.protocol.as_str(), e.slot.unwrap_or(0));
            match (e.kind.as_str(), self.errors.iter_mut().find(at)) {
                ("voice_start", Some(t)) => (t.2, t.3) = (0, 0),
                ("voice" | "voice_end", Some(t)) if t.3 > 0 => e.ber = Some(100.0 * t.2 as f32 / t.3 as f32),
                _ => {}
            }
        }
        if self.settings.voice {
            if let Some(w) = &mut self.speech.wav {
                for e in self.events.iter().filter(|e| matches!(e.kind.as_str(), "voice_start" | "voice")) {
                    if !e.encrypted && cc_ok(e) && rank(&self.settings.rules, e).is_some() {
                        // A folder that cannot be written loses the recording, not the call.
                        _ = w.start(e, callwav::utc_now());
                    }
                }
            }
            for v in self.voice.drain(..) {
                let call = self
                    .calls
                    .iter()
                    .find(|c| c.protocol == v.protocol && c.slot.unwrap_or(0) == v.slot);
                let r = match call {
                    Some(c) if !cc_ok(c) => None,
                    Some(c) => rank(&self.settings.rules, c),
                    None => Some(0),
                };
                self.speech.frame(v, r);
            }
            self.speech
                .play(self.demod.len(), self.settings.slot, &mut out.audio);
            if let Some(w) = &mut self.speech.wav {
                self.events.iter().filter(|e| e.kind == "voice_end").for_each(|e| w.end(e));
            }
        }
        out.events
            .extend(self.events.drain(..).map(|e| PluginEvent {
                source: 0,
                kind: "digital".into(),
                payload: serde_json::to_value(&e).unwrap_or_default(),
            }));
    }

    fn audio_rate(&self) -> Option<f64> {
        Some(RATE)
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, mut settings: Value) -> Result<()> {
        if let Some(on) = sdr_plugin_api::probes_only(&settings) {
            self.settings.probes = on;
            return Ok(());
        }
        sdr_plugin_api::keep_probes(&mut settings, self.settings.probes);
        let s: Settings =
            serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if s.protocol != self.settings.protocol {
            self.rx = Receiver::new(&s.protocol);
        }
        // A seed belongs to the system: a retune without one keeps it.
        self.rx.p25_seed(s.p25_seed);
        self.rx.set_m17_keys(&s.m17_keys);
        let want = s.wav_dir.as_deref().filter(|_| s.voice).map(std::path::PathBuf::from);
        if want != self.speech.wav.as_ref().map(|w| w.dir.clone()) {
            self.speech.wav = want.map(callwav::CallWavs::new);
        }
        self.settings = s;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
