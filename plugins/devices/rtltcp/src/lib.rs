//! rtl_tcp client: an RTL-SDR shared over the network by `rtl_tcp` (or `rustsdr rtl-tcp`).
//! Device id: `rtltcp://host:port` (a bare `host:port` works too). Nothing is enumerated; the user
//! types the address.
//!
//! Wire format (see KNOWLEDGE.md § Provenance): the server first sends 12 bytes, "RTL0" then tuner type
//! and gain count as big-endian u32, then unsigned 8-bit interleaved I/Q forever. The client sends
//! 5-byte commands: a command byte and a big-endian u32 argument.
//!
//! rsp_tcp (an SDRplay RSP shared the same way): device id `rsptcp://host:port`. Its extended mode
//! (`rsp_tcp -E`, see KNOWLEDGE.md § Provenance) sends a 45-byte capabilities block after the
//! header, which names the sample format (u8 or little-endian i16), and adds commands from 0x1f.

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

/// rsp_tcp's extended mode: the capabilities block after the rtl_tcp header, and its commands.
pub mod rsp {
    use sdr_core::iq::IqFormat;

    pub const MAGIC: &[u8; 4] = b"RSP0";
    /// Bytes in the (packed) block.
    pub const LEN: usize = 45;
    /// AGC on (1) or off (0).
    pub const SET_AGC: u8 = 0x22;
    pub const SET_BIAS_TEE: u8 = 0x25;
    /// Capability bit: the RSP has a bias tee.
    pub const CAP_BIAS_TEE: u32 = 1;
    /// Where the RSP can tune, Hz.
    pub const RANGE: (f64, f64) = (1e3, 2e9);
    /// rsp_tcp takes 2 MS/s / 64 up to 10 MS/s.
    pub const RATES: [f64; 9] = [250e3, 500e3, 1e6, 2e6, 2.048e6, 3e6, 4e6, 6e6, 8e6];

    /// What the block says: the capability bits and the sample format.
    #[derive(Debug, PartialEq)]
    pub struct Caps {
        pub capabilities: u32,
        pub fmt: IqFormat,
    }

    /// Big-endian u32s after the magic: version, capabilities, reserved, hardware, sample format.
    pub fn parse(b: &[u8; LEN]) -> Option<Caps> {
        let u = |i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
        if &b[..4] != MAGIC {
            return None;
        }
        let fmt = match u(20) {
            1 => IqFormat::Cu8,
            2 => IqFormat::Cs16,
            _ => return None,
        };
        Some(Caps { capabilities: u(8), fmt })
    }

    /// A block as an rsp_tcp server sends it (format 1 = u8, 2 = i16), for tests and fakes.
    pub fn block(capabilities: u32, format: u32) -> [u8; LEN] {
        let mut b = [0; LEN];
        b[..4].copy_from_slice(MAGIC);
        b[4..8].copy_from_slice(&1u32.to_be_bytes());
        b[8..12].copy_from_slice(&capabilities.to_be_bytes());
        b[20..24].copy_from_slice(&format.to_be_bytes());
        b
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub mod server;

pub fn register(reg: &mut Registry) {
    reg.add_device(RtlTcpPlugin);
    reg.add_device(RspTcpPlugin);
}

pub struct RtlTcpPlugin;

/// rsp_tcp in its extended mode (`rsp_tcp -E`).
pub struct RspTcpPlugin;

/// `rtltcp://host:port`, `rsptcp://host:port` or `host:port` → `host:port` (port defaults to 1234).
pub fn address(id: &str) -> String {
    let a = id
        .strip_prefix("rtltcp://")
        .or_else(|| id.strip_prefix("rsptcp://"))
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
        Ok(Box::new(native::RtlTcp::connect(&address(&info.id), false)?))
    }

    // shortcut: browsers cannot open raw TCP sockets; a WebSocket bridge would be needed.
    #[cfg(target_arch = "wasm32")]
    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Err(Error::Device(
            "rtl_tcp is not available in the browser".into(),
        ))
    }
}

