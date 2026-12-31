//! Flowgraph channel: a graph of DSP blocks, GNU Radio style, run on a receiver's IQ. The graph is
//! the channel's settings (JSON), so REST, MCP, saving and the web worker carry it as they carry any
//! decoder's settings. Run on a receiver nothing transmits: Radio sink drops what reaches it, and
//! only the Transmit tab sends a graph ([`TxGraph`]), through the HackRF's transmit gate.
//!
//! - Ports are typed: complex samples, real samples, bytes (one bit per byte) and packets (frames).
//! - The graph is checked when built (kinds, port types, every input wired once, no loops) and its
//!   blocks run once per IQ block in a fixed (topological) order. Loops that need feedback (clock
//!   recovery, AGC, Costas, FLL) live inside a block.
//! - Changing only parameters rebuilds just the changed blocks; changing the wiring rebuilds all.
//! - Stream tags (a burst's start, a sync match) travel with the samples; a packets port is a
//!   message port whose frames are PDUs, with their tags as metadata.
//! - Variables (with a slider, choice or entry) feed parameter expressions; a graph with pads can
//!   be used inside another as one block (a sub-graph). Both are expanded before the graph is built.
//! - Every decoder is a block too (it shares the channel interface), and the protocol halves of the
//!   simple decoders take what the DSP blocks give them; their events are the decoders' own.
//!
//! Emits `flow_text` `{block, text}` from Text out and `flow_probe` `{block, probe, rate, sps,
//! points}` from the probes (at most 15 a second, at most 1024 points each).

mod blocks;
mod bursts;
mod channelize;
mod codes;
mod cpm;
mod decoders;
mod digital;
mod equaliser;
mod expr;
mod fec;
mod grc;
mod impair;
mod net;
mod ofdm;
// The browser builds the block's settings but cannot open sockets to send its frames.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod remote;
mod script;
mod sinks;
mod stream;
mod transmit;
mod wavelet;

pub use blocks::{AUDIO_RATE, GROUPS, KINDS, Kind, Param, kind_of};
pub use equaliser::inspector;
pub use expr::eval;
pub use grc::import_grc;
pub use transmit::TxGraph;

use blocks::Block;
use num_complex::Complex32;
use sdr_core::{Error, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Registers the flowgraph; `decoders` gives the decoders its Decoder block can run (every
/// channel plugin but the flowgraph itself).
pub fn register(reg: &mut Registry, decoders: fn() -> Registry) {
    decoders::DECODERS.get_or_init(decoders);
    reg.add_rx_channel(FlowPlugin);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortType {
    Complex,
    Real,
    Bytes,
    Packets,
}

impl PortType {
    /// In the order of a pad's "type" choice.
    pub const ALL: [PortType; 4] = [PortType::Complex, PortType::Real, PortType::Bytes, PortType::Packets];

    pub fn name(self) -> &'static str {
        match self {
            PortType::Complex => "complex",
            PortType::Real => "real",
            PortType::Bytes => "bytes",
            PortType::Packets => "packets",
        }
    }

    /// What flows through a port of this type, in plain words.
    pub fn help(self) -> &'static str {
        match self {
            PortType::Complex => "complex IQ samples (the radio signal with I and Q, as the receiver gives it)",
            PortType::Real => "real samples (one number each: audio, a level or soft bits)",
            PortType::Bytes => "bits (one bit or symbol each, as a slicer gives them)",
            PortType::Packets => "packets (whole frames of bytes, as a deframer gives them)",
        }
    }
}

/// Which block turns an `out` port into an `inp` port, for the hint of a mismatched connection.
fn bridge(out: PortType, inp: PortType) -> &'static str {
    use PortType::*;
    match (out, inp) {
        (Complex, Real) => "a demodulator (AM, FM) or Complex to real",
        (Real, Complex) => "Hilbert or Real to complex",
        (Complex, Bytes) => "PSK slicer or FSK demod",
        (Real, Bytes) => "Binary slicer",
        (Bytes, Packets) => "Pack bits or HDLC deframe",
        (Packets, Bytes) => "Unpack bits",
        (Bytes, Complex) => "Chunks to symbols",
        _ => "a block that turns one into the other",
    }
}

