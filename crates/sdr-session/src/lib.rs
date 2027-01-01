//! Use-case layer. Frontends send `Command`s and read `Event`s; they never touch devices or DSP.
//! The session is synchronous; the frontend decides which thread (or web worker) drives `pump`.

pub mod activity;
pub mod alerts;
pub mod areas;
pub mod blespam;
pub mod classify;
pub mod converter;
mod engine;
pub mod ais_spoof;
pub mod cell_towers;
pub mod cell_track;
pub mod followers;
pub mod fpv;
pub mod gnss;
pub mod gnss_cells;
pub mod gnss_health;
pub mod history;
pub mod landmask;
pub mod rogue_cell;
pub mod hunt;
pub mod offline;
pub mod presence;
pub mod remotes;
pub mod relate;
pub mod roomsweep;
pub mod scan;
pub mod survey;
pub mod sweep;
pub mod transmit;
pub mod vehicles;
pub mod watch;
pub mod trunk;
pub use engine::{AUDIO_RATE, AudioSink, AudioSource, ChannelTap, ChannelsSink, Engine};

use sdr_core::{Command, Complex32, Device, DeviceInfo, Error, Event, FrameCombine, Result, SpectrumOptions};
use sdr_dsp::{Decimator, Nco, Spectrum};
use sdr_plugin_api::{ChannelOutput, Registry, RxChannel};
use serde_json::Value;

struct Slot {
    id: u32,
    plugin: String,
    offset_hz: f64,
    nco: Nco,
    decim: Decimator,
    channel: Box<dyn RxChannel>,
    scratch: Vec<Complex32>,
    narrow: Vec<Complex32>,
    /// Get the channel's IQ (after mixing and decimation), by name: per-receiver IQ sinks, so a
    /// receiver can be recorded while its IQ also goes out.
    iq_taps: Vec<(&'static str, IqTap)>,
}

/// Audio a channel produced during one `pump`.
pub struct ChannelAudio {
    pub id: u32,
    pub rate: f64,
    /// Mono, or interleaved L,R frames when `stereo`.
    pub samples: Vec<f32>,
    pub stereo: bool,
}

/// |I| or |Q| at or above this (of full scale 1.0) counts as clipped: an 8-bit radio's top few
/// codes, so a converter at its limit is caught without counting ordinary strong samples.
const CLIP: f32 = 0.984;

pub struct Session {
    registry: Registry,
    device: Option<Box<dyn Device>>,
    /// The device is out on loan; cleared by OpenDevice/CloseDevice so a late return is dropped.
    lent: bool,
    running: bool,
    channels: Vec<Slot>,
    next_id: u32,
    fft_size: usize,
    spectrum_options: SpectrumOptions,
    spectrum: Option<Spectrum>,
    iq: Vec<Complex32>,
    events: Vec<Event>,
    /// Every block read also goes here, when set (the desktop app's "mark a signal afterwards").
    history: Option<std::sync::Arc<std::sync::Mutex<history::IqHistory>>>,
    /// Every block read also goes to these (recording IQ to a file, IQ over UDP), by name.
    iq_taps: Vec<(&'static str, IqTap)>,
    pace: Pace,
    /// Samples, clipped samples and the peak (largest |I| or |Q|) since the last `InputLevel`.
    input: (usize, usize, f32),
    /// The open radio demodulates itself (`settings()["narrow"]["demodulated"]`, the ATS-Mini).
    demodulated: bool,
}

/// How long the radio's delivery is measured before it is judged.
const PACE_S: f64 = 3.0;

/// Whether the radio delivers its sample rate. Fewer samples than the clock says means some were
/// lost: an RTL-SDR above 2.4 MS/s, or processing that cannot keep up. Either way the sound breaks
/// up and the waterfall gets dark lines, so it is said once, with what to do.
#[derive(Default)]
struct Pace {
    /// When the window began, at which (rate, centre), and the last block's time.
    start: Option<(web_time::Instant, f64, f64)>,
    last: Option<web_time::Instant>,
    samples: u64,
    warned: bool,
    /// The last window was short too. A decoder busy for a moment leaves a backlog that the
    /// next window catches up on (more than 100 %); only losses stay short window after window.
    short: bool,
}

impl Pace {
    /// Counts `n` samples read at `rate` and `centre`; once a window ends, the share delivered.
    /// A new rate or centre, or a pause (stopped, radio lent out), starts a new window.
    fn count(&mut self, now: web_time::Instant, rate: f64, centre: f64, n: usize) -> Option<f64> {
        let paused = self.last.is_none_or(|t| (now - t).as_secs_f64() > 0.5);
        self.last = Some(now);
        let Some((t0, ..)) = self.start.filter(|&(_, r, c)| r == rate && c == centre && !paused) else {
            (self.start, self.samples) = (Some((now, rate, centre)), 0);
            return None;
        };
        self.samples += n as u64;
        let dt = (now - t0).as_secs_f64();
        if dt < PACE_S {
            return None;
        }
        let share = self.samples as f64 / (rate * dt);
        (self.start, self.samples) = (Some((now, rate, centre)), 0);
        Some(share)
    }

