//! Signal identification from the Signal Identification Wiki (sigidwiki.com), as packaged by the
//! Artemis-Database project on GitHub. Nothing is shipped with RustSDR: `fetch::download` gets
//! the database when the user asks, into `<config>/sigid/` (one folder per signal:
//! `<pageid>/signal.json` and `<pageid>/media/1.png|1.ogg`). The user's own signals use the same
//! layout in `<config>/sigid-mine/`, outside the folder an update replaces.
//! - [`load_all`] reads both, [`find`] filters and ranks them.

#[cfg(not(target_arch = "wasm32"))]
pub mod fetch;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const ATTRIBUTION: &str =
    "Data: Signal Identification Wiki (sigidwiki.com), packaged by Artemis-Database.";

/// One frequency, bandwidth, mode… entry with the wiki's note on it.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Item<T> {
    pub value: T,
    pub description: String,
}

/// One signal page. Frequencies and bandwidths are in Hz, ACF (autocorrelation) values in ms.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Signal {
    pub pageid: String,
    pub title: String,
    /// The database version that added it.
    pub added_since: u32,
    pub category: Vec<String>,
    pub frequency: Vec<Item<f64>>,
    pub bandwidth: Vec<Item<f64>>,
    pub acf: Vec<Item<f64>>,
    pub modulation: Vec<Item<String>>,
    pub mode: Vec<Item<String>>,
    pub location: Vec<Item<String>>,
    #[serde(rename = "short description")]
    pub short_description: String,
    pub description: String,
    /// The signal's folder (holds `media/`).
    #[serde(skip)]
    pub dir: PathBuf,
    /// One of the user's own signals.
    #[serde(skip)]
    pub mine: bool,
}

impl Signal {
    /// The wiki page (none for the user's own signals).
    pub fn wiki_url(&self) -> Option<String> {
        (!self.mine).then(|| format!("https://www.sigidwiki.com/index.php?curid={}", self.pageid))
    }

    /// The waterfall picture, if there is one.
    pub fn waterfall(&self) -> Option<PathBuf> {
        Some(self.dir.join("media/1.png")).filter(|p| p.is_file())
    }

    /// The sound clip (Ogg from the wiki, WAV for the user's own), if there is one.
    pub fn audio(&self) -> Option<PathBuf> {
        ["media/1.ogg", "media/1.wav"]
            .iter()
            .map(|f| self.dir.join(f))
            .find(|p| p.is_file())
    }

    /// `Some((low, high))` when the frequencies are a range, else the listed channels.
    // shortcut: two values are taken as a range and any other count as channels (true for most pages); read each value's description when a page with two channels shows up wrong.
    pub fn range(&self) -> Option<(f64, f64)> {
        match self.frequency.as_slice() {
            [a, b] => Some((a.value.min(b.value), a.value.max(b.value))),
            _ => None,
        }
    }

    /// "3 MHz – 30 MHz", or the channels: "4.625 MHz, 3.243 MHz".
    pub fn frequency_text(&self) -> String {
        match self.range() {
            Some((lo, hi)) => format!("{} – {}", format_hz(lo), format_hz(hi)),
            None => list(&self.frequency, format_hz),
        }
    }
}

