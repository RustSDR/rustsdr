//! Mondrian's speech weights, on the user's request: downloaded from the mondrian-vocoder
//! repository at a pinned commit, checked against the SHA-256 its README gives, kept in
//! `<settings>/freedv/`. Nothing of them is bundled.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The commit the downloads are pinned to.
const COMMIT: &str = "e99a1733c37514b0490075fb9c2635296c80bce5";

/// (file, SHA-256, about how many bytes, in words).
pub const FULL: (&str, &str, u64, &str) = ("mondrian.bin", "0ed4159a40a8af90926457c9a92584faaeaee7702bd1ce63cf22bf018a75a9aa", 15_475_052, "Mondrian voice (15 MB)");
pub const LITE: (&str, &str, u64, &str) = ("mondrian_lite.bin", "95e4e54751f27fcf18aa503e65290fa2214d3f05c44efb21058c925de6a4fefc", 3_180_484, "Mondrian Lite voice (3.2 MB)");

/// What to tell someone who has no weights yet.
pub const NOT_INSTALLED: &str = "the Mondrian voice is not installed: press Install on the FreeDV page in Mondrian mode, or run `rustsdr freedv mondrian` (it downloads the weights from the mondrian-vocoder project, 15 MB, or 3.2 MB for Lite)";

/// The weights to load: `RUSTSDR_MONDRIAN_WEIGHTS` if set, else the installed full file, else Lite.
pub fn weights() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RUSTSDR_MONDRIAN_WEIGHTS") {
        return Some(PathBuf::from(p)).filter(|p| p.is_file());
    }
    let dir = crate::dir(&sdr_core::config_dir(None)?);
    [FULL.0, LITE.0].into_iter().map(|f| dir.join(f)).find(|p| p.is_file())
}

pub fn sha256(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// Which weights a file is, by its SHA-256 (the file itself does not say): `None` if unknown.
pub fn identify(b: &[u8]) -> Option<&'static str> {
    let h = sha256(b);
    mondrian::WEIGHTS.iter().find(|w| w.0 == h).map(|w| w.1)
}

/// Downloads the full or the Lite weights, checks them and installs them; `progress` gets a line
/// per step and `cancel` stops the download. Returns the file's path.
pub fn install(config: &Path, lite: bool, mut progress: impl FnMut(&str), cancel: impl Fn() -> bool) -> Result<PathBuf, String> {
    let (file, sha, bytes, what) = if lite { LITE } else { FULL };
    progress(&format!("Downloading the {what} from GitHub…"));
    let url = format!("https://raw.githubusercontent.com/ibelinp/mondrian-vocoder/{COMMIT}/weights/{file}");
    let data = crate::install::download(&url, bytes, &cancel)?;
    let got = sha256(&data);
    if got != sha {
        return Err(format!("the download is not the expected {file} (SHA-256 {got}); nothing was installed"));
    }
    let dir = crate::dir(config);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let dest = dir.join(file);
    std::fs::write(&dest, data).map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_published_weights_are_known() {
        assert_eq!(super::identify(b"not weights"), None);
        assert!(mondrian::WEIGHTS.iter().any(|w| w.0 == super::FULL.1) && mondrian::WEIGHTS.iter().any(|w| w.0 == super::LITE.1));
    }
}