    /// The warning to give for a window's share, once per spell of losses.
    fn judge(&mut self, share: f64, rate: f64) -> Option<String> {
        if share >= 0.98 {
            self.warned = false;
        }
        let was_short = std::mem::replace(&mut self.short, share < 0.95);
        if share >= 0.95 || !was_short || self.warned {
            return None;
        }
        self.warned = true;
        Some(format!(
            "The radio delivers only {:.0} % of its {:.2} MS/s: samples are lost, so the sound breaks up and the waterfall shows dark lines. Lower the view width (sample rate) in the Radio tab; an RTL-SDR is steady up to 2.4 MS/s.",
            share * 100.0,
            rate / 1e6
        ))
    }
}

/// Gets every block of raw IQ as read: (centre Hz, sample rate, samples).
pub type IqTap = Box<dyn FnMut(f64, f64, &[Complex32]) + Send>;

impl Session {
    pub fn new(registry: Registry) -> Self {
        Self {
            registry,
            device: None,
            lent: false,
            running: false,
            channels: Vec::new(),
            next_id: 1,
            fft_size: 2048,
            spectrum_options: SpectrumOptions::default(),
            spectrum: None,
            iq: Vec::new(),
            events: Vec::new(),
            history: None,
            iq_taps: Vec::new(),
            pace: Pace::default(),
            input: (0, 0, 0.0),
            demodulated: false,
        }
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub fn is_running(&self) -> bool {
        self.running && self.device.is_some()
    }

    pub fn sample_rate(&self) -> Option<f64> {
        self.device.as_ref().map(|d| d.sample_rate())
    }

    /// Lends the open device out (to a sweep that needs it alone); the session idles until
    /// [`Session::return_device`].
    pub fn take_device(&mut self) -> Option<Box<dyn Device>> {
        let d = self.device.take();
        self.lent |= d.is_some();
        d
    }

    /// Takes a lent device back, unless a device was opened or closed meanwhile (then it is dropped).
    pub fn return_device(&mut self, dev: Box<dyn Device>) {
        if std::mem::take(&mut self.lent) && self.device.is_none() {
            self.device = Some(dev);
        }
    }

    fn open_wrapped(&self, driver: String, id: String) -> Result<Box<dyn Device>> {
        let plugin = self.registry.device(&driver).ok_or_else(|| Error::NotFound(format!("device plugin {driver}")))?;
        // Outermost, the range check: a frequency the radio cannot reach (after the
        // converter's shift) is refused before the radio is touched, also by tools it is lent to.
        Ok(Box::new(sdr_core::InRange(Box::new(converter::Converter::new(plugin.open(&DeviceInfo { driver, label: id.clone(), id })?)), false)))
    }

    /// After [`Session::take_device`] and dropping the radio (a half-duplex radio transmitting):
    /// opens it again as it was, keeping the receivers. If it cannot, the radio is closed.
    pub fn reopen_device(&mut self, info: &DeviceInfo, rate: f64, hz: f64, settings: Value) {
        let r = self.open_wrapped(info.driver.clone(), info.id.clone()).and_then(|mut d| {
            d.set_sample_rate(rate)?;
            d.set_frequency(hz)?;
            // Read-only fields come back as they are; a setting the radio now refuses is not fatal.
            let _ = d.set_settings(settings);
            Ok(d)
        });
        match r {
            Ok(d) => self.return_device(d),
            Err(e) => {
                self.handle(Command::CloseDevice);
                self.events.push(Event::Error(format!("the receiver could not take the radio back: {e}")));
            }
        }
    }

    /// Applies a command. Failures are reported as `Event::Error`, never panics.
    pub fn handle(&mut self, cmd: Command) {
        if let Err(e) = self.try_handle(cmd) {
            self.events.push(Event::Error(e.to_string()));
        }
    }

    /// Keeps the raw IQ read from now on in `h` as well.
    pub fn set_history(&mut self, h: Option<std::sync::Arc<std::sync::Mutex<history::IqHistory>>>) {
        self.history = h;
    }

    /// Sends every block of raw IQ read from now on to `tap` too, replacing the tap named `name`
    /// (None: stop it).
    pub fn set_iq_tap(&mut self, name: &'static str, tap: Option<IqTap>) {
        self.iq_taps.retain(|(n, _)| *n != name);
        self.iq_taps.extend(tap.map(|t| (name, t)));
    }

    /// Sends channel `id`'s IQ to `tap` from now on: (its frequency, its rate, samples), replacing
    /// the channel's tap named `name` (None: stop it). The taps go with the channel.
    pub fn set_channel_iq_tap(&mut self, id: u32, name: &'static str, tap: Option<IqTap>) -> Result<()> {
        let i = self.slot_index(id)?;
        let taps = &mut self.channels[i].iq_taps;
        taps.retain(|(n, _)| *n != name);
        taps.extend(tap.map(|t| (name, t)));
        Ok(())
    }

    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// Reads up to `block_len` samples from the device and runs the spectrum and every channel.
    /// Returns nothing while stopped. A device read error stops the session and is reported.
    pub fn pump(&mut self, block_len: usize) -> Vec<ChannelAudio> {
        if !self.is_running() {
            return Vec::new();
        }
        let dev = self.device.as_mut().expect("checked by is_running");
        self.iq.resize(block_len, Complex32::default());
        let n = match dev.read(&mut self.iq) {
            Ok(n) => n,
            Err(e) => {
                self.running = false;
                self.events.push(Event::Error(e.to_string()));
                self.events.push(Event::Running(false));
                return Vec::new();
            }
        };
        let block = &self.iq[..n];
        // Recordings and the demo radio make their samples on demand: nothing to lose. A stream
        // (network, sound card) runs at its sender's pace, which no setting here can change.
        if !matches!(dev.info().driver.as_str(), "file" | "demo" | "iqtcp" | "iqudp" | "soundiq" | "loopback" | "kiwi" | "sdrpp" | "atsmini")
            && let Some(share) = self.pace.count(web_time::Instant::now(), dev.sample_rate(), dev.frequency(), n)
            && let Some(warning) = self.pace.judge(share, dev.sample_rate())
        {
            self.events.push(Event::Error(warning));
        }
        // Clipping: a sample whose I or Q sits at the converter's limit.
        let (seen, clipped, peak) = &mut self.input;
        for z in block {
            let m = z.re.abs().max(z.im.abs());
            *peak = peak.max(m);
            *clipped += (m >= CLIP) as usize;
        }
        *seen += n;
        if *seen as f64 >= dev.sample_rate() / 2.0 {
            self.events.push(Event::InputLevel { peak_dbfs: 20.0 * peak.max(1e-6).log10(), clipped: *clipped as f32 / *seen as f32 });
            self.input = (0, 0, 0.0);
            // A recording reports where it is playing: send that along for the position slider. A
            // radio with its own knob and meter (`live`) reports those, and where its dial is now.
            let settings = dev.settings();
            let live = settings.get("live").is_some();
            if live || settings.get("position_s").is_some() {
                self.events.push(Event::DeviceCaps { sample_rates: dev.sample_rates(), settings, frequency_ranges: dev.frequency_ranges() });
            }
            if live {
                self.events.push(Event::FrequencyChanged { hz: dev.frequency() });
            }
        }
        if let Some(h) = &self.history {
            h.lock().unwrap().push(dev.frequency(), dev.sample_rate(), block);
        }
        for (_, tap) in &mut self.iq_taps {
            tap(dev.frequency(), dev.sample_rate(), block);
        }
        let (centre, rate) = (dev.frequency(), dev.sample_rate());

        if let Some(frame) = self.spectrum.as_mut().and_then(|s| s.push(block)) {
            self.events.push(Event::Spectrum { center_hz: dev.frequency(), sample_rate: dev.sample_rate(), db: frame });
        }

        let (mut audio, mut crashed) = (Vec::new(), Vec::new());
        for i in 0..self.channels.len() {
            let (done, rest) = self.channels.split_at_mut(i);
            let slot = &mut rest[0];
            // Channels at one offset and rate (radio, decoder and analyser on one VFO) share the
            // mixing and decimation; each keeps the shared state, so closing the first is seamless.
            if let Some(lead) = done.iter().find(|s| s.offset_hz == slot.offset_hz && s.decim.factor() == slot.decim.factor()) {
                slot.narrow.clone_from(&lead.narrow);
                slot.nco.clone_from(&lead.nco);
                slot.decim.clone_from(&lead.decim);
            } else {
                slot.scratch.clear();
                slot.scratch.extend_from_slice(block);
                slot.nco.mix(&mut slot.scratch);
                slot.narrow.clear();
                slot.decim.process(&slot.scratch, &mut slot.narrow);
            }

            for (_, tap) in &mut slot.iq_taps {
                tap(centre + slot.offset_hz, rate / slot.decim.factor() as f64, &slot.narrow);
            }
            let mut out = ChannelOutput::default();
            // A bug in one decoder removes that channel, not the whole DSP thread.
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| slot.channel.process(&slot.narrow, &mut out)));
            if let Err(p) = ran {
                let why = panic_text(&*p);
                crashed.push((slot.id, format!("The {} channel stopped after an internal error: {why}", slot.plugin)));
                continue;
            }
            for mut e in out.events {
                e.source = slot.id;
                self.events.push(Event::Plugin(e));
            }
            if let Some(rate) = slot.channel.audio_rate().filter(|_| !out.audio.is_empty()) {
                audio.push(ChannelAudio { id: slot.id, rate, samples: out.audio, stereo: out.stereo });
            }
        }
        for (id, why) in crashed {
            self.channels.retain(|s| s.id != id);
            self.events.push(Event::Error(why));
            self.events.push(Event::ChannelRemoved { id });
        }
        audio
    }

