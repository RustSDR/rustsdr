//! LimeRFE front-end control over USB serial (docs/specs/limerfe.md), receive side only: the RX
//! channel and its filters, the attenuator, the notch, power and SWR reads and the version. TX and
//! TX+RX are refused before any byte is sent: the board's power amplifiers are outside the app's
//! transmit gate. Desktop only (empty in the browser build).
#![cfg(not(target_arch = "wasm32"))]

pub mod serial;

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const MODE_RX: u8 = 0;
pub const MODE_TX: u8 = 1;
pub const MODE_OFF: u8 = 2;
pub const MODE_TXRX: u8 = 3;

pub const PORT_J3: u8 = 1;
pub const PORT_J5: u8 = 3;

const CMD_HELLO: u8 = 0x00;
const CMD_MODE: u8 = 0xd1;
const CMD_CONFIG: u8 = 0xd2;
const CMD_ADC1: u8 = 0xa1;
const CMD_ADC2: u8 = 0xa2;
const CMD_INFO: u8 = 0xe1;

pub const TX_REFUSED: &str = "Refused: RustSDR never switches on the LimeRFE's transmit path. Its power amplifiers are outside the app's transmit gate, which caps only the radio's own gain.";

/// An RX channel: board ID, group, name, and whether it has the notch and may be received on J5.
pub struct Channel {
    pub id: u8,
    pub group: &'static str,
    pub name: &'static str,
    pub low: bool,
}

const fn ch(id: u8, group: &'static str, name: &'static str, low: bool) -> Channel {
    Channel { id, group, name, low }
}

/// The RX channels offered. Cellular bands 1, 2, 3 and 7 are left out: the board runs them only in TX+RX.
pub const CHANNELS: &[Channel] = &[
    ch(1, "Wideband", "1–1000 MHz", true),
    ch(2, "Wideband", "1000–4000 MHz", false),
    ch(3, "Amateur", "30 MHz (HF)", true),
    ch(4, "Amateur", "50–70 MHz (6 & 4 m)", true),
    ch(5, "Amateur", "144–146 MHz (2 m)", true),
    ch(6, "Amateur", "220–225 MHz (1.25 m)", true),
    ch(7, "Amateur", "430–440 MHz (70 cm)", true),
    ch(8, "Amateur", "902–928 MHz (33 cm)", false),
    ch(9, "Amateur", "1240–1325 MHz (23 cm)", false),
    ch(10, "Amateur", "2300–2450 MHz (13 cm)", false),
    ch(11, "Amateur", "3300–3500 MHz", false),
    ch(16, "Cellular", "Band 38 (2570–2620 MHz)", false),
];

const FDD_CELL: [u8; 4] = [12, 13, 14, 15];

pub fn channel(id: u8) -> Option<&'static Channel> {
    CHANNELS.iter().find(|c| c.id == id)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub channel: u8,
    pub port: u8,
    pub mode: u8,
    pub notch: bool,
    /// 0–7, in 2 dB steps.
    pub atten: u8,
    /// The SWR detectors, fed by an external coupler on J18/J17.
    pub swr: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { channel: 1, port: PORT_J3, mode: MODE_OFF, notch: false, atten: 0, swr: false }
    }
}

fn check_mode(mode: u8) -> Result<(), String> {
    match mode {
        MODE_RX | MODE_OFF => Ok(()),
        MODE_TX | MODE_TXRX => Err(TX_REFUSED.into()),
        m => Err(format!("Unknown LimeRFE mode {m}")),
    }
}

