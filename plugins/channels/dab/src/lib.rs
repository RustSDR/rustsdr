//! DAB / DAB+ digital radio, transmission mode I (ETSI EN 300 401, TS 102 563, TS 103 466), written
//! from the public specifications alone (notes in docs/specs/dab.md).
//!
//! Pipeline: IQ (resampled to 2.048 MS/s if needed) → [`ofdm::Demod`] (null symbol, frequency and
//! timing from the phase reference symbol, FFT, differential QPSK, frequency de-interleaving) →
//! FIC (depuncture, Viterbi, energy dispersal, FIB CRC, FIGs → [`fic::Ensemble`]) and, for the
//! selected service, the MSC sub-channel ([`msc::Decoder`]: time de-interleaving, depuncture,
//! Viterbi) → MPEG Layer II ([`mp2`]) or DAB+ super frames ([`dabplus`], RS, AUs → faad2 via
//! `sdr-aac`) → 48 kHz stereo audio. PAD gives the dynamic label ([`pad`]).
//!
//! Settings `{sid}`: the service to play (`null` = the first audio service). Events:
//! - `dab_ensemble` {label, eid, services: [{sid, label, kind: "DAB" | "DAB+", bitrate, subch, protection,
//!   announcements: [type], apps: [name], also_in: [EId]}], tii: [{main, sub, level_db}],
//!   announcements_on: [{cluster, type, subch}], links: [{lsn, hard, active, international, key, ids}],
//!   frequencies: [{kind, id, other_ensemble, mhz}]}: the ensemble, the transmitters heard ([`tii`]),
//!   announcements and service following.
//! - `dab_dls` {sid, text, tags: [{type, name, text}]}: the playing service's dynamic label ("now
//!   playing") with its DL Plus tags (type 4 artist, 1 title, …).
//! - `dab_epg` {sid, now, next}: the playing service's programme now and next ({name, description,
//!   start, duration}, UTC seconds) from the ensemble's SPI service ([`spi`]), by the ensemble time.
//! - `dab_slide` {sid, name, mime, data_b64}: a slideshow picture (JPEG or PNG) from MOT ([`mot`]),
//!   from X-PAD or the service's own packet-mode sub-channel, at its TriggerTime by the ensemble time.
//! - `dab_journaline` {sid, id, kind, static, title, items: [{target, label}], text}: one Journaline
//!   text object ([`journaline`], TS 102 979) from the playing service's X-PAD MOT, or from a
//!   packet-mode Journaline component (the playing service's own, else the ensemble's); object id 0 is the
//!   root menu, `items` are menu links to other object ids, `text` is a message body or list lines.
//! - `dab_tii` {eid, main, sub, level_db, delay_us, delay_ok} per transmitter heard, every 1.5 s:
//!   `delay_us` is its arrival after the earliest transmitter whose delay counts (`delay_ok`),
//!   from the impulse response averaged over about 3 s ([`tii`]).
//! - `dab_status` {sync, snr_db, fic_ok_ratio, freq_offset_hz, playing, audio, superframe_sync, error} 2×/s.
// shortcut: packet-mode data is read for SPI, the playing service's slideshow and Journaline only, and no
// reconfiguration handling beyond re-reading FIG 0/1.

pub mod dabplus;
pub mod fec;
pub mod fic;
pub mod mp2;
pub mod msc;
pub mod ofdm;
pub mod journaline;
pub mod mot;
pub mod pad;
pub mod spi;
pub mod synth;
pub mod tables;
pub mod tii;

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::Resampler;
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(DabPlugin);
}

/// Audio output rate (stereo).
pub const AUDIO_RATE: f64 = 48_000.0;
/// Audio held back before playing starts, and the most kept (seconds).
const PREFILL_S: f64 = 0.3;
const MAX_FIFO_S: f64 = 1.0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Service to play; `None` = the first audio service of the ensemble.
    pub sid: Option<u32>,
    /// Show the probes inside the decoder (see `sdr_plugin_api::Probe`); off costs nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub probes: bool,
}

struct DabPlugin;

impl RxChannelPlugin for DabPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "dab",
            name: "DAB / DAB+ digital radio",
            min_sample_rate: ofdm::RATE,
        }
    }

    fn max_sample_rate(&self) -> Option<f64> {
        Some(3_200_000.0)
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Dab::new(s, input_rate)))
    }
}

