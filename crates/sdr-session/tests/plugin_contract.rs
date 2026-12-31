//! Proves the plugin contract end to end with a fake device and a fake channel plugin.

use sdr_core::{Command, Complex32, Device, DeviceInfo, Event, PluginEvent, Result};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, DevicePlugin, Registry, RxChannel, RxChannelPlugin, test_rx_channel};
use sdr_session::{Engine, Session};
use serde_json::{Value, json};
use std::f64::consts::TAU;

/// Emits a unit tone `TONE_HZ` above the tuned frequency.
const TONE_HZ: f64 = 100_000.0;

struct ToneDevice {
    info: DeviceInfo,
    rate: f64,
    freq: f64,
    phase: f64,
}

impl Device for ToneDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn sample_rate(&self) -> f64 {
        self.rate
    }
    fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
        self.rate = hz;
        Ok(())
    }
    fn frequency(&self) -> f64 {
        self.freq
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        self.freq = hz;
        Ok(())
    }
    fn frequency_ranges(&self) -> Vec<(f64, f64)> {
        vec![(24e6, 1766e6)]
    }
    /// Device "narrow" is a radio that demodulates itself (as the ATS-Mini).
    fn settings(&self) -> Value {
        if self.info.id == "narrow" { json!({ "narrow": { "passband_hz": [0.0, 3000.0], "demodulated": true } }) } else { Value::Null }
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        for s in buf.iter_mut() {
            *s = Complex32::from_polar(1.0, self.phase as f32);
            self.phase = (self.phase + TAU * TONE_HZ / self.rate) % TAU;
        }
        Ok(buf.len())
    }
}

struct FakeDevices;

impl DevicePlugin for FakeDevices {
    fn id(&self) -> &'static str {
        "fake"
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        vec![DeviceInfo { driver: "fake".into(), id: "0".into(), label: "Tone".into() }]
    }
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(ToneDevice { info: info.clone(), rate: 1_000_000.0, freq: 100e6, phase: 0.0 }))
    }
}

/// Reports mean power of each block; `gain` scales it, `stereo` outputs (I, Q) frames as audio.
struct PowerMeter {
    gain: f32,
    stereo: bool,
}

impl RxChannel for PowerMeter {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        if iq.is_empty() {
            return;
        }
        assert!(self.gain >= 0.0, "negative gain"); // a decoder bug, for the panic test
        let p = self.gain * iq.iter().map(|s| s.norm_sqr()).sum::<f32>() / iq.len() as f32;
        out.events.push(PluginEvent { source: 0, kind: "power".into(), payload: json!(p) });
        if self.stereo {
            out.audio.extend(iq.iter().flat_map(|s| [s.re, s.im]));
        } else {
            out.audio.extend(iq.iter().map(|s| s.re));
        }
        out.stereo = self.stereo;
    }
    fn audio_rate(&self) -> Option<f64> {
        Some(50_000.0)
    }
    fn settings(&self) -> Value {
        json!({ "gain": self.gain, "stereo": self.stereo })
    }
    fn set_settings(&mut self, v: Value) -> Result<()> {
        self.gain = v.get("gain").and_then(Value::as_f64).unwrap_or(1.0) as f32;
        self.stereo = v.get("stereo").and_then(Value::as_bool).unwrap_or(false);
        Ok(())
    }
}

struct PowerMeterPlugin;

impl RxChannelPlugin for PowerMeterPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "power", name: "Power meter", min_sample_rate: 50_000.0 }
    }
    fn create(&self, settings: Value, _input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let mut ch = PowerMeter { gain: 1.0, stereo: false };
        ch.set_settings(settings)?;
        Ok(Box::new(ch))
    }
}

/// A wideband channel: runs on anything from 50 kS/s but can use up to 400 kS/s.
struct WidePlugin;

impl RxChannelPlugin for WidePlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "wide", name: "Wide", min_sample_rate: 50_000.0 }
    }
    fn max_sample_rate(&self) -> Option<f64> {
        Some(400_000.0)
    }
    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        PowerMeterPlugin.create(settings, input_rate)
    }
}

/// A channel whose rate is a setting, as a flowgraph's: it wants `settings["rate"]`.
struct AsksPlugin;

/// A power meter that keeps its settings as given.
struct Asks(PowerMeter, Value);

