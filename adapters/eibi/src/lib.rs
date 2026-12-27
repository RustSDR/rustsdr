//! Shortwave broadcast schedule from EiBi (eibispace.de). Nothing is shipped with RustSDR:
//! [`download`] fetches a season's sked CSV when the user asks, into `<config>/eibi/`, and the
//! rest reads it offline. [`parse`] turns the CSV into [`Entry`] rows; [`on_air`] finds the
//! stations on a frequency at a time and day (for the Listen view); [`HeardLog`] records, per
//! broadcast band, which scheduled entries a scan actually heard.
//!
//! The sked CSV is semicolon-separated: `kHz;Time(UTC);Days;ITU;Station;Lng;Target;Site;…`.
//! Everything read is untrusted: unparseable rows are skipped and fields are capped.

#[cfg(not(target_arch = "wasm32"))]
mod net;
#[cfg(not(target_arch = "wasm32"))]
pub use net::{Fetched, download};

use std::path::{Path, PathBuf};

/// Credit to show wherever the schedule is used.
pub const CREDIT: &str = "Data: EiBi shortwave schedule (eibispace.de).";

/// Longest text kept from any field.
const FIELD_MAX: usize = 60;
/// Default match tolerance: broadcasts sit on exact kHz, so half a channel is plenty.
pub const DEFAULT_TOL_HZ: f64 = 2_500.0;

/// One scheduled transmission.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Carrier frequency in Hz.
    pub freq_hz: f64,
    /// Minutes past 00:00 UTC the transmission starts (0..=1439).
    pub start_min: u16,
    /// Minutes past 00:00 UTC it ends (1..=1440). Less than or equal to `start_min` means it
    /// wraps past midnight.
    pub end_min: u16,
    /// Which weekdays it runs, bit 0 = Monday … bit 6 = Sunday. All seven set means daily.
    pub days: u8,
    /// ITU country code, e.g. "D", "USA".
    pub country: String,
    pub station: String,
    /// Language code, e.g. "E" (English).
    pub language: String,
    /// Target area.
    pub target: String,
    /// Transmitter site.
    pub site: String,
}

/// Every weekday set.
const DAILY: u8 = 0b0111_1111;

impl Entry {
    /// Is this on air at `utc_min` minutes past midnight UTC on ISO `weekday` (1 = Mon … 7 = Sun)?
    pub fn on_air(&self, utc_min: u16, weekday: u8) -> bool {
        if !(1..=7).contains(&weekday) || self.days & (1 << (weekday - 1)) == 0 {
            return false;
        }
        if self.start_min < self.end_min {
            (self.start_min..self.end_min).contains(&utc_min)
        } else {
            // Wraps past midnight: on from start to 24:00, then 00:00 to end.
            utc_min >= self.start_min || utc_min < self.end_min
        }
    }

    /// "0500-0730 UTC": the broadcast window.
    pub fn time_text(&self) -> String {
        let hm = |m: u16| format!("{:02}{:02}", m / 60, m % 60);
        format!("{}-{} UTC", hm(self.start_min), hm(self.end_min % 1440))
    }

    /// The shortwave broadcast band this frequency sits in, e.g. "49 m", or "" if none.
    pub fn band(&self) -> &'static str {
        band(self.freq_hz)
    }
}

/// `<config>/eibi/`: the downloaded schedules.
pub fn dir(config: &Path) -> PathBuf {
    config.join("eibi")
}

/// Where a season's CSV is cached, e.g. `<config>/eibi/sked-b24.csv`.
pub fn path(config: &Path, season: &str) -> PathBuf {
    dir(config).join(format!("sked-{season}.csv"))
}

/// The download URL for a season's sked CSV. The season is a short EiBi code the user picks,
/// such as `b24` (B-season) or `a25` (A-season).
pub fn url(season: &str) -> String {
    format!("https://www.eibispace.de/dx/sked-{season}.csv")
}

