//! RDS-TMC traffic messages in the Listen tab, under the station info. A message names its place
//! by a number in the station's location table (LCL). The tables are the road authorities' own
//! data: the user downloads theirs (a zip in the TMC exchange format, ISO 14819-3) and opens it
//! here; it is kept in the settings folder, never shipped. Without one the number is shown.

use super::theme;
use crate::app::App;
use crate::platform::{Got, Pending, Store};
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::collections::HashMap;

/// A place in a location table: its name (road number and place name) and position.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Loc {
    pub name: String,
    pub pos: Option<(f64, f64)>,
}

#[derive(Default)]
pub(crate) struct Tmc {
    /// Location tables by table number, once looked for in the settings folder (None: none kept).
    tables: HashMap<u8, Option<HashMap<u16, Loc>>>,
    pick: Option<Pending<(String, Vec<u8>)>>,
}

fn file(ltn: u8) -> String {
    format!("lcl_{ltn}.txt")
}

/// Text as UTF-8, else ISO 8859-1 (what most exchange-format tables use).
#[cfg(not(target_arch = "wasm32"))] // opened from a desktop file picker only
fn text(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

/// Rows of one exchange-format file: ';'-separated with a header line, by column name.
#[cfg(not(target_arch = "wasm32"))] // opened from a desktop file picker only
fn rows(text: &str) -> Vec<HashMap<String, String>> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let Some(head) = lines.next() else { return Vec::new() };
    let head: Vec<String> = head.trim_start_matches('\u{feff}').split(';').map(|h| h.trim().to_uppercase()).collect();
    lines
        .map(|l| head.iter().cloned().zip(l.split(';').map(|v| v.trim().to_string())).collect())
        .collect()
}

/// Reads a location table from its exchange-format files (name, text): POINTS.DAT and NAMES.DAT,
/// with ROADS.DAT for road numbers. Gives its table number and the form kept in the settings
/// folder: one "code;name;lat;lon" line per point.
#[cfg(not(target_arch = "wasm32"))] // opened from a desktop file picker only
pub(crate) fn lcl_from_files(files: &[(String, String)]) -> Result<(u8, String), String> {
    let get = |n: &str| files.iter().find(|(f, _)| f.to_uppercase().ends_with(n)).map(|(_, t)| rows(t));
    let points = get("POINTS.DAT").ok_or("No POINTS.DAT: this is not a TMC location table in the exchange format.")?;
    let names: HashMap<String, String> =
        get("NAMES.DAT").unwrap_or_default().into_iter().filter_map(|r| Some((r.get("NID")?.clone(), r.get("NAME")?.clone()))).rev().collect();
    let roads: HashMap<String, String> =
        get("ROADS.DAT").unwrap_or_default().into_iter().filter_map(|r| Some((r.get("LCD")?.clone(), r.get("ROADNUMBER")?.clone()))).collect();
    let name = |id: Option<&String>| id.filter(|i| *i != "0").and_then(|i| names.get(i)).filter(|n| !n.is_empty());
    let coord = |v: Option<&String>| v?.trim_start_matches('+').parse::<i64>().ok().map(|v| v as f64 / 1e5);
    let mut ltn = None;
    let mut out = String::new();
    for p in &points {
        let Some(lcd) = p.get("LCD").and_then(|l| l.parse::<u16>().ok()) else { continue };
        ltn = ltn.or_else(|| p.get("TABCD")?.parse::<u8>().ok());
        let place = name(p.get("N1ID")).or_else(|| name(p.get("RNID")));
        let road = p.get("ROA_LCD").and_then(|r| roads.get(r)).filter(|r| !r.is_empty());
        let label = [road, place].into_iter().flatten().map(String::as_str).collect::<Vec<_>>().join(" ").replace(';', ",");
        let (lat, lon) = (coord(p.get("YCOORD")), coord(p.get("XCOORD")));
        let pos = lat.zip(lon).filter(|&(a, o)| a != 0.0 || o != 0.0).map_or(";".to_string(), |(a, o)| format!("{a};{o}"));
        out.push_str(&format!("{lcd};{label};{pos}\n"));
    }
    let ltn = ltn.filter(|&n| n > 0).ok_or("The table has no table number (TABCD).")?;
    Ok((ltn, out))
}

/// The kept form back: code to place.
pub(crate) fn lcl_read(text: &str) -> HashMap<u16, Loc> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split(';');
            let lcd = f.next()?.parse().ok()?;
            let name = f.next()?.to_string();
            let pos = f.next().and_then(|a| a.parse().ok()).zip(f.next().and_then(|o| o.parse().ok()));
            Some((lcd, Loc { name, pos }))
        })
        .collect()
}

/// The .DAT files of a zipped table.
#[cfg(not(target_arch = "wasm32"))]
fn unzip(bytes: &[u8]) -> Result<Vec<(String, String)>, String> {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| format!("Not a zip file ({e})."))?;
    let mut files = Vec::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| e.to_string())?;
        let name = f.name().map_err(|e| e.to_string())?.into_owned();
        if name.to_uppercase().ends_with(".DAT") {
            let mut b = Vec::new();
            f.read_to_end(&mut b).map_err(|e| e.to_string())?;
            files.push((name, text(&b)));
        }
    }
    Ok(files)
}

