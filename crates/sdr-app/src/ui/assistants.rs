//! Settings › Assistants (MCP): an MCP endpoint on this computer that lets AI assistants use the
//! tab in front, and one-click setup in Claude Desktop, Claude Code, Cursor and VS Code. Desktop
//! only. Tools run on the UI thread (as closures sent from the HTTP thread), so they act exactly as
//! the buttons do.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use sdr_core::{Command, Event};
use sdr_mcp::{Host, Live, Mcp, install, net};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct McpPrefs {
    pub enabled: bool,
    pub port: u16,
    /// Listen on every interface, not only 127.0.0.1.
    pub allow_lan: bool,
    pub allow_transmit: bool,
}

impl Default for McpPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            port: sdr_mcp::DEFAULT_PORT,
            allow_lan: false,
            allow_transmit: false,
        }
    }
}

type Job = Box<dyn FnOnce(&mut App) + Send>;

pub(crate) struct McpServer {
    pub(crate) _http: net::HttpServer,
    jobs: Receiver<Job>,
    live: Arc<Mutex<Live>>,
    /// Which tab `live` describes.
    tab: usize,
}

/// The app as seen by the tools: every call runs on the UI thread.
struct AppHost {
    jobs: Sender<Job>,
    live: Arc<Mutex<Live>>,
    ctx: egui::Context,
}

impl AppHost {
    fn on_ui<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut App) -> R + Send + 'static,
    ) -> Result<R, String> {
        let (tx, rx) = channel();
        self.jobs
            .send(Box::new(move |app| _ = tx.send(f(app))))
            .map_err(|_| "RustSDR is closing")?;
        self.ctx.request_repaint();
        // shortcut: a minimized window may not run frames on some systems, so calls time out; move tool calls off the UI thread if that bites.
        rx.recv_timeout(Duration::from_secs(10))
            .map_err(|_| "the RustSDR window did not respond (is it minimized?)".into())
    }
}

impl Host for AppHost {
    fn send(&self, cmd: Command) -> Result<(), String> {
        self.on_ui(move |app| app.rig.engine.send(cmd))
    }

    fn live(&self) -> Arc<Mutex<Live>> {
        self.live.clone()
    }

    fn run_job(&self, job: Box<dyn sdr_session::RadioJob>) -> Result<(), String> {
        self.on_ui(move |app| app.rig.engine.run_job(job))
    }

    fn decoders(&self) -> Value {
        let mut list: Vec<Value> = super::decoders::DECODERS
            .iter()
            .map(|d| {
                let bands: Vec<Value> = d.bands().iter().enumerate().map(|(i, b)| json!({ "band": i, "label": b.0, "frequency_hz": b.1, "note": b.2 })).collect();
                json!({ "id": d.id, "title": d.title, "what": d.what, "mode": format!("{:?}", d.mode).to_lowercase(), "bands": bands })
            })
            .collect();
        list.push(json!({ "id": "adsb", "title": "ADS-B aircraft", "what": "Planes nearby: position, altitude, speed, callsign. Retunes the radio to 1090 MHz.", "bands": [{ "band": 0, "label": "1090 MHz", "frequency_hz": 1090e6 }] }));
        Value::Array(list)
    }

