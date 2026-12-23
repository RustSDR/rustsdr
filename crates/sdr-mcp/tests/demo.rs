//! MCP end to end against the demo radio: handshake, tools/list and tool calls over stdio, over
//! HTTP and through the stdio↔HTTP bridge, ending with the demo FM station's RDS text.

use sdr_mcp::{Host, Mcp, SessionHost, net};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn demo() -> Arc<Mcp> {
    let mut reg = sdr_plugin_api::Registry::default();
    sdr_dev_demo::register(&mut reg);
    sdr_ch_radio::register(&mut reg);
    sdr_ch_analyser::register(&mut reg);
    Arc::new(Mcp::new(Arc::new(SessionHost::spawn(
        sdr_session::Engine::new(reg),
        &[],
    ))))
}

fn call(id: u64, tool: &str, args: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": tool, "arguments": args } })
}

/// Runs the same conversation through any transport (`ask` sends one message, returns the reply).
fn conversation(ask: &mut dyn FnMut(Value) -> Option<Value>) {
    let init = ask(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } })).unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "rustsdr");
    assert!(ask(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());
    let tools = ask(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).unwrap();
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"tune") && names.contains(&"read_events") && !names.contains(&"transmit"),
        "{names:?}"
    );

    let open = ask(call(3, "open_device", json!({ "driver": "demo" }))).unwrap();
    assert_eq!(open["result"]["isError"], false, "{open}");
    let tuned = ask(call(
        4,
        "tune",
        json!({ "frequency_hz": 100.2e6, "mode": "wfm" }),
    ))
    .unwrap();
    let ch = &tuned["result"]["structuredContent"]["channels"][0];
    assert_eq!(
        (ch["frequency_hz"].as_f64(), ch["mode"].as_str()),
        (Some(100.2e6), Some("wfm")),
        "{tuned}"
    );

    let unknown = ask(call(
        5,
        "transmit",
        json!({ "mode": "js8", "message": "CQ" }),
    ))
    .unwrap();
    assert!(
        unknown["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown tool"),
        "{unknown}"
    );

    // The demo station sends RDS: its programme service name arrives within seconds.
    let (mut since, start) = (0, Instant::now());
    let mut ps = String::new();
    while ps.trim() != "RUSTSDR" && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(500));
        let r = ask(call(
            6,
            "read_events",
            json!({ "since": since, "kinds": ["rds"] }),
        ))
        .unwrap();
        let r = &r["result"]["structuredContent"];
        since = r["next"].as_u64().unwrap();
        if let Some(e) = r["events"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|e| e["data"]["ps"].is_string())
        {
            ps = e["data"]["ps"].as_str().unwrap().to_string();
        }
    }
    assert_eq!(ps.trim(), "RUSTSDR", "the demo station's RDS name");
    let status = ask(call(7, "get_status", json!({}))).unwrap();
    assert_eq!(
        status["result"]["structuredContent"]["device"]["driver"],
        "demo"
    );
    let spectrum = ask(call(8, "get_spectrum", json!({ "bins": 64 }))).unwrap();
    assert_eq!(
        spectrum["result"]["structuredContent"]["db"]
            .as_array()
            .unwrap()
            .len(),
        64,
        "{spectrum}"
    );
    // The analyser measures the demo station end to end: a modulation guess and an SNR come back.
    let analyzed = ask(call(
        9,
        "analyze_signal",
        json!({ "frequency_hz": 100.2e6, "bandwidth_hz": 200_000.0, "capture_ms": 700.0 }),
    ))
    .unwrap();
    let an = &analyzed["result"]["structuredContent"]["analysis"];
    assert!(
        an["local_guess"].is_string() && an["snr_db"].is_number(),
        "analyze_signal measurement: {analyzed}"
    );
}

#[test]
fn stdio_round_trip_on_the_demo() {
    let mcp = demo();
    let (in_r, mut in_w) = std::io::pipe().unwrap();
    let (out_r, out_w) = std::io::pipe().unwrap();
    let server = std::thread::spawn(move || net::serve_stdio(&mcp, BufReader::new(in_r), out_w));
    let mut lines = BufReader::new(out_r).lines();
    conversation(&mut |msg| {
        writeln!(in_w, "{msg}").unwrap();
        // Notifications get no answer; everything else exactly one line.
        msg.get("id")?;
        Some(serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap())
    });
    drop(in_w);
    server.join().unwrap().unwrap();
}

