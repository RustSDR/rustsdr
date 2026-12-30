//! The board's USB serial port: 9600 baud 8N1 (spec §1).

use std::io::{ErrorKind, Read, Write};
use std::time::Duration;

pub struct Serial(Box<dyn serialport::SerialPort>);

/// Every USB serial port: the board's USB ids are not documented, so the user picks. On macOS only
/// the `cu.` name of each (the `tty.` one waits for a modem carrier).
pub fn candidates() -> Vec<String> {
    let mut v: Vec<String> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| matches!(p.port_type, serialport::SerialPortType::UsbPort(_)))
        .map(|p| p.port_name)
        .filter(|n| !(cfg!(target_os = "macos") && n.starts_with("/dev/tty.")))
        .collect();
    v.sort();
    v.dedup();
    v
}

pub fn open(name: &str) -> Result<Serial, String> {
    let p = serialport::new(name, 9600)
        .timeout(Duration::from_millis(50))
        .open()
        .map_err(|e| format!("Could not open {name}: {e} (is another program using it?)"))?;
    // LimeSuite keeps DTR low on Windows, where raising it restarts the board.
    #[cfg(windows)]
    let p = {
        let mut p = p;
        _ = p.write_data_terminal_ready(false);
        p
    };
    Ok(Serial(p))
}

impl super::Link for Serial {
    fn write(&mut self, data: &[u8]) -> Result<(), String> {
        self.0.write_all(data).and_then(|()| self.0.flush()).map_err(|e| format!("The LimeRFE's port failed: {e}"))
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        match self.0.read(buf) {
            Ok(n) => Ok(n),
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) => Ok(0),
            Err(e) => Err(format!("The LimeRFE's port failed (unplugged?): {e}")),
        }
    }
}
