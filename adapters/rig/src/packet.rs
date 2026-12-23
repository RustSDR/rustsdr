//! Keying the transceiver for packet radio bursts (1200 baud AFSK or 9600 baud G3RUH over FM), the second transmit
//! path besides JS8/FT8. Every burst passes the same checks as JS8/FT8 (callsign, amateur licence,
//! the whole FM channel inside a band the licence allows) plus hard limits: at most 10 s keyed at a
//! time, a duty-cycle cap over a sliding window, and a lockout after repeated PTT/CAT failures.
//! PTT is held only around the audio, released on every exit and by a watchdog.

use crate::rigctld::Rigctld;
use crate::transmit::{self, GRACE_S, Link, Operator};
use sdr_core::tx::Licence;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The FM channel a 1200 baud AFSK signal needs (±3 kHz deviation, 2.2 kHz top tone).
pub const WIDTH_HZ: f64 = 12_500.0;
/// The FM channel a 9600 baud G3RUH signal needs (±3 kHz deviation, 4.8 kHz of baseband).
pub const WIDTH_9600_HZ: f64 = 25_000.0;
/// FM packet is a 10 m and up mode; below that the band plans have no room for a 12.5 kHz channel.
const LOWEST_HZ: f64 = 28e6;
/// 9600 baud is a 2 m and up mode.
const LOWEST_9600_HZ: f64 = 144e6;
/// The APRS channels (Europe, North America): never for a BBS or other connected packet.
const APRS_HZ: [f64; 2] = [144.800e6, 144.390e6];

#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    /// Longest single keying.
    pub max_key_s: f64,
    /// Share of `window_s` the transmitter may be keyed.
    pub duty: f64,
    pub window_s: f64,
    /// Failed PTT/CAT operations in a row before transmitting is locked out.
    pub max_failures: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_key_s: 10.0, duty: 0.5, window_s: 600.0, max_failures: 3 }
    }
}

pub struct Keyer {
    op: Operator,
    link: Link,
    dial_hz: f64,
    /// 1200 or 9600: sets the channel width and the lowest band.
    baud: u32,
    limits: Limits,
    /// (start, seconds) of each keying inside the duty-cycle window.
    history: VecDeque<(f64, f64)>,
    failures: u32,
    rig: Option<Rigctld>,
}

impl Keyer {
    /// Refuses at once unless [`Keyer::authorize`] passes.
    pub fn new(op: Operator, link: Link, dial_hz: f64, baud: u32, limits: Limits) -> Result<Keyer, String> {
        let k = Keyer { op, link, dial_hz, baud, limits, history: VecDeque::new(), failures: 0, rig: None };
        k.authorize()?;
        Ok(k)
    }

    /// Callsign, amateur licence, and the whole FM channel inside an amateur band; the band name.
    pub fn authorize(&self) -> Result<String, String> {
        if !self.op.amateur {
            return Err("packet transmit needs a radio amateur licence (Settings › Transmit)".into());
        }
        let (width, lowest, name) = match self.baud {
            1200 => (WIDTH_HZ, LOWEST_HZ, "1200 baud FM packet is for 10 m and up"),
            9600 => (WIDTH_9600_HZ, LOWEST_9600_HZ, "9600 baud FM packet is for 2 m and up"),
            b => return Err(format!("{b} baud: packet sends 1200 or 9600 baud")),
        };
        if self.dial_hz < lowest {
            return Err(name.into());
        }
        if APRS_HZ.iter().any(|f| (self.dial_hz - f).abs() < width) {
            return Err("that is the APRS channel; pick a packet channel from your band plan".into());
        }
        transmit::check_rf(&self.op, self.dial_hz, width, &[Licence::Amateur])
    }

    pub fn dial_hz(&self) -> f64 {
        self.dial_hz
    }

    pub fn locked_out(&self) -> bool {
        self.failures >= self.limits.max_failures
    }

    /// Seconds keyed inside the window ending at `now`.
    pub fn keyed_s(&mut self, now: f64) -> f64 {
        let w = self.limits.window_s;
        while self.history.front().is_some_and(|h| h.0 + h.1 < now - w) {
            self.history.pop_front();
        }
        self.history.iter().map(|&(t, s)| s - (now - w - t).max(0.0)).sum()
    }

    /// Whether `secs` more may go out at `now`, or why not.
    pub fn allowed(&mut self, now: f64, secs: f64) -> Result<String, String> {
        if self.locked_out() {
            return Err(format!("transmit locked out after {} failed rig operations; check the rig and arm again", self.failures));
        }
        if secs > self.limits.max_key_s {
            return Err(format!("{secs:.1} s is longer than the {:.0} s a keying may last", self.limits.max_key_s));
        }
        if self.keyed_s(now) + secs > self.limits.duty * self.limits.window_s {
            return Err(format!("duty-cycle limit: at most {:.0} % of every {:.0} min", self.limits.duty * 100.0, self.limits.window_s / 60.0));
        }
        self.authorize()
    }

