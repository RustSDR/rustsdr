//! FreeDV digital voice: RADE V1 and V2, the modes of FreeDV 3.
//!
//! The decoder is librade, built from the FreeDV project's `rade_c` (BSD-2-Clause,
//! <https://github.com/freedv/rade_c>). RustSDR bundles none of it: [`install`] downloads the pinned
//! release's source, checks its SHA-256, builds the library with the user's own CMake and C compiler
//! into `<settings>/freedv/` and deletes the source; [`Rade`] loads that file at run time.
//!
//! [`mondrian`] downloads the Mondrian speech weights on request, the same way (checked, never bundled).
//!
//! librade takes complex baseband at 8 kHz (the dial frequency at 0 Hz, the signal above it) and
//! gives 16 kHz speech, plus sync, SNR, frequency offset and, for V2, a tuning hint.

use std::path::{Path, PathBuf};

#[cfg(not(target_arch = "wasm32"))]
pub mod install;
#[cfg(not(target_arch = "wasm32"))]
pub mod mondrian;
#[cfg(not(target_arch = "wasm32"))]
mod rade;
#[cfg(not(target_arch = "wasm32"))]
pub use rade::{Rade, Status};

/// The library file the install step leaves in [`dir`].
pub const LIB_FILE: &str = if cfg!(target_os = "macos") {
    "librade.dylib"
} else if cfg!(windows) {
    "rade.dll"
} else {
    "librade.so"
};

/// Modem and speech sample rates.
pub const MODEM_RATE: f64 = 8_000.0;
pub const SPEECH_RATE: f64 = 16_000.0;

/// RustSDR's per-user settings folder (the same as `sdr_mcp::net::config_dir` and the app's).
pub fn config_dir() -> Option<PathBuf> {
    let home = std::env::home_dir()?;
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(Into::into).unwrap_or(home)
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(Into::into).unwrap_or(home.join(".config"))
    };
    Some(base.join("rustsdr"))
}

/// Where the library lives: `<settings>/freedv/`.
pub fn dir(config: &Path) -> PathBuf {
    config.join("freedv")
}

/// The library to load: `RUSTSDR_RADE_LIB` if set (a librade built elsewhere), else the installed one.
pub fn library() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RUSTSDR_RADE_LIB") {
        return Some(PathBuf::from(p)).filter(|p| p.is_file());
    }
    Some(dir(&config_dir()?).join(LIB_FILE)).filter(|p| p.is_file())
}

/// What to tell someone who has no decoder yet.
pub const NOT_INSTALLED: &str = "the FreeDV decoder is not installed: press Install FreeDV decoder on the FreeDV page, or run `rustsdr freedv install` (it builds the FreeDV project's librade on this computer; needs CMake and a C compiler)";