    fn try_handle(&mut self, cmd: Command) -> Result<()> {
        match cmd {
            Command::ListDevices => {
                let list = self.registry.devices().iter().flat_map(|p| p.enumerate()).collect();
                self.events.push(Event::Devices(list));
            }
            Command::OpenDevice { driver, id } => {
                self.remove_channels();
                let dev = self.open_wrapped(driver, id)?;
                let info = dev.info().clone();
                self.demodulated = dev.settings()["narrow"]["demodulated"] == true;
                self.device = Some(dev);
                self.lent = false;
                self.rebuild()?;
                self.events.push(Event::DeviceOpened(info));
                self.emit_caps();
                self.emit_tuning();
            }
            Command::CloseDevice => {
                self.remove_channels();
                self.device = None;
                self.lent = false;
                self.running = false;
                self.events.push(Event::Running(false));
                self.events.push(Event::DeviceClosed);
            }
            Command::SetRunning(on) => {
                if on && self.device.is_none() {
                    return Err(Error::Device("no device open".into()));
                }
                self.running = on;
                self.events.push(Event::Running(on));
            }
            Command::SetFrequency { hz } => {
                let dev = self.device_mut()?;
                dev.set_frequency(hz)?;
                let hz = dev.frequency();
                self.events.push(Event::FrequencyChanged { hz });
            }
            Command::SetSampleRate { hz } => {
                // Check every channel can run at the new rate first, so a rejected rate leaves the device untouched.
                for slot in &self.channels {
                    self.channel_plan(&slot.plugin, &slot.channel.settings(), hz)?;
                }
                self.device_mut()?.set_sample_rate(hz)?;
                self.rebuild()?;
                self.emit_tuning();
            }
            Command::AddChannel { plugin, offset_hz, settings } => {
                let rate = self.device_mut()?.sample_rate();
                check_offset(offset_hz, rate)?;
                let settings = self.fit(&plugin, settings);
                let (factor, input_rate) = self.channel_plan(&plugin, &settings, rate)?;
                let p = self.registry.rx_channel(&plugin).expect("checked by channel_plan");
                let channel = p.create(settings, input_rate)?;
                let id = self.next_id;
                self.next_id += 1;
                self.events.push(Event::ChannelAdded { id, plugin: plugin.clone(), offset_hz, settings: channel.settings() });
                self.channels.push(Slot {
                    id,
                    plugin,
                    offset_hz,
                    nco: Nco::new(offset_hz, rate),
                    decim: Decimator::new(factor),
                    channel,
                    scratch: Vec::new(),
                    narrow: Vec::new(),
                    iq_taps: Vec::new(),
                });
            }
            Command::RemoveChannel { id } => {
                let i = self.slot_index(id)?;
                self.channels.remove(i);
                self.events.push(Event::ChannelRemoved { id });
            }
            Command::SetChannelOffset { id, offset_hz } => {
                let rate = self.device_mut()?.sample_rate();
                check_offset(offset_hz, rate)?;
                let i = self.slot_index(id)?;
                let slot = &mut self.channels[i];
                slot.offset_hz = offset_hz;
                slot.nco.set_freq(offset_hz, rate);
                self.events.push(Event::ChannelOffset { id, offset_hz });
            }
            Command::SetChannelSettings { id, settings } => {
                let i = self.slot_index(id)?;
                let settings = self.fit(&self.channels[i].plugin, settings);
                // A channel whose rate follows its settings (a flowgraph) is made again at the new rate.
                let plan = self.sample_rate().map(|rate| self.channel_plan(&self.channels[i].plugin, &settings, rate)).transpose()?;
                let slot = &mut self.channels[i];
                match plan {
                    Some((factor, input_rate)) if factor != slot.decim.factor() => {
                        let p = self.registry.rx_channel(&slot.plugin).expect("checked by channel_plan");
                        slot.channel = p.create(settings, input_rate)?;
                        slot.decim = Decimator::new(factor);
                    }
                    _ => slot.channel.set_settings(settings)?,
                }
                self.events.push(Event::ChannelSettings { id, settings: slot.channel.settings() });
            }
            Command::SetDeviceSettings(v) => {
                let dev = self.device_mut()?;
                let (rate, old) = (dev.sample_rate(), dev.settings());
                dev.set_settings(v)?;
                // Decimation changes the rate: every channel must still run, as for SetSampleRate.
                let new = dev.sample_rate();
                if new != rate {
                    if let Some(e) = self.channels.iter().find_map(|s| self.channel_plan(&s.plugin, &s.channel.settings(), new).err()) {
                        self.device_mut()?.set_settings(old)?;
                        return Err(e);
                    }
                    self.rebuild()?;
                    self.emit_tuning();
                }
                self.emit_caps();
                // A converter change moves the shown frequency.
                let hz = self.device_mut()?.frequency();
                self.events.push(Event::FrequencyChanged { hz });
            }
            Command::SetFftSize(n) => {
                if !(64..=1 << 18).contains(&n) {
                    return Err(Error::InvalidArgument(format!("FFT size {n} outside 64..262144")));
                }
                self.fft_size = n;
                self.rebuild()?;
            }
            Command::SetSpectrumOptions(o) => {
                if !(0.0..=0.9).contains(&o.overlap) || !(1.0..=60.0).contains(&o.fps) {
                    return Err(Error::InvalidArgument(format!("spectrum overlap {} (0 to 0.9) or {} frames/s (1 to 60)", o.overlap, o.fps)));
                }
                self.spectrum_options = o;
                if let Some(rate) = self.sample_rate() {
                    self.spectrum = Some(self.new_spectrum(rate));
                }
            }
        }
        Ok(())
    }

