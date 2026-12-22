//! Share this radio: lends the open radio to an rtl_tcp server (the one `rustsdr rtl-tcp` runs), so
//! SDR++, gqrx, SDR# or another RustSDR on the network can use it. The view here pauses meanwhile.

use crate::app::App;
use crate::ui::theme;
use egui::RichText;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// rtl_tcp's usual port.
pub const PORT: u16 = 1234;

pub(crate) struct Share {
    pub port: u16,
    stop: Arc<AtomicBool>,
    why: Arc<Mutex<Option<String>>>,
    thread: JoinHandle<()>,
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
        let lent = self.rig.engine.lend_device();
        let (stop, why) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
        let (s, w) = (stop.clone(), why.clone());
        let thread = std::thread::spawn(move || {
            let Ok(mut dev) = lent.recv_timeout(Duration::from_secs(3)) else {
                *w.lock().unwrap() = Some("No radio to share, or another tool is using it.".into());
                return;
            };
            if let Err(e) = sdr_dev_rtltcp::server::serve(&mut *dev, ([0, 0, 0, 0], port).into(), &s) {
                *w.lock().unwrap() = Some(e);
            }
            // Dropping the loan gives the radio back to this window.
        });
        self.rig.share = Some(Share { port, stop, why, thread });
    }

    /// Tests: stops sharing; the radio comes back.
    pub fn stop_sharing(&mut self) {
        if let Some(s) = self.rig.share.take() {
            s.stop.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn share_row(&mut self, ui: &mut egui::Ui) {
        if self.rig.share.as_ref().is_some_and(|s| s.thread.is_finished()) {
            let s = self.rig.share.take().unwrap();
            if let Some(e) = s.why.lock().unwrap().take() {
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
}
