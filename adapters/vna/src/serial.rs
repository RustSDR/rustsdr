//! The desktop's serial port (serialport): finding NanoVNAs by their USB ids, and the byte link.

use std::io::{ErrorKind, Read, Write};
use std::time::Duration;

pub struct Serial(Box<dyn serialport::SerialPort>);

/// The serial ports with a NanoVNA's USB ids. On macOS only the `cu.` name of each (the `tty.`
/// one waits for a modem carrier).
pub fn find() -> Vec<String> {
    let ports = serialport::available_ports().unwrap_or_default();
    ports
        .into_iter()
        .filter(|p| matches!(&p.port_type, serialport::SerialPortType::UsbPort(u) if u.vid == super::VID && u.pid == super::PID))
        .map(|p| p.port_name)
        .filter(|n| !(cfg!(target_os = "macos") && n.starts_with("/dev/tty.")))
        .collect()
}

pub fn open(name: &str) -> Result<Serial, String> {
    // A USB CDC port ignores the baud rate; 115200 is what the NanoVNA tools set.
    let mut p = serialport::new(name, 115_200)
        .timeout(Duration::from_millis(50))
        .open()
        .map_err(|e| format!("Could not open {name}: {e} (is another program using the analyser?)"))?;
    _ = p.write_data_terminal_ready(true);
    Ok(Serial(p))
}

impl Serial {
    pub(crate) fn write(&mut self, data: &[u8]) -> Result<(), String> {
        self.0.write_all(data).and_then(|()| self.0.flush()).map_err(|e| format!("The analyser's port failed: {e}"))
    }

    pub(crate) fn read(&mut self, buf: &mut [u8], ms: u32) -> Result<usize, String> {
        _ = self.0.set_timeout(Duration::from_millis(u64::from(ms.max(1))));
        match self.0.read(buf) {
            Ok(n) => Ok(n),
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) => Ok(0),
            Err(e) => Err(format!("The analyser's port failed (unplugged?): {e}")),
        }
    }
}

/// Analyse antenna on the first NanoVNA found: what it is, and the report. Blocks for a few seconds.
pub fn analyse_antenna() -> Result<(String, crate::analyse::Report), String> {
    let name = find().into_iter().next().ok_or("No NanoVNA found (USB 0483:5740): plug it in and switch it on")?;
    let mut sh = crate::Shell::new(crate::Device::Serial(open(&name)?));
    pollster::block_on(sh.connect())?;
    let mut all = Vec::new();
    for span in crate::analyse::plan(crate::analyse::max_hz(&sh.about)) {
        all.extend(pollster::block_on(sh.sweep(&span, false))?);
    }
    Ok((sh.about.clone(), crate::analyse::analyse(&all)))
}

/// With a NanoVNA plugged in: `cargo test --release -p sdr-vna -- --ignored --nocapture live_nanovna`.
#[test]
#[ignore]
fn live_nanovna() {
    let ports = find();
    println!("NanoVNA ports: {ports:?}");
    let name = ports.first().expect("no NanoVNA found (USB 0483:5740)");
    let mut sh = super::Shell::new(super::Device::Serial(open(name).unwrap()));
    pollster::block_on(sh.connect()).unwrap();
    println!("{}", sh.about);
    // 1–30 MHz in 3 segments, with S21.
    let span = super::Span { start_hz: 1_000_000, stop_hz: 30_000_000, points: 251 };
    let p = pollster::block_on(sh.sweep(&span, true)).unwrap();
    assert_eq!(p.len(), 251);
    assert_eq!((p[0].hz, p[250].hz), (1e6, 30e6));
    assert!(p.iter().all(|p| p.s11.norm() < 1.2 && p.s21.is_some()), "a reflection above 1: calibrate the analyser");
    let best = super::rf::min_swr(&p).unwrap();
    println!("lowest SWR {:.2} at {:.3} MHz", super::rf::swr(p[best].s11), p[best].hz / 1e6);
}

/// With an antenna on a NanoVNA's port 1: `cargo test --release -p sdr-vna -- --ignored --nocapture live_analyse_antenna`.
#[test]
#[ignore]
fn live_analyse_antenna() {
    let (about, r) = analyse_antenna().unwrap();
    println!("{about}\n{}", r.text.join("\n\n"));
}
