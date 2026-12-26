//! Large frequency readout. Every digit is a control: scroll over it to step it, or click it and
//! type: a digit key sets it, ⬆/⬇ step it up or down, ⬅/➡ or Enter/Backspace move to the next
//! digit right or left, Esc ends. A pasted frequency without a unit asks for one.
//! Leading zeros are dimmed. Typing a number (anywhere, when no other
//! field has focus), Enter/F2, or clicking "Hz" opens an entry box: "433.92", "7074k", "1.09G".

use super::theme;
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Rect, Sense, Stroke, Vec2};

const DIGITS: usize = 10; // up to 9.999.999.999 Hz

/// A typed or pasted frequency: the number, and its unit's multiplier when it has one (Hz, k, M, G).
/// One "," or "." is the decimal point; several group thousands ("0.434.550.340").
fn split_freq(s: &str) -> Option<(f64, Option<f64>)> {
    let t = s.trim().replace([' ', '_', '\u{a0}'], "");
    let t = if t.matches(['.', ',']).count() > 1 { t.replace(['.', ','], "") } else { t.replace(',', ".") };
    let hz = t.to_ascii_lowercase().ends_with("hz");
    let t = if hz { &t[..t.len() - 2] } else { &t[..] };
    let (num, mult) = match t.chars().last()? {
        'k' | 'K' => (&t[..t.len() - 1], Some(1e3)),
        'm' | 'M' => (&t[..t.len() - 1], Some(1e6)),
        'g' | 'G' => (&t[..t.len() - 1], Some(1e9)),
        _ => (t, hz.then_some(1.0)),
    };
    let v: f64 = num.parse().ok().filter(|v: &f64| v.is_finite() && *v >= 0.0)?;
    Some((v, mult))
}

/// Parses typed frequencies. Units k/M/G (Hz optional); a bare number below 10 000 means MHz.
pub fn parse_freq(s: &str) -> Option<f64> {
    let (v, mult) = split_freq(s)?;
    Some(match mult {
        Some(m) => v * m,
        None if v < 10_000.0 => v * 1e6,
        None => v,
    })
}