/// The configure command (spec §4). TX channel = RX channel; the TX port is one the board accepts for it.
pub fn config_bytes(c: &Config) -> Result<[u8; 16], String> {
    check_mode(c.mode)?;
    if FDD_CELL.contains(&c.channel) {
        return Err("Refused: the LimeRFE runs cellular bands 1, 2, 3 and 7 only in TX+RX".into());
    }
    let ch = channel(c.channel).ok_or_else(|| format!("Unknown LimeRFE channel {}", c.channel))?;
    if !(c.port == PORT_J3 || c.port == PORT_J5 && ch.low) {
        return Err(format!("{} cannot be received on that connector", ch.name));
    }
    if c.atten > 7 {
        return Err("The LimeRFE attenuator goes to 14 dB".into());
    }
    let tx_port = if matches!(c.channel, 3 | 4) { PORT_J5 } else { PORT_J3 };
    let mut b = [0; 16];
    b[..10].copy_from_slice(&[CMD_CONFIG, c.channel, c.channel, c.port, tx_port, c.mode, u8::from(c.notch && ch.low), c.atten, u8::from(c.swr), 0]);
    Ok(b)
}

pub fn mode_bytes(mode: u8) -> Result<[u8; 2], String> {
    check_mode(mode)?;
    Ok([CMD_MODE, mode])
}

fn request(cmd: u8) -> [u8; 16] {
    let mut b = [0; 16];
    b[0] = cmd;
    b
}