    /// A receiver on a radio that demodulates itself plays its sound as it comes: the radio
    /// channel is told so, and told otherwise on any other radio (settings saved there carry it).
    fn fit(&self, plugin: &str, mut settings: Value) -> Value {
        if plugin == "radio" {
            if settings.is_null() {
                settings = Value::Object(Default::default());
            }
            if let Some(o) = settings.as_object_mut() {
                o.insert("demodulated".into(), self.demodulated.into());
            }
        }
        settings
    }

    /// A new or closed source starts with no channels. Newest first, so a decoder's channels go
    /// before the VFO it follows (the app stops it on the VFO without removing them again).
    fn remove_channels(&mut self) {
        while let Some(s) = self.channels.pop() {
            self.events.push(Event::ChannelRemoved { id: s.id });
        }
    }

    fn emit_caps(&mut self) {
        if let Some(d) = &self.device {
            self.events.push(Event::DeviceCaps { sample_rates: d.sample_rates(), settings: d.settings(), frequency_ranges: d.frequency_ranges() });
        }
    }

    fn emit_tuning(&mut self) {
        if let Some(d) = &self.device {
            self.events.push(Event::FrequencyChanged { hz: d.frequency() });
            self.events.push(Event::SampleRateChanged { hz: d.sample_rate() });
        }
    }

