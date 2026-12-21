//! Presets that used to be hard-coded (frequency bands, channel widths, signal kinds) live as JSON
//! documents. The port is [`ConfigSource`]: where a named document comes from. Two adapters:
//! [`Builtin`], the files in the repository's `config/` folder compiled in, and [`Folder`], the
//! user's own files (`<config dir>/<name>.json`, desktop only). [`load`] reads a list from the
//! built-in source and merges the user's list into it by key: an entry with the same key
//! replaces the built-in one, a new key is added at the end.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Port: where a named JSON document comes from (`None` when that source has no such document).
pub trait ConfigSource {
    fn read(&self, name: &str) -> Option<String>;
}

/// The defaults shipped with RustSDR (the repository's `config/` folder).
pub struct Builtin;

/// Every built-in document: name and contents.
pub const BUILTIN: &[(&str, &str)] = &[
    ("monitor-bands", include_str!("../../../config/monitor-bands.json")),
    ("signal-kinds", include_str!("../../../config/signal-kinds.json")),
    ("decoder-bands", include_str!("../../../config/decoder-bands.json")),
    ("room-sweep-bands", include_str!("../../../config/room-sweep-bands.json")),
    ("room-sweep-expected", include_str!("../../../config/room-sweep-expected.json")),
    ("room-sweep-suspect", include_str!("../../../config/room-sweep-suspect.json")),
    ("drone-bands", include_str!("../../../config/drone-bands.json")),
    ("converters", include_str!("../../../config/converters.json")),
    ("transmit-bands", include_str!("../../../config/transmit-bands.json")),
    ("satellites", include_str!("../../../config/satellites.json")),
    ("tempest", include_str!("../../../config/tempest.json")),
];

impl ConfigSource for Builtin {
    fn read(&self, name: &str) -> Option<String> {
        BUILTIN.iter().find(|d| d.0 == name).map(|d| d.1.to_string())
    }
}

/// The user's own documents: `<dir>/<name>.json`.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(format!("{name}.json"))
    }
}

impl ConfigSource for Folder {
    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.path(name)).ok()
    }
}

/// An entry that can be overridden by a user entry with the same key.
pub trait Keyed {
    fn key(&self) -> &str;
}

/// The list `name` from `builtin`, with the list from `user` merged in by key, and a message when
/// the user's document could not be read. A broken built-in document is a bug: it panics (tests
/// load every one).
pub fn load<T: DeserializeOwned + Keyed>(builtin: &dyn ConfigSource, user: Option<&dyn ConfigSource>, name: &str) -> (Vec<T>, Option<String>) {
    let text = builtin.read(name).unwrap_or_else(|| panic!("no built-in {name}"));
    let mut all: Vec<T> = serde_json::from_str(&text).unwrap_or_else(|e| panic!("built-in {name}: {e}"));
    let Some(text) = user.and_then(|u| u.read(name)).filter(|t| !t.trim().is_empty()) else {
        return (all, None);
    };
    match serde_json::from_str::<Vec<T>>(&text) {
        Ok(mine) => {
            for e in mine {
                match all.iter_mut().find(|a| a.key() == e.key()) {
                    Some(a) => *a = e,
                    None => all.push(e),
                }
            }
            (all, None)
        }
        Err(e) => (all, Some(format!("{name}.json: {e}"))),
    }
}

static USER: OnceLock<PathBuf> = OnceLock::new();
static ERRORS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The user's settings folder for [`load_once`]. The app sets it once at start; tests never do,
/// so they only see the built-in documents.
pub fn set_user_folder(dir: PathBuf) {
    _ = USER.set(dir);
}

/// [`load`] from the built-in documents and the folder given to [`set_user_folder`], for tables
/// read once into a static (user changes apply at the next start). A broken user document is
/// printed and kept for [`take_errors`].
pub fn load_once<T: DeserializeOwned + Keyed>(name: &str) -> Vec<T> {
    let user = USER.get().map(|d| Folder(d.clone()));
    let (all, err) = load(&Builtin, user.as_ref().map(|f| f as &dyn ConfigSource), name);
    if let Some(e) = err {
        eprintln!("{e}");
        ERRORS.lock().unwrap_or_else(|p| p.into_inner()).push(e);
    }
    all
}

/// Messages about user documents [`load_once`] could not read, since the last call.
pub fn take_errors() -> Vec<String> {
    std::mem::take(&mut *ERRORS.lock().unwrap_or_else(|p| p.into_inner()))
}

/// A band preset for the band monitor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Band {
    /// Heading it is listed under.
    #[serde(default)]
    pub group: String,
    pub name: String,
    pub lo_hz: f64,
    pub hi_hz: f64,
    /// One bar per channel this wide.
    pub channel_hz: f64,
    /// The signal kind (by name) that counts by default.
    #[serde(default = "any")]
    pub kind: String,
}

fn any() -> String {
    "Any signal".into()
}

impl Keyed for Band {
    fn key(&self) -> &str {
        &self.name
    }
}

/// A kind of signal, recognised by its occupied width (bins within 8 dB of the peak).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignalKind {
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub min_hz: f64,
    /// No upper limit when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hz: Option<f64>,
}

impl SignalKind {
    pub fn fits(&self, width_hz: f64) -> bool {
        width_hz >= self.min_hz && self.max_hz.is_none_or(|m| width_hz < m)
    }
}

impl Keyed for SignalKind {
    fn key(&self) -> &str {
        &self.name
    }
}

