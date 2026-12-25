//! Antenna analyser: the NanoVNA family (NanoVNA-H and -H4 with their stock firmware, NanoVNA-X) over
//! its USB serial shell, a simulated analyser for the demo and the tests, and the maths in [`rf`].
//!
//! The shell, as the firmware has it: the host sends a command line ending in `\r`; the analyser
//! echoes what it receives, then `\r\n`, then the command's output with `\r\n` line ends, then the
//! prompt `ch> ` (no newline after it). `scan {start} {stop} {points} {mask}` measures and sends
//! one line per point (mask bit 0: frequency, bit 1: S11 re/im, bit 2: S21 re/im); `scan_bin`
//! (NanoVNA-X) sends the same as little-endian binary after a header of mask (bit 7 set) and point
//! count, u16 each. Firmware without `scan` takes `sweep`, `frequencies` and `data 0`/`data 1`.
//! A NanoVNA-X stops writing when the host has not read for a second and stays quiet until the
//! next command, so a stalled transfer is ended here by a timeout, an empty line and the prompt.
//!
// Ported from NanoVNA-X src/sys/shell_commands.c, src/sys/shell_service.c, include/sys/shell_service.h
// (GPL-3.0-or-later), © 2019-2024 the NanoVNA-X contributors, © 2024 momentics: the prompt, echo and
// line ends, the scan masks and the scan_bin layout, the stall handling.
// Ported from NanoVNA Saver src/NanoVNASaver/Hardware/Hardware.py, VNA.py, NanoVNA.py (GPL-3.0-or-later),
// © 2019, 2020 Rune B. Broberg, © 2020, 2021 NanoVNA-Saver Authors: the USB ids, skipping the echo, the
// scan-mask and sweep/data paths.

pub mod analyse;
pub mod radio;
pub mod rf;
pub mod sim;
#[cfg(not(target_arch = "wasm32"))]
pub mod serial;
#[cfg(target_arch = "wasm32")]
pub mod web;
mod link;

pub use link::{Device, Link, MaybeSend, Reply};
pub use num_complex::Complex64 as C64;
use serde::{Deserialize, Serialize};

/// The USB CDC ids every NanoVNA-H, -H4 and NanoVNA-X has (STMicroelectronics' virtual COM port).
pub const VID: u16 = 0x0483;
pub const PID: u16 = 0x5740;
pub const PROMPT: &[u8] = b"ch> ";
/// Points per `scan`: what every model takes; longer sweeps are stitched from such segments.
pub const SEGMENT: usize = 101;

/// How long the analyser may stay quiet (ms): before a sweep's first data (it measures first, and a
/// narrow IF bandwidth is slow), and otherwise.
const FIRST_MS: u32 = 20_000;
const IDLE_MS: u32 = 1_500;
/// One read waits at most this long.
const STEP_MS: u32 = 50;

/// A byte link to the analyser: a serial port, WebSerial, or the simulator.
#[allow(async_fn_in_trait)]
pub trait Port {
    async fn write(&mut self, data: &[u8]) -> Result<(), String>;
    /// What has arrived, waiting at most `ms` for it; 0 when nothing came in that time.
    async fn read(&mut self, buf: &mut [u8], ms: u32) -> Result<usize, String>;
}

/// One measured frequency: the reflection at port 1 and, when asked for, the transmission to port 2.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub hz: f64,
    pub s11: C64,
    pub s21: Option<C64>,
}

/// A sweep: `points` evenly spaced frequencies from `start_hz` to `stop_hz`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Span {
    pub start_hz: u64,
    pub stop_hz: u64,
    pub points: usize,
}

