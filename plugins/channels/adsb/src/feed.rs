//! Aircraft for other programs, served as dump1090 serves them: each good frame in the Beast binary
//! format (feeders, tar1090/readsb clients; TCP port 30005) and as BaseStation (SBS) text lines
//! (Virtual Radar Server, PlanePlotter; port 30003), from [`FRAME_KIND`](crate::FRAME_KIND) events.

use serde_json::Value;

/// Beast message of one frame: 0x1a, '2' (7 bytes) or '3' (14 bytes), a 48-bit 12 MHz timestamp,
/// a signal byte, then the frame; every 0x1a after the first is doubled.
pub fn beast(frame: &[u8], ticks: u64, signal: u8) -> Vec<u8> {
    let mut out = vec![0x1a, if frame.len() == 7 { b'2' } else { b'3' }];
    for &b in ticks.to_be_bytes()[2..].iter().chain(&[signal]).chain(frame) {
        out.push(b);
        if b == 0x1a {
            out.push(b);
        }
    }
    out
}

/// The Beast message of a [`FRAME_KIND`](crate::FRAME_KIND) payload.
pub fn beast_of(p: &Value) -> Option<Vec<u8>> {
    let hex = p["hex"].as_str().filter(|h| h.len() == 14 || h.len() == 28)?;
    let frame = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok()).collect::<Option<Vec<u8>>>()?;
    let ticks = (p["t"].as_f64()? * 12e6) as u64 & 0xFFFF_FFFF_FFFF;
    let signal = (p["signal"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(beast(&frame, ticks, signal))
}

/// BaseStation line (with CR LF) of a [`FRAME_KIND`](crate::FRAME_KIND) payload received at `unix` seconds (UTC), or
/// none for a frame with no message type.
pub fn sbs(p: &Value, unix: f64) -> Option<String> {
    let msg = p["msg"].as_u64().filter(|m| *m > 0)?;
    let icao = p["icao"].as_str()?;
    let ms = (unix * 1000.0) as i64;
    let (y, m, d) = civil_from_days(ms.div_euclid(86_400_000));
    let ms = ms.rem_euclid(86_400_000);
    let when = format!("{y:04}/{m:02}/{d:02},{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    let num = |k: &str, places: usize| p[k].as_f64().map(|v| format!("{v:.places$}")).unwrap_or_default();
    let flag = |k: &str| p[k].as_bool().map_or("", |b| if b { "-1" } else { "0" });
    let squawk = p["squawk"].as_u64().map(|s| format!("{s:04}")).unwrap_or_default();
    Some(format!(
        "MSG,{msg},1,1,{icao},1,{when},{when},{},{},{},{},{},{},{},{squawk},{},{},{},{}\r\n",
        p["callsign"].as_str().unwrap_or(""),
        num("altitude_ft", 0),
        num("speed_kt", 0),
        num("track_deg", 0),
        num("lat", 5),
        num("lon", 5),
        num("vrate_fpm", 0),
        flag("alert"),
        flag("emergency"),
        flag("spi"),
        flag("on_ground"),
    ))
}

/// (year, month, day) of a day number counted from 1970-01-01 (the proleptic Gregorian calendar).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(not(target_arch = "wasm32"))]
pub use net::{Broadcast, Feed, listen_addr};

#[cfg(not(target_arch = "wasm32"))]
mod net {
    use super::*;
    use crate::FRAME_KIND;
    use std::io::{self, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    /// Messages queued per client before its newest ones are dropped.
    const QUEUE: usize = 4096;

    type Clients = Arc<Mutex<Vec<SyncSender<Arc<[u8]>>>>>;

    /// `PORT` (this computer only) or `HOST:PORT`.
    pub fn listen_addr(s: &str) -> Result<SocketAddr, String> {
        match s.parse::<u16>() {
            Ok(port) => Ok((Ipv4Addr::LOCALHOST, port).into()),
            Err(_) => s.parse().map_err(|e| format!("{s}: {e}")),
        }
    }

    /// A TCP port that sends the same bytes to every client, one thread each. A client that stops
    /// reading loses messages once its queue is full and is dropped at a write timeout: it never
    /// holds up the sender.
    pub struct Broadcast {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        clients: Clients,
        accept: Option<JoinHandle<()>>,
    }

    impl Broadcast {
        pub fn bind(addr: SocketAddr) -> io::Result<Self> {
            let listener = TcpListener::bind(addr)?;
            let addr = listener.local_addr()?;
            let stop = Arc::new(AtomicBool::new(false));
            let clients: Clients = Default::default();
            let (flag, list) = (stop.clone(), clients.clone());
            let accept = std::thread::Builder::new().name("adsb-feed".into()).spawn(move || {
                for conn in listener.incoming() {
                    if flag.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(mut s) = conn else { continue };
                    _ = s.set_write_timeout(Some(Duration::from_secs(5)));
                    let (tx, rx) = sync_channel::<Arc<[u8]>>(QUEUE);
                    list.lock().unwrap().push(tx);
                    std::thread::spawn(move || {
                        for b in rx {
                            if s.write_all(&b).is_err() {
                                return;
                            }
                        }
                    });
                }
            })?;
            Ok(Self { addr, stop, clients, accept: Some(accept) })
        }

        pub fn addr(&self) -> SocketAddr {
            self.addr
        }

        pub fn clients(&self) -> usize {
            self.clients.lock().unwrap().len()
        }

        pub fn send(&self, bytes: &[u8]) {
            let mut list = self.clients.lock().unwrap();
            if list.is_empty() {
                return;
            }
            let b: Arc<[u8]> = bytes.into();
            list.retain(|c| !matches!(c.try_send(b.clone()), Err(TrySendError::Disconnected(_))));
        }
    }

    impl Drop for Broadcast {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            self.clients.lock().unwrap().clear();
            // Wake the blocking accept and wait, so the port is free again on return.
            let mut wake = self.addr;
            if wake.ip().is_unspecified() {
                wake.set_ip(Ipv4Addr::LOCALHOST.into());
            }
            if TcpStream::connect_timeout(&wake, Duration::from_millis(500)).is_ok()
                && let Some(t) = self.accept.take()
            {
                _ = t.join();
            }
        }
    }

    /// The Beast and SBS servers, each off (none) or listening, and the GDL90 UDP sender for flight apps.
    #[derive(Default)]
    pub struct Feed {
        pub beast: Option<Broadcast>,
        pub sbs: Option<Broadcast>,
        pub gdl90: Option<crate::gdl90::Gdl90>,
    }

    impl Feed {
        /// The servers a command line asks for (`PORT` or `HOST:PORT` each), saying where they listen.
        pub fn start(beast: Option<&str>, sbs: Option<&str>) -> Result<Self, String> {
            let mut feed = Self::default();
            for (arg, slot, name) in [(beast, &mut feed.beast, "Beast"), (sbs, &mut feed.sbs, "SBS")] {
                let Some(arg) = arg else { continue };
                let at = listen_addr(arg)?;
                Self::serve(slot, Some(at)).map_err(|e| format!("{name} port {at}: {e}"))?;
                eprintln!("ADS-B {name} output on {at}");
            }
            Ok(feed)
        }

        /// Starts, moves or stops one of the servers so it listens on `at`.
        pub fn serve(slot: &mut Option<Broadcast>, at: Option<SocketAddr>) -> io::Result<()> {
            if slot.as_ref().map(Broadcast::addr) != at {
                *slot = None;
                if let Some(a) = at {
                    *slot = Some(Broadcast::bind(a)?);
                }
            }
            Ok(())
        }

        /// Starts, moves or stops the GDL90 sender so it sends to `at` (with the receiver position, if
        /// known, for the ownship report).
        pub fn serve_gdl90(slot: &mut Option<crate::gdl90::Gdl90>, at: Option<SocketAddr>, ownship: Option<(f64, f64)>) -> io::Result<()> {
            if slot.as_ref().map(|g| (g.target(), g.ownship())) != at.map(|a| (a, ownship)) {
                *slot = None;
                if let Some(a) = at {
                    *slot = Some(crate::gdl90::Gdl90::new(a, ownship)?);
                }
            }
            Ok(())
        }

        /// Sends an event to the outputs: GDL90 gets the once-a-second heartbeat and a traffic report per
        /// `aircraft` event; Beast and SBS get each [`FRAME_KIND`] frame.
        pub fn send(&self, kind: &str, p: &Value) {
            if let Some(g) = &self.gdl90 {
                g.tick(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()));
                if kind == "aircraft"
                    && let Ok(a) = serde_json::from_value::<crate::Aircraft>(p.clone())
                {
                    g.traffic(&a);
                }
            }
            if kind != FRAME_KIND {
                return;
            }
            if let Some(s) = &self.beast
                && let Some(b) = beast_of(p)
            {
                s.send(&b);
            }
            if let Some(s) = &self.sbs
                && let Some(line) = sbs(p, SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()))
            {
                s.send(line.as_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FRAME_KIND;
    use serde_json::json;

    #[test]
    fn beast_doubles_every_escape_byte() {
        let long = [0x8D, 0x48, 0x40, 0xD6, 0x20, 0x2C, 0xC3, 0x71, 0xC3, 0x2C, 0xE0, 0x57, 0x60, 0x98];
        let b = beast(&long, 0x0000_0102_0304, 0x40);
        assert_eq!(b[..10], [0x1a, b'3', 0, 0, 1, 2, 3, 4, 0x40, 0x8D]);
        assert_eq!(b.len(), 2 + 6 + 1 + 14);
        // 0x1a in the timestamp, the signal and the frame: each doubled, the leading one not.
        let short = [0x5D, 0x1a, 0x40, 0xD6, 0x1a, 0x2C, 0xC3];
        let b = beast(&short, 0x1a00_0000_001a, 0x1a);
        assert_eq!(b, [0x1a, b'2', 0x1a, 0x1a, 0, 0, 0, 0, 0x1a, 0x1a, 0x1a, 0x1a, 0x5D, 0x1a, 0x1a, 0x40, 0xD6, 0x1a, 0x1a, 0x2C, 0xC3]);
        let p = json!({ "hex": "5D1A40D61A2CC3", "t": 1.0, "signal": 0.5 });
        assert_eq!(beast_of(&p).unwrap()[..10], [0x1a, b'2', 0, 0, 0, 0xB7, 0x1B, 0, 0x80, 0x5D]);
        assert_eq!(beast_of(&json!({ "hex": "5D1A", "t": 1.0 })), None);
    }

    #[test]
    fn sbs_lines() {
        let at = 86_400.0 * 365.0 + 3_723.25; // one non-leap year in, 01:02:03.250
        let p = json!({ "icao": "4840D6", "msg": 3, "altitude_ft": 38_000, "lat": 52.265_78, "lon": 3.938_91, "on_ground": false, "squawk": null });
        assert_eq!(sbs(&p, at).unwrap(), "MSG,3,1,1,4840D6,1,1971/01/01,01:02:03.250,1971/01/01,01:02:03.250,,38000,,,52.26578,3.93891,,,,,,0\r\n");
        let p = json!({ "icao": "4840D6", "msg": 1, "callsign": "KLM1023" });
        assert_eq!(sbs(&p, 0.0).unwrap(), "MSG,1,1,1,4840D6,1,1970/01/01,00:00:00.000,1970/01/01,00:00:00.000,KLM1023,,,,,,,,,,,\r\n");
        let p = json!({ "icao": "485020", "msg": 4, "speed_kt": 159.2, "track_deg": 182.88, "vrate_fpm": -832 });
        assert!(sbs(&p, 0.0).unwrap().ends_with(",,,159,183,,,-832,,,,,\r\n"));
        let p = json!({ "icao": "ABCDEF", "msg": 6, "squawk": 7700, "alert": true, "emergency": true, "spi": false, "on_ground": false });
        assert!(sbs(&p, 0.0).unwrap().ends_with(",,,,,,,,7700,-1,-1,0,0\r\n"));
        assert_eq!(sbs(&json!({ "icao": "ABCDEF", "msg": 0 }), 0.0), None);
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }

    /// Frames decoded from a burst reach clients of both ports; a client that never reads holds nothing up.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn decoded_frames_reach_clients() {
        use sdr_plugin_api::{ChannelOutput, RxChannelPlugin};
        use std::io::{BufRead, BufReader, Read};
        use std::net::TcpStream;
        use std::time::Duration;
        let mut feed = Feed::default();
        let local = listen_addr("0").unwrap();
        Feed::serve(&mut feed.beast, Some(local)).unwrap();
        Feed::serve(&mut feed.sbs, Some(local)).unwrap();
        let (beast_at, sbs_at) = (feed.beast.as_ref().unwrap().addr(), feed.sbs.as_ref().unwrap().addr());
        let mut beast_client = TcpStream::connect(beast_at).unwrap();
        let sbs_client = TcpStream::connect(sbs_at).unwrap();
        let _stalled = TcpStream::connect(beast_at).unwrap();
        for c in [&beast_client, &sbs_client] {
            c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        }
        while feed.beast.as_ref().unwrap().clients() < 2 || feed.sbs.as_ref().unwrap().clients() < 1 {
            std::thread::yield_now();
        }
        let rate = 2_400_000.0;
        let mut ch = crate::AdsbPlugin.create(Value::Null, rate).unwrap();
        let mut iq = vec![sdr_core::Complex32::default(); 1000];
        iq.extend(crate::synth::pulses(&crate::synth::identification(0x4840D6, "KLM1023"), rate).iter().map(|&a| sdr_core::Complex32::new(0.5 * a, 0.0)));
        iq.extend(vec![sdr_core::Complex32::default(); 100_000]);
        let mut out = ChannelOutput::default();
        ch.process(&iq, &mut out);
        let frames: Vec<_> = out.events.iter().filter(|e| e.kind == FRAME_KIND).collect();
        assert_eq!(frames.len(), 1, "{:?}", out.events);
        // Many times over what a client's queue and socket hold: the stalled client must not block.
        let started = std::time::Instant::now();
        for _ in 0..20_000 {
            feed.send(&frames[0].kind, &frames[0].payload);
        }
        assert!(started.elapsed() < Duration::from_secs(5));
        let want = beast_of(&frames[0].payload).unwrap();
        assert_eq!(frames[0].payload["hex"], crate::modes::to_hex(&crate::synth::identification(0x4840D6, "KLM1023")));
        assert_eq!(want[..2], [0x1a, b'3']);
        let mut got = vec![0u8; want.len()];
        beast_client.read_exact(&mut got).unwrap();
        assert_eq!(got, want);
        let mut line = String::new();
        BufReader::new(sbs_client).read_line(&mut line).unwrap();
        assert!(line.starts_with("MSG,1,1,1,4840D6,1,") && line.ends_with(",KLM1023,,,,,,,,,,,\r\n"), "{line}");
        // Stopping frees the port.
        Feed::serve(&mut feed.beast, None).unwrap();
        assert!(std::net::TcpListener::bind(beast_at).is_ok());
    }
}
