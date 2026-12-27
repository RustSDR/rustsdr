//! JS8 logbook: Log QSO into an ADIF file (`js8call_log.adi` next to the inbox), the country of a
//! callsign from cty.dat (downloaded only when the user asks), and the same QSO and every decode
//! to other programs: WSJT-X's UDP messages (port 2237), N1MM Logger+'s ADIF broadcast (port
//! 2333) and, as JS8Call sends it, N3FJP's logging API (an ADDDIRECT command over TCP, port 1100).
//! Desktop only.

use super::theme;
use crate::app::{App, fmt_hz};
use crate::platform::{Download, Got, Store};
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::net::UdpSocket;

/// cty.dat, Jim Reisert AD1C's country file: downloaded on request, never shipped.
const CTY_URL: &str = "https://www.country-files.com/cty/cty.dat";
const LOG_FILE: &str = "js8call_log.adi";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct LogPrefs {
    /// WSJT-X UDP messages (decodes, heartbeats, logged QSOs) to this address.
    pub wsjtx: bool,
    pub wsjtx_addr: String,
    /// N1MM Logger+: each logged QSO's ADIF record to this address.
    pub n1mm: bool,
    pub n1mm_addr: String,
    /// N3FJP's Amateur Contact Log API: each logged QSO to this address.
    pub n3fjp: bool,
    pub n3fjp_addr: String,
}

impl Default for LogPrefs {
    fn default() -> Self {
        Self { wsjtx: false, wsjtx_addr: "127.0.0.1:2237".into(), n1mm: false, n1mm_addr: "127.0.0.1:2333".into(), n3fjp: false, n3fjp_addr: "127.0.0.1:1100".into() }
    }
}

/// One contact.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Qso {
    pub call: String,
    pub grid: String,
    pub name: String,
    pub rst_sent: String,
    pub rst_rcvd: String,
    pub comment: String,
    /// Dial + audio offset (Hz).
    pub freq_hz: f64,
    pub on_utc: f64,
    pub off_utc: f64,
    pub my_call: String,
    pub my_grid: String,
    /// From cty.dat, if loaded.
    pub country: String,
}

/// The amateur band of a frequency, as ADIF names it.
pub(crate) fn band(hz: f64) -> Option<&'static str> {
    const BANDS: [(f64, f64, &str); 12] = [
        (1.8, 2.0, "160m"), (3.5, 4.0, "80m"), (5.06, 5.45, "60m"), (7.0, 7.3, "40m"), (10.1, 10.15, "30m"), (14.0, 14.35, "20m"),
        (18.068, 18.168, "17m"), (21.0, 21.45, "15m"), (24.89, 24.99, "12m"), (28.0, 29.7, "10m"), (50.0, 54.0, "6m"), (144.0, 148.0, "2m"),
    ];
    let mhz = hz / 1e6;
    BANDS.iter().find(|(lo, hi, _)| (*lo..=*hi).contains(&mhz)).map(|b| b.2)
}

/// One ADIF field `<NAME:len>value `, written only when the value is non-empty.
pub(crate) fn field(out: &mut String, name: &str, value: &str) {
    if !value.is_empty() {
        out.push_str(&format!("<{name}:{}>{value} ", value.len()));
    }
}

/// ADIF is ASCII: anything else (and control characters) is dropped.
pub(crate) fn ascii(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).collect()
}

/// The ADIF record of a QSO (JS8 is ADIF's MFSK mode, submode JS8), ending in `<EOR>`.
pub(crate) fn adif(q: &Qso) -> String {
    let (on, off) = (sdr_ch_js8::utc_stamp(q.on_utc), sdr_ch_js8::utc_stamp(q.off_utc));
    let mut r = String::new();
    let a = ascii;
    for (name, value) in [
        ("CALL", a(&q.call.to_uppercase())),
        ("GRIDSQUARE", a(&q.grid.to_uppercase())),
        ("MODE", "MFSK".into()),
        ("SUBMODE", "JS8".into()),
        ("RST_SENT", a(&q.rst_sent)),
        ("RST_RCVD", a(&q.rst_rcvd)),
        ("QSO_DATE", on[..8].into()),
        ("TIME_ON", on[9..].into()),
        ("QSO_DATE_OFF", off[..8].into()),
        ("TIME_OFF", off[9..].into()),
        ("BAND", band(q.freq_hz).unwrap_or("").into()),
        ("FREQ", format!("{:.6}", q.freq_hz / 1e6)),
        ("STATION_CALLSIGN", a(&q.my_call.to_uppercase())),
        ("MY_GRIDSQUARE", a(&q.my_grid.to_uppercase())),
        ("NAME", a(&q.name)),
        ("COMMENT", a(&q.comment)),
        ("COUNTRY", a(&q.country)),
    ] {
        field(&mut r, name, &value);
    }
    r.push_str("<EOR>");
    r
}

