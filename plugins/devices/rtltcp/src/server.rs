//! rtl_tcp server: shares any open `Device` with rtl_tcp clients (SDR++, gqrx, SDR#, our own client).
//! One client at a time, as with the original tool. Commands map onto the device's JSON settings where
//! it has a matching one (gain_db, ppm, bias_tee, digital_agc, direct_sampling).

use crate::proto;
use sdr_core::{Complex32, Device};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// Serves `dev` on `listen` until `stop` is set.
pub fn serve(dev: &mut dyn Device, listen: SocketAddr, stop: &AtomicBool) -> Result<(), String> {
    let mut server = Server::bind(listen)?;
    eprintln!("rtl_tcp server on {} sharing {}. Ctrl-C to stop.", server.addr()?, dev.info().label);
    if !listen.ip().is_loopback() {
        eprintln!("No password: anyone who can reach this port can use the device.");
    }
    while !stop.load(Ordering::Relaxed) {
        if !server.poll(dev, 1)? {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Ok(())
}

/// The server a step at a time, for a host that lends it the device in steps (the app's radio
/// jobs). One client at a time.
pub struct Server {
    listener: TcpListener,
    client: Option<Client>,
}

struct Client {
    stream: TcpStream,
    peer: SocketAddr,
    /// Commands from the client's reader thread.
    rx: mpsc::Receiver<(u8, u32)>,
    buf: Vec<Complex32>,
    bytes: Vec<u8>,
}

impl Server {
    pub fn bind(listen: SocketAddr) -> Result<Self, String> {
        let listener = TcpListener::bind(listen).map_err(|e| format!("cannot listen on {listen}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(Self { listener, client: None })
    }

    pub fn addr(&self) -> Result<SocketAddr, String> {
        self.listener.local_addr().map_err(|e| e.to_string())
    }

    /// Takes a waiting client, or streams about `budget` samples (one block at least) to the one
    /// connected; false when there is none. A client that leaves is logged and dropped; only a
    /// failing listener is an error.
    pub fn poll(&mut self, dev: &mut dyn Device, budget: usize) -> Result<bool, String> {
        let Some(c) = &mut self.client else {
            match self.listener.accept() {
                Ok((stream, peer)) => {
                    eprintln!("client {peer} connected");
                    match Client::start(dev, stream, peer) {
                        Ok(c) => self.client = Some(c),
                        Err(e) => eprintln!("client {peer} left ({e})"),
                    }
                    return Ok(true);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e.to_string()),
            }
        };
        if let Err(e) = c.stream_for(dev, budget) {
            // Also ends the command reader thread.
            let _ = c.stream.shutdown(Shutdown::Both);
            eprintln!("client {} left ({e})", c.peer);
            self.client = None;
        }
        Ok(true)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(c) = &self.client {
            let _ = c.stream.shutdown(Shutdown::Both);
            eprintln!("client {} left (stopped)", c.peer);
        }
    }
}

impl Client {
    /// Sends the header and starts reading the client's commands.
    fn start(dev: &mut dyn Device, stream: TcpStream, peer: SocketAddr) -> Result<Self, String> {
        let mut client = stream;
        client.set_nonblocking(false).map_err(|e| e.to_string())?;
        // A client that stops reading is dropped instead of blocking the device (and `stop`) forever.
        client.set_write_timeout(Some(Duration::from_secs(5))).map_err(|e| e.to_string())?;
        let settings = dev.settings();
        let tuner = settings["tuner"].as_str().map_or(0, proto::tuner_code);
        let gains = settings["gains_db"].as_array().map_or(0, Vec::len) as u32;
        client.write_all(&proto::header(tuner, gains)).map_err(|e| e.to_string())?;

        let (tx, rx) = mpsc::channel();
        let mut reader = client.try_clone().map_err(|e| e.to_string())?;
        std::thread::spawn(move || {
            let mut c = [0u8; 5];
            while reader.read_exact(&mut c).is_ok() && tx.send((c[0], u32::from_be_bytes([c[1], c[2], c[3], c[4]]))).is_ok() {}
        });
        Ok(Self { stream: client, peer, rx, buf: Vec::new(), bytes: Vec::new() })
    }

    /// Applies the client's commands and streams blocks to it until about `budget` samples went.
    fn stream_for(&mut self, dev: &mut dyn Device, budget: usize) -> Result<(), String> {
        let mut sent = 0;
        loop {
            while let Ok((cmd, arg)) = self.rx.try_recv() {
                // Antenna power stays with this machine, as in `rustsdr serve`: rtl_tcp has no password.
                if cmd == proto::SET_BIAS_TEE && !self.peer.ip().to_canonical().is_loopback() {
                    eprintln!("ignoring bias-tee change from {}", self.peer);
                    continue;
                }
                if let Err(e) = apply(dev, cmd, arg) {
                    eprintln!("rtl_tcp command {cmd:#04x} {arg}: {e}");
                }
            }
            // ~20 ms per write keeps command latency low.
            self.buf.resize((dev.sample_rate() / 50.0).max(512.0) as usize, Complex32::default());
            let n = dev.read(&mut self.buf).map_err(|e| e.to_string())?;
            self.bytes.clear();
            sdr_core::iq::encode(sdr_core::iq::IqFormat::Cu8, &self.buf[..n], &mut self.bytes);
            self.stream.write_all(&self.bytes).map_err(|e| e.to_string())?;
            sent += n;
            // Nothing waiting (a radio that delivers between steps): go on next step.
            if n == 0 || sent >= budget {
                return Ok(());
            }
        }
    }
}

fn apply(dev: &mut dyn Device, cmd: u8, arg: u32) -> Result<(), String> {
    let mut s = dev.settings();
    let (key, v) = match cmd {
        proto::SET_FREQ => return dev.set_frequency(arg as f64).map_err(|e| e.to_string()),
        proto::SET_RATE => return dev.set_sample_rate(arg as f64).map_err(|e| e.to_string()),
        proto::SET_GAIN_MODE if arg == 0 => ("gain_db", Value::Null),
        // Manual mode alone changes nothing; the gain value follows.
        proto::SET_GAIN_MODE => return Ok(()),
        proto::SET_GAIN => ("gain_db", (arg as f64 / 10.0).into()),
        proto::SET_GAIN_INDEX => (
            "gain_db",
            s["gains_db"]
                .get(arg as usize)
                .cloned()
                .ok_or("gain index out of range")?,
        ),
        proto::SET_PPM => ("ppm", (arg as i32).into()),
        proto::SET_AGC => ("digital_agc", (arg != 0).into()),
        proto::SET_DIRECT_SAMPLING => ("direct_sampling", arg.into()),
        proto::SET_BIAS_TEE => ("bias_tee", (arg != 0).into()),
        // Test mode, offset tuning, IF gain, crystal settings: not supported; ignored like an unknown command.
        _ => return Ok(()),
    };
    if s.get(key).is_none_or(|old| *old == v) {
        return Ok(());
    }
    s[key] = v;
    dev.set_settings(s).map_err(|e| e.to_string())
}

/// Serves IQ handed to it block by block (one receiver's own IQ) to rtl_tcp clients, as u8
/// samples at the sender's rate. A client's commands are read and ignored: the receiver sets the
/// frequency and rate, so the client must be set to the same rate. Several clients may listen.
/// Never blocks the sender: blocks a slow network cannot take are dropped.
pub struct IqServer {
    tx: mpsc::SyncSender<Vec<Complex32>>,
    addr: SocketAddr,
}

impl IqServer {
    pub fn bind(listen: SocketAddr) -> Result<Self, String> {
        let listener = TcpListener::bind(listen).map_err(|e| format!("cannot listen on {listen}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::sync_channel::<Vec<Complex32>>(64);
        std::thread::Builder::new()
            .name("rtl_tcp IQ out".into())
            .spawn(move || {
                let mut clients: Vec<TcpStream> = Vec::new();
                let mut bytes = Vec::new();
                // Ends when the server is dropped (the sender goes away).
                loop {
                    let block = match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(b) => Some(b),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    while let Ok((s, peer)) = listener.accept() {
                        let ok = s.set_nonblocking(false).is_ok()
                            && s.set_write_timeout(Some(Duration::from_secs(2))).is_ok()
                            && (&s).write_all(&proto::header(0, 0)).is_ok();
                        // Commands are drained so the client never stalls on a full socket.
                        if ok && let Ok(mut r) = s.try_clone() {
                            std::thread::spawn(move || while r.read(&mut [0; 64]).is_ok_and(|n| n > 0) {});
                            eprintln!("IQ client {peer} connected");
                            clients.push(s);
                        }
                    }
                    if let Some(b) = block {
                        bytes.clear();
                        sdr_core::iq::encode(sdr_core::iq::IqFormat::Cu8, &b, &mut bytes);
                        clients.retain(|mut c| {
                            let ok = c.write_all(&bytes).is_ok();
                            if !ok {
                                // Also ends its command reader.
                                let _ = c.shutdown(Shutdown::Both);
                            }
                            ok
                        });
                    }
                }
                for c in clients {
                    let _ = c.shutdown(Shutdown::Both);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { tx, addr })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn send(&self, block: &[Complex32]) {
        let _ = self.tx.try_send(block.to_vec());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RtlTcpPlugin, address};
    use sdr_core::DeviceInfo;
    use sdr_plugin_api::DevicePlugin;

    #[test]
    fn serves_one_receivers_iq_to_an_rtl_tcp_client() {
        let srv = IqServer::bind(([127, 0, 0, 1], 0).into()).unwrap();
        let id = format!("rtltcp://{}", srv.addr());
        assert_eq!(address(&id), srv.addr().to_string());
        let mut dev = RtlTcpPlugin.open(&DeviceInfo { driver: "rtltcp".into(), id, label: String::new() }).unwrap();
        // The client is taken on the server's next turn; blocks sent before it are not its.
        let block = [Complex32::new(1.0, -1.0), Complex32::new(0.0, 0.5)];
        let mut got = [Complex32::default(); 2];
        let t0 = std::time::Instant::now();
        loop {
            srv.send(&block);
            std::thread::sleep(Duration::from_millis(150));
            if dev.read(&mut got).is_ok() {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(5), "no IQ reached the client");
        }
        assert!((got[0] - block[0]).norm() < 0.01 && (got[1] - block[1]).norm() < 0.01, "{got:?}");
        assert_eq!(dev.settings()["tuner"], "Unknown");
        drop(srv);
        let mut rest = [Complex32::default(); 4096];
        assert!(dev.read(&mut rest).is_err(), "the server went away");
    }
}