impl App {
    /// The station's traffic messages, newest first, with their places named once the location
    /// table is open.
    pub(crate) fn tmc_panel(&mut self, ui: &mut egui::Ui) {
        let Some(rds) = self.selected_channel().and_then(|c| c.heard.rds.clone()) else { return };
        let Some(msgs) = rds["tmc"].as_array().filter(|m| !m.is_empty()) else { return };
        let ltn = rds["tmc_ltn"].as_u64().map(|n| n as u8).unwrap_or(0);
        let store = Store::user().sub("tmc");
        // Tests (no audio) never read or write the user's files.
        if ltn > 0 && self.audio_enabled && !self.tmc.tables.contains_key(&ltn) {
            let t = store.read(&file(ltn)).map(|t| lcl_read(&t)).filter(|m| !m.is_empty());
            self.tmc.tables.insert(ltn, t);
        }
        let mut problem = None;
        if let Some(p) = &self.tmc.pick {
            match p.check() {
                Got::Waiting => {}
                Got::Gone => self.tmc.pick = None,
                Got::Done((_, bytes)) => {
                    self.tmc.pick = None;
                    #[cfg(not(target_arch = "wasm32"))]
                    match unzip(&bytes).and_then(|f| lcl_from_files(&f)) {
                        Ok((n, kept)) => {
                            problem = store.write(&file(n), &kept, false).err();
                            if n != ltn {
                                problem.get_or_insert(format!("That is location table {n}; this station uses table {ltn}."));
                            }
                            self.tmc.tables.insert(n, Some(lcl_read(&kept)));
                        }
                        Err(e) => problem = Some(e),
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        let _ = bytes;
                        problem = Some("Opening a location table needs the desktop app.".to_string());
                    }
                }
            }
        }
        let table = self.tmc.tables.get(&ltn).and_then(Option::as_ref);
        let mut goto = None;
        if theme::fold(
            ui,
            "Traffic messages (TMC)",
            "Road traffic messages the station sends for car navigation (RDS-TMC). Places are numbers in the country's location table; open that table to see names.",
        ) {
        for m in msgs.iter().rev() {
            ui.add(egui::Label::new(RichText::new(m["text"].as_str().unwrap_or("")).color(theme::TEXT)).wrap());
            let place = m["location"].as_u64().map(|l| l as u16);
            let loc = place.and_then(|l| table?.get(&l));
            let mut what = vec![match (place, loc) {
                (None, _) => "place encrypted by the service".to_string(),
                (Some(l), Some(loc)) if !loc.name.is_empty() => format!("{} (location {l})", loc.name),
                (Some(l), _) => format!("location {l}"),
            }];
            match m["extent"].as_i64().unwrap_or(0) {
                0 => {}
                e => what.push(format!("and {} more along the road ({})", e.abs(), if e < 0 { "negative direction" } else { "positive direction" })),
            }
            what.extend(m["length"].as_str().map(str::to_string));
            what.extend(m["duration"].as_str().map(str::to_string));
            what.extend(m["starts"].as_str().map(|t| format!("from {t}")));
            what.extend(m["until"].as_str().map(|t| format!("until {t}")));
            what.extend(m["speed_limit_kmh"].as_u64().map(|s| format!("speed limit {s} km/h")));
            if m["diversion"].as_bool() == Some(true) {
                what.push("diversion advised".into());
            }
            let route: Vec<String> = m["diversion_route"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|l| {
                table.and_then(|t| t.get(&(l as u16))).filter(|x| !x.name.is_empty()).map_or(l.to_string(), |x| x.name.clone())
            }).collect();
            if !route.is_empty() {
                what.push(format!("diversion via {}", route.join(", ")));
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(what.join(", ")).small().color(theme::TEXT_DIM));
                super::decoders::map_button(ui, loc.and_then(|l| l.pos), &mut goto);
            });
        }
        if table.is_none() && ltn > 0 && self.tmc.pick.is_none() && !cfg!(target_arch = "wasm32")
            && ui
                .button("Open location table…")
                .on_hover_text(format!("Pick the location table zip (TMC exchange format) you downloaded from your country's road authority; this station uses table {ltn}. It is kept in the settings folder. Without it places show as numbers."))
                .clicked()
        {
            self.tmc.pick = Some(crate::platform::open_file(&self.ctx, "TMC location table", &["zip"]));
        }
        }
        if goto.is_some() {
            self.rig.dec.map_goto = goto;
        }
        if let Some(e) = problem {
            self.toast(e, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_table() {
        let files = vec![
            ("lcl/NAMES.DAT".to_string(), "CID;LID;NID;NAME;NCOMMENT\n15;1;14;Käpykatu;\n15;1;20;Kehä I;\n".to_string()),
            ("lcl/ROADS.DAT".to_string(), "CID;TABCD;LCD;CLASS;TCD;STCD;ROADNUMBER;RNID\n15;1;200;L;1;0;101;20\n".to_string()),
            (
                "lcl/POINTS.DAT".to_string(),
                "CID;TABCD;LCD;RNID;N1ID;ROA_LCD;XCOORD;YCOORD\n15;1;114;14;0;200;+2492335;+6019147\n15;1;115;0;0;0;0;0\nbad;line\n".to_string(),
            ),
        ];
        let (ltn, kept) = lcl_from_files(&files).unwrap();
        assert_eq!(ltn, 1);
        let t = lcl_read(&kept);
        assert_eq!(t.len(), 2);
        assert_eq!(t[&114].name, "101 Käpykatu");
        let (lat, lon) = t[&114].pos.unwrap();
        assert!((lat - 60.19147).abs() < 1e-9 && (lon - 24.92335).abs() < 1e-9);
        assert_eq!(t[&115], Loc { name: String::new(), pos: None });
        assert!(lcl_from_files(&files[..2]).is_err());
        // ISO 8859-1 text.
        assert_eq!(text(b"K\xe4pykatu"), "Käpykatu");
    }
}
