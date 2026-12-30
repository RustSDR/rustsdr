//! NAVTEX: SITOR-B (ITU-R M.476 / M.625 FEC mode B) at 100 Bd, 170 Hz shift, and the M.540
//! message format `ZCZC B1B2B3B4 … NNNN`. One `navtex` event per message: [`Message`].
//!
//! Each character comes twice, in the DX position and again in the RX position four characters
//! later; a character mutilated in one copy is taken from the other. Synchronisation needs the
//! phasing signals that precede every transmission (M.476 § 3.2.5).
//!
//! Selective B-mode (SELFEC, M.476 § 3.2.3, M.625 § 4.5): after the phasing comes a call of
//! the addressed ship's 4 or 7 identification signals and an idle β, six times, and the traffic
//! after it; all of it inverted (3 B : 4 Y). The addressee is shown as its signals and the
//! number they stand for (ITU-R M.491: a 5-digit selcall or a 9-digit MMSI), and the traffic
//! from the first line feed on as the message text.

use crate::code::{self, ALPHA, BETA, Ita2, RQ};
use crate::{Clock, Front, ToneDetector, Tuned, Tuner};
use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const BAUD: f64 = 100.0;
pub const SHIFT: f64 = 170.0;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Message {
    /// B1: the transmitting station, A–Z.
    pub station: String,
    /// B2: the subject indicator, A–Z.
    #[serde(rename = "type")]
    pub kind: String,
    pub type_name: String,
    /// B3B4: serial number; 0 means the message must always be printed; `None` if garbled.
    pub number: Option<u8>,
    pub text: String,
    /// False if the signal ended before `NNNN` (selective: before the end of emission).
    pub complete: bool,
    /// Selective B-mode: the addressed ship, e.g. "ZFST (67890)" or "KQVZRSE (MMSI 198542593)";
    /// such a message has no station, subject or number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selcall: Option<String>,
}

/// M.491 Table III: identification signals by value 0–19; Table I takes 0–9 or 10–19 per digit.
const IDS: &str = "VXQKMPCYFSTBUEOIRZDA";

/// The identification signal of a 7-unit signal, if it is one.
fn ident(sig: u8) -> Option<char> {
    code::from_476(sig).and_then(|c| Ita2::new(false).decode(c)).filter(|&c| IDS.contains(c))
}

/// A call's identification signals and the number they stand for (M.491 Annexes I and II).
pub fn addressee(ids: &str) -> String {
    let v: Vec<usize> = ids.chars().filter_map(|c| IDS.find(c)).collect();
    let number = match v.len() {
        7 => Some(format!("MMSI {:09}", v.iter().fold(0u64, |n, &x| n * 20 + x as u64))),
        4 => {
            // The first digit of a 5-digit number picks which places take 10–19; none: 4 digits.
            const FIRST: [&[usize]; 10] = [&[0], &[1], &[2], &[3], &[0, 1], &[0, 2], &[0, 3], &[1, 2], &[1, 3], &[2, 3]];
            let high: Vec<usize> = (0..4).filter(|&i| v[i] >= 10).collect();
            let digits: String = v.iter().map(|x| char::from(b'0' + (x % 10) as u8)).collect();
            if high.is_empty() {
                Some(digits)
            } else {
                FIRST.iter().position(|f| *f == high.as_slice()).map(|d| format!("{d}{digits}"))
            }
        }
        _ => None,
    };
    number.map_or_else(|| ids.to_string(), |n| format!("{ids} ({n})"))
}

/// Subject indicators of ITU-R M.540.
pub fn type_name(b2: char) -> &'static str {
    match b2 {
        'A' => "Navigational warning",
        'B' => "Meteorological warning",
        'C' => "Ice report",
        'D' => "Search and rescue / piracy",
        'E' => "Meteorological forecast",
        'F' => "Pilot service",
        'G' => "AIS",
        'H' => "LORAN",
        'J' => "Satellite navigation",
        'K' => "Other navigation aids",
        'L' => "Navigational warning (additional)",
        'T' => "Test",
        'V' | 'W' | 'X' | 'Y' => "Special service",
        'Z' => "No messages on hand",
        _ => "Unknown",
    }
}