impl RxChannel for Asks {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        self.0.process(iq, out);
    }
    fn audio_rate(&self) -> Option<f64> {
        self.0.audio_rate()
    }
    fn settings(&self) -> Value {
        self.1.clone()
    }
    fn set_settings(&mut self, v: Value) -> Result<()> {
        self.1 = v;
        Ok(())
    }
}

impl RxChannelPlugin for AsksPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "asks", name: "Asks", min_sample_rate: 50_000.0 }
    }
    fn sample_rate_for(&self, settings: &Value) -> Option<f64> {
        settings.get("rate").and_then(Value::as_f64)
    }
    fn create(&self, settings: Value, _input_rate: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Asks(PowerMeter { gain: 1.0, stereo: false }, settings)))
    }
}

fn session() -> Session {
    let mut reg = Registry::default();
    reg.add_device(FakeDevices);
    reg.add_rx_channel(PowerMeterPlugin);
    reg.add_rx_channel(WidePlugin);
    reg.add_rx_channel(AsksPlugin);
    let mut s = Session::new(reg);
    s.handle(Command::OpenDevice { driver: "fake".into(), id: "0".into() });
    s.handle(Command::SetRunning(true));
    s
}

fn last_power(events: &[Event], id: u32) -> f64 {
    events
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::Plugin(p) if p.source == id && p.kind == "power" => p.payload.as_f64(),
            _ => None,
        })
        .expect("power event")
}

#[test]
fn fake_channel_passes_conformance() {
    test_rx_channel(&PowerMeterPlugin);
}

#[test]
fn channel_on_tone_sees_it_and_channel_off_tone_does_not() {
    let mut s = session();
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: Value::Null });
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: -200_000.0, settings: Value::Null });
    let added: Vec<u32> = s.drain_events().iter().filter_map(|e| if let Event::ChannelAdded { id, .. } = e { Some(*id) } else { None }).collect();
    assert_eq!(added, [1, 2]);

    let mut audio = Vec::new();
    for _ in 0..5 {
        audio = s.pump(20_000);
    }
    let ev = s.drain_events();
    assert!(last_power(&ev, 1) > 0.95, "on-tone power {}", last_power(&ev, 1));
    assert!(last_power(&ev, 2) < 1e-3, "off-tone power {}", last_power(&ev, 2));
    // 20 000 samples at 1 MS/s decimated 20x to 50 kS/s.
    assert!(audio.iter().all(|a| a.rate == 50_000.0 && a.samples.len().abs_diff(1000) <= 1));
}

#[test]
fn a_channel_that_panics_is_removed_and_the_others_keep_running() {
    let mut s = session();
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: json!({ "gain": -1.0 }) });
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: Value::Null });
    s.drain_events();
    s.pump(20_000);
    let ev = s.drain_events();
    assert!(ev.iter().any(|e| matches!(e, Event::Error(m) if m.contains("negative gain"))), "{ev:?}");
    assert!(ev.contains(&Event::ChannelRemoved { id: 1 }));
    s.pump(20_000);
    assert!(last_power(&s.drain_events(), 2) > 0.95);
}

#[test]
fn wideband_channel_gets_the_highest_rate_up_to_its_max() {
    test_rx_channel(&WidePlugin);
    let mut s = session();
    s.handle(Command::AddChannel { plugin: "wide".into(), offset_hz: 0.0, settings: Value::Null });
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: 0.0, settings: Value::Null });
    // 1 MS/s: wide decimates by 3 (333 kS/s <= 400 kS/s), power by 20 (its minimum).
    s.pump(300_000);
    let lens = |a: Vec<sdr_session::ChannelAudio>| a.iter().map(|a| a.samples.len()).collect::<Vec<_>>();
    assert_eq!(lens(s.pump(300_000)), [100_000, 15_000]);
    // At 300 kS/s the wide channel runs undecimated.
    s.handle(Command::SetSampleRate { hz: 300_000.0 });
    s.pump(30_000);
    assert_eq!(lens(s.pump(30_000)), [30_000, 5_000]);
}

