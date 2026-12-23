//! Raw IQ streams as a radio, and IQ out over UDP.
//!
//! Device ids, typed by the user (nothing is listed, and nothing connects or listens by itself):
//! - `iqtcp://HOST:PORT?fmt=cs16&rate=2048000&freq=100e6`: connects to HOST:PORT and reads raw IQ
//!   (for example `rtl_sdr - | nc -l 5000` on another computer).
//! - `iqudp://HOST:PORT?fmt=cf32&rate=…`: listens for datagrams on that address only
//!   (127.0.0.1 = from this computer only).
//! - `soundiq://NAME?freq=7.1e6`: a sound input (no NAME = the system default) at its own rate,
//!   left = I, right = Q.
//! - `loopback://NAME`: IQ from inside this program, as SDRangel's local input: what a
//!   [`LoopbackOut`] named NAME sends (one receiver's own IQ, say), at its rate and frequency.
//!
//! `fmt` is cu8 (the default), cs8, cs16 or cf32, little-endian, I first. `rate` (S/s) is required
//! for the network streams; `freq` (Hz) only labels the view: the stream cannot be retuned.

#![cfg_attr(target_arch = "wasm32", allow(unused))]

use sdr_core::iq::IqFormat;
use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};

/// The drivers, each also the scheme of its id.
pub const DRIVERS: [&str; 4] = ["iqtcp", "iqudp", "soundiq", "loopback"];

pub fn register(reg: &mut Registry) {
    for d in DRIVERS {
        reg.add_device(RawIq(d));
    }
}

