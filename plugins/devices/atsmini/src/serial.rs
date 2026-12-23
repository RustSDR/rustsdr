//! The desktop's serial port (serialport): finding the ATS-Mini by its USB ids, and the byte link.
//!
//! DTR and RTS: the port is opened with both lines left as the system sets them (macOS and Linux
//! raise both together on open and drop both together on close) and nothing here ever writes
//! either. On the ESP32-S3's USB serial, RTS on with DTR off resets the chip and the two in turn
//! start its bootloader; both always moving together does neither.

use crate::link::Port;
use std::io::{ErrorKind, Read, Write};
use std::time::Duration;

/// Espressif's USB serial/JTAG ids, which the ATS-Mini's ESP32-S3 shows.
pub const VID: u16 = 0x303a;
pub const PID: u16 = 0x1001;

/// Every serial port, and whether it has the ATS-Mini's USB ids; those first. On macOS only the
/// `cu.` name of each (the `tty.` one waits for a modem carrier).
pub fn ports() -> Vec<(String, bool)> {
    let mut ports: Vec<(String, bool)> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !(cfg!(target_os = "macos") && p.port_name.starts_with("/dev/tty.")))
        .map(|p| {
            let ours = matches!(&p.port_type, serialport::SerialPortType::UsbPort(u) if u.vid == VID && u.pid == PID);
            (p.port_name, ours)
        })
        .collect();
    ports.sort_by_key(|p| !p.1);
    ports
}

struct Serial(Box<dyn serialport::SerialPort>);

pub fn open(name: &str) -> Result<Box<dyn Port>, String> {
    // A USB CDC port ignores the baud rate; 115200 8N1 is what the firmware's Serial.begin says.
    let p = serialport::new(name, 115_200)
        .preserve_dtr_on_open()
        .timeout(Duration::from_millis(50))
        .open()
        .map_err(|e| format!("Could not open {name}: {e} (is another program using the ATS-Mini?)"))?;
    Ok(Box::new(Serial(p)))
}

impl Port for Serial {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let waiting = self.0.bytes_to_read().map_err(std::io::Error::other)? as usize;
        if waiting == 0 {
            return Ok(0);
        }
        let n = waiting.min(buf.len());
        match self.0.read(&mut buf[..n]) {
            Err(e) if e.kind() == ErrorKind::TimedOut => Ok(0),
            r => r,
        }
    }

    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.0.write_all(bytes)?;
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    /// The reset guard: no code in this crate drives DTR or RTS, and the port keeps DTR as the
    /// system opened it.
    #[test]
    fn never_drives_dtr_or_rts() {
        let ours = [include_str!("serial.rs"), include_str!("link.rs"), include_str!("lib.rs")];
        // Written in two parts so this test does not find itself.
        let forbidden = [concat!("write_data_", "terminal_ready"), concat!("write_request_", "to_send"), concat!(".dtr_", "on_open(")];
        for (src, bad) in ours.iter().flat_map(|s| forbidden.iter().map(move |b| (s, b))) {
            assert!(!src.contains(bad), "{bad} found");
        }
        assert!(ours[0].contains(concat!(".preserve_dtr_", "on_open()")));
    }
}
