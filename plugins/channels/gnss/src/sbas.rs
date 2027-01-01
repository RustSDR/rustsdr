//! SBAS on L1 (EGNOS, WAAS, MSAS, GAGAN and the others): geostationary satellites on PRN 120–158
//! with C/A-family codes and a 250 bit/s message, rate-½ K=7 convolutionally coded (G1 171, G2 133
//! octal) into 500 symbols/s, so one symbol is two code periods. A message is 250 bits: an 8-bit
//! preamble rotating 0x53, 0x9A, 0xC6, the 6-bit type, 212 data bits and a CRC-24Q.
//!
//! Kept: MT1 PRN mask; MT2–5 fast corrections (and MT0 when it carries MT2 data); MT24 and MT25
//! long-term satellite position and clock corrections, matched to the LNAV ephemeris by IODE; MT18
//! ionospheric grid point masks and MT26 grid vertical delays. What the fix applies: the satellite
//! corrections, the slant ionosphere from the grid (pierce point at 350 km, the surrounding grid
//! points interpolated, obliquity factor) and the MOPS troposphere, which needs no data.
//!
//! Not done: integrity and protection levels (MT6 UDRE updates, MT7 degradation, MT10 parameters,
//! the variances), MT9 GEO ranging, MT12 network time, MT17 almanacs.
//!
//! Ported from RTKLIB `src/sbas.c` and `src/rtkcmn.c` (`ionppp`) (BSD-2-Clause), © 2007-2011
//! T. Takasu: the message layouts, scale factors, IGP band tables, fast and long-term correction
//! ages, grid interpolation and the MOPS troposphere parameters.

use sdr_dsp::viterbi::Viterbi;
use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;

const G1: u8 = 0x4F; // 171 octal, bit 0 the newest input
const G2: u8 = 0x6D; // 133 octal
const PREAMBLES: [u8; 3] = [0x53, 0x9A, 0xC6];
const MSG: usize = 250;
/// Survivor depth before bits are released (> 5 constraint lengths).
const TRACEBACK: usize = 64;
/// RTKLIB `MAXSBSAGEF` / `MAXSBSAGEL`: the oldest fast and long-term corrections used, seconds.
const FAST_AGE: f64 = 30.0;
const LONG_AGE: f64 = 1800.0;
/// shortcut: RTKLIB keeps masks and grid delays without an age; 600 s (DO-229's en-route timeout
/// for them, not quoted in the source) until a capture says otherwise.
const GRID_AGE: f64 = 600.0;

/// Who runs an SBAS PRN, from the public PRN assignments. shortcut: owners change as GEOs are
/// replaced; update from the operators' notices.
pub fn provider(prn: u8) -> &'static str {
    match prn {
        120 | 121 | 123 | 124 | 126 | 136 => "EGNOS",
        131 | 133 | 135 | 138 => "WAAS",
        129 | 137 => "MSAS",
        127 | 128 | 132 => "GAGAN",
        125 | 140 | 141 => "SDCM",
        130 | 143 | 144 => "BDSBAS",
        134 => "KASS",
        122 => "SouthPAN",
        _ => "SBAS",
    }
}

fn get(b: &[u8], p: usize, n: usize) -> u32 {
    b[p..p + n].iter().fold(0, |a, &x| (a << 1) | x as u32)
}
fn gets(b: &[u8], p: usize, n: usize) -> f64 {
    let v = get(b, p, n) as i64;
    (if v >> (n - 1) & 1 == 1 { v - (1 << n) } else { v }) as f64
}

/// The CRC-24Q of a message's first 226 bits equals its last 24.
fn crc_ok(m: &[u8]) -> bool {
    sdr_dsp::crc::crc24_bits(m[..226].iter().map(|&b| b == 1), 0x86_4CFB, 0) == get(m, 226, 24)
}

/// RTKLIB's IGP band tables (`igpband1`, `igpband2`): per band, runs of grid points with the
/// fixed coordinate, the list of the other one, and the first and last mask bit (1-based).
const X1: &[i16] = &[-75, -65, -55, -50, -45, -40, -35, -30, -25, -20, -15, -10, -5, 0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 65, 75, 85];
const X2: &[i16] = &[-55, -50, -45, -40, -35, -30, -25, -20, -15, -10, -5, 0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55];
const X3: &[i16] = &[-75, -65, -55, -50, -45, -40, -35, -30, -25, -20, -15, -10, -5, 0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 65, 75];
const X4: &[i16] = &[-85, -75, -65, -55, -50, -45, -40, -35, -30, -25, -20, -15, -10, -5, 0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 65, 75];
const X5: &[i16] = &[
    -180, -175, -170, -165, -160, -155, -150, -145, -140, -135, -130, -125, -120, -115, -110, -105, -100, -95, -90, -85, -80, -75, -70, -65, -60, -55, -50, -45, -40, -35, -30, -25, -20, -15,
    -10, -5, 0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60, 65, 70, 75, 80, 85, 90, 95, 100, 105, 110, 115, 120, 125, 130, 135, 140, 145, 150, 155, 160, 165, 170, 175,
];
const X6: &[i16] = &[-180, -170, -160, -150, -140, -130, -120, -110, -100, -90, -80, -70, -60, -50, -40, -30, -20, -10, 0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160, 170];
const X7: &[i16] = &[-180, -150, -120, -90, -60, -30, 0, 30, 60, 90, 120, 150];
const X8: &[i16] = &[-170, -140, -110, -80, -50, -20, 10, 40, 70, 100, 130, 160];