    fn device_mut(&mut self) -> Result<&mut Box<dyn Device>> {
        self.device.as_mut().ok_or_else(|| Error::Device("no device open".into()))
    }

    fn slot_index(&self, id: u32) -> Result<usize> {
        self.channels.iter().position(|s| s.id == id).ok_or_else(|| Error::NotFound(format!("channel {id}")))
    }

    /// Decimation factor and resulting channel input rate for `plugin` made with `settings` at device rate `rate`.
    fn channel_plan(&self, plugin: &str, settings: &Value, rate: f64) -> Result<(usize, f64)> {
        let p = self.registry.rx_channel(plugin).ok_or_else(|| Error::NotFound(format!("channel plugin {plugin}")))?;
        offline::plan(p, settings, rate)
    }

    fn new_spectrum(&self, rate: f64) -> Spectrum {
        let o = self.spectrum_options;
        let combine = match o.combine {
            FrameCombine::Latest => sdr_dsp::Combine::Latest,
            FrameCombine::Mean => sdr_dsp::Combine::Mean,
            FrameCombine::Max => sdr_dsp::Combine::Max,
        };
        let window = sdr_dsp::cosine_window(o.window.cosine_terms(), self.fft_size);
        Spectrum::with(&window, (rate / o.fps as f64) as usize, o.overlap, combine)
    }