/// N3FJP's ADDDIRECT command for a QSO, with the fields JS8Call fills (date `yyyy/MM/dd`, time
/// `H:mm`, band without the `m`, frequency in MHz).
pub(crate) fn n3fjp_command(q: &Qso) -> String {
    let on = sdr_ch_js8::utc_stamp(q.on_utc);
    // Field values cannot hold the command's own brackets.
    let v = |s: &str| s.chars().filter(|c| !matches!(c, '<' | '>') && !c.is_control()).collect::<String>();
    let fields = [
        ("fldDateStr", format!("{}/{}/{}", &on[..4], &on[4..6], &on[6..8])),
        ("fldTimeOnStr", format!("{}:{}", on[9..11].parse::<u32>().unwrap_or(0), &on[11..13])),
        ("fldCall", v(&q.call.to_uppercase())),
        ("fldGridR", v(&q.grid.to_uppercase())),
        ("fldBand", band(q.freq_hz).unwrap_or("").trim_end_matches('m').to_string()),
        ("fldFrequency", format!("{:.6}", q.freq_hz / 1e6)),
        ("fldMode", "JS8".into()),
        ("fldOperator", v(&q.my_call.to_uppercase())),
        ("fldNameR", v(&q.name)),
        ("fldComments", v(&q.comment)),
        ("fldRstS", v(&q.rst_sent)),
        ("fldRstR", v(&q.rst_rcvd)),
    ];
    let body: String = fields.iter().map(|(k, x)| format!("<{k}>{x}</{k}>")).collect();
    format!("<CMD><ADDDIRECT><EXCLUDEDUPES>TRUE</EXCLUDEDUPES><STAYOPEN>FALSE</STAYOPEN>{body}</CMD>")
}

/// Sends a QSO to N3FJP: connects (so a closed log is reported at once), sends the command, and
/// 300 ms later CHECKLOG so the log window shows it, as JS8Call does.
fn n3fjp_send(addr: &str, cmd: String) -> Result<(), String> {
    use std::io::Write;
    use std::net::{TcpStream, ToSocketAddrs};
    let sa = addr.to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no such address")?;
    let mut s = TcpStream::connect_timeout(&sa, std::time::Duration::from_millis(500)).map_err(|e| e.to_string())?;
    s.write_all(format!("{cmd}\r\n").as_bytes()).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        _ = s.write_all(b"<CMD><CHECKLOG></CMD>\r\n\r\n");
    });
    Ok(())
}

/// Appends a record to the log in `store`, starting the file with an ADIF header.
fn append_log(store: &Store, record: &str) -> Result<std::path::PathBuf, String> {
    use std::io::Write;
    let path = store.path(LOG_FILE).ok_or("no folder for the log")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let new = !path.exists();
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(|e| e.to_string())?;
    if new {
        writeln!(f, "JS8 log from RustSDR\n<ADIF_VER:5>3.1.4 <PROGRAMID:7>RustSDR <EOH>").map_err(|e| e.to_string())?;
    }
    writeln!(f, "{record}").map_err(|e| e.to_string())?;
    Ok(path)
}

// ---------------------------------------------------------------- WSJT-X UDP (NetworkMessage)

/// Writes WSJT-X's QDataStream values (big-endian, schema 2).
struct Wsjtx(Vec<u8>);

impl Wsjtx {
    const ID: &str = "RustSDR";

    fn new(kind: u32) -> Self {
        let mut w = Self(Vec::new());
        w.u32(0xADBC_CBDA);
        w.u32(2);
        w.u32(kind);
        w.text(Self::ID);
        w
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend(v.to_be_bytes());
        self
    }
    fn text(&mut self, s: &str) -> &mut Self {
        self.u32(s.len() as u32);
        self.0.extend(s.as_bytes());
        self
    }
    fn flag(&mut self, b: bool) -> &mut Self {
        self.0.push(b as u8);
        self
    }
    /// QTime: milliseconds since midnight.
    fn time(&mut self, utc: f64) -> &mut Self {
        self.u32((utc.rem_euclid(86_400.0) * 1000.0) as u32)
    }
    /// QDateTime in UTC: Julian day, QTime, time spec 1.
    fn date_time(&mut self, utc: f64) -> &mut Self {
        let jd = (utc / 86_400.0).floor() as i64 + 2_440_588;
        self.0.extend(jd.to_be_bytes());
        self.time(utc);
        self.0.push(1);
        self
    }
}

/// Heartbeat (type 0).
pub(crate) fn wsjtx_heartbeat() -> Vec<u8> {
    let mut w = Wsjtx::new(0);
    w.u32(3).text(env!("CARGO_PKG_VERSION")).text("");
    w.0
}

