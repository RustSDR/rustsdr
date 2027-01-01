//! Transmit blocks (TRANSMISSION.md): Transmit signal (the Transmit tab's encoders and modulators,
//! `sdr_txmodes::parse`), AM and FM modulators, and Radio sink. No block can open a radio: in a
//! graph run on a receiver Radio sink drops what reaches it. Only [`TxGraph`] reads what reaches
//! the sink, and only the Transmit tab uses it, handing [`TxGraph::fill`] to the engine's transmit
//! gate (`sdr_session::transmit`): the protected bands, the band plan and licence, the power cap,
//! the duty cycle, Enable and Send, the timeout, Stop and the log, as for every other signal.

use crate::blocks::Block;
use crate::stream::Pace;
use crate::{BlockSpec, Buf, Flow, Graph};
use num_complex::Complex32;
use sdr_core::PluginEvent;
use sdr_plugin_api::ChannelOutput;
use sdr_txmodes::{Generator, Refused, Signal};
use serde_json::json;
use std::collections::VecDeque;
use std::f64::consts::TAU;

type Made = Result<(Box<dyn Block>, f64), String>;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let n = |k: &str| spec.num(k);
    let level = n("level").clamp(0.0, 1.0) as f32;
    Ok(match spec.kind.as_str() {
        "tx_signal" => {
            let to = n("rate_hz").max(1.0);
            let generator = Generator::new(signal(spec)?, to, level).map_err(|e| format!("{}: {e}", spec.id))?;
            (Box::new(TxSignal { pace: Pace::new(rate, to), generator }), to)
        }
        "am_mod" => (Box::new(AmMod { depth: n("depth").clamp(0.0, 1.0) as f32, level }), rate),
        "fm_mod" => (Box::new(FmMod { step: TAU * n("deviation_hz") / rate, phase: 0.0, level }), rate),
        "radio_sink" => (Box::new(RadioSink { id: spec.id.clone(), told: false }), rate),
        k => return Err(format!("{}: unknown block kind \"{k}\"", spec.id)),
    })
}

/// A Transmit signal block's signal, built from its text (files are read here).
fn signal(spec: &BlockSpec) -> Result<Signal, String> {
    sdr_txmodes::parse(spec.text("signal").trim()).map_err(|e| format!("{}: {e}", spec.id))
}

struct TxSignal {
    pace: Pace,
    generator: Generator,
}
impl Block for TxSignal {
    fn work(&mut self, iq: &[Complex32], _: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let out = &mut outs[0].c;
        out.resize(self.pace.take(iq.len()), Complex32::default());
        // Silence once a message has ended.
        let n = self.generator.fill(out);
        out[n..].fill(Complex32::default());
    }
}

/// AM as the Transmit tab sends it: a carrier at half the level, the audio (±1) swinging it by `depth`.
struct AmMod {
    depth: f32,
    level: f32,
}
impl Block for AmMod {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend(ins[0].r.iter().map(|x| Complex32::new(self.level * 0.5 * (1.0 + self.depth * x.clamp(-1.0, 1.0)), 0.0)));
    }
}

/// FM: ±1 swings the carrier `step` radians a sample.
struct FmMod {
    step: f64,
    phase: f64,
    level: f32,
}
impl Block for FmMod {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend(ins[0].r.iter().map(|x| {
            self.phase = (self.phase + self.step * x.clamp(-1.0, 1.0) as f64) % TAU;
            Complex32::from_polar(self.level, self.phase as f32)
        }));
    }
}

/// On a receiver it sends nothing: it says so once in Text out.
struct RadioSink {
    id: String,
    told: bool,
}
impl Block for RadioSink {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        if !self.told && !ins[0].c.is_empty() {
            self.told = true;
            let text = "not transmitted: a graph is sent only from the Transmit tab (Send graph…), after Enable transmit, the gate and a click on Send";
            out.events.push(PluginEvent { source: 0, kind: "flow_text".into(), payload: json!({ "block": self.id, "text": text }) });
        }
    }
}

/// A graph ending in one Radio sink, run to feed a transmission at `rate`: what reaches the sink,
/// how wide it is and how long. It has no radio of its own; [`TxGraph::fill`] is the sample source
/// the transmit gate pulls from.
pub struct TxGraph {
    flow: Flow,
    /// The node and output port feeding the sink.
    feed: (usize, usize),
    queue: VecDeque<Complex32>,
    /// Empty IQ that paces the sources, as a receiver's would.
    pace: Vec<Complex32>,
    /// The signal lies within the centre ± half this, Hz: a Transmit signal straight into the sink
    /// knows its own width; any other graph counts the whole sample rate.
    pub width_hz: f64,
    /// A message's own length, s; `None` for a graph that runs on (then the transmit length counts).
    pub seconds: Option<f64>,
    /// The over-the-air modes that may not send it: those that refuse any Transmit signal in it.
    pub refused: Refused,
}