    /// Sends one burst of `audio` (at `rate`, starting at `now` on the caller's clock): checks, then
    /// with CAT the dial and FM mode, PTT on, `play`, PTT off. `play` returns when the audio has been
    /// heard or the flag it gets is set (by the watchdog). Returns the band name.
    pub fn key(&mut self, audio: &[f32], rate: f64, now: f64, mut play: impl FnMut(&[f32], &AtomicBool) -> Result<(), String>) -> Result<String, String> {
        let secs = audio.len() as f64 / rate;
        let band = self.allowed(now, secs)?;
        if let Link::Cat(addr) = &self.link
            && self.rig.is_none()
        {
            let tuned = Rigctld::connect(addr).and_then(|mut r| {
                r.set_frequency(self.dial_hz)?;
                r.set_fm_data_mode()?;
                Ok(r)
            });
            // Failed rig operations count towards the lockout.
            self.rig = Some(tuned.inspect_err(|_| self.failures += 1)?);
        }
        let abort = Arc::new(AtomicBool::new(false));
        let _armed = transmit::watchdog(Duration::from_secs_f64(secs + GRACE_S), &self.link, abort.clone());
        self.history.push_back((now, secs));
        let played = match (&mut self.rig, &self.link) {
            (Some(r), _) => r.key().map(|_ptt| play(audio, &abort)),
            (None, Link::Command(c)) => transmit::CommandPtt::key(c).map(|_ptt| play(audio, &abort)),
            (None, _) => Ok(play(audio, &abort)),
        };
        if played.is_err() {
            self.failures += 1;
            self.rig = None;
        }
        played??;
        if abort.load(Ordering::Relaxed) {
            self.failures += 1;
            return Err("the PTT watchdog released the transmitter".into());
        }
        self.failures = 0;
        Ok(band)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rigctld::fake;

    fn op() -> Operator {
        Operator { call: "OZ1ABC".into(), grid: String::new(), amateur: true }
    }

    #[test]
    fn refuses_without_callsign_licence_or_band() {
        let l = Limits::default();
        assert_eq!(Keyer::new(op(), Link::Vox, 144.625e6, 1200, l.clone()).unwrap().authorize().unwrap(), "2 m");
        let no_call = Operator { call: String::new(), ..op() };
        assert!(Keyer::new(no_call, Link::Vox, 144.625e6, 1200, l.clone()).err().unwrap().contains("callsign"));
        let no_licence = Operator { amateur: false, ..op() };
        assert!(Keyer::new(no_licence, Link::Vox, 433.5e6, 1200, l.clone()).err().unwrap().contains("licence"));
        // Outside the bands, over the edge, HF, and air band.
        for f in [146.0e6, 145.995e6, 7.05e6, 121.5e6, 144.8e6, 144.39e6] {
            assert!(Keyer::new(op(), Link::Vox, f, 1200, l.clone()).is_err(), "{f}");
        }
        // 9600 baud: a 25 kHz channel, 2 m and up, further from APRS; no other speeds.
        assert_eq!(Keyer::new(op(), Link::Vox, 433.65e6, 9600, l.clone()).unwrap().authorize().unwrap(), "70 cm");
        for f in [29.6e6, 144.81e6, 145.99e6] {
            assert!(Keyer::new(op(), Link::Vox, f, 9600, l.clone()).is_err(), "{f}");
        }
        assert!(Keyer::new(op(), Link::Vox, 144.625e6, 2400, l.clone()).err().unwrap().contains("1200 or 9600"));
    }

    #[test]
    fn keys_cat_and_releases() {
        let (addr, st) = fake::spawn();
        let mut k = Keyer::new(op(), Link::Cat(addr), 144.625e6, 1200, Limits::default()).unwrap();
        let audio = vec![0.0; 4800];
        k.key(&audio, 48_000.0, 0.0, |_, _| {
            assert!(st.lock().unwrap().ptt, "keyed while playing");
            Ok(())
        })
        .unwrap();
        let s = st.lock().unwrap();
        assert_eq!((s.freq, s.mode.as_str(), s.ptt_log.as_slice()), (144_625_000, "PKTFM", &[true, false][..]));
    }

    #[test]
    fn hard_limits() {
        let mut k = Keyer::new(op(), Link::Vox, 144.625e6, 1200, Limits { duty: 0.1, window_s: 100.0, ..Limits::default() }).unwrap();
        let rate = 1000.0;
        // 10 s at most per keying.
        assert!(k.key(&vec![0.0; 10_500], rate, 0.0, |_, _| Ok(())).unwrap_err().contains("longer"));
        // 10 % of 100 s: two 4 s bursts fit, a third does not until the first leaves the window.
        k.key(&vec![0.0; 4000], rate, 0.0, |_, _| Ok(())).unwrap();
        k.key(&vec![0.0; 4000], rate, 10.0, |_, _| Ok(())).unwrap();
        assert!(k.key(&vec![0.0; 4000], rate, 20.0, |_, _| Ok(())).unwrap_err().contains("duty"));
        assert!((k.keyed_s(20.0) - 8.0).abs() < 1e-9);
        k.key(&vec![0.0; 4000], rate, 105.0, |_, _| Ok(())).unwrap();
        // Failed rig operations lock transmitting out.
        let mut k = Keyer::new(op(), Link::Cat("127.0.0.1:1".into()), 144.625e6, 1200, Limits::default()).unwrap();
        for _ in 0..3 {
            assert!(k.key(&[0.0; 10], rate, 0.0, |_, _| Ok(())).is_err());
        }
        assert!(k.locked_out());
        assert!(k.key(&[0.0; 10], rate, 0.0, |_, _| Ok(())).unwrap_err().contains("locked out"));
    }

    #[test]
    fn watchdog_releases_a_stuck_burst() {
        let (addr, st) = fake::spawn();
        let mut k = Keyer::new(op(), Link::Cat(addr), 144.625e6, 1200, Limits::default()).unwrap();
        let t0 = std::time::Instant::now();
        let r = k.key(&[0.0; 48], 48_000.0, 0.0, |_, abort| {
            while !abort.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(())
        });
        assert!(r.unwrap_err().contains("watchdog"));
        assert!((2.0..4.0).contains(&t0.elapsed().as_secs_f64()));
        assert!(!st.lock().unwrap().ptt);
    }
}