pub struct RawIq(pub &'static str);

/// What an id asks for.
#[derive(Debug, PartialEq)]
struct Spec {
    addr: String,
    fmt: IqFormat,
    rate: Option<f64>,
    freq: f64,
}

fn spec(driver: &str, id: &str) -> Result<Spec> {
    let rest = id.strip_prefix(driver).and_then(|r| r.strip_prefix("://")).unwrap_or(id);
    let (addr, query) = rest.split_once('?').unwrap_or((rest, ""));
    let param = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='));
    let bad = |what: &str| Error::InvalidArgument(format!("{id}: {what}"));
    let fmt = match param("fmt") {
        None => IqFormat::Cu8,
        Some(f) => IqFormat::parse(f).ok_or_else(|| bad("fmt must be cu8, cs8, cs16 or cf32"))?,
    };
    let num = |k: &str| param(k).map(|v| v.parse::<f64>().ok().filter(|x| x.is_finite() && *x >= 0.0).ok_or_else(|| bad(&format!("{k} must be a number")))).transpose();
    let rate = num("rate")?.filter(|r| *r > 0.0);
    Ok(Spec { addr: addr.trim_end_matches('/').to_string(), fmt, rate, freq: num("freq")?.unwrap_or(0.0) })
}

impl DevicePlugin for RawIq {
    fn id(&self) -> &'static str {
        self.0
    }

    fn enumerate(&self) -> Vec<DeviceInfo> {
        Vec::new()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        if self.0 == "loopback" {
            return Ok(Box::new(loopback::Input::open(&info.id)?));
        }
        Ok(Box::new(native::Stream::open(self.0, &info.id)?))
    }

    // shortcut: browsers cannot open raw sockets, and a sound card as IQ input is not wired to WebAudio.
    #[cfg(target_arch = "wasm32")]
    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Err(Error::Device("raw IQ streams are not available in the browser".into()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::UdpIqOut;

#[cfg(not(target_arch = "wasm32"))]
pub use loopback::Output as LoopbackOut;

/// IQ handed from one part of this program to another: an [`Output`](loopback::Output) sends
/// blocks under a name, and `loopback://NAME` opens them as a radio. One reader per name; a slow
/// reader loses blocks instead of holding up the sender.
#[cfg(not(target_arch = "wasm32"))]
pub mod loopback {
    use super::*;
    use std::collections::HashMap;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
    use std::sync::{LazyLock, Mutex, MutexGuard};
    use std::time::Duration;

    /// (frequency, rate, samples)
    type Block = (f64, f64, Vec<Complex32>);

    #[derive(Default)]
    struct Slot {
        /// Frequency and rate of the latest block: a reader starts from them.
        last: Option<(f64, f64)>,
        reader: Option<SyncSender<Block>>,
    }

    fn slots() -> MutexGuard<'static, HashMap<String, Slot>> {
        static SLOTS: LazyLock<Mutex<HashMap<String, Slot>>> = LazyLock::new(Default::default);
        SLOTS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends IQ to `loopback://NAME`. The name is free again once this is dropped.
    pub struct Output(String);

    impl Output {
        pub fn new(name: &str) -> Result<Self> {
            let name = name.trim();
            if name.is_empty() {
                return Err(Error::InvalidArgument("a loopback output needs a name".into()));
            }
            let mut s = slots();
            if s.contains_key(name) {
                return Err(Error::InvalidArgument(format!("loopback://{name} is already in use")));
            }
            s.insert(name.into(), Slot::default());
            Ok(Self(name.into()))
        }

        pub fn send(&self, freq: f64, rate: f64, block: &[Complex32]) {
            let mut s = slots();
            let Some(slot) = s.get_mut(&self.0) else { return };
            slot.last = Some((freq, rate));
            if let Some(tx) = &slot.reader
                && let Err(TrySendError::Disconnected(_)) = tx.try_send((freq, rate, block.to_vec()))
            {
                slot.reader = None;
            }
        }
    }

    impl Drop for Output {
        fn drop(&mut self) {
            slots().remove(&self.0);
        }
    }

    pub struct Input {
        info: DeviceInfo,
        rx: Receiver<Block>,
        freq: f64,
        rate: f64,
        pending: Vec<Complex32>,
    }

    impl Input {
        pub fn open(id: &str) -> Result<Self> {
            let name = id.strip_prefix("loopback://").unwrap_or(id).trim_end_matches('/');
            let mut s = slots();
            let slot = s.get_mut(name).ok_or_else(|| Error::Device(format!("nothing sends to loopback://{name}; start a loopback output with that name first")))?;
            let (freq, rate) = slot.last.ok_or_else(|| Error::Device(format!("loopback://{name} has not sent anything yet")))?;
            // About a second of blocks at the usual block rate.
            let (tx, rx) = sync_channel(64);
            slot.reader = Some(tx);
            let info = DeviceInfo { driver: "loopback".into(), id: format!("loopback://{name}"), label: format!("Loopback {name}") };
            Ok(Self { info, rx, freq, rate, pending: Vec::new() })
        }
    }

    impl Device for Input {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            if hz != self.rate {
                return Err(Error::InvalidArgument("a loopback input's sample rate is its sender's".into()));
            }
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            if hz != self.freq {
                return Err(Error::InvalidArgument("a loopback input follows its sender; move the sending receiver instead".into()));
            }
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            if self.pending.is_empty() {
                match self.rx.recv_timeout(Duration::from_millis(200)) {
                    Ok((f, r, b)) => {
                        (self.freq, self.rate, self.pending) = (f, r, b);
                    }
                    Err(RecvTimeoutError::Timeout) => return Ok(0),
                    Err(RecvTimeoutError::Disconnected) => return Err(Error::Device(format!("{} stopped sending", self.info.label))),
                }
            }
            let n = self.pending.len().min(buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            Ok(n)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::io::{BufReader, ErrorKind, Read};
    use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// How long a read waits for a datagram or sound before it returns what it has.
    const WAIT: Duration = Duration::from_millis(200);

    enum Src {
        Tcp(BufReader<TcpStream>),
        Udp(UdpSocket, Vec<u8>),
        /// Interleaved I, Q from the sound card; the flag ends the thread that owns the stream.
        Sound(sdr_audio::Consumer<f32>, Arc<AtomicBool>),
    }

    pub struct Stream {
        info: DeviceInfo,
        src: Src,
        fmt: IqFormat,
        rate: f64,
        freq: f64,
        /// Received bytes not yet a whole sample or not yet read.
        bytes: Vec<u8>,
    }

    impl Stream {
        pub fn open(driver: &str, id: &str) -> Result<Self> {
            let s = spec(driver, id)?;
            let err = |e: &dyn std::fmt::Display| Error::Device(format!("{driver} {}: {e}", s.addr));
            let need_rate = || s.rate.ok_or_else(|| Error::InvalidArgument(format!("{id}: add the stream's sample rate, ?rate=<S/s>")));
            let (src, rate, label) = match driver {
                "iqtcp" => {
                    let rate = need_rate()?;
                    let stream = s
                        .addr
                        .to_socket_addrs()
                        .map_err(|e| err(&e))?
                        .find_map(|a| TcpStream::connect_timeout(&a, Duration::from_secs(5)).ok())
                        .ok_or_else(|| err(&"cannot connect"))?;
                    // A stalled sender surfaces as a read error instead of a frozen receiver.
                    stream.set_read_timeout(Some(Duration::from_secs(5))).map_err(|e| err(&e))?;
                    (Src::Tcp(BufReader::with_capacity(256 * 1024, stream)), rate, format!("IQ over TCP {}", s.addr))
                }
                "iqudp" => {
                    let rate = need_rate()?;
                    let socket = UdpSocket::bind(&s.addr).map_err(|e| err(&e))?;
                    socket.set_read_timeout(Some(WAIT)).map_err(|e| err(&e))?;
                    let label = format!("IQ over UDP {}", socket.local_addr().map_err(|e| err(&e))?);
                    (Src::Udp(socket, vec![0; 65_536]), rate, label)
                }
                _ => {
                    let name = (!s.addr.is_empty()).then(|| s.addr.clone());
                    let (c, rate, stop) = sound(name.clone())?;
                    (Src::Sound(c, stop), rate, format!("Sound card IQ {}", name.as_deref().unwrap_or("(default input)")))
                }
            };
            let info = DeviceInfo { driver: driver.into(), id: id.into(), label };
            Ok(Self { info, src, fmt: s.fmt, rate, freq: s.freq, bytes: Vec::new() })
        }
    }

    /// Opens the sound input on a thread of its own (the stream cannot move between threads).
    fn sound(name: Option<String>) -> Result<(sdr_audio::Consumer<f32>, f64, Arc<AtomicBool>)> {
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        std::thread::Builder::new()
            .name("sound IQ".into())
            .spawn(move || match sdr_audio::capture_stereo(name.as_deref()) {
                Ok((stream, c, rate)) => {
                    let _ = tx.send(Ok((c, rate)));
                    while !s.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    drop(stream);
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            })
            .map_err(|e| Error::Device(e.to_string()))?;
        let (c, rate) = rx.recv().map_err(|e| Error::Device(e.to_string()))?.map_err(Error::Device)?;
        Ok((c, rate, stop))
    }

    impl Drop for Stream {
        fn drop(&mut self) {
            if let Src::Sound(_, stop) = &self.src {
                stop.store(true, Ordering::Relaxed);
            }
        }
    }

    impl Device for Stream {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            if hz != self.rate {
                return Err(Error::InvalidArgument("a stream's sample rate is set by its sender; type it in the address (?rate=)".into()));
            }
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            if hz != self.freq {
                return Err(Error::InvalidArgument("a stream cannot be retuned from here; move the channel instead".into()));
            }
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            let bps = self.fmt.bytes_per_sample();
            let need = buf.len() * bps;
            let err = |e: std::io::Error| Error::Device(format!("{}: {e}", self.info.label));
            match &mut self.src {
                Src::Tcp(r) => {
                    self.bytes.resize(need, 0);
                    r.read_exact(&mut self.bytes).map_err(err)?;
                }
                // Datagrams until the block is full or none comes for a moment; a split sample
                // waits for the next one.
                Src::Udp(socket, dgram) => {
                    while self.bytes.len() < need {
                        match socket.recv(dgram) {
                            Ok(n) => self.bytes.extend_from_slice(&dgram[..n]),
                            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
                            Err(e) => return Err(err(e)),
                        }
                    }
                }
                Src::Sound(c, _) => {
                    let t0 = Instant::now();
                    while c.slots() < 2 * buf.len() && t0.elapsed() < WAIT {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    let n = (c.slots() / 2).min(buf.len());
                    for z in &mut buf[..n] {
                        let (i, q) = (c.pop().unwrap_or(0.0), c.pop().unwrap_or(0.0));
                        *z = Complex32::new(i, q);
                    }
                    return Ok(n);
                }
            }
            let n = (self.bytes.len() / bps).min(buf.len());
            for (z, b) in buf.iter_mut().zip(self.bytes.chunks_exact(bps)).take(n) {
                *z = sdr_core::iq::decode(self.fmt, b);
            }
            self.bytes.drain(..n * bps);
            Ok(n)
        }
    }

    /// Sends IQ as raw datagrams (`fmt`, little-endian, I first) to one address. Never blocks;
    /// datagrams nobody receives are dropped.
    pub struct UdpIqOut {
        socket: UdpSocket,
        fmt: IqFormat,
        buf: Vec<u8>,
    }

    impl UdpIqOut {
        /// Payload per datagram, a whole number of samples in every format, under a 1500-byte MTU.
        const PAYLOAD: usize = 1400;

        /// Sends to `target`, e.g. "127.0.0.1:7356". To a loopback address the socket is bound to
        /// loopback too, so nothing leaves this computer.
        pub fn new(target: &str, fmt: IqFormat) -> std::io::Result<Self> {
            let target = target.to_socket_addrs()?.next().ok_or(ErrorKind::AddrNotAvailable)?;
            let local = match target {
                t if t.ip().is_loopback() => t.ip(),
                SocketAddr::V4(_) => [0, 0, 0, 0].into(),
                SocketAddr::V6(_) => [0u16; 8].into(),
            };
            let socket = UdpSocket::bind((local, 0))?;
            socket.connect(target)?;
            socket.set_nonblocking(true)?;
            Ok(Self { socket, fmt, buf: Vec::with_capacity(Self::PAYLOAD) })
        }

        pub fn send(&mut self, samples: &[Complex32]) {
            for chunk in samples.chunks(Self::PAYLOAD / self.fmt.bytes_per_sample()) {
                self.buf.clear();
                sdr_core::iq::encode(self.fmt, chunk, &mut self.buf);
                let _ = self.socket.send(&self.buf);
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::io::Write;

    fn open(driver: &'static str, id: &str) -> Result<Box<dyn Device>> {
        RawIq(driver).open(&DeviceInfo { driver: driver.into(), id: id.into(), label: String::new() })
    }

    #[test]
    fn ids() {
        let s = spec("iqtcp", "iqtcp://10.0.0.5:5000?fmt=cs16&rate=2048000&freq=100e6").unwrap();
        assert_eq!(s, Spec { addr: "10.0.0.5:5000".into(), fmt: IqFormat::Cs16, rate: Some(2_048_000.0), freq: 100e6 });
        assert_eq!(spec("soundiq", "soundiq://").unwrap().addr, "");
        assert!(spec("iqudp", "iqudp://127.0.0.1:5000?fmt=wav").is_err());
        assert!(spec("iqudp", "iqudp://127.0.0.1:5000?rate=fast").is_err());
        assert!(open("iqudp", "iqudp://127.0.0.1:0?fmt=cf32").is_err(), "the rate is required");
    }

    #[test]
    fn reads_cs16_over_tcp() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let sender = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut b = Vec::new();
            sdr_core::iq::encode(IqFormat::Cs16, &[Complex32::new(0.5, -0.25), Complex32::new(-1.0, 1.0)], &mut b);
            s.write_all(&b).unwrap();
        });
        let mut dev = open("iqtcp", &format!("iqtcp://{addr}?fmt=cs16&rate=48000&freq=7.1e6")).unwrap();
        assert_eq!((dev.sample_rate(), dev.frequency()), (48_000.0, 7.1e6));
        assert!(dev.set_frequency(7.2e6).is_err());
        let mut buf = [Complex32::default(); 2];
        assert_eq!(dev.read(&mut buf).unwrap(), 2);
        assert!((buf[0] - Complex32::new(0.5, -0.25)).norm() < 1e-4 && (buf[1] - Complex32::new(-1.0, 1.0)).norm() < 1e-4, "{buf:?}");
        sender.join().unwrap();
        assert!(dev.read(&mut buf).is_err(), "the sender hung up");
    }

    #[test]
    fn loopback_carries_iq_inside_the_program() {
        assert!(open("loopback", "loopback://nobody").err().unwrap().to_string().contains("nothing sends"));
        let out = LoopbackOut::new("rx1").unwrap();
        assert!(LoopbackOut::new("rx1").is_err(), "one sender per name");
        assert!(open("loopback", "loopback://rx1").is_err(), "the rate is not known before a block");
        out.send(145.8e6, 48e3, &[Complex32::new(1.0, 0.0)]);
        let mut dev = open("loopback", "loopback://rx1").unwrap();
        assert_eq!((dev.frequency(), dev.sample_rate()), (145.8e6, 48e3));
        let sent: Vec<Complex32> = (0..10).map(|i| Complex32::new(i as f32, 0.5)).collect();
        out.send(145.8e6, 96e3, &sent);
        let mut got = [Complex32::default(); 6];
        assert_eq!(dev.read(&mut got).unwrap(), 6);
        assert_eq!(dev.sample_rate(), 96e3, "a new rate comes with its block");
        assert_eq!(dev.read(&mut got).unwrap(), 4);
        assert_eq!(&got[..4], &sent[6..]);
        assert_eq!(dev.read(&mut got).unwrap(), 0, "nothing waiting");
        drop(out);
        assert!(dev.read(&mut got).is_err(), "the sender stopped");
        LoopbackOut::new("rx1").unwrap();
    }

    #[test]
    fn udp_out_reaches_udp_in() {
        let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut dev = open("iqudp", &format!("iqudp://127.0.0.1:{port}?fmt=cf32&rate=250000")).unwrap();
        let mut out = UdpIqOut::new(&format!("127.0.0.1:{port}"), IqFormat::Cf32).unwrap();
        // More than one datagram's worth (175 cf32 samples each).
        let sent: Vec<Complex32> = (0..400).map(|i| Complex32::new(i as f32 / 400.0, -0.5)).collect();
        out.send(&sent);
        let mut got = vec![Complex32::default(); 400];
        let mut n = 0;
        while n < 400 {
            let k = dev.read(&mut got[n..]).unwrap();
            assert!(k > 0, "datagrams lost after {n}");
            n += k;
        }
        assert_eq!(got, sent);
        // Nothing more comes: the read gives up after a moment instead of hanging.
        assert_eq!(dev.read(&mut got).unwrap(), 0);
    }
}
