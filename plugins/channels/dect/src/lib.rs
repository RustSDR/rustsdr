//! DECT cordless phones, receive-only metadata (ETSI EN 300 175, EN 300 444 GAP; see
//! docs/specs/dect.md). From the A-field of each burst: which base stations are on the air, whether
//! they announce GAP and what else they can do, the carriers and slots in use, how many handsets are
//! in a call, signal level, and whether a call was seen switching encryption on.
//!
//! Not decoded, on purpose: voice and anything else in the B-field, the C-channel (call set-up
//! signalling such as dialled numbers), paging, handset identities (only counted) and any
//! decryption. Unencrypted calls are private conversations, so the mobile-network rule applies:
//! broadcast and system information only. Base identities (RFPI) are never put in an event; each
//! becomes a keyed hash whose key is new for every receiver.
//!
//! The 2-FSK receiver is the shared one from `sdr-ch-packets`.

pub mod mac;

use mac::Tail;
use sdr_ch_packets::phy::Fsk;
use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::{Decimator, Nco};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::hash::BuildHasher;

/// Lowest rate per carrier (2.1 samples per bit; the neighbouring carriers then alias in).
pub const MIN_RATE: f64 = 2.4e6;
/// Rate the receiver decimates to when given more (3.5–4.3 samples per bit).
const WORK_RATE: f64 = 4e6;
/// A HackRF's 20 MS/s holds all 10 European carriers.
pub const MAX_RATE: f64 = 20e6;
pub const BIT_RATE: f64 = 1.152e6;
pub const DEV: f64 = 288e3;
/// Carrier c is at F0 − c × spacing (c = 0…9).
pub const F0: f64 = 1897.344e6;
pub const SPACING: f64 = 1.728e6;
/// Middle of the band, between carriers 4 and 5: where the "band" preset is centred.
pub const BAND_CENTRE: f64 = F0 - 4.5 * SPACING;
pub const FRAME_S: f64 = 0.01;
pub const SLOT_S: f64 = FRAME_S / 24.0;
/// Time on each carrier before reporting (and, in band mode, moving to the next).
const DWELL_S: f64 = 1.0;
/// Samples per Fsk call: the time resolution of a burst (32 µs at 4 MS/s).
const CHUNK: usize = 128;
/// Bursts this close in the frame (s) are the same bearer.
const SAME_S: f64 = 100e-6;
/// Half of a carrier's occupied bandwidth plus a margin, for which carriers fit in the span.
const HALF_BW: f64 = 0.7e6;

pub fn carrier_hz(c: u8) -> f64 {
    F0 - c as f64 * SPACING
}

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(Plugin);
}

struct Plugin;

impl RxChannelPlugin for Plugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "dect",
            name: "DECT cordless phones (1881.8–1897.3 MHz, metadata only)",
            min_sample_rate: MIN_RATE,
        }
    }

    fn max_sample_rate(&self) -> Option<f64> {
        Some(MAX_RATE)
    }

    fn create(&self, settings: Value, rate: f64) -> Result<Box<dyn RxChannel>> {
        let mut rx = Rx::new(rate);
        rx.set_settings(settings)?;
        Ok(Box::new(rx))
    }
}

/// One burst train: a transmission that comes back every frame at the same time on one carrier.
struct Bearer {
    carrier: Option<u8>,
    pp: bool,
    /// Start of the burst within the frame (s, receiver clock).
    phase: f64,
    last: f64,
    rssi_db: f32,
    traffic: bool,
    /// Keyed hash of the RFPI its NT tails carry.
    base: Option<u64>,
    /// Slot pair number from its QT static system information.
    sn: Option<u8>,
    caps: Option<(u32, u16)>,
    encrypted: Option<bool>,
}

struct Base {
    class: &'static str,
    caps: Option<(u32, u16)>,
    /// Time in the frame where this base's slot 0 starts.
    slot0: Option<f64>,
    last: f64,
}

/// Distance between two times in the frame, wrapping.
fn apart(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(FRAME_S);
    d.min(FRAME_S - d)
}

/// Sync hunter: after a base or handset sync word, collects the 64 A-field bits.
#[derive(Default)]
struct Hunt {
    reg: u32,
    cur: Option<(bool, u64, u8)>,
    done: Vec<(bool, u64)>,
}

