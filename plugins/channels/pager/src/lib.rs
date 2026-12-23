//! Pager decoder: FM → 2-FSK (±4.5 kHz, high frequency = 0) → POCSAG at 512, 1200 and 2400 baud,
//! all three decoded in parallel, either polarity. Written from ITU-R M.584 and public descriptions.
//! Also FLEX at 1600/2, 3200/2, 3200/4 and 6400/4 (see [`flex`]) and GSC at 600 baud (see
//! [`gsc`]). Emits one `pager` event per message: [`Page`].

use num_complex::Complex32;
use sdr_core::{Error, PluginEvent, Result};
use sdr_dsp::Decimator;
use sdr_dsp::audio::FmDiscriminator;
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::OnceLock;

pub mod flex;
pub mod gsc;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(PagerPlugin);
}

pub const SYNC: u32 = 0x7CD2_15D8;
pub const IDLE: u32 = 0x7A89_C197;
/// BCH(31,21) generator x^10+x^9+x^8+x^6+x^5+x^3+1.
const GEN: u32 = 0x769;
const DEVIATION: f64 = 4_500.0;
const BAUDS: [u32; 3] = [512, 1200, 2400];
const NUMERIC: &[u8; 16] = b"0123456789*U -)(";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// 512, 1200 or 2400 (POCSAG), 600 (GSC), or a FLEX speed; `None` decodes them all.
    pub baud: Option<u32>,
    /// `None` tries both polarities.
    pub inverted: Option<bool>,
    /// Also report address-only (tone) pages.
    pub show_tone_only: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            baud: None,
            inverted: None,
            show_tone_only: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Page {
    pub protocol: String,
    pub baud: u32,
    /// Capcode. POCSAG: 18 address bits × 8 + frame number.
    pub address: u64,
    pub function: u8,
    /// numeric, alpha or tone.
    pub kind: String,
    pub text: String,
    pub errors_corrected: u32,
    /// Carrier offset from the channel centre.
    pub freq_hz: f32,
    /// FLEX phase (A–D); empty for POCSAG.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub phase: String,
}

/// BCH syndrome of the 31 bits above the parity bit; 0 for a valid codeword.
fn syndrome(cw: u32) -> usize {
    let mut r = cw >> 1;
    for i in (10..31).rev() {
        if r >> i & 1 == 1 {
            r ^= GEN << (i - 10);
        }
    }
    r as usize
}

/// Builds a codeword from 21 information bits (flag + 20): adds BCH check bits and even parity.
pub fn encode(info: u32) -> u32 {
    // (FLEX uses the same code with its bits in the opposite order; see `flex`.)
    let mut w = (info & 0x1F_FFFF) << 11;
    w |= (syndrome(w) as u32) << 1;
    w | (w.count_ones() & 1)
}

/// Syndrome → error pattern for every 1- and 2-bit error in bits 31..1 (distance 5 makes them unique).
fn error_table() -> &'static [u32] {
    static T: OnceLock<Vec<u32>> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = vec![0u32; 1024];
        for i in 1..32 {
            for j in i..32 {
                let e = (1u32 << i) | (1u32 << j);
                t[syndrome(e)] = e;
            }
        }
        t
    })
}

/// Corrects up to 2 bit errors (parity bit included); returns the codeword and the number fixed.
pub fn correct(cw: u32) -> Option<(u32, u32)> {
    let (mut w, mut n) = (cw, 0);
    let s = syndrome(cw);
    if s != 0 {
        let e = *error_table().get(s).filter(|&&e| e != 0)?;
        w ^= e;
        n = e.count_ones();
    }
    if w.count_ones() & 1 != 0 {
        w ^= 1;
        n += 1;
    }
    (n <= 2).then_some((w, n))
}

fn numeric(data: &[u32]) -> String {
    let mut s = String::new();
    for &d in data {
        for k in (0..5).rev() {
            let nib = (d >> (k * 4)) & 0xF;
            // Each digit is sent LSB first, so it sits bit-reversed in the codeword.
            s.push(NUMERIC[(nib.reverse_bits() >> 28) as usize] as char);
        }
    }
    s.trim_end().to_string()
}

