//! The receiver's own position from fixed transmitters whose positions are known, with one
//! receiver and no GPS:
//! - **Bearings:** VOR radials (magnetic, from the station) turned true with the station's
//!   variation, crossed in the least-squares sense.
//! - **TDOA:** arrival-time differences in a single-frequency network (DAB TII delays, or the
//!   DVB-T paths once the user lists their sites) or between synchronised cells, on hyperbolas.
//! - **Calibrated timing:** cells whose clocks are not locked to each other (GSM, most LTE): their
//!   frame timing is stored once at a known place; later the change against it gives TDOA. Base
//!   station clocks drift, so a calibration ages out.
//! - **Signal strength:** a log-distance path-loss model; coarse.
//! - **Wi-Fi and Bluetooth:** a fix from elsewhere (BeaconDB or the user's own access point list,
//!   `sdr-beacondb`), added to a report with [`Report::add`].
//! - **Satellite Doppler:** a fix from the Doppler curves of low-orbit satellites
//!   (`sdr_sat::doppler_fix`), added the same way.
//! - **Combined:** every fix weighted by its covariance.
//!
//! [`Collector`] keeps the latest measurement per transmitter from the decoders' events
//! (`vor`, `dab_tii`, `dvbt_sfn`, `cell`); [`solve`] matches them to a transmitter list and runs
//! every method.
//! The computed position is the user's own and personal: callers keep it local unless the user
//! chose to share it.

pub mod db;
pub mod geo;
pub mod solve;

pub use db::{Kind, Transmitter};
pub use geo::LatLon;
pub use solve::{Ellipse, Fix, NoFix};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// GSM's TDMA frame (60/13 ms) and the LTE/NR radio frame, µs.
pub const GSM_FRAME_US: f64 = 60_000.0 / 13.0;
pub const LTE_FRAME_US: f64 = 10_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Bearings,
    Tdoa,
    Timing,
    Strength,
    Wifi,
    /// From the Doppler curves of aircraft a recording caught (`sdr-flyover`, Workbench › Aircraft Doppler), added with [`Report::add`].
    Acoustic,
    /// From the Doppler curves of low-orbit satellites (`sdr_sat::doppler_fix`), added with [`Report::add`].
    Satellite,
}

impl Method {
    pub const ALL: [Method; 7] = [Method::Bearings, Method::Tdoa, Method::Timing, Method::Strength, Method::Wifi, Method::Acoustic, Method::Satellite];

    pub fn name(self) -> &'static str {
        match self {
            Method::Bearings => "Bearings (VOR)",
            Method::Tdoa => "TDOA (single-frequency network)",
            Method::Timing => "Calibrated timing (cells)",
            Method::Strength => "Signal strength (coarse)",
            Method::Wifi => "Wi-Fi and Bluetooth",
            Method::Acoustic => "Acoustic Doppler (aircraft)",
            Method::Satellite => "Satellite Doppler",
        }
    }
}

/// What was measured.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum Meas {
    /// A VOR radial, degrees magnetic from the station.
    Bearing(f64),
    /// Delay against the earliest site of the same network, µs.
    Delay(f64),
    /// Frame-boundary time on the receiver's clock, modulo the frame period (µs, period µs).
    Timing(f64, f64),
    /// Received level, dB (any zero, the same for every transmitter of a run).
    Level(f64),
}

/// One measurement, as the latest of its kind from one transmitter.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Obs {
    pub kind: Kind,
    /// Ids the transmitter may be listed under (see [`Transmitter`]).
    pub keys: Vec<String>,
    /// For people: "VOR KAS", "DAB E0C1 3/1", "Cell 238-1-1234-5678".
    pub label: String,
    pub freq_hz: Option<f64>,
    /// Measurements that share a time base: one network's delays, or one frame period.
    pub group: String,
    pub meas: Meas,
    /// Unix time it arrived.
    pub t: f64,
    /// A frame time's instant on the receive clock, s, unwrapped (`rx_at_s`).
    pub at_s: Option<f64>,
    /// How far off the cell's carrier appears, ppm: the receiver's clock error, negated.
    pub ppm: Option<f64>,
}

