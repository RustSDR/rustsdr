//! HackRF USB protocol. Request numbers, payload layouts and the baseband-filter table follow
//! libhackrf (BSD-3-Clause, Copyright (c) 2012-2026 Great Scott Gadgets, Jared Boone, Benjamin Vernoux).

use sdr_usb::Control;

pub type Result<T> = std::result::Result<T, String>;

const SET_TRANSCEIVER_MODE: u8 = 1;
const SAMPLE_RATE_SET: u8 = 6;
const BASEBAND_FILTER_BANDWIDTH_SET: u8 = 7;
const BOARD_ID_READ: u8 = 14;
const VERSION_STRING_READ: u8 = 15;
const SET_FREQ: u8 = 16;
const AMP_ENABLE: u8 = 17;
const SET_LNA_GAIN: u8 = 19;
const SET_VGA_GAIN: u8 = 20;
const ANTENNA_ENABLE: u8 = 23;

pub const MODE_OFF: u16 = 0;
pub const MODE_RECEIVE: u16 = 1;

/// MAX2837 baseband filter bandwidths (Hz).
const FILTERS: [u32; 16] = [
    1_750_000, 2_500_000, 3_500_000, 5_000_000, 5_500_000, 6_000_000, 7_000_000, 8_000_000, 9_000_000, 10_000_000, 12_000_000, 14_000_000, 15_000_000,
    20_000_000, 24_000_000, 28_000_000,
];

/// Widest filter not above `bw` (the smallest one if all are wider).
pub fn filter_for(bw: u32) -> u32 {
    FILTERS.iter().rev().copied().find(|f| *f <= bw).unwrap_or(FILTERS[0])
}

/// Sample-rate request: (frequency, divider) so that frequency / divider ≈ rate, with an
/// integer frequency. Integer rates use divider 1; fractional rates find the smallest divider ≤ 31
/// that makes rate·divider (nearly) whole.
pub fn rate_params(rate: f64) -> (u32, u32) {
    let d = (1..32).find(|d| ((rate * *d as f64) - (rate * *d as f64).round()).abs() < 1e-3).unwrap_or(1);
    ((rate * d as f64).round() as u32, d)
}

/// The rate the HackRF runs at when `rate` is asked for, or why it cannot.
pub fn actual_rate(rate: f64) -> Result<f64> {
    if !(2e6..=20e6).contains(&rate) {
        return Err(format!("{:.3} MS/s is outside the HackRF's 2–20 MS/s", rate / 1e6));
    }
    let (freq, div) = rate_params(rate);
    Ok(freq as f64 / div as f64)
}

/// Where the HackRF tunes, Hz.
pub const RANGE: (f64, f64) = (1e6, 6e9);

pub fn check_frequency(hz: f64) -> Result<()> {
    if !(RANGE.0..=RANGE.1).contains(&hz) {
        return Err(format!("{:.3} MHz is outside the HackRF's 1 MHz – 6 GHz", hz / 1e6));
    }
    Ok(())
}

pub fn board_name(id: u8) -> &'static str {
    match id {
        0 => "Jellybean",
        1 => "Jawbreaker",
        2 | 4 => "HackRF One",
        3 => "rad1o",
        5 => "HackRF Pro",
        _ => "HackRF",
    }
}

pub struct HackRf<U> {
    usb: U,
    pub board: u8,
    pub version: String,
    pub rate: f64,
    pub freq: f64,
}

impl<U: Control> HackRf<U> {
    pub async fn open(mut usb: U) -> Result<Self> {
        let board = *usb.control_in(BOARD_ID_READ, 0, 0, 1).await?.first().ok_or("no board id")?;
        let v = usb.control_in(VERSION_STRING_READ, 0, 0, 255).await?;
        let version = String::from_utf8_lossy(&v).trim_end_matches('\0').to_string();
        let mut h = HackRf { usb, board, version, rate: 0.0, freq: 0.0 };
        h.set_mode(MODE_OFF).await?;
        Ok(h)
    }

    pub async fn set_mode(&mut self, mode: u16) -> Result<()> {
        self.usb.control_out(SET_TRANSCEIVER_MODE, mode, 0, &[]).await
    }

    /// Sets the rate and the anti-alias filter to the widest bandwidth ≤ 75 % of it.
    pub async fn set_sample_rate(&mut self, rate: f64) -> Result<()> {
        let real = actual_rate(rate)?;
        let (freq, div) = rate_params(rate);
        let mut payload = freq.to_le_bytes().to_vec();
        payload.extend_from_slice(&div.to_le_bytes());
        self.usb.control_out(SAMPLE_RATE_SET, 0, 0, &payload).await?;
        let bw = filter_for((0.75 * rate) as u32);
        self.usb.control_out(BASEBAND_FILTER_BANDWIDTH_SET, (bw & 0xFFFF) as u16, (bw >> 16) as u16, &[]).await?;
        self.rate = real;
        Ok(())
    }

