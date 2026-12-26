//! A closer look at a 433/868 MHz transmission no decoder understood: its pulse train drawn as a
//! waveform (the whole burst and a close-up), a chart of the mark and gap lengths, the FSK bits,
//! and an AI explanation from the same provider as "What is this signal?". Only these numbers
//! are sent to it, never audio or IQ.

use super::analysis::{Ai, show_answer};
use super::theme;
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Patterns {
    /// The group (its one-line description) whose detail is open.
    pub(crate) selected: Option<String>,
    /// AI answers per group.
    ai: BTreeMap<String, Ai>,
    /// The ISM card's pasted pulse train and what it was found to be.
    pub(crate) paste: String,
    pub(crate) pasted: Option<String>,
}

const MARK: theme::Colour = theme::ACCENT;
const GAP: Color32 = Color32::from_rgb(240, 170, 80);

/// Lengths that are within 30 % of each other, as (median µs, count), most common first.
pub(crate) fn clusters(v: impl Iterator<Item = u64>) -> Vec<(u64, usize)> {
    let mut v: Vec<u64> = v.collect();
    v.sort_unstable();
    let mut out: Vec<Vec<u64>> = Vec::new();
    for x in v {
        match out.last_mut() {
            Some(g) if x * 10 <= g[0] * 13 + 300 => g.push(x),
            _ => out.push(vec![x]),
        }
    }
    let mut c: Vec<(u64, usize)> = out.iter().map(|g| (g[g.len() / 2], g.len())).collect();
    c.sort_by_key(|a| std::cmp::Reverse(a.1));
    c
}

fn pulses(r: &Value) -> Vec<u64> {
    r["pulses_us"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default()
}

/// What the AI model gets: timing statistics and the start of the train, the FSK frame if any.
pub(crate) fn measurements(r: &Value, times: usize) -> Value {
    // A decoded packet (Z-Wave, wM-Bus, 802.15.4): its bytes and what RustSDR read from them.
    if let Some(hex) = r["frame_hex"].as_str() {
        let mut decoded = r.clone();
        decoded.as_object_mut().map(|o| o.remove("frame_hex"));
        return json!({
            "source": format!("a {} frame RustSDR decoded (decoded_by_rustsdr), bytes as received after sync and CRC check: explain its bytes field by field", r["protocol"].as_str().unwrap_or("packet")),
            "frame_hex": hex,
            "frame_bytes": hex.len() / 2,
            "decoded_by_rustsdr": decoded,
            "times_heard": times,
        });
    }
    let p = pulses(r);
    let marks = clusters(p.iter().step_by(2).copied());
    let gaps = clusters(p.iter().skip(1).step_by(2).copied());
    let decoded = r["protocol"].is_string();
    json!({
        "source": if decoded {
            "a burst RustSDR's 315/433/868 MHz ISM decoder decoded (decoded_by_rustsdr): explain its bits"
        } else {
            "an undecoded burst from RustSDR's 315/433/868 MHz ISM decoder (it decodes common remotes, switches and weather sensors; this matched none)"
        },
        "decoded_by_rustsdr": if decoded { json!({"protocol": r["protocol"], "id": r["id"], "channel": r["channel"], "cmd": r["cmd"], "values": r["values"]}) } else { Value::Null },
        "demodulated_as": if r["fsk"].as_bool() == Some(true) { "FSK (frequency discriminator)" } else { "OOK (on/off envelope)" },
        "pulse_count": p.len(),
        "burst_duration_ms": p.iter().sum::<u64>() as f64 / 1000.0,
        "mark_length_clusters_us_count": marks.iter().take(8).collect::<Vec<_>>(),
        "gap_length_clusters_us_count": gaps.iter().take(8).collect::<Vec<_>>(),
        "pauses_over_2ms": p.iter().skip(1).step_by(2).filter(|&&g| g >= 2000).count(),
        // The prompt slices these into bit_frames.
        "pulses_us": p.iter().take(1000).collect::<Vec<_>>(),
        "fsk_frame": r["frame"],
        "rssi_db": r["rssi_db"],
        "closest_known_protocols_by_timing": r["guess"],
        "times_heard": times,
    })
}

/// The pulse train as a square wave between `t0` and `t1` µs.
fn wave(ui: &mut egui::Ui, p: &[u64], t0: u64, t1: u64, h: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), egui::Sense::hover());
    let pt = ui.painter_at(rect);
    pt.rect_filled(rect, 0.0, theme::BG);
    let span = (t1 - t0).max(1) as f32;
    let x = |t: u64| rect.left() + (t.clamp(t0, t1) - t0) as f32 / span * rect.width();
    let (hi, lo) = (rect.top() + 5.0, rect.bottom() - 5.0);
    let mut pts = vec![egui::pos2(rect.left(), lo)];
    let mut t = 0;
    for (i, &w) in p.iter().enumerate() {
        if t > t1 {
            break;
        }
        let y = if i % 2 == 0 { hi } else { lo };
        if t + w >= t0 {
            pts.push(egui::pos2(x(t), pts.last().unwrap().y));
            pts.push(egui::pos2(x(t), y));
        }
        t += w;
    }
    pts.push(egui::pos2(x(t), pts.last().unwrap().y));
    pt.add(egui::Shape::line(pts, Stroke::new(1.2, MARK)));
}

