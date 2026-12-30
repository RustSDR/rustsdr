//! Decoded devices to Home Assistant over MQTT. [`ha`] decides what is sent and how (pure, tested
//! without a broker); [`Link`] is the connection: one background thread that keeps it up, sends
//! [`ha::Bridge::birth`] on every connect, and leaves `offline` as the last will. It also
//! subscribes to the topics the app asks for ([`Link::subscribe`]) and hands what arrives back
//! ([`Link::incoming`]).
//! Plain TCP, or TLS ([`Conn::tls`]) with the system's root certificates or the broker's own CA.

pub mod ha;

use ha::Msg;
use rumqttc::{Client, Event, LastWill, MqttOptions, Outgoing, Packet, QoS, TlsConfiguration, Transport};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// "host" or "host:port" (`default_port` when left out: 1883, or 8883 for TLS); "[::1]:1883" for IPv6.
pub fn broker_addr(s: &str, default_port: u16) -> Result<(String, u16), String> {
    let s = s.trim();
    let (host, port) = match s.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') || h.ends_with(']') => (h, p.parse().map_err(|_| format!("{s}: the port must be a number"))?),
        _ => (s, default_port),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return Err("type the broker's address, e.g. homeassistant.local".into());
    }
    Ok((host.to_string(), port))
}

/// How the connection is doing, for the Settings page.
#[derive(Debug, Default, Clone)]
pub struct State {
    pub connected: bool,
    pub error: Option<String>,
    /// Successful connects so far: when it grows, configs must be published again.
    pub connects: u32,
}

/// Where and how to connect.
#[derive(Default)]
pub struct Conn<'a> {
    pub broker: &'a str,
    pub user: &'a str,
    pub password: &'a str,
    /// TLS: `Some(None)` checks the broker against the system's root certificates, `Some(Some(pem))`
    /// against this CA (a self-signed broker's).
    pub tls: Option<Option<Vec<u8>>>,
}

/// The TLS transport; the system's certificate store may fail to load (rumqttc would panic).
fn tls(ca: Option<Vec<u8>>) -> Result<Transport, String> {
    let config = match ca {
        Some(ca) => TlsConfiguration::Simple { ca, alpn: None, client_auth: None },
        None => std::panic::catch_unwind(TlsConfiguration::default).map_err(|_| "the system's root certificates could not be read: choose the broker's CA file".to_string())?,
    };
    Ok(Transport::tls_with_config(config))
}

pub struct Link {
    client: Client,
    status_topic: String,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<State>>,
    topics: Arc<Mutex<Vec<String>>>,
    /// In a Mutex so the link stays `Sync` (the web server shares it between threads).
    rx: std::sync::Mutex<Receiver<(String, String)>>,
}

