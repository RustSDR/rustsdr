//! HackRF USB protocol. Request numbers, payload layouts and the baseband-filter table follow
//! libhackrf (BSD-3-Clause, Copyright (c) 2012-2026 Great Scott Gadgets, Jared Boone, Benjamin Vernoux).
//! Firmware sweep: request layout ported from libhackrf `hackrf_init_sweep` (BSD-3-Clause, as above);
//! block header and stepping from hackrf-tools `hackrf_sweep.c` and firmware `usb_api_sweep.c`
//! (GPL-2.0-or-later, © Great Scott Gadgets, Dominic Spill, Mike Walters).
//! Transmit: request numbers, the TX gain limit, transceiver mode TRANSMIT, the TX endpoint and the
//! underrun limit from libhackrf (BSD-3-Clause, as above).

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
const SET_TXVGA_GAIN: u8 = 21;
const ANTENNA_ENABLE: u8 = 23;
const INIT_SWEEP: u8 = 26;
const SET_TX_UNDERRUN_LIMIT: u8 = 42;

pub const MODE_OFF: u16 = 0;
pub const MODE_RECEIVE: u16 = 1;
pub const MODE_TRANSMIT: u16 = 2;
pub const MODE_RX_SWEEP: u16 = 5;

/// Bulk OUT endpoint for transmit samples.
pub const TX_ENDPOINT: u8 = 0x02;
/// Highest TX VGA gain, dB.
pub const TX_GAIN_MAX: u32 = 47;

/// A sweep block: `0x7F 0x7F`, the step's frequency (u64 LE, Hz, without the offset), then 8-bit I/Q.
pub const SWEEP_BLOCK: usize = 16_384;
const SWEEP_HEADER: usize = 10;
/// Samples in one sweep block.
pub const SWEEP_SAMPLES: usize = (SWEEP_BLOCK - SWEEP_HEADER) / 2;

/// One firmware sweep range in the form `hackrf_init_sweep` takes. The firmware tunes
/// `start_mhz·1e6 + k·step + offset` while `start_mhz·1e6 + k·step < stop_mhz·1e6`, captures
/// `blocks` blocks at each (with two thrown away after every retune), then starts over.
#[derive(Debug, Clone, PartialEq)]
pub struct Sweep {
    pub start_mhz: u16,
    pub stop_mhz: u16,
    pub step: u32,
    pub offset: u32,
    pub blocks: u32,
}

impl Sweep {
    /// Centres `first_hz + k * step_hz` for `k in 0..hops`, rounded to whole hertz. The range
    /// stops above the last centre, so a step below 1 MHz may run a few extra steps.
    pub fn new(first_hz: f64, step_hz: f64, hops: usize, blocks: usize) -> Result<Self> {
        let (first, step) = (first_hz.round() as u64, step_hz.round() as u64);
        let last = first + step * hops.saturating_sub(1) as u64;
        check_frequency(first as f64)?;
        check_frequency(last as f64)?;
        if !(1..=u32::MAX as u64).contains(&step) || !(1..=(u32::MAX as usize / SWEEP_BLOCK)).contains(&blocks) {
            return Err(format!("a HackRF sweep cannot step {step} Hz with {blocks} blocks a step"));
        }
        let start = first / 1_000_000;
        let offset = (first - start * 1_000_000) as u32;
        let stop = (last - offset as u64) / 1_000_000 + 1;
        Ok(Sweep { start_mhz: start as u16, stop_mhz: stop as u16, step: step as u32, offset, blocks: blocks as u32 })
    }

    /// The `INIT_SWEEP` request as libhackrf sends it: (value, index, data). Linear style.
    pub fn request(&self) -> (u16, u16, Vec<u8>) {
        let bytes = self.blocks * SWEEP_BLOCK as u32;
        let mut d = self.step.to_le_bytes().to_vec();
        d.extend_from_slice(&self.offset.to_le_bytes());
        d.push(0); // LINEAR
        d.extend_from_slice(&self.start_mhz.to_le_bytes());
        d.extend_from_slice(&self.stop_mhz.to_le_bytes());
        ((bytes & 0xFFFF) as u16, (bytes >> 16) as u16, d)
    }
}