enum Out {
    Char(char),
    /// Both copies mutilated: M.476's error symbol.
    Error,
    /// A selective call to this addressee.
    Call(String),
    /// End of emission (true) or synchronisation lost.
    End(bool),
}

/// Whether the emission is collective or selective, while it is not known yet.
enum Call {
    /// After phasing, before traffic: the inverted identification signals so far.
    Open(String),
    Collective,
    /// Inverted signals are the traffic.
    Selective,
}

enum Got {
    Sig(u8),
    Bad,
    Nothing,
}

/// FEC mode B receiver for one polarity.
struct Sitor {
    inv: bool,
    reg: u32,
    sync: Option<Sync>,
}

struct Sync {
    cur: u8,
    nbits: u32,
    /// Number of the slot being received; DX slots are even, RX slots odd.
    slot: usize,
    /// The last 8 slots' signals.
    ring: [u8; 8],
    alphas: u32,
    ending: Option<u32>,
    /// Running share of characters mutilated in both copies.
    bad: f32,
    ita2: Ita2,
    call: Call,
}

impl Sitor {
    fn new(inv: bool) -> Self {
        Self {
            inv,
            reg: 0,
            sync: None,
        }
    }

    /// `hi`: the higher tone (B).
    fn bit(&mut self, hi: bool, out: &mut Vec<Out>) {
        let b = hi != self.inv;
        let Some(s) = &mut self.sync else {
            self.reg = (self.reg << 1 | b as u32) & 0x1F_FFFF;
            let sig = |j: u32| {
                (0..7).fold(0u8, |v, i| {
                    v | ((self.reg >> (20 - 7 * j - i) & 1) as u8) << i
                })
            };
            // Phasing: signal 2 (RQ) in DX, signal 1 (α) in RX, three in a row.
            // The first of the three is slot 0 (DX) or 1 (RX).
            let first = match [sig(0), sig(1), sig(2)] {
                [RQ, ALPHA, RQ] => 0,
                [ALPHA, RQ, ALPHA] => 1,
                _ => return,
            };
            let mut ring = [0; 8];
            for j in 0..3 {
                ring[(j + first) as usize] = sig(j);
            }
            self.sync = Some(Sync {
                cur: 0,
                nbits: 0,
                slot: 3 + first as usize,
                ring,
                alphas: 0,
                ending: None,
                bad: 0.0,
                ita2: Ita2::new(false),
                call: Call::Open(String::new()),
            });
            return;
        };
        s.cur |= (b as u8) << s.nbits;
        s.nbits += 1;
        if s.nbits < 7 {
            return;
        }
        let (sig, t) = (s.cur, s.slot);
        (s.cur, s.nbits, s.slot) = (0, 0, t + 1);
        s.ring[t % 8] = sig;
        if t % 2 == 0 {
            let alpha = sig == ALPHA || matches!(s.call, Call::Selective) && sig == !ALPHA & 0x7F;
            s.alphas = if alpha { s.alphas + 1 } else { 0 };
            if s.alphas >= 2 && s.ending.is_none() {
                // End of emission: the last character's RX copy is still to come.
                s.ending = Some(2);
            }
        } else if t >= 5 {
            let dx = s.ring[(t - 5) % 8];
            let pick = |x: u8| code::valid_476(x).then_some(x);
            let upright = pick(dx).or(pick(sig));
            let flipped = pick(!dx & 0x7F).or(pick(!sig & 0x7F));
            let mut next = None;
            let got = match &mut s.call {
                Call::Collective => upright.map_or(Got::Bad, Got::Sig),
                Call::Selective => flipped.map_or(Got::Bad, Got::Sig),
                Call::Open(ids) => match (upright, flipped) {
                    (Some(x), _) => {
                        if code::from_476(x).is_some() {
                            next = Some(Call::Collective);
                        }
                        Got::Sig(x)
                    }
                    (None, Some(BETA)) => {
                        if matches!(ids.len(), 4 | 7) {
                            out.push(Out::Call(addressee(ids)));
                            next = Some(Call::Selective);
                        }
                        ids.clear();
                        Got::Nothing
                    }
                    (None, Some(x)) => match ident(x) {
                        Some(c) if ids.len() < 7 => {
                            ids.push(c);
                            Got::Nothing
                        }
                        _ => {
                            ids.clear();
                            Got::Bad
                        }
                    },
                    (None, None) => {
                        ids.clear();
                        Got::Bad
                    }
                },
            };
            if let Some(c) = next {
                s.call = c;
            }
            match got {
                Got::Bad => {
                    s.bad += (1.0 - s.bad) * 0.1;
                    out.push(Out::Error);
                }
                Got::Sig(x) => {
                    s.bad *= 0.9;
                    if let Some(ch) = code::from_476(x).and_then(|c| s.ita2.decode(c)) {
                        out.push(Out::Char(ch));
                    }
                }
                Got::Nothing => s.bad *= 0.9,
            }
        }
        let ended = match s.ending {
            Some(0) => true,
            Some(n) => {
                s.ending = Some(n - 1);
                return;
            }
            None if s.bad < 0.5 => return,
            None => false,
        };
        self.sync = None;
        self.reg = 0;
        out.push(Out::End(ended));
    }
}