/// Draws the readout; returns a new frequency if the user changed it.
pub fn frequency_display(ui: &mut egui::Ui, hz: f64, color: Color32, enabled: bool) -> Option<f64> {
    let font = FontId::monospace(30.0);
    let digit_w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
    let sep_w = digit_w * 0.45;
    let height = 40.0;
    let width = DIGITS as f32 * digit_w + 3.0 * sep_w;

    // Pasted: with a unit it tunes at once, without one it asks which.
    let paste_id = egui::Id::unique("freq_paste");
    if enabled && ui.memory(|m| m.focused().is_none()) {
        let pasted = ui.input(|i| i.events.iter().find_map(|e| if let egui::Event::Paste(t) = e { Some(t.clone()) } else { None }));
        match pasted.as_deref().and_then(split_freq) {
            Some((v, Some(m))) => return Some((v * m).clamp(0.0, 9_999_999_999.0)),
            Some((v, None)) => {
                ui.data_mut(|d| d.insert_temp(paste_id, (v, pasted.unwrap_or_default().trim().to_string())));
            }
            None => {}
        }
    }
    if let Some((v, shown)) = ui.data(|d| d.get_temp::<(f64, String)>(paste_id)) {
        let mut pick = None;
        ui.allocate_ui(Vec2::new(width, height), |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(format!("{shown} in"));
                for (name, m) in [("Hz", 1.0), ("kHz", 1e3), ("MHz", 1e6), ("GHz", 1e9)] {
                    if ui.button(name).clicked() {
                        pick = Some(m);
                    }
                }
            })
        });
        if pick.is_some() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            ui.data_mut(|d| d.remove::<(f64, String)>(paste_id));
        }
        return pick.map(|m| (v * m).clamp(0.0, 9_999_999_999.0));
    }

    // Typed entry.
    let entry_id = egui::Id::unique("freq_entry");
    let mut entry: Option<String> = ui.data(|d| d.get_temp(entry_id));
    // The digit clicked for typing (0 = leftmost), if any.
    let sel_id = egui::Id::unique("freq_digit_selected");
    let mut sel: Option<usize> = ui.data(|d| d.get_temp(sel_id)).filter(|_| enabled);
    if enabled && sel.is_none() && entry.is_none() && ui.memory(|m| m.focused().is_none()) {
        let (typed, open) = ui.input(|i| {
            let typed: String = i
                .events
                .iter()
                .filter_map(|e| {
                    if let egui::Event::Text(t) = e {
                        Some(t.as_str())
                    } else {
                        None
                    }
                })
                .collect();
            (
                typed,
                i.key_pressed(egui::Key::F2) || i.key_pressed(egui::Key::Enter),
            )
        });
        if typed
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '.')
        {
            entry = Some(typed);
        } else if open {
            entry = Some(String::new());
        }
    }
    if let Some(mut text) = entry {
        let edit_id = egui::Id::unique("freq_entry_edit");
        let out = egui::TextEdit::singleline(&mut text)
            .id(edit_id)
            .font(FontId::monospace(26.0))
            .hint_text("e.g. 433.92 or 7074k")
            .desired_width(width)
            .min_size(Vec2::new(width, height))
            .show(ui);
        let resp = out.response.response.clone();
        if !resp.has_focus() && !resp.lost_focus() {
            resp.request_focus();
            let mut state = out.state;
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(text.chars().count()),
                )));
            state.store(ui.ctx(), edit_id);
        }
        let resp = resp.on_hover_text("Type a frequency and press Enter: 433.92 (MHz), 7074k, 1.09G or 145500000 (Hz). Esc cancels.");
        let (enter, esc) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });
        let mut result = None;
        if enter || resp.lost_focus() {
            if let Some(f) = parse_freq(&text).filter(|_| !esc) {
                result = Some(f.clamp(0.0, 9_999_999_999.0));
            }
            ui.data_mut(|d| d.remove::<String>(entry_id));
        } else if esc {
            ui.data_mut(|d| d.remove::<String>(entry_id));
        } else {
            ui.data_mut(|d| d.insert_temp(entry_id, text));
        }
        return result;
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter_at(rect.expand(2.0));

    let value = hz.round().max(0.0) as u64;
    let text: Vec<u8> = format!("{value:0DIGITS$}").into_bytes();
    let first_significant = text.iter().position(|&c| c != b'0').unwrap_or(DIGITS - 1);
    let mut new = None;
    if let Some(i) = sel
        && ui.memory(|m| m.focused().is_none())
    {
        let (typed, enter, back, esc, up, down, left, right) = ui.input(|inp| {
            let typed = inp.events.iter().find_map(|e| match e {
                egui::Event::Text(t) => t.chars().find(char::is_ascii_digit),
                _ => None,
            });
            (
                typed,
                inp.key_pressed(egui::Key::Enter),
                inp.key_pressed(egui::Key::Backspace),
                inp.key_pressed(egui::Key::Escape),
                inp.key_pressed(egui::Key::ArrowUp),
                inp.key_pressed(egui::Key::ArrowDown),
                inp.key_pressed(egui::Key::ArrowLeft),
                inp.key_pressed(egui::Key::ArrowRight),
            )
        });
        if up || down {
            // Step by this digit's place, carrying into the digits to its left like the scroll wheel.
            let step = 10f64.powi((DIGITS - 1 - i) as i32);
            new = Some((hz + if up { step } else { -step }).max(0.0));
        }
        if let Some(d) = typed {
            let mut t = text.clone();
            t[i] = d as u8;
            new = std::str::from_utf8(&t).ok().and_then(|s| s.parse::<u64>().ok()).map(|v| v as f64);
        }
        sel = if esc {
            None
        } else if enter || right {
            Some((i + 1).min(DIGITS - 1))
        } else if back || left {
            Some(i.saturating_sub(1))
        } else {
            sel
        };
    }
    let mut clicked_digit = false;
    let mut x = rect.left();
    for (i, &c) in text.iter().enumerate() {
        let place = DIGITS - 1 - i; // 10^place
        let r = Rect::from_min_size(egui::pos2(x, rect.top()), Vec2::new(digit_w, height));
        let id = ui.scope_id().with(("freq_digit", i));
        let resp = ui.interact(
            r,
            id,
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let step = 10f64.powi(place as i32);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("Frequency digit, {}", crate::app::fmt_hz(step))));
        let resp = if enabled {
            resp.on_hover_text(format!(
                "Scroll here to change the frequency by {}. Click to type this digit or step it with ⬆/⬇: ⬅/➡ move to the next one, Esc stops. Paste a frequency to tune there.",
                crate::app::fmt_hz(step)
            ))
        } else {
            resp
        };
        if sel == Some(i) {
            painter.rect_filled(r, 0.0, theme::ACCENT.linear_multiply(0.35));
            painter.line_segment([r.left_bottom() + Vec2::new(2.0, -2.0), r.right_bottom() + Vec2::new(-2.0, -2.0)], Stroke::new(2.0, theme::ACCENT));
        }
        if enabled && resp.clicked() {
            sel = Some(i);
            clicked_digit = true;
        }
        if enabled && resp.hovered() {
            if sel != Some(i) {
                painter.rect_filled(r, 0.0, theme::HOVER);
            }
            // One step per wheel notch / trackpad gesture event, not per pixel.
            let scroll: f32 = ui.input(|i| {
                i.raw
                    .events
                    .iter()
                    .map(|e| {
                        if let egui::Event::MouseWheel { delta, .. } = e {
                            delta.y.signum()
                        } else {
                            0.0
                        }
                    })
                    .sum()
            });
            if scroll != 0.0 {
                new = Some(hz + step * scroll.signum() as f64);
            }
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let col = if i < first_significant {
            *theme::TEXT_FAINT
        } else {
            color
        };
        painter.text(
            r.center(),
            Align2::CENTER_CENTER,
            c as char,
            font.clone(),
            col,
        );
        x += digit_w;
        if place.is_multiple_of(3) && place != 0 {
            let dot_col = if i < first_significant {
                theme::TEXT_FAINT
            } else {
                theme::TEXT_DIM
            };
            painter.circle_filled(
                egui::pos2(x + sep_w / 2.0, rect.bottom() - 9.0),
                1.8,
                dot_col,
            );
            x += sep_w;
        }
    }
    if enabled {
        painter.line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0, theme::BORDER),
        );
    }
    // A click anywhere else ends digit typing.
    if !clicked_digit && ui.input(|i| i.pointer.any_pressed()) && !ui.rect_contains_pointer(rect) {
        sel = None;
    }
    ui.data_mut(|d| match sel {
        Some(i) => {
            d.insert_temp(sel_id, i);
        }
        None => d.remove::<usize>(sel_id),
    });
    new.map(|f: f64| f.clamp(0.0, 9_999_999_999.0))
}

