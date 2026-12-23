//! Flowgraph channel: a graph of DSP blocks, GNU Radio style, run on a receiver's IQ. The graph is
//! the channel's settings (JSON), so REST, MCP, saving and the web worker carry it as they carry any
//! decoder's settings. Receive-only: the one source is the channel's IQ, and no block transmits.
//!
//! - Ports are typed: complex samples, real samples, bytes (one bit per byte) and packets (frames).
//! - The graph is checked when built (kinds, port types, every input wired once, no loops) and its
//!   blocks run once per IQ block in a fixed (topological) order. Loops that need feedback (clock
//!   recovery, AGC, Costas, FLL) live inside a block.
//! - Changing only parameters rebuilds just the changed blocks; changing the wiring rebuilds all.
//!
//! Emits `flow_text` `{block, text}` from Text out and `flow_probe` `{block, probe, rate, sps,
//! points}` from the probes (at most 15 a second, at most 1024 points each).

mod blocks;
mod digital;
mod fec;
mod stream;

pub use blocks::{AUDIO_RATE, GROUPS, KINDS, Kind, Param, kind_of};

use blocks::Block;
use num_complex::Complex32;
use sdr_core::{Error, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub fn register(reg: &mut Registry) {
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
    pub fn name(self) -> &'static str {
        match self {
            PortType::Complex => "complex",
            PortType::Real => "real",
            PortType::Bytes => "bytes",
            PortType::Packets => "packets",
        }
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
}

/// An edge: (from block, output port, to block, input port).
pub type Edge = (String, usize, String, usize);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Graph {
    pub blocks: Vec<BlockSpec>,
    pub edges: Vec<Edge>,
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

/// One port's samples. Only the field of the port's type is used; the rest stay empty.
#[derive(Default)]
pub struct Buf {
    pub c: Vec<Complex32>,
    pub r: Vec<f32>,
    pub b: Vec<u8>,
    pub p: Vec<Vec<u8>>,
}

impl Buf {
    fn clear(&mut self) {
        self.c.clear();
        self.r.clear();
        self.b.clear();
        self.p.clear();
    }
}

struct Node {
    block: Box<dyn Block>,
    /// (node index, output port) feeding each input; always an earlier node.
    inputs: Vec<(usize, usize)>,
    outs: Vec<Buf>,
    in_rate: f64,
    out_rate: f64,
}

/// A checked graph, ready to run.
pub struct Flow {
    graph: Graph,
    input_rate: f64,
    /// Nodes in run order, and the index into `graph.blocks` of each.
    nodes: Vec<Node>,
    order: Vec<usize>,
}

/// Run order (indexes into `Graph::blocks`) and, per block, the (block, output port) feeding each input.
pub type Plan = (Vec<usize>, Vec<Vec<(usize, usize)>>);

/// Checks a graph: known kinds, unique ids, matching port types, every input wired exactly once,
/// at most one Audio out, no loops.
pub fn check(g: &Graph) -> std::result::Result<Plan, String> {
    let index = |id: &str| g.blocks.iter().position(|b| b.id == id);
    let mut kinds = Vec::new();
    for (i, b) in g.blocks.iter().enumerate() {
        if index(&b.id) != Some(i) {
            return Err(format!("two blocks are called \"{}\"", b.id));
        }
        kinds.push(kind_of(&b.kind).ok_or_else(|| format!("{}: unknown block kind \"{}\"", b.id, b.kind))?);
    }
    if g.blocks.iter().filter(|b| b.kind == "audio_out").count() > 1 {
        return Err("only one Audio out per graph".into());
    }
    let mut inputs: Vec<Vec<Option<(usize, usize)>>> = kinds.iter().map(|k| vec![None; k.inputs.len()]).collect();
    for (from, op, to, ip) in &g.edges {
        let (Some(f), Some(t)) = (index(from), index(to)) else {
            return Err(format!("a connection names a block that is not there ({from} ➡ {to})"));
        };
        let (Some(out), Some(inp)) = (kinds[f].outputs.get(*op), kinds[t].inputs.get(*ip)) else {
            return Err(format!("{from} ➡ {to}: no such port"));
        };
        if out != inp {
            return Err(format!("{from} ➡ {to}: {} output into a {} input", out.name(), inp.name()));
        }
        if inputs[t][*ip].replace((f, *op)).is_some() {
            return Err(format!("{to}: input {} is connected twice", ip + 1));
        }
    }
    let inputs: Vec<Vec<(usize, usize)>> = inputs
        .into_iter()
        .enumerate()
        .map(|(i, ins)| {
            let none = || format!("{}: an input is not connected", g.blocks[i].id);
            ins.into_iter().map(|x| x.ok_or_else(none)).collect::<std::result::Result<_, _>>()
        })
        .collect::<std::result::Result<_, _>>()?;
    // Kahn's topological sort; among ready blocks the earlier in the list runs first.
    let mut order = Vec::new();
    let mut done = vec![false; g.blocks.len()];
    while order.len() < g.blocks.len() {
        let next = (0..g.blocks.len()).find(|&i| !done[i] && inputs[i].iter().all(|&(f, _)| done[f]));
        let Some(i) = next else {
            return Err("the graph has a loop; feedback belongs inside a block".into());
        };
        done[i] = true;
        order.push(i);
    }
    Ok((order, inputs))
}

impl Flow {
    pub fn new(graph: Graph, input_rate: f64) -> std::result::Result<Self, String> {
        let (order, inputs) = check(&graph)?;
        let pos: Vec<usize> = (0..graph.blocks.len()).map(|i| order.iter().position(|&o| o == i).unwrap_or(0)).collect();
        let mut nodes: Vec<Node> = Vec::new();
        for &i in &order {
            let spec = &graph.blocks[i];
            let ins: Vec<(usize, usize)> = inputs[i].iter().map(|&(f, p)| (pos[f], p)).collect();
            // Sources read the channel's IQ; the others the rate of what feeds them.
            let in_rate = ins.first().map_or(input_rate, |&(n, _)| nodes[n].out_rate);
            // A block with two inputs pairs their samples one to one, so both must run at one rate.
            if ins.iter().any(|&(n, _)| nodes[n].out_rate != in_rate) {
                return Err(format!("{}: its inputs run at different rates", spec.id));
            }
            let (block, out_rate) = blocks::make(spec, in_rate)?;
            let outs = kind_of(&spec.kind).map_or(0, |k| k.outputs.len());
            nodes.push(Node { block, inputs: ins, outs: (0..outs).map(|_| Buf::default()).collect(), in_rate, out_rate });
        }
        Ok(Self { graph, input_rate, nodes, order })
    }

    /// The rate of each block's output, by block id (for the parameter panel).
    pub fn rates(&self) -> BTreeMap<String, f64> {
        self.order.iter().zip(&self.nodes).map(|(&i, n)| (self.graph.blocks[i].id.clone(), n.out_rate)).collect()
    }

    pub fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        for i in 0..self.nodes.len() {
            let (done, rest) = self.nodes.split_at_mut(i);
            let node = &mut rest[0];
            let ins: Vec<&Buf> = node.inputs.iter().map(|&(n, p)| &done[n].outs[p]).collect();
            node.outs.iter_mut().for_each(Buf::clear);
            node.block.work(iq, &ins, &mut node.outs, out);
        }
    }

    /// Takes a new graph. With the same blocks and wiring only blocks whose parameters changed are
    /// rebuilt (the rest keep their state); if that changes a rate, or the wiring changed, all are.
    pub fn update(&mut self, graph: Graph) -> std::result::Result<(), String> {
        let same = graph.edges == self.graph.edges
            && graph.blocks.len() == self.graph.blocks.len()
            && graph.blocks.iter().zip(&self.graph.blocks).all(|(a, b)| a.id == b.id && a.kind == b.kind);
        if same {
            let changed = self.order.iter().enumerate().filter(|&(_, &i)| graph.blocks[i].params != self.graph.blocks[i].params);
            let fresh = changed
                .map(|(n, &i)| {
                    let (block, rate) = blocks::make(&graph.blocks[i], self.nodes[n].in_rate)?;
                    Ok((rate == self.nodes[n].out_rate).then_some((n, block)))
                })
                .collect::<std::result::Result<Vec<_>, String>>()?;
            if let Some(fresh) = fresh.into_iter().collect::<Option<Vec<_>>>() {
                for (n, block) in fresh {
                    self.nodes[n].block = block;
                }
                self.graph = graph;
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

    // "Receiver IQ" decimates to the rate the graph asks for, up to 2.5 MS/s.
    // shortcut: every flowgraph runs at up to 2.5 MS/s; add a per-instance rate hook to sdr-plugin-api when graphs get heavy.
    fn max_sample_rate(&self) -> Option<f64> {
        Some(2.5e6)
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
mod tests;