/// Collects characters into `ZCZC … NNNN` messages, and a selective call's traffic.
#[derive(Default)]
struct Assembler {
    recent: String,
    header: Option<String>,
    body: String,
    /// A selective call's addressee, and whether its text started (at the first line feed).
    selcall: Option<(String, bool)>,
}

impl Assembler {
    fn push(&mut self, o: Out, done: &mut Vec<Message>) {
        let ch = match o {
            Out::Char(c) => c,
            Out::Error => '*',
            Out::Call(to) => {
                self.finish(false, done);
                (self.selcall, self.recent) = (Some((to, false)), String::new());
                self.body.clear();
                return;
            }
            Out::End(ended) => {
                if let Some((to, _)) = self.selcall.take() {
                    done.push(Message {
                        station: String::new(),
                        kind: String::new(),
                        type_name: "Selective call".into(),
                        number: None,
                        text: std::mem::take(&mut self.body).trim().to_string(),
                        complete: ended,
                        selcall: Some(to),
                    });
                }
                self.finish(false, done);
                self.recent.clear();
                return;
            }
        };
        if let Some((_, printing)) = &mut self.selcall {
            // The receiver prints from the first carriage return or line feed (M.625 § 4.5.4).
            if *printing && self.body.len() < 20_000 {
                self.body.push(ch);
            }
            *printing |= ch == '\n';
            return;
        }
        match &mut self.header {
            None => {
                self.recent.push(ch);
                if self.recent.ends_with("ZCZC") {
                    self.header = Some(String::new());
                    self.body.clear();
                }
                if self.recent.len() > 16 {
                    self.recent.drain(..self.recent.len() - 8);
                }
            }
            Some(h) if h.len() < 4 => {
                if !ch.is_whitespace() {
                    h.push(ch);
                }
            }
            Some(_) => {
                self.body.push(ch);
                if self.body.ends_with("NNNN") {
                    self.body.truncate(self.body.len() - 4);
                    self.finish(true, done);
                } else if self.body.ends_with("ZCZC") {
                    self.body.truncate(self.body.len() - 4);
                    self.finish(false, done);
                    self.header = Some(String::new());
                } else if self.body.len() > 20_000 {
                    self.finish(false, done);
                }
            }
        }
    }

