//! The ATS-Mini firmware's serial remote ("Ad hoc" protocol): its status line, its one-letter keys,
//! its band list, and the plan of key presses that brings the dial to a frequency.
//!
//! Facts from the firmware's public source (github.com/esp32-si4732/ats-mini, MIT): `Remote.cpp`
//! (`remotePrintStatus`, `remoteDoCommand`) at the tags v2.00 to v2.33, `RemoteAdhoc.cpp` and
//! `ParserAdhoc.cpp` since 2.43, `Menu.cpp` (`band[]`, `amStep[]`, `doMode`, `doStep`).
//!
//! - `t` toggles the status log: one line every 500 ms while on.
//! - The encoder: `U`/`D` in 2.00, `E`/`e` in 2.10 and 2.11, `R`/`r` from the change that split the
//!   band calibration out of the BFO field (some builds still say 211) onwards. There, `e` pushes
//!   the encoder, so the turn keys are chosen by the status line's layout, never guessed.
//! - `B`/`b` band, `M`/`m` mode (FM only on the VHF band), `S`/`s` step.
//! - `F<Hz>` with CR or LF sets the dial directly, within the current band, from 2.34.
//!
//! Status line layouts (comma separated, CR LF):
//! - 2.00, 15 fields: version, frequency, BFO, band, mode number, step, three bandwidths, AGC,
//!   volume, RSSI, antenna capacitor, battery, sequence.
//! - 2.10–2.11, 13 fields: version, frequency, BFO + calibration, band, mode, step, bandwidth, AGC,
//!   volume, RSSI, antenna capacitor, battery, sequence.
//! - 2.11 (later builds)–2.14, 14 fields: as 13, with the calibration as its own field after the BFO.
//! - 2.20 on, 15 fields: as 14, with the SNR after the RSSI.
//!
//! The frequency is in 10 kHz units on FM and in kHz otherwise; the dial is frequency × 1000 + BFO
//! Hz (the calibration corrects the receiver and is not part of the dial).

/// The firmware version that added the `F` (set frequency) command.
pub const FIRST_DIRECT_SET: u32 = 234;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Fm,
    Lsb,
    Usb,
    Am,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Fm, Mode::Lsb, Mode::Usb, Mode::Am];

    pub fn name(self) -> &'static str {
        match self {
            Mode::Fm => "FM",
            Mode::Lsb => "LSB",
            Mode::Usb => "USB",
            Mode::Am => "AM",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.name() == s)
    }
}

/// Which status line the firmware prints; it also tells the encoder keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// 2.00: the mode as a number.
    Old15,
    /// 2.10–2.11.
    Fields13,
    /// Later 2.11 builds to 2.14.
    Fields14,
    /// 2.20 on, with the SNR.
    Fields15,
}

