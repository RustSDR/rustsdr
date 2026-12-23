//! File sinks (raw and WAV) and the time probe: traces held still by a trigger (a level crossed
//! on an edge, or a stream tag), as GNU Radio's time sink shows them.

use crate::blocks::Block;
use crate::{BlockSpec, Buf};
use num_complex::Complex32;
use sdr_core::PluginEvent;
use sdr_plugin_api::ChannelOutput;
use serde_json::json;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Write};

/// Time probe updates a second at most, as the other probes.
const PROBE_HZ: f64 = 15.0;

type Made = Result<(Box<dyn Block>, f64), String>;

/// How many traces (inputs) a time probe has.
pub fn traces(b: &BlockSpec) -> usize {
    (b.num("traces") as usize).clamp(1, 4)
}

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let id = spec.id.clone();
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "file_sink" | "file_sink_real" => {
            let path = spec.text("path");
            let path = path.trim();
            if path.is_empty() {
                return Err(format!("{id}: choose a file to write"));
            }
            let channels = if spec.kind == "file_sink" { 2 } else { 1 };
            let fail = |e: &dyn std::fmt::Display| format!("{id}: cannot write {path}: {e}");
            let w = if spec.choice("format") == 1 {
                let wav = hound::WavSpec { channels, sample_rate: rate.round().max(1.0) as u32, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
                Writer::Wav(hound::WavWriter::create(path, wav).map_err(|e| fail(&e))?)
            } else {
                Writer::Raw(BufWriter::new(File::create(path).map_err(|e| fail(&e))?))
            };
            (Box::new(FileSink { id, w: Some(w), every: rate.max(1.0) as usize, since: 0 }), rate)
        }
        "time_probe" => {
            let len = (spec.num("length") as usize).clamp(16, 1024);
            let probe = TimeProbe {
                id,
                rate,
                hist: vec![VecDeque::new(); traces(spec)],
                len,
                pre: ((spec.num("pre").clamp(0.0, 90.0) / 100.0) * len as f64) as usize,
                trigger: spec.choice("trigger"),
                rising: spec.choice("edge") == 0,
                level: spec.num("level") as f32,
                tag: spec.text("tag"),
                every: (rate / PROBE_HZ).max(1.0) as usize,
                // Ready for the first trigger at once.
                since: usize::MAX / 2,
                post: None,
                last: 0.0,
            };
            (Box::new(probe), rate)
        }
        other => return Err(format!("{}: unknown block kind \"{other}\"", spec.id)),
    };
    Ok(b)
}

enum Writer {
    Raw(BufWriter<File>),
    Wav(hound::WavWriter<BufWriter<File>>),
}

/// Writes every sample; a failed write (a full disk) stops it and says so once in Text out. The
/// WAV header is brought up to date about once a second and when the graph stops.
struct FileSink {
    id: String,
    w: Option<Writer>,
    every: usize,
    since: usize,
}
impl Block for FileSink {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        let Some(w) = &mut self.w else { return };
        let x = &ins[0];
        let mut samples = x.c.iter().flat_map(|z| [z.re, z.im]).chain(x.r.iter().copied());
        let res: Result<(), String> = match w {
            Writer::Raw(f) => samples.try_for_each(|s| f.write_all(&s.to_le_bytes())).map_err(|e| e.to_string()),
            Writer::Wav(f) => samples.try_for_each(|s| f.write_sample(s)).map_err(|e| e.to_string()),
        };
        self.since += x.c.len() + x.r.len();
        let res = res.and_then(|()| match w {
            Writer::Wav(f) if self.since >= self.every => f.flush().map_err(|e| e.to_string()),
            _ => Ok(()),
        });
        if self.since >= self.every {
            self.since = 0;
        }
        if let Err(e) = res {
            self.w = None;
            let text = format!("stopped writing: {e}");
            out.events.push(PluginEvent { source: 0, kind: "flow_text".into(), payload: json!({ "block": self.id, "text": text }) });
        }
    }
}

/// Keeps the last `len` samples of each trace. Free: sends them 15 times a second. Level: once
/// the first trace crosses the level on the edge; tag: on a sample of the first trace with that
/// tag; then `pre` samples before the trigger and the rest after it, at most 15 times a second.
struct TimeProbe {
    id: String,
    rate: f64,
    hist: Vec<VecDeque<f32>>,
    len: usize,
    pre: usize,
    trigger: usize,
    rising: bool,
    level: f32,
    tag: String,
    every: usize,
    since: usize,
    /// Samples still to take after a trigger.
    post: Option<usize>,
    last: f32,
}
impl TimeProbe {
    fn send(&mut self, out: &mut ChannelOutput) {
        let round = |v: f32| (v * 1e4).round() / 1e4;
        let points: Vec<Vec<f32>> = self.hist.iter().map(|h| h.iter().map(|&v| round(v)).collect()).collect();
        let trigger = ["free", "level", "tag"][self.trigger];
        out.events.push(PluginEvent {
            source: 0,
            kind: "flow_probe".into(),
            payload: json!({ "block": self.id, "probe": "time", "rate": self.rate, "trigger": trigger, "level": self.level, "pre": self.pre, "points": points }),
        });
        (self.post, self.since) = (None, 0);
    }
}
impl Block for TimeProbe {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        // shortcut: inputs are taken sample for sample, the longer ones' extra samples dropped; fine while all traces come from one rate.
        let n = ins.iter().map(|b| b.r.len()).min().unwrap_or(0);
        for i in 0..n {
            for (h, x) in self.hist.iter_mut().zip(ins) {
                h.push_back(x.r[i]);
                if h.len() > self.len {
                    h.pop_front();
                }
            }
            self.since += 1;
            let x = ins[0].r[i];
            match self.post {
                Some(k) => {
                    self.post = Some(k.saturating_sub(1));
                    if k <= 1 {
                        self.send(out);
                    }
                }
                None if self.since >= self.every && self.hist[0].len() > self.pre => {
                    let fire = match self.trigger {
                        0 => true,
                        1 if self.rising => self.last < self.level && x >= self.level,
                        1 => self.last > self.level && x <= self.level,
                        _ => ins[0].tags_at(i).any(|t| t.key == self.tag),
                    };
                    if fire {
                        // The trigger sample is the first after the `pre` ones.
                        self.post = Some(self.len - self.pre - 1);
                        if self.len == self.pre + 1 {
                            self.send(out);
                        }
                    }
                }
                None => {}
            }
            self.last = x;
        }
    }
}
