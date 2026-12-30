//! LimeRFE front end over its USB serial port, receive side only: RX channel, connector,
//! attenuator, notch, Off or RX, power and SWR from an external coupler, and the version. The
//! board's TX path is never offered (docs/specs/limerfe.md §8). Desktop only.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_limerfe::{CHANNELS, Cmd, Config, Event, Info, MODE_OFF, MODE_RX, PORT_J3, PORT_J5, Worker};

#[derive(Default)]
pub(crate) struct LimeRfe {
    pub(crate) show: bool,
    pub(crate) port: String,
    ports: Option<Vec<String>>,
    cfg: Config,
    follow: bool,
    pub(crate) worker: Option<Worker>,
    pub(crate) connected: bool,
    version: Option<Info>,
    error: Option<String>,
    meter: Option<(u16, u16)>,
}

const TX_NOTE: &str = "TX and TX+RX are not offered: the LimeRFE's power amplifiers sit outside RustSDR's transmit gate, which caps only the radio's own gain. Cellular bands 1, 2, 3 and 7 are left out too, as the board runs them only in TX+RX.";

impl App {
    pub(crate) fn limerfe_window(&mut self, ctx: &egui::Context) {
        let r = &mut self.limerfe;
        for e in r.worker.as_ref().map(Worker::poll).unwrap_or_default() {
            match e {
                Event::Connected(i) => (r.connected, r.version) = (true, Some(i)),
                Event::Configured(_) => r.error = None,
                Event::Meter(a, b) => r.meter = Some((a, b)),
                Event::Error(e) => r.error = Some(e),
                Event::Closed => (r.worker, r.connected) = (None, false),
            }
        }
        // shortcut: follows the displayed centre, not the frequency behind a converter; pick the channel by hand there.
        if r.follow && r.connected {
            let id = sdr_limerfe::channel_for_hz(self.rig.center_hz, r.cfg.port);
            if id != r.cfg.channel {
                r.cfg.channel = id;
                r.send(Cmd::Configure(r.cfg));
            }
        }
        if !self.limerfe.show {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "limerfe", "📶  LimeRFE front end", &mut open, [600.0, 460.0], |app, ui| app.limerfe_body(ui));
        self.limerfe.show = open;
        if !open {
            // Dropping the worker switches the board off.
            (self.limerfe.worker, self.limerfe.connected) = (None, false);
        }
    }