impl Layout {
    /// Keys that turn the encoder one step up and down.
    pub fn turn_keys(self) -> (u8, u8) {
        match self {
            Layout::Old15 => (b'U', b'D'),
            Layout::Fields13 => (b'E', b'e'),
            Layout::Fields14 | Layout::Fields15 => (b'R', b'r'),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    /// 211 = v2.11.
    pub version: u32,
    pub layout: Layout,
    pub dial_hz: f64,
    pub band: String,
    pub mode: Mode,
    /// The tuning step; `None` when the line does not say it in Hz (2.00).
    pub step_hz: Option<f64>,
    pub rssi_dbuv: u8,
    pub snr_db: Option<u8>,
}

impl Status {
    /// Whether the firmware takes `F<Hz>`.
    pub fn direct_set(&self) -> bool {
        self.layout == Layout::Fields15 && self.version >= FIRST_DIRECT_SET
    }

    /// "2.11".
    pub fn firmware(&self) -> String {
        format!("{}.{:02}", self.version / 100, self.version % 100)
    }

    /// What tuning compares: the radio has settled when two lines agree on these.
    pub(crate) fn tuning_key(&self) -> (u64, &str, Mode, Option<u64>) {
        (self.dial_hz as u64, &self.band, self.mode, self.step_hz.map(|s| s as u64))
    }
}

/// One status line, or `None` for anything else (an echo, an error message, a cut line).
pub fn parse(line: &str) -> Option<Status> {
    let f: Vec<&str> = line.trim().split(',').map(str::trim).collect();
    let num = |i: usize| f.get(i)?.parse::<u32>().ok();
    let version = num(0).filter(|v| (100..1000).contains(v))?;
    let freq = num(1).filter(|f| *f > 0)? as f64;
    let bfo = f.get(2)?.parse::<i32>().ok()? as f64;
    let (layout, band, mode, step, rssi, snr) = match f.len() {
        13 => (Layout::Fields13, f[3], Mode::parse(f[4])?, Some(f[5]), num(9)?, None),
        14 => (Layout::Fields14, f[4], Mode::parse(f[5])?, Some(f[6]), num(10)?, None),
        15 => match Mode::parse(f[5]) {
            Some(m) => (Layout::Fields15, f[4], m, Some(f[6]), num(10)?, Some(num(11)?)),
            None => (Layout::Old15, f[3], *Mode::ALL.get(num(4)? as usize)?, None, num(11)?, None),
        },
        _ => return None,
    };
    if band.is_empty() || !band.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let dial_hz = if mode == Mode::Fm { freq * 10_000.0 } else { freq * 1000.0 + bfo };
    Some(Status {
        version,
        layout,
        dial_hz,
        band: band.to_string(),
        mode,
        step_hz: step.and_then(step_hz),
        rssi_dbuv: rssi.min(255) as u8,
        snr_db: snr.map(|s| s.min(255) as u8),
    })
}

/// The firmware's step names: "10Hz", "0.1k", "10k", "1M".
pub fn step_hz(s: &str) -> Option<f64> {
    let (num, k) = if let Some(n) = s.strip_suffix("Hz") {
        (n, 1.0)
    } else if let Some(n) = s.strip_suffix('k') {
        (n, 1e3)
    } else {
        (s.strip_suffix('M')?, 1e6)
    };
    num.parse::<f64>().ok().filter(|v| *v > 0.0).map(|v| v * k)
}

/// The band list in the firmware's order (2.10 onwards; later versions widened some broadcast
/// bands and keep the order): name, lowest, highest and start frequency in Hz, the band's mode.
pub const BANDS: [(&str, f64, f64, f64, Mode); 28] = [
    ("VHF", 64e6, 108e6, 103.9e6, Mode::Fm),
    ("ALL", 150e3, 30e6, 15e6, Mode::Am),
    ("11M", 25.6e6, 26.1e6, 25.85e6, Mode::Am),
    ("13M", 21.5e6, 21.9e6, 21.65e6, Mode::Am),
    ("15M", 18.9e6, 19.1e6, 18.95e6, Mode::Am),
    ("16M", 17.5e6, 18.1e6, 17.65e6, Mode::Am),
    ("19M", 15.1e6, 15.9e6, 15.45e6, Mode::Am),
    ("22M", 13.5e6, 13.9e6, 13.65e6, Mode::Am),
    ("25M", 11.6e6, 12.1e6, 11.85e6, Mode::Am),
    ("31M", 9.4e6, 9.9e6, 9.65e6, Mode::Am),
    ("41M", 7.2e6, 7.5e6, 7.3e6, Mode::Am),
    ("49M", 5.9e6, 6.2e6, 6e6, Mode::Am),
    ("60M", 4.7e6, 5.1e6, 4.95e6, Mode::Am),
    ("75M", 3.9e6, 4e6, 3.95e6, Mode::Am),
    ("90M", 3.2e6, 3.4e6, 3.3e6, Mode::Am),
    ("MW3", 1.7e6, 3.5e6, 2.5e6, Mode::Am),
    ("MW2", 495e3, 1.701e6, 783e3, Mode::Am),
    ("MW1", 150e3, 1.8e6, 810e3, Mode::Am),
    ("160M", 1.8e6, 2e6, 1.9e6, Mode::Lsb),
    ("80M", 3.5e6, 4e6, 3.8e6, Mode::Lsb),
    ("40M", 7e6, 7.3e6, 7.15e6, Mode::Lsb),
    ("30M", 10e6, 10.2e6, 10.125e6, Mode::Lsb),
    ("20M", 14e6, 14.4e6, 14.1e6, Mode::Usb),
    ("17M", 18e6, 18.2e6, 18.115e6, Mode::Usb),
    ("15M", 21e6, 21.5e6, 21.225e6, Mode::Usb),
    ("12M", 24.8e6, 25e6, 24.94e6, Mode::Usb),
    ("10M", 28e6, 29.7e6, 28.5e6, Mode::Usb),
    ("CB", 25e6, 30e6, 27.135e6, Mode::Am),
];

/// Bands tuning relies on: those whose edges every version shares, and the broadcast bands from
/// 11M to 90M, whose 2.10 edges (above) lie inside every later version's (2.33 widened some of
/// them, none moved). "15M" names both a broadcast and an amateur band. The MW bands and CB overlap
/// others and stay with ALL.
const STEADY: [&str; 23] = [
    "VHF", "ALL", "11M", "13M", "15M", "16M", "19M", "22M", "25M", "31M", "41M", "49M", "60M", "75M", "90M", "160M", "80M", "40M", "30M", "20M", "17M", "12M", "10M",
];

/// Where the ATS-Mini receives, Hz.
pub const RANGES: [(f64, f64); 2] = [(150e3, 30e6), (64e6, 108e6)];

/// Index in [`BANDS`] of the band a status line names; two bands are called 15M (broadcast and
/// amateur), told apart by the dial.
fn band_index(st: &Status) -> Option<usize> {
    let mut hits = BANDS.iter().enumerate().filter(|(_, b)| b.0 == st.band);
    let first = hits.next()?;
    Some(hits.find(|(_, b)| (b.1..=b.2).contains(&st.dial_hz)).unwrap_or(first).0)
}

/// Whether band `i` is one tuning relies on and holds `hz`.
fn holds(i: usize, hz: f64) -> bool {
    STEADY.contains(&BANDS[i].0) && (BANDS[i].1..=BANDS[i].2).contains(&hz)
}

/// The band to tune `hz` in: an amateur band if one holds it, else a broadcast band, else ALL or
/// VHF.
fn target_band(hz: f64) -> Option<usize> {
    (18..BANDS.len()).chain(2..18).chain([1, 0]).find(|&i| holds(i, hz))
}

/// Whether the radio's current band is right for `hz`: it holds it, and it is not ALL while a
/// band of its own does.
fn in_band(st: &Status, hz: f64) -> bool {
    band_index(st).is_some_and(|i| holds(i, hz) && (i != 1 || target_band(hz) == Some(1)))
}

/// The mode to tune `hz` in: `want` where the band allows it (VHF is FM only, and FM is VHF only:
/// elsewhere it becomes AM); with no `want`, the band's usual mode: LSB below 10 MHz and USB above
/// on the amateur bands, AM on the others.
pub fn mode_at(hz: f64, want: Option<Mode>) -> Mode {
    let band = target_band(hz);
    match want {
        _ if band == Some(0) => Mode::Fm,
        Some(Mode::Fm) => Mode::Am,
        Some(m) => m,
        None if band.is_some_and(|i| BANDS[i].4 != Mode::Am) => {
            if hz < 10e6 {
                Mode::Lsb
            } else {
                Mode::Usb
            }
        }
        None => Mode::Am,
    }
}

/// Band keys from the current band to band `to`, the shorter way round.
fn band_keys(st: &Status, to: usize) -> Vec<u8> {
    let Some(from) = band_index(st) else { return vec![b'B'] };
    let n = BANDS.len();
    let up = (to + n - from) % n;
    if up <= n / 2 { vec![b'B'; up] } else { vec![b'b'; n - up] }
}

/// Mode keys: M steps LSB, USB, AM and round again (FM stays on VHF).
fn mode_keys(from: Mode, to: Mode) -> Vec<u8> {
    let i = |m| [Mode::Lsb, Mode::Usb, Mode::Am].iter().position(|x| *x == m);
    match (i(from), i(to)) {
        (Some(a), Some(b)) if a != b => vec![if (b + 3 - a) % 3 == 1 { b'M' } else { b'm' }],
        _ => Vec::new(),
    }
}

/// What to do next to reach the target.
#[derive(Debug, PartialEq)]
pub enum Next {
    /// Send these keys, then wait for the radio to settle.
    Send(Vec<u8>),
    Done,
    Fail(String),
}

/// Most encoder steps sent at once, before looking at the dial again.
const TURNS_AT_ONCE: i64 = 50;
/// Most encoder steps for one tune.
const MAX_TURNS: u64 = 500;
/// Most step-key presses for one tune (the step list goes round).
const MAX_STEP_KEYS: u32 = 12;
const MAX_ROUNDS: u32 = 80;
/// Further than this, the dial moves before the mode changes (AM has the coarse steps).
const COARSE_HZ: f64 = 100e3;
/// A step finer than the remainder is looked for while the dial is this far or more off.
const FINE_HZ: f64 = 500.0;

/// A tune in progress: the dial and mode wanted, and what it took so far.
#[derive(Debug, Default)]
pub struct Tuner {
    pub hz: Option<f64>,
    pub mode: Option<Mode>,
    rounds: u32,
    step_keys: u32,
    turns: u64,
    sent_direct: bool,
}

impl Tuner {
    pub fn new(hz: Option<f64>, mode: Option<Mode>) -> Self {
        Self { hz, mode, ..Default::default() }
    }

    /// The next keys, given the radio's latest settled status.
    pub fn next(&mut self, st: &Status) -> Next {
        self.rounds += 1;
        if self.rounds > MAX_ROUNDS {
            return Next::Fail("The ATS-Mini did not get there; turn its knob to the frequency instead.".into());
        }
        if let Some(hz) = self.hz {
            let Some(band) = target_band(hz) else {
                return Next::Fail(format!("The ATS-Mini receives 150 kHz to 30 MHz and 64 to 108 MHz, not {} kHz.", hz / 1e3));
            };
            if !in_band(st, hz) {
                return Next::Send(band_keys(st, band));
            }
            if !st.direct_set()
                && (hz - st.dial_hz).abs() > COARSE_HZ
                && let Some(n) = self.turn(st, hz)
            {
                return n;
            }
        }
        if let Some(m) = self.mode {
            let k = mode_keys(st.mode, m);
            if !k.is_empty() {
                return Next::Send(k);
            }
        }
        if let Some(hz) = self.hz {
            if st.direct_set() {
                if !self.sent_direct && (hz - st.dial_hz).abs() >= 1.0 {
                    self.sent_direct = true;
                    return Next::Send(format!("F{}\r", hz.round() as u64).into_bytes());
                }
            } else if let Some(n) = self.turn(st, hz) {
                return n;
            }
        }
        Next::Done
    }

    /// Encoder steps toward `hz`, or a step key when the step is far too fine or too coarse.
    /// `None` when as close as the step allows.
    fn turn(&mut self, st: &Status, hz: f64) -> Option<Next> {
        let Some(step) = st.step_hz else {
            return Some(Next::Fail("This firmware does not say its tuning step; turn the radio's knob to the frequency.".into()));
        };
        let diff = hz - st.dial_hz;
        let n = (diff / step).round() as i64;
        let wrong_step = n.abs() > TURNS_AT_ONCE || (n == 0 && diff.abs() >= FINE_HZ && step > FINE_HZ);
        if wrong_step && self.step_keys < MAX_STEP_KEYS {
            self.step_keys += 1;
            return Some(Next::Send(vec![b'S']));
        }
        if n == 0 {
            return None;
        }
        let k = n.clamp(-TURNS_AT_ONCE, TURNS_AT_ONCE);
        self.turns += k.unsigned_abs();
        if self.turns > MAX_TURNS {
            return Some(Next::Fail(format!("Too far for the radio's {} Hz step; pick a band or turn the knob.", step)));
        }
        let (up, down) = st.layout.turn_keys();
        Some(Next::Send(vec![if k > 0 { up } else { down }; k.unsigned_abs() as usize]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines from a real receiver that reports 211 (the 14-field build), CR LF ended.
    const REAL: [&str; 3] = [
        "211,13920,0,0,ALL,AM,10k,3.0k,0,35,15,1,4.83,1\r",
        "211,13920,0,0,ALL,AM,10k,3.0k,0,35,14,1,4.83,2\r",
        "211,13920,0,0,ALL,AM,10k,3.0k,0,35,18,1,4.83,3\r",
    ];

    #[test]
    fn parses_every_layout() {
        let s = parse(REAL[0]).unwrap();
        assert_eq!((s.version, s.layout, s.dial_hz, s.band.as_str(), s.mode), (211, Layout::Fields14, 13_920_000.0, "ALL", Mode::Am));
        assert_eq!((s.step_hz, s.rssi_dbuv, s.snr_db, s.firmware()), (Some(10e3), 15, None, "2.11".into()));
        assert_eq!(parse(REAL[2]).unwrap().rssi_dbuv, 18);
        assert_eq!(s.layout.turn_keys(), (b'R', b'r'));
        assert!(!s.direct_set());
        // 2.11 as tagged: 13 fields, BFO and calibration together, E/e turns.
        let s = parse("211,14074,-250,20M,USB,1k,3.0k,0,35,22,1,4.10,7").unwrap();
        assert_eq!((s.layout, s.dial_hz, s.band.as_str(), s.rssi_dbuv, s.layout.turn_keys()), (Layout::Fields13, 14_073_750.0, "20M", 22, (b'E', b'e')));
        // 2.51: 15 fields with the SNR; it takes F.
        let s = parse("251,7074,500,0,40M,LSB,0.1k,2.4k,0,40,31,12,3,4.05,200").unwrap();
        assert_eq!((s.layout, s.dial_hz, s.mode, s.step_hz, s.rssi_dbuv, s.snr_db), (Layout::Fields15, 7_074_500.0, Mode::Lsb, Some(100.0), 31, Some(12)));
        assert!(s.direct_set());
        // FM in 10 kHz units.
        assert_eq!(parse("233,10390,0,0,VHF,FM,100k,Auto,0,35,40,20,0,4.0,9").unwrap().dial_hz, 103.9e6);
        // 2.00: the mode as a number, no SNR.
        let s = parse("200,7100,0,40M,1,1,0,4,4,0,30,25,1,2100,9").unwrap();
        assert_eq!((s.layout, s.mode, s.rssi_dbuv, s.step_hz), (Layout::Old15, Mode::Lsb, 25, None));
    }

    #[test]
    fn rejects_what_is_not_a_status_line() {
        // Cut short, garbage, an echo, an error, a wrong mode, an empty line.
        for bad in ["211,13920,0,0,ALL,AM,10k", "\u{fffd}\u{fffd}x1,,", "F14074000", "Error: Invalid command syntax", "211,13920,0,0,ALL,XM,10k,3.0k,0,35,15,1,4.83,1", "", "2,13920,0,0,ALL,AM,10k,3.0k,0,35,15,1,4.83,1"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(step_hz("0.5k"), Some(500.0));
        assert_eq!(step_hz("1M"), Some(1e6));
        assert_eq!(step_hz("25Hz"), Some(25.0));
        assert_eq!(step_hz("fast"), None);
    }

    fn status(line: &str) -> Status {
        parse(line).unwrap()
    }

    #[test]
    fn plans_a_tune_on_the_real_radio() {
        // From the real radio's state to FT8 on 20 m in USB: ALL holds 14.074 MHz, but 20M is its
        // own band (seven down, the shorter way round), then 26 kHz with its 10 kHz step.
        let mut t = Tuner { hz: Some(14_074_000.0), mode: Some(Mode::Usb), ..Default::default() };
        assert_eq!(t.next(&status(REAL[0])), Next::Send(vec![b'b'; 7]));
        assert_eq!(t.next(&status("211,14100,0,0,20M,USB,10k,3.0k,0,35,15,1,4.83,4")), Next::Send(b"rrr".to_vec()));
        // 4 kHz off with a 10 kHz step: a finer step first, then the turns.
        assert_eq!(t.next(&status("211,14070,0,0,20M,USB,10k,3.0k,0,35,15,1,4.83,5")), Next::Send(b"S".to_vec()));
        assert_eq!(t.next(&status("211,14070,0,0,20M,USB,1k,3.0k,0,35,15,1,4.83,6")), Next::Send(vec![b'R'; 4]));
        assert_eq!(t.next(&status("211,14074,0,0,20M,USB,1k,3.0k,0,35,15,1,4.83,7")), Next::Done);
        // Where no band but ALL holds the dial, ALL stays; far off, the dial moves first, in AM
        // (it has the coarse steps), then the mode.
        let mut t = Tuner { hz: Some(14_420_000.0), mode: Some(Mode::Usb), ..Default::default() };
        assert_eq!(t.next(&status(REAL[0])), Next::Send(vec![b'R'; 50]));
        assert_eq!(t.next(&status("211,14420,0,0,ALL,AM,10k,3.0k,0,35,15,1,4.83,4")), Next::Send(b"m".to_vec()));
        assert_eq!(t.next(&status("211,14420,0,0,ALL,USB,10k,3.0k,0,35,15,1,4.83,5")), Next::Done);
        // Down the dial on 2.11 as tagged: e.
        let mut t = Tuner { hz: Some(14_070_000.0), ..Default::default() };
        assert_eq!(t.next(&status("211,14074,0,20M,USB,1k,3.0k,0,35,22,1,4.10,7")), Next::Send(b"eeee".to_vec()));
    }

    #[test]
    fn plans_band_mode_and_direct_set() {
        // 2.51 on 40 m LSB to 14.074 USB: band up two, then USB, then F.
        let mut t = Tuner { hz: Some(14_074_000.0), mode: Some(Mode::Usb), ..Default::default() };
        assert_eq!(t.next(&status("251,7074,0,0,40M,LSB,1k,2.4k,0,40,31,12,3,4.05,1")), Next::Send(b"BB".to_vec()));
        assert_eq!(t.next(&status("251,14100,0,0,20M,USB,1k,2.4k,0,40,31,12,3,4.05,2")), Next::Send(b"F14074000\r".to_vec()));
        assert_eq!(t.next(&status("251,14074,0,0,20M,USB,1k,2.4k,0,40,31,12,3,4.05,3")), Next::Done);
        // Ham 15M (index 24) and broadcast 15M (index 4) are told apart by the dial.
        let ham = status("251,21074,0,0,15M,USB,1k,2.4k,0,40,31,12,3,4.05,1");
        assert_eq!(band_index(&ham), Some(24));
        assert_eq!(band_index(&status("251,18950,0,0,15M,AM,5k,6.0k,0,40,31,12,3,4.05,1")), Some(4));
        // From the broadcast 31M band down to 30 m (amateur), the shorter way.
        let mut t = Tuner { hz: Some(10_136_000.0), ..Default::default() };
        assert_eq!(t.next(&status("211,9650,0,0,31M,AM,5k,6.0k,0,35,15,1,4.83,1")), Next::Send(vec![b'B'; 12]));
        // Out of range and unknown steps are refused, not guessed.
        let mut t = Tuner { hz: Some(50e6), ..Default::default() };
        assert!(matches!(t.next(&ham), Next::Fail(_)));
        let mut t = Tuner { hz: Some(7.2e6), ..Default::default() };
        assert!(matches!(t.next(&status("200,7100,0,40M,1,1,0,4,4,0,30,25,1,2100,9")), Next::Fail(_)));
    }

    #[test]
    fn every_tune_picks_the_band_and_the_mode() {
        // A plain retune to 7.074 MHz with the receiver in USB: 40M (nine down from ALL), then USB,
        // not the band's LSB.
        let all = status("251,13920,0,0,ALL,AM,10k,3.0k,0,40,31,12,3,4.05,1");
        let mut t = Tuner::new(Some(7_074_000.0), Some(mode_at(7_074_000.0, Some(Mode::Usb))));
        assert_eq!(t.next(&all), Next::Send(vec![b'b'; 9]));
        assert_eq!(t.next(&status("251,7150,0,0,40M,LSB,1k,2.4k,0,40,31,12,3,4.05,2")), Next::Send(b"M".to_vec()));
        assert_eq!(t.next(&status("251,7150,0,0,40M,USB,1k,2.4k,0,40,31,12,3,4.05,3")), Next::Send(b"F7074000\r".to_vec()));
        // 9.65 MHz in AM: the broadcast band 31M rather than ALL, and AM is its own mode.
        let mut t = Tuner::new(Some(9_650_000.0), Some(mode_at(9_650_000.0, Some(Mode::Am))));
        assert_eq!(t.next(&all), Next::Send(vec![b'B'; 8]));
        assert_eq!(t.next(&status("251,9650,0,0,31M,AM,5k,6.0k,0,40,31,12,3,4.05,2")), Next::Done);
        // A band that holds the dial is kept: 41M (broadcast) at 7.25 MHz, though 40M holds it too.
        let mut t = Tuner::new(Some(7_260_000.0), Some(Mode::Am));
        assert_eq!(t.next(&status("251,7250,0,0,41M,AM,5k,6.0k,0,40,31,12,3,4.05,1")), Next::Send(b"F7260000\r".to_vec()));
        // The mode as far as the band allows; with none asked for, the band's usual one.
        for (hz, want, mode) in [
            (7_074_000.0, None, Mode::Lsb),
            (10_136_000.0, None, Mode::Usb),
            (14_074_000.0, None, Mode::Usb),
            (9_650_000.0, None, Mode::Am),
            (1_000_000.0, None, Mode::Am),
            (100e6, None, Mode::Fm),
            (100e6, Some(Mode::Usb), Mode::Fm),
            (7_000_000.0, Some(Mode::Fm), Mode::Am),
            (14_074_000.0, Some(Mode::Lsb), Mode::Lsb),
        ] {
            assert_eq!(mode_at(hz, want), mode, "{hz} {want:?}");
        }
        assert_eq!(target_band(9_650_000.0).map(|i| BANDS[i].0), Some("31M"));
        assert_eq!(target_band(12_500_000.0).map(|i| BANDS[i].0), Some("ALL"));
        assert_eq!(target_band(1_000_000.0).map(|i| BANDS[i].0), Some("ALL"), "MW and LW stay on ALL");
    }
}
