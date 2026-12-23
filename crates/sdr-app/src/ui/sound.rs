//! Listen tab: the radio's sound-cleanup controls (AGC, noise blankers/reduction, notches, synchronous AM,
//! CW sideband, NFM deviation, tone squelch, stereo, RIT/AFC, binaural) and what the receiver reports
//! (stereo pilot, RDS, tones, the audio view).

use crate::ui::theme;
use eframe::egui::{self, RichText};
use sdr_ch_radio::{AgcMode, Mode, Sca, Settings, Sideband, ToneSquelch};
use serde_json::Value;

/// What the receiver last reported: `level` fields (stereo, ctcss, dcs, AFC, noise), the latest
/// `rds` payload, the latest `mpx` spectrum frame (SCA): (dB bins DC..Nyquist, Nyquist Hz, marked
/// subcarrier Hz), and the audio view's frames.
#[derive(Default, Clone)]
pub(crate) struct Heard {
    pub stereo: bool,
    pub ctcss: Option<f64>,
    pub dcs: Option<u64>,
    pub afc_hz: Option<f64>,
    pub noise_db: Option<f64>,
    pub rds: Option<Value>,
    pub mpx: Option<(Vec<f32>, f64, f64)>,
    /// The latest "audio" payload, its spectra newest first (the audio waterfall), and the
    /// waterfall's texture with whether it needs redrawing.
    pub audio: Option<Value>,
    pub audio_rows: std::collections::VecDeque<Vec<f32>>,
    pub audio_tex: Option<(egui::TextureHandle, bool)>,
}

/// Rows kept for the audio waterfall (10 a second: 12 s).
const AUDIO_ROWS: usize = 120;

impl Heard {
    pub(crate) fn on_level(&mut self, p: &Value) {
        self.stereo = p["stereo"].as_bool().unwrap_or(false);
        self.ctcss = p["ctcss"].as_f64();
        self.dcs = p["dcs"].as_u64();
        self.afc_hz = p["afc_hz"].as_f64();
        self.noise_db = p["noise_db"].as_f64();
    }

    pub(crate) fn on_audio(&mut self, p: Value) {
        let db: Vec<f32> = p["db"].as_array().map(|a| a.iter().map(|v| v.as_f64().unwrap_or(-120.0) as f32).collect()).unwrap_or_default();
        self.audio_rows.push_front(db);
        self.audio_rows.truncate(AUDIO_ROWS);
        if let Some((_, dirty)) = &mut self.audio_tex {
            *dirty = true;
        }
        self.audio = Some(p);
    }

    pub(crate) fn on_mpx(&mut self, p: &Value) {
        let db: Vec<f32> = p["db"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|v| v.as_f64().unwrap_or(-120.0) as f32)
                    .collect()
            })
            .unwrap_or_default();
        self.mpx = Some((
            db,
            p["nyquist_hz"].as_f64().unwrap_or(0.0),
            p["mark_hz"].as_f64().unwrap_or(0.0),
        ));
    }
}

/// Seconds faded before trying an alternative, seconds a new frequency gets to settle, and how
/// much better it must be to stay there (dB).
pub(crate) const AF_HOLD_S: f64 = 3.0;
pub(crate) const AF_SETTLE_S: f64 = 2.0;
pub(crate) const AF_HYST_DB: f32 = 6.0;

/// Following RDS alternative frequencies when the signal fades (off unless switched on). After
/// [`AF_HOLD_S`] below the fade level it tries the strongest alternative in view that is
/// [`AF_HYST_DB`] better, else one not tried yet; after [`AF_SETTLE_S`] it stays only if the
/// signal there is [`AF_HYST_DB`] better than before, and otherwise goes back.
#[derive(Default)]
pub(crate) struct AfFollow {
    /// Where the receiver was before the first switch, for "Back to …".
    pub(crate) origin: Option<f64>,
    low_since: Option<f64>,
    /// Trying an alternative: from, to (Hz), when, and the signal before (dB above the noise).
    trial: Option<(f64, f64, f64, f32)>,
    tried: Vec<f64>,
}