fn alpha(data: &[u32]) -> String {
    let mut s = String::new();
    let (mut acc, mut n) = (0u32, 0);
    for &d in data {
        for k in (0..20).rev() {
            acc = acc << 1 | (d >> k & 1);
            n += 1;
            if n == 7 {
                s.push(((acc as u8).reverse_bits() >> 1) as char);
                (acc, n) = (0, 0);
            }
        }
    }
    s.trim_end_matches(['\0', '\x03', '\x04']).to_string()
}

/// Numeric or alpha: function 0 means numeric and the others alpha, but some networks misuse
/// the function bits. Like multimon-ng `pocsag.c`, each reading gets a content score and below 20
/// counts as unsure; the other reading wins only if the function's reading is unsure and it is not.
fn guess(function: u8, num: String, alp: String) -> (&'static str, String) {
    let n: i32 = num
        .chars()
        .enumerate()
        .map(|(i, c)| match c {
            'U' => -10,
            '(' | ')' => -5,
            ' ' | '*' | '-' => -2,
            _ if i < 10 => 5,
            _ => 0,
        })
        .sum();
    let a: i32 = alp
        .chars()
        .map(|c| match c {
            '\x01'..='\x1F' | '\x7F' => -5,
            '!'..='/' | ':'..='@' | '['..='`' | '{'..='~' => -2,
            _ => 1,
        })
        .sum();
    let numeric = if function == 0 {
        n >= 20 || a < 20
    } else {
        n >= 20 && a < 20
    };
    if numeric {
        ("numeric", num)
    } else {
        ("alpha", alp)
    }
}

struct Msg {
    address: u32,
    function: u8,
    data: Vec<u32>,
    errors: u32,
    /// An uncorrectable word or a lost batch sync ended the message early.
    truncated: bool,
}

/// Matched filter (one bit long), DC tracking from the two tone levels and zero-crossing clock recovery.
struct Slicer {
    hist: VecDeque<f32>,
    sum: f32,
    /// Mean level of the high and low tone; their midpoint is the carrier offset.
    hi: f32,
    lo: f32,
    dc: f32,
    phase: f32,
    step: f32,
    last: f32,
}

impl Slicer {
    fn new(rate: f64, baud: u32) -> Self {
        let sps = (rate / baud as f64) as f32;
        let len = sps.round().max(1.0) as usize;
        Self {
            hist: VecDeque::from(vec![0.0; len]),
            sum: 0.0,
            hi: 0.0,
            lo: 0.0,
            dc: 0.0,
            phase: 0.0,
            step: 1.0 / sps,
            last: 0.0,
        }
    }

    /// Returns the symbol's level relative to the carrier (negative = low frequency) at the end of
    /// each symbol.
    fn push(&mut self, a: f32) -> Option<f32> {
        let x = a - self.dc;
        self.sum += x - self.hist.pop_front().unwrap_or(0.0);
        self.hist.push_back(x);
        let d = self.sum;
        // The filter crosses zero half a bit after a transition: sample half a bit later.
        if (d > 0.0) != (self.last > 0.0) {
            self.phase += (0.5 - self.phase) * 0.2;
        }
        self.last = d;
        self.phase += self.step;
        (self.phase >= 1.0).then(|| {
            self.phase -= 1.0;
            // Midpoint of the two tone levels, so unbalanced data does not pull it.
            let v = d / self.hist.len() as f32 + self.dc;
            // Envelope: fast attack, slow decay.
            self.hi += (v - self.hi) * if v > self.hi { 0.1 } else { 1.0 / 1024.0 };
            self.lo += (v - self.lo) * if v < self.lo { 0.1 } else { 1.0 / 1024.0 };
            self.dc = (self.hi + self.lo) / 2.0;
            d / self.hist.len() as f32
        })
    }
}

struct Pocsag {
    baud: u32,
    slicer: Slicer,
    reg: u64,
    synced: bool,
    inv: bool,
    nbits: u32,
    /// Codeword index within the batch; 16 = the next sync codeword.
    idx: usize,
    msg: Option<Msg>,
}