type Run = (i16, &'static [i16], u16, u16);
/// Bands 0–8: the fixed coordinate is the longitude, the list latitudes.
const BAND1: [[Run; 8]; 9] = [
    [(-180, X1, 1, 28), (-175, X2, 29, 51), (-170, X3, 52, 78), (-165, X2, 79, 101), (-160, X3, 102, 128), (-155, X2, 129, 151), (-150, X3, 152, 178), (-145, X2, 179, 201)],
    [(-140, X4, 1, 28), (-135, X2, 29, 51), (-130, X3, 52, 78), (-125, X2, 79, 101), (-120, X3, 102, 128), (-115, X2, 129, 151), (-110, X3, 152, 178), (-105, X2, 179, 201)],
    [(-100, X3, 1, 27), (-95, X2, 28, 50), (-90, X1, 51, 78), (-85, X2, 79, 101), (-80, X3, 102, 128), (-75, X2, 129, 151), (-70, X3, 152, 178), (-65, X2, 179, 201)],
    [(-60, X3, 1, 27), (-55, X2, 28, 50), (-50, X4, 51, 78), (-45, X2, 79, 101), (-40, X3, 102, 128), (-35, X2, 129, 151), (-30, X3, 152, 178), (-25, X2, 179, 201)],
    [(-20, X3, 1, 27), (-15, X2, 28, 50), (-10, X3, 51, 77), (-5, X2, 78, 100), (0, X1, 101, 128), (5, X2, 129, 151), (10, X3, 152, 178), (15, X2, 179, 201)],
    [(20, X3, 1, 27), (25, X2, 28, 50), (30, X3, 51, 77), (35, X2, 78, 100), (40, X4, 101, 128), (45, X2, 129, 151), (50, X3, 152, 178), (55, X2, 179, 201)],
    [(60, X3, 1, 27), (65, X2, 28, 50), (70, X3, 51, 77), (75, X2, 78, 100), (80, X3, 101, 127), (85, X2, 128, 150), (90, X1, 151, 178), (95, X2, 179, 201)],
    [(100, X3, 1, 27), (105, X2, 28, 50), (110, X3, 51, 77), (115, X2, 78, 100), (120, X3, 101, 127), (125, X2, 128, 150), (130, X4, 151, 178), (135, X2, 179, 201)],
    [(140, X3, 1, 27), (145, X2, 28, 50), (150, X3, 51, 77), (155, X2, 78, 100), (160, X3, 101, 127), (165, X2, 128, 150), (170, X3, 151, 177), (175, X2, 178, 200)],
];
/// Bands 9–10 (north and south caps): the fixed coordinate is the latitude, the list longitudes.
const BAND2: [[Run; 5]; 2] = [
    [(60, X5, 1, 72), (65, X6, 73, 108), (70, X6, 109, 144), (75, X6, 145, 180), (85, X7, 181, 192)],
    [(-60, X5, 1, 72), (-65, X6, 73, 108), (-70, X6, 109, 144), (-75, X6, 145, 180), (-85, X8, 181, 192)],
];

/// A grid point: latitude and longitude, degrees.
type Igp = (i16, i16);

/// The grid point of mask bit `i` (1-based) of `band`.
fn igp_of(band: usize, i: u16) -> Option<Igp> {
    let runs: &[Run] = if band <= 8 { &BAND1[band] } else { &BAND2[band - 9] };
    let &(x, y, first, _) = runs.iter().find(|r| (r.2..=r.3).contains(&i))?;
    let v = y[(i - first) as usize];
    Some(if band <= 8 { (v, x) } else { (x, v) })
}

struct Fast {
    prc: f64,
    at: f64,
}

struct Long {
    iode: u8,
    dpos: [f64; 3],
    dvel: [f64; 3],
    daf0: f64,
    daf1: f64,
    /// Time of day the velocity terms refer to (velocity code 1), GPS seconds.
    t0: Option<f64>,
    at: f64,
}

/// One satellite's corrections for the fix: position (m, ECEF), clock (s, added to the broadcast
/// clock) and the fast pseudorange correction (m, added to the pseudorange).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SatCorr {
    pub dpos: [f64; 3],
    pub dclk: f64,
    pub prc: f64,
}

/// The corrections one SBAS satellite has sent, with the receiver time (s) each came at.
#[derive(Default)]
pub struct Corrections {
    /// MT1: the mask bit numbers (1–210) in slot order, with its IODP.
    mask: Vec<u8>,
    iodp: u8,
    mask_at: Option<f64>,
    /// By GPS PRN.
    fast: HashMap<u8, Fast>,
    long: HashMap<u8, Long>,
    /// MT18 per band: IODI and the grid points in mask order.
    igp_mask: [Option<(u8, Vec<Igp>)>; 11],
    /// Usable grid vertical delays (m) by (latitude, longitude), with when they came.
    igps: HashMap<Igp, (f64, f64)>,
}

