//! DSC, digital selective calling (ITU-R M.493): VHF channel 70 (FM, 1200 Bd, 1300/2100 Hz
//! subcarrier) or MF/HF (100 Bd, 170 Hz). One `dsc` event per call: [`Call`].
//!
//! Symbols are 10 bits: 7 information bits (LSB first, Y = 1) and the number of B elements
//! among them (MSB first). Every symbol is sent in DX and again in RX four symbols later; the
//! phasing sequence (DX 125, RX 111…104) marks where the call starts.

use crate::navtex::SyncFsk;
use crate::{Clock, Front, ToneDetector};
use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::audio::FmDiscriminator;
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PHASING_DX: u8 = 125;
const EOS: [u8; 3] = [117, 122, 127];
const NO_INFO: u8 = 126;

/// The information bits of a received symbol (bit i = i-th bit sent, Y = 1) if its check bits match.
pub fn check(bits: u16) -> Option<u8> {
    let info = (bits & 0x7F) as u8;
    let count = (bits >> 7 & 1) << 2 | (bits >> 8 & 1) << 1 | (bits >> 9 & 1);
    (count as u32 == 7 - info.count_ones()).then_some(info)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Call {
    /// distress, all ships, group, individual, individual (automatic) or geographic area.
    pub format: String,
    /// distress, urgency, safety or routine.
    pub category: String,
    pub from_mmsi: u32,
    /// Who is called: an MMSI, "all ships", "all stations" or an area.
    pub to: String,
    pub nature: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// One line in words.
    pub text: String,
    /// The error-check character matched.
    pub ecc_ok: bool,
}

fn format_name(f: u8) -> Option<&'static str> {
    Some(match f {
        112 => "distress",
        116 => "all ships",
        114 => "group",
        120 => "individual",
        123 => "individual (automatic)",
        102 => "geographic area",
        _ => return None,
    })
}

fn category_name(c: u8) -> &'static str {
    match c {
        100 => "routine",
        108 => "safety",
        110 => "urgency",
        112 => "distress",
        _ => "unknown",
    }
}

fn nature_name(n: u8) -> &'static str {
    match n {
        100 => "fire, explosion",
        101 => "flooding",
        102 => "collision",
        103 => "grounding",
        104 => "listing, in danger of capsizing",
        105 => "sinking",
        106 => "disabled and adrift",
        107 => "undesignated distress",
        108 => "abandoning ship",
        109 => "piracy/armed robbery attack",
        110 => "man overboard",
        112 => "EPIRB emission",
        _ => "unknown",
    }
}

fn telecommand_name(t: u8) -> Option<&'static str> {
    Some(match t {
        100 => "FM telephony",
        101 => "FM duplex telephony",
        103 => "polling",
        104 => "unable to comply",
        105 => "end of call",
        106 => "data",
        109 => "SSB telephony",
        110 => "distress acknowledgement",
        112 => "distress alert relay",
        113 => "teleprinter FEC",
        115 => "teleprinter ARQ",
        118 => "test",
        121 => "ship position",
        _ => return None,
    })
}

/// Two-digit symbols as a digit string.
fn digits(s: &[u8]) -> String {
    s.iter().map(|d| format!("{d:02}")).collect()
}

fn mmsi(s: &[u8]) -> u32 {
    digits(s)[..9].parse().unwrap_or(0)
}

/// Quadrant, ddmm, dddmm → (lat, lon); `None` for "no position" (all 9s) or nonsense.
fn position(s: &[u8]) -> Option<(f64, f64)> {
    let d = digits(s);
    let n = |r: std::ops::Range<usize>| d[r].parse::<f64>().ok();
    let lat = n(1..3)? + n(3..5)? / 60.0;
    let lon = n(5..8)? + n(8..10)? / 60.0;
    let (ns, ew) = match &d[..1] {
        "0" => (1.0, 1.0),
        "1" => (1.0, -1.0),
        "2" => (-1.0, 1.0),
        "3" => (-1.0, -1.0),
        _ => return None,
    };
    (lat <= 90.0 && lon <= 180.0).then_some((ns * lat, ew * lon))
}

