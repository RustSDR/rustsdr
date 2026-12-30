//! Contour ShuttleXpress / ShuttlePRO jog dial: the inner jog wheel tunes by the tuning step per
//! click, the outer shuttle ring tunes continuously (faster the further it is turned), and the
//! buttons run a few actions. Read from its USB HID input reports; desktop only, off until started.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

const VID: u16 = 0x0b33;
/// ShuttlePRO, ShuttleXpress, ShuttlePRO v2.
const IDS: &[(u16, u16)] = &[(VID, 0x0010), (VID, 0x0020), (VID, 0x0030)];
const XPRESS: u16 = 0x0020;
const ENDPOINT: u8 = 0x81;
const BUTTONS: usize = 5;

/// One input report: shuttle ring −7..7, jog counter (wraps at 256), button bits.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Report {
    pub shuttle: i8,
    pub jog: u8,
    pub buttons: u16,
}

/// The 5-byte report: shuttle, jog, unused, then the buttons as a little-endian bit field. The
/// ShuttleXpress's five buttons sit at bits 4–8; `xpress` moves them to bits 0–4 like the PRO's.
pub(crate) fn parse(b: &[u8], xpress: bool) -> Option<Report> {
    let b = b.get(..5)?;
    let buttons = u16::from_le_bytes([b[3], b[4]]);
    Some(Report { shuttle: (b[0] as i8).clamp(-7, 7), jog: b[1], buttons: if xpress { buttons >> 4 } else { buttons } })
}

/// From `prev` to `now`: jog clicks (signed, across the counter's wrap) and newly pressed buttons.
pub(crate) fn delta(prev: Report, now: Report) -> (i32, u16) {
    (now.jog.wrapping_sub(prev.jog) as i8 as i32, now.buttons & !prev.buttons)
}

/// Shuttle ring position → tuning steps per second, doubling per position (1, 2, 4 … 64).
pub(crate) fn shuttle_rate(pos: i8) -> f64 {
    if pos == 0 { 0.0 } else { f64::from(pos.signum()) * f64::from(1u32 << (pos.unsigned_abs() - 1)) }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub(crate) enum Action {
    #[default]
    Nothing,
    Mute,
    Pause,
    ZoomIn,
    ZoomOut,
    StartStop,
}

const ACTIONS: &[(Action, &str)] = &[
    (Action::Nothing, "Nothing"),
    (Action::Mute, "Mute / unmute"),
    (Action::Pause, "Pause the display"),
    (Action::ZoomIn, "Zoom in"),
    (Action::ZoomOut, "Zoom out"),
    (Action::StartStop, "Start / stop the radio"),
];

/// shortcut: only the first 5 buttons are mappable (all of the ShuttleXpress, a third of the ShuttlePRO); add rows if PRO users ask.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct JogPrefs {
    pub buttons: [Action; BUTTONS],
}

pub(crate) struct Jog {
    rx: Receiver<Result<Report, String>>,
    stop: Arc<AtomicBool>,
    last: Option<Report>,
    /// Fractional shuttle steps not tuned yet.
    acc: f64,
    pub(crate) status: Result<String, String>,
}

impl Jog {
    fn start(ctx: egui::Context) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        std::thread::spawn(move || {
            let res = (|| {
                let d = sdr_usb::list(IDS).into_iter().next().ok_or("no Contour ShuttleXpress or ShuttlePRO is plugged in")?;
                let xpress = d.product_id() == XPRESS;
                // macOS and Windows keep HID devices for themselves: then this fails and says why.
                let usb = sdr_usb::open(&d)?;
                let mut ep = usb.interrupt_in(ENDPOINT)?;
                while !quit.load(Ordering::Relaxed) {
                    if let Some(r) = ep.read(std::time::Duration::from_millis(200))?.and_then(|b| parse(&b, xpress)) {
                        if tx.send(Ok(r)).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                }
                Ok::<(), String>(())
            })();
            if let Err(e) = res {
                _ = tx.send(Err(e));
                ctx.request_repaint();
            }
        });
        Self { rx, stop, last: None, acc: 0.0, status: Ok("Looking for the jog dial…".into()) }
    }
}

