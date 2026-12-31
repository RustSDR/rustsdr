//! Socket sinks: samples, bits or frames out over UDP datagrams, a TCP connection or a ZeroMQ
//! PUB socket, to another program (GNU Radio, a script) on this computer or the network. Desktop
//! only. Nothing connects or listens until samples arrive, that is once the graph runs, and a
//! thread of the sink's own does the sending, so a slow or absent listener never holds up the radio.

use crate::BlockSpec;
use crate::blocks::Block;

type Made = Result<(Box<dyn Block>, f64), String>;

pub fn make(spec: &BlockSpec, rate: f64) -> Made {
    let id = &spec.id;
    match spec.kind.as_str() {
        "udp_sink" | "tcp_sink" | "zmq_pub_sink" | "sdrangel_sink" => {
            let addr = spec.text("address").trim().to_string();
            if addr.is_empty() {
                return Err(format!("{id}: give the address to send to, such as 127.0.0.1:5000"));
            }
            let mut framer = None;
            if spec.kind == "sdrangel_sink" {
                let (freq, fec) = (spec.num("freq_hz"), spec.num("fec"));
                if !(0.0..=1e11).contains(&freq) || !(0.0..=crate::remote::MAX_FEC as f64).contains(&fec) || !(1.0..=u32::MAX as f64).contains(&rate) {
                    return Err(format!("{id}: a frequency of 0–100 GHz and 0–{} recovery blocks", crate::remote::MAX_FEC));
                }
                framer = Some(crate::remote::Framer::new(freq as u64, rate as u32, fec as usize));
            }
            Ok((sink(id, addr, &spec.kind, framer)?, rate))
        }
        other => Err(format!("{id}: unknown block kind \"{other}\"")),
    }
}

#[cfg(target_arch = "wasm32")]
fn sink(id: &str, _: String, _: &str, _: Option<crate::remote::Framer>) -> Result<Box<dyn Block>, String> {
    Err(format!("{id}: sockets work in the desktop app only; the browser cannot open them"))
}

