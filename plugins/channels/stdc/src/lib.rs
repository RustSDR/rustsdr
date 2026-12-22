//! Inmarsat-C / STD-C **EGC** decoder (receive-only, broadcast only). L-band TDM carrier
//! (~1537–1545 MHz), BPSK at 1200 sym/s: AGC → matched filter → Costas carrier recovery →
//! Gardner symbol timing → unique-word frame sync → depermute / deinterleave / K=7 Viterbi /
//! descramble → 640 packet bytes → packet walk → EGC (SafetyNET + FleetNET) broadcast messages.
//!
//! Written clean-room from `docs/specs/stdc.md` and existing RustSDR code only. No GPL source read.
//!
//! HARD BOUNDARY (spec Scope, enforced in [`Assembler::frame`]): only EGC broadcast is surfaced.
//! Addressed / private LES store-and-forward traffic is walked for framing but never decoded into
//! content, and no individual-vessel position or identity is ever produced.
//!
//! Emits `stdc` events: `{type:"message", ...}` per EGC broadcast and `{type:"status", ...}` for
//! the C/N0 + lock indicator.

use num_complex::Complex32;
use sdr_core::{PluginEvent, Result};
use sdr_dsp::{Decimator, Fir};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde_json::{Value, json};
use std::collections::VecDeque;

pub mod egc;
pub mod frame;
pub mod synth;

use egc::{build, parse_header, Egc, Header};
use frame::*;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(StdcPlugin);
}

const SYMBOL_RATE: f64 = 1200.0;
/// Target working rate after decimation: ~8 samples per symbol.
const WORK_RATE: f64 = 9_600.0;
/// Costas loop constants (spec §2): alpha and beta = alpha²/4.
const ALPHA: f64 = 0.0065;
const BETA: f64 = ALPHA * ALPHA / 4.0;
/// UW Hamming tolerance over the 128 UW symbols (spec §3.1).
const UW_TOLERANCE: u32 = 30;
/// On noisy input the first offset within the tolerance can be a symbol early (spec §3.1), so after
/// the first match keep sliding this many symbols and decode the closest one.
const UW_SEARCH: usize = 4;

struct StdcPlugin;

impl RxChannelPlugin for StdcPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor {
            id: "stdc",
            name: "Inmarsat STD-C EGC (SafetyNET / FleetNET)",
            // ~2.5 kHz signal; 8 samples/symbol at 1200 sym/s is plenty.
            min_sample_rate: WORK_RATE,
        }
    }

    fn create(&self, _settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Stdc::new(input_rate)))
    }
}

/// Demodulator: IQ → hard symbol bits, with a lock/quality estimate (spec §2, §6).
///
/// The carrier NCO and the AGC are updated per sample, so the Costas feedback closes immediately
/// (no per-chunk loop delay). Timing is one strobe per symbol at `strobe`; the Gardner midpoint is
/// interpolated half a symbol earlier from a short history of de-rotated samples, which avoids the
/// mid/symbol strobe-parity ambiguity of a two-strobe accumulator.
struct Demod {
    dec: Decimator,
    fir: Fir,
    sps: f64,
    dec_out: Vec<Complex32>,
    // Costas carrier recovery (per-sample NCO).
    phase: f64,
    freq: f64,
    // Timing: history of de-rotated samples (hist[0] has index `base`), total count `n`, and the
    // absolute sample index of the next symbol strobe.
    hist: Vec<Complex32>,
    base: usize,
    n: usize,
    strobe: f64,
    prev_sym: Complex32,
    // AGC.
    pwr: f32,
    // Quality metrics.
    err_ema: f64,
    sig: f32,
    nse: f32,
}

impl Demod {
    fn new(input_rate: f64) -> Self {
        let factor = (input_rate / WORK_RATE).round().max(1.0) as usize;
        let rate = input_rate / factor as f64;
        let sps = rate / SYMBOL_RATE;
        Self {
            dec: Decimator::new(factor),
            // Matched filter: lowpass just past the BPSK main lobe (~1200 Hz).
            fir: Fir::lowpass(31, (1.4 * SYMBOL_RATE / rate).min(0.49)),
            sps,
            dec_out: Vec::new(),
            phase: 0.0,
            freq: 0.0,
            hist: Vec::new(),
            base: 0,
            n: 0,
            strobe: sps * 1.5, // first strobe once there is a half-symbol of history behind it
            prev_sym: Complex32::default(),
            pwr: 1e-6,
            err_ema: 1.0,
            sig: 0.0,
            nse: 1e-6,
        }
    }