/// A season code must be short and plain: it goes into a URL and a file name.
pub fn season_ok(season: &str) -> bool {
    !season.is_empty()
        && season.len() <= 8
        && season.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The season codes of the schedules already downloaded.
pub fn installed(config: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir(config))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_prefix("sked-")?
                .strip_suffix(".csv")
                .map(str::to_string)
        })
        .collect();
    out.sort();
    out
}

/// The parsed entries of a downloaded season (empty when it is not there or is unreadable).
pub fn load(config: &Path, season: &str) -> Vec<Entry> {
    std::fs::read(path(config, season))
        .map(|b| parse(&String::from_utf8_lossy(&b)))
        .unwrap_or_default()
}

/// Parses an EiBi sked CSV. Rows without a usable frequency and time are skipped; the header row
/// (its first field is not a number) is skipped the same way.
pub fn parse(text: &str) -> Vec<Entry> {
    text.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<Entry> {
    let f: Vec<&str> = line.split(';').collect();
    let get = |i: usize| f.get(i).map_or("", |s| s.trim());
    let freq_khz: f64 = get(0).parse().ok().filter(|v: &f64| *v > 0.0)?;
    let (start_min, end_min) = parse_time(get(1))?;
    let cap = |s: &str| s.chars().filter(|c| !c.is_control()).take(FIELD_MAX).collect();
    Some(Entry {
        freq_hz: freq_khz * 1_000.0,
        start_min,
        end_min,
        days: parse_days(get(2)),
        country: cap(get(3)),
        station: cap(get(4)),
        language: cap(get(5)),
        target: cap(get(6)),
        site: cap(get(7)),
    })
}

/// "0500-0730" → (300, 450). "2400" counts as end-of-day (1440). Both ends must be real times.
fn parse_time(s: &str) -> Option<(u16, u16)> {
    let (a, b) = s.split_once('-')?;
    Some((hhmm(a)?, hhmm(b)?))
}

fn hhmm(s: &str) -> Option<u16> {
    let s = s.trim();
    if s.len() != 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (h, m) = (s[..2].parse::<u16>().ok()?, s[2..].parse::<u16>().ok()?);
    (h <= 24 && m < 60 && h * 60 + m <= 1440).then_some(h * 60 + m)
}

/// EiBi days: a string of digits 1–7 (Mon–Sun) picks those weekdays; empty means daily.
// shortcut: only explicit day digits are read; letter/irregular codes (e.g. "Mo-Fr", season
// markers) fall through to daily. Upgrade when a letter-day schedule reads wrong.
fn parse_days(s: &str) -> u8 {
    let mask = s
        .bytes()
        .filter(|b| (b'1'..=b'7').contains(b))
        .fold(0u8, |m, b| m | 1 << (b - b'1'));
    if mask == 0 { DAILY } else { mask }
}

/// Standard shortwave broadcast bands, each `(low_kHz, high_kHz, name)`.
const BANDS: &[(f64, f64, &str)] = &[
    (148.5, 283.5, "LW"),
    (526.5, 1_606.5, "MW"),
    (2_300.0, 2_495.0, "120 m"),
    (3_200.0, 3_400.0, "90 m"),
    (3_900.0, 4_000.0, "75 m"),
    (4_750.0, 5_060.0, "60 m"),
    (5_800.0, 6_200.0, "49 m"),
    (7_200.0, 7_450.0, "41 m"),
    (9_400.0, 9_900.0, "31 m"),
    (11_600.0, 12_100.0, "25 m"),
    (13_570.0, 13_870.0, "22 m"),
    (15_100.0, 15_830.0, "19 m"),
    (17_480.0, 17_900.0, "16 m"),
    (18_900.0, 19_020.0, "15 m"),
    (21_450.0, 21_850.0, "13 m"),
    (25_670.0, 26_100.0, "11 m"),
];

/// The broadcast band a frequency sits in, or "" if it is outside them.
pub fn band(freq_hz: f64) -> &'static str {
    let khz = freq_hz / 1_000.0;
    BANDS
        .iter()
        .find(|(lo, hi, _)| (*lo..=*hi).contains(&khz))
        .map_or("", |(_, _, name)| name)
}

