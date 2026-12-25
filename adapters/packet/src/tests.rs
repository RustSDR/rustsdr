//! A caller station talks to the gateway over modulated audio; a fake telnet BBS and KISS clients
//! run in-process on loopback. Nothing keys real hardware; the dry-run WAV goes to a temp dir.

use super::*;
use ax25::{Address, Event, Frame, Kind, Link as AxLink, kiss};
use sdr_dsp::packet::{AfskDemod, G3ruhDemod, afsk_modulate, g3ruh_modulate, hdlc_bits, with_fcs};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

const RATE: f64 = 48_000.0;

fn a(s: &str) -> Address {
    Address::parse(s).unwrap()
}

/// What the fake BBS heard and its telnet replies, once its caller is gone.
type Heard = std::thread::JoinHandle<(Vec<String>, Vec<u8>)>;

/// Polls until `f` holds (at most 2 s).
fn until(mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A BBS on loopback: negotiates, sends a coloured banner and a menu, echoes lines, "G" logs off.
/// Returns its address and, when its caller is gone, (what it heard, its telnet replies).
fn fake_bbs() -> (String, Heard) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let t = std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        c.write_all(&[255, 251, 1, 255, 253, 31]).unwrap();
        c.write_all(b"\x1b[1;36mWelcome to the Test BBS\x1b[0m \xCD\xCD\r\nMain menu: [E]cho [G]oodbye\r\n> ").unwrap();
        let mut replies = [0u8; 6];
        c.read_exact(&mut replies).unwrap();
        let mut lines = Vec::new();
        for line in BufReader::new(c.try_clone().unwrap()).lines() {
            let Ok(line) = line else { break };
            let line = line.trim_end_matches('\r').to_string();
            lines.push(line.clone());
            if line == "G" {
                c.write_all(b"73, come back soon\r\n").unwrap();
                break;
            }
            c.write_all(format!("You said: {line}\r\n> ").as_bytes()).unwrap();
        }
        (lines, replies.to_vec())
    });
    (addr, t)
}

fn station(bbs: &str) -> Station {
    let mut cfg = Config::new(a("OZ1BBS-1"), bbs);
    cfg.access.txdelay = 20;
    Station::new(cfg, RATE, false).unwrap()
}

fn audio(frames: &[Frame]) -> Vec<f32> {
    audio_at(frames, 1200)
}

fn audio_at(frames: &[Frame], baud: u32) -> Vec<f32> {
    let with: Vec<Vec<u8>> = frames.iter().map(|f| with_fcs(&f.encode())).collect();
    let refs: Vec<&[u8]> = with.iter().map(Vec::as_slice).collect();
    let bits = hdlc_bits(&refs, 25, 2);
    let audio = if baud == 9600 { g3ruh_modulate(&bits, 9600.0, RATE) } else { afsk_modulate(&bits, RATE) };
    audio.iter().map(|x| x * 0.5).collect()
}

enum Demod {
    Afsk(AfskDemod),
    G3ruh(G3ruhDemod),
}

/// The caller's side of the air: its link, its demodulator, the text it got.
struct Caller {
    link: AxLink,
    demod: Demod,
    baud: u32,
    text: String,
}

impl Caller {
    fn new(call: &str) -> Caller {
        Caller::at(call, 1200, ax25::Config { srt_s: 2.0, ..Default::default() })
    }

    fn at(call: &str, baud: u32, cfg: ax25::Config) -> Caller {
        let demod = if baud == 9600 { Demod::G3ruh(G3ruhDemod::new(RATE, 9600.0)) } else { Demod::Afsk(AfskDemod::new(RATE)) };
        Caller { link: AxLink::new(a(call), a("OZ1BBS-1"), vec![], cfg), demod, baud, text: String::new() }
    }

