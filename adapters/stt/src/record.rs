//! Recordings with transcripts, one set of files per transmission:
//! `<dir>/<YYYY-MM-DD>/<HHMMSS>_<freqMHz>_<mode>.wav` (16-bit mono), a `.srt` next to it with the
//! text, and one line in `<dir>/<YYYY-MM-DD>/transcript.jsonl` per transmission.

use crate::Segment;
use chrono::{DateTime, Local, TimeZone};
use std::io::Write;
use std::path::{Path, PathBuf};

/// `~/Music/RustSDR` on macOS, `~/RustSDR` elsewhere.
pub fn default_dir() -> Option<PathBuf> {
    let home = std::env::home_dir()?;
    Some(if cfg!(target_os = "macos") {
        home.join("Music").join("RustSDR")
    } else {
        home.join("RustSDR")
    })
}

fn local(unix: f64) -> DateTime<Local> {
    Local
        .timestamp_millis_opt((unix * 1000.0) as i64)
        .single()
        .unwrap_or_else(Local::now)
}

/// Local wall-clock time `HH:MM:SS`, for showing transcript lines.
pub fn clock(unix: f64) -> String {
    local(unix).format("%H:%M:%S").to_string()
}

/// `HH:MM:SS,mmm` as used in SubRip files.
pub fn srt_time(secs: f64) -> String {
    let ms = (secs.max(0.0) * 1000.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// One SubRip cue numbered `n`, from `start` to `end` seconds into the recording.
pub fn srt_cue(n: usize, start: f64, end: f64, text: &str) -> String {
    format!(
        "{n}\n{} --> {}\n{}\n\n",
        srt_time(start),
        srt_time(end),
        text.trim()
    )
}

/// File name without extension: `<HHMMSS>_<freqMHz>_<mode>`, e.g. `142501_145.5000_NFM`.
pub fn base_name(start_unix: f64, freq_hz: f64, mode: &str) -> String {
    format!(
        "{}_{:.4}_{mode}",
        local(start_unix).format("%H%M%S"),
        freq_hz / 1e6
    )
}

/// Creates `path`, or `<stem>-2.<ext>`, `-3`, … when it exists: a recording is never overwritten
/// (Record/Stop/Record within one second, two transcribers on one frequency).
pub fn create_new(path: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    let (stem, ext) = (path.file_stem().unwrap_or_default().to_string_lossy(), path.extension().unwrap_or_default().to_string_lossy());
    let mut p = path.to_path_buf();
    for n in 2.. {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => p = path.with_file_name(format!("{stem}-{n}.{ext}")),
            r => return r.map(|f| (p, f)),
        }
    }
    unreachable!()
}

/// Writes the WAV (when `audio`), its `.srt`, and appends the day's `transcript.jsonl`.
/// Returns the WAV path when one was written.
pub fn save(
    dir: &Path,
    seg: &Segment,
    freq_hz: f64,
    mode: &str,
    audio: bool,
) -> std::io::Result<Option<PathBuf>> {
    let day = dir.join(local(seg.start_unix).format("%Y-%m-%d").to_string());
    std::fs::create_dir_all(&day)?;
    let wav = audio.then(|| create_new(&day.join(format!("{}.wav", base_name(seg.start_unix, freq_hz, mode))))).transpose()?;
    let wav = if let Some((wav, file)) = wav {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: seg.rate.round() as u32,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::new(std::io::BufWriter::new(file), spec).map_err(std::io::Error::other)?;
        for s in &seg.samples {
            w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16)
                .map_err(std::io::Error::other)?;
        }
        w.finalize().map_err(std::io::Error::other)?;
        let len = seg.samples.len() as f64 / seg.rate;
        std::fs::write(wav.with_extension("srt"), srt_cue(1, 0.0, len, &seg.text))?;
        Some(wav)
    } else {
        None
    };
    let line = serde_json::json!({
        "time": local(seg.start_unix).to_rfc3339(),
        "end": local(seg.end_unix).to_rfc3339(),
        "frequency_hz": freq_hz,
        "mode": mode,
        "language": seg.language,
        "text": seg.text,
        "file": wav.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy()),
    });
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(day.join("transcript.jsonl"))?;
    writeln!(log, "{line}")?;
    Ok(wav)
}