impl Corrections {
    /// The GPS PRN in mask slot `j` (0-based), if the mask is current.
    fn gps_in_slot(&self, j: usize, now: f64) -> Option<u8> {
        self.mask_at.filter(|&t| now - t <= GRID_AGE)?;
        self.mask.get(j).copied().filter(|&i| i <= 37)
    }

    fn fast_block(&mut self, m: &[u8], first_slot: usize, prc_at: usize, udrei_at: usize, n: usize, now: f64) {
        for i in 0..n {
            let Some(prn) = self.gps_in_slot(first_slot + i, now) else { continue };
            // UDREI 14 is "not monitored", 15 "do not use".
            if get(m, udrei_at + 4 * i, 4) >= 14 {
                self.fast.remove(&prn);
            } else {
                self.fast.insert(prn, Fast { prc: gets(m, prc_at + 12 * i, 12) * 0.125, at: now });
            }
        }
    }

    /// Half a long-term message (MT24's second half, either half of MT25) starting at bit `p`.
    fn long_half(&mut self, m: &[u8], p: usize, now: f64) {
        if get(m, p, 1) == 0 {
            if self.iodp as u32 == get(m, p + 103, 2) {
                self.long_sat(m, p + 1, false, now);
                self.long_sat(m, p + 52, false, now);
            }
        } else if self.iodp as u32 == get(m, p + 104, 2) {
            self.long_sat(m, p + 1, true, now);
        }
    }

    fn long_sat(&mut self, m: &[u8], p: usize, vel: bool, now: f64) {
        let n = get(m, p, 6) as usize;
        let Some(prn) = n.checked_sub(1).and_then(|j| self.gps_in_slot(j, now)) else { return };
        let iode = get(m, p + 6, 8) as u8;
        let l = if vel {
            Long {
                iode,
                dpos: std::array::from_fn(|i| gets(m, p + 14 + 11 * i, 11) * 0.125),
                dvel: std::array::from_fn(|i| gets(m, p + 58 + 8 * i, 8) * 2f64.powi(-11)),
                daf0: gets(m, p + 47, 11) * 2f64.powi(-31),
                daf1: gets(m, p + 82, 8) * 2f64.powi(-39),
                t0: Some(get(m, p + 90, 13) as f64 * 16.0),
                at: now,
            }
        } else {
            Long {
                iode,
                dpos: std::array::from_fn(|i| gets(m, p + 14 + 9 * i, 9) * 0.125),
                dvel: [0.0; 3],
                daf0: gets(m, p + 41, 10) * 2f64.powi(-31),
                daf1: 0.0,
                t0: None,
                at: now,
            }
        };
        self.long.insert(prn, l);
    }

    /// Takes in one checked 250-bit message received at `now` (s). Returns its type.
    pub fn apply(&mut self, m: &[u8], now: f64) -> u8 {
        let kind = get(m, 8, 6) as u8;
        let iodp_ok = |at: usize| self.mask_at.is_some() && self.iodp as u32 == get(m, at, 2);
        match kind {
            1 => {
                self.mask = (1..=210u8).filter(|&i| m[13 + i as usize] == 1).collect();
                self.iodp = get(m, 224, 2) as u8;
                self.mask_at = Some(now);
            }
            // MT0 is a test message; some providers fill it with MT2 data, which RTKLIB uses.
            0 | 2..=5 if iodp_ok(16) && (kind != 0 || m[14..226].contains(&1)) => {
                let block = kind.max(2) as usize - 2;
                self.fast_block(m, 13 * block, 18, 174, 13, now);
            }
            24 if iodp_ok(110) => {
                self.fast_block(m, 13 * get(m, 112, 2) as usize, 14, 86, 6, now);
                self.long_half(m, 120, now);
            }
            25 if self.mask_at.is_some() => {
                self.long_half(m, 14, now);
                self.long_half(m, 120, now);
            }
            18 => {
                let band = get(m, 18, 4) as usize;
                if band <= 10 {
                    let igps = (1..=201u16).filter(|&i| m[23 + i as usize] == 1).filter_map(|i| igp_of(band, i)).collect();
                    self.igp_mask[band] = Some((get(m, 22, 2) as u8, igps));
                }
            }
            26 => {
                let band = get(m, 14, 4) as usize;
                let Some(Some((iodi, igps))) = self.igp_mask.get(band) else { return kind };
                if *iodi as u32 != get(m, 217, 2) {
                    return kind;
                }
                let block = get(m, 18, 4) as usize;
                for i in 0..15 {
                    let Some(&key) = igps.get(block * 15 + i) else { continue };
                    let (delay, givei) = (get(m, 22 + 13 * i, 9), get(m, 31 + 13 * i, 4));
                    // GIVEI 15 is "not monitored"; 0x1FF "do not use".
                    if givei >= 15 || delay == 0x1FF {
                        self.igps.remove(&key);
                    } else {
                        self.igps.insert(key, (delay as f64 * 0.125, now));
                    }
                }
            }
            _ => {}
        }
        kind
    }