impl TxGraph {
    pub fn new(graph: Graph, rate: f64) -> Result<Self, String> {
        let flow = Flow::new(graph, rate)?;
        let kind = |n: usize| flow.flat.blocks[flow.order[n]].kind.as_str();
        if let Some(n) = (0..flow.nodes.len()).find(|&n| kind(n) == "iq_in") {
            return Err(format!("{}: Receiver IQ has nothing while the HackRF sends (it cannot receive then); start with Transmit signal, Signal source, Noise source or File source", flow.flat.blocks[flow.order[n]].id));
        }
        let sinks: Vec<usize> = (0..flow.nodes.len()).filter(|&n| kind(n) == "radio_sink").collect();
        let [sink] = sinks[..] else { return Err("a graph to transmit needs a Radio sink: add one from the Transmit group and wire the signal into it".into()) };
        let feed = flow.nodes[sink].inputs[0];
        let at = flow.nodes[feed.0].out_rate;
        if (at - rate).abs() > 0.5 {
            let id = &flow.flat.blocks[flow.order[sink]].id;
            return Err(format!("{id}: the signal reaches it at {at} S/s; set the transmit sample rate to that, or resample the signal to {rate} S/s"));
        }
        let src = &flow.flat.blocks[flow.order[feed.0]];
        let (width_hz, seconds) = match src.kind.as_str() {
            "tx_signal" => {
                let s = signal(src)?;
                (2.0 * s.half_width_hz(rate), s.duration_s())
            }
            _ => (rate, None),
        };
        let refused = flow.flat.blocks.iter().filter(|b| b.kind == "tx_signal").filter_map(|b| signal(b).ok()).fold(Refused::default(), |r, s| r.or(s.refused()));
        Ok(Self { flow, feed, queue: VecDeque::new(), pace: Vec::new(), width_hz, seconds, refused })
    }

