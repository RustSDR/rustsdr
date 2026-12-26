//! Client for Hamlib's `rigctld` network daemon, which speaks to almost every transceiver's CAT
//! port. Uses the extended response protocol from the rigctld man page: each command is sent with a
//! `+` prefix and the reply is `Key: value` lines ending in `RPRT n` (0 = ok, negative = error).
//! [`Launch`] and [`Daemon`] start rigctld for the user with the rig's serial settings and PTT line
//! (CAT, DTR or RTS), so a serial port is only ever opened by Hamlib.

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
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

    /// The rig's own split: VFO B transmits on `tx_hz` in the data mode (USB if it has none); VFO A,
    /// the receive dial, stays where it is.
    pub fn set_split(&mut self, tx_hz: f64) -> Result<(), String> {
        self.cmd("S 1 VFOB")?;
        self.cmd(&format!("I {}", tx_hz.round() as i64))?;
        if self.cmd("X PKTUSB 0").is_err() {
            self.cmd("X USB 0")?;
        }
        Ok(())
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

/// Hamlib's serial handshake (`serial_handshake`); `Default` leaves the model's own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Handshake {
    #[default]
    Default,
    None,
    XonXoff,
    Hardware,
}

/// What keys the transmitter when rigctld gets `T 1`: the CAT command, or a line of a serial port.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PttLine {
    #[default]
    Cat,
    Dtr,
    Rts,
}

/// How to start rigctld for the user: the rig model and its CAT serial port settings, and the PTT line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Launch {
    /// Hamlib model number (`rigctl -l`); 1 is the dummy rig: no CAT, only a PTT line.
    pub model: u32,
    /// The CAT serial port (`/dev/ttyUSB0`, `COM3`).
    pub port: String,
    /// 0 = the model's default speed.
    pub baud: u32,
    /// 0 = default, else 7 or 8.
    pub data_bits: u8,
    /// 0 = default, else 1 or 2.
    pub stop_bits: u8,
    pub handshake: Handshake,
    pub ptt: PttLine,
    /// The port whose DTR or RTS keys; empty = the CAT port.
    pub ptt_port: String,
}

impl Default for Launch {
    fn default() -> Self {
        Self { model: 1, port: String::new(), baud: 0, data_bits: 0, stop_bits: 0, handshake: Handshake::Default, ptt: PttLine::Cat, ptt_port: String::new() }
    }
}

impl Launch {
    /// A rig with CAT (not the dummy rig): RustSDR can set its dial.
    pub fn has_cat(&self) -> bool {
        self.model != 1
    }

    /// rigctld's arguments, listening on `addr` (which must be on this computer).
    pub fn args(&self, addr: &str) -> Result<Vec<String>, String> {
        let (host, port) = addr.trim().rsplit_once(':').ok_or(format!("{addr}: no port"))?;
        if !matches!(host, "127.0.0.1" | "localhost") {
            return Err("a rigctld started here listens on 127.0.0.1 only".into());
        }
        let port: u16 = port.parse().map_err(|_| format!("{addr}: bad port"))?;
        // Values that look like options would be read as options.
        let path = |p: &str| (!p.trim().starts_with('-')).then(|| p.trim().to_string()).ok_or(format!("{p}: not a serial port"));
        let cat = path(&self.port)?;
        if self.model == 0 {
            return Err("pick the rig's Hamlib model number (rigctl -l lists them; 1 = no CAT)".into());
        }
        if self.has_cat() && cat.is_empty() {
            return Err("type the rig's CAT serial port".into());
        }
        let mut a: Vec<String> = ["-m", &self.model.to_string(), "-T", "127.0.0.1", "-t", &port.to_string()].map(String::from).to_vec();
        if !cat.is_empty() {
            a.extend(["-r".into(), cat.clone()]);
        }
        if self.baud > 0 {
            a.extend(["-s".into(), self.baud.to_string()]);
        }
        let mut conf = Vec::new();
        if matches!(self.data_bits, 7 | 8) {
            conf.push(format!("data_bits={}", self.data_bits));
        }
        if matches!(self.stop_bits, 1 | 2) {
            conf.push(format!("stop_bits={}", self.stop_bits));
        }
        match self.handshake {
            Handshake::Default => {}
            Handshake::None => conf.push("serial_handshake=None".into()),
            Handshake::XonXoff => conf.push("serial_handshake=XONXOFF".into()),
            Handshake::Hardware => conf.push("serial_handshake=Hardware".into()),
        }
        if !conf.is_empty() {
            a.extend(["-C".into(), conf.join(",")]);
        }
        let line = match self.ptt {
            PttLine::Cat => None,
            PttLine::Dtr => Some("DTR"),
            PttLine::Rts => Some("RTS"),
        };
        if let Some(line) = line {
            let p = path(&self.ptt_port)?;
            let p = if p.is_empty() { cat } else { p };
            if p.is_empty() {
                return Err(format!("type the serial port whose {line} keys the rig"));
            }
            a.extend(["-P".into(), line.into(), "-p".into(), p]);
        }
        Ok(a)
    }
}