    /// Long-term plus fast corrections for GPS `prn` whose ephemeris has `iode`, at receiver time
    /// `now` and GPS time of day `tod` (s); `None` unless both are current (RTKLIB `sbssatcorr`).
    pub fn satellite(&self, prn: u8, iode: u8, now: f64, tod: f64) -> Option<SatCorr> {
        let l = self.long.get(&prn).filter(|l| now - l.at <= LONG_AGE && l.iode == iode)?;
        let f = self.fast.get(&prn).filter(|f| now - f.at <= FAST_AGE)?;
        let dt = l.t0.map_or(0.0, |t0| (tod - t0 + 43_200.0).rem_euclid(86_400.0) - 43_200.0);
        Some(SatCorr { dpos: std::array::from_fn(|i| l.dpos[i] + l.dvel[i] * dt), dclk: l.daf0 + l.daf1 * dt, prc: f.prc })
    }

    /// Slant ionospheric delay on L1 (m) for a receiver at `lat`, `lon` (rad) and a satellite at
    /// `az`, `el` (rad), from the grid points around the pierce point (RTKLIB `sbsioncorr`).
    pub fn iono(&self, lat: f64, lon: f64, az: f64, el: f64, now: f64) -> Option<f64> {
        if el <= 0.0 {
            return None;
        }
        let (fp, plat, plon) = pierce_point(lat, lon, az, el);
        let (keys, x, y) = grid_around(plat.to_degrees(), plon.to_degrees());
        let v: [Option<f64>; 4] = keys.map(|k| self.igps.get(&k).filter(|g| now - g.1 <= GRID_AGE).map(|g| g.0));
        // Bilinear over four points, or the triangle three of them make (weights never negative).
        let w = match v.map(|d| d.is_some()) {
            [true, true, true, true] => [(1.0 - x) * (1.0 - y), (1.0 - x) * y, x * (1.0 - y), x * y],
            [true, true, true, false] => [1.0 - x - y, y, x, 0.0],
            [true, false, true, true] => [1.0 - x, 0.0, x - y, y],
            [true, true, false, true] => [1.0 - y, y - x, 0.0, x],
            [false, true, true, true] => [0.0, 1.0 - x, 1.0 - y, x + y - 1.0],
            _ => return None,
        };
        if w.iter().any(|&w| w < 0.0) {
            return None;
        }
        Some(fp * (0..4).map(|i| w[i] * v[i].unwrap_or(0.0)).sum::<f64>())
    }

    /// Satellites with current fast and long-term corrections, and current grid points.
    pub fn counts(&self, now: f64) -> (usize, usize) {
        let sats = self.long.iter().filter(|(p, l)| now - l.at <= LONG_AGE && self.fast.get(p).is_some_and(|f| now - f.at <= FAST_AGE)).count();
        (sats, self.igps.values().filter(|g| now - g.1 <= GRID_AGE).count())
    }
}

/// Pierce point of the 350 km ionospheric shell and the obliquity factor (RTKLIB `ionppp`).
fn pierce_point(lat: f64, lon: f64, az: f64, el: f64) -> (f64, f64, f64) {
    let (re, hion) = (6378.1363, 350.0);
    let rp = re / (re + hion) * el.cos();
    let ap = PI / 2.0 - el - rp.asin();
    let (sinap, tanap, cosaz) = (ap.sin(), ap.tan(), az.cos());
    let plat = (lat.sin() * ap.cos() + lat.cos() * sinap * cosaz).asin();
    let over_pole = (lat > 70f64.to_radians() && tanap * cosaz > (PI / 2.0 - lat).tan()) || (lat < -70f64.to_radians() && -tanap * cosaz > (PI / 2.0 + lat).tan());
    let dlon = (sinap * az.sin() / plat.cos()).asin();
    let plon = if over_pole { lon + PI - dlon } else { lon + dlon };
    (1.0 / (1.0 - rp * rp).sqrt(), plat, plon)
}

/// The four grid points around a pierce point (degrees) as (lat, lon) keys — south-west,
/// north-west, south-east, north-east — and the point's place between them (RTKLIB `searchigp`).
fn grid_around(lat: f64, lon: f64) -> ([Igp; 4], f64, f64) {
    let lon = if lon >= 180.0 { lon - 360.0 } else if lon < -180.0 { lon + 360.0 } else { lon };
    let fl = |v: f64, s: f64| ((v / s).floor() * s) as i16;
    let (latp, mut lonp, x, y);
    if (-55.0..55.0).contains(&lat) {
        latp = [fl(lat, 5.0), fl(lat, 5.0) + 5];
        let l = fl(lon, 5.0);
        lonp = [l, l, l + 5, l + 5];
        (x, y) = ((lon - l as f64) / 5.0, (lat - latp[0] as f64) / 5.0);
    } else {
        let la = fl(lat - 5.0, 10.0) + 5;
        latp = [la, la + 10];
        let l = fl(lon, 10.0);
        lonp = [l, l, l + 10, l + 10];
        (x, y) = ((lon - l as f64) / 10.0, (lat - la as f64) / 10.0);
        if (75.0..85.0).contains(&lat) {
            lonp[1] = fl(lon, 90.0);
            lonp[3] = lonp[1] + 90;
        } else if (-85.0..-75.0).contains(&lat) {
            lonp[0] = fl(lon - 50.0, 90.0) + 40;
            lonp[2] = lonp[0] + 90;
        } else if lat >= 85.0 {
            lonp = [fl(lon, 90.0); 4];
        } else if lat < -85.0 {
            lonp = [fl(lon - 50.0, 90.0) + 40; 4];
        }
    }
    let lonp = lonp.map(|l| if l == 180 { -180 } else { l });
    ([(latp[0], lonp[0]), (latp[1], lonp[1]), (latp[0], lonp[2]), (latp[1], lonp[3])], x, y)
}

