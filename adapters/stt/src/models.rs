//! Whisper models: the list, where they are stored and downloading them from Hugging Face.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub struct Model {
    /// whisper.cpp name: the file is `ggml-<name>.bin`.
    pub name: &'static str,
    /// Exact file size in bytes (checked after download).
    pub bytes: u64,
    pub blurb: &'static str,
}

/// By size class, small to large. Sizes are the files on huggingface.co/ggerganov/whisper.cpp.
pub const MODELS: &[Model] = &[
    Model {
        name: "tiny-q5_1",
        bytes: 32_152_673,
        blurb: "Smallest and fastest, compressed. Rough, but fine on any computer.",
    },
    Model {
        name: "tiny",
        bytes: 77_691_713,
        blurb: "Fast on any computer; misses words on noisy radio.",
    },
    Model {
        name: "tiny.en",
        bytes: 77_704_715,
        blurb: "Like tiny, English only and a bit more accurate in English.",
    },
    Model {
        name: "base-q5_1",
        bytes: 59_707_625,
        blurb: "Base, compressed: better than tiny at a similar speed.",
    },
    Model {
        name: "base",
        bytes: 147_951_465,
        blurb: "Good balance for live use on a laptop.",
    },
    Model {
        name: "base.en",
        bytes: 147_964_211,
        blurb: "Like base, English only.",
    },
    Model {
        name: "small-q5_1",
        bytes: 190_085_487,
        blurb: "Small, compressed: noticeably better, still live on most computers.",
    },
    Model {
        name: "small",
        bytes: 487_601_967,
        blurb: "Clearly better on weak signals; wants a recent computer.",
    },
    Model {
        name: "small.en",
        bytes: 487_614_201,
        blurb: "Like small, English only.",
    },
    Model {
        name: "large-v3-turbo-q5_0",
        bytes: 574_041_195,
        blurb: "Near-best accuracy, compressed. Needs a fast computer or a GPU.",
    },
    Model {
        name: "medium",
        bytes: 1_533_763_059,
        blurb: "Very good, slow without a GPU.",
    },
    Model {
        name: "large-v3-turbo",
        bytes: 1_624_555_275,
        blurb: "Best accuracy here. Needs a GPU (Apple Silicon is fine).",
    },
];

pub fn find(name: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.name == name)
}

/// Models live in `<config>/whisper/`.
pub fn dir(config: &Path) -> PathBuf {
    config.join("whisper")
}

pub fn path(config: &Path, name: &str) -> PathBuf {
    dir(config).join(format!("ggml-{name}.bin"))
}

pub fn url(name: &str) -> String {
    format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{name}.bin")
}

/// The model file is there with the right size (a partial download keeps its `.part` name).
pub fn is_downloaded(config: &Path, m: &Model) -> bool {
    std::fs::metadata(path(config, m.name)).is_ok_and(|md| md.len() == m.bytes)
}

/// Whether a 206 answer continues our `.part` of `have` bytes: the server sent the same version of
/// the file (`validator`, its ETag or Last-Modified, equals the one saved with the `.part`) and
/// starts where it stopped (`content_range`).
fn continues(validator: Option<&str>, saved: Option<&str>, content_range: Option<&str>, have: u64) -> bool {
    let start = content_range.and_then(|v| v.strip_prefix("bytes ")?.split('-').next()?.trim().parse::<u64>().ok());
    saved.is_some() && validator == saved && start == Some(have)
}