    /// Device rate or FFT size changed: rebuild the spectrum and re-create channels at their new input rate.
    fn rebuild(&mut self) -> Result<()> {
        let Some(rate) = self.sample_rate() else { return Ok(()) };
        self.spectrum = Some(self.new_spectrum(rate));
        for i in 0..self.channels.len() {
            let settings: Value = self.channels[i].channel.settings();
            let (factor, input_rate) = self.channel_plan(&self.channels[i].plugin, &settings, rate)?;
            let p = self.registry.rx_channel(&self.channels[i].plugin).expect("checked by channel_plan");
            let slot = &mut self.channels[i];
            slot.channel = p.create(settings, input_rate)?;
            slot.decim = Decimator::new(factor);
            slot.nco = Nco::new(slot.offset_hz, rate);
        }
        Ok(())
    }
}

/// A tool that needs the radio to itself for a while (a sweep, a scan, an assistant's job). Its
/// host takes the radio from the session and steps the job with it; the radio goes back once
/// `poll` says it is finished, or when the host drops the job (no radio open, or the radio was
/// closed meanwhile); a job tells its owner so in its `Drop`. The same job runs on a desktop
/// thread and in a browser's frame loop.
pub trait RadioJob: Send {
    /// Goes on, reading about `budget` samples at most; true once finished.
    fn poll(&mut self, dev: &mut dyn Device, budget: usize) -> bool;
}

/// Text of a caught panic, for the error shown to the user.
pub fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "panic".into())
}

fn check_offset(offset_hz: f64, rate: f64) -> Result<()> {
    if offset_hz.abs() >= rate / 2.0 {
        return Err(Error::InvalidArgument(format!("offset {offset_hz} Hz outside ±{} Hz", rate / 2.0)));
    }
    Ok(())
}

#[cfg(test)]
mod pace_tests {
    use super::Pace;
    use std::time::Duration;

    /// Feeds `share` of `rate` in 10 ms blocks for `secs`, from `t`; returns the shares judged.
    fn feed(p: &mut Pace, t: &mut web_time::Instant, rate: f64, share: f64, secs: f64) -> Vec<f64> {
        let mut out = Vec::new();
        for _ in 0..(secs * 100.0) as usize {
            *t += Duration::from_millis(10);
            out.extend(p.count(*t, rate, 100e6, (rate * share / 100.0) as usize));
        }
        out
    }

    #[test]
    fn losses_are_said_once_per_spell() {
        let (mut p, mut t) = (Pace::default(), web_time::Instant::now());
        let full = feed(&mut p, &mut t, 2.4e6, 1.0, 7.0);
        assert!(!full.is_empty() && full.iter().all(|s| (s - 1.0).abs() < 0.01), "{full:?}");
        assert!(full.iter().all(|&s| p.judge(s, 2.4e6).is_none()));
        let short = feed(&mut p, &mut t, 3.2e6, 0.9, 7.0);
        assert!(short.iter().all(|s| (s - 0.9).abs() < 0.01), "{short:?}");
        let said: Vec<String> = short.iter().filter_map(|&s| p.judge(s, 3.2e6)).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("90 %") && said[0].contains("3.20 MS/s"), "{}", said[0]);
        // A backlog caught up on in the next window is no loss.
        let mut q = Pace::default();
        assert!([1.0, 0.88, 1.12, 0.9, 1.1].iter().all(|&s| q.judge(s, 10e6).is_none()));
        // A pause (radio lent out) starts over instead of counting the gap as lost.
        t += Duration::from_secs(5);
        assert!(feed(&mut p, &mut t, 3.2e6, 1.0, 1.0).is_empty());
    }
}
