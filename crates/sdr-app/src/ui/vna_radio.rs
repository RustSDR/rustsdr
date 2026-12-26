//! The 📉 Antenna analyser's "Use the radio": the open SDR with a noise source and a return-loss
//! bridge (scalar: |Γ|, SWR, return loss), or two coherent receivers on the bridge's forward and
//! reflected ports (vector: complex Γ). The scalar sweep borrows the radio as a tool job, so it
//! runs in the browser too; the coherent pair runs on its own thread (desktop). Nothing here
//! transmits: the noise source is a separate part the user switches on. The maths is in
//! `sdr_vna::radio`.

use super::theme;
use eframe::egui::{self, Rect, Sense, Stroke, pos2, vec2};
use sdr_session::sweep::{Integration, SweepConfig, Sweeper};
use sdr_vna::{Span, radio};

/// Share of each tuning step left out, half at each edge, where the radio's filter rolls off.
pub(crate) const CROP: f64 = 0.25;
/// Signal averaged per tuning step.
const PER_STEP_S: f64 = 0.2;

/// FFT size for a span at `rate`: bins at most half a point apart.
pub(crate) fn bins_for(span: &Span, rate: f64) -> usize {
    let d = span.stop_hz.saturating_sub(span.start_hz) as f64 / (span.points.max(2) - 1) as f64;
    ((rate / (d / 2.0).max(1.0)) as usize).next_power_of_two().clamp(512, 1 << 16)
}

/// The sweep of the radio for a span: linear power, the steps' edges left out.
pub(crate) fn config(span: &Span, rate: f64) -> SweepConfig {
    let mut c = SweepConfig::new(span.start_hz as f64, span.stop_hz as f64, bins_for(span, rate));
    (c.linear, c.crop, c.integration) = (true, CROP, Integration::Seconds(PER_STEP_S));
    c
}

/// The radio's gain settings as one line ("" for a radio without any): every setting named for
/// gain or AGC, except the list of gain steps.
pub(crate) fn gain_of(s: &serde_json::Value) -> String {
    let Some(o) = s.as_object() else { return String::new() };
    o.iter().filter(|(k, _)| (k.contains("gain") || k.contains("agc")) && *k != "gains_db").map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ")
}

/// Whether the gain follows the signal (an AGC, or no gain set): it must stay put for a sweep.
pub(crate) fn gain_is_auto(s: &serde_json::Value) -> bool {
    s.as_object().is_some_and(|o| o.iter().any(|(k, v)| (k.contains("gain") && k != "gains_db" && v.is_null()) || (k.contains("agc") && v == true)))
}

/// One scalar sweep: power per span point, and the radio's gain during it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Swept {
    pub power: Vec<f64>,
    pub gain: String,
}

/// A scalar sweep of the open radio, as the engine (or the browser's radio worker) builds it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ScalarSpec {
    pub span: Span,
}

impl crate::engine::Spec for ScalarSpec {
    type Msg = Result<Swept, String>;
    fn wire(self) -> crate::engine::JobSpec {
        crate::engine::JobSpec::Vna(self)
    }
    fn failed(why: String) -> Self::Msg {
        Err(why)
    }
    fn job(self, ctx: egui::Context, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) -> (std::sync::mpsc::Receiver<Self::Msg>, Box<dyn crate::engine::RadioJob>) {
        let (span, mut sweeper, mut gain) = (self.span, None::<Sweeper>, None::<String>);
        crate::engine::tool(ctx, Err, move |dev, budget, _| {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return Some(Err("Stopped.".into()));
            }
            let g0 = gain.get_or_insert_with(|| gain_of(&dev.settings())).clone();
            let sw = match &mut sweeper {
                Some(sw) => sw,
                None => {
                    if let Err(e) = radio::tunable(&span, &dev.frequency_ranges()) {
                        return Some(Err(e));
                    }
                    match Sweeper::new(config(&span, dev.sample_rate()), dev.sample_rate()) {
                        Ok(sw) => sweeper.insert(sw),
                        Err(e) => return Some(Err(format!("The radio cannot sweep this span: {e}"))),
                    }
                }
            };
            match sw.poll(dev, budget) {
                Ok(None) => None,
                Ok(Some(rows)) => {
                    if gain_of(&dev.settings()) != g0 {
                        return Some(Err("The radio's gain changed during the sweep: set a fixed gain and sweep again.".into()));
                    }
                    let step = rows.first().map_or(1.0, |r| r.step_hz);
                    let bins: Vec<(f64, f64)> = rows.iter().flat_map(|r| r.values.iter().enumerate().map(move |(k, &v)| (r.start_hz + k as f64 * r.step_hz, f64::from(v)))).collect();
                    Some(radio::stitch(&bins, &span, step).map(|power| Swept { power, gain: g0 }))
                }
                Err(e) => Some(Err(format!("The radio could not sweep: {e}"))),
            }
        })
    }
}

