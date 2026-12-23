//! The analyser as the app uses it: open it, then ask for sweeps one at a time; answers come back
//! through [`Link::poll`] and a wake-up call. The work runs on a thread on the desktop and as a
//! task in the browser, so the page never blocks. Dropping the link closes the port.

use super::{Point, Port, Shell, Span, sim::Sim};
use std::future::Future;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// What can be on the other end.
pub enum Device {
    Sim(Sim),
    #[cfg(not(target_arch = "wasm32"))]
    Serial(super::serial::Serial),
    #[cfg(target_arch = "wasm32")]
    Web(super::web::WebPort),
}

impl Port for Device {
    async fn write(&mut self, data: &[u8]) -> Result<(), String> {
        match self {
            Device::Sim(s) => s.write(data).await,
            #[cfg(not(target_arch = "wasm32"))]
            Device::Serial(s) => s.write(data),
            #[cfg(target_arch = "wasm32")]
            Device::Web(w) => w.write(data).await,
        }
    }

    async fn read(&mut self, buf: &mut [u8], ms: u32) -> Result<usize, String> {
        match self {
            Device::Sim(s) => s.read(buf, ms).await,
            #[cfg(not(target_arch = "wasm32"))]
            Device::Serial(s) => s.read(buf, ms),
            #[cfg(target_arch = "wasm32")]
            Device::Web(w) => w.read(buf, ms).await,
        }
    }
}

pub enum Reply {
    /// Connected: what it is.
    Ready(String),
    Swept(Result<Vec<Point>, String>),
    /// Could not connect.
    Failed(String),
}

/// `Send` where work runs on threads (the desktop); anything in the browser.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send> MaybeSend for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T> MaybeSend for T {}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(f: impl Future<Output = ()> + Send + 'static) {
    std::thread::spawn(move || pollster::block_on(f));
}

#[cfg(target_arch = "wasm32")]
fn spawn(f: impl Future<Output = ()> + 'static) {
    wasm_bindgen_futures::spawn_local(f);
}

type Wake = Arc<dyn Fn() + Send + Sync>;

pub struct Link {
    /// The shell between jobs (a job takes it out and puts it back).
    shell: Arc<Mutex<Option<Shell<Device>>>>,
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
    wake: Wake,
    busy: bool,
}

impl Link {
    /// Opens what `device` gives (it may ask the user first, as WebSerial does) and connects;
    /// `wake` is called after each answer.
    pub fn open(device: impl Future<Output = Result<Device, String>> + MaybeSend + 'static, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, rx) = channel();
        let link = Self { shell: Arc::new(Mutex::new(None)), tx, rx, wake: Arc::new(wake), busy: true };
        let (cell, tx, wake) = (link.shell.clone(), link.tx.clone(), link.wake.clone());
        spawn(async move {
            let r = match device.await {
                Ok(d) => {
                    let mut sh = Shell::new(d);
                    match sh.connect().await {
                        Ok(()) => {
                            let about = sh.about.clone();
                            *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(sh);
                            Reply::Ready(about)
                        }
                        Err(e) => Reply::Failed(e),
                    }
                }
                Err(e) => Reply::Failed(e),
            };
            _ = tx.send(r);
            wake();
        });
        link
    }

    /// Starts a sweep; false while the last job is still running.
    pub fn sweep(&mut self, span: Span, s21: bool) -> bool {
        if self.busy {
            return false;
        }
        let Some(mut sh) = self.shell.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return false;
        };
        self.busy = true;
        let (cell, tx, wake) = (self.shell.clone(), self.tx.clone(), self.wake.clone());
        spawn(async move {
            let r = sh.sweep(&span, s21).await;
            *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(sh);
            _ = tx.send(Reply::Swept(r));
            wake();
        });
        true
    }

    pub fn poll(&mut self) -> Option<Reply> {
        let r = self.rx.try_recv().ok();
        if r.is_some() {
            self.busy = false;
        }
        r
    }

    pub fn busy(&self) -> bool {
        self.busy
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::sim::Load;

    fn next(l: &mut Link) -> Reply {
        for _ in 0..500 {
            if let Some(r) = l.poll() {
                return r;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no answer");
    }

    #[test]
    fn demo_connects_and_sweeps() {
        let load = Load::Dipole.shared();
        let sim = Sim::new(load.clone());
        let mut l = Link::open(async move { Ok(Device::Sim(sim)) }, || {});
        assert!(!l.sweep(Span { start_hz: 14_000_000, stop_hz: 14_350_000, points: 101 }, false), "busy connecting");
        let Reply::Ready(about) = next(&mut l) else { panic!("not ready") };
        assert!(about.contains("NanoVNA-H 4"));
        assert!(l.sweep(Span { start_hz: 14_000_000, stop_hz: 14_350_000, points: 201 }, false));
        assert!(l.busy());
        let Reply::Swept(Ok(p)) = next(&mut l) else { panic!("no sweep") };
        assert_eq!(p.len(), 201);
        // The demo dipole is 60 Ω (SWR 1.2) at 14.2 MHz; 10 m of coax take 0.55 dB each way off its
        // reflection, so the analyser sees SWR 1.17.
        let best = p[crate::rf::min_swr(&p).unwrap()];
        assert!((crate::rf::swr(best.s11) - 1.174).abs() < 0.002 && (best.hz - 14.2e6).abs() < 0.01e6, "{best:?}");
        let mut f = Link::open(async { Err("no port".to_string()) }, || {});
        assert!(matches!(next(&mut f), Reply::Failed(e) if e == "no port"));
    }
}
