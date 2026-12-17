//! rtl_tcp client: an RTL-SDR shared over the network by `rtl_tcp` (or `rustsdr rtl-tcp`).
//! Device id: `rtltcp://host:port` (a bare `host:port` works too). Nothing is enumerated; the user
//! types the address.
//!
//! Wire format (see KNOWLEDGE.md § Provenance): the server first sends 12 bytes, "RTL0" then tuner type
//! and gain count as big-endian u32, then unsigned 8-bit interleaved I/Q forever. The client sends
//! 5-byte commands: a command byte and a big-endian u32 argument.

#![cfg_attr(target_arch = "wasm32", allow(unused))]

use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_dev_rtlsdr::{SAMPLE_RATES, Settings};
use sdr_plugin_api::{DevicePlugin, Registry};
use serde_json::Value;

pub const DEFAULT_PORT: u16 = 1234;

/// Wire format, shared by the client here and the server in `rustsdr rtl-tcp`.
pub mod proto {
    pub const MAGIC: &[u8; 4] = b"RTL0";
    pub const SET_FREQ: u8 = 0x01;
    pub const SET_RATE: u8 = 0x02;
    /// 0 = automatic, 1 = manual.
    pub const SET_GAIN_MODE: u8 = 0x03;
    /// Tenths of a dB.
    pub const SET_GAIN: u8 = 0x04;
    /// Signed ppm, as the u32 bit pattern.
    pub const SET_PPM: u8 = 0x05;
    pub const SET_AGC: u8 = 0x08;
    /// 0 off, 1 I branch, 2 Q branch.
    pub const SET_DIRECT_SAMPLING: u8 = 0x09;
    /// Index into the tuner's gain list.
    pub const SET_GAIN_INDEX: u8 = 0x0d;
    pub const SET_BIAS_TEE: u8 = 0x0e;

    /// Tuner names as `sdr-dev-rtlsdr` reports them, in wire-code order (0 = unknown).
    const TUNERS: [&str; 7] = [
        "Unknown", "E4000", "Fc0012", "Fc0013", "Fc2580", "R820T", "R828D",
    ];

    pub fn tuner_code(name: &str) -> u32 {
        TUNERS.iter().position(|t| *t == name).unwrap_or(0) as u32
    }

