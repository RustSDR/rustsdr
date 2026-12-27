//! Analog demodulator channel ("radio"): WFM (stereo + RDS), NFM, AM (envelope, synchronous, or
//! C-QUAM stereo), DSB, USB, LSB, CW, and raw IQ.
//! Chain: noise blanker → decimate to an IF rate for the mode → passband filter → demod →
//! noise reduction / notches → AGC → resample to audio.
//!
//! Settings (JSON, every field optional; see [`Settings`]) and events:
//! - "level" `{db, open, stereo, ctcss, dcs, digital, afc_hz, noise_db}` 20×/s: channel power in
//!   dBFS, squelch state, whether the output is stereo now, the CTCSS tone (Hz) / DCS code (octal
//!   digits) heard, if any, the AFC correction and the NFM noise above the voice band (delta squelch).
//! - "audio" `{db, scope, rms_db, peak_db, tone_hz, sinad_db}` 10×/s while `audio_view` is on: the
//!   output's spectrum (256 bins, 0..24 kHz), its last 10 ms, and level, strongest tone and SINAD.
//! - "rds" `{pi, callsign, ps, rt, ert, pty, pty_name, tp, ta, ct, pin, ptyn, long_ps, country, af_khz,
//!   af_regional_khz, rt_plus, eon, tmc_ltn, tmc}` when WFM RDS data changes (`pi` as hex text,
//!   `callsign` for RBDS stations, `ert` the enhanced RadioText, `ct` as local ISO 8601 time with
//!   offset, `pin` as "day D, HH:MM" when the programme started, `rt_plus` as {content type: text},
//!   `eon` as [{pi, ps, af_khz, pty_name, tp,
//!   ta}], `tmc` as traffic messages [{text, events, location, extent, duration, diversion,
//!   diversion_route, speed_limit_kmh, length, starts, until, supplementary}], `location` null when
//!   the service encrypts it).
//! - "text" `{text, decoder: "morse", wpm}` in CW mode.

use sdr_core::{Complex32, Error, PluginEvent, Result};
use sdr_dsp::audio::{
    Agc, Biquad, Boxcar, CarrierAgc, CarrierPll, DcBlock, Deemphasis, FmDiscriminator, Lms,
    SpectralNr,
};
use sdr_dsp::filter::Hilbert;
use sdr_dsp::cquam::CquamDecoder;
use sdr_dsp::cw::CwDecoder;
use sdr_dsp::rds::Rds;
use sdr_dsp::stereo::StereoDecoder;
use sdr_dsp::tone::{CtcssDetector, DCS_CODES, DcsDetector};
use sdr_dsp::{Decimator, Fir, Nco, NoiseBlanker, NoiseBlanker2, Resampler, Spectrum};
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

/// How steep the passband edges are: a soft filter rings less, a sharp one keeps neighbours out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FilterShape {
    Soft,
    #[default]
    Normal,
    Sharp,
}

