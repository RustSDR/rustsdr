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
    ("transmit-protected", include_str!("../../../config/transmit-protected.json")),
    ("satellites", include_str!("../../../config/satellites.json")),
    ("tempest", include_str!("../../../config/tempest.json")),
    ("services", include_str!("../../../config/services.json")),
    ("band-plans", include_str!("../../../config/band-plans.json")),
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

/// A band plan the spectrum can draw (`band-plans`): a region's bands, each with its kind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BandPlan {
    pub name: String,
    #[serde(default)]
    pub about: String,
    pub bands: Vec<PlanBand>,
}

/// One band of a [`BandPlan`]; `kind` picks its colour ("amateur", "broadcast", "aviation", …).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanBand {
    pub name: String,
    pub lo_hz: f64,
    pub hi_hz: f64,
    #[serde(default)]
    pub kind: String,
}

impl Keyed for BandPlan {
    fn key(&self) -> &str {
        &self.name
    }
}

impl BandPlan {
    /// The bands overlapping `lo`–`hi` Hz.
    pub fn bands_in(&self, lo: f64, hi: f64) -> impl Iterator<Item = &PlanBand> {
        self.bands.iter().filter(move |b| b.hi_hz > lo && b.lo_hz < hi)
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

/// A radio service or signal class (`services`): the one place for where it is, how wide, how it is
/// modulated, how to hear it and which decoders read it. Decode, Monitor, Channels, Sweep and the
/// signal identifier all take these facts from here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Service {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub about: String,
    /// Where it is, `[lo, hi]` Hz. Empty: a signal class that can be anywhere (narrow FM voice, SSB).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges_hz: Vec<[f64; 2]>,
    /// Channel spacing; 0 when there is no raster.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub raster_hz: f64,
    /// Typical occupied width, `[min, max]` Hz.
    pub width_hz: [f64; 2],
    /// Modulation family: AM, NFM, WFM, USB, OOK, 2FSK, 4FSK, GFSK, GMSK, AFSK, BPSK, QPSK,
    /// π/4-DQPSK, D8PSK, OFDM, chirp, DSSS, pulse, analog video…
    pub modulation: String,
    /// Symbol rates, baud.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbol_rate: Vec<f64>,
    /// FSK tone offsets from the centre, Hz (4FSK: the four levels).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fsk_levels_hz: Vec<f64>,
    /// Audio tones of an AFSK signal after FM/AM demodulation, Hz.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub afsk_hz: Vec<f64>,
    /// Subcarriers or pilots in the demodulated baseband, Hz (FM stereo pilot, RDS, VOR).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subcarriers_hz: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ofdm: Option<Ofdm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tdma: Option<Tdma>,
    /// Analog video: the line rate, Hz (15 625 for 625-line, 15 734 for 525-line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_rate_hz: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chirp: Option<Chirp>,
    /// Spread spectrum: the spreading code's period, ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_ms: Option<f64>,
    /// How to hear one channel of it.
    pub listen: Listen,
    /// The decoders that read it, and the receiver each wants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decode: Vec<Decode>,
    /// Listed as a signal kind in the Monitor under this name, recognised by `width_hz`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// How a room sweep treats it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sweep: Option<SweepRole>,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ofdm {
    /// Useful symbol times, µs (one per mode or FFT size).
    pub useful_us: Vec<f64>,
    /// Guard (cyclic prefix) fractions of the useful time.
    #[serde(default)]
    pub guard: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tdma {
    pub slot_us: f64,
    pub frame_us: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chirp {
    pub bandwidth_hz: Vec<f64>,
    pub spreading_factor: Vec<u8>,
}

/// A receiver setting: the radio plugin's mode name (Wfm, Nfm, Am, Dsb, Usb, Lsb, Cw) and filter width.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Listen {
    pub mode: String,
    pub bandwidth_hz: f64,
}

/// A decoder (Decode tab id) that reads the service; `preset` is its band preset ("" = any), and
/// mode/width the receiver while it runs (default: [`Service::listen`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Decode {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth_hz: Option<f64>,
}

/// "expected" (normal around here; `steady` when it sends all the time) or "suspect" (look closer).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SweepRole {
    pub role: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steady: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Keyed for Service {
    fn key(&self) -> &str {
        &self.id
    }
}

impl Service {
    /// A class that can be anywhere (no ranges).
    pub fn generic(&self) -> bool {
        self.ranges_hz.is_empty()
    }