/// One block in the graph: a unique id, its kind, parameters (numbers, or a choice's name) and
/// where it sits on the canvas.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlockSpec {
    pub id: String,
    pub kind: String,
    pub params: BTreeMap<String, Value>,
    pub pos: [f32; 2],
}

impl BlockSpec {
    fn param(&self, key: &str) -> Option<&'static Param> {
        kind_of(&self.kind)?.params.iter().find(|p| p.key == key)
    }

    /// A number parameter, its default when unset.
    pub fn num(&self, key: &str) -> f64 {
        self.params.get(key).and_then(Value::as_f64).unwrap_or_else(|| self.param(key).map_or(0.0, |p| p.default))
    }

    /// A text parameter, its default when unset.
    pub fn text(&self, key: &str) -> String {
        match self.params.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => self.param(key).and_then(|p| p.text).unwrap_or_default().to_string(),
        }
    }

    /// A choice parameter as its index (an unknown name is the first choice).
    pub fn choice(&self, key: &str) -> usize {
        let Some(p) = self.param(key) else { return 0 };
        let name = self.params.get(key).and_then(Value::as_str);
        name.and_then(|n| p.choices.iter().position(|c| *c == n)).unwrap_or(p.default as usize)
    }

    /// A sub-graph block's graph.
    pub fn inner(&self) -> Option<Graph> {
        serde_json::from_value(self.params.get("graph")?.clone()).ok()
    }
}

/// A block's input and output port types: its kind's, or what a pad or a sub-graph was set to.
pub fn ports(b: &BlockSpec) -> (Vec<PortType>, Vec<PortType>) {
    let pad = |b: &BlockSpec| PortType::ALL[b.choice("type")];
    match b.kind.as_str() {
        "pad_in" => (vec![], vec![pad(b)]),
        "pad_out" => (vec![pad(b)], vec![]),
        "time_probe" => (vec![PortType::Real; sinks::traces(b)], vec![]),
        "channelizer" => (vec![PortType::Complex], vec![PortType::Complex; channelize::channels(b)]),
        "udp_sink" | "tcp_sink" | "zmq_pub_sink" => (vec![pad(b)], vec![]),
        "hier" => {
            let g = b.inner().unwrap_or_default();
            let of = |k: &str| g.blocks.iter().filter(|x| x.kind == k).map(pad).collect();
            (of("pad_in"), of("pad_out"))
        }
        _ => kind_of(&b.kind).map(|k| (k.inputs.to_vec(), k.outputs.to_vec())).unwrap_or_default(),
    }
}

/// An edge: (from block, output port, to block, input port).
pub type Edge = (String, usize, String, usize);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Graph {
    pub blocks: Vec<BlockSpec>,
    pub edges: Vec<Edge>,
    /// Left out of the JSON when empty, so graphs saved before variables existed stay the same.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<Variable>,
}

/// A named value that parameters use in expressions (`cutoff`, `samp_rate / 4`); its control
/// changes it while the graph runs, and only the blocks that use it are rebuilt.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Variable {
    pub name: String,
    /// A number, an expression of other variables, or text (a choice's name).
    pub value: Value,
    pub control: Control,
    /// The slider's ends.
    pub min: f64,
    pub max: f64,
    /// The choice's options.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    #[default]
    Entry,
    Slider,
    Choice,
}

/// The values of `g`'s variables, `over` replacing those it names: expressions are worked out,
/// and what is not a number stays text.
pub fn variables(g: &Graph, over: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    let raw: Vec<(&str, &Value)> = g.variables.iter().map(|v| (v.name.as_str(), over.get(&v.name).unwrap_or(&v.value))).collect();
    let mut nums: BTreeMap<String, f64> = BTreeMap::new();
    // Each pass works out the variables whose own variables are known by then.
    for _ in 0..raw.len() {
        for (name, v) in &raw {
            if nums.contains_key(*name) {
                continue;
            }
            let n = match v {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => eval(s, &|k| nums.get(k).copied()).ok(),
                _ => None,
            };
            if let Some(n) = n {
                nums.insert(name.to_string(), n);
            }
        }
    }
    raw.iter().map(|(name, v)| (name.to_string(), nums.get(*name).map_or_else(|| (*v).clone(), |&n| json!(n)))).collect()
}