/// The `scan`s a span takes: (start, stop, points) of segments of at most [`SEGMENT`] points that
/// together make the span's even grid.
pub fn segments(s: &Span) -> Vec<(u64, u64, usize)> {
    let n = s.points.max(2);
    let m = n.div_ceil(SEGMENT);
    let step = s.stop_hz.saturating_sub(s.start_hz) as f64 / (n - 1) as f64;
    let f = |i: usize| s.start_hz + (step * i as f64).round() as u64;
    let mut i = 0;
    (0..m)
        .map(|k| {
            let len = n / m + usize::from(k < n % m);
            let seg = (f(i), f(i + len - 1), len);
            i += len;
            seg
        })
        .collect()
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn lines(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes).split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

const STALLED: &str = "The analyser stopped sending in the middle of an answer (USB stalled or unplugged); it was reset, so try again";

/// The analyser's command shell over a [`Port`].
pub struct Shell<P> {
    port: P,
    rx: Vec<u8>,
    /// What it is: the board and firmware version.
    pub about: String,
    has_scan: bool,
    has_bin: bool,
}

impl<P: Port> Shell<P> {
    pub fn new(port: P) -> Self {
        Self { port, rx: Vec::new(), about: String::new(), has_scan: false, has_bin: false }
    }

    /// Gets the prompt with an empty line, then asks what it is and which commands it has.
    pub async fn connect(&mut self) -> Result<(), String> {
        self.drain().await?;
        self.port.write(b"\r").await?;
        if self.wait(prompt, IDLE_MS, IDLE_MS).await.is_err() {
            let got = String::from_utf8_lossy(&self.rx).trim().chars().take(40).collect::<String>();
            return Err(if got.is_empty() {
                "No answer on this port: is it a NanoVNA, switched on?".into()
            } else {
                format!("This port answers, but not like a NanoVNA (no \"ch>\" prompt; it said \"{got}\")")
            });
        }
        let version = self.exec("version").await?.into_iter().next().unwrap_or_default();
        let info = self.exec("info").await?;
        let help = self.exec("help").await?.join(" ");
        let has = |c: &str| help.split_whitespace().any(|w| w == c);
        (self.has_scan, self.has_bin) = (has("scan"), has("scan_bin"));
        let board = info.iter().find_map(|l| l.strip_prefix("Board: ")).or(info.first().map(String::as_str)).unwrap_or("NanoVNA");
        self.about = format!("{board}, firmware {version}");
        Ok(())
    }

    /// Measures a whole span, in segments of at most [`SEGMENT`] points.
    pub async fn sweep(&mut self, span: &Span, s21: bool) -> Result<Vec<Point>, String> {
        let mut out = Vec::with_capacity(span.points);
        for (a, b, n) in segments(span) {
            let seg = match self.segment(a, b, n, s21).await {
                Ok(p) => p,
                Err(e) => {
                    self.resync().await;
                    return Err(e);
                }
            };
            out.extend(seg);
        }
        Ok(out)
    }

    /// A command's output lines.
    pub async fn exec(&mut self, cmd: &str) -> Result<Vec<String>, String> {
        self.exec_waiting(cmd, IDLE_MS).await
    }

    async fn exec_waiting(&mut self, cmd: &str, first_ms: u32) -> Result<Vec<String>, String> {
        self.send(cmd).await?;
        match self.wait(prompt, first_ms, IDLE_MS).await {
            Ok(out) => Ok(lines(&out)),
            Err(e) => {
                self.resync().await;
                Err(e)
            }
        }
    }

    async fn segment(&mut self, a: u64, b: u64, n: usize, s21: bool) -> Result<Vec<Point>, String> {
        let mask = 0b011 | if s21 { 0b100 } else { 0 };
        if self.has_bin {
            self.send(&format!("scan_bin {a} {b} {n} {mask}")).await?;
            let head = self.wait(exactly(4), FIRST_MS, IDLE_MS).await?;
            if u16::from_le_bytes([head[0], head[1]]) != mask | 0x80 || usize::from(u16::from_le_bytes([head[2], head[3]])) != n {
                // Not data: a message such as "start frequency out of range".
                let rest = self.wait(prompt, IDLE_MS, IDLE_MS).await.unwrap_or_default();
                return Err(said(&lines(&[head, rest].concat())));
            }
            let rec = if s21 { 20 } else { 12 };
            let body = self.wait(exactly(n * rec), IDLE_MS, IDLE_MS).await?;
            self.wait(prompt, IDLE_MS, IDLE_MS).await?;
            let f32_at = |r: &[u8], i: usize| f64::from(f32::from_le_bytes([r[i], r[i + 1], r[i + 2], r[i + 3]]));
            return Ok(body
                .chunks_exact(rec)
                .map(|r| Point {
                    hz: f64::from(u32::from_le_bytes([r[0], r[1], r[2], r[3]])),
                    s11: C64::new(f32_at(r, 4), f32_at(r, 8)),
                    s21: s21.then(|| C64::new(f32_at(r, 12), f32_at(r, 16))),
                })
                .collect());
        }
        if self.has_scan {
            let out = self.exec_waiting(&format!("scan {a} {b} {n} {mask}"), FIRST_MS).await?;
            let pts: Option<Vec<Point>> = out
                .iter()
                .map(|l| {
                    let v: Vec<f64> = l.split_whitespace().map(str::parse).collect::<Result<_, _>>().ok()?;
                    match (v.as_slice(), s21) {
                        ([f, a, b], false) => Some(Point { hz: *f, s11: C64::new(*a, *b), s21: None }),
                        ([f, a, b, c, d], true) => Some(Point { hz: *f, s11: C64::new(*a, *b), s21: Some(C64::new(*c, *d)) }),
                        _ => None,
                    }
                })
                .collect();
            let pts = pts.ok_or_else(|| said(&out))?;
            return if pts.len() == n { Ok(pts) } else { Err(format!("The analyser sent {} of {n} points; try again", pts.len())) };
        }
        // Older firmware: set the sweep, then read it back.
        let set = self.exec(&format!("sweep {a} {b} {n}")).await?;
        if !set.is_empty() {
            return Err(said(&set));
        }
        let freqs: Vec<f64> = self.exec("frequencies").await?.iter().filter_map(|l| l.parse().ok()).collect();
        let pairs = |out: Vec<String>| -> Vec<C64> {
            out.iter()
                .filter_map(|l| {
                    let mut it = l.split_whitespace().map(|v| v.parse::<f64>());
                    Some(C64::new(it.next()?.ok()?, it.next()?.ok()?))
                })
                .collect()
        };
        let d0 = pairs(self.exec_waiting("data 0", FIRST_MS).await?);
        let d1 = if s21 { Some(pairs(self.exec("data 1").await?)) } else { None };
        if freqs.len() != n || d0.len() != n || d1.as_ref().is_some_and(|d| d.len() != n) {
            return Err(format!("The analyser sent {} values for {} of {n} frequencies; try again", d0.len(), freqs.len()));
        }
        Ok(freqs.iter().enumerate().map(|(i, &hz)| Point { hz, s11: d0[i], s21: d1.as_ref().map(|d| d[i]) }).collect())
    }

    /// Sends a command line and reads its echo.
    async fn send(&mut self, cmd: &str) -> Result<(), String> {
        self.drain().await?;
        self.port.write(format!("{cmd}\r").as_bytes()).await?;
        let echo = self.wait(|rx| find(rx, b"\r\n").map(|i| (i, i + 2)), IDLE_MS, IDLE_MS).await?;
        if String::from_utf8_lossy(&echo).trim() == cmd {
            Ok(())
        } else {
            self.resync().await;
            Err(format!("The analyser did not echo \"{cmd}\" (it sent \"{}\"); try again", String::from_utf8_lossy(&echo).trim()))
        }
    }

    /// Reads until `done` finds the end in what has arrived ((bytes to return, bytes to consume));
    /// fails after `first_ms` of silence before anything came, or `idle_ms` once data flows.
    async fn wait(&mut self, done: impl Fn(&[u8]) -> Option<(usize, usize)>, first_ms: u32, idle_ms: u32) -> Result<Vec<u8>, String> {
        let (mut quiet, mut flowing) = (0, false);
        loop {
            if let Some((take, used)) = done(&self.rx) {
                let out = self.rx[..take].to_vec();
                self.rx.drain(..used);
                return Ok(out);
            }
            if quiet >= if flowing { idle_ms } else { first_ms } {
                return Err(STALLED.into());
            }
            let mut buf = [0u8; 1024];
            let n = self.port.read(&mut buf, STEP_MS).await?;
            self.rx.extend_from_slice(&buf[..n]);
            if n == 0 {
                quiet += STEP_MS;
            } else {
                (quiet, flowing) = (0, true);
            }
        }
    }

    /// Throws away whatever is waiting.
    async fn drain(&mut self) -> Result<(), String> {
        self.rx.clear();
        let mut buf = [0u8; 1024];
        for _ in 0..64 {
            if self.port.read(&mut buf, 0).await? == 0 {
                break;
            }
        }
        Ok(())
    }

    /// After a stall or a wrong answer: an empty line gets a fresh prompt.
    async fn resync(&mut self) {
        self.rx.clear();
        if self.port.write(b"\r").await.is_ok() {
            _ = self.wait(prompt, IDLE_MS, IDLE_MS).await;
        }
        self.rx.clear();
    }
}

fn prompt(rx: &[u8]) -> Option<(usize, usize)> {
    find(rx, PROMPT).map(|i| (i, i + PROMPT.len()))
}

fn exactly(n: usize) -> impl Fn(&[u8]) -> Option<(usize, usize)> {
    move |rx| (rx.len() >= n).then_some((n, n))
}

fn said(out: &[String]) -> String {
    match out.first() {
        Some(l) => format!("The analyser said: {l}"),
        None => "The analyser sent nothing".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::sim::{Fault, Load, Sim};
    use super::*;

    fn shell(fault: Fault) -> Shell<Sim> {
        let mut s = Sim::new(Load::Matched.shared());
        s.fault = fault;
        Shell::new(s)
    }

    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        pollster::block_on(f)
    }

    #[test]
    fn segments_make_the_even_grid() {
        let s = Span { start_hz: 1_000_000, stop_hz: 31_000_000, points: 301 };
        let seg = segments(&s);
        assert_eq!(seg, vec![(1_000_000, 11_000_000, 101), (11_100_000, 21_000_000, 100), (21_100_000, 31_000_000, 100)]);
        assert_eq!(segments(&Span { points: 101, ..s }), vec![(1_000_000, 31_000_000, 101)]);
        assert_eq!(segments(&Span { points: 102, ..s }).iter().map(|x| x.2).collect::<Vec<_>>(), [51, 51]);
    }

    #[test]
    fn every_firmware_kind_sweeps() {
        let span = Span { start_hz: 14_000_000, stop_hz: 14_350_000, points: 251 };
        for fault in [Fault::None, Fault::TextOnly, Fault::OldFirmware] {
            let mut sh = shell(fault);
            run(sh.connect()).unwrap();
            assert!(sh.about.contains("NanoVNA"), "{}", sh.about);
            let p = run(sh.sweep(&span, true)).unwrap();
            assert_eq!(p.len(), 251, "{fault:?}");
            assert_eq!(p[0].hz, 14e6);
            assert!(p.iter().all(|p| p.s11.norm() < 1e-3 && p.s21.is_some()), "{fault:?}");
            assert_eq!(p[250].hz, 14.35e6);
            assert!(p.windows(2).all(|w| (w[1].hz - w[0].hz - 1400.0).abs() < 1.0), "even grid");
            // S11 only.
            assert!(run(sh.sweep(&span, false)).unwrap().iter().all(|p| p.s21.is_none()));
        }
    }

    #[test]
    fn wrong_prompt_is_not_a_nanovna() {
        let e = run(shell(Fault::WrongPrompt).connect()).unwrap_err();
        assert!(e.contains("not like a NanoVNA") && e.contains("nsh>"), "{e}");
    }

    #[test]
    fn stalled_transfer_times_out_and_recovers() {
        let span = Span { start_hz: 1_000_000, stop_hz: 30_000_000, points: 101 };
        for fault in [Fault::StallAfter(300), Fault::TextStallAfter(300)] {
            let mut sh = shell(fault);
            run(sh.connect()).unwrap();
            let e = run(sh.sweep(&span, false)).unwrap_err();
            assert!(e.contains("stopped sending"), "{fault:?}: {e}");
            // The shell answers again: the next sweep works.
            sh.port.fault = Fault::None;
            assert_eq!(run(sh.sweep(&span, false)).unwrap().len(), 101);
        }
    }

    #[test]
    fn partial_transfer_is_refused() {
        let mut sh = shell(Fault::DropPoint);
        run(sh.connect()).unwrap();
        let e = run(sh.sweep(&Span { start_hz: 1_000_000, stop_hz: 2_000_000, points: 50 }, false)).unwrap_err();
        assert!(e.contains("49 of 50"), "{e}");
    }

    #[test]
    fn device_errors_are_shown() {
        // 10 kHz is below the NanoVNA-X's 50 kHz.
        let mut sh = shell(Fault::None);
        run(sh.connect()).unwrap();
        let e = run(sh.sweep(&Span { start_hz: 10_000, stop_hz: 2_000_000, points: 11 }, false)).unwrap_err();
        assert!(e.contains("out of range"), "{e}");
        let mut sh = shell(Fault::TextOnly);
        run(sh.connect()).unwrap();
        assert!(run(sh.sweep(&Span { start_hz: 10_000, stop_hz: 2_000_000, points: 11 }, false)).unwrap_err().contains("out of range"));
    }
}
