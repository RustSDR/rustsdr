//! Share this radio: lends the open radio to an rtl_tcp server (the one `rustsdr rtl-tcp` runs), so
//! SDR++, gqrx, SDR# or another RustSDR on the network can use it. The view here pauses meanwhile.
//! Or sends its IQ over UDP while it keeps running here.

use crate::app::App;
use crate::ui::theme;
use egui::RichText;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

/// rtl_tcp's usual port.
pub const PORT: u16 = 1234;

pub(crate) struct Share {
    pub port: u16,
    stop: Arc<AtomicBool>,
    /// Why it stopped, once it has (`None`: stopped by the user).
    done: Receiver<Option<String>>,
}

/// This computer's address on the local network, for the text the user passes on (no packet is sent:
/// connecting a UDP socket only picks the route).
fn lan_ip() -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

impl App {
    /// Tests: shares the radio on `port` of every interface (as the button does with 1234).
    pub fn share_radio(&mut self, port: u16) {
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, mut server) = (stop.clone(), None);
        // The engine steps the server with the radio, and takes the radio back once it stops.
        let (done, job) = crate::engine::tool(self.ctx.clone(), Some, move |dev, budget, _| {
            if flag.load(Ordering::Relaxed) {
                return Some(None);
            }
            let s = match &mut server {
                Some(s) => s,
                None => match sdr_dev_rtltcp::server::Server::bind(([0, 0, 0, 0], port).into()) {
                    Ok(s) => server.insert(s),
                    Err(e) => return Some(Some(e)),
                },
            };
            s.poll(dev, budget).err().map(Some)
        });
        self.rig.engine.run_job(job);
        self.rig.share = Some(Share { port, stop, done });
    }

    /// Tests: stops sharing; the radio comes back.
    pub fn stop_sharing(&mut self) {
        if let Some(s) = self.rig.share.take() {
            s.stop.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn share_row(&mut self, ui: &mut egui::Ui) {
        if let Some(why) = self.rig.share.as_ref().and_then(|s| s.done.try_recv().ok()) {
            self.rig.share = None;
            if let Some(e) = why {
                self.error(format!("Sharing stopped: {e}"));
            }
        }
        ui.horizontal_wrapped(|ui| match &self.rig.share {
            Some(s) => {
                let at = lan_ip().map_or(format!("this computer's address, port {}", s.port), |ip| format!("{ip}:{}", s.port));
                ui.label(RichText::new(format!("Shared as rtl_tcp on {at}. This view pauses until you stop.")).color(theme::WARN));
                if ui.button("Stop sharing").on_hover_text("Close the rtl_tcp server; the radio comes back to this window").clicked() {
                    self.stop_sharing();
                }
            }
            None => {
                if ui
                    .button("📡  Share this radio")
                    .on_hover_text(format!("Lend this radio to programs on your network that speak rtl_tcp (SDR++, gqrx, SDR#, another RustSDR) on port {PORT}. One program at a time; there is no password, so anyone who can reach this computer can use it. Antenna power (bias tee) stays with this computer."))
                    .clicked()
                {
                    self.share_radio(PORT);
                }
            }
        });
    }

    /// Tests: sends the radio's IQ over UDP to `to` in `fmt`, as the Send button does.
    pub fn start_udp_out(&mut self, to: &str, fmt: sdr_core::iq::IqFormat) {
        match sdr_dev_rawiq::UdpIqOut::new(to.trim(), fmt) {
            Ok(mut out) => {
                self.rig.engine.set_iq_tap("udp", Some(Box::new(move |_, _, block: &[sdr_core::Complex32]| out.send(block))));
                self.rig.udp_out = Some(to.trim().to_string());
            }
            Err(e) => self.error(format!("IQ over UDP to {to}: {e}")),
        }
    }

    pub(crate) fn udp_out_row(&mut self, ui: &mut egui::Ui) {
        let fmts = [sdr_core::iq::IqFormat::Cu8, sdr_core::iq::IqFormat::Cs16, sdr_core::iq::IqFormat::Cf32];
        let name = |f: sdr_core::iq::IqFormat| format!("{f:?}").to_lowercase();
        ui.horizontal_wrapped(|ui| match self.rig.udp_out.clone() {
            Some(to) => {
                ui.label(RichText::new(format!("Sending IQ ({}) over UDP to {to}", name(self.iq_out.1))).color(theme::WARN));
                if ui.button("Stop").on_hover_text("Stop sending IQ").clicked() {
                    self.rig.engine.set_iq_tap("udp", None);
                    self.rig.udp_out = None;
                }
            }
            None => {
                let tip = "Sends the radio's raw IQ, the whole view, as UDP datagrams to this address while you keep listening here: for GNU Radio, SDR++'s network source or a script. 127.0.0.1 keeps it on this computer; type another address to send it on the network, unencrypted.";
                ui.label("IQ over UDP to").on_hover_text(tip);
                ui.add(egui::TextEdit::singleline(&mut self.iq_out.0).desired_width(140.0)).on_hover_text(tip);
                egui::ComboBox::from_id_salt("udp-out-fmt").selected_text(name(self.iq_out.1)).width(60.0).show_ui(ui, |ui| {
                    for f in fmts {
                        ui.selectable_value(&mut self.iq_out.1, f, name(f));
                    }
                }).response.on_hover_text("Sample format: 8-bit unsigned (as rtl_sdr), 16-bit signed or 32-bit float, little-endian, I first").widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "UDP IQ format"));
                if ui.button("Send").on_hover_text(tip).clicked() {
                    let to = self.iq_out.0.clone();
                    self.start_udp_out(&to, self.iq_out.1);
                }
            }
        });
    }
}