impl Pocsag {
    fn new(rate: f64, baud: u32) -> Self {
        Self {
            baud,
            slicer: Slicer::new(rate, baud),
            reg: 0,
            synced: false,
            inv: false,
            nbits: 0,
            idx: 0,
            msg: None,
        }
    }

    fn bit(&mut self, b: bool, inverted: Option<bool>, done: &mut Vec<Msg>) {
        self.reg = self.reg << 1 | b as u64;
        if !self.synced {
            for inv in [false, true] {
                if inverted.is_some_and(|i| i != inv) {
                    continue;
                }
                let m = if inv { !0 } else { 0 };
                let errs = (self.reg as u32 ^ m ^ SYNC).count_ones();
                let pre = (self.reg >> 32) as u32;
                let pre = (pre ^ 0xAAAA_AAAA)
                    .count_ones()
                    .min((pre ^ 0x5555_5555).count_ones());
                // A noisy sync is only trusted right after the preamble.
                if errs == 0 || (errs <= 2 && pre <= 4) {
                    (self.synced, self.inv, self.nbits, self.idx) = (true, inv, 0, 0);
                    return;
                }
            }
            return;
        }
        self.nbits += 1;
        if self.nbits < 32 {
            return;
        }
        self.nbits = 0;
        let w = self.reg as u32 ^ if self.inv { !0 } else { 0 };
        if self.idx == 16 {
            if (w ^ SYNC).count_ones() <= 4 {
                self.idx = 0;
            } else {
                // The rest of a message still running would be in the lost batch.
                self.synced = false;
                if let Some(mut m) = self.msg.take() {
                    m.truncated = true;
                    done.push(m);
                }
            }
            return;
        }
        let frame = (self.idx / 2) as u32;
        self.idx += 1;
        // Past an uncorrectable word the 7-bit alpha stream is out of step: end the message there.
        let Some((w, n)) = correct(w) else {
            if let Some(mut m) = self.msg.take() {
                m.truncated = true;
                done.push(m);
            }
            return;
        };
        if w == IDLE {
            done.extend(self.msg.take());
        } else if w >> 31 == 0 {
            done.extend(self.msg.take());
            self.msg = Some(Msg {
                address: (w >> 13 & 0x3_FFFF) << 3 | frame,
                function: (w >> 11 & 3) as u8,
                data: Vec::new(),
                errors: n,
                truncated: false,
            });
        } else if let Some(m) = &mut self.msg {
            m.data.push(w >> 11 & 0xF_FFFF);
            m.errors += n;
        }
    }
}

struct PagerPlugin;

impl RxChannelPlugin for PagerPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "pager",
            name: "Pager (POCSAG/FLEX)",
            min_sample_rate: 48_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let s: Settings = serde_json::from_value(settings).unwrap_or_default();
        Ok(Box::new(Pager::new(s, input_rate)))
    }
}

struct Pager {
    settings: Settings,
    dec: Decimator,
    fm: FmDiscriminator,
    rx: Vec<Pocsag>,
    flex: flex::Flex,
    gsc: (Slicer, gsc::Gsc),
    iq: Vec<Complex32>,
    audio: Vec<f32>,
}

