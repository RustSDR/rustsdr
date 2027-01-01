//! ADS-B: starting the decoder on a radio, and the Map page: one kind of thing at a time (aircraft,
//! ships, stations, balloons, drones or satellites), its list beside the map.

use super::theme;
use crate::app::App;
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use sdr_ch_adsb::Aircraft;
use sdr_core::Command;
use walkers::{HttpOptions, HttpTiles, Map, MapMemory, lat_lon, sources::OpenStreetMap};

/// An aircraft as the window shows it.
pub(crate) struct Plane {
    pub a: Aircraft,
    /// App time (s) of the last update.
    pub seen: f64,
    pub trail: Vec<(f64, f64)>,
}

/// Where aircraft positions were received from: reports per cell of `HEAT_CELL` degrees.
#[derive(Default)]
pub(crate) struct Heat {
    cells: std::collections::HashMap<(i32, i32), u32>,
    max: u32,
}

const HEAT_CELL: f64 = 0.05;

impl Heat {
    pub(crate) fn add(&mut self, lat: f64, lon: f64) {
        let n = self.cells.entry(((lat / HEAT_CELL).floor() as i32, (lon / HEAT_CELL).floor() as i32)).or_default();
        *n += 1;
        self.max = self.max.max(*n);
    }

    /// Each cell's south-west and north-east corners and its weight, 0..1 on a log scale.
    pub(crate) fn cells(&self) -> impl Iterator<Item = ((f64, f64), (f64, f64), f32)> + '_ {
        let top = (1.0 + self.max as f32).ln();
        self.cells.iter().map(move |(&(a, b), &n)| {
            let sw = (a as f64 * HEAT_CELL, b as f64 * HEAT_CELL);
            (sw, (sw.0 + HEAT_CELL, sw.1 + HEAT_CELL), (1.0 + n as f32).ln() / top)
        })
    }
}

/// FIS-B graphics from UAT ground stations: radar blocks keyed by (product, block) and TFR and
/// airspace shapes keyed by (product, report number), each with the app time it last came.
#[derive(Default)]
pub(crate) struct FisbMap {
    blocks: std::collections::HashMap<(u64, u64), (serde_json::Value, f64)>,
    shapes: std::collections::HashMap<(u64, u64), (serde_json::Value, f64)>,
}

/// Graphics not sent again within this long are dropped (the decoder repeats an unchanged one
/// every ten minutes).
const FISB_KEEP_S: f64 = 25.0 * 60.0;

/// Radar levels 1–7, light green to magenta.
const RADAR: [Color32; 7] = [
    Color32::from_rgb(0, 110, 0),
    Color32::from_rgb(0, 170, 0),
    Color32::from_rgb(0, 230, 0),
    Color32::from_rgb(240, 230, 0),
    Color32::from_rgb(250, 150, 0),
    Color32::from_rgb(230, 0, 0),
    Color32::from_rgb(210, 0, 210),
];

impl FisbMap {
    /// A `fisb_graphic` event's radar block or shape.
    pub(crate) fn add(&mut self, p: &serde_json::Value, now: f64) {
        let id = p["product_id"].as_u64().unwrap_or(0);
        if let Some(b) = p["nexrad"]["block"].as_u64() {
            self.blocks.insert((id, b), (p["nexrad"].clone(), now));
        }
        if let Some(n) = p["shape"]["number"].as_u64() {
            self.shapes.insert((id, n), (p["shape"].clone(), now));
        }
        self.blocks.retain(|_, v| now - v.1 < FISB_KEEP_S);
        self.shapes.retain(|_, v| now - v.1 < FISB_KEEP_S);
    }

    fn is_empty(&self) -> bool {
        self.blocks.is_empty() && self.shapes.is_empty()
    }

    /// Radar cells as (north-west corner, south-east corner, colour), level 1 and up.
    fn cells(&self) -> impl Iterator<Item = ((f64, f64), (f64, f64), Color32)> + '_ {
        self.blocks.values().flat_map(|(b, _)| {
            let f = |k: &str| b[k].as_f64().unwrap_or(0.0);
            let (n, w, dh, dw) = (f("lat_n"), f("lon_w"), f("height") / 4.0, f("width") / 32.0);
            b["bins"].as_array().into_iter().flatten().enumerate().filter_map(move |(i, l)| {
                let l = l.as_u64().filter(|&l| (1..=7).contains(&l))?;
                let (la, lo) = (n - (i / 32) as f64 * dh, w + (i % 32) as f64 * dw);
                Some(((la, lo), (la - dh, lo + dw), RADAR[l as usize - 1]))
            })
        })
    }
}

/// An aircraft heard only on ACARS/VDL2/HFDL (no ADS-B match): its name, when last heard (app
/// time), how many messages and the latest few.
#[derive(Debug, PartialEq)]
pub(crate) struct AcarsOnly {
    pub name: String,
    pub seen: f64,
    pub count: usize,
    pub latest: Vec<String>,
}

/// ACARS messages in `logs` (newest first) from aircraft not in `planes` (ICAO address,
/// callsign), grouped by registration, else flight, else address.
// shortcut: a flight number given in IATA form (KL1234) does not match the ADS-B callsign
// (KLM1234); the same aircraft then shows twice. Match through an airline table if that bothers.
pub(crate) fn acars_only<'a>(logs: impl Iterator<Item = &'a (f64, String, serde_json::Value)>, planes: &[(&str, Option<&str>)]) -> Vec<AcarsOnly> {
    let mut out: Vec<(String, AcarsOnly)> = Vec::new();
    for (t, line, p) in logs.filter(|(_, _, p)| p["label"].is_string()) {
        let s = |k: &str| p[k].as_str().map(str::trim).filter(|v| !v.is_empty());
        let (icao, flight, reg) = (s("icao"), s("flight"), s("reg"));
        let known = planes.iter().any(|(i, c)| icao.is_some_and(|x| x.eq_ignore_ascii_case(i)) || flight.is_some_and(|f| c.is_some_and(|c| c.trim() == f)));
        let Some(key) = reg.or(flight).or(icao).filter(|_| !known) else { continue };
        match out.iter_mut().find(|(k, _)| k == key) {
            Some((_, a)) => {
                a.count += 1;
                if a.latest.len() < 3 {
                    a.latest.push(line.clone());
                }
            }
            None => {
                let name = [flight, reg].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                out.push((key.to_string(), AcarsOnly { name: if name.is_empty() { key.to_string() } else { name }, seen: *t, count: 1, latest: vec![line.clone()] }));
            }
        }
    }
    out.into_iter().map(|(_, a)| a).collect()
}

/// The downloaded layers on the map: airports (grey squares), METARs (dots in their flight
/// category's colour, the report under the pointer) and OpenSky aircraft (blue) that are not
/// already heard here (`local`: their ICAO addresses, lower case).
fn paint_layers(painter: &egui::Painter, pt: &dyn Fn(f64, f64) -> egui::Pos2, md: &crate::ui::mapdata::MapData, zoom: f64, hover: Option<egui::Pos2>, local: &[String]) {
    let Some((s, w, n, e)) = md.bounds else { return };
    // shortcut: a view across the date line (west > east) shows no layers; split the box if that matters.
    let inside = |la: f64, lo: f64| (s..=n).contains(&la) && (w..=e).contains(&lo);
    let font = egui::FontId::proportional(10.5);
    if md.show_airports {
        // Large airports always, medium from zoom 7, small from zoom 10.
        let min = if zoom >= 10.0 { 1 } else if zoom >= 7.0 { 2 } else { 3 };
        let mut near: Option<(&crate::ui::mapdata::Airport, f32)> = None;
        for a in md.airports.iter().filter(|a| a.size >= min && inside(a.lat, a.lon)).take(3000) {
            let p = pt(a.lat, a.lon);
            painter.rect_filled(egui::Rect::from_center_size(p, Vec2::splat(2.0 + 2.0 * a.size as f32)), 0.0, Color32::from_gray(70));
            if zoom >= 8.0 {
                painter.text(p + Vec2::new(6.0, 0.0), egui::Align2::LEFT_CENTER, &a.ident, font.clone(), Color32::from_gray(50));
            }
            let d = hover.map_or(f32::MAX, |h| h.distance(p));
            if d < 10.0 && near.is_none_or(|n| d < n.1) {
                near = Some((a, d));
            }
        }
        if let (Some((a, _)), Some(h)) = (near, hover) {
            let mut text = format!("{} ({})", a.name, a.ident);
            for (ty, mhz) in md.airport_freqs.get(&a.ident).into_iter().flatten() {
                text.push_str(&format!("\n{ty} {mhz:.3}"));
            }
            let g = painter.layout(text, font.clone(), Color32::BLACK, 320.0);
            let at = h + Vec2::new(12.0, 8.0);
            painter.rect_filled(egui::Rect::from_min_size(at, g.size()).expand(3.0), 0.0, Color32::from_white_alpha(230));
            painter.galley(at, g, Color32::BLACK);
        }
    }
    if md.show_metars {
        let mut near: Option<(&crate::ui::mapdata::Metar, f32)> = None;
        for m in md.metars.iter().filter(|m| inside(m.lat, m.lon)) {
            let p = pt(m.lat, m.lon);
            painter.circle(p, 6.0, crate::ui::mapdata::category_colour(&m.category), Stroke::new(1.0, Color32::BLACK));
            let d = hover.map_or(f32::MAX, |h| h.distance(p));
            if d < 10.0 && near.is_none_or(|n| d < n.1) {
                near = Some((m, d));
            }
        }
        if let (Some((m, _)), Some(h)) = (near, hover) {
            let g = painter.layout(m.raw.clone(), font.clone(), Color32::BLACK, 320.0);
            let at = h + Vec2::new(12.0, 8.0);
            painter.rect_filled(egui::Rect::from_min_size(at, g.size()).expand(3.0), 0.0, Color32::from_white_alpha(230));
            painter.galley(at, g, Color32::BLACK);
        }
    }
    for t in md.traffic.iter().filter(|t| inside(t.lat, t.lon) && !local.contains(&t.icao)) {
        let p = pt(t.lat, t.lon);
        let (sn, cs) = (t.track_deg.to_radians() as f32).sin_cos();
        let shape = [Vec2::new(0.0, -8.0), Vec2::new(5.0, 6.0), Vec2::new(-5.0, 6.0)].map(|v| egui::pos2(p.x + v.x * cs - v.y * sn, p.y + v.x * sn + v.y * cs)).to_vec();
        painter.add(egui::Shape::convex_polygon(shape, Color32::from_rgb(70, 140, 255), Stroke::new(1.0, Color32::BLACK)));
    }
}

/// OpenSky traffic labels, after your own aircraft's: each only where it overlaps no label drawn
/// before (`taken`), so a busy sky stays readable; the one under the pointer always shows.
fn paint_traffic_labels(painter: &egui::Painter, pt: &dyn Fn(f64, f64) -> egui::Pos2, md: &crate::ui::mapdata::MapData, hover: Option<egui::Pos2>, local: &[String], taken: &mut Vec<egui::Rect>) {
    let Some((s, w, n, e)) = md.bounds else { return };
    let font = egui::FontId::proportional(10.5);
    let colour = Color32::from_rgb(20, 50, 120);
    let mut near: Option<(egui::Pos2, String, f32)> = None;
    for t in md.traffic.iter().filter(|t| (s..=n).contains(&t.lat) && (w..=e).contains(&t.lon) && !local.contains(&t.icao)) {
        let p = pt(t.lat, t.lon);
        let label = format!("{}{}", t.callsign, t.altitude_ft.map(|a| format!(" {a:.0} ft")).unwrap_or_default());
        let d = hover.map_or(f32::MAX, |h| h.distance(p));
        let galley = painter.layout_no_wrap(label.clone(), font.clone(), colour);
        let at = egui::Rect::from_min_size(p + Vec2::new(8.0, -galley.size().y / 2.0), galley.size());
        if !taken.iter().any(|r| r.intersects(at)) {
            painter.galley(at.min, galley, colour);
            taken.push(at);
        }
        if d < 10.0 && near.as_ref().is_none_or(|n| d < n.2) {
            near = Some((p, label, d));
        }
    }
    if let Some((p, label, _)) = near {
        let galley = painter.layout_no_wrap(label, font, colour);
        let at = p + Vec2::new(8.0, -galley.size().y / 2.0);
        painter.rect_filled(egui::Rect::from_min_size(at, galley.size()).expand(2.0), 0.0, Color32::from_white_alpha(230));
        painter.galley(at, galley, colour);
    }
}

