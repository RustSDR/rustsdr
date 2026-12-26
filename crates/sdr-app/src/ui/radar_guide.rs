//! Radar › How to read it: drawn pictures of where echoes come from, what the speed waterfall shows
//! and what the radar leaves out, and a plain guess at what a mover is.

use super::theme;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2};

/// What moves with an echo path changing at `path_kmh`: the thing itself moves at least half that.
pub(crate) fn what_moves(path_kmh: f64) -> &'static str {
    match path_kmh {
        k if k < 40.0 => "a person, a cyclist, or trees and wires in the wind",
        k if k < 300.0 => "a car, a train or a boat",
        k if k < 2000.0 => "an aircraft",
        _ => "faster than any aircraft: interference rather than a real thing",
    }
}

fn picture(ui: &mut egui::Ui, h: f32) -> (Rect, egui::Painter) {
    let w = ui.available_width().min(720.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 6.0, theme::PANEL);
    (rect, p)
}

fn label(p: &egui::Painter, at: Pos2, anchor: Align2, text: &str, colour: Color32) {
    p.text(at, anchor, text, FontId::proportional(13.0), colour);
}

/// A dashed line from `a` to `b`.
fn dashed(p: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke) {
    let n = ((b - a).length() / 8.0).max(1.0) as usize;
    for i in (0..n).step_by(2) {
        let t0 = i as f32 / n as f32;
        let t1 = ((i + 1) as f32 / n as f32).min(1.0);
        p.line_segment([a + (b - a) * t0, a + (b - a) * t1], stroke);
    }
}

