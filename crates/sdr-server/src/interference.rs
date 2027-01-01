//! GNSS interference on `rustsdr serve`: the desktop app's detectors ([`sdr_session::gnss`],
//! [`sdr_session::ais_spoof`], [`sdr_session::gnss_health`]) fed from the decoders the server runs
//! (`--decode adsb`, `ais` or `gnss`), the cells per hour and day ([`sdr_session::gnss_cells`]) kept
//! in a file ring, and all of it as GeoJSON for `GET /api/interference` and MQTT.

use sdr_session::gnss::Episode;
use sdr_session::gnss_cells::{Cell, Cells, DAY, Kind, disk};
use serde_json::{Value, json};
use std::path::PathBuf;

pub struct Interference {
    gnss: sdr_session::gnss::Interference,
    ais: sdr_session::ais_spoof::Spoof,
    health: sdr_session::gnss_health::Health,
    cells: Cells,
    /// The file ring's folder (None keeps nothing on disk), its days kept, and the UTC day last pruned.
    dir: Option<PathBuf>,
    keep_days: u32,
    pruned: i64,
}

impl Interference {
    pub fn new(dir: Option<PathBuf>, keep_days: u32) -> Self {
        Self { gnss: Default::default(), ais: Default::default(), health: Default::default(), cells: Cells::default(), dir, keep_days, pruned: 0 }
    }

    /// Feed one decoder message at Unix time `now`. Returns the cells of the hours and days that
    /// closed (already written to the file ring), for MQTT.
    pub fn on_event(&mut self, kind: &str, p: &Value, now: f64) -> Vec<Cell> {
        match kind {
            "aircraft" => {
                if let Ok(a) = serde_json::from_value::<sdr_ch_adsb::Aircraft>(p.clone())
                    && !a.gone
                    && let (Some(lat), Some(lon)) = (a.lat, a.lon)
                {
                    let bad = (a.nic.is_some() || a.nac_p.is_some() || a.gnss_baro_ft.is_some())
                        && self.gnss.observe(&sdr_session::gnss::Report { icao: a.icao.clone(), lat, lon, nic: a.nic.unwrap_or(15), nacp: a.nac_p, baro_gnss_ft: a.gnss_baro_ft, now });
                    self.gnss.tick(now);
                    self.cells.observe(Kind::Aircraft, &a.icao, lat, lon, bad, now);
                }
            }
            "ais" => {
                if let (Some(mmsi), Some(lat), Some(lon)) = (p["mmsi"].as_u64().and_then(|m| u32::try_from(m).ok()), p["lat"].as_f64(), p["lon"].as_f64()) {
                    let bad = self.ais.observe(&sdr_session::ais_spoof::Report { mmsi, lat, lon, now });
                    self.ais.tick(now);
                    self.cells.observe(Kind::Ship, &mmsi.to_string(), lat, lon, bad, now);
                }
            }
            "gnss" => {
                let cn0: Vec<f64> = p["svs"].as_array().into_iter().flatten().filter_map(|s| s["cn0"].as_f64()).filter(|c| *c > 0.0).collect();
                self.health.update(cn0.len(), if cn0.is_empty() { 0.0 } else { cn0.iter().sum::<f64>() / cn0.len() as f64 });
                if let (Some(week), Some(tow)) = (p["clock"]["gps_week"].as_f64(), p["clock"]["tow_s"].as_f64()) {
                    self.health.clock(week * 604_800.0 + tow, now);
                }
                if let (Some(lat), Some(lon)) = (p["fix"]["lat"].as_f64(), p["fix"]["lon"].as_f64()) {
                    self.health.fix(lat, lon, now);
                    self.cells.observe(Kind::Station, "this receiver", lat, lon, self.health.degraded(), now);
                }
            }
            _ => return Vec::new(),
        }
        let closed = self.cells.take_closed(now);
        if let Some(dir) = &self.dir {
            let _ = disk::append(dir, &closed);
            let day = (now as i64).div_euclid(DAY);
            if day != self.pruned {
                self.pruned = day;
                let _ = disk::prune(dir, now, self.keep_days);
            }
        }
        closed
    }

    /// Cells (kept and still open) and episodes that overlap [`from`, `to`) (Unix seconds), in a
    /// west, south, east, north box if given, as GeoJSON.
    pub fn query(&self, from: i64, to: i64, bbox: Option<[f64; 4]>) -> Value {
        let mut cells = self.dir.as_deref().map(|d| disk::load(d, from, to)).unwrap_or_default();
        cells.extend(self.cells.current().into_iter().filter(|c| c.overlaps(from, to)));
        cells.retain(|c| bbox.is_none_or(|b| c.within(b)));
        let mut episodes = Vec::new();
        for (source, active, past) in [("adsb", self.gnss.active(), self.gnss.past()), ("ais", self.ais.active(), self.ais.past())] {
            episodes.extend(active.into_iter().map(|e| (source, true, e)));
            episodes.extend(past.iter().cloned().map(|e| (source, false, e)));
        }
        episodes.retain(|(_, _, e)| (e.start as i64) < to && e.last as i64 >= from && bbox.is_none_or(|[w, s, ea, n]| (s..=n).contains(&e.lat) && (w..=ea).contains(&e.lon)));
        geojson(&cells, &episodes)
    }

    /// The episodes happening now, for the MQTT message beside closed cells.
    pub fn active(&self) -> Vec<(&'static str, bool, Episode)> {
        self.gnss.active().into_iter().map(|e| ("adsb", true, e)).chain(self.ais.active().into_iter().map(|e| ("ais", true, e))).collect()
    }
}

