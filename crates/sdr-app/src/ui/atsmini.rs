//! The ATS-Mini source (`sdr-dev-atsmini`): the start-page row (its port and the sound input its
//! headphone jack is wired to) and its part of the Radio tab: the remote link, its meter, its mode,
//! the sound input, and a list of frequencies that tunes it and starts the decoder for each. The
//! radio's mode and the selected receiver's are kept in step both ways ([`mode_step`]).

use super::scan::narrow_mode_at;
use super::theme;
use crate::app::{App, fmt_hz, mode_info};
use eframe::egui::{self, RichText};
use sdr_ch_radio::Mode;
use sdr_core::{Command, DeviceInfo};
use serde_json::{Value, json};

/// A row of the frequency list: what, the decoder card and the part of its band label to pick
/// (the band only sets the decoder's preset; the frequency is the one picked), the mode, kHz.
pub(crate) struct Group {
    pub name: &'static str,
    pub decoder: &'static str,
    pub band: &'static str,
    pub mode: &'static str,
    pub khz: &'static [f64],
}

/// USB dial frequencies unless the mode says otherwise.
pub(crate) const GROUPS: &[Group] = &[
    Group { name: "FT8", decoder: "ft8", band: "7.074", mode: "USB", khz: &[7074.0, 14074.0, 3573.0, 10136.0, 18100.0, 21074.0] },
    Group { name: "JS8", decoder: "js8", band: "", mode: "USB", khz: &[7078.0, 14078.0, 3578.0, 10130.0] },
    Group { name: "RTTY DWD", decoder: "rtty", band: "DWD", mode: "USB", khz: &[10099.0, 4581.1, 7644.2, 11037.2, 14465.7] },
    Group { name: "CW", decoder: "skimmer", band: "CW", mode: "USB", khz: &[7020.0, 14040.0, 10115.0, 3540.0] },
    Group { name: "CW beacons (NCDXF)", decoder: "skimmer", band: "CW", mode: "USB", khz: &[14100.0, 18110.0, 21150.0, 28200.0] },
    Group { name: "NAVTEX", decoder: "navtex", band: "", mode: "USB", khz: &[516.5, 488.5] },
    Group { name: "Weather fax DWD", decoder: "sstv", band: "Weather fax", mode: "USB", khz: &[3853.1, 7878.1, 13880.6] },
    Group { name: "Weather fax Northwood", decoder: "sstv", band: "Weather fax", mode: "USB", khz: &[4608.1, 8038.1] },
    Group { name: "SSTV", decoder: "sstv", band: "SSTV 20 m", mode: "USB", khz: &[14230.0, 14233.0, 21340.0, 28680.0] },
    Group { name: "SSTV", decoder: "sstv", band: "LSB", mode: "LSB", khz: &[7165.0, 3730.0] },
    Group { name: "PSK31", decoder: "psk", band: "", mode: "USB", khz: &[14070.0, 7040.0, 3580.0, 10142.0, 21070.0] },
];

const MODE_TIP: &str = "The radio's mode. It follows the selected receiver's mode (LSB, AM, NFM or WFM as FM, the rest as USB), and the receiver follows a mode turned on the radio. FM works only on the VHF band (64–108 MHz): below it a receiver in NFM or WFM puts the radio in AM. LSB puts the audio below the dial in the spectrum; AM and FM show the demodulated sound above it.";

const WIRING: &str = "Wire the ATS-Mini's headphone jack to a sound card's input (line or microphone in; a USB sound card on recent Macs, which have no line in) and its USB-C port to this computer. Set the radio's volume so the sound never clips.";

/// The start page's choice: serial port ("demo" for the demo ATS-Mini) and sound input; and the
/// selected receiver (id, mode) and the radio's mode as last seen, to keep them in step.
#[derive(Default)]
pub(crate) struct Pick {
    pub port: String,
    pub audio: Option<String>,
    pub seen: Seen,
}

pub(crate) type Seen = (Option<(u32, Mode)>, Option<String>);

