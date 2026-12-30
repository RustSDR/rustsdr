//! Builds librade on this computer, on the user's request: downloads the pinned `rade_c` release
//! from GitHub, checks it against its SHA-256, configures and builds it with CMake (which fetches
//! Opus and checks Opus's own SHA-256), copies the library to `<settings>/freedv/` and deletes the
//! source and build folders.

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const VERSION: &str = "2.0.0";
pub const URL: &str = "https://codeload.github.com/freedv/rade_c/tar.gz/refs/tags/v2.0.0";
pub const SHA256: &str = "6f7a31785bef33cd1bc2a19d3ccc7ecdaa625330b535d1d1ef065551694bb28e";
/// About how big the download is, for the progress line.
pub const APPROX_BYTES: u64 = 46_000_000;

/// What is missing to build, in words, or `None` when CMake and a C compiler are there.
pub fn missing_tools() -> Option<String> {
    let runs = |cmd: &str, arg: &str| Command::new(cmd).arg(arg).output().is_ok_and(|o| o.status.success());
    if cfg!(windows) {
        return Some("building the FreeDV decoder on Windows is not supported yet: build librade with MinGW-w64 as the rade_c README describes, and put rade.dll in RustSDR's freedv settings folder".into());
    }
    let cmake = runs("cmake", "--version");
    let cc = runs("cc", "--version");
    let how = if cfg!(target_os = "macos") {
        "on macOS: `xcode-select --install` for the compiler, then `brew install cmake`"
    } else {
        "on Debian or Ubuntu: `sudo apt install cmake build-essential`; on Fedora: `sudo dnf install cmake gcc`"
    };
    match (cmake, cc) {
        (true, true) => None,
        (false, true) => Some(format!("CMake is missing ({how})")),
        (true, false) => Some(format!("a C compiler is missing ({how})")),
        (false, false) => Some(format!("CMake and a C compiler are missing ({how})")),
    }
}

/// Downloads, checks, builds and installs; `progress` gets a line per step and `cancel` stops the
/// download. Returns the installed library's path.
pub fn install(config: &Path, mut progress: impl FnMut(&str), cancel: impl Fn() -> bool) -> Result<PathBuf, String> {
    if let Some(m) = missing_tools() {
        return Err(m);
    }
    let dir = crate::dir(config);
    let work = dir.join("build-tmp");
    let io = |e: std::io::Error| format!("{}: {e}", work.display());
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(io)?;
    let r = (|| {
        progress(&format!("Downloading the FreeDV decoder source {VERSION} (about {} MB) from GitHub…", APPROX_BYTES / 1_000_000));
        let archive = download(URL, APPROX_BYTES, &cancel)?;
        check(&archive)?;
        progress("Unpacking…");
        tar::Archive::new(flate2::read::GzDecoder::new(&archive[..])).unpack(&work).map_err(|e| format!("unpacking: {e}"))?;
        let src = work.join(format!("rade_c-{VERSION}"));
        let build = work.join("build");
        progress("Configuring with CMake (it downloads Opus and checks it)…");
        run(Command::new("cmake").arg("-S").arg(&src).arg("-B").arg(&build).arg("-DCMAKE_BUILD_TYPE=Release"))?;
        progress("Building librade (a minute or two)…");
        let jobs = std::thread::available_parallelism().map_or(2, |n| n.get()).to_string();
        run(Command::new("cmake").arg("--build").arg(&build).args(["--target", "rade", "--parallel", &jobs]))?;
        let built = build.join("src").join(crate::LIB_FILE);
        // The build's file is a symlink chain; copy what it points to.
        let built = std::fs::canonicalize(&built).map_err(|e| format!("the build made no {}: {e}", built.display()))?;
        let dest = dir.join(crate::LIB_FILE);
        std::fs::copy(&built, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        std::fs::write(dir.join("version"), VERSION).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(dest)
    })();
    let _ = std::fs::remove_dir_all(&work);
    r
}

/// The version installed, if any.
pub fn installed(config: &Path) -> Option<String> {
    let dir = crate::dir(config);
    dir.join(crate::LIB_FILE).is_file().then(|| std::fs::read_to_string(dir.join("version")).map(|v| v.trim().to_string()).unwrap_or_else(|_| "unknown".into()))
}

/// Downloads `url` (about `approx` bytes); `cancel` stops it.
pub(crate) fn download(url: &str, approx: u64, cancel: &impl Fn() -> bool) -> Result<Vec<u8>, String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .timeout(std::time::Duration::from_secs(60))
        .user_agent(concat!("RustSDR/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = client.get(url).send().and_then(|r| r.error_for_status()).map_err(|e| format!("downloading: {e}"))?;
    let mut out = Vec::with_capacity(approx as usize);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        if cancel() {
            return Err("cancelled".into());
        }
        let n = resp.read(&mut buf).map_err(|e| format!("downloading: {e}"))?;
        if n == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&buf[..n]);
    }
}

fn check(archive: &[u8]) -> Result<(), String> {
    let got: String = Sha256::digest(archive).iter().map(|b| format!("{b:02x}")).collect();
    if got == SHA256 { Ok(()) } else { Err(format!("the download is not the expected rade_c {VERSION} (SHA-256 {got}); nothing was built")) }
}

/// Runs a build step; its output is kept only to explain a failure.
fn run(cmd: &mut Command) -> Result<(), String> {
    let o = cmd.output().map_err(|e| format!("cannot run {:?}: {e}", cmd.get_program()))?;
    if o.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&o.stderr) + String::from_utf8_lossy(&o.stdout);
    let tail: Vec<&str> = text.lines().rev().take(15).collect();
    Err(format!("the build failed:\n{}", tail.into_iter().rev().collect::<Vec<_>>().join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_download_is_refused() {
        assert!(check(b"not the archive").unwrap_err().contains("nothing was built"));
    }
}