enum Codec {
    Mp2 {
        dec: mp2::Decoder,
        buf: Vec<u8>,
    },
    Aac {
        deframer: dabplus::Deframer,
        dec: Option<(sdr_aac::Config, Box<dyn sdr_aac::AacDecoder>)>,
        desc: String,
    },
}

struct Player {
    sid: u32,
    msc: msc::Decoder,
    codec: Codec,
    pad: pad::Pad,
    mot: mot::Mot,
    /// The service's slideshow in its own packet-mode sub-channel (FIG 0/13 user application 2).
    slides: Option<(fic::PacketComponent, msc::Decoder, msc::Packets)>,
    /// Journaline decoded from the same X-PAD MOT data groups as the slideshow.
    jnl: journaline::Journaline,
    /// A Journaline packet-mode component (FIG 0/13 user application 0x44A), whose data groups
    /// join the X-PAD ones.
    jnl_packets: Option<(fic::PacketComponent, msc::Decoder, msc::Packets)>,
    audio: String,
}

/// Decoded PCM → 48 kHz stereo FIFO, read out at the pace of the IQ.
#[derive(Default)]
struct AudioOut {
    fifo: VecDeque<f32>,
    owed: f64,
    buffering: bool,
    rs: Option<(u32, Resampler, Resampler)>,
    tmp: (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>),
}

impl AudioOut {
    fn push(&mut self, pcm: &[f32], rate: u32, channels: usize) {
        if channels == 0 || rate == 0 {
            return;
        }
        let (l, r, lo, ro) = &mut self.tmp;
        l.clear();
        r.clear();
        for f in pcm.chunks_exact(channels) {
            l.push(f[0]);
            r.push(f[channels.min(2) - 1]);
        }
        if rate as f64 != AUDIO_RATE {
            if self.rs.as_ref().is_none_or(|x| x.0 != rate) {
                self.rs = Some((
                    rate,
                    Resampler::new(rate as f64, AUDIO_RATE),
                    Resampler::new(rate as f64, AUDIO_RATE),
                ));
            }
            let (_, a, b) = self.rs.as_mut().unwrap();
            lo.clear();
            ro.clear();
            a.process(l, lo);
            b.process(r, ro);
            std::mem::swap(l, lo);
            std::mem::swap(r, ro);
        }
        for (a, b) in l.iter().zip(r.iter()) {
            self.fifo.push_back(*a);
            self.fifo.push_back(*b);
        }
        let max = (MAX_FIFO_S * AUDIO_RATE) as usize * 2;
        if self.fifo.len() > max {
            self.fifo.drain(..self.fifo.len() - max);
        }
    }

    fn silence(&mut self, secs: f64) {
        let n = (secs * AUDIO_RATE) as usize * 2;
        self.fifo.extend(std::iter::repeat_n(0.0, n));
    }

    fn pull(&mut self, secs: f64, out: &mut Vec<f32>) {
        self.owed += secs * AUDIO_RATE;
        let n = self.owed.floor() as usize;
        self.owed -= n as f64;
        if self.buffering && self.fifo.len() >= (PREFILL_S * AUDIO_RATE) as usize * 2 {
            self.buffering = false;
        }
        for _ in 0..n {
            let (l, r) = if self.buffering {
                (None, None)
            } else {
                (self.fifo.pop_front(), self.fifo.pop_front())
            };
            if l.is_none() {
                self.buffering = true;
            }
            out.push(l.unwrap_or(0.0));
            out.push(r.unwrap_or(0.0));
        }
    }
}

/// The ensemble's SPI service: its packet sub-channel, MOT directory and schedules.
struct Spi {
    pc: fic::PacketComponent,
    msc: msc::Decoder,
    packets: msc::Packets,
    dir: mot::Directory,
    schedules: std::collections::BTreeMap<u32, Vec<spi::Programme>>,
}

/// Re and im resamplers with their input and output buffers.
type IqResampler = (Resampler, Resampler, Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>);

