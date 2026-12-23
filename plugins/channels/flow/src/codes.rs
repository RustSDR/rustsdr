//! FEC blocks on a code the user gives: a trellis decoded by Viterbi or BCJR (max-log-MAP), an
//! LDPC code by its parity checks (normalised min-sum belief propagation), and the 5G polar code
//! (`sdr_dsp::polar`: successive-cancellation list decoding). Written from the textbook
//! algorithms. Soft bits in are > 0 for 1, as the Viterbi block takes them.

use crate::blocks::Block;
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use sdr_dsp::polar::Polar;
use sdr_plugin_api::ChannelOutput;

type Made = Result<(Box<dyn Block>, f64), String>;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let n = |k: &str| spec.num(k);
    let id = &spec.id;
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "trellis_viterbi" | "trellis_bcjr" => {
            let fsm = Fsm::parse(spec).map_err(|e| format!("{id}: {e}"))?;
            let depth = (n("block") as usize).clamp(4, 100_000);
            // Each step takes `bits` soft values and gives log2(inputs) bits.
            let out_rate = rate * fsm.k as f64 / fsm.bits as f64;
            let fresh = vec![0.0; fsm.states()];
            let b: Box<dyn Block> = if spec.kind == "trellis_viterbi" {
                Box::new(TrellisViterbi { fsm, depth, metric: fresh, steps: Vec::new(), soft: Vec::new() })
            } else {
                Box::new(TrellisBcjr { fsm, block: depth, soft: Vec::new() })
            };
            (b, out_rate)
        }
        "ldpc" => {
            let len = (n("n") as usize).clamp(2, 65_536);
            let checks = parse_checks(&spec.text("checks"), len).map_err(|e| format!("{id}: {e}"))?;
            let keep = match n("keep") as usize {
                0 => len,
                k => k.min(len),
            };
            (Box::new(Ldpc { len, checks, keep, iterations: (n("iterations") as usize).clamp(1, 1000), soft: Vec::new() }), rate * keep as f64 / len as f64)
        }
        "polar" => {
            let (k, e) = (n("k") as usize, n("e") as usize);
            let code = Polar::try_new(k, e, 9, spec.choice("interleave") == 0).ok_or_else(|| format!("{id}: no polar code carries K = {k} bits in E = {e} (E must be at least N, K at most 164)"))?;
            (Box::new(PolarBlock { code, e, list: (n("list") as usize).clamp(1, 32), crc: spec.choice("crc") == 0, soft: Vec::new() }), rate * k as f64 / e as f64)
        }
        _ => return crate::sinks::make(spec, rate),
    };
    Ok(b)
}

/// A trellis as a finite-state machine: for state s and input i, `next[s * inputs + i]` and the
/// output symbol `out[…]`, sent as `bits` bits, MSB first.
struct Fsm {
    inputs: usize,
    /// Bits per input symbol (log2 of `inputs`).
    k: usize,
    bits: usize,
    next: Vec<usize>,
    out: Vec<usize>,
}

impl Fsm {
    fn parse(spec: &BlockSpec) -> Result<Self, String> {
        let list = |key: &str| -> Result<Vec<usize>, String> {
            let t = spec.text(key);
            t.split([',', ' ', ';']).filter(|s| !s.is_empty()).map(|s| s.parse::<usize>().map_err(|_| format!("\"{s}\" in the {key} table is not a whole number"))).collect()
        };
        let inputs = spec.num("inputs") as usize;
        let bits = spec.num("bits") as usize;
        if !inputs.is_power_of_two() || !(2..=256).contains(&inputs) {
            return Err("inputs per step must be 2, 4, 8 … 256".into());
        }
        if !(1..=16).contains(&bits) {
            return Err("bits per output symbol must be 1 to 16".into());
        }
        let (next, out) = (list("next")?, list("outputs")?);
        let states = next.len() / inputs;
        if states == 0 || next.len() != states * inputs || out.len() != next.len() {
            return Err(format!("the next-state and output tables need one entry per state and input ({} and {} for {inputs} inputs)", next.len(), out.len()));
        }
        if next.iter().any(|&s| s >= states) {
            return Err(format!("a next state is not one of the {states} states"));
        }
        if out.iter().any(|&o| o >> bits != 0) {
            return Err(format!("an output symbol does not fit in {bits} bits"));
        }
        Ok(Self { inputs, k: inputs.trailing_zeros() as usize, bits, next, out })
    }

    fn states(&self) -> usize {
        self.next.len() / self.inputs
    }