impl AfFollow {
    /// One spectrum frame at `now` (s): the receiver is on `hz`, `snr_db` above the noise; `afs`
    /// are the alternatives with their level above the noise when in view. Where to tune, if anywhere.
    pub(crate) fn step(&mut self, now: f64, hz: f64, snr_db: f32, afs: &[(f64, Option<f32>)], fade_db: f32) -> Option<f64> {
        let near = |a: f64, b: f64| (a - b).abs() < 1e3;
        if let Some((from, to, t0, before)) = self.trial {
            if now - t0 < AF_SETTLE_S {
                return None;
            }
            self.trial = None;
            self.tried.push(to);
            // Tuned elsewhere by hand meanwhile, or better by the hysteresis: stay.
            if !near(hz, to) || snr_db >= before + AF_HYST_DB {
                self.low_since = None;
                return None;
            }
            self.low_since = Some(now);
            return Some(from);
        }
        if snr_db >= fade_db {
            self.low_since = None;
            self.tried.clear();
            return None;
        }
        if now - *self.low_since.get_or_insert(now) < AF_HOLD_S {
            return None;
        }
        let fresh = afs.iter().filter(|(f, _)| !near(*f, hz) && !self.tried.iter().any(|t| near(*t, *f)));
        // The strongest one in view that is clearly better, else the first one out of view.
        let to = fresh
            .clone()
            .filter_map(|&(f, s)| Some((f, s?)))
            .filter(|&(_, s)| s >= snr_db + AF_HYST_DB)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(f, _)| f)
            .or_else(|| fresh.clone().find(|(_, s)| s.is_none()).map(|(f, _)| *f))?;
        self.origin.get_or_insert(hz);
        self.trial = Some((hz, to, now, snr_db));
        Some(to)
    }
}

impl crate::app::App {
    /// Each spectrum frame: follow an RDS alternative frequency when the selected WFM receiver fades.
    pub(crate) fn af_follow_frame(&mut self) {
        let Some(fade) = self.prefs.af_fade_db else { return };
        let Some(c) = self.selected_channel().filter(|c| c.settings.mode == Mode::Wfm) else { return };
        let afs: Vec<f64> = c.heard.rds.as_ref().and_then(|r| r["af_khz"].as_array()).map(|a| a.iter().filter_map(Value::as_f64).map(|k| k * 1e3).collect()).unwrap_or_default();
        let hz = self.rig.center_hz + c.offset_hz;
        let Some(floor) = crate::ui::spectrum::noise_floor(&self.rig.spectrum) else { return };
        let Some(level) = self.level_at(hz) else { return };
        let afs: Vec<(f64, Option<f32>)> = afs.into_iter().map(|f| (f, self.level_at(f).map(|l| l - floor))).collect();
        if let Some(to) = self.rig.af.step(self.now, hz, level - floor, &afs, fade) {
            self.tune_to(to);
        }
    }

    /// The switch for following alternative frequencies, and the way back to where it started.
    /// A frequency to tune to when "Back" is clicked.
    pub(crate) fn af_follow_ui(&mut self, ui: &mut egui::Ui) -> Option<f64> {
        let mut back = None;
        ui.horizontal_wrapped(|ui| {
            let mut on = self.prefs.af_fade_db.is_some();
            if ui.checkbox(&mut on, "Follow when it fades").on_hover_text(format!("When the station stays weak for {AF_HOLD_S:.0} s, move to one of its other frequencies that is stronger; if that is not {AF_HYST_DB:.0} dB better after {AF_SETTLE_S:.0} s, come back. Off by default.")).changed() {
                self.prefs.af_fade_db = on.then_some(15.0);
                self.rig.af = Default::default();
            }
            if let Some(db) = &mut self.prefs.af_fade_db {
                ui.add(egui::DragValue::new(db).range(3.0..=40.0).speed(0.5).prefix("below ").suffix(" dB above the noise"));
            }
            if let Some(o) = self.rig.af.origin
                && ui.small_button(format!("Back to {:.1} MHz", o / 1e6)).on_hover_text("Where the receiver was before it followed the station").clicked()
            {
                back = Some(o);
                self.rig.af = Default::default();
            }
        });
        back
    }
}

/// RDS characters (G0 table) the app's font has no glyph for, and the close character shown instead.
pub(crate) const RDS_FALLBACK: [(char, char); 5] = [('\u{2016}', '\u{00A6}'), ('\u{2190}', '\u{2B05}'), ('\u{2191}', '\u{2B06}'), ('\u{2192}', '\u{27A1}'), ('\u{2193}', '\u{2B07}')];

/// Every text in an RDS payload with [`RDS_FALLBACK`] applied, so nothing shows as a box.
pub(crate) fn rds_drawable(v: &mut Value) {
    match v {
        Value::String(s) if s.chars().any(|c| RDS_FALLBACK.iter().any(|f| f.0 == c)) => {
            *s = s.chars().map(|c| RDS_FALLBACK.iter().find(|f| f.0 == c).map_or(c, |f| f.1)).collect();
        }
        Value::Array(a) => a.iter_mut().for_each(rds_drawable),
        Value::Object(o) => o.values_mut().for_each(rds_drawable),
        _ => {}
    }
}