/// Decode (type 2) of a `js8` or `ft8` event: its text, SNR, DT and audio offset. `mode` is
/// WSJT-X's mode letter (`~` FT8, `+` FT4); JS8 sends its name.
pub(crate) fn wsjtx_decode(p: &Value, mode: &str, text: &str) -> Vec<u8> {
    let num = |a: &str, b: &str| p[a].as_f64().or(p[b].as_f64()).unwrap_or(0.0);
    let mut w = Wsjtx::new(2);
    w.flag(true).time(p["utc"].as_f64().unwrap_or(0.0)).u32(num("snr", "snr_db").round() as i32 as u32);
    w.0.extend(num("dt", "dt_s").to_be_bytes());
    w.u32(num("freq_hz", "").max(0.0) as u32).text(mode).text(text).flag(false).flag(false);
    w.0
}

/// WSPRDecode (type 10) of a `wspr` event; `dial` is the receiver's dial frequency in Hz.
pub(crate) fn wsjtx_wspr(p: &Value, dial: f64) -> Vec<u8> {
    let mut w = Wsjtx::new(10);
    w.flag(true).time(p["time"].as_f64().unwrap_or(0.0)).u32(p["snr"].as_f64().unwrap_or(0.0) as i32 as u32);
    w.0.extend(p["dt_s"].as_f64().unwrap_or(0.0).to_be_bytes());
    w.0.extend(((dial + p["freq_hz"].as_f64().unwrap_or(0.0)).max(0.0).round() as u64).to_be_bytes());
    w.u32(p["drift"].as_f64().unwrap_or(0.0).round() as i32 as u32);
    w.text(p["call"].as_str().unwrap_or("")).text(p["grid"].as_str().unwrap_or(""));
    w.u32(p["dbm"].as_i64().unwrap_or(0) as i32 as u32).flag(false);
    w.0
}

/// Status (type 1): the dial frequency and mode, so listeners know the band. Receive only: never
/// transmitting, transmit off.
pub(crate) fn wsjtx_status(dial: f64, mode: &str, call: &str, grid: &str) -> Vec<u8> {
    let mut w = Wsjtx::new(1);
    w.0.extend((dial.max(0.0).round() as u64).to_be_bytes());
    // Mode, DX call, report, Tx mode; Tx enabled, transmitting, decoding; Rx DF, Tx DF.
    w.text(mode).text("").text("").text(mode).flag(false).flag(false).flag(true).u32(0).u32(0);
    // DE call and grid, DX grid; Tx watchdog, sub-mode, fast mode, special operation (none).
    w.text(call).text(grid).text("").flag(false).text("").flag(false);
    w.0.push(0);
    // Frequency tolerance (none), T/R period, configuration name, Tx message.
    let period = match mode {
        "FT4" => 7,
        "WSPR" => 120,
        _ => 15,
    };
    w.u32(u32::MAX).u32(period).text("").text("");
    w.0
}

/// QSO Logged (type 5).
pub(crate) fn wsjtx_logged(q: &Qso) -> Vec<u8> {
    let mut w = Wsjtx::new(5);
    w.date_time(q.off_utc).text(&q.call).text(&q.grid);
    w.0.extend((q.freq_hz as u64).to_be_bytes());
    w.text("JS8").text(&q.rst_sent).text(&q.rst_rcvd).text("").text(&q.comment).text(&q.name);
    w.date_time(q.on_utc).text("").text(&q.my_call).text(&q.my_grid).text("").text("").text("");
    w.0
}

/// Logged ADIF (type 12).
pub(crate) fn wsjtx_adif(record: &str) -> Vec<u8> {
    let mut w = Wsjtx::new(12);
    w.text(&format!("<ADIF_VER:5>3.1.4 <PROGRAMID:7>RustSDR <EOH>\n{record}"));
    w.0
}

// ---------------------------------------------------------------- cty.dat (DXCC entities)

/// One country of cty.dat.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Country {
    pub name: String,
    pub prefix: String,
    pub continent: String,
    /// The entity's default CQ and ITU zones (0 if cty.dat left them blank). Per-callsign zone
    /// overrides in `()[]` are not read.
    pub cq_zone: u16,
    pub itu_zone: u16,
}

/// cty.dat: exact callsigns (`=` entries) and prefixes, each to an index into `countries`.
#[derive(Default)]
pub(crate) struct Cty {
    countries: Vec<Country>,
    exact: std::collections::HashMap<String, usize>,
    prefixes: std::collections::HashMap<String, usize>,
}