struct Dab {
    s: Settings,
    rate: f64,
    resample: Option<IqResampler>,
    native: Vec<Complex32>,
    demod: ofdm::Demod,
    frames: Vec<ofdm::Frame>,
    fic_profile: fec::Profile,
    fic_prbs: Vec<u8>,
    ens: fic::Ensemble,
    tii: tii::Tii,
    fibs: (u32, u32),
    player: Option<Player>,
    audio: AudioOut,
    t: f64,
    next_status: f64,
    next_ens: f64,
    sent_ens: Value,
    spi: Option<Spi>,
    sent_epg: Value,
    /// The ensemble time (FIG 0/10) when it last changed, and our time then.
    clock: Option<(i64, f64)>,
    error: Option<String>,
    /// The DQPSK symbols (one carrier in 8) before deinterleaving.
    symbols: sdr_plugin_api::Probe,
}

impl Dab {
    fn new(s: Settings, rate: f64) -> Self {
        let resample = ((rate - ofdm::RATE).abs() > 1.0).then(|| {
            (
                Resampler::new(rate, ofdm::RATE),
                Resampler::new(rate, ofdm::RATE),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
        });
        Self {
            s,
            rate,
            resample,
            native: Vec::new(),
            demod: ofdm::Demod::default(),
            frames: Vec::new(),
            fic_profile: fec::Profile::fic(),
            fic_prbs: fec::prbs(768),
            ens: fic::Ensemble::default(),
            tii: tii::Tii::default(),
            fibs: (0, 0),
            player: None,
            audio: AudioOut {
                buffering: true,
                ..Default::default()
            },
            t: 0.0,
            next_status: 0.5,
            next_ens: 0.0,
            sent_ens: Value::Null,
            spi: None,
            sent_epg: Value::Null,
            clock: None,
            error: None,
            symbols: sdr_plugin_api::Probe::new("symbols", "constellation", (ofdm::K / 8 * (ofdm::SYMBOLS - 1)) as f64 * ofdm::RATE / ofdm::T_F as f64, 1.0),
        }
    }

    fn fic(&mut self, soft: &[f32]) {
        for block in soft.as_chunks::<{ ofdm::FIC_BITS }>().0 {
            let mut bits = fec::viterbi(&self.fic_profile.depuncture(block));
            for (b, p) in bits.iter_mut().zip(&self.fic_prbs) {
                *b ^= p;
            }
            for fib in fec::pack(&bits).as_chunks::<32>().0 {
                self.fibs.1 += 1;
                if self.ens.fib(fib) {
                    self.fibs.0 += 1;
                }
            }
        }
    }

    /// Starts (or switches to) the wanted service once its sub-channel is known.
    fn select(&mut self) {
        let want = match self.s.sid {
            Some(sid) => self.ens.services.iter().find(|s| s.sid == sid),
            None => self.ens.services.iter().find(|s| s.audio.is_some()),
        };
        let Some((sid, (subch, ascty))) = want.and_then(|s| Some((s.sid, s.audio?))) else {
            return;
        };
        let Some(&sub) = self.ens.subchannels.get(&subch) else {
            return;
        };
        if self
            .player
            .as_ref()
            .is_some_and(|p| p.sid == sid && p.msc.sub == sub)
        {
            return;
        }
        let Some(msc) = msc::Decoder::new(sub) else {
            self.error = Some(format!("unsupported protection on sub-channel {subch}"));
            return;
        };
        let kbps = sub.prot.kbps();
        let (codec, audio) = if ascty == fic::ASCTY_DAB_PLUS {
            (
                Codec::Aac {
                    deframer: dabplus::Deframer::new(kbps),
                    dec: None,
                    desc: String::new(),
                },
                format!("DAB+ {kbps} kbit/s"),
            )
        } else {
            (
                Codec::Mp2 {
                    dec: mp2::Decoder::default(),
                    buf: Vec::new(),
                },
                format!("MPEG Layer II {kbps} kbit/s"),
            )
        };
        self.error = None;
        self.audio.fifo.clear();
        self.audio.buffering = true;
        self.player = Some(Player {
            sid,
            msc,
            codec,
            pad: pad::Pad::default(),
            mot: mot::Mot::default(),
            slides: None,
            jnl: journaline::Journaline::default(),
            jnl_packets: None,
            audio,
        });
    }

    /// Starts reading the playing service's slideshow sub-channel, and a Journaline one (the
    /// service's own, else a Journaline data service of the ensemble), once FIG 0/3, 0/13 (and
    /// 0/8) name them.
    fn select_slides(&mut self) {
        let Some(p) = &mut self.player else { return };
        let slides = self.ens.find_app(fic::UA_SLIDESHOW, Some(p.sid));
        let jnl = self.ens.find_app(fic::UA_JOURNALINE, Some(p.sid)).or_else(|| self.ens.find_app(fic::UA_JOURNALINE, None));
        // One component carrying both is read once, as the slideshow's.
        let jnl = jnl.filter(|j| slides.is_none_or(|s| s.1 != j.1));
        for (slot, found) in [(&mut p.slides, slides), (&mut p.jnl_packets, jnl)] {
            let Some((_, pc)) = found else { continue };
            if !pc.data_groups || slot.as_ref().is_some_and(|s| s.0 == pc) {
                continue;
            }
            let Some(msc) = self.ens.subchannels.get(&pc.subch).and_then(|s| msc::Decoder::new(*s)) else {
                continue;
            };
            *slot = Some((pc, msc, msc::Packets::new(pc.address)));
        }
    }

    /// UTC seconds by the ensemble's time, counted on from its last change.
    fn now(&self) -> Option<i64> {
        self.ens.time?;
        self.clock.map(|(t, at)| t + (self.t - at) as i64)
    }

    /// One CIF of the MSC through the playing service.
    fn cif(&mut self, soft: &[f32], out: &mut ChannelOutput) {
        let now = self.now();
        let Some(p) = &mut self.player else { return };
        for (_, m, packets) in p.slides.iter_mut().chain(&mut p.jnl_packets) {
            if let Some(lf) = m.cif(soft) {
                p.pad.mot_groups.extend(packets.frame(&lf));
            }
        }
        let Some(lf) = p.msc.cif(soft) else { return };
        let mut dls = Vec::new();
        match &mut p.codec {
            Codec::Mp2 { dec, buf } => {
                buf.extend_from_slice(&lf);
                while let Some(h) = mp2::Header::parse(buf) {
                    if buf.len() < h.len {
                        break;
                    }
                    let frame: Vec<u8> = buf.drain(..h.len).collect();
                    let mut pcm = Vec::new();
                    match dec.decode(&frame, &mut pcm) {
                        Some(h) => {
                            self.audio.push(&pcm, h.rate, h.channels);
                            p.audio = format!(
                                "MPEG Layer II {} kbit/s, {} kHz {}",
                                h.kbps,
                                h.rate / 1000,
                                if h.channels == 2 { "stereo" } else { "mono" }
                            );
                        }
                        None => self.audio.silence(1152.0 / h.rate as f64),
                    }
                    let n = frame.len();
                    let tail = 2 + h.scf_crc_len();
                    if n > tail {
                        dls.extend(p.pad.feed(
                            &frame[..n - tail],
                            [frame[n - 2], frame[n - 1]],
                            false,
                        ));
                    }
                }
                // Not a frame start: wait for the next logical frame.
                if mp2::Header::parse(buf).is_none() {
                    buf.clear();
                }
            }
            Codec::Aac {
                deframer,
                dec,
                desc,
            } => {
                if let Some(sf) = deframer.push(lf) {
                    if dec.as_ref().is_none_or(|d| d.0 != sf.cfg) && self.error.is_none() {
                        match sdr_aac::open(&sf.cfg) {
                            Ok(d) => *dec = Some((sf.cfg, d)),
                            Err(e) => self.error = Some(e),
                        }
                        let c = sf.cfg;
                        *desc = format!(
                            "{}{} {} kHz",
                            if c.ps {
                                "HE-AAC v2"
                            } else if c.sbr {
                                "HE-AAC"
                            } else {
                                "AAC-LC"
                            },
                            if c.stereo || c.ps { " stereo" } else { " mono" },
                            c.dac_rate / 1000
                        );
                    }
                    let au_s = 0.12 / sf.aus.len() as f64;
                    for au in &sf.aus {
                        let Some(au) = au else {
                            self.audio.silence(au_s);
                            continue;
                        };
                        if let Some(field) = dabplus::au_pad(au) {
                            let n = field.len();
                            dls.extend(p.pad.feed(
                                &field[..n - 2],
                                [field[n - 2], field[n - 1]],
                                true,
                            ));
                        }
                        match dec.as_mut().map(|d| d.1.decode(au)) {
                            Some(Ok(pcm)) => {
                                let (rate, ch) = (pcm.rate, pcm.channels as usize);
                                let samples = pcm.samples.to_vec();
                                self.audio.push(&samples, rate, ch);
                            }
                            _ => self.audio.silence(au_s),
                        }
                    }
                    p.audio = format!("DAB+ {} kbit/s, {desc}", p.msc.sub.prot.kbps());
                }
            }
        }
        let groups = std::mem::take(&mut p.pad.mot_groups);
        // Journaline shares the X-PAD MOT data groups: its objects are data group type 0, which the
        // slideshow's reassembly ignores (it needs the segment + user-access fields of types 3/4).
        for obj in groups.iter().filter_map(|g| p.jnl.group(g)) {
            out.events.push(PluginEvent {
                source: 0,
                kind: "dab_journaline".into(),
                payload: json!({
                    "sid": p.sid,
                    "id": obj.id,
                    "kind": obj.kind.name(),
                    "static": obj.still,
                    "title": obj.title,
                    "items": obj.items.iter().map(|l| json!({ "target": l.target, "label": l.label })).collect::<Vec<_>>(),
                    "text": obj.text,
                }),
            });
        }
        let new: Vec<mot::Slide> = groups.iter().filter_map(|g| p.mot.group(g)).collect();
        for s in p.mot.due(new, now) {
            use base64::Engine;
            out.events.push(PluginEvent {
                source: 0,
                kind: "dab_slide".into(),
                payload: json!({
                    "sid": p.sid,
                    "name": s.name,
                    "mime": s.mime,
                    "data_b64": base64::engine::general_purpose::STANDARD.encode(&s.data),
                }),
            });
        }
        let tags: Vec<Value> = p
            .pad
            .tags
            .iter()
            .map(|(t, x)| json!({ "type": t, "name": pad::dl_plus_name(*t), "text": x }))
            .collect();
        for text in dls {
            out.events.push(PluginEvent {
                source: 0,
                kind: "dab_dls".into(),
                payload: json!({ "sid": p.sid, "text": text, "tags": tags }),
            });
        }
    }

    /// Starts reading the ensemble's SPI service once FIG 0/3, 0/13 (and 0/8) name it.
    fn select_spi(&mut self) {
        let Some((_, pc)) = self.ens.find_app(fic::UA_SPI, None) else { return };
        if self.spi.as_ref().is_some_and(|s| s.pc == pc) || !pc.data_groups {
            return;
        }
        let Some(msc) = self.ens.subchannels.get(&pc.subch).and_then(|s| msc::Decoder::new(*s)) else {
            return;
        };
        self.spi = Some(Spi {
            pc,
            msc,
            packets: msc::Packets::new(pc.address),
            dir: mot::Directory::default(),
            schedules: Default::default(),
        });
    }

    fn spi_cif(&mut self, soft: &[f32]) {
        let Some(s) = &mut self.spi else { return };
        let Some(lf) = s.msc.cif(soft) else { return };
        let mut changed = false;
        for g in s.packets.frame(&lf) {
            changed |= s.dir.group(&g);
        }
        if changed {
            s.schedules = spi::schedules(&s.dir.files);
        }
    }

    /// The playing service's programme now and next, by the ensemble's time (FIG 0/10).
    fn epg_json(&self) -> Value {
        let (Some(s), Some(p), Some(t)) = (&self.spi, &self.player, self.ens.time) else {
            return Value::Null;
        };
        let Some(list) = s.schedules.get(&p.sid) else { return Value::Null };
        let j = |p: Option<&spi::Programme>| {
            p.map(|p| json!({ "name": p.name, "description": p.description, "start": p.start, "duration": p.duration }))
        };
        let (now, next) = spi::now_next(list, t);
        json!({ "sid": p.sid, "now": j(now), "next": j(next) })
    }

    fn ensemble_json(&self) -> Value {
        let e = &self.ens;
        let services: Vec<Value> = self
            .ens
            .services
            .iter()
            .filter_map(|s| {
                let (subch, ascty) = s.audio?;
                let sub = self.ens.subchannels.get(&subch);
                let apps: Vec<String> = e
                    .apps
                    .range((s.sid, 0)..=(s.sid, 15))
                    .flat_map(|(_, a)| a.iter().map(|&t| fic::app_name(t)))
                    .collect();
                Some(json!({
                    "announcements": e.announce_support.get(&s.sid).map(|a| fic::announcement_names(a.0)).unwrap_or_default(),
                    "apps": apps,
                    "also_in": e.other_ensembles.get(&s.sid).cloned().unwrap_or_default(),
                    "sid": s.sid,
                    "label": s.label,
                    "kind": if ascty == fic::ASCTY_DAB_PLUS { "DAB+" } else if ascty == 0 { "DAB" } else { "other" },
                    "bitrate": sub.map(|s| s.prot.kbps()),
                    "subch": subch,
                    "protection": sub.map(|s| s.prot.label()),
                }))
            })
            .collect();
        let tii: Vec<Value> = self
            .tii
            .found
            .iter()
            .map(|t| json!({ "main": t.main, "sub": t.sub, "level_db": t.level_db.round() }))
            .collect();
        let on: Vec<Value> = e
            .announcements
            .iter()
            .map(|(c, (f, subch))| json!({ "cluster": c, "type": fic::announcement_names(*f).join(", "), "subch": subch }))
            .collect();
        let links: Vec<Value> = e
            .links
            .values()
            .map(|l| json!({ "lsn": l.lsn, "hard": l.hard, "active": l.active, "international": l.international, "key": l.key, "ids": l.ids }))
            .collect();
        let freqs: Vec<Value> = e
            .frequencies
            .iter()
            .map(|(&(oe, rm, id), f)| {
                let kind = match rm {
                    0 => "DAB ensemble",
                    8 => "FM",
                    6 => "DRM",
                    _ => "AMSS",
                };
                json!({ "kind": kind, "id": id, "other_ensemble": oe, "mhz": f.iter().map(|&h| h as f64 / 1e6).collect::<Vec<_>>() })
            })
            .collect();
        json!({
            "label": self.ens.label,
            "eid": self.ens.eid,
            "services": services,
            "tii": tii,
            "announcements_on": on,
            "links": links,
            "frequencies": freqs,
        })
    }

    fn events(&mut self, out: &mut ChannelOutput) {
        if self.t >= self.next_ens && self.ens.eid.is_some() {
            let e = self.ensemble_json();
            if e != self.sent_ens || self.t >= self.next_ens + 2.5 {
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "dab_ensemble".into(),
                    payload: e.clone(),
                });
                self.sent_ens = e;
                self.next_ens = self.t + 0.5;
            }
        }
        if self.t >= self.next_status {
            let epg = self.epg_json();
            if epg != self.sent_epg && !epg.is_null() {
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "dab_epg".into(),
                    payload: epg.clone(),
                });
            }
            self.sent_epg = epg;
            self.next_status = self.t + 0.5;
            let p = self.player.as_ref();
            let sf_sync = p.and_then(|p| match &p.codec {
                Codec::Aac { deframer, .. } => Some(deframer.synced()),
                Codec::Mp2 { .. } => None,
            });
            out.events.push(PluginEvent {
                source: 0,
                kind: "dab_status".into(),
                payload: json!({
                    "sync": self.demod.locked,
                    "snr_db": (self.demod.snr_db * 10.0).round() / 10.0,
                    "fic_ok_ratio": if self.fibs.1 > 0 { self.fibs.0 as f64 / self.fibs.1 as f64 } else { 0.0 },
                    "freq_offset_hz": self.demod.freq_hz.round(),
                    "playing": p.map(|p| p.sid),
                    "audio": p.map(|p| p.audio.clone()),
                    "superframe_sync": sf_sync,
                    "error": self.error,
                }),
            });
            self.fibs = (0, 0);
        }
    }
}