/// Station info for broadcast FM (RDS) and detected sub-audible tones. Shown above the controls.
/// Returns an RDS alternative frequency (Hz) the user clicked, to retune there.
pub(crate) fn heard_panel(ui: &mut egui::Ui, mode: Mode, h: &Heard) -> Option<f64> {
    let mut go = None;
    if mode == Mode::Wfm {
        let rds = h.rds.as_ref();
        let text = |key: &str| {
            rds.and_then(|r| r[key].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let ps = text("ps");
        if ps.is_some() || h.stereo {
            theme::section(ui, "Station");
            ui.horizontal(|ui| {
                if let Some(ps) = ps {
                    ui.label(RichText::new(ps).strong().size(16.0).color(theme::TEXT))
                        .on_hover_text("Station name sent by the station itself (RDS)");
                }
                if h.stereo {
                    ui.label(RichText::new("STEREO").small().strong().color(theme::GOOD))
                        .on_hover_text(
                            "The station sends stereo and the signal is clean enough to decode it",
                        );
                }
                for (key, tip) in [
                    ("long_ps", "Long station name (RDS)"),
                    ("pty_name", "Programme type (RDS)"),
                    ("ptyn", "Programme type in the station's own words (RDS)"),
                    ("country", "Country, from the station's country code (RDS)"),
                ] {
                    if let Some(t) = text(key) {
                        ui.label(RichText::new(t).small().color(theme::TEXT_DIM))
                            .on_hover_text(tip);
                    }
                }
            });
            if let Some(rt) = text("rt") {
                ui.add(egui::Label::new(RichText::new(rt).color(theme::TEXT_DIM)).wrap())
                    .on_hover_text("Radio text: song, show or news, sent by the station (RDS)");
            }
            // RadioText+ marks which part of the radio text is the artist and the title.
            let tag = |k: &str| rds.and_then(|r| r["rt_plus"][k].as_str()).unwrap_or("");
            let now = match (tag("item.artist"), tag("item.title")) {
                ("", "") => String::new(),
                (a, "") | ("", a) => a.to_string(),
                (a, t) => format!("{a} – {t}"),
            };
            if !now.is_empty() {
                ui.label(RichText::new(format!("Now playing: {now}")).small().color(theme::TEXT))
                    .on_hover_text("Artist and title, tagged by the station (RadioText+)");
            }
            let mhz = |v: &Value| {
                v.as_array()
                    .map(|a| a.iter().filter_map(Value::as_f64).map(|k| format!("{:.1}", k / 1000.0)).collect::<Vec<_>>().join(", "))
                    .unwrap_or_default()
            };
            let afs: Vec<f64> = rds.and_then(|r| r["af_khz"].as_array()).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
            if !afs.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Same programme on").small().color(theme::TEXT_DIM))
                        .on_hover_text("Other frequencies with the same programme (RDS alternative frequencies)");
                    for k in afs {
                        if ui.small_button(format!("{:.1}", k / 1000.0)).on_hover_text("Tune there: the same programme, maybe stronger").clicked() {
                            go = Some(k * 1e3);
                        }
                    }
                    ui.label(RichText::new("MHz").small().color(theme::TEXT_DIM));
                });
            }
            let others: Vec<String> = rds
                .and_then(|r| r["eon"].as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|on| {
                            let ps = on["ps"].as_str().filter(|s| !s.is_empty())?;
                            let f = mhz(&on["af_khz"]);
                            Some(if f.is_empty() { ps.to_string() } else { format!("{ps} ({f} MHz)") })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !others.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Same broadcaster: {}", others.join(", ")))
                            .small()
                            .color(theme::TEXT_DIM),
                    )
                    .wrap(),
                )
                .on_hover_text("Other stations of this broadcaster and their frequencies (RDS EON)");
            }
        }
    }
    if mode == Mode::Nfm && (h.ctcss.is_some() || h.dcs.is_some()) {
        let what = match (h.ctcss, h.dcs) {
            (Some(t), _) => format!("Tone heard: CTCSS {t:.1} Hz"),
            (_, Some(d)) => format!("Code heard: DCS D{d:03}"),
            _ => unreachable!(),
        };
        ui.label(RichText::new(what).small().color(theme::TEXT_DIM)).on_hover_text(
            "The transmitter adds this hidden tone or code. Set the tone squelch below to it to hear only this group of radios.",
        );
    }
    if let Some(hz) = h.afc_hz {
        ui.label(RichText::new(format!("AFC {hz:+.0} Hz")).small().color(theme::TEXT_DIM))
            .on_hover_text("How far the automatic frequency control has moved to follow the carrier");
    }
    go
}

