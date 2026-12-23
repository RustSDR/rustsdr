//! The browser build's radio worker: runs the engine off the page's thread (docs/specs/web-worker.md).
//! Trunk builds it as a Web Worker next to the app (`index.html`); it does nothing on the desktop.

#[cfg(target_arch = "wasm32")]
fn main() {
    sdr_app::run_worker();
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {}