impl Link {
    /// Connects in the background and keeps reconnecting until dropped. `changed` runs when the
    /// state changes (to repaint the app).
    pub fn start(
        conn: Conn,
        client_id: &str,
        status_topic: &str,
        birth: Vec<Msg>,
        changed: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let (host, port) = broker_addr(conn.broker, if conn.tls.is_some() { 8883 } else { 1883 })?;
        let mut o = MqttOptions::new(client_id, host, port);
        o.set_keep_alive(Duration::from_secs(30));
        if !conn.user.is_empty() {
            o.set_credentials(conn.user, conn.password);
        }
        if let Some(ca) = conn.tls {
            o.set_transport(tls(ca)?);
        }
        o.set_last_will(LastWill::new(status_topic, "offline", QoS::AtLeastOnce, true));
        let (client, mut conn) = Client::new(o, 512);
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(State::default()));
        let topics = Arc::new(Mutex::new(Vec::<String>::new()));
        let (tx, rx) = std::sync::mpsc::channel();
        let (c, s, st, tp) = (client.clone(), state.clone(), stop.clone(), topics.clone());
        std::thread::Builder::new()
            .name("mqtt".into())
            .spawn(move || {
                for ev in conn.iter() {
                    if st.load(Ordering::Relaxed) && ev.is_err() {
                        break;
                    }
                    match ev {
                        Ok(Event::Incoming(Packet::ConnAck(_))) => {
                            for m in &birth {
                                _ = c.try_publish(&m.topic, QoS::AtLeastOnce, m.retain, m.payload.clone());
                            }
                            // A clean session forgets subscriptions, so every connect makes them again.
                            for t in tp.lock().unwrap().iter() {
                                _ = c.try_subscribe(t, QoS::AtMostOnce);
                            }
                            let mut s = s.lock().unwrap();
                            (s.connected, s.error) = (true, None);
                            s.connects += 1;
                            drop(s);
                            changed();
                        }
                        Ok(Event::Incoming(Packet::Publish(p))) => {
                            _ = tx.send((p.topic, String::from_utf8_lossy(&p.payload).into_owned()));
                            changed();
                        }
                        Ok(Event::Outgoing(Outgoing::Disconnect)) => break,
                        Ok(_) => {}
                        Err(e) => {
                            let mut s = s.lock().unwrap();
                            (s.connected, s.error) = (false, Some(e.to_string()));
                            drop(s);
                            changed();
                            // The next poll reconnects; wait so an absent broker is not hammered.
                            for _ in 0..50 {
                                if st.load(Ordering::Relaxed) {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(100));
                            }
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { client, status_topic: status_topic.to_string(), stop, state, topics, rx: std::sync::Mutex::new(rx) })
    }

    /// Queues the messages; while the broker is away readings that do not fit are dropped.
    pub fn send(&self, msgs: Vec<Msg>) {
        for m in msgs {
            let qos = if m.retain { QoS::AtLeastOnce } else { QoS::AtMostOnce };
            _ = self.client.try_publish(m.topic, qos, m.retain, m.payload);
        }
    }

    /// Listens on exactly these topics from now on, and again after every reconnect.
    pub fn subscribe(&self, topics: Vec<String>) {
        let mut old = self.topics.lock().unwrap();
        for t in old.iter().filter(|t| !topics.contains(t)) {
            _ = self.client.try_unsubscribe(t);
        }
        for t in topics.iter().filter(|t| !old.contains(t)) {
            _ = self.client.try_subscribe(t, QoS::AtMostOnce);
        }
        *old = topics;
    }

    /// The (topic, payload) pairs that arrived on subscribed topics since the last call.
    pub fn incoming(&self) -> Vec<(String, String)> {
        self.rx.lock().map(|r| r.try_iter().collect()).unwrap_or_default()
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }
}

impl Drop for Link {
    /// A clean disconnect does not fire the last will, so `offline` is published first.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        _ = self.client.try_publish(&self.status_topic, QoS::AtLeastOnce, true, "offline");
        _ = self.client.try_disconnect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broker_addresses() {
        assert_eq!(broker_addr("homeassistant.local", 1883), Ok(("homeassistant.local".into(), 1883)));
        assert_eq!(broker_addr("homeassistant.local", 8883), Ok(("homeassistant.local".into(), 8883)));
        assert_eq!(broker_addr(" 192.168.1.5:1884 ", 8883), Ok(("192.168.1.5".into(), 1884)));
        assert_eq!(broker_addr("[::1]:1883", 1883), Ok(("::1".into(), 1883)));
        assert!(broker_addr("host:port", 1883).is_err());
        assert!(broker_addr("", 1883).is_err());
    }

    /// A stand-in broker that accepts the connect, and answers the first subscribe with a
    /// message on that topic: it reaches `incoming`.
    #[test]
    fn subscribed_messages_arrive() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let broker = server.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            loop {
                let mut head = [0u8; 2];
                if s.read_exact(&mut head).is_err() {
                    return;
                }
                // Remaining lengths stay under 128 here, so one length byte.
                let mut body = vec![0u8; head[1] as usize];
                s.read_exact(&mut body).unwrap();
                match head[0] >> 4 {
                    1 => s.write_all(&[0x20, 2, 0, 0]).unwrap(),
                    8 => {
                        let topic = &body[4..4 + usize::from(u16::from_be_bytes([body[2], body[3]]))];
                        s.write_all(&[0x90, 3, body[0], body[1], 0]).unwrap();
                        let mut publish = vec![0x30, (2 + topic.len() + 2) as u8, 0, topic.len() as u8];
                        publish.extend_from_slice(topic);
                        publish.extend_from_slice(b"ON");
                        s.write_all(&publish).unwrap();
                    }
                    _ => {}
                }
            }
        });
        let link = Link::start(Conn { broker: &broker, ..Default::default() }, "rustsdr-test", "t/status", Vec::new(), || {}).unwrap();
        link.subscribe(vec!["home/plug/state".into()]);
        let t = std::time::Instant::now();
        let mut got = Vec::new();
        while got.is_empty() && t.elapsed() < Duration::from_secs(5) {
            got.extend(link.incoming());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(got.first(), Some(&("home/plug/state".to_string(), "ON".to_string())));
    }

    /// Nothing listens on the port: the link reports the error and stops when dropped.
    #[test]
    fn no_broker() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let broker = format!("127.0.0.1:{port}");
        // Plain, and TLS with a CA file that is not a certificate: both report an error, neither panics.
        for tls in [None, Some(Some(b"not a certificate".to_vec()))] {
            let link = Link::start(Conn { broker: &broker, tls, ..Default::default() }, "rustsdr-test", "t/status", Vec::new(), || {}).unwrap();
            let t = std::time::Instant::now();
            while link.state().error.is_none() && t.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(20));
            }
            let s = link.state();
            assert!(!s.connected && s.error.is_some() && s.connects == 0, "{s:?}");
        }
    }
}
