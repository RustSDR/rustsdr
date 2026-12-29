//! RTL2832U + R82xx driver logic over an async USB control-transfer port.
//! Implemented from docs/specs/rtlsdr.md; section numbers refer to that spec. The E4000 and FC0012
//! hooks are ported from osmocom rtl-sdr `src/librtlsdr.c` (GPL-2.0-or-later, © Steve Markgraf,
//! Dimitri Stolnikov); their registers are in `e4k` and `fc0012`.
//! Async so the same code drives nusb natively (blocking wrapper) and WebUSB in the browser.

use crate::calc::{self, XTAL};
use crate::{dvbt, e4k, fc0012, fc0013, fc2580};

pub type Result<T> = std::result::Result<T, String>;

/// Vendor control transfers to the device, bRequest 0 (§2).
#[allow(async_fn_in_trait)]
pub trait Usb {
    async fn read(&mut self, value: u16, index: u16, len: u16) -> Result<Vec<u8>>;
    async fn write(&mut self, value: u16, index: u16, data: &[u8]) -> Result<()>;
}

impl<T: sdr_usb::Control> Usb for T {
    async fn read(&mut self, value: u16, index: u16, len: u16) -> Result<Vec<u8>> {
        self.control_in(0, value, index, len).await
    }
    async fn write(&mut self, value: u16, index: u16, data: &[u8]) -> Result<()> {
        self.control_out(0, value, index, data).await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tuner {
    E4000,
    Fc0012,
    Fc0013,
    Fc2580,
    R820T,
    R828D,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    Generic,
    BlogV4,
    BlogV4Lite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Band {
    None,
    Hf,
    Vhf,
    Uhf,
    /// Generic R828D input value (§8.10).
    Input(u8),
}

/// §7.2: the rate the demod runs at when `rate` is asked for, or why it cannot.
pub fn actual_rate(rate: f64) -> Result<f64> {
    if !calc::rate_allowed(rate) {
        return Err(format!(
            "{:.3} MS/s is not supported (use 0.225–0.3 or 0.9–3.2 MS/s)",
            rate / 1e6
        ));
    }
    Ok(calc::resampler_ratio(rate, XTAL).1.floor())
}

const BLOCK_USB: u16 = 1;
const BLOCK_SYS: u16 = 2;
const BLOCK_IIC: u16 = 6;

pub struct Rtl<U> {
    usb: U,
    pub tuner: Tuner,
    pub model: Model,
    i2c_addr: u8,
    /// Tuner crystal (nominal) and the user's ppm correction.
    tuner_xtal: f64,
    pub ppm: i32,
    pub rate: f64,
    pub freq: f64,
    if_hz: f64,
    bandwidth: Option<f64>,
    /// Shadow of R82xx registers 0x05..=0x1f (§8.2).
    shadow: [u8; 27],
    band: Band,
    tuner_ready: bool,
    pub direct_sampling: u8,
    pub pll_locked: bool,
}

impl<U: Usb> Rtl<U> {
    // ---------- §2 register access ----------

    async fn block_write(&mut self, block: u16, addr: u16, data: &[u8]) -> Result<()> {
        self.usb.write(addr, (block << 8) | 0x10, data).await
    }

    async fn block_read(&mut self, block: u16, addr: u16) -> Result<u8> {
        Ok(*self
            .usb
            .read(addr, block << 8, 1)
            .await?
            .first()
            .ok_or("short read")?)
    }

    async fn demod_write(&mut self, page: u16, addr: u16, data: &[u8]) -> Result<()> {
        self.usb
            .write((addr << 8) | 0x20, 0x10 | page, data)
            .await?;
        // §2.3: the demod needs a dummy read after every write.
        self.usb.read(0x0120, 0x000a, 1).await.map(drop)
    }

    /// Reads `len` demod bytes from (`page`, `addr`), big-endian as the chip stores them.
    async fn demod_read(&mut self, page: u16, addr: u16, len: u16) -> Result<Vec<u8>> {
        self.usb.read((addr << 8) | 0x20, page, len).await
    }

    /// Applies a DVB-T demod register program (`dvbt::Demod`). A field narrower than its byte span is
    /// read-modified-written so only its own bits change; a full field is a plain write.
    async fn apply_demod(&mut self, ops: &[dvbt::Demod]) -> Result<()> {
        for op in ops {
            match *op {
                dvbt::Demod::Bytes { page, addr, ref data } => {
                    self.demod_write(page as u16, addr as u16, data).await?;
                }
                dvbt::Demod::Field { page, addr, len, lsb, width, val } => {
                    let (page, addr, len) = (page as u16, addr as u16, len as usize);
                    let mask = (((1u64 << width) - 1) << lsb) as u32;
                    let field = (val << lsb) & mask;
                    let value = if lsb == 0 && width as usize == 8 * len {
                        val
                    } else {
                        let cur = self.demod_read(page, addr, len as u16).await?;
                        let cur = cur.iter().fold(0u32, |a, &b| (a << 8) | b as u32);
                        (cur & !mask) | field
                    };
                    let be: Vec<u8> = (0..len).rev().map(|i| (value >> (8 * i)) as u8).collect();
                    self.demod_write(page, addr, &be).await?;
                }
            }
        }
        Ok(())
    }

    async fn gpio_output(&mut self, n: u8) -> Result<()> {
        let d = self.block_read(BLOCK_SYS, 0x3004).await?;
        self.block_write(BLOCK_SYS, 0x3004, &[d & !(1 << n)])
            .await?;
        let e = self.block_read(BLOCK_SYS, 0x3003).await?;
        self.block_write(BLOCK_SYS, 0x3003, &[e | (1 << n)]).await
    }

    async fn gpio_set(&mut self, n: u8, on: bool) -> Result<()> {
        let v = self.block_read(BLOCK_SYS, 0x3001).await?;
        self.block_write(
            BLOCK_SYS,
            0x3001,
            &[if on { v | (1 << n) } else { v & !(1 << n) }],
        )
        .await
    }

    // ---------- §3 I2C ----------

    async fn repeater(&mut self, on: bool) -> Result<()> {
        self.demod_write(1, 0x01, &[if on { 0x18 } else { 0x10 }])
            .await
    }

    async fn i2c_write(&mut self, addr: u8, data: &[u8]) -> Result<()> {
        self.usb
            .write(addr as u16, (BLOCK_IIC << 8) | 0x10, data)
            .await
    }

    async fn i2c_read(&mut self, addr: u8, len: u16) -> Result<Vec<u8>> {
        self.usb.read(addr as u16, BLOCK_IIC << 8, len).await
    }

    /// Probe read: set pointer then read one byte; any failure means "no device here".
    async fn i2c_probe(&mut self, addr: u8, reg: u8) -> Option<u8> {
        self.i2c_write(addr, &[reg]).await.ok()?;
        self.i2c_read(addr, 1).await.ok()?.first().copied()
    }

    // ---------- open: §4, §5, §6 ----------

    /// Runs baseband init, tuner detection and tuner init. `manufacturer`/`product` are the USB strings.
    pub async fn open(usb: U, manufacturer: &str, product: &str) -> Result<Self> {
        let mut r = Self::new(usb, manufacturer, product);
        r.baseband_init().await?;
        r.detect_tuner().await?;
        Ok(r)
    }

    /// Diagnostics for an unsupported tuner: baseband init, then every I2C address behind the
    /// repeater, before and after the GPIO 4 reset pulse of §5. Per responding 8-bit address: 16 bytes
    /// read after setting the register pointer to 0 (R82xx ignore the pointer and send bit-reversed
    /// bytes). Writes only the pointer, never a register value.
    pub async fn probe_i2c(
        usb: U,
        manufacturer: &str,
        product: &str,
    ) -> Result<[Vec<(u8, Vec<u8>)>; 2]> {
        let mut r = Self::new(usb, manufacturer, product);
        r.baseband_init().await?;
        r.repeater(true).await?;
        let before = r.scan_i2c().await;
        r.gpio_output(4).await?;
        r.gpio_set(4, true).await?;
        r.gpio_set(4, false).await?;
        let after = r.scan_i2c().await;
        r.repeater(false).await?;
        Ok([before, after])
    }

    async fn scan_i2c(&mut self) -> Vec<(u8, Vec<u8>)> {
        let mut found = Vec::new();
        for addr in (0x02..=0xFE).step_by(2) {
            if self.i2c_write(addr, &[0x00]).await.is_ok()
                && let Ok(v) = self.i2c_read(addr, 16).await
            {
                found.push((addr, v));
            }
        }
        found
    }

    fn new(usb: U, manufacturer: &str, product: &str) -> Self {
        Rtl {
            usb,
            tuner: Tuner::Unknown,
            model: match (manufacturer, product) {
                ("RTLSDRBlog", "Blog V4") => Model::BlogV4,
                ("RTLSDRBlog", "Blog V4L") => Model::BlogV4Lite,
                _ => Model::Generic,
            },
            i2c_addr: 0x34,
            tuner_xtal: XTAL,
            ppm: 0,
            rate: 0.0,
            freq: 0.0,
            if_hz: 3_570_000.0,
            bandwidth: None,
            shadow: calc::R82XX_INIT,
            band: Band::None,
            tuner_ready: false,
            direct_sampling: 0,
            pll_locked: false,
        }
    }

    async fn baseband_init(&mut self) -> Result<()> {
        // §4 table, in order.
        self.block_write(BLOCK_USB, 0x2000, &[0x09]).await?;
        self.block_write(BLOCK_USB, 0x2158, &[0x00, 0x02]).await?;
        self.block_write(BLOCK_USB, 0x2148, &[0x10, 0x02]).await?;
        self.block_write(BLOCK_SYS, 0x300b, &[0x22]).await?;
        self.block_write(BLOCK_SYS, 0x3000, &[0xE8]).await?;
        self.demod_write(1, 0x01, &[0x14]).await?;
        self.demod_write(1, 0x01, &[0x10]).await?;
        self.demod_write(1, 0x15, &[0x00]).await?;
        self.demod_write(1, 0x16, &[0x00, 0x00]).await?;
        for a in 0x16..=0x1b {
            self.demod_write(1, a, &[0x00]).await?;
        }
        let fir = calc::fir_bytes(&calc::FIR_TAPS).expect("default taps fit");
        for (i, b) in fir.iter().enumerate() {
            self.demod_write(1, 0x1c + i as u16, &[*b]).await?;
        }
        self.demod_write(0, 0x19, &[0x05]).await?;
        self.demod_write(1, 0x93, &[0xF0]).await?;
        self.demod_write(1, 0x94, &[0x0F]).await?;
        self.demod_write(1, 0x11, &[0x00]).await?;
        self.demod_write(1, 0x04, &[0x00]).await?;
        self.demod_write(0, 0x61, &[0x60]).await?;
        self.demod_write(0, 0x06, &[0x80]).await?;
        self.demod_write(1, 0xb1, &[0x1B]).await?;
        self.demod_write(0, 0x0d, &[0x83]).await
    }

    async fn detect_tuner(&mut self) -> Result<()> {
        self.repeater(true).await?;
        // §5 probe order.
        self.tuner = if self.i2c_probe(0xC8, 0x02).await == Some(0x40) {
            Tuner::E4000
        } else if self.i2c_probe(0xC6, 0x00).await == Some(0xA3) {
            Tuner::Fc0013
        } else if self.i2c_probe(0x34, 0x00).await == Some(0x69) {
            Tuner::R820T
        } else if self.i2c_probe(0x74, 0x00).await == Some(0x69) {
            Tuner::R828D
        } else {
            self.gpio_output(4).await?;
            self.gpio_set(4, true).await?;
            self.gpio_set(4, false).await?;
            if self.i2c_probe(0xAC, 0x01).await.map(|v| v & 0x7F) == Some(0x56) {
                Tuner::Fc2580
            } else if self.i2c_probe(0xC6, 0x00).await == Some(0xA1) {
                self.gpio_output(6).await?;
                Tuner::Fc0012
            } else {
                Tuner::Unknown
            }
        };
        match self.tuner {
            Tuner::R820T | Tuner::R828D => {
                self.i2c_addr = if self.tuner == Tuner::R828D {
                    0x74
                } else {
                    0x34
                };
                // §5.2: R828D runs from 16 MHz except on the Blog V4.
                self.tuner_xtal = if self.tuner == Tuner::R828D && self.model != Model::BlogV4 {
                    16_000_000.0
                } else {
                    XTAL
                };
                // §6.
                self.demod_write(1, 0xb1, &[0x1A]).await?;
                self.demod_write(0, 0x08, &[0x4D]).await?;
                self.set_demod_if(3_570_000.0).await?;
                self.demod_write(1, 0x15, &[0x01]).await?;
                self.r82_init().await?;
                self.repeater(false).await
            }
            Tuner::E4000 => {
                self.i2c_addr = e4k::ADDR;
                self.tuner_xtal = XTAL;
                self.fc_demod_setup().await?;
                self.e4k_init().await?;
                self.repeater(false).await
            }
            Tuner::Fc0012 => {
                self.i2c_addr = 0xC6;
                self.tuner_xtal = XTAL;
                self.fc_demod_setup().await?;
                self.fc12_init().await?;
                self.repeater(false).await
            }
            Tuner::Fc0013 => {
                self.i2c_addr = 0xC6;
                self.tuner_xtal = XTAL;
                self.fc_demod_setup().await?;
                self.fc13_init().await?;
                self.repeater(false).await
            }
            Tuner::Fc2580 => {
                self.i2c_addr = 0xAC;
                self.tuner_xtal = fc2580::XTAL;
                self.fc_demod_setup().await?;
                self.fc_init().await?;
                self.repeater(false).await
            }
            Tuner::Unknown => {
                self.repeater(false).await?;
                // §5 step 4: still usable for HF through direct sampling.
                self.set_direct_sampling(1).await
            }
        }
    }

    // ---------- §6.1, §7: IF, sample rate, ppm ----------

    fn xtal_corrected(&self, xtal: f64) -> f64 {
        calc::corrected_xtal(xtal, self.ppm)
    }

    async fn set_demod_if(&mut self, f_if: f64) -> Result<()> {
        let regs = calc::if_regs(f_if, self.xtal_corrected(XTAL));
        for (i, v) in regs.iter().enumerate() {
            self.demod_write(1, 0x19 + i as u16, &[*v]).await?;
        }
        Ok(())
    }

    /// §7.2 full set-rate procedure. Returns the actual rate.
    pub async fn set_sample_rate(&mut self, rate: f64) -> Result<f64> {
        self.rate = actual_rate(rate)?;
        let (ratio, _) = calc::resampler_ratio(rate, XTAL);
        self.set_bandwidth(self.bandwidth).await?;
        self.demod_write(1, 0x9f, &((ratio >> 16) as u16).to_be_bytes())
            .await?;
        self.demod_write(1, 0xa1, &((ratio & 0xFFFF) as u16).to_be_bytes())
            .await?;
        self.write_ppm_regs().await?;
        self.demod_write(1, 0x01, &[0x14]).await?;
        self.demod_write(1, 0x01, &[0x10]).await?;
        Ok(self.rate)
    }

    async fn write_ppm_regs(&mut self) -> Result<()> {
        let (hi, lo) = calc::ppm_regs(self.ppm);
        self.demod_write(1, 0x3f, &[lo]).await?;
        self.demod_write(1, 0x3e, &[hi]).await
    }

    /// §7.3: correct both clocks; refresh the demod IF and retune.
    pub async fn set_ppm(&mut self, ppm: i32) -> Result<()> {
        if ppm == self.ppm {
            return Ok(());
        }
        self.ppm = ppm;
        self.write_ppm_regs().await?;
        if self.direct_sampling == 0 && self.tuner_ready {
            self.set_demod_if(self.if_hz).await?;
        }
        if self.freq > 0.0 {
            self.set_frequency(self.freq).await?;
        }
        Ok(())
    }

    // ---------- §12 FC2580 ----------

    /// §6, FC2580 row: zero IF on both ADCs, no inversion.
    async fn fc_demod_setup(&mut self) -> Result<()> {
        self.if_hz = 0.0;
        self.set_demod_if(0.0).await?;
        self.demod_write(1, 0xb1, &[0x1B]).await?;
        self.demod_write(0, 0x08, &[0xCD]).await?;
        self.demod_write(1, 0x15, &[0x00]).await?;
        self.demod_write(0, 0x06, &[0x80]).await
    }

    async fn fc_write(&mut self, regs: &[(u8, u8)]) -> Result<()> {
        for &(reg, val) in regs {
            self.i2c_write(0xAC, &[reg, val]).await?;
        }
        Ok(())
    }

    /// §12.4 (repeater on).
    async fn fc_init(&mut self) -> Result<()> {
        self.fc_write(&fc2580::INIT).await?;
        self.fc_filter(8).await?;
        self.tuner_ready = true;
        Ok(())
    }

    /// §12.5: set channel filter `mode` and run its calibration.
    async fn fc_filter(&mut self, mode: u8) -> Result<()> {
        self.fc_write(&fc2580::filter(mode, fc2580::XTAL)).await?;
        self.fc_write(&[(0x2E, 0x09)]).await?;
        let mut done = false;
        for _ in 0..5 {
            // shortcut: no 5 ms wait before each poll (the reference skips it too); USB latency covers it.
            self.i2c_write(0xAC, &[0x2F]).await?;
            if self
                .i2c_read(0xAC, 1)
                .await?
                .first()
                .is_some_and(|v| v & 0xC0 == 0xC0)
            {
                done = true;
                break;
            }
            self.fc_write(&[(0x2E, 0x01), (0x2E, 0x09)]).await?;
        }
        if !done {
            eprintln!("rtlsdr: FC2580 filter calibration did not report done (mode {mode})");
        }
        self.fc_write(&[(0x2E, 0x01)]).await
    }

    /// §12.6 (repeater on). ppm also corrects the tuner crystal (§12.3 recommendation),
    /// so `rustsdr calibrate` fixes the tuning as well as the sample clock.
    async fn fc_tune(&mut self, f_rf: f64) -> Result<()> {
        let t = fc2580::tune(f_rf, self.xtal_corrected(self.tuner_xtal))?;
        self.fc_write(&t.band).await?;
        // shortcut: the band's own filter (VHF 6.8, UHF 7.8, L 1.53 MHz) as the reference leaves it after a tune; pick by bandwidth if L band needs wider.
        self.fc_filter(t.filter_mode).await?;
        self.fc_write(&t.pll).await
    }

    // ---------- §13 FC0013 ----------

    /// One tuner register: pointer, then one byte.
    async fn tuner_read(&mut self, addr: u8, reg: u8) -> Result<u8> {
        self.i2c_write(addr, &[reg]).await?;
        self.i2c_read(addr, 1)
            .await?
            .first()
            .copied()
            .ok_or_else(|| "short I2C read".into())
    }

    /// FC0013 (and FC0012, at the same address) register read.
    async fn fc13_read(&mut self, reg: u8) -> Result<u8> {
        self.tuner_read(0xC6, reg).await
    }

    async fn fc13_write(&mut self, reg: u8, val: u8) -> Result<()> {
        self.i2c_write(0xC6, &[reg, val]).await
    }

    /// Read-modify-write from the chip (§13.1: no shadow).
    async fn fc13_mask(&mut self, reg: u8, keep: u8, or: u8) -> Result<()> {
        let v = self.fc13_read(reg).await?;
        self.fc13_write(reg, (v & keep) | or).await
    }

    /// §13.4 (repeater on).
    async fn fc13_init(&mut self) -> Result<()> {
        for (i, v) in fc0013::INIT.iter().enumerate() {
            self.fc13_write(0x01 + i as u8, *v).await?;
        }
        self.tuner_ready = true;
        Ok(())
    }

    /// §13.5 (repeater on). ppm corrects the tuner crystal (it is the RTL's own).
    async fn fc13_tune(&mut self, f_rf: f64, bw_bits: u8) -> Result<()> {
        let f = f_rf.round() as u64;
        let xtal = self.xtal_corrected(self.tuner_xtal) as u64;
        // Range check before touching the chip (the reference writes the band first).
        let p = fc0013::pll(f, xtal)?;
        // Register 6 bits [7:6] carry the channel bandwidth: SDR passes the narrow 0x80 (unchanged),
        // DVB-T passes the channel's bits. The rest of the PLL is bandwidth-independent.
        let mut regs = p.regs;
        regs[5] = (regs[5] & 0x3f) | bw_bits;
        self.fc13_mask(0x1D, 0xE3, fc0013::tracking(f)).await?;
        if f < 300_000_000 {
            self.fc13_mask(0x07, 0xFF, 0x10).await?;
            self.fc13_mask(0x14, 0x1F, 0x00).await?;
        } else {
            self.fc13_mask(0x07, 0xEF, 0x00).await?;
            self.fc13_mask(0x14, 0x1F, 0x40).await?;
        }
        for (i, v) in regs.iter().enumerate() {
            self.fc13_write(0x01 + i as u8, *v).await?;
        }
        self.fc13_mask(0x11, 0xFB, if p.multiplier == 64 { 0x04 } else { 0x00 })
            .await?;
        // Step 11–12: VCO calibration, then at most one VCO switch.
        for v in [0x80, 0x00, 0x00] {
            self.fc13_write(0x0E, v).await?;
        }
        let c = self.fc13_read(0x0E).await? & 0x3F;
        let r06 = regs[5];
        let switch = if p.high_vco && c > 0x3C {
            Some(r06 & !0x08)
        } else if !p.high_vco && c < 0x02 {
            Some(r06 | 0x08)
        } else {
            None
        };
        if let Some(r06) = switch {
            self.fc13_write(0x06, r06).await?;
            self.fc13_write(0x0E, 0x80).await?;
            self.fc13_write(0x0E, 0x00).await?;
        }
        Ok(())
    }

    /// §13.7 (repeater on): gain mode, fixed IF gain, then the LNA code when manual.
    async fn fc13_gain(&mut self, gain: Option<i32>) -> Result<()> {
        match gain {
            None => self.fc13_mask(0x0D, 0xF7, 0x00).await?,
            Some(_) => self.fc13_mask(0x0D, 0xFF, 0x08).await?,
        }
        self.fc13_write(0x13, 0x0A).await?;
        if let Some(g) = gain {
            self.fc13_mask(0x14, 0xE0, fc0013::lna_code(g)).await?;
        }
        Ok(())
    }

    // ---------- E4000 (librtlsdr / tuner_e4k.c) ----------

    /// `e4k_reg_set_mask`: no write when the bits already match.
    async fn e4k_masks(&mut self, writes: &[(u8, u8, u8)]) -> Result<()> {
        for &(reg, mask, val) in writes {
            let v = self.tuner_read(e4k::ADDR, reg).await?;
            if v & mask != val {
                self.i2c_write(e4k::ADDR, &[reg, (v & !mask) | (val & mask)]).await?;
            }
        }
        Ok(())
    }

    /// `e4k_init` (repeater on): automatic gain, narrowest IF filters.
    async fn e4k_init(&mut self) -> Result<()> {
        // A dummy read first, which the chip does not acknowledge.
        let _ = self.tuner_read(e4k::ADDR, 0).await;
        for &(reg, val) in &e4k::INIT {
            self.i2c_write(e4k::ADDR, &[reg, val]).await?;
        }
        self.e4k_masks(&e4k::gain_mode(true)).await?;
        self.e4k_masks(&e4k::gain_mode(false)).await?;
        self.e4k_masks(&e4k::INIT_IF).await?;
        self.e4k_masks(&e4k::filters(1_900_000, 1_000_000, 2_150_000)).await?;
        self.e4k_masks(&e4k::INIT_END).await?;
        self.tuner_ready = true;
        Ok(())
    }

    /// `e4k_tune_freq` (repeater on): PLL, band, RF filter, then the lock bit. ppm corrects the
    /// tuner crystal (it is the RTL's own).
    async fn e4k_tune(&mut self, f_rf: f64) -> Result<()> {
        let p = e4k::pll(f_rf.round() as u64, self.xtal_corrected(self.tuner_xtal) as u64)?;
        for (reg, val) in [(e4k::SYNTH7, p.synth7), (e4k::SYNTH3, p.z), (e4k::SYNTH4, p.x as u8), (e4k::SYNTH5, (p.x >> 8) as u8)] {
            self.i2c_write(e4k::ADDR, &[reg, val]).await?;
        }
        let (band, bias) = e4k::band(p.flo);
        self.i2c_write(e4k::ADDR, &[e4k::BIAS, bias]).await?;
        // The reference clears the band first: without it there is a gap at 325–350 MHz.
        self.e4k_masks(&[(e4k::SYNTH1, 0x06, 0), (e4k::SYNTH1, 0x06, band << 1), (e4k::FILT1, 0x0F, e4k::rf_filter(p.flo))]).await?;
        if self.tuner_read(e4k::ADDR, e4k::SYNTH1).await? & 0x01 == 0 {
            return Err(format!("the E4000 PLL did not lock at {:.3} MHz", f_rf / 1e6));
        }
        Ok(())
    }

    /// `e4000_set_gain` and `e4k_enable_manual_gain` (repeater on).
    async fn e4k_gain(&mut self, gain: Option<i32>) -> Result<()> {
        self.e4k_masks(&e4k::gain_mode(gain.is_some())).await?;
        match gain {
            Some(g) => self.e4k_masks(&e4k::gain(g)).await,
            None => Ok(()),
        }
    }

    // ---------- FC0012 (librtlsdr / tuner_fc0012.c) ----------

    /// `fc0012_init` (repeater on).
    async fn fc12_init(&mut self) -> Result<()> {
        for (i, v) in fc0012::INIT.iter().enumerate() {
            self.fc13_write(0x01 + i as u8, *v).await?;
        }
        self.tuner_ready = true;
        Ok(())
    }

    /// librtlsdr `fc0012_set_freq` (repeater on): GPIO 6 picks the V or U band filter, then
    /// `fc0012_set_params`: PLL, VCO calibration and at most one VCO switch.
    async fn fc12_tune(&mut self, f_rf: f64) -> Result<()> {
        let f = f_rf.round() as u64;
        let p = fc0012::pll(f, self.xtal_corrected(self.tuner_xtal) as u64)?;
        self.gpio_set(6, f > 300_000_000).await?;
        for (i, v) in p.regs.iter().enumerate() {
            self.fc13_write(0x01 + i as u8, *v).await?;
        }
        for v in [0x80, 0x00, 0x00] {
            self.fc13_write(0x0E, v).await?;
        }
        let c = self.fc13_read(0x0E).await? & 0x3F;
        let r6 = p.regs[5];
        let switch = if p.high_vco && c > 0x3C {
            Some(r6 & !0x08)
        } else if !p.high_vco && c < 0x02 {
            Some(r6 | 0x08)
        } else {
            None
        };
        if let Some(r6) = switch {
            self.fc13_write(0x06, r6).await?;
            self.fc13_write(0x0E, 0x80).await?;
            self.fc13_write(0x0E, 0x00).await?;
        }
        Ok(())
    }

    fn is_r82(&self) -> bool {
        matches!(self.tuner, Tuner::R820T | Tuner::R828D)
    }

    // ---------- §8 R82xx ----------

    async fn r82_write(&mut self, reg: u8, data: &[u8]) -> Result<()> {
        for (k, chunk) in data.chunks(7).enumerate() {
            let start = reg + 7 * k as u8;
            for (i, b) in chunk.iter().enumerate() {
                if let Some(s) = self.shadow.get_mut((start as usize + i).wrapping_sub(5)) {
                    *s = *b;
                }
            }
            let mut msg = Vec::with_capacity(chunk.len() + 1);
            msg.push(start);
            msg.extend_from_slice(chunk);
            self.i2c_write(self.i2c_addr, &msg).await?;
        }
        Ok(())
    }

    async fn r82_mask(&mut self, reg: u8, val: u8, mask: u8) -> Result<()> {
        let old = self.shadow[reg as usize - 5];
        self.r82_write(reg, &[(old & !mask) | (val & mask)]).await
    }

    /// §3.4: reads start at register 0 and arrive bit-reversed.
    async fn r82_status(&mut self, n: u16) -> Result<Vec<u8>> {
        self.i2c_write(self.i2c_addr, &[0x00]).await?;
        Ok(self
            .i2c_read(self.i2c_addr, n)
            .await?
            .into_iter()
            .map(calc::bitrev)
            .collect())
    }

    /// VCO power reference P (§8.5).
    fn vco_p(&self) -> u32 {
        if self.tuner == Tuner::R828D || self.model == Model::BlogV4Lite {
            1
        } else {
            2
        }
    }

    /// §8.3 with §8.6 and §8.7.
    async fn r82_init(&mut self) -> Result<()> {
        self.r82_write(0x05, &calc::R82XX_INIT).await?;
        // §8.6 standard setup.
        self.r82_mask(0x0c, 0x00, 0x0F).await?;
        self.r82_mask(0x13, 49, 0x3F).await?;
        self.r82_mask(0x1d, 0x00, 0x38).await?;
        self.if_hz = 3_570_000.0;
        let mut code = 0;
        for _ in 0..2 {
            self.r82_mask(0x0b, 0x6B, 0x60).await?;
            self.r82_mask(0x0f, 0x04, 0x04).await?;
            self.r82_mask(0x10, 0x00, 0x03).await?;
            self.r82_pll(56_000_000.0).await?;
            if !self.pll_locked {
                return Err("tuner PLL did not lock during filter calibration".into());
            }
            self.r82_mask(0x0b, 0x10, 0x10).await?;
            self.r82_mask(0x0b, 0x00, 0x10).await?;
            self.r82_mask(0x0f, 0x00, 0x04).await?;
            code = self.r82_status(5).await?[4] & 0x0F;
            if code != 0 && code != 0x0F {
                break;
            }
        }
        if code == 0x0F {
            code = 0;
        }
        self.r82_mask(0x0a, 0x10 | code, 0x1F).await?;
        self.r82_mask(0x0b, 0x6B, 0xEF).await?;
        self.r82_mask(0x07, 0x00, 0x80).await?;
        self.r82_mask(0x06, 0x10, 0x30).await?;
        self.r82_mask(0x1e, 0x60, 0x60).await?;
        // Open question 1: loop-through off (bit 7 = 1), as recommended.
        self.r82_mask(0x05, 0x80, 0x80).await?;
        self.r82_mask(0x1f, 0x00, 0x80).await?;
        self.r82_mask(0x0f, 0x00, 0x80).await?;
        self.r82_mask(0x19, 0x60, 0x60).await?;
        // §8.7 system / AGC setup.
        for (reg, val, mask) in [
            (0x1d, 0xE5, 0xC7),
            (0x1c, 0x24, 0xF8),
            (0x0d, 0x53, 0xFF),
            (0x0e, 0x75, 0xFF),
            (0x05, 0x00, 0x60),
            (0x06, 0x00, 0x08),
            (0x11, 0x38, 0x38),
            (0x17, 0x30, 0x30),
            (0x0a, 0x40, 0x60),
            (0x1d, 0x00, 0x38),
            (0x1c, 0x00, 0x04),
            (0x06, 0x00, 0x40),
            (0x1a, 0x30, 0x30),
            (0x1d, 0x18, 0x38),
            (0x1c, 0x04, 0x04),
            (0x1e, 0x0E, 0x1F),
            (0x1a, 0x20, 0x30),
        ] {
            self.r82_mask(reg, val, mask).await?;
        }
        self.band = Band::None;
        self.tuner_ready = true;
        Ok(())
    }

    /// §8.5: program the PLL for LO `f`; sets `pll_locked`.
    async fn r82_pll(&mut self, f: f64) -> Result<()> {
        let xr = self.xtal_corrected(self.tuner_xtal);
        self.r82_mask(0x1a, 0x00, 0x0C).await?;
        let p = calc::pll(f, xr, self.vco_p())?;
        let (d, frac) = (p.d, p.f);
        // VCO fine-tune correction of the divider.
        let t = ((self.r82_status(5).await?[4] >> 4) & 0x3) as u32;
        let p_ref = self.vco_p();
        let d = if t > p_ref {
            d.saturating_sub(1)
        } else if t < p_ref {
            d + 1
        } else {
            d
        };
        let s = |reg: u8| self.shadow[reg as usize - 5];
        let burst = [
            (s(0x10) & !0xF0) | (d << 5),
            s(0x11),
            (s(0x12) & !0xE8) | 0x80 | if frac == 0 { 0x08 } else { 0 },
            s(0x13),
            p.reg14(),
            (frac & 0xFF) as u8,
            (frac >> 8) as u8,
        ];
        self.r82_write(0x10, &burst).await?;
        self.pll_locked = false;
        for attempt in 0..2 {
            if self.r82_status(3).await?[2] & 0x40 != 0 {
                self.pll_locked = true;
                break;
            }
            if attempt == 0 {
                self.r82_mask(0x12, 0x60, 0xE0).await?;
            }
        }
        if self.pll_locked {
            self.r82_mask(0x1a, 0x08, 0x08).await?;
        }
        Ok(())
    }

    /// §8.8: IF filter for bandwidth `b`, then demod IF and retune.
    async fn r82_set_bandwidth(&mut self, b: f64) -> Result<()> {
        let (bit4, reg0b, f_if) = calc::bandwidth(b as u32);
        self.r82_mask(0x0a, bit4, 0x10).await?;
        self.r82_mask(0x0b, reg0b, 0xEF).await?;
        self.if_hz = f_if as f64;
        self.set_demod_if(self.if_hz).await?;
        if self.freq > 0.0 {
            self.r82_tune(self.freq).await?;
        }
        Ok(())
    }

    /// §8.9 (repeater must be on).
    async fn r82_tune(&mut self, f_rf: f64) -> Result<()> {
        let blog = self.model != Model::Generic;
        let f_tune = if blog && f_rf < XTAL {
            f_rf + XTAL
        } else {
            f_rf
        };
        let lo = f_tune + self.if_hz;
        let (open_drain, mux, tf) = calc::mux_for(lo);
        self.r82_mask(0x17, open_drain, 0x08).await?;
        self.r82_mask(0x1a, mux, 0xC3).await?;
        self.r82_write(0x1b, &[tf]).await?;
        self.r82_mask(0x10, 0x00, 0x0B).await?;
        self.r82_mask(0x08, 0x00, 0x3F).await?;
        self.r82_mask(0x09, 0x00, 0x3F).await?;
        self.r82_pll(lo).await?;
        if !self.pll_locked {
            return Err(format!("tuner PLL did not lock at {:.3} MHz", f_rf / 1e6));
        }
        self.r82_input_switch(f_rf).await
    }

    /// §8.10.
    async fn r82_input_switch(&mut self, f: f64) -> Result<()> {
        match (self.model, self.tuner) {
            (Model::BlogV4, _) => {
                let notch_off =
                    f <= 2.2e6 || (85e6..=112e6).contains(&f) || (172e6..=242e6).contains(&f);
                self.r82_mask(0x17, if notch_off { 0x00 } else { 0x08 }, 0x08)
                    .await?;
                let band = if f <= XTAL {
                    Band::Hf
                } else if f < 250e6 {
                    Band::Vhf
                } else {
                    Band::Uhf
                };
                if band == Band::Hf {
                    self.r82_mask(0x1a, 0x40, 0xC3).await?;
                    self.r82_write(0x1b, &[0x00]).await?;
                }
                if band != self.band {
                    self.band = band;
                    self.r82_mask(0x06, if band == Band::Hf { 0x08 } else { 0x00 }, 0x08)
                        .await?;
                    self.gpio_output(5).await?;
                    self.gpio_set(5, band != Band::Hf).await?;
                    self.r82_mask(0x05, if band == Band::Vhf { 0x40 } else { 0x00 }, 0x40)
                        .await?;
                    self.r82_mask(0x05, if band == Band::Uhf { 0x00 } else { 0x20 }, 0x20)
                        .await?;
                }
            }
            (Model::BlogV4Lite, _) => {
                let band = if f <= XTAL { Band::Hf } else { Band::Uhf };
                if band == Band::Hf {
                    self.r82_mask(0x1a, 0x40, 0xC3).await?;
                    self.r82_write(0x1b, &[0x00]).await?;
                }
                if band != self.band {
                    self.band = band;
                    self.gpio_output(5).await?;
                    self.gpio_set(5, band != Band::Hf).await?;
                    self.r82_mask(0x05, if band == Band::Hf { 0x40 } else { 0x00 }, 0x40)
                        .await?;
                    self.r82_mask(0x05, if band == Band::Uhf { 0x00 } else { 0x20 }, 0x20)
                        .await?;
                }
            }
            (Model::Generic, Tuner::R828D) => {
                let input = if f > 345e6 { 0x00 } else { 0x60 };
                if self.band != Band::Input(input) {
                    self.band = Band::Input(input);
                    self.r82_mask(0x05, input, 0x60).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Tune the centre frequency (§8.9, or §10.1 in direct sampling).
    pub async fn set_frequency(&mut self, f_rf: f64) -> Result<()> {
        if self.direct_sampling != 0 {
            self.set_demod_if(f_rf).await?;
            self.freq = f_rf;
            return Ok(());
        }
        if !self.tuner_ready {
            return Err("tuner not initialised".into());
        }
        self.repeater(true).await?;
        let r = if self.tuner == Tuner::Fc2580 {
            self.fc_tune(f_rf).await
        } else if self.tuner == Tuner::Fc0013 {
            self.fc13_tune(f_rf, 0x80).await
        } else if self.tuner == Tuner::E4000 {
            self.e4k_tune(f_rf).await
        } else if self.tuner == Tuner::Fc0012 {
            self.fc12_tune(f_rf).await
        } else {
            self.r82_tune(f_rf).await
        };
        self.repeater(false).await?;
        self.freq = if r.is_ok() { f_rf } else { 0.0 };
        r
    }

    /// Puts the chip into hardware DVB-T mode on channel centre `f_rf` (Hz) at bandwidth `bw`:
    /// demodulator init + AGC, FC0013 tuning, then the DVB-T front end. After this the bulk endpoint
    /// streams 188-byte MPEG-TS instead of IQ. FC0013 only (the one tuner whose DVB-T tuning is
    /// ported); the caller does the USB stream capture.
    ///
    /// shortcut: not yet exercised on hardware — the register program and PLL are unit-tested only;
    /// upgrade once a real stick confirms lock.
    pub async fn dvbt_configure(&mut self, f_rf: f64, bw: dvbt::Bandwidth) -> Result<()> {
        if self.tuner != Tuner::Fc0013 {
            return Err("hardware DVB-T mode needs an FC0013 tuner".into());
        }
        self.apply_demod(&dvbt::demod_init()).await?;
        self.apply_demod(&dvbt::fc0013_demod_agc()).await?;
        self.repeater(true).await?;
        self.fc13_init().await?;
        let r = self.fc13_tune(f_rf, bw.fc0013_reg6_bits()).await;
        self.repeater(false).await?;
        r?;
        self.apply_demod(&dvbt::set_frontend(bw)).await?;
        self.freq = f_rf;
        Ok(())
    }

    // ---------- §9 gain ----------

    /// `None` = automatic, `Some(tenths of dB)` = manual.
    pub async fn set_gain(&mut self, gain: Option<i32>) -> Result<()> {
        if !self.tuner_ready || self.tuner == Tuner::Fc2580 {
            return Ok(());
        }
        self.repeater(true).await?;
        if self.tuner == Tuner::Fc0013 {
            let r = self.fc13_gain(gain).await;
            self.repeater(false).await?;
            return r;
        }
        if self.tuner == Tuner::E4000 {
            let r = self.e4k_gain(gain).await;
            self.repeater(false).await?;
            return r;
        }
        if self.tuner == Tuner::Fc0012 {
            // The FC0012 has no gain mode (librtlsdr ignores it): automatic leaves the LNA as it is.
            let r = match gain {
                Some(g) => self.fc13_mask(0x13, 0xE0, fc0012::lna_code(g)).await,
                None => Ok(()),
            };
            self.repeater(false).await?;
            return r;
        }
        match gain {
            None => {
                self.r82_mask(0x05, 0x00, 0x10).await?;
                self.r82_mask(0x07, 0x10, 0x10).await?;
                self.r82_mask(0x0c, 0x0B, 0x9F).await?;
            }
            Some(g) => {
                self.r82_mask(0x05, 0x10, 0x10).await?;
                self.r82_mask(0x07, 0x00, 0x10).await?;
                self.r82_mask(0x0c, 0x08, 0x9F).await?;
                let (lna, mix) = calc::gain_indices(g);
                self.r82_mask(0x05, lna, 0x0F).await?;
                self.r82_mask(0x07, mix, 0x0F).await?;
            }
        }
        self.repeater(false).await
    }

    /// §9.5.
    pub async fn set_digital_agc(&mut self, on: bool) -> Result<()> {
        self.demod_write(0, 0x19, &[if on { 0x25 } else { 0x05 }])
            .await
    }

    // ---------- §10 extras ----------

    /// R82xx sigma-delta dither (R0x12 bit 4; 1 = off). Dither smooths fractional-N spurs but
    /// makes the phase between clock-shared sticks wander, so coherent use turns it off.
    /// Every later tune keeps the bit (the PLL burst preserves it from the shadow).
    pub async fn set_dither(&mut self, on: bool) -> Result<()> {
        if !(self.tuner_ready && self.is_r82()) {
            return Ok(());
        }
        self.repeater(true).await?;
        self.r82_mask(0x12, if on { 0 } else { 0x10 }, 0x10).await?;
        self.repeater(false).await
    }

    /// The tuner's IF filter, Hz (R820T/R828D and E4000); `None` follows the sample rate.
    pub async fn set_bandwidth(&mut self, bw: Option<f64>) -> Result<()> {
        self.bandwidth = bw;
        if !self.tuner_ready || self.direct_sampling != 0 {
            return Ok(());
        }
        let b = bw.unwrap_or(self.rate);
        if self.is_r82() {
            self.repeater(true).await?;
            self.r82_set_bandwidth(b).await?;
            self.repeater(false).await?;
        } else if self.tuner == Tuner::E4000 {
            // librtlsdr `e4000_set_bw`: all three IF filters to the bandwidth.
            self.repeater(true).await?;
            self.e4k_masks(&e4k::filters(b as u32, b as u32, b as u32)).await?;
            self.repeater(false).await?;
        }
        Ok(())
    }

    /// §10.3: bias tee on GPIO 0.
    pub async fn set_bias_tee(&mut self, on: bool) -> Result<()> {
        self.gpio_output(0).await?;
        self.gpio_set(0, on).await
    }

    /// §10.1: 0 = off, 1 = I branch, 2 = Q branch.
    pub async fn set_direct_sampling(&mut self, mode: u8) -> Result<()> {
        if mode == self.direct_sampling {
            return Ok(());
        }
        if mode != 0 {
            if self.tuner_ready && self.is_r82() {
                self.repeater(true).await?;
                self.r82_standby().await?;
                self.repeater(false).await?;
            }
            if self.tuner_ready && self.tuner == Tuner::E4000 {
                self.e4k_standby().await?;
            }
            self.demod_write(1, 0xb1, &[0x1A]).await?;
            self.demod_write(1, 0x15, &[0x00]).await?;
            self.demod_write(0, 0x08, &[0x4D]).await?;
            self.demod_write(0, 0x06, &[if mode == 2 { 0x90 } else { 0x80 }])
                .await?;
        } else if self.tuner == Tuner::Unknown {
            // §5 step 4: there is no tuner to switch back to (and FC init would hit whatever is there).
            return Err("no supported tuner was found; this stick only receives in direct sampling (1 or 2)".into());
        } else if !self.is_r82() {
            // §12.8 / §13.9: full init again, then the demod as in §10.1 "Disable". The caller
            // (set_settings) re-applies the gain afterwards.
            self.repeater(true).await?;
            match self.tuner {
                Tuner::Fc0013 => self.fc13_init().await?,
                Tuner::Fc0012 => self.fc12_init().await?,
                Tuner::E4000 => self.e4k_init().await?,
                _ => self.fc_init().await?,
            }
            self.repeater(false).await?;
            self.fc_demod_setup().await?;
        } else {
            self.repeater(true).await?;
            self.r82_init().await?;
            self.repeater(false).await?;
            self.set_demod_if(3_570_000.0).await?;
            self.demod_write(1, 0x15, &[0x01]).await?;
            self.demod_write(0, 0x06, &[0x80]).await?;
            // Re-apply the IF filter for the current rate (spec recommendation in §10.1).
            if self.rate > 0.0 {
                self.repeater(true).await?;
                self.r82_set_bandwidth(self.bandwidth.unwrap_or(self.rate))
                    .await?;
                self.repeater(false).await?;
            }
        }
        self.direct_sampling = mode;
        if self.freq > 0.0 {
            self.set_frequency(self.freq).await?;
        }
        Ok(())
    }

    /// `e4k_standby`, as librtlsdr's tuner exit: MASTER1 bit 1 low.
    async fn e4k_standby(&mut self) -> Result<()> {
        self.repeater(true).await?;
        self.e4k_masks(&[(e4k::MASTER1, 0x02, 0x00)]).await?;
        self.tuner_ready = false;
        self.repeater(false).await
    }

    /// §8.11.
    async fn r82_standby(&mut self) -> Result<()> {
        if !self.tuner_ready {
            return Ok(());
        }
        for (reg, val) in [
            (0x06, 0xB1),
            (0x05, 0xA0),
            (0x07, 0x3A),
            (0x08, 0x40),
            (0x09, 0xC0),
            (0x0a, 0x36),
            (0x0c, 0x35),
            (0x0f, 0x68),
            (0x11, 0x03),
            (0x17, 0xF4),
            (0x19, 0x0C),
        ] {
            self.r82_write(reg, &[val]).await?;
        }
        self.tuner_ready = false;
        Ok(())
    }

    /// §10.5: flush the sample FIFO before streaming.
    pub async fn reset_buffer(&mut self) -> Result<()> {
        self.block_write(BLOCK_USB, 0x2148, &[0x10, 0x02]).await?;
        self.block_write(BLOCK_USB, 0x2148, &[0x00, 0x00]).await
    }

    /// §11.3: bias tee off (our choice; the reference leaves it), tuner standby and power down.
    pub async fn close(&mut self) -> Result<()> {
        self.set_bias_tee(false).await?;
        if self.tuner_ready && self.is_r82() {
            self.repeater(true).await?;
            self.r82_standby().await?;
            self.repeater(false).await?;
        }
        if self.tuner_ready && self.tuner == Tuner::E4000 {
            self.e4k_standby().await?;
        }
        self.block_write(BLOCK_SYS, 0x3000, &[0x20]).await
    }

    #[cfg(test)]
    pub(crate) fn shadow(&self) -> &[u8; 27] {
        &self.shadow
    }

    #[cfg(test)]
    pub(crate) fn usb_mut(&mut self) -> &mut U {
        &mut self.usb
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Records transfers; simulates an R820T at I2C 0x34 that always reports PLL lock,
    /// VCO fine-tune t = P (2) and filter calibration code 0. `no_tuner`: nothing answers on I2C.
    #[derive(Default)]
    pub struct FakeUsb {
        pub writes: Vec<(u16, u16, Vec<u8>)>,
        i2c_ptr: u8,
        pub no_tuner: bool,
        /// Demod register bytes keyed by (page, addr), so a read-modify-write reads back its writes.
        pub demod: std::collections::HashMap<(u8, u8), u8>,
    }

    impl sdr_usb::Control for FakeUsb {
        async fn control_in(
            &mut self,
            _req: u8,
            value: u16,
            index: u16,
            len: u16,
        ) -> Result<Vec<u8>> {
            Ok(match (index, value) {
                (0x0600, _) if self.no_tuner => return Err("i2c nak".into()),
                (0x0600, 0x34) if self.i2c_ptr == 0x00 && len == 1 => vec![0x69], // probe: raw chip id
                (0x0600, 0x34) => {
                    // Status registers 0..n, sent bit-reversed: reg2 bit 6 = locked, reg4 = t (2) << 4.
                    let status = [0x69u8, 0x00, 0x40, 0x00, 0x20];
                    status
                        .iter()
                        .take(len as usize)
                        .map(|b| b.reverse_bits())
                        .collect()
                }
                (0x0600, 0xC6) => vec![0; len as usize], // FC0013 reads answer 0 (no NAK)
                (0x0600, _) => return Err("i2c nak".into()),
                (p, v) if p <= 2 && v & 0xff == 0x20 => {
                    // Demod read: page = index, addr = value >> 8.
                    let addr = (v >> 8) as u8;
                    (0..len as u8)
                        .map(|i| self.demod.get(&(p as u8, addr + i)).copied().unwrap_or(0))
                        .collect()
                }
                _ => vec![0; len as usize],
            })
        }

        async fn control_out(
            &mut self,
            _req: u8,
            value: u16,
            index: u16,
            data: &[u8],
        ) -> Result<()> {
            if index == 0x0610 {
                if (value != 0x34 && value != 0xC6) || self.no_tuner {
                    return Err("i2c nak".into());
                }
                self.i2c_ptr = data[0];
            }
            if index & 0xf0 == 0x10 && index <= 0x12 && value & 0xff == 0x20 {
                // Demod write: page = index & 0x0f, addr = value >> 8.
                let (page, addr) = ((index & 0x0f) as u8, (value >> 8) as u8);
                for (i, b) in data.iter().enumerate() {
                    self.demod.insert((page, addr + i as u8), *b);
                }
            }
            self.writes.push((value, index, data.to_vec()));
            Ok(())
        }
    }

    fn open() -> Rtl<FakeUsb> {
        pollster::block_on(Rtl::open(FakeUsb::default(), "Realtek", "RTL2838UHIDIR")).unwrap()
    }

    #[test]
    fn open_detects_r820t_and_matches_shadow_after_init() {
        let rtl = open();
        assert_eq!(rtl.tuner, Tuner::R820T);
        // §8.7 test vector with loop-through off (0x05 = 0x83 per the spec note).
        let want: [u8; 27] = [
            0x83, 0x12, 0x75, 0xC0, 0x40, 0xD0, 0x6B, 0xF0, 0x53, 0x75, 0x68, 0x8C, 0xBB,
            0x80, //
            0x31, 0x84, 0x72, 0x1C, 0x30, 0x48, 0xEC, 0x68, 0x00, 0x24, 0xDD, 0x6E, 0x40,
        ];
        assert_eq!(rtl.shadow(), &want);
    }

    #[test]
    fn baseband_init_writes_fir_and_dummy_reads() {
        let rtl = open();
        let w = &rtl.usb.writes;
        // FIR byte 0 at p1 0x1c, last at p1 0x2f.
        assert!(w.contains(&(0x1c20, 0x0011, vec![0xca])));
        assert!(w.contains(&(0x2f20, 0x0011, vec![0xa5])));
        // §6: R82xx IF 3.57 MHz and spectrum inversion.
        assert!(w.contains(&(0x1920, 0x0011, vec![0x38])));
        assert!(w.contains(&(0x1520, 0x0011, vec![0x01])));
    }

    #[test]
    fn tune_100mhz_writes_example_a_burst() {
        let mut rtl = open();
        rtl.usb_mut().writes.clear();
        pollster::block_on(rtl.set_frequency(100e6)).unwrap();
        assert!(
            rtl.usb.writes.contains(&(
                0x34,
                0x0610,
                vec![0x10, 0x84, 0xBB, 0x80, 0x31, 0x0B, 0xF5, 0x89]
            )),
            "{:x?}",
            rtl.usb.writes
        );
        assert_eq!(rtl.shadow()[0x1a - 5], 0x2A);
    }

    #[test]
    fn rate_2048k_then_tune_matches_example_c() {
        let mut rtl = open();
        pollster::block_on(rtl.set_sample_rate(2_048_000.0)).unwrap();
        rtl.usb_mut().writes.clear();
        pollster::block_on(rtl.set_frequency(100e6)).unwrap();
        assert!(
            rtl.usb.writes.contains(&(
                0x34,
                0x0610,
                vec![0x10, 0x84, 0xBB, 0x80, 0x31, 0xCA, 0x55, 0x75]
            )),
            "{:x?}",
            rtl.usb.writes
        );
        assert_eq!(rtl.shadow()[0x0b - 5], 0xAF);
        assert!(pollster::block_on(rtl.set_sample_rate(500_000.0)).is_err());
    }

    #[test]
    fn gain_manual_and_auto() {
        let mut rtl = open();
        pollster::block_on(rtl.set_gain(Some(200))).unwrap();
        assert_eq!(rtl.shadow()[0x05 - 5] & 0x1F, 0x10 | 6);
        assert_eq!(rtl.shadow()[0x07 - 5] & 0x1F, 6);
        pollster::block_on(rtl.set_gain(None)).unwrap();
        assert_eq!(rtl.shadow()[0x05 - 5] & 0x10, 0);
        assert_eq!(rtl.shadow()[0x07 - 5] & 0x10, 0x10);
    }

    #[test]
    fn direct_sampling_selects_i_or_q_branch() {
        // §10.1: demod routed to the ADC branch; p0 0x06 picks I (0x80) or Q (0x90).
        let mut rtl = open();
        rtl.usb_mut().writes.clear();
        pollster::block_on(rtl.set_direct_sampling(2)).unwrap(); // Q branch
        let w = &rtl.usb.writes;
        assert!(w.contains(&(0xb120, 0x0011, vec![0x1a])), "p1 0xb1: {w:x?}");
        assert!(w.contains(&(0x1520, 0x0011, vec![0x00])), "p1 0x15: {w:x?}");
        assert!(w.contains(&(0x0820, 0x0010, vec![0x4d])), "p0 0x08: {w:x?}");
        assert!(w.contains(&(0x0620, 0x0010, vec![0x90])), "Q branch: {w:x?}");
        assert_eq!(rtl.direct_sampling, 2);
        // Tuner gain does not apply in direct sampling: a no-op, not an error.
        rtl.usb_mut().writes.clear();
        pollster::block_on(rtl.set_gain(Some(200))).unwrap();
        assert!(rtl.usb.writes.is_empty(), "gain touched the tuner: {:x?}", rtl.usb.writes);

        rtl.usb_mut().writes.clear();
        pollster::block_on(rtl.set_direct_sampling(1)).unwrap(); // I branch
        assert!(
            rtl.usb.writes.contains(&(0x0620, 0x0010, vec![0x80])),
            "I branch: {:x?}",
            rtl.usb.writes
        );
        assert_eq!(rtl.direct_sampling, 1);
    }

    #[test]
    fn unknown_tuner_stays_in_direct_sampling() {
        let usb = FakeUsb { no_tuner: true, ..Default::default() };
        let mut rtl = pollster::block_on(Rtl::open(usb, "Realtek", "RTL2838UHIDIR")).unwrap();
        assert_eq!((rtl.tuner, rtl.direct_sampling), (Tuner::Unknown, 1));
        rtl.usb_mut().writes.clear();
        assert!(pollster::block_on(rtl.set_direct_sampling(0)).is_err());
        assert!(rtl.usb.writes.is_empty(), "wrote to the stick: {:x?}", rtl.usb.writes);
        assert_eq!(rtl.direct_sampling, 1);
        pollster::block_on(rtl.set_direct_sampling(2)).unwrap();
    }

    #[test]
    fn close_turns_the_bias_tee_off() {
        let mut rtl = open();
        pollster::block_on(rtl.set_bias_tee(true)).unwrap();
        rtl.usb_mut().writes.clear();
        pollster::block_on(rtl.close()).unwrap();
        let w = &rtl.usb.writes;
        let off = w.iter().position(|x| *x == (0x3001, 0x0210, vec![0x00])).expect("GPIO 0 low");
        let down = w.iter().position(|x| *x == (0x3000, 0x0210, vec![0x20])).expect("power down");
        assert!(off < down, "{w:x?}");
    }

    /// An E4000 (I2C 0xC8) or FC0012 (0xC6) as a register file: reads give back what was written,
    /// starting from zero with the chip id and, on the E4000, the PLL lock bit. `vco` is what the
    /// FC0012 reports for its VCO voltage. Logs the tuner's register writes.
    pub struct TunerFake {
        addr: u8,
        regs: [u8; 256],
        ptr: u8,
        vco: u8,
        pub log: Vec<(u8, u8)>,
        pub usb: Vec<(u16, u16, Vec<u8>)>,
    }

    impl TunerFake {
        fn e4000() -> Self {
            let mut regs = [0; 256];
            (regs[0x02], regs[0x07]) = (0x40, 0x01);
            TunerFake { addr: 0xC8, regs, ptr: 0, vco: 0x20, log: Vec::new(), usb: Vec::new() }
        }
        fn fc0012() -> Self {
            let mut regs = [0; 256];
            regs[0x00] = 0xA1;
            TunerFake { addr: 0xC6, regs, ptr: 0, vco: 0x20, log: Vec::new(), usb: Vec::new() }
        }
    }

    impl sdr_usb::Control for TunerFake {
        async fn control_in(&mut self, _req: u8, value: u16, index: u16, len: u16) -> Result<Vec<u8>> {
            match index {
                0x0600 if value != self.addr as u16 => Err("i2c nak".into()),
                0x0600 if self.addr == 0xC6 && self.ptr == 0x0E => Ok(vec![self.vco]),
                0x0600 => Ok(vec![self.regs[self.ptr as usize]]),
                _ => Ok(vec![0; len as usize]),
            }
        }
        async fn control_out(&mut self, _req: u8, value: u16, index: u16, data: &[u8]) -> Result<()> {
            if index == 0x0610 {
                if value != self.addr as u16 {
                    return Err("i2c nak".into());
                }
                self.ptr = data[0];
                if let [reg, val] = data {
                    self.regs[*reg as usize] = *val;
                    self.log.push((*reg, *val));
                }
            }
            self.usb.push((value, index, data.to_vec()));
            Ok(())
        }
    }

    /// The I2C writes match those `e4k_init`, `e4k_tune_freq`, `e4000_set_gain` and
    /// `e4k_enable_manual_gain` make on the same register file (the C code compiled with I2C stubs).
    #[test]
    fn e4000_writes_what_the_c_code_writes() {
        let mut rtl = pollster::block_on(Rtl::open(TunerFake::e4000(), "Realtek", "RTL2838UHIDIR")).unwrap();
        assert_eq!(rtl.tuner, Tuner::E4000);
        let init = [
            (0x00, 0x07), (0x05, 0x00), (0x06, 0x00), (0x7A, 0x96), (0x7E, 0x01), (0x7F, 0xFE), (0x82, 0x00), (0x86, 0x50), (0x87, 0x20), (0x88, 0x01),
            (0x9F, 0x7F), (0xA0, 0x07), (0x1D, 0x10), (0x1E, 0x04), (0x1F, 0x1A), (0x1A, 0x09), (0x20, 0x01), (0x16, 0x01), (0x17, 0x02), (0x17, 0x12),
            (0x11, 0xF0), (0x11, 0xFF), (0x12, 0x1F),
        ];
        assert_eq!(rtl.usb.log, init);
        rtl.usb.log.clear();
        pollster::block_on(rtl.set_frequency(433_920_000.0)).unwrap();
        assert_eq!(rtl.usb.log, [(0x0D, 0x02), (0x09, 0x5A), (0x0A, 0x66), (0x0B, 0x66), (0x78, 0x03), (0x07, 0x05), (0x10, 0x03)]);
        rtl.usb.log.clear();
        pollster::block_on(rtl.set_frequency(1_575_420_000.0)).unwrap();
        assert_eq!(rtl.usb.log, [(0x0D, 0x00), (0x09, 0x6D), (0x0A, 0x77), (0x0B, 0x67), (0x78, 0x00), (0x07, 0x01), (0x07, 0x07), (0x10, 0x09)]);
        rtl.usb.log.clear();
        pollster::block_on(rtl.set_gain(Some(420))).unwrap();
        assert_eq!(rtl.usb.log, [(0x1A, 0x00), (0x20, 0x00), (0x14, 0x0E), (0x15, 0x01)]);
        rtl.usb.log.clear();
        pollster::block_on(rtl.set_gain(None)).unwrap();
        assert_eq!(rtl.usb.log, [(0x1A, 0x09), (0x20, 0x01)]);
        rtl.usb.log.clear();
        pollster::block_on(rtl.set_sample_rate(2_400_000.0)).unwrap();
        // From the narrowest filters (0x11 = 0xFF): mixer 2.3, RC 2.6, channel 2.4 MHz.
        assert_eq!(rtl.usb.log, [(0x11, 0xEF), (0x11, 0xEC), (0x12, 0x1A)]);
        // No lock: an error, as in the reference.
        rtl.usb.regs[0x07] = 0x00;
        assert!(pollster::block_on(rtl.set_frequency(100e6)).is_err());
        rtl.usb.log.clear();
        pollster::block_on(rtl.close()).unwrap();
        assert_eq!(rtl.usb.log, [(0x00, 0x05)]); // standby
    }

    /// As above for `fc0012_init`, `fc0012_set_params` (VCO switch included) and `fc0012_set_gain`;
    /// plus librtlsdr's GPIO 6 band switch.
    #[test]
    fn fc0012_writes_what_the_c_code_writes() {
        let mut rtl = pollster::block_on(Rtl::open(TunerFake::fc0012(), "Realtek", "RTL2838UHIDIR")).unwrap();
        assert_eq!(rtl.tuner, Tuner::Fc0012);
        let init: Vec<(u8, u8)> = (1..).zip([0x05, 0x10, 0x00, 0x00, 0x0F, 0x00, 0x20, 0xFF, 0x6E, 0xB8, 0x82, 0xFE, 0x02, 0x00, 0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x04]).collect();
        assert_eq!(rtl.usb.log, init);
        rtl.usb.log.clear();
        pollster::block_on(rtl.set_frequency(433_920_000.0)).unwrap();
        assert_eq!(rtl.usb.log, [(0x01, 0x09), (0x02, 0x1D), (0x03, 0x08), (0x04, 0x88), (0x05, 0x17), (0x06, 0xAA), (0x0E, 0x80), (0x0E, 0x00), (0x0E, 0x00)]);
        assert!(rtl.usb.usb.contains(&(0x3001, 0x0210, vec![0x40])), "GPIO 6 high above 300 MHz");
        rtl.usb.vco = 0x3D;
        rtl.usb.log.clear();
        pollster::block_on(rtl.set_frequency(800e6)).unwrap();
        assert_eq!(rtl.usb.log[9..], [(0x06, 0xA2), (0x0E, 0x80), (0x0E, 0x00)]);
        rtl.usb.regs[0x13] = 0xE5;
        rtl.usb.log.clear();
        pollster::block_on(rtl.set_gain(Some(179))).unwrap();
        pollster::block_on(rtl.set_gain(None)).unwrap();
        assert_eq!(rtl.usb.log, [(0x13, 0xF7)]);
        assert!(pollster::block_on(rtl.set_frequency(1000e6)).is_err());
    }

    #[test]
    fn bias_tee_toggles_gpio0_level() {
        // §10.3: GPIO 0 as output (sys 0x3004/0x3003), then its level in sys 0x3001 bit 0.
        let mut rtl = open();
        rtl.usb_mut().writes.clear();
        pollster::block_on(rtl.set_bias_tee(true)).unwrap();
        assert!(rtl.usb.writes.contains(&(0x3003, 0x0210, vec![0x01])), "GPIO 0 output enable: {:x?}", rtl.usb.writes);
        assert!(rtl.usb.writes.contains(&(0x3001, 0x0210, vec![0x01])), "GPIO 0 high: {:x?}", rtl.usb.writes);
        rtl.usb_mut().writes.clear();
        pollster::block_on(rtl.set_bias_tee(false)).unwrap();
        assert!(rtl.usb.writes.contains(&(0x3001, 0x0210, vec![0x00])), "GPIO 0 low: {:x?}", rtl.usb.writes);
    }

    #[test]
    fn apply_demod_combines_adjacent_fields() {
        let mut r = open();
        pollster::block_on(r.apply_demod(&[
            dvbt::Demod::Field { page: 1, addr: 0x64, len: 1, lsb: 1, width: 3, val: 0x1 },
            dvbt::Demod::Field { page: 1, addr: 0x64, len: 1, lsb: 4, width: 3, val: 0x4 },
        ]))
        .unwrap();
        // (0x1 << 1) | (0x4 << 4) = 0x42: the second write keeps the first field's bits.
        assert_eq!(r.usb.demod.get(&(1, 0x64)), Some(&0x42));
    }

    #[test]
    fn set_frontend_packs_overlapping_rsamp_and_cfreq() {
        let mut r = open();
        pollster::block_on(r.apply_demod(&dvbt::set_frontend(dvbt::Bandwidth::B8))).unwrap();
        // RSAMP 0xC99999<<2 (bytes 0x19f..0x1a2) and CFREQ 0xAEBAF<<4 (bytes 0x19d..0x19f) share byte
        // 0x19f: its high nibble is CFREQ, its low nibble RSAMP, proving the read-modify-write.
        let b = |a| *r.usb.demod.get(&(1, a)).unwrap();
        assert_eq!(
            [b(0x9d), b(0x9e), b(0x9f), b(0xa0), b(0xa1), b(0xa2)],
            [0xAE, 0xBA, 0xF3, 0x26, 0x66, 0x64]
        );
    }

    #[test]
    fn dvbt_configure_needs_fc0013_then_programs_the_front_end() {
        let mut r = open(); // detects an R820T
        assert!(pollster::block_on(r.dvbt_configure(474_000_000.0, dvbt::Bandwidth::B8)).is_err());
        r.tuner = Tuner::Fc0013;
        pollster::block_on(r.dvbt_configure(474_000_000.0, dvbt::Bandwidth::B8)).unwrap();
        assert_eq!(r.usb.demod.get(&(1, 0x9f)), Some(&0xF3)); // the front end's RSAMP/CFREQ landed
    }
}