/// Opens the typed-entry box (for a click on the unit label).
/// True while a digit is selected for typing: ⬆/⬇ then step it instead of zooming.
pub fn digit_selected(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<usize>(egui::Id::unique("freq_digit_selected")).is_some())
}

pub fn open_entry(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("freq_entry"), String::new()));
}

#[cfg(test)]
mod tests {
    use super::parse_freq;

    #[test]
    fn typed_frequencies() {
        assert_eq!(parse_freq("433.92"), Some(433_920_000.0));
        assert_eq!(parse_freq("7074k"), Some(7_074_000.0));
        assert_eq!(parse_freq("1.09G"), Some(1_090_000_000.0));
        assert_eq!(parse_freq("145500000"), Some(145_500_000.0));
        assert_eq!(parse_freq("100,8 MHz"), Some(100_800_000.0));
        assert_eq!(parse_freq("abc"), None);
        assert_eq!(parse_freq("434.550.340 Hz"), Some(434_550_340.0));
        assert_eq!(parse_freq("7074 kHz"), Some(7_074_000.0));
        // Pasted without a unit: the user is asked which.
        assert_eq!(super::split_freq("434,6375"), Some((434.6375, None)));
        assert_eq!(super::split_freq("0.434.550.340"), Some((434_550_340.0, None)));
        assert_eq!(super::split_freq("145500 Hz"), Some((145_500.0, Some(1.0))));
    }
}
