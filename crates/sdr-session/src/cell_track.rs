//! GSM tracker (item 293): a small tracker you own (a SIM800/A7670 board, an old phone) reports its
//! serving cell to the web server, and the cell becomes a position from a cell export you downloaded
//! (OpenCelliD or BeaconDB), building a track you can read as GPX. Receive-only infrastructure for
//! your own device; the cell export is downloaded on request, never bundled, and resolved with no
//! network lookup per report (the whole export is indexed in memory once).

use std::collections::BTreeMap;
use std::fmt::Write;

/// A cell-location index from a downloaded export. OpenCelliD CSV columns are
/// `radio,mcc,net,area,cell,unit,lon,lat,range,samples,…`; only MCC, net (MNC), area (LAC), cell,
/// lon and lat are read.
#[derive(Default)]
pub struct Cells {
    at: BTreeMap<(u16, u16, u32, u64), (f64, f64)>,
}

impl Cells {
    /// Index an OpenCelliD-style CSV (a header row is tolerated and skipped).
    pub fn load_csv(text: &str) -> Self {
        let mut at = BTreeMap::new();
        for line in text.lines() {
            let f: Vec<&str> = line.split(',').collect();
            if f.len() < 8 {
                continue;
            }
            let (Ok(mcc), Ok(net), Ok(area), Ok(cell), Ok(lon), Ok(lat)) = (
                f[1].trim().parse::<u16>(),
                f[2].trim().parse::<u16>(),
                f[3].trim().parse::<u32>(),
                f[4].trim().parse::<u64>(),
                f[6].trim().parse::<f64>(),
                f[7].trim().parse::<f64>(),
            ) else {
                continue; // header or malformed row
            };
            if lat.is_finite() && lon.is_finite() {
                at.insert((mcc, net, area, cell), (lat, lon));
            }
        }
        Self { at }
    }

    /// The position of a serving cell, if the export has it.
    pub fn at(&self, mcc: u16, net: u16, area: u32, cell: u64) -> Option<(f64, f64)> {
        self.at.get(&(mcc, net, area, cell)).copied()
    }

    pub fn len(&self) -> usize {
        self.at.len()
    }

    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }
}

/// One point of a tracker's path.
#[derive(Clone)]
pub struct Point {
    pub lat: f64,
    pub lon: f64,
    pub t: f64,
    pub signal: Option<i64>,
    pub battery: Option<f64>,
}

/// Keep at most this many points (about a week at a point a minute).
const MAX_POINTS: usize = 20_000;

#[derive(Default)]
pub struct Track {
    points: Vec<Point>,
}

impl Track {
    pub fn push(&mut self, p: Point) {
        self.points.push(p);
        if self.points.len() > MAX_POINTS {
            let cut = self.points.len() - MAX_POINTS;
            self.points.drain(..cut);
        }
    }

    pub fn last(&self) -> Option<&Point> {
        self.points.last()
    }

    pub fn points(&self) -> &[Point] {
        &self.points
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// The whole track as a GPX 1.1 document, one `<trkseg>` per UTC day so a long track reads as
    /// separate day segments. Signal (dBm) and battery (%) ride in each point's `<extensions>`.
    pub fn gpx(&self) -> String {
        let mut s = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gpx version=\"1.1\" creator=\"RustSDR\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n<trk><name>tracker</name>\n",
        );
        let mut day: Option<i64> = None;
        for p in &self.points {
            let d = (p.t as i64).div_euclid(86_400);
            if day != Some(d) {
                if day.is_some() {
                    s.push_str("</trkseg>\n");
                }
                s.push_str("<trkseg>\n");
                day = Some(d);
            }
            let _ = write!(s, "<trkpt lat=\"{:.6}\" lon=\"{:.6}\"><time>{}</time>", p.lat, p.lon, iso8601(p.t));
            if p.signal.is_some() || p.battery.is_some() {
                s.push_str("<extensions>");
                if let Some(sig) = p.signal {
                    let _ = write!(s, "<signal_dbm>{sig}</signal_dbm>");
                }
                if let Some(b) = p.battery {
                    let _ = write!(s, "<battery_pct>{b:.0}</battery_pct>");
                }
                s.push_str("</extensions>");
            }
            s.push_str("</trkpt>\n");
        }
        if day.is_some() {
            s.push_str("</trkseg>\n");
        }
        s.push_str("</trk>\n</gpx>\n");
        s
    }
}

/// A Unix time (seconds) as ISO-8601 UTC, for GPX. Uses Howard Hinnant's civil-from-days algorithm
/// (public domain). The value is runtime data a GPX file needs, not a fixed date.
fn iso8601(secs: f64) -> String {
    let secs = secs as i64;
    let (days, tod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (h, mi, sec) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{sec:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_resolves_from_the_export() {
        let csv = "radio,mcc,net,area,cell,unit,lon,lat,range\nLTE,238,1,3841,19088743,0,12.5,55.7,1000\n";
        let cells = Cells::load_csv(csv);
        assert_eq!(cells.len(), 1);
        assert_eq!(cells.at(238, 1, 3841, 19_088_743), Some((55.7, 12.5)));
        assert_eq!(cells.at(238, 1, 3841, 1), None);
    }

    #[test]
    fn the_track_builds_gpx_with_time() {
        let mut t = Track::default();
        t.push(Point { lat: 55.7, lon: 12.5, t: 0.0, signal: Some(-91), battery: Some(80.0) });
        let gpx = t.gpx();
        assert!(gpx.contains("<trkpt lat=\"55.700000\" lon=\"12.500000\">"), "{gpx}");
        assert!(gpx.contains("<time>1970-01-01T00:00:00Z</time>"), "{gpx}");
        assert!(gpx.contains("<signal_dbm>-91</signal_dbm>") && gpx.contains("<battery_pct>80</battery_pct>"));
    }

    #[test]
    fn the_gpx_starts_a_new_segment_each_day() {
        let mut t = Track::default();
        // Two points on day 0, one on day 1 (just past 86 400 s).
        t.push(Point { lat: 1.0, lon: 1.0, t: 10.0, signal: None, battery: None });
        t.push(Point { lat: 2.0, lon: 2.0, t: 3600.0, signal: None, battery: None });
        t.push(Point { lat: 3.0, lon: 3.0, t: 90_000.0, signal: None, battery: None });
        let gpx = t.gpx();
        assert_eq!(gpx.matches("<trkseg>").count(), 2, "two days, two segments: {gpx}");
        assert_eq!(gpx.matches("</trkseg>").count(), 2);
        assert_eq!(gpx.matches("<trkpt").count(), 3);
    }

    #[test]
    fn iso8601_formats_a_known_time() {
        // One day and 01:01:01 past the epoch exercises the day rollover and the time of day.
        assert_eq!(iso8601(90_061.0), "1970-01-02T01:01:01Z");
    }
}
