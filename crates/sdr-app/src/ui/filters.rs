//! Filters shared by the Survey's overviews (the room report and the band monitor's log by
//! channel): strongest at least, continuous or bursty, only new, signals hidden as known, and
//! pinned signals that always show first. Known and pinned frequencies are kept in the settings.

use eframe::egui;

#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub(crate) enum Duty {
    #[default]
    All,
    Continuous,
    Bursty,
}

#[derive(Default)]
pub(crate) struct Filters {
    /// Strongest at least this many dB.
    pub min_db: Option<f32>,
    pub duty: Duty,
    /// Only new: the Unix time it was ticked (the log counts channels first heard after it).
    pub new_since: Option<f64>,
    /// Signals hidden as known show anyway.
    pub show_known: bool,
}

/// `hz` is within `half` Hz of one of `list`.
pub(crate) fn near(list: &[f64], hz: f64, half: f64) -> bool {
    list.iter().any(|k| (k - hz).abs() <= half)
}

/// A log channel is continuous when it was on air at least half the time between first and last
/// heard, over 10 s or more; else bursty.
pub(crate) fn log_continuous(airtime: f64, first_s: f64, last_s: f64) -> bool {
    let span = last_s - first_s;
    span >= 10.0 && airtime >= 0.5 * span
}

/// A room-sweep signal is continuous when seen in at least 80 % of its band's passes (two or more).
pub(crate) fn sweep_continuous(passes: u32, band_passes: u32) -> bool {
    band_passes >= 2 && passes * 5 >= band_passes * 4
}

impl Filters {
    /// Whether a signal shows: strong enough, of the chosen kind, new when only new ones are
    /// wanted, and not known (unless known ones show). Pinned signals skip this.
    pub(crate) fn pass(&self, db: f32, continuous: bool, new: bool, known: bool) -> bool {
        let duty = match self.duty {
            Duty::All => true,
            Duty::Continuous => continuous,
            Duty::Bursty => !continuous,
        };
        self.min_db.is_none_or(|m| db >= m) && duty && (self.new_since.is_none() || new) && (self.show_known || !known)
    }

    /// The filter bar, with how many signals are (known, pinned). `db_default` and `db_tip` fit the
    /// view's levels (absolute or above the noise); `new_tip` says what new means there. Returns
    /// (forget known, unpin all) clicks.
    pub(crate) fn bar(&mut self, ui: &mut egui::Ui, now: f64, (known, pinned): (usize, usize), db_default: f32, db_tip: &str, new_tip: &str) -> (bool, bool) {
        let (mut forget, mut unpin) = (false, false);
        ui.horizontal_wrapped(|ui| {
            let mut on = self.min_db.is_some();
            if ui.checkbox(&mut on, "Strongest at least").on_hover_text(db_tip).changed() {
                self.min_db = on.then_some(db_default);
            }
            if let Some(db) = &mut self.min_db {
                ui.add(egui::DragValue::new(db).range(-150.0..=100.0).speed(0.5).suffix(" dB"));
            }
            egui::ComboBox::from_id_salt(ui.scope_id().with("duty"))
                .selected_text(match self.duty {
                    Duty::All => "Continuous and bursty",
                    Duty::Continuous => "Continuous only",
                    Duty::Bursty => "Bursty only",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.duty, Duty::All, "Continuous and bursty");
                    ui.selectable_value(&mut self.duty, Duty::Continuous, "Continuous only")
                        .on_hover_text("Signals on air most of the time: a carrier, a beacon, a video link, a bug that sends all the time");
                    ui.selectable_value(&mut self.duty, Duty::Bursty, "Bursty only")
                        .on_hover_text("Signals that come and go: speech, sensors, a bug that sends only when it hears sound");
                });
            let mut new = self.new_since.is_some();
            if ui.checkbox(&mut new, "Only new").on_hover_text(new_tip).changed() {
                self.new_since = new.then_some(now);
            }
            if known > 0 {
                ui.checkbox(&mut self.show_known, format!("Show {known} known")).on_hover_text("Signals you hid as known");
                forget = ui.small_button("Forget known").on_hover_text("Show every signal you hid as known again").clicked();
            }
            if pinned > 0 {
                unpin = ui.small_button(format!("Unpin {pinned}")).on_hover_text("Take every pinned signal off the top of the list").clicked();
            }
        });
        (forget, unpin)
    }
}

/// Adds `hz` to `list`, or takes it (and anything within `half` Hz) off when it is there.
pub(crate) fn toggle(list: &mut Vec<f64>, hz: f64, half: f64) {
    if near(list, hz, half) {
        list.retain(|k| (k - hz).abs() > half);
    } else {
        list.push(hz);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_pass() {
        let mut f = Filters::default();
        assert!(f.pass(-80.0, false, false, false));
        assert!(!f.pass(-80.0, false, false, true), "known hidden");
        f.show_known = true;
        assert!(f.pass(-80.0, false, false, true));
        f.min_db = Some(-60.0);
        assert!(!f.pass(-80.0, true, true, false) && f.pass(-50.0, true, true, false));
        f.duty = Duty::Continuous;
        assert!(!f.pass(-50.0, false, true, false) && f.pass(-50.0, true, true, false));
        f.duty = Duty::Bursty;
        assert!(f.pass(-50.0, false, true, false) && !f.pass(-50.0, true, true, false));
        f.new_since = Some(1.0);
        assert!(!f.pass(-50.0, false, false, false) && f.pass(-50.0, false, true, false));
    }

    #[test]
    fn continuous_or_bursty() {
        assert!(log_continuous(55.0, 0.0, 100.0));
        assert!(!log_continuous(20.0, 0.0, 100.0));
        assert!(!log_continuous(3.0, 0.0, 3.0), "too short to tell");
        assert!(sweep_continuous(4, 5) && sweep_continuous(20, 20));
        assert!(!sweep_continuous(3, 5) && !sweep_continuous(1, 1));
    }

    #[test]
    fn pin_toggle() {
        let mut l = vec![100e6];
        toggle(&mut l, 433.92e6, 6.25e3);
        assert_eq!(l, [100e6, 433.92e6]);
        toggle(&mut l, 433.921e6, 6.25e3);
        assert_eq!(l, [100e6]);
        assert!(near(&l, 100.005e6, 6.25e3) && !near(&l, 100.01e6, 6.25e3));
    }
}