/// Where one decoder card can listen (`decoder-bands`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecoderBands {
    /// The decoder's id.
    pub decoder: String,
    pub bands: Vec<DecoderBand>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecoderBand {
    pub label: String,
    pub hz: f64,
    #[serde(default)]
    pub about: String,
    /// Plugin preset; "" = the plugin's defaults.
    #[serde(default)]
    pub preset: String,
    /// Receiver mode ("Nfm", "Usb", …); absent: the card's own.
    #[serde(default)]
    pub mode: Option<String>,
    /// Receiver bandwidth; absent: the card's own.
    #[serde(default)]
    pub bandwidth_hz: Option<f64>,
    /// Lowest sample rate wanted here, above the plugin's own minimum; absent: the plugin's minimum.
    #[serde(default)]
    pub sample_rate_hz: Option<f64>,
    /// Merged into the plugin's settings.
    #[serde(default)]
    pub settings: Option<serde_json::Value>,
}

impl Keyed for DecoderBands {
    fn key(&self) -> &str {
        &self.decoder
    }
}

/// A named frequency range (`room-sweep-bands`, `room-sweep-expected`, `room-sweep-suspect`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub name: String,
    pub lo_hz: f64,
    pub hi_hz: f64,
    /// Expected services: sends all the time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steady: bool,
}

impl Keyed for Span {
    fn key(&self) -> &str {
        &self.name
    }
}

/// A drone-links band preset (`drone-bands`); `id` is the CLI's short name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DroneBand {
    pub id: String,
    pub name: String,
    pub lo_hz: f64,
    pub hi_hz: f64,
}

impl Keyed for DroneBand {
    fn key(&self) -> &str {
        &self.id
    }
}

/// A converter preset (`converters`): real frequency minus the radio's frequency.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Converter {
    pub name: String,
    pub hz: f64,
}

impl Keyed for Converter {
    fn key(&self) -> &str {
        &self.name
    }
}

/// A clock this computer may give off, and where to listen for it (`tempest`, Sweep › This computer).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clock {
    pub name: String,
    /// One line on why it radiates there.
    pub why: String,
    pub mhz: Vec<f64>,
    /// Below the VHF range: needs direct sampling or an upconverter.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hf_only: bool,
}

impl Keyed for Clock {
    fn key(&self) -> &str {
        &self.name
    }
}

/// An example user file for `monitor-bands`: one band the built-in list does not have.
pub const EXAMPLE_BANDS: &str = r#"[
  {
    "group": "My bands",
    "name": "Local repeater outputs · 438.6–439.8 MHz",
    "lo_hz": 438600000,
    "hi_hz": 439800000,
    "channel_hz": 12500,
    "kind": "DMR"
  }
]
"#;

#[cfg(test)]
mod tests {
    use super::*;

    struct Mem(&'static str);
    impl ConfigSource for Mem {
        fn read(&self, _: &str) -> Option<String> {
            Some(self.0.into())
        }
    }

    #[test]
    fn every_builtin_document_loads_and_is_consistent() {
        let (bands, e1) = load::<Band>(&Builtin, None, "monitor-bands");
        let (kinds, e2) = load::<SignalKind>(&Builtin, None, "signal-kinds");
        assert!(e1.is_none() && e2.is_none() && !bands.is_empty() && kinds[0].name == "Any signal");
        for b in &bands {
            assert!(b.lo_hz < b.hi_hz && b.channel_hz > 0.0 && (b.hi_hz - b.lo_hz) / b.channel_hz <= 5000.0, "{}", b.name);
            assert!(kinds.iter().any(|k| k.name == b.kind), "{}: unknown kind {}", b.name, b.kind);
        }
        assert!(kinds.iter().all(|k| k.max_hz.is_none_or(|m| k.min_hz < m)));
        for (name, text) in BUILTIN {
            let v: Vec<serde_json::Value> = serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!v.is_empty(), "{name}");
        }
        let (decs, _) = load::<DecoderBands>(&Builtin, None, "decoder-bands");
        assert!(decs.iter().all(|d| !d.bands.is_empty() && d.bands.iter().all(|b| b.hz > 0.0)));
        for name in ["room-sweep-bands", "room-sweep-expected", "room-sweep-suspect"] {
            assert!(load::<Span>(&Builtin, None, name).0.iter().all(|s| s.lo_hz < s.hi_hz), "{name}");
        }
        assert!(load::<DroneBand>(&Builtin, None, "drone-bands").0.iter().all(|b| b.lo_hz < b.hi_hz));
        assert!(load::<Clock>(&Builtin, None, "tempest").0.iter().all(|c| !c.mhz.is_empty() && !c.why.is_empty()));
        assert_eq!(load::<Converter>(&Builtin, None, "converters").0[0].hz, 0.0);
    }

    #[test]
    fn user_entries_replace_and_add() {
        let (bands, err) = load::<Band>(&Builtin, Some(&Mem(EXAMPLE_BANDS)), "monitor-bands");
        assert!(err.is_none() && bands.last().unwrap().name.starts_with("Local repeater"));
        let n = bands.len();
        let same = r#"[{"name": "2 m · 144–146 MHz", "lo_hz": 144000000, "hi_hz": 145000000, "channel_hz": 25000}]"#;
        let (b2, _) = load::<Band>(&Builtin, Some(&Mem(Box::leak(same.to_string().into_boxed_str()))), "monitor-bands");
        assert_eq!(b2.len(), n - 1, "replaced, not added");
        let two = b2.iter().find(|b| b.name.starts_with("2 m")).unwrap();
        assert!(two.hi_hz == 145e6 && two.kind == "Any signal");
        let (b3, err) = load::<Band>(&Builtin, Some(&Mem("not json")), "monitor-bands");
        assert!(err.is_some() && b3.len() == n - 1, "a broken user file keeps the built-in list");
    }
}