impl RxChannel for Dab {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.t += iq.len() as f64 / self.rate;
        self.native.clear();
        match &mut self.resample {
            Some((a, b, re, im, ro, io)) => {
                re.clear();
                im.clear();
                ro.clear();
                io.clear();
                re.extend(iq.iter().map(|c| c.re));
                im.extend(iq.iter().map(|c| c.im));
                a.process(re, ro);
                b.process(im, io);
                self.native.extend(
                    ro.iter()
                        .zip(io.iter())
                        .map(|(&r, &i)| Complex32::new(r, i)),
                );
            }
            None => self.native.extend_from_slice(iq),
        }
        self.symbols.on = self.s.probes;
        self.demod.symbols = self.s.probes.then(|| self.demod.symbols.take().unwrap_or_default());
        self.demod.push(&self.native, &mut self.frames);
        if let Some(sym) = &mut self.demod.symbols {
            self.symbols.iq(sym, out);
            sym.clear();
        }
        for f in std::mem::take(&mut self.frames) {
            if self.tii.push(&f.null, &f.cir) {
                for t in &self.tii.found {
                    out.events.push(PluginEvent {
                        source: 0,
                        kind: "dab_tii".into(),
                        payload: json!({
                            "eid": self.ens.eid,
                            "main": t.main,
                            "sub": t.sub,
                            "level_db": (t.level_db as f64 * 10.0).round() / 10.0,
                            "delay_us": t.delay_us.map(|d| (d * 1000.0).round() / 1000.0),
                            "delay_ok": t.delay_ok,
                        }),
                    });
                }
            }
            self.fic(&f.fic);
            if self.ens.time.is_some_and(|t| self.clock.is_none_or(|c| c.0 != t)) {
                self.clock = self.ens.time.map(|t| (t, self.t));
            }
            self.select();
            self.select_slides();
            self.select_spi();
            for cif in f.msc.as_chunks::<{ ofdm::CIF_BITS }>().0 {
                self.cif(cif, out);
                self.spi_cif(cif);
            }
        }
        if !self.demod.locked && self.player.is_some() && self.t > self.next_ens + 5.0 {
            // Signal gone for a while: forget the ensemble so a retune starts clean.
            self.player = None;
            self.ens = fic::Ensemble::default();
            self.tii = tii::Tii::default();
            self.spi = None;
            self.clock = None;
            self.sent_ens = Value::Null;
        }
        self.events(out);
        self.audio.pull(iq.len() as f64 / self.rate, &mut out.audio);
        out.stereo = true;
    }

    fn audio_rate(&self) -> Option<f64> {
        Some(AUDIO_RATE)
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.s).unwrap_or_default()
    }

    fn set_settings(&mut self, mut settings: Value) -> Result<()> {
        if let Some(on) = sdr_plugin_api::probes_only(&settings) {
            self.s.probes = on;
            return Ok(());
        }
        sdr_plugin_api::keep_probes(&mut settings, self.s.probes);
        let s: Settings =
            serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        // Only the probes changed: the sound plays on.
        if s != self.s && s.sid != self.s.sid {
            self.s = s;
            self.player = None;
            self.select();
        } else {
            self.s = s;
        }
        Ok(())
    }
}

/// Seconds of IQ the band scan feeds in to lock an ensemble and read its label and services.
pub const SCAN_S: f64 = 1.6;

/// Decode just the ensemble (label + service list) from a chunk of IQ, for the band scan.
/// `rate` is the IQ sample rate (resampled internally to [`ofdm::RATE`]). Returns the
/// `dab_ensemble` JSON with an added rounded `snr_db`, or [`Value::Null`] if no ensemble locked.
pub fn scan_ensemble(iq: &[Complex32], rate: f64) -> Value {
    let mut dab = Dab::new(Settings::default(), rate);
    let mut out = ChannelOutput::default();
    let chunk = ((rate * 0.1) as usize).max(1); // ~100 ms blocks, like the live feed
    for block in iq.chunks(chunk) {
        dab.process(block, &mut out);
    }
    if dab.ens.eid.is_some() && !dab.ens.label.trim().is_empty() {
        let mut e = dab.ensemble_json();
        e["snr_db"] = ((dab.demod.snr_db * 10.0).round() / 10.0).into();
        e
    } else {
        Value::Null
    }
}

#[cfg(test)]
mod tests;