/// A text value read as a number expression, else as a variable's value, else kept as it is.
fn value_of(v: &Value, vars: &BTreeMap<String, Value>) -> Value {
    let Value::String(s) = v else { return v.clone() };
    eval(s, &|n| vars.get(n).and_then(Value::as_f64)).map_or_else(|_| vars.get(s).cloned().unwrap_or_else(|| v.clone()), |x| json!(x))
}

/// Puts variables into `b`'s parameters: a number parameter given as text is an expression; a
/// choice given as a variable's name takes that variable's value.
fn substitute(b: &mut BlockSpec, vars: &BTreeMap<String, Value>) -> std::result::Result<(), String> {
    let Some(k) = kind_of(&b.kind) else { return Ok(()) };
    for p in k.params.iter().filter(|p| p.text.is_none()) {
        let Some(Value::String(s)) = b.params.get(p.key) else { continue };
        let v = if p.choices.is_empty() {
            json!(eval(s, &|n| vars.get(n).and_then(Value::as_f64)).map_err(|e| format!("{}: {}: {e}; use a variable's name or arithmetic such as rate / 4, or press 123 for a plain number", b.id, p.label))?)
        } else if let Some(v) = vars.get(s) {
            v.clone()
        } else {
            continue;
        };
        b.params.insert(p.key.into(), v);
    }
    Ok(())
}

/// The graph as the engine runs it: variables put into the parameters and each sub-graph block
/// replaced by its blocks, named "block/inner", wired through its pads.
pub fn resolve(g: &Graph) -> std::result::Result<Graph, String> {
    flatten(g, &BTreeMap::new(), "", 0)
}

fn flatten(g: &Graph, over: &BTreeMap<String, Value>, prefix: &str, depth: usize) -> std::result::Result<Graph, String> {
    if depth > 8 {
        return Err("sub-graphs nest more than 8 deep; use fewer graphs inside graphs".into());
    }
    let vars = variables(g, over);
    let mut flat = Graph::default();
    // Where an edge out of a sub-graph's output starts, and where one into its input ends.
    let mut from: BTreeMap<(&str, usize), (String, usize)> = BTreeMap::new();
    let mut into: BTreeMap<(&str, usize), Vec<(String, usize)>> = BTreeMap::new();
    for b in &g.blocks {
        if b.kind != "hier" {
            let mut b = b.clone();
            b.id = format!("{prefix}{}", b.id);
            substitute(&mut b, &vars)?;
            flat.blocks.push(b);
            continue;
        }
        let inner = b.inner().ok_or_else(|| format!("{}: its sub-graph cannot be read; delete it and add the graph again with Graph as block…", b.id))?;
        // The block's parameters set the sub-graph's variables.
        let over = b.params.iter().filter(|(k, _)| *k != "graph").map(|(k, v)| (k.clone(), value_of(v, &vars))).collect();
        let sub = flatten(&inner, &over, &format!("{prefix}{}/", b.id), depth + 1)?;
        let pads = |kind: &str| sub.blocks.iter().filter(|x| x.kind == kind).map(|x| x.id.clone()).collect::<Vec<_>>();
        let (pin, pout) = (pads("pad_in"), pads("pad_out"));
        for (i, pad) in pin.iter().enumerate() {
            into.insert((&b.id, i), sub.edges.iter().filter(|e| &e.0 == pad).map(|e| (e.2.clone(), e.3)).collect());
        }
        for (j, pad) in pout.iter().enumerate() {
            if let Some(e) = sub.edges.iter().find(|e| &e.2 == pad) {
                from.insert((&b.id, j), (e.0.clone(), e.1));
            }
        }
        let is_pad = |id: &String| pin.contains(id) || pout.contains(id);
        flat.edges.extend(sub.edges.iter().filter(|e| !is_pad(&e.0) && !is_pad(&e.2)).cloned());
        flat.blocks.extend(sub.blocks.iter().filter(|x| !is_pad(&x.id)).cloned());
    }
    let hier = |id: &str| g.blocks.iter().any(|x| x.id == id && x.kind == "hier");
    for (a, ap, b, bp) in &g.edges {
        let src = if hier(a) { from.get(&(a.as_str(), *ap)).cloned() } else { Some((format!("{prefix}{a}"), *ap)) };
        let dst = if hier(b) { into.get(&(b.as_str(), *bp)).cloned().unwrap_or_default() } else { vec![(format!("{prefix}{b}"), *bp)] };
        if let Some((a, ap)) = src {
            flat.edges.extend(dst.into_iter().map(|(b, bp)| (a.clone(), ap, b, bp)));
        }
    }
    Ok(flat)
}

