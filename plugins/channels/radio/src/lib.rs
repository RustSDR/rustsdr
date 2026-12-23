//! Analog demodulator channel ("radio"): WFM (stereo + RDS), NFM, AM (envelope or synchronous),
//! DSB, USB, LSB, CW, and raw IQ.
//! Chain: noise blanker → decimate to an IF rate for the mode → passband filter → demod →
//! noise reduction / notches → AGC → resample to audio.
//!
//! Settings (JSON, every field optional; see [`Settings`]) and events:
//! - "level" `{db, open, stereo, ctcss, dcs}` 20×/s: channel power in dBFS, squelch state, whether
//!   the output is stereo now, and the CTCSS tone (Hz) / DCS code (octal digits) heard, if any.
//! - "rds" `{pi, ps, rt, pty, pty_name, tp, ta, ct, ptyn, long_ps, country, af_khz, af_regional_khz,
//!   rt_plus, eon, tmc_ltn, tmc}` when WFM RDS data changes (`pi` as hex text, `ct` as local ISO 8601
//!   time with offset, `rt_plus` as {content type: text}, `eon` as [{pi, ps, af_khz, pty_name, tp,
//!   ta}], `tmc` as traffic messages [{text, events, location, extent, duration, diversion,
//!   diversion_route, speed_limit_kmh, length, starts, until, supplementary}], `location` null when
//!   the service encrypts it).
//! - "text" `{text, decoder: "morse", wpm}` in CW mode.

use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::audio::{
    Agc, Biquad, CarrierAgc, CarrierPll, DcBlock, Deemphasis, FmDiscriminator, Lms,
};
use sdr_dsp::cw::CwDecoder;
use sdr_dsp::rds::Rds;
use sdr_dsp::stereo::StereoDecoder;
use sdr_dsp::tone::{CtcssDetector, DCS_CODES, DcsDetector};
use sdr_dsp::{Decimator, Fir, Nco, NoiseBlanker, Resampler, Spectrum};
use sdr_plugin_api::{ChannelDescriptor, ChannelOutput, Registry, RxChannel, RxChannelPlugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod presets;

pub const AUDIO_RATE: f64 = 48_000.0;

pub fn register(reg: &mut Registry) {
    reg.add_rx_channel(RadioPlugin);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Wfm,
    Nfm,
    Am,
    Dsb,
    Usb,
    Lsb,
    Cw,
}

impl Mode {
    pub const ALL: [Mode; 7] = [
        Mode::Wfm,
        Mode::Nfm,
        Mode::Am,
        Mode::Dsb,
        Mode::Usb,
        Mode::Lsb,
        Mode::Cw,
    ];

    pub fn default_bandwidth(self) -> f64 {
        match self {
            Mode::Wfm => 200_000.0,
            Mode::Nfm => 12_500.0,
            Mode::Am => 10_000.0,
            Mode::Dsb => 6_000.0,
            Mode::Usb | Mode::Lsb => 2_800.0,
            Mode::Cw => 500.0,
        }
    }
}

/// Automatic gain control for AM, synchronous AM, DSB, SSB and CW (FM needs none).
/// AM uses a carrier AGC (gain follows the carrier, `decay_ms` is its time constant).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum AgcMode {
    /// Fixed gain: `Settings::manual_gain_db`.
    Off,
    Fast,
    #[default]
    Medium,
    Slow,
    Custom {
        attack_ms: f32,
        decay_ms: f32,
        hang_ms: f32,
    },
}

impl AgcMode {
    /// (attack, decay, hang) in seconds; `None` when off. Presets attack instantly (no overshoot).
    pub fn times(self) -> Option<(f64, f64, f64)> {
        let (a, d, h) = match self {
            AgcMode::Off => return None,
            AgcMode::Fast => (0.0, 100.0, 0.0),
            AgcMode::Medium => (0.0, 500.0, 0.0),
            AgcMode::Slow => (0.0, 2000.0, 1000.0),
            AgcMode::Custom {
                attack_ms,
                decay_ms,
                hang_ms,
            } => (attack_ms, decay_ms, hang_ms),
        };
        Some((a as f64 / 1e3, d as f64 / 1e3, h as f64 / 1e3))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Sideband {
    #[default]
    Both,
    Upper,
    Lower,
}

/// Opens the squelch only while this sub-audible tone or code is received (NFM).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum ToneSquelch {
    #[default]
    None,
    /// CTCSS tone in Hz, one of `sdr_dsp::tone::CTCSS_TONES`.
    Ctcss(f32),
    /// DCS code written with its octal digits (23 = "D023"), one of `sdr_dsp::tone::DCS_CODES`.
    Dcs(u16),
}

/// WFM: demodulate a narrowband SCA subcarrier from the MPX instead of the main programme.
/// SCA carries background music or reading services, FM-modulated onto a subcarrier above the
/// stereo band.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Sca {
    #[default]
    Off,
    /// 67 kHz subcarrier.
    F67,
    /// 92 kHz subcarrier.
    F92,
}