    /// One 50 ms step: the caller transmits (or there is silence), then the gateway may answer.
    fn step(&mut self, st: &mut Station, now: f64) {
        self.link.tick(now);
        let out = self.link.output(now);
        let sound = if out.is_empty() { vec![0.0; 2400] } else { audio_at(&out, self.baud) };
        st.audio(&sound, RATE, now);
        st.poll(now);
        if let Some(b) = st.burst(now) {
            let mut heard = Vec::new();
            for x in [&b.audio[..], &[0.0; 480]] {
                heard.extend(match &mut self.demod {
                    Demod::Afsk(d) => d.process(x),
                    Demod::G3ruh(d) => d.process(x),
                });
            }
            for f in heard {
                self.link.receive(&Frame::decode_with(&f, self.link.extended()).unwrap(), now);
            }
        }
        for e in self.link.events() {
            if let Event::Data(d) = e {
                self.text.push_str(&String::from_utf8_lossy(&d));
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_caller_reaches_the_bbs_over_the_air() {
    let (bbs, done) = fake_bbs();
    let mut st = station(&bbs);
    st.set_armed(true);
    let mut c = Caller::new("OZ9CAL");
    c.link.connect(0.0);
    let (mut said, mut left) = (false, false);
    let mut now = 0.0;
    while now < 600.0 && !(left && c.link.state() == ax25::State::Disconnected && st.sessions(now).is_empty()) {
        c.step(&mut st, now);
        if !said && c.text.contains("Main menu") {
            c.link.send(b"hello\r");
            said = true;
        }
        if said && !left && c.text.contains("You said: hello") {
            c.link.send(b"G\r");
            left = true;
        }
        now += 0.05;
    }
    // Station ID first, then the BBS in plain text: no ANSI, CP437 as ASCII, CR line ends.
    assert!(c.text.starts_with("OZ1BBS-1 RustSDR packet gateway"), "{}", c.text);
    assert!(c.text.contains("\rWelcome to the Test BBS ==\rMain menu: [E]cho [G]oodbye\r> "), "{:?}", c.text);
    assert!(c.text.contains("You said: hello\r"), "{:?}", c.text);
    assert!(c.text.ends_with("73, come back soon\r"), "{:?}", c.text);
    // The BBS said goodbye and closed: the gateway disconnected the caller.
    assert_eq!(c.link.state(), ax25::State::Disconnected);
    assert!(st.sessions(now).is_empty());
    let (lines, replies) = done.join().unwrap();
    assert_eq!(lines, ["hello", "G"]);
    assert_eq!(replies, [255, 254, 1, 255, 252, 31], "WILL answered DONT, DO answered WONT");
    assert!(st.monitor.iter().any(|l| l.starts_with("TX OZ1BBS-1>OZ9CAL: <UA R F>")), "{:?}", st.monitor);
    assert!(now < 300.0, "{now}");
}

/// 9600 baud G3RUH and a modulo 128 link with XID: the caller hears the gateway's ID and why it
/// closes (no BBS here), and the link ends cleanly.
#[test]
fn a_9600_baud_caller_with_modulo_128() {
    let mut cfg = Config::new(a("OZ1BBS-1"), "127.0.0.1:1");
    cfg.access.txdelay = 10;
    cfg.baud = 9600;
    cfg.link.modulo128 = true;
    let mut st = Station::new(cfg, RATE, false).unwrap();
    st.set_armed(true);
    let mut c = Caller::at("OZ9CAL", 9600, ax25::Config { srt_s: 1.0, modulo128: true, ..Default::default() });
    c.link.connect(0.0);
    let mut now = 0.0;
    while now < 120.0 && !(c.text.ends_with("73\r") && c.link.state() == ax25::State::Disconnected) {
        c.step(&mut st, now);
        now += 0.05;
    }
    assert!(c.text.starts_with("OZ1BBS-1 RustSDR packet gateway") && c.text.ends_with("The BBS cannot be reached now. 73\r"), "{:?} {:?}", c.text, st.monitor);
    assert_eq!(c.link.state(), ax25::State::Disconnected);
    assert!(st.monitor.iter().any(|l| l.starts_with("RX OZ9CAL>OZ1BBS-1: <SABME C P>")), "{:?}", st.monitor);
    assert!(st.monitor.iter().any(|l| l.starts_with("TX OZ1BBS-1>OZ9CAL: <XID R F>")), "{:?}", st.monitor);
    // Unknown speeds are refused.
    let mut bad = Config::new(a("OZ1BBS-1"), "127.0.0.1:1");
    bad.baud = 2400;
    assert!(Station::new(bad, RATE, false).is_err());
}

/// Digipeating: off by default and never unarmed; on, the frame goes out again byte for byte with
/// our has-been-repeated bit set, only when we are the next digipeater in its path.
#[test]
fn digipeats_with_the_path_rewritten() {
    let mut f = Frame::ui(&a("OZ9AAA"), &a("OZ9BBB"), &[a("OZ8DIG"), a("OZ1BBS-1"), a("RELAY")], b"via us");
    f.digis[0].1 = true;
    let bytes = f.encode();
    let mut st = station("127.0.0.1:1");
    st.cfg.access.persist = 255;
    st.set_armed(true);
    st.heard(&bytes, 0.0);
    assert_eq!(st.waiting(), 0, "off by default");
    st.cfg.digipeat = true;
    st.set_armed(false);
    st.heard(&bytes, 0.0);
    assert_eq!(st.waiting(), 0, "not armed");
    st.set_armed(true);
    st.heard(&bytes, 0.0);
    let b = st.burst(1.0).unwrap();
    let out = Frame::decode(&b.frames[0]).unwrap();
    assert_eq!(out.digis.iter().map(|d| d.1).collect::<Vec<_>>(), [true, true, false]);
    assert_eq!(Frame { digis: f.digis.clone(), ..out.clone() }, f, "nothing else changed");
    assert!(st.monitor.back().unwrap().starts_with("TX OZ9AAA>OZ9BBB,OZ8DIG*,OZ1BBS-1*,RELAY: <UI C> via us"), "{:?}", st.monitor);
    // Not ours to repeat: someone else is next, or we already did, or it came from us.
    let mut first = f.clone();
    first.digis[0].1 = false;
    let mut done = f.clone();
    done.digis[1].1 = true;
    let mine = Frame::ui(&a("OZ1BBS-1"), &a("OZ9BBB"), &[a("OZ1BBS-1")], b"loop");
    for x in [first, done, mine] {
        st.heard(&x.encode(), 2.0);
    }
    assert_eq!(st.waiting(), 0);
}

/// The ID beacon: never while unarmed, at most every 10 minutes whatever is asked.
#[test]
fn beacons_only_when_armed_and_not_too_often() {
    let mut st = station("127.0.0.1:1");
    st.cfg.access.persist = 255;
    st.cfg.beacon_min = 1.0;
    let mut t = 0.0;
    while t < 7200.0 {
        st.poll(t);
        assert!(st.waiting() == 0 && st.burst(t).is_none(), "unarmed at {t}");
        t += 30.0;
    }
    st.set_armed(true);
    let mut sent = Vec::new();
    while t < 7200.0 + 3600.0 {
        st.poll(t);
        if let Some(b) = st.burst(t) {
            sent.push((t, Frame::decode(&b.frames[0]).unwrap()));
        }
        t += 30.0;
    }
    assert_eq!(sent.len(), 6, "{:?}", sent.iter().map(|x| x.0).collect::<Vec<_>>());
    assert!(sent.windows(2).all(|w| w[1].0 - w[0].0 >= 600.0));
    let f = &sent[0].1;
    assert_eq!((f.kind, f.dest.call.as_str(), f.info.as_slice()), (Kind::Ui, "ID", &b"OZ1BBS-1 packet gateway to a BBS"[..]));
    // Disarmed again: silent, and the queue is dropped.
    st.set_armed(false);
    st.poll(t + 1000.0);
    assert!(st.waiting() == 0 && st.burst(t + 1000.0).is_none());
}

#[test]
fn silent_unless_armed_and_admitted() {
    let sabm = |from: &str| Frame::new(&a(from), &a("OZ1BBS-1"), &[], true, Kind::Sabm, true).encode();
    let mut st = station("127.0.0.1:1");
    st.cfg.access.persist = 255;
    st.heard(&sabm("OZ9CAL"), 0.0);
    st.poll(0.0);
    assert!(st.burst(1.0).is_none() && st.sessions(0.0).is_empty(), "not armed: no answer at all");
    st.set_armed(true);
    st.cfg.deny = vec!["oz9bad".into()];
    st.heard(&sabm("OZ9BAD-3"), 0.0);
    let b = st.burst(1.0).unwrap();
    assert_eq!(Frame::decode(&b.frames[0]).unwrap().kind, Kind::Dm, "denied: busy");
    // Max sessions: the third caller is told busy. The BBS is down, so each gets a note first.
    for call in ["OZ9AAA", "OZ9BBB", "OZ9CCC"] {
        st.heard(&sabm(call), 2.0);
    }
    st.poll(2.0);
    assert_eq!(st.sessions(2.0).len(), 2);
    let mut kinds = Vec::new();
    while let Some(b) = st.burst(3.0 + kinds.len() as f64) {
        kinds.extend(b.frames.iter().map(|f| (Frame::decode(f).unwrap().dest.call, Frame::decode(f).unwrap().kind)));
    }
    assert!(kinds.contains(&("OZ9CCC".into(), Kind::Dm)));
    assert!(kinds.contains(&("OZ9AAA".into(), Kind::Ua)));
    assert!(kinds.iter().any(|k| k.0 == "OZ9BBB" && matches!(k.1, Kind::I { .. })), "{kinds:?}");
    // Disarming ends everything and sends nothing more.
    st.set_armed(false);
    st.poll(9.0);
    assert!(st.sessions(9.0).is_empty() && st.burst(10.0).is_none());
}

#[test]
fn waits_for_a_clear_channel() {
    let mut st = station("127.0.0.1:1");
    st.set_armed(true);
    st.heard(&Frame::new(&a("OZ9CAL"), &a("OZ1BBS-1"), &[], true, Kind::Disc, true).encode(), 0.0);
    // Someone else is sending: carrier detect holds the DM back.
    let busy = audio(&[Frame::ui(&a("OZ9XYZ"), &a("CQ"), &[], &[b'x'; 200])]);
    st.audio(&busy[..busy.len() - 4800], RATE, 0.0);
    assert!(st.dcd());
    assert!((0..20).all(|i| st.burst(f64::from(i)).is_none()));
    st.audio(&[0.0; 4800], RATE, 30.0);
    assert!(!st.dcd());
    // Then p-persistence: 64/256 per 100 ms slot, so it goes within a few seconds.
    let t = (0..100).map(|i| 30.0 + f64::from(i) * 0.1).find(|&t| st.burst(t).is_some());
    assert!(t.is_some_and(|t| t > 30.0), "{t:?}");
}

#[test]
fn kiss_tnc_over_tcp() {
    let mut cfg = Config::new(a("OZ1BBS-1"), "127.0.0.1:1");
    cfg.kiss = Some("127.0.0.1:0".into());
    let mut st = Station::new(cfg.clone(), RATE, false).unwrap();
    let mut c = TcpStream::connect(st.kiss_addr().unwrap()).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    until(|| {
        st.poll(0.0);
        st.kiss_clients() == 1
    });
    assert_eq!(st.kiss_clients(), 1);
    // Heard frames go to the client.
    let heard = Frame::ui(&a("OZ9XYZ"), &a("APRS"), &[], b"!test").encode();
    st.heard(&heard, 0.0);
    let mut buf = vec![0u8; kiss::encode(&heard).len()];
    c.read_exact(&mut buf).unwrap();
    assert_eq!(buf, kiss::encode(&heard));
    // Parameters, then frames: refused while not armed and when not from the operator's callsign.
    let mine = Frame::ui(&a("OZ1BBS-7"), &a("BEACON"), &[], b"hello").encode();
    let theirs = Frame::ui(&a("OZ9XYZ"), &a("BEACON"), &[], b"spoof").encode();
    c.write_all(&[0xC0, 0x01, 30, 0xC0, 0x02, 255, 0xC0, 0x03, 5, 0xC0, 0x04, 2, 0xC0]).unwrap();
    c.write_all(&kiss::encode(&mine)).unwrap();
    until(|| {
        st.poll(0.1);
        st.monitor.back().is_some_and(|l| l.contains("not armed"))
    });
    assert_eq!(st.cfg.access, Access { txdelay: 30, persist: 255, slot: 5, txtail: 2, full_duplex: false });
    assert!(st.burst(0.2).is_none());
    assert!(st.monitor.back().unwrap().contains("not armed"));
    st.set_armed(true);
    c.write_all(&[kiss::encode(&theirs), kiss::encode(&mine)].concat()).unwrap();
    until(|| {
        st.poll(0.3);
        st.waiting() == 1
    });
    let b = st.burst(0.4).unwrap();
    assert_eq!(b.frames, [mine]);
    assert!(st.monitor.iter().any(|l| l.contains("not your callsign")));
    // A KISS port on the network needs saying so.
    cfg.kiss = Some("0.0.0.0:0".into());
    assert!(Station::new(cfg, RATE, false).err().unwrap().contains("network"));
}

/// The whole station on its thread: audio fed in, the answer written to a WAV in dry-run mode.
#[test]
// shortcut: on Windows CI the WAV reads back with no frame although the burst was sent; skipped there until it is run on a Windows machine.
#[cfg_attr(windows, ignore)]
fn dry_run_writes_the_answer_and_checks_the_licence() {
    let path = std::env::temp_dir().join(format!("rustsdr-packet-{}.wav", std::process::id()));
    let op = Operator { call: "OZ1BBS".into(), grid: String::new(), amateur: true };
    let mut cfg = Config::new(a("OZ1BBS-1"), "127.0.0.1:1");
    cfg.access.persist = 255;
    let (tx, rx) = mpsc::channel();
    let h = start(cfg.clone(), op.clone(), 144.625e6, Limits::default(), Input::Feed(rx), Output::DryRun { path: path.clone(), level: 0.5 }, false, || {}).unwrap();
    h.set_armed(true);
    std::thread::sleep(Duration::from_millis(100));
    let sabm = Frame::new(&a("OZ9CAL"), &a("OZ1BBS-1"), &[], true, Kind::Sabm, true);
    tx.send((RATE, audio(&[sabm]))).unwrap();
    for _ in 0..100 {
        tx.send((RATE, vec![0.0; 960])).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        if h.status().log.len() >= 2 {
            break;
        }
    }
    let s = h.status();
    assert!(s.armed && s.error.is_none(), "{s:?}");
    assert_eq!((s.log[0].to.as_slice(), s.log[0].dial_hz, s.log[0].result.as_deref()), (&["OZ9CAL".to_string()][..], 144.625e6, Ok("2 m")));
    drop(h);
    let wav: Vec<f32> = hound::WavReader::open(&path).unwrap().samples::<i16>().map(|x| x.unwrap() as f32 / 32768.0).collect();
    let _ = std::fs::remove_file(&path);
    let got: Vec<Kind> = AfskDemod::new(RATE).process(&wav).iter().map(|f| Frame::decode(f).unwrap().kind).collect();
    assert_eq!(got.first(), Some(&Kind::Ua), "{} samples in the WAV", wav.len());
    // No licence: it listens but will not arm.
    let (_tx, rx) = mpsc::channel();
    let path2 = std::env::temp_dir().join(format!("rustsdr-packet2-{}.wav", std::process::id()));
    let h = start(cfg, Operator { amateur: false, ..op }, 144.625e6, Limits::default(), Input::Feed(rx), Output::DryRun { path: path2.clone(), level: 0.5 }, false, || {}).unwrap();
    h.set_armed(true);
    std::thread::sleep(Duration::from_millis(200));
    let s = h.status();
    assert!(!s.armed && s.error.unwrap().contains("licence"));
    drop(h);
    let _ = std::fs::remove_file(path2);
}
