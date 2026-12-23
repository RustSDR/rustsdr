//! A simulated ATS-Mini firmware on a byte port: for the tests and the demo ATS-Mini. It answers
//! the keys the way the firmware's remote does (see [`crate::proto`]) and prints its status line
//! every 500 ms while the log is on. It records every byte it was sent.

use crate::link::Port;
use crate::proto::{BANDS, Layout, Mode};
use std::sync::{Arc, Mutex};

const AM_STEPS: [(&str, f64); 7] = [("1k", 1e3), ("5k", 5e3), ("9k", 9e3), ("10k", 10e3), ("50k", 50e3), ("100k", 100e3), ("1M", 1e6)];
/// SSB skips the coarse AM steps and goes on to the fine ones.
const SSB_STEPS: [(&str, f64); 9] = [("1k", 1e3), ("5k", 5e3), ("9k", 9e3), ("10k", 10e3), ("10Hz", 10.0), ("25Hz", 25.0), ("50Hz", 50.0), ("0.1k", 100.0), ("0.5k", 500.0)];
const FM_STEPS: [(&str, f64); 4] = [("50k", 50e3), ("100k", 100e3), ("200k", 200e3), ("1M", 1e6)];

pub struct Mock {
    pub version: u32,
    pub layout: Layout,
    pub band: usize,
    pub mode: Mode,
    pub dial_hz: f64,
    pub step: usize,
    pub logging: bool,
    pub rssi: u8,
    /// Ignores every key and never prints: the remote is switched off.
    pub deaf: bool,
    /// Every byte received.
    pub got: Vec<u8>,
    seq: u8,
    next_print: f64,
    out: Vec<u8>,
    command: Vec<u8>,
}

impl Default for Mock {
    /// The state of the real receiver the remote was first tried on: firmware 211 (the 14-field
    /// build), ALL band, AM, 13 920 kHz, 10 kHz step.
    fn default() -> Self {
        Self {
            version: 211,
            layout: Layout::Fields14,
            band: 1,
            mode: Mode::Am,
            dial_hz: 13_920_000.0,
            step: 3,
            logging: false,
            rssi: 15,
            deaf: false,
            got: Vec::new(),
            seq: 0,
            next_print: 0.0,
            out: Vec::new(),
            command: Vec::new(),
        }
    }
}

impl Mock {
    pub fn shared(m: Mock) -> Arc<Mutex<Mock>> {
        Arc::new(Mutex::new(m))
    }

    fn steps(&self) -> &'static [(&'static str, f64)] {
        match self.mode {
            Mode::Fm => &FM_STEPS,
            Mode::Lsb | Mode::Usb => &SSB_STEPS,
            Mode::Am => &AM_STEPS,
        }
    }

    /// Prints a status line when one is due.
    pub fn tick(&mut self, now: f64) {
        if self.logging && !self.deaf && now >= self.next_print {
            self.next_print = now + 0.5;
            self.seq = self.seq.wrapping_add(1);
            let line = self.status_line();
            self.out.extend_from_slice(line.as_bytes());
        }
    }

    /// The knob turned by hand, `n` steps.
    pub fn turn_knob(&mut self, n: i32) {
        let (_, lo, hi, ..) = BANDS[self.band];
        let step = self.steps()[self.step.min(self.steps().len() - 1)].1;
        self.dial_hz = (self.dial_hz + n as f64 * step).clamp(lo, hi);
    }

    pub fn status_line(&self) -> String {
        let (freq, bfo) = if self.mode == Mode::Fm {
            ((self.dial_hz / 10e3).round(), 0.0)
        } else {
            let khz = (self.dial_hz / 1e3).round();
            (khz, self.dial_hz - khz * 1e3)
        };
        let (band, mode, step) = (BANDS[self.band].0, self.mode.name(), self.steps()[self.step].0);
        let (rssi, seq) = (self.rssi, self.seq);
        match self.layout {
            Layout::Fields13 => format!("{},{freq},{bfo},{band},{mode},{step},3.0k,0,35,{rssi},1,4.83,{seq}\r\n", self.version),
            Layout::Fields14 => format!("{},{freq},{bfo},0,{band},{mode},{step},3.0k,0,35,{rssi},1,4.83,{seq}\r\n", self.version),
            Layout::Fields15 => format!("{},{freq},{bfo},0,{band},{mode},{step},3.0k,0,35,{rssi},{},1,4.83,{seq}\r\n", self.version, rssi / 2),
            Layout::Old15 => {
                let m = Mode::ALL.iter().position(|m| *m == self.mode).unwrap_or(0);
                format!("{},{freq},{bfo},{band},{m},1,0,4,4,0,35,{rssi},1,2100,{seq}\r\n", self.version)
            }
        }
    }

    fn select_band(&mut self, i: usize) {
        let (_, _, _, start, mode) = BANDS[i];
        (self.band, self.mode, self.dial_hz) = (i, mode, start);
        self.step = if mode == Mode::Fm { 1 } else { 3 };
    }

    fn key(&mut self, b: u8) {
        if !self.command.is_empty() {
            if b == b'\r' || b == b'\n' {
                let text = String::from_utf8_lossy(&self.command[1..]).into_owned();
                self.command.clear();
                let (_, lo, hi, ..) = BANDS[self.band];
                match text.parse::<f64>() {
                    Ok(hz) if (lo..=hi).contains(&hz) => self.dial_hz = hz,
                    _ => self.out.extend_from_slice(b"\r\nError: Frequency is out of range for the current band\r\n"),
                }
            } else {
                self.command.push(b);
            }
            return;
        }
        let (up, down) = self.layout.turn_keys();
        let n = BANDS.len();
        match b {
            b't' => self.logging = !self.logging,
            k if k == up => self.turn_knob(1),
            k if k == down => self.turn_knob(-1),
            b'B' => self.select_band((self.band + 1) % n),
            b'b' => self.select_band((self.band + n - 1) % n),
            b'M' | b'm' if self.mode != Mode::Fm => {
                let order = [Mode::Lsb, Mode::Usb, Mode::Am];
                let i = order.iter().position(|m| *m == self.mode).unwrap_or(0);
                self.mode = order[(i + if b == b'M' { 1 } else { 2 }) % 3];
                self.step = self.step.min(self.steps().len() - 1);
            }
            b'S' => self.step = (self.step + 1) % self.steps().len(),
            b's' => self.step = (self.step + self.steps().len() - 1) % self.steps().len(),
            b'F' if self.version >= crate::proto::FIRST_DIRECT_SET => self.command.push(b),
            _ => {}
        }
    }
}

/// The simulated radio as a port.
pub struct MockPort(pub Arc<Mutex<Mock>>);

impl Port for MockPort {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let n = m.out.len().min(buf.len());
        buf[..n].copy_from_slice(&m.out[..n]);
        m.out.drain(..n);
        Ok(n)
    }

    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.got.extend_from_slice(bytes);
        if !m.deaf {
            for &b in bytes {
                m.key(b);
            }
        }
        Ok(())
    }
}