fn fmt_pos(lat: f64, lon: f64) -> String {
    let dm = |v: f64, p: char, n: char, w: usize| {
        let m = (v.abs() * 60.0).round();
        format!(
            "{:0w$}°{:02}'{}",
            (m / 60.0).floor(),
            m % 60.0,
            if v >= 0.0 { p } else { n }
        )
    };
    format!("{} {}", dm(lat, 'N', 'S', 2), dm(lon, 'E', 'W', 3))
}

/// A channel/frequency element (3 symbols: HM TM, M H, T U).
fn frequency(s: &[u8]) -> Option<String> {
    let d = digits(s);
    let v: u32 = d.parse().ok()?;
    match &d[..1] {
        "0" | "1" | "2" => Some(format!("{:.1} kHz", v as f64 / 10.0)),
        "9" => Some(format!("channel {}", v % 1000)),
        _ => None,
    }
}

/// Nature, position, time and follow-up of a distress alert, relay or acknowledgement.
fn distress_info(
    take: &mut dyn FnMut(usize) -> Option<Vec<u8>>,
    call: &mut Call,
    words: &mut Vec<String>,
) -> Option<()> {
    let nature = take(1)?[0];
    call.nature = Some(nature_name(nature).into());
    words.push(nature_name(nature).into());
    if let Some((la, lo)) = position(&take(5)?) {
        (call.lat, call.lon) = (Some(la), Some(lo));
        words.push(format!("at {}", fmt_pos(la, lo)));
    }
    let t = take(2)?;
    if t != [88, 88] {
        words.push(format!("{:02}:{:02} UTC", t[0], t[1]));
    }
    words.extend(
        take(1)
            .and_then(|t| telecommand_name(t[0]))
            .map(str::to_string),
    );
    Some(())
}

/// Decodes a call from its data symbols: format specifier twice … EOS, ECC.
pub fn parse(data: &[u8]) -> Option<Call> {
    let n = data.len();
    if n < 4 || !EOS.contains(&data[n - 2]) {
        return None;
    }
    let fmt = data[0];
    // Distress and all-ships calls need the format specifier twice (M.493 § 4.2).
    if matches!(fmt, 112 | 116) && data[1] != fmt {
        return None;
    }
    let format = format_name(fmt)?;
    let ecc = data[2..n - 1].iter().fold(fmt, |a, s| a ^ s);
    let mut it = data[2..n - 2].iter().copied();
    let mut take = |k: usize| -> Option<Vec<u8>> {
        let v: Vec<u8> = it.by_ref().take(k).collect();
        (v.len() == k).then_some(v)
    };
    let mut call = Call {
        format: format.into(),
        category: "distress".into(),
        from_mmsi: 0,
        to: "all stations".into(),
        nature: None,
        lat: None,
        lon: None,
        text: String::new(),
        ecc_ok: ecc == data[n - 1],
    };
    let mut words = Vec::new();
    if fmt == 112 {
        call.from_mmsi = mmsi(&take(5)?);
        distress_info(&mut take, &mut call, &mut words)?;
    } else {
        match fmt {
            116 => call.to = "all ships".into(),
            102 => {
                // NW corner (quadrant, lat, lon in degrees), then its height and width in degrees.
                let a = digits(&take(5)?);
                let (ns, ew) = match &a[..1] {
                    "0" => ('N', 'E'),
                    "1" => ('N', 'W'),
                    "2" => ('S', 'E'),
                    _ => ('S', 'W'),
                };
                call.to = format!(
                    "area {}°{ns} {}°{ew}, {}° × {}°",
                    &a[1..3],
                    &a[3..6],
                    &a[6..8],
                    &a[8..10]
                );
            }
            _ => {
                let to = mmsi(&take(5)?);
                call.to = if fmt == 114 {
                    format!("group {to:09}")
                } else {
                    format!("{to:09}")
                };
            }
        }
        call.category = category_name(take(1)?[0]).into();
        call.from_mmsi = mmsi(&take(5)?);
        let tc1 = take(1)?[0];
        words.extend(telecommand_name(tc1).map(str::to_string));
        if call.category == "distress" && matches!(tc1, 110 | 112) {
            let id = mmsi(&take(5)?);
            words.push(format!("for {id:09}:"));
            distress_info(&mut take, &mut call, &mut words)?;
        } else {
            words.extend(
                take(1)
                    .and_then(|t| telecommand_name(t[0]))
                    .map(str::to_string),
            );
            let rest: Vec<u8> = it.collect();
            if rest.first() == Some(&55) && rest.len() >= 6 {
                if let Some((la, lo)) = position(&rest[1..6]) {
                    (call.lat, call.lon) = (Some(la), Some(lo));
                    words.push(format!("at {}", fmt_pos(la, lo)));
                }
            } else {
                for f in rest
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .filter(|f| **f != [NO_INFO; 3])
                {
                    words.extend(frequency(f));
                }
            }
        }
    }
    let head = if fmt == 112 {
        format!("DISTRESS from {:09}:", call.from_mmsi)
    } else {
        format!(
            "{} {} call {:09} → {}:",
            call.category, call.format, call.from_mmsi, call.to
        )
    };
    call.text = std::iter::once(head)
        .chain(words)
        .collect::<Vec<_>>()
        .join(" ");
    Some(call)
}