/// One transcript line, from this session or read back from a day's `transcript.jsonl`.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Local `YYYY-MM-DD HH:MM:SS`.
    pub time: String,
    pub freq_hz: f64,
    pub mode: String,
    pub language: String,
    pub text: String,
    /// The transmission's WAV file name, when audio was recorded.
    pub file: Option<String>,
}

impl Row {
    pub fn new(unix: f64, freq_hz: f64, mode: &str, language: &str, text: &str, file: Option<String>) -> Self {
        let time = local(unix).format("%Y-%m-%d %H:%M:%S").to_string();
        Self { time, freq_hz, mode: mode.into(), language: language.into(), text: text.into(), file }
    }

    /// Every word of `query` (any case) is in the text, the mode, the language or the frequency
    /// in MHz ("145.5" finds 145.5000 MHz).
    pub fn matches(&self, query: &str) -> bool {
        let hay = format!("{} {:.4} {} {} {}", self.text, self.freq_hz / 1e6, self.mode, self.language, self.time).to_lowercase();
        query.to_lowercase().split_whitespace().all(|w| hay.contains(w))
    }
}

/// Every saved line, oldest first, from the day folders' `transcript.jsonl`. Unreadable lines are
/// skipped.
pub fn load_all(dir: &Path) -> Vec<Row> {
    let mut days: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.path().join("transcript.jsonl")).filter(|p| p.is_file()).collect())
        .unwrap_or_default();
    days.sort();
    let mut rows = Vec::new();
    for day in days {
        for line in std::fs::read_to_string(&day).unwrap_or_default().lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let Some(t) = v["time"].as_str().and_then(|t| DateTime::parse_from_rfc3339(t).ok()) else { continue };
            let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
            rows.push(Row {
                time: t.format("%Y-%m-%d %H:%M:%S").to_string(),
                freq_hz: v["frequency_hz"].as_f64().unwrap_or_default(),
                mode: s("mode"),
                language: s("language"),
                text: s("text"),
                file: v["file"].as_str().map(str::to_string),
            });
        }
    }
    rows
}

/// Rows as plain text, one per line: time, frequency, mode, text.
pub fn to_text(rows: &[Row]) -> String {
    rows.iter().map(|r| format!("{}  {:.4} MHz  {}  {}\n", r.time, r.freq_hz / 1e6, r.mode, r.text.trim())).collect()
}

/// Rows as CSV with a header; fields with commas, quotes or line breaks are quoted, and one that
/// a spreadsheet would run as a formula (`=`, `+`, `-`, `@` first) gets a leading `'`.
pub fn to_csv(rows: &[Row]) -> String {
    let q = |s: &str| {
        let s = if s.trim_start().starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s.to_string() };
        if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
    };
    let mut out = String::from("time,frequency_hz,mode,language,text,file\n");
    for r in rows {
        out += &format!("{},{:.0},{},{},{},{}\n", r.time, r.freq_hz, q(&r.mode), q(&r.language), q(r.text.trim()), q(r.file.as_deref().unwrap_or_default()));
    }
    out
}