/// The result byte of a configure or mode reply (spec §4).
fn reply_code(r: &[u8]) -> Result<(), String> {
    let why = match r.get(1) {
        None => return Err("The LimeRFE did not answer".into()),
        Some(0) => return Ok(()),
        Some(1) => "the transmit side of that channel cannot use that port",
        Some(2) => "that channel cannot be received on that connector",
        Some(3) => "TX+RX is not allowed on one port",
        Some(4) => "wrong mode for that cellular band",
        Some(5) => "cellular RX and TX channels must match",
        Some(6) => "unknown channel",
        Some(_) => "unknown error",
    };
    Err(format!("The LimeRFE refused: {why} (code {})", r[1]))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Info {
    pub firmware: u8,
    pub hardware: u8,
}

pub fn decode_info(b: &[u8]) -> Result<Info, String> {
    match b {
        [_, 0xff, 0xff, ..] | [_, 0, 0, ..] => Err("The LimeRFE's version reads as empty: check the cable and the port".into()),
        [_, fw, hw, ..] if b.len() == 16 => Ok(Info { firmware: *fw, hardware: *hw }),
        _ => Err("The LimeRFE did not answer the version request".into()),
    }
}

pub fn decode_adc(b: &[u8]) -> Result<u16, String> {
    match b {
        [_, lo, hi, ..] => Ok(u16::from_le_bytes([*lo, *hi])),
        _ => Err("The LimeRFE did not answer the power read".into()),
    }
}

/// The channel LimeSuite picks for a frequency (spec §7).
pub fn channel_for_hz(hz: f64, port: u8) -> u8 {
    const BANDS: [(u8, f64, f64); 11] = [
        (3, 0.0, 30e6),
        (4, 50e6, 70e6),
        (5, 140e6, 150e6),
        (6, 220e6, 225e6),
        (7, 400e6, 450e6),
        (8, 902e6, 928e6),
        (9, 1220e6, 1420e6),
        (10, 2.3e9, 2.5e9),
        (11, 3.3e9, 3.7e9),
        (1, 1.0, 1e9),
        (2, 100.0, 4e9),
    ];
    let id = BANDS.iter().find(|(_, lo, hi)| (*lo..=*hi).contains(&hz)).map_or(2, |b| b.0);
    if port == PORT_J5 && !matches!(id, 3..=7) { 1 } else { id }
}

fn volts(adc: u16) -> f64 {
    5.0 * f64::from(adc) / 1024.0
}

/// Forward power from ADC1, external coupler, uncalibrated (spec §6).
pub fn power_dbm(adc1: u16) -> f64 {
    -87.0 + volts(adc1) / 0.042 + 21.0
}

pub fn return_loss_db(adc2: u16) -> f64 {
    volts(adc2) / 0.042
}

pub fn swr(return_loss_db: f64) -> f64 {
    let g = 10f64.powf(-return_loss_db / 20.0);
    if g < 1.0 - 1e-6 { (1.0 + g) / (1.0 - g) } else { f64::INFINITY }
}

/// A byte link to the board. `read` returns 0 when nothing came within the link's short timeout.
pub trait Link: Send {
    fn write(&mut self, data: &[u8]) -> Result<(), String>;
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String>;
}

pub struct Client<L: Link>(pub L);

impl<L: Link> Client<L> {
    /// Up to 10 hellos, 200 ms apart, as LimeSuite does (the board may still be starting).
    pub fn hello(&mut self) -> Result<(), String> {
        for _ in 0..10 {
            self.0.write(&[CMD_HELLO])?;
            std::thread::sleep(Duration::from_millis(200));
            let mut b = [0xff];
            if self.read_full(&mut b)? == 1 && b[0] == CMD_HELLO {
                // Late answers to earlier hellos would shift every later reply.
                while self.0.read(&mut [0; 16])? > 0 {}
                return Ok(());
            }
        }
        Err("No answer from a LimeRFE on that port: is it the right port, and is the board powered?".into())
    }

    fn read_full(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        let (mut n, end) = (0, Instant::now() + Duration::from_secs(1));
        while n < buf.len() && Instant::now() < end {
            n += self.0.read(&mut buf[n..])?;
        }
        Ok(n)
    }

    fn transact(&mut self, cmd: &[u8]) -> Result<Vec<u8>, String> {
        self.0.write(cmd)?;
        let mut r = vec![0; cmd.len()];
        let n = self.read_full(&mut r)?;
        r.truncate(n);
        Ok(r)
    }

    pub fn info(&mut self) -> Result<Info, String> {
        decode_info(&self.transact(&request(CMD_INFO))?)
    }

    pub fn configure(&mut self, c: &Config) -> Result<(), String> {
        let b = config_bytes(c)?;
        reply_code(&self.transact(&b)?)
    }

    pub fn set_mode(&mut self, mode: u8) -> Result<(), String> {
        let b = mode_bytes(mode)?;
        reply_code(&self.transact(&b)?)
    }

    /// ADC1 (forward power) and ADC2 (return loss).
    pub fn meter(&mut self) -> Result<(u16, u16), String> {
        Ok((decode_adc(&self.transact(&request(CMD_ADC1))?)?, decode_adc(&self.transact(&request(CMD_ADC2))?)?))
    }
}

pub enum Cmd {
    Configure(Config),
    Meter,
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Connected(Info),
    Configured(Config),
    Meter(u16, u16),
    Error(String),
    /// The link is gone (failed to open, or switched off after the worker was dropped).
    Closed,
}

/// The board on its own thread, so a slow or silent port never blocks the screen. Dropping it
/// switches the board off in the background; [`Worker::close`] waits for that.
pub struct Worker {
    tx: Option<mpsc::Sender<Cmd>>,
    rx: mpsc::Receiver<Event>,
    join: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn spawn<L: Link + 'static>(
        open: impl FnOnce() -> Result<L, String> + Send + 'static,
        first: Config,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let (tx, crx) = mpsc::channel();
        let (etx, rx) = mpsc::channel();
        let join = std::thread::spawn(move || {
            let ev = |e| {
                _ = etx.send(e);
                wake();
            };
            run(open, first, crx, &ev);
            ev(Event::Closed);
        });
        Self { tx: Some(tx), rx, join: Some(join) }
    }

    pub fn send(&self, c: Cmd) {
        if let Some(tx) = &self.tx {
            _ = tx.send(c);
        }
    }

    pub fn poll(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }

    /// Switches the board off and waits for it (app quit).
    pub fn close(mut self) {
        self.tx = None;
        if let Some(j) = self.join.take() {
            _ = j.join();
        }
    }
}