#[test]
fn a_channel_asking_for_its_rate_gets_it_and_a_new_rate_when_its_settings_change() {
    test_rx_channel(&AsksPlugin);
    let mut s = session();
    let lens = |a: Vec<sdr_session::ChannelAudio>| a.iter().map(|a| a.samples.len()).collect::<Vec<_>>();
    s.handle(Command::AddChannel { plugin: "asks".into(), offset_hz: 0.0, settings: json!({ "rate": 100_000.0 }) });
    // 1 MS/s: decimated by 10 to the 100 kS/s it asked for.
    s.pump(100_000);
    assert_eq!(lens(s.pump(100_000)), [10_000]);
    // Asking for 250 kS/s plans it again (decimated by 4); a setting that keeps the rate does not.
    s.handle(Command::SetChannelSettings { id: 1, settings: json!({ "rate": 250_000.0 }) });
    s.pump(100_000);
    assert_eq!(lens(s.pump(100_000)), [25_000]);
    s.handle(Command::SetChannelSettings { id: 1, settings: json!({ "rate": 210_000.0 }) });
    assert_eq!(lens(s.pump(100_000)), [25_000]);
    // The device rate changes: planned from the settings it has (500 kS/s by 2 for 210 kS/s).
    s.handle(Command::SetSampleRate { hz: 500_000.0 });
    s.pump(100_000);
    assert_eq!(lens(s.pump(100_000)), [50_000]);
    assert!(!s.drain_events().iter().any(|e| matches!(e, Event::Error(_))));
}

#[test]
fn non_integer_rate_ratio_is_accepted_and_spectrum_flows() {
    let mut s = session();
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: Value::Null });
    s.handle(Command::SetSampleRate { hz: 1_234_567.0 });
    for _ in 0..10 {
        s.pump(50_000);
    }
    let ev = s.drain_events();
    assert!(!ev.iter().any(|e| matches!(e, Event::Error(_))), "{ev:?}");
    assert!(last_power(&ev, 1) > 0.95);
    assert!(ev.iter().any(|e| matches!(e, Event::Spectrum { db, .. } if db.len() == 2048)));
}

#[test]
fn spectrum_options_set_the_frame_rate_and_bad_ones_are_refused() {
    use sdr_core::{FftWindow, FrameCombine, SpectrumOptions};
    let frames = |s: &mut Session| {
        // One second in 10 ms blocks (a block gives at most one frame).
        (0..100).for_each(|_| _ = s.pump(10_000));
        s.drain_events().iter().filter(|e| matches!(e, Event::Spectrum { .. })).count()
    };
    let mut s = session();
    s.drain_events();
    let n = frames(&mut s);
    assert!((24..=26).contains(&n), "{n} frames, not 25 a second");
    let o = SpectrumOptions { window: FftWindow::Hann, overlap: 0.5, fps: 10.0, combine: FrameCombine::Mean };
    s.handle(Command::SetSpectrumOptions(o));
    assert!((9..=11).contains(&frames(&mut s)));
    s.handle(Command::SetSpectrumOptions(SpectrumOptions { fps: 0.0, ..o }));
    s.handle(Command::SetSpectrumOptions(SpectrumOptions { overlap: 0.95, ..o }));
    let ev = s.drain_events();
    assert_eq!(ev.iter().filter(|e| matches!(e, Event::Error(_))).count(), 2, "{ev:?}");
    let back: Command = serde_json::from_str(&serde_json::to_string(&Command::SetSpectrumOptions(o)).unwrap()).unwrap();
    assert_eq!(back, Command::SetSpectrumOptions(o));
}

#[test]
fn a_rate_rounded_just_under_the_minimum_is_accepted() {
    // The MSi2500 reports 2047999.95 for 2.048 MS/s; same shape, scaled to the 50 kS/s minimum.
    let mut s = session();
    s.handle(Command::SetSampleRate { hz: 49_999.99 });
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: 0.0, settings: Value::Null });
    s.pump(10_000);
    let ev = s.drain_events();
    assert!(!ev.iter().any(|e| matches!(e, Event::Error(_))), "{ev:?}");
}

#[test]
fn settings_and_errors_flow_through_events() {
    let mut s = session();
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: 0.0, settings: json!({ "gain": 2.0 }) });
    s.handle(Command::SetChannelSettings { id: 1, settings: json!({ "gain": 3.0 }) });
    s.handle(Command::AddChannel { plugin: "nope".into(), offset_hz: 0.0, settings: Value::Null });
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: 600_000.0, settings: Value::Null });
    // Below the channel's minimum rate: rejected, device rate unchanged.
    s.handle(Command::SetSampleRate { hz: 10_000.0 });
    assert_eq!(s.sample_rate(), Some(1_000_000.0));

    let ev = s.drain_events();
    assert!(ev.contains(&Event::ChannelSettings { id: 1, settings: json!({ "gain": 3.0, "stereo": false }) }));
    let errors = ev.iter().filter(|e| matches!(e, Event::Error(_))).count();
    assert_eq!(errors, 3, "{ev:?}");

    // Commands and events cross the web-worker / REST boundary as JSON.
    let cmd = Command::SetFrequency { hz: 145.5e6 };
    let back: Command = serde_json::from_str(&serde_json::to_string(&cmd).unwrap()).unwrap();
    assert_eq!(back, cmd);
}