impl Pager {
    fn new(settings: Settings, input_rate: f64) -> Self {
        // ~24 kS/s keeps the whole signal (±4.5 kHz + 2400 baud).
        let factor = ((input_rate / 24_000.0).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        Self {
            settings,
            dec: Decimator::new(factor),
            fm: FmDiscriminator::new(rate, DEVIATION),
            rx: BAUDS.iter().map(|&b| Pocsag::new(rate, b)).collect(),
            flex: flex::Flex::new(rate),
            gsc: (Slicer::new(rate, gsc::BAUD), gsc::Gsc::default()),
            iq: Vec::new(),
            audio: Vec::new(),
        }
    }
}

impl RxChannel for Pager {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.iq.clear();
        self.dec.process(iq, &mut self.iq);
        self.audio.clear();
        self.fm.process(&self.iq, &mut self.audio);
        self.decode_audio(out);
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

impl Pager {
    /// Decodes `self.audio`: FM-demodulated samples at the channel rate.
    fn decode_audio(&mut self, out: &mut ChannelOutput) {
        let s = &self.settings;
        let mut done = Vec::new();
        for rx in self
            .rx
            .iter_mut()
            .filter(|r| s.baud.is_none_or(|b| b == r.baud))
        {
            for &a in &self.audio {
                if let Some(l) = rx.slicer.push(a) {
                    rx.bit(l < 0.0, s.inverted, &mut done);
                }
            }
            for m in done.drain(..) {
                if let Some(page) = page(m, rx.baud, s.show_tone_only, rx.slicer.dc * DEVIATION as f32) {
                    emit(out, &page);
                }
            }
        }
        if s.baud.is_none_or(|b| b == gsc::BAUD) {
            let (slicer, rx) = &mut self.gsc;
            for &a in &self.audio {
                // GSC sends a one on the higher frequency; its preamble tells the polarity.
                let Some(level) = slicer.push(a) else { continue };
                for mut page in rx.push(level > 0.0) {
                    if page.kind != "tone" || s.show_tone_only {
                        page.freq_hz = slicer.dc * DEVIATION as f32;
                        emit(out, &page);
                    }
                }
            }
        }
        if s.baud.is_none_or(|b| flex::BPS.contains(&b)) {
            for &a in &self.audio {
                for page in self.flex.push(a, s.inverted) {
                    if page.kind != "tone" || s.show_tone_only {
                        emit(out, &page);
                    }
                }
            }
        }
    }
}

/// A finished POCSAG message as a page; `None` for a tone-only page when those are not wanted.
fn page(m: Msg, baud: u32, show_tone_only: bool, freq_hz: f32) -> Option<Page> {
    let (kind, mut text) = if m.data.is_empty() && !m.truncated {
        ("tone", String::new())
    } else {
        guess(m.function, numeric(&m.data), alpha(&m.data))
    };
    if kind == "tone" && !show_tone_only {
        return None;
    }
    if m.truncated {
        text += TRUNCATED;
    }
    Some(Page {
        protocol: "POCSAG".into(),
        baud,
        address: m.address.into(),
        function: m.function,
        kind: kind.into(),
        text,
        errors_corrected: m.errors,
        freq_hz,
        phase: String::new(),
    })
}

/// POCSAG's protocol half on its own: bits at the baud rate (either polarity) to pages, for a
/// flowgraph that does the FM demodulation and the bit timing with its own blocks.
pub struct PocsagBits {
    rx: Pocsag,
    done: Vec<Msg>,
}

impl PocsagBits {
    pub fn new(baud: u32) -> Self {
        Self { rx: Pocsag::new(48_000.0, baud), done: Vec::new() }
    }

    /// One bit; the pages it finished.
    pub fn push(&mut self, bit: bool) -> Vec<Page> {
        self.rx.bit(bit, None, &mut self.done);
        let baud = self.rx.baud;
        self.done.drain(..).filter_map(|m| page(m, baud, true, 0.0)).collect()
    }
}

/// Appended to the text of a message cut short by an uncorrectable word or a lost batch sync.
const TRUNCATED: &str = " [...]";

fn emit(out: &mut ChannelOutput, page: &Page) {
    out.events.push(PluginEvent {
        source: 0,
        kind: "pager".into(),
        payload: serde_json::to_value(page).unwrap_or_default(),
    });
}

/// Transmitter side, for tests and the demo radio.
pub mod synth {
    use super::*;
    pub use crate::flex::synth::*;

    /// Codewords for one message, in order: address then data.
    pub fn message(capcode: u32, function: u32, text: &str, numeric: bool) -> Vec<u32> {
        let mut bits: Vec<u32> = Vec::new();
        if numeric {
            for c in text.bytes() {
                let v = NUMERIC.iter().position(|&n| n == c).unwrap() as u32;
                bits.extend((0..4).map(|k| v >> k & 1));
            }
        } else {
            for c in text.bytes() {
                bits.extend((0..7).map(|k| (c as u32) >> k & 1));
            }
        }
        // Pad: spaces for numeric (0xC LSB first = 0011), zeros for alpha.
        while !bits.len().is_multiple_of(20) {
            bits.push(if numeric {
                [0, 0, 1, 1][bits.len() % 4]
            } else {
                0
            });
        }
        let mut cws = vec![encode((capcode >> 3) << 2 | function)];
        cws.extend(
            bits.chunks(20)
                .map(|c| encode(1 << 20 | c.iter().fold(0, |a, &b| a << 1 | b))),
        );
        cws
    }