    /// Linear interpolation of the de-rotated history at absolute sample index `pos`.
    fn at(&self, pos: f64) -> Complex32 {
        let k = pos - self.base as f64;
        let i = k.floor() as usize;
        let f = (k - i as f64) as f32;
        let a = self.hist.get(i).copied().unwrap_or_default();
        let b = self.hist.get(i + 1).copied().unwrap_or(a);
        a + (b - a) * f
    }

    /// Feed IQ; return the hard symbol bits recovered (polarity unresolved), plus whether a
    /// signal is present and whether the carrier loop looks locked.
    fn symbols(&mut self, input: &[Complex32]) -> (Vec<bool>, bool, bool) {
        self.dec_out.clear();
        self.dec.process(input, &mut self.dec_out);
        let mut dec = std::mem::take(&mut self.dec_out);
        self.fir.process(&mut dec);

        let half = self.sps / 2.0;
        let mut syms = Vec::new();
        for &x in &dec {
            // AGC.
            let p = x.norm_sqr();
            self.pwr = 0.999 * self.pwr + 0.001 * p;
            let g = if self.pwr > 1e-12 { 1.0 / self.pwr.sqrt() } else { 1.0 };
            // Carrier NCO (per sample): de-rotate by the current phase.
            let (sin, cos) = self.phase.sin_cos();
            let y = (x * g) * Complex32::new(cos as f32, -sin as f32);
            self.phase += self.freq;
            self.hist.push(y);
            self.n += 1;

            // Strobe once the symbol point and its half-symbol midpoint are both inside history.
            while self.strobe + 1.0 <= self.n as f64 && self.strobe - half - 1.0 >= self.base as f64 {
                let c = self.at(self.strobe);
                let mid = self.at(self.strobe - half);
                // Gardner timing error, then advance to the next symbol (first-order loop).
                let e_t = (mid.re * (c.re - self.prev_sym.re)) as f64;
                self.strobe += self.sps - 0.05 * e_t.clamp(-1.0, 1.0);
                self.prev_sym = c;
                // Costas (decision-directed, order 2): error = sign(I)·Q.
                let err = (c.re.signum() * c.im) as f64;
                self.phase += ALPHA * err;
                self.freq += BETA * err;
                // Bound the carrier frequency to a small residual (the signal is near-centred after
                // tuning): this keeps a disturbance — e.g. a dropped-sample gap from the real-time
                // host — from kicking the loop into a runaway it never recovers from, so it always
                // re-acquires and later frames still decode.
                self.freq = self.freq.clamp(-0.05, 0.05);
                self.err_ema = 0.99 * self.err_ema + 0.01 * err.abs();
                self.sig = 0.99 * self.sig + 0.01 * c.re.abs();
                self.nse = 0.99 * self.nse + 0.01 * c.im * c.im;
                syms.push(c.re < 0.0);
            }
            // Trim history, keeping enough behind the midpoint of the next strobe.
            let keep = self.sps.ceil() as usize + 6;
            if self.hist.len() > keep {
                let drop = self.hist.len() - keep;
                self.hist.drain(..drop);
                self.base += drop;
            }
        }
        self.dec_out = dec;
        self.dec_out.clear();
        let signal = self.pwr > 1e-4;
        let carrier = signal && self.err_ema < 0.2;
        (syms, signal, carrier)
    }

    /// (C/N0 dBHz, BER estimate) for the lock display (spec §6). Receiver-side estimates.
    ///
    /// shortcut: C/N0 is a rough symbol-SNR estimate (|I|² vs Q² variance) scaled by the symbol
    /// rate; BER is derived from the last UW Hamming distance. Neither is calibrated against a real
    /// link — good for a relative lock/quality indicator, not an absolute measurement.
    fn quality(&self, uw_dist: u32) -> (f64, f64) {
        let snr = (self.sig * self.sig / self.nse.max(1e-9)) as f64;
        let cn0 = if snr > 0.0 { 10.0 * (snr * SYMBOL_RATE).log10() } else { 0.0 };
        let ber = (uw_dist as f64 / UW_SYMS as f64).min(0.5);
        (cn0.clamp(0.0, 70.0), ber)
    }
}