/// Mark lengths above the axis, gap lengths below, on a log scale from 10 µs to 100 ms.
fn histogram(ui: &mut egui::Ui, p: &[u64]) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 90.0), egui::Sense::hover());
    let pt = ui.painter_at(rect);
    pt.rect_filled(rect, 0.0, theme::BG);
    let mid = rect.center().y;
    let x = |us: f32| rect.left() + 4.0 + (us.max(10.0).log10() - 1.0) / 4.0 * (rect.width() - 8.0);
    let bins = 120usize;
    let mut m = vec![0usize; bins];
    let mut g = vec![0usize; bins];
    for (i, &w) in p.iter().enumerate() {
        let b = (((w.max(10) as f32).log10() - 1.0) / 4.0 * bins as f32).clamp(0.0, bins as f32 - 1.0) as usize;
        if i % 2 == 0 { m[b] += 1 } else { g[b] += 1 }
    }
    let top = m.iter().chain(&g).copied().max().unwrap_or(1).max(1) as f32;
    let bw = (rect.width() - 8.0) / bins as f32;
    for b in 0..bins {
        let x0 = rect.left() + 4.0 + b as f32 * bw;
        for (n, up, col) in [(m[b], true, *MARK), (g[b], false, GAP)] {
            if n > 0 {
                let len = 4.0 + (n as f32 / top).sqrt() * (rect.height() / 2.0 - 16.0);
                let (y0, y1) = if up { (mid - len, mid) } else { (mid, mid + len) };
                pt.rect_filled(egui::Rect::from_x_y_ranges(x0..=x0 + bw.max(2.0), y0..=y1), 0.0, col);
            }
        }
    }
    pt.line_segment([egui::pos2(rect.left(), mid), egui::pos2(rect.right(), mid)], Stroke::new(1.0, theme::TEXT_DIM.linear_multiply(0.5)));
    for (us, label) in [(100.0, "100 µs"), (1000.0, "1 ms"), (10_000.0, "10 ms")] {
        pt.text(egui::pos2(x(us), rect.bottom() - 2.0), egui::Align2::CENTER_BOTTOM, label, egui::FontId::proportional(9.0), *theme::TEXT_DIM);
    }
    pt.text(rect.left_top() + Vec2::new(6.0, 3.0), egui::Align2::LEFT_TOP, "marks (on)", egui::FontId::proportional(10.0), *MARK);
    pt.text(rect.left_bottom() + Vec2::new(6.0, -3.0), egui::Align2::LEFT_BOTTOM, "gaps (off)", egui::FontId::proportional(10.0), GAP);
}

/// An FSK frame's bits as cells, 64 per row: bright = 1.
fn bits(ui: &mut egui::Ui, hex: &str) {
    let bits: Vec<bool> = hex.chars().filter_map(|c| c.to_digit(16)).flat_map(|d| (0..4).rev().map(move |i| d >> i & 1 == 1)).collect();
    let cell = ((ui.available_width() / 64.0).floor()).clamp(4.0, 12.0);
    let rows = bits.len().div_ceil(64);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(cell * 64.0, cell * rows as f32), egui::Sense::hover());
    let pt = ui.painter_at(rect);
    for (i, &b) in bits.iter().enumerate() {
        let r = egui::Rect::from_min_size(rect.min + Vec2::new((i % 64) as f32 * cell, (i / 64) as f32 * cell), Vec2::splat(cell - 1.0));
        pt.rect_filled(r, 0.0, if b { *MARK } else { *theme::RAISED });
    }
}

