//! Headless check that the STD-C EGC decoder works through the real engine path (NCO offset +
//! host decimation) on the demo radio, independent of the UI.

use sdr_core::{Command, Event};
use sdr_plugin_api::Registry;
use sdr_session::Engine;

#[test]
fn stdc_decodes_through_the_engine() {
    let mut reg = Registry::default();
    sdr_dev_demo::register(&mut reg);
    sdr_ch_stdc::register(&mut reg);
    let mut eng = Engine::new(reg);
    eng.handle(Command::OpenDevice { driver: "demo".into(), id: String::new() });
    eng.handle(Command::SetSampleRate { hz: 2_048_000.0 });
    eng.handle(Command::SetFrequency { hz: 1537.70e6 });
    eng.handle(Command::SetRunning(true));
    eng.handle(Command::AddChannel { plugin: "stdc".into(), offset_hz: 0.0, settings: serde_json::Value::Null });

    // The engine-opened demo follows the wall clock and jumps when more than 1 s off, which breaks
    // an 8.64 s frame. Pace each 0.1 s block to a deadline: a fixed sleep after the pump would add
    // the pump's own time every round and drift past 1 s within seconds on a busy machine.
    let block = (2_048_000.0 * 0.1) as usize;
    let start = std::time::Instant::now();
    let mut text = None;
    'outer: for k in 1..350u32 {
        eng.session_mut().pump(block);
        if let Some(wait) = (start + std::time::Duration::from_millis(100) * k).checked_duration_since(std::time::Instant::now()) {
            std::thread::sleep(wait);
        }
        for e in eng.session_mut().drain_events() {
            if let Event::Plugin(p) = e
                && p.kind == "stdc"
                && p.payload["type"] == "message"
            {
                text = p.payload["text"].as_str().map(str::to_string);
                break 'outer;
            }
        }
    }
    assert_eq!(
        text.as_deref(),
        Some("NAVAREA I 001/26 NORTH SEA GALE WARNING"),
        "no STD-C EGC message decoded through the engine"
    );
}