/// "a, b, c" from items.
pub fn list<T>(items: &[Item<T>], f: impl Fn(T) -> String) -> String
where
    T: Clone,
{
    items
        .iter()
        .map(|i| f(i.value.clone()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `<config>/sigid/`: the downloaded database.
pub fn dir(config: &Path) -> PathBuf {
    config.join("sigid")
}

/// `<config>/sigid-mine/`: the user's own signals.
pub fn mine_dir(config: &Path) -> PathBuf {
    config.join("sigid-mine")
}

/// The installed database's release tag (e.g. "v74"), if one is installed.
pub fn installed(config: &Path) -> Option<String> {
    let v = std::fs::read_to_string(dir(config).join("version")).ok()?;
    Some(v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Every signal in `dir`, by title. Folders without a readable `signal.json` are skipped.
pub fn load(dir: &Path) -> Vec<Signal> {
    let mut out: Vec<Signal> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let bytes = std::fs::read(e.path().join("signal.json")).ok()?;
            let mut s: Signal = serde_json::from_slice(&bytes).ok()?;
            s.dir = e.path();
            Some(s)
        })
        .collect();
    out.sort_by_key(|s| s.title.to_lowercase());
    out
}

/// The user's own signals, then the database.
pub fn load_all(config: &Path) -> Vec<Signal> {
    let mut mine = load(&mine_dir(config));
    mine.iter_mut().for_each(|s| s.mine = true);
    mine.extend(load(&dir(config)));
    mine
}

/// Saves one of the user's own signals as `<config>/sigid-mine/<pageid>/signal.json`; returns its folder.
pub fn save_mine(config: &Path, s: &Signal) -> std::io::Result<PathBuf> {
    if s.pageid.is_empty() || !s.pageid.bytes().all(|b| b.is_ascii_digit()) {
        return Err(std::io::Error::other("a signal id is digits only"));
    }
    let d = mine_dir(config).join(&s.pageid);
    std::fs::create_dir_all(d.join("media"))?;
    let json = serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?;
    std::fs::write(d.join("signal.json"), json)?;
    Ok(d)
}

/// What to look for. Numbers are (value, ± tolerance); empty lists match everything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    /// In the name, the descriptions, modes, modulations or categories (any case).
    pub text: String,
    /// Hz. The tolerance is at least half the signal's own bandwidth and 5 kHz.
    pub freq: Option<(f64, f64)>,
    /// Hz.
    pub bandwidth: Option<(f64, f64)>,
    /// Autocorrelation peak, ms.
    pub acf: Option<(f64, f64)>,
    /// Any of these (each list on its own; all lists must match).
    pub modulation: Vec<String>,
    pub mode: Vec<String>,
    pub location: Vec<String>,
    pub category: Vec<String>,
    /// Only signals added in this database version or later.
    pub since: Option<u32>,
    /// Signals that list no bandwidth or ACF still match (ranked lower). For measured signals,
    /// where most pages have no ACF.
    pub lenient: bool,
}

impl Filter {
    /// For a measured signal: its frequency, bandwidth ±50 % and ACF ±5 % if known, lenient.
    pub fn measured(hz: f64, bandwidth_hz: Option<f64>, acf_ms: Option<f64>) -> Self {
        Self {
            freq: Some((hz, 0.0)),
            bandwidth: bandwidth_hz.map(|b| (b, b * 0.5)),
            acf: acf_ms.map(|a| (a, a * 0.05)),
            lenient: true,
            ..Default::default()
        }
    }
}

/// One result: lower `score` is closer; `why` says what matched.
#[derive(Clone, Debug)]
pub struct Hit<'a> {
    pub signal: &'a Signal,
    pub score: f64,
    pub why: Vec<String>,
}

/// How close one listed value is to `(want, tol)`: `Some((0..1, value))` within the tolerance.
fn nearest(items: &[Item<f64>], (want, tol): (f64, f64)) -> Option<(f64, f64)> {
    let tol = tol.max(want.abs() * 0.01).max(1e-9);
    items
        .iter()
        .map(|i| ((i.value - want).abs() / tol, i.value))
        .filter(|(d, _)| *d <= 1.0)
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

/// No chips picked, or one of `have` among them.
fn chips<'s>(want: &[String], mut have: impl Iterator<Item = &'s String>) -> bool {
    want.is_empty() || have.any(|v| want.iter().any(|w| w.eq_ignore_ascii_case(v)))
}

/// The signals that pass `f`, closest first. On frequency, exact channels rank above narrow
/// ranges above wide ones; listed bandwidths and ACFs nearer the asked value rank higher.
pub fn find<'a>(signals: &'a [Signal], f: &Filter) -> Vec<Hit<'a>> {
    let text = f.text.trim().to_lowercase();
    let has = |s: &str| s.to_lowercase().contains(&text);
    let mut hits: Vec<Hit> = signals
        .iter()
        .filter_map(|s| {
            let (mut score, mut why) = (0.0, Vec::new());
            if f.since.is_some_and(|v| s.added_since < v)
                || !chips(&f.modulation, s.modulation.iter().map(|i| &i.value))
                || !chips(&f.mode, s.mode.iter().map(|i| &i.value))
                || !chips(&f.location, s.location.iter().map(|i| &i.value))
                || !chips(&f.category, s.category.iter())
            {
                return None;
            }
            if !text.is_empty() {
                if has(&s.title) {
                    why.push("name matches".into());
                } else if has(&s.short_description) || has(&s.description) {
                    (score, why) = (score + 0.5, vec!["description matches".into()]);
                } else if s.mode.iter().chain(&s.modulation).any(|m| has(&m.value))
                    || s.category.iter().any(|c| has(c))
                {
                    (score, why) = (score + 0.5, vec!["mode or category matches".into()]);
                } else {
                    return None;
                }
            }
            if let Some((hz, tol)) = f.freq {
                let widest = s.bandwidth.iter().map(|b| b.value).fold(0.0, f64::max);
                let tol = tol.max(widest / 2.0).max(5e3);
                let (off, width) = match s.range() {
                    Some((lo, hi)) => ((lo - hz).max(hz - hi).max(0.0), hi - lo),
                    None => (
                        s.frequency
                            .iter()
                            .map(|x| (x.value - hz).abs())
                            .fold(f64::INFINITY, f64::min),
                        0.0,
                    ),
                };
                if off > tol {
                    return None;
                }
                score += off / tol + width.max(tol).log10();
                why.push(match (s.range(), off) {
                    (Some(_), 0.0) => format!("in {}", s.frequency_text()),
                    (Some(_), _) => format!("{} from {}", format_hz(off), s.frequency_text()),
                    (None, _) => {
                        format!("channel {} off by {}", s.frequency_text(), format_hz(off))
                    }
                });
            }
            for (want, items, name, unit) in [
                (
                    f.bandwidth,
                    &s.bandwidth,
                    "bandwidth",
                    format_hz as fn(f64) -> String,
                ),
                (f.acf, &s.acf, "ACF", |ms| format!("{ms} ms")),
            ] {
                let Some(want) = want else { continue };
                match nearest(items, want) {
                    Some((d, v)) => {
                        score += d;
                        why.push(format!("{name} {}", unit(v)));
                    }
                    None if f.lenient && items.is_empty() => {
                        score += 1.0;
                        why.push(format!("no {name} listed"));
                    }
                    None => return None,
                }
            }
            Some(Hit {
                signal: s,
                score,
                why,
            })
        })
        .collect();
    hits.sort_by(|a, b| a.score.total_cmp(&b.score));
    hits
}

