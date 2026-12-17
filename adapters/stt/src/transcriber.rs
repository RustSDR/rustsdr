//! The transcription thread: audio in, text segments out.

use crate::vad::{Chunk, Segmenter};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const WHISPER_RATE: f64 = 16_000.0;

#[derive(Clone, Debug)]
pub struct Config {
    pub model_path: PathBuf,
    /// Whisper language code ("en", "de", …) or "auto".
    pub language: String,
    pub threads: usize,
}

pub enum Input {
    /// Receiver audio; `end_unix` is when its last sample was heard.
    Audio {
        samples: Vec<f32>,
        rate: f64,
        stereo: bool,
        end_unix: f64,
    },
    /// End the current transmission now.
    Boundary,
}

/// One transcribed transmission, with its audio at the receiver's rate for recording.
#[derive(Debug, Clone)]
pub struct Segment {
    pub start_unix: f64,
    pub end_unix: f64,
    pub text: String,
    /// Language Whisper heard (code such as "en").
    pub language: String,
    /// Mean log-probability of the text tokens (closer to 0 = more confident).
    pub avg_logprob: f32,
    /// Whisper's estimate that there was no speech at all.
    pub no_speech_prob: f32,
    pub rate: f64,
    pub samples: Vec<f32>,
}

/// Runs Whisper on its own thread. Dropping it stops the thread (waiting for a running Whisper pass).
pub struct Transcriber {
    tx: Sender<Input>,
    rx: Receiver<Result<Segment, String>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Waits for the thread: Whisper's GPU resources must be freed before the process exits, or
/// ggml's Metal backend aborts at exit.
impl Drop for Transcriber {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        _ = self.tx.send(Input::Boundary);
        if let Some(t) = self.thread.take() {
            _ = t.join();
        }
    }
}

impl Transcriber {
    /// `notify` is called after each result (e.g. to repaint the UI).
    pub fn spawn(cfg: Config, notify: impl Fn() + Send + 'static) -> Self {
        let (tx, in_rx) = channel::<Input>();
        let (out_tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name("whisper".into())
            .spawn(move || {
                let send = |r| {
                    _ = out_tx.send(r);
                    notify();
                };
                let ctx = match context(&cfg.model_path) {
                    Ok(c) => c,
                    Err(e) => return send(Err(e)),
                };
                let mut state = match ctx.create_state() {
                    Ok(s) => s,
                    Err(e) => return send(Err(format!("Whisper: {e}"))),
                };
                let mut seg = Segmenter::default();
                let mut chunks = Vec::new();
                let mut mono = Vec::new();
                loop {
                    let msg = in_rx.recv();
                    if stopped.load(Ordering::Relaxed) {
                        return;
                    }
                    match msg {
                        Ok(Input::Audio {
                            samples,
                            rate,
                            stereo,
                            end_unix,
                        }) => {
                            let x = if stereo {
                                mono.clear();
                                mono.extend(
                                    samples
                                        .as_chunks::<2>()
                                        .0
                                        .iter()
                                        .map(|[l, r]| 0.5 * (l + r)),
                                );
                                &mono
                            } else {
                                &samples
                            };
                            seg.push(x, rate, end_unix, &mut chunks);
                        }
                        Ok(Input::Boundary) => seg.boundary(&mut chunks),
                        Err(_) => return,
                    }
                    for c in chunks.drain(..) {
                        match transcribe(&mut state, &cfg, &c) {
                            Ok(Some(s)) => send(Ok(s)),
                            Ok(None) => {}
                            Err(e) => send(Err(e)),
                        }
                    }
                }
            })
            .expect("spawn whisper thread");
        Self {
            tx,
            rx,
            stop,
            thread: Some(thread),
        }
    }

    /// Where to send audio; clone it into the receiver's audio tap.
    pub fn input(&self) -> Sender<Input> {
        self.tx.clone()
    }

    /// Results since the last call: segments, or errors (model missing, Whisper failure).
    pub fn poll(&self) -> Vec<Result<Segment, String>> {
        self.rx.try_iter().collect()
    }
}

/// One loaded model shared by every transcriber (each keeps its own Whisper state); freed when unused.
fn context(path: &Path) -> Result<Arc<WhisperContext>, String> {
    static CACHE: Mutex<Option<(PathBuf, Weak<WhisperContext>)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((p, w)) = cache.as_ref()
        && p == path
        && let Some(c) = w.upgrade()
    {
        return Ok(c);
    }
    whisper_rs::install_logging_hooks(); // keeps whisper.cpp from printing to the terminal
    let path_str = path.to_str().ok_or("model path is not UTF-8")?;
    let ctx = WhisperContext::new_with_params(path_str, WhisperContextParameters::default())
        .map(Arc::new)
        .map_err(|e| format!("Could not load the Whisper model {}: {e}", path.display()))?;
    *cache = Some((path.to_path_buf(), Arc::downgrade(&ctx)));
    Ok(ctx)
}

/// Resamples mono audio to Whisper's 16 kHz.
pub fn to_16k(x: &[f32], rate: f64) -> Vec<f32> {
    let want = (x.len() as f64 * WHISPER_RATE / rate).round() as usize;
    let mut out = Vec::with_capacity(want + 64);
    let mut r = sdr_dsp::Resampler::new(rate, WHISPER_RATE);
    r.process(x, &mut out);
    // Flush the filter delay with silence, then cut to the exact length.
    r.process(&vec![0.0; (rate * 0.05) as usize + 64], &mut out);
    out.truncate(want);
    out
}

/// Text that is only non-speech markers such as "[BLANK_AUDIO]", "(music)", "*static*" or "...".
pub fn is_noise_text(text: &str) -> bool {
    let mut depth = 0i32;
    let mut star = false;
    for c in text.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            '*' => star = !star,
            c if c.is_alphanumeric() && depth <= 0 && !star => return false,
            _ => {}
        }
    }
    true
}