    fn features(&self) -> &'static [&'static str] {
        &["tabs", "transcript", "transmit", "configurations", "trunk"]
    }

    fn open_device(&self, driver: &str, id: &str) -> Result<(), String> {
        let (driver, id) = (driver.to_string(), id.to_string());
        self.on_ui(move |app| app.open_device(&driver, id))
    }

    fn start_decoder(
        &self,
        id: &str,
        band: Option<usize>,
        frequency_hz: Option<f64>,
        _settings: Value,
    ) -> Result<String, String> {
        let id = id.to_string();
        self.on_ui(move |app| {
            if id == "adsb" {
                app.start_adsb();
                return Ok("ADS-B started on 1090 MHz".into());
            }
            let d = super::decoders::def(&id)
                .ok_or(format!("unknown decoder {id}; see list_decoders"))?;
            if app.rig.selected.is_none() {
                return Err("no receiver yet: open a device first".to_string());
            }
            if let Some(b) = band {
                if b >= d.bands().len() {
                    return Err(format!("{id} has bands 0–{}", d.bands().len() - 1));
                }
                app.rig.dec.band.insert(d.id, b);
            }
            app.start_decoder(d.id);
            if let Some(hz) = frequency_hz {
                app.tune_centred(hz);
            }
            Ok(format!("{} started", d.title))
        })?
    }

    fn stop_decoder(&self, _id: Option<&str>) -> Result<(), String> {
        // The app runs one decoder at a time.
        self.on_ui(|app| app.stop_decoders())
    }

    fn tabs(&self) -> Result<Value, String> {
        self.on_ui(|app| {
            let tabs: Vec<Value> = (0..app.rigs.len())
                .map(|i| {
                    let rig = if i == app.active { Some(&app.rig) } else { app.rigs[i].as_ref() };
                    json!({ "tab": i, "title": rig.map(|r| r.title()), "front": i == app.active, "running": rig.is_some_and(|r| r.running) })
                })
                .collect();
            json!({ "tabs": tabs })
        })
    }

    fn switch_tab(&self, index: usize) -> Result<(), String> {
        self.on_ui(move |app| {
            if index >= app.rigs.len() {
                return Err(format!("there are {} tabs", app.rigs.len()));
            }
            app.switch_to(index);
            Ok(())
        })?
    }

    fn configurations(&self, action: &str, name: &str) -> Result<Value, String> {
        let (action, name) = (action.to_string(), name.to_string());
        self.on_ui(move |app| app.configuration(&action, &name, true))?
    }

    fn transcript(&self, since: f64) -> Result<Value, String> {
        self.on_ui(move |app| json!({ "lines": app.transcripts.since(since) }))
    }

    fn set_transcribing(&self, channel: u32, on: bool) -> Result<(), String> {
        self.on_ui(move |app| {
            if app.rig.stt.is_on(channel) != on {
                app.toggle_transcribe(channel);
            }
            if app.rig.stt.is_on(channel) == on {
                Ok(())
            } else {
                Err(
                    "transcribing needs a speech model: download one in Settings › Transcription"
                        .to_string(),
                )
            }
        })?
    }

    fn follow_trunk(&self, on: Option<bool>) -> Result<Value, String> {
        self.on_ui(move |app| app.follow_trunk(on))?
    }

    fn transmit(&self, args: &Value) -> Result<Value, String> {
        let args = args.clone();
        self.on_ui(move |app| app.mcp_transmit(&args))?
    }
}

impl App {
    /// Starts or stops the endpoint to match the preferences; errors are shown and the switch turned off.
    pub(crate) fn apply_mcp(&mut self) {
        let want = self.prefs.mcp.clone();
        match (&self.mcp, want.enabled) {
            (None, true) => match self.start_mcp(&want) {
                Ok(s) => self.mcp = Some(s),
                Err(e) => {
                    self.prefs.mcp.enabled = false;
                    self.error(format!("Assistant endpoint (MCP): {e}"));
                }
            },
            (Some(_), false) => self.mcp = None,
            _ => {}
        }
    }

    /// The endpoint's token, made once and kept with the other secrets (0600 file).
    fn mcp_token(&mut self) -> Result<String, String> {
        if let Some(t) = self.ai_keys.get(sdr_mcp::TOKEN_KEY) {
            return Ok(t.clone());
        }
        let t = net::random_token()?;
        self.ai_keys.insert(sdr_mcp::TOKEN_KEY.into(), t.clone());
        self.save_secrets()
            .map_err(|e| format!("cannot save the token: {e}"))?;
        Ok(t)
    }

    /// Turns the endpoint on at a free local port with `token`, saving nothing (for tests).
    #[doc(hidden)]
    pub fn start_mcp_for_test(&mut self, token: &str) -> Result<u16, String> {
        self.ai_keys.insert(sdr_mcp::TOKEN_KEY.into(), token.into());
        self.prefs.mcp = McpPrefs {
            enabled: true,
            port: 0,
            ..Default::default()
        };
        let server = self.start_mcp(&self.prefs.mcp.clone())?;
        let port = server._http.addr.port();
        self.mcp = Some(server);
        Ok(port)
    }

