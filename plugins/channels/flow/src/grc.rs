//! GNU Radio Companion (.grc, the YAML format of GNU Radio 3.8 and later) import: a small YAML
//! reader, a table from GNU Radio block ids to ours, parameters kept as expressions of the
//! imported variables, and a report of what was left out. A block with no match becomes a
//! placeholder, which keeps the graph from running until it is replaced.

use crate::{BlockSpec, Control, Edge, Graph, Variable, eval, variables};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// How a GNU Radio parameter becomes ours: a number times a scale, a choice by value, text, or
/// a fixed value whatever GNU Radio says.
enum Conv {
    Num(f64),
    Pick(&'static [(&'static str, &'static str)]),
    Text,
    Set(&'static str),
}
use Conv::{Num, Pick, Set, Text};
const N: Conv = Num(1.0);

/// A GNU Radio id (or "id:type") and our kind ("" to wire through it or drop it), how many places
/// its output ports move, and its parameters (GNU Radio's, ours, conversion).
struct Row(&'static str, &'static str, usize, &'static [(&'static str, &'static str, Conv)]);

const WAVES: &[(&str, &str)] = &[("analog.GR_COS_WAVE", "tone"), ("analog.GR_SIN_WAVE", "tone"), ("analog.GR_CONST_WAVE", "constant"), ("analog.GR_SQR_WAVE", "square"), ("analog.GR_TRI_WAVE", "triangle"), ("analog.GR_SAW_WAVE", "sawtooth")];
const PAD: &[(&str, &str)] = &[("complex", "complex"), ("float", "real"), ("byte", "bytes"), ("message", "packets")];
const ORDER: &[(&str, &str)] = &[("2", "bpsk"), ("4", "qpsk"), ("8", "8psk")];

const TABLE: &[Row] = &[
    Row("osmosdr_source", "iq_in", 0, &[("sample_rate", "rate_hz", N)]),
    Row("rtlsdr_source", "iq_in", 0, &[("sample_rate", "rate_hz", N)]),
    Row("soapy_rtlsdr_source", "iq_in", 0, &[("samp_rate", "rate_hz", N)]),
    Row("soapy_hackrf_source", "iq_in", 0, &[("samp_rate", "rate_hz", N)]),
    Row("soapy_custom_source", "iq_in", 0, &[("samp_rate", "rate_hz", N)]),
    Row("uhd_usrp_source", "iq_in", 0, &[("samp_rate", "rate_hz", N)]),
    Row("analog_sig_source_x", "signal_source", 0, &[("samp_rate", "rate_hz", N), ("freq", "freq_hz", N), ("amp", "amplitude", N), ("waveform", "wave", Pick(WAVES))]),
    Row("analog_noise_source_x", "noise_source", 0, &[("amp", "amplitude", N), ("noise_type", "dist", Pick(&[("analog.GR_GAUSSIAN", "gaussian"), ("analog.GR_UNIFORM", "uniform")]))]),
    Row("blocks_file_source", "file_source", 0, &[("file", "path", Text)]),
    Row("blocks_wavfile_source", "file_source", 0, &[("file", "path", Text)]),
    Row("blocks_throttle", "", 0, &[]),
    Row("blocks_throttle2", "", 0, &[]),
    Row("blocks_copy", "", 0, &[]),
    Row("blocks_null_sink", "", 0, &[]),
    Row("low_pass_filter", "xlating_fir", 0, &[("cutoff_freq", "cutoff_hz", N), ("decim", "factor", N)]),
    Row("high_pass_filter", "high_pass", 0, &[("cutoff_freq", "cutoff_hz", N)]),
    Row("band_pass_filter", "band_pass", 0, &[("low_cutoff_freq", "low_hz", N), ("high_cutoff_freq", "high_hz", N)]),
    Row("band_reject_filter", "band_reject", 0, &[("low_cutoff_freq", "low_hz", N), ("high_cutoff_freq", "high_hz", N)]),
    Row("freq_xlating_fir_filter_xxx", "xlating_fir", 0, &[("center_freq", "freq_hz", N), ("decim", "factor", N)]),
    Row("freq_xlating_fft_filter_ccc", "fft_xlating", 0, &[("center_freq", "freq_hz", N), ("decim", "factor", N)]),
    Row("pfb_channelizer_ccf", "channelizer", 0, &[("nchans", "channels", N)]),
    Row("digital_cma_equalizer_cc", "cma", 0, &[("num_taps", "taps", N), ("mu", "mu", N), ("modulus", "modulus", N), ("sps", "sps", N)]),
    Row("digital_header_payload_demux", "header_payload_tags", 0, &[("header_len", "header", N), ("trigger_tag_key", "trigger", Text), ("length_tag_key", "length_key", Text)]),
    Row("root_raised_cosine_filter", "rrc", 0, &[("sym_rate", "baud", N), ("alpha", "rolloff", N)]),
    Row("hilbert_fc", "hilbert", 0, &[("num_taps", "taps", N)]),
    Row("analog_fm_deemph", "deemphasis", 0, &[("tau", "tau_us", Num(1e6))]),
    Row("dc_blocker_xx:ff", "dc_block", 0, &[]),
    Row("single_pole_iir_filter_xx:float", "single_pole_iir", 0, &[("alpha", "alpha", N)]),
    Row("analog_quadrature_demod_cf", "fm_demod", 0, &[]),
    Row("analog_agc_xx:float", "agc", 0, &[]),
    Row("analog_agc_xx:complex", "complex_agc", 0, &[("reference", "reference", N)]),
    Row("analog_agc2_xx:complex", "complex_agc", 0, &[("reference", "reference", N)]),
    Row("analog_pwr_squelch_xx:cc", "squelch", 0, &[("threshold", "threshold_db", N)]),
    Row("digital_costas_loop_cc", "costas", 0, &[("w", "loop_bw", N), ("order", "order", Pick(ORDER))]),
    Row("digital_fll_band_edge_cc", "fll", 0, &[("rolloff", "rolloff", N), ("filter_size", "taps", N), ("w", "loop_bw", N)]),
    Row("digital_symbol_sync_xx", "symbol_sync", 0, &[("loop_bw", "loop_bw", N)]),
    Row("digital_clock_recovery_mm_xx", "symbol_sync", 0, &[("", "ted", Set("mueller-muller"))]),
    Row("blocks_complex_to_mag", "complex_to", 0, &[("", "part", Set("magnitude"))]),
    Row("blocks_complex_to_mag_squared", "complex_to", 0, &[("", "part", Set("power"))]),
    Row("blocks_complex_to_arg", "complex_to", 0, &[("", "part", Set("phase"))]),
    Row("blocks_complex_to_real", "complex_to", 0, &[("", "part", Set("real"))]),
    Row("blocks_complex_to_imag", "complex_to", 0, &[("", "part", Set("imaginary"))]),
    Row("blocks_float_to_complex", "float_to_complex", 0, &[]),
    Row("blocks_multiply_const_vxx:float", "math", 0, &[("", "op", Set("multiply")), ("const", "value", N)]),
    Row("blocks_multiply_const_ff", "math", 0, &[("", "op", Set("multiply")), ("k", "value", N)]),
    Row("blocks_add_const_vxx:float", "math", 0, &[("", "op", Set("add")), ("const", "value", N)]),
    Row("blocks_add_const_ff", "math", 0, &[("", "op", Set("add")), ("k", "value", N)]),
    Row("blocks_abs_xx:float", "math", 0, &[("", "op", Set("absolute"))]),
    Row("blocks_add_xx:complex", "add", 0, &[]),
    Row("blocks_multiply_xx:complex", "multiply", 0, &[]),
    Row("blocks_conjugate_cc", "conjugate", 0, &[]),
    Row("blocks_moving_average_xx:float", "moving_average", 0, &[("length", "length", N)]),
    Row("blocks_threshold_ff", "threshold", 0, &[("low", "low", N), ("high", "high", N)]),
    Row("blocks_integrate_xx:cc", "integrate", 0, &[("decim", "length", N)]),
    Row("goertzel_fc", "goertzel", 0, &[("freq", "freq_hz", N), ("len", "length", N)]),
    Row("blocks_delay:complex", "delay", 0, &[("delay", "samples", N)]),
    Row("blocks_skiphead:complex", "skip_head", 0, &[("num_items", "samples", N)]),
    Row("blocks_head:complex", "head", 0, &[("num_items", "samples", N)]),
    Row("blocks_keep_one_in_n:complex", "keep_1_in_n", 0, &[("n", "n", N)]),
    Row("blocks_interleave:float", "interleave", 0, &[]),
    Row("blocks_deinterleave:float", "deinterleave", 0, &[]),
    Row("blocks_selector:complex", "selector", 0, &[("input_index", "input", Pick(&[("0", "first"), ("1", "second")]))]),
    Row("blocks_sample_and_hold_xx:float", "sample_and_hold", 0, &[]),
    Row("digital_binary_slicer_fb", "slicer", 0, &[]),
    Row("digital_diff_decoder_bb", "diff_decode", 0, &[]),
    Row("digital_descrambler_bb", "descrambler", 0, &[]),
    Row("digital_correlate_access_code_bb", "access_code", 1, &[("access_code", "code", Text), ("threshold", "errors", N)]),
    Row("digital_correlate_access_code_tag_xx", "access_code", 1, &[("access_code", "code", Text), ("threshold", "errors", N)]),
    Row("digital_hdlc_deframer_bp", "hdlc", 0, &[]),
    Row("pdu_tagged_stream_to_pdu", "burst_to_pdu", 0, &[("tag", "start", Text)]),
    Row("blocks_tagged_stream_to_pdu", "burst_to_pdu", 0, &[("tag", "start", Text)]),
    Row("audio_sink", "audio_out", 0, &[]),
    Row("blocks_message_debug", "text_out", 0, &[("", "format", Set("hex"))]),
    Row("qtgui_time_sink_x:float", "scope", 0, &[]),
    Row("qtgui_freq_sink_x", "spectrum", 0, &[]),
    Row("qtgui_waterfall_sink_x", "spectrum", 0, &[]),
    Row("qtgui_const_sink_x", "constellation", 0, &[]),
    Row("qtgui_histogram_sink_x", "histogram", 0, &[]),
    Row("qtgui_number_sink", "number", 0, &[]),
    Row("pad_source", "pad_in", 0, &[("type", "type", Pick(PAD))]),
    Row("pad_sink", "pad_out", 0, &[("type", "type", Pick(PAD))]),
];

/// Reads a .grc file: the graph, and one line for each thing that was left out or changed.
pub fn import_grc(text: &str) -> Result<(Graph, Vec<String>), String> {
    let doc = yaml(text)?;
    let list = doc["blocks"].as_array().ok_or("this is not a GNU Radio .grc file (no blocks)")?;
    let mut g = Graph::default();
    let mut report = Vec::new();
    let s = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    };
    // Variables first, so the blocks' expressions can be checked against them.
    for b in list {
        let (p, name) = (&b["parameters"], s(&b["name"]));
        let mut v = Variable { name: name.clone(), value: number_or_text(&s(&p["value"])), ..Default::default() };
        match b["id"].as_str().unwrap_or_default() {
            "variable" | "variable_qtgui_entry" | "parameter" => {}
            "variable_qtgui_range" => {
                let num = |k: &str| eval(&s(&p[k]), &|_| None).unwrap_or(0.0);
                (v.control, v.min, v.max) = (Control::Slider, num("start"), num("stop"));
            }
            "variable_qtgui_chooser" => {
                v.control = Control::Choice;
                let opts = s(&p["options"]);
                let opts = opts.trim().trim_start_matches('[').trim_end_matches(']');
                v.choices = if opts.trim().is_empty() {
                    let n = s(&p["num_opts"]).parse().unwrap_or(0);
                    (0..n).map(|i| number_or_text(&s(&p[format!("option{i}")]))).collect()
                } else {
                    opts.split(',').map(|o| number_or_text(o.trim())).collect()
                };
            }
            _ => continue,
        }
        g.variables.push(v);
    }
    let vals = variables(&g, &BTreeMap::new());
    for v in &g.variables {
        if let (Value::String(t), Some(Value::String(_))) = (&v.value, vals.get(&v.name)) {
            report.push(format!("variable {}: \"{t}\" is not plain arithmetic; kept as text", v.name));
        }
    }
    let num = |e: &str| eval(e, &|n| vals.get(n).and_then(Value::as_f64));
    // Blocks to wire through, and to leave out with their connections.
    let (mut through, mut out) = (Vec::new(), Vec::new());
    let mut shift = BTreeMap::new();
    for b in list {
        let (id, name, p) = (s(&b["id"]), s(&b["name"]), &b["parameters"]);
        if id.starts_with("variable") || matches!(id.as_str(), "parameter" | "options" | "import" | "note" | "snippet") {
            continue;
        }
        match b["states"]["state"].as_str() {
            Some("disabled") => {
                report.push(format!("{name} ({id}) is disabled in GNU Radio; left out"));
                out.push(name);
                continue;
            }
            Some("bypassed") => {
                through.push(name);
                continue;
            }
            _ => {}
        }
        let typed = format!("{id}:{}", s(&p["type"]));
        let pos = b["states"]["coordinate"].as_array().map_or([0.0; 2], |c| [c[0].as_f64().unwrap_or(0.0) as f32, c.get(1).and_then(Value::as_f64).unwrap_or(0.0) as f32]);
        let Some(row) = TABLE.iter().find(|r| r.0 == typed).or_else(|| TABLE.iter().find(|r| r.0 == id)) else {
            report.push(format!("{name}: GNU Radio's {id} has no match here; a placeholder stands in and its connections are left out"));
            out.push(name.clone());
            g.blocks.push(BlockSpec { id: name, kind: "placeholder".into(), params: [("grc_id".to_string(), json!(id))].into(), pos });
            continue;
        };
        if row.1.is_empty() {
            through.push(name);
            continue;
        }
        let mut params = BTreeMap::new();
        for (gr, ours, conv) in row.3 {
            let raw = s(&p[*gr]);
            let value = match conv {
                Set(v) => json!(v),
                Text => json!(raw.trim().trim_matches(|c| c == '\'' || c == '"')),
                Pick(table) => match table.iter().find(|(g, _)| *g == raw.trim().trim_matches('\'')) {
                    Some((_, o)) => json!(o),
                    None => {
                        report.push(format!("{name}: {gr} = {raw} has no match here; left at its default"));
                        continue;
                    }
                },
                Num(scale) => {
                    let e = if *scale == 1.0 { raw.clone() } else { format!("({raw}) * {scale}") };
                    match num(&e) {
                        // A plain number stays a number; an expression stays live with its variables.
                        Ok(x) if raw.trim().parse::<f64>().is_ok() => json!(x),
                        Ok(_) => json!(e),
                        Err(err) => {
                            if !raw.is_empty() {
                                report.push(format!("{name}: {gr} = {raw}: {err}; left at its default"));
                            }
                            continue;
                        }
                    }
                }
            };
            params.insert(ours.to_string(), value);
        }
        shift.insert(name.clone(), row.2);
        g.blocks.push(BlockSpec { id: name, kind: row.1.into(), params, pos });
    }
    // Connections: [from, port, to, port]; a message port's name counts as port 0.
    let port = |v: &Value| v.as_u64().map(|n| n as usize).or_else(|| v.as_str()?.parse().ok()).unwrap_or(0);
    let mut edges: Vec<Edge> = doc["connections"]
        .as_array()
        .map(|c| c.iter().filter_map(|e| Some((s(e.get(0)?), port(e.get(1)?), s(e.get(2)?), port(e.get(3)?)))).collect())
        .unwrap_or_default();
    for t in &through {
        let into: Vec<(String, usize)> = edges.iter().filter(|e| &e.2 == t).map(|e| (e.0.clone(), e.1)).collect();
        let from: Vec<(String, usize)> = edges.iter().filter(|e| &e.0 == t).map(|e| (e.2.clone(), e.3)).collect();
        edges.retain(|e| &e.0 != t && &e.2 != t);
        if let Some((a, ap)) = into.first() {
            edges.extend(from.into_iter().map(|(b, bp)| (a.clone(), *ap, b, bp)));
        }
    }
    edges.retain(|e| !out.contains(&e.0) && !out.contains(&e.2));
    for e in &mut edges {
        e.1 += shift.get(&e.0).copied().unwrap_or(0);
    }
    g.edges = edges;
    Ok((g, report))
}

/// A number when the text is one, else the text (an expression or a name).
fn number_or_text(t: &str) -> Value {
    let t = t.trim();
    t.parse::<f64>().map_or_else(|_| json!(t.trim_matches(|c| c == '\'' || c == '"')), |x| json!(x))
}

/// The YAML that .grc files use: block maps and lists (a list may sit at its key's indent), flow
/// lists and maps on one line, quoted and plain scalars, and `|` / `>` block text.
// shortcut: no anchors, tags or quoted text over several lines; .grc files do not use them.
pub fn yaml(text: &str) -> Result<Value, String> {
    let lines = text
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#') && t != "---"
        })
        .map(|l| (l.len() - l.trim_start().len(), l.trim().to_string()))
        .collect();
    let mut y = Yaml { lines, i: 0 };
    let v = y.block(0)?;
    match y.lines.get(y.i) {
        Some((_, t)) => Err(format!("YAML: cannot read \"{t}\"")),
        None => Ok(v),
    }
}

