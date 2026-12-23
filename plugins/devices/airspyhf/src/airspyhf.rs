//! Airspy HF+ (Dual port, Discovery) USB protocol. Request numbers, payload layouts, the tuning rule
//! (kHz LO with a 5 kHz IF shift at zero-IF rates, the firmware's frequency delta, the fine shift done
//! on the samples), the filter gain, the flash calibration block and the (Q, I) sample order follow
//! libairspyhf `airspyhf.c` and `airspyhf_commands.h` (BSD-3-Clause, Copyright (c) 2013-2023
//! Youssef Touil, (c) 2013-2017 Ian Gilmour, (c) 2013-2017 Benjamin Vernoux, (c) 2013 Michael
//! Ossmann, (c) 2012 Jared Boone). Its IQ balancer (`iqbalancer.c`) is not ported: the app's own
//! IQ balance correction does that job.

use sdr_core::Complex32;
use sdr_usb::Control;

pub type Result<T> = std::result::Result<T, String>;

const RECEIVER_MODE: u8 = 1;
const SET_FREQ: u8 = 2;
const GET_SAMPLERATES: u8 = 3;
const SET_SAMPLERATE: u8 = 4;
const CONFIG_READ: u8 = 5;
const GET_VERSION_STRING: u8 = 9;
const SET_AGC: u8 = 10;
const SET_ATT: u8 = 12;
const SET_LNA: u8 = 13;
const GET_SAMPLERATE_ARCHITECTURES: u8 = 14;
const GET_FILTER_GAIN: u8 = 15;
const GET_FREQ_DELTA: u8 = 16;
const SET_VCTCXO_CALIBRATION: u8 = 17;
const SET_FRONTEND_OPTIONS: u8 = 18;
const GET_ATT_STEPS: u8 = 19;
const SET_BIAS_TEE: u8 = 22;

pub const MODE_OFF: u16 = 0;
pub const MODE_ON: u16 = 1;

const CALIBRATION_MAGIC: u32 = 0xA5CA_71B0;
/// The LO sits this far above the wanted frequency at zero-IF rates, away from its own DC.
const IF_SHIFT: f64 = 5000.0;
/// Lowest LO, kHz: zero-IF and low-IF rates.
const MIN_ZERO_IF_LO: u32 = 180;
const MIN_LOW_IF_LO: u32 = 84;

/// HF and VHF inputs, Hz.
pub const RANGES: [(f64, f64); 2] = [(9e3, 31e6), (60e6, 260e6)];

pub fn check_frequency(hz: f64) -> Result<()> {
    if !RANGES.iter().any(|&(lo, hi)| (lo..=hi).contains(&hz)) {
        return Err(format!("{:.3} MHz is outside the Airspy HF+'s 0.009–31 and 60–260 MHz", hz / 1e6));
    }
    Ok(())
}

/// The LO in kHz and the shift left for the samples (Hz) for a wanted frequency, as
/// `airspyhf_set_freq_double` (the delta from the firmware comes on top of the shift).
pub fn tuning(hz: f64, ppb: i32, low_if: bool) -> (u32, f64) {
    let if_shift = if low_if { 0.0 } else { IF_SHIFT };
    let adjusted = hz * (1e9 + ppb as f64) * 1e-9;
    let min = if low_if { MIN_LOW_IF_LO } else { MIN_ZERO_IF_LO };
    let khz = (((adjusted + if_shift) * 1e-3).round() as u32).max(min);
    (khz, adjusted - khz as f64 * 1e3)
}

/// `GET_FREQ_DELTA`'s 4 bytes: a signed 24-bit kHz value (bytes 1–3) scaled down by 2^byte 0, in Hz.
pub fn freq_delta(b: &[u8]) -> Option<f64> {
    let b: &[u8; 4] = b.get(..4)?.try_into().ok()?;
    let v = ((b[3] as i8 as i32) << 16) | ((b[2] as i32) << 8) | b[1] as i32;
    Some(v as f64 * 1e3 / (1u64 << b[0].min(63)) as f64)
}

