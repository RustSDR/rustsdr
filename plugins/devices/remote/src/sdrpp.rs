//! SDR++ Server client: the radio of an SDR++ started with `--server`, over TCP.
//!
//! Wire format (SDR++ `core/src/server_protocol.h`, `server.cpp` and its client module; see
//! KNOWLEDGE.md § Provenance), every number little-endian: packets of a u32 type and a u32 size
//! (header included). Commands carry a u32 command and its data. On connect the server sends the
//! sample rate (an f64), or "disconnect" when another client has it. Baseband packets carry a u16
//! compression (0), a u16 sample type (0 = i8, 1 = i16, 2 = f32), an f32 scale, then I/Q pairs.
//! With compression asked for (the device setting `compression`), the server sends that same
//! payload as one zstd frame in a compressed baseband packet instead.
//!
//! The server's own source settings (which radio, its gain) stay with the server: they travel as
//! SDR++'s UI draw lists, which this client does not speak. It sets the frequency and receives.

use sdr_core::{Complex32, DeviceInfo};

pub const DEFAULT_PORT: u16 = 5259;

pub mod proto {
    use sdr_core::Complex32;

    pub const COMMAND: u32 = 0;
    pub const COMMAND_ACK: u32 = 1;
    pub const BASEBAND: u32 = 2;
    pub const BASEBAND_COMPRESSED: u32 = 3;
    pub const ERROR: u32 = 6;

    pub const START: u32 = 0x02;
    pub const STOP: u32 = 0x03;
    pub const SET_FREQUENCY: u32 = 0x04;
    pub const SET_SAMPLE_TYPE: u32 = 0x06;
    pub const SET_COMPRESSION: u32 = 0x07;
    pub const SET_SAMPLERATE: u32 = 0x80;
    pub const DISCONNECT: u32 = 0x81;

    pub const SAMPLE_I8: u8 = 0;
    pub const SAMPLE_I16: u8 = 1;
    pub const SAMPLE_F32: u8 = 2;

    /// Largest packet accepted: SDR++'s own limit is a few MB; more means it is not SDR++.
    pub const MAX_PACKET: u32 = 1 << 24;

    pub fn packet(kind: u32, payload: &[u8]) -> Vec<u8> {
        let mut p = Vec::with_capacity(8 + payload.len());
        p.extend(kind.to_le_bytes());
        p.extend((8 + payload.len() as u32).to_le_bytes());
        p.extend(payload);
        p
    }

    pub fn command(cmd: u32, data: &[u8]) -> Vec<u8> {
        packet(COMMAND, &[&cmd.to_le_bytes()[..], data].concat())
    }

    /// (type, payload length) from a header, or `None` if it cannot be SDR++.
    pub fn parse_header(h: &[u8; 8]) -> Option<(u32, usize)> {
        let kind = u32::from_le_bytes(h[..4].try_into().unwrap());
        let size = u32::from_le_bytes(h[4..].try_into().unwrap());
        (kind <= ERROR && (8..=MAX_PACKET).contains(&size)).then_some((kind, size as usize - 8))
    }

    /// Appends the samples of a baseband payload to `out`.
    pub fn baseband(p: &[u8], out: &mut Vec<Complex32>) -> Result<(), String> {
        if p.len() < 8 {
            return Err("short baseband packet".into());
        }
        let kind = u16::from_le_bytes([p[2], p[3]]);
        let scale = f32::from_le_bytes(p[4..8].try_into().unwrap());
        let d = &p[8..];
        match kind as u8 {
            SAMPLE_I8 => out.extend(d.as_chunks::<2>().0.iter().map(|c| Complex32::new(c[0] as i8 as f32, c[1] as i8 as f32) * (scale / 128.0))),
            SAMPLE_I16 => out.extend(d.as_chunks::<4>().0.iter().map(|c| {
                Complex32::new(i16::from_le_bytes([c[0], c[1]]) as f32, i16::from_le_bytes([c[2], c[3]]) as f32) * (scale / 32768.0)
            })),
            SAMPLE_F32 => out.extend(d.as_chunks::<8>().0.iter().map(|c| {
                Complex32::new(f32::from_le_bytes(c[..4].try_into().unwrap()), f32::from_le_bytes(c[4..].try_into().unwrap()))
            })),
            other => return Err(format!("unknown sample type {other}")),
        }
        Ok(())
    }