/// Mode-specific controls. Edits `s`; the caller sends it when it changed.
pub(crate) fn controls(ui: &mut egui::Ui, s: &mut Settings) {
    let ssb_like = matches!(
        s.mode,
        Mode::Am | Mode::Dsb | Mode::Usb | Mode::Lsb | Mode::Cw
    );
    match s.mode {
        Mode::Wfm => {
            // Broadcast-only settings fold away: most listening never needs them.
            let summary = format!(
                "{} · {} · {}",
                if s.stereo { "stereo" } else { "mono" },
                if s.deemphasis_us > 60.0 { "75 µs Americas" } else { "50 µs Europe" },
                match s.sca {
                    Sca::Off => "no SCA",
                    Sca::F67 => "SCA 67 kHz",
                    Sca::F92 => "SCA 92 kHz",
                }
            );
            egui::CollapsingHeader::new(RichText::new(format!("Broadcast FM settings: {summary}")).strong())
                .id_salt("wfm-settings")
                .default_open(false)
                .show(ui, |ui| {
                    theme::section_help(
                        ui,
                        "Broadcast sound",
                        "How FM broadcast stations are played.",
                    );
                    ui.checkbox(&mut s.stereo, "Stereo").on_hover_text(
                        "Play stations in stereo when they send it and the signal is clean. Turn off for weak, hissy stations: mono is much quieter.",
                    );
                    ui.checkbox(&mut s.wfm_lowpass, "Cut above 15 kHz").on_hover_text(
                        "Removes the high whistle and hiss above the programme (15 kHz). Helpful on weak stations; costs a little treble.",
                    );
                    ui.checkbox(&mut s.stereo_blend, "Blend to mono when noisy").on_hover_text(
                        "As reception gets noisier, stereo narrows smoothly towards mono instead of hissing until it switches off.",
                    );
                    ui.checkbox(&mut s.oirt, "OIRT stereo (65.8–74 MHz)").on_hover_text(
                        "The Eastern European stereo system on the old OIRT band (polar modulation on 31.25 kHz). Leave off for the normal 87.5–108 MHz band.",
                    );
                    fm_nr(ui, &mut s.fm_nr);
                    theme::section_help(
                        ui,
                        "SCA subcarrier",
                        "Some FM stations hide an extra programme (background music, reading services) above the main sound. Pick its frequency to hear it.",
                    );
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut s.sca, Sca::Off, "Off")
                            .on_hover_text("Play the normal programme.");
                        ui.selectable_value(&mut s.sca, Sca::F67, "67 kHz").on_hover_text(
                            "Tune the hidden 67 kHz SCA subcarrier (background music, a reading service) instead of the main programme.",
                        );
                        ui.selectable_value(&mut s.sca, Sca::F92, "92 kHz")
                            .on_hover_text("Tune the hidden 92 kHz SCA subcarrier instead of the main programme.");
                    });
                    theme::section_help(
                        ui,
                        "De-emphasis",
                        "Undoes the treble boost FM stations add before transmitting. Choose your region: the wrong one sounds dull or harsh.",
                    );
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut s.deemphasis_us, 50.0, "50 µs · Europe")
                            .on_hover_text("For FM broadcast in Europe, Asia, Africa and Australia. The wrong setting makes stations sound dull or harsh.");
                        ui.selectable_value(&mut s.deemphasis_us, 75.0, "75 µs · Americas")
                            .on_hover_text("For FM broadcast in North and South America and South Korea. The wrong setting makes stations sound dull or harsh.");
                    });
                });
        }
        Mode::Nfm => {
            theme::section_help(
                ui,
                "FM",
                "How far this transmitter swings its frequency, and an optional tone that only opens the sound for one group of users.",
            );
            ui.horizontal(|ui| {
                ui.selectable_value(&mut s.nfm_deviation_hz, 5000.0, "Normal (5 kHz)")
                    .on_hover_text("For 25 kHz and most 12.5 kHz channels: marine, PMR446, amateur, business radio.");
                ui.selectable_value(&mut s.nfm_deviation_hz, 2500.0, "Narrow (2.5 kHz)")
                    .on_hover_text("For narrow 12.5 / 6.25 kHz channels. Use it when voices sound very quiet.");
            });
            tone_squelch(ui, &mut s.tone_squelch);
            ui.checkbox(&mut s.ctcss_notch, "Remove the tone from the sound").on_hover_text(
                "Cuts the low hidden CTCSS/DCS tone (below 300 Hz) out of what you hear, so it does not hum.",
            );
            fm_nr(ui, &mut s.fm_nr);
        }
        Mode::Am => {
            theme::section_help(
                ui,
                "AM",
                "How the receiver recovers the sound from the carrier.",
            );
            ui.checkbox(&mut s.am_sync, "Synchronous (sync AM)").on_hover_text(
                "Locks onto the station's carrier instead of following the envelope. Reduces distortion when the signal fades (shortwave) and lets you pick one sideband.",
            );
            if s.am_sync {
                sideband(
                    ui,
                    &mut s.sam_sideband,
                    true,
                    "Listen to both sidebands, or only one to dodge a neighbouring station on the other side.",
                );
            }
            ui.checkbox(&mut s.am_boxcar, "Boxcar audio filter").on_hover_text(
                "A simple averaging low-pass whose first null sits at the filter edge: softer treble, less hiss and splatter from the next channel.",
            );
        }
        Mode::Cw => {
            theme::section_help(
                ui,
                "CW sideband",
                "Which side of the frequency Morse signals are heard on. Swap it to dodge a station next door.",
            );
            sideband(
                ui,
                &mut s.cw_sideband,
                false,
                "CW-U (upper) is usual. CW-L flips the tone, which can move an interfering signal out of the way.",
            );
        }
        _ => {}
    }

    if ssb_like {
        theme::section_help(
            ui,
            "Volume control (AGC)",
            "Keeps loud and quiet stations at a similar volume, so a strong signal does not blast you after a weak one.",
        );
        let agc_name = |a: &AgcMode| match a {
            AgcMode::Off => "Off (fixed gain)",
            AgcMode::Fast => "Fast",
            AgcMode::Medium => "Medium",
            AgcMode::Slow => "Slow",
            AgcMode::Custom { .. } => "Custom",
        };
        egui::ComboBox::from_id_salt("agc")
            .selected_text(agc_name(&s.agc))
            .show_ui(ui, |ui| {
                for (a, tip) in [
                    (
                        AgcMode::Fast,
                        "Recovers quickly: CW and fast-changing signals",
                    ),
                    (AgcMode::Medium, "Good for most voice (SSB, AM)"),
                    (AgcMode::Slow, "Smooth for steady stations and broadcasts"),
                    (
                        AgcMode::Off,
                        "Fixed gain you set yourself; strong signals can get loud",
                    ),
                ] {
                    ui.selectable_value(&mut s.agc, a, agc_name(&a))
                        .on_hover_text(tip);
                }
            })
            .response
            .on_hover_text(
                "Automatic gain control keeps weak and strong stations at a similar loudness.",
            )
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "AGC"));
        if s.agc == AgcMode::Off {
            ui.add(egui::Slider::new(&mut s.manual_gain_db, -20.0..=60.0).suffix(" dB").text("gain"))
                .on_hover_text("Fixed audio gain while AGC is off. Raise it for weak signals; lower it if strong ones distort.");
        }

        theme::section_help(
            ui,
            "Noise",
            "Cleans up the sound: clicks from electrical gear, steady hiss and whistles.",
        );
        let mut nb = s.nb_threshold.is_some();
        if ui
            .checkbox(&mut nb, "Noise blanker")
            .on_hover_text("Removes short clicks and pops (ignition noise, electric fences, switching power supplies) before they reach the filter.")
            .changed()
        {
            s.nb_threshold = nb.then_some(10.0);
        }
        if let Some(t) = &mut s.nb_threshold {
            ui.add(egui::Slider::new(t, 3.0..=30.0).text("threshold"))
                .on_hover_text("How much louder than average a click must be to be blanked. Lower removes more, but can chop strong speech.");
        }
        let mut nb2 = s.nb2_threshold.is_some();
        if ui
            .checkbox(&mut nb2, "Noise blanker 2 (smooth)")
            .on_hover_text("Also removes clicks, but fills each one with the signal just before it instead of a gap: gentler on AM and on longer pulses.")
            .changed()
        {
            s.nb2_threshold = nb2.then_some(5.0);
        }
        if let Some(t) = &mut s.nb2_threshold {
            ui.add(egui::Slider::new(t, 2.0..=20.0).text("threshold 2"))
                .on_hover_text("How much louder than average a click must be for the second blanker.");
        }
        ui.add(egui::Slider::new(&mut s.nr_level, 0.0..=1.0).text("noise reduction").custom_formatter(|v, _| {
            if v == 0.0 { "off".into() } else { format!("{:.0} %", v * 100.0) }
        }))
        .on_hover_text("Reduces steady hiss so voices stand out. Too much makes speech sound watery; 30–60 % is a good start.");
        if s.mode != Mode::Cw {
            ui.checkbox(&mut s.auto_notch, "Remove whistles (auto notch)").on_hover_text(
                "Finds and removes steady tones (carriers, heterodyne whistles) by itself. Not for CW: it would remove the Morse tone.",
            );
        }
    }

    theme::section_help(
        ui,
        "Whistle notch",
        "Cuts one pitch out of the sound, for a whistle that stays put.",
    );
    let mut notch = s.notch_hz.is_some();
    ui.horizontal(|ui| {
        if ui
            .checkbox(&mut notch, "Notch at")
            .on_hover_text(
                "Cuts one audio frequency you choose, e.g. a whistle that auto notch misses.",
            )
            .changed()
        {
            s.notch_hz = notch.then_some(1000.0);
        }
        if let Some(f) = &mut s.notch_hz {
            ui.add(
                egui::DragValue::new(f)
                    .range(50.0..=5000.0)
                    .speed(5.0)
                    .suffix(" Hz"),
            )
            .on_hover_text("Drag or type the pitch of the whistle to remove");
        }
    });
    theme::section_help(ui, "Sound", "Shape what you hear after the receiver.");
    ui.checkbox(&mut s.rnnoise, "Speech denoiser (RNNoise)").on_hover_text(
        "A small neural network trained on speech removes noise between and behind the words. Best on voice; music and data come out mangled. Adds 10 ms of delay.",
    );
    let mut hp = s.highpass_hz.is_some();
    ui.horizontal(|ui| {
        if ui.checkbox(&mut hp, "Cut below").on_hover_text("An audio high-pass: removes hum and rumble below this pitch.").changed() {
            s.highpass_hz = hp.then_some(200.0);
        }
        if let Some(f) = &mut s.highpass_hz {
            ui.add(egui::DragValue::new(f).range(20.0..=3000.0).speed(5.0).suffix(" Hz"));
        }
    });
    if s.mode != Mode::Wfm {
        ui.checkbox(&mut s.binaural, "Binaural (spatial) sound").on_hover_text(
            "Plays the signal in your left ear and a 90° shifted copy in the right. With headphones, signal and noise seem to come from different places, which can make a weak voice easier to follow.",
        );
    }
    ui.checkbox(&mut s.swap_lr, "Swap left and right").on_hover_text("Flips the two sides of stereo or binaural sound.");
    ui.checkbox(&mut s.audio_view, "Show the sound (spectrum, waterfall, scope)").on_hover_text(
        "Draws the receiver's audio below: its spectrum and waterfall up to 24 kHz, the waveform, the level and, for a test tone, the SINAD.",
    );
    theme::section_help(
        ui,
        "For other programs",
        "Feed this receiver to another decoder program through the sound output.",
    );
    ui.checkbox(&mut s.raw_iq, "Raw IQ to the sound output").on_hover_text(
        "Sends the receiver's filtered signal itself (I left, Q right) instead of sound, for other programs that decode it. You will hear noise.",
    );
}