/// Ships from the online source (hollow, faint hulls pointing along their heading or course) that
/// are not already heard here (`local`: their MMSIs); the one under the pointer shows its name,
/// MMSI, speed and course.
fn paint_online_ships(painter: &egui::Painter, pt: &dyn Fn(f64, f64) -> egui::Pos2, md: &crate::ui::mapdata::MapData, hover: Option<egui::Pos2>, local: &[u32]) {
    let col = Color32::from_rgb(40, 110, 200);
    let mut near: Option<(&crate::ui::mapdata::OnlineShip, f32)> = None;
    for sh in md.online_ships.iter().filter(|s| !local.contains(&s.mmsi)) {
        let p = pt(sh.lat, sh.lon);
        if !painter.clip_rect().contains(p) {
            continue;
        }
        let (sn, cs) = (sh.heading_deg.or(sh.cog_deg).unwrap_or(0.0).to_radians() as f32).sin_cos();
        let hull = [Vec2::new(0.0, -7.0), Vec2::new(4.0, 5.0), Vec2::new(-4.0, 5.0), Vec2::new(0.0, -7.0)].map(|v| egui::pos2(p.x + v.x * cs - v.y * sn, p.y + v.x * sn + v.y * cs)).to_vec();
        painter.add(egui::Shape::line(hull, Stroke::new(1.5, col)));
        let d = hover.map_or(f32::MAX, |h| h.distance(p));
        if d < 10.0 && near.is_none_or(|n| d < n.1) {
            near = Some((sh, d));
        }
    }
    if let (Some((sh, _)), Some(h)) = (near, hover) {
        let v = md.vessels.get(&sh.mmsi).cloned().unwrap_or_default();
        let mut text = if v.name.is_empty() { format!("MMSI {:09}", sh.mmsi) } else { format!("{} · MMSI {:09}", v.name, sh.mmsi) };
        if !v.callsign.is_empty() {
            text.push_str(&format!(" · {}", v.callsign));
        }
        if let Some(t) = sdr_ch_ais::ship_type(v.ship_type) {
            text.push_str(&format!("\n{t}"));
        }
        let fmt = |x: Option<f64>, unit: &str| x.map_or("?".into(), |x| format!("{x:.1}{unit}"));
        text.push_str(&format!("\n{} kn · course {}", fmt(sh.sog_kn, ""), fmt(sh.cog_deg, "°")));
        if let Some(n) = sdr_ch_ais::nav_status(sh.nav_stat) {
            text.push_str(&format!(" · {n}"));
        }
        text.push_str("\nOnline (Digitraffic), not heard by your radio");
        let g = painter.layout(text, egui::FontId::proportional(10.5), Color32::BLACK, 320.0);
        let at = h + Vec2::new(12.0, 8.0);
        painter.rect_filled(egui::Rect::from_min_size(at, g.size()).expand(3.0), 0.0, Color32::from_white_alpha(230));
        painter.galley(at, g, Color32::BLACK);
    }
}

/// POTA, SOTA and WWFF activation spots (downloaded on request), drawn on every map kind as small
/// dots; the nearest to the pointer shows its callsign, frequency, mode and reference.
fn paint_spots(painter: &egui::Painter, pt: &dyn Fn(f64, f64) -> egui::Pos2, spots: &[crate::ui::mapdata::ActivationSpot], hover: Option<egui::Pos2>) {
    let font = egui::FontId::proportional(10.5);
    let mut near: Option<(&crate::ui::mapdata::ActivationSpot, f32)> = None;
    for sp in spots {
        let p = pt(sp.lat, sp.lon);
        if !painter.clip_rect().contains(p) {
            continue;
        }
        let col = match sp.program {
            "POTA" => Color32::from_rgb(40, 160, 90),
            "SOTA" => Color32::from_rgb(210, 130, 40),
            "Repeater" => Color32::from_rgb(150, 80, 200),
            _ => Color32::from_rgb(40, 150, 190),
        };
        painter.circle(p, 4.0, col, Stroke::new(1.0, Color32::BLACK));
        let d = hover.map_or(f32::MAX, |h| h.distance(p));
        if d < 10.0 && near.is_none_or(|n| d < n.1) {
            near = Some((sp, d));
        }
    }
    if let (Some((sp, _)), Some(h)) = (near, hover) {
        let freq = if sp.freq_mhz > 0.0 { format!(" · {:.4} MHz", sp.freq_mhz) } else { String::new() };
        let text = format!("{}{freq} {}\n{} — {} ({})", sp.call, sp.mode, sp.reference, sp.name, sp.program);
        let g = painter.layout(text, font, Color32::BLACK, 320.0);
        let at = h + Vec2::new(12.0, 8.0);
        painter.rect_filled(egui::Rect::from_min_size(at, g.size()).expand(3.0), 0.0, Color32::from_white_alpha(230));
        painter.galley(at, g, Color32::BLACK);
    }
}

/// GNSS interference cells coloured by level (green none, amber some, red much), with the counts of
/// the one under the pointer.
fn paint_gnss_cells(painter: &egui::Painter, pt: &dyn Fn(f64, f64) -> egui::Pos2, cells: &[sdr_session::gnss_cells::Cell], hover: Option<egui::Pos2>) {
    use sdr_session::gnss_cells::Level;
    let mut under = None;
    for c in cells {
        let (sw, ne) = c.corners();
        let r = egui::Rect::from_two_pos(pt(sw.0, sw.1), pt(ne.0, ne.1));
        if !painter.clip_rect().intersects(r) {
            continue;
        }
        let col = match c.level() {
            Level::None => Color32::from_rgb(60, 170, 90),
            Level::Some => Color32::from_rgb(230, 170, 40),
            Level::Much => Color32::from_rgb(225, 50, 40),
        };
        painter.rect_filled(r, 0.0, col.gamma_multiply(0.45));
        if hover.is_some_and(|h| r.contains(h)) {
            under = Some(c);
        }
    }
    if let (Some(c), Some(h)) = (under, hover) {
        let mut text = format!("GNSS interference: {} ({:.0} % degraded)", c.level().name(), c.share() * 100.0);
        for (i, what) in ["aircraft", "ships", "stations"].iter().enumerate() {
            if c.seen[i] > 0 {
                text += &format!("\n{} {what}, {} degraded", c.seen[i], c.bad[i]);
            }
        }
        let g = painter.layout(text, egui::FontId::proportional(10.5), Color32::BLACK, 320.0);
        let at = h + Vec2::new(12.0, 8.0);
        painter.rect_filled(egui::Rect::from_min_size(at, g.size()).expand(3.0), 0.0, Color32::from_white_alpha(230));
        painter.galley(at, g, Color32::BLACK);
    }
}

/// How long ago, in words: "12 s ago", "4 min ago", "2 h ago".
pub(super) fn ago(s: f64) -> String {
    match s.max(0.0) {
        s if s < 60.0 => format!("{:.0} s ago", s.floor()),
        s if s < 3600.0 => format!("{:.0} min ago", (s / 60.0).floor()),
        s => format!("{:.0} h ago", (s / 3600.0).floor()),
    }
}

/// A tracked object's state from the age of its last reception, with the colour its marker takes:
/// live while it is still being heard, coasting once reception lapses but the last position still
/// stands, then ended before it drops off the map.
pub(super) fn track_state(age: f64) -> (&'static str, Color32) {
    match age {
        a if a < 15.0 => ("live", Color32::from_rgb(255, 196, 61)),
        a if a < 60.0 => ("coasting", Color32::from_rgb(230, 168, 92)),
        _ => ("ended", Color32::from_gray(150)),
    }
}

/// What the Map shows: one kind of thing at a time, picked in its tabs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) enum MapKind {
    #[default]
    Aircraft,
    Ships,
    Stations,
    Balloons,
    Drones,
    Satellites,
}

/// An empty kind's text: title, one line, and its Start button (label, hover, journey).
struct Empty {
    title: &'static str,
    line: &'static str,
    start: Option<(&'static str, &'static str, crate::app::Journey)>,
}

impl MapKind {
    const ALL: [MapKind; 6] = [Self::Aircraft, Self::Ships, Self::Stations, Self::Balloons, Self::Drones, Self::Satellites];

    /// The kind a station's map symbol belongs to; `None` is your own GNSS fix, shown on every map
    /// but the satellites'.
    fn of_symbol(symbol: &str) -> Option<Self> {
        Some(match symbol {
            "gnss" => return None,
            "ship" | "stdc" | "beacon" => Self::Ships,
            "sonde" => Self::Balloons,
            "hfdl" => Self::Aircraft,
            "iridium" | "iridium_beam" => Self::Satellites,
            // APRS symbols, mesh nodes, WSPR beacons, TETRA and digital radios.
            _ => Self::Stations,
        })
    }

    /// The kind a decoder puts on the map.
    pub(crate) fn of_decoder(id: &str) -> Option<Self> {
        Some(match id {
            "adsb" | "uat" | "acars" | "hfdl" => Self::Aircraft,
            "ais" | "dsc" | "stdc" | "sarsat" => Self::Ships,
            "aprs" | "lora" | "wspr" | "tetra" | "digital" => Self::Stations,
            "sonde" => Self::Balloons,
            "remote_id" | "droneid" => Self::Drones,
            "wxsat" | "cubesat" | "iridium" => Self::Satellites,
            _ => return None,
        })
    }

    /// The tab's label and hover text.
    fn tab(self) -> (&'static str, &'static str) {
        match self {
            Self::Aircraft => ("✈  Aircraft", "Planes from their ADS-B (and UAT, ACARS, HFDL), with the airport and weather layers"),
            Self::Ships => ("⚓  Ships", "Ships from AIS, DSC and Inmarsat-C, and distress beacons"),
            Self::Stations => ("📻  Stations", "APRS stations, mesh nodes, WSPR beacons and radios that send their position"),
            Self::Balloons => ("🎈  Balloons", "Weather balloons (radiosondes) and where they fly"),
            Self::Drones => ("🚁  Drones", "Drones that send Remote ID, with their tracks"),
            Self::Satellites => ("🌍  Satellites", "A satellite's track, the area that can hear it, its passes over you and Doppler tuning"),
        }
    }

    fn empty(self) -> Empty {
        use crate::app::Journey::{Aircraft, Decoder};
        match self {
            Self::Aircraft => Empty {
                title: "No aircraft yet",
                line: "Planes within a few hundred km show here, from their ADS-B on 1090 MHz.",
                start: Some(("✈  Start aircraft", "Tune the radio to 1090 MHz and decode planes' ADS-B", Aircraft)),
            },
            Self::Ships => Empty {
                title: "No ships heard yet",
                line: "Ships within 20–40 km of a coast or big river show here, from AIS on 162 MHz.",
                start: Some(("⚓  Start ships", "Decode ships' AIS on 162 MHz (near a coast or big river)", Decoder("ais"))),
            },
            Self::Stations => Empty {
                title: "No stations yet",
                line: "APRS stations, mesh nodes and other radios that send their position show here.",
                start: Some(("📻  Start APRS", "Decode APRS: radio amateurs' positions on 144.800 MHz (144.390 in North America)", Decoder("aprs"))),
            },
            Self::Balloons => Empty {
                title: "No balloons yet",
                line: "Weather balloons on 400–406 MHz show here; most go up around 00:00 and 12:00 UTC.",
                start: Some(("🎈  Start balloons", "Decode radiosondes: weather balloons' position, height and readings", Decoder("sonde"))),
            },
            Self::Drones => Empty {
                title: "No drones yet",
                line: "Drones that send Remote ID on 2.4 GHz show here; this computer's Bluetooth hears them too.",
                start: Some(("🚁  Start drones", "Decode drones' Remote ID on 2.4 GHz (needs a radio that reaches 2.4 GHz)", Decoder("remote_id"))),
            },
            Self::Satellites => Empty { title: "", line: "", start: None },
        }
    }
}

pub(crate) struct MapView {
    tiles: HttpTiles,
    memory: MapMemory,
    /// Map centred on the aircraft once, so the first fix is in view.
    framed: bool,
    follow: Option<String>,
    /// Your location: what is typed, and whether the next click on the map places the pin.
    loc_text: String,
    placing: bool,
    /// Where the map was right-clicked (its menu offers "Set my location here").
    menu_at: Option<(f64, f64)>,
    homed: bool,
    /// The aircraft picked in the list or on the map (ICAO): its details show under the list.
    selected: Option<String>,
    /// Another kind's thing picked in the list or on the map (its name): ringed on the map.
    picked: Option<String>,
    /// Shade where aircraft positions came from.
    heat: bool,
    /// GNSS interference cells of the open hour or day (its length in seconds), or off.
    interference: Option<i64>,
    /// Lay the weather picture being received on the satellite view.
    wx: bool,
    /// Draw FIS-B radar and TFR/airspace shapes.
    fisb: bool,
    /// A clicked group of markers: where its list opens, the names in it, and the place to zoom
    /// into when they are spread out (none when they sit on one spot).
    cluster: Option<Cluster>,
    /// A clicked airport: where its frequency list opens, its name, and the (label, MHz) to tune.
    airport: Option<AirportTune>,
    /// A watch area being drawn: clicks on the map add its points.
    draft: Option<crate::ui::areas::Draft>,
}

/// A clicked group's list: where it opens, its names, and where to zoom when they are spread out.
type Cluster = (egui::Pos2, Vec<String>, Option<(f64, f64)>);
/// A clicked airport's frequency list: where it opens, the airport name, and its (label, MHz) rows.
type AirportTune = (egui::Pos2, String, Vec<(String, f64)>);