pub struct AirspyHf<U> {
    usb: U,
    pub version: String,
    pub rates: Vec<f64>,
    /// Per rate: low IF (no IF shift, no IQ balance needed) or zero IF.
    low_if: Vec<bool>,
    /// Attenuator steps, dB, in the firmware's order (index sent).
    pub att_steps: Vec<f64>,
    pub rate: f64,
    pub freq: f64,
    ppb: i32,
    lo_khz: u32,
    delta: f64,
    /// What the samples still need to move by, Hz.
    pub shift: f64,
    /// Scale from the firmware's filter gain.
    pub gain: f32,
}

impl<U: Control> AirspyHf<U> {
    /// Reads rates, their IF kind, attenuator steps and the flash calibration (applied as libairspyhf does).
    pub async fn open(mut usb: U) -> Result<Self> {
        let v = usb.control_in(GET_VERSION_STRING, 0, 0, 63).await?;
        let version = String::from_utf8_lossy(&v).trim_end_matches('\0').trim().to_string();
        let (rates, low_if) = match list_u32(&mut usb, GET_SAMPLERATES).await.filter(|r| (1..=100).contains(&r.len())) {
            Some(r) => {
                let n = r.len() as u16;
                let arch = usb.control_in(GET_SAMPLERATE_ARCHITECTURES, 0, n, n).await.unwrap_or_default();
                let low: Vec<bool> = (0..r.len()).map(|i| arch.get(i).is_some_and(|a| *a != 0)).collect();
                (r.into_iter().map(f64::from).collect(), low)
            }
            None => (vec![768e3], vec![false]),
        };
        let att_steps = match list_u32(&mut usb, GET_ATT_STEPS).await.filter(|s| !s.is_empty()) {
            Some(s) => s.into_iter().map(|b| f32::from_bits(b) as f64).collect(),
            // The HF+ Discovery's: 0–48 dB in 6 dB steps.
            None => (0..9).map(|i| i as f64 * 6.0).collect(),
        };
        let mut h = AirspyHf { usb, version, rate: rates[0], rates, low_if, att_steps, freq: 0.0, ppb: 0, lo_khz: 0, delta: 0.0, shift: 0.0, gain: 1.0 };
        if let Some(c) = h.usb.control_in(CONFIG_READ, 0, 0, 256).await.ok().and_then(|d| calibration(&d)) {
            h.ppb = c.0;
            h.usb.control_out(SET_VCTCXO_CALIBRATION, c.1, 0, &[]).await?;
            h.usb.control_out(SET_FRONTEND_OPTIONS, (c.2 & 0xffff) as u16, (c.2 >> 16) as u16, &[]).await?;
        }
        h.set_mode(MODE_OFF).await?;
        Ok(h)
    }

    pub async fn set_mode(&mut self, mode: u16) -> Result<()> {
        self.usb.control_out(RECEIVER_MODE, mode, 0, &[]).await
    }

    fn index(&self, rate: f64) -> Result<usize> {
        let list = || self.rates.iter().map(|r| format!("{}", r / 1e3)).collect::<Vec<_>>().join(", ");
        self.rates.iter().position(|r| (r - rate).abs() < 1.0).ok_or_else(|| format!("this Airspy HF+ runs at {} kS/s", list()))
    }

    pub fn check_rate(&self, rate: f64) -> Result<()> {
        self.index(rate).map(drop)
    }

    fn low_if(&self) -> bool {
        self.index(self.rate).is_ok_and(|i| self.low_if[i])
    }