impl DevicePlugin for RspTcpPlugin {
    fn id(&self) -> &'static str {
        "rsptcp"
    }

    fn enumerate(&self) -> Vec<DeviceInfo> {
        Vec::new()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Ok(Box::new(native::RtlTcp::connect(&address(&info.id), true)?))
    }

    #[cfg(target_arch = "wasm32")]
    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Err(Error::Device("rsp_tcp is not available in the browser".into()))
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
        /// rsp_tcp's capabilities; `None` for plain rtl_tcp.
        rsp: Option<rsp::Caps>,
    }

    impl RtlTcp {
        /// `rsp`: expect rsp_tcp's extended capabilities block after the header.
        pub fn connect(addr: &str, rsp: bool) -> Result<Self> {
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
            let rsp = match rsp {
                false => None,
                true => {
                    let mut b = [0u8; rsp::LEN];
                    reader.read_exact(&mut b).map_err(err)?;
                    Some(rsp::parse(&b).ok_or_else(|| {
                        Error::Device(format!("{addr} is rtl_tcp but not rsp_tcp in its extended mode (start it with -E)"))
                    })?)
                }
            };
            let tuner = proto::tuner_name(tuner);
            let settings = Settings {
                // rsp_tcp maps rtl_tcp's gain onto the RSP's like an R820T's.
                tuner: if rsp.is_some() { "SDRplay RSP".into() } else { tuner.into() },
                gains_db: sdr_dev_rtlsdr::tuner_gains(tuner),
                ..Default::default()
            };
            let (driver, name) = if rsp.is_some() { ("rsptcp", "rsp_tcp") } else { ("rtltcp", "rtl_tcp") };
            let info = DeviceInfo {
                driver: driver.into(),
                id: format!("{driver}://{addr}"),
                label: format!("{name} {addr}"),
            };
            let mut dev = Self {
                info,
                reader,
                writer,
                rate: 0.0,
                freq: 0.0,
                settings,
                bytes: Vec::new(),
                rsp,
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
            let (lo, hi) = if self.rsp.is_some() { (31_250.0, 10e6) } else { (225_001.0, 3_200_000.0) };
            if !(lo..=hi).contains(&hz) {
                return Err(Error::InvalidArgument(format!(
                    "{} sample rate {hz} outside {}–{} MS/s",
                    self.info.label, lo / 1e6, hi / 1e6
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
            let fmt = self.rsp.as_ref().map_or(sdr_core::iq::IqFormat::Cu8, |c| c.fmt);
            let bps = fmt.bytes_per_sample();
            self.bytes.resize(buf.len() * bps, 0);
            self.reader
                .read_exact(&mut self.bytes)
                .map_err(|e| Error::Device(format!("{}: {e}", self.info.label)))?;
            for (s, b) in buf.iter_mut().zip(self.bytes.chunks_exact(bps)) {
                *s = sdr_core::iq::decode(fmt, b);
            }
            Ok(buf.len())
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
            if self.rsp.is_some() {
                return vec![rsp::RANGE];
            }
            // shortcut: rtl_tcp does not say if it is a Blog V4, so its HF up-conversion (from 0.5 MHz)
            // is refused below 24 MHz on an R82xx; send the model in the header if that matters.
            sdr_dev_rtlsdr::frequency_ranges(&self.settings.tuner, false, self.settings.direct_sampling)
        }
        fn sample_rates(&self) -> Vec<f64> {
            if self.rsp.is_some() { rsp::RATES.to_vec() } else { SAMPLE_RATES.to_vec() }
        }
        fn settings(&self) -> Value {
            let mut v = serde_json::to_value(&self.settings).expect("settings serialize");
            // rtl_tcp has no command for the tuner's filter.
            v.as_object_mut().map(|m| m.remove("bandwidth_hz"));
            v
        }
        fn set_settings(&mut self, v: Value) -> Result<()> {
            let new: Settings =
                serde_json::from_value(v).map_err(|e| Error::InvalidArgument(e.to_string()))?;
            if !(-1000..=1000).contains(&new.ppm) || new.direct_sampling > 2 {
                return Err(Error::InvalidArgument(
                    "ppm must be within ±1000 and direct sampling 0–2".into(),
                ));
            }
            if new.bandwidth_hz.is_some() {
                return Err(Error::InvalidArgument("rtl_tcp cannot set the tuner's filter".into()));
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
                if self.rsp.as_ref().is_some_and(|c| c.capabilities & rsp::CAP_BIAS_TEE == 0) {
                    return Err(Error::InvalidArgument("this RSP has no bias tee".into()));
                }
                let cmd = if self.rsp.is_some() { rsp::SET_BIAS_TEE } else { proto::SET_BIAS_TEE };
                self.send(cmd, new.bias_tee as u32)?;
            }
            if new.digital_agc != old.digital_agc {
                // rsp_tcp ignores rtl_tcp's AGC command; the RSP's own AGC is an extended one.
                let cmd = if self.rsp.is_some() { rsp::SET_AGC } else { proto::SET_AGC };
                self.send(cmd, new.digital_agc as u32)?;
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
        assert!(dev.settings().get("bandwidth_hz").is_none());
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

    fn open_rsp(addr: std::net::SocketAddr) -> Result<Box<dyn Device>> {
        RspTcpPlugin.open(&DeviceInfo { driver: "rsptcp".into(), id: format!("rsptcp://{addr}"), label: String::new() })
    }

    #[test]
    fn talks_to_a_fake_rsp_tcp_server() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(&proto::header(5, 28)).unwrap();
            s.write_all(&rsp::block(rsp::CAP_BIAS_TEE, 2)).unwrap();
            // Little-endian i16 I, Q.
            s.write_all(&[0x00, 0x40, 0x00, 0xc0]).unwrap();
            let mut cmds = Vec::new();
            let mut c = [0u8; 5];
            while s.read_exact(&mut c).is_ok() {
                cmds.push(c);
            }
            cmds
        });
        let mut dev = open_rsp(addr).unwrap();
        assert_eq!(dev.info().label, format!("rsp_tcp {addr}"));
        assert_eq!(dev.frequency_ranges(), [rsp::RANGE]);
        let mut buf = [Complex32::default(); 1];
        dev.read(&mut buf).unwrap();
        assert!((buf[0] - Complex32::new(0.5, -0.5)).norm() < 1e-3, "{buf:?}");
        dev.set_sample_rate(6e6).unwrap();
        let mut s = dev.settings();
        s["bias_tee"] = true.into();
        s["digital_agc"] = true.into();
        dev.set_settings(s).unwrap();
        drop(dev);
        let cmds = server.join().unwrap();
        assert!(cmds.contains(&proto::command(proto::SET_RATE, 6_000_000)));
        assert!(cmds.contains(&proto::command(rsp::SET_BIAS_TEE, 1)));
        assert!(cmds.contains(&proto::command(rsp::SET_AGC, 1)));
    }

    #[test]
    fn plain_rtl_tcp_is_not_rsp_tcp() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(&proto::header(5, 29)).unwrap();
            s.write_all(&[128; 64]).unwrap();
        });
        let err = open_rsp(addr).err().expect("no capabilities block").to_string();
        assert!(err.contains("-E"), "{err}");
        server.join().unwrap();
        assert!(rsp::parse(&rsp::block(0, 3)).is_none(), "unknown sample format");
    }
}