impl FilterShape {
    /// Filter length in passbands (taps per IF-rate/bandwidth), and the fewest and most taps.
    fn taps(self) -> (f64, usize, usize) {
        match self {
            FilterShape::Soft => (2.0, 15, 201),
            FilterShape::Normal => (4.0, 31, 401),
            FilterShape::Sharp => (16.0, 63, 1001),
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
    /// AM: decode C-QUAM (Motorola) AM stereo — L+R from the envelope, L−R from the cos-corrected
    /// quadrature, switched to stereo only when the 25 Hz pilot is present (plain AM stays mono).
    pub am_stereo: bool,
    /// AM de-emphasis time constant in µs (75 for the AM broadcast band, 50 elsewhere); 0 disables.
    pub am_deemphasis_us: f64,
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
    pub filter_shape: FilterShape,
    /// Moves the passband against the carrier for an asymmetric cut (Hz). USB/LSB: a positive
    /// shift raises the low cut away from the carrier; other modes: the band moves up.
    pub filter_shift_hz: f64,
    /// Receive incremental tuning: listen this many Hz off the receiver's frequency.
    pub rit_hz: f64,
    /// Mono sound as the signal on the left and its 90° shifted copy on the right (spatial sound).
    pub binaural: bool,
    /// Swap left and right.
    pub swap_lr: bool,
    /// Second (averaging) noise blanker: like `nb_threshold`, but a click is replaced by the
    /// recent signal instead of silence. `None` = off.
    pub nb2_threshold: Option<f32>,
    /// WFM: OIRT stereo (31.25 kHz polar modulation, the 65.8–74 MHz band) instead of the pilot tone.
    pub oirt: bool,
    /// WFM stereo: fade towards mono as reception gets noisy instead of switching at once.
    pub stereo_blend: bool,
    /// NFM/WFM spectral noise reduction, 0 (off) ..= 1.
    pub fm_nr: f32,
    /// The squelch changes state only after the signal has stayed on the other side of the
    /// threshold this long (ms): short bursts stay muted and short dips do not chop speech.
    pub squelch_gate_ms: f32,
    /// NFM delta (noise) squelch: open while the noise above the voice band, in dB of the
    /// demodulator's full scale, is below this. Works whatever the noise floor. `None` = off.
    pub delta_squelch_db: Option<f32>,
    /// Remove sub-audible CTCSS/DCS tones from the sound (a steep 300 Hz high-pass).
    pub ctcss_notch: bool,
    /// Audio high-pass at this frequency (Hz) against hum and rumble. `None` = off.
    pub highpass_hz: Option<f64>,
    /// AM: boxcar (moving-average) audio low-pass with its first null at the filter edge.
    pub am_boxcar: bool,
    /// Automatic frequency control (NFM, WFM, AM, CW): follow a carrier that drifts within the filter.
    pub afc: bool,
    /// Send "audio" events (spectrum, scope trace, level and SINAD of the sound).
    pub audio_view: bool,
    /// Receiver switched off: nothing is processed and nothing is heard, the settings stay.
    pub off: bool,
    /// Neural speech denoiser (RNNoise) on the sound.
    pub rnnoise: bool,
    /// The radio demodulated the sound itself and sends it as one sideband (the ATS-Mini; the
    /// session sets this from the device): AM, DSB, NFM and WFM play it as USB does, since their
    /// own demodulator would garble it.
    pub demodulated: bool,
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
            am_stereo: false,
            am_deemphasis_us: 75.0,
            sam_sideband: Sideband::Both,
            cw_sideband: Sideband::Upper,
            nfm_deviation_hz: 5_000.0,
            tone_squelch: ToneSquelch::None,
            raw_iq: false,
            mute_digital: false,
            filter_shape: FilterShape::Normal,
            filter_shift_hz: 0.0,
            rit_hz: 0.0,
            binaural: false,
            swap_lr: false,
            nb2_threshold: None,
            oirt: false,
            stereo_blend: false,
            fm_nr: 0.0,
            squelch_gate_ms: 0.0,
            delta_squelch_db: None,
            ctcss_notch: false,
            highpass_hz: None,
            am_boxcar: false,
            afc: false,
            audio_view: false,
            off: false,
            rnnoise: false,
            demodulated: false,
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
        // Open from the start only when nothing can close it (a gate would else mute the first moments).
        let open = settings.squelch_db.is_none() && settings.delta_squelch_db.is_none() && settings.tone_squelch == ToneSquelch::None;
        Ok(Box::new(Radio {
            digital: settings.mute_digital.then(|| sdr_ch_dmr::DigitalWatch::new(input_rate)),
            chain: Chain::new(&settings, input_rate),
            settings,
            input_rate,
            digital_now: false,
            squelch_open: open,
            gate_samples: 0,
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
        && s.am_deemphasis_us >= 0.0
        && agc_ok
        && tone_ok
        && s.manual_gain_db.is_finite()
        && (0.0..=1.0).contains(&s.nr_level)
        && s.nb_threshold.is_none_or(|t| t > 1.0)
        && s.nb2_threshold.is_none_or(|t| t > 1.0)
        && s.notch_hz.is_none_or(|f| f > 0.0)
        && s.highpass_hz.is_none_or(|f| f > 0.0 && f < 10_000.0)
        && s.nfm_deviation_hz > 0.0
        && (0.0..=1.0).contains(&s.fm_nr)
        && s.filter_shift_hz.is_finite()
        && s.rit_hz.is_finite()
        && s.squelch_gate_ms.is_finite()
        && s.squelch_gate_ms >= 0.0
        && s.delta_squelch_db.is_none_or(f32::is_finite);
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
    /// Samples the squelch has wanted to change state for (the squelch gate).
    gate_samples: usize,
    level_samples: usize,
    /// Watches for digital voice when `mute_digital` is on.
    digital: Option<sdr_ch_dmr::DigitalWatch>,
    digital_now: bool,
}

impl RxChannel for Radio {
    fn process(&mut self, iq: &[Complex32], out: &mut ChannelOutput) {
        if self.settings.off {
            return;
        }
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
        // Delta squelch with 2 dB hysteresis, like the level squelch.
        let noise_open = match (self.settings.delta_squelch_db, self.chain.noise_db) {
            (Some(sq), Some(n)) if self.squelch_open => n <= sq + 2.0,
            (Some(sq), Some(n)) => n <= sq,
            _ => true,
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
        let want = level_open && noise_open && tone_open && !self.digital_now;
        // Squelch gate: the new state must hold this long before it counts.
        let gate = (self.settings.squelch_gate_ms as f64 * 1e-3 * self.input_rate) as usize;
        if want == self.squelch_open {
            self.gate_samples = 0;
        } else {
            self.gate_samples += iq.len();
            if self.gate_samples >= gate {
                (self.squelch_open, self.gate_samples) = (want, 0);
            }
        }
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
                payload: serde_json::json!({ "db": level, "open": self.squelch_open, "stereo": out.stereo, "ctcss": ctcss, "dcs": dcs, "digital": self.digital_now,
                    "afc_hz": self.chain.afc.as_ref().map(|a| a.hz), "noise_db": self.chain.noise_db }),
            });
            if let Some(rds) = &mut self.chain.rds
                && rds.decoder.take_changed()
            {
                let st = &rds.decoder.state;
                out.events.push(PluginEvent {
                    source: 0,
                    kind: "rds".into(),
                    payload: serde_json::json!({
                        "pi": st.pi.map(|pi| format!("{pi:04X}")), "callsign": st.callsign(), "ps": st.ps(), "rt": st.rt(), "ert": st.ert(),
                        "pty": st.pty, "pty_name": st.pty_name(), "tp": st.tp, "ta": st.ta, "ct": st.ct,
                        "pin": st.pin.map(|(d, h, m)| format!("day {d}, {h:02}:{m:02}")), "ptyn": st.ptyn(), "long_ps": st.long_ps(),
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
            squelch_gate_ms: self.settings.squelch_gate_ms,
            delta_squelch_db: self.settings.delta_squelch_db,
            off: self.settings.off,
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
    /// C-QUAM AM stereo: own carrier PLL, recovers L and R (mono L+R when no 25 Hz pilot).
    CQuam(CquamDecoder),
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

/// Automatic frequency control: the carrier offset seen in the filtered IF, followed slowly.
struct Afc {
    /// Correction now (Hz), applied by the input mixer.
    hz: f64,
    limit: f64,
}

/// RNNoise on a 48 kHz stream: it works on 10 ms frames in 16-bit scale, so the sound is 10 ms late.
struct Rnn {
    st: Box<nnnoiseless::DenoiseState<'static>>,
    pend: Vec<f32>,
    ready: Vec<f32>,
    pos: usize,
}

impl Rnn {
    const N: usize = nnnoiseless::DenoiseState::FRAME_SIZE;

    fn new() -> Self {
        Self { st: nnnoiseless::DenoiseState::new(), pend: vec![0.0; Self::N], ready: vec![0.0; Self::N], pos: 0 }
    }

    fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let y = self.ready[self.pos] / 32768.0;
            self.pend[self.pos] = *s * 32768.0;
            *s = y;
            self.pos += 1;
            if self.pos == Self::N {
                self.st.process_frame(&mut self.ready, &self.pend);
                self.pos = 0;
            }
        }
    }
}

/// What the audio view measures: spectrum frames and the last 10 ms of the sound.
struct AudioView {
    spectrum: Spectrum,
    buf: Vec<Complex32>,
    scope: Vec<f32>,
}

impl AudioView {
    const SCOPE: usize = (AUDIO_RATE / 100.0) as usize;

    fn new() -> Self {
        // 512-point frames, 10 a second.
        Self { spectrum: Spectrum::new(512, (AUDIO_RATE / 10.0) as usize), buf: Vec::new(), scope: Vec::new() }
    }

    fn process(&mut self, audio: &[f32], out: &mut ChannelOutput) {
        self.scope.extend_from_slice(audio);
        let extra = self.scope.len().saturating_sub(Self::SCOPE);
        self.scope.drain(..extra);
        self.buf.clear();
        self.buf.extend(audio.iter().map(|&a| Complex32::new(a, 0.0)));
        let Some(frame) = self.spectrum.push(&self.buf) else { return };
        // A real signal: the positive half, DC..24 kHz. A full-scale sine reads −6 dB per side.
        let db: Vec<f32> = frame[frame.len() / 2..].iter().map(|d| d + 6.02).collect();
        out.events.push(PluginEvent { source: 0, kind: "audio".into(), payload: audio_measure(&db, &self.scope) });
    }
}

/// Level, strongest tone and SINAD (the tone over everything else) from a spectrum frame
/// (dB bins from DC to Nyquist) and a stretch of the sound itself.
fn audio_measure(db: &[f32], scope: &[f32]) -> Value {
    let bin_hz = AUDIO_RATE / 2.0 / db.len() as f64;
    let p: Vec<f64> = db.iter().map(|d| 10f64.powf(*d as f64 / 10.0)).collect();
    // The strongest tone above 50 Hz, and its window's spread (±3 bins).
    let low = (50.0 / bin_hz).ceil() as usize;
    let peak = (low..p.len()).max_by(|&a, &b| p[a].total_cmp(&p[b])).unwrap_or(low);
    let tone: f64 = p[peak.saturating_sub(3)..(peak + 4).min(p.len())].iter().sum();
    let total: f64 = p[low..].iter().sum();
    let rms = (scope.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / scope.len().max(1) as f64).sqrt();
    let peak_amp = scope.iter().fold(0f32, |m, s| m.max(s.abs())) as f64;
    let db_of = |a: f64| (20.0 * a.max(1e-10).log10()) as f32;
    serde_json::json!({
        "db": db, "scope": scope, "rms_db": db_of(rms), "peak_db": db_of(peak_amp),
        "tone_hz": peak as f64 * bin_hz, "sinad_db": (10.0 * (total / (total - tone).max(total * 1e-12)).log10()) as f32,
    })
}

struct Chain {
    nb: Option<NoiseBlanker>,
    nb2: Option<NoiseBlanker2>,
    /// RIT and AFC: shifts the input before the decimator.
    shift: Option<Nco>,
    rit_hz: f64,
    afc: Option<Afc>,
    input_rate: f64,
    if_rate: f64,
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
    /// Audio high-pass (CTCSS removal or the user's cut) for the main and second path.
    highpass: Option<[[Biquad; 2]; 2]>,
    boxcar: Option<Boxcar>,
    /// NFM: high-pass above the voice band, and the noise it measured last block (dB).
    noise_hp: Option<[Biquad; 2]>,
    noise_db: Option<f32>,
    /// AM de-emphasis for the main (and, in C-QUAM stereo, the right) audio path.
    am_deemph: Option<[Deemphasis; 2]>,
    /// C-QUAM: whether the 25 Hz pilot was present in the last block (stereo vs mono output).
    am_stereo_lock: bool,
    stereo_blend: bool,
    /// Spectral noise reduction on the output, left and right.
    fm_nr: Option<[SpectralNr; 2]>,
    rnnoise: Option<[Rnn; 2]>,
    binaural: Option<Hilbert>,
    swap_lr: bool,
    audio_view: Option<AudioView>,
    analytic: Vec<Complex32>,
    if_buf: Vec<Complex32>,
    audio: Vec<f32>,
    audio2: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
}

impl Chain {
    fn new(s: &Settings, input_rate: f64) -> Self {
        // Sound demodulated already (up to 15 kHz of it on FM broadcast): passed through as USB.
        let pass;
        let s = if s.demodulated && matches!(s.mode, Mode::Am | Mode::Dsb | Mode::Nfm | Mode::Wfm) {
            pass = Settings { mode: Mode::Usb, bandwidth_hz: s.bandwidth_hz.min(15_000.0), ..s.clone() };
            &pass
        } else {
            s
        };
        let bw = s.bandwidth_hz.min(input_rate);
        let sh = s.filter_shift_hz.clamp(-input_rate / 4.0, input_rate / 4.0);
        let if_min = ((bw + 2.0 * sh.abs()) * 1.25).max(12_000.0);
        let factor = ((input_rate / if_min).floor() as usize).max(1);
        let rate = input_rate / factor as f64;
        let (per_bw, min_taps, max_taps) = s.filter_shape.taps();
        let taps = ((per_bw * rate / bw) as usize).clamp(min_taps, max_taps) | 1;
        let (lo, hi) = match s.mode {
            Mode::Usb => (sh, bw + sh),
            Mode::Lsb => (-bw - sh, -sh),
            _ => (-bw / 2.0 + sh, bw / 2.0 + sh),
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
            Mode::Am if s.am_stereo => (
                Demod::CQuam(CquamDecoder::new(rate, carrier_tau.unwrap_or(0.5))),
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
            Demod::Am(..) | Demod::Sam { .. } | Demod::CQuam(_) | Demod::Real { .. }
        );
        // AM de-emphasis (NRSC: 75 µs in the AM broadcast band), on the recovered audio.
        let am_deemph = (matches!(s.mode, Mode::Am) && s.am_deemphasis_us > 0.0).then(|| {
            let d = || Deemphasis::new(rate, s.am_deemphasis_us * 1e-6);
            [d(), d()]
        });
        let wfm = fm && s.mode == Mode::Wfm;
        let sca = wfm
            .then(|| s.sca.freq())
            .flatten()
            .map(|f| ScaDemod::new(f, rate, s.deemphasis_us));
        // SCA takes over the audio path, so the stereo decoder is not built alongside it.
        let stereo = (wfm && s.stereo && sca.is_none()).then(|| {
            let dec = if s.oirt { StereoDecoder::oirt(rate) } else { StereoDecoder::new(rate) };
            (dec, deemph())
        });
        let two_paths = stereo.is_some() || s.raw_iq || matches!(demod, Demod::CQuam(_));
        let oirt_stereo = s.oirt && stereo.is_some();
        let hp_hz = match (s.ctcss_notch, s.highpass_hz) {
            (true, Some(f)) => Some(f.max(300.0)),
            (true, None) => Some(300.0),
            (false, f) => f,
        };
        let carrier = matches!(s.mode, Mode::Nfm | Mode::Wfm | Mode::Am | Mode::Cw) && !s.raw_iq;
        Self {
            nb: s.nb_threshold.map(|t| NoiseBlanker::new(input_rate, t)),
            nb2: s.nb2_threshold.map(|t| NoiseBlanker2::new(input_rate, t)),
            shift: (s.rit_hz != 0.0 || (s.afc && carrier)).then(|| Nco::new(s.rit_hz, input_rate)),
            rit_hz: s.rit_hz,
            afc: (s.afc && carrier).then_some(Afc { hz: 0.0, limit: bw / 2.0 }),
            input_rate,
            if_rate: rate,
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
            // OIRT's subcarrier starts at 16 kHz, so its stereo needs the cut.
            lowpass: (wfm && (s.wfm_lowpass || oirt_stereo)).then(|| {
                let lp = |q| Biquad::lowpass(AUDIO_RATE, 15_000.0, q);
                [lp(0.541), lp(1.307), lp(0.541), lp(1.307)]
            }),
            cw: (s.mode == Mode::Cw && !s.raw_iq).then(|| CwDecoder::new(rate)),
            highpass: hp_hz.filter(|_| !s.raw_iq).map(|f| [Biquad::highpass4(rate, f), Biquad::highpass4(rate, f)]),
            boxcar: (s.am_boxcar && s.mode == Mode::Am && !s.raw_iq).then(|| Boxcar::new((rate / (bw / 2.0)).round() as usize)),
            // Above 4.5 kHz an NFM voice channel carries only noise; the IF must reach that high.
            noise_hp: (fm && s.mode == Mode::Nfm && rate > 10_000.0).then(|| Biquad::highpass4(rate, 4_500.0)),
            noise_db: None,
            am_deemph,
            am_stereo_lock: false,
            stereo_blend: s.stereo_blend,
            fm_nr: (fm && s.fm_nr > 0.0).then(|| [SpectralNr::new(AUDIO_RATE, s.fm_nr), SpectralNr::new(AUDIO_RATE, s.fm_nr)]),
            rnnoise: (s.rnnoise && !s.raw_iq).then(|| [Rnn::new(), Rnn::new()]),
            binaural: (s.binaural && !two_paths).then(|| Hilbert::new(127)),
            swap_lr: s.swap_lr,
            audio_view: s.audio_view.then(AudioView::new),
            analytic: Vec::new(),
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
        if self.shift.is_some() || self.nb.is_some() || self.nb2.is_some() {
            self.nb_buf.clear();
            self.nb_buf.extend_from_slice(iq);
            if let Some(n) = &mut self.shift {
                n.mix(&mut self.nb_buf);
            }
            if let Some(nb) = &mut self.nb {
                nb.process(&mut self.nb_buf);
            }
            if let Some(nb) = &mut self.nb2 {
                nb.process(&mut self.nb_buf);
            }
            self.decim.process(&self.nb_buf, &mut self.if_buf);
        } else {
            self.decim.process(iq, &mut self.if_buf);
        }
        self.filter.process(&mut self.if_buf);
        if self.if_buf.is_empty() {
            return None;
        }
        if let (Some(afc), Some(nco)) = (&mut self.afc, &mut self.shift) {
            // Mean phase step = the carrier's offset; only from a coherent signal, not from noise.
            let (mut acc, mut pw) = (Complex32::default(), 0.0f32);
            for w in self.if_buf.windows(2) {
                acc += w[1] * w[0].conj();
                pw += w[0].norm_sqr();
            }
            if acc.norm() > 0.3 * pw {
                let est = acc.arg() as f64 * self.if_rate / std::f64::consts::TAU;
                afc.hz = (afc.hz + 0.2 * est).clamp(-afc.limit, afc.limit);
                nco.set_freq(self.rit_hz + afc.hz, self.input_rate);
            }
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
                if let Some([a, b]) = &mut self.noise_hp {
                    let p = self.audio.iter().map(|&x| b.run(a.run(x)).powi(2)).sum::<f32>() / self.audio.len() as f32;
                    self.noise_db = Some(10.0 * p.max(1e-20).log10());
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
                        if self.stereo_blend {
                            let g = dec.blend();
                            self.audio2.iter_mut().for_each(|s| *s *= g);
                        }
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
            Demod::CQuam(dec) => {
                self.am_stereo_lock =
                    dec.process(&mut self.if_buf, &mut self.audio, &mut self.audio2);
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
        if let Some([l, r]) = &mut self.am_deemph {
            l.process(&mut self.audio);
            r.process(&mut self.audio2);
        }
        if let Some([a, b]) = &mut self.highpass {
            a.iter_mut().for_each(|f| f.process(&mut self.audio));
            b.iter_mut().for_each(|f| f.process(&mut self.audio2));
        }
        if let Some(b) = &mut self.boxcar {
            b.process(&mut self.audio);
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
        let stereo = if matches!(&self.demod, Demod::CQuam(_)) {
            // C-QUAM outputs L/R directly; stereo only while the 25 Hz pilot is present.
            self.am_stereo_lock
        } else {
            match &self.stereo {
                Some((dec, _)) => dec.locked(),
                None => self.resampler2.is_some(),
            }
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
        if let Some([l, r]) = &mut self.fm_nr {
            l.process(&mut self.out_l);
            if stereo {
                r.process(&mut self.out_r);
            }
        }
        if let Some([l, r]) = &mut self.rnnoise {
            l.process(&mut self.out_l);
            if stereo {
                r.process(&mut self.out_r);
            }
        }
        if let Some(v) = &mut self.audio_view {
            v.process(&self.out_l, out);
        }
        let stereo = match &mut self.binaural {
            Some(h) if !stereo => {
                // The signal left, its Hilbert transform right: 90° apart at every pitch.
                self.analytic.clear();
                h.process(&self.out_l, &mut self.analytic);
                self.out_l.clear();
                self.out_r.clear();
                self.out_l.extend(self.analytic.iter().map(|z| z.re));
                self.out_r.extend(self.analytic.iter().map(|z| z.im));
                true
            }
            _ => stereo,
        };
        if stereo && self.swap_lr {
            std::mem::swap(&mut self.out_l, &mut self.out_r);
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
    fn cquam_am_stereo_splits_left_and_right_and_mono_stays_mono() {
        // C-QUAM: 1 kHz on the left, 2 kHz on the right, with the 25 Hz stereo pilot in L−R.
        let cquam = |t: f64| {
            let l = 0.3 * (TAU * 1000.0 * t).sin();
            let r = 0.3 * (TAU * 2000.0 * t).sin();
            let m = l + r; // L+R envelope
            let s = (l - r) + 0.1 * (TAU * 25.0 * t).sin(); // L−R + pilot
            Complex32::from_polar((0.3 * (1.0 + m)) as f32, s.atan2(1.0 + m) as f32)
        };
        let (l, r, _) = run_with(serde_json::json!({ "mode": "Am", "am_stereo": true }), 2.0, cquam);
        assert!(!r.is_empty(), "no stereo detected");
        let (l1, l2) = (tone_level(&l, 1000.0), tone_level(&l, 2000.0));
        let (r1, r2) = (tone_level(&r, 1000.0), tone_level(&r, 2000.0));
        assert!(l1 > 0.1 && r2 > 0.08, "weak channels L1k {l1} R2k {r2}");
        assert!(l2 < 0.3 * l1 && r1 < 0.3 * r2, "crosstalk L2k {l2} R1k {r1}");

        // Plain AM through the same mode: no 25 Hz pilot, so it must stay mono.
        let mono = |t: f64| Complex32::new((0.3 * (1.0 + 0.5 * (TAU * 1000.0 * t).sin())) as f32, 0.0);
        let (lm, rm, _) = run_with(serde_json::json!({ "mode": "Am", "am_stereo": true }), 2.0, mono);
        assert!(rm.is_empty(), "false stereo on mono AM");
        assert!(tone_level(&lm, 1000.0) > 0.1, "mono tone lost");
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

    /// Deterministic complex noise of rms `amp`.
    fn noise_iq(seed: u32) -> impl FnMut() -> Complex32 {
        let mut x = seed.max(1);
        let mut u = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        // Uniform in ±0.5 has rms 0.29 per part.
        move || Complex32::new(u(), u()) * 2.45
    }

    /// Power of everything in `audio` except DC and the tone at `freq` (second half).
    fn rest_power(audio: &[f32], freq: f64) -> f64 {
        let x = &audio[audio.len() / 2..];
        let mean = x.iter().map(|&s| s as f64).sum::<f64>() / x.len() as f64;
        let total = x.iter().map(|&s| (s as f64 - mean).powi(2)).sum::<f64>() / x.len() as f64;
        total - tone_level(audio, freq).powi(2) / 2.0
    }

    #[test]
    fn sharp_filter_shape_cuts_more_just_outside_the_passband() {
        // USB 2.8 kHz: a tone at 3.6 kHz lies 800 Hz outside.
        let outside = |shape: &str| {
            let (a, _, _) = run_with(serde_json::json!({ "mode": "Usb", "bandwidth_hz": 2800.0, "agc": "Off", "filter_shape": shape }), 1.0, |t| Complex32::from_polar(0.1, (TAU * 3600.0 * t) as f32));
            tone_level(&a, 3600.0)
        };
        let (soft, normal, sharp) = (outside("Soft"), outside("Normal"), outside("Sharp"));
        assert!(sharp < 0.3 * normal && normal < soft, "soft {soft} normal {normal} sharp {sharp}");
    }

    #[test]
    fn filter_shift_gives_an_asymmetric_cut() {
        // USB with the low cut raised to 1 kHz: 300 Hz is gone, 2 kHz stays (sharp edges).
        let level = |shift: f64, f: f64| {
            let (a, _, _) = run_with(serde_json::json!({ "mode": "Usb", "bandwidth_hz": 2800.0, "filter_shape": "Sharp", "agc": "Off", "filter_shift_hz": shift }), 1.0, move |t| Complex32::from_polar(0.1, (TAU * f * t) as f32));
            tone_level(&a, f)
        };
        assert!(level(0.0, 300.0) > 0.08 && level(1000.0, 300.0) < 0.01, "{} {}", level(0.0, 300.0), level(1000.0, 300.0));
        assert!(level(1000.0, 2000.0) > 0.08);
    }

    #[test]
    fn rit_listens_off_the_receiver_frequency() {
        // A carrier 1.5 kHz up, with RIT +500 Hz, is a 1 kHz USB tone.
        let (a, _, _) = run_with(serde_json::json!({ "mode": "Usb", "rit_hz": 500.0 }), 1.0, |t| Complex32::from_polar(0.1, (TAU * 1500.0 * t) as f32));
        assert!(tone_level(&a, 1000.0) > 0.3 && tone_level(&a, 1500.0) < 0.05);
    }

    #[test]
    fn binaural_puts_a_90_degree_copy_on_the_right_and_flip_swaps() {
        let up = |t: f64| Complex32::from_polar(0.1, (TAU * 1000.0 * t) as f32);
        let (l, r, _) = run_with(serde_json::json!({ "mode": "Usb", "binaural": true }), 1.0, up);
        assert!(l.len() > 40_000 && l.len() == r.len());
        let (tl, tr) = (tone_level(&l, 1000.0), tone_level(&r, 1000.0));
        assert!(tl > 0.3 && (tl - tr).abs() < 0.05 * tl, "{tl} {tr}");
        // 90° apart: L·R averages to ~0 while L·L does not.
        let n = l.len() / 2;
        let lr: f32 = (n..l.len()).map(|i| l[i] * r[i]).sum::<f32>() / n as f32;
        let ll: f32 = (n..l.len()).map(|i| l[i] * l[i]).sum::<f32>() / n as f32;
        assert!(lr.abs() < 0.05 * ll, "{lr} {ll}");
        // Flip on a stereo station: the 1 kHz left channel comes out on the right.
        let (l, r, _) = run_with(serde_json::json!({ "mode": "Wfm", "bandwidth_hz": 200_000.0, "deemphasis_us": 0.0, "swap_lr": true }), 2.4, broadcast(2.4));
        assert!(tone_level(&r, 1000.0) > 0.3 && tone_level(&l, 2000.0) > 0.3);
        assert!(tone_level(&r, 2000.0) < 0.03);
    }

    /// FM broadcast with OIRT polar stereo: L = 1 kHz, R = 2 kHz on a 31.25 kHz subcarrier whose
    /// carrier is 14 dB down.
    #[test]
    fn wfm_decodes_oirt_stereo() {
        let mut phase = 0.0;
        let iq: Vec<Complex32> = (0..(RATE * 2.0) as usize)
            .map(|i| {
                let t = i as f64 / RATE;
                let (l, r) = ((TAU * 1000.0 * t).sin(), (TAU * 2000.0 * t).sin());
                let c = (TAU * 31_250.0 * t).sin();
                let mpx = 0.4 * ((l + r) / 2.0 + (l - r) / 2.0 * c) + 0.08 * c;
                phase += TAU * 75_000.0 * mpx / RATE;
                Complex32::from_polar(0.5, phase as f32)
            })
            .collect();
        let (l, r, _) = run_with(serde_json::json!({ "mode": "Wfm", "bandwidth_hz": 200_000.0, "deemphasis_us": 0.0, "oirt": true }), 2.0, move |t| iq[((t * RATE) as usize).min(iq.len() - 1)]);
        assert!(r.len() > 20_000, "stereo {}", r.len());
        let (l1, l2, r1, r2) = (tone_level(&l, 1000.0), tone_level(&l, 2000.0), tone_level(&r, 1000.0), tone_level(&r, 2000.0));
        assert!(l1 > 0.3 && r2 > 0.3, "{l1} {r2}");
        assert!(l2 < 0.05 * l1 && r1 < 0.05 * r2, "crosstalk {l2} {r1}");
    }

    #[test]
    fn stereo_blend_narrows_a_noisy_station() {
        let sig = broadcast(2.4);
        let mut n = noise_iq(5);
        let noisy: Vec<Complex32> = (0..(RATE * 2.4) as usize).map(|i| sig(i as f64 / RATE) + n() * 0.15).collect();
        let at = move |t: f64| noisy[((t * RATE) as usize).min(noisy.len() - 1)];
        let sep = |blend: bool| {
            let (l, r, _) = run_with(serde_json::json!({ "mode": "Wfm", "bandwidth_hz": 200_000.0, "deemphasis_us": 0.0, "stereo_blend": blend }), 2.4, at.clone());
            assert!(!r.is_empty(), "still stereo");
            // Left's own tone over the right's leak into it.
            tone_level(&l, 1000.0) / tone_level(&l, 2000.0).max(1e-6)
        };
        let (hard, blended) = (sep(false), sep(true));
        assert!(blended < 0.7 * hard, "separation {hard} -> {blended}");
    }

    #[test]
    fn fm_noise_reduction_lowers_the_hiss() {
        // A weak NFM carrier with a 1 kHz tone, in noise.
        let mut n = noise_iq(9);
        let iq: Vec<Complex32> = (0..RATE as usize)
            .map(|i| Complex32::from_polar(0.05, (3.0 * (TAU * 1000.0 * i as f64 / RATE).sin()) as f32) + n() * 0.004)
            .collect();
        let at = move |t: f64| iq[((t * RATE) as usize).min(iq.len() - 1)];
        let (plain, _, _) = run_with(serde_json::json!({ "mode": "Nfm" }), 1.0, at.clone());
        let (clean, _, _) = run_with(serde_json::json!({ "mode": "Nfm", "fm_nr": 1.0 }), 1.0, at);
        let (t0, t1) = (tone_level(&plain, 1000.0), tone_level(&clean, 1000.0));
        assert!((t1 - t0).abs() < 0.15 * t0, "tone {t0} -> {t1}");
        assert!(rest_power(&clean, 1000.0) < 0.3 * rest_power(&plain, 1000.0), "{} -> {}", rest_power(&plain, 1000.0), rest_power(&clean, 1000.0));
    }

    #[test]
    fn squelch_gate_ignores_short_bursts() {
        // 100 ms of signal then quiet: opens without a gate, stays shut with a 200 ms gate.
        let burst = |t: f64| Complex32::from_polar(if t < 0.1 { 0.5 } else { 0.0005 }, (TAU * 1000.0 * t) as f32);
        for (gate, opened) in [(0.0, true), (200.0, false)] {
            let (_, _, ev) = run_with(serde_json::json!({ "mode": "Nfm", "squelch_db": -40.0, "squelch_gate_ms": gate }), 0.3, burst);
            assert_eq!(ev.iter().any(|e| e.kind == "level" && e.payload["open"] == true), opened, "gate {gate}");
        }
        let (_, _, ev) = run_with(serde_json::json!({ "mode": "Nfm", "squelch_db": -40.0, "squelch_gate_ms": 200.0 }), 0.6, |t| Complex32::from_polar(0.5, (TAU * 1000.0 * t) as f32));
        assert_eq!(ev.iter().rev().find(|e| e.kind == "level").unwrap().payload["open"], true);
    }

    #[test]
    fn delta_squelch_opens_on_quieting_not_on_level() {
        let s = serde_json::json!({ "mode": "Nfm", "delta_squelch_db": -20.0 });
        // Loud noise alone stays shut, whatever its level.
        let mut n = noise_iq(3);
        let noise: Vec<Complex32> = (0..(RATE / 2.0) as usize).map(|_| n() * 0.5).collect();
        let (a, _, ev) = run_with(s.clone(), 0.5, move |t| noise[((t * RATE) as usize).min(noise.len() - 1)]);
        let last = ev.iter().rev().find(|e| e.kind == "level").unwrap();
        assert_eq!(last.payload["open"], false, "{}", last.payload);
        assert!(a.iter().rev().take(1000).all(|v| *v == 0.0));
        // A clean carrier with speech, even a weak one, opens it.
        let (_, _, ev) = run_with(s, 0.5, |t| Complex32::from_polar(0.01, (3.0 * (TAU * 1000.0 * t).sin()) as f32));
        let last = ev.iter().rev().find(|e| e.kind == "level").unwrap();
        assert_eq!(last.payload["open"], true, "{}", last.payload);
    }

    #[test]
    fn ctcss_notch_and_high_pass_remove_the_sub_audible_tone() {
        let sig = |t: f64| Complex32::from_polar(0.5, (500.0 / 100.0 * (TAU * 100.0 * t).sin() + 2500.0 / 1000.0 * (TAU * 1000.0 * t).sin()) as f32);
        let (plain, _, _) = run_with(serde_json::json!({ "mode": "Nfm" }), 1.0, sig);
        for s in [serde_json::json!({ "mode": "Nfm", "ctcss_notch": true }), serde_json::json!({ "mode": "Nfm", "highpass_hz": 400.0 })] {
            let (cut, _, ev) = run_with(s.clone(), 1.0, sig);
            assert!(tone_level(&cut, 100.0) < 0.05 * tone_level(&plain, 100.0), "{s}");
            assert!(tone_level(&cut, 1000.0) > 0.9 * tone_level(&plain, 1000.0), "{s}");
            // The tone detector still hears it: it listens before the cut.
            assert_eq!(ev.iter().rev().find(|e| e.kind == "level").unwrap().payload["ctcss"], 100.0);
        }
    }

    #[test]
    fn am_boxcar_keeps_speech_and_cuts_the_top() {
        let am = |f: f64| move |t: f64| Complex32::new((0.1 * (1.0 + 0.5 * (TAU * f * t).sin())) as f32, 0.0);
        let s = serde_json::json!({ "mode": "Am", "am_boxcar": true });
        let (a, _, _) = run_with(s.clone(), 1.0, am(500.0));
        assert!(tone_level(&a, 500.0) > 0.2);
        let (plain, _, _) = run_with(serde_json::json!({ "mode": "Am" }), 1.0, am(4000.0));
        let (boxed, _, _) = run_with(s, 1.0, am(4000.0));
        assert!(tone_level(&boxed, 4000.0) < 0.5 * tone_level(&plain, 4000.0));
    }

    #[test]
    fn afc_follows_an_offset_carrier() {
        // NFM 2 kHz off: without AFC the sound carries a 0.4 offset, with it the AFC takes it out.
        let sig = |t: f64| Complex32::from_polar(0.5, (TAU * 2000.0 * t + 3.0 * (TAU * 1000.0 * t).sin()) as f32);
        let mean = |a: &[f32]| a[a.len() / 2..].iter().sum::<f32>() / (a.len() / 2) as f32;
        let (plain, _, _) = run_with(serde_json::json!({ "mode": "Nfm" }), 1.0, sig);
        let (afc, _, ev) = run_with(serde_json::json!({ "mode": "Nfm", "afc": true }), 1.0, sig);
        assert!((mean(&plain) - 0.4).abs() < 0.05, "{}", mean(&plain));
        assert!(mean(&afc).abs() < 0.02, "{}", mean(&afc));
        let hz = ev.iter().rev().find(|e| e.kind == "level").unwrap().payload["afc_hz"].as_f64().unwrap();
        assert!((hz - 2000.0).abs() < 50.0, "{hz}");
        assert!(tone_level(&afc, 1000.0) > 0.4);
    }

    #[test]
    fn audio_view_measures_tone_and_sinad() {
        let (_, _, ev) = run_with(serde_json::json!({ "mode": "Usb", "audio_view": true }), 1.0, |t| Complex32::from_polar(0.1, (TAU * 1000.0 * t) as f32));
        let a = ev.iter().rev().find(|e| e.kind == "audio").expect("audio event");
        let p = &a.payload;
        assert_eq!(p["db"].as_array().unwrap().len(), 256);
        assert_eq!(p["scope"].as_array().unwrap().len(), 480);
        assert!((p["tone_hz"].as_f64().unwrap() - 1000.0).abs() < 100.0, "{p}");
        assert!(p["sinad_db"].as_f64().unwrap() > 30.0, "{p}");
        // AGC holds the sine at 0.5: rms −9 dB, peak −6 dB.
        assert!((p["rms_db"].as_f64().unwrap() + 9.0).abs() < 1.0 && (p["peak_db"].as_f64().unwrap() + 6.0).abs() < 1.0, "{p}");
        // Steady noise: no tone stands out.
        let mut n = noise_iq(4);
        let noise: Vec<Complex32> = (0..RATE as usize).map(|_| n() * 0.1).collect();
        let (_, _, ev) = run_with(serde_json::json!({ "mode": "Usb", "audio_view": true }), 1.0, move |t| noise[((t * RATE) as usize).min(noise.len() - 1)]);
        let p = &ev.iter().rev().find(|e| e.kind == "audio").unwrap().payload;
        assert!(p["sinad_db"].as_f64().unwrap() < 6.0, "{p}");
    }

    #[test]
    fn off_switch_silences_the_receiver() {
        let (a, _, ev) = run_with(serde_json::json!({ "mode": "Usb", "off": true }), 0.5, |t| Complex32::from_polar(0.1, (TAU * 1000.0 * t) as f32));
        assert!(a.is_empty() && ev.is_empty());
    }

    #[test]
    fn rnnoise_quietens_hiss() {
        let mut x = 7u32;
        let hiss: Vec<f32> = (0..(AUDIO_RATE as usize * 2))
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 - 0.5) * 0.2
            })
            .collect();
        let mut out = hiss.clone();
        let mut r = Rnn::new();
        for c in out.chunks_mut(1000) {
            r.process(c);
        }
        let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
        let half = hiss.len() / 2;
        assert!(rms(&out[half..]) < 0.5 * rms(&hiss[half..]), "{} -> {}", rms(&hiss[half..]), rms(&out[half..]));
        // Through the receiver: same length of sound, no panic.
        let (a, _, _) = run_with(serde_json::json!({ "mode": "Usb", "rnnoise": true }), 0.5, |t| Complex32::from_polar(0.1, (TAU * 1000.0 * t) as f32));
        assert!(a.len() > 20_000);
    }

    #[test]
    fn nb2_keeps_the_wanted_signal() {
        let s = serde_json::json!({ "mode": "Usb", "nb2_threshold": 5.0 });
        let sig = |t: f64| {
            let click = if ((t * RATE) as usize).is_multiple_of(25_000) { 30.0 } else { 0.0 };
            Complex32::from_polar(0.1, (TAU * 700.0 * t) as f32) + Complex32::new(click, 0.0)
        };
        // The clicks make the AGC duck the tone; blanked, it comes back.
        let (plain, _, _) = run_with(serde_json::json!({ "mode": "Usb" }), 1.0, sig);
        let (a, _, _) = run_with(s, 1.0, sig);
        assert!(tone_level(&a, 700.0) > 3.0 * tone_level(&plain, 700.0), "{} {}", tone_level(&plain, 700.0), tone_level(&a, 700.0));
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
            serde_json::json!({ "fm_nr": 1.5 }),
            serde_json::json!({ "highpass_hz": -5.0 }),
            serde_json::json!({ "squelch_gate_ms": -1.0 }),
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