/// Per-decode lock state (spec §6): searching → carrier lock → frame sync.
fn lock_state(signal: bool, carrier: bool, frame_recent: bool) -> &'static str {
    if frame_recent {
        "frame"
    } else if signal && carrier {
        "carrier"
    } else {
        "searching"
    }
}

/// A UW match: its distance, the frame symbols, and how many symbols ago it was found.
struct Match(u32, Vec<bool>, usize);

struct Stdc {
    demod: Demod,
    /// Ring of the most recent FRAME_SYMS hard symbol bits, for streaming UW correlation.
    ring: VecDeque<bool>,
    uw: [bool; UW_SYMS],
    samples_in: u64,
    input_rate: f64,
    frames: u64,
    last_frame_at: Option<f64>,
    last_uw: u32,
    state: &'static str,
    /// The closest UW match so far.
    best: Option<Match>,
    /// Symbols left before another UW match is looked for (until just before the next frame).
    holdoff: usize,
    /// Multiframe EGC reassembly state for this channel (spec §4.1.3), and the last frame number.
    asm: Assembler,
    fno: u16,
}

impl Stdc {
    fn new(input_rate: f64) -> Self {
        Self {
            demod: Demod::new(input_rate),
            ring: VecDeque::with_capacity(FRAME_SYMS + 1),
            uw: uw_bits(),
            samples_in: 0,
            input_rate,
            frames: 0,
            last_frame_at: None,
            last_uw: UW_SYMS as u32,
            state: "searching",
            best: None,
            holdoff: 0,
            asm: Assembler::default(),
            fno: 0,
        }
    }

    fn elapsed_s(&self) -> f64 {
        self.samples_in as f64 / self.input_rate
    }

    /// Push one symbol into the ring; when a full aligned frame's UW matches, decode it.
    fn push_symbol(&mut self, bit: bool, out: &mut ChannelOutput) {
        self.ring.push_back(bit);
        while self.ring.len() > FRAME_SYMS {
            self.ring.pop_front();
        }
        if let Some(b) = &mut self.best {
            b.2 += 1;
        }
        if self.holdoff > 0 {
            self.holdoff -= 1;
        } else if self.ring.len() >= FRAME_SYMS {
            let at = |p: usize| *self.ring.get(p).unwrap_or(&false);
            let d_norm = uw_distance(at, &self.uw, false);
            let d_inv = uw_distance(at, &self.uw, true);
            let (dist, invert) = if d_norm <= d_inv { (d_norm, false) } else { (d_inv, true) };
            if dist <= UW_TOLERANCE && self.best.as_ref().is_none_or(|b| dist < b.0) {
                // A closer match: keep it (resolving BPSK polarity).
                self.best = Some(Match(dist, self.ring.iter().map(|&b| b ^ invert).collect(), 0));
            }
        }
        if self.best.as_ref().is_none_or(|b| b.2 < UW_SEARCH) {
            return;
        }
        // The closest match in the search window.
        let Some(Match(dist, fsyms, _)) = self.best.take() else { return };
        self.check_gap(out);
        let bytes = decode_frame(&fsyms);
        // Look again just before the next frame (spec §3.1 flywheel).
        self.holdoff = FRAME_SYMS - 2 * UW_SEARCH;
        self.last_uw = dist;
        self.frames += 1;
        self.last_frame_at = Some(self.elapsed_s());
        self.fno = frame_no(&bytes);
        let (cn0, ber) = self.demod.quality(dist);
        let msgs = self.asm.frame(&bytes);
        self.emit_egc(out, msgs, cn0);
        self.emit_status(out, "frame", cn0, ber);
    }

    /// Frame-gap rule (spec §4.1.3, ours): no frame for over a frame period ends a pending
    /// multiframe packet.
    fn check_gap(&mut self, out: &mut ChannelOutput) {
        if self.asm.pending() && self.last_frame_at.is_some_and(|t| self.elapsed_s() - t > FRAME_GAP_S) {
            let msgs = self.asm.lost();
            let (cn0, _) = self.demod.quality(self.last_uw);
            self.emit_egc(out, msgs, cn0);
        }
    }

