//! A headless host: one session on its own real-time thread, for `rustsdr mcp` and the tests.

use crate::{GiveBack, Host, Live};
use sdr_core::{Command, Device, Event};
use sdr_session::Engine;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct SessionHost {
    engine: Arc<Mutex<Engine>>,
    live: Arc<Mutex<Live>>,
    decoders: Value,
    stop: Arc<AtomicBool>,
}

impl SessionHost {
    /// Runs `engine` in real time until the host is dropped. `seen`: events the session already
    /// produced while it was set up (device opened, channels added).
    pub fn spawn(engine: Engine, seen: &[Event]) -> Self {
        let decoders = engine
            .session()
            .registry()
            .rx_channels()
            .iter()
            .map(|p| p.descriptor())
            .filter(|d| d.id != "radio")
            .map(|d| json!({ "id": d.id, "title": d.name }))
            .collect();
        let (engine, live, stop) = (
            Arc::new(Mutex::new(engine)),
            Arc::<Mutex<Live>>::default(),
            Arc::new(AtomicBool::new(false)),
        );
        seen.iter().for_each(|e| live.lock().unwrap().update(e));
        let (e, l, s) = (engine.clone(), live.clone(), stop.clone());
        std::thread::Builder::new()
            .name("dsp".into())
            .spawn(move || {
                let mut last = Instant::now();
                while !s.load(Ordering::Relaxed) {
                    let now = Instant::now();
                    let events = e.lock().unwrap().step((now - last).as_secs_f64());
                    last = now;
                    let mut live = l.lock().unwrap();
                    events.iter().for_each(|ev| live.update(ev));
                    drop(live);
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .expect("spawn dsp thread");
        Self {
            engine,
            live,
            decoders,
            stop,
        }
    }
}

impl Drop for SessionHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Host for SessionHost {
    fn send(&self, cmd: Command) -> Result<(), String> {
        self.engine.lock().unwrap().handle(cmd);
        Ok(())
    }

    fn live(&self) -> Arc<Mutex<Live>> {
        self.live.clone()
    }

    fn lend_device(&self) -> Result<(Box<dyn Device>, GiveBack), String> {
        let dev = self
            .engine
            .lock()
            .unwrap()
            .session_mut()
            .take_device()
            .ok_or("no device is open")?;
        let engine = self.engine.clone();
        Ok((
            dev,
            Box::new(move |d| engine.lock().unwrap().session_mut().return_device(d)),
        ))
    }

    fn decoders(&self) -> Value {
        self.decoders.clone()
    }
}