/// A sweep block's tuned centre (header frequency + `offset`) and its I/Q bytes; `None` if the
/// block has no sweep header.
pub fn sweep_block(block: &[u8], offset: u32) -> Option<(u64, &[u8])> {
    let (head, iq) = block.split_at_checked(SWEEP_HEADER)?;
    (head[..2] == [0x7F, 0x7F]).then(|| (u64::from_le_bytes(head[2..].try_into().unwrap()) + offset as u64, iq))
}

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
    /// Baseband filter asked for, Hz; `None` follows the rate.
    pub bandwidth: Option<f64>,
}

impl<U: Control> HackRf<U> {
    pub async fn open(mut usb: U) -> Result<Self> {
        let board = *usb.control_in(BOARD_ID_READ, 0, 0, 1).await?.first().ok_or("no board id")?;
        let v = usb.control_in(VERSION_STRING_READ, 0, 0, 255).await?;
        let version = String::from_utf8_lossy(&v).trim_end_matches('\0').to_string();
        let mut h = HackRf { usb, board, version, rate: 0.0, freq: 0.0, bandwidth: None };
        h.set_mode(MODE_OFF).await?;
        Ok(h)
    }

    pub async fn set_mode(&mut self, mode: u16) -> Result<()> {
        self.usb.control_out(SET_TRANSCEIVER_MODE, mode, 0, &[]).await
    }

    /// Sets the rate, and the anti-alias filter to the widest bandwidth ≤ 75 % of it unless one
    /// was chosen.
    pub async fn set_sample_rate(&mut self, rate: f64) -> Result<()> {
        let real = actual_rate(rate)?;
        let (freq, div) = rate_params(rate);
        let mut payload = freq.to_le_bytes().to_vec();
        payload.extend_from_slice(&div.to_le_bytes());
        self.usb.control_out(SAMPLE_RATE_SET, 0, 0, &payload).await?;
        self.rate = real;
        self.set_bandwidth(self.bandwidth).await
    }