/// The entries on air at `freq_hz` (within `tol_hz`) at `utc_min` minutes past midnight UTC on
/// ISO `weekday` (1 = Mon … 7 = Sun), nearest in frequency first. For the Listen view: the
/// station on the tuned frequency and what is on air now.
pub fn on_air(
    entries: &[Entry],
    freq_hz: f64,
    tol_hz: f64,
    utc_min: u16,
    weekday: u8,
) -> Vec<&Entry> {
    let mut hits: Vec<&Entry> = entries
        .iter()
        .filter(|e| (e.freq_hz - freq_hz).abs() <= tol_hz && e.on_air(utc_min, weekday))
        .collect();
    hits.sort_by(|a, b| {
        (a.freq_hz - freq_hz)
            .abs()
            .total_cmp(&(b.freq_hz - freq_hz).abs())
    });
    hits
}

/// A scan's record of which scheduled entries were actually heard, grouped by broadcast band.
/// [`heard`](HeardLog::heard) is called with the frequency, time and day a signal was detected;
/// it marks every matching scheduled entry. [`by_band`](HeardLog::by_band) then reports how many
/// of each band's scheduled entries were heard.
#[derive(Default)]
pub struct HeardLog {
    tol_hz: f64,
    /// Indices into the schedule that were heard.
    seen: Vec<bool>,
}

/// One band's tally after a scan.
#[derive(Clone, Debug, PartialEq)]
pub struct BandCount {
    pub band: &'static str,
    /// How many of the band's scheduled entries were heard.
    pub heard: usize,
    /// How many the schedule lists on the band.
    pub scheduled: usize,
}

impl HeardLog {
    /// A log for a schedule of `len` entries, matching detections within `tol_hz`.
    pub fn new(len: usize, tol_hz: f64) -> Self {
        Self {
            tol_hz,
            seen: vec![false; len],
        }
    }

    /// Marks every scheduled entry that was on air at this detection (frequency, UTC minute, ISO
    /// weekday). Returns how many entries this detection newly matched.
    pub fn heard(&mut self, schedule: &[Entry], freq_hz: f64, utc_min: u16, weekday: u8) -> usize {
        let mut n = 0;
        for (i, e) in schedule.iter().enumerate() {
            if !self.seen.get(i).copied().unwrap_or(true)
                && (e.freq_hz - freq_hz).abs() <= self.tol_hz
                && e.on_air(utc_min, weekday)
            {
                self.seen[i] = true;
                n += 1;
            }
        }
        n
    }