impl Sca {
    pub fn freq(self) -> Option<f64> {
        match self {
            Sca::Off => None,
            Sca::F67 => Some(67_000.0),
            Sca::F92 => Some(92_000.0),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    pub bandwidth_hz: f64,
    /// Linear gain applied to the audio, 0..=2.
    pub volume: f32,
    /// FM de-emphasis time constant in µs (50 Europe, 75 Americas); 0 disables.
    pub deemphasis_us: f64,
    pub cw_pitch_hz: f64,
    /// Mute audio while the channel level (dBFS) is below this. `None` = squelch off.
    pub squelch_db: Option<f32>,
    /// WFM: decode stereo when a clean 19 kHz pilot is present (falls back to mono by itself).
    pub stereo: bool,
    /// WFM: 15 kHz audio low-pass (removes pilot/subcarrier residue and hiss above the programme).
    pub wfm_lowpass: bool,
    /// WFM: tune an SCA subcarrier in the MPX and play it instead of the main programme.
    pub sca: Sca,
    pub agc: AgcMode,
    /// Audio gain in dB when `agc` is `Off` (AM, DSB, SSB, CW).
    pub manual_gain_db: f32,
    /// Impulse noise blanker on the IQ: blank samples above this many times the average
    /// magnitude (typically 5–20). `None` = off.
    pub nb_threshold: Option<f32>,
    /// LMS noise reduction for AM/DSB/SSB/CW, 0 (off) ..= 1 (full).
    pub nr_level: f32,
    /// Automatic (LMS) notch that removes steady tones/carriers, for AM/DSB/SSB.
    pub auto_notch: bool,
    /// Manual audio notch at this frequency in Hz. `None` = off.
    pub notch_hz: Option<f64>,
    /// AM: synchronous detection (PLL on the carrier) instead of the envelope.
    pub am_sync: bool,
    /// Synchronous AM: which sideband(s) to listen to (one sideband dodges adjacent interference).
    pub sam_sideband: Sideband,
    /// CW: Upper (CW-U, default) or Lower (CW-L, signals above the VFO give lower tones).
    pub cw_sideband: Sideband,
    /// NFM: peak deviation in Hz that gives full-scale audio (2500 narrow, 5000 standard).
    pub nfm_deviation_hz: f64,
    pub tone_squelch: ToneSquelch,
    /// Output the filtered channel IQ itself as stereo audio (I left, Q right) instead of
    /// demodulating. `mode`/`bandwidth_hz` still set the filter.
    pub raw_iq: bool,
    /// Mute while the channel carries digital voice (DMR, dPMR, NXDN, P25, YSF, D-Star, M17),
    /// whose buzz is unpleasant as analog audio.
    pub mute_digital: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Nfm,
            bandwidth_hz: Mode::Nfm.default_bandwidth(),
            volume: 1.0,
            deemphasis_us: 50.0,
            cw_pitch_hz: 700.0,
            squelch_db: None,
            stereo: true,
            wfm_lowpass: false,
            sca: Sca::Off,
            agc: AgcMode::Medium,
            manual_gain_db: 0.0,
            nb_threshold: None,
            nr_level: 0.0,
            auto_notch: false,
            notch_hz: None,
            am_sync: false,
            sam_sideband: Sideband::Both,
            cw_sideband: Sideband::Upper,
            nfm_deviation_hz: 5_000.0,
            tone_squelch: ToneSquelch::None,
            raw_iq: false,
            mute_digital: false,
        }
    }
}

pub struct RadioPlugin;

impl RxChannelPlugin for RadioPlugin {
    fn descriptor(&self) -> ChannelDescriptor {
        // WFM is the widest mode; narrower modes decimate further internally.
        ChannelDescriptor {
            id: "radio",
            name: "Radio",
            min_sample_rate: 250_000.0,
        }
    }

    fn create(&self, settings: Value, input_rate: f64) -> Result<Box<dyn RxChannel>> {
        let settings = parse(settings)?;
        Ok(Box::new(Radio {
            digital: settings.mute_digital.then(|| sdr_ch_dmr::DigitalWatch::new(input_rate)),
            chain: Chain::new(&settings, input_rate),
            settings,
            input_rate,
            digital_now: false,
            squelch_open: true,
            level_samples: 0,
        }))
    }
}

fn parse(v: Value) -> Result<Settings> {
    let s: Settings = if v.is_null() {
        Settings::default()
    } else {
        serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?
    };
    let agc_ok = match s.agc {
        AgcMode::Custom {
            attack_ms,
            decay_ms,
            hang_ms,
        } => [attack_ms, decay_ms, hang_ms]
            .iter()
            .all(|t| t.is_finite() && *t >= 0.0),
        _ => true,
    };
    let tone_ok = match s.tone_squelch {
        ToneSquelch::None => true,
        ToneSquelch::Ctcss(f) => sdr_dsp::tone::CTCSS_TONES
            .iter()
            .any(|t| (t - f).abs() < 0.05),
        ToneSquelch::Dcs(c) => DCS_CODES.contains(&c),
    };
    let ok = s.bandwidth_hz.is_finite()
        && s.bandwidth_hz > 0.0
        && (0.0..=2.0).contains(&s.volume)
        && s.deemphasis_us >= 0.0
        && agc_ok
        && tone_ok
        && s.manual_gain_db.is_finite()
        && (0.0..=1.0).contains(&s.nr_level)
        && s.nb_threshold.is_none_or(|t| t > 1.0)
        && s.notch_hz.is_none_or(|f| f > 0.0)
        && s.nfm_deviation_hz > 0.0;
    if !ok {
        return Err(Error::InvalidArgument(format!("bad radio settings {s:?}")));
    }
    Ok(s)
}

/// How often the channel reports its signal level.
const LEVEL_RATE_HZ: f64 = 20.0;

struct Radio {
    settings: Settings,
    input_rate: f64,
    chain: Chain,
    squelch_open: bool,
    level_samples: usize,
    /// Watches for digital voice when `mute_digital` is on.
    digital: Option<sdr_ch_dmr::DigitalWatch>,
    digital_now: bool,
}