#[test]
fn engine_mixes_mono_and_stereo_channels_into_stereo_frames() {
    for stereo in [false, true] {
        let mut s = session();
        s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: json!({ "stereo": stereo }) });
        let mut engine = Engine::from_session(s);
        let mix = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = mix.clone();
        engine.set_audio(Box::new(move |m| sink.lock().unwrap().extend_from_slice(m)));
        engine.step(0.05);
        let mix = mix.lock().unwrap();
        // 0.05 s at 50 kS/s = 2500 frames, two samples each.
        assert!(mix.len().abs_diff(5000) <= 4, "{}", mix.len());
        // The channel sees its tone at 0 Hz: I = 1, Q = 0.
        let f = &mix[mix.len() - 2..];
        if stereo {
            assert!((f[0] - 1.0).abs() < 1e-3 && f[1].abs() < 1e-3, "{f:?}");
        } else {
            assert!((f[0] - 1.0).abs() < 1e-3 && f[0] == f[1], "{f:?}");
        }
    }
}

#[test]
fn channel_tap_gets_only_its_channel_and_the_mix_is_unchanged() {
    let mut s = session();
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: json!({}) });
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: 0.0, settings: json!({ "stereo": true }) });
    let mut engine = Engine::from_session(s);
    let mix = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = mix.clone();
    engine.set_audio(Box::new(move |m| sink.lock().unwrap().extend_from_slice(m)));
    let tapped = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let t = tapped.clone();
    engine.set_channel_tap(1, Some(Box::new(move |a| t.lock().unwrap().push((a.id, a.rate, a.stereo, a.samples)))));
    engine.step(0.05);
    {
        let got = tapped.lock().unwrap();
        assert!(!got.is_empty() && got.iter().all(|(id, rate, stereo, _)| *id == 1 && *rate == 50_000.0 && !stereo));
        let n: usize = got.iter().map(|g| g.3.len()).sum();
        assert!(n.abs_diff(2500) <= 2, "{n}");
        // Channel 1 sits on the tone: I = 1.
        assert!((got.last().unwrap().3.last().unwrap() - 1.0).abs() < 1e-3);
        assert!(mix.lock().unwrap().len().abs_diff(5000) <= 4);
    }
    engine.set_channel_tap(1, None);
    let before = tapped.lock().unwrap().len();
    engine.step(0.05);
    assert_eq!(tapped.lock().unwrap().len(), before);
}

#[test]
fn a_channel_with_its_own_output_leaves_the_mix() {
    let mut s = session();
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: json!({}) });
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: 0.0, settings: json!({}) });
    let mut engine = Engine::from_session(s);
    let (mix, own) = (std::sync::Arc::new(std::sync::Mutex::new(Vec::new())), std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
    let (m, o) = (mix.clone(), own.clone());
    engine.set_audio(Box::new(move |f| m.lock().unwrap().extend_from_slice(f)));
    engine.set_channel_output(1, Some(Box::new(move |f| o.lock().unwrap().extend_from_slice(f))));
    engine.step(0.05);
    {
        // Channel 1 (on the tone) plays alone on its own output, as stereo frames; the mix has only channel 2 (silent).
        let (mix, own) = (mix.lock().unwrap(), own.lock().unwrap());
        assert!(own.len().abs_diff(5000) <= 4, "{}", own.len());
        assert!((own[own.len() - 2] - 1.0).abs() < 1e-3 && own[own.len() - 2] == own[own.len() - 1]);
        assert!(mix.len().abs_diff(5000) <= 4 && mix[mix.len() - 1].abs() < 1e-2, "{:?}", &mix[mix.len() - 2..]);
    }
    // Back in the mix.
    engine.set_channel_output(1, None);
    let before = own.lock().unwrap().len();
    engine.step(0.05);
    assert_eq!(own.lock().unwrap().len(), before);
    let mix = mix.lock().unwrap();
    assert!((mix[mix.len() - 1] - 1.0).abs() < 1e-2);
}