/// The MOPS slant tropospheric delay (m) at latitude `lat` (rad), height `h` (m), elevation `el`
/// (rad) and day of year `doy` (RTKLIB `sbstropcorr`). Needs no broadcast data.
pub fn tropo(lat: f64, h: f64, el: f64, doy: f64) -> f64 {
    if !(-100.0..=10_000.0).contains(&h) || el <= 0.0 {
        return 0.0;
    }
    // Average and seasonal variation of pressure (hPa), temperature (K), water vapour pressure
    // (hPa), temperature lapse rate (K/m) and water vapour lapse rate at |lat| 15, 30, 45, 60, 75.
    const MET: [[f64; 10]; 5] = [
        [1013.25, 299.65, 26.31, 6.30E-3, 2.77, 0.00, 0.00, 0.00, 0.00E-3, 0.00],
        [1017.25, 294.15, 21.79, 6.05E-3, 3.15, -3.75, 7.00, 8.85, 0.25E-3, 0.33],
        [1015.75, 283.15, 11.66, 5.58E-3, 2.57, -2.25, 11.00, 7.24, 0.32E-3, 0.46],
        [1011.75, 272.15, 6.78, 5.39E-3, 1.81, -1.75, 15.00, 5.36, 0.81E-3, 0.74],
        [1013.00, 263.65, 4.11, 4.53E-3, 1.55, -0.50, 14.50, 3.39, 0.62E-3, 0.30],
    ];
    let (k1, k2, rd, gm, g) = (77.604, 382_000.0, 287.054, 9.784, 9.80665);
    let a = lat.to_degrees().abs();
    let mut met = if a <= 15.0 {
        MET[0]
    } else if a >= 75.0 {
        MET[4]
    } else {
        let j = (a / 15.0) as usize;
        let f = (a - j as f64 * 15.0) / 15.0;
        std::array::from_fn(|i| (1.0 - f) * MET[j - 1][i] + f * MET[j][i])
    };
    let c = (2.0 * PI * (doy - if lat >= 0.0 { 28.0 } else { 211.0 }) / 365.25).cos();
    for i in 0..5 {
        met[i] -= met[i + 5] * c;
    }
    let [p, t, e, beta, lambda, ..] = met;
    let zh = 1e-6 * k1 * rd * p / gm * (1.0 - beta * h / t).powf(g / (rd * beta));
    let zw = 1e-6 * k2 * rd / (gm * (lambda + 1.0) - beta * rd) * e / t * (1.0 - beta * h / t).powf((lambda + 1.0) * g / (rd * beta) - 1.0);
    (zh + zw) * 1.001 / (0.002001 + el.sin().powi(2)).sqrt()
}

/// Day of year (1.0 at 1 January 00:00) of GPS `week` and seconds of week.
pub fn day_of_year(week: u32, sow: f64) -> f64 {
    let mut days = week as f64 * 7.0 + sow / 86_400.0 + 5.0; // GPS time began on 6 January 1980
    let mut year = 1980;
    loop {
        let len = if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) { 366.0 } else { 365.0 };
        if days < len {
            return days + 1.0;
        }
        days -= len;
        year += 1;
    }
}

/// One SBAS satellite's message decoder and the corrections it has sent.
pub struct Sbas {
    /// Two decoders, one per way of pairing the symbols into code words.
    lanes: [Viterbi; 2],
    bits: [Vec<u8>; 2],
    prev: Option<f32>,
    odd: bool,
    /// Messages decoded, by type.
    pub counts: BTreeMap<u8, u32>,
    pub corr: Corrections,
}

impl Default for Sbas {
    fn default() -> Self {
        Self { lanes: [Viterbi::new(G1, G2), Viterbi::new(G1, G2)], bits: [Vec::new(), Vec::new()], prev: None, odd: false, counts: BTreeMap::new(), corr: Corrections::default() }
    }
}

impl Sbas {
    /// Feeds one 2 ms symbol (prompt I summed over it) received at `now` (s).
    pub fn push(&mut self, sym: f64, now: f64) {
        let s = -sym as f32; // a positive soft value means coded bit 1, sent as −1
        if let Some(p) = self.prev {
            // Lane 0 pairs symbols (0, 1), (2, 3)…; lane 1 (1, 2), (3, 4)…
            let l = usize::from(!self.odd);
            self.lanes[l].push(p, s);
            if self.lanes[l].pending() >= TRACEBACK + 32 {
                let m = self.lanes[l].metric();
                let best = (0..64).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap_or(0);
                self.lanes[l].traceback(best, TRACEBACK, &mut self.bits[l]);
                self.frame(l, now);
            }
        }
        self.prev = Some(s);
        self.odd = !self.odd;
    }