impl MapView {
    fn new(ctx: &egui::Context) -> Self {
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut options = HttpOptions::default();
        // OpenStreetMap's tile policy asks clients to cache tiles.
        #[cfg(not(target_arch = "wasm32"))]
        {
            options.cache = crate::app::config_dir().map(|d| d.join("tiles"));
        }
        let mut memory = MapMemory::default();
        let _ = memory.set_zoom(6.0);
        Self {
            tiles: HttpTiles::with_options(OpenStreetMap, options, ctx.clone()),
            memory,
            framed: false,
            loc_text: String::new(),
            placing: false,
            menu_at: None,
            homed: false,
            selected: None,
            picked: None,
            follow: None,
            heat: false,
            interference: None,
            wx: true,
            fisb: true,
            cluster: None,
            airport: None,
            draft: None,
        }
    }
}

/// Markers closer than `radius` on screen, grouped so they draw as one: each point joins the first
/// group whose first point is near enough. `first` (the picked one) leads, so its group comes first.
fn group(points: &[egui::Pos2], first: Option<usize>, radius: f32) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in first.into_iter().chain((0..points.len()).filter(|&i| Some(i) != first)) {
        match groups.iter_mut().find(|g| points[g[0]].distance(points[i]) < radius) {
            Some(g) => g.push(i),
            None => groups.push(vec![i]),
        }
    }
    groups
}

/// A station's name without what follows " · " (the full text is in the list and on hover).
fn short(name: &str) -> &str {
    name.split(" · ").next().unwrap_or(name)
}

impl App {
    /// Tune the current radio to 1090 MHz with a fast enough sample rate and add the decoder.
    pub(crate) fn start_adsb(&mut self) {
        let hardware = self.rig.device.as_ref().is_some_and(|d| d.driver != "file");
        if !hardware {
            self.error("Aircraft decoding needs a radio (RTL-SDR or HackRF) tuned to 1090 MHz; a recording cannot be retuned. Try the demo radio or plug in a radio.");
            return;
        }
        if self.rig.adsb.is_none() {
            self.claim_radio("adsb");
            // 2.4 MS/s where offered (more samples per pulse), else the slowest rate ≥ 2 MS/s.
            let rates = &self.rig.sample_rates;
            let rate = rates
                .iter()
                .copied()
                .find(|r| (*r - 2.4e6).abs() < 1.0)
                .or_else(|| rates.iter().copied().filter(|r| *r >= 2e6).reduce(f64::min));
            match rate {
                Some(r) if self.rig.rate < 2e6 => {
                    self.rig.engine.send(Command::SetSampleRate { hz: r })
                }
                None if self.rig.rate < 2e6 => {
                    self.error(
                        "This radio cannot use a sample rate of 2 MS/s or more, which ADS-B needs",
                    );
                    return;
                }
                _ => {}
            }
            self.rig.engine.send(Command::SetFrequency {
                hz: sdr_ch_adsb::FREQ_HZ,
            });
            // The receiver on 1090 MHz too, so the readout says where decoding happens; muted.
            self.receiver_for_decoder(0.0, sdr_ch_radio::Mode::Am, 200_000.0);
            self.rig.view.center = 0.0;
            self.rig.engine.send(Command::AddChannel {
                plugin: "adsb".into(),
                offset_hz: 0.0,
                settings: serde_json::Value::Null,
            });
            self.rig.adsb_pending = true;
            if !self.rig.running {
                self.rig.engine.send(Command::SetRunning(true));
            }
        }
        self.show_aircraft = true;
        // Bring the map to the front even when its tab was already open behind another view.
        self.tabs.active = Some("aircraft");
    }

    pub(crate) fn stop_adsb(&mut self) {
        if let Some(id) = self.rig.adsb.take() {
            self.rig.engine.send(Command::RemoveChannel { id });
        }
        self.rig.adsb_pending = false; // a channel still on its way is removed when it comes
        self.rig.aircraft.clear();
        self.show_aircraft = false;
    }

    /// Forget the detected markers of one map kind: the "Clear" at the top of the map.
    /// Live decoding simply fills them in again as it hears each anew.
    pub(crate) fn clear_map(&mut self, kind: MapKind) {
        match kind {
            MapKind::Aircraft => self.rig.aircraft.clear(),
            MapKind::Drones => self.drones.list.clear(),
            MapKind::Balloons => self.rig.dec.sonde.bursts.clear(),
            MapKind::Stations => self.prefs.where_heard.clear(),
            MapKind::Ships | MapKind::Satellites => {}
        }
        // Ships, APRS, mesh, WSPR, TETRA and HFDL all live mixed by symbol in the decoder's list.
        self.rig.dec.stations.retain(|_, s| MapKind::of_symbol(&s.symbol) != Some(kind));
    }

    pub(crate) fn on_aircraft(&mut self, payload: &serde_json::Value) {
        let Ok(a) = serde_json::from_value::<Aircraft>(payload.clone()) else {
            return;
        };
        if a.gone {
            self.rig.aircraft.remove(&a.icao);
            return;
        }
        let now = self.now;
        let p = self
            .rig
            .aircraft
            .entry(a.icao.clone())
            .or_insert_with(|| Plane {
                a: a.clone(),
                seen: now,
                trail: Vec::new(),
            });
        if let (Some(lat), Some(lon)) = (a.lat, a.lon) {
            if p.trail.last() != Some(&(lat, lon)) {
                p.trail.push((lat, lon));
                self.heat.add(lat, lon);
                if p.trail.len() > 200 {
                    p.trail.remove(0);
                }
            }
            // A low integrity (NIC) or accuracy (NACp), or a large GNSS-vs-barometric height
            // difference, is a degraded GNSS fix: feed the interference map.
            self.gnss.set_threshold(self.prefs.gnss_bad_nic.unwrap_or(4));
            let bad = (a.nic.is_some() || a.nac_p.is_some() || a.gnss_baro_ft.is_some())
                && self.gnss.observe(&sdr_session::gnss::Report { icao: a.icao.clone(), lat, lon, nic: a.nic.unwrap_or(15), nacp: a.nac_p, baro_gnss_ft: a.gnss_baro_ft, now });
            self.gnss.tick(now);
            self.gnss_cells.observe(sdr_session::gnss_cells::Kind::Aircraft, &a.icao, lat, lon, bad, super::decoders::unix_now());
        }
        p.a = a;
        p.seen = now;
    }