    pub fn covers(&self, hz: f64) -> bool {
        self.generic() || self.ranges_hz.iter().any(|r| (r[0]..=r[1]).contains(&hz))
    }

    /// Total width of its ranges; generic classes count as endless.
    pub fn span_hz(&self) -> f64 {
        if self.generic() {
            f64::INFINITY
        } else {
            self.ranges_hz.iter().map(|r| r[1] - r[0]).sum()
        }
    }

    /// The receiver for decoder `id`: (mode, bandwidth).
    pub fn decode_receiver<'a>(&'a self, d: &'a Decode) -> (&'a str, f64) {
        (d.mode.as_deref().unwrap_or(&self.listen.mode), d.bandwidth_hz.unwrap_or(self.listen.bandwidth_hz))
    }
}

/// The built-in services with the user's `services.json` merged in, read once.
pub fn services() -> &'static [Service] {
    static ALL: OnceLock<Vec<Service>> = OnceLock::new();
    ALL.get_or_init(|| load_once("services"))
}

/// The services at `hz`, most specific first (narrowest ranges; classes that can be anywhere last).
pub fn services_at(all: &[Service], hz: f64) -> Vec<&Service> {
    let mut v: Vec<&Service> = all.iter().filter(|s| s.covers(hz)).collect();
    v.sort_by(|a, b| a.span_hz().total_cmp(&b.span_hz()));
    v
}

/// The service and decoder entry for running decoder `id` (band preset `preset`) at `hz`: the most
/// specific service that has this decoder, preferring one whose preset matches.
pub fn decode_at<'a>(all: &'a [Service], id: &str, hz: f64, preset: &str) -> Option<(&'a Service, &'a Decode)> {
    let hits: Vec<(&Service, &Decode)> = services_at(all, hz)
        .into_iter()
        .flat_map(|s| s.decode.iter().filter(|d| d.id == id).map(move |d| (s, d)))
        .collect();
    hits.iter().find(|(_, d)| !preset.is_empty() && d.preset == preset).or(hits.first()).copied()
}