fn transcribe(
    state: &mut whisper_rs::WhisperState,
    cfg: &Config,
    c: &Chunk,
) -> Result<Option<Segment>, String> {
    let mut audio = to_16k(&c.samples, c.rate);
    // whisper.cpp wants at least a second.
    if audio.len() < WHISPER_RATE as usize + 1600 {
        audio.resize(WHISPER_RATE as usize + 1600, 0.0);
    }
    let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    p.set_language(Some(cfg.language.as_str()));
    p.set_n_threads(cfg.threads.max(1) as i32);
    p.set_no_context(true);
    p.set_single_segment(true);
    p.set_no_speech_thold(0.6);
    p.set_suppress_nst(true);
    p.set_print_special(false);
    p.set_print_progress(false);
    p.set_print_realtime(false);
    p.set_print_timestamps(false);
    state.full(p, &audio).map_err(|e| format!("Whisper: {e}"))?;

    let mut text = String::new();
    let (mut logprob, mut tokens, mut no_speech) = (0.0f32, 0usize, 0.0f32);
    for s in state.as_iter() {
        text.push_str(&s.to_str_lossy().map_err(|e| format!("Whisper: {e}"))?);
        no_speech = no_speech.max(s.no_speech_probability());
        for i in 0..s.n_tokens() {
            if let Some(t) = s.get_token(i) {
                logprob += t.token_data().plog;
                tokens += 1;
            }
        }
    }
    let text = text.trim().to_string();
    let avg_logprob = logprob / tokens.max(1) as f32;
    // Whisper's own rule: probably no speech and not confident about the words.
    if text.is_empty() || is_noise_text(&text) || (no_speech > 0.6 && avg_logprob < -1.0) {
        return Ok(None);
    }
    let language = whisper_rs::get_lang_str(state.full_lang_id_from_state())
        .unwrap_or(&cfg.language)
        .to_string();
    Ok(Some(Segment {
        start_unix: c.start_unix,
        end_unix: c.end_unix,
        text,
        language,
        avg_logprob,
        no_speech_prob: no_speech,
        rate: c.rate,
        samples: c.samples.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_markers_are_recognised() {
        for t in [
            "[BLANK_AUDIO]",
            "(music)",
            " [ Silence ] ",
            "*static*",
            "...",
            "(wind blowing) [noise]",
        ] {
            assert!(is_noise_text(t), "{t}");
        }
        for t in ["Tower, ready for departure.", "(laughs) okay", "CQ CQ"] {
            assert!(!is_noise_text(t), "{t}");
        }
    }

    #[test]
    fn resamples_to_16k_keeping_length_and_level() {
        for rate in [12_000.0, 44_100.0, 48_000.0] {
            let x: Vec<f32> = (0..rate as usize)
                .map(|i| (std::f64::consts::TAU * 440.0 * i as f64 / rate).sin() as f32)
                .collect();
            let y = to_16k(&x, rate);
            assert_eq!(y.len(), 16_000, "{rate}");
            let rms = (y[2000..14000].iter().map(|s| s * s).sum::<f32>() / 12000.0).sqrt();
            assert!(
                (rms - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.02,
                "{rate}: {rms}"
            );
        }
    }

    /// Transcribes macOS `say` output with the tiny model at ~/Library/Application Support/rustsdr/whisper,
    /// or $WHISPER_MODEL. Run with `cargo test -p sdr-stt -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn tiny_model_transcribes_speech() {
        let model = std::env::var_os("WHISPER_MODEL")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::home_dir()
                    .unwrap()
                    .join("Library/Application Support/rustsdr/whisper/ggml-tiny.bin")
            });
        if !model.exists() {
            eprintln!("skipped: no model at {}", model.display());
            return;
        }
        let dir = std::env::temp_dir().join(format!("sdr-stt-say-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (aiff, wav) = (dir.join("x.aiff"), dir.join("x.wav"));
        let said = "Tower, this is flight two one, ready for departure on runway three.";
        let ok = std::process::Command::new("say")
            .arg("-o")
            .arg(&aiff)
            .arg(said)
            .status()
            .is_ok_and(|s| s.success())
            && std::process::Command::new("afconvert")
                .args(["-f", "WAVE", "-d", "LEI16@12000", "-c", "1"])
                .arg(&aiff)
                .arg(&wav)
                .status()
                .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("skipped: needs macOS say and afconvert");
            return;
        }
        let r = hound::WavReader::open(&wav).unwrap();
        let rate = r.spec().sample_rate as f64;
        let speech: Vec<f32> = r
            .into_samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32768.0)
            .collect();
        // Squelch closed, a transmission, squelch closed: fed in 10 ms blocks like the engine does.
        let audio = [
            vec![0.0; rate as usize],
            speech,
            vec![0.0; 2 * rate as usize],
        ]
        .concat();
        let t = Transcriber::spawn(
            Config {
                model_path: model,
                language: "auto".into(),
                threads: 4,
            },
            || {},
        );
        let input = t.input();
        let block = (rate / 100.0) as usize;
        for (i, b) in audio.chunks(block).enumerate() {
            input
                .send(Input::Audio {
                    samples: b.to_vec(),
                    rate,
                    stereo: false,
                    end_unix: (i + 1) as f64 * 0.01,
                })
                .unwrap();
        }
        drop(input);
        let start = std::time::Instant::now();
        let mut got = Vec::new();
        while got.is_empty() && start.elapsed().as_secs() < 60 {
            got.extend(t.poll());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let seg = got.remove(0).expect("transcribed");
        eprintln!(
            "said: {said}\nheard ({:.1} s, {}): {} [logprob {:.2}, no-speech {:.2}] in {:.1} s",
            seg.end_unix - seg.start_unix,
            seg.language,
            seg.text,
            seg.avg_logprob,
            seg.no_speech_prob,
            start.elapsed().as_secs_f32()
        );
        let lower = seg.text.to_lowercase();
        assert!(
            lower.contains("tower") && lower.contains("departure"),
            "{}",
            seg.text
        );
        assert_eq!(seg.language, "en");
        _ = std::fs::remove_dir_all(dir);
    }
}
