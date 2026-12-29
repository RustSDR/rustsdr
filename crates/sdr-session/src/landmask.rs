//! A coarse land outline for the AIS land-stranding check (the GNSS-interference map, AIS part): a
//! ship reporting a position on land has a spoofed or broken GNSS. Parsed from the Natural Earth
//! land GeoJSON the app downloads on request (never bundled). Point-in-polygon is even-odd ray
//! casting with a per-polygon bounding-box pre-filter.
//!
//! shortcut: the outline is coarse, so a ship within a few km of the shore can round onto land; the
//! AIS layer needs two ships on land before it calls an area spoofed, which suppresses a lone
//! near-shore false positive. Use a finer Natural Earth tier if near-shore accuracy matters.

use serde_json::Value;

/// A ring of (lon, lat) vertices.
type Ring = Vec<(f64, f64)>;

/// Land polygons: each with its (min_lon, min_lat, max_lon, max_lat) bounding box and its rings
/// (exterior first, then any holes — lakes).
pub struct Land {
    polys: Vec<([f64; 4], Vec<Ring>)>,
}

impl Land {
    /// Parse a GeoJSON FeatureCollection of land (Polygon / MultiPolygon geometries). Errs if the
    /// text is not GeoJSON or holds no polygon.
    pub fn from_geojson(text: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let feats = v["features"].as_array().ok_or("not a GeoJSON FeatureCollection")?;
        let mut polys = Vec::new();
        for f in feats {
            let g = &f["geometry"];
            match g["type"].as_str() {
                Some("Polygon") => push_poly(&mut polys, &g["coordinates"]),
                Some("MultiPolygon") => {
                    for poly in g["coordinates"].as_array().into_iter().flatten() {
                        push_poly(&mut polys, poly);
                    }
                }
                _ => {}
            }
        }
        if polys.is_empty() {
            return Err("no land polygons in the GeoJSON".into());
        }
        Ok(Self { polys })
    }

    /// How many land polygons were read (for the UI to say it loaded).
    pub fn len(&self) -> usize {
        self.polys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.polys.is_empty()
    }

    /// Whether (lat, lon) falls on land. Even-odd over every ring of a polygon, so a point inside a
    /// hole (a lake) counts as not-land.
    pub fn on_land(&self, lat: f64, lon: f64) -> bool {
        self.polys.iter().any(|(bb, rings)| {
            lon >= bb[0]
                && lon <= bb[2]
                && lat >= bb[1]
                && lat <= bb[3]
                && rings.iter().map(|r| crossings(r, lon, lat)).sum::<u32>() % 2 == 1
        })
    }
}

/// Add one GeoJSON polygon (an array of rings, `[[[lon,lat], …], hole, …]`) to the list with its
/// bounding box. Rings of fewer than four points are dropped.
fn push_poly(polys: &mut Vec<([f64; 4], Vec<Ring>)>, poly: &Value) {
    let mut rings = Vec::new();
    let mut bb = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for ring in poly.as_array().into_iter().flatten() {
        let pts: Ring = ring
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let a = p.as_array()?;
                Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
            })
            .collect();
        if pts.len() < 4 {
            continue;
        }
        for &(lon, lat) in &pts {
            bb[0] = bb[0].min(lon);
            bb[1] = bb[1].min(lat);
            bb[2] = bb[2].max(lon);
            bb[3] = bb[3].max(lat);
        }
        rings.push(pts);
    }
    if !rings.is_empty() {
        polys.push((bb, rings));
    }
}

/// Crossings of a horizontal ray going east from (x, y) over one ring (the even-odd rule).
fn crossings(ring: &Ring, x: f64, y: f64) -> u32 {
    let mut c = 0;
    for i in 0..ring.len() {
        let (x1, y1) = ring[i];
        let (x2, y2) = ring[(i + 1) % ring.len()];
        if (y1 > y) != (y2 > y) {
            let xint = x1 + (y - y1) / (y2 - y1) * (x2 - x1);
            if x < xint {
                c += 1;
            }
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: &str = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","geometry":{"type":"Polygon","coordinates":[[[0,0],[10,0],[10,10],[0,10],[0,0]]]}}]}"#;

    #[test]
    fn a_point_inside_the_land_square_is_on_land() {
        let land = Land::from_geojson(SQUARE).unwrap();
        assert_eq!(land.len(), 1);
        assert!(land.on_land(5.0, 5.0)); // lat 5, lon 5: inside
        assert!(!land.on_land(5.0, 20.0)); // east of the square: sea
        assert!(!land.on_land(20.0, 5.0)); // north of the square: sea
    }

    #[test]
    fn a_hole_in_the_land_is_sea() {
        // A 0–10 land square with a 3–7 hole (a lake).
        let gj = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","geometry":{"type":"Polygon","coordinates":[
                [[0,0],[10,0],[10,10],[0,10],[0,0]],
                [[3,3],[7,3],[7,7],[3,7],[3,3]]]}}]}"#;
        let land = Land::from_geojson(gj).unwrap();
        assert!(land.on_land(1.0, 1.0), "near the corner is land");
        assert!(!land.on_land(5.0, 5.0), "inside the hole is water");
    }

    #[test]
    fn rubbish_and_empty_are_rejected() {
        assert!(Land::from_geojson("not json").is_err());
        assert!(Land::from_geojson(r#"{"type":"FeatureCollection","features":[]}"#).is_err());
    }
}