pub(crate) fn guide(ui: &mut egui::Ui, edge_kmh: Option<f64>) {
    let text = |ui: &mut egui::Ui, s: &str| {
        ui.add(egui::Label::new(RichText::new(s).color(theme::TEXT_DIM)).wrap());
        ui.add_space(8.0);
    };
    if theme::fold(ui, "1 · Where the echoes come from", "") {
    let (r, p) = picture(ui, 190.0);
    let station = pos2(r.left() + 70.0, r.bottom() - 40.0);
    let you = pos2(r.right() - 70.0, r.bottom() - 40.0);
    let thing = pos2(r.center().x + 40.0, r.top() + 45.0);
    // The station's mast, you, the thing.
    p.line_segment([station, station - vec2(0.0, 50.0)], Stroke::new(3.0, theme::TEXT));
    p.line_segment([station - vec2(14.0, 0.0), station - vec2(0.0, 50.0)], Stroke::new(2.0, theme::TEXT));
    p.line_segment([station + vec2(14.0, 0.0), station - vec2(0.0, 50.0)], Stroke::new(2.0, theme::TEXT));
    label(&p, station + vec2(0.0, 18.0), Align2::CENTER_CENTER, "FM / GSM station", *theme::TEXT);
    p.circle_filled(you, 9.0, theme::ACCENT);
    label(&p, you + vec2(0.0, 22.0), Align2::CENTER_CENTER, "you (your radio)", *theme::ACCENT);
    p.text(thing, Align2::CENTER_CENTER, "✈", FontId::proportional(26.0), *theme::WARN);
    label(&p, thing + vec2(0.0, -24.0), Align2::CENTER_CENTER, "something moving", *theme::WARN);
    // Direct signal, and the echo path.
    p.line_segment([station - vec2(0.0, 25.0), you], Stroke::new(4.0, theme::TEXT_FAINT));
    label(&p, pos2(r.center().x, you.y - 22.0), Align2::CENTER_CENTER, "the station itself: very strong, removed", *theme::TEXT_FAINT);
    dashed(&p, station - vec2(0.0, 50.0), thing, Stroke::new(2.0, theme::WARN));
    dashed(&p, thing, you, Stroke::new(2.0, theme::GOOD));
    label(&p, (thing + (you - thing) * 0.5) + vec2(16.0, -6.0), Align2::LEFT_CENTER, "faint echo", *theme::GOOD);
    text(
        ui,
        "Your radio hears the station directly and, about a million times weaker, its signal bouncing off things around you. The radar removes the direct signal and everything that stands still. What is left are echoes of things that move: when the path station ➡ thing ➡ you gets shorter, the echo's pitch rises a little (the Doppler effect, like a passing siren), and when it gets longer, it falls.",
    );
    }

    if theme::fold(ui, "2 · Reading the speed waterfall", "") {
    let (r, p) = picture(ui, 240.0);
    let plot = Rect::from_min_max(r.min + vec2(40.0, 28.0), r.max - vec2(40.0, 30.0));
    p.rect_filled(plot, 2.0, Color32::from_rgb(10, 14, 60));
    let mut seed = 7u32;
    for _ in 0..260 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let x = plot.left() + (seed % 1000) as f32 / 1000.0 * plot.width();
        let y = plot.top() + ((seed / 1000) % 1000) as f32 / 1000.0 * plot.height();
        p.circle_filled(pos2(x, y), 1.2, Color32::from_rgb(40, 60, 150));
    }
    let mid = plot.center().x;
    let x_at = |f: f32| mid + f * plot.width() / 2.0;
    p.line_segment([pos2(mid, plot.top()), pos2(mid, plot.bottom())], Stroke::new(1.5, theme::TEXT_FAINT));
    label(&p, pos2(mid, r.top() + 12.0), Align2::CENTER_CENTER, "standing still (removed)", *theme::TEXT_DIM);
    label(&p, pos2(plot.left(), r.top() + 12.0), Align2::LEFT_CENTER, "⬅ moving away", *theme::TEXT_DIM);
    label(&p, pos2(plot.right(), r.top() + 12.0), Align2::RIGHT_CENTER, "coming closer ➡", *theme::TEXT_DIM);
    label(&p, pos2(r.left() + 6.0, plot.top() + 8.0), Align2::LEFT_CENTER, "now", *theme::TEXT_DIM);
    label(&p, pos2(r.left() + 6.0, plot.bottom() - 8.0), Align2::LEFT_CENTER, "earlier", *theme::TEXT_DIM);
    // A mover: a plane that comes closer, passes, and flies away (a slanting, curving trace).
    let trace: Vec<Pos2> = (0..=40)
        .map(|i| {
            let t = i as f32 / 40.0;
            pos2(x_at(0.55 * (1.0 - 2.0 * t).tanh() * 1.2 - 0.12), plot.bottom() - t * plot.height())
        })
        .collect();
    p.add(egui::Shape::line(trace.clone(), Stroke::new(3.0, Color32::from_rgb(255, 200, 80))));
    label(&p, trace[8] + vec2(10.0, 0.0), Align2::LEFT_CENTER, "a mover: a slanting trace", *theme::WARN);
    // A steady line and a mirror pair.
    p.line_segment([pos2(x_at(0.78), plot.top()), pos2(x_at(0.78), plot.bottom())], Stroke::new(2.0, theme::BAD));
    label(&p, pos2(x_at(0.78) - 6.0, plot.bottom() - 14.0), Align2::RIGHT_CENTER, "steady line", *theme::BAD);
    for f in [-0.38f32, 0.38] {
        dashed(&p, pos2(x_at(f), plot.top()), pos2(x_at(f), plot.bottom()), Stroke::new(2.0, Color32::from_rgb(200, 120, 255)));
    }
    label(&p, pos2(x_at(-0.38) + 6.0, plot.top() + 40.0), Align2::LEFT_CENTER, "mirror pair", Color32::from_rgb(200, 120, 255));
    let edge = edge_kmh.map_or("the edge speed".to_string(), |k| format!("{k:.0} km/h"));
    label(&p, pos2(plot.right(), plot.bottom() + 14.0), Align2::RIGHT_CENTER, &format!("edge: {edge}"), *theme::TEXT_DIM);
    text(
        ui,
        "Across: speed. The middle is standing still; right of it things come closer, left of it they move away, and the further from the middle, the faster. Downwards: time, newest at the top. Background speckle is noise.",
    );
    egui::Grid::new("radar-guide-legend").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        let row = |ui: &mut egui::Ui, c: Color32, what: &str, means: &str| {
            ui.label(RichText::new(what).color(c).strong());
            ui.add(egui::Label::new(RichText::new(means).color(theme::TEXT_DIM)).wrap());
            ui.end_row();
        };
        row(ui, *theme::WARN, "Slanting trace", "Something moving: its speed changes as it goes (a plane coming closer slides towards the middle as it passes, then continues on the left). These are listed as movers.");
        row(ui, *theme::BAD, "Straight line", "The same speed for many seconds: interference, a spur in the radio or the station's own pattern. Left out.");
        row(ui, Color32::from_rgb(200, 120, 255), "Mirror pair", "The same speed both closer and away: the radio's own mirror image, from its I and Q paths being slightly unequal. RustSDR evens them out first, so this mostly disappears; a pair that stays at one speed is left out as a steady line.");
        row(ui, *theme::TEXT_DIM, "Lone dots", "Noise. Something only counts as a mover when it is seen in three pictures out of about four.");
        row(ui, *theme::TEXT_DIM, "At the edges", "The end of the speed range, where the filter folds signals in. Left out.");
    });
    ui.add_space(8.0);
    }

    if theme::fold(ui, "3 · What the speed means", "") {
    text(
        ui,
        "The speed shown is how fast the echo's path (station ➡ thing ➡ you) gets shorter or longer, not the thing's own speed. With the station behind you and the thing heading straight at you, the path changes twice as fast as the thing moves; sideways, less. So the thing moves at least half the speed shown.",
    );
    egui::Grid::new("radar-guide-speeds").num_columns(2).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
        for (k, range) in [(20.0, "under 40 km/h"), (150.0, "40–300 km/h"), (800.0, "300–2000 km/h"), (3000.0, "over 2000 km/h")] {
            ui.label(RichText::new(range).strong());
            ui.label(what_moves(k));
            ui.end_row();
        }
    });
    ui.add_space(8.0);
    }

    if theme::fold(ui, "4 · What one radio cannot tell", "") {
    text(
        ui,
        "With one radio the radar measures speed only: not how far away a thing is, nor in which direction. Two moving things at the same speed look like one. A coherent two-channel receiver (one antenna at the station, one at the sky) adds the distance of each echo; then the map shows distance upwards and green marks where aircraft from ADS-B should appear.",
    );
    ui.add_space(4.0);
    }
    let _ = Vec2::ZERO;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speeds_name_plausible_things() {
        assert!(what_moves(10.0).contains("person"));
        assert!(what_moves(120.0).contains("car"));
        assert!(what_moves(900.0).contains("aircraft"));
        assert!(what_moves(2510.0).contains("interference"));
    }
}
