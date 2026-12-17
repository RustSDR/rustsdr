//! A blocking TCP listener for the rigctl protocol: one thread accepts, one thread per client.
//! The frontend keeps feeding session events into the shared `Rig`.

use crate::Rig;
use sdr_core::Command;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Running server. Dropping it stops accepting and closes clients within ~0.5 s.
pub struct Server {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl Server {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the blocking accept.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
    }
}

/// Listens on `addr` (e.g. `127.0.0.1:7356`; port 0 picks one). Each client's commands go to
/// `send`. Anyone who can reach the port can tune the radio: bind to loopback unless you mean it.
pub fn spawn(
    addr: impl std::net::ToSocketAddrs,
    rig: Arc<Mutex<Rig>>,
    send: impl Fn(Command) + Send + Sync + 'static,
) -> std::io::Result<Server> {
    let listener = TcpListener::bind(addr)?;
    let addr = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let send = Arc::new(send);
    let flag = stop.clone();
    std::thread::Builder::new()
        .name("rigctl".into())
        .spawn(move || {
            for conn in listener.incoming() {
                if flag.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(stream) = conn else { continue };
                let (rig, send, flag) = (rig.clone(), send.clone(), flag.clone());
                std::thread::spawn(move || {
                    let _ = client(stream, &rig, &*send, &flag);
                });
            }
        })?;
    Ok(Server { addr, stop })
}

fn client(
    stream: TcpStream,
    rig: &Mutex<Rig>,
    send: &dyn Fn(Command),
    stop: &AtomicBool,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    let mut out = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        // At most one byte over the limit per call, so the check below runs before the line grows.
        match (&mut reader).take(1025).read_line(&mut line) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
        // Lines over 1 KiB are not rigctl; drop the client rather than buffer without bound.
        if line.len() > 1024 {
            return Ok(());
        }
        if !line.ends_with('\n') {
            continue;
        }
        // A web page can POST here (no-cors) and have its body lines run as commands: refuse HTTP.
        if line.trim_end().ends_with("HTTP/1.1") || line.trim_end().ends_with("HTTP/1.0") {
            return Ok(());
        }
        let reply = rig.lock().unwrap().execute(&line);
        line.clear();
        reply.commands.into_iter().for_each(send);
        if reply.close {
            return Ok(());
        }
        out.write_all(reply.text.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_core::Event;

    /// The server hung up on `c` (rather than the read timing out).
    fn closed(c: &mut TcpStream) -> bool {
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        match c.read(&mut [0; 64]) {
            Ok(n) => n == 0,
            Err(e) => !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut),
        }
    }

    #[test]
    fn long_lines_and_http_are_dropped() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let s2 = sent.clone();
        let server = spawn("127.0.0.1:0", Arc::new(Mutex::new(Rig::new())), move |c| s2.lock().unwrap().push(c)).unwrap();
        let mut c = TcpStream::connect(server.addr()).unwrap();
        c.write_all(&[b'f'; 2048]).unwrap();
        assert!(closed(&mut c), "2 KiB without a newline");
        let mut c = TcpStream::connect(server.addr()).unwrap();
        c.write_all(b"POST / HTTP/1.1\r\nHost: 127.0.0.1:4532\r\nContent-Type: text/plain\r\n\r\nF 7100000\n").unwrap();
        assert!(closed(&mut c), "HTTP request");
        assert!(sent.lock().unwrap().is_empty());
    }

    #[test]
    fn serves_over_tcp() {
        let rig = Arc::new(Mutex::new(Rig::new()));
        rig.lock()
            .unwrap()
            .update(&Event::FrequencyChanged { hz: 7.074e6 });
        let sent = Arc::new(Mutex::new(Vec::new()));
        let s2 = sent.clone();
        let server = spawn("127.0.0.1:0", rig, move |c| s2.lock().unwrap().push(c)).unwrap();
        let mut c = TcpStream::connect(server.addr()).unwrap();
        c.write_all(b"f\nF 7100000\nq\n").unwrap();
        let mut got = String::new();
        c.read_to_string(&mut got).unwrap();
        assert_eq!(got, "7074000\nRPRT 0\n");
        assert_eq!(
            *sent.lock().unwrap(),
            vec![Command::SetFrequency { hz: 7.1e6 }]
        );
    }
}
