//! KiwiSDR client: one receiver channel of a KiwiSDR in its IQ mode (about 12 kHz wide, HF).
//!
//! Protocol (the open-source kiwiclient and the KiwiSDR source; see KNOWLEDGE.md § Provenance): a
//! WebSocket to `/<number>/SND`. The client sends text commands (`SET auth t=kiwi p=`, then
//! `SET AR OK …`, `SET mod=iq low_cut=… high_cut=… freq=<kHz>`, `SET agc=…`, and `SET keepalive`
//! about once a second). The server's messages start with a three-letter tag: `MSG` with
//! space-separated `name=value` pairs (`sample_rate`, `bandwidth`, and refusals such as
//! `too_busy`, `badp`, `down`), and `SND` with the samples: flags (u8), sequence (u32 LE),
//! S-meter (u16 BE), in IQ mode 10 bytes of GPS time, then big-endian i16 I/Q pairs.
//!
//! Public KiwiSDRs need no password; for one that does, the password goes URL-encoded in `p=` (the
//! Kiwi decodes it), set with [`set_password`] before connecting. A Kiwi behind a converter says its
//! offset in the greeting (`freq_offset=<kHz>`); tuning takes it off, as the Kiwi's `freq=` is its
//! own baseband frequency. A Kiwi asks its users to be brief: it has few channels.

use sdr_core::Complex32;
use std::collections::BTreeMap;
use std::sync::Mutex;

pub const DEFAULT_PORT: u16 = 8073;

/// `SND` flag: two channels (I and Q); IQ mode is never compressed.
const STEREO: u8 = 0x08;

/// Passwords by `host:port`, set by the app from its secrets; never logged or shown.
static PASSWORDS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// The password for the KiwiSDR at `id` (`kiwi://HOST[:PORT]`); empty: none.
pub fn set_password(id: &str, password: &str) {
    let addr = crate::address(id, "kiwi", DEFAULT_PORT);
    let mut p = PASSWORDS.lock().unwrap_or_else(|e| e.into_inner());
    if password.is_empty() {
        p.remove(&addr);
    } else {
        p.insert(addr, password.to_string());
    }
}

/// The auth command, the password percent-encoded so a space or `%` survives the Kiwi's parsing.
fn auth(password: &str) -> String {
    let p: String = password.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("SET auth t=kiwi p={p}")
}

/// What one server message says.
#[derive(Debug, PartialEq)]
pub enum Frame {
    /// `name=value` pairs (value `None` for a bare name).
    Msg(Vec<(String, Option<String>)>),
    /// IQ samples.
    Iq(Vec<Complex32>),
    /// Anything else (audio before IQ mode starts, the waterfall, extensions).
    Other,
}

pub fn parse(m: &[u8]) -> Frame {
    match m.get(..3) {
        Some(b"MSG") => Frame::Msg(
            String::from_utf8_lossy(m.get(4..).unwrap_or_default())
                .split(' ')
                .filter(|p| !p.is_empty())
                .map(|p| match p.split_once('=') {
                    Some((k, v)) => (k.to_string(), Some(v.to_string())),
                    None => (p.to_string(), None),
                })
                .collect(),
        ),
        Some(b"SND") if m.len() >= 3 + 7 + 10 && m[3] & STEREO != 0 => Frame::Iq(
            m[20..]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| Complex32::new(i16::from_be_bytes([c[0], c[1]]) as f32, i16::from_be_bytes([c[2], c[3]]) as f32) / 32768.0)
                .collect(),
        ),
        _ => Frame::Other,
    }
}

/// Why the Kiwi turned the client away, for a `MSG` name that means it did.
pub fn refusal(name: &str, value: Option<&str>) -> Option<String> {
    Some(match name {
        "too_busy" => format!("all {} channels are in use", value.unwrap_or("its")),
        "badp" if value != Some("0") => "it wants a password (type it under the address), or all channels without one are in use".into(),
        "down" => "it is down for now".into(),
        "redirect" => "it moved to another address".into(),
        _ => return None,
    })
}