/// The built-in example graphs: (menu name, graph).
pub fn examples() -> Vec<(&'static str, Graph)> {
    [
        ("NFM receiver to audio", include_str!("../examples/nfm.json")),
        ("AFSK1200 packet (AX.25/APRS) to text", include_str!("../examples/afsk1200.json")),
        ("QPSK by hand: FLL, AGC, RRC, symbol sync, Costas", include_str!("../examples/qpsk.json")),
    ]
    .into_iter()
    .filter_map(|(name, json)| Some((name, serde_json::from_str(json).ok()?)))
    .collect()
}

/// One line on what each example and decoder graph does, by menu name ("" for none).
pub fn example_about(name: &str) -> &'static str {
    match name {
        "NFM receiver to audio" => "Narrow FM voice: filter, squelch, FM demod and your speakers",
        "AFSK1200 packet (AX.25/APRS) to text" => "1200 baud packet radio: tones to bits to AX.25 frames, listed as text",
        "QPSK by hand: FLL, AGC, RRC, symbol sync, Costas" => "An unknown QPSK signal taken apart step by step into a constellation and bits",
        "APRS (AFSK 1200)" => "APRS positions and messages from 1200 baud packet radio",
        "ISM 433 MHz OOK front end" => "On/off sensors and remotes: magnitude, smoothing, threshold, then the ISM protocols",
        "NFM receiver" => "Narrow FM voice to your speakers, as the radio plays it",
        "AM receiver" => "AM voice (airband, broadcast) to your speakers",
        "SSB (USB) receiver" => "Upper sideband voice: keep 300 to 3000 Hz above the tuned frequency",
        "POCSAG 1200" => "Pager messages: FM demod, bit clock and the POCSAG decoder",
        "RTTY 45.45 Bd, 170 Hz" => "Amateur radio teletype: two tones 170 Hz apart to text",
        "FFSK 1200 (MDC1200, FleetSync)" => "Radio IDs sent as short 1200 baud bursts at the start or end of a call",
        "AIS channel A" => "Ship positions from AIS channel A: GMSK at 9600 baud to HDLC frames",
        "ADS-B" => "Aircraft at 1090 MHz from the pulses' magnitude",
        "NOAA APT" => "NOAA weather satellite pictures from the 2400 Hz tone's envelope",
        _ => "",
    }
}

/// "Open as flowgraph": the simple decoders built from blocks, each ending in its protocol half
/// (decoder id, menu name, graph).
pub fn decoder_graphs() -> Vec<(&'static str, &'static str, Graph)> {
    [
        ("aprs", "APRS (AFSK 1200)", include_str!("../examples/open/aprs.json")),
        ("ism", "ISM 433 MHz OOK front end", include_str!("../examples/open/ism.json")),
        ("radio", "NFM receiver", include_str!("../examples/open/nfm.json")),
        ("radio", "AM receiver", include_str!("../examples/open/am.json")),
        ("radio", "SSB (USB) receiver", include_str!("../examples/open/usb.json")),
        ("pager", "POCSAG 1200", include_str!("../examples/open/pocsag.json")),
        ("rtty", "RTTY 45.45 Bd, 170 Hz", include_str!("../examples/open/rtty.json")),
        ("tones", "FFSK 1200 (MDC1200, FleetSync)", include_str!("../examples/open/ffsk.json")),
        ("ais", "AIS channel A", include_str!("../examples/open/ais.json")),
        ("adsb", "ADS-B", include_str!("../examples/open/adsb.json")),
        ("wxsat", "NOAA APT", include_str!("../examples/open/apt.json")),
    ]
    .into_iter()
    .filter_map(|(id, name, json)| Some((id, name, serde_json::from_str(json).ok()?)))
    .collect()
}

/// A stream tag: `key` = `value` on item `at` of this run's buffer (a sample, a bit or a frame).
#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub at: usize,
    pub key: String,
    pub value: Value,
}

