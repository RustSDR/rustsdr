//! A simulated NanoVNA: it answers like the firmware's shell (echo, `\r\n` line ends, the `ch> `
//! prompt, `scan`, `scan_bin`, `sweep`/`frequencies`/`data`) with an ideal calibration, and has
//! one of four things on its port: a dipole for 20 m on 10 m of coax, an open, a short or a 50 Ω
//! load. Faults for the tests: firmware without binary or `scan`, a stalled or short transfer, a
//! port that is not a NanoVNA.
//
// Ported from NanoVNA-X src/sys/shell_commands.c (cmd_scan, cmd_scan_bin, cmd_sweep, cmd_data) and
// src/sys/shell_service.c (GPL-3.0-or-later), © 2019-2024 the NanoVNA-X contributors, © 2024 momentics:
// what the shell answers, its range messages, and staying quiet after a stall until the next line.

use super::{C64, Port, rf};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    Dipole,
    Open,
    Short,
    Matched,
}

impl Load {
    pub const ALL: [Load; 4] = [Load::Dipole, Load::Open, Load::Short, Load::Matched];

    pub fn name(self) -> &'static str {
        match self {
            Load::Dipole => "Dipole for 20 m on 10 m of coax",
            Load::Open => "Open",
            Load::Short => "Short",
            Load::Matched => "50 Ω load",
        }
    }

    /// A switch the app and the simulator share (what is on the port).
    pub fn shared(self) -> Arc<AtomicU8> {
        Arc::new(AtomicU8::new(self as u8))
    }

    pub fn get(a: &AtomicU8) -> Load {
        Load::ALL[usize::from(a.load(Ordering::Relaxed)).min(3)]
    }

    pub fn set(self, a: &AtomicU8) {
        a.store(self as u8, Ordering::Relaxed);
    }

    /// The reflection at the analyser's port at `hz`.
    pub fn gamma(self, hz: f64) -> C64 {
        match self {
            Load::Open => C64::new(1.0, 0.0),
            Load::Short => C64::new(-1.0, 0.0),
            Load::Matched => C64::new(0.0, 0.0),
            Load::Dipole => {
                // Near resonance a dipole is R + jX with X ≈ Za·(π/2)·(f/f0 − 1); 60 Ω at 14.2 MHz.
                let z = C64::new(60.0, 600.0 * std::f64::consts::FRAC_PI_2 * (hz / 14.2e6 - 1.0));
                // RG-58: velocity 0.66, about 4.6 dB per 100 m at 10 MHz, rising with √f.
                let loss = 10.0 * 0.0146 * (hz / 1e6).sqrt();
                rf::line(rf::gamma(z), hz, 10.0, 0.66, loss)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    None,
    /// Firmware with `scan` but no `scan_bin`.
    TextOnly,
    /// Firmware without `scan`: `sweep`, `frequencies`, `data`.
    OldFirmware,
    /// Some other device's shell.
    WrongPrompt,
    /// The binary scan stops after this many bytes, until the next command.
    StallAfter(usize),
    /// The text scan stops after this many bytes.
    TextStallAfter(usize),
    /// The text scan leaves out its last point.
    DropPoint,
}

pub struct Sim {
    load: Arc<AtomicU8>,
    pub fault: Fault,
    line: Vec<u8>,
    skip_lf: bool,
    out: VecDeque<u8>,
    sweep: (u64, u64, usize),
    /// Output failed mid-answer: nothing is sent (not even the echo) until the next line.
    stalled: bool,
}

impl Sim {
    pub fn new(load: Arc<AtomicU8>) -> Self {
        Self { load, fault: Fault::None, line: Vec::new(), skip_lf: false, out: VecDeque::new(), sweep: (50_000, 900_000_000, 101), stalled: false }
    }

    fn put(&mut self, s: &str) {
        self.out.extend(s.as_bytes());
    }

    fn binary(&self) -> bool {
        matches!(self.fault, Fault::None | Fault::StallAfter(_))
    }

    fn freqs(&self) -> Vec<u64> {
        let (a, b, n) = self.sweep;
        (0..n as u64).map(|i| a + (b - a) * i / (n as u64 - 1).max(1)).collect()
    }

    fn run(&mut self, line: &str) {
        let w: Vec<&str> = line.split_whitespace().collect();
        let num = |i: usize| w.get(i).and_then(|v| v.parse::<u64>().ok());
        let load = Load::get(&self.load);
        let s21 = C64::new(1e-3, 0.0);
        match w.as_slice() {
            [] => {}
            ["version"] => self.put(if self.fault == Fault::OldFirmware { "0.4.5\r\n" } else { "1.2.40\r\n" }),
            ["info"] => self.put("Board: NanoVNA-H 4 (simulated)\r\nVersion: 1.2.40 [p:401]\r\n"),
            ["help"] => {
                let scan = match self.fault {
                    Fault::OldFirmware => "",
                    _ if self.binary() => " scan scan_bin",
                    _ => " scan",
                };
                let h = format!("Commands: help info version sweep frequencies data{scan} pause resume\r\n");
                self.put(&h);
            }
            ["sweep", ..] if w.len() == 4 => self.sweep = (num(1).unwrap_or(0), num(2).unwrap_or(0), num(3).unwrap_or(101) as usize),
            ["frequencies"] => {
                let t: String = self.freqs().iter().map(|f| format!("{f}\r\n")).collect();
                self.put(&t);
            }
            ["data", ch] => {
                let t: String = self.freqs().iter().map(|&f| {
                    let g = if *ch == "1" { s21 } else { load.gamma(f as f64) };
                    format!("{:.6} {:.6}\r\n", g.re, g.im)
                }).collect();
                self.put(&t);
            }
            [cmd @ ("scan" | "scan_bin"), ..] if (*cmd == "scan" && self.fault != Fault::OldFirmware) || self.binary() => {
                let (a, b, n, mask) = (num(1).unwrap_or(0), num(2).unwrap_or(0), num(3).unwrap_or(101), num(4).unwrap_or(0));
                if a < 50_000 || b > 2_700_000_000 || a > b {
                    let t = format!("start frequency out of range (50kHz-2.7GHz): {a} Hz\r\n");
                    return self.put(&t);
                }
                if !(2..=401).contains(&n) {
                    return self.put("sweep points exceeds range 401\r\n");
                }
                self.sweep = (a, b, n as usize);
                let mut out = Vec::new();
                let pts = self.freqs();
                let count = if self.fault == Fault::DropPoint { pts.len() - 1 } else { pts.len() };
                if *cmd == "scan_bin" {
                    out.extend((mask as u16 | 0x80).to_le_bytes());
                    out.extend((n as u16).to_le_bytes());
                }
                for &f in &pts[..count] {
                    let g = load.gamma(f as f64);
                    if *cmd == "scan_bin" {
                        out.extend((f as u32).to_le_bytes());
                        for v in [g.re, g.im, s21.re, s21.im].iter().take(if mask & 4 != 0 { 4 } else { 2 }) {
                            out.extend((*v as f32).to_le_bytes());
                        }
                    } else {
                        let mut t = format!("{f} {:.6} {:.6}", g.re, g.im);
                        if mask & 4 != 0 {
                            t += &format!(" {:.6} {:.6}", s21.re, s21.im);
                        }
                        out.extend(t.as_bytes());
                        out.extend(b"\r\n");
                    }
                }
                if let Fault::StallAfter(k) | Fault::TextStallAfter(k) = self.fault {
                    // The firmware gives up on a host that stopped reading and stays quiet until the next command.
                    out.truncate(k);
                    self.stalled = true;
                }
                self.out.extend(out);
            }
            _ => {
                let t = format!("{}?\r\n", w[0]);
                self.put(&t);
            }
        }
    }
}

impl Port for Sim {
    async fn write(&mut self, data: &[u8]) -> Result<(), String> {
        for &c in data {
            if std::mem::take(&mut self.skip_lf) && c == b'\n' {
                continue;
            }
            if c == b'\r' || c == b'\n' {
                self.skip_lf = c == b'\r';
                let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).to_string();
                if self.fault == Fault::WrongPrompt {
                    self.put("\r\nnsh> ");
                    continue;
                }
                if !std::mem::take(&mut self.stalled) {
                    self.put("\r\n");
                }
                self.run(&line);
                if !self.stalled {
                    self.put("ch> ");
                }
            } else if self.fault != Fault::WrongPrompt {
                if !self.stalled {
                    self.out.push_back(c);
                }
                self.line.push(c);
            }
        }
        Ok(())
    }

    async fn read(&mut self, buf: &mut [u8], _ms: u32) -> Result<usize, String> {
        let n = buf.len().min(self.out.len());
        for (b, v) in buf.iter_mut().zip(self.out.drain(..n)) {
            *b = v;
        }
        Ok(n)
    }
}
