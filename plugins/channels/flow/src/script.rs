//! The script block (GNU Radio's embedded Python block): a small function you write, in Rhai, run
//! on each run's samples or bits. Rhai is sandboxed: it has no file or network access, modules
//! and `eval` are off, `print` goes nowhere, and every call has a time limit and limits on the
//! size of what it builds. It runs in the browser too.
//!
//! The script sees `x` (this run's input: an array of numbers, or of bits 0 and 1), `rate` (the
//! input's rate) and `state` (a map kept from one run to the next); its last value is the output.

use crate::blocks::Block;
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use rhai::{Array, Dynamic, Engine, Map, Scope};
use sdr_core::PluginEvent;
use sdr_plugin_api::ChannelOutput;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use web_time::Instant;

type Made = Result<(Box<dyn Block>, f64), String>;

/// Elements in one array (about 16 bytes each), characters in one string, entries in one map.
const MAX_ARRAY: usize = 1 << 20;
const MAX_STRING: usize = 1 << 20;
const MAX_MAP: usize = 1 << 14;
/// The progress hook looks at the clock once per this many operations.
const CLOCK_EVERY: u64 = 1 << 10;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "script" | "script_bits" => (Box::new(Script::new(spec, rate)?), rate),
        _ => return crate::equaliser::make(spec, rate),
    };
    Ok(b)
}

/// A Rhai engine with no way out and a limit on time (per call, from `deadline` in µs since
/// `epoch`) and on the size of arrays, strings, maps, variables and calls.
fn sandbox(epoch: Instant, deadline: Arc<AtomicU64>) -> Engine {
    let mut e = Engine::new();
    e.set_max_array_size(MAX_ARRAY)
        .set_max_string_size(MAX_STRING)
        .set_max_map_size(MAX_MAP)
        .set_max_variables(256)
        .set_max_functions(64)
        .set_max_call_levels(32)
        .set_max_expr_depths(64, 32)
        .disable_symbol("eval")
        .on_print(|_| {})
        .on_debug(|_, _, _| {})
        .on_progress(move |ops| {
            let late = ops % CLOCK_EVERY == 0 && epoch.elapsed().as_micros() as u64 > deadline.load(Ordering::Relaxed);
            late.then_some(Dynamic::UNIT)
        });
    e
}

struct Script {
    id: String,
    bits: bool,
    engine: Engine,
    ast: rhai::AST,
    scope: Scope<'static>,
    /// The scope's length before a call: what a call adds is dropped after it.
    base: usize,
    epoch: Instant,
    deadline: Arc<AtomicU64>,
    limit_us: u64,
    /// Set once the script fails; it says so once and passes nothing until the graph is rebuilt.
    failed: bool,
}

impl Script {
    fn new(spec: &BlockSpec, rate: f64) -> Result<Self, String> {
        let (epoch, deadline) = (Instant::now(), Arc::new(AtomicU64::new(u64::MAX)));
        let engine = sandbox(epoch, deadline.clone());
        let ast = engine.compile(spec.text("code")).map_err(|e| format!("{}: the script: {e}", spec.id))?;
        let mut scope = Scope::new();
        scope.push_constant("rate", rate);
        scope.push("state", Map::new());
        let base = scope.len();
        let limit_us = (spec.num("time_ms").clamp(1.0, 10_000.0) * 1e3) as u64;
        Ok(Self { id: spec.id.clone(), bits: spec.kind == "script_bits", engine, ast, scope, base, epoch, deadline, limit_us, failed: false })
    }

    /// One call on `x`; the output array, or why not.
    fn call(&mut self, x: Array) -> Result<Array, String> {
        self.scope.push("x", x);
        self.deadline.store(self.epoch.elapsed().as_micros() as u64 + self.limit_us, Ordering::Relaxed);
        let r = self.engine.eval_ast_with_scope::<Dynamic>(&mut self.scope, &self.ast);
        self.scope.rewind(self.base);
        let v = r.map_err(|e| match *e {
            rhai::EvalAltResult::ErrorTerminated(..) => format!("it ran over its time limit of {} ms", self.limit_us / 1_000),
            e => e.to_string(),
        })?;
        let kind = v.type_name();
        v.try_cast::<Array>().ok_or_else(|| format!("its last value must be an array, not {kind}"))
    }
}