    pub async fn set_frequency(&mut self, hz: f64) -> Result<()> {
        check_frequency(hz)?;
        let hz_int = hz.round() as u64;
        let (mhz, rest) = ((hz_int / 1_000_000) as u32, (hz_int % 1_000_000) as u32);
        let mut payload = mhz.to_le_bytes().to_vec();
        payload.extend_from_slice(&rest.to_le_bytes());
        self.usb.control_out(SET_FREQ, 0, 0, &payload).await?;
        self.freq = hz;
        Ok(())
    }

    /// RF LNA gain 0–40 dB in 8 dB steps.
    pub async fn set_lna_gain(&mut self, db: u32) -> Result<()> {
        self.gain(SET_LNA_GAIN, db.min(40) & !7).await
    }

    /// Baseband VGA gain 0–62 dB in 2 dB steps.
    pub async fn set_vga_gain(&mut self, db: u32) -> Result<()> {
        self.gain(SET_VGA_GAIN, db.min(62) & !1).await
    }

    async fn gain(&mut self, req: u8, v: u32) -> Result<()> {
        match self.usb.control_in(req, 0, v as u16, 1).await?.first() {
            Some(ok) if *ok != 0 => Ok(()),
            _ => Err(format!("the HackRF rejected gain {v} dB")),
        }
    }

    /// The +14 dB RF amplifier.
    pub async fn set_amp(&mut self, on: bool) -> Result<()> {
        self.usb.control_out(AMP_ENABLE, on as u16, 0, &[]).await
    }

    /// Antenna port power (bias tee, 3.3 V).
    pub async fn set_antenna_power(&mut self, on: bool) -> Result<()> {
        self.usb.control_out(ANTENNA_ENABLE, on as u16, 0, &[]).await
    }

    pub async fn close(&mut self) -> Result<()> {
        self.set_mode(MODE_OFF).await?;
        self.set_antenna_power(false).await
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[derive(Default)]
    pub struct Fake(pub Vec<(u8, u16, u16, Vec<u8>)>);

    impl Control for Fake {
        async fn control_in(&mut self, req: u8, _v: u16, _i: u16, _len: u16) -> Result<Vec<u8>> {
            Ok(match req {
                BOARD_ID_READ => vec![2],
                VERSION_STRING_READ => b"2024.02.1\0".to_vec(),
                _ => vec![1],
            })
        }
        async fn control_out(&mut self, req: u8, v: u16, i: u16, data: &[u8]) -> Result<()> {
            self.0.push((req, v, i, data.to_vec()));
            Ok(())
        }
    }

    #[test]
    fn filter_table() {
        assert_eq!(filter_for(1_000_000), 1_750_000);
        assert_eq!(filter_for(1_750_000), 1_750_000);
        assert_eq!(filter_for(7_500_000), 7_000_000);
        assert_eq!(filter_for(15_000_000), 15_000_000);
        assert_eq!(filter_for(40_000_000), 28_000_000);
    }

    #[test]
    fn rate_parameters() {
        assert_eq!(rate_params(10e6), (10_000_000, 1));
        assert_eq!(rate_params(2.5e6), (2_500_000, 1));
        assert_eq!(rate_params(10e6 / 3.0), (10_000_000, 3));
    }

    impl<U> HackRf<U> {
        pub fn usb_mut(&mut self) -> &mut U {
            &mut self.usb
        }
    }

    #[test]
    fn open_tune_and_rate_payloads() {
        let mut h = pollster::block_on(HackRf::open(Fake::default())).unwrap();
        assert_eq!((board_name(h.board), h.version.as_str()), ("HackRF One", "2024.02.1"));
        pollster::block_on(h.set_frequency(433_920_000.0)).unwrap();
        pollster::block_on(h.set_sample_rate(10e6)).unwrap();
        let w = &h.usb.0;
        assert!(w.contains(&(SET_FREQ, 0, 0, vec![0xB1, 1, 0, 0, 0xC0, 0x09, 0x0E, 0])), "{w:?}"); // 433 MHz + 920 000 Hz
        assert!(w.contains(&(SAMPLE_RATE_SET, 0, 0, vec![0x80, 0x96, 0x98, 0, 1, 0, 0, 0])));
        assert!(w.contains(&(BASEBAND_FILTER_BANDWIDTH_SET, 0xCFC0, 0x006A, vec![]))); // 75 % of 10 MS/s → 7 MHz filter
        assert!(pollster::block_on(h.set_frequency(7e9)).is_err());
        assert!(pollster::block_on(h.set_sample_rate(1e6)).is_err());
    }
}