    fn emit_egc(&self, out: &mut ChannelOutput, msgs: Vec<Egc>, cn0: f64) {
        for e in msgs {
            let mut v = serde_json::to_value(&e).unwrap_or_default();
            if let Value::Object(ref mut m) = v {
                m.insert("type".into(), json!("message"));
                m.insert("frame_no".into(), json!(self.fno));
                m.insert("state".into(), json!("frame"));
                m.insert("cn0_dbhz".into(), json!(cn0));
                m.insert("les".into(), json!("NCS (ocean region)"));
            }
            out.events.push(PluginEvent { source: 0, kind: "stdc".into(), payload: v });
        }
    }

    fn emit_status(&self, out: &mut ChannelOutput, state: &str, cn0: f64, ber: f64) {
        let fpm = self.last_frame_at.map_or(0.0, |_| {
            let mins = self.elapsed_s() / 60.0;
            if mins > 0.0 { self.frames as f64 / mins } else { 0.0 }
        });
        out.events.push(PluginEvent {
            source: 0,
            kind: "stdc".into(),
            payload: json!({
                "type": "status",
                "state": state,
                "cn0_dbhz": cn0,
                "ber": ber,
                "uw_hamming": self.last_uw,
                "frames_min": fpm,
            }),
        });
    }
}

impl RxChannel for Stdc {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.samples_in += iq.len() as u64;
        let (syms, signal, carrier) = self.demod.symbols(iq);
        for bit in syms {
            self.push_symbol(bit, out);
        }
        self.check_gap(out);
        let frame_recent = self
            .last_frame_at
            .is_some_and(|t| self.elapsed_s() - t < 20.0);
        let new_state = lock_state(signal, carrier, frame_recent);
        if new_state != self.state {
            self.state = new_state;
            let (cn0, ber) = self.demod.quality(self.last_uw);
            self.emit_status(out, new_state, cn0, ber);
        }
    }

    fn settings(&self) -> Value {
        json!({})
    }

    fn set_settings(&mut self, _settings: Value) -> Result<()> {
        Ok(())
    }
}

/// Frame numbers count 8.64 s frames from 00:00 UTC and wrap here (spec §3.5).
const FRAMES_PER_DAY: u16 = 10_000;
/// Frame-gap rule (spec §4.1.3): no frame for longer than this (one frame period plus slack) means
/// a frame was lost.
const FRAME_GAP_S: f64 = 1.5 * FRAME_SYMS as f64 / SYMBOL_RATE;

/// A message whose last part still has the continuation flag set never got its rest.
fn flush((ph, acc, cont): (Header, Vec<u8>, bool)) -> Egc {
    Egc { truncated: cont, ..build(&ph, &acc) }
}

/// A pending 0xBD/0xBE inner packet (spec §4.1.3): the M-byte buffer, the bytes filled so far, the
/// BD frame's number, and whether a later frame has been walked since.
struct Multi {
    buf: Vec<u8>,
    fill: usize,
    fno: Option<u16>,
    aged: bool,
}

/// EGC state of one channel across frames: the one pending multiframe packet, and a B1/B2 message
/// still open when a frame ended (it can only go on in that pending packet).
#[derive(Default)]
pub struct Assembler {
    multi: Option<Multi>,
    open: Option<(Header, Vec<u8>, bool)>,
}

