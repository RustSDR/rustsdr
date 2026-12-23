//! RustSDR frontend as a library, so tests can drive the real UI.

pub mod app;
mod engine;
mod platform;
mod plugins;
mod ui;

/// The browser's radio worker (`src/bin/sdr-worker.rs`).
#[cfg(target_arch = "wasm32")]
pub use engine::run_worker;