impl Cty {
    /// Parses cty.dat: a header line `Name: CQ: ITU: Cont: Lat: Lon: TZ: Prefix:` per country,
    /// then its prefixes and calls, comma-separated, ending in `;`. Overrides in `()[]<>{}~~`
    /// are ignored.
    pub(crate) fn parse(text: &str) -> Self {
        let mut cty = Self::default();
        let mut rest = text;
        while let Some(end) = rest.find(';') {
            let (record, tail) = rest.split_at(end);
            rest = &tail[1..];
            let mut parts = record.splitn(9, ':');
            let head: Vec<&str> = parts.by_ref().take(8).map(str::trim).collect();
            let Some(list) = parts.next() else { continue };
            if head.len() < 8 || head[0].is_empty() {
                continue;
            }
            let k = cty.countries.len();
            let prefix = head[7].trim_start_matches('*').to_string();
            cty.countries.push(Country { name: head[0].to_string(), prefix: prefix.clone(), continent: head[3].to_string(), cq_zone: head[1].parse().unwrap_or(0), itu_zone: head[2].parse().unwrap_or(0) });
            cty.prefixes.entry(prefix).or_insert(k);
            for item in list.split(',').map(str::trim).filter(|i| !i.is_empty()) {
                let bare: String = item.chars().take_while(|c| !"([<{~".contains(*c)).collect();
                match bare.strip_prefix('=') {
                    Some(call) => cty.exact.insert(call.to_uppercase(), k),
                    None => cty.prefixes.insert(bare.to_uppercase(), k),
                };
            }
        }
        cty
    }

    pub(crate) fn len(&self) -> usize {
        self.countries.len()
    }

    /// The country of a callsign: an exact entry, else the longest matching prefix.
    pub(crate) fn lookup(&self, call: &str) -> Option<&Country> {
        let call = call.trim().to_uppercase();
        if let Some(k) = self.exact.get(&call) {
            return self.countries.get(*k);
        }
        // `VK2/K1ABC` is in VK; `K1ABC/MM`, `/P` and `/4` keep K1ABC's country.
        let suffix = |s: &str| matches!(s, "P" | "M" | "MM" | "AM" | "QRP" | "A" | "R") || s.chars().all(|c| c.is_ascii_digit());
        let base = match call.split_once('/') {
            Some((a, b)) if a.len() <= b.len() || suffix(b) => a,
            Some((_, b)) => b,
            None => &call,
        };
        (1..=base.len()).rev().find_map(|n| self.prefixes.get(base.get(..n)?)).and_then(|k| self.countries.get(*k))
    }
}

/// The logbook's state: the form, cty.dat and the UDP socket.
#[derive(Default)]
pub(crate) struct Js8Log {
    pub form: Qso,
    pub cty: Option<Cty>,
    pub cty_dl: Option<Download>,
    pub cty_tried: bool,
    udp: Option<UdpSocket>,
    heartbeat: f64,
    /// The dial and mode last sent in a Status.
    status: (u64, String),
}

impl App {
    /// Where the log goes: next to the inbox (tests: their own folder).
    fn js8_log_store(&self) -> Option<Store> {
        self.js8.file.clone().map(|f| f.0).or_else(|| self.audio_enabled.then(Store::user))
    }

    fn udp_send(&mut self, to: &str, bytes: &[u8]) {
        if self.js8log.udp.is_none() {
            self.js8log.udp = UdpSocket::bind(("0.0.0.0", 0)).ok();
        }
        if let Some(u) = &self.js8log.udp {
            // Another program not listening is not an error worth a message.
            _ = u.send_to(bytes, to);
        }
    }

    /// A `js8` event: to WSJT-X listeners as a Decode.
    pub(crate) fn js8_log_heard(&mut self, p: &Value, text: &str) {
        self.wsjtx_send("JS8", &wsjtx_decode(p, "JS8", text));
    }

    /// An `ft8` or `wspr` event: to WSJT-X listeners as a Decode or a WSPRDecode.
    pub(crate) fn wsjtx_heard(&mut self, kind: &str, p: &Value) {
        if !self.prefs.js8log.wsjtx {
            return;
        }
        let msg = if kind == "wspr" {
            wsjtx_wspr(p, self.decoder_dial().unwrap_or(0.0))
        } else {
            let ft4 = p["mode"].as_str() == Some("FT4");
            wsjtx_decode(p, if ft4 { "+" } else { "~" }, p["text"].as_str().unwrap_or(""))
        };
        let mode = match kind {
            "wspr" => "WSPR",
            _ => p["mode"].as_str().unwrap_or("FT8"),
        };
        self.wsjtx_send(mode, &msg);
    }