    fn start_mcp(&mut self, p: &McpPrefs) -> Result<McpServer, String> {
        let token = self.mcp_token()?;
        let (jobs, rx) = channel();
        let live = Arc::new(Mutex::new(Live::default()));
        let host = AppHost {
            jobs,
            live: live.clone(),
            ctx: self.ctx.clone(),
        };
        let ip = if p.allow_lan {
            std::net::Ipv4Addr::UNSPECIFIED
        } else {
            std::net::Ipv4Addr::LOCALHOST
        };
        let http = net::serve_http(
            Arc::new(Mcp::new(Arc::new(host))),
            (ip, p.port).into(),
            token,
        )?;
        Ok(McpServer {
            _http: http,
            jobs: rx,
            live,
            tab: usize::MAX,
        })
    }

    /// Per frame: describe the tab in front afresh when it changed, and run the assistants' calls.
    pub(crate) fn poll_mcp(&mut self) {
        let Some(m) = &mut self.mcp else { return };
        if m.tab != self.active {
            let mut live = m.live.lock().unwrap();
            live.reset_radio();
            let r = &self.rig;
            let mut seen = vec![
                Event::DeviceCaps {
                    sample_rates: r.sample_rates.clone(),
                    settings: r.dev_settings.clone(),
                    frequency_ranges: r.frequency_ranges.clone(),
                },
                Event::FrequencyChanged { hz: r.center_hz },
                Event::SampleRateChanged { hz: r.rate },
                Event::Running(r.running),
            ];
            seen.extend(r.device.clone().map(Event::DeviceOpened));
            for c in &r.channels {
                seen.push(Event::ChannelAdded {
                    id: c.id,
                    plugin: "radio".into(),
                    offset_hz: c.offset_hz,
                    settings: serde_json::to_value(&c.settings).unwrap_or_default(),
                });
            }
            let decoder = r
                .dec
                .channel
                .zip(r.dec.running)
                .into_iter()
                .chain(r.adsb.map(|id| (id, "adsb")));
            for (id, plugin) in decoder {
                seen.push(Event::ChannelAdded {
                    id,
                    plugin: plugin.into(),
                    offset_hz: 0.0,
                    settings: Value::Null,
                });
            }
            seen.iter().for_each(|e| live.update(e));
            m.tab = self.active;
        }
        let jobs: Vec<Job> = m.jobs.try_iter().collect();
        for job in jobs {
            job(self);
        }
    }

    /// Feeds an event of the tab in front to the assistants' view of it.
    pub(crate) fn mcp_event(&mut self, ev: &Event) {
        if !self.in_background
            && let Some(m) = &self.mcp
        {
            m.live.lock().unwrap().update(ev);
        }
    }

    /// An assistant's transmit request: only when the user allowed it, and through the same
    /// checks (callsign, licence, `sdr_core::tx::check`) as the Transmit box. It only stages the
    /// message there; the user's click on Send transmits it.
    fn mcp_transmit(&mut self, a: &Value) -> Result<Value, String> {
        if !self.prefs.mcp.allow_transmit {
            return Err("The user has not allowed assistants to transmit (RustSDR › Settings › Assistants (MCP) › \"Allow assistants to transmit\").".into());
        }
        if self.tx.busy() {
            return Err("already transmitting".into());
        }
        let message = a["message"].as_str().unwrap_or("").trim().to_string();
        if message.is_empty() {
            return Err("message is empty".into());
        }
        let asked = a["mode"].as_str().unwrap_or("").to_ascii_lowercase();
        let decoder = if asked == "js8" { "js8" } else { "ft8" };
        if self.rig.dec.running != Some(decoder) || !matches!(asked.as_str(), "js8" | "ft8" | "ft4")
        {
            return Err(format!(
                "mode must be js8, ft8 or ft4, and its decoder must be running (start_decoder {decoder}): transmissions go out on its dial frequency"
            ));
        }
        let (dial, mut mode) = self
            .tx_target(decoder)
            .ok_or("no receiver for the decoder")?;
        if asked != "js8" {
            mode = sdr_rig::Mode::Ft(if asked == "ft4" {
                sdr_rig::ft8::Mode::Ft4
            } else {
                sdr_rig::ft8::Mode::Ft8
            });
        }
        // The band check only: staging needs no VOX dial tick, Send still asks for it.
        let band = sdr_rig::transmit::check(&self.operator(), dial, self.prefs.tx.offset_hz, mode.bandwidth())?;
        self.tx.to =
            a["to"]
                .as_str()
                .filter(|_| decoder == "js8")
                .map(|c| super::transmit::Picked {
                    call: c.trim().to_uppercase(),
                    snr: 0,
                    utc: 0.0,
                });
        self.tx.text = message.clone();
        // Transmitting only ever follows the user's own click on Send.
        self.toast("An assistant prepared a message: press Send to transmit", false);
        Ok(
            json!({ "staged": message, "dial_hz": dial, "band": band, "note": "Nothing was sent: the message is staged in RustSDR's transmit box, and the user must press Send there to transmit it" }),
        )
    }