impl RxChannel for Radio {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        let start = out.audio.len();
        if let Some(w) = &mut self.digital {
            self.digital_now = w.push(iq);
        }
        let Some(level) = self.chain.process(iq, self.settings.volume, out) else {
            return;
        };
        // Squelch with 2 dB hysteresis so it does not chatter at the threshold.
        let level_open = match self.settings.squelch_db {
            None => true,
            Some(sq) if self.squelch_open => level >= sq - 2.0,
            Some(sq) => level >= sq,
        };
        let (ctcss, dcs) = match &self.chain.tones {
            Some((c, d)) => (c.tone(), d.code()),
            None => (None, None),
        };
        let tone_open = match self.settings.tone_squelch {
            ToneSquelch::None => true,
            ToneSquelch::Ctcss(f) => ctcss.is_some_and(|t| (t - f).abs() < 0.05),
            ToneSquelch::Dcs(c) => self.chain.tones.as_ref().is_some_and(|(_, d)| d.has(c)),
        };
        self.squelch_open = level_open && tone_open && !self.digital_now;
        if !self.squelch_open {
            out.audio[start..].fill(0.0);
        }
        if let Some(cw) = &mut self.chain.cw {
            let text = cw.take_text();
            if !text.is_empty() {
                out.events.push(PluginEvent { source: 0, kind: "text".into(), payload: serde_json::json!({ "text": text, "decoder": "morse", "wpm": cw.wpm.round() }) });
            }
        }
        self.level_samples += iq.len();
        if self.level_samples as f64 >= self.input_rate / LEVEL_RATE_HZ {
            self.level_samples = 0;
            out.events.push(PluginEvent {
                source: 0,
                kind: "level".into(),
                payload: serde_json::json!({ "db": level, "open": self.squelch_open, "stereo": out.stereo, "ctcss": ctcss, "dcs": dcs, "digital": self.digital_now }),
            });
            if let Some(rds) = &mut self.chain.rds
                && rds.decoder.take_changed()
            {
                let st = &rds.decoder.state;
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "rds".into(),
                    payload: serde_json::json!({
                        "pi": st.pi.map(|pi| format!("{pi:04X}")), "ps": st.ps(), "rt": st.rt(), "pty": st.pty, "pty_name": st.pty_name(),
                        "tp": st.tp, "ta": st.ta, "ct": st.ct, "ptyn": st.ptyn(), "long_ps": st.long_ps(),
                        "country": st.country(), "af_khz": st.af, "af_regional_khz": st.af_regional,
                        "rt_plus": st.rt_plus.iter().map(|(k, v)| (k.to_string(), Value::from(v.as_str()))).collect::<serde_json::Map<_, _>>(),
                        "eon": st.eon.iter().map(|(pi, on)| serde_json::json!({
                            "pi": format!("{pi:04X}"), "ps": on.ps(), "af_khz": on.af, "pty_name": on.pty.map(|p| st.pty_label(p)), "tp": on.tp, "ta": on.ta,
                        })).collect::<Vec<_>>(),
                        "tmc_ltn": st.tmc_ltn,
                        "tmc": st.tmc.iter().map(|m| serde_json::json!({
                            "text": m.describe(), "events": m.events, "location": m.location,
                            "extent": if m.negative { -(m.extent as i32) } else { m.extent as i32 },
                            "duration": m.duration_text(), "diversion": m.diversion,
                            "diversion_route": m.diversion_route, "speed_limit_kmh": m.speed_limit_kmh,
                            "length": m.length_text(), "starts": m.start.map(sdr_dsp::rds::tmc::time_text),
                            "until": m.stop.map(sdr_dsp::rds::tmc::time_text), "supplementary": m.supplementary,
                        })).collect::<Vec<_>>(),
                    }),
                });
            }
        }
    }

    fn audio_rate(&self) -> Option<f64> {
        Some(AUDIO_RATE)
    }

    fn settings(&self) -> Value {
        serde_json::to_value(&self.settings).expect("settings serialize")
    }

    fn set_settings(&mut self, v: Value) -> Result<()> {
        let new = parse(v)?;
        // Volume and squelch alone do not need the filter chain rebuilt (avoids an audio glitch).
        let same_chain = Settings {
            volume: self.settings.volume,
            squelch_db: self.settings.squelch_db,
            tone_squelch: self.settings.tone_squelch,
            mute_digital: self.settings.mute_digital,
            ..new.clone()
        };
        if new.mute_digital != self.settings.mute_digital {
            self.digital = new.mute_digital.then(|| sdr_ch_dmr::DigitalWatch::new(self.input_rate));
            self.digital_now = false;
        }
        if same_chain != self.settings {
            self.chain = Chain::new(&new, self.input_rate);
        }
        self.settings = new;
        Ok(())
    }
}

enum Demod {
    Fm(FmDiscriminator, Option<Deemphasis>),
    /// Envelope; carrier AGC when AGC is on.
    Am(DcBlock, Option<CarrierAgc>),
    /// Synchronous AM: PLL onto the carrier, optional one-sideband filter, carrier AGC.
    Sam {
        pll: CarrierPll,
        side: Option<Fir>,
        carrier: f32,
        k: f32,
        agc: bool,
        dc: DcBlock,
    },
    /// Real part of a (possibly one-sided) filtered signal: DSB, USB, LSB, CW. `lower` mirrors CW.
    Real {
        bfo: Option<Nco>,
        lower: bool,
    },
    /// Channel IQ as stereo audio.
    Raw,
}

/// SCA subcarrier receiver on the FM MPX: mix the subcarrier down to DC, filter it out of the
/// rest of the MPX, FM-demodulate it, and (every ~0.1 s) emit the MPX spectrum for the view.
struct ScaDemod {
    nco: Nco,
    filter: Fir,
    disc: FmDiscriminator,
    deemph: Option<Deemphasis>,
    spectrum: Spectrum,
    /// Chosen subcarrier (Hz) and the MPX Nyquist (Hz), for the spectrum marker and axis.
    freq: f64,
    nyquist: f64,
    buf: Vec<Complex32>,
}

impl ScaDemod {
    fn new(freq: f64, rate: f64, deemphasis_us: f64) -> Self {
        // Subcarrier ~±7 kHz deviation carrying audio to ~5 kHz: a ±16 kHz passband.
        let half_bw = 16_000.0;
        let taps = ((4.0 * rate / (2.0 * half_bw)) as usize).clamp(31, 201) | 1;
        Self {
            nco: Nco::new(freq, rate),
            filter: Fir::lowpass(taps, half_bw / rate),
            disc: FmDiscriminator::new(rate, 7_000.0),
            deemph: (deemphasis_us > 0.0).then(|| Deemphasis::new(rate, deemphasis_us * 1e-6)),
            spectrum: Spectrum::new(256, (rate / 10.0) as usize),
            freq,
            nyquist: rate / 2.0,
            buf: Vec::new(),
        }
    }

    /// Demodulates the subcarrier audio into `audio` and emits the MPX spectrum event when due.
    fn process(&mut self, mpx: &[f32], audio: &mut Vec<f32>, out: &mut ChannelOutput) {
        self.buf.clear();
        self.buf
            .extend(mpx.iter().map(|&m| Complex32::new(m, 0.0)));
        if let Some(frame) = self.spectrum.push(&self.buf) {
            // Real MPX: the positive half (DC..Nyquist) carries everything worth showing.
            let db: Vec<f32> = frame[frame.len() / 2..].to_vec();
            out.events.push(PluginEvent {
                source: 0,
                kind: "mpx".into(),
                payload: serde_json::json!({ "db": db, "nyquist_hz": self.nyquist, "mark_hz": self.freq }),
            });
        }
        self.nco.mix(&mut self.buf);
        self.filter.process(&mut self.buf);
        self.disc.process(&self.buf, audio);
        if let Some(d) = &mut self.deemph {
            d.process(audio);
        }
    }
}

struct Chain {
    nb: Option<NoiseBlanker>,
    nb_buf: Vec<Complex32>,
    decim: Decimator,
    filter: Fir,
    demod: Demod,
    agc: Option<Agc>,
    /// Linear gain when AGC is off (non-FM modes).
    manual_gain: Option<f32>,
    nr: Option<(Lms, f32)>,
    auto_notch: Option<Lms>,
    /// Manual notch for the main and second (stereo difference) audio path.
    notch: Option<[Biquad; 2]>,
    /// WFM stereo decoder and the de-emphasis of its difference signal.
    stereo: Option<(StereoDecoder, Option<Deemphasis>)>,
    /// WFM SCA subcarrier receiver (replaces the main programme audio when selected).
    sca: Option<ScaDemod>,
    rds: Option<Rds>,
    tones: Option<(CtcssDetector, DcsDetector)>,
    resampler: Resampler,
    /// Second audio path: stereo difference signal (WFM) or Q (raw IQ).
    resampler2: Option<Resampler>,
    /// 15 kHz output low-pass (two sections per side).
    lowpass: Option<[Biquad; 4]>,
    /// Morse decoder, in CW mode.
    cw: Option<CwDecoder>,
    if_buf: Vec<Complex32>,
    audio: Vec<f32>,
    audio2: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
}