    /// Sends one message to WSJT-X listeners, after a heartbeat every 15 s and a Status whenever the
    /// dial or mode changed (and with each heartbeat).
    fn wsjtx_send(&mut self, mode: &str, msg: &[u8]) {
        let l = self.prefs.js8log.clone();
        if !l.wsjtx {
            return;
        }
        let now = super::decoders::unix_now();
        let beat = now - self.js8log.heartbeat >= 15.0;
        if beat {
            self.js8log.heartbeat = now;
            self.udp_send(&l.wsjtx_addr, &wsjtx_heartbeat());
        }
        let dial = self.decoder_dial().unwrap_or(0.0);
        let now_status = (dial.max(0.0).round() as u64, mode.to_string());
        if beat || self.js8log.status != now_status {
            let (call, grid) = (self.prefs.tx.call.trim().to_uppercase(), self.prefs.tx.grid.trim().to_uppercase());
            self.udp_send(&l.wsjtx_addr, &wsjtx_status(dial, mode, &call, &grid));
            self.js8log.status = now_status;
        }
        self.udp_send(&l.wsjtx_addr, msg);
    }

    /// Writes the form's QSO to the log and tells the other programs.
    fn js8_log_qso(&mut self) {
        let mut q = self.js8log.form.clone();
        q.call = q.call.trim().to_uppercase();
        if q.call.is_empty() {
            return;
        }
        q.off_utc = super::decoders::unix_now();
        if q.on_utc == 0.0 {
            q.on_utc = q.off_utc;
        }
        (q.my_call, q.my_grid) = (self.prefs.tx.call.trim().to_uppercase(), self.prefs.tx.grid.trim().to_uppercase());
        if let Some(c) = self.js8log.cty.as_ref().and_then(|c| c.lookup(&q.call)) {
            q.country = c.name.clone();
        }
        let record = adif(&q);
        let Some(store) = self.js8_log_store() else { return };
        match append_log(&store, &record) {
            Ok(path) => self.toast(format!("Logged {} in {}", q.call, path.display()), false),
            Err(e) => return self.error(format!("Could not write the JS8 log: {e}")),
        }
        let l = self.prefs.js8log.clone();
        if l.wsjtx {
            self.udp_send(&l.wsjtx_addr, &wsjtx_logged(&q));
            self.udp_send(&l.wsjtx_addr, &wsjtx_adif(&record));
        }
        if l.n1mm {
            self.udp_send(&l.n1mm_addr, record.as_bytes());
        }
        if l.n3fjp
            && let Err(e) = n3fjp_send(&l.n3fjp_addr, n3fjp_command(&q))
        {
            self.error(format!("Could not send the QSO to N3FJP at {}: {e}", l.n3fjp_addr));
        }
        self.js8log.form = Qso::default();
    }

