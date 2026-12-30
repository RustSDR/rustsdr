//! One transmission: build the audio for a JS8 or FT8/FT4 message, check the licence and band,
//! wait for the protocol's UTC time slot, set the dial (and split), key, play, unkey. Also the PTT
//! test: the same checks, then keyed for at most a second without audio.

use crate::rigctld::Rigctld;
use sdr_core::tx::{self, Licence};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Sample rate of the transmit audio (what rig sound cards run at).
pub const RATE: f64 = 48_000.0;
/// Set up this long before a slot starts; later than that waits for the next slot.
const LEAD_S: f64 = 0.3;
/// The watchdog releases PTT this long after the audio should have ended.
pub(crate) const GRACE_S: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Js8(js8::Submode),
    Ft(ft8::Mode),
}

impl Mode {
    pub fn period_s(self) -> f64 {
        match self {
            Mode::Js8(m) => m.period_s() as f64,
            Mode::Ft(m) => m.period_s(),
        }
    }
    fn start_s(self) -> f64 {
        match self {
            Mode::Js8(m) => m.start_s(),
            Mode::Ft(m) => m.start_s(),
        }
    }
    pub fn bandwidth(self) -> f64 {
        match self {
            Mode::Js8(m) => m.bandwidth(),
            Mode::Ft(m) => m.bandwidth(),
        }
    }
}

/// Who transmits. Without a callsign nothing goes out.
#[derive(Clone, Debug, Default)]
pub struct Operator {
    pub call: String,
    pub grid: String,
    /// Has a radio amateur licence (else only licence-free bands, i.e. no HF).
    pub amateur: bool,
}

/// How the transmitter is keyed.
#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    /// Hamlib rigctld at this address: sets the dial and mode, keys PTT.
    Cat(String),
    /// No CAT: the rig keys itself on the audio (VOX); the user sets the dial by hand.
    Vox,
    /// No CAT: this command keys PTT (`%1` becomes `on` or `off`, added at the end when missing,
    /// as in JS8Call); the user sets the dial by hand.
    Command(String),
}

/// Transmitting with the audio kept at 1500–2000 Hz, where the rig's transmit filter is flat and
/// the harmonics of the audio fall outside it (JS8Call's split): the transmit dial moves instead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Split {
    #[default]
    None,
    /// The rig's own split: VFO B transmits on the shifted dial.
    Rig,
    /// "Fake It": the dial moves while transmitting and comes back after.
    FakeIt,
}

/// JS8Call's split shift for an audio offset: the audio goes up by it, the dial down, so the signal
/// stays on the same radio frequency.
pub fn xit(audio_hz: f64) -> f64 {
    1500.0 - (audio_hz - audio_hz.rem_euclid(500.0))
}

pub struct Job {
    /// Unit-amplitude audio at [`RATE`], one buffer per time slot.
    pub slots: Vec<Vec<f32>>,
    pub period_s: f64,
    /// Audio starts this long after the slot boundary.
    pub start_s: f64,
    /// `Some(p)`: only slots whose number (UTC seconds / period) is even (0) or odd (1).
    pub parity: Option<u64>,
    /// The dial while transmitting (with split, the receive dial − [`xit`]).
    pub dial_hz: f64,
    /// Audio frequency of the lowest tone.
    pub audio_hz: f64,
    pub bandwidth_hz: f64,
    pub split: Split,
    /// The dial the user picked (the rig's receive dial with split).
    pub rx_dial_hz: f64,
    /// JS8: the submode and the message as typed at the start, to build frames slot by slot.
    js8: Option<(js8::Submode, js8::message::Typeahead)>,
    /// JS8 typeahead: the transmit box, read before each slot (see [`Typed`]).
    pub typed: Option<Arc<Typed>>,
}

/// The JS8 transmit box while its message goes out (JS8Call's typeahead): [`run`] reads `text`
/// before each slot, so what the user adds joins the message until its last frame.
#[derive(Default)]
pub struct Typed {
    pub text: Mutex<String>,
    /// What has gone out so far (as sent: upper-case, with any header added).
    pub sent: Mutex<String>,
    /// Typing no longer joins (a directed command with a checksum is sent as first typed).
    pub locked: AtomicBool,
    /// What was typed but not sent when the message ended.
    pub unsent: Mutex<String>,
}