#[test]
fn channels_recorder_gets_every_channel_and_a_player_plays_without_a_radio() {
    let mut s = session();
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: json!({}) });
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: 0.0, settings: json!({}) });
    let mut engine = Engine::from_session(s);
    let ids = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
    let i = ids.clone();
    engine.set_channels_recorder(Some(Box::new(move |chs| i.lock().unwrap().extend(chs.iter().map(|c| c.id)))));
    engine.step(0.05);
    assert_eq!(ids.lock().unwrap().iter().copied().collect::<Vec<_>>(), vec![1, 2]);

    // No radio: 25 ms of a file at 0.5, then it ends; the speakers get exactly that.
    let mut engine = Engine::new(Registry::default());
    let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let h = heard.clone();
    engine.set_audio(Box::new(move |m| h.lock().unwrap().extend_from_slice(m)));
    let mut left = 1200;
    engine.set_player(Some(Box::new(move |mix: &mut [f32]| {
        let n = (mix.len() / 2).min(left);
        mix[..2 * n].iter_mut().for_each(|s| *s += 0.5);
        left -= n;
        left > 0
    })));
    engine.step(0.1);
    engine.step(0.1);
    let got = heard.lock().unwrap();
    assert_eq!(got.iter().filter(|s| **s == 0.5).count(), 2400, "{}", got.len());
}

#[test]
fn a_device_returned_after_close_is_dropped() {
    let mut s = session();
    let dev = s.take_device().expect("lent");
    s.handle(Command::CloseDevice);
    s.return_device(dev);
    s.handle(Command::SetRunning(true));
    assert!(s.take_device().is_none(), "closed while lent: must not come back");

    let mut s = session();
    let dev = s.take_device().expect("lent");
    s.return_device(dev);
    assert!(s.take_device().is_some(), "a normal return is kept");
}

#[test]
fn opening_or_closing_a_source_removes_every_channel_newest_first() {
    let mut s = session();
    for _ in 0..2 {
        s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: Value::Null });
    }
    s.drain_events();
    s.handle(Command::OpenDevice { driver: "fake".into(), id: "0".into() });
    let removed = |ev: Vec<Event>| ev.iter().filter_map(|e| if let Event::ChannelRemoved { id } = e { Some(*id) } else { None }).collect::<Vec<_>>();
    assert_eq!(removed(s.drain_events()), [2, 1]);
    s.pump(20_000);
    assert!(!s.drain_events().iter().any(|e| matches!(e, Event::Plugin(_))), "no channel left running");

    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: Value::Null });
    s.drain_events();
    s.handle(Command::CloseDevice);
    assert_eq!(removed(s.drain_events()), [3]);
}

/// Keeps the settings it is given, as "radio".
struct Keeper(Value);

impl RxChannel for Keeper {
    fn process(&mut self, _: &[Complex32], _: &mut ChannelOutput) {}
    fn settings(&self) -> Value {
        self.0.clone()
    }
    fn set_settings(&mut self, v: Value) -> Result<()> {
        self.0 = v;
        Ok(())
    }
}

struct KeeperPlugin;

impl RxChannelPlugin for KeeperPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        ChannelDescriptor { id: "radio", name: "Keeper", min_sample_rate: 50_000.0 }
    }
    fn create(&self, settings: Value, _: f64) -> Result<Box<dyn RxChannel>> {
        Ok(Box::new(Keeper(settings)))
    }
}