/// Symbol and call synchronisation for one polarity.
struct DscRx {
    inv: bool,
    reg: u32,
    sync: Option<Sync>,
}

struct Sync {
    cur: u16,
    nbits: u32,
    /// Every symbol since phasing, by slot (DX even, RX odd; data DX starts at slot 12).
    slots: Vec<Option<u8>>,
    data: Vec<Option<u8>>,
}

impl DscRx {
    fn new(inv: bool) -> Self {
        Self {
            inv,
            reg: 0,
            sync: None,
        }
    }

    /// `hi`: the higher tone (B = 0). Returns a call's data symbols once its ECC has arrived.
    fn bit(&mut self, hi: bool) -> Option<Vec<Option<u8>>> {
        let b = hi == self.inv;
        let Some(s) = &mut self.sync else {
            self.reg = (self.reg << 1 | b as u32) & 0x3FFF_FFFF;
            let sym = |j: u32| {
                check((0..10).fold(0u16, |v, i| {
                    v | ((self.reg >> (29 - 10 * j - i) & 1) as u16) << i
                }))
            };
            // Slot of the last of three phasing symbols: DX k at 2k, RX 111−k at 2k+1.
            let last = match [sym(0), sym(1), sym(2)] {
                [Some(PHASING_DX), Some(r @ 104..=111), Some(PHASING_DX)] => {
                    2 * (111 - r as usize) + 2
                }
                [Some(r @ 105..=111), Some(PHASING_DX), Some(q)] if q + 1 == r => {
                    2 * (111 - q as usize) + 1
                }
                _ => return None,
            };
            self.reg = 0;
            self.sync = Some(Sync {
                cur: 0,
                nbits: 0,
                slots: vec![None; last + 1],
                data: Vec::new(),
            });
            return None;
        };
        s.cur |= (b as u16) << s.nbits;
        s.nbits += 1;
        if s.nbits < 10 {
            return None;
        }
        s.slots.push(check(s.cur));
        (s.cur, s.nbits) = (0, 0);
        let t = s.slots.len() - 1;
        if t >= 17 && t % 2 == 1 {
            let i = (t - 17) / 2;
            s.data.push(s.slots[12 + 2 * i].or(s.slots[t]));
            let n = s.data.len();
            if n >= 2 && s.data[n - 2].is_some_and(|x| EOS.contains(&x)) {
                return self.sync.take().map(|s| s.data);
            }
        }
        if s.data.len() > 64 || (t > 24 && s.slots[t - 5..].iter().all(Option::is_none)) {
            self.sync = None;
        }
        None
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// "VHF" (channel 70: FM, 1200 Bd) or "MF/HF" (100 Bd, 170 Hz).
    #[serde(alias = "preset")]
    pub band: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { band: "VHF".into() }
    }
}