impl Hunt {
    fn push(&mut self, s: bool) -> bool {
        if let Some((pp, a, n)) = &mut self.cur {
            *a = *a << 1 | s as u64;
            *n += 1;
            if *n == 64 {
                self.done.push((*pp, *a));
                (self.cur, self.reg) = (None, 0);
            }
        } else {
            self.reg = (self.reg << 1 | s as u32) & 0xFF_FFFF;
            if self.reg == mac::SYNC_RFP || self.reg == mac::SYNC_PP {
                self.cur = Some((self.reg == mac::SYNC_PP, 0, 0));
            }
        }
        self.cur.is_some()
    }
}

pub struct Rx {
    rate: f64,
    preset: String,
    /// Carriers watched in turn: (number if known, offset from the channel centre).
    carriers: Vec<(Option<u8>, f64)>,
    idx: usize,
    nco: Option<Nco>,
    dec: Decimator,
    fsk: Fsk,
    hunt: Hunt,
    buf: Vec<Complex32>,
    dbuf: Vec<Complex32>,
    /// Time of the next input sample, of the next decimated sample, and when this dwell started and ends.
    t_in: f64,
    t_out: f64,
    dwell: (f64, f64),
    bearers: Vec<Bearer>,
    bases: HashMap<u64, Base>,
    key: std::collections::hash_map::RandomState,
}

impl Rx {
    pub fn new(rate: f64) -> Self {
        let factor = ((rate / WORK_RATE).floor() as usize).max(1);
        let mut rx = Self {
            rate,
            preset: String::new(),
            carriers: vec![(None, 0.0)],
            idx: 0,
            nco: None,
            dec: Decimator::new(factor),
            fsk: Fsk::new(rate / factor as f64, 0.0, BIT_RATE, DEV),
            hunt: Hunt::default(),
            buf: Vec::new(),
            dbuf: Vec::new(),
            t_in: 0.0,
            t_out: 0.0,
            dwell: (0.0, DWELL_S),
            bearers: Vec::new(),
            bases: HashMap::new(),
            key: Default::default(),
        };
        rx.tune(0);
        rx
    }

    fn out_rate(&self) -> f64 {
        self.rate / self.dec.factor() as f64
    }

    /// Starts a dwell on carrier `idx` of the list.
    fn tune(&mut self, idx: usize) {
        self.idx = idx % self.carriers.len();
        let off = self.carriers[self.idx].1;
        self.nco = (off != 0.0).then(|| Nco::new(off, self.rate));
        self.dec = Decimator::new(self.dec.factor());
        self.fsk = Fsk::new(self.out_rate(), 0.0, BIT_RATE, DEV);
        self.hunt = Hunt::default();
        self.t_out = self.t_in;
        self.dwell = (self.t_in, self.t_in + DWELL_S);
    }

    /// How long a bearer stays "in use" without being heard: a full round of the carriers and a second.
    fn stale(&self) -> f64 {
        DWELL_S * self.carriers.len() as f64 + 1.0
    }

    fn run(&mut self, iq: &[Complex32]) {
        self.buf.clear();
        self.buf.extend_from_slice(iq);
        if let Some(n) = &mut self.nco {
            n.mix(&mut self.buf);
        }
        self.dbuf.clear();
        if self.dec.factor() == 1 {
            self.dbuf.extend_from_slice(&self.buf);
        } else {
            self.dec.process(&self.buf, &mut self.dbuf);
        }
        let dt = 1.0 / self.out_rate();
        let dbuf = std::mem::take(&mut self.dbuf);
        for c in dbuf.chunks(CHUNK) {
            let hunt = &mut self.hunt;
            self.fsk.process(c, |s| hunt.push(s));
            let p = c.iter().map(|z| z.norm_sqr()).sum::<f32>() / c.len() as f32;
            // The A-field ended within this chunk; S- and A-field are 96 bits.
            let start = self.t_out + c.len() as f64 * dt / 2.0 - 96.0 / BIT_RATE;
            for (pp, a) in std::mem::take(&mut self.hunt.done) {
                self.burst(pp, a, start, 10.0 * p.max(1e-12).log10());
            }
            self.t_out += c.len() as f64 * dt;
        }
        self.dbuf = dbuf;
    }

