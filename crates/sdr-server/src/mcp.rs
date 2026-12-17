//! `rustsdr mcp`: RustSDR as tools for AI assistants (Model Context Protocol) over stdio, running
//! its own headless session, or with `--connect` a bridge to the desktop app's endpoint.

use crate::source::{self, RadioArgs, SourceArgs};
use sdr_core::Command;
use sdr_dev_file::FileDevices;
use sdr_mcp::{Host, Mcp, SessionHost, net};
use sdr_session::{Engine, Session};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(clap::Args)]
pub struct McpArgs {
    /// Control the running desktop app instead: its endpoint from Settings › Assistants (MCP),
    /// e.g. http://127.0.0.1:7357/mcp. The token is read from the app's secrets file.
    #[arg(long, value_name = "URL")]
    pub connect: Option<String>,
    /// Token for --connect or --http (default: the app's own).
    #[arg(long, env = "RUSTSDR_MCP_TOKEN")]
    pub token: Option<String>,
    /// Also serve Streamable HTTP at http://HOST:PORT/mcp (token required). Anything but
    /// 127.0.0.1 lets other machines control the radio.
    #[arg(long, value_name = "HOST:PORT")]
    pub http: Option<SocketAddr>,
    #[command(flatten)]
    pub source: SourceArgs,
    #[command(flatten)]
    pub radio: RadioArgs,
}

pub fn run(mut a: McpArgs, stop: &AtomicBool) -> Result<(), String> {
    if let Some(url) = &a.connect {
        let token = a.token.clone().or_else(net::load_token).ok_or("no token: turn on Settings › Assistants (MCP) in the RustSDR app once, or pass --token")?;
        return net::bridge(url, &token, std::io::stdin().lock(), std::io::stdout().lock());
    }
    let mut session = Session::new(source::registry(FileDevices::default()));
    if a.source.device == "demo" {
        // The demo's FM station sits 200 kHz above its start frequency.
        a.radio.offset = a.radio.offset.or(Some(200e3));
    }
    // No device yet is fine: assistants can list and open one.
    let seen = source::open(&mut session, &a.source, Some(&a.radio)).unwrap_or_else(|e| {
        eprintln!("rustsdr mcp: {}: {e}; starting without a device (assistants can call open_device)", a.source.device);
        session.drain_events()
    });
    session.handle(Command::SetFftSize(2048));
    // shortcut: headless MCP plays no sound; add an audio sink (as `listen`) if people listen through it.
    let host = SessionHost::spawn(Engine::from_session(session), &seen);
    if let Some(f) = crate::radioid::annotator() {
        host.live().lock().unwrap().annotate = Some(Box::new(f));
    }
    let mcp = Arc::new(Mcp::new(Arc::new(host)));
    let http = match a.http {
        Some(addr) => {
            let token = match a.token.clone().or_else(net::load_token) {
                Some(t) => t,
                None => {
                    let t = net::random_token()?;
                    eprintln!("MCP token: {t}");
                    t
                }
            };
            let server = net::serve_http(mcp.clone(), addr, token)?;
            eprintln!("RustSDR MCP on http://{}/mcp (Authorization: Bearer <token>)", server.addr);
            Some(server)
        }
        None => None,
    };
    net::serve_stdio(&mcp, std::io::stdin().lock(), std::io::stdout().lock()).map_err(|e| e.to_string())?;
    // With --http, stdin closing (e.g. run as a service) does not end the server.
    while http.is_some() && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}