    /// Fills `out` with what reaches the sink (each of I and Q held to ±1) and returns how many
    /// samples it wrote: fewer only when the graph gives no more.
    pub fn fill(&mut self, out: &mut [Complex32]) -> usize {
        let mut idle = 0;
        // A graph that stays empty for a few runs has ended (or never starts).
        while self.queue.len() < out.len() && idle < 8 {
            self.pace.resize(out.len(), Complex32::default());
            self.flow.process(&self.pace, &mut ChannelOutput::default());
            let got = &self.flow.nodes[self.feed.0].outs[self.feed.1].c;
            idle = if got.is_empty() { idle + 1 } else { 0 };
            self.queue.extend(got.iter().map(|s| Complex32::new(s.re.clamp(-1.0, 1.0), s.im.clamp(-1.0, 1.0))));
        }
        let n = out.len().min(self.queue.len());
        for (o, s) in out.iter_mut().zip(self.queue.drain(..n)) {
            *o = s;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_core::DeviceInfo;
    use sdr_plugin_api::{RxChannelPlugin, TxDevice, TxSettings};
    use sdr_session::transmit::{Mode, Plan, Transmitter};
    use std::sync::{Arc, Mutex};

    /// A radio that keeps what it is sent.
    struct FakeRadio {
        info: DeviceInfo,
        got: Arc<Mutex<Vec<Complex32>>>,
    }
    impl TxDevice for FakeRadio {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn start(&mut self, _: &TxSettings) -> sdr_core::Result<()> {
            Ok(())
        }
        fn write(&mut self, iq: &[Complex32]) -> sdr_core::Result<()> {
            self.got.lock().unwrap().extend_from_slice(iq);
            Ok(())
        }
        fn stop(&mut self) -> sdr_core::Result<()> {
            Ok(())
        }
    }

    const RATE: f64 = 2e6;

    /// Transmit signal `signal` straight into Radio sink.
    fn tx(signal: &str) -> Graph {
        serde_json::from_value(json!({
            "blocks": [
                { "id": "sig", "kind": "tx_signal", "params": { "signal": signal } },
                { "id": "tx", "kind": "radio_sink" },
            ],
            "edges": [["sig", 0, "tx", 0]]
        }))
        .unwrap()
    }

    /// Sends `graph` at `freq_hz` through the gate as the Transmit tab does (`clicked`: Send was
    /// clicked); what the fake radio got, or why not.
    fn send(graph: Graph, freq_hz: f64, mode: Option<Mode>, clicked: bool) -> Result<Vec<Complex32>, String> {
        let mut gate = Transmitter::new();
        gate.enable(mode);
        let mut g = TxGraph::new(graph, RATE)?;
        let plan = Plan { freq_hz, rate: RATE, width_hz: g.width_hz, gain_db: 0, amp: false, seconds: g.seconds.unwrap_or(0.05), refused: g.refused };
        let got = Arc::new(Mutex::new(Vec::new()));
        let radio = FakeRadio { info: DeviceInfo { driver: "fake".into(), id: String::new(), label: String::new() }, got: got.clone() };
        if clicked {
            gate.transmit(&plan, || Ok(Box::new(radio) as Box<dyn TxDevice>), &mut |b| g.fill(b))?;
        }
        Ok(std::mem::take(&mut *got.lock().unwrap()))
    }

    #[test]
    fn sink_refuses_a_protected_band_in_every_mode() {
        for mode in [Mode::Conducted, Mode::Srd { antenna_dbi: 0.0 }, Mode::Amateur { callsign: "OZ1ABC".into() }] {
            let e = send(tx("carrier"), 121.5e6, Some(mode), true).unwrap_err();
            assert!(e.contains("never transmitted"), "{e}");
        }
        // A graph the sink cannot know the width of counts the whole sample rate: 2 MHz around
        // 107 MHz reaches into the air band.
        let wide: Graph = serde_json::from_value(json!({
            "blocks": [
                { "id": "tone", "kind": "signal_source", "params": { "rate_hz": RATE, "freq_hz": 1000 } },
                { "id": "tx", "kind": "radio_sink" },
            ],
            "edges": [["tone", 0, "tx", 0]]
        }))
        .unwrap();
        assert_eq!(TxGraph::new(wide.clone(), RATE).unwrap().width_hz, RATE);
        assert!(send(wide, 107.5e6, Some(Mode::Conducted), true).unwrap_err().contains("aviation"));
    }

    /// A broadcast test signal in a graph keeps its rule: conducted mode only.
    #[test]
    fn sink_sends_a_broadcast_test_signal_only_conducted() {
        const WIDE: f64 = 4e6;
        let dab: Graph = serde_json::from_value(json!({
            "blocks": [
                { "id": "sig", "kind": "tx_signal", "params": { "signal": "dab", "rate_hz": WIDE } },
                { "id": "tx", "kind": "radio_sink" },
            ],
            "edges": [["sig", 0, "tx", 0]]
        }))
        .unwrap();
        let g = TxGraph::new(dab, WIDE).unwrap();
        assert!(g.refused == Refused::CONDUCTED_ONLY && TxGraph::new(tx("carrier"), RATE).unwrap().refused == Refused::default());
        let plan = Plan { freq_hz: 433.92e6, rate: WIDE, width_hz: g.width_hz, gain_db: 0, amp: false, seconds: 0.1, refused: g.refused };
        let mut gate = Transmitter::new();
        gate.enable(Some(Mode::Srd { antenna_dbi: 0.0 }));
        assert!(gate.check(&plan).unwrap_err().contains("conducted"));
        gate.enable(Some(Mode::Conducted));
        assert!(gate.check(&plan).is_ok());
    }

    #[test]
    fn sink_refuses_an_amateur_frequency_without_the_licence() {
        let e = send(tx("carrier"), 7.03e6, Some(Mode::Srd { antenna_dbi: 0.0 }), true).unwrap_err();
        assert!(e.contains("amateur licence"), "{e}");
        let e = send(tx("cw:TEST"), 7.03e6, Some(Mode::Amateur { callsign: String::new() }), true).unwrap_err();
        assert!(e.contains("callsign"), "{e}");
    }

    #[test]
    fn nothing_goes_out_without_enable_and_the_click() {
        // Not enabled for the session: refused.
        assert!(send(tx("carrier"), 433.92e6, None, true).unwrap_err().contains("not enabled"));
        // Enabled, but Send never clicked: nothing reaches the radio.
        assert!(send(tx("carrier"), 433.92e6, Some(Mode::Conducted), false).unwrap().is_empty());
        // Run on a receiver (loaded, opened, run), the graph only says it does not transmit.
        let mut ch = crate::FlowPlugin.create(serde_json::to_value(tx("carrier")).unwrap(), RATE).unwrap();
        let mut out = ChannelOutput::default();
        ch.process(&vec![Complex32::default(); 20_000], &mut out);
        ch.process(&vec![Complex32::default(); 20_000], &mut out);
        let texts: Vec<_> = out.events.iter().filter(|e| e.kind == "flow_text").map(|e| e.payload["text"].as_str().unwrap()).collect();
        assert_eq!(texts.len(), 1);
        assert!(texts[0].starts_with("not transmitted"), "{texts:?}");
    }

    #[test]
    fn sink_passes_the_samples_when_the_gate_allows() {
        // The message's own length and width, and exactly the samples the Transmit tab would send.
        let g = TxGraph::new(tx("cw:TEST"), RATE).unwrap();
        let sig = sdr_txmodes::parse("cw:TEST").unwrap();
        assert_eq!((g.width_hz, g.seconds), (2.0 * sig.half_width_hz(RATE), sig.duration_s()));
        // The gate adds a fade on each side and dithers every sample by under one 8-bit step.
        let fade = (RATE * sdr_session::transmit::FADE_S).ceil() as usize;
        let got = send(tx("cw:TEST"), 435e6, Some(Mode::Amateur { callsign: "N0CALL".into() }), true).unwrap();
        let got = &got[fade..got.len() - fade];
        let mut want = vec![Complex32::default(); (sig.duration_s().unwrap() * RATE).round() as usize];
        let n = Generator::new(sig, RATE, 0.7).unwrap().fill(&mut want);
        assert!(n + 100 >= want.len() && got.len() == want.len(), "{n} {} {}", got.len(), want.len());
        assert!(got[..n].iter().zip(&want[..n]).all(|(a, b)| (a - b).norm() < 1.5 / 127.0));
        // An endless graph through a modulator runs for the transmit length.
        let fm: Graph = serde_json::from_value(json!({
            "blocks": [
                { "id": "tone", "kind": "signal_source", "params": { "rate_hz": RATE, "wave": "square", "freq_hz": 1000 } },
                { "id": "re", "kind": "complex_to", "params": { "part": "real" } },
                { "id": "fm", "kind": "fm_mod", "params": { "deviation_hz": 5000 } },
                { "id": "tx", "kind": "radio_sink" },
            ],
            "edges": [["tone", 0, "re", 0], ["re", 0, "fm", 0], ["fm", 0, "tx", 0]]
        }))
        .unwrap();
        let got = send(fm, 100e6, Some(Mode::Conducted), true).unwrap();
        assert_eq!(got.len(), (0.05 * RATE) as usize + 2 * fade);
        let got = &got[fade..got.len() - fade];
        assert!(got.iter().all(|s| (s.norm() - 0.7).abs() < 1.5 / 127.0));
        // 5 kHz either way: a quarter-turn of phase every 50 µs.
        let turn = (got[100] * got[0].conj()).arg();
        assert!((turn.abs() - std::f32::consts::FRAC_PI_2).abs() < 0.05, "{turn}");
    }

    #[test]
    fn tx_graphs_are_checked() {
        let err = |v: serde_json::Value| TxGraph::new(serde_json::from_value(v).unwrap(), RATE).err().unwrap();
        let sig = json!({ "id": "sig", "kind": "tx_signal", "params": { "signal": "carrier" } });
        assert!(err(json!({ "blocks": [sig, { "id": "s", "kind": "spectrum" }], "edges": [["sig", 0, "s", 0]] })).contains("needs a Radio sink"));
        let e = err(json!({ "blocks": [{ "id": "iq", "kind": "iq_in" }, { "id": "tx", "kind": "radio_sink" }], "edges": [["iq", 0, "tx", 0]] }));
        assert!(e.contains("Receiver IQ"), "{e}");
        let slow = json!({ "id": "sig", "kind": "tx_signal", "params": { "signal": "carrier", "rate_hz": 48000 } });
        assert!(err(json!({ "blocks": [slow, { "id": "tx", "kind": "radio_sink" }], "edges": [["sig", 0, "tx", 0]] })).contains("transmit sample rate"));
        let two = json!({ "blocks": [sig, { "id": "a", "kind": "radio_sink" }, { "id": "b", "kind": "radio_sink" }], "edges": [["sig", 0, "a", 0], ["sig", 0, "b", 0]] });
        assert!(crate::check(&serde_json::from_value(two).unwrap()).unwrap_err().contains("one Radio sink"));
        assert!(err(json!({ "blocks": [{ "id": "sig", "kind": "tx_signal", "params": { "signal": "warp" } }, { "id": "tx", "kind": "radio_sink" }], "edges": [["sig", 0, "tx", 0]] })).contains("unknown signal"));
    }
}