    /// Writes the GNSS interference cells of each closed hour and day to the interference folder,
    /// and once a day deletes the days past the number kept.
    pub(crate) fn gnss_cells_store(&mut self) {
        let now = super::decoders::unix_now();
        let closed = self.gnss_cells.take_closed(now);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(dir) = crate::app::config_dir().map(|d| d.join("interference")) {
            let _ = sdr_session::gnss_cells::disk::append(&dir, &closed);
            let day = (now as i64).div_euclid(sdr_session::gnss_cells::DAY);
            if day != self.gnss_cells_pruned {
                self.gnss_cells_pruned = day;
                let _ = sdr_session::gnss_cells::disk::prune(&dir, now, self.prefs.gnss_cells_days.unwrap_or(30));
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = closed;
    }

    /// An empty map's journey: on a radio it starts here; otherwise the demo radio opens and it
    /// starts once the demo's receiver is there.
    fn map_journey(&mut self, j: crate::app::Journey) {
        if !self.rig.device.as_ref().is_some_and(|d| d.driver != "file") {
            self.open_demo();
            self.rig.journey_pending = Some(j);
            return;
        }
        match j {
            crate::app::Journey::Aircraft => self.start_adsb(),
            crate::app::Journey::Decoder(id) => self.start_decoder(id),
            _ => {}
        }
    }

    /// Opens the Map in front, on the kind being decoded or the last one picked.
    pub(crate) fn show_map(&mut self) {
        self.go_to("aircraft");
    }

    /// Opens the Map in front on one kind.
    pub(crate) fn show_map_on(&mut self, kind: MapKind) {
        self.mapdata.want = Some(kind);
        self.go_to("aircraft");
    }

    /// The kind the Map shows this frame: the one asked for (a "Show on the map", the thing a "View
    /// on map" points at), else on coming to the front the kind being decoded, else the last picked.
    fn map_kind(&mut self, ui: &egui::Ui, goto_kind: Option<MapKind>) -> MapKind {
        let id = egui::Id::unique("map_kind");
        let mut kind = ui.data_mut(|d| *d.get_persisted_mut_or(id, MapKind::Aircraft));
        let frame = ui.ctx().cumulative_frame_nr();
        if self.mapdata.drawn + 1 < frame
            && let Some(k) = self.rig.dec.running.and_then(MapKind::of_decoder).or(self.rig.adsb.is_some().then_some(MapKind::Aircraft))
        {
            kind = k;
        }
        self.mapdata.drawn = frame;
        // The weather picture's "Show on the map" asks for the satellites.
        if std::mem::take(&mut self.map_sats) {
            kind = MapKind::Satellites;
        }
        kind = self.mapdata.want.take().or(goto_kind).unwrap_or(kind);
        ui.data_mut(|d| d.insert_persisted(id, kind));
        kind
    }

    pub(crate) fn aircraft_window(&mut self, ctx: &egui::Context) {
        // Doppler following goes on whichever tab is in front.
        self.sat_follow();
        if !self.show_aircraft {
            return;
        }
        // Asked for the satellites while the Map was behind another job: bring it forward.
        if self.map_sats {
            self.tabs.active = Some("aircraft");
        }
        self.map.get_or_insert_with(|| MapView::new(ctx));
        self.sat_map.get_or_insert_with(|| {
            // Zoomed out: a pass crosses thousands of kilometres.
            let mut m = MapView::new(ctx);
            let _ = m.memory.set_zoom(3.0);
            m
        });
        let mut open = true;
        self.managed_window(ctx, "aircraft", "🗺  Map", &mut open, [1040.0, 640.0], |app, ui| app.aircraft_body(ui));
        if !open {
            // Decoders keep running; the cards in the Decode tab stop them.
            self.show_aircraft = false;
        }
    }

    /// Your location, set or changed: while the form is open (`map.placing`) the next click on the
    /// map places the pin, or it can be typed. Closed and unset, one line asks for it.
    fn location_bar(ui: &mut egui::Ui, map: &mut MapView, loc: Option<(f64, f64)>) -> Option<(f64, f64)> {
        let mut set = None;
        if !map.placing {
            if loc.is_none() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("🏠  Set your location to see distances, satellite passes and stations near you.").color(theme::TEXT_DIM));
                    if ui.button("Set your location").on_hover_text("Click the map where you are, or type it. Stored on this computer only.").clicked() {
                        map.placing = true;
                    }
                });
            }
            return None;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("🏠  Click the map where you are, or type it:").strong())
                .on_hover_text("You can also right-click anywhere on the map › Set my location here. Esc cancels.");
            let r = ui.add(
                egui::TextEdit::singleline(&mut map.loc_text)
                    .hint_text("55.676, 12.568 · 55°40'N 12°34'E · JO65hq")
                    .desired_width(260.0),
            );
            let r = theme::named(r, "Type your location");
            let parsed = crate::ui::location::parse(&map.loc_text);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.add_enabled(parsed.is_some(), egui::Button::new("Set")).clicked() || enter)
                && let Some(p) = parsed
            {
                set = Some(p);
                map.loc_text.clear();
                map.placing = false;
                map.memory.center_at(lat_lon(p.0, p.1));
            }
            if ui.button("Cancel").clicked() {
                map.placing = false;
            }
            if !map.loc_text.trim().is_empty() && parsed.is_none() {
                ui.label(RichText::new("not a position I can read").small().color(theme::WARN));
            }
        });
        set
    }

    fn aircraft_body(&mut self, ui: &mut egui::Ui) {
        // Every station with a position and its kind: APRS (red), mesh nodes (green), ships (blue),
        // WSPR beacons (amber), balloons (purple), Iridium satellites (white) and their spot beams
        // (grey), and fixed stations where they were heard strongest (turquoise).
        let all: Vec<(f64, f64, String, Color32, Option<MapKind>)> = self
            .rig
            .dec
            .stations
            .values()
            .filter_map(|s| {
                let col = match s.symbol.as_str() {
                    "mesh" => Color32::from_rgb(40, 200, 120),
                    "ship" => Color32::from_rgb(70, 150, 255),
                    "wspr" => Color32::from_rgb(240, 180, 40),
                    "sonde" => Color32::from_rgb(190, 120, 240),
                    "gnss" => Color32::from_rgb(120, 220, 140),
                    "tetra" => Color32::from_rgb(255, 150, 60),
                    "hfdl" => Color32::from_rgb(90, 210, 230),
                    "iridium" => Color32::from_rgb(230, 230, 230),
                    "iridium_beam" => Color32::from_rgb(160, 160, 175),
                    "stdc" => Color32::from_rgb(240, 110, 170),
                    _ => Color32::from_rgb(230, 80, 80),
                };
                Some((s.lat?, s.lon?, s.call.clone(), col, MapKind::of_symbol(&s.symbol)))
            })
            .chain(self.rig.dec.sonde.bursts.iter().filter_map(|(name, top)| {
                let at = top.time.as_deref().and_then(|t| t.get(11..16)).map(|t| format!(", {t} UTC")).unwrap_or_default();
                let (la, lo) = top.pos?;
                Some((la, lo, format!("💥 {name} · burst at {:.0} m{at}", top.alt), Color32::from_rgb(190, 120, 240), Some(MapKind::Balloons)))
            }))
            .chain(self.prefs.where_heard.values().filter(|_| !self.prefs.hide_heard).map(|h| {
                (h.lat, h.lon, format!("{} · heard strongest here, {:.0} dB", h.name, h.db), Color32::from_rgb(0, 170, 170), Some(MapKind::Stations))
            }))
            .collect();
        let drones = self.drones_map();
        let predictions: Vec<crate::ui::sonde::Prediction> = self.rig.dec.sonde.predictions.values().cloned().collect();
        // A decoder row's "View on map": the map opens on the kind of what is there, with it picked.
        let goto = self.rig.dec.map_goto.take();
        let at_goto = |la: f64, lo: f64| goto.is_some_and(|(a, b)| (a - la).abs() < 1e-6 && (b - lo).abs() < 1e-6);
        let goto_hit: Option<(MapKind, String)> = self
            .rig
            .aircraft
            .values()
            .find(|p| p.a.lat.zip(p.a.lon).is_some_and(|(la, lo)| at_goto(la, lo)))
            .map(|p| (MapKind::Aircraft, p.a.icao.clone()))
            .or_else(|| all.iter().find(|s| s.4.is_some() && at_goto(s.0, s.1)).map(|s| (s.4.unwrap_or_default(), s.2.clone())))
            .or_else(|| drones.drones.iter().find(|d| at_goto(d.0.0, d.0.1)).map(|d| (MapKind::Drones, d.2.replace('\n', " · "))));
        let kind = self.map_kind(ui, goto_hit.as_ref().map(|h| h.0));
        let sat = kind == MapKind::Satellites;
        // The track and a day of passes: only the satellites' map shows them.
        if sat {
            self.update_space();
            self.rig.dec.refresh_wx(ui.ctx());
        }
        let overlay = if sat { self.sat_overlay() } else { None };
        // The aircraft map drives the shared map data; the Stations map (where AIS spoofing shows)
        // also runs it so a kept coastline loads and a new download finishes for the land check.
        if matches!(kind, MapKind::Aircraft | MapKind::Stations | MapKind::Ships) {
            self.mapdata.frame(ui.ctx(), self.now, kind == MapKind::Ships);
        }
        let count = |k: MapKind| all.iter().filter(|s| s.4 == Some(k)).count();
        // This kind's stations on the map; your own GNSS fix on every map but the satellites'.
        let stations: Vec<&(f64, f64, String, Color32, Option<MapKind>)> = all.iter().filter(|s| s.4 == Some(kind) || (s.4.is_none() && !sat)).collect();
        let listed: Vec<(f64, f64, String)> = if kind == MapKind::Drones {
            drones.drones.iter().map(|d| (d.0.0, d.0.1, d.2.replace('\n', " · "))).collect()
        } else {
            stations.iter().filter(|s| s.4 == Some(kind)).map(|s| (s.0, s.1, s.2.clone())).collect()
        };
        let heard_n = self.prefs.where_heard.len();
        // Ships heard here, so the online source does not draw them twice.
        let local_ships: Vec<u32> = if kind == MapKind::Ships { self.rig.dec.stations.keys().filter_map(|k| k.strip_prefix("ship ")?.parse().ok()).collect() } else { Vec::new() };
        let mut clear_heard = false;
        let mut clear_now = false;
        let mut tune_airport = None;
        let can_tune = self.rig.selected.is_some();
        let mut space_action = None;
        let tuned_hz = self
            .selected_channel()
            .map(|c| self.rig.center_hz + c.offset_hz);
        let fixes = if sat { Vec::new() } else { self.position_layers() };
        let my_loc = self.prefs.location;
        let mut new_loc = None;
        let mut switch = None;
        let decoding = self.rig.dec.running.and_then(MapKind::of_decoder) == Some(kind) || (kind == MapKind::Aircraft && self.rig.adsb.is_some());
        // The weather picture, laid along the selected satellite's track.
        let wx = sat.then(|| self.rig.dec.wx_scan().zip(self.space.sat.as_ref())).flatten();
        let wx_tex = &self.rig.dec.wx_tex;
        let md = &mut self.mapdata;
        let map = if sat { self.sat_map.as_mut() } else { self.map.as_mut() };
        let Some(map) = map else { return };
        // Open on your location; the first aircraft or drone heard moves it there once.
        if !map.homed
            && let Some((la, lo)) = my_loc
        {
            map.memory.center_at(lat_lon(la, lo));
            map.homed = true;
        }
        let now = self.now;
        // Set when an aircraft is picked in the list; applied after the map borrow ends.
        let mut open_instr: Option<String> = None;
        let (stats_msgs, planes) = (self.rig.adsb_messages, &self.rig.aircraft);
        let mut sorted: Vec<&Plane> = planes.values().collect();
        let known: Vec<(&str, Option<&str>)> = sorted.iter().map(|p| (p.a.icao.as_str(), p.a.callsign.as_deref())).collect();
        let acars = acars_only(self.rig.dec.log.iter().chain(self.rigs.iter().flatten().flat_map(|r| r.dec.log.iter())), &known);
        let heat = &self.heat;
        let fisb = &self.fisb_map;
        let gnss = &self.gnss;
        let gcells: Vec<sdr_session::gnss_cells::Cell> = map.interference.map(|p| self.gnss_cells.current().into_iter().filter(|c| c.period == p).collect()).unwrap_or_default();
        // AIS spoof areas as owned marker data (lat, lon, peak, ongoing), to avoid holding a decoder
        // borrow into the map paint closure.
        let ais_marks: Vec<(f64, f64, usize, bool)> = {
            let sp = &self.rig.dec.ais_spoof;
            sp.active().into_iter().map(|e| (e.lat, e.lon, e.peak, true)).chain(sp.past().iter().map(|e| (e.lat, e.lon, e.peak, false))).collect()
        };
        let ais_live = ais_marks.iter().filter(|m| m.3).count();
        // Estimated cell towers (heard at two or more places), as owned marker data for the map.
        let tower_marks: Vec<(f64, f64)> = self.prefs.cell_towers.towers().iter().filter(|t| t.places >= 2).map(|t| (t.lat, t.lon)).collect();
        sorted.sort_by(|a, b| {
            b.a.lat
                .is_some()
                .cmp(&a.a.lat.is_some())
                .then(a.a.callsign.cmp(&b.a.callsign))
                .then(a.a.icao.cmp(&b.a.icao))
        });
        let located: Vec<&Plane> = if kind == MapKind::Aircraft { sorted.iter().copied().filter(|p| p.a.lat.is_some()).collect() } else { Vec::new() };
        if !map.framed
            && let Some(p) = located.first()
        {
            map.memory
                .center_at(lat_lon(p.a.lat.unwrap(), p.a.lon.unwrap()));
            let _ = map.memory.set_zoom(8.0);
            map.framed = true;
        }
        if !map.framed
            && kind == MapKind::Drones
            && let Some((p, ..)) = drones.drones.first()
        {
            map.memory.center_at(lat_lon(p.0, p.1));
            let _ = map.memory.set_zoom(14.0);
            map.framed = true;
        }
        if let Some((la, lo)) = goto {
            map.memory.center_at(lat_lon(la, lo));
            let _ = map.memory.set_zoom(13.0);
            (map.framed, map.follow) = (true, None);
            match goto_hit {
                Some((MapKind::Aircraft, icao)) => map.selected = Some(icao),
                Some((_, name)) => map.picked = Some(name),
                None => {}
            }
        }
        if let Some(icao) = &map.follow
            && let Some(p) = planes.get(icao).filter(|p| p.a.lat.is_some())
        {
            map.memory
                .center_at(lat_lon(p.a.lat.unwrap(), p.a.lon.unwrap()));
        }
        let on_demo = self.rig.device.as_ref().is_some_and(|d| d.driver == "demo");
        // What an empty map's buttons start, run once the map is let go.
        let mut journey: Option<crate::app::Journey> = None;
        let mut try_demo = false;
        theme::page(
            ui,
            "Map",
            "Where what you receive is, one kind at a time.",
            "Pick a kind in the tabs: its list is on the left, its markers on the map. Click a row or a marker for its details; right-click the map to set your location there. Your location, your GNSS fix and the Position tool's fixes show on every map but the satellites'.",
        );
        let labels: Vec<(MapKind, String, &str)> = MapKind::ALL
            .iter()
            .map(|&k| {
                let n = match k {
                    MapKind::Aircraft => planes.len() + acars.len() + count(k),
                    MapKind::Drones => drones.drones.len(),
                    _ => count(k),
                };
                let (label, tip) = k.tab();
                (k, if n > 0 { format!("{label} ({n})") } else { label.to_string() }, tip)
            })
            .collect();
        let mut picked_kind = kind;
        let items: Vec<(MapKind, &str, &str)> = labels.iter().map(|(k, l, t)| (*k, l.as_str(), *t)).collect();
        if theme::tabs(ui, &mut picked_kind, &items) {
            switch = Some(picked_kind);
        }
        // What is on this map, then on the right your location and the layers that fit it.
        let has_layers = matches!(kind, MapKind::Aircraft | MapKind::Stations | MapKind::Ships);
        let areas_kind = kind == MapKind::Aircraft || kind == MapKind::Drones;
        let what = match kind {
            MapKind::Aircraft if !planes.is_empty() => {
                let gi = gnss.active().len();
                let note = if gi > 0 { format!(" · ⚠ {gi} possible GNSS interference") } else { String::new() };
                format!("{} aircraft · {} on the map · {} messages{note}", planes.len(), located.len(), stats_msgs)
            }
            MapKind::Satellites => "The selected satellite: where it is now (white), its path (pink) and the area that can hear it (green).".to_string(),
            _ if !listed.is_empty() => format!("{} on the map", listed.len()),
            _ => String::new(),
        };
        let what = if kind == MapKind::Stations && ais_live > 0 {
            format!("{what}{}⚠ {ais_live} possible GNSS interference", if what.is_empty() { "" } else { " · " })
        } else {
            what
        };
        // Nothing to say and nothing to set: no row.
        let clearable = if kind == MapKind::Aircraft { !planes.is_empty() } else { !listed.is_empty() };
        if !what.is_empty() || has_layers || areas_kind || clearable || (my_loc.is_some() && !map.placing) {
            ui.horizontal(|ui| {
                ui.label(RichText::new(what).small().color(theme::TEXT_DIM));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if has_layers {
                        egui::containers::menu::MenuButton::new("Layers  ⏷")
                            .config(egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside))
                            .ui(ui, |ui| {
                                ui.set_min_width(300.0);
                                if kind == MapKind::Aircraft {
                                    md.panel(ui);
                                    if !heat.cells.is_empty() {
                                        ui.checkbox(&mut map.heat, format!("Coverage heat map ({} km cells)", (HEAT_CELL * 111.0).round()))
                                            .on_hover_text("Shades where aircraft positions were received from this session: blue for a few, red for many. Shows how far your antenna hears in each direction.");
                                    }
                                    if !fisb.is_empty() {
                                        ui.checkbox(&mut map.fisb, "FIS-B weather radar and airspace").on_hover_text(format!(
                                            "From UAT ground stations (USA, 978 MHz): NEXRAD rain from light green to magenta ({} radar blocks), and the outlines of temporary flight restrictions (TFRs) and other airspace in red ({}). For information only, never for navigation.",
                                            fisb.blocks.len(),
                                            fisb.shapes.len()
                                        ));
                                    }
                                    ui.horizontal(|ui| {
                                        let mut nic = self.prefs.gnss_bad_nic.unwrap_or(4);
                                        ui.label("GNSS interference below NIC").on_hover_text("An aircraft's position counts as degraded when its navigation integrity category (NIC) is at or below this. Higher flags more; the map marks an area in red where several aircraft are degraded at once. Red ⚠ is ongoing, faded has ended.");
                                        if ui.add(egui::DragValue::new(&mut nic).range(0..=10)).changed() {
                                            self.prefs.gnss_bad_nic = Some(nic);
                                        }
                                    });
                                    ui.horizontal(|ui| {
                                        use sdr_session::gnss_cells::{DAY, HOUR};
                                        ui.label("GNSS interference cells").on_hover_text("Each 5 km cell where aircraft, ships or this receiver's GNSS fix were heard, coloured by how many had a degraded position: green none, amber some, red much (at least two and half of all). Point at a cell for its counts.");
                                        ui.selectable_value(&mut map.interference, None, "Off");
                                        ui.selectable_value(&mut map.interference, Some(HOUR), "This hour");
                                        ui.selectable_value(&mut map.interference, Some(DAY), "Today");
                                    });
                                    #[cfg(not(target_arch = "wasm32"))]
                                    ui.horizontal(|ui| {
                                        let mut days = self.prefs.gnss_cells_days.unwrap_or(30);
                                        ui.label("Keep interference cells").on_hover_text("Aircraft, ships and this receiver are counted per map cell for each hour and day, with how many had a degraded GNSS position. Closed hours and days are kept on this computer for this many days, then the oldest day is deleted.");
                                        if ui.add(egui::DragValue::new(&mut days).range(1..=3650).suffix(" days")).changed() {
                                            self.prefs.gnss_cells_days = Some(days);
                                        }
                                    });
                                }
                                if kind == MapKind::Stations {
                                    if heard_n > 0 {
                                        ui.horizontal(|ui| {
                                            let mut show = !self.prefs.hide_heard;
                                            ui.checkbox(&mut show, format!("Where heard ({heard_n})"))
                                                .on_hover_text("Fixed stations (mobile and TETRA cells, repeaters, VOR beacons, weather sensors, meters) at the place you heard each strongest: your GNSS fix, else your location. Turquoise on the map.");
                                            self.prefs.hide_heard = !show;
                                            clear_heard = ui.small_button("Clear").on_hover_text("Forget where every fixed station was heard").clicked();
                                        });
                                    }
                                    md.coastline_panel(ui);
                                }
                                if kind == MapKind::Ships {
                                    md.ships_panel(ui);
                                }
                            })
                            .0
                            .on_hover_text(match kind {
                                MapKind::Aircraft => "Airports, aircraft types, airport weather, OpenSky and coverage on the map",
                                MapKind::Ships => "Ships from an online source beside the ones your radio hears",
                                _ => "Where fixed stations were heard strongest",
                            });
                    }
                    if areas_kind {
                        let n = self.prefs.watch_areas.len();
                        egui::containers::menu::MenuButton::new(if n > 0 { format!("Watch areas ({n})  ⏷") } else { "Watch areas  ⏷".into() })
                            .config(egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside))
                            .ui(ui, |ui| crate::ui::areas::menu(ui, &mut self.prefs.watch_areas, &mut map.draft))
                            .0
                            .on_hover_text("Circles, polygons and corridors you draw: a notice, MQTT and the webhook when a drone or a low aircraft enters");
                    }
                    if clearable && ui.small_button("Clear").on_hover_text("Forget the detected markers on this map (they come back as they are heard again)").clicked() {
                        clear_now = true;
                    }
                    if let Some((la, lo)) = my_loc.filter(|_| !map.placing) {
                        if ui.small_button("Centre").on_hover_text("Show your location on the map").clicked() {
                            map.memory.center_at(lat_lon(la, lo));
                        }
                        let text = format!("🏠 {} · {}", crate::ui::location::format(la, lo), crate::ui::location::maidenhead(la, lo));
                        let r = ui.add(egui::Button::new(RichText::new(text).small().color(theme::TEXT_DIM)).frame(false));
                        if r.on_hover_text("Your location: used for distances, satellite passes, Doppler and nearby licences. Stored on this computer only. Click to change it.").clicked() {
                            map.placing = true;
                        }
                    }
                });
            });
        }
        new_loc = new_loc.or(Self::location_bar(ui, map, my_loc));
        if areas_kind {
            crate::ui::areas::bar(ui, &mut self.prefs.watch_areas, &mut map.draft);
        }
        let watch_areas = &self.prefs.watch_areas;
        let mut new_area = None;
        ui.add_space(4.0);
        // An empty kind: why, and the button that fills it (or what it is listening for).
        let mut empty = |ui: &mut egui::Ui| {
            if decoding {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    let what = if kind == MapKind::Aircraft { "Listening for aircraft on 1090 MHz…" } else { "Listening… they show here as they are heard." };
                    ui.label(RichText::new(what).color(theme::TEXT_DIM));
                });
                return;
            }
            let e = kind.empty();
            ui.add_space(8.0);
            ui.label(RichText::new(e.title).strong().size(15.0));
            ui.add(egui::Label::new(RichText::new(e.line).color(theme::TEXT_DIM)).wrap());
            ui.add_space(6.0);
            if let Some((label, tip, j)) = e.start
                && ui.add(theme::primary(label, false)).on_hover_text(tip).clicked()
            {
                journey = Some(j);
            }
            if !on_demo && ui.button("✨  Try the demo radio").on_hover_text("A virtual radio with aircraft, ships, balloons and more: no radio needed").clicked() {
                try_demo = true;
            }
        };
        // The kind's list on the left, the map on the right.
        egui::Panel::left(if sat { "satellite_panel" } else { "aircraft_list" }).resizable(true).default_size(330.0).min_size(220.0).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                // This kind's stations (ships, balloons…), or under the aircraft those heard on HF.
                let rows = |ui: &mut egui::Ui, map: &mut MapView| {
                    let h = ui.spacing().interact_size.y;
                    for (la, lo, name) in &listed {
                        if theme::off_screen(ui, h) {
                            continue;
                        }
                        let on = map.picked.as_deref() == Some(name.as_str());
                        if ui.selectable_label(on, name).on_hover_text("Click to pick it and centre the map on it").clicked() {
                            map.picked = (!on).then(|| name.clone());
                            map.memory.center_at(lat_lon(*la, *lo));
                        }
                    }
                };
                if sat {
                    if wx.is_some() {
                        ui.checkbox(&mut map.wx, "Weather picture on the map").on_hover_text(
                            "The picture being decoded, laid along the track of the satellite selected below, each line where the satellite was when it came. Pick the satellite that sent it.",
                        );
                    }
                    space_action = crate::ui::space::space_panel(&self.space, self.prefs.location, ui, tuned_hz, &self.prefs.sat_alarms);
                    if !listed.is_empty() && theme::fold(ui, "Iridium", "Iridium satellites and their spot beams, from the Iridium decoder") {
                        rows(ui, map);
                    }
                    return;
                }
                if kind != MapKind::Aircraft {
                    if listed.is_empty() {
                        empty(ui);
                    } else {
                        rows(ui, map);
                    }
                    return;
                }
                if planes.is_empty() && acars.is_empty() {
                    empty(ui);
                    if !listed.is_empty() && theme::fold(ui, "Heard on HF (HFDL)", "Aircraft that sent their position over HF data link") {
                        rows(ui, map);
                    }
                    return;
                }
                egui::Grid::new("planes").striped(true).num_columns(6).spacing([10.0, 6.0]).show(ui, |ui| {
                    for (h, tip) in [
                        ("Flight", "Callsign, or the ICAO address when the plane has not sent one. 📍 = position known"),
                        ("Altitude", "Barometric altitude in feet"),
                        ("Speed", "Ground speed in knots"),
                        ("Seen", "How long ago the last message from this plane came; the time is on hover"),
                        ("", ""),
                        ("", ""),
                    ] {
                        ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
                    }
                    ui.end_row();
                    for p in &sorted {
                        let name = p.a.callsign.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| p.a.icao.clone());
                        let pin = if p.a.lat.is_some() { "📍 " } else { "" };
                        let picked = map.selected.as_deref() == Some(p.a.icao.as_str());
                        // Built on hover only: ACARS/VDL2 messages from this aircraft, decoded in any tab.
                        let resp = ui.selectable_label(picked, format!("{pin}{name}")).on_hover_ui(|ui| {
                            let logs = self.rig.dec.log.iter().chain(self.rigs.iter().flatten().flat_map(|r| r.dec.log.iter()));
                            let msgs = crate::ui::decoders::acars_for(logs, &p.a.icao, p.a.callsign.as_deref());
                            ui.label(format!(
                                "ICAO {}{}{}{}{}\nClick for its details and to show it on the map",
                                p.a.icao,
                                p.a.squawk.map(|s| format!(" · squawk {s:04}")).unwrap_or_default(),
                                p.a.vrate_fpm.map(|v| format!(" · {v:+} ft/min")).unwrap_or_default(),
                                [p.a.emergency.as_ref().map(|e| format!("\nEmergency: {e}")), p.a.acas_ra.as_ref().map(|r| format!("\nACAS RA: {r}")), p.a.source.as_ref().map(|s| format!("\nRelayed by {s}"))]
                                    .into_iter()
                                    .flatten()
                                    .collect::<String>(),
                                if msgs.is_empty() { String::new() } else { format!("\nLatest ACARS:\n{}", msgs.join("\n")) }
                            ));
                        });
                        if resp.clicked() {
                            map.selected = if picked { None } else { Some(p.a.icao.clone()) };
                            if let (Some(la), Some(lo), false) = (p.a.lat, p.a.lon, picked) {
                                map.memory.center_at(lat_lon(la, lo));
                            }
                        }
                        ui.label(p.a.altitude_ft.map(|a| format!("{a} ft")).unwrap_or("—".into()));
                        ui.label(p.a.speed_kt.map(|s| format!("{s:.0} kt")).unwrap_or("—".into()));
                        ui.label(RichText::new(ago(now - p.seen)).color(theme::TEXT_DIM)).on_hover_text(crate::ui::decoders::clock(now, p.seen));
                        ui.horizontal(|ui| {
                            let following = map.follow.as_deref() == Some(p.a.icao.as_str());
                            let r = ui
                                .add_enabled(p.a.lat.is_some() || following, egui::Button::selectable(following, "Follow").small())
                                .on_hover_text("Keep the map centred on it as it moves")
                                .on_disabled_hover_text("No position heard from it yet");
                            if theme::named(r, &format!("Follow {name}")).clicked() {
                                map.follow = if following { None } else { Some(p.a.icao.clone()) };
                                map.selected = Some(p.a.icao.clone());
                            }
                            let r = ui
                                .add(egui::Button::new("Cockpit").small())
                                .on_hover_text("Its altitude, speed, track and climb as instruments, in a tab of its own");
                            if theme::named(r, &format!("Cockpit {name}")).clicked() {
                                open_instr = Some(p.a.icao.clone());
                            }
                        });
                        theme::copy_json_with(ui, || serde_json::to_value(&p.a).unwrap_or_default());
                        ui.end_row();
                    }
                    for a in &acars {
                        ui.label(&a.name).on_hover_text(format!("Heard on ACARS only (no ADS-B from it), {} messages:\n{}", a.count, a.latest.join("\n")));
                        ui.label("—");
                        ui.label("—");
                        ui.label(RichText::new(ago(now - a.seen)).color(theme::TEXT_DIM)).on_hover_text(crate::ui::decoders::clock(now, a.seen));
                        ui.label(RichText::new("ACARS only").small().color(theme::TEXT_DIM));
                        ui.end_row();
                    }
                });
                if let Some(p) = map.selected.as_ref().and_then(|k| planes.get(k))
                    && theme::fold(ui, &format!("✈  {}", p.a.callsign.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| p.a.icao.clone())), "")
                {
                    let a = &p.a;
                    let mut rows: Vec<(&str, String)> = vec![("ICAO address", a.icao.clone())];
                    if let Some(t) = md.aircraft(&a.icao) {
                        rows.push(("Aircraft", t.to_string()));
                    }
                    if let Some(sq) = a.squawk {
                        let why = match sq {
                            7500 => " · hijack",
                            7600 => " · radio failure",
                            7700 => " · emergency",
                            _ => "",
                        };
                        rows.push(("Squawk", format!("{sq:04}{why}")));
                    }
                    let opt = |v: Option<String>| v.unwrap_or_else(|| "—".into());
                    rows.push(("Altitude", opt(a.altitude_ft.map(|v| format!("{v} ft ({:.0} m)", v as f64 * 0.3048)))));
                    rows.push(("Ground speed", opt(a.speed_kt.map(|v| format!("{v:.0} kt ({:.0} km/h)", v * 1.852)))));
                    rows.push(("Track", opt(a.track_deg.map(|v| format!("{v:.0}°")))));
                    rows.push(("Climb", opt(a.vrate_fpm.map(|v| format!("{v:+} ft/min")))));
                    if let Some(d) = a.gnss_baro_ft {
                        rows.push(("GNSS − baro height", format!("{d:+} ft")));
                    }
                    // Mode S EHS / ADS-B extras: only the ones this aircraft sent.
                    let air = [a.ias_kt.map(|v| format!("IAS {v:.0} kt")), a.tas_kt.map(|v| format!("TAS {v:.0} kt")), a.mach.map(|v| format!("Mach {v:.2}"))];
                    let air: Vec<String> = air.into_iter().flatten().collect();
                    let wind = a.wind_kt.zip(a.wind_deg).map(|(s, d)| format!("{d:.0}° {s:.0} kt")).into_iter().chain(a.temp_c.map(|t| format!("{t:.1} °C")));
                    let wind: Vec<String> = wind.collect();
                    let quality = [a.adsb_version.map(|v| format!("ADS-B v{v}")), a.nac_p.map(|v| format!("NACp {v}")), a.nic.map(|v| format!("NIC {v}")), a.sil.map(|v| format!("SIL {v}"))];
                    let quality: Vec<String> = quality.into_iter().flatten().collect();
                    for (k, v) in [
                        ("Emergency", a.emergency.clone()),
                        ("ACAS RA", a.acas_ra.clone()),
                        ("Relayed by", a.source.as_ref().map(|s| format!("{s} ground station"))),
                        ("On the ground", a.on_ground.then(|| "yes".to_string())),
                        ("Heading", a.heading_deg.map(|v| format!("{v:.0}°"))),
                        ("Airspeed", (!air.is_empty()).then(|| air.join(" · "))),
                        ("Roll", a.roll_deg.map(|v| format!("{v:+.0}°"))),
                        ("Selected altitude", a.sel_alt_ft.map(|v| format!("{v} ft"))),
                        ("Selected heading", a.sel_heading_deg.map(|v| format!("{v:.0}°"))),
                        ("Pressure setting", a.baro_hpa.map(|v| format!("{v:.1} hPa"))),
                        ("Autopilot", a.autopilot.clone()),
                        ("Wind, temperature", (!wind.is_empty()).then(|| wind.join(" · "))),
                        ("Position quality", (!quality.is_empty()).then(|| quality.join(" · "))),
                        ("Comm-B registers", (!a.commb.is_empty()).then(|| a.commb.join(" "))),
                    ] {
                        if let Some(v) = v {
                            rows.push((k, v));
                        }
                    }
                    rows.push(("Position", opt(a.lat.zip(a.lon).map(|(la, lo)| crate::ui::location::format(la, lo)))));
                    if let (Some(home), Some(pos)) = (my_loc, a.lat.zip(a.lon)) {
                        rows.push(("From you", format!("{:.1} km", crate::ui::decoders::distance_km(home, pos))));
                    }
                    rows.push(("Messages", format!("{} · last {:.0} s ago", a.messages, now - p.seen)));
                    egui::Grid::new("plane_detail").num_columns(2).spacing([12.0, 3.0]).show(ui, |ui| {
                        for (k, v) in rows {
                            ui.label(RichText::new(k).color(theme::TEXT_DIM));
                            ui.label(v);
                            ui.end_row();
                        }
                    });
                    let logs = self.rig.dec.log.iter().chain(self.rigs.iter().flatten().flat_map(|r| r.dec.log.iter()));
                    let msgs = crate::ui::decoders::acars_for(logs, &a.icao, a.callsign.as_deref());
                    if !msgs.is_empty() {
                        ui.label(RichText::new("Latest ACARS").color(theme::TEXT_DIM));
                        for m in msgs {
                            ui.label(RichText::new(m).monospace().small());
                        }
                    }
                }
                if !listed.is_empty() && theme::fold(ui, "Heard on HF (HFDL)", "Aircraft that sent their position over HF data link") {
                    rows(ui, map);
                }
            });
        });
        egui::CentralPanel::default()
            .frame(egui::Frame::new())
            .show(ui, |ui| {
                let center = located
                    .first()
                    .map(|p| lat_lon(p.a.lat.unwrap(), p.a.lon.unwrap()))
                    .unwrap_or(lat_lon(54.0, 10.0));
                let mut zoom_to = None;
                Map::new(Some(&mut map.tiles), &mut map.memory, center)
                    // The wheel zooms, as on every web map; drag pans.
                    .zoom_with_ctrl(false)
                    .show(
                    ui,
                    |ui, resp, projector, _mem| {
                        // Stations close together on screen draw as one marker with a count;
                        // recomputed each frame, so zooming in splits them apart.
                        let screen: Vec<egui::Pos2> = stations.iter().map(|s| projector.project(lat_lon(s.0, s.1)).to_pos2()).collect();
                        let picked_i = stations.iter().position(|s| map.picked.as_deref() == Some(s.2.as_str()));
                        let groups = group(&screen, picked_i, 18.0);
                        let group_at = |p: egui::Pos2| groups.iter().filter(|g| screen[g[0]].distance(p) < 16.0).min_by(|a, b| screen[a[0]].distance(p).total_cmp(&screen[b[0]].distance(p)));
                        // Placing the pin: the next click on the map, or the right-click menu.
                        let at = |p: egui::Pos2| {
                            let g = projector.unproject(p.to_vec2());
                            (g.y(), g.x())
                        };
                        if map.placing {
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                            }
                            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                map.placing = false;
                            }
                            if resp.clicked()
                                && let Some(p) = resp.interact_pointer_pos()
                            {
                                new_loc = Some(at(p));
                                map.placing = false;
                            }
                        }
                        let drawing = areas_kind && map.draft.is_some();
                        if drawing {
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                            }
                            if resp.clicked()
                                && let (Some(p), Some(d)) = (resp.interact_pointer_pos(), map.draft.as_mut())
                                && let Some(s) = d.click(at(p))
                            {
                                new_area = Some(s);
                                map.draft = None;
                            }
                        }
                        // A click on a plane picks it (its details show in the list), or on another
                        // kind's marker (ringed, and lit in the list).
                        if !map.placing
                            && !drawing
                            && resp.clicked()
                            && let Some(at) = resp.interact_pointer_pos()
                        {
                            let d = |la: f64, lo: f64| projector.project(lat_lon(la, lo)).to_pos2().distance(at);
                            let near = located
                                .iter()
                                .map(|p| (p, d(p.a.lat.unwrap(), p.a.lon.unwrap())))
                                .filter(|(_, d)| *d < 16.0)
                                .min_by(|a, b| a.1.total_cmp(&b.1));
                            map.cluster = None;
                            map.airport = None;
                            // The nearest airport that has frequencies, when the airport layer is on.
                            let airport = (kind == MapKind::Aircraft && md.show_airports)
                                .then(|| {
                                    md.airports
                                        .iter()
                                        .filter_map(|a| Some((a, md.airport_freqs.get(&a.ident).filter(|f| !f.is_empty())?)))
                                        .map(|(a, f)| (a, f, d(a.lat, a.lon)))
                                        .filter(|(.., dist)| *dist < 10.0)
                                        .min_by(|x, y| x.2.total_cmp(&y.2))
                                })
                                .flatten();
                            if let Some((p, _)) = near {
                                map.selected = Some(p.a.icao.clone());
                            } else if let Some((a, f, _)) = airport {
                                map.airport = Some((at, format!("{} ({})", a.name, a.ident), f.clone()));
                            } else if kind != MapKind::Drones
                                && let Some(g) = group_at(at)
                            {
                                // Only this kind's stations can be picked (not your own GNSS fix).
                                let names: Vec<&str> = g.iter().filter(|&&i| stations[i].4 == Some(kind)).map(|&i| stations[i].2.as_str()).collect();
                                match names[..] {
                                    [] => {}
                                    [one] => map.picked = Some(one.to_string()),
                                    _ => {
                                        let geo: Vec<(f64, f64)> = g.iter().map(|&i| (stations[i].0, stations[i].1)).collect();
                                        let spread = geo.iter().any(|p| (p.0 - geo[0].0).abs() > 1e-4 || (p.1 - geo[0].1).abs() > 1e-4);
                                        map.cluster = Some((at, names.iter().map(|n| n.to_string()).collect(), spread.then_some(geo[0])));
                                    }
                                }
                            } else if let Some((name, _)) = listed.iter().map(|s| (&s.2, d(s.0, s.1))).filter(|(_, d)| *d < 16.0).min_by(|a, b| a.1.total_cmp(&b.1)) {
                                map.picked = Some(name.clone());
                            }
                        }
                        if let Some(p) = resp.hover_pos()
                            && let Some(g) = group_at(p)
                        {
                            let names: Vec<&str> = g.iter().map(|&i| stations[i].2.as_str()).collect();
                            resp.clone().on_hover_ui_at_pointer(|ui| {
                                for n in names.iter().take(12) {
                                    ui.label(*n);
                                }
                                if names.len() > 12 {
                                    ui.label(RichText::new(format!("and {} more", names.len() - 12)).color(theme::TEXT_DIM));
                                }
                            });
                        }
                        if resp.secondary_clicked() {
                            map.menu_at = resp.interact_pointer_pos().map(at);
                        }
                        resp.context_menu(|ui| {
                            if let Some((la, lo)) = map.menu_at {
                                ui.label(RichText::new(crate::ui::location::format(la, lo)).small().color(theme::TEXT_DIM));
                                if ui.button("Set my location here").clicked() {
                                    new_loc = Some((la, lo));
                                    ui.close();
                                }
                            }
                        });
                        let painter = ui.painter();
                        let pt = |la: f64, lo: f64| projector.project(lat_lon(la, lo)).to_pos2();
                        if kind == MapKind::Aircraft {
                            let (nw, se) = (at(resp.rect.left_top()), at(resp.rect.right_bottom()));
                            md.bounds = Some((se.0, nw.1, nw.0, se.1));
                            let local: Vec<String> = located.iter().map(|p| p.a.icao.to_ascii_lowercase()).collect();
                            paint_layers(painter, &pt, md, _mem.zoom(), resp.hover_pos(), &local);
                        }
                        if kind == MapKind::Ships {
                            let (nw, se) = (at(resp.rect.left_top()), at(resp.rect.right_bottom()));
                            md.bounds = Some((se.0, nw.1, nw.0, se.1));
                            paint_online_ships(painter, &pt, md, resp.hover_pos(), &local_ships);
                        }
                        // Lines that cross the date line are split so they do not streak across the map.
                        #[cfg_attr(target_arch = "wasm32", allow(unused_variables))]
                        let polyline = |pts: &[(f64, f64)], stroke: Stroke| {
                            for run in pts.chunk_by(|a, b| (a.1 - b.1).abs() < 180.0) {
                                if run.len() > 1 {
                                    painter.add(egui::Shape::line(
                                        run.iter().map(|(la, lo)| pt(*la, *lo)).collect(),
                                        stroke,
                                    ));
                                }
                            }
                        };
                        // CQ and ITU zone outlines (downloaded on request), on every map kind.
                        for (zones, on, col) in [
                            (&md.cq_zones, md.show_cq_zones, Color32::from_rgb(210, 120, 40)),
                            (&md.itu_zones, md.show_itu_zones, Color32::from_rgb(70, 140, 200)),
                        ] {
                            if !on {
                                continue;
                            }
                            let stroke = Stroke::new(1.0, col);
                            for z in zones {
                                for ring in &z.rings {
                                    polyline(ring, stroke);
                                }
                                let p = pt(z.loc.0, z.loc.1);
                                if painter.clip_rect().contains(p) {
                                    painter.text(p, egui::Align2::CENTER_CENTER, z.number.to_string(), egui::FontId::proportional(13.0), col);
                                }
                            }
                        }
                        if md.show_spots {
                            paint_spots(painter, &pt, &md.spots, resp.hover_pos());
                        }
                        if md.show_repeaters {
                            paint_spots(painter, &pt, &md.repeaters, resp.hover_pos());
                        }
                        if map.wx
                            && let Some(((cols, half, times), s)) = wx
                        {
                            // shortcut: a row's time is when it reached the app, so a recording played back lands under the satellite's position now.
                            let line = |y: f32, xs: &[f32]| {
                                let t = times[(y.max(0.0) as usize).min(times.len() - 1)];
                                let across: Vec<f64> = xs.iter().map(|&x| f64::from(2.0 * (x - cols.0) / (cols.1 - cols.0) - 1.0)).collect();
                                s.scan_line(t, &across, half)
                            };
                            for m in wx_tex.warp(cols, line, pt) {
                                painter.add(m);
                            }
                        }
                        if let Some(iss) = &overlay {
                            let mut ring = iss.footprint.clone();
                            ring.push(ring[0]);
                            polyline(&ring, Stroke::new(1.5, Color32::from_rgb(120, 220, 160)));
                            polyline(
                                &iss.track,
                                Stroke::new(1.5, Color32::from_rgb(255, 120, 200)),
                            );
                            let c = pt(iss.pos.lat, iss.pos.lon);
                            // Body and two solar panels.
                            painter.rect_filled(
                                egui::Rect::from_center_size(c, Vec2::new(8.0, 8.0)),
                                0.0,
                                Color32::WHITE,
                            );
                            for dx in [-11.0, 11.0] {
                                painter.rect_filled(
                                    egui::Rect::from_center_size(
                                        c + Vec2::new(dx, 0.0),
                                        Vec2::new(10.0, 5.0),
                                    ),
                                    0.0,
                                    Color32::from_rgb(70, 110, 200),
                                );
                            }
                            painter.text(
                                c + Vec2::new(0.0, 10.0),
                                egui::Align2::CENTER_TOP,
                                &iss.name,
                                egui::FontId::proportional(12.0),
                                Color32::BLACK,
                            );
                        }
                        if map.heat && kind == MapKind::Aircraft {
                            for (sw, ne, w) in heat.cells() {
                                let r = egui::Rect::from_two_pos(pt(sw.0, sw.1), pt(ne.0, ne.1));
                                if painter.clip_rect().intersects(r) {
                                    painter.rect_filled(r, 0.0, theme::colormap(0.35 + 0.65 * w).gamma_multiply(0.5));
                                }
                            }
                        }
                        if kind == MapKind::Aircraft {
                            paint_gnss_cells(painter, &pt, &gcells, resp.hover_pos());
                        }
                        if kind == MapKind::Aircraft {
                            // Possible GNSS interference: areas where several aircraft reported a
                            // degraded position at once. Bright is ongoing, faded has ended.
                            let active = gnss.active();
                            for (ep, live) in active.iter().map(|e| (e, true)).chain(gnss.past().iter().map(|e| (e, false))) {
                                let c = pt(ep.lat, ep.lon);
                                if !painter.clip_rect().contains(c) {
                                    continue;
                                }
                                let col = Color32::from_rgb(235, 70, 40);
                                let col = if live { col } else { col.gamma_multiply(0.4) };
                                painter.circle(c, 7.0 + 2.0 * ep.peak.min(8) as f32, col.gamma_multiply(0.3), Stroke::new(1.5, col));
                                if live {
                                    painter.text(c, egui::Align2::CENTER_CENTER, "⚠", egui::FontId::proportional(13.0), Color32::WHITE);
                                }
                            }
                        }
                        if kind == MapKind::Stations {
                            // Ships whose AIS position jumps impossibly far: likely GNSS spoofing.
                            for &(lat, lon, peak, live) in &ais_marks {
                                let c = pt(lat, lon);
                                if !painter.clip_rect().contains(c) {
                                    continue;
                                }
                                let col = Color32::from_rgb(235, 70, 40);
                                let col = if live { col } else { col.gamma_multiply(0.4) };
                                painter.circle(c, 7.0 + 2.0 * peak.min(8) as f32, col.gamma_multiply(0.3), Stroke::new(1.5, col));
                                if live {
                                    painter.text(c, egui::Align2::CENTER_CENTER, "⚠", egui::FontId::proportional(13.0), Color32::WHITE);
                                }
                            }
                            // Estimated cell towers: a blue triangle where each cell's tower is reckoned to be.
                            let blue = Color32::from_rgb(90, 160, 240);
                            for &(lat, lon) in &tower_marks {
                                let c = pt(lat, lon);
                                if !painter.clip_rect().contains(c) {
                                    continue;
                                }
                                let tri = vec![c + Vec2::new(0.0, -5.0), c + Vec2::new(-4.0, 3.0), c + Vec2::new(4.0, 3.0)];
                                painter.add(egui::Shape::convex_polygon(tri, blue, Stroke::new(1.0, Color32::BLACK)));
                            }
                        }
                        if map.fisb && kind == MapKind::Aircraft {
                            for (nw, se, col) in fisb.cells() {
                                let r = egui::Rect::from_two_pos(pt(nw.0, nw.1), pt(se.0, se.1));
                                if painter.clip_rect().intersects(r) {
                                    painter.rect_filled(r, 0.0, col.gamma_multiply(0.6));
                                }
                            }
                            let red = Stroke::new(2.0, Color32::from_rgb(220, 30, 30));
                            for (s, _) in fisb.shapes.values() {
                                let pts: Vec<(f64, f64)> = s["points"].as_array().into_iter().flatten().filter_map(|p| Some((p[0].as_f64()?, p[1].as_f64()?))).collect();
                                let Some(&first) = pts.first() else { continue };
                                let c = pt(first.0, first.1);
                                match s["shape"].as_str() {
                                    Some("polygon") => polyline(&[pts.as_slice(), &[first]].concat(), red),
                                    Some("line") => polyline(&pts, red),
                                    Some("circle") => {
                                        let nm = s["radius_nm"].as_f64().unwrap_or(0.0);
                                        painter.circle_stroke(c, (pt(first.0 + nm / 60.0, first.1) - c).length(), red);
                                    }
                                    _ => {
                                        painter.circle_stroke(c, 4.0, red);
                                    }
                                }
                                let label = format!("{} {}", s["type"].as_str().unwrap_or(""), s["label"].as_str().map_or_else(|| s["number"].to_string(), str::to_string));
                                painter.text(c + Vec2::new(4.0, -4.0), egui::Align2::LEFT_BOTTOM, label, egui::FontId::proportional(11.0), Color32::from_rgb(220, 30, 30));
                            }
                        }
                        // One dot per group, a count on groups, and a label only where it overlaps none
                        // drawn before (the picked one's group comes first, so its label always shows).
                        let mut taken: Vec<egui::Rect> = Vec::new();
                        for g in &groups {
                            let c = screen[g[0]];
                            if !painter.clip_rect().expand(80.0).contains(c) {
                                continue;
                            }
                            let first = stations[g[0]];
                            let picked_here = picked_i.is_some_and(|p| g.contains(&p));
                            let r = if g.len() == 1 { 5.0 } else { 9.0 };
                            if picked_here {
                                painter.circle_stroke(c, r + 7.0, Stroke::new(2.0, theme::ACCENT));
                            }
                            let col = if g.iter().all(|&i| stations[i].3 == first.3) { first.3 } else { Color32::from_gray(110) };
                            painter.circle_filled(c, r, col);
                            painter.circle_stroke(c, r, Stroke::new(1.0, Color32::BLACK));
                            let label = match (g.len(), picked_i.filter(|_| picked_here)) {
                                (1, _) => short(&first.2).to_string(),
                                (n, Some(p)) => format!("{} and {} more", short(&stations[p].2), n - 1),
                                (n, None) => format!("{n} here"),
                            };
                            if g.len() > 1 {
                                painter.text(c, egui::Align2::CENTER_CENTER, g.len().to_string(), egui::FontId::proportional(10.5), Color32::WHITE);
                            }
                            let galley = painter.layout_no_wrap(label, egui::FontId::proportional(11.5), Color32::BLACK);
                            let at = egui::Rect::from_min_size(c + Vec2::new(r + 3.0, -galley.size().y / 2.0), galley.size());
                            if !taken.iter().any(|t| t.intersects(at)) {
                                painter.galley(at.min, galley, Color32::BLACK);
                                taken.push(at);
                            }
                        }
                        if kind == MapKind::Drones {
                            for d in drones.drones.iter().filter(|d| map.picked.as_deref() == Some(d.2.replace('\n', " · ").as_str())) {
                                painter.circle_stroke(pt(d.0.0, d.0.1), 14.0, Stroke::new(2.0, theme::ACCENT));
                            }
                            crate::ui::drones::paint(painter, &pt, &drones);
                        }
                        if areas_kind {
                            crate::ui::areas::paint(painter, &pt, watch_areas, map.draft.as_ref());
                        }
                        if kind == MapKind::Balloons {
                            crate::ui::sonde::paint_predictions(painter, &pt, &predictions);
                        }
                        crate::ui::position::paint(painter, &pt, &fixes);
                        // Labels never overlap: the selected aircraft's is drawn first, so it always
                        // shows; any other that would cover one already drawn is left out (click the
                        // aircraft to see it).
                        let mut taken: Vec<egui::Rect> = Vec::new();
                        let mut order: Vec<_> = located.iter().collect();
                        order.sort_by_key(|p| map.selected.as_deref() != Some(p.a.icao.as_str()));
                        for p in order {
                            if map.selected.as_deref() == Some(p.a.icao.as_str()) {
                                let c = projector.project(lat_lon(p.a.lat.unwrap(), p.a.lon.unwrap())).to_pos2();
                                painter.circle_stroke(c, 16.0, Stroke::new(2.0, theme::ACCENT));
                            }
                            let pts: Vec<egui::Pos2> = p
                                .trail
                                .iter()
                                .map(|(la, lo)| projector.project(lat_lon(*la, *lo)).to_pos2())
                                .collect();
                            if pts.len() > 1 {
                                painter.add(egui::Shape::line(
                                    pts,
                                    Stroke::new(1.5, theme::ACCENT.linear_multiply(0.6)),
                                ));
                            }
                            let pos = projector
                                .project(lat_lon(p.a.lat.unwrap(), p.a.lon.unwrap()))
                                .to_pos2();
                            let heading = p.a.track_deg.unwrap_or(0.0).to_radians() as f32;
                            let rot = |v: Vec2| {
                                egui::pos2(
                                    pos.x + v.x * heading.cos() - v.y * heading.sin(),
                                    pos.y + v.x * heading.sin() + v.y * heading.cos(),
                                )
                            };
                            let shape = [
                                Vec2::new(0.0, -11.0),
                                Vec2::new(7.0, 8.0),
                                Vec2::new(0.0, 4.0),
                                Vec2::new(-7.0, 8.0),
                            ]
                            .map(rot)
                            .to_vec();
                            let age = now - p.seen;
                            let (state, fill) = track_state(age);
                            painter.add(egui::Shape::convex_polygon(
                                shape,
                                fill,
                                Stroke::new(1.0, Color32::BLACK),
                            ));
                            let mut label = format!(
                                "{}\n{}",
                                p.a.callsign
                                    .clone()
                                    .filter(|c| !c.is_empty())
                                    .unwrap_or_else(|| p.a.icao.clone()),
                                p.a.altitude_ft
                                    .map(|a| format!("{a} ft"))
                                    .unwrap_or_default()
                            );
                            // Once it is no longer live, say so and how long ago it was heard.
                            if state != "live" {
                                label += &format!("\n{state}, {}", ago(age));
                            }
                            let galley = painter.layout_no_wrap(
                                label,
                                egui::FontId::proportional(11.5),
                                Color32::BLACK,
                            );
                            let at = pos + Vec2::new(10.0, -6.0);
                            let rect = egui::Rect::from_min_size(at, galley.size()).expand(3.0);
                            if !taken.iter().any(|r| r.intersects(rect)) {
                                painter.rect_filled(rect, 0.0, Color32::from_white_alpha(215));
                                painter.galley(at, galley, Color32::BLACK);
                                taken.push(rect);
                            }
                        }
                        if kind == MapKind::Aircraft {
                            let local: Vec<String> = located.iter().map(|p| p.a.icao.to_ascii_lowercase()).collect();
                            paint_traffic_labels(painter, &pt, md, resp.hover_pos(), &local, &mut taken);
                        }
                        if let Some((la, lo)) = new_loc.or(my_loc) {
                            crate::ui::location::paint_pin(painter, pt(la, lo));
                        }
                        // A clicked group's list: pick one, or zoom in when they are spread out.
                        if let Some((at, names, spread)) = map.cluster.clone() {
                            let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
                            egui::Area::new(egui::Id::unique("map_group"))
                                .order(egui::Order::Foreground)
                                .fixed_pos(at + Vec2::new(12.0, 12.0))
                                .show(ui.ctx(), |ui| {
                                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                                        ui.label(RichText::new(format!("{} here", names.len())).strong());
                                        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                            for n in &names {
                                                if ui.selectable_label(map.picked.as_deref() == Some(n.as_str()), n).clicked() {
                                                    map.picked = Some(n.clone());
                                                    close = true;
                                                }
                                            }
                                        });
                                        if let Some(c) = spread
                                            && ui.button("🔍  Zoom in").on_hover_text("Zoom in until they stand apart").clicked()
                                        {
                                            zoom_to = Some(c);
                                            close = true;
                                        }
                                    });
                                });
                            if close {
                                map.cluster = None;
                            }
                        }
                        // A clicked airport's frequencies: each one tunes the radio there, in AM.
                        if let Some((at, name, freqs)) = map.airport.clone() {
                            let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
                            egui::Area::new(egui::Id::unique("map_airport"))
                                .order(egui::Order::Foreground)
                                .fixed_pos(at + Vec2::new(12.0, 12.0))
                                .show(ui.ctx(), |ui| {
                                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                                        ui.label(RichText::new(name).strong());
                                        for (ty, mhz) in &freqs {
                                            if ui
                                                .add_enabled(can_tune, egui::Button::new(format!("{ty}  {mhz:.3} MHz")))
                                                .on_hover_text("Tune the radio here, in AM")
                                                .on_disabled_hover_text("Open a radio first")
                                                .clicked()
                                            {
                                                tune_airport = Some(mhz * 1e6);
                                                close = true;
                                            }
                                        }
                                    });
                                });
                            if close {
                                map.airport = None;
                            }
                        }
                        // OpenStreetMap licence: attribution must be visible.
                        let r = ui.max_rect();
                        painter.text(
                            r.right_bottom() - Vec2::new(6.0, 4.0),
                            egui::Align2::RIGHT_BOTTOM,
                            &if kind == MapKind::Ships && md.digitraffic {
                                format!("© OpenStreetMap contributors · {}", crate::ui::mapdata::DIGITRAFFIC_CREDIT)
                            } else {
                                "© OpenStreetMap contributors".to_string()
                            },
                            egui::FontId::proportional(11.0),
                            Color32::from_gray(40),
                        );
                    },
                );
                if let Some((la, lo)) = zoom_to {
                    map.memory.center_at(lat_lon(la, lo));
                    let _ = map.memory.set_zoom(map.memory.zoom() + 2.0);
                }
            });
        if clear_heard {
            self.prefs.where_heard.clear();
        }
        if clear_now {
            self.clear_map(kind);
        }
        if let Some(hz) = tune_airport {
            self.tune_am(hz);
        }
        if let Some(k) = switch {
            ui.data_mut(|d| d.insert_persisted(egui::Id::unique("map_kind"), k));
        }
        if try_demo {
            self.open_demo();
        }
        if let Some(j) = journey {
            self.map_journey(j);
        }
        if let Some(s) = new_area {
            crate::ui::areas::add(&mut self.prefs.watch_areas, s);
        }
        if let Some((la, lo)) = new_loc {
            self.prefs.location = Some((la, lo));
            self.space.computed = 0.0;
        }
        if let Some(a) = space_action {
            self.apply_space(a);
        }
        if let Some(icao) = open_instr {
            self.show_instruments = Some(icao);
        }
    }

    /// Cockpit-style instrument view for the selected aircraft: a PFD (altitude, ground speed,
    /// track and vertical-rate gauges) and a small ND (track vector plus nearby traffic).
    pub(crate) fn instruments_window(&mut self, ctx: &egui::Context) {
        let Some(icao) = self.show_instruments.clone() else {
            return;
        };
        let Some(plane) = self.rig.aircraft.get(&icao) else {
            // The aircraft timed out: close the view.
            self.show_instruments = None;
            return;
        };
        let a = plane.a.clone();
        // Nearby traffic for the ND: every located aircraft, flagged if it is the selected one.
        let traffic: Vec<(f64, f64, bool)> = self
            .rig
            .aircraft
            .values()
            .filter_map(|q| Some((q.a.lat?, q.a.lon?, q.a.icao == icao)))
            .collect();
        let mut open = true;
        let title = format!(
            "✈  {}",
            a.callsign.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| a.icao.clone())
        );
        let (home, seen_s) = (self.prefs.location, self.now - plane.seen);
        self.managed_window(ctx, "instruments", &title, &mut open, [820.0, 420.0], |app, ui| {
            if instruments_body(ui, &a, &traffic, home, seen_s) {
                app.show_map_on(MapKind::Aircraft);
            }
        });
        if !open {
            self.show_instruments = None;
        }
    }
}