#[test]
fn http_and_bridge_on_the_demo() {
    let token = net::random_token().unwrap();
    let server = net::serve_http(demo(), "127.0.0.1:0".parse().unwrap(), token.clone()).unwrap();
    let url = format!("http://{}/mcp", server.addr);
    let client = reqwest::blocking::Client::new();
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string();
    assert_eq!(
        client
            .post(&url)
            .body(ping.clone())
            .send()
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth("0123456789abcdef0123456789abcdef")
            .body(ping.clone())
            .send()
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .header("Origin", "https://evil.example")
            .body(ping.clone())
            .send()
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .body(ping)
            .send()
            .unwrap()
            .status(),
        200
    );

    // Directly over HTTP.
    conversation(&mut |msg| {
        let r = client
            .post(&url)
            .bearer_auth(&token)
            .body(msg.to_string())
            .send()
            .unwrap();
        if msg.get("id").is_none() {
            assert_eq!(r.status(), 202);
            return None;
        }
        Some(serde_json::from_str(&r.text().unwrap()).unwrap())
    });

    // Through the bridge, as Claude Desktop runs it; a wrong token comes back as a JSON-RPC error.
    for (tok, ok) in [(token.as_str(), true), ("wrong-token-wrong-token", false)] {
        let (in_r, mut in_w) = std::io::pipe().unwrap();
        let (out_r, out_w) = std::io::pipe().unwrap();
        let (u, t) = (url.clone(), tok.to_string());
        let bridge = std::thread::spawn(move || net::bridge(&u, &t, BufReader::new(in_r), out_w));
        writeln!(in_w, "{}", call(9, "get_status", json!({}))).unwrap();
        let reply: Value =
            serde_json::from_str(&BufReader::new(out_r).lines().next().unwrap().unwrap()).unwrap();
        assert_eq!(reply["id"], 9);
        assert_eq!(
            reply["result"]["structuredContent"]["device"]["driver"] == "demo",
            ok,
            "{reply}"
        );
        drop(in_w);
        bridge.join().unwrap().unwrap();
    }
}

/// A host that offers transmitting but leaves the default (refusing) implementation in place.
struct TxHost(SessionHost);

impl Host for TxHost {
    fn send(&self, cmd: sdr_core::Command) -> Result<(), String> {
        self.0.send(cmd)
    }
    fn live(&self) -> Arc<std::sync::Mutex<sdr_mcp::Live>> {
        self.0.live()
    }
    fn run_job(&self, job: Box<dyn sdr_session::RadioJob>) -> Result<(), String> {
        self.0.run_job(job)
    }
    fn decoders(&self) -> Value {
        self.0.decoders()
    }
    fn features(&self) -> &'static [&'static str] {
        &["transmit"]
    }
}

#[test]
fn transmit_is_refused_unless_enabled() {
    let mcp = Mcp::new(Arc::new(TxHost(SessionHost::spawn(
        sdr_session::Engine::new(Default::default()),
        &[],
    ))));
    let r = mcp
        .handle(&call(
            1,
            "transmit",
            json!({ "mode": "js8", "message": "CQ CQ" }),
        ))
        .unwrap();
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Allow assistants to transmit")
    );
}

/// Jobs borrow the device and give it back: a sweep of the demo's FM band finds stations.
#[test]
fn sweep_job_on_the_demo() {
    let mcp = demo();
    let open = mcp
        .handle(&call(1, "open_device", json!({ "driver": "demo" })))
        .unwrap();
    assert_eq!(open["result"]["isError"], false);
    let started = mcp
        .handle(&call(
            2,
            "start_sweep",
            json!({ "from_hz": 88e6, "to_hz": 108e6 }),
        ))
        .unwrap();
    let job = started["result"]["structuredContent"]["job"]
        .as_u64()
        .expect("a job id");
    let busy = mcp
        .handle(&call(3, "start_recording", json!({ "seconds": 1 })))
        .unwrap();
    assert!(
        busy["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("using the radio"),
        "{busy}"
    );
    let start = Instant::now();
    let done = loop {
        let s = mcp
            .handle(&call(4, "job_status", json!({ "job": job })))
            .unwrap()["result"]["structuredContent"]
            .clone();
        // A job waits for the radio before it runs.
        if !["running", "waiting"].contains(&s["state"].as_str().unwrap_or("")) || start.elapsed() > Duration::from_secs(60) {
            break s;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(done["state"], "done", "{done}");
    assert!(
        !done["result"]["signals"].as_array().unwrap().is_empty(),
        "{done}"
    );
    // The device is back: the spectrum keeps coming.
    std::thread::sleep(Duration::from_millis(500));
    let s = mcp.handle(&call(5, "get_spectrum", json!({}))).unwrap();
    assert_eq!(s["result"]["isError"], false, "{s}");
}
