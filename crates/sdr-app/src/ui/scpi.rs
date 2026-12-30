//! Bench instruments over SCPI (LXI raw socket, TCP port 5025): type commands and read replies,
//! plus two helpers for this app: set a signal generator to the receiver's frequency and a level,
//! and read a spectrum analyser's marker. Desktop only. Nothing connects until a button is clicked.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::Receiver;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(3);
const LOG_MAX: usize = 500;

/// One connection to an instrument: newline-terminated commands, one reply line per query.
pub(crate) struct Client(BufReader<TcpStream>);

impl Client {
    /// `addr` is host or host:port; the port defaults to 5025 (LXI raw SCPI).
    pub(crate) fn connect(addr: &str, timeout: Duration) -> Result<Self, String> {
        let addr = addr.trim();
        let full = if addr.contains(':') { addr.to_string() } else { format!("{addr}:5025") };
        let sa = full
            .to_socket_addrs()
            .map_err(|e| format!("{full}: {e}"))?
            .next()
            .ok_or_else(|| format!("{full}: no address"))?;
        let s = TcpStream::connect_timeout(&sa, timeout).map_err(|e| format!("cannot connect to {full}: {e}"))?;
        s.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        s.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        Ok(Self(BufReader::new(s)))
    }

    pub(crate) fn send(&mut self, cmd: &str) -> Result<(), String> {
        self.0.get_mut().write_all(format!("{}\n", cmd.trim()).as_bytes()).map_err(|e| format!("send failed: {e}"))
    }

    /// Sends a query and waits (up to the timeout) for its reply line.
    pub(crate) fn query(&mut self, cmd: &str) -> Result<String, String> {
        self.send(cmd)?;
        let mut line = String::new();
        match self.0.read_line(&mut line) {
            Ok(0) => Err("the instrument closed the connection".into()),
            Ok(_) => Ok(line.trim_end().to_string()),
            Err(e) => Err(format!("no reply ({e})")),
        }
    }
}

/// Runs `cmds` in order on one connection; a command with `?` is a query. Returns the log lines.
pub(crate) fn run(addr: &str, cmds: &[String]) -> Vec<String> {
    let mut log = Vec::new();
    let mut c = match Client::connect(addr, TIMEOUT) {
        Ok(c) => c,
        Err(e) => return vec![format!("! {e}")],
    };
    for cmd in cmds.iter().map(|c| c.trim()).filter(|c| !c.is_empty()) {
        log.push(format!("> {cmd}"));
        let r = if cmd.contains('?') { c.query(cmd).map(|r| format!("< {r}")) } else { c.send(cmd).map(|_| String::new()) };
        match r {
            Ok(s) if s.is_empty() => {}
            Ok(s) => log.push(s),
            Err(e) => {
                log.push(format!("! {e}"));
                break;
            }
        }
    }
    log
}

pub(crate) struct Scpi {
    pub(crate) show: bool,
    pub(crate) addr: String,
    cmd: String,
    level_dbm: f64,
    log: Vec<String>,
    pub(crate) pending: Option<Receiver<Vec<String>>>,
}

impl Default for Scpi {
    fn default() -> Self {
        Self { show: false, addr: String::new(), cmd: "*IDN?".into(), level_dbm: -60.0, log: Vec::new(), pending: None }
    }
}

impl App {
    /// Types the instrument's address as the panel would (for UI tests).
    #[doc(hidden)]
    pub fn set_scpi_address(&mut self, addr: &str) {
        self.scpi.addr = addr.into();
    }