    /// Heard-against-scheduled counts per band, bands with any scheduled entry only, by band.
    pub fn by_band(&self, schedule: &[Entry]) -> Vec<BandCount> {
        let mut rows: Vec<BandCount> = Vec::new();
        for (i, e) in schedule.iter().enumerate() {
            let band = e.band();
            let row = match rows.iter_mut().find(|r| r.band == band) {
                Some(r) => r,
                None => {
                    rows.push(BandCount {
                        band,
                        heard: 0,
                        scheduled: 0,
                    });
                    rows.last_mut().unwrap()
                }
            };
            row.scheduled += 1;
            row.heard += self.seen.get(i).copied().unwrap_or(false) as usize;
        }
        rows.sort_by_key(|r| r.band);
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // kHz;Time;Days;ITU;Station;Lng;Target;Site; plus a header line and a junk line.
    const CSV: &str = "\
kHz;Time(UTC);Days;ITU;Station;Lng;Target;Site;Remarks;P;Start;Stop
6155;0500-0730;;AUT;ORF;G;Eu;Moosbrunn;;;;
9420;1200-1300;246;GRC;Voice of Greece;G;Eu;Avlis;;;;
5900;2330-0030;;RUS;Radio Rossii;R;As;Yakutsk;;;;
blah;this is not a row
15205;1600-1700;17;EGY;Radio Cairo;Ar;Af;Abis;;;;";

    fn schedule() -> Vec<Entry> {
        parse(CSV)
    }

    #[test]
    fn parses_sked_csv() {
        let s = schedule();
        assert_eq!(s.len(), 4, "header and junk lines are skipped");
        assert_eq!(s[0].freq_hz, 6_155_000.0);
        assert_eq!((s[0].start_min, s[0].end_min), (300, 450));
        assert_eq!(s[0].days, DAILY, "empty days means daily");
        assert_eq!(s[0].station, "ORF");
        assert_eq!(s[0].time_text(), "0500-0730 UTC");
        assert_eq!(s[0].band(), "49 m");
        // A digit day-set.
        assert_eq!(s[1].freq_hz, 9_420_000.0);
        assert_eq!(s[1].days, 0b010_1010, "Tue, Thu, Sat");
        assert_eq!(s[1].band(), "31 m");
    }

    #[test]
    fn on_air_matches_freq_time_and_day() {
        let s = schedule();
        // ORF daily 05:00–07:30 at 6155.
        assert_eq!(on_air(&s, 6_155_000.0, DEFAULT_TOL_HZ, 360, 3)[0].station, "ORF");
        // Just off frequency but within tolerance.
        assert_eq!(on_air(&s, 6_156_500.0, DEFAULT_TOL_HZ, 360, 3).len(), 1);
        // Too far off frequency.
        assert!(on_air(&s, 6_160_000.0, DEFAULT_TOL_HZ, 360, 3).is_empty());
        // Outside the window.
        assert!(on_air(&s, 6_155_000.0, DEFAULT_TOL_HZ, 480, 3).is_empty());
        // Day-of-week filter: Voice of Greece runs Tue/Thu/Sat only.
        assert_eq!(on_air(&s, 9_420_000.0, DEFAULT_TOL_HZ, 720, 2).len(), 1, "Tuesday");
        assert!(on_air(&s, 9_420_000.0, DEFAULT_TOL_HZ, 720, 1).is_empty(), "Monday");
    }

    #[test]
    fn time_wrap_past_midnight() {
        let s = schedule();
        let rr = &s[2]; // Radio Rossii 23:30–00:30, daily.
        assert!(rr.end_min <= rr.start_min, "wraps");
        assert!(rr.on_air(23 * 60 + 45, 1), "before midnight");
        assert!(rr.on_air(15, 7), "after midnight");
        assert!(!rr.on_air(12 * 60, 3), "midday is off");
        assert_eq!(rr.time_text(), "2330-0030 UTC");
    }

    #[test]
    fn heard_log_per_band() {
        let s = schedule();
        let mut log = HeardLog::new(s.len(), DEFAULT_TOL_HZ);
        // Heard ORF (49 m) during its window.
        assert_eq!(log.heard(&s, 6_155_000.0, 360, 3), 1);
        assert_eq!(log.heard(&s, 6_155_000.0, 365, 3), 0, "already counted");
        // Heard Voice of Greece (31 m) on a Tuesday.
        assert_eq!(log.heard(&s, 9_420_000.0, 720, 2), 1);
        // A detection that matches nothing scheduled now.
        assert_eq!(log.heard(&s, 15_205_000.0, 720, 2), 0, "Cairo not on air then");
        let bands = log.by_band(&s);
        let find = |b: &str| bands.iter().find(|r| r.band == b).unwrap();
        // 49 m lists two (ORF 6155 and Radio Rossii 5900); one was heard.
        assert_eq!(find("49 m"), &BandCount { band: "49 m", heard: 1, scheduled: 2 });
        assert_eq!(find("31 m"), &BandCount { band: "31 m", heard: 1, scheduled: 1 });
        assert_eq!(find("19 m"), &BandCount { band: "19 m", heard: 0, scheduled: 1 });
    }

    #[test]
    fn season_and_url() {
        assert!(season_ok("b24") && season_ok("a25"));
        assert!(!season_ok("b24/../x") && !season_ok(""));
        assert_eq!(url("b24"), "https://www.eibispace.de/dx/sked-b24.csv");
    }
}