struct Yaml {
    lines: Vec<(usize, String)>,
    i: usize,
}

fn is_item(t: &str) -> bool {
    t == "-" || t.starts_with("- ")
}

impl Yaml {
    fn block(&mut self, indent: usize) -> Result<Value, String> {
        match self.lines.get(self.i) {
            Some((ind, t)) if *ind >= indent && is_item(t) => self.list(*ind),
            Some((ind, _)) if *ind >= indent => self.map(*ind),
            _ => Ok(Value::Null),
        }
    }

    fn list(&mut self, ind: usize) -> Result<Value, String> {
        let mut out = Vec::new();
        while let Some((i, t)) = self.lines.get(self.i).cloned() {
            if i != ind || !is_item(&t) {
                break;
            }
            let rest = t[1..].trim_start();
            if rest.is_empty() {
                self.i += 1;
                out.push(self.block(ind + 1)?);
            } else if key(rest).is_some() {
                // "- key: value" opens a map whose keys line up with "key".
                let at = ind + t.len() - rest.len();
                self.lines[self.i] = (at, rest.to_string());
                out.push(self.map(at)?);
            } else {
                self.i += 1;
                out.push(scalar(rest)?);
            }
        }
        Ok(Value::Array(out))
    }

    fn map(&mut self, ind: usize) -> Result<Value, String> {
        let mut out = Map::new();
        while let Some((i, t)) = self.lines.get(self.i).cloned() {
            if i < ind || (i == ind && is_item(&t)) {
                break;
            }
            let (k, v) = key(&t).filter(|_| i == ind).ok_or_else(|| format!("YAML: cannot read \"{t}\""))?;
            self.i += 1;
            let value = match v.trim() {
                "" => match self.lines.get(self.i) {
                    Some((n, t)) if *n > ind || (*n == ind && is_item(t)) => {
                        let n = *n;
                        self.block(n)?
                    }
                    _ => Value::Null,
                },
                b if b.starts_with('|') || b.starts_with('>') => {
                    let start = self.i;
                    while self.lines.get(self.i).is_some_and(|(n, _)| *n > ind) {
                        self.i += 1;
                    }
                    let base = self.lines[start..self.i].iter().map(|l| l.0).min().unwrap_or(0);
                    let sep = if b.starts_with('|') { "\n" } else { " " };
                    json!(self.lines[start..self.i].iter().map(|(n, l)| format!("{}{l}", " ".repeat(n - base))).collect::<Vec<_>>().join(sep))
                }
                s => scalar(s)?,
            };
            out.insert(k, value);
        }
        Ok(Value::Object(out))
    }
}