#[cfg(not(target_arch = "wasm32"))]
fn sink(id: &str, addr: String, kind: &str, framer: Option<crate::remote::Framer>) -> Result<Box<dyn Block>, String> {
    Ok(Box::new(native::NetSink::new(id.to_string(), addr, kind.to_string(), framer)))
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use crate::Buf;
    use crate::blocks::Block;
    use num_complex::Complex32;
    use sdr_core::PluginEvent;
    use sdr_plugin_api::ChannelOutput;
    use serde_json::json;
    use std::io::Write;
    use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::sync::mpsc::error::TrySendError;
    use tokio::sync::mpsc::{Receiver, Sender, channel};

    /// The largest UDP payload that fits an Ethernet frame unsplit (184 complex samples).
    const DATAGRAM: usize = 1_472;
    /// Runs' worth of data queued for the thread before new data is dropped.
    const QUEUE: usize = 64;

    /// Complex samples as I, Q 32-bit floats; real as 32-bit floats; bits one a byte, all little
    /// endian (GNU Radio's own sample formats); each frame on its own.
    pub struct NetSink {
        id: String,
        addr: String,
        /// The block's kind: udp_sink, tcp_sink or zmq_pub_sink.
        kind: String,
        tx: Option<Sender<Vec<u8>>>,
        /// Why the thread stopped, for Text out.
        failed: Arc<Mutex<Option<String>>>,
        stopped: bool,
        warned: bool,
        /// SDRangel's Remote sink: samples into its frames, each frame's datagrams one message.
        framer: Option<crate::remote::Framer>,
    }

    impl NetSink {
        pub fn new(id: String, addr: String, kind: String, framer: Option<crate::remote::Framer>) -> Self {
            Self { id, addr, kind, tx: None, failed: Arc::default(), stopped: false, warned: false, framer }
        }

        fn say(&self, text: &str, out: &mut ChannelOutput) {
            out.events.push(PluginEvent { source: 0, kind: "flow_text".into(), payload: json!({ "block": self.id, "text": text }) });
        }
    }

    impl Block for NetSink {
        fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
            if self.stopped {
                return;
            }
            if let Some(e) = self.failed.lock().ok().and_then(|mut f| f.take()) {
                (self.stopped, self.tx) = (true, None);
                self.say(&format!("stopped sending to {}: {e}", self.addr), out);
                return;
            }
            let x = ins[0];
            let mut msgs: Vec<Vec<u8>> = Vec::new();
            if let Some(f) = &mut self.framer {
                f.push(&x.c, &mut msgs);
            } else {
                msgs = x.p.clone();
                let flat: Vec<u8> = x.c.iter().flat_map(|z| [z.re, z.im]).chain(x.r.iter().copied()).flat_map(f32::to_le_bytes).chain(x.b.iter().copied()).collect();
                if !flat.is_empty() {
                    msgs.push(flat);
                }
            }
            if msgs.is_empty() {
                return;
            }
            let tx = self.tx.get_or_insert_with(|| {
                let (tx, rx) = channel(QUEUE);
                let (addr, kind, failed) = (self.addr.clone(), self.kind.clone(), self.failed.clone());
                std::thread::spawn(move || {
                    let size = if kind == "sdrangel_sink" { crate::remote::UDP_SIZE } else { DATAGRAM };
                    let sent = if kind == "zmq_pub_sink" { publish(&addr, rx) } else { send(&addr, kind == "tcp_sink", size, rx).map_err(|e| e.to_string()) };
                    if let Err(e) = sent
                        && let Ok(mut f) = failed.lock()
                    {
                        *f = Some(e);
                    }
                });
                tx
            });
            let full = msgs.into_iter().any(|m| matches!(tx.try_send(m), Err(TrySendError::Full(_))));
            if full && !self.warned {
                self.warned = true;
                self.say(&format!("{} is not keeping up; some data was dropped", self.addr), out);
            }
        }
    }

    /// Resolves the address, connects (TCP) and sends what comes until the sink is dropped; over
    /// UDP in datagrams of at most `size` bytes.
    fn send(addr: &str, tcp: bool, size: usize, mut rx: Receiver<Vec<u8>>) -> std::io::Result<()> {
        let to = addr.to_socket_addrs()?.next().ok_or_else(|| std::io::Error::other("no such address"))?;
        if tcp {
            let mut s = TcpStream::connect_timeout(&to, Duration::from_secs(5))?;
            s.set_nodelay(true)?;
            while let Some(m) = rx.blocking_recv() {
                s.write_all(&m)?;
            }
        } else {
            let s = UdpSocket::bind(if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
            while let Some(m) = rx.blocking_recv() {
                for d in m.chunks(size) {
                    s.send_to(d, to)?;
                }
            }
        }
        Ok(())
    }

    /// Binds a ZeroMQ PUB socket (as GNU Radio's PUB sink does) and publishes each piece as one
    /// message to whoever subscribes; with no subscriber the data is dropped, as PUB does.
    fn publish(addr: &str, mut rx: Receiver<Vec<u8>>) -> Result<(), String> {
        use zeromq::{Socket, SocketSend};
        let endpoint = if addr.contains("://") { addr.to_string() } else { format!("tcp://{addr}") };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        rt.block_on(async {
            let mut s = zeromq::PubSocket::new();
            s.bind(&endpoint).await.map_err(|e| e.to_string())?;
            while let Some(m) = rx.recv().await {
                s.send(m.into()).await.map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }

    #[cfg(test)]
    mod tests {
        use crate::blocks::make;
        use crate::tests::{cplx, frames, spec};
        use num_complex::Complex32;
        use sdr_plugin_api::ChannelOutput;
        use serde_json::json;
        use std::io::Read;
        use std::net::{TcpListener, UdpSocket};
        use std::time::{Duration, Instant};

        #[test]
        fn udp_sink_sends_samples_and_frames() {
            assert_eq!(crate::ports(&spec("udp_sink", json!({ "type": "real" }))).0, [crate::PortType::Real]);
            let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
            rx.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let addr = rx.local_addr().unwrap().to_string();
            let (mut b, _) = make(&spec("udp_sink", json!({ "address": addr })), 48e3).unwrap();
            let x: Vec<Complex32> = (0..200).map(|i| Complex32::new(i as f32, -(i as f32))).collect();
            b.work(&[], &[&cplx(&x)], &mut [], &mut ChannelOutput::default());
            // 200 samples: 184 in the first datagram, 16 in the next.
            let mut d = [0u8; 2048];
            let n = rx.recv(&mut d).unwrap();
            assert_eq!(n, 1_472);
            let f = |k: usize| f32::from_le_bytes(d[4 * k..4 * k + 4].try_into().unwrap());
            assert_eq!((f(0), f(1), f(2), f(3), f(367)), (0.0, -0.0, 1.0, -1.0, -183.0));
            assert_eq!(rx.recv(&mut d).unwrap(), 16 * 8);
            // Each frame its own datagram.
            let (mut b, _) = make(&spec("udp_sink", json!({ "address": addr, "type": "packets" })), 48e3).unwrap();
            b.work(&[], &[&frames(&[b"one", b"three"])], &mut [], &mut ChannelOutput::default());
            for want in [&b"one"[..], b"three"] {
                let n = rx.recv(&mut d).unwrap();
                assert_eq!(&d[..n], want);
            }
        }

        /// A frame of SDRangel's Remote sink protocol arrives as 512-byte datagrams, recovery blocks
        /// after the 128 originals.
        #[test]
        fn sdrangel_sink_sends_remote_frames() {
            let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
            rx.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let addr = rx.local_addr().unwrap().to_string();
            assert!(make(&spec("sdrangel_sink", json!({ "address": addr, "fec": 129 })), 48e3).is_err());
            let (mut b, _) = make(&spec("sdrangel_sink", json!({ "address": addr, "fec": 4, "freq_hz": 145e6 })), 48e3).unwrap();
            let x = vec![Complex32::new(0.5, -0.5); 127 * 126];
            b.work(&[], &[&cplx(&x)], &mut [], &mut ChannelOutput::default());
            let mut d = [0u8; 2048];
            for i in 0..132 {
                let n = rx.recv(&mut d).unwrap();
                assert_eq!((n, d[2] as usize), (512, i));
            }
        }

        #[test]
        fn zmq_pub_sink_publishes_to_a_subscriber() {
            use std::sync::Arc;
            use std::sync::atomic::{AtomicBool, Ordering};
            use zeromq::{Socket, SocketRecv};
            let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let addr = format!("tcp://127.0.0.1:{port}");
            let (mut b, _) = make(&spec("zmq_pub_sink", json!({ "address": addr, "type": "packets" })), 48e3).unwrap();
            // PUB drops what it sends before a subscriber has joined, so the graph keeps running.
            let done = Arc::new(AtomicBool::new(false));
            let running = {
                let done = done.clone();
                std::thread::spawn(move || {
                    let start = Instant::now();
                    while !done.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(10) {
                        b.work(&[], &[&frames(&[b"hello"])], &mut [], &mut ChannelOutput::default());
                        std::thread::sleep(Duration::from_millis(20));
                    }
                })
            };
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let got = rt.block_on(async {
                let mut sub = zeromq::SubSocket::new();
                let start = Instant::now();
                while sub.connect(&addr).await.is_err() && start.elapsed() < Duration::from_secs(5) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                sub.subscribe("").await.unwrap();
                tokio::time::timeout(Duration::from_secs(5), sub.recv()).await.expect("a message within 5 s").unwrap()
            });
            done.store(true, Ordering::Relaxed);
            running.join().unwrap();
            assert_eq!(Vec::<u8>::try_from(got).unwrap(), b"hello");
        }

        #[test]
        fn tcp_sink_connects_only_once_it_runs_and_says_when_it_cannot() {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap().to_string();
            l.set_nonblocking(true).unwrap();
            let (mut b, _) = make(&spec("tcp_sink", json!({ "address": addr, "type": "bytes" })), 48e3).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            assert!(l.accept().is_err(), "connected before the graph ran");
            b.work(&[], &[&crate::tests::bits(&[1, 0, 1, 1])], &mut [], &mut ChannelOutput::default());
            let start = Instant::now();
            let mut s = loop {
                match l.accept() {
                    Ok((s, _)) => break s,
                    Err(_) if start.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(10)),
                    Err(e) => panic!("{e}"),
                }
            };
            s.set_nonblocking(false).unwrap();
            let mut got = [0u8; 4];
            s.read_exact(&mut got).unwrap();
            assert_eq!(got, [1, 0, 1, 1]);
            // Nobody listening: Text out says so once, then it stays quiet.
            drop((l, s, b));
            let (mut b, _) = make(&spec("tcp_sink", json!({ "address": addr })), 48e3).unwrap();
            let start = Instant::now();
            let mut texts = Vec::new();
            while texts.is_empty() && start.elapsed() < Duration::from_secs(5) {
                let mut out = ChannelOutput::default();
                b.work(&[], &[&cplx(&[Complex32::default(); 8])], &mut [], &mut out);
                texts.extend(out.events.into_iter().filter(|e| e.kind == "flow_text"));
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(texts.len() == 1 && texts[0].payload["text"].as_str().unwrap().starts_with("stopped sending"), "{texts:?}");
            let mut out = ChannelOutput::default();
            b.work(&[], &[&cplx(&[Complex32::default(); 8])], &mut [], &mut out);
            assert!(out.events.is_empty());
        }
    }
}