/// The latest measurement per transmitter and kind, from the decoders' events.
#[derive(Clone, Debug, Default)]
pub struct Collector {
    pub obs: BTreeMap<String, Obs>,
}

fn num(p: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| p[*k].as_f64()).filter(|v| v.is_finite())
}

fn int_text(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())
}

impl Collector {
    /// [`Collector::observe_from`] channel 0.
    pub fn observe(&mut self, kind: &str, p: &Value, dial_hz: Option<f64>, t: f64) -> bool {
        self.observe_from(0, kind, p, dial_hz, t)
    }

    /// Takes a decoder event from channel `source` in; `dial_hz` is where the decoder listens
    /// (when the event has no frequency of its own), `t` the Unix time. Each channel keeps its own
    /// receive clock, so frame times are only compared within one channel. Returns whether
    /// anything was kept.
    pub fn observe_from(&mut self, source: u32, kind: &str, p: &Value, dial_hz: Option<f64>, t: f64) -> bool {
        let freq_hz = num(p, &["freq_hz"]).or(dial_hz);
        let (at_s, ppm) = (num(p, &["rx_at_s"]), num(p, &["ppm"]));
        // DVB-T paths are renumbered every time, so the last set replaces the one before.
        let mhz = freq_hz.filter(|f| *f > 0.0).map(|f| format!("{:.0}", f / 1e6));
        if let (Some(m), "dvbt_sfn", true) = (&mhz, kind, p["paths"].is_array()) {
            self.obs.retain(|_, o| o.group != format!("dvbt {m}"));
        }
        let mut add = |kind: Kind, keys: Vec<String>, label: String, group: String, meas: Meas| {
            let tag = match meas {
                Meas::Bearing(_) => "bearing",
                Meas::Delay(_) => "delay",
                Meas::Timing(..) => "timing",
                Meas::Level(_) => "level",
            };
            self.obs.insert(format!("{tag}:{label}"), Obs { kind, keys, label, freq_hz, group, meas, t, at_s, ppm });
        };
        match kind {
            "vor" => {
                let Some(radial) = num(p, &["radial_deg", "radial"]) else { return false };
                if num(p, &["quality"]).is_some_and(|q| q < 0.5) {
                    return false;
                }
                let ident = p["ident"].as_str().unwrap_or("").trim().to_ascii_uppercase();
                let label = if ident.is_empty() { format!("VOR {:.2} MHz", freq_hz.unwrap_or(0.0) / 1e6) } else { format!("VOR {ident}") };
                let keys = if ident.is_empty() { vec![] } else { vec![ident] };
                add(Kind::Vor, keys, label, "vor".into(), Meas::Bearing(radial));
            }
            "dab_tii" => {
                let (Some(main), Some(sub)) = (int_text(&p["main"]), int_text(&p["sub"])) else { return false };
                let Some(key) = db::dab_key(&p["eid"], main, sub) else { return false };
                let (label, group) = (format!("DAB {key}"), format!("dab {}", &key[..4]));
                if p["delay_ok"].as_bool() == Some(true)
                    && let Some(d) = num(p, &["delay_us"])
                {
                    add(Kind::Dab, vec![key.clone()], label.clone(), group.clone(), Meas::Delay(d));
                }
                if let Some(l) = num(p, &["level_db"]) {
                    add(Kind::Dab, vec![key], label, group, Meas::Level(l));
                }
            }
            "dvbt_sfn" => {
                // The cell id names no site: path n (1 = the earliest) of the multiplex on M MHz is
                // listed as `M-n`, for the user to give each path its transmitter.
                let (Some(mhz), Some(paths)) = (mhz, p["paths"].as_array()) else { return false };
                let group = format!("dvbt {mhz}");
                for (n, d) in paths.iter().filter_map(|q| num(q, &["delay_us"])).enumerate() {
                    let key = format!("{mhz}-{}", n + 1);
                    add(Kind::Dvbt, vec![key.clone()], format!("DVB-T {mhz} MHz path {}", n + 1), group.clone(), Meas::Delay(d));
                }
            }
            "cell" | "gsm" => {
                let mut keys = Vec::new();
                let area = int_text(&p["lac"]).or(int_text(&p["tac"]));
                if let (Some(mcc), Some(mnc), Some(area), Some(cid)) = (int_text(&p["mcc"]), int_text(&p["mnc"]), area, int_text(&p["cid"])) {
                    keys.push(format!("{mcc}-{mnc}-{area}-{cid}"));
                }
                if let Some(pci) = p["pci"].as_u64() {
                    keys.push(p["earfcn"].as_u64().map_or(format!("PCI{pci}"), |e| format!("PCI{pci}@{e}")));
                }
                if let (Some(a), Some(b)) = (p["arfcn"].as_u64(), p["bsic"].as_u64()) {
                    keys.push(format!("ARFCN{a}/BSIC{b}"));
                }
                let Some(first) = keys.first() else { return false };
                let label = format!("Cell {first}");
                let gsm = p["tech"].as_str().is_none_or(|t| t.eq_ignore_ascii_case("gsm"));
                let period = num(p, &["period_us"]).unwrap_or(if gsm { GSM_FRAME_US } else { LTE_FRAME_US });
                let group = format!("frame {period:.2} us, channel {source}");
                if let Some(rx) = num(p, &["rx_time_us"]) {
                    add(Kind::Cell, keys.clone(), label.clone(), group.clone(), Meas::Timing(rx, period));
                }
                if let Some(l) = num(p, &["rsrp_db", "power_dbfs", "power_db"]) {
                    add(Kind::Cell, keys, label, group, Meas::Level(l));
                }
            }
            _ => return false,
        }
        true
    }
}

