//! Antenna rotator control over the network: Hamlib's `rotctld`, and Yaesu GS-232 and SPID
//! Rot2Prog controllers behind a serial-to-network bridge (ser2net or a network rotator
//! interface). A rotator on a local serial port is reached through `rotctld`, which speaks both.
//! Moves an antenna only; nothing here keys a transmitter.
//!
//! - rotctld: the extended response protocol (`+P az el`, `+p`, `+S`), replies end in `RPRT n`.
//! - GS-232A/B: `Waaa eee` sets, `C2` reads (`+0aaa+0eee` or `AZ=aaa  EL=eee`), `S` stops; CR ends
//!   each command.
//! - Rot2Prog: 13-byte commands `W H1-H4 PH V1-V4 PV K 0x20` (K = 0x2F set, 0x1F read, 0x0F stop),
//!   12-byte replies with the angle as digits in tenths of a degree plus 360. Set commands carry
//!   the controller's pulses per degree, learned from its first reply.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Rotctld,
    Gs232,
    Spid,
}

impl Protocol {
    pub const ALL: [Protocol; 3] = [Protocol::Rotctld, Protocol::Gs232, Protocol::Spid];

    pub fn name(self) -> &'static str {
        match self {
            Protocol::Rotctld => "Hamlib rotctld",
            Protocol::Gs232 => "Yaesu GS-232",
            Protocol::Spid => "SPID Rot2Prog",
        }
    }
}

/// rotctld's usual address.
pub const ROTCTLD_ADDR: &str = "127.0.0.1:4533";

pub struct Rotator {
    proto: Protocol,
    conn: BufReader<TcpStream>,
    /// Rot2Prog pulses per degree (from the controller's replies).
    spid_ppd: u8,
}

impl Rotator {
    /// Connects to `addr` (host:port, as the user typed it) and reads the position once, so a
    /// wrong address or protocol is reported at once.
    pub fn connect(proto: Protocol, addr: &str) -> Result<Self, String> {
        let addr = addr.trim();
        let err = |e: std::io::Error| format!("rotator at {addr}: {e}");
        let sa = addr.to_socket_addrs().map_err(err)?.next().ok_or(format!("rotator address {addr} not found"))?;
        let s = TcpStream::connect_timeout(&sa, TIMEOUT).map_err(err)?;
        s.set_read_timeout(Some(TIMEOUT)).map_err(err)?;
        s.set_write_timeout(Some(TIMEOUT)).map_err(err)?;
        s.set_nodelay(true).map_err(err)?;
        let mut r = Self { proto, conn: BufReader::new(s), spid_ppd: 1 };
        r.position()?;
        Ok(r)
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.conn.get_mut().write_all(bytes).map_err(|e| format!("rotator: {e}"))
    }

    /// Drops anything the controller sent unasked (echoes, prompts) before a query.
    fn drain(&mut self) {
        let s = self.conn.get_mut();
        if s.set_nonblocking(true).is_ok() {
            let mut junk = [0u8; 256];
            while matches!(s.read(&mut junk), Ok(n) if n > 0) {}
            let _ = s.set_nonblocking(false);
        }
        let n = self.conn.buffer().len();
        self.conn.consume(n);
    }

    fn line(&mut self) -> Result<String, String> {
        let mut buf = Vec::new();
        loop {
            let mut b = [0u8];
            match self.conn.read(&mut b) {
                Ok(0) => return Err("rotator closed the connection".into()),
                Ok(_) if b[0] == b'\r' || b[0] == b'\n' => {
                    if !buf.is_empty() {
                        return Ok(String::from_utf8_lossy(&buf).into_owned());
                    }
                }
                Ok(_) => buf.push(b[0]),
                Err(e) => return Err(format!("rotator: {e}")),
            }
        }
    }