/// "4.625 MHz", "12.5 kHz", "300 Hz".
pub fn format_hz(hz: f64) -> String {
    let (v, unit) = match hz.abs() {
        a if a >= 1e9 => (hz / 1e9, "GHz"),
        a if a >= 1e6 => (hz / 1e6, "MHz"),
        a if a >= 1e3 => (hz / 1e3, "kHz"),
        _ => (hz, "Hz"),
    };
    let s = format!("{v:.6}");
    format!("{} {unit}", s.trim_end_matches('0').trim_end_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items<T: Clone>(v: &[T]) -> Vec<Item<T>> {
        v.iter()
            .map(|v| Item {
                value: v.clone(),
                description: String::new(),
            })
            .collect()
    }

    fn sig(title: &str, freqs: &[f64], bws: &[f64], modulation: &str) -> Signal {
        Signal {
            pageid: title.len().to_string(),
            title: title.into(),
            frequency: items(freqs),
            bandwidth: items(bws),
            modulation: items(&[modulation.to_string()]),
            category: vec!["Military".into()],
            added_since: 65,
            ..Default::default()
        }
    }

    fn names(v: Vec<Hit>) -> Vec<String> {
        v.iter().map(|h| h.signal.title.clone()).collect()
    }

    fn at(hz: f64) -> Filter {
        Filter {
            freq: Some((hz, 0.0)),
            ..Default::default()
        }
    }

    #[test]
    fn parses_signal_json_with_missing_fields() {
        let s: Signal = serde_json::from_str(
            r#"{"pageid":"102","title":"Single Sideband Voice","category":["Analogue"],
                "frequency":[{"value":3000000,"description":""},{"value":30000000,"description":""}],
                "bandwidth":[{"value":1900,"description":""}],"acf":[{"value":106.66}],
                "modulation":[{"value":"AM","description":"Amplitude Modulation"}],
                "short description":"Voice.","added_since":73,"extra":1}"#,
        )
        .unwrap();
        assert_eq!(s.range(), Some((3e6, 30e6)));
        assert_eq!(s.frequency_text(), "3 MHz – 30 MHz");
        assert_eq!((s.acf[0].value, s.added_since), (106.66, 73));
        assert_eq!(s.short_description, "Voice.");
        assert!(s.mode.is_empty() && s.location.is_empty());
        assert_eq!(
            s.wiki_url().as_deref(),
            Some("https://www.sigidwiki.com/index.php?curid=102")
        );
    }

    #[test]
    fn frequency_ranks_channels_then_narrow_ranges() {
        let all = [
            sig("SSB Voice", &[3e6, 30e6], &[2.7e3], "AM"),
            sig("Buzzer", &[4_625e3], &[], "AM"),
            sig("Buzzer backup", &[3_243e3, 4_625e3, 5_000e3], &[], "AM"),
            sig("Broadcast", &[4.6e6, 4.7e6], &[10e3], "AM"),
            sig("FM", &[88e6, 108e6], &[200e3], "FM"),
        ];
        let hits = find(&all, &at(4_626e3));
        assert_eq!(hits[0].why, ["channel 4.625 MHz off by 1 kHz"]);
        assert_eq!(
            names(hits),
            ["Buzzer", "Buzzer backup", "Broadcast", "SSB Voice"]
        );
        // 10 kHz off a channel with no bandwidth listed: too far.
        assert_eq!(names(find(&all, &at(3_253e3))), ["SSB Voice"]);
        // Just outside a range, within half its bandwidth.
        assert_eq!(names(find(&all, &at(108.05e6))), ["FM"]);
        assert!(find(&all, &at(1e9)).is_empty());
        // A wider tolerance reaches further.
        let wide = Filter {
            freq: Some((3_253e3, 20e3)),
            ..Default::default()
        };
        assert_eq!(find(&all, &wide).len(), 2);
    }

    #[test]
    fn bandwidth_acf_chips_and_version() {
        let mut narrow = sig("Narrow", &[446e6], &[3e3], "FSK");
        narrow.acf = items(&[106.66]);
        let mut wide = sig("Wide", &[446e6], &[12.5e3], "FM");
        wide.added_since = 73;
        wide.location = items(&["Europe".to_string()]);
        let all = [narrow, wide];
        let f = |f: Filter| {
            names(find(
                &all,
                &Filter {
                    freq: Some((446e6, 0.0)),
                    ..f
                },
            ))
        };
        let bw = |hz, tol| Filter {
            bandwidth: Some((hz, tol)),
            ..Default::default()
        };
        assert_eq!(f(bw(12.5e3, 10e3)), ["Wide", "Narrow"]);
        assert_eq!(f(bw(3e3, 10e3)), ["Narrow", "Wide"]);
        assert_eq!(f(bw(3e3, 1e3)), ["Narrow"]);
        let acf = Filter {
            acf: Some((106.0, 2.0)),
            ..Default::default()
        };
        assert_eq!(f(acf.clone()), ["Narrow"]);
        let lenient = find(
            &all,
            &Filter {
                lenient: true,
                ..acf
            },
        );
        assert_eq!(lenient[1].why, ["no ACF listed"]);
        let chips = |m: &str| Filter {
            modulation: vec![m.into()],
            ..Default::default()
        };
        assert_eq!(f(chips("fsk")), ["Narrow"]);
        assert_eq!(
            f(Filter {
                location: vec!["Europe".into()],
                ..Default::default()
            }),
            ["Wide"]
        );
        assert_eq!(
            f(Filter {
                since: Some(70),
                ..Default::default()
            }),
            ["Wide"]
        );
    }

    #[test]
    fn text_matches_name_first() {
        let mut a = sig("Alpha", &[], &[], "FSK");
        a.description = "Sounds like a buzzer.".into();
        let all = [a, sig("Buzzer", &[], &[], "AM")];
        let t = |t: &str| {
            names(find(
                &all,
                &Filter {
                    text: t.into(),
                    ..Default::default()
                },
            ))
        };
        assert_eq!(t("BUZZER"), ["Buzzer", "Alpha"]);
        assert_eq!(t("military").len(), 2);
        assert!(t("nothing like it").is_empty());
        assert_eq!(t("  ").len(), 2, "no text: everything");
    }

    #[test]
    fn own_signals_load_beside_the_database() {
        let cfg = std::env::temp_dir().join(format!("sdr-sigid-mine-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&cfg);
        let mut s = sig("My beacon", &[144.8e6], &[12.5e3], "FM");
        s.pageid = "1700000000000".into();
        let d = save_mine(&cfg, &s).unwrap();
        assert!(d.join("media").is_dir());
        s.pageid = "../x".into();
        assert!(save_mine(&cfg, &s).is_err());
        let all = load_all(&cfg);
        assert_eq!(all.len(), 1);
        assert!(all[0].mine && all[0].wiki_url().is_none());
        assert_eq!(all[0].bandwidth[0].value, 12.5e3);
        std::fs::remove_dir_all(&cfg).unwrap();
    }

    #[test]
    fn hz_text() {
        assert_eq!(format_hz(4_625_000.0), "4.625 MHz");
        assert_eq!(format_hz(12_500.0), "12.5 kHz");
        assert_eq!(format_hz(300.0), "300 Hz");
    }
}