    pub fn tuner_name(code: u32) -> &'static str {
        TUNERS.get(code as usize).copied().unwrap_or("Unknown")
    }

    pub fn header(tuner: u32, gain_count: u32) -> [u8; 12] {
        let mut h = [0; 12];
        h[..4].copy_from_slice(MAGIC);
        h[4..8].copy_from_slice(&tuner.to_be_bytes());
        h[8..].copy_from_slice(&gain_count.to_be_bytes());
        h
    }

    /// (tuner, gain count) from a header, or `None` if it is not rtl_tcp.
    pub fn parse_header(h: &[u8; 12]) -> Option<(u32, u32)> {
        (&h[..4] == MAGIC).then(|| {
            (
                u32::from_be_bytes(h[4..8].try_into().unwrap()),
                u32::from_be_bytes(h[8..].try_into().unwrap()),
            )
        })
    }

    pub fn command(cmd: u8, arg: u32) -> [u8; 5] {
        let a = arg.to_be_bytes();
        [cmd, a[0], a[1], a[2], a[3]]
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub mod server;

pub fn register(reg: &mut Registry) {
    reg.add_device(RtlTcpPlugin);
}

pub struct RtlTcpPlugin;

/// `rtltcp://host:port` or `host:port` → `host:port` (port defaults to 1234).
pub fn address(id: &str) -> String {
    let a = id
        .strip_prefix("rtltcp://")
        .unwrap_or(id)
        .trim_end_matches('/');
    if a.rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
    {
        a.to_string()
    } else {
        format!("{a}:{DEFAULT_PORT}")
    }
}

impl DevicePlugin for RtlTcpPlugin {
    fn id(&self) -> &'static str {
        "rtltcp"
    }

    fn enumerate(&self) -> Vec<DeviceInfo> {
        Vec::new()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(native::RtlTcp::connect(&address(&info.id))?))
    }

    // shortcut: browsers cannot open raw TCP sockets; a WebSocket bridge would be needed.
    #[cfg(target_arch = "wasm32")]
    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Err(Error::Device(
            "rtl_tcp is not available in the browser".into(),
        ))
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::io::{BufReader, Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    pub struct RtlTcp {
        info: DeviceInfo,
        reader: BufReader<TcpStream>,
        writer: TcpStream,
        rate: f64,
        freq: f64,
        settings: Settings,
        bytes: Vec<u8>,
    }

    impl RtlTcp {
        pub fn connect(addr: &str) -> Result<Self> {
            let err = |e: std::io::Error| Error::Device(format!("rtl_tcp {addr}: {e}"));
            let stream = std::net::ToSocketAddrs::to_socket_addrs(addr)
                .map_err(err)?
                .find_map(|a| TcpStream::connect_timeout(&a, Duration::from_secs(5)).ok())
                .ok_or_else(|| Error::Device(format!("cannot connect to rtl_tcp at {addr}")))?;
            stream.set_nodelay(true).map_err(err)?;
            // A stalled server surfaces as a read error instead of a frozen receiver.
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .map_err(err)?;
            let writer = stream.try_clone().map_err(err)?;
            let mut reader = BufReader::with_capacity(256 * 1024, stream);
            let mut h = [0u8; 12];
            reader.read_exact(&mut h).map_err(err)?;
            let (tuner, _gains) = proto::parse_header(&h)
                .ok_or_else(|| Error::Device(format!("{addr} is not an rtl_tcp server")))?;
            let tuner = proto::tuner_name(tuner);
            let mut settings = Settings {
                tuner: tuner.into(),
                ..Default::default()
            };
            if !tuner.starts_with('R') {
                // shortcut: only the R820T/R828D gain table is known here; other tuners take any value.
                settings.gains_db.clear();
            }
            let info = DeviceInfo {
                driver: "rtltcp".into(),
                id: format!("rtltcp://{addr}"),
                label: format!("rtl_tcp {addr}"),
            };
            let mut dev = Self {
                info,
                reader,
                writer,
                rate: 0.0,
                freq: 0.0,
                settings,
                bytes: Vec::new(),
            };
            dev.set_sample_rate(2_048_000.0)?;
            dev.set_frequency(100e6)?;
            dev.send(proto::SET_GAIN_MODE, 0)?;
            Ok(dev)
        }

        fn send(&mut self, cmd: u8, arg: u32) -> Result<()> {
            self.writer
                .write_all(&proto::command(cmd, arg))
                .map_err(|e| Error::Device(format!("rtl_tcp: {e}")))
        }
    }

    impl Device for RtlTcp {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            if !(225_001.0..=3_200_000.0).contains(&hz) {
                return Err(Error::InvalidArgument(format!(
                    "rtl_tcp sample rate {hz} outside 0.225–3.2 MS/s"
                )));
            }
            self.send(proto::SET_RATE, hz as u32)?;
            self.rate = hz;
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            if !(0.0..u32::MAX as f64).contains(&hz) {
                return Err(Error::InvalidArgument(format!(
                    "rtl_tcp frequency {hz} out of range"
                )));
            }
            self.send(proto::SET_FREQ, hz as u32)?;
            self.freq = hz;
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            self.bytes.resize(buf.len() * 2, 0);
            self.reader
                .read_exact(&mut self.bytes)
                .map_err(|e| Error::Device(format!("rtl_tcp: {e}")))?;
            for (s, iq) in buf.iter_mut().zip(self.bytes.as_chunks::<2>().0) {
                *s = sdr_core::iq::decode_cu8(*iq);
            }
            Ok(buf.len())
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
            // shortcut: rtl_tcp does not say if it is a Blog V4, so its HF up-conversion (from 0.5 MHz)
            // is refused below 24 MHz on an R82xx; send the model in the header if that matters.
            sdr_dev_rtlsdr::frequency_ranges(&self.settings.tuner, false, self.settings.direct_sampling)
        }
        fn sample_rates(&self) -> Vec<f64> {
            SAMPLE_RATES.to_vec()
        }
        fn settings(&self) -> Value {
            serde_json::to_value(&self.settings).expect("settings serialize")
        }
        fn set_settings(&mut self, v: Value) -> Result<()> {
            let new: Settings =
                serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
            if !(-1000..=1000).contains(&new.ppm) || new.direct_sampling > 2 {
                return Err(Error::InvalidArgument(
                    "ppm must be within ±1000 and direct sampling 0–2".into(),
                ));
            }
            let old = self.settings.clone();
            if new.direct_sampling != old.direct_sampling {
                self.send(proto::SET_DIRECT_SAMPLING, new.direct_sampling as u32)?;
            }
            if new.gain_db != old.gain_db {
                self.send(proto::SET_GAIN_MODE, new.gain_db.is_some() as u32)?;
                if let Some(g) = new.gain_db {
                    self.send(proto::SET_GAIN, (g * 10.0).round().max(0.0) as u32)?;
                }
            }
            if new.ppm != old.ppm {
                self.send(proto::SET_PPM, new.ppm as u32)?;
            }
            if new.bias_tee != old.bias_tee {
                self.send(proto::SET_BIAS_TEE, new.bias_tee as u32)?;
            }
            if new.digital_agc != old.digital_agc {
                self.send(proto::SET_AGC, new.digital_agc as u32)?;
            }
            self.settings = Settings {
                gains_db: old.gains_db,
                tuner: old.tuner,
                ..new
            };
            Ok(())
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn addresses() {
        assert_eq!(address("rtltcp://192.168.1.5:1234"), "192.168.1.5:1234");
        assert_eq!(address("pi.local"), "pi.local:1234");
        assert_eq!(address("[::1]:7000"), "[::1]:7000");
    }

    #[test]
    fn talks_to_a_fake_server() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(&proto::header(5, 29)).unwrap();
            s.write_all(&[255, 0, 128, 128]).unwrap();
            let mut cmds = Vec::new();
            let mut c = [0u8; 5];
            while s.read_exact(&mut c).is_ok() {
                cmds.push(c);
            }
            cmds
        });
        let mut dev = RtlTcpPlugin
            .open(&DeviceInfo {
                driver: "rtltcp".into(),
                id: format!("rtltcp://{addr}"),
                label: String::new(),
            })
            .unwrap();
        assert_eq!(dev.settings()["tuner"], "R820T");
        let mut buf = [Complex32::default(); 2];
        dev.read(&mut buf).unwrap();
        assert_eq!(buf[0], Complex32::new(1.0, -1.0));
        dev.set_frequency(433.92e6).unwrap();
        let mut s = dev.settings();
        s["gain_db"] = 49.6.into();
        s["ppm"] = (-3).into();
        dev.set_settings(s).unwrap();
        drop(dev);
        let cmds = server.join().unwrap();
        assert_eq!(cmds[0], proto::command(proto::SET_RATE, 2_048_000));
        assert!(cmds.contains(&proto::command(proto::SET_FREQ, 433_920_000)));
        assert!(cmds.contains(&proto::command(proto::SET_GAIN, 496)));
        assert!(cmds.contains(&[proto::SET_PPM, 0xff, 0xff, 0xff, 0xfd]));
    }
}