    /// Preamble + batches carrying the messages (each address in its frame), as bits.
    pub fn transmission(msgs: &[(u32, Vec<u32>)], errors: &dyn Fn(usize) -> u32) -> Vec<bool> {
        let mut words: Vec<u32> = Vec::new();
        let mut k = 0;
        for (capcode, cws) in msgs {
            while words.len() % 16 != (capcode & 7) as usize * 2 {
                words.push(IDLE);
            }
            for &c in cws {
                words.push(c ^ errors(k));
                k += 1;
            }
        }
        while !words.len().is_multiple_of(16) || words.len() < 32 {
            words.push(IDLE);
        }
        let mut bits: Vec<bool> = (0..576).map(|i| i % 2 == 0).collect();
        for (i, w) in words.iter().enumerate() {
            if i % 16 == 0 {
                bits.extend((0..32).rev().map(|b| SYNC >> b & 1 == 1));
            }
            bits.extend((0..32).rev().map(|b| w >> b & 1 == 1));
        }
        bits
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn bch_codewords_and_correction() {
        assert_eq!(syndrome(SYNC), 0);
        assert_eq!(syndrome(IDLE), 0);
        assert_eq!(encode(SYNC >> 11), SYNC);
        assert_eq!(encode(IDLE >> 11), IDLE);
        for (i, j) in [(0, 0), (0, 31), (5, 17), (30, 31), (1, 2)] {
            let bad = SYNC ^ (1 << i) ^ (1 << j);
            let want = if i == j { 0 } else { 2 };
            assert_eq!(correct(bad), Some((SYNC, want)), "{i} {j}");
        }
        assert_eq!(correct(SYNC ^ 1 << 3), Some((SYNC, 1)));
        assert_eq!(correct(SYNC ^ 0b111 << 4), None);
    }

    /// 2-FSK FM at 48 kS/s, ±4.5 kHz, high frequency = 0, with a carrier offset and noise.
    fn modulate(
        bits: &[bool],
        baud: f32,
        inverted: bool,
        offset: f32,
        noise: f32,
    ) -> Vec<Complex32> {
        let rate = 48_000.0;
        let (mut ph, mut t, mut x) = (0f32, 0f32, 0x1234_5678u32);
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        let freqs = std::iter::repeat_n(None, 10_000)
            .chain(bits.iter().flat_map(|&b| {
                t += rate / baud;
                let n = t as usize;
                t -= n as f32;
                std::iter::repeat_n(Some(b != inverted), n)
            }))
            .chain(std::iter::repeat_n(None, 10_000))
            .collect::<Vec<_>>();
        freqs
            .into_iter()
            .map(|b| {
                let f = match b {
                    Some(true) => -4_500.0,
                    Some(false) => 4_500.0,
                    None => 0.0,
                };
                ph = (ph + TAU * (f + offset) / rate) % TAU;
                // Sum of 4 uniforms ≈ Gaussian, std ≈ 0.577 × noise per component.
                let mut g = || (0..4).map(|_| rnd()).sum::<f32>() * noise;
                Complex32::from_polar(1.0, ph) + Complex32::new(g(), g())
            })
            .collect()
    }

    fn decode(iq: &[Complex32], settings: Value) -> Vec<Page> {
        let mut ch = PagerPlugin.create(settings, 48_000.0).unwrap();
        let mut out = ChannelOutput::default();
        for chunk in iq.chunks(4096) {
            ch.process(chunk, &mut out);
        }
        out.events
            .iter()
            .map(|e| serde_json::from_value(e.payload.clone()).unwrap())
            .collect()
    }

    const ALPHA: &str = "Fire alarm at Main St 12, unit 4 respond! ~{}";
    const DIGITS: &str = "0123456789 U-()112";

    fn run(baud: u32, inverted: bool, errors: &dyn Fn(usize) -> u32, noise: f32) -> Vec<Page> {
        let msgs = [
            (1_234_567, message(1_234_567, 3, ALPHA, false)),
            (8_001, message(8_001, 0, DIGITS, true)),
            (42, message(42, 1, "", false)),
        ];
        let bits = transmission(&msgs, errors);
        decode(
            &modulate(&bits, baud as f32, inverted, 600.0, noise),
            Value::Null,
        )
    }

    fn check(p: &[Page], baud: u32, errs: [u32; 2]) {
        assert_eq!(p.len(), 3, "{baud}: {p:?}");
        assert_eq!(
            (p[0].address, p[0].function, p[0].kind.as_str()),
            (1_234_567, 3, "alpha")
        );
        assert_eq!(p[0].text, ALPHA);
        assert_eq!(
            (p[1].address, p[1].function, p[1].kind.as_str()),
            (8_001, 0, "numeric")
        );
        assert_eq!(p[1].text, DIGITS);
        assert_eq!(
            (p[2].address, p[2].kind.as_str(), p[2].text.as_str()),
            (42, "tone", "")
        );
        assert_eq!([p[0].errors_corrected, p[1].errors_corrected], errs);
        for p in p {
            assert_eq!((p.protocol.as_str(), p.baud), ("POCSAG", baud));
            assert!((p.freq_hz - 600.0).abs() < 100.0, "{}", p.freq_hz);
        }
    }

    #[test]
    fn decodes_all_bauds_both_polarities() {
        for baud in BAUDS {
            for inverted in [false, true] {
                check(&run(baud, inverted, &|_| 0, 0.3), baud, [0, 0]);
            }
        }
    }

    #[test]
    fn corrects_one_and_two_bit_errors() {
        // Codeword k gets 1 error if k is even, 2 if odd.
        let errs = |k: usize| {
            let a = 1u32 << (k * 7 % 32);
            if k.is_multiple_of(2) {
                a
            } else {
                a | 1 << ((k * 7 + 13) % 32)
            }
        };
        // Alpha: 1 + 16 codewords, numeric: 1 + 4.
        let sum = |r: std::ops::Range<usize>| r.map(|k| errs(k).count_ones()).sum();
        for baud in BAUDS {
            check(
                &run(baud, false, &errs, 0.2),
                baud,
                [sum(0..17), sum(17..22)],
            );
        }
    }

    #[test]
    fn uncorrectable_word_ends_the_message_truncated() {
        // Codeword 5 (alpha data word 4) gets 3 bit errors: beyond the BCH's reach.
        let p = run(1200, false, &|k| if k == 5 { 0b111 << 3 } else { 0 }, 0.2);
        assert_eq!(p.len(), 3, "{p:?}");
        assert_eq!(p[0].kind, "alpha");
        // Data words 1–4 kept: 80 bits = 11 whole 7-bit characters.
        assert_eq!(p[0].text, format!("{}{TRUNCATED}", &ALPHA[..11]));
        assert_eq!(p[1].text, DIGITS, "the next message is untouched");
    }

    #[test]
    fn lost_batch_sync_ends_the_message_truncated() {
        // The alpha message starts at word 14 and runs into batch 2; that batch's sync word is
        // unreadable (8 bit errors), so its words are lost.
        let msgs = [
            (1_234_567, message(1_234_567, 3, ALPHA, false)),
            (8_001, message(8_001, 0, DIGITS, true)),
        ];
        let mut bits = transmission(&msgs, &|_| 0);
        let sync2 = 576 + 17 * 32;
        for b in &mut bits[sync2..sync2 + 8] {
            *b = !*b;
        }
        let p = decode(&modulate(&bits, 1200.0, false, 600.0, 0.2), Value::Null);
        assert_eq!(p.len(), 2, "{p:?}");
        // One data word kept: 20 bits = 2 whole 7-bit characters.
        assert_eq!(p[0].text, format!("{}{TRUNCATED}", &ALPHA[..2]));
        assert_eq!(p[1].text, DIGITS, "the next batch resyncs");
    }

    #[test]
    fn content_overrides_misused_function_bits() {
        let msgs = [
            (8_001, message(8_001, 3, "5551234", true)),
            (8_002, message(8_002, 0, ALPHA, false)),
            (8_003, message(8_003, 2, "Hi", false)),
        ];
        let p = decode(
            &modulate(&transmission(&msgs, &|_| 0), 1200.0, false, 0.0, 0.2),
            Value::Null,
        );
        let got: Vec<_> = p
            .iter()
            .map(|p| (p.kind.as_str(), p.text.as_str()))
            .collect();
        assert_eq!(
            got,
            [("numeric", "5551234"), ("alpha", ALPHA), ("alpha", "Hi")]
        );
    }

    #[test]
    fn settings_filter_baud_polarity_and_tone() {
        let msgs = [
            (8_001, message(8_001, 0, "123", true)),
            (42, message(42, 1, "", false)),
        ];
        let iq = modulate(&transmission(&msgs, &|_| 0), 1200.0, true, 0.0, 0.2);
        let p = decode(
            &iq,
            serde_json::json!({"inverted": true, "show_tone_only": false}),
        );
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!(p[0].text, "123");
        assert!(decode(&iq, serde_json::json!({"inverted": false})).is_empty());
        assert!(decode(&iq, serde_json::json!({"baud": 512})).is_empty());
    }

    /// A real recording: `RUSTSDR_PAGER_FILE` names a 16-bit mono WAV of FM-demodulated audio (as in
    /// multimon-ng's samples, converted from FLAC) or a headerless cf32 IQ file (as in SigMF) at
    /// `RUSTSDR_PAGER_RATE` (default 48000). Prints every page.
    /// `RUSTSDR_PAGER_FILE=x.wav cargo test --release -p sdr-ch-pager real_pager_recording -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_pager_recording() {
        let path = std::env::var("RUSTSDR_PAGER_FILE").expect("RUSTSDR_PAGER_FILE");
        let raw = std::fs::read(&path).unwrap();
        let mut out = ChannelOutput::default();
        if path.ends_with(".wav") {
            let rate = u32::from_le_bytes(raw[24..28].try_into().unwrap()) as f64;
            let data = raw.windows(4).position(|w| w == b"data").unwrap() + 8;
            let mut p = Pager::new(Settings::default(), rate);
            p.audio = raw[data..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 8192.0)
                .collect();
            p.decode_audio(&mut out);
        } else {
            let rate = std::env::var("RUSTSDR_PAGER_RATE").map_or(48_000.0, |v| v.parse().unwrap());
            let iq: Vec<Complex32> = raw
                .as_chunks::<8>()
                .0
                .iter()
                .map(|c| {
                    let f = |i: usize| f32::from_le_bytes(c[i..i + 4].try_into().unwrap());
                    Complex32::new(f(0), f(4))
                })
                .collect();
            let mut ch = PagerPlugin.create(Value::Null, rate).unwrap();
            for chunk in iq.chunks(4096) {
                ch.process(chunk, &mut out);
            }
        }
        for e in &out.events {
            let p: Page = serde_json::from_value(e.payload.clone()).unwrap();
            println!(
                "{} {} {} {} f{} {} {:?}",
                p.protocol, p.baud, p.phase, p.address, p.function, p.kind, p.text
            );
        }
        println!("{} pages", out.events.len());
        assert!(!out.events.is_empty());
    }

    #[test]
    fn gsc_over_the_air() {
        let bits = gsc::synth::page(3_333_335, Some((false, "CALL 555-1234")));
        let p = decode(&modulate(&bits, 600.0, false, 900.0, 0.3), serde_json::json!({"baud": 600}));
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!((p[0].protocol.as_str(), p[0].address, p[0].text.as_str()), ("GSC", 3_333_335, "CALL 555-1234"));
        // Other speeds leave it alone.
        assert!(decode(&modulate(&bits, 600.0, false, 0.0, 0.0), serde_json::json!({"baud": 1200})).is_empty());
    }

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&PagerPlugin);
    }
}