    fn finish(&mut self, complete: bool, done: &mut Vec<Message>) {
        let Some(h) = self.header.take().filter(|h| h.len() == 4) else {
            return;
        };
        let c: Vec<char> = h.chars().collect();
        let number = h[2..].parse().ok();
        done.push(Message {
            station: c[0].to_string(),
            kind: c[1].to_string(),
            type_name: type_name(c[1]).into(),
            number,
            text: std::mem::take(&mut self.body).trim().to_string(),
            complete,
            selcall: None,
        });
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {}

pub(crate) struct NavtexPlugin;

impl RxChannelPlugin for NavtexPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "navtex",
            name: "NAVTEX (SITOR-B)",
            min_sample_rate: 8_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Navtex {
            settings: s,
            hf: SyncFsk::new(input_rate, BAUD, SHIFT),
            rx: [false, true].map(|inv| (Sitor::new(inv), Assembler::default())),
        }))
    }
}

/// HF synchronous 2-FSK: decimation, tone search, detector and bit clock.
pub(crate) struct SyncFsk {
    front: Front,
    tuner: Tuner,
    det: ToneDetector,
    clock: Clock,
    replay: Vec<Complex32>,
}

impl SyncFsk {
    pub(crate) fn new(input_rate: f64, baud: f64, shift: f64) -> Self {
        let front = Front::new(input_rate, 8_000.0);
        let rate = front.rate;
        Self {
            tuner: Tuner::new(rate, vec![shift], 3_000.0),
            det: ToneDetector::new(rate, baud),
            clock: Clock::new(rate, baud),
            front,
            replay: Vec::new(),
        }
    }

    /// Calls `bit` with each bit (true = the higher tone) while a tone pair is found.
    pub(crate) fn process(&mut self, iq: &[Complex32], mut bit: impl FnMut(bool)) {
        let x = self.front.process(iq);
        let t = self.tuner.push(x);
        let Some((lo, hi, _)) = self.tuner.tones else {
            return;
        };
        if t != Tuned::Same {
            self.det.set_tones(lo, hi);
        }
        let src = if t == Tuned::Found {
            self.replay = self.tuner.hist.iter().copied().collect();
            &self.replay
        } else {
            x
        };
        for &s in src {
            if let Some(b) = self.clock.push(self.det.push(s)) {
                bit(b);
            }
        }
    }
}

struct Navtex {
    settings: Settings,
    hf: SyncFsk,
    rx: [(Sitor, Assembler); 2],
}

impl RxChannel for Navtex {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let (mut chars, mut done) = (Vec::new(), Vec::new());
        let rx = &mut self.rx;
        self.hf.process(iq, |b| {
            for (sitor, asm) in rx.iter_mut() {
                sitor.bit(b, &mut chars);
                for o in chars.drain(..) {
                    asm.push(o, &mut done);
                }
            }
        });
        out.events.extend(done.iter().map(|m| PluginEvent {
            source: 0,
            kind: "navtex".into(),
            payload: serde_json::to_value(m).unwrap_or_default(),
        }));
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        self.settings =
            serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;
    use crate::test_util::{modulate, run};

    const BODY: &str =
        "OERESUND. DRIFTING BUOY IN 55-50N 012-40E.\nMARINERS ADVISED TO KEEP CLEAR. 123/26";

    fn decode(slots: &[u8], offset: f32, noise: f32) -> Vec<Message> {
        let rate = 48_000.0;
        let freq = synth::fsk(&synth::sitor_bits(slots), BAUD, SHIFT, rate);
        // USB style: the tones 1.7 kHz above the channel centre, mistuned by `offset`.
        let iq = modulate(&freq, rate, 1_700.0 + offset, noise, 0.5);
        run(&NavtexPlugin, Value::Null, rate, &iq)
            .into_iter()
            .map(|p| serde_json::from_value(p).unwrap())
            .collect()
    }

    fn slots() -> (Vec<u8>, usize, usize) {
        let text = synth::navtex_message('D', 'A', 42, BODY);
        let n = code::encode(&text, false).len();
        (synth::sitor_b(&text, 20), 20, n)
    }