    pub async fn set_sample_rate(&mut self, rate: f64) -> Result<()> {
        let i = self.index(rate)?;
        self.rate = self.rates[i];
        // A zero-IF rate needs the LO at 180 kHz or more before it is set.
        if !self.low_if[i] && self.lo_khz < MIN_ZERO_IF_LO {
            self.send_lo(MIN_ZERO_IF_LO).await?;
        }
        self.usb.control_out(SET_SAMPLERATE, 0, i as u16, &[]).await?;
        self.gain = match self.usb.control_in(GET_FILTER_GAIN, 0, 0, 1).await.ok().as_deref() {
            Some([g]) => 10f32.powf(*g as f32 * -0.05),
            _ => 1.0,
        };
        if self.freq > 0.0 {
            self.set_frequency(self.freq).await?;
        }
        Ok(())
    }

    async fn send_lo(&mut self, khz: u32) -> Result<()> {
        self.usb.control_out(SET_FREQ, 0, 0, &khz.to_be_bytes()).await?;
        self.lo_khz = khz;
        Ok(())
    }

    pub async fn set_frequency(&mut self, hz: f64) -> Result<()> {
        check_frequency(hz)?;
        let (khz, shift) = tuning(hz, self.ppb, self.low_if());
        if khz != self.lo_khz {
            self.send_lo(khz).await?;
            if let Some(d) = self.usb.control_in(GET_FREQ_DELTA, 0, 0, 4).await.ok().and_then(|b| freq_delta(&b)) {
                self.delta = d;
            }
        }
        self.freq = hz;
        self.shift = shift + self.delta;
        Ok(())
    }

    /// The HF AGC.
    pub async fn set_agc(&mut self, on: bool) -> Result<()> {
        self.usb.control_out(SET_AGC, on as u16, 0, &[]).await
    }

    /// The first attenuator step at or above `db` (the largest if none), as `airspyhf_set_att`.
    pub async fn set_attenuation(&mut self, db: f64) -> Result<f64> {
        let i = self.att_steps.iter().position(|s| *s >= db - 0.01).unwrap_or(self.att_steps.len() - 1);
        self.usb.control_out(SET_ATT, i as u16, 0, &[]).await?;
        Ok(self.att_steps[i])
    }

    /// The HF LNA (the preamp in front of the HF input).
    pub async fn set_lna(&mut self, on: bool) -> Result<()> {
        self.usb.control_out(SET_LNA, on as u16, 0, &[]).await
    }

    pub async fn set_bias_tee(&mut self, on: bool) -> Result<()> {
        self.usb.control_out(SET_BIAS_TEE, on as u16, 0, &[]).await
    }

    pub async fn close(&mut self) -> Result<()> {
        self.set_mode(MODE_OFF).await?;
        self.set_bias_tee(false).await
    }
}

/// A list request: the count first (index 0, 4 bytes), then that many u32 LE values.
async fn list_u32<U: Control>(usb: &mut U, req: u8) -> Option<Vec<u32>> {
    let n = u32::from_le_bytes(usb.control_in(req, 0, 0, 4).await.ok()?.get(..4)?.try_into().ok()?);
    if !(1..=100).contains(&n) {
        return None;
    }
    let d = usb.control_in(req, 0, n as u16, n as u16 * 4).await.ok()?;
    let v: Vec<u32> = d.as_chunks::<4>().0.iter().take(n as usize).map(|b| u32::from_le_bytes(*b)).collect();
    (v.len() == n as usize).then_some(v)
}

/// The flash block: magic, then calibration in ppb, VCTCXO setting and front-end options (LE).
pub fn calibration(d: &[u8]) -> Option<(i32, u16, u32)> {
    let w = |i: usize| Some(u32::from_le_bytes(d.get(i * 4..i * 4 + 4)?.try_into().ok()?));
    (w(0)? == CALIBRATION_MAGIC).then_some((w(1)? as i32, w(2)? as u16, w(3)?))
}

/// Samples as int16 LE (Q, I) pairs: scaled, then moved by the fine shift left after tuning.
pub struct Converter {
    rest: Vec<u8>,
    phase: f64,
}

impl Converter {
    pub fn new() -> Self {
        Self { rest: Vec::new(), phase: 0.0 }
    }