impl Job {
    /// The audio for `text`. JS8: `to` is the station selected for a directed message; long text
    /// takes several slots. FT8/FT4: a standard message ("CQ OZ1ABC JO65", "K1ABC OZ1ABC -12", …)
    /// that contains your callsign.
    pub fn new(mode: Mode, text: &str, op: &Operator, to: Option<&str>, dial_hz: f64, audio_hz: f64) -> Result<Job, String> {
        Self::new_split(mode, text, op, to, dial_hz, audio_hz, Split::None)
    }

    /// [`Job::new`] with split: the audio is made at `audio_hz` + [`xit`], to go out on the dial − it.
    pub fn new_split(mode: Mode, text: &str, op: &Operator, to: Option<&str>, dial_hz: f64, audio_hz: f64, split: Split) -> Result<Job, String> {
        if !(100.0..=3000.0).contains(&audio_hz) {
            return Err("audio offset must be 100–3000 Hz".into());
        }
        let shift = if split == Split::None { 0.0 } else { xit(audio_hz) };
        let (rx_dial_hz, dial_hz, audio_hz) = (dial_hz, dial_hz - shift, audio_hz + shift);
        let call = callsign(op)?;
        let js8 = match mode {
            Mode::Js8(m) => Some((m, js8::message::Typeahead::new(&call, &op.grid, to, m).primed(text))),
            Mode::Ft(_) => None,
        };
        let slots: Vec<Vec<f32>> = match mode {
            Mode::Js8(m) => js8::build_frames(text, &call, &op.grid, to, m).iter().map(|f| js8::modem::synthesize(&f.tones(m), m, audio_hz, RATE)).collect(),
            Mode::Ft(m) => {
                let text = text.trim().to_uppercase();
                if !text.split_whitespace().any(|w| w.trim_matches(['<', '>']) == call) {
                    return Err(format!("an {} message must contain your callsign {call}", m.name()));
                }
                let bits = ft8::pack(&text).ok_or(format!("\"{text}\" is not a valid {} message", m.name()))?;
                vec![ft8::modem::waveform(&m.encode(&bits), m, audio_hz, RATE).iter().map(|c| c.im).collect()]
            }
        };
        if slots.is_empty() {
            return Err("nothing to send".into());
        }
        Ok(Job { slots, period_s: mode.period_s(), start_s: mode.start_s(), parity: None, dial_hz, audio_hz, bandwidth_hz: mode.bandwidth(), split, rx_dial_hz, js8, typed: None })
    }

    /// Everything as it would go out, each slot in its own period window: for `--dry-run` and tests.
    pub fn render(&self, level: f32) -> Vec<f32> {
        let period = (self.period_s * RATE) as usize;
        let start = (self.start_s * RATE) as usize;
        let mut out = vec![0.0; period * self.slots.len()];
        for (i, s) in self.slots.iter().enumerate() {
            for (o, x) in out[i * period + start..].iter_mut().zip(s) {
                *o = x * level;
            }
        }
        out
    }

    /// Writes [`Job::render`] as a 16-bit mono WAV.
    pub fn write_wav(&self, level: f32, path: &Path) -> Result<(), String> {
        let spec = hound::WavSpec { channels: 1, sample_rate: RATE as u32, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
        for s in self.render(level) {
            w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16).map_err(|e| e.to_string())?;
        }
        w.finalize().map_err(|e| e.to_string())
    }
}

pub(crate) fn callsign(op: &Operator) -> Result<String, String> {
    let call = op.call.trim().to_uppercase();
    let ok = (3..=11).contains(&call.len())
        && call.chars().all(|c| c.is_ascii_alphanumeric() || c == '/')
        && call.chars().any(|c| c.is_ascii_digit())
        && call.chars().any(|c| c.is_ascii_alphabetic());
    if ok { Ok(call) } else { Err("set your callsign (Settings › Transmit) before transmitting".into()) }
}

/// The band segment that allows this job, or why not: callsign set, licence, and the whole signal
/// (dial + audio offset ± its width) inside a band the licence allows.
pub fn authorize(job: &Job, op: &Operator) -> Result<String, String> {
    check(op, job.dial_hz, job.audio_hz, job.bandwidth_hz)
}

/// [`authorize`] before the audio is built (for greying out buttons).
pub fn check(op: &Operator, dial_hz: f64, audio_hz: f64, bandwidth_hz: f64) -> Result<String, String> {
    let licences: &[Licence] = if op.amateur { &[Licence::None, Licence::Amateur] } else { &[Licence::None] };
    check_rf(op, dial_hz + audio_hz, 2.0 * bandwidth_hz, licences)
}