impl Assembler {
    /// Walk one 640-byte frame and surface EGC broadcasts only (spec Scope, HARD BOUNDARY). B1/B2
    /// double headers are joined by message id; an EGC split over 0xBD/0xBE is reassembled (spec
    /// §4.1); addressed descriptors are walked and dropped.
    pub fn frame(&mut self, bytes: &[u8]) -> Vec<Egc> {
        let pkts = walk(bytes);
        let mut msgs = Vec::new();
        // Frame numbers run 0..9999 (spec §3.5); anything above is unknown, as with no 0x7D.
        let fno = pkts.iter().find(|p| p.ok && p.desc == 0x7D).map(|p| frame_no(p.body)).filter(|&n| n < FRAMES_PER_DAY);
        // Frame-gap rule (a): the frame after the BD's must carry the next frame number.
        if let Some((Some(a), Some(b))) = self.multi.as_ref().map(|m| (m.fno, fno))
            && b as u32 != (a as u32 + 1) % FRAMES_PER_DAY as u32
        {
            self.time_out(&mut msgs);
        }
        for pkt in pkts {
            let b = pkt.body;
            // ONLY EGC double-header packets are decoded into content. Everything else — including
            // addressed/private traffic (0xA3 poll, 0xAA message, 0xA8 confirmation, …) — is walked
            // for framing and never surfaced; 0xBD/0xBE only carry an EGC across frames.
            match pkt.desc {
                0xB1 | 0xB2 if pkt.ok => self.egc(b, false, &mut msgs),
                0xBD => {
                    // A new start replaces the pending packet; a failed one or a non-EGC inner
                    // packet (e.g. 0xAA) leaves nothing pending, so its BEs are orphans.
                    self.multi = None;
                    if !pkt.ok || b.len() < 6 || !matches!(b[2], 0xB1 | 0xB2) {
                        continue;
                    }
                    let (m, f) = (b[3] as usize + 2, b.len() - 4);
                    if f > m - 2 {
                        continue;
                    }
                    let mut buf = vec![0; m];
                    buf[..f].copy_from_slice(&b[2..b.len() - 2]);
                    self.multi = Some(Multi { buf, fill: f, fno, aged: false });
                }
                0xBE => {
                    // Orphan, failed check or overflow: the BE and anything pending are dropped.
                    let Some(mut m) = self.multi.take() else { continue };
                    let piece = b.get(2..b.len().saturating_sub(2)).unwrap_or_default();
                    if !pkt.ok || m.fill + piece.len() > m.buf.len() - 2 {
                        continue;
                    }
                    m.buf[m.fill..m.fill + piece.len()].copy_from_slice(piece);
                    m.fill += piece.len();
                    self.multi = Some(m);
                }
                _ => {}
            }
            // Complete at M − 2 bytes: the untransmitted inner check value stays 00 00, which the
            // check accepts, and the packet decodes like any fresh EGC packet.
            if let Some(m) = self.multi.take_if(|m| m.fill == m.buf.len() - 2) {
                self.egc(&m.buf, false, &mut msgs);
            }
        }
        // Frame-gap rule (b): a BD outlives the walk of one more frame, no longer.
        if self.multi.as_ref().is_some_and(|m| m.aged) {
            self.time_out(&mut msgs);
        } else if let Some(m) = &mut self.multi {
            m.aged = true;
        }
        if self.multi.is_none()
            && let Some(p) = self.open.take()
        {
            msgs.push(flush(p));
        }
        msgs
    }

    /// Whether a multiframe packet is waiting for its rest.
    pub fn pending(&self) -> bool {
        self.multi.is_some()
    }

    /// No frame within one frame period (frame-gap rule (a)): end what is pending.
    pub fn lost(&mut self) -> Vec<Egc> {
        let mut msgs = Vec::new();
        self.time_out(&mut msgs);
        msgs
    }

    /// The pending packet never completed: surface the part received, marked truncated, with any
    /// B1/B2 message it was continuing.
    fn time_out(&mut self, msgs: &mut Vec<Egc>) {
        let Some(Multi { mut buf, fill, .. }) = self.multi.take() else { return };
        buf.truncate(fill);
        buf.extend([0, 0]);
        self.egc(&buf, true, msgs);
        if let Some(p) = self.open.take() {
            msgs.push(flush(p));
        }
    }

