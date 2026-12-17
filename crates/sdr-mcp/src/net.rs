//! Transports: stdio (one JSON-RPC message per line), Streamable HTTP (POST /mcp answered with
//! JSON; bearer token required) and the stdio↔HTTP bridge behind `rustsdr mcp --connect`.

use crate::{Mcp, TOKEN_KEY};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

/// RustSDR's per-user config folder (the same as the desktop app's).
pub fn config_dir() -> Option<PathBuf> {
    let home = std::env::home_dir()?;
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(Into::into).unwrap_or(home)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(Into::into)
            .unwrap_or(home.join(".config"))
    };
    Some(base.join("rustsdr"))
}

/// The app's MCP token from `secrets.json` (a 0600 file the app writes), if it made one.
pub fn load_token() -> Option<String> {
    let text = std::fs::read_to_string(config_dir()?.join("secrets.json")).ok()?;
    serde_json::from_str::<Value>(&text).ok()?[TOKEN_KEY]
        .as_str()
        .map(str::to_string)
}

/// 128 random bits as hex.
pub fn random_token() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("no random source: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Serves MCP over a line-based stream (stdin/stdout) until the input ends.
pub fn serve_stdio(mcp: &Mcp, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = mcp.handle_text(&line) {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// A running HTTP endpoint; dropping it stops the server.
pub struct HttpServer {
    pub addr: SocketAddr,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.stop.take().map(|s| s.send(()));
    }
}

#[derive(Clone)]
struct Http {
    mcp: Arc<Mcp>,
    token: Arc<str>,
}

/// Serves MCP at `http://addr/mcp` on its own thread. Every request needs `token`, as
/// `Authorization: Bearer <token>` or `?token=<token>` (for clients that cannot set headers).
pub fn serve_http(mcp: Arc<Mcp>, addr: SocketAddr, token: String) -> Result<HttpServer, String> {
    if token.len() < 16 {
        return Err("the token must be at least 16 characters".into());
    }
    let listener =
        std::net::TcpListener::bind(addr).map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let router = Router::new()
        .route("/mcp", post(rpc).get(no_stream).delete(no_stream))
        .with_state(Http {
            mcp,
            token: token.into(),
        });
    std::thread::Builder::new()
        .name("mcp-http".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            rt.block_on(async move {
                let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                    return;
                };
                _ = axum::serve(listener, router)
                    .with_graceful_shutdown(async { _ = stopped.await })
                    .await;
            });
        })
        .map_err(|e| e.to_string())?;
    Ok(HttpServer {
        addr,
        stop: Some(stop),
    })
}

fn authorized(want: &str, headers: &HeaderMap, uri: &Uri) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "));
    let query = uri
        .query()
        .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("token=")));
    // Constant-time comparison.
    bearer.or(query).is_some_and(|g| {
        g.len() == want.len()
            && g.bytes()
                .zip(want.bytes())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0
    })
}

/// Browsers on other sites must not drive the radio (DNS rebinding): only local pages may send an Origin.
fn origin_ok(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()) else {
        return true;
    };
    let host = origin
        .split("://")
        .nth(1)
        .unwrap_or("")
        .split(['/', ':'])
        .next()
        .unwrap_or("");
    let host = if origin.contains("://[") {
        origin
            .split("://[")
            .nth(1)
            .and_then(|h| h.split(']').next())
            .unwrap_or("")
    } else {
        host
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

async fn rpc(State(s): State<Http>, headers: HeaderMap, uri: Uri, body: String) -> Response {
    if !authorized(&s.token, &headers, &uri) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "Missing or wrong token: see RustSDR › Settings › Assistants (MCP).",
        )
            .into_response();
    }
    if !origin_ok(&headers) {
        return (
            StatusCode::FORBIDDEN,
            "Requests from web pages on other sites are refused.",
        )
            .into_response();
    }
    match tokio::task::spawn_blocking(move || s.mcp.handle_text(&body)).await {
        Ok(Some(reply)) => ([(header::CONTENT_TYPE, "application/json")], reply).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// No server-sent event stream: we never send requests or notifications of our own.
async fn no_stream() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}

/// Relays stdio JSON-RPC lines to an HTTP endpoint and its answers back, so stdio-only clients
/// (Claude Desktop) can control the running app. Connection problems become JSON-RPC errors.
pub fn bridge(
    url: &str,
    token: &str,
    input: impl BufRead,
    mut output: impl Write,
) -> Result<(), String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|e| e.to_string())?;
    for line in input.lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let id = serde_json::from_str::<Value>(&line)
            .ok()
            .and_then(|v| v.get("id").cloned());
        let sent = client
            .post(url)
            .bearer_auth(token)
            .header(header::CONTENT_TYPE.as_str(), "application/json")
            .header(
                header::ACCEPT.as_str(),
                "application/json, text/event-stream",
            )
            .body(line)
            .send();
        let reply = match sent {
            Ok(r) if r.status() == reqwest::StatusCode::ACCEPTED => None,
            Ok(r) if r.status().is_success() => Some(r.text().map_err(|e| e.to_string())?.trim().to_string()),
            Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => id.map(|id| fail(id, "RustSDR refused the token. Turn the assistant endpoint off and on in RustSDR › Settings › Assistants (MCP), or pass --token.")),
            Ok(r) => id.map(|id| fail(id, &format!("RustSDR answered HTTP {}", r.status()))),
            Err(e) => id.map(|id| fail(id, &format!("Cannot reach RustSDR at {url} ({e}). Is the app running with Settings › Assistants (MCP) turned on?"))),
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")
                .and_then(|_| output.flush())
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn fail(id: Value, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": message } })
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_and_tokens() {
        let h = |k: header::HeaderName, v: &str| HeaderMap::from_iter([(k, v.parse().unwrap())]);
        assert!(origin_ok(&HeaderMap::new()));
        assert!(origin_ok(&h(header::ORIGIN, "http://localhost:3000")));
        assert!(origin_ok(&h(header::ORIGIN, "http://[::1]:3000")));
        assert!(!origin_ok(&h(header::ORIGIN, "https://evil.example")));
        assert!(!origin_ok(&h(
            header::ORIGIN,
            "http://127.0.0.1.evil.example"
        )));
        let uri: Uri = "/mcp?token=abcdef0123456789".parse().unwrap();
        assert!(authorized("abcdef0123456789", &HeaderMap::new(), &uri));
        assert!(authorized(
            "abcdef0123456789",
            &h(header::AUTHORIZATION, "Bearer abcdef0123456789"),
            &"/mcp".parse().unwrap()
        ));
        assert!(!authorized(
            "abcdef0123456789",
            &h(header::AUTHORIZATION, "Bearer abcdef012345678X"),
            &"/mcp".parse().unwrap()
        ));
        assert!(!authorized(
            "abcdef0123456789",
            &HeaderMap::new(),
            &"/mcp".parse().unwrap()
        ));
    }
}