    /// rotctld: one command, its `Key: value` lines.
    fn rotctld(&mut self, cmd: &str) -> Result<Vec<(String, String)>, String> {
        self.send(format!("+{cmd}\n").as_bytes())?;
        let mut out = Vec::new();
        loop {
            let l = self.line()?;
            if let Some(code) = l.trim().strip_prefix("RPRT ") {
                return match code.trim().parse::<i32>() {
                    Ok(0) => Ok(out),
                    Ok(n) => Err(format!("rotctld refused \"{cmd}\" (error {n})")),
                    Err(_) => Err(format!("rotctld sent \"{l}\"")),
                };
            }
            if let Some((k, v)) = l.split_once(':') {
                out.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }

    fn spid(&mut self, k: u8, az: f64, el: f64) -> Result<Option<(f64, f64)>, String> {
        let mut cmd = [b'W', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, k, 0x20];
        if k == 0x2F {
            let ppd = self.spid_ppd.max(1);
            for (at, v) in [(1, az), (6, el)] {
                let n = (f64::from(ppd) * (360.0 + v)).round().clamp(0.0, 9999.0) as u32;
                cmd[at..at + 4].copy_from_slice(format!("{n:04}").as_bytes());
                cmd[at + 4] = ppd;
            }
            self.send(&cmd)?;
            return Ok(None);
        }
        self.drain();
        self.send(&cmd)?;
        let mut r = [0u8; 12];
        self.conn.read_exact(&mut r).map_err(|e| format!("rotator: {e}"))?;
        let (pos, ppd) = parse_spid(&r)?;
        self.spid_ppd = ppd;
        Ok(Some(pos))
    }

    /// Azimuth and elevation now, degrees.
    pub fn position(&mut self) -> Result<(f64, f64), String> {
        match self.proto {
            Protocol::Rotctld => {
                let r = self.rotctld("p")?;
                let get = |k: &str| r.iter().find(|(key, _)| key == k).and_then(|(_, v)| v.parse::<f64>().ok());
                get("Azimuth").zip(get("Elevation")).ok_or("rotctld sent no position".into())
            }
            Protocol::Gs232 => {
                self.drain();
                self.send(b"C2\r")?;
                // An echo of an earlier W or S may still be on its way.
                loop {
                    let l = self.line()?;
                    if !l.starts_with(['W', 'S']) {
                        return parse_gs232(&l);
                    }
                }
            }
            Protocol::Spid => self.spid(0x1F, 0.0, 0.0)?.ok_or("no reply".into()),
        }
    }

    /// Turns to `az`/`el` (degrees; elevation 0–90, azimuth 0–360).
    pub fn set_position(&mut self, az: f64, el: f64) -> Result<(), String> {
        let (az, el) = (az.rem_euclid(360.0), el.clamp(0.0, 90.0));
        match self.proto {
            Protocol::Rotctld => self.rotctld(&format!("P {az:.1} {el:.1}")).map(drop),
            Protocol::Gs232 => self.send(format!("W{:03} {:03}\r", az.round() as u32 % 360, el.round() as u32).as_bytes()),
            Protocol::Spid => self.spid(0x2F, az, el).map(drop),
        }
    }

    pub fn stop(&mut self) -> Result<(), String> {
        match self.proto {
            Protocol::Rotctld => self.rotctld("S").map(drop),
            Protocol::Gs232 => self.send(b"S\r"),
            Protocol::Spid => self.spid(0x0F, 0.0, 0.0).map(drop),
        }
    }
}

/// GS-232 `C2` reply: the first two numbers (`+0180+0045`, `AZ=180  EL=045`).
pub fn parse_gs232(reply: &str) -> Result<(f64, f64), String> {
    let nums: Vec<f64> = reply.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    match nums[..] {
        [az, el, ..] => Ok((az, el)),
        _ => Err(format!("GS-232 sent \"{}\"", reply.trim())),
    }
}

/// Rot2Prog reply: (azimuth, elevation) and the pulses per degree.
pub fn parse_spid(r: &[u8; 12]) -> Result<((f64, f64), u8), String> {
    if r[0] != b'W' || r[11] != 0x20 || r[1..5].iter().chain(&r[6..10]).any(|&d| d > 9) {
        return Err("SPID sent a reply that is not Rot2Prog".into());
    }
    let angle = |d: &[u8]| f64::from(d[0]) * 100.0 + f64::from(d[1]) * 10.0 + f64::from(d[2]) + f64::from(d[3]) / 10.0 - 360.0;
    Ok(((angle(&r[1..5]), angle(&r[6..10])), r[5]))
}

/// What the UI asks the rotator thread to do.
pub enum Ask {
    Go(f64, f64),
    Stop,
}

/// A rotator on its own thread (network replies can take seconds): asks go in, the position (or
/// an error) comes back about once a second. Dropping it stops the rotator and closes the link.
pub struct Link {
    tx: Sender<Ask>,
    pub rx: Receiver<Result<(f64, f64), String>>,
}

impl Link {
    pub fn spawn(proto: Protocol, addr: String) -> Self {
        let (tx, ask) = channel();
        let (back, rx) = channel();
        std::thread::spawn(move || {
            let mut r = match Rotator::connect(proto, &addr) {
                Ok(r) => r,
                Err(e) => {
                    let _ = back.send(Err(e));
                    return;
                }
            };
            loop {
                let done = match ask.recv_timeout(Duration::from_secs(1)) {
                    Ok(Ask::Go(az, el)) => r.set_position(az, el),
                    Ok(Ask::Stop) => r.stop(),
                    Err(RecvTimeoutError::Timeout) => Ok(()),
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ = r.stop();
                        return;
                    }
                };
                let report = done.and_then(|_| r.position());
                if back.send(report).is_err() {
                    let _ = r.stop();
                    return;
                }
            }
        });
        Self { tx, rx }
    }

    pub fn ask(&self, a: Ask) {
        let _ = self.tx.send(a);
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! Stand-in controllers for each protocol on a local TCP port.
    use super::Protocol;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[derive(Default, Debug)]
    pub struct State {
        pub az: f64,
        pub el: f64,
        pub stops: usize,
    }

    pub fn spawn(proto: Protocol) -> (String, Arc<Mutex<State>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let state = Arc::new(Mutex::new(State::default()));
        let st = state.clone();
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let st = st.clone();
                std::thread::spawn(move || {
                    let mut w = conn.try_clone().unwrap();
                    let mut rd = BufReader::new(conn);
                    match proto {
                        Protocol::Rotctld => {
                            for line in rd.lines().map_while(Result::ok) {
                                let mut s = st.lock().unwrap();
                                let words: Vec<&str> = line.trim_start_matches('+').split_whitespace().collect();
                                let reply = match words.as_slice() {
                                    ["p"] => format!("get_pos:\nAzimuth: {:.6}\nElevation: {:.6}\nRPRT 0\n", s.az, s.el),
                                    ["P", a, e] => {
                                        (s.az, s.el) = (a.parse().unwrap(), e.parse().unwrap());
                                        format!("set_pos: {a} {e}\nRPRT 0\n")
                                    }
                                    ["S"] => {
                                        s.stops += 1;
                                        "stop:\nRPRT 0\n".into()
                                    }
                                    _ => "RPRT -4\n".into(),
                                };
                                if w.write_all(reply.as_bytes()).is_err() {
                                    return;
                                }
                            }
                        }
                        Protocol::Gs232 => {
                            let mut buf = Vec::new();
                            while rd.read_until(b'\r', &mut buf).is_ok_and(|n| n > 0) {
                                let cmd = String::from_utf8_lossy(&buf).trim().to_string();
                                buf.clear();
                                let mut s = st.lock().unwrap();
                                let reply = if cmd == "C2" {
                                    format!("AZ={:03}  EL={:03}\r\n", s.az as u32, s.el as u32)
                                } else if cmd == "S" {
                                    s.stops += 1;
                                    String::new()
                                } else if let Some(rest) = cmd.strip_prefix('W') {
                                    let (a, e) = rest.split_once(' ').unwrap();
                                    (s.az, s.el) = (a.parse().unwrap(), e.parse().unwrap());
                                    // Some controllers echo the command.
                                    format!("{cmd}\r")
                                } else {
                                    "?>\r".into()
                                };
                                if w.write_all(reply.as_bytes()).is_err() {
                                    return;
                                }
                            }
                        }
                        Protocol::Spid => {
                            let mut c = [0u8; 13];
                            while rd.read_exact(&mut c).is_ok() {
                                let mut s = st.lock().unwrap();
                                let num = |d: &[u8]| std::str::from_utf8(d).unwrap().parse::<f64>().unwrap();
                                match c[11] {
                                    // The controller is set to 2 pulses per degree.
                                    0x2F => (s.az, s.el) = (num(&c[1..5]) / f64::from(c[5]) - 360.0, num(&c[6..10]) / f64::from(c[10]) - 360.0),
                                    0x0F => s.stops += 1,
                                    _ => {}
                                }
                                if c[11] == 0x2F {
                                    continue;
                                }
                                let digits = |v: f64| {
                                    let t = ((v + 360.0) * 10.0).round() as u32;
                                    [(t / 1000) as u8, (t / 100 % 10) as u8, (t / 10 % 10) as u8, (t % 10) as u8]
                                };
                                let (a, e) = (digits(s.az), digits(s.el));
                                let r = [b'W', a[0], a[1], a[2], a[3], 2, e[0], e[1], e[2], e[3], 2, 0x20];
                                if w.write_all(&r).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                });
            }
        });
        (addr, state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(proto: Protocol) {
        let (addr, st) = fake::spawn(proto);
        let mut r = Rotator::connect(proto, &addr).unwrap();
        r.set_position(123.4, 45.6).unwrap();
        let (az, el) = r.position().unwrap();
        // GS-232 works in whole degrees, Rot2Prog here in half degrees.
        assert!((az - 123.4).abs() <= 0.6 && (el - 45.6).abs() <= 0.6, "{proto:?}: {az} {el}");
        r.stop().unwrap();
        // A query after the stop, so the fake has seen it.
        r.position().unwrap();
        assert_eq!(st.lock().unwrap().stops, 1, "{proto:?}");
        // Out-of-range requests are folded into range.
        r.set_position(-10.0, 120.0).unwrap();
        let (az, el) = r.position().unwrap();
        assert!((az - 350.0).abs() <= 0.6 && (el - 90.0).abs() <= 0.6, "{proto:?}: {az} {el}");
    }

    #[test]
    fn rotctld_moves_reads_and_stops() {
        round_trip(Protocol::Rotctld);
    }

    #[test]
    fn gs232_moves_reads_and_stops() {
        round_trip(Protocol::Gs232);
    }

    #[test]
    fn spid_moves_reads_and_stops() {
        round_trip(Protocol::Spid);
    }

    #[test]
    fn replies_are_parsed_or_refused() {
        assert_eq!(parse_gs232("+0180+0045").unwrap(), (180.0, 45.0));
        assert_eq!(parse_gs232("AZ=007  EL=090").unwrap(), (7.0, 90.0));
        assert!(parse_gs232("?>").is_err());
        let ok = [b'W', 3, 6, 0, 0, 10, 3, 9, 0, 5, 10, 0x20];
        assert_eq!(parse_spid(&ok).unwrap(), ((0.0, 30.5), 10));
        let bad = [b'X', 3, 6, 0, 0, 10, 3, 9, 0, 5, 10, 0x20];
        assert!(parse_spid(&bad).is_err());
        assert!(Rotator::connect(Protocol::Rotctld, "127.0.0.1:1").is_err());
    }

    #[test]
    fn link_reports_and_stops_when_dropped() {
        let (addr, st) = fake::spawn(Protocol::Rotctld);
        let link = Link::spawn(Protocol::Rotctld, addr);
        link.ask(Ask::Go(90.0, 10.0));
        let pos = (0..20).find_map(|_| link.rx.recv_timeout(Duration::from_secs(2)).ok()?.ok().filter(|p| p.0 == 90.0));
        assert_eq!(pos, Some((90.0, 10.0)));
        drop(link);
        let stopped = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            st.lock().unwrap().stops == 1
        });
        assert!(stopped, "dropping the link did not stop the rotator");
        let bad = Link::spawn(Protocol::Rotctld, "127.0.0.1:1".into());
        assert!(bad.rx.recv_timeout(Duration::from_secs(5)).unwrap().is_err());
    }
}