    /// Loads cty.dat from the config folder, once.
    fn js8_cty(&mut self) {
        if let Some(dl) = &self.js8log.cty_dl {
            match dl.check() {
                Got::Waiting => return,
                Got::Done(Ok(bytes)) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let cty = Cty::parse(&text);
                    if cty.len() < 100 {
                        self.error("The downloaded cty.dat has no countries in it".to_string());
                    } else {
                        if let Some(s) = self.js8_log_store() {
                            _ = s.write("cty.dat", &text, false);
                        }
                        self.js8log.cty = Some(cty);
                    }
                }
                Got::Done(Err(e)) => self.error(format!("Could not download cty.dat: {e}")),
                Got::Gone => {}
            }
            self.js8log.cty_dl = None;
        }
        if !std::mem::replace(&mut self.js8log.cty_tried, true)
            && let Some(text) = self.js8_log_store().and_then(|s| s.read("cty.dat"))
        {
            self.js8log.cty = Some(Cty::parse(&text));
        }
    }

    /// The "Log QSO" section of the JS8 window.
    pub(crate) fn js8_log_ui(&mut self, ui: &mut egui::Ui) {
        self.js8_cty();
        // The picked station fills the form.
        if let Some(t) = &self.tx.to
            && self.js8log.form.call.is_empty()
        {
            let band = self.decoder_dial().map_or(0, |d| (d / 1e3).round() as u64);
            let grid = self.js8.activity.get(&band).and_then(|m| m.get(&t.call)).map(|h| h.grid.clone()).unwrap_or_default();
            let f = &mut self.js8log.form;
            (f.call, f.grid, f.rst_rcvd, f.on_utc) = (t.call.clone(), grid, sdr_ch_js8::js8::message::format_snr(t.snr), t.utc);
        }
        let freq = self.decoder_dial().unwrap_or(0.0) + self.prefs.tx.offset_hz;
        let mut log = false;
        let mut fetch = false;
        egui::CollapsingHeader::new(RichText::new("Log QSO").strong()).id_salt("js8_log").show(ui, |ui| {
            let f = &mut self.js8log.form;
            f.freq_hz = freq;
            egui::Grid::new("js8_log_form").num_columns(4).spacing([8.0, 4.0]).show(ui, |ui| {
                ui.label("Call");
                ui.add(egui::TextEdit::singleline(&mut f.call).desired_width(100.0));
                ui.label("Grid");
                ui.add(egui::TextEdit::singleline(&mut f.grid).desired_width(70.0));
                ui.end_row();
                ui.label("Sent");
                ui.add(egui::TextEdit::singleline(&mut f.rst_sent).desired_width(100.0).hint_text("-10"));
                ui.label("Received");
                ui.add(egui::TextEdit::singleline(&mut f.rst_rcvd).desired_width(70.0));
                ui.end_row();
                ui.label("Name");
                ui.add(egui::TextEdit::singleline(&mut f.name).desired_width(100.0));
                ui.label("Comment");
                ui.add(egui::TextEdit::singleline(&mut f.comment).desired_width(160.0));
                ui.end_row();
            });
            let country = self.js8log.cty.as_ref().and_then(|c| c.lookup(&f.call)).map(|c| {
                let zone = |label: &str, n: u16| if n > 0 { format!(", {label} {n}") } else { String::new() };
                format!("{} ({}, {}{}{})", c.name, c.prefix, c.continent, zone("CQ", c.cq_zone), zone("ITU", c.itu_zone))
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} · {}", fmt_hz(freq), band(freq).unwrap_or("out of band"))).small());
                match (&country, &self.js8log.cty) {
                    (Some(c), _) => {
                        ui.label(RichText::new(c).small());
                    }
                    (None, Some(_)) => {}
                    (None, None) => {
                        let busy = self.js8log.cty_dl.is_some();
                        if ui.add_enabled(!busy, egui::Button::new("Download country list").small()).on_hover_text(format!("cty.dat by AD1C (country-files.com), to show the country (DXCC entity) of a callsign. Downloaded from {CTY_URL} only when you click; kept in the settings folder.")).clicked() {
                            fetch = true;
                        }
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(!f.call.trim().is_empty(), egui::Button::new("Log QSO")).on_hover_text(format!("Add to {LOG_FILE} (ADIF) in the settings folder; also sent to WSJT-X and N1MM listeners if switched on (Settings › Network)")).clicked() {
                    log = true;
                }
                if ui.small_button("Clear").clicked() {
                    *f = Qso::default();
                }
                if let Some(path) = self.js8.file.clone().map(|f| f.0).or_else(|| self.audio_enabled.then(Store::user)).and_then(|s| s.path(LOG_FILE))
                    && let Some(dir) = path.parent()
                    && ui.small_button("Open log folder").clicked()
                {
                    crate::ui::channel_lists::reveal(dir);
                }
            });
        });
        if fetch {
            self.js8log.cty_dl = Some(crate::platform::download(&self.ctx, CTY_URL));
        }
        if log {
            self.js8_log_qso();
        }
    }

    /// Settings › Network: the WSJT-X and N1MM outputs.
    pub(crate) fn js8_log_settings(&mut self, ui: &mut egui::Ui) {
        if !theme::fold(ui, "Logging programs", "Send decodes and the QSOs you log to other programs") {
            return;
        }
        let l = &mut self.prefs.js8log;
        ui.horizontal(|ui| {
            ui.checkbox(&mut l.wsjtx, "WSJT-X UDP messages to").on_hover_text("For programs that listen to WSJT-X (GridTracker, JTAlert, loggers): every FT8, FT4, WSPR and JS8 decode, the dial frequency and mode, a heartbeat every 15 s, and each JS8 QSO you log.");
            ui.add(egui::TextEdit::singleline(&mut l.wsjtx_addr).desired_width(150.0));
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut l.n1mm, "N1MM Logger+ ADIF broadcast to").on_hover_text("Each QSO you log, as its ADIF record by UDP (N1MM's port is 2333).");
            ui.add(egui::TextEdit::singleline(&mut l.n1mm_addr).desired_width(150.0));
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut l.n3fjp, "N3FJP log (TCP API) at").on_hover_text("Each QSO you log goes into N3FJP's Amateur Contact Log through its API (turn the API on in N3FJP; its port is 1100), as JS8Call sends it.");
            ui.add(egui::TextEdit::singleline(&mut l.n3fjp_addr).desired_width(150.0));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn qso() -> Qso {
        Qso {
            call: "w9xyz".into(),
            grid: "EM12".into(),
            rst_sent: "-10".into(),
            rst_rcvd: "+02".into(),
            comment: "FB Ø".into(),
            freq_hz: 7_079_500.0,
            on_utc: 1_700_000_040.0,
            off_utc: 1_700_000_400.0,
            my_call: "OZ7TST".into(),
            my_grid: "JO65".into(),
            ..Default::default()
        }
    }

    #[test]
    fn adif_record() {
        let r = adif(&qso());
        assert!(r.starts_with("<CALL:5>W9XYZ <GRIDSQUARE:4>EM12 <MODE:4>MFSK <SUBMODE:3>JS8 <RST_SENT:3>-10 <RST_RCVD:3>+02 "), "{r}");
        for f in ["<QSO_DATE:8>20231114 ", "<TIME_ON:6>221400 ", "<TIME_OFF:6>222000 ", "<BAND:3>40m ", "<FREQ:8>7.079500 ", "<STATION_CALLSIGN:6>OZ7TST ", "<COMMENT:3>FB  "] {
            assert!(r.contains(f), "{f} in {r}");
        }
        assert!(r.ends_with("<EOR>") && !r.contains("NAME"));
        assert_eq!((band(14_078_000.0), band(9_000_000.0)), (Some("20m"), None));
        // Appended to a file that starts with a header.
        let dir = std::env::temp_dir().join(format!("rustsdr-js8-adif-{}", std::process::id()));
        let store = Store::at(dir.clone());
        append_log(&store, &r).unwrap();
        append_log(&store, &r).unwrap();
        let text = std::fs::read_to_string(dir.join(LOG_FILE)).unwrap();
        assert_eq!((text.matches("<EOH>").count(), text.matches("<EOR>").count()), (1, 2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wsjtx_messages() {
        let hb = wsjtx_heartbeat();
        assert_eq!(&hb[..12], &[0xAD, 0xBC, 0xCB, 0xDA, 0, 0, 0, 2, 0, 0, 0, 0]);
        assert_eq!(&hb[12..23], b"\0\0\0\x07RustSDR");
        let p = serde_json::json!({ "utc": 1_700_000_040.0 + 0.5, "snr": -12, "dt": 0.25, "freq_hz": 1210.0 });
        let d = wsjtx_decode(&p, "JS8", "W9XYZ: K1ABC SNR?");
        let body = &d[23..];
        assert_eq!(body[0], 1, "new");
        assert_eq!(u32::from_be_bytes(body[1..5].try_into().unwrap()), (22 * 3600 + 14 * 60) * 1000 + 500);
        assert_eq!(i32::from_be_bytes(body[5..9].try_into().unwrap()), -12);
        assert_eq!(f64::from_be_bytes(body[9..17].try_into().unwrap()), 0.25);
        assert_eq!(u32::from_be_bytes(body[17..21].try_into().unwrap()), 1210);
        assert_eq!(&body[21..28], b"\0\0\0\x03JS8");
        assert!(d.ends_with(b"\0\0\0\x11W9XYZ: K1ABC SNR?\0\0"));
        let l = wsjtx_logged(&qso());
        assert_eq!(u32::from_be_bytes(l[8..12].try_into().unwrap()), 5);
        // QDateTime: Julian day 2460263 is 14 November 2023.
        assert_eq!(i64::from_be_bytes(l[23..31].try_into().unwrap()), 2_460_263);
        assert_eq!(l[35], 1, "UTC");
        assert!(String::from_utf8_lossy(&wsjtx_adif("<CALL:5>W9XYZ <EOR>")).contains("<EOH>\n<CALL:5>W9XYZ <EOR>"));
    }

    #[test]
    fn wsjtx_ft8_wspr_and_status() {
        let be32 = |b: &[u8], at: usize| u32::from_be_bytes(b[at..at + 4].try_into().unwrap());
        // FT8 fields are named snr_db and dt_s; FT8's mode letter is "~".
        let p = serde_json::json!({ "utc": 0.0, "snr_db": -7.4, "dt_s": 0.1, "freq_hz": 1500.0, "mode": "FT8", "text": "CQ K1ABC FN42" });
        let d = wsjtx_decode(&p, "~", "CQ K1ABC FN42");
        assert_eq!(be32(&d, 8), 2);
        assert_eq!(be32(&d, 28) as i32, -7);
        assert_eq!(f64::from_be_bytes(d[32..40].try_into().unwrap()), 0.1);
        assert_eq!(be32(&d, 40), 1500);
        assert_eq!(&d[44..49], b"\0\0\0\x01~");
        // WSPR: the RF frequency is the dial plus the audio offset.
        let p = serde_json::json!({ "call": "K1ABC", "grid": "FN42", "dbm": 37, "snr": -21.0, "freq_hz": 1496.4, "drift": -1.0, "dt_s": 0.5, "time": 120.0 });
        let w = wsjtx_wspr(&p, 14_095_600.0);
        assert_eq!(be32(&w, 8), 10);
        assert_eq!(w[23], 1, "new");
        assert_eq!(be32(&w, 24), 120_000, "slot start in ms after midnight");
        assert_eq!(be32(&w, 28) as i32, -21);
        assert_eq!(u64::from_be_bytes(w[40..48].try_into().unwrap()), 14_097_096);
        assert_eq!(be32(&w, 48) as i32, -1);
        assert!(w.ends_with(b"\0\0\0\x05K1ABC\0\0\0\x04FN42\0\0\0\x25\0"));
        // Status: dial, then the mode; never transmitting.
        let s = wsjtx_status(14_074_000.0, "FT8", "W1AW", "FN31");
        assert_eq!(be32(&s, 8), 1);
        assert_eq!(u64::from_be_bytes(s[23..31].try_into().unwrap()), 14_074_000);
        assert_eq!(&s[31..38], b"\0\0\0\x03FT8");
        // Mode, DX call, report, Tx mode, then Tx enabled, transmitting, decoding.
        let flags = 31 + 7 + 4 + 4 + 7;
        assert_eq!(&s[flags..flags + 3], &[0, 0, 1]);
        assert!(s.ends_with(&[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 15, 0, 0, 0, 0, 0, 0, 0, 0]));
    }

    #[test]
    fn n3fjp_record_and_send() {
        let c = n3fjp_command(&Qso { name: "Jo <b>".into(), ..qso() });
        assert_eq!(
            c,
            "<CMD><ADDDIRECT><EXCLUDEDUPES>TRUE</EXCLUDEDUPES><STAYOPEN>FALSE</STAYOPEN><fldDateStr>2023/11/14</fldDateStr><fldTimeOnStr>22:14</fldTimeOnStr>\
             <fldCall>W9XYZ</fldCall><fldGridR>EM12</fldGridR><fldBand>40</fldBand><fldFrequency>7.079500</fldFrequency><fldMode>JS8</fldMode>\
             <fldOperator>OZ7TST</fldOperator><fldNameR>Jo b</fldNameR><fldComments>FB Ø</fldComments><fldRstS>-10</fldRstS><fldRstR>+02</fldRstR></CMD>"
        );
        // An early hour has no leading zero.
        assert!(n3fjp_command(&Qso { on_utc: 1_700_000_040.0 - 21.0 * 3600.0, ..qso() }).contains("<fldTimeOnStr>1:14</fldTimeOnStr>"));
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let mut got = String::new();
            std::io::Read::read_to_string(&mut l.accept().unwrap().0, &mut got).unwrap();
            got
        });
        n3fjp_send(&addr, c.clone()).unwrap();
        assert_eq!(server.join().unwrap(), format!("{c}\r\n<CMD><CHECKLOG></CMD>\r\n\r\n"));
        assert!(n3fjp_send("127.0.0.1:1", c).is_err());
    }

    #[test]
    fn cty_lookup() {
        let text = "Denmark:                  14:  18:  EU:   56.00:   -10.00:    -1.0:  OZ:\n    5P,5Q,OU,OV,OZ,=OZ7TST/MM;\nUnited States:            05:  08:  NA:   37.53:    91.67:     5.0:  K:\n    AA,K,N,W,KH6ABC(31)[61];\nHawaii:                   31:  61:  OC:   21.12:   157.48:    10.0:  KH6:\n    AH6,KH6,KH7,WH6;\nAustralia: 30: 59: OC: -23.70: -132.33: -10.0: VK:\n    AX,VK;\n";
        let text = format!("{text}England:                  14:  27:  EU:   52.00:    -1.00:     0.0:  G:\n    G,M,2E;\n");
        let cty = Cty::parse(&text);
        assert_eq!(cty.len(), 5);
        let name = |c: &str| cty.lookup(c).map(|c| c.name.clone());
        assert_eq!(name("oz7xyz").as_deref(), Some("Denmark"));
        assert_eq!(name("KH6XX").as_deref(), Some("Hawaii"), "longest prefix wins");
        assert_eq!(name("KH6ABC").as_deref(), Some("United States"), "an override in () is ignored");
        assert_eq!(name("W9XYZ/P").as_deref(), Some("United States"));
        assert_eq!(name("VK2/K1ABC").as_deref(), Some("Australia"));
        assert_eq!(name("OZ7TST/MM").as_deref(), Some("Denmark"), "exact entry");
        assert_eq!(name("ZZ1ZZ"), None);
        // DXCC entity with its CQ and ITU zones, for a US W-call and a UK G-call.
        let zones = |c: &str| cty.lookup(c).map(|c| (c.name.as_str().to_owned(), c.cq_zone, c.itu_zone));
        assert_eq!(zones("W9XYZ"), Some(("United States".into(), 5, 8)));
        assert_eq!(zones("G3ABC"), Some(("England".into(), 14, 27)));
        assert!(Cty::parse("garbage without fields;").len() == 0);
    }
}