    /// Finds checked messages in a lane's decided bits, upright or inverted (the Costas loop's
    /// 180° ambiguity inverts every bit; the code's odd-weight generators carry that through).
    fn frame(&mut self, l: usize, now: f64) {
        let mut start = 0;
        while self.bits[l].len() - start >= MSG {
            let w = &self.bits[l][start..start + MSG];
            let head = get(w, 0, 8) as u8;
            let msg = if PREAMBLES.contains(&head) && crc_ok(w) {
                Some(w.to_vec())
            } else if PREAMBLES.contains(&!head) {
                Some(w.iter().map(|b| b ^ 1).collect::<Vec<u8>>()).filter(|m| crc_ok(m))
            } else {
                None
            };
            if let Some(m) = msg {
                let kind = self.corr.apply(&m, now);
                *self.counts.entry(kind).or_default() += 1;
                start += MSG;
            } else {
                start += 1;
            }
        }
        self.bits[l].drain(..start);
    }
}

/// Test and demo helpers: encodes messages into symbols.
pub mod synth {
    use super::*;

    /// A 250-bit message from a type and its 212 data bits, with preamble `n` (0–2) and CRC.
    pub fn message(n: usize, kind: u8, data: &[u8]) -> Vec<u8> {
        let mut m: Vec<u8> = (0..8).map(|i| PREAMBLES[n % 3] >> (7 - i) & 1).chain((0..6).map(|i| kind >> (5 - i) & 1)).collect();
        m.extend_from_slice(&data[..212]);
        let crc = sdr_dsp::crc::crc24_bits(m.iter().map(|&b| b == 1), 0x86_4CFB, 0);
        m.extend((0..24).map(|i| (crc >> (23 - i) & 1) as u8));
        m
    }

    /// Convolutionally encodes bits into `±1` symbols (bit 0 → +1), G1 first.
    pub fn encode(bits: &[u8]) -> Vec<i8> {
        let mut sr = 0u8;
        let mut out = Vec::with_capacity(bits.len() * 2);
        for &b in bits {
            sr = ((sr << 1) | b) & 0x7f;
            for g in [G1, G2] {
                out.push(if (sr & g).count_ones() & 1 == 0 { 1 } else { -1 });
            }
        }
        out
    }
}

/// Real MSAS messages (mask: GPS 2–32, SBAS 129 and 137; IODP 3, IODI 3) as hex: MT1, MT2, MT25,
/// MT18 and MT26, found by preamble and CRC in RTKLIB's test log
/// `test/data/rcvraw/gw10_20110121.sbas`.
#[cfg(test)]
pub(crate) const REAL: [&str; 5] = [
    "c605fffffffc00000000000000000000000202000000000000000000ff8f5400",
    "5308dffc010005ffc00dffc009ffdffc001ffdffdfffbabbbbbb9bbb83a9ce00",
    "5366819010029ee7ed83018202819bbe1a08bf8008ffa00000004066d9f80640",
    "c648e30003ffc180ffc0c03ff0001ff00007fc0000fc00003f00000025044d80",
    "9a6a0817a09d03e81b809c0ff0df86fc23c0ee06682b411c06e02fe0200ac780",
];