/// Baseband MPX spectrum (0..Nyquist) with the chosen SCA subcarrier marked. A tab-body view on
/// the Listen card; drawn only while an `mpx` frame has arrived (i.e. SCA is on).
pub(crate) fn mpx_view(ui: &mut egui::Ui, h: &Heard) {
    let Some((db, nyquist, mark)) = h.mpx.as_ref() else {
        return;
    };
    if db.len() < 2 || *nyquist <= 0.0 {
        return;
    }
    theme::section(ui, "MPX spectrum");
    let w = ui.available_width().min(380.0);
    let (resp, painter) = ui.allocate_painter(egui::vec2(w, 96.0), egui::Sense::hover());
    let rect = resp.rect;
    painter.rect_filled(rect, 2.0, theme::BG);
    let (lo, hi) = (-90.0f32, 0.0f32);
    let n = db.len();
    let x_at = |f: f64| rect.left() + (f / nyquist).clamp(0.0, 1.0) as f32 * rect.width();
    let y_at = |v: f32| rect.bottom() - ((v - lo) / (hi - lo)).clamp(0.0, 1.0) * rect.height();
    // Grid at the pilot, stereo subcarrier, RDS and the two SCA subcarriers.
    for (f, txt) in [
        (19_000.0, "19"),
        (38_000.0, "38"),
        (57_000.0, "57"),
        (67_000.0, "67"),
        (92_000.0, "92"),
    ] {
        if f > *nyquist {
            continue;
        }
        let x = x_at(f);
        painter.vline(x, rect.y_range(), egui::Stroke::new(1.0, theme::BORDER));
        painter.text(
            egui::pos2(x + 2.0, rect.top() + 1.0),
            egui::Align2::LEFT_TOP,
            txt,
            egui::FontId::proportional(9.0),
            *theme::TEXT_FAINT,
        );
    }
    let pts: Vec<egui::Pos2> = db
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            egui::pos2(
                rect.left() + i as f32 / (n - 1) as f32 * rect.width(),
                y_at(v),
            )
        })
        .collect();
    painter.add(egui::Shape::line(
        pts,
        egui::Stroke::new(1.0, theme::ACCENT),
    ));
    // The subcarrier being demodulated.
    let mx = x_at(*mark);
    painter.vline(mx, rect.y_range(), egui::Stroke::new(1.5, theme::WARN));
    painter.text(
        egui::pos2(mx, rect.bottom() - 11.0),
        egui::Align2::CENTER_BOTTOM,
        format!("{:.0} kHz", mark / 1000.0),
        egui::FontId::proportional(10.0),
        *theme::WARN,
    );
    resp.on_hover_text(
        "The FM multiplex baseband in kHz: 19 pilot, 38 stereo, 57 RDS, 67/92 SCA. The yellow line is the subcarrier being demodulated.",
    );
}