    fn check(m: &[Message]) {
        assert_eq!(m.len(), 1, "{m:?}");
        let m = &m[0];
        assert_eq!(
            (m.station.as_str(), m.kind.as_str(), m.number),
            ("D", "A", Some(42))
        );
        assert_eq!(m.type_name, "Navigational warning");
        assert_eq!(m.text, BODY);
        assert!(m.complete);
    }

    #[test]
    fn decodes_with_noise_and_mistuning() {
        let (s, _, _) = slots();
        for offset in [-20.0, 20.0] {
            check(&decode(&s, offset, 0.4));
        }
    }

    #[test]
    fn fec_recovers_either_copy_destroyed() {
        let (s, p, n) = slots();
        // Every DX copy of the text mutilated (5 B : 2 Y), then every RX copy.
        let mut no_dx = s.clone();
        for k in 0..n {
            no_dx[2 * (p + k)] = 0b0011111;
        }
        check(&decode(&no_dx, 10.0, 0.3));
        let mut no_rx = s.clone();
        for k in 0..n {
            no_rx[2 * (p + 2 + k) + 1] = 0b1111100;
        }
        check(&decode(&no_rx, -10.0, 0.3));
        // Both copies of one character (the line feed after the header) gone: the error symbol.
        let mut both = s;
        both[2 * (p + 12)] = 0;
        both[2 * (p + 14) + 1] = 0;
        let m = decode(&both, 0.0, 0.2);
        assert_eq!(m.len(), 1);
        assert!(m[0].text.contains('*'), "{}", m[0].text);
    }

    #[test]
    fn inverted_polarity_and_no_signal() {
        let (s, _, _) = slots();
        let inv: Vec<u8> = s.iter().map(|x| !x & 0x7F).collect();
        let rate = 48_000.0;
        let freq = synth::fsk(&synth::sitor_bits(&inv), BAUD, SHIFT, rate);
        let iq = modulate(&freq, rate, -1_200.0, 0.3, 0.5);
        let m: Vec<Message> = run(&NavtexPlugin, Value::Null, rate, &iq)
            .into_iter()
            .map(|p| serde_json::from_value(p).unwrap())
            .collect();
        check(&m);
        assert!(
            run(
                &NavtexPlugin,
                Value::Null,
                rate,
                &modulate(&[], rate, 0.0, 0.5, 3.0)
            )
            .is_empty()
        );
    }

    #[test]
    fn m491_numbers_of_identification_signals() {
        // M.491's and M.625's examples.
        assert_eq!(addressee("QCXT"), "QCXT (32610)");
        assert_eq!(addressee("ZFST"), "ZFST (67890)");
        assert_eq!(addressee("XQKM"), "XQKM (1234)");
        assert_eq!(addressee("PEARDBY"), "PEARDBY (MMSI 364775427)");
        assert_eq!(addressee("KQVZRSE"), "KQVZRSE (MMSI 198542593)");
        assert_eq!(addressee("TTTV"), "TTTV");
    }

    #[test]
    fn selective_calls_show_their_addressee_and_text() {
        let body = "MASTER PLEASE CALL COAST STATION ON 8414.5 KHZ";
        for (ids, to) in [("ZFST", "ZFST (67890)"), ("KQVZRSE", "KQVZRSE (MMSI 198542593)")] {
            let m = decode(&synth::sitor_b_selective(ids, body, 20), 15.0, 0.3);
            assert_eq!(m.len(), 1, "{m:?}");
            assert_eq!((m[0].selcall.as_deref(), m[0].text.as_str(), m[0].complete), (Some(to), body, true));
            assert_eq!((m[0].type_name.as_str(), m[0].number), ("Selective call", None));
        }
        // A collective NAVTEX message right after still reads as one.
        let (s, _, _) = slots();
        let mut both = synth::sitor_b_selective("QCXT", body, 20);
        both.extend(&s);
        let m = decode(&both, 0.0, 0.2);
        assert_eq!(m.len(), 2, "{m:?}");
        assert_eq!(m[0].selcall.as_deref(), Some("QCXT (32610)"));
        check(&m[1..]);
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&NavtexPlugin);
    }
}