    pub(crate) fn scpi_window(&mut self, ctx: &egui::Context) {
        let s = &mut self.scpi;
        if let Some(lines) = s.pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            s.log.extend(lines);
            let over = s.log.len().saturating_sub(LOG_MAX);
            s.log.drain(..over);
            s.pending = None;
        }
        if !s.show {
            return;
        }
        let mut open = true;
        self.managed_window(ctx, "scpi", "🔌  Bench instruments (SCPI)", &mut open, [640.0, 460.0], |app, ui| app.scpi_body(ui));
        self.scpi.show = open;
    }

    fn scpi_run(&mut self, cmds: Vec<String>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (addr, ctx) = (self.scpi.addr.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            _ = tx.send(run(&addr, &cmds));
            ctx.request_repaint();
        });
        self.scpi.pending = Some(rx);
    }

    fn scpi_body(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Control a bench instrument (signal generator, spectrum analyser, power meter) that speaks SCPI over the network (LXI, TCP port 5025). Each click opens a connection, sends, reads any replies and closes it.").small().color(theme::TEXT_DIM));
        let busy = self.scpi.pending.is_some();
        let ready = !busy && !self.scpi.addr.trim().is_empty();
        ui.horizontal(|ui| {
            ui.label("Instrument");
            ui.add(egui::TextEdit::singleline(&mut self.scpi.addr).hint_text("192.168.1.50 or host:5025").desired_width(200.0))
                .on_hover_text("Its IP address or name; add :port if it is not 5025");
            if busy {
                ui.spinner();
            }
        });
        theme::section(ui, "Command");
        let mut go = false;
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.scpi.cmd).hint_text("*IDN?").desired_width(300.0))
                .on_hover_text("A command with ? waits for the instrument's reply; others are sent without waiting. Enter sends.");
            go |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            go |= ui.add_enabled(ready, egui::Button::new("Send")).on_disabled_hover_text("Type the instrument's address first").clicked();
        });
        if go && ready {
            self.scpi_run(vec![self.scpi.cmd.clone()]);
        }
        theme::section(ui, "Helpers");
        let hz = self.rig.center_hz + self.selected_channel().map_or(0.0, |c| c.offset_hz);
        ui.horizontal(|ui| {
            ui.label("Level");
            ui.add(egui::DragValue::new(&mut self.scpi.level_dbm).range(-140.0..=20.0).suffix(" dBm"));
            if ui
                .add_enabled(ready, egui::Button::new(format!("Signal generator to {}", crate::app::fmt_hz(hz))))
                .on_hover_text("Sends FREQ and POW: the generator's frequency becomes the selected receiver's and its level the one set here. Its RF output is left as it is: switch it on at the generator.")
                .clicked()
            {
                self.scpi_run(vec![format!("FREQ {hz:.0}"), format!("POW {:.1}", self.scpi.level_dbm)]);
            }
        });
        if ui
            .add_enabled(ready, egui::Button::new("Read the spectrum analyser's marker"))
            .on_hover_text("Asks for marker 1's frequency and level (CALC:MARK:X? and CALC:MARK:Y?)")
            .clicked()
        {
            self.scpi_run(vec!["CALC:MARK:X?".into(), "CALC:MARK:Y?".into()]);
        }
        ui.horizontal(|ui| {
            theme::section(ui, "Replies");
            if ui.small_button("Clear").clicked() {
                self.scpi.log.clear();
            }
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            for l in &self.scpi.log {
                let col = if l.starts_with('!') { theme::BAD } else if l.starts_with('<') { theme::GOOD } else { theme::TEXT_DIM };
                ui.label(RichText::new(l).monospace().color(col));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A fake instrument: answers *IDN? and FREQ?, remembers FREQ, ignores other commands.
    fn fake() -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut w = s.try_clone().unwrap();
                let mut freq = "0".to_string();
                for line in BufReader::new(s).lines().map_while(Result::ok) {
                    let reply = match line.as_str() {
                        "*IDN?" => Some("FAKE,GEN,1,0.1".to_string()),
                        "FREQ?" => Some(freq.clone()),
                        "SLOW?" => None,
                        l if l.starts_with("FREQ ") => {
                            freq = l[5..].to_string();
                            None
                        }
                        _ => None,
                    };
                    if let Some(r) = reply {
                        w.write_all(format!("{r}\n").as_bytes()).unwrap();
                    }
                }
            }
        });
        addr
    }

    #[test]
    fn commands_and_queries_on_one_connection() {
        let addr = fake();
        let log = run(&addr, &["*IDN?".into(), "FREQ 145500000".into(), "FREQ?".into()]);
        assert_eq!(log, ["> *IDN?", "< FAKE,GEN,1,0.1", "> FREQ 145500000", "> FREQ?", "< 145500000"]);
    }

    #[test]
    fn a_query_without_reply_times_out_and_stops() {
        let addr = fake();
        let mut c = Client::connect(&addr, Duration::from_millis(200)).unwrap();
        assert!(c.query("SLOW?").unwrap_err().starts_with("no reply"));
    }

    #[test]
    fn nothing_listening_is_an_error() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        drop(l);
        assert!(run(&addr, &["*IDN?".into()])[0].starts_with("! cannot connect"));
    }
}
