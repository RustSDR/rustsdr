//! Every sonde in the capture at once (setting `"all": true`, the channel at the radio's centre):
//! once a second a max-hold spectrum finds the carriers at least 10 dB above the noise, and each
//! gets its own receiver (the one-sonde one, mixed to it). A channel closes after 120 s without a
//! good frame; a carrier that never decoded then waits before it is tried again, twice as long each
//! time (from 1 minute to 30), so a steady spur or another kind of transmitter costs little.

use crate::{Sonde, Telemetry};
use num_complex::Complex32;
use sdr_dsp::{Combine, Spectrum, hann};

/// DB above the median of the spectrum for a carrier.
const THRESH_DB: f32 = 10.0;
/// A carrier this close to an open channel is that channel.
const NEAR_HZ: f64 = 10_000.0;
const CLOSE_S: f64 = 120.0;
const MAX_CHANS: usize = 8;
const COOL_S: (f64, f64) = (60.0, 1800.0);

struct Chan {
    offset: f64,
    rx: Sonde,
    opened: f64,
    last_good: Option<f64>,
    frames: u32,
}

pub(crate) struct All {
    rate: f64,
    spec: Spectrum,
    chans: Vec<Chan>,
    /// Carriers that never decoded: (offset, tried again after, the next wait).
    cool: Vec<(f64, f64, f64)>,
    secs: f64,
    base_hz: Option<f64>,
    /// The GPS almanac and ephemerides, for each channel's RS92.
    pub(crate) nav: Option<crate::gps::NavData>,
}

/// The carriers in a dB spectrum frame (DC in the middle) of a capture at `rate`, Hz from the
/// centre: runs of the spectrum smoothed over 5 kHz at least [`THRESH_DB`] above its median, each
/// at its power-weighted centre. The centre spike (±2 kHz) is filled with the noise floor first
/// and the outer 10 % of the band (the radio's filter edges) is left out.
pub(crate) fn carriers(frame: &[f32], rate: f64) -> Vec<f64> {
    let n = frame.len();
    if n < 16 {
        return Vec::new();
    }
    let bin = rate / n as f64;
    let hz = |i: usize| (i as f64 - (n / 2) as f64) * bin;
    let mut sorted = frame.to_vec();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted[n / 2];
    let lin: Vec<f64> = (0..n).map(|i| 10f64.powf(if hz(i).abs() <= 2_000.0 { floor } else { frame[i] } as f64 / 10.0)).collect();
    let k = ((2_500.0 / bin).round() as usize).max(1);
    let smooth: Vec<f32> = (0..n).map(|i| (10.0 * (lin[i.saturating_sub(k)..(i + k + 1).min(n)].iter().sum::<f64>() / (2 * k + 1) as f64).log10()) as f32).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if smooth[i] < floor + THRESH_DB {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && smooth[i] >= floor + THRESH_DB {
            i += 1;
        }
        let w: f64 = lin[start..i].iter().sum();
        let c = (start..i).map(|j| lin[j] * hz(j)).sum::<f64>() / w;
        if c.abs() <= 0.4 * rate {
            out.push(c);
        }
    }
    out
}

impl All {
    pub(crate) fn new(rate: f64, base_hz: Option<f64>) -> Self {
        // About 500 Hz bins; a frame each second, the strongest of its FFTs per bin (RS41s send
        // bursts).
        let size = ((rate / 500.0) as usize).next_power_of_two().clamp(256, 8192);
        Self { rate, spec: Spectrum::with(&hann(size), rate as usize, 0.0, Combine::Max), chans: Vec::new(), cool: Vec::new(), secs: 0.0, base_hz, nav: None }
    }

    pub(crate) fn set_nav(&mut self, nav: Option<crate::gps::NavData>) {
        for c in &mut self.chans {
            c.rx.rs92.nav = nav.clone();
        }
        self.nav = nav;
    }

    pub(crate) fn set_base(&mut self, hz: f64) {
        self.base_hz = Some(hz);
        for c in &mut self.chans {
            c.rx.imet4.freq_hz = Some(hz + c.offset);
        }
    }

    /// The open channels: (Hz from the centre, frames decoded since it opened).
    pub(crate) fn channels(&self) -> Vec<(f64, u32)> {
        self.chans.iter().map(|c| (c.offset, c.frames)).collect()
    }

    fn open(&mut self, found: &[f64]) {
        for &f in found {
            let covered = self.chans.iter().any(|c| (c.offset - f).abs() < NEAR_HZ);
            let cooling = self.cool.iter().any(|&(o, until, _)| (o - f).abs() < NEAR_HZ && self.secs < until);
            if covered || cooling || self.chans.len() >= MAX_CHANS {
                continue;
            }
            let mut rx = Sonde::new(self.rate);
            rx.nco.set_freq(f, self.rate);
            rx.imet4.freq_hz = self.base_hz.map(|b| b + f);
            rx.rs92.nav = self.nav.clone();
            self.chans.push(Chan { offset: f, rx, opened: self.secs, last_good: None, frames: 0 });
        }
    }

    pub(crate) fn process(&mut self, iq: &[Complex32]) -> Vec<Telemetry> {
        self.secs += iq.len() as f64 / self.rate;
        if let Some(frame) = self.spec.push(iq) {
            let found = carriers(&frame, self.rate);
            self.open(&found);
        }
        let mut out = Vec::new();
        let now = self.secs;
        for c in &mut self.chans {
            let got = c.rx.process(iq);
            if !got.is_empty() {
                (c.last_good, c.frames) = (Some(now), c.frames + got.len() as u32);
                self.cool.retain(|&(o, _, _)| (o - c.offset).abs() >= NEAR_HZ);
            }
            out.extend(got);
        }
        let (keep, closed): (Vec<Chan>, Vec<Chan>) = std::mem::take(&mut self.chans).into_iter().partition(|c| now - c.last_good.unwrap_or(c.opened) < CLOSE_S);
        self.chans = keep;
        for c in closed.into_iter().filter(|c| c.last_good.is_none()) {
            match self.cool.iter_mut().find(|e| (e.0 - c.offset).abs() < NEAR_HZ) {
                Some(e) => (e.1, e.2) = (now + e.2, (e.2 * 2.0).min(COOL_S.1)),
                None => self.cool.push((c.offset, now + COOL_S.0, COOL_S.0 * 2.0)),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_carriers_off_the_centre_spike() {
        let (n, rate) = (4096, 2_048_000.0);
        let bin = rate / n as f64;
        let mut f = vec![-80.0f32; n];
        let mut put = |hz: f64, db: f32, width_hz: f64| {
            let c = (hz / bin) as isize + (n / 2) as isize;
            let w = (width_hz / bin / 2.0) as isize;
            for i in c - w..=c + w {
                f[i as usize] = db;
            }
        };
        put(-300_000.0, -50.0, 10_000.0); // a sonde
        put(150_000.0, -65.0, 10_000.0); // a weaker one, still 15 dB up
        put(0.0, -30.0, 500.0); // the centre spike
        put(500_000.0, -75.0, 10_000.0); // only 5 dB up
        put(900_000.0, -40.0, 10_000.0); // out at the filter edge
        let got = carriers(&f, rate);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!((got[0] + 300_000.0).abs() < 600.0 && (got[1] - 150_000.0).abs() < 600.0, "{got:?}");
    }
}