fn run<L: Link>(open: impl FnOnce() -> Result<L, String>, first: Config, rx: mpsc::Receiver<Cmd>, ev: &dyn Fn(Event)) {
    let mut c = match open().and_then(|l| {
        let mut c = Client(l);
        c.hello()?;
        Ok(c)
    }) {
        Ok(c) => c,
        Err(e) => return ev(Event::Error(e)),
    };
    match c.info() {
        Ok(i) => ev(Event::Connected(i)),
        Err(e) => return ev(Event::Error(e)),
    }
    let apply = |c: &mut Client<L>, cfg: Config| match c.configure(&cfg) {
        Ok(()) => ev(Event::Configured(cfg)),
        Err(e) => ev(Event::Error(e)),
    };
    apply(&mut c, first);
    for cmd in rx {
        match cmd {
            Cmd::Configure(cfg) => apply(&mut c, cfg),
            Cmd::Meter => ev(c.meter().map_or_else(Event::Error, |(a, b)| Event::Meter(a, b))),
        }
    }
    if let Err(e) = c.set_mode(MODE_OFF) {
        ev(Event::Error(e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    /// A board that answers every command as the firmware does: hello with 0x00, the version
    /// 3 / 0x11, ADC1 564 and ADC2 100, and configure and mode with `code`.
    struct Fake {
        sent: Arc<Mutex<Vec<Vec<u8>>>>,
        out: VecDeque<u8>,
        code: u8,
    }

    impl Link for Fake {
        fn write(&mut self, d: &[u8]) -> Result<(), String> {
            self.sent.lock().unwrap().push(d.to_vec());
            let mut r = d.to_vec();
            match d[0] {
                CMD_HELLO => {}
                CMD_INFO => r[1..3].copy_from_slice(&[3, 0x11]),
                CMD_ADC1 => r[1..3].copy_from_slice(&[0x34, 0x02]),
                CMD_ADC2 => r[1..3].copy_from_slice(&[100, 0]),
                _ => r[1] = self.code,
            }
            self.out.extend(r);
            Ok(())
        }
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
            let n = buf.len().min(self.out.len());
            for b in &mut buf[..n] {
                *b = self.out.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    fn fake(code: u8) -> (Fake, Arc<Mutex<Vec<Vec<u8>>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        (Fake { sent: sent.clone(), out: VecDeque::new(), code }, sent)
    }

    fn rx(channel: u8) -> Config {
        Config { channel, mode: MODE_RX, ..Default::default() }
    }

    #[test]
    fn config_bytes() {
        let c = Config { channel: 5, port: PORT_J3, mode: MODE_RX, notch: true, atten: 3, swr: false };
        assert_eq!(super::config_bytes(&c).unwrap(), [0xd2, 5, 5, 1, 1, 0, 1, 3, 0, 0, 0, 0, 0, 0, 0, 0]);
        let c = Config { channel: 3, port: PORT_J5, mode: MODE_OFF, notch: false, atten: 0, swr: true };
        assert_eq!(super::config_bytes(&c).unwrap(), [0xd2, 3, 3, 3, 3, 2, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        // No notch above 1 GHz, whatever is asked.
        assert_eq!(super::config_bytes(&Config { notch: true, ..rx(9) }).unwrap()[6], 0);
        assert!(super::config_bytes(&Config { port: PORT_J5, ..rx(9) }).is_err(), "23 cm cannot come in on J5");
        assert!(super::config_bytes(&Config { atten: 8, ..rx(1) }).is_err());
        assert!(super::config_bytes(&rx(17)).is_err());
    }

    #[test]
    fn mode_bytes() {
        assert_eq!(super::mode_bytes(MODE_OFF).unwrap(), [0xd1, 2]);
        assert_eq!(super::mode_bytes(MODE_RX).unwrap(), [0xd1, 0]);
        assert_eq!(request(CMD_INFO), [0xe1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn tx_modes_refused() {
        for m in [MODE_TX, MODE_TXRX] {
            assert_eq!(super::mode_bytes(m), Err(TX_REFUSED.into()));
            assert_eq!(super::config_bytes(&Config { mode: m, ..rx(5) }), Err(TX_REFUSED.into()));
            let (f, sent) = fake(0);
            let mut c = Client(f);
            assert!(c.set_mode(m).is_err());
            assert!(c.configure(&Config { mode: m, ..rx(5) }).is_err());
            assert!(sent.lock().unwrap().is_empty(), "a refused mode reached the port");
        }
        assert!(super::mode_bytes(7).is_err());
    }

    #[test]
    fn fdd_cell_bands_refused() {
        for id in FDD_CELL {
            assert!(super::config_bytes(&rx(id)).is_err());
            assert!(channel(id).is_none(), "band {id} is offered");
        }
        assert!(super::config_bytes(&rx(16)).is_ok(), "band 38 receives on its own");
    }

    #[test]
    fn channel_for_frequency() {
        for (hz, id) in [(7.1e6, 3), (50.3e6, 4), (40e6, 1), (100e6, 1), (145.5e6, 5), (433.92e6, 7), (868e6, 1), (915e6, 8), (1090e6, 2), (1296e6, 9), (2.4e9, 10), (3.4e9, 11), (5e9, 2)] {
            assert_eq!(channel_for_hz(hz, PORT_J3), id, "{hz} Hz");
        }
        assert_eq!(channel_for_hz(145e6, PORT_J5), 5);
        assert_eq!(channel_for_hz(1296e6, PORT_J5), 1);
        assert!(CHANNELS.iter().all(|c| super::config_bytes(&rx(c.id)).is_ok()));
    }

    #[test]
    fn replies() {
        assert_eq!(decode_info(&[0xe1, 3, 0x11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), Ok(Info { firmware: 3, hardware: 0x11 }));
        assert!(decode_info(&[0xe1, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
        assert!(decode_info(&[0xe1, 3, 0x11]).is_err(), "short version reply");
        assert_eq!(decode_adc(&[0xa1, 0x34, 0x02, 0]), Ok(564));
        assert!(reply_code(&[0xd2, 2]).unwrap_err().contains("code 2"));
        assert!(reply_code(&[0xd2]).is_err());
    }

    #[test]
    fn power_and_swr() {
        assert!((power_dbm(0) + 66.0).abs() < 1e-9);
        assert!((power_dbm(1024) - (-66.0 + 5.0 / 0.042)).abs() < 1e-9);
        assert!((return_loss_db(512) - 2.5 / 0.042).abs() < 1e-9);
        assert!((swr(20.0) - 1.1 / 0.9).abs() < 1e-9);
        assert!(swr(0.0).is_infinite());
    }

    #[test]
    fn client_talks_to_a_fake_board() {
        let (f, sent) = fake(0);
        let mut c = Client(f);
        c.hello().unwrap();
        assert_eq!(c.info().unwrap(), Info { firmware: 3, hardware: 0x11 });
        c.configure(&rx(5)).unwrap();
        assert_eq!(c.meter().unwrap(), (564, 100));
        let s = sent.lock().unwrap();
        assert_eq!(s[0], [0]);
        assert_eq!(s[2], super::config_bytes(&rx(5)).unwrap());
        c.0.code = 2;
        drop(s);
        assert!(c.configure(&rx(5)).is_err(), "a refusal by the board is an error");
    }

    #[test]
    fn worker_switches_the_board_off_when_closed() {
        let (f, sent) = fake(0);
        let w = Worker::spawn(move || Ok(f), rx(7), || {});
        w.send(Cmd::Meter);
        let mut seen = Vec::new();
        let end = Instant::now() + Duration::from_secs(5);
        while !seen.contains(&Event::Meter(564, 100)) && Instant::now() < end {
            seen.extend(w.poll());
        }
        assert_eq!(seen[..2], [Event::Connected(Info { firmware: 3, hardware: 0x11 }), Event::Configured(rx(7))]);
        w.close();
        assert_eq!(sent.lock().unwrap().last().unwrap(), &[0xd1, 2]);
    }

    #[test]
    fn worker_reports_a_silent_port() {
        let w = Worker::spawn(|| Err::<Fake, _>("no such port".into()), rx(1), || {});
        let mut seen = Vec::new();
        while !seen.contains(&Event::Closed) {
            seen.extend(w.poll());
        }
        assert_eq!(seen, [Event::Error("no such port".into()), Event::Closed]);
    }
}