impl Drop for Jog {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl App {
    /// Per frame: tune and act on what the jog dial sent.
    pub(crate) fn jog_poll(&mut self, dt: f64) {
        let Some(j) = &mut self.jog else { return };
        let (mut steps, mut pressed) = (0, 0u16);
        for r in j.rx.try_iter() {
            match r {
                Ok(r) => {
                    if let Some(p) = j.last {
                        let (s, b) = delta(p, r);
                        steps += s;
                        pressed |= b;
                    }
                    j.last = Some(r);
                    j.status = Ok("Connected".into());
                }
                Err(e) => j.status = Err(e),
            }
        }
        let rate = shuttle_rate(j.last.map_or(0, |r| r.shuttle));
        if rate == 0.0 {
            j.acc = 0.0;
        } else {
            j.acc += rate * dt;
            let whole = j.acc.trunc();
            j.acc -= whole;
            steps += whole as i32;
            self.ctx.request_repaint();
        }
        if steps != 0 {
            self.tune_steps(f64::from(steps));
        }
        for (i, a) in self.prefs.jog.buttons.into_iter().enumerate() {
            if pressed & (1 << i) == 0 {
                continue;
            }
            match a {
                Action::Nothing => {}
                Action::Mute => self.toggle_mute(),
                Action::Pause => self.rig.paused = !self.rig.paused,
                Action::ZoomIn => self.zoom(0.5, None),
                Action::ZoomOut => self.zoom(2.0, None),
                Action::StartStop if self.rig.device.is_some() => self.set_running(!self.rig.running),
                Action::StartStop => {}
            }
        }
    }

    pub(crate) fn jog_settings(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Jog dial (Contour ShuttleXpress / ShuttlePRO)");
        ui.label(RichText::new("The jog wheel tunes the selected receiver one tuning step per click; the shuttle ring tunes continuously, faster the further you turn it.").small().color(theme::TEXT_DIM));
        let mut on = self.jog.is_some();
        if ui.checkbox(&mut on, "Use the jog dial").on_hover_text("Reads the dial over USB while this is on. On macOS and Windows the system may keep the dial for itself; then this says so and nothing else happens.").changed() {
            self.jog = on.then(|| Jog::start(self.ctx.clone()));
        }
        if let Some(j) = &self.jog {
            let (t, c) = match &j.status {
                Ok(s) => (s.clone(), theme::GOOD),
                Err(e) => (format!("Not working: {e}"), theme::BAD),
            };
            ui.label(RichText::new(t).small().color(c));
        }
        egui::Grid::new("jog_buttons").num_columns(2).show(ui, |ui| {
            for (i, a) in self.prefs.jog.buttons.iter_mut().enumerate() {
                ui.label(format!("Button {}", i + 1));
                let name = ACTIONS.iter().find(|x| x.0 == *a).map_or("", |x| x.1);
                egui::ComboBox::from_id_salt(("jog_button", i)).selected_text(name).show_ui(ui, |ui| {
                    for (v, l) in ACTIONS {
                        ui.selectable_value(a, *v, *l);
                    }
                });
                ui.end_row();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_parse() {
        assert_eq!(parse(&[0xF9, 10, 0, 0x10, 0x00], true), Some(Report { shuttle: -7, jog: 10, buttons: 1 }));
        assert_eq!(parse(&[3, 0, 0, 0x00, 0x01], true).unwrap().buttons, 1 << 4);
        assert_eq!(parse(&[0, 0, 0, 0x01, 0x40], false).unwrap().buttons, 0x4001);
        assert_eq!(parse(&[0x7F, 0, 0, 0, 0], false).unwrap().shuttle, 7);
        assert_eq!(parse(&[0, 0, 0, 0], false), None);
    }

    #[test]
    fn jog_counts_across_the_wrap_and_buttons_on_press() {
        let r = |jog, buttons| Report { shuttle: 0, jog, buttons };
        assert_eq!(delta(r(254, 0), r(2, 0b01)), (4, 0b01));
        assert_eq!(delta(r(2, 0b01), r(250, 0b11)), (-8, 0b10));
        assert_eq!(delta(r(5, 0b11), r(5, 0b01)), (0, 0));
    }

    #[test]
    fn shuttle_rate_doubles_per_position() {
        assert_eq!(shuttle_rate(0), 0.0);
        assert_eq!(shuttle_rate(1), 1.0);
        assert_eq!(shuttle_rate(-3), -4.0);
        assert_eq!(shuttle_rate(7), 64.0);
    }
}