/// Two coherent receivers (a KrakenSDR, or clock-shared RTL-SDRs) on a bridge, on their own
/// thread: the forward port on the first, the reflected port on the second.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Pair {
    tx: std::sync::mpsc::Sender<Span>,
    rx: std::sync::mpsc::Receiver<sdr_vna::Reply>,
    busy: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Pair {
    /// Opens and aligns the receivers `ids` ("kraken", or the radios' numbers) at a fixed gain.
    pub(crate) fn open(ids: &str, gain_db: f32, wake: impl Fn() + Send + 'static) -> Self {
        use sdr_vna::Reply;
        let (tx, spans) = std::sync::mpsc::channel::<Span>();
        let (out, rx) = std::sync::mpsc::channel();
        let (ids, noise) = sdr_dev_coherent::Config::parse_ids(ids);
        std::thread::spawn(move || {
            let send = |r: Reply| {
                _ = out.send(r);
                wake();
            };
            let cfg = sdr_dev_coherent::Config { ids, rate: 2.4e6, freqs: vec![100e6], gains: vec![Some(gain_db)], sync_hz: None, noise };
            let mut dev = match sdr_dev_coherent::open(&cfg) {
                Ok(d) => d,
                Err(e) => return send(Reply::Failed(format!("Could not open the receivers ({e}): this needs a KrakenSDR (type kraken) or two clock-shared RTL-SDRs (their numbers from Sources)."))),
            };
            send(Reply::Ready(format!("{} coherent receivers at {gain_db} dB", sdr_core::MultiDevice::channels(&dev))));
            for span in spans {
                send(Reply::Swept(sweep_pair(&mut dev, &span)));
            }
        });
        Self { tx, rx, busy: true }
    }

    pub(crate) fn sweep(&mut self, span: Span) -> bool {
        if self.busy {
            return false;
        }
        self.busy = self.tx.send(span).is_ok();
        self.busy
    }

    pub(crate) fn poll(&mut self) -> Option<sdr_vna::Reply> {
        let r = self.rx.try_recv().ok();
        self.busy &= r.is_none();
        r
    }

    pub(crate) fn busy(&self) -> bool {
        self.busy
    }
}

/// The raw reflection (reflected over forward, before the calibration) at each span point.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sweep_pair(dev: &mut dyn sdr_core::MultiDevice, span: &Span) -> Result<Vec<sdr_vna::Point>, String> {
    let rate = dev.sample_rate();
    let bins = bins_for(span, rate);
    let t = sdr_dev_coherent::transfer::transfer(dev, span.start_hz as f64, span.stop_hz as f64, bins, CROP, 64).map_err(|e| e.to_string())?;
    let t: Vec<(f64, sdr_vna::C64)> = t.into_iter().map(|(hz, z)| (hz, sdr_vna::C64::new(z.re.into(), z.im.into()))).collect();
    let g = radio::stitch(&t, span, rate / bins as f64)?;
    Ok(radio::freqs(span).into_iter().zip(g).map(|(hz, s11)| sdr_vna::Point { hz, s11, s21: None }).collect())
}