pub(crate) struct DscPlugin;

impl RxChannelPlugin for DscPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "dsc",
            name: "DSC (digital selective calling)",
            min_sample_rate: 24_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        let demod = match s.band.to_ascii_uppercase().as_str() {
            "VHF" => {
                let front = Front::new(input_rate, 24_000.0);
                let mut det = ToneDetector::new(front.rate, 1200.0);
                det.set_tones(1300.0, 2100.0);
                Demod::Vhf {
                    fm: FmDiscriminator::new(front.rate, 3_500.0),
                    clock: Clock::new(front.rate, 1200.0),
                    front,
                    det,
                    audio: Vec::new(),
                }
            }
            "MF/HF" | "MF" | "HF" => Demod::Hf(SyncFsk::new(input_rate, 100.0, 170.0)),
            b => {
                return Err(Error::InvalidArgument(format!(
                    "DSC band {b}: VHF or MF/HF"
                )));
            }
        };
        Ok(Box::new(Dsc {
            settings: s,
            demod,
            rx: [DscRx::new(false), DscRx::new(true)],
        }))
    }
}

// One per channel: its size does not matter.
#[allow(clippy::large_enum_variant)]
enum Demod {
    Vhf {
        front: Front,
        fm: FmDiscriminator,
        audio: Vec<f32>,
        det: ToneDetector,
        clock: Clock,
    },
    Hf(SyncFsk),
}

struct Dsc {
    settings: Settings,
    demod: Demod,
    rx: [DscRx; 2],
}

impl RxChannel for Dsc {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let mut calls = Vec::new();
        let rx = &mut self.rx;
        let mut bit = |b: bool| {
            for r in rx.iter_mut() {
                // shortcut: a call with a symbol lost in both copies is dropped; upgrade by using the ECC to repair one.
                if let Some(d) = r.bit(b)
                    && let Some(d) = d.into_iter().collect::<Option<Vec<u8>>>()
                {
                    calls.extend(parse(&d));
                }
            }
        };
        match &mut self.demod {
            Demod::Vhf {
                front,
                fm,
                audio,
                det,
                clock,
            } => {
                audio.clear();
                fm.process(front.process(iq), audio);
                for &a in audio.iter() {
                    if let Some(b) = clock.push(det.push(Complex32::new(a, 0.0))) {
                        bit(b);
                    }
                }
            }
            Demod::Hf(hf) => hf.process(iq, bit),
        }
        out.events.extend(calls.iter().map(|c| PluginEvent {
            source: 0,
            kind: "dsc".into(),
            payload: serde_json::to_value(c).unwrap_or_default(),
        }));
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        let s: Settings =
            serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        if !s.band.eq_ignore_ascii_case(&self.settings.band) {
            return Err(Error::InvalidArgument(
                "the DSC band is fixed when the channel is added".into(),
            ));
        }
        self.settings = s;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;
    use crate::test_util::{modulate, run};

    /// Symbols of M.493 Table A1-1 as emitted (Y = 1).
    #[test]
    fn check_bits_match_the_table() {
        for (sym, s) in [
            (0, "BBBBBBBYYY"),
            (1, "YBBBBBBYYB"),
            (63, "YYYYYYBBBY"),
            (100, "BBYBBYYYBB"),
            (112, "BBBBYYYYBB"),
            (125, "YBYYYYYBBY"),
            (127, "YYYYYYYBBB"),
        ] {
            let bits = synth::dsc_symbol_bits(sym);
            let got: String = bits.iter().map(|&y| if y { 'Y' } else { 'B' }).collect();
            assert_eq!(got, s, "{sym}");
            let v = bits
                .iter()
                .enumerate()
                .fold(0u16, |v, (i, &y)| v | (y as u16) << i);
            assert_eq!(check(v), Some(sym));
            // Every single-bit error is detected.
            for k in 0..10 {
                assert_eq!(check(v ^ 1 << k), None, "{sym} bit {k}");
            }
        }
    }