impl Tag {
    pub fn new(at: usize, key: &str, value: Value) -> Self {
        Self { at, key: key.into(), value }
    }
}

/// One port's samples and their tags. Only the field of the port's type is used; the rest stay
/// empty. On a packets port each frame is a PDU and the tags at its index are its metadata.
#[derive(Default)]
pub struct Buf {
    pub c: Vec<Complex32>,
    pub r: Vec<f32>,
    pub b: Vec<u8>,
    pub p: Vec<Vec<u8>>,
    pub tags: Vec<Tag>,
}

impl Buf {
    fn clear(&mut self) {
        self.c.clear();
        self.r.clear();
        self.b.clear();
        self.p.clear();
        self.tags.clear();
    }

    fn len(&self) -> usize {
        self.c.len() + self.r.len() + self.b.len() + self.p.len()
    }

    /// The tags on item `i`.
    pub fn tags_at(&self, i: usize) -> impl Iterator<Item = &Tag> {
        self.tags.iter().filter(move |t| t.at == i)
    }
}

/// Tags an output keeps for its next item at most (an output that stays empty, as after Head).
const MAX_CARRY: usize = 256;

/// Copies the tags of a block's first input onto its outputs at the same place in proportion (a
/// tag halfway through the input lands halfway through the output), as GNU Radio does; filter
/// delay is not counted. An output with nothing this time keeps them for its next item. Tags on
/// samples do not go onto frames.
fn pass_tags(src: &Buf, packets_in: bool, types: &[PortType], outs: &mut [Buf], carry: &mut [Vec<Tag>]) {
    let n_in = src.len().max(1);
    for ((out, t), carry) in outs.iter_mut().zip(types).zip(carry) {
        if *t == PortType::Packets && !packets_in {
            continue;
        }
        let n = out.len();
        let moved = src.tags.iter().map(|g| Tag { at: g.at * n / n_in, ..g.clone() });
        if n == 0 {
            carry.extend(moved);
            let extra = carry.len().saturating_sub(MAX_CARRY);
            carry.drain(..extra);
        } else if !src.tags.is_empty() || !carry.is_empty() {
            out.tags.append(carry);
            out.tags.extend(moved);
            out.tags.sort_by_key(|g| g.at);
        }
    }
}

struct Node {
    block: Box<dyn Block>,
    /// (node index, output port) feeding each input; always an earlier node.
    inputs: Vec<(usize, usize)>,
    outs: Vec<Buf>,
    outputs: Vec<PortType>,
    packets_in: bool,
    /// Tags waiting for an output's next item.
    carry: Vec<Vec<Tag>>,
    in_rate: f64,
    out_rate: f64,
}

/// A checked graph, ready to run.
pub struct Flow {
    /// The graph as given (the settings), and as run (`resolve`d).
    graph: Graph,
    flat: Graph,
    input_rate: f64,
    /// Nodes in run order, and the index into `flat.blocks` of each.
    nodes: Vec<Node>,
    order: Vec<usize>,
}

/// Run order (indexes into `Graph::blocks`) and, per block, the (block, output port) feeding each input.
pub type Plan = (Vec<usize>, Vec<Vec<(usize, usize)>>);

/// Checks a graph: its variables and sub-graphs, known kinds, unique ids, matching port types,
/// every input wired exactly once, at most one Audio out and one Radio sink, no loops. The plan is of the
/// `resolve`d graph.
pub fn check(g: &Graph) -> std::result::Result<Plan, String> {
    plan(&resolve(g)?)
}