/// Callsign set and the whole signal, `width_hz` centred on `hz`, inside a band one of `licences` allows.
pub fn check_rf(op: &Operator, hz: f64, width_hz: f64, licences: &[Licence]) -> Result<String, String> {
    callsign(op)?;
    // shortcut: IARU Region 1 segments only; take the user's region/segment list once Settings has one.
    tx::check(hz, width_hz, licences, &tx::europe()).map(|s| s.name.clone())
}

/// UTC now, seconds since 1970.
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Start (UTC seconds) of the first slot that begins at least [`LEAD_S`] after `now`.
// shortcut: never starts late inside the current slot; add if waiting a whole period annoys.
pub fn next_slot(now: f64, period_s: f64, parity: Option<u64>) -> f64 {
    let mut k = ((now + LEAD_S) / period_s).ceil() as u64;
    if parity.is_some_and(|p| k % 2 != p) {
        k += 1;
    }
    k as f64 * period_s
}

/// Sleeps until `t` (UTC seconds); false if `stop` was set first.
fn wait_until(t: f64, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let left = t - now();
        if left <= 0.0 {
            return true;
        }
        std::thread::sleep(Duration::from_secs_f64(left.min(0.05)));
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Waiting for slot `slot` (0-based) of `of`, starting at `at` (UTC seconds).
    Waiting { at: f64, slot: usize, of: usize },
    /// PTT keyed, sending slot `slot` of `of`.
    Keyed { slot: usize, of: usize },
}

/// Releases PTT and sets `stop` if not disarmed (dropped) within `limit`, from its own connection
/// (or by running the PTT command with `off`).
pub(crate) fn watchdog(limit: Duration, link: &Link, stop: Arc<AtomicBool>) -> mpsc::Sender<()> {
    let (arm, rx) = mpsc::channel::<()>();
    let link = link.clone();
    std::thread::spawn(move || {
        if rx.recv_timeout(limit) == Err(mpsc::RecvTimeoutError::Timeout) {
            stop.store(true, Ordering::Relaxed);
            match link {
                Link::Cat(a) => {
                    if let Ok(mut r) = Rigctld::connect(&a) {
                        let _ = r.set_ptt(false);
                    }
                }
                Link::Command(c) => _ = run_ptt_command(&c, false),
                Link::Vox => {}
            }
        }
    });
    arm
}

/// The PTT command's words for `on` (or off): `%1` replaced, or added at the end when missing.
// shortcut: words split on spaces, no quoting; a program path with spaces needs a wrapper script.
pub fn ptt_command_args(cmd: &str, on: bool) -> Vec<String> {
    let cmd = if cmd.contains("%1") { cmd.to_string() } else { format!("{} %1", cmd.trim()) };
    cmd.split_whitespace().map(|w| w.replace("%1", if on { "on" } else { "off" })).collect()
}

/// Runs the PTT command (no shell) and waits up to 2 s for it to succeed.
fn run_ptt_command(cmd: &str, on: bool) -> Result<(), String> {
    let args = ptt_command_args(cmd, on);
    let (prog, rest) = args.split_first().filter(|(p, _)| p.as_str() != "on" && p.as_str() != "off").ok_or("type the PTT command first")?;
    let mut child = Command::new(prog)
        .args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("PTT command {prog}: {e}"))?;
    for _ in 0..200 {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(()),
            Ok(Some(s)) => return Err(format!("PTT command \"{}\" failed ({s})", args.join(" "))),
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(format!("PTT command {prog}: {e}")),
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(format!("PTT command \"{}\" did not finish within 2 s", args.join(" ")))
}

/// PTT keyed by the user's command; the command runs with `off` when this drops (also on error).
pub struct CommandPtt(String);

impl CommandPtt {
    pub fn key(cmd: &str) -> Result<CommandPtt, String> {
        // Made first, so a failed `on` still sends `off` (the rig may have keyed).
        let k = CommandPtt(cmd.to_string());
        run_ptt_command(cmd, true)?;
        Ok(k)
    }
}

impl Drop for CommandPtt {
    fn drop(&mut self) {
        let _ = run_ptt_command(&self.0, false);
    }
}