/// What keeping a narrow radio's mode and the selected receiver's in step does now.
#[derive(Debug, PartialEq)]
pub(crate) enum ModeStep {
    Keep,
    /// The receiver's mode changed here (or another was picked): to the radio. `None`, no
    /// receiver left: the band's usual mode from the next tune on.
    Send(Option<&'static str>),
    /// The radio's own knob changed its mode: the receiver follows.
    Follow(Mode),
}

/// Updates `seen` from now: the selected receiver `rx`, the `radio`'s mode (`None`: no link),
/// whether a tune is on its way, the dial. Only a change acts. The radio is compared with its mode
/// before a tune, once the tune is over: arriving at the mode the receiver sent is no change, but
/// arriving at another (the Radio tab's mode buttons) is. After a follow the receiver's new mode
/// is sent back the next time: the radio is there already, so it presses no key, and its next tune
/// keeps it.
pub(crate) fn mode_step(seen: &mut Seen, rx: Option<(u32, Mode)>, radio: Option<&str>, tuning: bool, hz: f64) -> ModeStep {
    let want = rx.map(|(_, m)| narrow_mode_at(&format!("{m:?}"), hz));
    let step = match radio {
        _ if rx != seen.0 => ModeStep::Send(want),
        Some(r) if rx.is_some() && !tuning && Some(r) != seen.1.as_deref() && Some(r) != want => ModeStep::Follow(match r {
            "LSB" => Mode::Lsb,
            "USB" => Mode::Usb,
            "AM" => Mode::Am,
            _ => Mode::Wfm,
        }),
        _ => ModeStep::Keep,
    };
    seen.0 = rx;
    if !tuning {
        seen.1 = radio.map(str::to_string);
    }
    step
}

impl App {
    /// The ATS-Mini row on the start page; the device to open when Open was pressed.
    pub(crate) fn atsmini_row(&mut self, ui: &mut egui::Ui, label: &str) -> Option<DeviceInfo> {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(label).color(theme::TEXT_DIM)).on_hover_text(WIRING);
            let p = &mut self.atsmini;
            let shown = match p.port.as_str() {
                "" => "Serial port…",
                "demo" => "Demo (no radio)",
                port => port,
            };
            egui::ComboBox::from_id_salt("atsmini_port").selected_text(shown).show_ui(ui, |ui| {
                // Listed only while the menu is open: looking for ports takes a moment.
                #[cfg(not(target_arch = "wasm32"))]
                for (port, ours) in sdr_dev_atsmini::serial::ports() {
                    let text = if ours { format!("{port} (ATS-Mini)") } else { port.clone() };
                    ui.selectable_value(&mut p.port, port, text);
                }
                ui.selectable_value(&mut p.port, "demo".into(), "Demo (no radio)");
            }).response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "ATS-Mini serial port"));
            egui::ComboBox::from_id_salt("atsmini_audio").selected_text(p.audio.as_deref().unwrap_or("Default sound input")).show_ui(ui, |ui| {
                ui.selectable_value(&mut p.audio, None, "Default sound input");
                #[cfg(not(target_arch = "wasm32"))]
                for name in sdr_audio::inputs() {
                    ui.selectable_value(&mut p.audio, Some(name.clone()), name);
                }
            }).response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "ATS-Mini sound input"));
            let open = ui.add_enabled(!p.port.is_empty(), egui::Button::new("Open")).on_hover_text(WIRING).on_disabled_hover_text("Pick the ATS-Mini's serial port first").clicked();
            open.then(|| DeviceInfo { driver: sdr_dev_atsmini::DRIVER.into(), id: sdr_dev_atsmini::id(&p.port, p.audio.as_deref()), label: sdr_dev_atsmini::LABEL.into() })
        })
        .inner
    }

    /// The ATS-Mini's part of the Radio tab, from its settings.
    pub(crate) fn atsmini_section(&mut self, ui: &mut egui::Ui) {
        let a = self.rig.dev_settings["atsmini"].clone();
        if theme::fold(ui, "ATS-Mini", "") {
        ui.add(egui::Label::new(RichText::new(WIRING).small().color(theme::TEXT_DIM)).wrap());
        ui.add(egui::Label::new(RichText::new("Only the radio's audio comes in: about 3 kHz above the dial (below it in LSB), no wide view. The radio demodulates: the receiver plays its sound as it comes, whatever its mode.").small().color(theme::TEXT_DIM)).wrap());
        let live = a["link"] == "live";
        let link = match a["link"].as_str() {
            Some("live") => format!("Linked · firmware {} · band {}", a["firmware"].as_str().unwrap_or("?"), a["band"].as_str().unwrap_or("?")),
            Some("silent") => "No answer: dial typed by hand".into(),
            _ => "Connecting…".into(),
        };
        ui.label(RichText::new(link).color(if live { theme::GOOD } else { theme::WARN }));
        if let Some(m) = a["message"].as_str() {
            ui.add(egui::Label::new(RichText::new(m).small().color(theme::WARN)).wrap());
        }
        if a["tuning"] == true {
            ui.label(RichText::new("Tuning the radio…").small().color(theme::TEXT_DIM));
        }
        if let Some(rssi) = a["rssi_dbuv"].as_f64() {
            let snr = a["snr_db"].as_f64().map_or(String::new(), |s| format!(" · SNR {s:.0} dB"));
            ui.add(egui::ProgressBar::new((rssi / 127.0) as f32).desired_width(220.0).text(format!("{rssi:.0} dBµV{snr}")))
                .on_hover_text("The radio's own signal meter (RSSI, 0–127 dBµV) and, from firmware 2.20, its signal-to-noise ratio");
        }

        ui.horizontal(|ui| {
            ui.label("Mode");
            let now = a["mode"].as_str().unwrap_or("");
            for m in ["LSB", "USB", "AM", "FM"] {
                // FM is the VHF band's only mode: the radio cannot switch to it elsewhere.
                let enabled = m != "FM" || !live;
                if ui.add_enabled(enabled, egui::Button::selectable(now == m, m)).on_hover_text(MODE_TIP).clicked() && now != m {
                    self.rig.engine.send(Command::SetDeviceSettings(json!({ "atsmini": { "set_mode": m } })));
                }
            }
        });
        if !live {
            ui.horizontal(|ui| {
                ui.label("Dial");
                let mut khz = a["dial_hz"].as_f64().unwrap_or(0.0) / 1e3;
                if ui.add(egui::DragValue::new(&mut khz).range(150.0..=108_000.0).speed(1.0).max_decimals(1).suffix(" kHz")).on_hover_text("Without the link, type the frequency the radio's display shows").changed() {
                    self.rig.engine.send(Command::SetFrequency { hz: khz * 1e3 });
                }
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        if a["port"] != "demo" {
            let now = a["audio_input"].as_str().map(str::to_string);
            ui.horizontal(|ui| {
                ui.label("Sound input");
                egui::ComboBox::from_id_salt("atsmini_input").selected_text(now.as_deref().unwrap_or("Default")).show_ui(ui, |ui| {
                    for name in std::iter::once(None).chain(sdr_audio::inputs().into_iter().map(Some)) {
                        let text = name.clone().unwrap_or("Default".into());
                        if ui.selectable_label(name == now, text).clicked() && name != now {
                            self.rig.engine.send(Command::SetDeviceSettings(json!({ "atsmini": { "set_audio_input": name } })));
                        }
                    }
                }).response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Sound input"));
            });
        }
        }

        if !theme::fold(ui, "Frequencies", "Tune the radio and start the matching decoder") {
            return;
        }
        let mut pick = None;
        egui::ComboBox::from_id_salt("atsmini_freqs").selected_text("Tune and decode…").width(240.0).show_ui(ui, |ui| {
            for (i, g) in GROUPS.iter().enumerate() {
                for &khz in g.khz {
                    let mode = if g.mode == "USB" { String::new() } else { format!(" {}", g.mode) };
                    if ui.selectable_label(false, format!("{} · {khz} kHz{mode}", g.name)).clicked() {
                        pick = Some((i, khz));
                    }
                }
            }
        })
        .response
        .on_hover_text("Tunes the radio there in the right mode and starts the matching decoder")
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Frequencies"));
        if let Some((i, khz)) = pick {
            self.atsmini_tune(i, khz);
        }
    }

    /// Keeps a narrow radio's mode and the selected receiver's in step ([`mode_step`]).
    pub(crate) fn narrow_mode_sync(&mut self) {
        let Some(n) = self.narrow() else {
            self.atsmini.seen = Default::default();
            return;
        };
        let rx = self.selected_channel().map(|c| (c.id, c.settings.mode));
        let radio = self.rig.dev_settings["narrow"]["mode"].as_str().map(str::to_string);
        match mode_step(&mut self.atsmini.seen, rx, radio.as_deref(), n.tuning, self.rig.center_hz) {
            ModeStep::Send(m) => self.rig.engine.send(Command::SetDeviceSettings(json!({ "narrow": { "set_mode": m } }))),
            ModeStep::Follow(m) => {
                if let Some(c) = self.selected_channel() {
                    let (id, mut s) = (c.id, c.settings.clone());
                    (s.mode, s.bandwidth_hz, self.rig.step_hz) = (m, m.default_bandwidth(), mode_info(m).3);
                    self.send_settings(id, s);
                }
            }
            ModeStep::Keep => {}
        }
    }

    /// Tunes the ATS-Mini to `khz` in group `i`'s mode and starts its decoder there.
    pub(crate) fn atsmini_tune(&mut self, i: usize, khz: f64) {
        let g = &GROUPS[i];
        let hz = khz * 1e3;
        self.rig.engine.send(Command::SetDeviceSettings(json!({ "atsmini": { "set_mode": g.mode } })));
        self.rig.engine.send(Command::SetFrequency { hz });
        // The radio moves in rounds of key presses; the decoder's receiver goes on its dial now.
        self.rig.center_hz = hz;
        self.choose_band(g.decoder, g.band);
        self.rig.dec.at = Some(hz);
        self.start_decoder(g.decoder);
        self.toast(format!("ATS-Mini to {} {}", fmt_hz(hz), g.mode), false);
    }

    /// Picks the frequency-list entry `name` ("FT8") at `khz` (for UI tests).
    #[doc(hidden)]
    pub fn atsmini_pick(&mut self, name: &str, khz: f64) {
        if let Some(i) = GROUPS.iter().position(|g| g.name == name && g.khz.contains(&khz)) {
            self.atsmini_tune(i, khz);
        }
    }

    /// The ATS-Mini's settings as the Radio tab shows them (for UI tests).
    #[doc(hidden)]
    pub fn atsmini_state(&self) -> Value {
        self.rig.dev_settings["atsmini"].clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The receiver's mode goes to the radio once per change; the radio's own knob changes the
    /// receiver once; neither answer comes back as another change.
    #[test]
    fn the_radios_mode_and_the_receivers_keep_in_step() {
        // Frames as the app sees them: (receiver mode, radio mode, tuning), the dial on 14.074 MHz.
        let run = |frames: &[(Mode, &str, bool)]| {
            let mut seen: Seen = (Some((1, frames[0].0)), Some(frames[0].1.into()));
            let mut steps = Vec::new();
            for &(m, r, tuning) in frames {
                let step = mode_step(&mut seen, Some((1, m)), Some(r), tuning, 14_074_000.0);
                if step != ModeStep::Keep {
                    steps.push(step);
                }
            }
            steps
        };
        use Mode::*;
        // USB to LSB here: one send; the radio's way there (and its arrival) is no change.
        let f = [(Usb, "USB", false), (Lsb, "USB", false), (Lsb, "USB", false), (Lsb, "USB", true), (Lsb, "LSB", true), (Lsb, "LSB", false), (Lsb, "LSB", false)];
        assert_eq!(run(&f), [ModeStep::Send(Some("LSB"))]);
        // AM on the radio's knob: the receiver follows once, its new mode goes back once (the
        // radio is there: no key), and nothing more.
        let f = [(Usb, "USB", false), (Usb, "AM", false), (Am, "AM", false), (Am, "AM", false)];
        assert_eq!(run(&f), [ModeStep::Follow(Am), ModeStep::Send(Some("AM"))]);
        // The same from the Radio tab's mode buttons, a tune of the radio's own on its way.
        let f = [(Usb, "USB", false), (Usb, "USB", true), (Usb, "AM", true), (Usb, "AM", false), (Am, "AM", false)];
        assert_eq!(run(&f), [ModeStep::Follow(Am), ModeStep::Send(Some("AM"))]);
        // A band change on its way passes through the band's mode: no follow.
        let f = [(Usb, "USB", false), (Usb, "LSB", true), (Usb, "USB", true), (Usb, "USB", false)];
        assert!(run(&f).is_empty());
        // CW and data modes are USB on the radio, and NFM on HF is AM there: in step already.
        assert!(run(&[(Cw, "USB", false), (Cw, "USB", false)]).is_empty());
        assert!(run(&[(Nfm, "LSB", false), (Nfm, "AM", false)]).is_empty());
        // FM only on VHF: WFM on 100 MHz is FM, NFM on 7 MHz is AM.
        assert_eq!(mode_step(&mut (None, None), Some((1, Wfm)), None, false, 100e6), ModeStep::Send(Some("FM")));
        assert_eq!(mode_step(&mut (None, None), Some((1, Nfm)), None, false, 7e6), ModeStep::Send(Some("AM")));
        // The last receiver went: the band's usual mode; no link yet: nothing to follow.
        assert_eq!(mode_step(&mut (Some((1, Usb)), None), None, None, false, 7e6), ModeStep::Send(None));
        assert_eq!(mode_step(&mut (Some((1, Usb)), None), Some((1, Usb)), None, false, 7e6), ModeStep::Keep);
    }

    /// Every entry's decoder card exists and has the band the entry picks.
    #[test]
    fn every_entry_starts_a_decoder_with_its_band() {
        for g in GROUPS {
            let d = crate::ui::decoders::def(g.decoder).unwrap_or_else(|| panic!("{}: no decoder {}", g.name, g.decoder));
            assert!(d.bands().iter().any(|b| b.0.contains(g.band)), "{}: no band with {:?}", g.name, g.band);
            assert!(g.khz.iter().all(|k| (150.0..=30_000.0).contains(k)), "{}", g.name);
        }
    }
}