/// An `SND` frame in IQ mode, for tests and fakes.
pub fn iq_frame(samples: &[Complex32]) -> Vec<u8> {
    let mut f = b"SND".to_vec();
    f.push(STEREO);
    f.extend([0; 4 + 2 + 10]);
    for z in samples {
        for v in [z.re, z.im] {
            f.extend(((v * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_be_bytes());
        }
    }
    f
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::Kiwi;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use sdr_core::{Device, DeviceInfo, Error, Result};
    use std::net::TcpStream;
    use std::time::{Duration, Instant};
    use tungstenite::{Message, WebSocket};

    pub struct Kiwi {
        info: DeviceInfo,
        ws: WebSocket<TcpStream>,
        rate: f64,
        freq: f64,
        /// Width it receives from its offset up, Hz (`bandwidth`; 30 MHz on most).
        top: f64,
        /// The Kiwi's own frequency offset (a converter in front of it), Hz: real = its own + this.
        offset: f64,
        pending: Vec<Complex32>,
        keepalive: Instant,
    }

    impl Kiwi {
        pub fn connect(addr: &str) -> Result<Self> {
            let stream = crate::connect_tcp("KiwiSDR", addr)?;
            let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let (ws, _) = tungstenite::client(format!("ws://{addr}/{n}/SND"), stream)
                .map_err(|e| Error::Device(format!("{addr} is not a KiwiSDR ({e})")))?;
            let info = DeviceInfo { driver: "kiwi".into(), id: format!("kiwi://{addr}"), label: format!("KiwiSDR {addr}") };
            let mut dev = Self { info, ws, rate: 0.0, freq: 10e6, top: 30e6, offset: 0.0, pending: Vec::new(), keepalive: Instant::now() };
            let password = PASSWORDS.lock().unwrap_or_else(|e| e.into_inner()).get(addr).cloned().unwrap_or_default();
            dev.send(&auth(&password))?;
            // The rates come once the Kiwi took us; a refusal comes instead.
            let t0 = Instant::now();
            while dev.rate == 0.0 {
                if t0.elapsed() > Duration::from_secs(10) {
                    return Err(Error::Device(format!("{addr}: the KiwiSDR did not say its sample rate")));
                }
                if let Frame::Msg(pairs) = dev.next()? {
                    for (k, v) in pairs {
                        match (k.as_str(), v.as_deref().and_then(|v| v.parse::<f64>().ok())) {
                            ("audio_rate", Some(r)) => dev.send(&format!("SET AR OK in={} out=44100", r as u32))?,
                            ("sample_rate", Some(r)) if r > 0.0 => dev.rate = r,
                            ("bandwidth", Some(b)) if b > 0.0 => dev.top = b,
                            ("freq_offset", Some(k)) if k.is_finite() => dev.offset = k * 1e3,
                            _ => {}
                        }
                    }
                }
            }
            for cmd in ["SET squelch=0 max=0", "SET genattn=0", "SET gen=0 mix=-1", "SET agc=1 hang=0 thresh=-100 slope=6 decay=1000 manGain=50", "SET keepalive"] {
                dev.send(cmd)?;
            }
            dev.set_frequency(dev.offset + dev.freq)?;
            Ok(dev)
        }

        fn send(&mut self, cmd: &str) -> Result<()> {
            self.ws.send(Message::text(cmd)).map_err(|e| Error::Device(format!("{}: {e}", self.info.label)))
        }

        /// The next server message; a refusal is an error.
        fn next(&mut self) -> Result<Frame> {
            let m = self.ws.read().map_err(|e| Error::Device(format!("{}: {e}", self.info.label)))?;
            let frame = match m {
                Message::Binary(b) => parse(&b),
                Message::Text(t) => parse(t.as_bytes()),
                Message::Close(_) => return Err(Error::Device(format!("{} closed the connection", self.info.label))),
                _ => Frame::Other,
            };
            if let Frame::Msg(pairs) = &frame
                && let Some(why) = pairs.iter().find_map(|(k, v)| refusal(k, v.as_deref()))
            {
                return Err(Error::Device(format!("{} refused: {why}", self.info.label)));
            }
            Ok(frame)
        }
    }

    impl Device for Kiwi {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            self.rate
        }
        fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
            if hz != self.rate {
                return Err(Error::InvalidArgument("a KiwiSDR's IQ rate is its own".into()));
            }
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.freq
        }
        fn set_frequency(&mut self, hz: f64) -> Result<()> {
            let (lo, hi) = (self.offset, self.offset + self.top);
            if !(lo..=hi).contains(&hz) {
                return Err(Error::InvalidArgument(format!("this KiwiSDR receives {}", sdr_core::describe_ranges(&[(lo, hi)]))));
            }
            // The passband the Kiwi lets through: most of the IQ rate.
            let edge = (self.rate * 0.45).round() as i64;
            self.send(&format!("SET mod=iq low_cut={} high_cut={edge} freq={:.3}", -edge, (hz - self.offset) / 1e3))?;
            self.freq = hz;
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
            while self.pending.is_empty() {
                if let Frame::Iq(s) = self.next()? {
                    self.pending = s;
                }
            }
            // The Kiwi drops a client that stops saying it is there.
            if self.keepalive.elapsed() >= Duration::from_secs(1) {
                self.keepalive = Instant::now();
                self.send("SET keepalive")?;
            }
            let n = self.pending.len().min(buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            Ok(n)
        }
        fn frequency_ranges(&self) -> Vec<(f64, f64)> {
            vec![(self.offset, self.offset + self.top)]
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::Remote;
    use sdr_core::{Device, DeviceInfo};
    use sdr_plugin_api::DevicePlugin;
    use std::net::{SocketAddr, TcpListener};
    use tungstenite::Message;

    fn open(addr: SocketAddr) -> sdr_core::Result<Box<dyn Device>> {
        Remote("kiwi").open(&DeviceInfo { driver: "kiwi".into(), id: format!("kiwi://{addr}"), label: String::new() })
    }

    /// A fake Kiwi: greets with `hello` once authenticated, sends `iq` once IQ mode is asked
    /// for, and returns the commands it got.
    fn serve(hello: &'static str, iq: Vec<Complex32>) -> (SocketAddr, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let mut path = String::new();
            let mut ws = tungstenite::accept_hdr(listener.accept().unwrap().0, |req: &tungstenite::handshake::server::Request, resp| {
                path = req.uri().path().to_string();
                Ok(resp)
            })
            .unwrap();
            assert!(path.ends_with("/SND"), "{path}");
            let mut got = Vec::new();
            while let Ok(m) = ws.read() {
                let Message::Text(t) = m else { continue };
                let t = t.to_string();
                if t.starts_with("SET auth") {
                    ws.send(Message::binary([b"MSG ".as_slice(), hello.as_bytes()].concat())).unwrap();
                }
                if t.starts_with("SET mod=iq") && got.iter().all(|c: &String| !c.starts_with("SET mod=iq")) {
                    ws.send(Message::binary(b"SND\x00 audio before IQ mode".to_vec())).unwrap();
                    ws.send(Message::binary(iq_frame(&iq))).unwrap();
                }
                got.push(t);
            }
            got
        });
        (addr, t)
    }

    #[test]
    fn receives_iq_from_a_fake_kiwi() {
        let sent = vec![Complex32::new(0.5, -0.25), Complex32::new(-0.75, 0.125)];
        let (addr, server) = serve("audio_rate=12000 sample_rate=12001.135 bandwidth=32000000 version_maj=1", sent.clone());
        let mut dev = open(addr).unwrap();
        assert_eq!((dev.sample_rate(), dev.frequency_ranges()), (12001.135, vec![(0.0, 32e6)]));
        let mut buf = [Complex32::default(); 8];
        assert_eq!(dev.read(&mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], &sent[..]);
        dev.set_frequency(7_074e3).unwrap();
        assert!(dev.set_frequency(40e6).is_err());
        drop(dev);
        let got = server.join().unwrap();
        assert_eq!(got[0], "SET auth t=kiwi p=");
        assert_eq!(auth("a b%c"), "SET auth t=kiwi p=a%20b%25c");
        assert!(got.contains(&"SET AR OK in=12000 out=44100".to_string()), "{got:?}");
        assert!(got.contains(&"SET mod=iq low_cut=-5401 high_cut=5401 freq=7074.000".to_string()), "{got:?}");
    }

    #[test]
    fn a_password_and_the_kiwis_offset() {
        // A Kiwi behind a 100 MHz up-converter: its own 0–30 MHz is 100–130 MHz on air.
        let (addr, server) = serve("version_maj=1 freq_offset=100000.000 sample_rate=12000", vec![Complex32::default()]);
        set_password(&format!("kiwi://{addr}/"), "s3cret pw");
        let mut dev = open(addr).unwrap();
        set_password(&format!("kiwi://{addr}"), "");
        assert_eq!(dev.frequency_ranges(), vec![(100e6, 130e6)]);
        assert_eq!(dev.frequency(), 110e6);
        dev.set_frequency(107.074e6).unwrap();
        assert!(dev.set_frequency(7.074e6).is_err());
        drop(dev);
        let got = server.join().unwrap();
        assert_eq!(got[0], "SET auth t=kiwi p=s3cret%20pw");
        assert!(got.contains(&"SET mod=iq low_cut=-5400 high_cut=5400 freq=7074.000".to_string()), "{got:?}");
        assert!(PASSWORDS.lock().unwrap().is_empty());
    }

    #[test]
    fn a_full_kiwi_or_another_server_is_refused() {
        let (addr, server) = serve("too_busy=4", Vec::new());
        let e = open(addr).err().unwrap().to_string();
        assert!(e.contains("all 4 channels are in use"), "{e}");
        server.join().unwrap();
        // Not a WebSocket server at all.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            use std::io::Write;
            let _ = listener.accept().unwrap().0.write_all(b"RTL0\x00\x00\x00\x05\x00\x00\x00\x1d");
        });
        assert!(open(addr).err().unwrap().to_string().contains("not a KiwiSDR"));
        t.join().unwrap();
        assert_eq!(parse(b"SND\x00\x01"), Frame::Other, "short or mono frames are not IQ");
    }
}