    pub(crate) fn assistant_settings(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .max_height(460.0)
            .show(ui, |ui| self.assistant_body(ui));
    }

    fn assistant_body(&mut self, ui: &mut egui::Ui) {
        let url = install::local_url(self.prefs.mcp.port);
        if theme::fold(ui, "1. Turn it on", "Lets AI assistants use this radio through the Model Context Protocol (MCP): tune, read the spectrum, start decoders and read what they heard. They control the tab in front.") {
        let p = &mut self.prefs.mcp;
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |= ui
                .checkbox(&mut p.enabled, "Let assistants use this radio, port")
                .on_hover_text("Runs an MCP endpoint at http://127.0.0.1:PORT/mcp. Every request needs the token below, which the Add buttons set up for you.")
                .changed();
            ui.add_enabled(!p.enabled, egui::DragValue::new(&mut p.port).range(1024..=65535))
                .on_hover_text(format!("TCP port of the endpoint (default {})", sdr_mcp::DEFAULT_PORT))
                .on_disabled_hover_text("Turn the endpoint off to change the port");
        });
        if ui
            .checkbox(&mut p.allow_transmit, "Allow assistants to transmit")
            .on_hover_text("Off by default. When on, an assistant may prepare JS8/FT8 messages with your callsign in the transmit box, within the bands your licence allows (Settings › Transmit). Nothing goes out until you press Send.")
            .changed()
            && p.allow_transmit
        {
            self.toast("Assistants may now prepare messages with your callsign. They go out only when you press Send.", false);
        }
        let (status, color) = match &self.mcp {
            Some(_) if self.prefs.mcp.allow_lan => (
                format!(
                    "On: {url} and port {} on every network interface",
                    self.prefs.mcp.port
                ),
                theme::WARN,
            ),
            Some(_) => (format!("On: {url} (this computer only)"), theme::GOOD),
            None => ("Off".into(), theme::TEXT_DIM),
        };
        ui.label(RichText::new(status).small().color(color));
        if changed {
            self.apply_mcp();
        }
        }

        if theme::fold(ui, "2. Add RustSDR to an assistant", "Each button sets the assistant up to start the rustsdr program installed with this app, which connects to the endpoint above with the token (it never goes into their settings).") {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Add to Claude Desktop").on_hover_text("Adds RustSDR to Claude Desktop's config file (a backup of it is made first; other servers are kept). Restart Claude Desktop afterwards.").clicked() {
                self.install_result(add_claude_desktop(&url));
            }
            if ui.button("Add to Claude Code").on_hover_text("Runs `claude mcp add` for every project, or copies the command if Claude Code is not installed").clicked() {
                self.install_result(add_claude_code(&url, ui.ctx()));
            }
            if ui.button("Add to Cursor").on_hover_text("Opens Cursor's install dialog for RustSDR").clicked() {
                self.install_result(install::bundled_rustsdr().and_then(|exe| install::open_url(&install::cursor_link(&exe, &url))).map(|_| "Cursor should ask to install RustSDR now. Nothing happened? Use Copy config JSON in Cursor's MCP settings.".into()));
            }
            if ui.button("Add to VS Code").on_hover_text("Opens VS Code's install page for RustSDR (needs GitHub Copilot agent mode)").clicked() {
                self.install_result(install::bundled_rustsdr().and_then(|exe| install::open_url(&install::vscode_link(&exe, &url))).map(|_| "VS Code should show RustSDR with an Install button now.".into()));
            }
            if ui.button("Copy config JSON").on_hover_text("For any other assistant: the mcpServers entry to paste into its MCP settings").clicked() {
                self.install_result(install::bundled_rustsdr().map(|exe| {
                    ui.ctx().copy_text(install::config_json(&exe, &url));
                    "Copied. Paste it into the assistant's MCP settings (\"mcpServers\").".into()
                }));
            }
        });
        if let Some((text, ok)) = ui.data(|d| d.get_temp::<(String, bool)>(feedback_id())) {
            ui.label(
                RichText::new(text)
                    .small()
                    .color(if ok { theme::GOOD } else { theme::BAD }),
            );
        }
        if !self.prefs.mcp.enabled {
            ui.label(RichText::new("Turn on “Let assistants use this radio” too, or the assistant cannot reach it.").small().color(theme::WARN));
        }
        }

        theme::more(ui, "assistant settings", |ui| self.more_assistant_settings(ui, &url));
    }

    /// Other computers on the network, and assistants that only reach servers on the internet.
    fn more_assistant_settings(&mut self, ui: &mut egui::Ui, url: &str) {
        if theme::fold(ui, "Other computers", "") {
        let p = &mut self.prefs.mcp;
        ui.add_enabled_ui(!p.enabled, |ui| {
            ui.checkbox(&mut p.allow_lan, "Also allow other computers on the network")
                .on_hover_text("Listen on every network interface instead of this computer only. Anyone on the network with the token can then control the radio.")
                .on_disabled_hover_text("Turn the endpoint off to change this");
        });
        }
        if !theme::fold(ui, "ChatGPT", "") {
            return;
        }
        ui.label("ChatGPT only connects to MCP servers on the internet over HTTPS: turn on developer mode (Settings › Apps & Connectors › Advanced), then create a connector with the address below.");
        ui.label(RichText::new("Exposing your radio to the internet is your choice and your responsibility. RustSDR ships no tunnel: put the endpoint behind HTTPS yourself (e.g. Tailscale Funnel, or a Caddy/nginx reverse proxy to the local address), and keep the token secret: anyone with it controls the radio.").small().color(theme::WARN));
        egui::Grid::new("chatgpt")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label("Forward to");
                ui.label(RichText::new(url).monospace().small());
                ui.end_row();
                ui.label("Connector URL");
                ui.label(
                    RichText::new("https://<your-address>/mcp?token=<token>")
                        .monospace()
                        .small(),
                );
                ui.end_row();
                ui.label("Token");
                match self.ai_keys.get(sdr_mcp::TOKEN_KEY).cloned() {
                    Some(t) => {
                        if ui
                            .button("Copy token")
                            .on_hover_text("Copies the endpoint's secret token")
                            .clicked()
                        {
                            ui.ctx().copy_text(t);
                            self.toast("Token copied", false);
                        }
                    }
                    None => {
                        _ = ui.label(
                            RichText::new("made when you first turn the endpoint on")
                                .small()
                                .color(theme::TEXT_DIM),
                        )
                    }
                }
                ui.end_row();
            });
    }

    fn install_result(&mut self, r: Result<String, String>) {
        let ok = r.is_ok();
        let text = r.unwrap_or_else(|e| e);
        self.ctx
            .data_mut(|d| d.insert_temp(feedback_id(), (text.clone(), ok)));
        self.toast(text, !ok);
    }
}