/// On a radio that demodulates itself, its receivers are told so; on any other, told otherwise,
/// even when their settings (saved on the first) say so.
#[test]
fn receivers_on_a_radio_that_demodulates_are_told_so() {
    let mut reg = Registry::default();
    reg.add_device(FakeDevices);
    reg.add_rx_channel(KeeperPlugin);
    reg.add_rx_channel(PowerMeterPlugin);
    let mut s = Session::new(reg);
    let told = |s: &mut Session| s.drain_events().iter().rev().find_map(|e| match e {
        Event::ChannelAdded { settings, .. } | Event::ChannelSettings { settings, .. } => Some(settings.clone()),
        _ => None,
    });
    s.handle(Command::OpenDevice { driver: "fake".into(), id: "narrow".into() });
    s.handle(Command::AddChannel { plugin: "radio".into(), offset_hz: 0.0, settings: json!({ "mode": "Am" }) });
    assert_eq!(told(&mut s), Some(json!({ "mode": "Am", "demodulated": true })));
    s.handle(Command::SetChannelSettings { id: 1, settings: json!({ "mode": "Nfm" }) });
    assert_eq!(told(&mut s), Some(json!({ "mode": "Nfm", "demodulated": true })));
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: 0.0, settings: json!({ "gain": 2.0 }) });
    assert_eq!(told(&mut s).unwrap().get("demodulated"), None, "only the radio channel");
    s.handle(Command::OpenDevice { driver: "fake".into(), id: "0".into() });
    s.handle(Command::AddChannel { plugin: "radio".into(), offset_hz: 0.0, settings: json!({ "mode": "Am", "demodulated": true }) });
    assert_eq!(told(&mut s), Some(json!({ "mode": "Am", "demodulated": false })));
    s.handle(Command::AddChannel { plugin: "radio".into(), offset_hz: 0.0, settings: Value::Null });
    assert_eq!(told(&mut s), Some(json!({ "demodulated": false })));
}

/// A frequency the radio cannot reach is refused before the radio is touched, with its range;
/// with an up-converter the range moves by the converter's offset.
#[test]
fn out_of_range_frequency_is_refused_with_the_range() {
    let mut s = session();
    let caps = s.drain_events().into_iter().find_map(|e| match e {
        Event::DeviceCaps { frequency_ranges, .. } => Some(frequency_ranges),
        _ => None,
    });
    assert_eq!(caps, Some(vec![(24e6, 1766e6)]));
    s.handle(Command::SetFrequency { hz: 7.1e6 });
    let ev = s.drain_events();
    assert!(
        matches!(&ev[..], [Event::Error(m)] if m.contains("7.1 MHz is not possible") && m.contains("24–1766 MHz")),
        "{ev:?}"
    );
    // A 125 MHz up-converter: the radio tunes f + 125 MHz, so 7.1 MHz is now reachable.
    s.handle(Command::SetDeviceSettings(serde_json::json!({ "converter_hz": -125e6 })));
    s.handle(Command::SetFrequency { hz: 7.1e6 });
    let ev = s.drain_events();
    assert!(ev.contains(&Event::FrequencyChanged { hz: 7.1e6 }), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, Event::DeviceCaps { frequency_ranges, .. } if frequency_ranges == &vec![(0.0, 1641e6)])), "{ev:?}");
}

#[test]
fn no_limits_lets_any_frequency_through() {
    let mut s = session();
    s.drain_events();
    s.handle(Command::SetDeviceSettings(serde_json::json!({ "no_limits": true })));
    s.handle(Command::SetFrequency { hz: 2400e6 });
    assert!(s.drain_events().contains(&Event::FrequencyChanged { hz: 2400e6 }));
    s.handle(Command::SetDeviceSettings(serde_json::json!({ "no_limits": false })));
    s.drain_events();
    s.handle(Command::SetFrequency { hz: 2500e6 });
    assert!(matches!(&s.drain_events()[..], [Event::Error(m)] if m.contains("not possible")));
}

/// Two channels on one offset and rate get exactly what one alone would, and the second carries on
/// unbroken when the first is removed (they share the mixing and decimation).
#[test]
fn channels_on_one_offset_share_their_input_seamlessly() {
    let stereo = json!({ "stereo": true });
    let (mut two, mut one) = (session(), session());
    for _ in 0..2 {
        two.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ - 3_000.0, settings: stereo.clone() });
    }
    one.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ - 3_000.0, settings: stereo });
    let samples = |a: Vec<sdr_session::ChannelAudio>| a.into_iter().map(|a| a.samples).collect::<Vec<_>>();
    for _ in 0..3 {
        let (both, alone) = (samples(two.pump(20_000)), samples(one.pump(20_000)));
        assert_eq!(both, [alone[0].clone(), alone[0].clone()]);
    }
    two.handle(Command::RemoveChannel { id: 1 });
    for _ in 0..3 {
        assert_eq!(samples(two.pump(20_000)), samples(one.pump(20_000)));
    }
}