fn plan(g: &Graph) -> std::result::Result<Plan, String> {
    let index = |id: &str| g.blocks.iter().position(|b| b.id == id);
    for (i, b) in g.blocks.iter().enumerate() {
        if index(&b.id) != Some(i) {
            return Err(format!("two blocks are called \"{}\"; delete one of them", b.id));
        }
        match b.kind.as_str() {
            "pad_in" | "pad_out" => return Err(format!("{}: pads are the ports of a graph used as a block in another; save this graph and add it elsewhere with Graph as block…, or delete the pad to run it here", b.id)),
            "placeholder" => return Err(format!("{}: stands in for GNU Radio's {}; put a matching block from the palette in its place, or delete it", b.id, b.text("grc_id"))),
            _ => {}
        }
        kind_of(&b.kind).ok_or_else(|| format!("{}: unknown block kind \"{}\"; delete it and pick a block from the palette", b.id, b.kind))?;
    }
    let io: Vec<(Vec<PortType>, Vec<PortType>)> = g.blocks.iter().map(ports).collect();
    if g.blocks.iter().filter(|b| b.kind == "audio_out").count() > 1 {
        return Err("only one Audio out per graph; delete the extra one".into());
    }
    if g.blocks.iter().filter(|b| b.kind == "radio_sink").count() > 1 {
        return Err("only one Radio sink per graph; delete the extra one".into());
    }
    let mut inputs: Vec<Vec<Option<(usize, usize)>>> = io.iter().map(|(i, _)| vec![None; i.len()]).collect();
    for (from, op, to, ip) in &g.edges {
        let (Some(f), Some(t)) = (index(from), index(to)) else {
            return Err(format!("a connection names a block that is not there ({from} ➡ {to}); delete the block at the other end and add it again"));
        };
        let (Some(out), Some(inp)) = (io[f].1.get(*op), io[t].0.get(*ip)) else {
            return Err(format!("{from} ➡ {to}: no such port; click {to}'s input dot to disconnect it, then wire it again"));
        };
        if out != inp {
            return Err(format!("{from} ➡ {to}: {} output into a {} input; only dots of one colour connect, so put {} between them", out.name(), inp.name(), bridge(*out, *inp)));
        }
        if inputs[t][*ip].replace((f, *op)).is_some() {
            return Err(format!("{to}: input {} is connected twice; click that input dot to disconnect it, then wire one output to it", ip + 1));
        }
    }
    let inputs: Vec<Vec<(usize, usize)>> = inputs
        .into_iter()
        .enumerate()
        .map(|(i, ins)| {
            let id = &g.blocks[i].id;
            let n = ins.len();
            let none = |q: usize| {
                let which = if n == 1 { "its input".to_string() } else { format!("input {} of {n}", q + 1) };
                format!("{id}: {which} is not connected, so it has no signal. Drag from another block's output dot (right side) to {id}'s input dot (left side)")
            };
            ins.into_iter().enumerate().map(|(q, x)| x.ok_or_else(|| none(q))).collect::<std::result::Result<_, _>>()
        })
        .collect::<std::result::Result<_, _>>()?;
    // Kahn's topological sort; among ready blocks the earlier in the list runs first.
    let mut order = Vec::new();
    let mut done = vec![false; g.blocks.len()];
    while order.len() < g.blocks.len() {
        let next = (0..g.blocks.len()).find(|&i| !done[i] && inputs[i].iter().all(|&(f, _)| done[f]));
        let Some(i) = next else {
            return Err("the graph has a loop; feedback belongs inside a block, so click an input dot on the loop to disconnect it".into());
        };
        done[i] = true;
        order.push(i);
    }
    Ok((order, inputs))
}

impl Flow {
    pub fn new(graph: Graph, input_rate: f64) -> std::result::Result<Self, String> {
        let flat = resolve(&graph)?;
        let (order, inputs) = plan(&flat)?;
        let pos: Vec<usize> = (0..flat.blocks.len()).map(|i| order.iter().position(|&o| o == i).unwrap_or(0)).collect();
        let mut nodes: Vec<Node> = Vec::new();
        for &i in &order {
            let spec = &flat.blocks[i];
            let ins: Vec<(usize, usize)> = inputs[i].iter().map(|&(f, p)| (pos[f], p)).collect();
            // Sources read the channel's IQ; the others the rate of what feeds them.
            let in_rate = ins.first().map_or(input_rate, |&(n, _)| nodes[n].out_rate);
            // A block with two inputs pairs their samples one to one, so both must run at one rate.
            if ins.iter().any(|&(n, _)| nodes[n].out_rate != in_rate) {
                return Err(format!("{}: its inputs run at different rates; give both paths the same decimation or resampling before they meet", spec.id));
            }
            let (block, out_rate) = blocks::make(spec, in_rate)?;
            let outputs = ports(spec).1;
            let packets_in = ins.first().is_some_and(|&(n, p)| nodes[n].outputs.get(p) == Some(&PortType::Packets));
            let (outs, carry) = (0..outputs.len()).map(|_| Default::default()).unzip();
            nodes.push(Node { block, inputs: ins, outs, outputs, packets_in, carry, in_rate, out_rate });
        }
        Ok(Self { graph, flat, input_rate, nodes, order })
    }

