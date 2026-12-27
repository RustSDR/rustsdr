//! The five time codes, written from their published descriptions (PTB for DCF77, NPL for MSF,
//! the French TDF/Allouis notes, NIST for WWVB and NICT for JJY). Each second is ten 100 ms slots,
//! `true` where the carrier is lowered (DCF77, MSF, WWVB) or the phase is modulated (TDF). JJY is
//! the reverse: the carrier is full at the start of each second, so its decoder reads the inverted
//! signal and a lowered slot there means full carrier.

use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Station {
    Dcf77,
    Msf,
    Tdf,
    Wwvb,
    Jjy,
}

impl Station {
    pub fn name(self) -> &'static str {
        match self {
            Station::Dcf77 => "DCF77",
            Station::Msf => "MSF",
            Station::Tdf => "TDF",
            Station::Wwvb => "WWVB",
            Station::Jjy => "JJY",
        }
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's `days_from_civil`).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// (year, month, day) of a day number from [`days_from_civil`].
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// The day number of a date, if the date exists.
fn date(y: i64, m: u32, d: u32) -> Option<i64> {
    let len = match m {
        2 if leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    (1..=len).contains(&d).then(|| days_from_civil(y, m, d))
}

/// 1 = Monday … 7 = Sunday.
fn weekday(days: i64) -> u32 {
    (days + 3).rem_euclid(7) as u32 + 1
}

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// One decoded minute.
#[derive(Clone, Debug, PartialEq)]
pub struct Time {
    pub station: Station,
    /// Station time (minutes since 1970-01-01 00:00 on that clock) of the minute that has just begun.
    pub minute: i64,
    /// Station time minus UTC, in minutes.
    pub utc_offset: i64,
    pub zone: &'static str,
    pub notes: Vec<String>,
}

impl Time {
    pub fn payload(&self) -> Value {
        let days = self.minute.div_euclid(1440);
        let (y, m, d) = civil_from_days(days);
        let (h, mi) = (self.minute.rem_euclid(1440) / 60, self.minute % 60);
        let wd = WEEKDAYS[weekday(days) as usize - 1];
        let date = format!("{y:04}-{m:02}-{d:02}");
        let time = format!("{h:02}:{mi:02}");
        let mut text = format!(
            "{:<6}{} {date} {time} {}",
            self.station.name(),
            &wd[..3],
            self.zone
        );
        for n in &self.notes {
            text += &format!(" · {n}");
        }
        json!({
            "station": self.station.name(),
            "date": date,
            "time": time,
            "weekday": wd,
            "zone": self.zone,
            "utc_offset_min": self.utc_offset,
            "unix": (self.minute - self.utc_offset) * 60,
            "notes": self.notes,
            "text": text,
        })
    }
}

/// A two-digit BCD field: `units` and `tens` bit numbers, least significant first.
fn bcd(b: impl Fn(usize) -> bool, units: &[usize], tens: &[usize]) -> Option<u32> {
    let val = |idx: &[usize]| {
        idx.iter()
            .enumerate()
            .map(|(k, &i)| u32::from(b(i)) << k)
            .sum::<u32>()
    };
    let u = val(units);
    (u <= 9).then(|| val(tens) * 10 + u)
}

fn put(bits: &mut [bool], units: &[usize], tens: &[usize], v: u32) {
    for (k, &i) in units.iter().enumerate() {
        bits[i] = (v % 10) >> k & 1 == 1;
    }
    for (k, &i) in tens.iter().enumerate() {
        bits[i] = (v / 10) >> k & 1 == 1;
    }
}

fn ones(b: impl Fn(usize) -> bool, r: std::ops::RangeInclusive<usize>) -> usize {
    r.filter(|&i| b(i)).count()
}

// DCF77 and TDF: bits 0-58, the time of the minute that starts at the next minute mark.
const DCF_MIN: ([usize; 4], [usize; 3]) = ([21, 22, 23, 24], [25, 26, 27]);
const DCF_HOUR: ([usize; 4], [usize; 2]) = ([29, 30, 31, 32], [33, 34]);
const DCF_DAY: ([usize; 4], [usize; 2]) = ([36, 37, 38, 39], [40, 41]);
const DCF_MONTH: ([usize; 4], [usize; 1]) = ([45, 46, 47, 48], [49]);
const DCF_YEAR: ([usize; 4], [usize; 4]) = ([50, 51, 52, 53], [54, 55, 56, 57]);

/// A DCF77 or TDF minute from bits 0-58 (bit 59 is the silent minute mark).
pub fn dcf(bits: &[bool], station: Station) -> Option<Time> {
    if bits.len() != 59 {
        return None;
    }
    let b = |i: usize| bits[i];
    let even = |r| ones(b, r) % 2 == 0;
    if b(0) || !b(20) || b(17) == b(18) || !even(21..=28) || !even(29..=35) || !even(36..=58) {
        return None;
    }
    let minute = bcd(b, &DCF_MIN.0, &DCF_MIN.1).filter(|&m| m < 60)?;
    let hour = bcd(b, &DCF_HOUR.0, &DCF_HOUR.1).filter(|&h| h < 24)?;
    let day = bcd(b, &DCF_DAY.0, &DCF_DAY.1)?;
    let wd = bcd(b, &[42, 43, 44], &[])?;
    let month = bcd(b, &DCF_MONTH.0, &DCF_MONTH.1)?;
    let year = bcd(b, &DCF_YEAR.0, &DCF_YEAR.1)?;
    let days = date(2000 + year as i64, month, day).filter(|&d| weekday(d) == wd)?;
    let summer = b(17);
    let mut notes = Vec::new();
    if b(16) {
        notes.push("summer time changes within the hour".into());
    }
    match station {
        Station::Tdf => {
            for (i, n) in [
                (1, "leap second announced"),
                (2, "negative leap second announced"),
                (13, "public holiday tomorrow"),
                (14, "public holiday today"),
            ] {
                if b(i) {
                    notes.push(n.into());
                }
            }
        }
        _ if b(19) => notes.push("leap second at the end of the hour".into()),
        _ => {}
    }
    Some(Time {
        station,
        minute: days * 1440 + hour as i64 * 60 + minute as i64,
        utc_offset: if summer { 120 } else { 60 },
        zone: if summer { "CEST" } else { "CET" },
        notes,
    })
}

/// DCF77/TDF bits 0-58 for the minute `minute` (station time).
pub fn dcf_bits(minute: i64, summer: bool) -> [bool; 59] {
    let mut b = [false; 59];
    let days = minute.div_euclid(1440);
    let (y, m, d) = civil_from_days(days);
    (b[17], b[18], b[20]) = (summer, !summer, true);
    put(&mut b, &DCF_MIN.0, &DCF_MIN.1, (minute % 60) as u32);
    put(
        &mut b,
        &DCF_HOUR.0,
        &DCF_HOUR.1,
        (minute.rem_euclid(1440) / 60) as u32,
    );
    put(&mut b, &DCF_DAY.0, &DCF_DAY.1, d);
    put(&mut b, &[42, 43, 44], &[], weekday(days));
    put(&mut b, &DCF_MONTH.0, &DCF_MONTH.1, m);
    put(&mut b, &DCF_YEAR.0, &DCF_YEAR.1, (y % 100) as u32);
    for (p, r) in [(28, 21..=27), (35, 29..=34), (58, 36..=57)] {
        b[p] = ones(|i| b[i], r) % 2 == 1;
    }
    b
}

// MSF: A bits, most significant first (listed here least significant first).
const MSF_YEAR: ([usize; 4], [usize; 4]) = ([24, 23, 22, 21], [20, 19, 18, 17]);
const MSF_MONTH: ([usize; 4], [usize; 1]) = ([29, 28, 27, 26], [25]);
const MSF_DAY: ([usize; 4], [usize; 2]) = ([35, 34, 33, 32], [31, 30]);
const MSF_HOUR: ([usize; 4], [usize; 2]) = ([44, 43, 42, 41], [40, 39]);
const MSF_MIN: ([usize; 4], [usize; 3]) = ([51, 50, 49, 48], [47, 46, 45]);
const MSF_MARK: [bool; 8] = [false, true, true, true, true, true, true, false];
/// Odd parity: B bit and the A bits it covers.
const MSF_PARITY: [(usize, usize, usize); 4] =
    [(54, 17, 24), (55, 25, 35), (56, 36, 38), (57, 39, 51)];

/// An MSF minute from the (A, B) bits of seconds 0-59 (second 0 is the minute mark).
pub fn msf(f: &[(bool, bool)]) -> Option<Time> {
    if f.len() != 60 {
        return None;
    }
    let a = |i: usize| f[i].0;
    let b = |i: usize| f[i].1;
    if (52..60).any(|i| a(i) != MSF_MARK[i - 52])
        || MSF_PARITY
            .iter()
            .any(|&(p, s, e)| (ones(a, s..=e) + usize::from(b(p))) % 2 == 0)
    {
        return None;
    }
    let year = bcd(a, &MSF_YEAR.0, &MSF_YEAR.1)?;
    let month = bcd(a, &MSF_MONTH.0, &MSF_MONTH.1)?;
    let day = bcd(a, &MSF_DAY.0, &MSF_DAY.1)?;
    let dow = bcd(a, &[38, 37, 36], &[])?;
    let hour = bcd(a, &MSF_HOUR.0, &MSF_HOUR.1).filter(|&h| h < 24)?;
    let minute = bcd(a, &MSF_MIN.0, &MSF_MIN.1).filter(|&m| m < 60)?;
    let days = date(2000 + year as i64, month, day).filter(|&d| weekday(d) % 7 == dow)?;
    let summer = b(58);
    let mut notes = Vec::new();
    if b(53) {
        notes.push("summer time changes within the hour".into());
    }
    let dut1 = ones(b, 1..=8) as i32 - ones(b, 9..=16) as i32;
    if dut1 != 0 {
        notes.push(format!("DUT1 {:+.1} s", dut1 as f64 / 10.0));
    }
    Some(Time {
        station: Station::Msf,
        minute: days * 1440 + hour as i64 * 60 + minute as i64,
        utc_offset: if summer { 60 } else { 0 },
        zone: if summer { "BST" } else { "GMT" },
        notes,
    })
}

/// MSF (A, B) bits of seconds 0-59 for the minute `minute` (UK time).
pub fn msf_bits(minute: i64, summer: bool) -> [(bool, bool); 60] {
    let (mut a, mut b) = ([false; 60], [false; 60]);
    let days = minute.div_euclid(1440);
    let (y, m, d) = civil_from_days(days);
    put(&mut a, &MSF_YEAR.0, &MSF_YEAR.1, (y % 100) as u32);
    put(&mut a, &MSF_MONTH.0, &MSF_MONTH.1, m);
    put(&mut a, &MSF_DAY.0, &MSF_DAY.1, d);
    put(&mut a, &[38, 37, 36], &[], weekday(days) % 7);
    put(
        &mut a,
        &MSF_HOUR.0,
        &MSF_HOUR.1,
        (minute.rem_euclid(1440) / 60) as u32,
    );
    put(&mut a, &MSF_MIN.0, &MSF_MIN.1, (minute % 60) as u32);
    a[52..60].copy_from_slice(&MSF_MARK);
    for (p, s, e) in MSF_PARITY {
        b[p] = ones(|i| a[i], s..=e) % 2 == 0;
    }
    b[58] = summer;
    std::array::from_fn(|i| (a[i], b[i]))
}

/// WWVB second kinds.
pub const ZERO: u8 = 0;
pub const ONE: u8 = 1;
pub const MARK: u8 = 2;
const WWVB_MARKS: [usize; 7] = [0, 9, 19, 29, 39, 49, 59];
const WWVB_ZEROS: [usize; 10] = [4, 10, 11, 14, 20, 21, 24, 34, 44, 54];
const WWVB_MIN: ([usize; 4], [usize; 3]) = ([8, 7, 6, 5], [3, 2, 1]);
const WWVB_HOUR: ([usize; 4], [usize; 2]) = ([18, 17, 16, 15], [13, 12]);
const WWVB_DOY: ([usize; 4], [usize; 4]) = ([33, 32, 31, 30], [28, 27, 26, 25]);
const WWVB_YEAR: ([usize; 4], [usize; 4]) = ([53, 52, 51, 50], [48, 47, 46, 45]);

/// A WWVB minute from seconds 0-59. The frame gives the UTC minute it was sent in; the minute
/// that has just begun when it is complete is one later.
pub fn wwvb(s: &[u8]) -> Option<Time> {
    if s.len() != 60
        || (0..60).any(|i| (s[i] == MARK) != WWVB_MARKS.contains(&i))
        || WWVB_ZEROS.iter().any(|&i| s[i] != ZERO)
    {
        return None;
    }
    let b = |i: usize| s[i] == ONE;
    let minute = bcd(b, &WWVB_MIN.0, &WWVB_MIN.1).filter(|&m| m < 60)?;
    let hour = bcd(b, &WWVB_HOUR.0, &WWVB_HOUR.1).filter(|&h| h < 24)?;
    let doy = bcd(b, &[23, 22], &[])? * 100 + bcd(b, &WWVB_DOY.0, &WWVB_DOY.1)?;
    let year = 2000 + bcd(b, &WWVB_YEAR.0, &WWVB_YEAR.1)? as i64;
    if b(55) != leap(year) || !(1..=365 + u32::from(leap(year))).contains(&doy) {
        return None;
    }
    let mut notes = Vec::new();
    match (b(57), b(58)) {
        (true, true) => notes.push("US daylight saving time in effect".into()),
        (true, false) => notes.push("US daylight saving time begins today".into()),
        (false, true) => notes.push("US daylight saving time ends today".into()),
        _ => {}
    }
    if b(56) {
        notes.push("leap second at the end of the month".into());
    }
    let dut1 = bcd(b, &[43, 42, 41, 40], &[])? as f64 / 10.0;
    if dut1 > 0.0 {
        notes.push(format!("DUT1 {}{dut1:.1} s", if b(37) { "-" } else { "+" }));
    }
    let days = days_from_civil(year, 1, 1) + doy as i64 - 1;
    Some(Time {
        station: Station::Wwvb,
        minute: days * 1440 + hour as i64 * 60 + minute as i64 + 1,
        utc_offset: 0,
        zone: "UTC",
        notes,
    })
}

/// WWVB seconds 0-59 of the UTC minute `minute`.
pub fn wwvb_bits(minute: i64) -> [u8; 60] {
    let mut b = [false; 60];
    let days = minute.div_euclid(1440);
    let (y, _, _) = civil_from_days(days);
    let doy = (days - days_from_civil(y, 1, 1) + 1) as u32;
    put(&mut b, &WWVB_MIN.0, &WWVB_MIN.1, (minute % 60) as u32);
    put(
        &mut b,
        &WWVB_HOUR.0,
        &WWVB_HOUR.1,
        (minute.rem_euclid(1440) / 60) as u32,
    );
    put(&mut b, &[23, 22], &[], doy / 100);
    put(&mut b, &WWVB_DOY.0, &WWVB_DOY.1, doy % 100);
    put(&mut b, &WWVB_YEAR.0, &WWVB_YEAR.1, (y % 100) as u32);
    b[55] = leap(y);
    std::array::from_fn(|i| {
        if WWVB_MARKS.contains(&i) {
            MARK
        } else {
            u8::from(b[i])
        }
    })
}

// JJY (Japan, JST = UTC+9). It was modelled on WWVB and shares its minute, hour and day-of-year
// positions, so those reuse the WWVB_* constants; its year (41-48), day of week (50-52), parity
// (36, 37) and leap-second bits (53, 54) are its own.
const JJY_MARKS: [usize; 7] = [0, 9, 19, 29, 39, 49, 59];
const JJY_ZEROS: [usize; 9] = [4, 10, 11, 14, 20, 21, 24, 34, 35];
const JJY_YEAR: ([usize; 4], [usize; 4]) = ([48, 47, 46, 45], [44, 43, 42, 41]);
const JJY_HOUR_BITS: [usize; 6] = [12, 13, 15, 16, 17, 18];
const JJY_MIN_BITS: [usize; 7] = [1, 2, 3, 5, 6, 7, 8];
/// Day of week at seconds 50-52 (weight 4, 2, 1); Sunday = 0 … Saturday = 6.
const JJY_DOW: [usize; 3] = [52, 51, 50];

/// A JJY minute from seconds 0-59. Reports the minute that has just begun (one later than the
/// frame), in JST.
pub fn jjy(s: &[u8]) -> Option<Time> {
    if s.len() != 60
        || (0..60).any(|i| (s[i] == MARK) != JJY_MARKS.contains(&i))
        || JJY_ZEROS.iter().any(|&i| s[i] != ZERO)
    {
        return None;
    }
    let b = |i: usize| s[i] == ONE;
    // PA1 and PA2 are even parity over the hour and minute bits.
    let parity = |bits: &[usize]| bits.iter().filter(|&&i| b(i)).count() % 2 == 1;
    if b(36) != parity(&JJY_HOUR_BITS) || b(37) != parity(&JJY_MIN_BITS) {
        return None;
    }
    let minute = bcd(b, &WWVB_MIN.0, &WWVB_MIN.1).filter(|&m| m < 60)?;
    let hour = bcd(b, &WWVB_HOUR.0, &WWVB_HOUR.1).filter(|&h| h < 24)?;
    let doy = bcd(b, &[23, 22], &[])? * 100 + bcd(b, &WWVB_DOY.0, &WWVB_DOY.1)?;
    let year = 2000 + bcd(b, &JJY_YEAR.0, &JJY_YEAR.1)? as i64;
    if !(1..=365 + u32::from(leap(year))).contains(&doy) {
        return None;
    }
    let days = days_from_civil(year, 1, 1) + doy as i64 - 1;
    // The frame also carries the day of week; reject if it disagrees with the date.
    if bcd(b, &JJY_DOW, &[])? != weekday(days) % 7 {
        return None;
    }
    let mut notes = Vec::new();
    match (b(53), b(54)) {
        (true, true) => notes.push("leap second to be inserted".into()),
        (true, false) => notes.push("leap second to be deleted".into()),
        _ => {}
    }
    Some(Time {
        station: Station::Jjy,
        minute: days * 1440 + hour as i64 * 60 + minute as i64 + 1,
        utc_offset: 9 * 60,
        zone: "JST",
        notes,
    })
}

/// JJY seconds 0-59 of the JST minute `minute`.
pub fn jjy_bits(minute: i64) -> [u8; 60] {
    let mut b = [false; 60];
    let days = minute.div_euclid(1440);
    let (y, _, _) = civil_from_days(days);
    let doy = (days - days_from_civil(y, 1, 1) + 1) as u32;
    put(&mut b, &WWVB_MIN.0, &WWVB_MIN.1, minute.rem_euclid(60) as u32);
    put(&mut b, &WWVB_HOUR.0, &WWVB_HOUR.1, (minute.rem_euclid(1440) / 60) as u32);
    put(&mut b, &[23, 22], &[], doy / 100);
    put(&mut b, &WWVB_DOY.0, &WWVB_DOY.1, doy % 100);
    put(&mut b, &JJY_YEAR.0, &JJY_YEAR.1, (y % 100) as u32);
    put(&mut b, &JJY_DOW, &[], weekday(days) % 7);
    b[36] = JJY_HOUR_BITS.iter().filter(|&&i| b[i]).count() % 2 == 1;
    b[37] = JJY_MIN_BITS.iter().filter(|&&i| b[i]).count() % 2 == 1;
    std::array::from_fn(|i| {
        if JJY_MARKS.contains(&i) {
            MARK
        } else {
            u8::from(b[i])
        }
    })
}

/// The ten 100 ms slots of each second of the minute frames whose decodes report `first`,
/// `first + 1`, … (`minutes` of them; each needs the start of the next frame to end it).
pub fn slots(station: Station, first: i64, minutes: usize, summer: bool) -> Vec<[bool; 10]> {
    let pulse = |n: usize| std::array::from_fn(|k| k < n);
    let mut out = Vec::new();
    for m in first..first + minutes as i64 {
        match station {
            Station::Dcf77 | Station::Tdf => {
                out.extend(dcf_bits(m, summer).map(|b| pulse(1 + usize::from(b))));
                out.push([false; 10]);
            }
            Station::Msf => {
                out.extend(msf_bits(m, summer).iter().enumerate().map(|(s, &(a, b))| {
                    if s == 0 {
                        pulse(5)
                    } else {
                        std::array::from_fn(|k| k == 0 || (k == 1 && a) || (k == 2 && b))
                    }
                }))
            }
            Station::Wwvb => out.extend(wwvb_bits(m - 1).map(|v| pulse([2, 5, 8][v as usize]))),
            // JJY keys the carrier low at the *end*: full for the first 8/5/2 slots (0/1/marker),
            // so the lowered slots run from there to the second's end.
            Station::Jjy => out.extend(
                jjy_bits(m - 1).map(|v| std::array::from_fn(|k| k >= [8, 5, 2][v as usize])),
            ),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        // 2000-01-01 was a Saturday.
        assert_eq!(weekday(days_from_civil(2000, 1, 1)), 6);
        assert_eq!(date(2023, 2, 29), None);
    }

    #[test]
    fn frames_round_trip_and_reject_a_flipped_bit() {
        let m = days_from_civil(2031, 7, 14) * 1440 + 23 * 60 + 59;
        let t = dcf(&dcf_bits(m, true), Station::Dcf77).unwrap();
        assert_eq!((t.minute, t.zone), (m, "CEST"));
        assert_eq!(t.payload()["text"], "DCF77 Mon 2031-07-14 23:59 CEST");
        assert_eq!(t.payload()["unix"], (m - 120) * 60);
        let t = msf(&msf_bits(m, false)).unwrap();
        assert_eq!((t.minute, t.zone), (m, "GMT"));
        // A WWVB frame sent at 23:59 on New Year's Eve of a leap year reads as the next minute.
        let w = days_from_civil(2032, 12, 31) * 1440 + 23 * 60 + 59;
        let t = wwvb(&wwvb_bits(w)).unwrap();
        assert_eq!(t.payload()["date"], "2033-01-01");
        assert_eq!(t.payload()["time"], "00:00");
        // JJY (JST): a 23:59 frame reads as the 00:00 minute that has just begun, one day on.
        let t = jjy(&jjy_bits(m)).unwrap();
        assert_eq!((t.minute, t.zone), (m + 1, "JST"));
        assert_eq!(t.payload()["text"], "JJY   Tue 2031-07-15 00:00 JST");
        assert_eq!(t.payload()["unix"], (m + 1 - 9 * 60) * 60);

        let mut b = dcf_bits(m, true);
        b[30] ^= true;
        assert_eq!(dcf(&b, Station::Dcf77), None);
        let mut f = msf_bits(m, false);
        f[40].0 ^= true;
        assert_eq!(msf(&f), None);
        let mut s = wwvb_bits(w);
        s[4] = ONE;
        assert_eq!(wwvb(&s), None);
        // A flipped minute bit breaks JJY's PA2 parity.
        let mut j = jjy_bits(m);
        j[8] ^= 1;
        assert_eq!(jjy(&j), None);
    }
}