fn fm_nr(ui: &mut egui::Ui, level: &mut f32) {
    ui.add(egui::Slider::new(level, 0.0..=1.0).text("noise reduction").custom_formatter(|v, _| {
        if v == 0.0 { "off".into() } else { format!("{:.0} %", v * 100.0) }
    }))
    .on_hover_text("Lowers the steady hiss of a weak FM signal while keeping speech and music. More takes out more, but can sound watery.");
}

/// The receiver's sound: spectrum and waterfall (0..24 kHz), the last 10 ms as a scope trace, and
/// its level, strongest tone and SINAD. Drawn while `audio_view` is on.
pub(crate) fn audio_view(ui: &mut egui::Ui, h: &mut Heard) {
    let Some(p) = h.audio.clone() else {
        ui.label(RichText::new("Waiting for sound…").small().color(theme::TEXT_FAINT));
        return;
    };
    theme::section(ui, "Sound");
    let num = |k: &str| p[k].as_f64().unwrap_or(f64::NAN);
    ui.label(RichText::new(format!("Level {:.0} dB · peak {:.0} dB · strongest {:.0} Hz · SINAD {:.1} dB", num("rms_db"), num("peak_db"), num("tone_hz"), num("sinad_db"))).small().color(theme::TEXT_DIM))
        .on_hover_text("Level and peak in dB of full scale. SINAD compares the strongest tone with everything else: feed a test tone and a higher number means a cleaner receiver.");
    let w = ui.available_width().min(380.0);
    let (lo, hi) = (-100.0f32, 0.0f32);
    // Spectrum.
    let (resp, painter) = ui.allocate_painter(egui::vec2(w, 70.0), egui::Sense::hover());
    let r = resp.rect;
    painter.rect_filled(r, 2.0, theme::BG);
    if let Some(db) = h.audio_rows.front().filter(|d| d.len() > 1) {
        let n = db.len();
        let pts: Vec<egui::Pos2> = db.iter().enumerate().map(|(i, &v)| egui::pos2(r.left() + i as f32 / (n - 1) as f32 * r.width(), r.bottom() - ((v - lo) / (hi - lo)).clamp(0.0, 1.0) * r.height())).collect();
        painter.add(egui::Shape::line(pts, egui::Stroke::new(1.0, theme::ACCENT)));
    }
    resp.on_hover_text("Audio spectrum, 0 to 24 kHz, −100 to 0 dB");
    // Waterfall, newest row on top.
    let cols = h.audio_rows.front().map_or(0, Vec::len);
    if cols > 0 {
        let rows = AUDIO_ROWS;
        let redraw = h.audio_tex.as_ref().is_none_or(|t| t.1);
        if redraw {
            let mut rgba = vec![0u8; cols * rows * 4];
            for (y, row) in h.audio_rows.iter().enumerate() {
                for (x, v) in row.iter().take(cols).enumerate() {
                    let c = theme::colormap(((v - lo) / (hi - lo)).clamp(0.0, 1.0));
                    rgba[(y * cols + x) * 4..][..4].copy_from_slice(&c.to_array());
                }
            }
            let img = egui::ColorImage::from_rgba_unmultiplied([cols, rows], &rgba);
            match &mut h.audio_tex {
                Some((t, dirty)) => {
                    t.set(img, egui::TextureOptions::LINEAR);
                    *dirty = false;
                }
                None => h.audio_tex = Some((ui.ctx().load_texture("audio-waterfall", img, egui::TextureOptions::LINEAR), false)),
            }
        }
        if let Some((t, _)) = &h.audio_tex {
            ui.add(egui::Image::new((t.id(), egui::vec2(w, 60.0)))).on_hover_text("Audio waterfall: the last 12 seconds, newest at the top");
        }
    }
    // Scope.
    let (resp, painter) = ui.allocate_painter(egui::vec2(w, 60.0), egui::Sense::hover());
    let r = resp.rect;
    painter.rect_filled(r, 2.0, theme::BG);
    painter.hline(r.x_range(), r.center().y, egui::Stroke::new(1.0, theme::BORDER));
    if let Some(sc) = p["scope"].as_array().filter(|a| a.len() > 1) {
        let n = sc.len();
        let pts: Vec<egui::Pos2> = sc.iter().enumerate().map(|(i, v)| egui::pos2(r.left() + i as f32 / (n - 1) as f32 * r.width(), r.center().y - (v.as_f64().unwrap_or(0.0) as f32).clamp(-1.0, 1.0) * r.height() / 2.0)).collect();
        painter.add(egui::Shape::line(pts, egui::Stroke::new(1.0, theme::GOOD)));
    }
    resp.on_hover_text("Scope: the last 10 ms of the sound, full scale top to bottom");
}