    fn burst(&mut self, pp: bool, a: u64, t: f64, rssi_db: f32) {
        let Some(f) = mac::parse(a, pp) else { return };
        let carrier = self.carriers[self.idx].0;
        let phase = t.rem_euclid(FRAME_S);
        let i = match self
            .bearers
            .iter()
            .position(|b| b.carrier == carrier && b.pp == pp && apart(b.phase, phase) < SAME_S)
        {
            Some(i) => i,
            None => {
                self.bearers.push(Bearer {
                    carrier,
                    pp,
                    phase,
                    last: t,
                    rssi_db,
                    traffic: false,
                    base: None,
                    sn: None,
                    caps: None,
                    encrypted: None,
                });
                self.bearers.len() - 1
            }
        };
        let b = &mut self.bearers[i];
        (b.phase, b.last, b.rssi_db, b.traffic) = (phase, t, rssi_db, f.traffic());
        match f.tail {
            Tail::Identity(rfpi) => {
                let h = self.key.hash_one(rfpi);
                b.base = Some(h);
                let e = self.bases.entry(h).or_insert(Base {
                    class: mac::class(rfpi),
                    caps: None,
                    slot0: None,
                    last: t,
                });
                e.last = t;
            }
            Tail::System { nr: false, sn, .. } if !pp => b.sn = Some(sn),
            Tail::Capabilities { mac, higher } if !pp => b.caps = Some((mac, higher)),
            Tail::Encryption(on) => {
                b.encrypted = Some(on);
                if let Some(j) = self.partner(i) {
                    self.bearers[j].encrypted = Some(on);
                }
            }
            _ => {}
        }
    }

    /// The other half of a duplex bearer: same carrier, other direction, half a frame away.
    fn partner(&self, i: usize) -> Option<usize> {
        let b = &self.bearers[i];
        self.bearers.iter().position(|o| {
            o.carrier == b.carrier
                && o.pp != b.pp
                && apart(o.phase, b.phase + FRAME_S / 2.0) < SAME_S
        })
    }

    /// Slot number of a bearer, counted from its base's slot 0 (or any base's, or the receiver's).
    // shortcut: bases that are not synchronised to the one used get approximate slot numbers; fine for one base per home.
    fn slot(&self, b: &Bearer) -> u8 {
        let r = b
            .base
            .and_then(|h| self.bases.get(&h)?.slot0)
            .or_else(|| self.bases.values().find_map(|s| s.slot0))
            .unwrap_or(0.0);
        ((b.phase - r).rem_euclid(FRAME_S) / SLOT_S).round() as u8 % 24
    }

    /// End of a dwell: this carrier's occupancy, and every base heard recently.
    fn report(&mut self, out: &mut ChannelOutput) {
        let (now, stale) = (self.t_in, self.stale());
        self.bearers.retain(|b| now - b.last < stale);
        self.bases.retain(|_, s| now - s.last < 60.0);
        // Handsets and bearers without their own NT belong to their partner's base; bearer facts go to the base.
        for i in 0..self.bearers.len() {
            if self.bearers[i].base.is_none()
                && let Some(j) = self.partner(i)
            {
                self.bearers[i].base = self.bearers[j].base;
            }
            let b = &self.bearers[i];
            if let Some(s) = b.base.and_then(|h| self.bases.get_mut(&h)) {
                s.last = s.last.max(b.last);
                s.caps = b.caps.or(s.caps);
                if let Some(sn) = b.sn {
                    s.slot0 = Some((b.phase - sn as f64 * SLOT_S).rem_euclid(FRAME_S));
                }
            }
        }
        let carrier = self.carriers[self.idx].0;
        let here: Vec<&Bearer> = self
            .bearers
            .iter()
            .filter(|b| b.carrier == carrier && b.last >= self.dwell.0)
            .collect();
        let mut busy = [false; 24];
        for b in &here {
            busy[self.slot(b) as usize] = true;
        }
        let rssi = here.iter().map(|b| b.rssi_db).reduce(f32::max);
        out.events.push(PluginEvent {
            source: 0,
            kind: "dect_occupancy".into(),
            payload: json!({
                "carrier": carrier,
                "freq_hz": carrier.map(carrier_hz),
                "busy": busy,
                "rssi_db": rssi,
            }),
        });
        for (h, s) in &self.bases {
            let mine: Vec<(usize, &Bearer)> = self
                .bearers
                .iter()
                .enumerate()
                .filter(|(_, b)| b.base == Some(*h))
                .collect();
            if mine.is_empty() {
                continue;
            }
            let slots: Vec<Value> = mine
                .iter()
                .map(|(_, b)| {
                    json!({ "carrier": b.carrier, "slot": self.slot(b), "pp": b.pp, "traffic": b.traffic, "encrypted": b.encrypted })
                })
                .collect();
            // A call is a traffic bearer pair: count the base's half, or a handset's whose base half was not heard.
            let handsets = mine
                .iter()
                .filter(|(i, b)| {
                    b.traffic
                        && (!b.pp || self.partner(*i).is_none_or(|j| !self.bearers[j].traffic))
                })
                .count();
            let beacon = mine
                .iter()
                .filter(|(_, b)| !b.pp)
                .max_by(|x, y| x.1.last.total_cmp(&y.1.last));
            let encrypted = mine
                .iter()
                .any(|(_, b)| b.traffic && b.encrypted == Some(true));
            out.events.push(PluginEvent {
                source: 0,
                kind: "dect_base".into(),
                payload: json!({
                    "id_hash": format!("{:06X}", h & 0xFF_FFFF),
                    "class": s.class,
                    "carrier": beacon.map(|(_, b)| b.carrier),
                    "slots": slots,
                    "gap": s.caps.map(|(_, hi)| mac::gap(hi)),
                    "cipher": s.caps.map(|(_, hi)| mac::cipher(hi)),
                    "capabilities": s.caps.map(|(m, hi)| mac::capabilities(m, hi)),
                    "encrypted": encrypted.then_some(true),
                    "rssi_db": beacon.map(|(_, b)| b.rssi_db),
                    "handsets": handsets,
                }),
            });
        }
    }
}