#[test]
fn decimation_rebuilds_the_channels_or_is_refused() {
    let mut s = session();
    s.handle(Command::AddChannel { plugin: "wide".into(), offset_hz: 0.0, settings: Value::Null });
    s.drain_events();
    s.handle(Command::SetDeviceSettings(json!({ "decimation": 4 })));
    let ev = s.drain_events();
    assert!(ev.contains(&Event::SampleRateChanged { hz: 250_000.0 }), "{ev:?}");
    s.pump(25_000);
    assert_eq!(s.pump(25_000)[0].samples.len(), 25_000, "wide now runs undecimated");
    // 1 MS/s / 32 is below the channel's 50 kS/s: refused, and the radio stays as it was.
    s.handle(Command::SetDeviceSettings(json!({ "decimation": 32 })));
    assert!(s.drain_events().iter().any(|e| matches!(e, Event::Error(m) if m.contains("needs at least"))));
    assert_eq!(s.sample_rate(), Some(250_000.0));
}

#[test]
fn channel_iq_tap_gets_the_channels_own_iq() {
    let mut s = session();
    s.handle(Command::AddChannel { plugin: "power".into(), offset_hz: TONE_HZ, settings: Value::Null });
    let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let g = got.clone();
    s.set_channel_iq_tap(1, "a", Some(Box::new(move |f, r, iq: &[Complex32]| g.lock().unwrap().push((f, r, iq.len(), iq[iq.len() - 1].norm())))))
        .unwrap();
    assert!(s.set_channel_iq_tap(9, "a", None).is_err());
    s.pump(20_000);
    s.pump(20_000);
    // The tone sits on the channel: a steady unit magnitude at 50 kS/s, at 100.1 MHz.
    let (f, r, n, m) = got.lock().unwrap()[1];
    assert_eq!((f, r, n), (100e6 + TONE_HZ, 50_000.0, 1000));
    assert!((m - 1.0).abs() < 0.01, "{m}");

    // A second tap (recording while the IQ goes out) gets the same blocks; each stops on its own.
    let second = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = second.clone();
    s.set_channel_iq_tap(1, "b", Some(Box::new(move |_, _, iq: &[Complex32]| _ = c.fetch_add(iq.len(), std::sync::atomic::Ordering::Relaxed)))).unwrap();
    s.pump(20_000);
    assert_eq!(got.lock().unwrap().len(), 3);
    assert_eq!(second.load(std::sync::atomic::Ordering::Relaxed), 1000);
    s.set_channel_iq_tap(1, "a", None).unwrap();
    s.pump(20_000);
    assert_eq!(got.lock().unwrap().len(), 3, "a stopped");
    assert_eq!(second.load(std::sync::atomic::Ordering::Relaxed), 2000, "b still runs");
}

/// A radio with its own knob (as the ATS-Mini): it moves its dial by itself and says `live`.
struct KnobDevice {
    info: DeviceInfo,
    freq: f64,
    reads: usize,
}

impl Device for KnobDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn sample_rate(&self) -> f64 {
        48_000.0
    }
    fn set_sample_rate(&mut self, _hz: f64) -> Result<()> {
        Ok(())
    }
    fn frequency(&self) -> f64 {
        self.freq
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        self.freq = hz;
        Ok(())
    }
    fn settings(&self) -> Value {
        json!({ "live": true, "rssi": 20 })
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        self.reads += 1;
        // The knob turned 1 kHz up after a while.
        if self.reads == 30 {
            self.freq += 1000.0;
        }
        Ok(buf.len())
    }
}

struct KnobDevices;

impl DevicePlugin for KnobDevices {
    fn id(&self) -> &'static str {
        "knob"
    }
    fn enumerate(&self) -> Vec<DeviceInfo> {
        Vec::new()
    }
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(KnobDevice { info: info.clone(), freq: 14_074_000.0, reads: 0 }))
    }
}

#[test]
fn a_radio_turned_by_hand_moves_the_centre_and_its_meter_updates() {
    let mut reg = Registry::default();
    reg.add_device(KnobDevices);
    let mut s = Session::new(reg);
    s.handle(Command::OpenDevice { driver: "knob".into(), id: "0".into() });
    s.handle(Command::SetRunning(true));
    s.drain_events();
    let mut events = Vec::new();
    for _ in 0..100 {
        s.pump(480);
        events.extend(s.drain_events());
    }
    let freqs: Vec<f64> = events.iter().filter_map(|e| if let Event::FrequencyChanged { hz } = e { Some(*hz) } else { None }).collect();
    assert_eq!(freqs.first(), Some(&14_075_000.0), "{freqs:?}");
    assert!(events.iter().any(|e| matches!(e, Event::DeviceCaps { settings, .. } if settings["rssi"] == 20)));
}