/// Downloads `m` into `<config>/whisper/`, calling `progress(done, total)` as bytes arrive.
/// Writes to `.part` first and resumes it after an interrupted download (only from the same
/// version of the file: its ETag or Last-Modified is kept in `.part.etag` and sent as If-Range);
/// renames only when the size is right. Blocking: run it on its own thread. `cancel` returning true stops it (the
/// `.part` file is kept for resuming).
pub fn download(
    config: &Path,
    m: &Model,
    mut progress: impl FnMut(u64, u64),
    cancel: impl Fn() -> bool,
) -> Result<PathBuf, String> {
    let dest = path(config, m.name);
    let part = dest.with_extension("bin.part");
    let tag = dest.with_extension("bin.part.etag");
    std::fs::create_dir_all(dir(config)).map_err(|e| format!("{}: {e}", dir(config).display()))?;
    let mut have = std::fs::metadata(&part).map(|md| md.len()).unwrap_or(0);
    let saved = std::fs::read_to_string(&tag).ok();
    // A .part we cannot tie to a version of the file starts over.
    if have > m.bytes || saved.is_none() {
        have = 0;
    }
    if have < m.bytes {
        let client = reqwest::blocking::Client::builder()
            .timeout(None)
            .build()
            .map_err(|e| e.to_string())?;
        let mut req = client.get(url(m.name));
        if let Some(v) = saved.as_deref().filter(|_| have > 0) {
            req = req.header("Range", format!("bytes={have}-")).header("If-Range", v);
        }
        let mut resp = req
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("download {}: {e}", m.name))?;
        let header = |k: &str| resp.headers().get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
        let validator = header("etag").or_else(|| header("last-modified"));
        // 206 = the server continues where we stopped; 200 = it sends the whole file again.
        let append = resp.status().as_u16() == 206;
        if append && !continues(validator.as_deref(), saved.as_deref(), header("content-range").as_deref(), have) {
            _ = std::fs::remove_file(&part);
            _ = std::fs::remove_file(&tag);
            return Err(format!("download {}: the file changed on the server; try again", m.name));
        }
        if !append {
            have = 0;
            match &validator {
                Some(v) => std::fs::write(&tag, v).map_err(|e| format!("{}: {e}", tag.display()))?,
                None => _ = std::fs::remove_file(&tag),
            }
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(&part)
            .map_err(|e| format!("{}: {e}", part.display()))?;
        let mut buf = vec![0u8; 1 << 16];
        loop {
            if cancel() {
                return Err("cancelled".into());
            }
            let n = resp
                .read(&mut buf)
                .map_err(|e| format!("download {}: {e}", m.name))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])
                .map_err(|e| format!("{}: {e}", part.display()))?;
            have += n as u64;
            progress(have, m.bytes);
        }
        file.flush().map_err(|e| e.to_string())?;
    }
    if have != m.bytes {
        if have > m.bytes {
            _ = std::fs::remove_file(&part);
        }
        return Err(format!(
            "download {}: got {have} of {} bytes; try again to resume",
            m.name, m.bytes
        ));
    }
    std::fs::rename(&part, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    _ = std::fs::remove_file(&tag);
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resume_must_be_the_same_file_from_the_same_byte() {
        let r = Some("bytes 100-999/1000");
        assert!(continues(Some("\"abc\""), Some("\"abc\""), r, 100));
        assert!(!continues(Some("\"new\""), Some("\"abc\""), r, 100), "changed on the server");
        assert!(!continues(None, None, r, 100), "nothing to compare");
        assert!(!continues(Some("\"abc\""), Some("\"abc\""), Some("bytes 0-999/1000"), 100), "wrong start");
        assert!(!continues(Some("\"abc\""), Some("\"abc\""), None, 100));
    }

    #[test]
    fn paths_urls_and_presence() {
        let cfg = std::env::temp_dir().join(format!("sdr-stt-models-{}", std::process::id()));
        let tiny = find("tiny").unwrap();
        assert_eq!(
            path(&cfg, "tiny"),
            cfg.join("whisper").join("ggml-tiny.bin")
        );
        assert_eq!(
            url("base.en"),
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en.bin"
        );
        assert!(!is_downloaded(&cfg, tiny));
        // A file of the wrong size (e.g. an interrupted copy) does not count.
        std::fs::create_dir_all(dir(&cfg)).unwrap();
        std::fs::write(path(&cfg, "tiny"), b"short").unwrap();
        assert!(!is_downloaded(&cfg, tiny));
        std::fs::remove_dir_all(&cfg).unwrap();
        assert!(find("nope").is_none());
    }

    /// Downloads the 32 MB model, stopping halfway and resuming. Needs the internet.
    #[test]
    #[ignore]
    fn download_resumes_after_interruption() {
        let cfg = std::env::temp_dir().join(format!("sdr-stt-dl-{}", std::process::id()));
        let m = find("tiny-q5_1").unwrap();
        let seen = std::cell::Cell::new(0);
        let r = download(&cfg, m, |done, _| seen.set(done), || seen.get() > 5_000_000);
        assert_eq!(r, Err("cancelled".into()));
        assert!(!is_downloaded(&cfg, m));
        let mut first = None;
        let p = download(
            &cfg,
            m,
            |done, total| _ = first.get_or_insert((done, total)),
            || false,
        )
        .unwrap();
        assert!(first.unwrap().0 > 5_000_000, "resumed from {:?}", first);
        assert!(is_downloaded(&cfg, m) && p.exists());
        std::fs::remove_dir_all(&cfg).unwrap();
    }
}
