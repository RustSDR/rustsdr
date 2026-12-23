use super::synth::*;
use super::*;
use std::collections::BTreeMap;
use std::f32::consts::TAU;

const RATE: f64 = 24_000.0;
/// Per IQ component: about 24 dB SNR in the 2.2 kHz audio band.
const NOISE: f32 = 0.15;

/// USB baseband IQ at RATE: the audio tones `mistune` Hz off, the transmitter's clock `ppm`
/// fast, Gaussian-ish noise of `noise` per component, and a second of noise around it.
fn modulate(tones: &Tones, mistune: f32, ppm: f64, noise: f32) -> Vec<Complex32> {
    let f = freq(tones, RATE * (1.0 + ppm * 1e-6));
    let pad = RATE as usize;
    let (mut ph, mut x) = (0f32, 0x2545_F491u32);
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as f32 / u32::MAX as f32 - 0.5
    };
    let mut g = move || (0..4).map(|_| rnd()).sum::<f32>() * noise * 1.73;
    (0..pad)
        .map(|_| None)
        .chain(f.iter().map(Some))
        .chain((0..pad).map(|_| None))
        .map(|f| {
            let s = f.map_or(Complex32::default(), |&f| {
                ph = (ph + TAU * (f + mistune) / RATE as f32) % TAU;
                Complex32::from_polar(1.0, ph)
            });
            s + Complex32::new(g(), g())
        })
        .collect()
}

fn run(iq: &[Complex32], settings: Value) -> Vec<PluginEvent> {
    let mut ch = PicturesPlugin.create(settings, RATE).unwrap();
    let mut out = ChannelOutput::default();
    for c in iq.chunks(4096) {
        ch.process(c, &mut out);
    }
    out.events
}

fn pictures(ev: &[PluginEvent]) -> Vec<&Value> {
    ev.iter()
        .filter(|e| e.kind == "picture")
        .map(|e| &e.payload)
        .collect()
}

fn rows(ev: &[PluginEvent], kind: &str) -> BTreeMap<usize, Vec<u8>> {
    ev.iter()
        .filter(|e| e.kind == kind)
        .map(|e| {
            let px = base64::engine::general_purpose::STANDARD
                .decode(e.payload["pixels_b64"].as_str().unwrap())
                .unwrap();
            (e.payload["row"].as_u64().unwrap() as usize, px)
        })
        .collect()
}

fn mae(a: &[u8], b: &[u8]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(&x, &y)| (x as f32 - y as f32).abs())
        .sum::<f32>()
        / a.len().min(b.len()) as f32
}

#[test]
fn vis_codes() {
    for m in &MODES {
        let mut t = vis(m.vis);
        t.push((BLACK, 0.5));
        let ev = run(&modulate(&t, -70.0, 0.0, 0.3), Value::Null);
        let p = pictures(&ev);
        assert_eq!(
            p.first().map(|p| p["mode"].clone()),
            Some(json!(m.name)),
            "{}",
            m.name
        );
        assert_eq!(p[0]["status"], "started");
    }
    // A parity error is no VIS.
    let mut t = vis(44);
    let i = t.len() - 2;
    t[i].0 = if t[i].0 == 1100.0 { 1300.0 } else { 1100.0 };
    assert!(pictures(&run(&modulate(&t, 0.0, 0.0, 0.1), Value::Null)).is_empty());
}

/// Sends the first `lines` lines of `mode` and checks every row that came back.
fn round_trip(
    mode: &Mode,
    lines: usize,
    mistune: f32,
    ppm: f64,
    noise: f32,
) -> (Vec<PluginEvent>, f32) {
    let (w, h) = (mode.width, mode.height);
    let card = |x, y| test_card(x, y, w, h);
    let iq = modulate(&sstv(mode, lines, card), mistune, ppm, noise);
    let ev = run(&iq, json!({ "demod": "usb" }));
    let got = rows(&ev, "sstv_line");
    let sent = lines * mode.rows_per_line();
    let want: Vec<u8> = (0..sent)
        .flat_map(|y| (0..w).flat_map(move |x| card(x, y)))
        .collect();
    let have: Vec<u8> = (0..sent)
        .flat_map(|y| got.get(&y).cloned().unwrap_or_else(|| vec![0; 3 * w]))
        .collect();
    assert_eq!(pictures(&ev)[0]["mode"], mode.name);
    (ev, mae(&have, &want))
}

#[test]
fn every_mode_round_trip_with_noise_and_mistuning() {
    for m in &MODES {
        for mistune in [-50.0, 50.0] {
            // Noise-free the error is below 2; what is left is the noise of 0.3–1 ms pixels.
            let (_, e) = round_trip(m, 12, mistune, 0.0, NOISE);
            assert!(e < 14.0, "{} {mistune:+} Hz: mean error {e}", m.name);
        }
        let (_, e) = round_trip(m, 4, 50.0, 0.0, 0.0);
        assert!(e < 2.5, "{} noise-free: mean error {e}", m.name);
    }
}