    /// `shift` and `rate` in Hz; `gain` scales full scale to 1.
    pub fn push(&mut self, bytes: &[u8], gain: f32, shift: f64, rate: f64, out: &mut Vec<Complex32>) {
        let mut data = std::mem::take(&mut self.rest);
        data.extend_from_slice(bytes);
        let (pairs, rest) = data.as_chunks::<4>();
        let scale = gain / 32768.0;
        let step = -2.0 * std::f64::consts::PI * shift / rate;
        for p in pairs {
            let (q, i) = (i16::from_le_bytes([p[0], p[1]]), i16::from_le_bytes([p[2], p[3]]));
            let s = Complex32::new(i as f32 * scale, q as f32 * scale);
            if shift == 0.0 {
                out.push(s);
                continue;
            }
            self.phase = (self.phase + step) % std::f64::consts::TAU;
            out.push(s * Complex32::from_polar(1.0, self.phase as f32));
        }
        self.rest = rest.to_vec();
    }
}

impl Default for Converter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Answers like an HF+ Discovery with two rates (one zero-IF, one low-IF) and records every request.
    #[derive(Default)]
    pub struct Fake(pub Vec<(u8, u16, u16, Vec<u8>)>);

    impl Control for Fake {
        async fn control_in(&mut self, req: u8, v: u16, i: u16, len: u16) -> Result<Vec<u8>> {
            self.0.push((req, v, i, vec![]));
            Ok(match (req, i) {
                (GET_VERSION_STRING, _) => b"R3.0.7-CD\0".to_vec(),
                (GET_SAMPLERATES, 0) | (GET_ATT_STEPS, 0) => 2u32.to_le_bytes().to_vec(),
                (GET_SAMPLERATES, _) => [768_000u32.to_le_bytes(), 192_000u32.to_le_bytes()].concat(),
                (GET_SAMPLERATE_ARCHITECTURES, _) => vec![0, 1],
                (GET_ATT_STEPS, _) => [0f32.to_bits().to_le_bytes(), 6f32.to_bits().to_le_bytes()].concat(),
                (CONFIG_READ, _) => [CALIBRATION_MAGIC.to_le_bytes(), 1500i32.to_le_bytes(), 0x1234u32.to_le_bytes(), 0x0002_0001u32.to_le_bytes()].concat(),
                (GET_FILTER_GAIN, _) => vec![6],
                // 1.5 kHz: 3 (kHz) / 2^1.
                (GET_FREQ_DELTA, _) => vec![1, 3, 0, 0],
                _ => vec![0; len as usize],
            })
        }
        async fn control_out(&mut self, req: u8, v: u16, i: u16, data: &[u8]) -> Result<()> {
            self.0.push((req, v, i, data.to_vec()));
            Ok(())
        }
    }

    impl<U> AirspyHf<U> {
        pub fn usb_mut(&mut self) -> &mut U {
            &mut self.usb
        }
    }

    #[test]
    fn tuning_rule() {
        // Zero IF: the LO 5 kHz up, rounded to kHz; the samples move the rest.
        assert_eq!(tuning(7_074_000.0, 0, false), (7079, -5000.0));
        assert_eq!(tuning(7_074_400.0, 0, false), (7079, -4600.0));
        // Low IF: no shift. Below the lowest LO the LO stays there.
        assert_eq!(tuning(198_000.0, 0, true), (198, 0.0));
        assert_eq!(tuning(10_000.0, 0, true), (84, -74_000.0));
        assert_eq!(tuning(10_000.0, 0, false), (180, -170_000.0));
        // +1000 ppb: 10 MHz reads as 10.00001 MHz.
        let (khz, shift) = tuning(10e6, 1000, true);
        assert_eq!(khz, 10_000);
        assert!((shift - 10.0).abs() < 1e-6);
        assert_eq!(freq_delta(&[1, 3, 0, 0]), Some(1500.0));
        assert_eq!(freq_delta(&[0, 0xFF, 0xFF, 0xFF]), Some(-1000.0)); // −1 kHz
        assert_eq!(freq_delta(&[0, 0]), None);
        assert_eq!(calibration(&[0; 16]), None);
    }

    /// Requests as libairspyhf sends them: calibration from flash at open, the LO as u32 big-endian
    /// kHz, the rate by index, attenuator by index.
    #[test]
    fn requests_match_libairspyhf() {
        let mut h = pollster::block_on(AirspyHf::open(Fake::default())).unwrap();
        assert_eq!((h.rates.clone(), h.att_steps.clone(), h.ppb), (vec![768e3, 192e3], vec![0.0, 6.0], 1500));
        assert!(h.usb.0.contains(&(SET_VCTCXO_CALIBRATION, 0x1234, 0, vec![])));
        assert!(h.usb.0.contains(&(SET_FRONTEND_OPTIONS, 1, 2, vec![])));
        h.usb.0.clear();
        pollster::block_on(h.set_sample_rate(768e3)).unwrap();
        // Zero IF with the LO unset: 180 kHz first, then the rate, then the filter gain.
        assert_eq!(h.usb.0[..3], [(SET_FREQ, 0, 0, vec![0, 0, 0, 180]), (SET_SAMPLERATE, 0, 0, vec![]), (GET_FILTER_GAIN, 0, 0, vec![])]);
        assert!((h.gain - 10f32.powf(-0.3)).abs() < 1e-6);
        pollster::block_on(h.set_frequency(7_074_000.0)).unwrap();
        // 7 074 000 Hz · (1 + 1.5e-6) + 5 kHz = 7079.01 kHz → 7079 = 0x1BA7.
        assert_eq!(h.usb.0[3], (SET_FREQ, 0, 0, vec![0, 0, 0x1B, 0xA7]));
        assert!((h.shift - (7_074_000.0 * 1.0000015 - 7_079_000.0 + 1500.0)).abs() < 1e-6, "{}", h.shift);
        // The same kHz again: no request.
        let n = h.usb.0.len();
        pollster::block_on(h.set_frequency(7_074_001.0)).unwrap();
        assert_eq!(h.usb.0.len(), n);
        assert_eq!(pollster::block_on(h.set_attenuation(3.0)).unwrap(), 6.0);
        assert_eq!(h.usb.0.last(), Some(&(SET_ATT, 1, 0, vec![])));
        assert!(pollster::block_on(h.set_sample_rate(912e3)).unwrap_err().contains("768, 192"));
        assert!(pollster::block_on(h.set_frequency(40e6)).is_err());
    }

    /// (Q, I) order, scaling by the filter gain, and the fine shift moving a tone to 0 Hz.
    #[test]
    fn samples_and_fine_shift() {
        let bytes: Vec<u8> = [(-16384i16, 8192i16), (32767, -32768)].iter().flat_map(|(q, i)| [q.to_le_bytes(), i.to_le_bytes()].concat()).collect();
        let mut out = Vec::new();
        let mut c = Converter::new();
        c.push(&bytes[..5], 1.0, 0.0, 1.0, &mut out);
        c.push(&bytes[5..], 1.0, 0.0, 1.0, &mut out);
        assert_eq!(out, [Complex32::new(0.25, -0.5), Complex32::new(-1.0, 32767.0 / 32768.0)]);
        // A tone at −5 kHz (where the shifted LO puts the wanted signal) ends up at DC.
        let (rate, f) = (768e3, -5000.0);
        let tone: Vec<u8> = (1..=2000)
            .flat_map(|n| {
                let p = 2.0 * std::f64::consts::PI * f * n as f64 / rate;
                [((p.sin() * 10000.0) as i16).to_le_bytes(), ((p.cos() * 10000.0) as i16).to_le_bytes()].concat()
            })
            .collect();
        out.clear();
        Converter::new().push(&tone, 2.0, f, rate, &mut out);
        let mean = out.iter().sum::<Complex32>() / out.len() as f32;
        assert!((mean.re - 20000.0 / 32768.0).abs() < 1e-3 && mean.im.abs() < 1e-3, "{mean}");
    }
}