/// Deletes day folders (`YYYY-MM-DD`) older than `days` that hold a `transcript.jsonl` (so a
/// dated folder of the user's own in a shared folder is kept). Other files are never touched.
pub fn prune(dir: &Path, days: u32) -> std::io::Result<usize> {
    let cutoff = (Local::now() - chrono::Duration::days(days as i64))
        .format("%Y-%m-%d")
        .to_string();
    let mut removed = 0;
    for e in std::fs::read_dir(dir)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let is_day =
            name.len() == 10 && chrono::NaiveDate::parse_from_str(&name, "%Y-%m-%d").is_ok();
        if is_day && name < cutoff && e.path().join("transcript.jsonl").is_file() {
            std::fs::remove_dir_all(e.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_formatting() {
        assert_eq!(srt_time(0.0), "00:00:00,000");
        assert_eq!(srt_time(3723.0456), "01:02:03,046");
        assert_eq!(
            srt_cue(1, 0.0, 2.5, " Hello there \n"),
            "1\n00:00:00,000 --> 00:00:02,500\nHello there\n\n"
        );
    }

    #[test]
    fn csv_never_starts_a_formula() {
        let row = |text: &str| Row { time: "t".into(), freq_hz: 1.0, mode: "NFM".into(), language: "en".into(), text: text.into(), file: None };
        let csv = to_csv(&[row("=1+2"), row("  @SUM(A1)"), row("-5, then"), row("+1"), row("fine - ok")]);
        let texts: Vec<&str> = csv.lines().skip(1).map(|l| l.split_once(",en,").unwrap().1).collect();
        assert_eq!(texts, ["'=1+2,", "'@SUM(A1),", "\"'-5, then\",", "'+1,", "fine - ok,"]);
    }

    #[test]
    fn saves_wav_srt_and_log_and_prunes_old_days() {
        let dir = std::env::temp_dir().join(format!("sdr-stt-rec-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&dir);
        let now = Local::now().timestamp() as f64;
        let seg = Segment {
            start_unix: now,
            end_unix: now + 1.0,
            text: "Tower, ready".into(),
            language: "en".into(),
            avg_logprob: -0.2,
            no_speech_prob: 0.01,
            rate: 12_000.0,
            samples: vec![0.5; 12_000],
        };
        let wav = save(&dir, &seg, 145.5e6, "NFM", true).unwrap().unwrap();
        let name = wav.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.ends_with("_145.5000_NFM.wav") && name.len() == "142501_145.5000_NFM.wav".len(),
            "{name}"
        );
        let r = hound::WavReader::open(&wav).unwrap();
        assert_eq!(
            (r.spec().sample_rate, r.spec().channels, r.len()),
            (12_000, 1, 12_000)
        );
        assert!(
            std::fs::read_to_string(wav.with_extension("srt"))
                .unwrap()
                .contains("00:00:01,000\nTower, ready")
        );
        assert_eq!(save(&dir, &seg, 145.5e6, "NFM", false).unwrap(), None);
        let day = wav.parent().unwrap();
        let log = std::fs::read_to_string(day.join("transcript.jsonl")).unwrap();
        let lines: Vec<serde_json::Value> = log
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["text"], "Tower, ready");
        assert_eq!(lines[0]["file"], name.as_str());
        assert!(lines[1]["file"].is_null());

        let rows = load_all(&dir);
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].text.as_str(), rows[0].mode.as_str(), rows[0].file.as_deref()), ("Tower, ready", "NFM", Some(name.as_str())));
        assert!(rows[0].matches("tower 145.5") && rows[0].matches("READY nfm") && !rows[0].matches("tower 446"));
        let csv = to_csv(&rows);
        assert!(csv.starts_with("time,frequency_hz,mode,language,text,file\n"));
        assert!(csv.contains(",145500000,NFM,") && csv.contains(",\"Tower, ready\","), "{csv}");
        assert!(to_text(&rows).contains("145.5000 MHz  NFM  Tower, ready"));

        // A second recording in the same second gets its own name.
        let again = save(&dir, &seg, 145.5e6, "NFM", true).unwrap().unwrap();
        assert_eq!(again, wav.with_file_name(name.replace(".wav", "-2.wav")));
        assert!(again.with_extension("srt").is_file() && hound::WavReader::open(&wav).unwrap().len() == 12_000);

        std::fs::create_dir_all(dir.join("2001-01-01")).unwrap();
        std::fs::write(dir.join("2001-01-01/transcript.jsonl"), "").unwrap();
        // A dated folder that is not ours (no transcript.jsonl) is kept.
        std::fs::create_dir_all(dir.join("2001-01-02")).unwrap();
        std::fs::create_dir_all(dir.join("keep-me")).unwrap();
        assert_eq!(prune(&dir, 30).unwrap(), 1);
        assert!(day.exists() && dir.join("keep-me").exists() && !dir.join("2001-01-01").exists());
        assert!(dir.join("2001-01-02").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
