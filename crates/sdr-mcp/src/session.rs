//! A headless host: one session on its own real-time thread, for `rustsdr mcp` and the tests.

use crate::{Host, Live};
use sdr_core::{Command, Device, Event};
use sdr_session::{Engine, RadioJob};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A job and the device lent to it.
type Lent = Option<(Box<dyn RadioJob>, Box<dyn Device>)>;

pub struct SessionHost {
    engine: Arc<Mutex<Engine>>,
    job: Arc<Mutex<Lent>>,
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
        let job = Arc::<Mutex<Lent>>::default();
        let (e, l, s, j) = (engine.clone(), live.clone(), stop.clone(), job.clone());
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
                    // The job, if one has the device: a tenth of a second of samples per step.
                    let mut slot = j.lock().unwrap();
                    if let Some((job, dev)) = slot.as_mut() {
                        let budget = (dev.sample_rate() * 0.1) as usize;
                        if job.poll(dev.as_mut(), budget)
                            && let Some((_, dev)) = slot.take()
                        {
                            e.lock().unwrap().session_mut().return_device(dev);
                        }
                    }
                    drop(slot);
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .expect("spawn dsp thread");
        Self {
            engine,
            job,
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

    fn run_job(&self, job: Box<dyn RadioJob>) -> Result<(), String> {
        let mut slot = self.job.lock().unwrap();
        if slot.is_some() {
            return Err("another job is using the device".into());
        }
        let dev = self.engine.lock().unwrap().session_mut().take_device().ok_or("no device is open")?;
        *slot = Some((job, dev));
        Ok(())
    }

    fn decoders(&self) -> Value {
        self.decoders.clone()
    }
}