/// A cell's frame timing stored at a known place: `offset_us` is its frame time there less the
/// path delay, modulo `period_us`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Calibration {
    /// The transmitter's id.
    pub key: String,
    pub offset_us: f64,
    pub period_us: f64,
    pub at_unix: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub bearing_sigma_deg: f64,
    pub tdoa_sigma_us: f64,
    pub path_loss_exponent: f64,
    pub strength_sigma_db: f64,
    /// Calibrations older than this are not used.
    pub calibration_max_age_s: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self { bearing_sigma_deg: 1.5, tdoa_sigma_us: 0.25, path_loss_exponent: 3.0, strength_sigma_db: 8.0, calibration_max_age_s: 86_400.0 }
    }
}

/// One measurement as used (or not) in the report.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    pub method: Method,
    pub label: String,
    pub value: String,
    /// The transmitter it was matched to, if any.
    pub transmitter: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MethodResult {
    pub method: Method,
    pub fix: Option<Fix>,
    /// Why there is no fix, when there is none.
    pub note: String,
    pub degenerate: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hyperbola: Vec<LatLon>,
    /// Measurements that went in.
    pub used: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Combined {
    pub fix: Fix,
    pub methods: Vec<Method>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub methods: Vec<MethodResult>,
    pub combined: Option<Combined>,
    pub rows: Vec<Row>,
}

impl Report {
    /// Adds (or replaces) one method's fix made elsewhere, from `used` measurements, and combines
    /// again.
    pub fn add(&mut self, method: Method, fix: Fix, used: usize) {
        self.methods.retain(|m| m.method != method);
        self.methods.push(MethodResult { method, fix: Some(fix), note: String::new(), degenerate: false, hyperbola: Vec::new(), used });
        let fixes: Vec<(Method, &Fix)> = self.methods.iter().filter_map(|m| Some((m.method, m.fix.as_ref()?))).collect();
        self.combined = solve::combine(&fixes.iter().map(|f| f.1).collect::<Vec<_>>()).map(|fix| Combined { fix, methods: fixes.iter().map(|f| f.0).collect() });
    }
}

/// Frame times corrected for the receiver's clock error: within each channel's clock, every time
/// is moved to the channel's mean instant with the median carrier offset (cells hold their clocks
/// to 0.05 ppm, so that offset is the receiver's). A cell measured 10 s after another at 10 ppm
/// would otherwise be 100 µs (30 km) off. Keyed like [`Collector::obs`].
fn corrected(c: &Collector) -> BTreeMap<&str, f64> {
    // Per clock: (key, frame time, instant, carrier ppm).
    type Timed<'a> = (&'a str, f64, Option<f64>, Option<f64>);
    let mut groups: BTreeMap<&str, Vec<Timed>> = BTreeMap::new();
    for (k, o) in &c.obs {
        if let Meas::Timing(t, _) = o.meas {
            groups.entry(o.group.as_str()).or_default().push((k.as_str(), t, o.at_s, o.ppm));
        }
    }
    let mut out = BTreeMap::new();
    for v in groups.into_values() {
        let mut ppm: Vec<f64> = v.iter().filter_map(|x| x.3).collect();
        ppm.sort_by(f64::total_cmp);
        let ats: Vec<f64> = v.iter().filter_map(|x| x.2).collect();
        let mid = ats.iter().sum::<f64>() / ats.len().max(1) as f64;
        for (k, t, at, _) in v {
            let fix = match (ppm.get(ppm.len() / 2), at) {
                // The receiver's clock runs -ppm fast, so its frame phase creeps by that rate.
                (Some(p), Some(at)) => p * (at - mid),
                _ => 0.0,
            };
            out.insert(k, t + fix);
        }
    }
    out
}