/// Where the last install result is kept (egui memory) to show under the buttons.
fn feedback_id() -> egui::Id {
    egui::Id::unique("mcp_install_feedback")
}

fn add_claude_desktop(url: &str) -> Result<String, String> {
    let exe = install::bundled_rustsdr()?;
    let cfg = install::claude_desktop_config().ok_or("cannot find your home folder")?;
    let backup = install::add_to_claude_desktop(&cfg, install::server(&exe, url))?;
    Ok(format!(
        "Added to {}{}. Quit and reopen Claude Desktop to use it.",
        cfg.display(),
        backup
            .map(|b| format!(" (old file kept as {})", b.display()))
            .unwrap_or_default()
    ))
}

fn add_claude_code(url: &str, ctx: &egui::Context) -> Result<String, String> {
    let exe = install::bundled_rustsdr()?;
    match install::run_claude_code(&exe, url) {
        Ok(_) => Ok("Added to Claude Code for all your projects. Start a new session and RustSDR's tools are there.".into()),
        Err(why) => {
            ctx.copy_text(install::shell_line("claude", &install::claude_code_args(&exe, url)));
            Err(match why {
                None => "Claude Code (the `claude` command) was not found, so the command to add RustSDR was copied: paste it into a terminal where `claude` works.".into(),
                Some(e) => format!("`claude mcp add` failed ({e}); the command was copied to try by hand."),
            })
        }
    }
}