    /// The baseband filter: the widest one not above `bw` Hz (`None`: 75 % of the rate).
    pub async fn set_bandwidth(&mut self, bw: Option<f64>) -> Result<()> {
        self.bandwidth = bw;
        let bw = filter_for(bw.unwrap_or(0.75 * self.rate) as u32);
        self.usb.control_out(BASEBAND_FILTER_BANDWIDTH_SET, (bw & 0xFFFF) as u16, (bw >> 16) as u16, &[]).await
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

    /// Transmit VGA gain 0–47 dB in 1 dB steps.
    pub async fn set_txvga_gain(&mut self, db: u32) -> Result<()> {
        if db > TX_GAIN_MAX {
            return Err(format!("the HackRF's transmit gain is 0–{TX_GAIN_MAX} dB, not {db}"));
        }
        self.gain(SET_TXVGA_GAIN, db).await
    }

    /// The firmware turns transmit off by itself once this many bytes are missing (the host
    /// crashed or hung). Firmware older than USB API 0x0106 does not know it.
    pub async fn set_tx_underrun_limit(&mut self, bytes: u32) -> Result<()> {
        self.usb.control_out(SET_TX_UNDERRUN_LIMIT, (bytes & 0xFFFF) as u16, (bytes >> 16) as u16, &[]).await
    }

    async fn gain(&mut self, req: u8, v: u32) -> Result<()> {
        match self.usb.control_in(req, 0, v as u16, 1).await?.first() {
            Some(ok) if *ok != 0 => Ok(()),
            _ => Err(format!("the HackRF rejected gain {v} dB")),
        }
    }

    /// Sets up a firmware sweep and starts it (transceiver mode RX_SWEEP).
    pub async fn start_sweep(&mut self, sweep: &Sweep) -> Result<()> {
        let (value, index, data) = sweep.request();
        self.set_mode(MODE_OFF).await?;
        self.usb.control_out(INIT_SWEEP, value, index, &data).await?;
        self.set_mode(MODE_RX_SWEEP).await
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

    /// Records control OUT requests in `.0` and control IN requests (request, index) in `.1`.
    #[derive(Default)]
    pub struct Fake(pub Vec<(u8, u16, u16, Vec<u8>)>, pub Vec<(u8, u16)>);

    impl Control for Fake {
        async fn control_in(&mut self, req: u8, _v: u16, i: u16, _len: u16) -> Result<Vec<u8>> {
            self.1.push((req, i));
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
        // A chosen filter stays through rate changes.
        pollster::block_on(h.set_bandwidth(Some(2.6e6))).unwrap();
        pollster::block_on(h.set_sample_rate(20e6)).unwrap();
        assert_eq!(h.usb.0.last(), Some(&(BASEBAND_FILTER_BANDWIDTH_SET, 0x25A0, 0x0026, vec![]))); // 2.5 MHz
    }

    /// Laid out byte for byte as `hackrf_init_sweep` packs hackrf_sweep's defaults for 2400–2500
    /// MHz (20 MHz steps, 7.5 MHz offset), here in linear style.
    #[test]
    fn sweep_request_matches_libhackrf() {
        let s = Sweep { start_mhz: 2400, stop_mhz: 2500, step: 20_000_000, offset: 7_500_000, blocks: 1 };
        let data = vec![0x00, 0x2D, 0x31, 0x01, 0xE0, 0x70, 0x72, 0x00, 0, 0x60, 0x09, 0xC4, 0x09];
        assert_eq!(s.request(), (0x4000, 0, data));
        // num_bytes goes in value (low half) and index (high half): 5 blocks = 81 920 bytes.
        let five = Sweep { blocks: 5, ..s.clone() }.request();
        assert_eq!((five.0, five.1), (0x4000, 1));
        let mut h = pollster::block_on(HackRf::open(Fake::default())).unwrap();
        h.usb.0.clear();
        pollster::block_on(h.start_sweep(&s)).unwrap();
        assert_eq!(h.usb.0.iter().map(|w| (w.0, w.1)).collect::<Vec<_>>(), [(SET_TRANSCEIVER_MODE, 0), (INIT_SWEEP, 0x4000), (SET_TRANSCEIVER_MODE, 5)]);
    }

    /// Centres to the firmware's terms: whole MHz to start from, the rest as the offset, and a stop
    /// that the firmware's `freq + step >= stop` ends on right after the last centre.
    #[test]
    fn sweep_from_centres() {
        let s = Sweep::new(2407.5e6, 20e6, 5, 2).unwrap();
        assert_eq!(s, Sweep { start_mhz: 2407, stop_mhz: 2488, step: 20_000_000, offset: 500_000, blocks: 2 });
        // The firmware's steps: header frequency + offset, until the next one reaches the stop.
        let mut tags = vec![s.start_mhz as u64 * 1_000_000];
        while tags.last().unwrap() + (s.step as u64) < s.stop_mhz as u64 * 1_000_000 {
            tags.push(tags.last().unwrap() + s.step as u64);
        }
        let centres: Vec<u64> = tags.iter().map(|t| t + s.offset as u64).collect();
        assert_eq!(centres, [2_407_500_000, 2_427_500_000, 2_447_500_000, 2_467_500_000, 2_487_500_000]);
        // Fractional hertz round; a range off the radio or an empty step is refused.
        assert_eq!(Sweep::new(100_000_000.4, 1_999_999.6, 3, 1).unwrap().step, 2_000_000);
        assert!(Sweep::new(5990e6, 20e6, 2, 1).is_err());
        assert!(Sweep::new(100e6, 0.2, 2, 1).is_err());
        assert!(Sweep::new(100e6, 1e6, 2, 0).is_err());
    }

    #[test]
    fn sweep_block_header() {
        let mut block = vec![0u8; SWEEP_BLOCK];
        block[..10].copy_from_slice(&[0x7F, 0x7F, 0x00, 0x18, 0x0D, 0x8F, 0, 0, 0, 0]); // 2400 000 000 Hz
        block[10] = 0x81;
        let (hz, iq) = sweep_block(&block, 7_500_000).unwrap();
        assert_eq!((hz, iq.len(), iq[0]), (2_407_500_000, SWEEP_SAMPLES * 2, 0x81));
        block[1] = 0x7E;
        assert!(sweep_block(&block, 0).is_none());
        assert!(sweep_block(&block[..5], 0).is_none());
    }
}