/// `x` folded into -p/2..p/2.
fn wrap_sym(x: f64, p: f64) -> f64 {
    (x + p / 2.0).rem_euclid(p) - p / 2.0
}

/// The largest group of `items` by their group name.
fn largest<T>(items: Vec<(String, T)>) -> Vec<T> {
    let mut g: BTreeMap<String, Vec<T>> = BTreeMap::new();
    for (k, v) in items {
        g.entry(k).or_default().push(v);
    }
    g.into_values().max_by_key(Vec::len).unwrap_or_default()
}

fn result(method: Method, used: usize, o: solve::Outcome) -> MethodResult {
    let mut r = MethodResult { method, fix: None, note: String::new(), degenerate: false, hyperbola: Vec::new(), used };
    match o {
        Ok(f) => r.fix = Some(f),
        Err(NoFix::NotEnough(s)) => r.note = s,
        Err(NoFix::Degenerate(s)) => (r.note, r.degenerate) = (s, true),
        Err(NoFix::Hyperbola(h)) => (r.note, r.hyperbola) = ("two transmitters: only the curve the receiver is on".into(), h),
    }
    r
}

/// Every method's fix and the combined one from what `c` holds, matched against `db`. `prior` (a
/// rough idea where the receiver is) settles transmitters listed twice; `now` ages calibrations.
pub fn solve(c: &Collector, db: &[Transmitter], cal: &[Calibration], o: &Options, prior: Option<LatLon>, now: f64) -> Report {
    let mut rows = Vec::new();
    let (mut bearings, mut delays, mut timing, mut levels) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut timed, mut calibrated) = (0, 0);
    let times = corrected(c);
    for (key, ob) in &c.obs {
        let tx = db::find(db, ob.kind, &ob.keys, ob.freq_hz, prior);
        let (method, value) = match ob.meas {
            Meas::Bearing(r) => (Method::Bearings, format!("radial {r:.1}° magnetic")),
            Meas::Delay(d) => (Method::Tdoa, format!("delay {d:.2} µs")),
            Meas::Timing(t, _) if tx.is_some_and(|t| t.synchronised) => (Method::Tdoa, format!("frame time {t:.2} µs")),
            Meas::Timing(t, _) => (Method::Timing, format!("frame time {t:.2} µs")),
            Meas::Level(l) => (Method::Strength, format!("level {l:.1} dB")),
        };
        rows.push(Row { method, label: ob.label.clone(), value, transmitter: tx.map(|t| if t.name.is_empty() { t.id.clone() } else { t.name.clone() }) });
        let Some(tx) = tx else { continue };
        match ob.meas {
            Meas::Bearing(r) => bearings.push(solve::Bearing { station: tx.pos(), true_deg: r + tx.mag_var_deg.unwrap_or(0.0) }),
            Meas::Delay(d) => delays.push((ob.group.clone(), (tx.pos(), d - tx.delay_us.unwrap_or(0.0), None))),
            Meas::Timing(_, p) if tx.synchronised => delays.push((ob.group.clone(), (tx.pos(), times[key.as_str()] - tx.delay_us.unwrap_or(0.0), Some(p)))),
            Meas::Timing(_, p) => {
                let t = times[key.as_str()];
                timed += 1;
                if let Some(k) = cal.iter().find(|k| k.key == tx.id && (k.period_us - p).abs() < 0.01 && now - k.at_unix <= o.calibration_max_age_s) {
                    calibrated += 1;
                    timing.push((ob.group.clone(), (tx.pos(), t - k.offset_us, Some(p))));
                }
            }
            Meas::Level(l) => levels.push(solve::Level {
                site: tx.pos(),
                db: l,
                eirp_dbm: tx.eirp_dbm.unwrap_or(tx.kind.assumed_eirp_dbm()),
                freq_hz: tx.freq_hz.or(ob.freq_hz).unwrap_or(1e9),
            }),
        }
    }
    // Frame times only mean something modulo their period: unwrap them against the first one
    // (paths differ by far less than half a period).
    let arrivals = |v: Vec<(LatLon, f64, Option<f64>)>| -> Vec<solve::Arrival> {
        let first = v.first().map_or(0.0, |a| a.1);
        v.into_iter().map(|(site, t, p)| solve::Arrival { site, t_us: first + p.map_or(t - first, |p| wrap_sym(t - first, p)) }).collect()
    };
    let tdoa_in = arrivals(largest(delays));
    let timing_in = arrivals(largest(timing));
    let mut methods = vec![
        result(Method::Bearings, bearings.len(), solve::bearings(&bearings, o.bearing_sigma_deg)),
        result(Method::Tdoa, tdoa_in.len(), solve::tdoa(&tdoa_in, o.tdoa_sigma_us)),
        result(Method::Timing, timing_in.len(), solve::tdoa(&timing_in, o.tdoa_sigma_us)),
        result(Method::Strength, levels.len(), solve::strength(&levels, o.path_loss_exponent, o.strength_sigma_db)),
    ];
    if timed > calibrated && methods[2].fix.is_none() {
        methods[2].note = format!("{timed} cells timed, {calibrated} with a calibration: calibrate at a known place first");
    }
    let fixes: Vec<(Method, &Fix)> = methods.iter().filter_map(|m| Some((m.method, m.fix.as_ref()?))).collect();
    let combined = solve::combine(&fixes.iter().map(|f| f.1).collect::<Vec<_>>()).map(|fix| Combined { fix, methods: fixes.iter().map(|f| f.0).collect() });
    Report { methods, combined, rows }
}

/// Stores the frame timing of every timed cell matched in `db`, as seen from the known place
/// `at`: replaces older calibrations of the same cells. Returns how many were stored.
pub fn calibrate(c: &Collector, db: &[Transmitter], at: LatLon, cal: &mut Vec<Calibration>, now: f64) -> usize {
    let (mut n, times) = (0, corrected(c));
    for (key, ob) in &c.obs {
        let Meas::Timing(_, p) = ob.meas else { continue };
        let t = times[key.as_str()];
        let Some(tx) = db::find(db, ob.kind, &ob.keys, ob.freq_hz, Some(at)) else { continue };
        let offset_us = (t - geo::distance_m(at, tx.pos()) / geo::C_M_PER_US).rem_euclid(p);
        cal.retain(|k| k.key != tx.id);
        cal.push(Calibration { key: tx.id.clone(), offset_us, period_us: p, at_unix: now });
        n += 1;
    }
    n
}

#[cfg(test)]
mod tests;