/// The PTT test: the same checks as a transmission on `dial_hz` (with CAT and no dial given, the
/// rig's own), then PTT on for `hold` (at most 1 s) without audio, then off. Returns the band name.
pub fn ptt_test(op: &Operator, link: &Link, dial_hz: Option<f64>, audio_hz: f64, bandwidth_hz: f64, hold: Duration) -> Result<String, String> {
    let hold = hold.min(Duration::from_secs(1));
    match link {
        Link::Vox => Err("with VOX the rig keys itself on the audio: there is no PTT to test".into()),
        Link::Cat(addr) => {
            let mut r = Rigctld::connect(addr)?;
            let dial = match dial_hz {
                Some(d) => d,
                None => r.frequency()?,
            };
            let band = check(op, dial, audio_hz, bandwidth_hz)?;
            if dial_hz.is_some() {
                r.set_frequency(dial)?;
            }
            let _ptt = r.key()?;
            std::thread::sleep(hold);
            Ok(band)
        }
        Link::Command(c) => {
            let band = check(op, dial_hz.ok_or("the dial is not known: start the JS8 or FT8 decoder first")?, audio_hz, bandwidth_hz)?;
            let _ptt = CommandPtt::key(c)?;
            std::thread::sleep(hold);
            Ok(band)
        }
    }
}

/// Sends the job. Refuses unless [`authorize`] passes. `play` plays one slot's audio and returns
/// when it has been heard (or `stop` is set). PTT is held only around `play` and released on
/// every exit; a watchdog releases it if a slot runs over its length + 2 s. Returns the band name.
pub fn run(
    job: &Job,
    op: &Operator,
    link: &Link,
    stop: &Arc<AtomicBool>,
    mut status: impl FnMut(Status),
    mut play: impl FnMut(&[f32], &AtomicBool) -> Result<(), String>,
) -> Result<String, String> {
    let band = authorize(job, op)?;
    let mut rig = match link {
        Link::Cat(addr) => {
            let mut r = Rigctld::connect(addr)?;
            r.set_frequency(job.rx_dial_hz)?;
            r.set_data_mode()?;
            match job.split {
                Split::None => {}
                Split::Rig => r.set_split(job.dial_hz)?,
                Split::FakeIt => r.set_frequency(job.dial_hz)?,
            }
            Some(r)
        }
        _ if job.split != Split::None => return Err("split needs CAT (rigctld)".into()),
        _ => None,
    };
    // Typeahead: the frames come from the box as it is at each slot.
    let mut ahead = job.typed.as_ref().zip(job.js8.clone());
    let mut send = || -> Result<(), String> {
        for slot in 0.. {
            let of = match &ahead {
                Some((t, (_, a))) => slot + a.left(&t.text.lock().unwrap()),
                None => job.slots.len(),
            };
            if slot >= of {
                break;
            }
            let at = next_slot(now(), job.period_s, job.parity);
            status(Status::Waiting { at, slot, of });
            if !wait_until(at, stop) {
                return Err("stopped".into());
            }
            let built: Vec<f32>;
            let audio: &[f32] = match &mut ahead {
                Some((t, (m, a))) => {
                    let typed = t.text.lock().unwrap().clone();
                    let Some(f) = a.next(&typed) else { break };
                    *t.sent.lock().unwrap() = a.sent().to_string();
                    t.locked.store(a.locked(), Ordering::Relaxed);
                    built = js8::modem::synthesize(&f.tones(*m), *m, job.audio_hz, RATE);
                    &built
                }
                None => &job.slots[slot],
            };
            let limit = job.start_s + audio.len() as f64 / RATE + GRACE_S;
            let _armed = watchdog(Duration::from_secs_f64(limit), link, stop.clone());
            let _ptt = match &mut rig {
                Some(r) => Some(r.key()?),
                None => None,
            };
            let _cmd = match link {
                Link::Command(c) => Some(CommandPtt::key(c)?),
                _ => None,
            };
            status(Status::Keyed { slot, of });
            if !wait_until(at + job.start_s, stop) {
                return Err("stopped".into());
            }
            play(audio, stop)?;
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
        }
        Ok(())
    };
    let sent = send();
    if let Some((t, (_, a))) = &mut ahead {
        let typed = t.text.lock().unwrap().clone();
        *t.unsent.lock().unwrap() = a.unsent(&typed);
    }
    // Fake It: back to the receive dial, also after an error or a stop.
    if job.split == Split::FakeIt
        && let Some(r) = &mut rig
    {
        let _ = r.set_frequency(job.rx_dial_hz);
    }
    sent.map(|_| band)
}