    /// Correlation of each output symbol with one step's soft values (higher is likelier).
    fn branch(&self, soft: &[f32]) -> Vec<f32> {
        (0..1usize << self.bits).map(|o| soft.iter().enumerate().map(|(b, &v)| if o >> (self.bits - 1 - b) & 1 == 1 { v } else { -v }).sum::<f32>() * 0.5).collect()
    }
}

/// Streaming Viterbi: after each run, traces back from the best state and gives out every step
/// but the newest `depth`, whose decisions may still change.
struct TrellisViterbi {
    fsm: Fsm,
    depth: usize,
    metric: Vec<f32>,
    /// Per step, per state: the (state, input) it came from.
    steps: Vec<Vec<(u32, u32)>>,
    soft: Vec<f32>,
}
impl TrellisViterbi {
    fn step(&mut self, soft: &[f32]) {
        let f = &self.fsm;
        let bm = f.branch(soft);
        let mut next = vec![f32::NEG_INFINITY; f.states()];
        let mut from = vec![(0u32, 0u32); f.states()];
        for (s, &m) in self.metric.iter().enumerate() {
            for i in 0..f.inputs {
                let t = s * f.inputs + i;
                let c = m + bm[f.out[t]];
                if c > next[f.next[t]] {
                    next[f.next[t]] = c;
                    from[f.next[t]] = (s as u32, i as u32);
                }
            }
        }
        // Renormalised so the best is 0; a state no path reaches stays out of reach.
        let top = next.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        self.metric = next.into_iter().map(|m| m - top).collect();
        self.steps.push(from);
    }
}
impl Block for TrellisViterbi {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.soft.extend_from_slice(&ins[0].r);
        let bits = self.fsm.bits;
        let whole = self.soft.len() / bits * bits;
        let soft = std::mem::take(&mut self.soft);
        for s in soft[..whole].chunks(bits) {
            self.step(s);
        }
        self.soft.extend_from_slice(&soft[whole..]);
        if self.steps.len() <= self.depth {
            return;
        }
        let mut state = (0..self.metric.len()).max_by(|&a, &b| self.metric[a].total_cmp(&self.metric[b])).unwrap_or(0);
        let give = self.steps.len() - self.depth;
        let mut inputs = vec![0u32; self.steps.len()];
        for (t, from) in self.steps.iter().enumerate().rev() {
            let (s, i) = from[state];
            inputs[t] = i;
            state = s as usize;
        }
        let k = self.fsm.k;
        outs[0].b.extend(inputs[..give].iter().flat_map(|&i| (0..k).rev().map(move |b| (i >> b & 1) as u8)));
        self.steps.drain(..give);
    }
}

/// BCJR (max-log-MAP) on blocks of `block` steps, the start and end states unknown: per input
/// bit, the best path with it 1 minus the best with it 0 (> 0 is 1), MSB first.
struct TrellisBcjr {
    fsm: Fsm,
    block: usize,
    soft: Vec<f32>,
}
impl TrellisBcjr {
    fn decode(&self, soft: &[f32], out: &mut Vec<f32>) {
        let f = &self.fsm;
        let (ns, steps) = (f.states(), soft.len() / f.bits);
        let bms: Vec<Vec<f32>> = soft.chunks(f.bits).map(|s| f.branch(s)).collect();
        let norm = |v: &mut Vec<f32>| {
            let top = v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            v.iter_mut().for_each(|x| *x -= top);
        };
        let mut alpha = vec![vec![0.0f32; ns]];
        for bm in &bms {
            let a = alpha.last().unwrap();
            let mut next = vec![f32::NEG_INFINITY; ns];
            for t in 0..ns * f.inputs {
                let c = a[t / f.inputs] + bm[f.out[t]];
                next[f.next[t]] = next[f.next[t]].max(c);
            }
            norm(&mut next);
            alpha.push(next);
        }
        let mut beta = vec![vec![0.0f32; ns]; steps + 1];
        for (n, bm) in bms.iter().enumerate().rev() {
            let mut b = vec![f32::NEG_INFINITY; ns];
            for t in 0..ns * f.inputs {
                b[t / f.inputs] = b[t / f.inputs].max(bm[f.out[t]] + beta[n + 1][f.next[t]]);
            }
            norm(&mut b);
            beta[n] = b;
        }
        for (n, bm) in bms.iter().enumerate() {
            let mut best = vec![[f32::NEG_INFINITY; 2]; f.k];
            for t in 0..ns * f.inputs {
                let m = alpha[n][t / f.inputs] + bm[f.out[t]] + beta[n + 1][f.next[t]];
                let i = t % f.inputs;
                for (b, best) in best.iter_mut().enumerate() {
                    let one = i >> (f.k - 1 - b) & 1;
                    best[one] = best[one].max(m);
                }
            }
            out.extend(best.iter().map(|[zero, one]| one - zero));
        }
    }
}
impl Block for TrellisBcjr {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.soft.extend_from_slice(&ins[0].r);
        let size = self.block * self.fsm.bits;
        while self.soft.len() >= size {
            let block: Vec<f32> = self.soft.drain(..size).collect();
            self.decode(&block, &mut outs[0].r);
        }
    }
}