    fn limerfe_body(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Lime Microsystems' RF front end, over its USB serial port: band filters, low-noise amplifier, attenuator and AM/FM notch in front of the radio. Receive only.").small().color(theme::TEXT_DIM));
        let ctx = self.ctx.clone();
        let r = &mut self.limerfe;
        let (mut refresh, fresh) = (false, r.ports.is_none());
        let ports = r.ports.get_or_insert_with(sdr_limerfe::serial::candidates);
        if fresh
            && r.port.is_empty()
            && let Some(p) = ports.first()
        {
            r.port = p.clone();
        }
        ui.horizontal(|ui| {
            ui.label("Serial port");
            ui.add_enabled(r.worker.is_none(), egui::TextEdit::singleline(&mut r.port).hint_text("/dev/ttyUSB0 or COM3").desired_width(200.0));
            ui.add_enabled_ui(r.worker.is_none(), |ui| {
                ui.menu_button("Ports", |ui| {
                    if ports.is_empty() {
                        ui.label("No USB serial ports found");
                    }
                    for p in ports.iter() {
                        if ui.button(p).clicked() {
                            r.port = p.clone();
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text("USB serial ports on this computer; the LimeRFE is one of them");
                refresh = ui.small_button("Refresh").clicked();
            });
            if r.worker.is_some() {
                if ui.button("Disconnect").on_hover_text("Switches the board off, then closes the port").clicked() {
                    (r.worker, r.connected) = (None, false);
                }
            } else if ui.add_enabled(!r.port.trim().is_empty(), egui::Button::new("Connect")).on_hover_text("Opens the port and applies the settings below").clicked() {
                let name = r.port.trim().to_string();
                r.error = None;
                r.worker = Some(Worker::spawn(move || sdr_limerfe::serial::open(&name), r.cfg, move || ctx.request_repaint()));
            }
        });
        if refresh {
            r.ports = None;
        }
        match (&r.worker, r.connected, r.version) {
            (Some(_), true, Some(v)) => ui.label(RichText::new(format!("Connected · firmware {}, hardware {:#04x}", v.firmware, v.hardware)).color(theme::GOOD)),
            (Some(_), _, _) => ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Connecting…")
            }).inner,
            _ => ui.label(RichText::new("Not connected").color(theme::TEXT_DIM)),
        };
        if let Some(e) = &r.error {
            ui.label(RichText::new(e).color(theme::BAD));
        }

        let before = r.cfg;
        theme::section(ui, "Receive");
        let ch = sdr_limerfe::channel(r.cfg.channel).unwrap_or(&CHANNELS[0]);
        egui::Grid::new("limerfe").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("RX channel");
            egui::ComboBox::from_id_salt("limerfe_channel").selected_text(ch.name).height(600.0).show_ui(ui, |ui| {
                let mut group = "";
                for c in CHANNELS {
                    if c.group != group {
                        group = c.group;
                        ui.label(RichText::new(group).small().strong().color(theme::TEXT_DIM));
                    }
                    ui.selectable_value(&mut r.cfg.channel, c.id, c.name);
                }
            });
            ui.end_row();
            ui.label("Connector");
            ui.horizontal(|ui| {
                ui.radio_value(&mut r.cfg.port, PORT_J3, "J3 (TX/RX)");
                if ui
                    .add_enabled(ch.low, egui::RadioButton::new(r.cfg.port == PORT_J5, "J5 (30 MHz TX/RX)"))
                    .on_disabled_hover_text("Only the channels up to 440 MHz and 1–1000 MHz come in on J5")
                    .clicked()
                {
                    r.cfg.port = PORT_J5;
                }
            });
            ui.end_row();
            ui.label("Attenuation");
            egui::ComboBox::from_id_salt("limerfe_att").selected_text(format!("{} dB", 2 * r.cfg.atten)).show_ui(ui, |ui| {
                for a in 0..=7 {
                    ui.selectable_value(&mut r.cfg.atten, a, format!("{} dB", 2 * a));
                }
            });
            ui.end_row();
            ui.label("");
            ui.add_enabled(ch.low, egui::Checkbox::new(&mut r.cfg.notch, "AM/FM broadcast notch"))
                .on_disabled_hover_text("The notch is on the channels up to 440 MHz and 1–1000 MHz");
            ui.end_row();
            ui.label("Mode");
            ui.horizontal(|ui| {
                ui.radio_value(&mut r.cfg.mode, MODE_OFF, "Off");
                ui.radio_value(&mut r.cfg.mode, MODE_RX, "Receive (RX)");
            });
            ui.end_row();
        });
        ui.label(RichText::new(TX_NOTE).small().color(theme::TEXT_DIM));
        ui.checkbox(&mut r.follow, "Follow the radio's frequency")
            .on_hover_text("Picks the matching RX channel each time the radio retunes, as LimeSuite's auto mode does. With a converter in front of the LimeRFE, pick the channel by hand.");

        theme::section(ui, "Power and SWR");
        ui.checkbox(&mut r.cfg.swr, "Power meter (external coupler: forward on J18, reflected on J17)")
            .on_hover_text("The board's own detectors read only what a coupler feeds them; in receive nothing of the LimeRFE's transmits");
        ui.horizontal(|ui| {
            if ui.add_enabled(r.connected && before.swr, egui::Button::new("Read")).clicked() {
                r.send(Cmd::Meter);
            }
            if let Some((a, b)) = r.meter {
                let (p, rl) = (sdr_limerfe::power_dbm(a), sdr_limerfe::return_loss_db(b));
                ui.label(format!("Forward {p:.1} dBm ({:.3} W) · return loss {rl:.1} dB · SWR {:.2}", 10f64.powf((p - 30.0) / 10.0), sdr_limerfe::swr(rl)))
                    .on_hover_text(format!("ADC1 {a}, ADC2 {b}; uncalibrated, from LimeSuite's detector formula"));
            }
        });

        if !sdr_limerfe::channel(r.cfg.channel).is_some_and(|c| c.low) {
            r.cfg.port = PORT_J3;
        }
        if r.cfg != before && r.connected {
            r.send(Cmd::Configure(r.cfg));
        }
    }

    pub(crate) fn limerfe_close(&mut self) {
        if let Some(w) = self.limerfe.worker.take() {
            w.close();
        }
    }
}

impl LimeRfe {
    fn send(&self, c: Cmd) {
        if let Some(w) = &self.worker {
            w.send(c);
        }
    }
}