fn sideband(ui: &mut egui::Ui, sb: &mut Sideband, both: bool, tip: &str) {
    ui.horizontal(|ui| {
        if both {
            ui.selectable_value(sb, Sideband::Both, "Both")
                .on_hover_text(tip);
        }
        ui.selectable_value(sb, Sideband::Upper, "Upper")
            .on_hover_text(tip);
        ui.selectable_value(sb, Sideband::Lower, "Lower")
            .on_hover_text(tip);
    });
}

fn tone_squelch(ui: &mut egui::Ui, t: &mut ToneSquelch) {
    let text = match t {
        ToneSquelch::None => "Off".to_string(),
        ToneSquelch::Ctcss(f) => format!("CTCSS {f:.1} Hz"),
        ToneSquelch::Dcs(d) => format!("DCS D{d:03}"),
    };
    ui.horizontal(|ui| {
        ui.label("Tone squelch").on_hover_text(
            "Many walkie-talkies add a hidden tone (CTCSS) or code (DCS). With one set, you hear only radios that send it; others stay muted.",
        );
        egui::ComboBox::from_id_salt("tone_squelch")
            .selected_text(text)
            .height(320.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(t, ToneSquelch::None, "Off");
                ui.separator();
                for f in sdr_dsp::tone::CTCSS_TONES {
                    ui.selectable_value(t, ToneSquelch::Ctcss(f), format!("CTCSS {f:.1} Hz"));
                }
                ui.separator();
                for d in sdr_dsp::tone::DCS_CODES {
                    ui.selectable_value(t, ToneSquelch::Dcs(d), format!("DCS D{d:03}"));
                }
            })
            .response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Tone squelch"));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rds_text_only_uses_characters_the_font_draws() {
        use eframe::egui::FontId;
        // As tests/glyphs.rs checks the app's own strings.
        let ctx = egui::Context::default();
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        let text: String = (0..=255u8).map(sdr_dsp::rds::g0).collect();
        let mut v = serde_json::json!({ "ps": text, "eon": [{ "ps": "\u{2016}" }] });
        rds_drawable(&mut v);
        // Control characters (the line break) are laid out, not drawn.
        let missing: Vec<char> = v["ps"].as_str().unwrap().chars().filter(|&c| !c.is_control() && !ctx.fonts_mut(|f| f.has_glyph(&FontId::proportional(14.0), c))).collect();
        assert!(missing.is_empty(), "no glyph for {missing:?}");
        assert_eq!(v["eon"][0]["ps"], "\u{00A6}");
        assert!(RDS_FALLBACK.iter().all(|(from, _)| text.contains(*from)), "every row is an RDS character");
    }

    #[test]
    fn af_follow_waits_tries_and_comes_back() {
        let mut f = AfFollow::default();
        let afs = [(95.0e6, None), (98.0e6, Some(30.0))];
        // Strong: nothing. Faded, but not long enough: nothing.
        assert_eq!(f.step(0.0, 90e6, 30.0, &afs, 15.0), None);
        assert_eq!(f.step(1.0, 90e6, 5.0, &afs, 15.0), None);
        // Faded for the hold time: the strongest one in view.
        assert_eq!(f.step(1.0 + AF_HOLD_S, 90e6, 5.0, &afs, 15.0), Some(98e6));
        assert_eq!(f.origin, Some(90e6));
        let t = 1.0 + AF_HOLD_S;
        assert_eq!(f.step(t + 0.5, 98e6, 30.0, &afs, 15.0), None, "settling");
        // Only 3 dB better there after settling: back to where it was.
        assert_eq!(f.step(t + AF_SETTLE_S, 98e6, 8.0, &afs, 15.0), Some(90e6));
        // Still faded: next the one not tried yet (out of view), after the hold time again.
        let t = t + AF_SETTLE_S;
        assert_eq!(f.step(t + 1.0, 90e6, 5.0, &afs, 15.0), None);
        assert_eq!(f.step(t + AF_HOLD_S, 90e6, 5.0, &afs, 15.0), Some(95e6));
        // Much better there: it stays, and the way back is kept.
        assert_eq!(f.step(t + AF_HOLD_S + AF_SETTLE_S, 95e6, 25.0, &afs, 15.0), None);
        assert_eq!(f.step(t + 20.0, 95e6, 25.0, &afs, 15.0), None);
        assert_eq!(f.origin, Some(90e6));
        // Nothing left to try: it stays put.
        let mut g = AfFollow::default();
        assert_eq!(g.step(0.0, 90e6, 5.0, &[(98e6, Some(6.0))], 15.0), None);
        assert_eq!(g.step(10.0, 90e6, 5.0, &[(98e6, Some(6.0))], 15.0), None, "not better by the hysteresis");
    }
}