    /// The rate of each block's output, by block id ("sub-graph/block" inside a sub-graph).
    pub fn rates(&self) -> BTreeMap<String, f64> {
        self.order.iter().zip(&self.nodes).map(|(&i, n)| (self.flat.blocks[i].id.clone(), n.out_rate)).collect()
    }

    pub fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        for i in 0..self.nodes.len() {
            let (done, rest) = self.nodes.split_at_mut(i);
            let node = &mut rest[0];
            let ins: Vec<&Buf> = node.inputs.iter().map(|&(n, p)| &done[n].outs[p]).collect();
            node.outs.iter_mut().for_each(Buf::clear);
            node.block.work(iq, &ins, &mut node.outs, out);
            if node.block.passes_tags()
                && let Some(src) = ins.first()
            {
                pass_tags(src, node.packets_in, &node.outputs, &mut node.outs, &mut node.carry);
            }
        }
    }

    /// Takes a new graph. With the same blocks and wiring only blocks whose parameters changed
    /// (also through a variable) are rebuilt and the rest keep their state; if that changes a
    /// rate, or the wiring changed, all are.
    pub fn update(&mut self, graph: Graph) -> std::result::Result<(), String> {
        let flat = resolve(&graph)?;
        let same = flat.edges == self.flat.edges
            && flat.blocks.len() == self.flat.blocks.len()
            && flat.blocks.iter().zip(&self.flat.blocks).all(|(a, b)| a.id == b.id && a.kind == b.kind);
        if same {
            let changed = self.order.iter().enumerate().filter(|&(_, &i)| flat.blocks[i].params != self.flat.blocks[i].params);
            let fresh = changed
                .map(|(n, &i)| {
                    let (block, rate) = blocks::make(&flat.blocks[i], self.nodes[n].in_rate)?;
                    Ok((rate == self.nodes[n].out_rate).then_some((n, block)))
                })
                .collect::<std::result::Result<Vec<_>, String>>()?;
            if let Some(fresh) = fresh.into_iter().collect::<Option<Vec<_>>>() {
                for (n, block) in fresh {
                    self.nodes[n].block = block;
                }
                (self.graph, self.flat) = (graph, flat);
                return Ok(());
            }
        }
        *self = Flow::new(graph, self.input_rate)?;
        Ok(())
    }
}

struct FlowPlugin;

impl RxChannelPlugin for FlowPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "flow", name: "Flowgraph", min_sample_rate: 48_000.0 }
    }

    // For callers that plan without the graph (the scanner, the Decoder block).
    fn max_sample_rate(&self) -> Option<f64> {
        Some(2.5e6)
    }

    // The host decimates to the highest rate a Receiver IQ asks for, so a narrow graph does not
    // take 2.5 MS/s only to throw most of it away; a graph with none (sources only) needs the least.
    fn sample_rate_for(&self, settings: &Value) -> Option<f64> {
        let flat = resolve(&parse(settings.clone()).ok()?).ok()?;
        Some(flat.blocks.iter().filter(|b| b.kind == "iq_in").map(|b| b.num("rate_hz")).fold(self.descriptor().min_sample_rate, f64::max))
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let graph = if settings.is_null() { Graph::default() } else { parse(settings)? };
        Ok(Box::new(FlowChannel(Flow::new(graph, input_rate).map_err(Error::InvalidArgument)?)))
    }
}

fn parse(settings: Value) -> Result<Graph> {
    serde_json::from_value(settings).map_err(|e| Error::InvalidArgument(e.to_string()))
}

struct FlowChannel(Flow);

impl RxChannel for FlowChannel {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.0.process(iq, out);
    }

    fn audio_rate(&self) -> Option<f64> {
        Some(AUDIO_RATE)
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.0.graph).unwrap_or_default()
    }

    fn set_settings(&mut self, settings: Value) -> Result<()> {
        self.0.update(parse(settings)?).map_err(Error::InvalidArgument)
    }
}

#[cfg(test)]
mod decoder_tests;
#[cfg(test)]
mod tests;