    /// Join one B1/B2 packet into the open message by id; `cut` marks a part whose rest is lost.
    fn egc(&mut self, body: &[u8], cut: bool, msgs: &mut Vec<Egc>) {
        let Some(h) = parse_header(body) else { return };
        let text = h.text_bytes.clone();
        let (id, cont) = (h.message_id, h.continuation || cut);
        match self.open.take() {
            Some((ph, mut acc, _)) if ph.message_id == id => {
                acc.extend_from_slice(&text);
                self.open = Some((ph, acc, cont));
            }
            Some(p) => {
                msgs.push(flush(p));
                self.open = Some((h, text, cont));
            }
            None => self.open = Some((h, text, cont)),
        }
        if !cont
            && let Some(p) = self.open.take()
        {
            msgs.push(flush(p));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conformance() {
        sdr_plugin_api::test_rx_channel(&StdcPlugin);
    }

    #[test]
    fn egc_boundary_drops_addressed_traffic() {
        // A frame with an addressed Message (0xAA) and an EGC (0xB1): only the EGC is surfaced.
        let addressed = {
            // 0xAA medium packet carrying what looks like vessel text — must never be decoded.
            let mut p = vec![0xAA, 0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
            p.extend_from_slice(b"PRIVATE VESSEL POSITION");
            p.extend_from_slice(&[0, 0]); // check value "not computed": the packet walks cleanly
            p[1] = (p.len() - 2) as u8;
            p
        };
        let b1 = synth::egc_packet(
            0xB1, 0x31, 1, false, 9, 1, &[1, 0, 0, 0], b"PUBLIC NAVAREA WARNING", true,
        );
        let bytes = synth::frame_bytes(42, &[addressed, b1]);
        let msgs = Assembler::default().frame(&bytes);
        assert_eq!(msgs.len(), 1, "exactly one EGC surfaced");
        assert_eq!(msgs[0].text, "PUBLIC NAVAREA WARNING");
        assert!(
            !msgs.iter().any(|m| m.text.contains("VESSEL")),
            "addressed traffic must never be surfaced"
        );
    }

    #[test]
    fn b1_b2_double_header_joins() {
        let bytes = synth::demo_frame_bytes(7);
        let msgs = Assembler::default().frame(&bytes);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].text, "NAVAREA I 001/26 NORTH SEA GALE WARNING");
        assert_eq!(msgs[0].service_code, 0x31);
        assert!(!msgs[0].truncated);
    }

    #[test]
    fn corrupted_packet_is_dropped_and_open_message_is_truncated() {
        let good = synth::egc_packet(0xB1, 0x31, 1, true, 5, 1, &[1, 0, 0, 0], b"PART ONE", true);
        let mut bad = synth::egc_packet(0xB2, 0x31, 1, false, 5, 2, &[1, 0, 0, 0], b"PART TWO", true);
        bad[12] ^= 0x01; // one flipped text bit: the check value no longer matches
        let msgs = Assembler::default().frame(&synth::frame_bytes(1, &[good, bad]));
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].text, "PART ONE");
        assert!(msgs[0].truncated, "part 1 says more follows, but part 2 never arrived");
    }

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|h| u8::from_str_radix(h, 16).unwrap()).collect()
    }

    /// Frames given as (frame number, packets) through one channel's assembler.
    fn run(frames: &[(u16, Vec<Vec<u8>>)]) -> Vec<Egc> {
        let mut a = Assembler::default();
        frames.iter().flat_map(|(n, f)| a.frame(&synth::frame_bytes(*n, f))).collect()
    }

    // Spec §4.1.5: the inner packet as reassembled, and its BD + BE and BD + BE + BE wire bytes.
    const INNER: &str = "B1 17 31 21 12 34 01 00 00 01 00 00 48 45 4C 4C 4F 20 57 4F 52 4C 44 00 00";
    const BD: &str = "BD 0C B1 17 31 21 12 34 01 00 00 01 D8 FD";
    const BE: &str = "BE 0F 00 00 48 45 4C 4C 4F 20 57 4F 52 4C 44 A3 74";
    const BE1: &str = "BE 0A 00 00 48 45 4C 4C 4F 20 03 A1";
    const BE2: &str = "BE 07 57 4F 52 4C 44 96 1D";

    fn is_hello(msgs: &[Egc]) -> bool {
        matches!(msgs, [m] if (m.service_code, m.priority.as_str(), m.message_id, m.navarea, m.text.as_str(), m.truncated)
            == (0x31, "Safety", 0x1234, Some(1), "HELLO WORLD", false))
    }

    #[test]
    fn multiframe_spec_vectors() {
        let inner = hex(INNER);
        assert_eq!(synth::multiframe(&inner, &[10]), [hex(BD), hex(BE)]);
        assert_eq!(synth::multiframe(&inner, &[10, 8]), [hex(BD), hex(BE1), hex(BE2)]);
        // (a) BD + one BE: in one frame, and across two.
        assert!(is_hello(&run(&[(10, vec![hex(BD), hex(BE)])])));
        let mut a = Assembler::default();
        assert!(a.frame(&synth::frame_bytes(10, &[hex(BD)])).is_empty());
        assert!(is_hello(&a.frame(&synth::frame_bytes(11, &[hex(BE)]))));
        // (b) BD + two BEs (the "keep pending" rule), the last one in the next frame.
        assert!(is_hello(&run(&[(10, vec![hex(BD), hex(BE1)]), (11, vec![hex(BE2)])])));
    }

    #[test]
    fn multiframe_negative_cases() {
        let parts = [hex(BD), hex(BE1), hex(BE2)];
        // Any flipped byte fails that wrapper's check: nothing is output.
        for w in 0..parts.len() {
            for k in 0..parts[w].len() {
                let mut p = parts.to_vec();
                p[w][k] ^= 0x01;
                assert!(run(&[(10, p)]).is_empty(), "wrapper {w} byte {k}");
            }
        }
        // No BD: both BEs are orphans.
        assert!(run(&[(10, parts[1..].to_vec())]).is_empty());
        // Inner 0xAA (addressed) inside BD, check value fixed: nothing stored, the BEs are orphans.
        let mut aa = hex(BD);
        aa[2] = 0xAA;
        let n = aa.len();
        [aa[n - 2], aa[n - 1]] = checksum(&aa);
        assert!(run(&[(10, vec![aa, hex(BE1), hex(BE2)])]).is_empty());
        // Overflow: a BE one byte longer than the inner packet has room for.
        let mut long = hex(INNER);
        long.push(0x21);
        assert!(run(&[(10, synth::multiframe(&long, &[10]))]).is_empty());
    }

    /// The frame-gap rule (spec §4.1.3): a BD whose rest does not come in the next frame times out,
    /// and only then is its part shown, marked truncated; a late BE is an orphan.
    #[test]
    fn multiframe_times_out() {
        let text: String = (0..25).map(|i| format!("PART {i:02} ")).collect();
        let inner = synth::egc_packet(0xB2, 0x31, 2, false, 77, 2, &[0, 1, 0, 0], text.as_bytes(), true);
        let parts = synth::multiframe(&inner, &[100]);
        let first = &text[..100 - 12];
        let cut = |msgs: &[Egc]| matches!(msgs, [m] if m.truncated && m.text == first.trim_end());
        // A lost frame by number (12 is not 10 + 1).
        assert!(cut(&run(&[(10, vec![parts[0].clone()]), (12, vec![parts[1].clone()])])));
        // The frame after the BD's walked without the BE.
        assert!(cut(&run(&[(10, vec![parts[0].clone()]), (11, vec![]), (12, vec![parts[1].clone()])])));
        // No frame within a frame period.
        let mut a = Assembler::default();
        assert!(a.frame(&synth::frame_bytes(10, &[parts[0].clone()])).is_empty() && a.pending());
        assert!(cut(&a.lost()));
        // Day wrap: 9999 → 0 is the next frame.
        let joined = run(&[(9999, vec![parts[0].clone()]), (0, vec![parts[1].clone()])]);
        assert!(matches!(&joined[..], [m] if !m.truncated && m.text == text.trim_end()));
        // A number out of range (0xFFFF) is unknown, not a gap, and must not overflow.
        let joined = run(&[(0xFFFF, vec![parts[0].clone()]), (0, vec![parts[1].clone()])]);
        assert!(matches!(&joined[..], [m] if !m.truncated && m.text == text.trim_end()));
        let joined = run(&[(9999, vec![parts[0].clone()]), (0xFFFF, vec![parts[1].clone()])]);
        assert!(matches!(&joined[..], [m] if !m.truncated && m.text == text.trim_end()));
    }

    /// Full IQ → EGC message path on synthetic frames (the only gate available without a capture).
    #[test]
    fn end_to_end_iq_decodes_egc() {
        let rate = WORK_RATE; // 8 samples/symbol, no host decimation needed
        let sps = (rate / SYMBOL_RATE).round() as usize;
        // Three frames of continuous BPSK, so one fully-aligned frame is buffered regardless of
        // start phase. A small residual carrier offset (what is left after coarse placement) lets
        // the Costas loop show it tracks; the UW resolves the BPSK polarity.
        let mut bits = Vec::new();
        for fno in 0..3u16 {
            bits.extend(synth::encode_frame(&synth::demo_frame_bytes(100 + fno)));
        }
        let mut iq = synth::bpsk_iq(&bits, rate, sps, 5.0);
        // Light noise.
        let mut x = 0x1234_5678u32;
        for s in &mut iq {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let n = (x as f32 / u32::MAX as f32 - 0.5) * 0.1;
            *s += Complex32::new(n, -n);
        }
        let mut ch = StdcPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for chunk in iq.chunks(4096) {
            ch.process(chunk, &mut out);
        }
        let msg = out
            .events
            .iter()
            .find(|e| e.payload["type"] == "message")
            .expect("an EGC message was decoded from synthetic IQ");
        assert!(
            msg.payload["text"]
                .as_str()
                .unwrap_or("")
                .contains("NORTH SEA GALE WARNING"),
            "decoded text: {:?}",
            msg.payload["text"]
        );
        assert_eq!(msg.payload["service_code"], 0x31);
    }

    /// A long EGC split over 0xBD/0xBE across two frames: IQ → one reassembled message.
    #[test]
    fn end_to_end_multiframe_egc() {
        let rate = WORK_RATE;
        let sps = (rate / SYMBOL_RATE).round() as usize;
        let text: String = (0..25).map(|i| format!("PART {i:02} ")).collect();
        let inner = synth::egc_packet(0xB1, 0x31, 1, false, 42, 1, &[0, 1, 0, 0], text.as_bytes(), true);
        let parts = synth::multiframe(&inner, &[120]);
        // Frame 9 may be lost to start-up; frame 12 lets frame 11 finish.
        let mut bits = Vec::new();
        for (n, p) in [(9, vec![]), (10, vec![parts[0].clone()]), (11, vec![parts[1].clone()]), (12, vec![])] {
            bits.extend(synth::encode_frame(&synth::frame_bytes(n, &p)));
        }
        let mut ch = StdcPlugin.create(Value::Null, rate).unwrap();
        let mut out = ChannelOutput::default();
        for chunk in synth::bpsk_iq(&bits, rate, sps, 5.0).chunks(4096) {
            ch.process(chunk, &mut out);
        }
        let msgs: Vec<_> = out.events.iter().filter(|e| e.payload["type"] == "message").collect();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].payload["text"], text.trim_end());
        assert_eq!(msgs[0].payload["frame_no"], 11);
        assert_eq!(msgs[0].payload["truncated"], false);
    }

    /// The modelled UW repeats every half frame, so a frame rotated by half matches it too: from
    /// any start in a looping frame the aligned one must still be the one decoded.
    #[test]
    fn decodes_from_any_start_in_the_frame() {
        let rate = WORK_RATE;
        let one = synth::demo_frame_iq(rate, 1);
        let bad: Vec<usize> = (0..18)
            .filter(|k| {
                let start = k * one.len() / 18;
                let iq: Vec<Complex32> = (0..one.len() * 3).map(|i| one[(start + i) % one.len()]).collect();
                let mut ch = StdcPlugin.create(Value::Null, rate).unwrap();
                let mut out = ChannelOutput::default();
                for chunk in iq.chunks(4096) {
                    ch.process(chunk, &mut out);
                }
                !out.events.iter().any(|e| e.payload["text"] == "NAVAREA I 001/26 NORTH SEA GALE WARNING")
            })
            .collect();
        assert!(bad.is_empty(), "no message from starts {bad:?} (eighteenths of the frame)");
    }

    /// An off-air TDM capture, 16-bit stereo IQ WAV centred on the carrier:
    /// `RUSTSDR_STDC_WAV=path RUSTSDR_STDC_FRAME=5987 cargo test -p sdr-ch-stdc real_stdc_recording
    /// -- --ignored --nocapture` (testdata/golden.sh): a frame with that number must be read.
    #[test]
    #[ignore]
    fn real_stdc_recording() {
        let wav = std::fs::read(std::env::var("RUSTSDR_STDC_WAV").expect("RUSTSDR_STDC_WAV")).unwrap();
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as f64;
        let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
        let iq: Vec<Complex32> = data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| Complex32::new(i16::from_le_bytes([c[0], c[1]]) as f32, i16::from_le_bytes([c[2], c[3]]) as f32) / 32768.0)
            .collect();
        let mut ch = Stdc::new(rate);
        let mut out = ChannelOutput::default();
        let mut fnos = Vec::new();
        for c in iq.chunks(4096) {
            let n = ch.frames;
            ch.process(c, &mut out);
            if ch.frames > n {
                fnos.push(ch.fno);
            }
        }
        for e in &out.events {
            println!("{}", e.payload);
        }
        println!("frame numbers {fnos:?}");
        assert!(!fnos.is_empty(), "no frame");
        if let Ok(want) = std::env::var("RUSTSDR_STDC_FRAME") {
            assert!(fnos.contains(&want.parse().unwrap()), "no frame {want}: {fnos:?}");
        }
    }
}