    /// The baseband payload inside a compressed packet (one zstd frame).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn decompress(p: &[u8]) -> Result<Vec<u8>, String> {
        use std::io::Read;
        let mut out = Vec::new();
        ruzstd::decoding::StreamingDecoder::new(p).map_err(|e| e.to_string())?.read_to_end(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    }

    /// A baseband payload of `samples` as i16 (what the client asks for), for tests and fakes.
    pub fn baseband_i16(samples: &[Complex32], scale: f32) -> Vec<u8> {
        let mut p = vec![0, 0, SAMPLE_I16, 0];
        p.extend(scale.to_le_bytes());
        for z in samples {
            for v in [z.re, z.im] {
                p.extend((((v / scale) * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes());
            }
        }
        p
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::SdrPp;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use sdr_core::{Device, Error, Result};
    use std::io::{BufReader, Read, Write};
    use std::net::TcpStream;

    pub struct SdrPp {
        info: DeviceInfo,
        reader: BufReader<TcpStream>,
        writer: TcpStream,
        rate: f64,
        freq: f64,
        /// Received samples not yet read.
        pending: Vec<Complex32>,
        payload: Vec<u8>,
        /// The server sends its samples zstd-compressed: less traffic, more work on both ends.
        compression: bool,
    }

    impl SdrPp {
        pub fn connect(addr: &str) -> Result<Self> {
            let stream = crate::connect_tcp("SDR++ Server", addr)?;
            let writer = stream.try_clone().map_err(|e| Error::Device(e.to_string()))?;
            let info = DeviceInfo { driver: "sdrpp".into(), id: format!("sdrpp://{addr}"), label: format!("SDR++ Server {addr}") };
            let mut dev = Self { info, reader: BufReader::with_capacity(256 * 1024, stream), writer, rate: 0.0, freq: 0.0, pending: Vec::new(), payload: Vec::new(), compression: false };
            // The server greets with its sample rate, or turns us away.
            match dev.packet()? {
                (proto::COMMAND, Some(proto::SET_SAMPLERATE)) => dev.take_rate()?,
                (proto::COMMAND, Some(proto::DISCONNECT)) => return Err(Error::Device(format!("SDR++ Server {addr} is busy with another client"))),
                _ => return Err(Error::Device(format!("{addr} is not an SDR++ Server"))),
            }
            dev.send(proto::SET_SAMPLE_TYPE, &[proto::SAMPLE_I16])?;
            dev.send(proto::SET_COMPRESSION, &[0])?;
            dev.set_frequency(100e6)?;
            dev.send(proto::START, &[])?;
            Ok(dev)
        }

        fn send(&mut self, cmd: u32, data: &[u8]) -> Result<()> {
            self.writer.write_all(&proto::command(cmd, data)).map_err(|e| Error::Device(format!("{}: {e}", self.info.label)))
        }

        /// Reads one packet into `payload`: its type, and the command for a command packet.
        fn packet(&mut self) -> Result<(u32, Option<u32>)> {
            let err = |e: std::io::Error| Error::Device(format!("SDR++ Server: {e}"));
            let mut h = [0u8; 8];
            self.reader.read_exact(&mut h).map_err(err)?;
            let (kind, len) = proto::parse_header(&h).ok_or_else(|| Error::Device(format!("{} sent something that is not SDR++'s protocol", self.info.label)))?;
            self.payload.resize(len, 0);
            self.reader.read_exact(&mut self.payload).map_err(err)?;
            let cmd = (matches!(kind, proto::COMMAND | proto::COMMAND_ACK) && len >= 4).then(|| u32::from_le_bytes(self.payload[..4].try_into().unwrap()));
            Ok((kind, cmd))
        }

        fn take_rate(&mut self) -> Result<()> {
            let rate = self.payload.get(4..12).map(|b| f64::from_le_bytes(b.try_into().unwrap())).filter(|r| r.is_finite() && *r > 0.0);
            self.rate = rate.ok_or_else(|| Error::Device(format!("{}: bad sample rate", self.info.label)))?;
            Ok(())
        }
    }

    impl Drop for SdrPp {
        fn drop(&mut self) {
            let _ = self.send(proto::STOP, &[]);
        }
    }

    impl Device for SdrPp {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            if hz != self.rate {
                return Err(Error::InvalidArgument("an SDR++ Server's sample rate is set on the server".into()));
            }
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            if !(hz.is_finite() && hz >= 0.0) {
                return Err(Error::InvalidArgument(format!("frequency {hz} out of range")));
            }
            // The acknowledgement comes in the sample stream; nothing waits for it.
            self.send(proto::SET_FREQUENCY, &hz.to_le_bytes())?;
            self.freq = hz;
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            while self.pending.is_empty() {
                match self.packet()? {
                    (proto::BASEBAND, _) => proto::baseband(&self.payload, &mut self.pending).map_err(|e| Error::Device(format!("{}: {e}", self.info.label)))?,
                    (proto::COMMAND, Some(proto::SET_SAMPLERATE)) => self.take_rate()?,
                    (proto::COMMAND, Some(proto::DISCONNECT)) => return Err(Error::Device(format!("{} closed the connection", self.info.label))),
                    (proto::BASEBAND_COMPRESSED, _) => proto::decompress(&self.payload)
                        .and_then(|p| proto::baseband(&p, &mut self.pending))
                        .map_err(|e| Error::Device(format!("{}: compressed samples: {e}", self.info.label)))?,
                    // Acknowledgements and the server's error codes (an unknown command) change nothing here.
                    _ => {}
                }
            }
            let n = self.pending.len().min(buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            Ok(n)
        }
        fn settings(&self) -> serde_json::Value {
            serde_json::json!({ "compression": self.compression })
        }
        fn set_settings(&mut self, settings: serde_json::Value) -> Result<()> {
            if let Some(on) = settings.get("compression").and_then(|v| v.as_bool())
                && on != self.compression
            {
                self.send(proto::SET_COMPRESSION, &[on as u8])?;
                self.compression = on;
            }
            Ok(())
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::Remote;
    use sdr_core::Device;
    use sdr_plugin_api::DevicePlugin;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};

    fn open(addr: SocketAddr) -> sdr_core::Result<Box<dyn Device>> {
        Remote("sdrpp").open(&DeviceInfo { driver: "sdrpp".into(), id: format!("sdrpp://{addr}"), label: String::new() })
    }

    /// Commands a client sent, as (command, data).
    type Commands = Vec<(u32, Vec<u8>)>;

    /// Commands a client sent until it hung up.
    fn commands(s: &mut TcpStream) -> Commands {
        let mut out = Vec::new();
        let mut h = [0u8; 8];
        while s.read_exact(&mut h).is_ok() {
            let (kind, len) = proto::parse_header(&h).unwrap();
            let mut p = vec![0; len];
            s.read_exact(&mut p).unwrap();
            assert_eq!(kind, proto::COMMAND);
            out.push((u32::from_le_bytes(p[..4].try_into().unwrap()), p[4..].to_vec()));
        }
        out
    }

    fn serve(f: impl FnOnce(TcpStream) -> Commands + Send + 'static) -> (SocketAddr, std::thread::JoinHandle<Commands>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        (addr, std::thread::spawn(move || f(listener.accept().unwrap().0)))
    }

    #[test]
    fn talks_to_a_fake_server() {
        let sent = [Complex32::new(0.5, -0.25), Complex32::new(-1.0, 0.125)];
        let (addr, server) = serve(move |mut s| {
            s.write_all(&proto::command(proto::SET_SAMPLERATE, &768e3f64.to_le_bytes())).unwrap();
            s.write_all(&proto::packet(proto::COMMAND_ACK, &proto::SET_FREQUENCY.to_le_bytes())).unwrap();
            s.write_all(&proto::packet(proto::BASEBAND, &proto::baseband_i16(&sent, 2.0))).unwrap();
            // A new rate on the server reaches the client with the samples.
            s.write_all(&proto::command(proto::SET_SAMPLERATE, &1.5e6f64.to_le_bytes())).unwrap();
            s.write_all(&proto::packet(proto::BASEBAND, &proto::baseband_i16(&sent[..1], 1.0))).unwrap();
            commands(&mut s)
        });
        let mut dev = open(addr).unwrap();
        assert_eq!(dev.sample_rate(), 768e3);
        assert!(dev.set_sample_rate(2e6).is_err());
        let mut buf = [Complex32::default(); 4];
        assert_eq!(dev.read(&mut buf).unwrap(), 2);
        for (got, want) in buf.iter().zip(sent) {
            assert!((got - want).norm() < 1e-3, "{got} {want}");
        }
        assert_eq!(dev.read(&mut buf).unwrap(), 1);
        assert_eq!(dev.sample_rate(), 1.5e6);
        dev.set_frequency(7.1e6).unwrap();
        drop(dev);
        let cmds = server.join().unwrap();
        let names: Vec<u32> = cmds.iter().map(|c| c.0).collect();
        assert_eq!(names, [proto::SET_SAMPLE_TYPE, proto::SET_COMPRESSION, proto::SET_FREQUENCY, proto::START, proto::SET_FREQUENCY, proto::STOP]);
        assert_eq!(cmds[0].1, [proto::SAMPLE_I16]);
        assert_eq!(cmds[4].1, 7.1e6f64.to_le_bytes());
    }

    #[test]
    fn reads_compressed_samples() {
        let sent = [Complex32::new(0.5, -0.25), Complex32::new(-1.0, 0.125)];
        let (addr, server) = serve(move |mut s| {
            s.write_all(&proto::command(proto::SET_SAMPLERATE, &768e3f64.to_le_bytes())).unwrap();
            let zstd = ruzstd::encoding::compress_to_vec(&proto::baseband_i16(&sent, 1.0)[..], ruzstd::encoding::CompressionLevel::Fastest);
            s.write_all(&proto::packet(proto::BASEBAND_COMPRESSED, &zstd)).unwrap();
            s.write_all(&proto::packet(proto::BASEBAND_COMPRESSED, b"not zstd")).unwrap();
            commands(&mut s)
        });
        let mut dev = open(addr).unwrap();
        assert_eq!(dev.settings()["compression"], false);
        dev.set_settings(serde_json::json!({ "compression": true, "converter_hz": 0 })).unwrap();
        assert_eq!(dev.settings()["compression"], true);
        let mut buf = [Complex32::default(); 4];
        assert_eq!(dev.read(&mut buf).unwrap(), 2);
        for (got, want) in buf.iter().zip(sent) {
            assert!((got - want).norm() < 1e-3, "{got} {want}");
        }
        assert!(dev.read(&mut buf).unwrap_err().to_string().contains("compressed samples"));
        drop(dev);
        let cmds = server.join().unwrap();
        assert!(cmds.contains(&(proto::SET_COMPRESSION, vec![1])), "{cmds:?}");
    }

    #[test]
    fn refuses_a_busy_or_foreign_server() {
        let (addr, server) = serve(|mut s| {
            s.write_all(&proto::command(proto::DISCONNECT, &[])).unwrap();
            Vec::new()
        });
        assert!(open(addr).err().unwrap().to_string().contains("busy"));
        server.join().unwrap();
        let (addr, server) = serve(|mut s| {
            s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").unwrap();
            Vec::new()
        });
        assert!(open(addr).err().unwrap().to_string().contains("not SDR++"));
        server.join().unwrap();
        let mut out = Vec::new();
        assert!(proto::baseband(&[0, 0, 9, 0, 0, 0, 128, 63], &mut out).is_err(), "unknown sample type");
    }
}