/// The open group's detail: plots, timing clusters and the AI explanation.
/// `ai` is the configured provider when it is ready to ask; `freq_hz` the receiver's frequency.
pub(crate) fn detail(ui: &mut egui::Ui, st: &mut Patterns, key: &str, r: &Value, times: usize, freq_hz: Option<f64>, ai: Option<sdr_ai::Config>) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        let p = pulses(r);
        let p32: Vec<u32> = p.iter().map(|&w| w.min(u32::MAX as u64) as u32).collect();
        // What to do next first: ask the AI, or copy the pulses.
        if let Some(Ai::Running(rx)) = st.ai.get_mut(key)
            && let Ok(res) = rx.try_recv()
        {
            st.ai.insert(key.to_string(), Ai::Done(res));
        }
        match st.ai.get(key) {
            None | Some(Ai::Off(_)) | Some(Ai::Done(Err(_))) => {
                if let Some(Ai::Done(Err(e))) = st.ai.get(key) {
                    ui.label(RichText::new(format!("⚠  {e}")).color(theme::BAD));
                }
                ui.horizontal_wrapped(|ui| {
                    match ai {
                        Some(cfg) => {
                            if ui.add(super::analysis::primary("✨  Ask the AI to decode this")).on_hover_text(format!("Sends only these timings or frame bytes and what was read from them to {}, never audio or IQ. It names the kind of device and reads its fields (ID, temperature…) from the bits.", cfg.provider.label())).clicked() {
                                let f = freq_hz.unwrap_or(433.92e6) + r["freq_hz"].as_f64().unwrap_or(0.0);
                                st.ai.insert(key.to_string(), Ai::Running(crate::platform::ask_ai(ui.ctx(), cfg, f, measurements(r, times))));
                            }
                        }
                        None => {
                            ui.label(RichText::new("Add an AI key in ☰ › Settings › AI analysis to have this pattern explained and its bits decoded.").small().color(theme::TEXT_DIM));
                        }
                    }
                    copy_button(ui, &p32);
                });
            }
            Some(Ai::Running(_)) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Asking the AI to decode it… (only the timings and bits are sent)");
                });
            }
            Some(Ai::Done(Ok(a))) => {
                show_answer(ui, a, false);
                copy_button(ui, &p32);
            }
        }
        ui.add_space(6.0);
        if let Some(hex) = r["frame"]["hex"].as_str().or(r["frame_hex"].as_str()) {
            ui.label(RichText::new("The frame's bits (after sync), 64 per row").small().color(theme::TEXT_DIM));
            bits(ui, hex);
            if r["frame_hex"].is_string() {
                let spaced: Vec<&str> = hex.as_bytes().chunks(2).filter_map(|c| std::str::from_utf8(c).ok()).collect();
                ui.add(egui::Label::new(RichText::new(spaced.join(" ")).monospace().small()).wrap());
            }
        }
        if !p.is_empty() {
            let total: u64 = p.iter().sum();
            ui.label(RichText::new(format!("The whole burst, {:.1} ms: high = carrier on", total as f64 / 1000.0)).small().color(theme::TEXT_DIM));
            wave(ui, &p, 0, total, 40.0);
            theme::more(ui, "pulse details", |ui| {
                // Close-up: the first 64 pulses, skipping a stray spike before the first long gap.
                let skip = p.iter().take(6).position(|&w| w >= 2000).map_or(0, |i| i + 1);
                let t0: u64 = p[..skip.min(p.len())].iter().sum();
                let t1 = t0 + p.iter().skip(skip).take(64).sum::<u64>();
                ui.label(RichText::new(format!("Close-up: the first 64 pulses ({:.1} ms)", (t1 - t0) as f64 / 1000.0)).small().color(theme::TEXT_DIM));
                wave(ui, &p, t0, t1, 50.0);
                ui.label(RichText::new("How long the pulses are: two or three tight groups mean a digital code (short and long = 0 and 1)").small().color(theme::TEXT_DIM));
                histogram(ui, &p);
                let fmt = |c: &[(u64, usize)]| c.iter().take(4).map(|(us, n)| format!("{us} µs ×{n}")).collect::<Vec<_>>().join(", ");
                ui.label(format!("Marks: {}", fmt(&clusters(p.iter().step_by(2).copied()))));
                ui.label(format!("Gaps: {}", fmt(&clusters(p.iter().skip(1).step_by(2).copied()))));
                if let Some(t) = r["protocol"].as_str().and_then(|n| sdr_ch_ism::tools::trace(n, &p32)) {
                    ui.label(RichText::new("Its bits as the decoder times them (short = 0, long = 1, | = pause)").small().color(theme::TEXT_DIM));
                    ui.add(egui::Label::new(RichText::new(t).monospace().small()).wrap());
                }
            });
        }
    });
}

/// "Copy pulses as text": the burst as one RSP1 line, when it has pulses.
fn copy_button(ui: &mut egui::Ui, p: &[u32]) {
    if let Some(t) = sdr_ch_ism::tools::to_text(p)
        && ui.button("📋  Copy pulses as text").on_hover_text("The burst as one RSP1 line (its pulse widths and their order), to share or paste into Check a pulse train on the ISM card").clicked()
    {
        ui.ctx().copy_text(t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clusters_short_and_long() {
        let c = clusters([480, 490, 484, 945, 941, 1926, 1930, 1922, 1926].into_iter());
        assert_eq!(c, vec![(1926, 4), (484, 3), (945, 2)]);
    }
}