/// A GeoJSON FeatureCollection: each cell a polygon with its counts, share degraded and level; each
/// episode (source, whether still open, the episode) a point.
pub fn geojson(cells: &[Cell], episodes: &[(&str, bool, Episode)]) -> Value {
    let mut features: Vec<Value> = cells
        .iter()
        .map(|c| {
            let ((s, w), (n, e)) = c.corners();
            json!({
                "type": "Feature",
                "geometry": { "type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]] },
                "properties": {
                    "kind": "cell", "period": if c.period == DAY { "day" } else { "hour" }, "start": c.start, "end": c.start + c.period,
                    "aircraft": c.seen[0], "aircraft_degraded": c.bad[0], "ships": c.seen[1], "ships_degraded": c.bad[1],
                    "stations": c.seen[2], "stations_degraded": c.bad[2], "share_degraded": c.share(), "level": c.level().name(),
                }
            })
        })
        .collect();
    features.extend(episodes.iter().map(|(source, active, e)| {
        json!({
            "type": "Feature",
            "geometry": { "type": "Point", "coordinates": [e.lon, e.lat] },
            "properties": { "kind": "episode", "source": source, "active": active, "start": e.start, "end": e.last, "peak": e.peak }
        })
    }));
    json!({ "type": "FeatureCollection", "features": features })
}

/// A `bbox` query value: west,south,east,north in degrees.
pub fn bbox(s: &str) -> Result<[f64; 4], String> {
    let v: Vec<f64> = s.split(',').map(|x| x.trim().parse::<f64>()).collect::<Result<_, _>>().map_err(|_| "bbox must be four numbers: west,south,east,north")?;
    match v[..] {
        [w, s, e, n] if w <= e && s <= n && (-180.0..=180.0).contains(&w) && (-180.0..=180.0).contains(&e) && (-90.0..=90.0).contains(&s) && (-90.0..=90.0).contains(&n) => Ok([w, s, e, n]),
        _ => Err("bbox must be west,south,east,north in degrees, west ≤ east and south ≤ north".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: f64 = 1_700_006_400.0;

    fn plane(icao: &str, lat: f64, lon: f64, nic: u8) -> Value {
        json!({ "icao": icao, "lat": lat, "lon": lon, "nic": nic })
    }

    #[test]
    fn decodes_become_cells_and_an_episode_in_geojson() {
        let mut i = Interference::new(None, 30);
        // Three degraded aircraft in one ~50 km area open an episode; one good one is counted too.
        for (n, icao) in ["A", "B", "C"].iter().enumerate() {
            i.on_event("aircraft", &plane(icao, 50.01, 8.01, 0), T0 + n as f64);
        }
        i.on_event("aircraft", &plane("G", 50.02, 8.02, 9), T0 + 3.0);
        i.on_event("ais", &json!({ "mmsi": 211000000u32, "lat": 54.0, "lon": 10.0 }), T0 + 4.0);
        i.on_event("tones", &json!({}), T0 + 5.0);
        let g = i.query(T0 as i64 - 10, T0 as i64 + 10, None);
        assert_eq!(g["type"], "FeatureCollection");
        let f = g["features"].as_array().unwrap();
        let cell = |period: &str, lat: f64| f.iter().find(|x| x["properties"]["period"] == period && x["geometry"]["coordinates"][0][0][1].as_f64().unwrap() <= lat && lat < x["geometry"]["coordinates"][0][2][1].as_f64().unwrap()).unwrap();
        let p = &cell("hour", 50.01)["properties"];
        assert_eq!((p["aircraft"].as_u64(), p["aircraft_degraded"].as_u64(), p["level"].as_str()), (Some(4), Some(3), Some("much")));
        assert_eq!(cell("day", 54.0)["properties"]["ships"], 1);
        // The polygon is closed, lon before lat.
        let ring = cell("hour", 50.01)["geometry"]["coordinates"][0].as_array().unwrap().clone();
        assert_eq!(ring.first(), ring.last());
        assert!((ring[0][0].as_f64().unwrap() - 8.0).abs() < 1e-9);
        let ep: Vec<&Value> = f.iter().filter(|x| x["properties"]["kind"] == "episode").collect();
        assert_eq!(ep.len(), 1);
        assert_eq!((ep[0]["properties"]["source"].as_str(), ep[0]["properties"]["active"].as_bool(), ep[0]["properties"]["peak"].as_u64()), (Some("adsb"), Some(true), Some(3)));
        // A box away from both leaves nothing; a time range before it too.
        assert!(i.query(T0 as i64 - 10, T0 as i64 + 10, Some([0.0, 0.0, 1.0, 1.0]))["features"].as_array().unwrap().is_empty());
        assert!(i.query(0, 1000, None)["features"].as_array().unwrap().is_empty());
    }

    #[test]
    fn closed_hours_go_to_the_file_ring_and_come_back() {
        let dir = std::env::temp_dir().join(format!("rustsdr-serve-interference-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut i = Interference::new(Some(dir.clone()), 30);
        i.on_event("aircraft", &plane("A", 50.0, 8.0, 9), T0);
        let closed = i.on_event("aircraft", &plane("B", 50.0, 8.0, 9), T0 + 3_600.0);
        assert_eq!(closed.len(), 1);
        // A fresh server reads the closed hour back from disk.
        let again = Interference::new(Some(dir.clone()), 30);
        assert_eq!(again.query(T0 as i64, T0 as i64 + 1, None)["features"].as_array().unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bbox_is_checked() {
        assert_eq!(bbox("7,49,9,51.5"), Ok([7.0, 49.0, 9.0, 51.5]));
        for bad in ["7,49,9", "a,b,c,d", "9,49,7,51", "7,49,9,95"] {
            assert!(bbox(bad).is_err(), "{bad}");
        }
    }
}