impl RxChannel for Rx {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut rest = iq;
        while !rest.is_empty() {
            let left = (((self.dwell.1 - self.t_in) * self.rate).ceil() as usize).max(1);
            let (now, later) = rest.split_at(left.min(rest.len()));
            self.run(now);
            self.t_in += now.len() as f64 / self.rate;
            rest = later;
            if self.t_in >= self.dwell.1 - 0.5 / self.rate {
                self.report(out);
                self.tune(self.idx + 1);
            }
        }
    }

    fn settings(&self) -> Value {
        json!({ "preset": self.preset })
    }

    /// `{preset}`: "0"…"9" one carrier (its number), "" one carrier of unknown number, "band" every
    /// carrier that fits, with the channel centred on [`BAND_CENTRE`].
    fn set_settings(&mut self, v: Value) -> Result<()> {
        if !(v.is_null() || v.is_object()) {
            return Err(Error::InvalidArgument("settings must be an object".into()));
        }
        let Some(p) = v.get("preset").and_then(Value::as_str) else {
            return Ok(());
        };
        self.carriers = match p {
            "" => vec![(None, 0.0)],
            "band" => (0..10)
                .map(|c| (Some(c), carrier_hz(c) - BAND_CENTRE))
                .filter(|(_, off)| off.abs() + HALF_BW <= self.rate / 2.0)
                .collect(),
            _ => match p.parse::<u8>() {
                Ok(c) if c < 10 => vec![(Some(c), 0.0)],
                _ => return Err(Error::InvalidArgument(format!("unknown DECT preset {p:?}"))),
            },
        };
        if self.carriers.is_empty() {
            self.carriers = vec![(None, 0.0)];
            return Err(Error::InvalidArgument(
                "the whole DECT band needs at least 3.2 MS/s".into(),
            ));
        }
        self.preset = p.to_string();
        self.tune(0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::mac::synth::*;
    use super::*;
    use sdr_ch_packets::phy::synth::{fsk, iq, noisy};

    #[test]
    fn conformance() {
        let mut reg = Registry::default();
        register(&mut reg);
        sdr_plugin_api::test_rx_channel(reg.rx_channels()[0].as_ref());
    }

    #[test]
    fn hunt_tells_base_from_handset() {
        let a = afield(0b011, 0b111, 0x01_2345_6789);
        let mut h = Hunt::default();
        for pp in [false, true] {
            for s in burst(pp, a, || false) {
                h.push(s);
            }
        }
        assert_eq!(h.done, [(false, a), (true, a)]);
    }

    /// Frames of a base in a call on one carrier at `rate`: an RFP traffic bearer in slot `slot` and
    /// its handset 5 ms later, with NT, QT (system information and capabilities) and encryption start.
    fn call(rate: f64, off: f64, slot: u8, frames: usize) -> Vec<Complex32> {
        let rfpi = 0x01_2345_6789;
        let caps = capabilities(1 << 14, 1 << 14 | 1 << 10);
        let mut x = 5u32;
        let mut fill = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x & 1 == 1
        };
        let mut out = noisy(&[], (frames as f64 * FRAME_S * rate) as usize / 2, 0.02, 9);
        for f in 0..frames {
            let rfp = match f % 16 {
                8 if f / 16 % 2 == 0 => afield(0b100, 0, system(slot, 5, 0x3FF)),
                8 => afield(0b100, 0, caps),
                3 => afield(0b110, 0, encryption(0b0001)),
                _ => afield(0b011, 0, rfpi),
            };
            let pp = afield(0b011, 0, rfpi);
            for (k, a, is_pp) in [(slot as usize, rfp, false), (slot as usize + 12, pp, true)] {
                let z = iq(
                    &fsk(&burst(is_pp, a, &mut fill), BIT_RATE, rate, DEV, Some(0.5)),
                    rate,
                    off,
                );
                let at = (((f * 24 + k) as f64) * SLOT_S * rate).round() as usize;
                for (o, s) in out[at..].iter_mut().zip(z) {
                    *o += s * 0.5;
                }
            }
        }
        out
    }

    fn run(rx: &mut Rx, iq: &[Complex32]) -> Vec<PluginEvent> {
        let mut out = ChannelOutput::default();
        for c in iq.chunks(40_000) {
            rx.process(c, &mut out);
        }
        out.events
    }

    #[test]
    fn base_in_a_call_on_one_carrier() {
        let rate = 4e6;
        let mut rx = Rx::new(rate);
        rx.set_settings(json!({ "preset": "5" })).unwrap();
        let ev = run(&mut rx, &call(rate, 20e3, 3, 200));
        let base = ev
            .iter()
            .rev()
            .find(|e| e.kind == "dect_base")
            .expect("a base")
            .payload
            .clone();
        assert_eq!(base["gap"], true, "{base}");
        assert_eq!(base["cipher"], true);
        assert_eq!(base["encrypted"], true);
        assert_eq!(base["handsets"], 1);
        assert_eq!(base["carrier"], 5);
        assert_eq!(base["class"], "A (residential)");
        assert_eq!(base["id_hash"].as_str().unwrap().len(), 6);
        assert!(
            !base.to_string().contains("123456789"),
            "raw identity leaked"
        );
        let slots: Vec<u64> = base["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["slot"].as_u64().unwrap())
            .collect();
        assert!(slots.contains(&3) && slots.contains(&15), "{slots:?}");
        let occ = ev
            .iter()
            .rev()
            .find(|e| e.kind == "dect_occupancy")
            .unwrap();
        let busy: Vec<usize> = (0..24)
            .filter(|&k| occ.payload["busy"][k] == true)
            .collect();
        assert_eq!(busy, [3, 15]);
        assert!(occ.payload["rssi_db"].as_f64().unwrap() > -10.0);
    }

    /// The band preset at 4 MS/s watches carriers 4 and 5 (±864 kHz) in turn.
    #[test]
    fn band_preset_finds_the_carrier() {
        let rate = 4e6;
        let mut rx = Rx::new(rate);
        rx.set_settings(json!({ "preset": "band" })).unwrap();
        assert_eq!(
            rx.carriers.iter().map(|c| c.0.unwrap()).collect::<Vec<_>>(),
            [4, 5]
        );
        let ev = run(&mut rx, &call(rate, carrier_hz(5) - BAND_CENTRE, 7, 250));
        let base = ev
            .iter()
            .rev()
            .find(|e| e.kind == "dect_base")
            .expect("a base");
        assert_eq!(base.payload["carrier"], 5);
        assert!(rx.set_settings(json!({ "preset": "12" })).is_err());
    }

    /// At 20 MS/s the band preset sees all ten carriers; carrier 0 (+7.776 MHz) is watched first.
    #[test]
    fn whole_band_at_20_msps() {
        let rate = 20e6;
        let mut rx = Rx::new(rate);
        rx.set_settings(json!({ "preset": "band" })).unwrap();
        assert_eq!(rx.carriers.len(), 10);
        let ev = run(&mut rx, &call(rate, carrier_hz(0) - BAND_CENTRE, 1, 101));
        let base = ev.iter().find(|e| e.kind == "dect_base").expect("a base");
        assert_eq!(
            (&base.payload["carrier"], &base.payload["handsets"]),
            (&json!(0), &json!(1))
        );
    }
}