/// A message's 250 bits from its hex form.
#[cfg(test)]
pub(crate) fn hex_bits(h: &str) -> Vec<u8> {
    h.as_bytes()
        .chunks(2)
        .flat_map(|c| {
            let v = u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap();
            (0..8).rev().map(move |i| v >> i & 1)
        })
        .take(MSG)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_messages_check_and_parse() {
        let mut c = Corrections::default();
        for (h, kind) in REAL.into_iter().zip([1, 2, 25, 18, 26]) {
            let m = hex_bits(h);
            assert!(PREAMBLES.contains(&(get(&m, 0, 8) as u8)) && crc_ok(&m), "{h}");
            assert_eq!(c.apply(&m, 10.0), kind);
        }
        let mut bad = hex_bits(REAL[1]);
        bad[100] ^= 1;
        assert!(!crc_ok(&bad));
        // MT1: 31 GPS satellites from PRN 2, then two SBAS.
        assert_eq!(c.mask.len(), 33);
        assert_eq!((c.mask[0], c.mask[30], c.mask[31], c.iodp), (2, 32, 129, 3));
        // MT2 slots 1–13 are PRN 2–14: PRN 4 (slot 3) +0.125 m at UDREI 10, PRN 11 0 m at UDREI 6;
        // PRN 3 is UDREI 14 (not monitored), so not kept.
        assert_eq!(c.fast.get(&4).map(|f| f.prc), Some(0.125));
        assert_eq!(c.fast.get(&11).map(|f| f.prc), Some(0.0));
        assert!(!c.fast.contains_key(&3));
        // MT25, velocity code 1: slot 16 (PRN 17) and slot 31 (PRN 32).
        let l = &c.long[&17];
        assert_eq!((l.iode, l.dpos, l.t0), (50, [2.0, 2.5, -8.875], Some(1632.0)));
        assert_eq!(l.dvel, [6.0 / 2048.0, 3.0 / 2048.0, 4.0 / 2048.0]);
        assert_eq!((l.daf0, l.daf1), (-37.0 * 2f64.powi(-31), 5.0 * 2f64.powi(-39)));
        assert_eq!((c.long[&32].iode, c.long[&32].dpos), (13, [4.25, -2.0, 1.0]));
        // MT18 band 8 (longitudes 140–175 E), then MT26 block 2 of it.
        let (iodi, igps) = c.igp_mask[8].as_ref().unwrap();
        assert_eq!((*iodi, igps.len()), (3, 66));
        assert!(igps.iter().all(|&(lat, lon)| (140..=175).contains(&lon) && (-85..=85).contains(&lat)));
        // Block 2 holds grid points 30–44: 11 of 15 monitored (GIVEI < 15), first 11 × 0.125 m.
        assert_eq!(c.igps.len(), 11);
        assert_eq!(c.igps[&igps[30]].0, 1.375);
        // Fast corrections go stale after 30 s, long-term ones after 30 min.
        assert!(c.satellite(17, 50, 10.0, 1632.0).is_none(), "PRN 17 has no fast correction here");
        c.fast.insert(17, Fast { prc: -1.5, at: 10.0 });
        let s = c.satellite(17, 50, 20.0, 1632.0 + 100.0).unwrap();
        assert_eq!(s.prc, -1.5);
        assert!((s.dpos[0] - (2.0 + 100.0 * 6.0 / 2048.0)).abs() < 1e-12);
        assert!(c.satellite(17, 51, 20.0, 1632.0).is_none(), "another IODE");
        assert!(c.satellite(17, 50, 41.0, 1632.0).is_none(), "fast correction too old");
    }

    /// Symbols of encoded messages, fed with either polarity and either pairing, come out as
    /// the same messages.
    #[test]
    fn symbols_decode_in_any_alignment_and_polarity() {
        let data: Vec<u8> = (0..212).map(|i| (i * 7 % 5 == 0) as u8).collect();
        let bits: Vec<u8> = (0..4).flat_map(|n| synth::message(n, if n == 2 { 63 } else { 0 }, &data)).collect();
        // Zeros after, so the decoder can release the last message.
        let syms = synth::encode(&[bits, vec![0; 200]].concat());
        for (skip, sign) in [(0usize, 1.0), (1, 1.0), (0, -1.0), (1, -1.0)] {
            let mut s = Sbas::default();
            for &v in &syms[skip..] {
                s.push(v as f64 * sign, 0.0);
            }
            // The first message is cut when the pairing is off by one; the rest always decode.
            let n: u32 = s.counts.values().sum();
            assert!(n >= 3, "skip {skip} sign {sign}: {:?}", s.counts);
            assert!(s.counts.get(&63) == Some(&1) && s.counts.keys().all(|k| [0, 63].contains(k)));
        }
    }

    /// At |lat| ≤ 15° there is no seasonal term: at sea level the source's first row gives a
    /// zenith delay of 2.3069 m dry (77.604·287.054·1013.25/9.784 µm) plus 0.2745 m wet, and
    /// the mapping 1.001/√(0.002001 + sin²el) makes it ~10 times that at 5°.
    #[test]
    fn mops_troposphere() {
        let z = tropo(10f64.to_radians(), 0.0, PI / 2.0, 100.0);
        assert!((z - 2.5814).abs() < 1e-3, "{z}");
        let low = tropo(10f64.to_radians(), 0.0, 5f64.to_radians(), 100.0);
        assert!((low / z - (1.002001 / (0.002001 + 5f64.to_radians().sin().powi(2))).sqrt()).abs() < 1e-9);
        // Higher up, less air; below the horizon, nothing.
        assert!(tropo(10f64.to_radians(), 2000.0, PI / 2.0, 100.0) < z * 0.85);
        assert_eq!(tropo(0.0, 0.0, -0.1, 1.0), 0.0);
        // GPS time began on day 6 of a leap year: 360 days later is day 366, one more day 1.
        assert_eq!(day_of_year(0, 0.0), 6.0);
        assert_eq!(day_of_year(0, 360.0 * 86_400.0), 366.0);
        assert_eq!(day_of_year(0, 361.5 * 86_400.0), 1.5);
    }

    /// Straight up the pierce point is overhead with factor 1; a grid of 4 m vertical gives 4 m
    /// there and more towards the horizon; with one corner missing the triangle still works, and
    /// with two missing there is no correction.
    #[test]
    fn grid_iono_interpolates_and_slants() {
        let mut c = Corrections::default();
        for key in [(50, 10), (55, 10), (50, 15), (55, 15)] {
            c.igps.insert(key, (4.0, 0.0));
        }
        let (lat, lon) = (52f64.to_radians(), 12f64.to_radians());
        let up = c.iono(lat, lon, 0.0, PI / 2.0, 1.0).unwrap();
        assert!((up - 4.0).abs() < 1e-9, "{up}");
        let slant = c.iono(lat, lon, 0.0, 60f64.to_radians(), 1.0).unwrap();
        assert!(slant > 4.3 && slant < 5.0, "{slant}");
        c.igps.remove(&(55, 15));
        assert!(c.iono(lat, lon, 0.0, PI / 2.0, 1.0).is_some());
        c.igps.remove(&(50, 10));
        assert!(c.iono(lat, lon, 0.0, PI / 2.0, 1.0).is_none());
        assert!(c.iono(lat, lon, 0.0, PI / 2.0, 1000.0).is_none(), "too old");
        let (keys, x, y) = grid_around(52.0, 12.0);
        assert_eq!((keys, (x * 10.0).round(), (y * 10.0).round()), ([(50, 10), (55, 10), (50, 15), (55, 15)], 4.0, 4.0));
    }

    /// Six satellites whose broadcast orbits and clocks are off by what MT25 corrects, whose
    /// pseudoranges carry a fast error MT2 corrects and a 3 m (vertical) ionosphere the grid knows:
    /// with the corrections the fix lands on the truth, without them it is metres off.
    #[test]
    fn corrections_move_a_fix_toward_truth() {
        use crate::pvt::{C, Meas, SvState, az_el, ecef_to_geodetic, geodetic_to_ecef, solve_corrected};
        let rx = geodetic_to_ecef(48.0, 11.0, 300.0);
        let (lat, lon) = (48f64.to_radians(), 11f64.to_radians());
        let (bias, now, doy, t) = (1_000.0, 1.0, 100.0, 200_000.0);
        let mut c = Corrections { mask: (2..=7).collect(), mask_at: Some(0.0), ..Default::default() };
        for la in (20..=80).step_by(5) {
            for lo in (-60..=80).step_by(5) {
                c.igps.insert((la, lo), (3.0, 0.0));
            }
        }
        let mut meas = Vec::new();
        for (k, (slat, slon)) in [(48.0, 11.0), (70.0, 30.0), (30.0, 40.0), (25.0, -15.0), (60.0, -30.0), (35.0, 10.0)].into_iter().enumerate() {
            let prn = k as u8 + 2;
            let truth = geodetic_to_ecef(slat, slon, 20_200_000.0);
            let dpos = [0.125 * (9.0 * k as f64 - 20.0), 0.125 * (40.0 - 13.0 * k as f64), 0.125 * (7.0 * k as f64)];
            let dclk = 30.0 * (k as f64 - 2.5) * 2f64.powi(-31);
            let err = 0.125 * ((17 * k) % 40) as f64 - 2.5;
            c.long.insert(prn, Long { iode: 0x2a, dpos, dvel: [0.0; 3], daf0: dclk, daf1: 0.0, t0: None, at: 0.0 });
            c.fast.insert(prn, Fast { prc: -err, at: 0.0 });
            // The range as the solver models it: the satellite turned with the Earth during travel.
            let mut tau = 0.07f64;
            let mut range = 0.0;
            for _ in 0..3 {
                let (s, co) = (7.2921151467e-5 * tau).sin_cos();
                let p = [co * truth[0] + s * truth[1], -s * truth[0] + co * truth[1], truth[2]];
                range = ((p[0] - rx[0]).powi(2) + (p[1] - rx[1]).powi(2) + (p[2] - rx[2]).powi(2)).sqrt();
                tau = range / C;
            }
            let (az, el) = az_el(&rx, &truth);
            let (az, el) = (az.to_radians(), el.to_radians());
            let atmosphere = tropo(lat, 300.0, el, doy) + c.iono(lat, lon, az, el, now).unwrap();
            meas.push(Meas {
                gps: Some((prn, 0x2a)),
                t,
                sv: SvState { pos: std::array::from_fn(|i| truth[i] - dpos[i]), clock: -dclk },
                pr: range + bias + atmosphere + err,
            });
        }
        let off = |f: &crate::pvt::Fix| ((f.pos[0] - rx[0]).powi(2) + (f.pos[1] - rx[1]).powi(2) + (f.pos[2] - rx[2]).powi(2)).sqrt();
        let (plain, n0, _) = solve_corrected(&meas, None, doy).unwrap();
        let (fixed, n, rms) = solve_corrected(&meas, Some((&c, now)), doy).unwrap();
        assert_eq!((n0, n), (0, 6));
        assert!(off(&plain) > 5.0, "uncorrected only {:.2} m off", off(&plain));
        assert!(off(&fixed) < 0.2 && rms < 0.1, "corrected {:.3} m off, rms {rms:.3}", off(&fixed));
        assert!((fixed.clock_bias - bias).abs() < 0.2);
        let (flat, _, _) = ecef_to_geodetic(fixed.pos[0], fixed.pos[1], fixed.pos[2]);
        assert!((flat - 48.0).abs() < 1e-5);
    }

    #[test]
    fn providers() {
        assert_eq!((provider(123), provider(135), provider(137), provider(127), provider(150)), ("EGNOS", "WAAS", "MSAS", "GAGAN", "SBAS"));
    }
}
