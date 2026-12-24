//! Transmit lock: a signal may only go out when all of it lies inside a band the user is allowed to
//! use. Every transmit path must call [`check`] first. Defaults follow CEPT ERC Recommendation 70-03
//! (licence-free short-range devices) and the IARU Region 1 band plan (config/transmit-bands.json);
//! national rules differ, and the user stays responsible for their licence.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Licence {
    /// Licence-free short-range devices (low power, duty-cycle limits apply).
    None,
    /// Radio amateur licence.
    Amateur,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub from_hz: f64,
    pub to_hz: f64,
    pub licence: Licence,
    /// Maximum radiated power in mW (ERP); `None` = set by the licence.
    #[serde(default)]
    pub max_mw: Option<f64>,
    /// Share of any hour a transmitter may be on (0.01 = 1 %); `None` = no duty-cycle limit.
    #[serde(default)]
    pub duty: Option<f64>,
    pub name: String,
}

/// A band no transmit path may touch in any mode, not even into a cable: software cannot tell a
/// cable from an antenna (aviation, marine, distress, GNSS, mobile networks).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Protected {
    pub from_hz: f64,
    pub to_hz: f64,
    pub name: String,
}

/// The protected bands, from `config/transmit-protected.json`. Built-in only, like [`europe`].
pub fn protected() -> Vec<Protected> {
    use sdr_catalog::ConfigSource;
    let text = sdr_catalog::Builtin.read("transmit-protected").expect("built-in transmit-protected");
    serde_json::from_str(&text).expect("built-in transmit-protected")
}

/// Refuses a signal `bandwidth_hz` wide centred on `hz` if any of it touches a protected band.
pub fn check_protected(hz: f64, bandwidth_hz: f64, bands: &[Protected]) -> Result<(), String> {
    let (lo, hi) = (hz - bandwidth_hz / 2.0, hz + bandwidth_hz / 2.0);
    if !(lo.is_finite() && hi.is_finite() && bandwidth_hz >= 0.0) {
        return Err("invalid frequency".into());
    }
    match bands.iter().find(|b| hi >= b.from_hz && lo <= b.to_hz) {
        Some(b) => Err(format!(
            "{:.4}–{:.4} MHz touches the {} band ({:.3}–{:.3} MHz), which is never transmitted on, not even into a cable",
            lo / 1e6, hi / 1e6, b.name, b.from_hz / 1e6, b.to_hz / 1e6
        )),
        None => Ok(()),
    }
}

/// Europe (CEPT / IARU Region 1), from `config/transmit-bands.json`. PMR446 is left out on purpose:
/// it is only allowed from radios with a fixed antenna, which an SDR is not. Built-in only: a
/// settings file does not widen the transmit lock.
pub fn europe() -> Vec<Segment> {
    use sdr_catalog::ConfigSource;
    let text = sdr_catalog::Builtin.read("transmit-bands").expect("built-in transmit-bands");
    serde_json::from_str(&text).expect("built-in transmit-bands")
}

/// The segment that allows a signal `bandwidth_hz` wide centred on `hz`, or why it is refused.
pub fn check<'a>(
    hz: f64,
    bandwidth_hz: f64,
    licences: &[Licence],
    segments: &'a [Segment],
) -> Result<&'a Segment, String> {
    let (lo, hi) = (hz - bandwidth_hz / 2.0, hz + bandwidth_hz / 2.0);
    if !(lo.is_finite() && hi.is_finite() && bandwidth_hz >= 0.0) {
        return Err("invalid frequency".into());
    }
    let inside = |s: &&Segment| lo >= s.from_hz && hi <= s.to_hz;
    if let Some(s) = segments
        .iter()
        .filter(inside)
        .find(|s| licences.contains(&s.licence))
    {
        return Ok(s);
    }
    Err(match segments.iter().find(inside) {
        Some(s) => format!(
            "{} needs a {:?} licence, which is not enabled",
            s.name, s.licence
        )
        .to_lowercase(),
        None if segments.iter().any(|s| hi > s.from_hz && lo < s.to_hz) => {
            "the signal runs over the edge of the band; move it inward or make it narrower".into()
        }
        None => format!("{:.4} MHz is not in a band you may transmit on", hz / 1e6),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_inside_allowed_bands() {
        let eu = europe();
        let free = [Licence::None];
        let ham = [Licence::None, Licence::Amateur];
        assert_eq!(
            check(433.92e6, 10e3, &free, &eu).unwrap().name,
            "433 MHz SRD"
        );
        assert!(
            check(7.078e6, 3e3, &free, &eu)
                .unwrap_err()
                .contains("amateur licence")
        );
        assert_eq!(check(7.078e6, 3e3, &ham, &eu).unwrap().name, "40 m");
        // Air band, PMR446 and broadcast FM are never allowed.
        for f in [121.5e6, 446.00625e6, 100.0e6] {
            assert!(check(f, 12.5e3, &ham, &eu).is_err(), "{f}");
        }
        // Straddling a band edge is refused.
        assert!(
            check(868.595e6, 20e3, &free, &eu)
                .unwrap_err()
                .contains("edge")
        );
        assert!(check(f64::NAN, 1.0, &ham, &eu).is_err());
        assert_eq!((eu.len(), eu[0].max_mw, eu[4].from_hz, eu[19].to_hz), (20, Some(10.0), 1.81e6, 5850e6));
        assert_eq!(eu.iter().map(|s| s.duty).collect::<Vec<_>>()[..5], [Some(0.1), Some(0.01), Some(0.1), None, None]);
    }

    #[test]
    fn protected_bands_refused() {
        let p = protected();
        for f in [121.5e6, 162.0e6, 406.05e6, 1090e6, 1575.42e6, 1227.6e6, 806e6, 947e6, 1842.5e6, 2140e6, 2655e6, 3500e6] {
            assert!(check_protected(f, 0.0, &p).is_err(), "{f}");
        }
        // Wholly outside: fine; an edge reaching in: refused.
        for f in [433.92e6, 868.3e6, 144.8e6, 2450e6, 10e6] {
            assert_eq!(check_protected(f, 25e3, &p), Ok(()), "{f}");
        }
        assert!(check_protected(107.9e6, 250e3, &p).unwrap_err().contains("aviation"));
        assert!(check_protected(f64::NAN, 0.0, &p).is_err());
    }
}