/// Checks as bit positions: "0 1 2 4; 0 1 3 5".
fn parse_checks(text: &str, n: usize) -> Result<Vec<Vec<usize>>, String> {
    let checks: Vec<Vec<usize>> = text
        .split([';', '\n'])
        .filter(|r| !r.trim().is_empty())
        .map(|r| r.split([',', ' ']).filter(|s| !s.is_empty()).map(|s| s.parse::<usize>().map_err(|_| format!("\"{s}\" in the checks is not a bit position"))).collect())
        .collect::<Result<_, _>>()?;
    if checks.is_empty() || checks.iter().any(|c| c.len() < 2) {
        return Err("give each check two bit positions or more, checks separated by semicolons".into());
    }
    if checks.iter().flatten().any(|&b| b >= n) {
        return Err(format!("a check names a bit past the codeword's {n}"));
    }
    Ok(checks)
}

/// Normalised min-sum: each check tells each of its bits the sign product and the smallest
/// magnitude of its other bits (times 0.75), until every check holds.
struct Ldpc {
    len: usize,
    checks: Vec<Vec<usize>>,
    keep: usize,
    iterations: usize,
    soft: Vec<f32>,
}
impl Ldpc {
    fn decode(&self, llr: &[f32]) -> Option<Vec<u8>> {
        let mut msg: Vec<Vec<f32>> = self.checks.iter().map(|c| vec![0.0; c.len()]).collect();
        for _ in 0..=self.iterations {
            let mut total = llr.to_vec();
            for (c, m) in self.checks.iter().zip(&msg) {
                c.iter().zip(m).for_each(|(&b, &v)| total[b] += v);
            }
            let bits: Vec<u8> = total.iter().map(|&v| u8::from(v > 0.0)).collect();
            if self.checks.iter().all(|c| c.iter().fold(0, |a, &b| a ^ bits[b]) == 0) {
                return Some(bits);
            }
            for (c, m) in self.checks.iter().zip(&mut msg) {
                let ins: Vec<f32> = c.iter().zip(m.iter()).map(|(&b, &v)| total[b] - v).collect();
                for (j, out) in m.iter_mut().enumerate() {
                    let others = ins.iter().enumerate().filter(|&(x, _)| x != j).map(|(_, &v)| v);
                    let (sign, mag) = others.fold((1.0f32, f32::INFINITY), |(s, m), v| (if v < 0.0 { -s } else { s }, m.min(v.abs())));
                    *out = 0.75 * sign * mag;
                }
            }
        }
        None
    }
}
impl Block for Ldpc {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.soft.extend_from_slice(&ins[0].r);
        while self.soft.len() >= self.len {
            let cw: Vec<f32> = self.soft.drain(..self.len).collect();
            if let Some(bits) = self.decode(&cw) {
                outs[0].b.extend_from_slice(&bits[..self.keep]);
            }
        }
    }
}

struct PolarBlock {
    code: Polar,
    e: usize,
    list: usize,
    crc: bool,
    soft: Vec<f32>,
}
impl Block for PolarBlock {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.soft.extend_from_slice(&ins[0].r);
        while self.soft.len() >= self.e {
            // The polar decoder takes positive for 0.
            let llr: Vec<f32> = self.soft.drain(..self.e).map(|v| -v).collect();
            let crc = self.crc;
            let ok = |c: &[u8]| !crc || crc24c_ok(c);
            if let Some(bits) = self.code.decode(&llr, self.list, ok) {
                outs[0].b.extend(bits);
            }
        }
    }
}

/// The last 24 bits are the CRC-24C (0xB2B117) of the rest, as 5G's PBCH and DCI carry it.
pub fn crc24c_ok(c: &[u8]) -> bool {
    let Some(k) = c.len().checked_sub(24) else { return false };
    sdr_dsp::crc::crc24_bits(c[..k].iter().map(|&b| b == 1), 0xB2_B117, 0) == c[k..].iter().fold(0u32, |v, &b| v << 1 | b as u32)
}
