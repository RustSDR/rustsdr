//! Which satellites RustSDR knows: a built-in list (config/satellites.json, through `sdr_catalog`)
//! plus the user's own `satellites.json` (same format; an entry with the same NORAD number replaces
//! the built-in one). An entry may carry its own two TLE lines, for satellites CelesTrak does not
//! list. No I/O: the caller reads the file.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// NORAD catalogue number (CelesTrak downloads by it).
    pub norad: u64,
    pub name: String,
    /// What you can hear from it, in one line.
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub downlinks: Vec<Downlink>,
    /// TLE line 1 and 2, used instead of downloading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tle: Option<[String; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Downlink {
    pub label: String,
    pub hz: f64,
    /// fm, wfm, am, usb, lsb, cw or dsb.
    #[serde(default = "fm")]
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth_hz: Option<f64>,
}

fn fm() -> String {
    "fm".into()
}

/// An example for a new user file: one real satellite the built-in list does not have.
pub const EXAMPLE: &str = r#"[
  {
    "norad": 53106,
    "name": "IO-117 (GreenCube)",
    "about": "Digital packet repeater (GMSK 1200 bit/s), high orbit: long passes.",
    "downlinks": [{ "label": "Digipeater", "hz": 435310000, "mode": "fm", "bandwidth_hz": 15000 }]
  }
]
"#;

/// The built-in list with `user` (the contents of satellites.json, if any) merged in, and a
/// message if the user file could not be read.
pub fn catalogue(user: Option<&str>) -> (Vec<Entry>, Option<String>) {
    use sdr_catalog::ConfigSource;
    let builtin = sdr_catalog::Builtin.read("satellites").expect("built-in satellite list");
    let mut all: Vec<Entry> = serde_json::from_str(&builtin).expect("built-in satellite list");
    let Some(text) = user.filter(|t| !t.trim().is_empty()) else {
        return (all, None);
    };
    match serde_json::from_str::<Vec<Entry>>(text) {
        Ok(mine) => {
            for e in mine {
                match all.iter_mut().find(|a| a.norad == e.norad) {
                    Some(a) => *a = e,
                    None => all.push(e),
                }
            }
            (all, None)
        }
        Err(e) => (all, Some(format!("Your satellites.json could not be read: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_and_user_entries_merge() {
        let (base, err) = catalogue(None);
        assert!(err.is_none() && base.len() >= 8 && base[0].norad == crate::ISS_ID);
        assert!(base.iter().all(|e| e.downlinks.iter().all(|d| d.hz > 1e6)));
        let (all, err) = catalogue(Some(EXAMPLE));
        assert_eq!((all.len(), err), (base.len() + 1, None));
        assert_eq!(all.last().unwrap().downlinks[0].mode, "fm");
        // Same number: replaces; own TLE kept.
        let mine = r#"[{"norad": 25544, "name": "My ISS", "tle": ["1 x", "2 y"]}]"#;
        let (all, _) = catalogue(Some(mine));
        assert_eq!((all.len(), all[0].name.as_str()), (base.len(), "My ISS"));
        assert!(all[0].tle.is_some() && all[0].downlinks.is_empty());
        let (all, err) = catalogue(Some("[{\"name\": 1}]"));
        assert_eq!(all.len(), base.len());
        assert!(err.unwrap().contains("satellites.json"));
    }
}