/// The receiver modes [`Listen::mode`] may name (the radio plugin's `Mode`).
pub const MODES: &[&str] = &["Wfm", "Nfm", "Am", "Dsb", "Usb", "Lsb", "Cw"];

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
    fn band_plans_cover_the_regions_and_countries() {
        let (plans, e) = load::<BandPlan>(&Builtin, None, "band-plans");
        assert!(e.is_none());
        let names: Vec<&str> = plans.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names[..3], ["IARU Region 1", "IARU Region 2", "IARU Region 3"]);
        for country in ["Denmark", "Germany", "United Kingdom", "United States", "France", "Australia"] {
            assert!(names.contains(&country), "{country}");
        }
        let kinds = ["amateur", "broadcast", "aviation", "marine", "military", "satellite", "mobile", "other"];
        for p in &plans {
            assert!(!p.bands.is_empty() && !p.about.is_empty(), "{}", p.name);
            assert!(p.bands.iter().all(|b| !b.name.is_empty() && b.lo_hz < b.hi_hz && kinds.contains(&b.kind.as_str())), "{}", p.name);
            assert!(p.bands.windows(2).all(|w| w[0].lo_hz <= w[1].lo_hz), "{}: sorted", p.name);
        }
        // 40 m differs by region; 20 m and the airband do not.
        let at = |p: &BandPlan, hz: f64| p.bands_in(hz, hz + 1.0).map(|b| b.name.clone()).collect::<Vec<_>>();
        assert_eq!(at(&plans[0], 7.25e6), ["SW broadcast"]);
        assert_eq!(at(&plans[1], 7.25e6), ["40 m", "SW broadcast"]);
        assert!(plans[..3].iter().all(|p| at(p, 14.2e6) == ["20 m"] && at(p, 121.5e6) == ["Airband"]));
        assert!(at(&plans[0], 1.0).is_empty());
        let dk = plans.iter().find(|p| p.name == "Denmark").unwrap();
        assert_eq!(at(dk, 98e6), ["FM broadcast"]);
        assert_eq!(at(dk, 70.2e6), ["4 m"]);
    }

    /// The services are the one source of facts: well formed, and every other list agrees with them.
    #[test]
    fn services_are_sound_and_the_other_lists_agree() {
        let (all, e) = load::<Service>(&Builtin, None, "services");
        assert!(e.is_none() && !all.is_empty());
        let mut ids = std::collections::HashSet::new();
        let mut kinds = std::collections::HashSet::new();
        for s in &all {
            assert!(ids.insert(&s.id), "duplicate service {}", s.id);
            assert!(s.ranges_hz.iter().all(|r| r[0] < r[1]), "{}: a range ends before it starts", s.id);
            assert!(0.0 < s.width_hz[0] && s.width_hz[0] <= s.width_hz[1], "{}: width", s.id);
            assert!(MODES.contains(&s.listen.mode.as_str()) && s.listen.bandwidth_hz > 0.0, "{}: listen", s.id);
            for d in &s.decode {
                let (mode, bw) = s.decode_receiver(d);
                assert!(MODES.contains(&mode) && bw > 0.0, "{}: decoder {}", s.id, d.id);
            }
            if let Some(k) = &s.kind {
                assert!(kinds.insert(k.clone()), "kind {k} named twice");
            }
            assert!(s.sweep.as_ref().is_none_or(|w| w.role == "expected" || w.role == "suspect"), "{}: sweep role", s.id);
        }
        // Every band a decoder card offers lies in a service that names that decoder.
        let (decs, _) = load::<DecoderBands>(&Builtin, None, "decoder-bands");
        for d in &decs {
            for b in &d.bands {
                assert!(decode_at(&all, &d.decoder, b.hz, &b.preset).is_some(), "{} band {} ({} Hz) is in no service with that decoder", d.decoder, b.label, b.hz);
            }
        }
        // The Monitor's signal kinds are services' kinds, with the same widths.
        let (sk, _) = load::<SignalKind>(&Builtin, None, "signal-kinds");
        for k in sk.iter().filter(|k| k.name != "Any signal") {
            let s = all.iter().find(|s| s.kind.as_ref() == Some(&k.name)).unwrap_or_else(|| panic!("kind {} has no service", k.name));
            assert!(k.min_hz == s.width_hz[0] && k.max_hz.unwrap_or(f64::INFINITY) >= s.width_hz[1], "kind {}: {}–{:?} Hz vs the service's {:?}", k.name, k.min_hz, k.max_hz, s.width_hz);
        }
    }

    #[test]
    fn the_most_specific_service_comes_first() {
        let (all, _) = load::<Service>(&Builtin, None, "services");
        let at = services_at(&all, 446.006_25e6);
        assert_eq!(at[0].id, "pmr446", "{:?}", at.iter().map(|s| &s.id).collect::<Vec<_>>());
        assert!(at.last().unwrap().generic());
        let (s, d) = decode_at(&all, "sstv", 145.8e6, "fm").unwrap();
        assert_eq!((s.id.as_str(), s.decode_receiver(d)), ("sstv_fm", ("Nfm", 12_500.0)));
        let (s, d) = decode_at(&all, "ais", 162e6, "").unwrap();
        assert_eq!((s.id.as_str(), s.decode_receiver(d)), ("ais", ("Nfm", 75_000.0)));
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