#[test]
fn martin_m1_whole_picture_with_slant() {
    let m = mode_by_name("Martin M1").unwrap();
    // 400 ppm: about 46 ms (25 pixels) of slant over the picture if uncorrected.
    let (ev, e) = round_trip(m, m.lines(), 30.0, 400.0, NOISE);
    assert!(e < 8.0, "mean error {e}");
    let p = pictures(&ev);
    assert_eq!(p.len(), 2, "{p:?}");
    assert_eq!(p[1]["status"], "done");
    assert_eq!(
        (p[1]["width"].as_u64(), p[1]["height"].as_u64()),
        (Some(320), Some(256))
    );
    // Left and right edges line up from top to bottom: compare the first and last rows' columns.
    let got = rows(&ev, "sstv_line");
    let card = |x, y| test_card(x, y, 320, 256);
    for y in [10, 250] {
        let want: Vec<u8> = (0..320).flat_map(|x| card(x, y)).collect();
        assert!(mae(&got[&y], &want) < 8.0, "row {y}");
    }
}

fn chart(x: f64, y: usize) -> u8 {
    (128.0 + 100.0 * (TAU as f64 * (2.0 * x + y as f64 / 30.0)).sin()) as u8
}

#[test]
fn fax_start_phasing_and_stop() {
    for (ioc, mistune, phasing) in [(576, 50.0, 30.0), (288, -50.0, 10.0)] {
        let n = 30;
        let iq = modulate(&fax(ioc, phasing, n, chart), mistune, 0.0, NOISE);
        let ev = run(&iq, Value::Null);
        let p = pictures(&ev);
        let w = fax::width(ioc);
        assert_eq!(p.len(), 2, "{p:?}");
        assert_eq!(
            p[0],
            &json!({ "mode": format!("Fax IOC {ioc}"), "status": "started", "width": w, "height": 0 })
        );
        assert_eq!(p[1]["status"], "done");
        // The stop tone is recognised within a second or so.
        let h = p[1]["height"].as_u64().unwrap() as usize;
        assert!((n..n + 4).contains(&h), "{h} rows");
        let got = rows(&ev, "fax_line");
        for y in 0..n {
            let want: Vec<u8> = (0..w).map(|x| chart(x as f64 / w as f64, y)).collect();
            let e = mae(&got[&y], &want);
            assert!(e < 10.0, "IOC {ioc} row {y}: mean error {e}");
        }
    }
}

#[test]
fn lsb_demod() {
    // The same picture on the lower sideband: the mirror of the USB signal.
    let m = mode_by_name("Robot 36").unwrap();
    let card = |x, y| test_card(x, y, 320, 240);
    let iq: Vec<Complex32> = modulate(&sstv(m, 6, card), 0.0, 0.0, 0.0).iter().map(|z| z.conj()).collect();
    assert!(rows(&run(&iq, json!({ "demod": "usb" })), "sstv_line").is_empty());
    let got = rows(&run(&iq, json!({ "demod": "lsb" })), "sstv_line");
    let want: Vec<u8> = (0..320).flat_map(|x| card(x, 3)).collect();
    assert!(mae(&got[&3], &want) < 4.0);
}

#[test]
fn fm_demod() {
    // VHF FM SSTV: the audio frequency-modulates the carrier (±3 kHz peak).
    let m = mode_by_name("Robot 36").unwrap();
    let card = |x, y| test_card(x, y, 320, 240);
    let audio = freq(&sstv(m, 6, card), RATE);
    let mut ph = (0f32, 0f32);
    let iq: Vec<Complex32> = (0..RATE as usize)
        .map(|_| 0.0)
        .chain(audio)
        .chain((0..RATE as usize).map(|_| 0.0))
        .map(|f| {
            ph.0 = (ph.0 + TAU * f / RATE as f32) % TAU;
            ph.1 = (ph.1 + TAU * 3_000.0 * ph.0.sin() / RATE as f32) % TAU;
            Complex32::from_polar(1.0, ph.1)
        })
        .collect();
    let ev = run(&iq, json!({ "demod": "fm" }));
    let got = rows(&ev, "sstv_line");
    assert!(got.len() >= 6, "{} rows", got.len());
    let want: Vec<u8> = (0..320).flat_map(|x| card(x, 3)).collect();
    assert!(mae(&got[&3], &want) < 8.0);
}

#[test]
fn conformance() {
    sdr_plugin_api::test_rx_channel(&PicturesPlugin);
    assert!(
        PicturesPlugin
            .create(json!({ "demod": "am" }), RATE)
            .is_err()
    );
}
