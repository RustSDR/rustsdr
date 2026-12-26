//! Who is using the radio. Decoders, monitors, scans, calibration, radar and satellite following
//! each retune, hop or borrow the one radio, or take over the listening receiver, so one runs at a
//! time: starting one stops the others and says which (`claim_radio`), and the status bar names
//! what is running with a Stop button. Worked out from each tool's own state every time, so it can
//! never disagree with it.
//!
//! The first tool to take an idle radio keeps how it was (centre, sample rate, the listening
//! receiver's frequency, mode, filter and volume); when the last one lets go, all of it comes back.
//! Picking a channel or a found signal yourself means "stay here": nothing is put back then.

use crate::app::App;
use sdr_ch_radio::Mode;
use std::sync::atomic::Ordering::Relaxed;

/// The radio before a tool took it.
pub(crate) struct Before {
    centre_hz: f64,
    rate: f64,
    /// The selected receiver: id, offset from the centre, settings.
    receiver: Option<(u32, f64, sdr_ch_radio::Settings)>,
}

impl App {
    /// What is using the radio now: (key, name). A decoder's own scans share its key.
    pub(crate) fn radio_users(&self) -> Vec<(&'static str, String)> {
        let mut u: Vec<(&'static str, String)> = Vec::new();
        if let Some(id) = self.rig.dec.running {
            u.push((id, super::decoders::title(id).to_string()));
        }
        let d = &self.rig.dec;
        for (key, name, on) in [
            ("dab", "DAB scan", d.dab_scan.scan_stop().is_some()),
            ("gsm", "Cell scan", d.cells.scan_stop().is_some()),
            ("dvbt", "DVB-T scan", d.dvbt.scan_stop().is_some()),
            ("atv", "FPV scan", d.fpv.scan_stop().is_some()),
            ("digital", "Digital voice survey", d.dvscan.survey_stop().is_some()),
            #[cfg(not(target_arch = "wasm32"))]
            ("radar", "Passive radar", self.radar.busy()),
        ] {
            if on {
                u.push((key, name.into()));
            }
        }
        for (&key, s) in &d.scans {
            if s.scan_stop().is_some() {
                u.push((key, if key == "fm" { "FM station scan".into() } else { format!("{} band scan", super::decoders::title(key)) }));
            }
        }
        for (key, name, on) in [
            ("adsb", "Aircraft (ADS-B)", self.rig.adsb.is_some() || self.rig.adsb_pending),
            ("cw", "Morse (CW)", self.rig.channels.iter().any(|c| c.settings.mode == Mode::Cw)),
            ("monitor", "Band monitor", self.rig.sweep.watching() || self.activity_running() || self.hunt_listening()),
            ("sweep", "Room sweep", self.rig.sweep.sweeping()),
            ("chanscan", "Channel scan", self.channels.scan.is_some()),
            ("calibrate", "Calibration", self.rig.calibrate.measuring()),
            ("sat", "Satellite Doppler follow", self.space.follow.is_some()),
            ("satfix", "Satellite Doppler measurement", self.position.sat.measuring()),
            ("vna", "Antenna analyser", self.vna.radio_busy()),
        ] {
            if on {
                u.push((key, name.into()));
            }
        }
        u
    }

    fn stop_radio_user(&mut self, key: &str) {
        match key {
            "adsb" => self.stop_adsb(),
            "cw" => self.toggle_cw(true),
            "monitor" | "sweep" => self.stop_monitors(),
            "chanscan" => self.channels.scan = None,
            "calibrate" => self.rig.calibrate.cancel(),
            "sat" => self.space.follow = None,
            "satfix" => self.satfix_stop(),
            "vna" => self.vna.stop_radio(),
            #[cfg(not(target_arch = "wasm32"))]
            "radar" => self.radar_stop(),
            _ => {
                if self.rig.dec.running == Some(key) {
                    self.stop_decoder();
                }
                let d = &self.rig.dec;
                let scans = [("dab", d.dab_scan.scan_stop()), ("gsm", d.cells.scan_stop()), ("dvbt", d.dvbt.scan_stop()), ("atv", d.fpv.scan_stop()), ("digital", d.dvscan.survey_stop())];
                for (_, stop) in scans.into_iter().filter(|(k, _)| *k == key) {
                    stop.inspect(|s| s.store(true, Relaxed));
                }
                if let Some(s) = d.scans.get(key).and_then(super::scan::BandScan::scan_stop) {
                    s.store(true, Relaxed);
                }
            }
        }
    }

    /// `key` is about to retune or borrow the radio: stops every user it cannot run beside, and
    /// says which.
    pub(crate) fn claim_radio(&mut self, key: &'static str) {
        if self.rig.radio_before.is_none() && self.radio_users().is_empty() {
            let receiver = self.selected_channel().map(|c| (c.id, c.offset_hz, c.settings.clone()));
            self.rig.radio_before = Some(Before { centre_hz: self.rig.center_hz, rate: self.rig.rate, receiver });
        }
        let others: Vec<_> = self.radio_users().into_iter().filter(|(k, _)| !beside(k, key)).collect();
        if others.is_empty() {
            return;
        }
        for (k, _) in &others {
            self.stop_radio_user(k);
        }
        let names: Vec<&str> = others.iter().map(|o| o.1.as_str()).collect();
        self.toast(format!("Stopped {}: the radio does one thing at a time", names.join(", ")), false);
    }

    /// You tuned somewhere yourself while a tool ran: stay there when it stops.
    pub(crate) fn keep_radio_here(&mut self) {
        self.rig.radio_before = None;
    }

    /// Every frame: once nothing uses the radio any more, put it back as it was.
    pub(crate) fn radio_use_poll(&mut self) {
        if self.rig.radio_before.is_none() || !self.radio_users().is_empty() {
            return;
        }
        let Some(b) = self.rig.radio_before.take() else { return };
        if b.rate != self.rig.rate {
            self.rig.engine.send(sdr_core::Command::SetSampleRate { hz: b.rate });
            self.rig.rate = b.rate; // now, so the offset below is not clamped to the tool's rate
        }
        if b.centre_hz != self.rig.center_hz {
            self.rig.engine.send(sdr_core::Command::SetFrequency { hz: b.centre_hz });
        }
        if let Some((id, offset, s)) = b.receiver.filter(|r| self.rig.channels.iter().any(|c| c.id == r.0)) {
            self.send_settings(id, s);
            self.set_offset(id, offset);
        }
    }

    /// Stops everything using the radio.
    pub(crate) fn stop_radio_users(&mut self) {
        for (k, _) in self.radio_users() {
            self.stop_radio_user(k);
        }
    }

    /// Top bar: what has the radio (click it to go to its page) and a Stop button. Switching jobs
    /// never stops it; only this does.
    pub(crate) fn radio_use_status(&mut self, ui: &mut egui::Ui) {
        let users = self.radio_users();
        let Some(&(first, _)) = users.first() else { return };
        let names: Vec<&str> = users.iter().map(|u| u.1.as_str()).collect();
        let label = egui::RichText::new(format!("Radio: {}", names.join(", "))).size(13.0).color(super::theme::ACCENT);
        if ui
            .add(egui::Button::new(label).frame(false))
            .on_hover_text("What is using the radio now. Click to go to its page. One thing at a time: starting another stops this one.")
            .clicked()
        {
            self.go_to(match first {
                k if super::decoders::def(k).is_some() => "decoded",
                "monitor" | "sweep" => "sweep",
                "sat" => "aircraft",
                "satfix" => "position",
                k => k,
            });
        }
        let stop = ui.small_button("■  Stop").on_hover_text("Stop everything that is retuning or borrowing the radio");
        if super::theme::named(stop, "Stop radio use").clicked() {
            self.stop_decoders();
        }
    }
}

/// Two users that can share the radio: the same tool, or satellite following (it only nudges the
/// frequency for Doppler) with a decoder on the downlink (weather pictures, APRS, SSTV).
fn beside(a: &str, b: &str) -> bool {
    let decoder = |k| super::decoders::def(k).is_some();
    a == b || (a == "sat" && decoder(b)) || (b == "sat" && decoder(a))
}

#[cfg(test)]
mod tests {
    #[test]
    fn what_can_share_the_radio() {
        use super::beside;
        assert!(beside("gnss", "gnss"));
        assert!(beside("sat", "wxsat") && beside("aprs", "sat"));
        assert!(!beside("gnss", "adsb") && !beside("sat", "monitor") && !beside("dab", "gnss"));
    }
}