/// [`run`] playing through the sound output `output` (`None` = default) at `level` (0–1).
pub fn transmit(job: &Job, op: &Operator, link: &Link, output: Option<&str>, level: f32, stop: &Arc<AtomicBool>, status: impl FnMut(Status)) -> Result<String, String> {
    authorize(job, op)?;
    let longest = job.slots.iter().map(Vec::len).max().unwrap_or(0) as f32 / RATE as f32;
    let (_out, mut ring) = sdr_audio::start(RATE as u32, longest + 1.0, output)?;
    run(job, op, link, stop, status, |audio, stop| {
        for s in audio {
            let s = s * level.clamp(0.0, 1.0);
            let _ = ring.push(s);
            let _ = ring.push(s);
        }
        // Until the ring has drained, then a little for the device's own buffer.
        while ring.slots() < ring.buffer().capacity() && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rigctld::fake;

    fn op() -> Operator {
        Operator { call: "OZ1ABC".into(), grid: "JO65".into(), amateur: true }
    }

    /// 48 kHz → the decoders' 12 kHz (the signal is far below 6 kHz, so picking samples is fine).
    fn to_12k(a: &[f32]) -> Vec<f32> {
        a.iter().step_by(4).copied().collect()
    }

    fn read_wav(path: &Path) -> Vec<f32> {
        hound::WavReader::open(path).unwrap().samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect()
    }

    #[test]
    fn slots_align_to_utc() {
        assert_eq!(next_slot(1000.0, 15.0, None), 1005.0);
        // Too close to a boundary to set up: the next one.
        assert_eq!(next_slot(1004.8, 15.0, None), 1020.0);
        assert_eq!(next_slot(1000.0, 7.5, None), 1005.0);
        // Odd/even 15 s slots (1005 / 15 = 67 is odd).
        assert_eq!(next_slot(1000.0, 15.0, Some(1)), 1005.0);
        assert_eq!(next_slot(1000.0, 15.0, Some(0)), 1020.0);
        for (now, p) in [(1.7e9 + 0.123, 6.0), (1.7e9 + 9.9, 10.0), (1.7e9, 30.0)] {
            let t = next_slot(now, p, None);
            assert!(t >= now + LEAD_S && t < now + LEAD_S + p && (t / p).fract() == 0.0, "{t}");
        }
    }

    #[test]
    fn refuses_without_callsign_licence_or_band() {
        let mut o = op();
        let ft8 = Mode::Ft(ft8::Mode::Ft8);
        let job = Job::new(ft8, "CQ OZ1ABC JO65", &o, None, 7.074e6, 1500.0).unwrap();
        assert_eq!(authorize(&job, &o).unwrap(), "40 m");
        o.amateur = false;
        assert!(authorize(&job, &o).unwrap_err().contains("amateur licence"));
        o = op();
        o.call = " ".into();
        assert!(authorize(&job, &o).unwrap_err().contains("callsign"));
        assert!(Job::new(ft8, "CQ OZ1ABC JO65", &o, None, 7.074e6, 1500.0).is_err());
        // Outside the band, and running over its top edge.
        let out = Job::new(ft8, "CQ OZ1ABC JO65", &op(), None, 7.3e6, 1500.0).unwrap();
        assert!(authorize(&out, &op()).is_err());
        let edge = Job::new(ft8, "CQ OZ1ABC JO65", &op(), None, 7.1985e6, 1500.0).unwrap();
        assert!(authorize(&edge, &op()).unwrap_err().contains("edge"));
        // Someone else's callsign only.
        assert!(Job::new(ft8, "CQ K1ABC FN42", &op(), None, 7.074e6, 1500.0).is_err());
        // A refused job never touches the rig.
        let (addr, st) = fake::spawn();
        let stop = Arc::new(AtomicBool::new(false));
        assert!(run(&out, &op(), &Link::Cat(addr), &stop, |_| {}, |_, _| Ok(())).is_err());
        assert_eq!(st.lock().unwrap().connections, 0);
    }

    #[test]
    fn js8_dry_run_decodes() {
        let dir = std::env::temp_dir().join(format!("rustsdr-js8-{}.wav", std::process::id()));
        for mode in [js8::Submode::Normal, js8::Submode::Turbo] {
            let job = Job::new(Mode::Js8(mode), "@ALLCALL CQ CQ CQ JO65", &op(), None, 7.078e6, 1500.0).unwrap();
            job.write_wav(0.5, &dir).unwrap();
            let audio = to_12k(&read_wav(&dir));
            let n = mode.period_s() as usize * 12_000;
            let got = js8::decode(&audio[..n], mode, &Default::default());
            let want = js8::build_frames("@ALLCALL CQ CQ CQ JO65", "OZ1ABC", "JO65", None, mode);
            assert_eq!(got.len(), 1, "{mode:?}");
            assert_eq!(got[0].frame, want[0]);
            assert!((got[0].freq_hz - 1500.0).abs() < 2.0);
            let m = js8::unpack(&got[0].frame).unwrap();
            assert_eq!(m.from.as_deref(), Some("OZ1ABC"));
        }
        let _ = std::fs::remove_file(dir);
    }

    #[test]
    fn ft8_and_ft4_dry_run_decode() {
        let dir = std::env::temp_dir().join(format!("rustsdr-ft8-{}.wav", std::process::id()));
        for m in ft8::Mode::ALL {
            let job = Job::new(Mode::Ft(m), "K1ABC OZ1ABC R-12", &op(), None, 7.074e6, 1200.0).unwrap();
            job.write_wav(0.5, &dir).unwrap();
            let audio = to_12k(&read_wav(&dir));
            let got = ft8::decode(&audio[..(m.period_s() * 12_000.0) as usize], m, &Default::default());
            assert_eq!(got.len(), 1, "{m:?}");
            let text = ft8::unpack(&got[0].bits.clone().try_into().unwrap(), &mut Default::default()).unwrap().text;
            assert_eq!(text, "K1ABC OZ1ABC R-12");
        }
        let _ = std::fs::remove_file(dir);
    }

    /// JS8 typeahead: text added to the box after the first slot went out joins the message.
    #[test]
    fn js8_typeahead_sends_text_typed_while_sending() {
        let o = op();
        let start = "HELLO THERE THIS IS A LONGER MESSAGE";
        let more = format!("{start} AND MORE TYPED LATER");
        let mut job = Job::new(Mode::Js8(js8::Submode::Normal), start, &o, None, 7.078e6, 1500.0).unwrap();
        let first = job.slots.len();
        (job.period_s, job.start_s) = (0.5, 0.05);
        let typed = Arc::new(Typed { text: Mutex::new(start.into()), ..Default::default() });
        job.typed = Some(typed.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let mut played = Vec::new();
        run(&job, &o, &Link::Vox, &stop, |_| {}, |audio, _| {
            played.push(audio.len());
            *typed.text.lock().unwrap() = more.clone();
            Ok(())
        })
        .unwrap();
        assert!(played.len() > first, "{} slots, {first} before typing", played.len());
        assert!(played.iter().all(|n| *n == played[0]), "every JS8 slot is one frame long");
        assert_eq!(*typed.sent.lock().unwrap(), format!("OZ1ABC: {more}"));
        assert!(typed.unsent.lock().unwrap().is_empty());
        // Without a box the job sends what it was built from.
        let mut job = Job::new(Mode::Js8(js8::Submode::Normal), start, &o, None, 7.078e6, 1500.0).unwrap();
        (job.period_s, job.start_s) = (0.5, 0.05);
        let mut n = 0;
        run(&job, &o, &Link::Vox, &stop, |_| {}, |_, _| {
            n += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(n, first);
    }

    fn short_job(slots: usize) -> Job {
        // Tiny periods so the test does not wait for real FT8 slots.
        let mut j = Job::new(Mode::Ft(ft8::Mode::Ft8), "CQ OZ1ABC JO65", &op(), None, 7.074e6, 1500.0).unwrap();
        j.slots = vec![vec![0.0; 2400]; slots];
        j.period_s = 0.5;
        j.start_s = 0.05;
        j
    }

    #[test]
    fn keys_sets_dial_and_always_unkeys() {
        let (addr, st) = fake::spawn();
        let link = Link::Cat(addr);
        let stop = Arc::new(AtomicBool::new(false));
        let mut seen = Vec::new();
        let band = run(&short_job(2), &op(), &link, &stop, |s| seen.push(s), |_, _| {
            assert!(st.lock().unwrap().ptt, "keyed while playing");
            Ok(())
        })
        .unwrap();
        assert_eq!(band, "40 m");
        let s = st.lock().unwrap();
        assert_eq!((s.freq, s.mode.as_str()), (7_074_000, "PKTUSB"));
        assert_eq!(s.ptt_log, [true, false, true, false]);
        assert!(matches!(seen[1], Status::Keyed { slot: 0, of: 2 }));
        drop(s);

        // Audio failure and a stop while keyed both release PTT.
        st.lock().unwrap().ptt_log.clear();
        assert!(run(&short_job(1), &op(), &link, &stop, |_| {}, |_, _| Err("no sound".into())).is_err());
        assert!(run(&short_job(1), &op(), &link, &stop, |_| {}, |_, stop| {
            stop.store(true, Ordering::Relaxed);
            Ok(())
        })
        .is_err());
        assert_eq!(st.lock().unwrap().ptt_log, [true, false, true, false]);
    }

    #[test]
    fn watchdog_unkeys_a_stuck_transmission() {
        let (addr, st) = fake::spawn();
        let stop = Arc::new(AtomicBool::new(false));
        let mut job = short_job(1);
        job.slots[0].truncate(48); // 1 ms of audio: the watchdog fires 2.05 s after keying
        let t0 = std::time::Instant::now();
        let r = run(&job, &op(), &Link::Cat(addr), &stop, |_| {}, |_, stop| {
            // A player that hangs until told to stop.
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(())
        });
        assert!(r.is_err());
        let el = t0.elapsed().as_secs_f64();
        assert!((2.0..4.0).contains(&el), "{el}");
        assert!(!st.lock().unwrap().ptt);
    }

    #[test]
    fn split_moves_the_audio_up_and_the_dial_down() {
        assert_eq!([xit(500.0), xit(1234.0), xit(1500.0), xit(1999.0), xit(2800.0)], [1000.0, 500.0, 0.0, 0.0, -1000.0]);
        let js8 = Mode::Js8(js8::Submode::Normal);
        for (audio, split) in [(800.0, Split::Rig), (2650.0, Split::FakeIt)] {
            let j = Job::new_split(js8, "HELLO", &op(), None, 7.078e6, audio, split).unwrap();
            assert!((1500.0..2000.0).contains(&j.audio_hz), "{}", j.audio_hz);
            assert_eq!((j.dial_hz + j.audio_hz, j.rx_dial_hz, j.split), (7.078e6 + audio, 7.078e6, split));
        }
        // No split: as before.
        let j = Job::new(js8, "HELLO", &op(), None, 7.078e6, 800.0).unwrap();
        assert_eq!((j.dial_hz, j.audio_hz, j.split), (7.078e6, 800.0, Split::None));
        // Split without CAT is refused before anything keys.
        let stop = Arc::new(AtomicBool::new(false));
        let mut s = short_job(1);
        s.split = Split::Rig;
        assert!(run(&s, &op(), &Link::Vox, &stop, |_| {}, |_, _| Ok(())).unwrap_err().contains("CAT"));
    }

    #[test]
    fn rig_split_and_fake_it_on_the_mock_rigctld() {
        let stop = Arc::new(AtomicBool::new(false));
        let job = |split| {
            let mut j = short_job(2);
            (j.split, j.rx_dial_hz, j.dial_hz) = (split, 7_074_000.0, 7_073_000.0);
            j
        };
        // Rig: VFO A on the receive dial, VFO B on the transmit dial, nothing moves while keyed.
        let (addr, st) = fake::spawn();
        run(&job(Split::Rig), &op(), &Link::Cat(addr), &stop, |_| {}, |_, _| Ok(())).unwrap();
        let s = st.lock().unwrap();
        assert_eq!((s.freq, s.split, s.tx_freq, s.tx_mode.as_str(), s.freq_log.as_slice()), (7_074_000, true, 7_073_000, "PKTUSB", &[7_074_000][..]));
        drop(s);
        // Fake It: the dial is on the transmit dial while keyed and comes back after, also after a failure.
        let (addr, st) = fake::spawn();
        let link = Link::Cat(addr);
        run(&job(Split::FakeIt), &op(), &link, &stop, |_| {}, |_, _| {
            assert_eq!(st.lock().unwrap().freq, 7_073_000);
            Ok(())
        })
        .unwrap();
        let s = st.lock().unwrap();
        assert_eq!((s.freq_log.as_slice(), s.split), (&[7_074_000, 7_073_000, 7_074_000][..], false));
        drop(s);
        assert!(run(&job(Split::FakeIt), &op(), &link, &stop, |_| {}, |_, _| Err("no sound".into())).is_err());
        assert_eq!(st.lock().unwrap().freq, 7_074_000);
    }

    #[test]
    fn ptt_command_words() {
        assert_eq!(ptt_command_args("gpio-ptt", true), ["gpio-ptt", "on"]);
        assert_eq!(ptt_command_args(" rigptt --line %1 --quiet ", false), ["rigptt", "--line", "off", "--quiet"]);
        assert!(run_ptt_command("  ", true).unwrap_err().contains("PTT command"));
        assert!(run_ptt_command("rustsdr-no-such-ptt-program", true).is_err());
    }

    /// A PTT command that logs its argument: keyed around each slot, released by the watchdog and
    /// after a failure, and the PTT test.
    #[cfg(unix)]
    #[test]
    fn command_ptt_keys_around_each_slot() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rustsdr-ptt-cmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (script, log) = (dir.join("ptt.sh"), dir.join("log"));
        std::fs::write(&script, format!("#!/bin/sh\necho \"$1\" >> '{}'\n", log.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = Link::Command(script.display().to_string());
        let read = || std::fs::read_to_string(&log).unwrap_or_default().split_whitespace().map(str::to_string).collect::<Vec<_>>();
        let stop = Arc::new(AtomicBool::new(false));
        run(&short_job(2), &op(), &link, &stop, |_| {}, |_, _| {
            assert_eq!(read().last().map(String::as_str), Some("on"), "keyed while playing");
            Ok(())
        })
        .unwrap();
        assert_eq!(read(), ["on", "off", "on", "off"]);
        std::fs::remove_file(&log).unwrap();
        assert!(run(&short_job(1), &op(), &link, &stop, |_| {}, |_, _| Err("no sound".into())).is_err());
        assert_eq!(read(), ["on", "off"]);
        std::fs::remove_file(&log).unwrap();
        // The PTT test: checked, then 1 s at most.
        let t0 = std::time::Instant::now();
        assert_eq!(ptt_test(&op(), &link, Some(7.074e6), 1500.0, 50.0, Duration::from_secs(9)).unwrap(), "40 m");
        assert!(t0.elapsed() < Duration::from_millis(1900), "{:?}", t0.elapsed());
        assert_eq!(read(), ["on", "off"]);
        assert!(ptt_test(&op(), &link, Some(7.3e6), 1500.0, 50.0, Duration::from_secs(1)).is_err());
        assert!(ptt_test(&op(), &link, None, 1500.0, 50.0, Duration::from_secs(1)).is_err());
        assert_eq!(read(), ["on", "off"], "a refused test never keys");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ptt_test_on_the_mock_rigctld() {
        let (addr, st) = fake::spawn();
        st.lock().unwrap().freq = 14_078_000;
        let link = Link::Cat(addr);
        let t0 = std::time::Instant::now();
        // No dial given: the rig's own is checked and kept.
        assert_eq!(ptt_test(&op(), &link, None, 1500.0, 50.0, Duration::from_secs(5)).unwrap(), "20 m");
        let el = t0.elapsed();
        assert!(el >= Duration::from_millis(990) && el < Duration::from_millis(1900), "{el:?}");
        assert_eq!(st.lock().unwrap().ptt_log, [true, false]);
        // A dial given is set first; one outside the bands or without a licence never keys.
        ptt_test(&op(), &link, Some(7.074e6), 1500.0, 50.0, Duration::from_millis(10)).unwrap();
        assert_eq!(st.lock().unwrap().freq, 7_074_000);
        assert!(ptt_test(&op(), &link, Some(7.3e6), 1500.0, 50.0, Duration::ZERO).is_err());
        let ham = Operator { amateur: false, ..op() };
        assert!(ptt_test(&ham, &link, None, 1500.0, 50.0, Duration::ZERO).is_err());
        assert_eq!(st.lock().unwrap().ptt_log, [true, false, true, false]);
        assert!(ptt_test(&op(), &Link::Vox, Some(7.074e6), 1500.0, 50.0, Duration::ZERO).is_err());
    }

    #[test]
    fn vox_needs_no_rig() {
        let stop = Arc::new(AtomicBool::new(false));
        let mut played = 0;
        run(&short_job(2), &op(), &Link::Vox, &stop, |_| {}, |a, _| {
            played += a.len();
            Ok(())
        })
        .unwrap();
        assert_eq!(played, 4800);
    }
}