/// How to wire it: plain boxes and lines.
pub(crate) fn wiring(ui: &mut egui::Ui, vector: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().clamp(300.0, 640.0), 132.0), Sense::hover());
    let p = ui.painter_at(rect);
    let (w, h) = (rect.width(), rect.height());
    let at = |x: f32, y: f32, bw: f32, bh: f32| Rect::from_center_size(pos2(rect.left() + x * w, rect.top() + y * h), vec2(bw, bh));
    let (line, font) = (Stroke::new(1.4, theme::TEXT_DIM), egui::FontId::proportional(11.0));
    let boxed = |r: Rect, t: &str| {
        p.rect_filled(r, 0.0, *theme::RAISED);
        p.rect_stroke(r, 0.0, Stroke::new(1.0, theme::BORDER), egui::StrokeKind::Inside);
        p.text(r.center(), egui::Align2::CENTER_CENTER, t, font.clone(), *theme::TEXT);
    };
    let (noise, bridge) = (at(0.12, 0.5, 100.0, 34.0), at(0.42, 0.5, 96.0, 96.0));
    let (dut, att, sdr) = (at(0.74, 0.28, 118.0, 26.0), at(0.66, 0.72, 74.0, 26.0), at(0.9, 0.72, 92.0, 26.0));
    p.line_segment([noise.right_center(), bridge.left_center()], line);
    p.line_segment([pos2(bridge.right(), dut.center().y), dut.left_center()], line);
    p.line_segment([pos2(bridge.right(), att.center().y), att.left_center()], line);
    p.line_segment([att.right_center(), sdr.left_center()], line);
    boxed(noise, "Noise source");
    boxed(bridge, "Bridge");
    boxed(dut, "Antenna (or OSL)");
    boxed(att, "Attenuator");
    boxed(sdr, if vector { "Receiver B" } else { "SDR" });
    let port = |y: f32, t: &str, left: bool| {
        let x = if left { bridge.left() + 3.0 } else { bridge.right() - 3.0 };
        p.text(pos2(x, y), if left { egui::Align2::LEFT_CENTER } else { egui::Align2::RIGHT_CENTER }, t, egui::FontId::proportional(9.5), *theme::TEXT_DIM);
    };
    port(bridge.center().y, "IN", true);
    port(dut.center().y, "DUT", false);
    port(att.center().y, "REF", false);
    if vector {
        let rx_a = at(0.12, 0.88, 100.0, 26.0);
        port(bridge.bottom() - 9.0, "FWD", true);
        p.line_segment([pos2(bridge.left(), bridge.bottom() - 9.0), pos2(rx_a.right(), bridge.bottom() - 9.0)], line);
        p.line_segment([pos2(rx_a.right(), bridge.bottom() - 9.0), rx_a.right_center()], line);
        boxed(rx_a, "Receiver A");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn steps_leave_out_their_edges_and_stitch_onto_the_span() {
        // An RTL-SDR at 2.4 MS/s over 7.0–7.2 MHz (one step) and 1–30 MHz (many).
        for (span, rate) in [(Span { start_hz: 7_000_000, stop_hz: 7_200_000, points: 201 }, 2.4e6), (Span { start_hz: 1_000_000, stop_hz: 30_000_000, points: 1001 }, 2.4e6)] {
            let cfg = config(&span, rate);
            let hops = sdr_session::sweep::plan(&cfg, rate);
            let step = rate / cfg.bins as f64;
            let mut bins = Vec::new();
            for h in &hops {
                for k in 0..h.count {
                    let hz = h.start_hz + k as f64 * step;
                    // Inside the part of the step where the filter is flat.
                    assert!((hz - h.center_hz).abs() <= rate * (1.0 - CROP) / 2.0, "{hz} in the step at {}", h.center_hz);
                    bins.push((hz, 1.0));
                }
            }
            let p = radio::stitch(&bins, &span, step).unwrap();
            assert_eq!(p.len(), span.points);
            assert!(step <= (span.stop_hz - span.start_hz) as f64 / (span.points - 1) as f64);
        }
    }

    #[test]
    fn gain_settings_are_compared_and_auto_gain_is_seen() {
        let rtl = json!({ "gain_db": 29.7, "gains_db": [0.0, 29.7, 49.6], "ppm": 0, "bias_tee": false, "agc": false });
        assert_eq!(gain_of(&rtl), "agc=false, gain_db=29.7");
        assert!(!gain_is_auto(&rtl));
        let auto = json!({ "gain_db": null, "gains_db": [0.0] });
        assert!(gain_is_auto(&auto) && gain_is_auto(&json!({ "gain_db": 20, "agc": true })));
        assert_eq!(gain_of(&json!({ "ppm": 0 })), "");
        let w = radio::gain_changed(&gain_of(&rtl), &gain_of(&json!({ "gain_db": 40.2, "agc": false }))).unwrap();
        assert!(w.contains("gain_db=40.2 now"), "{w}");
    }
}