/// "key: value" or "key:" (the key may be quoted): the key and the rest.
fn key(t: &str) -> Option<(String, &str)> {
    if t.starts_with('[') || t.starts_with('{') {
        return None;
    }
    let end = match t.chars().next()? {
        q @ ('\'' | '"') => t[1..].find(q)? + 2,
        _ => t.find(": ").or_else(|| t.ends_with(':').then(|| t.len() - 1))?,
    };
    let rest = t[end..].strip_prefix(':')?;
    if !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    let k = &t[..end];
    Some((k.trim_matches(|c| c == '\'' || c == '"').to_string(), rest))
}

/// Splits flow-list text at the commas outside quotes and brackets.
fn split(t: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut quote, mut from) = (Vec::new(), 0, None, 0);
    for (i, c) in t.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '[' | '{') => depth += 1,
            (None, ']' | '}') => depth -= 1,
            (None, ',') if depth == 0 => {
                parts.push(t[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
    }
    parts.push(t[from..].trim());
    parts.retain(|p| !p.is_empty());
    parts
}

fn scalar(t: &str) -> Result<Value, String> {
    let t = t.trim();
    if let Some(q) = t.strip_prefix('\'') {
        return Ok(json!(q.strip_suffix('\'').ok_or_else(|| format!("YAML: unclosed quote in {t}"))?.replace("''", "'")));
    }
    if let Some(q) = t.strip_prefix('"') {
        let q = q.strip_suffix('"').ok_or_else(|| format!("YAML: unclosed quote in {t}"))?;
        return Ok(json!(q.replace("\\n", "\n").replace("\\t", "\t").replace("\\\"", "\"").replace("\\\\", "\\")));
    }
    if let Some(inner) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        return split(inner).into_iter().map(scalar).collect::<Result<Vec<_>, _>>().map(Value::Array);
    }
    if let Some(inner) = t.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
        let mut m = Map::new();
        for part in split(inner) {
            let (k, v) = key(part).ok_or_else(|| format!("YAML: cannot read \"{part}\""))?;
            m.insert(k, scalar(v)?);
        }
        return Ok(Value::Object(m));
    }
    // A comment after a plain value.
    let t = t.split(" #").next().unwrap_or_default().trim();
    Ok(match t {
        "null" | "~" => Value::Null,
        "true" => json!(true),
        "false" => json!(false),
        _ => t.parse::<f64>().map_or_else(|_| json!(t), |x| json!(x)),
    })
}