/// The cockpit view of one aircraft: who it is on top, then its instruments side by side, all the
/// same height with the name above and the reading below. ADS-B carries no attitude, so there is
/// no horizon. Returns true when "Back to map" was pressed.
fn instruments_body(ui: &mut egui::Ui, a: &Aircraft, traffic: &[(f64, f64, bool)], home: Option<(f64, f64)>, seen_s: f64) -> bool {
    use egui::{Align2, FontId, Pos2, Rect, Sense, StrokeKind, pos2};
    const H: f32 = 180.0;

    // Who and where.
    let mut back = false;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let name = a.callsign.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| a.icao.clone());
        ui.label(RichText::new(format!("✈  {name}")).size(22.0).strong().color(theme::TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            back = ui.button("‹  Back to map").on_hover_text("This view stays open as a tab").clicked();
        });
    });
    let mut facts = vec![format!("ICAO {}", a.icao)];
    if let Some(sq) = a.squawk {
        let why = match sq {
            7500 => " (hijack)",
            7600 => " (radio failure)",
            7700 => " (emergency)",
            _ => "",
        };
        facts.push(format!("squawk {sq:04}{why}"));
    }
    if let Some(pos) = a.lat.zip(a.lon) {
        if let Some(h) = home {
            facts.push(format!("{:.1} km from you", crate::ui::decoders::distance_km(h, pos)));
        }
        facts.push(crate::ui::location::format(pos.0, pos.1));
    }
    facts.extend(a.emergency.as_ref().map(|e| format!("emergency: {e}")));
    facts.extend(a.on_ground.then(|| "on the ground".to_string()));
    facts.push(format!("heard {:.0} s ago", seen_s.max(0.0)));
    ui.label(RichText::new(facts.join("   ·   ")).color(theme::TEXT_DIM));
    ui.add_space(10.0);

    // One instrument: its name above, a box `w` wide and H high, the reading below.
    let column = |ui: &mut egui::Ui, w: f32, name: &str, tip: &str, value: String, draw: &dyn Fn(&egui::Painter, Rect)| {
        ui.allocate_ui_with_layout(Vec2::new(w, H + 70.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.label(RichText::new(name).small().color(theme::TEXT_DIM));
            let (r, resp) = ui.allocate_exact_size(Vec2::new(w, H), Sense::hover());
            resp.on_hover_text(tip);
            let p = ui.painter_at(r);
            p.rect_filled(r, 0.0, theme::RAISED);
            p.rect_stroke(r, 0.0, Stroke::new(1.0, theme::BORDER), StrokeKind::Inside);
            draw(&p, r);
            ui.add_space(6.0);
            ui.label(RichText::new(value).size(18.0).strong().color(theme::TEXT));
        });
    };
    // A vertical tape filled to `frac` of its range, with its range written at both ends.
    let tape = |p: &egui::Painter, r: Rect, frac: Option<f32>, col: Color32, top: &str, bottom: &str, mid: bool| {
        for i in 0..=8 {
            let y = r.top() + r.height() * i as f32 / 8.0;
            p.line_segment([pos2(r.left(), y), pos2(r.left() + 6.0, y)], Stroke::new(1.0, theme::TEXT_FAINT));
        }
        if mid {
            p.line_segment([pos2(r.left(), r.center().y), pos2(r.right(), r.center().y)], Stroke::new(1.0, theme::TEXT_FAINT));
        }
        if let Some(f) = frac {
            let y = r.bottom() - f.clamp(0.0, 1.0) * r.height();
            let from = if mid { r.center().y } else { r.bottom() };
            p.rect_filled(Rect::from_x_y_ranges(r.x_range(), y.min(from)..=y.max(from)), 0.0, col.linear_multiply(0.22));
            p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(2.0, col));
        }
        let f = FontId::proportional(10.0);
        p.text(r.right_top() + Vec2::new(-4.0, 4.0), Align2::RIGHT_TOP, top, f.clone(), *theme::TEXT_FAINT);
        p.text(r.right_bottom() + Vec2::new(-4.0, -4.0), Align2::RIGHT_BOTTOM, bottom, f, *theme::TEXT_FAINT);
    };
    let or_dash = |v: Option<String>, unit: &str| v.unwrap_or_else(|| format!("— {unit}"));

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let alt = a.altitude_ft;
        column(ui, 90.0, "Altitude", "Barometric altitude", or_dash(alt.map(|v| format!("{v} ft")), "ft"), &|p, r| {
            tape(p, r, alt.map(|v| v as f32 / 45_000.0), *theme::ACCENT, "45 000", "0", false)
        });
        let spd = a.speed_kt;
        column(ui, 90.0, "Ground speed", "Speed over the ground", or_dash(spd.map(|v| format!("{v:.0} kt")), "kt"), &|p, r| {
            tape(p, r, spd.map(|v| v as f32 / 600.0), *theme::GOOD, "600", "0", false)
        });
        let trk = a.track_deg;
        column(ui, H, "Track", "Direction of travel over the ground", or_dash(trk.map(|v| format!("{v:.0}°")), "°"), &|p, r| {
            let c = r.center();
            let rad = r.width().min(r.height()) / 2.0 - 12.0;
            p.circle_stroke(c, rad, Stroke::new(1.0, theme::BORDER));
            for deg in (0..360).step_by(30) {
                let a = (deg as f32 - 90.0).to_radians();
                let d = Vec2::new(a.cos(), a.sin());
                p.line_segment([c + d * (rad - 5.0), c + d * rad], Stroke::new(1.0, theme::TEXT_FAINT));
            }
            for (deg, lbl) in [(0.0, "N"), (90.0, "E"), (180.0, "S"), (270.0, "W")] {
                let a = (deg as f32 - 90.0).to_radians();
                p.text(c + Vec2::new(a.cos(), a.sin()) * (rad - 15.0), Align2::CENTER_CENTER, lbl, FontId::proportional(11.0), *theme::TEXT_DIM);
            }
            if let Some(t) = trk {
                let ang = (t as f32 - 90.0).to_radians();
                let dir = Vec2::new(ang.cos(), ang.sin());
                let base = Vec2::new(-dir.y, dir.x) * 7.0;
                p.add(egui::Shape::convex_polygon(
                    vec![c + dir * (rad - 4.0), c - dir * 6.0 + base, c - dir * 6.0 - base],
                    theme::WARN,
                    Stroke::new(1.0, Color32::BLACK),
                ));
            }
        });
        let vr = a.vrate_fpm;
        column(ui, 90.0, "Climb", "Vertical rate: above the middle line climbing, below it descending", or_dash(vr.map(|v| format!("{v:+} ft/min")), "ft/min"), &|p, r| {
            tape(p, r, vr.map(|v| 0.5 + (v as f32 / 12_000.0).clamp(-0.5, 0.5)), *theme::ACCENT, "+6000", "−6000", true)
        });
        let lat_lon_now = a.lat.zip(a.lon);
        column(ui, H, "Around it (80 NM)", "Plan view: this aircraft in the middle, north up, other aircraft as dots; the line is one minute ahead", match lat_lon_now {
            Some(_) => format!("{} nearby", traffic.iter().filter(|t| !t.2).count()),
            None => "no position yet".into(),
        }, &|p, r| {
            let c = r.center();
            let range_nm = 80.0_f32;
            let scale = (r.width() / 2.0 - 8.0) / range_nm;
            for ring in [range_nm / 2.0, range_nm] {
                p.circle_stroke(c, ring * scale, Stroke::new(1.0, theme::BORDER));
            }
            p.text(c - Vec2::new(0.0, range_nm / 2.0 * scale), Align2::CENTER_BOTTOM, "40", FontId::proportional(9.0), *theme::TEXT_FAINT);
            p.text(r.center_top() + Vec2::new(0.0, 3.0), Align2::CENTER_TOP, "N", FontId::proportional(10.0), *theme::TEXT_DIM);
            let Some((lat, lon)) = lat_lon_now else {
                p.text(c, Align2::CENTER_CENTER, "No position yet", FontId::proportional(12.0), *theme::TEXT_DIM);
                return;
            };
            let coslat = lat.to_radians().cos() as f32;
            let to_screen = |la: f64, lo: f64| -> Pos2 {
                let dn = ((la - lat) * 60.0) as f32;
                let de = ((lo - lon) * 60.0) as f32 * coslat;
                c + Vec2::new(de * scale, -dn * scale)
            };
            for (la, lo, _) in traffic.iter().filter(|t| !t.2) {
                let at = to_screen(*la, *lo);
                if r.contains(at) {
                    p.circle_filled(at, 3.0, theme::TEXT_DIM);
                }
            }
            let ang = (a.track_deg.unwrap_or(0.0) as f32 - 90.0).to_radians();
            let dir = Vec2::new(ang.cos(), ang.sin());
            if let Some(spd) = a.speed_kt {
                let ahead = c + dir * ((spd as f32 / 60.0) * scale).min(r.width() / 2.0 - 8.0);
                p.line_segment([c, ahead], Stroke::new(1.5, theme::WARN));
            }
            let side = Vec2::new(-dir.y, dir.x) * 6.0;
            p.add(egui::Shape::convex_polygon(
                vec![c + dir * 9.0, c - dir * 5.0 + side, c - dir * 5.0 - side],
                theme::WARN,
                Stroke::new(1.0, Color32::BLACK),
            ));
        });
    });
    back
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn markers_close_on_screen_group_with_the_picked_one_first() {
        let p = |x: f32, y: f32| egui::pos2(x, y);
        let pts = [p(0.0, 0.0), p(5.0, 3.0), p(300.0, 0.0), p(10.0, -6.0)];
        assert_eq!(group(&pts, None, 18.0), vec![vec![0, 1, 3], vec![2]]);
        // The picked one leads its group, and its group comes first.
        assert_eq!(group(&pts, Some(2), 18.0), vec![vec![2], vec![0, 1, 3]]);
        assert_eq!(group(&pts, Some(3), 18.0), vec![vec![3, 0, 1], vec![2]]);
        assert_eq!(short("Meter KAM 75209984 · heard strongest here, -43 dB"), "Meter KAM 75209984");
    }

    #[test]
    fn ago_in_words() {
        assert_eq!(ago(-1.0), "0 s ago");
        assert_eq!(ago(59.9), "59 s ago");
        assert_eq!(ago(150.0), "2 min ago");
        assert_eq!(ago(7300.0), "2 h ago");
    }

    #[test]
    fn track_state_from_age() {
        assert_eq!(track_state(0.0).0, "live");
        assert_eq!(track_state(14.9).0, "live");
        assert_eq!(track_state(15.0).0, "coasting");
        assert_eq!(track_state(59.9).0, "coasting");
        assert_eq!(track_state(60.0).0, "ended");
    }

    #[test]
    fn heat_map_cells_and_weights() {
        let mut h = Heat::default();
        h.add(55.01, 12.01);
        h.add(55.02, 12.02);
        h.add(56.0, 13.0);
        let mut cells: Vec<_> = h.cells().collect();
        cells.sort_by(|a, b| a.0.0.total_cmp(&b.0.0));
        assert_eq!(cells.len(), 2);
        assert!((cells[0].0.0 - 55.0).abs() < 1e-9 && (cells[0].1.0 - 55.05).abs() < 1e-9);
        assert_eq!(cells[0].2, 1.0);
        assert!((cells[1].2 - 2f32.ln() / 3f32.ln()).abs() < 1e-6);
    }

    #[test]
    fn acars_only_aircraft_are_listed_once() {
        let msg = |t: f64, icao: &str, flight: &str, reg: &str| (t, format!("{flight} {reg}"), json!({"label": "H1", "icao": icao, "flight": flight, "reg": reg}));
        let logs = [
            msg(3.0, "", "SK123", "SE-ROA"),
            msg(2.0, "", "SK123", "SE-ROA"),
            msg(1.5, "4ACA01", "", ""),
            // Matches the ADS-B aircraft by address and by callsign: not listed.
            msg(1.0, "45AC12", "XX1", ""),
            msg(0.5, "", "DLH4AB", ""),
            (0.4, "not ACARS".into(), json!({"text": "x"})),
        ];
        let planes = [("45ac12", None), ("400000", Some("DLH4AB  "))];
        let got = acars_only(logs.iter(), &planes);
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!((got[0].name.as_str(), got[0].seen, got[0].count), ("SK123 · SE-ROA", 3.0, 2));
        assert_eq!((got[1].name.as_str(), got[1].count), ("4ACA01", 1));
    }
}