impl Block for Script {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], out: &mut ChannelOutput) {
        let empty = if self.bits { ins[0].b.is_empty() } else { ins[0].r.is_empty() };
        if self.failed || empty {
            return;
        }
        let x: Array = if self.bits { ins[0].b.iter().map(|&b| Dynamic::from_int(i64::from(b & 1))).collect() } else { ins[0].r.iter().map(|&v| Dynamic::from_float(f64::from(v))).collect() };
        let y = self.call(x).and_then(|y| {
            let num = |v: &Dynamic| v.as_float().ok().or_else(|| v.as_int().ok().map(|i| i as f64)).ok_or_else(|| format!("its output holds a {}, not a number", v.type_name()));
            if self.bits {
                outs[0].b = y.iter().map(|v| num(v).map(|n| u8::from(n != 0.0))).collect::<Result<_, _>>()?;
            } else {
                outs[0].r = y.iter().map(|v| num(v).map(|n| n as f32)).collect::<Result<_, _>>()?;
            }
            Ok(())
        });
        if let Err(e) = y {
            self.failed = true;
            outs[0].clear();
            let text = format!("the script stopped: {e}");
            out.events.push(PluginEvent { source: 0, kind: "flow_text".into(), payload: json!({ "block": self.id, "text": text }) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks;
    use serde_json::{Value, json};

    fn script(kind: &str, code: &str, time_ms: f64) -> Box<dyn Block> {
        let params = json!({ "code": code, "time_ms": time_ms });
        let spec = BlockSpec { id: "s".into(), kind: kind.into(), params: serde_json::from_value(params).unwrap(), pos: [0.0; 2] };
        blocks::make(&spec, 1_000.0).unwrap().0
    }

    fn run(b: &mut dyn Block, input: Buf) -> (Buf, Vec<Value>) {
        let mut outs = vec![Buf::default()];
        let mut out = ChannelOutput::default();
        b.work(&[], &[&input], &mut outs, &mut out);
        (outs.remove(0), out.events.into_iter().map(|e| e.payload).collect())
    }

    #[test]
    fn script_maps_samples_and_bits_and_keeps_state() {
        let mut b = script("script", "x.map(|v| v * 2.0 + rate / 1000.0)", 50.0);
        assert_eq!(run(b.as_mut(), Buf { r: vec![1.0, -0.5], ..Default::default() }).0.r, [3.0, 0.0]);

        // A running sum over runs, kept in `state`; what a run declares does not pile up.
        let code = "if !(\"sum\" in state) { state.sum = 0.0 } let y = []; for v in x { state.sum += v; y.push(state.sum); } y";
        let mut b = script("script", code, 50.0);
        for _ in 0..300 {
            run(b.as_mut(), Buf { r: vec![1.0], ..Default::default() });
        }
        assert_eq!(run(b.as_mut(), Buf { r: vec![1.0, 1.0], ..Default::default() }).0.r, [301.0, 302.0]);

        let mut b = script("script_bits", "x.map(|b| 1 - b)", 50.0);
        assert_eq!(run(b.as_mut(), Buf { b: vec![1, 0, 0, 1], ..Default::default() }).0.b, [0, 1, 1, 0]);
    }

    #[test]
    fn script_bad_input_is_refused_or_reported_once() {
        let spec = BlockSpec { id: "s".into(), kind: "script".into(), params: serde_json::from_value(json!({ "code": "x.map(|v| v *" })).unwrap(), pos: [0.0; 2] };
        assert!(blocks::make(&spec, 1e3).err().unwrap().contains("s: the script"));

        let mut b = script("script", "42", 50.0);
        let (o, ev) = run(b.as_mut(), Buf { r: vec![1.0], ..Default::default() });
        assert!(o.r.is_empty() && ev[0]["text"].as_str().unwrap().contains("must be an array"), "{ev:?}");
        assert!(run(b.as_mut(), Buf { r: vec![1.0], ..Default::default() }).1.is_empty(), "said once, then quiet");

        let mut b = script("script", "[\"a\"]", 50.0);
        assert!(run(b.as_mut(), Buf { r: vec![1.0], ..Default::default() }).1[0]["text"].as_str().unwrap().contains("not a number"));
    }

    #[test]
    fn script_endless_loop_and_large_allocation_are_stopped() {
        let t = Instant::now();
        let mut b = script("script", "loop { }", 20.0);
        let ev = run(b.as_mut(), Buf { r: vec![1.0], ..Default::default() }).1;
        assert!(ev[0]["text"].as_str().unwrap().contains("time limit of 20 ms"), "{ev:?}");
        assert!(t.elapsed().as_secs_f64() < 2.0, "stopped in {:?}", t.elapsed());

        for code in ["let a = []; a.pad(100000000, 0.0); a", "let s = \"x\"; loop { s += s; }", "let a = [0]; loop { a = [a, a]; }", "fn f(n) { f(n + 1) } f(0)"] {
            let mut b = script("script", code, 2_000.0);
            let t = Instant::now();
            let ev = run(b.as_mut(), Buf { r: vec![1.0], ..Default::default() }).1;
            assert_eq!(ev.len(), 1, "{code}: {ev:?}");
            assert!(t.elapsed().as_secs_f64() < 2.0, "{code}: stopped by the time limit, not its size");
        }
        // No way out of the sandbox.
        for code in ["import \"x\" as y; x", "eval(\"x\")"] {
            let spec = BlockSpec { id: "s".into(), kind: "script".into(), params: serde_json::from_value(json!({ "code": code })).unwrap(), pos: [0.0; 2] };
            assert!(blocks::make(&spec, 1e3).is_err(), "{code}");
        }
    }
}