impl Chain {
    fn new(s: &Settings, input_rate: f64) -> Self {
        let bw = s.bandwidth_hz.min(input_rate);
        let if_min = (bw * 1.25).max(12_000.0);
        let factor = ((input_rate / if_min).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        let taps = ((4.0 * rate / bw) as usize).clamp(31, 401) | 1;
        let (lo, hi) = match s.mode {
            Mode::Usb => (0.0, bw),
            Mode::Lsb => (-bw, 0.0),
            _ => (-bw / 2.0, bw / 2.0),
        };
        let filter = Fir::bandpass(taps, lo / rate, hi / rate);
        let deemph =
            || (s.deemphasis_us > 0.0).then(|| Deemphasis::new(rate, s.deemphasis_us * 1e-6));
        let agc_times = s.agc.times();
        let real_agc = agc_times.map(|(a, d, h)| Agc::new(rate, a, d, h, 0.5));
        let carrier_tau = agc_times.map(|t| t.1);
        let (demod, agc) = match s.mode {
            _ if s.raw_iq => (Demod::Raw, None),
            Mode::Wfm => (
                Demod::Fm(FmDiscriminator::new(rate, 75_000.0), deemph()),
                None,
            ),
            Mode::Nfm => (
                Demod::Fm(FmDiscriminator::new(rate, s.nfm_deviation_hz), None),
                None,
            ),
            Mode::Am if s.am_sync => {
                let side = match s.sam_sideband {
                    Sideband::Both => None,
                    Sideband::Upper => Some(Fir::bandpass(taps, 0.0, bw / 2.0 / rate)),
                    Sideband::Lower => Some(Fir::bandpass(taps, -bw / 2.0 / rate, 0.0)),
                };
                let k = (1.0 / (rate * carrier_tau.unwrap_or(0.5))) as f32;
                let pll = CarrierPll::new(rate, 50.0, 500.0);
                (
                    Demod::Sam {
                        pll,
                        side,
                        carrier: 0.0,
                        k,
                        agc: carrier_tau.is_some(),
                        dc: DcBlock::new(rate, 30.0),
                    },
                    None,
                )
            }
            Mode::Am => (
                Demod::Am(
                    DcBlock::new(rate, 30.0),
                    carrier_tau.map(|t| CarrierAgc::new(rate, t)),
                ),
                None,
            ),
            // Mixing by -pitch moves the zero-beat signal up to the pitch frequency.
            Mode::Cw => (
                Demod::Real {
                    bfo: Some(Nco::new(-s.cw_pitch_hz, rate)),
                    lower: s.cw_sideband == Sideband::Lower,
                },
                real_agc,
            ),
            Mode::Dsb | Mode::Usb | Mode::Lsb => (
                Demod::Real {
                    bfo: None,
                    lower: false,
                },
                real_agc,
            ),
        };
        let fm = matches!(demod, Demod::Fm(..));
        let voice = matches!(
            demod,
            Demod::Am(..) | Demod::Sam { .. } | Demod::Real { .. }
        );
        let wfm = fm && s.mode == Mode::Wfm;
        let sca = wfm
            .then(|| s.sca.freq())
            .flatten()
            .map(|f| ScaDemod::new(f, rate, s.deemphasis_us));
        // SCA takes over the audio path, so the stereo decoder is not built alongside it.
        let stereo = (wfm && s.stereo && sca.is_none()).then(|| (StereoDecoder::new(rate), deemph()));
        let two_paths = stereo.is_some() || s.raw_iq;
        Self {
            nb: s.nb_threshold.map(|t| NoiseBlanker::new(input_rate, t)),
            nb_buf: Vec::new(),
            decim: Decimator::new(factor),
            filter,
            demod,
            agc,
            manual_gain: (voice && agc_times.is_none())
                .then(|| 10f32.powf(s.manual_gain_db / 20.0)),
            nr: (voice && s.nr_level > 0.0).then(|| (Lms::new(32, 1, 0.01), s.nr_level)),
            auto_notch: (voice && s.auto_notch)
                .then(|| Lms::new(32, (rate * 0.002) as usize, 0.005)),
            notch: s
                .notch_hz
                .filter(|_| !s.raw_iq)
                .map(|f| [Biquad::notch(rate, f, 10.0), Biquad::notch(rate, f, 10.0)]),
            stereo,
            sca,
            rds: wfm.then(|| {
                let mut rds = Rds::new(rate);
                // 75 µs de-emphasis means the Americas, where RBDS programme types are used.
                rds.decoder.state.rbds = s.deemphasis_us > 60.0;
                rds
            }),
            tones: (fm && s.mode == Mode::Nfm)
                .then(|| (CtcssDetector::new(rate), DcsDetector::new(rate))),
            resampler: Resampler::new(rate, AUDIO_RATE),
            resampler2: two_paths.then(|| Resampler::new(rate, AUDIO_RATE)),
            lowpass: (wfm && s.wfm_lowpass).then(|| {
                let lp = |q| Biquad::lowpass(AUDIO_RATE, 15_000.0, q);
                [lp(0.541), lp(1.307), lp(0.541), lp(1.307)]
            }),
            cw: (s.mode == Mode::Cw && !s.raw_iq).then(|| CwDecoder::new(rate)),
            if_buf: Vec::new(),
            audio: Vec::new(),
            audio2: Vec::new(),
            out_l: Vec::new(),
            out_r: Vec::new(),
        }
    }

    /// Appends audio to `out.audio` (setting `out.stereo`); returns the channel level in dBFS
    /// (None if no IF samples were produced).
    fn process(&mut self, iq: &[Complex32], volume: f32, out: &mut ChannelOutput) -> Option<f32> {
        self.if_buf.clear();
        match &mut self.nb {
            Some(nb) => {
                self.nb_buf.clear();
                self.nb_buf.extend_from_slice(iq);
                nb.process(&mut self.nb_buf);
                self.decim.process(&self.nb_buf, &mut self.if_buf);
            }
            None => self.decim.process(iq, &mut self.if_buf),
        }
        self.filter.process(&mut self.if_buf);
        if self.if_buf.is_empty() {
            return None;
        }
        let power =
            self.if_buf.iter().map(|s| s.norm_sqr()).sum::<f32>() / self.if_buf.len() as f32;
        let level = 10.0 * power.max(1e-20).log10();
        self.audio.clear();
        self.audio2.clear();
        match &mut self.demod {
            Demod::Fm(disc, deemph) => {
                disc.process(&self.if_buf, &mut self.audio);
                if let Some(rds) = &mut self.rds {
                    rds.process(&self.audio);
                }
                if let Some((ctcss, dcs)) = &mut self.tones {
                    ctcss.process(&self.audio);
                    dcs.process(&self.audio);
                }
                if let Some(sca) = &mut self.sca {
                    let mpx = std::mem::take(&mut self.audio);
                    sca.process(&mpx, &mut self.audio, out);
                } else {
                    if let Some((dec, deemph2)) = &mut self.stereo {
                        let mpx = std::mem::take(&mut self.audio);
                        dec.process(&mpx, &mut self.audio, &mut self.audio2);
                        if let Some(d) = deemph2 {
                            d.process(&mut self.audio2);
                        }
                    }
                    if let Some(d) = deemph {
                        d.process(&mut self.audio);
                    }
                }
            }
            Demod::Am(dc, carrier_agc) => {
                self.audio.extend(self.if_buf.iter().map(|s| s.norm()));
                if let Some(c) = carrier_agc {
                    c.process(&mut self.audio);
                }
                dc.process(&mut self.audio);
            }
            Demod::Sam {
                pll,
                side,
                carrier,
                k,
                agc,
                dc,
            } => {
                pll.process(&mut self.if_buf);
                // The carrier is the in-phase average before any sideband filtering.
                self.audio.extend(self.if_buf.iter().map(|z| {
                    *carrier = if *carrier == 0.0 {
                        z.re
                    } else {
                        *carrier + (z.re - *carrier) * *k
                    };
                    *carrier
                }));
                if let Some(f) = side {
                    f.process(&mut self.if_buf);
                }
                // One sideband carries half the audio of both.
                let g = if side.is_some() { 2.0 } else { 1.0 };
                for (a, z) in self.audio.iter_mut().zip(&self.if_buf) {
                    *a = g * z.re / if *agc { a.abs().max(1e-9) } else { 1.0 };
                }
                dc.process(&mut self.audio);
            }
            Demod::Real { bfo, lower } => {
                if let Some(cw) = &mut self.cw {
                    cw.process(&self.if_buf);
                }
                if *lower {
                    self.if_buf.iter_mut().for_each(|s| *s = s.conj());
                }
                if let Some(nco) = bfo {
                    nco.mix(&mut self.if_buf);
                }
                self.audio.extend(self.if_buf.iter().map(|s| s.re));
            }
            Demod::Raw => {
                self.audio.extend(self.if_buf.iter().map(|s| s.re));
                self.audio2.extend(self.if_buf.iter().map(|s| s.im));
            }
        }
        if let Some((lms, level)) = &mut self.nr {
            lms.denoise(&mut self.audio, *level);
        }
        if let Some(lms) = &mut self.auto_notch {
            lms.notch(&mut self.audio);
        }
        if let Some([a, b]) = &mut self.notch {
            a.process(&mut self.audio);
            b.process(&mut self.audio2);
        }
        if let Some(agc) = &mut self.agc {
            agc.process(&mut self.audio);
        }
        if let Some(g) = self.manual_gain {
            self.audio
                .iter_mut()
                .for_each(|s| *s = (*s * g).clamp(-1.0, 1.0));
        }

        self.out_l.clear();
        self.out_r.clear();
        self.resampler.process(&self.audio, &mut self.out_l);
        if let Some(r) = &mut self.resampler2 {
            r.process(&self.audio2, &mut self.out_r);
        }
        let stereo = match &self.stereo {
            Some((dec, _)) => dec.locked(),
            None => self.resampler2.is_some(),
        };
        if stereo && self.stereo.is_some() {
            // Matrix: L = M + S, R = M − S.
            for (m, s) in self.out_l.iter_mut().zip(&mut self.out_r) {
                (*m, *s) = (*m + *s, *m - *s);
            }
        }
        if let Some([l1, l2, r1, r2]) = &mut self.lowpass {
            l1.process(&mut self.out_l);
            l2.process(&mut self.out_l);
            if stereo {
                r1.process(&mut self.out_r);
                r2.process(&mut self.out_r);
            }
        }
        out.stereo = stereo;
        if stereo {
            out.audio.extend(
                self.out_l
                    .iter()
                    .zip(&self.out_r)
                    .flat_map(|(l, r)| [l * volume, r * volume]),
            );
        } else {
            out.audio.extend(self.out_l.iter().map(|s| s * volume));
        }
        Some(level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_plugin_api::test_rx_channel;
    use std::f64::consts::TAU;

    const RATE: f64 = 250_000.0;

    /// Strength of `freq` in `audio` (single-bin DFT), relative to a full-scale sine = 1.
    fn tone_level(audio: &[f32], freq: f64) -> f64 {
        let x = &audio[audio.len() / 2..];
        let (mut re, mut im) = (0.0, 0.0);
        for (i, s) in x.iter().enumerate() {
            let ph = TAU * freq * i as f64 / AUDIO_RATE;
            re += *s as f64 * ph.cos();
            im += *s as f64 * ph.sin();
        }
        2.0 * (re * re + im * im).sqrt() / x.len() as f64
    }

    fn run(mode: Mode, iq: impl Fn(f64) -> Complex32) -> Vec<f32> {
        let settings = serde_json::json!({ "mode": mode, "bandwidth_hz": mode.default_bandwidth() });
        let mut ch = RadioPlugin.create(settings, RATE).unwrap();
        let input: Vec<Complex32> = (0..RATE as usize).map(|i| iq(i as f64 / RATE)).collect();
        let mut out = ChannelOutput::default();
        for c in input.chunks(4096) {
            ch.process(c, &mut out);
        }
        assert!((out.audio.len() as f64 - AUDIO_RATE).abs() < 500.0, "{mode:?} audio len {}", out.audio.len());
        out.audio
    }

    #[test]
    fn cw_mode_decodes_morse_to_text() {
        // "RUST RUST" keyed at 20 WPM (60 ms unit), 200 Hz off the VFO.
        let pattern = "1011101000101011100010101000111000000000";
        let settings = serde_json::json!({ "mode": "Cw", "bandwidth_hz": 500.0 });
        let mut ch = RadioPlugin.create(settings, RATE).unwrap();
        let mut out = ChannelOutput::default();
        let n = (RATE * 0.06) as usize * pattern.len() * 2;
        let input: Vec<Complex32> = (0..n)
            .map(|i| {
                let t = i as f64 / RATE;
                let on = pattern.as_bytes()[((t / 0.06) as usize) % pattern.len()] == b'1';
                if on { Complex32::from_polar(0.05, (std::f64::consts::TAU * 200.0 * t) as f32) } else { Complex32::new(0.0, 0.0) }
            })
            .collect();
        for c in input.chunks(4096) {
            ch.process(c, &mut out);
        }
        let text: String = out.events.iter().filter(|e| e.kind == "text").map(|e| e.payload["text"].as_str().unwrap().to_string()).collect();
        assert!(text.contains("RUST"), "{text:?}");
    }

    #[test]
    fn conformance() {
        test_rx_channel(&RadioPlugin);
    }

    #[test]
    fn fm_modes_recover_a_1khz_tone() {
        for (mode, dev) in [(Mode::Nfm, 3_000.0), (Mode::Wfm, 50_000.0)] {
            // Phase is the integral of the 1 kHz frequency modulation.
            let audio = run(mode, |t| Complex32::from_polar(1.0, (dev / 1000.0 * (TAU * 1000.0 * t).sin()) as f32));
            assert!(tone_level(&audio, 1000.0) > 0.2, "{mode:?}: {}", tone_level(&audio, 1000.0));
            assert!(tone_level(&audio, 3000.0) < 0.05 * tone_level(&audio, 1000.0), "{mode:?} distortion");
        }
    }

    #[test]
    fn am_recovers_a_1khz_tone() {
        let audio = run(Mode::Am, |t| Complex32::new((0.1 * (1.0 + 0.5 * (TAU * 1000.0 * t).sin())) as f32, 0.0));
        assert!(tone_level(&audio, 1000.0) > 0.3);
    }

    #[test]
    fn ssb_takes_only_its_own_sideband() {
        // A carrier 1 kHz above the channel centre is a 1 kHz USB tone, and nothing in LSB.
        let up = |t: f64| Complex32::from_polar(0.1, (TAU * 1000.0 * t) as f32);
        assert!(tone_level(&run(Mode::Usb, up), 1000.0) > 0.3);
        assert!(tone_level(&run(Mode::Lsb, up), 1000.0) < 0.05);
        let down = |t: f64| Complex32::from_polar(0.1, (-TAU * 1000.0 * t) as f32);
        assert!(tone_level(&run(Mode::Lsb, down), 1000.0) > 0.3);
    }

    #[test]
    fn cw_beats_a_carrier_to_the_pitch() {
        let audio = run(Mode::Cw, |_| Complex32::new(0.05, 0.0));
        assert!(tone_level(&audio, 700.0) > 0.3);
    }

    #[test]
    fn squelch_mutes_weak_signals_and_reports_level() {
        let mut ch = RadioPlugin.create(serde_json::json!({ "mode": "Nfm", "squelch_db": -30.0 }), RATE).unwrap();
        for (amp, want_open) in [(0.001f32, false), (0.5, true)] {
            let mut out = ChannelOutput::default();
            // Carrier 1 kHz off centre: the FM demod outputs a steady non-zero value.
            let iq: Vec<Complex32> = (0..4096).map(|i| Complex32::from_polar(amp, (TAU * 1000.0 * i as f64 / RATE) as f32)).collect();
            for _ in 0..20 {
                ch.process(&iq, &mut out);
            }
            let ev = out.events.last().expect("level event");
            assert_eq!(ev.payload["open"], want_open, "amp {amp}: {:?}", ev.payload);
            assert_eq!(out.audio.iter().rev().take(100).all(|s| *s == 0.0), !want_open);
        }
    }

    #[test]
    fn rejects_invalid_settings() {
        assert!(RadioPlugin.create(serde_json::json!({ "volume": 9.0 }), RATE).is_err());
        assert!(RadioPlugin.create(serde_json::json!({ "mode": "Nope" }), RATE).is_err());
    }

    fn run_with(
        settings: Value,
        secs: f64,
        iq: impl Fn(f64) -> Complex32,
    ) -> (Vec<f32>, Vec<f32>, Vec<PluginEvent>) {
        let mut ch = RadioPlugin.create(settings, RATE).unwrap();
        let (mut l, mut r, mut events) = (Vec::new(), Vec::new(), Vec::new());
        let input: Vec<Complex32> = (0..(RATE * secs) as usize)
            .map(|i| iq(i as f64 / RATE))
            .collect();
        for c in input.chunks(4096) {
            let mut out = ChannelOutput::default();
            ch.process(c, &mut out);
            if out.stereo {
                l.extend(out.audio.iter().step_by(2));
                r.extend(out.audio.iter().skip(1).step_by(2));
            } else {
                l.extend(&out.audio);
            }
            events.extend(out.events);
        }
        (l, r, events)
    }

    /// FM broadcast test signal: L = 1 kHz, R = 2 kHz, 19 kHz pilot, RDS with PI 9201 and PS "RUSTSDR!".
    fn broadcast(secs: f64) -> impl Fn(f64) -> Complex32 {
        let ps = b"RUSTSDR!";
        let groups: Vec<[u16; 4]> = (0..4)
            .cycle()
            .take(28)
            .map(|s: u16| {
                [
                    0x9201,
                    (10 << 5) | s,
                    0,
                    u16::from_be_bytes([ps[s as usize * 2], ps[s as usize * 2 + 1]]),
                ]
            })
            .collect();
        let rds = sdr_dsp::rds::modulate(&groups, RATE, 0.04);
        let mut phase = 0.0;
        let iq: Vec<Complex32> = (0..(RATE * secs) as usize)
            .map(|i| {
                let t = i as f64 / RATE;
                let (l, r) = ((TAU * 1000.0 * t).sin(), (TAU * 2000.0 * t).sin());
                let mpx = 0.4 * ((l + r) / 2.0 + (l - r) / 2.0 * (TAU * 38_000.0 * t).sin())
                    + 0.09 * (TAU * 19_000.0 * t).sin()
                    + rds.get(i).copied().unwrap_or(0.0) as f64;
                phase += TAU * 75_000.0 * mpx / RATE;
                Complex32::from_polar(0.5, phase as f32)
            })
            .collect();
        move |t| iq[((t * RATE).round() as usize).min(iq.len() - 1)]
    }

    /// A real FM station: `RUSTSDR_RDS_CU8=<file.cu8>` recorded at 1.024 MS/s with the station
    /// `RUSTSDR_RDS_OFFSET` Hz from the centre (a real station: the RTL-SDR's own 14.4 MHz harmonics,
    /// such as 100.8 MHz, look like strong unmodulated carriers); `RUSTSDR_RDS_PS`, if set, is its programme service name.
    #[test]
    #[ignore]
    fn real_rds_recording() {
        let path = std::env::var("RUSTSDR_RDS_CU8").expect("RUSTSDR_RDS_CU8");
        let off: f64 = std::env::var("RUSTSDR_RDS_OFFSET").map_or(0.0, |v| v.parse().unwrap());
        let raw = std::fs::read(path).unwrap();
        let fs = 1_024_000.0;
        let mut iq = sdr_dsp::Nco::new(off, fs);
        let mut x: Vec<Complex32> = raw.chunks(2).map(|c| Complex32::new(c[0] as f32 - 127.5, c[1] as f32 - 127.5) / 128.0).collect();
        iq.mix(&mut x);
        let mut narrow = Vec::new();
        sdr_dsp::Decimator::new(4).process(&x, &mut narrow);
        let mut ch = RadioPlugin.create(serde_json::json!({ "mode": "Wfm", "bandwidth_hz": 200_000.0 }), fs / 4.0).unwrap();
        let mut events = Vec::new();
        for c in narrow.chunks(4096) {
            let mut out = ChannelOutput::default();
            ch.process(c, &mut out);
            events.extend(out.events.into_iter().filter(|e| e.kind == "rds"));
        }
        let last = events.last().map(|e| e.payload.clone()).unwrap_or_default();
        eprintln!("{} RDS updates; last {last}", events.len());
        let ps = last["ps"].as_str().unwrap_or("").trim().to_string();
        match std::env::var("RUSTSDR_RDS_PS") {
            Ok(want) => assert_eq!(ps, want.trim()),
            Err(_) => assert!(!ps.is_empty(), "no programme service name"),
        }
    }

    #[test]
    fn wfm_decodes_stereo_and_rds() {
        let (l, r, events) = run_with(
            serde_json::json!({ "mode": "Wfm", "bandwidth_hz": 200_000.0, "deemphasis_us": 0.0 }),
            2.4,
            broadcast(2.4),
        );
        assert!(r.len() > 24_000, "stereo audio {}", r.len());
        let (l1, l2, r1, r2) = (
            tone_level(&l, 1000.0),
            tone_level(&l, 2000.0),
            tone_level(&r, 1000.0),
            tone_level(&r, 2000.0),
        );
        assert!(l1 > 0.3 && r2 > 0.3, "{l1} {r2}");
        assert!(l2 < 0.03 * l1 && r1 < 0.03 * r2, "crosstalk {l2} {r1}");
        let level = events.iter().rev().find(|e| e.kind == "level").unwrap();
        assert_eq!(level.payload["stereo"], true);
        let rds = events
            .iter()
            .rev()
            .find(|e| e.kind == "rds")
            .expect("rds event");
        assert_eq!(
            (
                rds.payload["pi"].as_str(),
                rds.payload["ps"].as_str(),
                rds.payload["pty_name"].as_str()
            ),
            (Some("9201"), Some("RUSTSDR!"), Some("Pop Music"))
        );
    }

    #[test]
    fn wfm_sca_demods_a_67khz_subcarrier() {
        // MPX = a 67 kHz subcarrier FM-modulated (±7 kHz) by a 1 kHz tone, injected at 10 %,
        // then the whole MPX frequency-modulates the RF carrier at 75 kHz deviation.
        let (mut sca_ph, mut rf_ph) = (0.0, 0.0);
        let iq: Vec<Complex32> = (0..(RATE * 1.0) as usize)
            .map(|i| {
                let t = i as f64 / RATE;
                sca_ph += TAU * (67_000.0 + 7_000.0 * (TAU * 1000.0 * t).sin()) / RATE;
                let mpx = 0.1 * sca_ph.sin();
                rf_ph += TAU * 75_000.0 * mpx / RATE;
                Complex32::from_polar(0.5, rf_ph as f32)
            })
            .collect();
        let mut ch = RadioPlugin
            .create(
                serde_json::json!({ "mode": "Wfm", "bandwidth_hz": 200_000.0, "deemphasis_us": 0.0, "sca": "F67" }),
                RATE,
            )
            .unwrap();
        let (mut audio, mut events) = (Vec::new(), Vec::new());
        for c in iq.chunks(4096) {
            let mut out = ChannelOutput::default();
            ch.process(c, &mut out);
            assert!(!out.stereo, "SCA output is mono");
            audio.extend(out.audio);
            events.extend(out.events);
        }
        assert!(
            tone_level(&audio, 1000.0) > 0.2,
            "recovered SCA tone {}",
            tone_level(&audio, 1000.0)
        );
        assert!(
            tone_level(&audio, 2000.0) < 0.1 * tone_level(&audio, 1000.0),
            "SCA distortion"
        );
        let mpx = events.iter().find(|e| e.kind == "mpx").expect("mpx event");
        assert_eq!(mpx.payload["mark_hz"], 67_000.0);
        assert!(mpx.payload["db"].as_array().unwrap().len() == 128);
    }

    #[test]
    fn wfm_stereo_off_stays_mono() {
        let (l, r, events) = run_with(
            serde_json::json!({ "mode": "Wfm", "bandwidth_hz": 200_000.0, "stereo": false, "wfm_lowpass": true }),
            0.5,
            broadcast(0.5),
        );
        assert!(r.is_empty() && l.len() > 20_000);
        assert!(
            events
                .iter()
                .filter(|e| e.kind == "level")
                .all(|e| e.payload["stereo"] == false)
        );
    }

    #[test]
    fn raw_iq_outputs_i_left_q_right() {
        let (l, r, _) = run_with(
            serde_json::json!({ "mode": "Am", "raw_iq": true }),
            1.0,
            |t| Complex32::from_polar(0.1, (TAU * 1000.0 * t) as f32),
        );
        assert!(l.len() > 40_000 && l.len() == r.len());
        assert!(tone_level(&l, 1000.0) > 0.08 && tone_level(&r, 1000.0) > 0.08);
        // Q lags I by 90° for a positive frequency: I·Q averages to ~0, Q(t) ≈ I(t − T/4).
        let n = l.len() / 2;
        let lag = (AUDIO_RATE / 4000.0) as usize;
        let err: f32 = (n..l.len()).map(|i| (r[i] - l[i - lag]).abs()).sum::<f32>() / n as f32;
        assert!(err < 0.01, "{err}");
    }

    #[test]
    fn sync_am_tracks_an_offset_carrier_and_picks_a_sideband() {
        // Carrier 30 Hz off, with a 1 kHz tone in the upper sideband only.
        let sig = |t: f64| {
            Complex32::from_polar(0.5, (TAU * 30.0 * t) as f32)
                + Complex32::from_polar(0.25, (TAU * 1030.0 * t) as f32)
        };
        let level = |side: &str| {
            let (a, _, _) = run_with(
                serde_json::json!({ "mode": "Am", "am_sync": true, "sam_sideband": side }),
                1.0,
                sig,
            );
            tone_level(&a, 1000.0)
        };
        let (both, upper, lower) = (level("Both"), level("Upper"), level("Lower"));
        assert!(
            both > 0.3 && upper > 0.3 && lower < 0.05,
            "both {both} upper {upper} lower {lower}"
        );
    }

    #[test]
    fn cw_lower_sideband_mirrors_the_pitch() {
        let sig = |t: f64| Complex32::from_polar(0.05, (TAU * 150.0 * t) as f32);
        let (u, _, _) = run_with(
            serde_json::json!({ "mode": "Cw", "bandwidth_hz": 500.0 }),
            1.0,
            sig,
        );
        let (l, _, _) = run_with(
            serde_json::json!({ "mode": "Cw", "bandwidth_hz": 500.0, "cw_sideband": "Lower" }),
            1.0,
            sig,
        );
        assert!(tone_level(&u, 850.0) > 0.3 && tone_level(&l, 550.0) > 0.3);
        assert!(tone_level(&l, 850.0) < 0.05);
    }

    #[test]
    fn manual_gain_applies_when_agc_is_off() {
        let up = |t: f64| Complex32::from_polar(0.1, (TAU * 1000.0 * t) as f32);
        let (a, _, _) = run_with(
            serde_json::json!({ "mode": "Usb", "agc": "Off", "manual_gain_db": 6.0206 }),
            1.0,
            up,
        );
        assert!(
            (tone_level(&a, 1000.0) - 0.2).abs() < 0.02,
            "{}",
            tone_level(&a, 1000.0)
        );
        let custom = serde_json::json!({ "mode": "Usb", "agc": { "Custom": { "attack_ms": 1.0, "decay_ms": 200.0, "hang_ms": 100.0 } } });
        let (a, _, _) = run_with(custom, 1.0, up);
        assert!((tone_level(&a, 1000.0) - 0.5).abs() < 0.05);
    }

    #[test]
    fn noise_tools_keep_the_wanted_signal() {
        // NR, manual notch at 1.5 kHz, blanker: a 700 Hz USB tone with impulses still comes through.
        let s = serde_json::json!({ "mode": "Usb", "nb_threshold": 10.0, "nr_level": 0.5, "notch_hz": 1500.0 });
        let sig = |t: f64| {
            let click = if ((t * RATE) as usize).is_multiple_of(25_000) {
                30.0
            } else {
                0.0
            };
            Complex32::from_polar(0.1, (TAU * 700.0 * t) as f32) + Complex32::new(click, 0.0)
        };
        let (a, _, _) = run_with(s, 1.0, sig);
        assert!(tone_level(&a, 700.0) > 0.3);
        // Auto-notch removes a steady carrier.
        let (a, _, _) = run_with(
            serde_json::json!({ "mode": "Usb", "auto_notch": true }),
            1.0,
            |t| Complex32::from_polar(0.1, (TAU * 1000.0 * t) as f32),
        );
        let (b, _, _) = run_with(serde_json::json!({ "mode": "Usb" }), 1.0, |t| {
            Complex32::from_polar(0.1, (TAU * 1000.0 * t) as f32)
        });
        assert!(tone_level(&a, 1000.0) < 0.2 * tone_level(&b, 1000.0));
    }

    #[test]
    fn ctcss_squelch_opens_only_on_its_tone() {
        // NFM: 100 Hz CTCSS at 500 Hz deviation plus a 1 kHz "voice" at 2.5 kHz deviation.
        let sig = |t: f64| {
            Complex32::from_polar(
                0.5,
                (500.0 / 100.0 * (TAU * 100.0 * t).sin()
                    + 2500.0 / 1000.0 * (TAU * 1000.0 * t).sin()) as f32,
            )
        };
        for (want, open) in [(100.0, true), (103.5, false)] {
            let (a, _, events) = run_with(
                serde_json::json!({ "mode": "Nfm", "tone_squelch": { "Ctcss": want } }),
                1.5,
                sig,
            );
            let last = events.iter().rev().find(|e| e.kind == "level").unwrap();
            assert_eq!(last.payload["ctcss"], 100.0);
            assert_eq!(last.payload["open"], open);
            assert_eq!(a.iter().rev().take(1000).any(|s| *s != 0.0), open);
        }
    }

    #[test]
    fn old_settings_load_with_new_defaults() {
        let old = serde_json::json!({ "mode": "Am", "bandwidth_hz": 8000.0, "volume": 0.5, "deemphasis_us": 50.0, "cw_pitch_hz": 700.0, "squelch_db": null });
        let ch = RadioPlugin.create(old, RATE).unwrap();
        let s: Settings = serde_json::from_value(ch.settings()).unwrap();
        assert_eq!(
            s,
            Settings {
                mode: Mode::Am,
                bandwidth_hz: 8000.0,
                volume: 0.5,
                ..Default::default()
            }
        );
        for bad in [
            serde_json::json!({ "tone_squelch": { "Dcs": 28 } }),
            serde_json::json!({ "tone_squelch": { "Ctcss": 101.0 } }),
            serde_json::json!({ "nr_level": 2.0 }),
        ] {
            assert!(RadioPlugin.create(bad, RATE).is_err());
        }
        assert!(
            RadioPlugin
                .create(serde_json::json!({ "tone_squelch": { "Dcs": 754 } }), RATE)
                .is_ok()
        );
    }

    /// WFM stereo + RDS, including the host's NCO + decimation from 2.4 MS/s, must run faster than
    /// real time. `cargo test --release -p sdr-ch-radio -- --ignored --nocapture realtime`
    #[test]
    #[ignore]
    fn realtime_wfm_stereo_rds_at_2_4_msps() {
        let (dev_rate, factor) = (2_400_000.0, 9);
        let rate = dev_rate / factor as f64;
        let mut ch = RadioPlugin.create(serde_json::json!({ "mode": "Wfm", "bandwidth_hz": 200_000.0, "wfm_lowpass": true }), rate).unwrap();
        let wide: Vec<Complex32> = (0..dev_rate as usize / 10)
            .map(|i| Complex32::from_polar(0.5, (i as f32 * 0.37).sin() * 3.0))
            .collect();
        let (mut nco, mut decim) = (Nco::new(100e3, dev_rate), Decimator::new(factor));
        let start = std::time::Instant::now();
        for _ in 0..10 {
            for c in wide.chunks(24_000) {
                let mut block = c.to_vec();
                nco.mix(&mut block);
                let mut narrow = Vec::new();
                decim.process(&block, &mut narrow);
                ch.process(&narrow, &mut ChannelOutput::default());
            }
        }
        let secs = start.elapsed().as_secs_f64();
        println!("1 s of 2.4 MS/s WFM stereo + RDS took {:.0} ms", secs * 1e3);
        assert!(secs < 1.0);
    }
}