/// A rigctld started by RustSDR; stopped when dropped.
#[derive(Default)]
pub struct Daemon(Mutex<Option<(Vec<String>, Child)>>);

impl Daemon {
    /// Starts `program` (rigctld) with `args` unless it already runs with them, then waits up to
    /// 3 s for it to listen on `addr`.
    pub fn ensure(&self, program: &str, args: &[String], addr: &str) -> Result<(), String> {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((a, c)) = g.as_mut() {
            if a == args && matches!(c.try_wait(), Ok(None)) {
                return Ok(());
            }
            let _ = c.kill();
            let _ = c.wait();
        }
        *g = None;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start {program}: {e} (is Hamlib installed?)"))?;
        for _ in 0..30 {
            if let Ok(Some(status)) = child.try_wait() {
                let mut why = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ = e.read_to_string(&mut why);
                }
                return Err(format!("{program} stopped ({status}): {}", why.trim()));
            }
            if TcpStream::connect(addr.trim()).is_ok() {
                *g = Some((args.to_vec(), child));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = child.kill();
        let _ = child.wait();
        Err(format!("{program} did not start listening on {addr}"))
    }

    pub fn running(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut().is_some_and(|(_, c)| matches!(c.try_wait(), Ok(None)))
    }

    pub fn stop(&self) {
        if let Some((_, mut c)) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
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
        /// Every dial change, in order.
        pub freq_log: Vec<i64>,
        /// Split on, and VFO B's frequency and mode.
        pub split: bool,
        pub tx_freq: i64,
        pub tx_mode: String,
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
                                    s.freq_log.push(hz);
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
                            ["S", on, "VFOB"] => {
                                s.split = *on != "0";
                                "set_split_vfo: \nRPRT 0\n".into()
                            }
                            ["I", hz] => match hz.parse() {
                                Ok(hz) => {
                                    s.tx_freq = hz;
                                    "set_split_freq: \nRPRT 0\n".into()
                                }
                                Err(_) => "RPRT -1\n".into(),
                            },
                            ["X", m, _] if s.refuse_modes.iter().any(|r| r == m) => "RPRT -1\n".into(),
                            ["X", m, _] => {
                                s.tx_mode = m.to_string();
                                "set_split_mode: \nRPRT 0\n".into()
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
        wait_for(1, f)
    }

    /// Polls until `f` gives something or `secs` pass.
    fn wait_for<T>(secs: u64, f: impl Fn() -> Option<T>) -> Option<T> {
        (0..secs * 100).find_map(|_| {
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
        // Windows takes about 2 s to refuse a closed local port.
        assert!(wait_for(5, || gone.error()).is_some_and(|e| e.contains("127.0.0.1:1")));
        assert_eq!(gone.changed(), None);
    }

    #[test]
    fn split_sets_vfo_b_and_falls_back_to_usb() {
        let (addr, st) = fake::spawn();
        let mut r = Rigctld::connect(&addr).unwrap();
        r.set_frequency(7_078_000.0).unwrap();
        r.set_split(7_077_000.0).unwrap();
        let s = st.lock().unwrap();
        assert_eq!((s.freq, s.split, s.tx_freq, s.tx_mode.as_str()), (7_078_000, true, 7_077_000, "PKTUSB"));
        drop(s);
        st.lock().unwrap().refuse_modes = vec!["PKTUSB".into()];
        r.set_split(14_077_000.0).unwrap();
        assert_eq!(st.lock().unwrap().tx_mode, "USB");
        st.lock().unwrap().refuse_modes.push("USB".into());
        assert!(r.set_split(14_077_000.0).is_err());
    }

    #[test]
    fn launch_arguments() {
        let ic7300 = Launch { model: 3073, port: "/dev/ttyUSB0".into(), baud: 19200, data_bits: 8, stop_bits: 1, handshake: Handshake::None, ..Default::default() };
        assert_eq!(
            ic7300.args("127.0.0.1:4532").unwrap().join(" "),
            "-m 3073 -T 127.0.0.1 -t 4532 -r /dev/ttyUSB0 -s 19200 -C data_bits=8,stop_bits=1,serial_handshake=None"
        );
        // Defaults add nothing; RTS on the CAT port, DTR on a port of its own.
        let rts = Launch { ptt: PttLine::Rts, ..ic7300.clone() };
        let rts = Launch { baud: 0, data_bits: 0, stop_bits: 0, handshake: Handshake::Default, ..rts };
        assert_eq!(rts.args("localhost:4600").unwrap().join(" "), "-m 3073 -T 127.0.0.1 -t 4600 -r /dev/ttyUSB0 -P RTS -p /dev/ttyUSB0");
        // No CAT (the dummy rig): only the PTT line, with hardware handshake.
        let dtr = Launch { model: 1, ptt: PttLine::Dtr, ptt_port: "COM4".into(), handshake: Handshake::Hardware, ..Default::default() };
        assert!(!dtr.has_cat());
        assert_eq!(dtr.args("127.0.0.1:4532").unwrap().join(" "), "-m 1 -T 127.0.0.1 -t 4532 -C serial_handshake=Hardware -P DTR -p COM4");
        // Refused: another host, no port, a missing CAT or PTT port, an option in a port's place.
        assert!(ic7300.args("192.168.1.2:4532").is_err());
        assert!(ic7300.args("127.0.0.1").is_err());
        assert!(Launch { port: String::new(), ..ic7300.clone() }.args("127.0.0.1:4532").is_err());
        assert!(Launch { ptt: PttLine::Rts, ..Default::default() }.args("127.0.0.1:4532").unwrap_err().contains("RTS"));
        assert!(Launch { port: "-o".into(), ..ic7300.clone() }.args("127.0.0.1:4532").is_err());
        assert!(Launch { model: 0, ..ic7300 }.args("127.0.0.1:4532").is_err());
    }

    /// The daemon keeps one process per argument list, waits until the address listens, reports a
    /// program that stops at once, and stops it when asked.
    #[cfg(unix)]
    #[test]
    fn daemon_starts_once_and_reports_failures() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let d = Daemon::default();
        let args = vec!["30".to_string()];
        d.ensure("sleep", &args, &addr).unwrap();
        assert!(d.running());
        let pid = |d: &Daemon| d.0.lock().unwrap().as_ref().map(|(_, c)| c.id());
        let first = pid(&d);
        d.ensure("sleep", &args, &addr).unwrap();
        assert_eq!(pid(&d), first, "not started twice");
        d.stop();
        assert!(!d.running());
        drop(l);
        let err = d.ensure("sh", &["-c".into(), "echo no such rig >&2; exit 2".into()], &addr).unwrap_err();
        assert!(err.contains("no such rig"), "{err}");
        assert!(d.ensure("rustsdr-no-such-program", &[], &addr).unwrap_err().contains("Hamlib"));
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
