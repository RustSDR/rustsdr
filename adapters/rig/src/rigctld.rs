//! Client for Hamlib's `rigctld` network daemon, which speaks to almost every transceiver's CAT
//! port. Uses the extended response protocol from the rigctld man page: each command is sent with a
//! `+` prefix and the reply is `Key: value` lines ending in `RPRT n` (0 = ok, negative = error).

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub const DEFAULT_ADDR: &str = "127.0.0.1:4532";
const TIMEOUT: Duration = Duration::from_secs(2);

pub struct Rigctld {
    addr: String,
    conn: Option<BufReader<TcpStream>>,
}

impl Rigctld {
    /// Connects now, so a wrong address or a stopped rigctld is reported at once.
    pub fn connect(addr: &str) -> Result<Self, String> {
        let mut r = Self { addr: addr.trim().to_string(), conn: None };
        r.open()?;
        Ok(r)
    }

    fn open(&mut self) -> Result<&mut BufReader<TcpStream>, String> {
        if self.conn.is_none() {
            let err = |e: std::io::Error| format!("rigctld at {}: {e}", self.addr);
            let sa = self.addr.to_socket_addrs().map_err(err)?.next().ok_or(format!("rigctld address {} not found", self.addr))?;
            let s = TcpStream::connect_timeout(&sa, TIMEOUT).map_err(err)?;
            s.set_read_timeout(Some(TIMEOUT)).map_err(err)?;
            s.set_write_timeout(Some(TIMEOUT)).map_err(err)?;
            s.set_nodelay(true).map_err(err)?;
            self.conn = Some(BufReader::new(s));
        }
        Ok(self.conn.as_mut().unwrap())
    }

    /// Sends one command and returns its `Key: value` lines. A broken connection is reopened and
    /// the command sent once more (all commands used here are safe to repeat).
    fn cmd(&mut self, line: &str) -> Result<Vec<(String, String)>, String> {
        match self.try_cmd(line) {
            Err(Fail::Io(_)) => {
                self.conn = None;
                self.try_cmd(line).map_err(Fail::into_string)
            }
            r => r.map_err(Fail::into_string),
        }
    }

    fn try_cmd(&mut self, line: &str) -> Result<Vec<(String, String)>, Fail> {
        let conn = self.open().map_err(Fail::Io)?;
        let io = |e: std::io::Error| Fail::Io(e.to_string());
        conn.get_mut().write_all(format!("+{line}\n").as_bytes()).map_err(io)?;
        let mut out = Vec::new();
        loop {
            let mut l = String::new();
            if conn.read_line(&mut l).map_err(io)? == 0 {
                return Err(Fail::Io("rigctld closed the connection".into()));
            }
            let l = l.trim();
            if let Some(code) = l.strip_prefix("RPRT ") {
                return match code.trim().parse::<i32>() {
                    Ok(0) => Ok(out),
                    Ok(n) => Err(Fail::Rig(format!("rigctld refused \"{line}\" (error {n})"))),
                    Err(_) => Err(Fail::Io(format!("bad reply \"{l}\""))),
                };
            }
            if let Some((k, v)) = l.split_once(':') {
                out.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }

    fn get(&mut self, line: &str, key: &str) -> Result<String, String> {
        let reply = self.cmd(line)?;
        reply.into_iter().find(|(k, _)| k == key).map(|(_, v)| v).ok_or(format!("rigctld sent no {key}"))
    }

    pub fn frequency(&mut self) -> Result<f64, String> {
        self.get("f", "Frequency")?.parse().map_err(|_| "rigctld sent a bad frequency".into())
    }

    pub fn set_frequency(&mut self, hz: f64) -> Result<(), String> {
        self.cmd(&format!("F {}", hz.round() as i64)).map(drop)
    }

    pub fn mode(&mut self) -> Result<String, String> {
        self.get("m", "Mode")
    }

    /// Upper sideband for data: the rig's data mode (Hamlib `PKTUSB`, the radio's DATA-U) if it has
    /// one, else plain USB. Passband 0 = the rig's default for the mode. Returns the mode set.
    pub fn set_data_mode(&mut self) -> Result<&'static str, String> {
        match self.cmd("M PKTUSB 0") {
            Ok(_) => Ok("PKTUSB"),
            Err(_) => self.cmd("M USB 0").map(|_| "USB"),
        }
    }

    /// FM for packet: the rig's FM data mode (Hamlib `PKTFM`) if it has one, else plain FM.
    pub fn set_fm_data_mode(&mut self) -> Result<&'static str, String> {
        match self.cmd("M PKTFM 0") {
            Ok(_) => Ok("PKTFM"),
            Err(_) => self.cmd("M FM 0").map(|_| "FM"),
        }
    }

    pub fn ptt(&mut self) -> Result<bool, String> {
        Ok(self.get("t", "PTT")? != "0")
    }