    const FROM: u32 = 219_876_540;
    const TO: u32 = 2_191_234;

    fn calls() -> [Vec<u8>; 2] {
        [
            synth::individual(FROM, TO, 100, 100, 72),
            synth::distress(FROM, 105, 55.75, 12.75, 1203),
        ]
    }

    fn check_calls(c: &[Call]) {
        assert_eq!(c.len(), 2, "{c:?}");
        let (a, b) = (&c[0], &c[1]);
        assert_eq!(
            (a.format.as_str(), a.category.as_str()),
            ("individual", "routine")
        );
        assert_eq!((a.from_mmsi, a.to.as_str()), (FROM, "002191234"));
        assert_eq!(
            a.text,
            "routine individual call 219876540 → 002191234: FM telephony channel 72"
        );
        assert!(a.ecc_ok && b.ecc_ok);
        assert_eq!((b.format.as_str(), b.from_mmsi), ("distress", FROM));
        assert_eq!(b.nature.as_deref(), Some("sinking"));
        assert_eq!((b.lat, b.lon), (Some(55.75), Some(12.75)));
        assert_eq!(
            b.text,
            "DISTRESS from 219876540: sinking at 55°45'N 012°45'E 12:03 UTC FM telephony"
        );
    }

    #[test]
    fn parses_relays_and_area_calls() {
        // A coast station relays a distress alert to all ships.
        let mut m = vec![116, 112];
        m.extend(synth::mmsi(2_190_999));
        m.push(112);
        m.extend(synth::mmsi(FROM));
        m.push(101);
        m.extend(synth::position(-33.5, -70.25));
        m.extend([88, 88, 109, 127]);
        let mut data = vec![m[0]];
        data.extend(&m);
        data.push(synth::ecc(&m));
        let c = parse(&data).unwrap();
        assert_eq!(
            (c.category.as_str(), c.to.as_str(), c.from_mmsi),
            ("distress", "all ships", 2_190_999)
        );
        assert_eq!((c.lat, c.lon), (Some(-33.5), Some(-70.25)));
        assert_eq!(
            c.text,
            "distress all ships call 002190999 → all ships: distress alert relay for 219876540: flooding at 33°30'S 070°15'W SSB telephony"
        );
        // A wrong ECC is reported, not hidden.
        *data.last_mut().unwrap() ^= 1;
        assert!(!parse(&data).unwrap().ecc_ok);
    }

    #[test]
    fn vhf_round_trip() {
        let rate = 48_000.0;
        for offset in [-20.0, 20.0] {
            let mut freq = Vec::new();
            for m in calls() {
                let audio = synth::dsc_vhf_audio(&synth::dsc_bits(&m, 20), rate);
                freq.extend(audio.iter().map(|a| a * 3_000.0));
                freq.extend(std::iter::repeat_n(0.0, 4_800));
            }
            let c: Vec<Call> = run(
                &DscPlugin,
                Value::Null,
                rate,
                &modulate(&freq, rate, offset, 0.5, 0.2),
            )
            .into_iter()
            .map(|p| serde_json::from_value(p).unwrap())
            .collect();
            check_calls(&c);
        }
    }

    #[test]
    fn mf_round_trip() {
        let rate = 48_000.0;
        let mut freq = Vec::new();
        for m in calls() {
            freq.extend(synth::fsk(&synth::dsc_bits(&m, 200), 100.0, 170.0, rate));
        }
        for offset in [-20.0, 20.0] {
            let iq = modulate(&freq, rate, 1_700.0 + offset, 0.4, 1.0);
            let c: Vec<Call> = run(
                &DscPlugin,
                serde_json::json!({"preset": "MF/HF"}),
                rate,
                &iq,
            )
            .into_iter()
            .map(|p| serde_json::from_value(p).unwrap())
            .collect();
            check_calls(&c);
        }
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&DscPlugin);
    }
}