    // shortcut: `T 1` (plain TX); some rigs take USB audio only with `T 3` (TX data); add a setting when a user needs it.
    pub fn set_ptt(&mut self, on: bool) -> Result<(), String> {
        self.cmd(if on { "T 1" } else { "T 0" }).map(drop)
    }

    /// Keys the transmitter; it is released when the guard drops (also on error or panic).
    pub fn key(&mut self) -> Result<Keyed<'_>, String> {
        if let Err(e) = self.set_ptt(true) {
            // The rig may have keyed even though the reply was lost.
            let _ = self.set_ptt(false);
            return Err(e);
        }
        Ok(Keyed(self))
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }
}

/// Follows a rig's dial (SDR++'s rigctl client): a thread asks rigctld for the frequency every
/// `every` and keeps the latest, so a receiver can sit on the rig's dial as its panadapter. Read
/// only: it never sets anything on the rig. Stops when dropped.
pub struct Follow {
    state: std::sync::Arc<std::sync::Mutex<Followed>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Default)]
struct Followed {
    /// A dial not yet taken by [`Follow::changed`].
    new: Option<f64>,
    error: Option<String>,
}

impl Follow {
    pub fn start(addr: &str, every: Duration) -> Self {
        use std::sync::atomic::Ordering;
        let (state, stop) = (std::sync::Arc::new(std::sync::Mutex::new(Followed::default())), std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let (st, halt) = (state.clone(), stop.clone());
        let mut rig = Rigctld { addr: addr.trim().to_string(), conn: None };
        std::thread::spawn(move || {
            let mut last = None;
            while !halt.load(Ordering::Relaxed) {
                let r = rig.frequency();
                let mut s = st.lock().unwrap();
                match r {
                    Ok(hz) => {
                        if last != Some(hz) {
                            (last, s.new) = (Some(hz), Some(hz));
                        }
                        s.error = None;
                    }
                    Err(e) => {
                        // Reconnect next time (rigctld restarted, rig switched off and on).
                        rig.conn = None;
                        s.error = Some(e);
                    }
                }
                drop(s);
                std::thread::sleep(every);
            }
        });
        Self { state, stop }
    }

    /// The rig's dial, Hz, when it moved since the last call (the first reading counts as a move).
    pub fn changed(&self) -> Option<f64> {
        self.state.lock().unwrap().new.take()
    }

    /// Why the last reading failed, while it keeps failing.
    pub fn error(&self) -> Option<String> {
        self.state.lock().unwrap().error.clone()
    }
}

impl Drop for Follow {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

enum Fail {
    Io(String),
    Rig(String),
}

impl Fail {
    fn into_string(self) -> String {
        match self {
            Fail::Io(s) | Fail::Rig(s) => s,
        }
    }
}

/// PTT held on; dropping it releases PTT.
pub struct Keyed<'a>(&'a mut Rigctld);

impl Drop for Keyed<'_> {
    fn drop(&mut self) {
        if self.0.set_ptt(false).is_err() {
            // Last resort: a fresh connection.
            self.0.conn = None;
            let _ = self.0.set_ptt(false);
        }
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! A tiny rigctld stand-in: frequency, mode and PTT, extended responses, optional faults.
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[derive(Default, Debug)]
    pub struct State {
        pub freq: i64,
        pub mode: String,
        pub ptt: bool,
        /// Every PTT change, in order.
        pub ptt_log: Vec<bool>,
        /// Modes the rig refuses (like a rig without PKTUSB).
        pub refuse_modes: Vec<String>,
        /// Close each connection after this many commands.
        pub drop_after: Option<usize>,
        pub connections: usize,
    }

    /// Starts the server; returns its address and shared state.
    pub fn spawn() -> (String, Arc<Mutex<State>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let state = Arc::new(Mutex::new(State { mode: "USB".into(), ..Default::default() }));
        let st = state.clone();
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                st.lock().unwrap().connections += 1;
                let st = st.clone();
                std::thread::spawn(move || {
                    let mut w = conn.try_clone().unwrap();
                    for (n, line) in BufReader::new(conn).lines().map_while(Result::ok).enumerate() {
                        let mut s = st.lock().unwrap();
                        let words: Vec<&str> = line.trim_start_matches('+').split_whitespace().collect();
                        let reply = match words.as_slice() {
                            ["f"] => format!("get_freq:\nFrequency: {}\nRPRT 0\n", s.freq),
                            ["F", hz] => match hz.parse() {
                                Ok(hz) => {
                                    s.freq = hz;
                                    format!("set_freq: {hz}\nRPRT 0\n")
                                }
                                Err(_) => "RPRT -1\n".into(),
                            },
                            ["m"] => format!("get_mode:\nMode: {}\nPassband: 2400\nRPRT 0\n", s.mode),
                            ["M", m, _] if s.refuse_modes.iter().any(|r| r == m) => "set_mode: \nRPRT -1\n".into(),
                            ["M", m, _] => {
                                s.mode = m.to_string();
                                format!("set_mode: {m}\nRPRT 0\n")
                            }
                            ["t"] => format!("get_ptt:\nPTT: {}\nRPRT 0\n", s.ptt as u8),
                            ["T", v] => {
                                s.ptt = *v != "0";
                                let p = s.ptt;
                                s.ptt_log.push(p);
                                format!("set_ptt: {v}\nRPRT 0\n")
                            }
                            _ => "RPRT -4\n".into(),
                        };
                        if w.write_all(reply.as_bytes()).is_err() {
                            return;
                        }
                        if s.drop_after.is_some_and(|d| n + 1 >= d) {
                            return;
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

    #[test]
    fn frequency_mode_and_ptt() {
        let (addr, st) = fake::spawn();
        let mut r = Rigctld::connect(&addr).unwrap();
        r.set_frequency(7_078_000.0).unwrap();
        assert_eq!(r.frequency().unwrap(), 7_078_000.0);
        assert_eq!(r.set_data_mode().unwrap(), "PKTUSB");
        assert_eq!(r.mode().unwrap(), "PKTUSB");
        r.set_ptt(true).unwrap();
        assert!(r.ptt().unwrap());
        r.set_ptt(false).unwrap();
        assert!(!st.lock().unwrap().ptt);
    }

    #[test]
    fn falls_back_to_usb_and_reports_errors() {
        let (addr, st) = fake::spawn();
        st.lock().unwrap().refuse_modes = vec!["PKTUSB".into()];
        let mut r = Rigctld::connect(&addr).unwrap();
        assert_eq!(r.set_data_mode().unwrap(), "USB");
        st.lock().unwrap().refuse_modes.push("USB".into());
        assert!(r.set_data_mode().unwrap_err().contains("error -1"));
        assert!(r.cmd("X").unwrap_err().contains("error -4"));
        assert!(Rigctld::connect("127.0.0.1:1").is_err());
    }

    #[test]
    fn reconnects_after_the_connection_drops() {
        let (addr, st) = fake::spawn();
        st.lock().unwrap().drop_after = Some(1);
        let mut r = Rigctld::connect(&addr).unwrap();
        r.set_frequency(14_078_000.0).unwrap();
        assert_eq!(r.frequency().unwrap(), 14_078_000.0);
        assert!(st.lock().unwrap().connections >= 2);
    }

    #[test]
    fn ptt_released_when_the_guard_drops() {
        let (addr, st) = fake::spawn();
        let mut r = Rigctld::connect(&addr).unwrap();
        let res: Result<(), String> = (|| {
            let _k = r.key()?;
            assert!(st.lock().unwrap().ptt);
            Err("audio failed".into())
        })();
        assert!(res.is_err());
        assert_eq!(st.lock().unwrap().ptt_log, [true, false]);
    }

    /// Polls until `f` gives something or a second passes.
    fn wait<T>(f: impl Fn() -> Option<T>) -> Option<T> {
        (0..100).find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            f()
        })
    }

    #[test]
    fn follows_the_dial_and_reports_a_lost_rig() {
        let (addr, st) = fake::spawn();
        st.lock().unwrap().freq = 7_074_000;
        let f = Follow::start(&addr, Duration::from_millis(5));
        assert_eq!(wait(|| f.changed()), Some(7_074_000.0));
        // An unchanged dial is not reported again; a turned one is.
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(f.changed(), None);
        st.lock().unwrap().freq = 14_074_000;
        assert_eq!(wait(|| f.changed()), Some(14_074_000.0));
        // Following never sets anything on the rig.
        assert_eq!(st.lock().unwrap().freq, 14_074_000);
        assert!(f.error().is_none());
        drop(f);
        let gone = Follow::start("127.0.0.1:1", Duration::from_millis(5));
        assert!(wait(|| gone.error()).is_some_and(|e| e.contains("127.0.0.1:1")));
        assert_eq!(gone.changed(), None);
    }

    /// Against Hamlib's own `rigctld` with its dummy rig (`-m 1`); CI installs Hamlib and runs it
    /// with `--ignored`.
    #[test]
    #[ignore = "needs Hamlib's rigctld on the PATH"]
    fn real_rigctld_dummy_rig() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut d = std::process::Command::new("rigctld")
            .args(["-m", "1", "-T", "127.0.0.1", "-t", &port.to_string()])
            .spawn()
            .expect("rigctld on the PATH");
        let addr = format!("127.0.0.1:{port}");
        let r = (0..50).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            Rigctld::connect(&addr).ok()
        });
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut r = r.expect("rigctld listening");
            r.set_frequency(7_078_000.0).unwrap();
            assert_eq!(r.frequency().unwrap(), 7_078_000.0);
            let set = r.set_data_mode().unwrap();
            assert_eq!(r.mode().unwrap(), set);
            {
                let _k = r.key().unwrap();
            }
            assert!(!r.ptt().unwrap(), "PTT released when the guard drops");
        }));
        let _ = d.kill();
        let _ = d.wait();
        if let Err(p) = res {
            std::panic::resume_unwind(p);
        }
    }
}
