//! librade loaded at run time: its receive half (modem and speech synthesis) only.

use libloading::Library;
use sdr_core::Complex32;
use std::ffi::{c_char, c_int, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

type Ctx = *mut c_void;

/// `rade_open` flags (rade_api.h).
const VERBOSE_0: c_int = 0x8;
const MODE_V2: c_int = 0x10;
/// Features per 10 ms speech frame, and speech samples per frame (rade_speech.h).
const NB_FEATURES: usize = 36;
const FRAME_SAMPLES: usize = 160;

/// librade keeps one context per process, so only one receiver at a time.
static IN_USE: AtomicBool = AtomicBool::new(false);

struct Api {
    initialize: unsafe extern "C" fn(),
    finalize: unsafe extern "C" fn(),
    open: unsafe extern "C" fn(*const c_char, c_int) -> Ctx,
    close: unsafe extern "C" fn(Ctx),
    nin: unsafe extern "C" fn(Ctx) -> c_int,
    n_features: unsafe extern "C" fn(Ctx) -> c_int,
    n_eoo_bits: unsafe extern "C" fn(Ctx) -> c_int,
    // `RADE_COMP` is two floats, laid out as `Complex32`.
    rx: unsafe extern "C" fn(Ctx, *mut f32, *mut c_int, *mut f32, *const Complex32) -> c_int,
    sync: unsafe extern "C" fn(Ctx) -> c_int,
    freq_offset: unsafe extern "C" fn(Ctx) -> f32,
    snr: unsafe extern "C" fn(Ctx) -> f32,
    /// V2's tuning hint, from API minor version 4.
    mistune: Option<unsafe extern "C" fn(Ctx) -> c_int>,
    dec_open: unsafe extern "C" fn() -> *mut c_void,
    dec_close: unsafe extern "C" fn(*mut c_void),
    dec_frame: unsafe extern "C" fn(*mut c_void, *const f32, *mut f32),
}

/// What the receiver reports while it runs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status {
    pub sync: bool,
    pub snr_db: f32,
    /// Offset of the signal from where it should be, Hz.
    pub freq_offset_hz: f32,
    /// V2: +1 the signal is too high (tune up on USB), -1 too low, 0 no hint.
    pub mistune: i32,
}

/// An open librade receiver.
pub struct Rade {
    api: Api,
    ctx: Ctx,
    dec: *mut c_void,
    features: Vec<f32>,
    eoo: Vec<f32>,
    pending: Vec<Complex32>,
    // Last, so the library is unloaded after the pointers into it are gone.
    _lib: Library,
}

// The context is used from one thread at a time (the channel that owns it).
unsafe impl Send for Rade {}

impl Rade {
    /// Loads the library at `path` and opens a V1 or V2 receiver.
    pub fn open(path: &Path, v2: bool) -> Result<Self, String> {
        if IN_USE.swap(true, Ordering::SeqCst) {
            return Err("only one FreeDV receiver can run at a time".into());
        }
        // SAFETY: librade's documented C API (rade_api.h, rade_speech.h, release 2.0.0), each symbol
        // with its declared signature; nothing runs at load beyond the library's own initialisers.
        let r = unsafe { Self::load(path, v2) };
        if r.is_err() {
            IN_USE.store(false, Ordering::SeqCst);
        }
        r
    }

    unsafe fn load(path: &Path, v2: bool) -> Result<Self, String> {
        let lib = unsafe { Library::new(path) }.map_err(|e| format!("cannot load {}: {e}", path.display()))?;
        macro_rules! sym {
            ($name:literal) => {
                *unsafe { lib.get(concat!($name, "\0").as_bytes()) }.map_err(|e| format!("{} lacks {}: {e} (an older librade?)", path.display(), $name))?
            };
        }
        let api = Api {
            initialize: sym!("rade_initialize"),
            finalize: sym!("rade_finalize"),
            open: sym!("rade_open"),
            close: sym!("rade_close"),
            nin: sym!("rade_nin"),
            n_features: sym!("rade_n_features_in_out"),
            n_eoo_bits: sym!("rade_n_eoo_bits"),
            rx: sym!("rade_rx"),
            sync: sym!("rade_sync"),
            freq_offset: sym!("rade_freq_offset"),
            snr: sym!("rade_snrdB_3k_est"),
            mistune: unsafe { lib.get(b"rade_mistune\0") }.ok().map(|s| *s),
            dec_open: sym!("rade_speech_dec_open"),
            dec_close: sym!("rade_speech_dec_close"),
            dec_frame: sym!("rade_speech_dec_frame"),
        };
        unsafe {
            (api.initialize)();
            let ctx = (api.open)(c"".as_ptr(), VERBOSE_0 | if v2 { MODE_V2 } else { 0 });
            if ctx.is_null() {
                (api.finalize)();
                return Err("librade could not open a receiver".into());
            }
            let dec = (api.dec_open)();
            if dec.is_null() {
                (api.close)(ctx);
                (api.finalize)();
                return Err("librade has no speech decoder".into());
            }
            let features = vec![0.0; (api.n_features)(ctx).max(0) as usize];
            let eoo = vec![0.0; (api.n_eoo_bits)(ctx).max(1) as usize];
            Ok(Self { api, ctx, dec, features, eoo, pending: Vec::new(), _lib: lib })
        }
    }

    /// Feeds complex baseband at 8 kHz; appends 16 kHz speech (±1) to `speech`. When an over
    /// ended (the transmitting station let go of its key), its end-of-over frame's soft bits (V1:
    /// I, Q pairs carrying the callsign; V2: none).
    pub fn push(&mut self, iq: &[Complex32], speech: &mut Vec<f32>) -> Option<Vec<f32>> {
        self.pending.extend_from_slice(iq);
        let (mut used, mut ended) = (0, None);
        loop {
            // SAFETY: `ctx` is open; `rade_nin` samples are available from `used`; the output
            // buffers have the sizes librade gave for this context.
            unsafe {
                let n = (self.api.nin)(self.ctx).max(0) as usize;
                if self.pending.len() - used < n {
                    break;
                }
                let mut has_eoo: c_int = 0;
                let out = (self.api.rx)(self.ctx, self.features.as_mut_ptr(), &mut has_eoo, self.eoo.as_mut_ptr(), self.pending[used..].as_ptr());
                used += n;
                let out = (out.max(0) as usize).min(self.features.len());
                for f in self.features[..out].as_chunks::<NB_FEATURES>().0 {
                    let mut pcm = [0.0f32; FRAME_SAMPLES];
                    (self.api.dec_frame)(self.dec, f.as_ptr(), pcm.as_mut_ptr());
                    speech.extend_from_slice(&pcm);
                }
                if has_eoo != 0 {
                    ended = Some(self.eoo.clone());
                }
            }
        }
        self.pending.drain(..used);
        ended
    }

    pub fn status(&self) -> Status {
        // SAFETY: `ctx` is open.
        unsafe {
            Status {
                sync: (self.api.sync)(self.ctx) != 0,
                snr_db: (self.api.snr)(self.ctx),
                freq_offset_hz: (self.api.freq_offset)(self.ctx),
                mistune: self.api.mistune.map_or(0, |m| m(self.ctx)),
            }
        }
    }
}

impl Drop for Rade {
    fn drop(&mut self) {
        // SAFETY: both were opened by `load` and are closed once.
        unsafe {
            (self.api.dec_close)(self.dec);
            (self.api.close)(self.ctx);
            (self.api.finalize)();
        }
        IN_USE.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A missing library is a plain error, and does not keep the one receiver slot taken.
    #[test]
    fn missing_library_is_an_error() {
        let e = Rade::open(Path::new("/nonexistent/librade.so"), false).err().unwrap();
        assert!(e.contains("cannot load"), "{e}");
        assert!(!IN_USE.load(Ordering::SeqCst));
    }

    /// Decodes FreeDV's own off-air recording (`FDV_offair.wav` from rade_c, resampled to 8 kHz
    /// mono 16-bit) with a real librade: `RUSTSDR_RADE_LIB=… RUSTSDR_RADE_WAV=… cargo test
    /// --release -p sdr-freedv -- --ignored`.
    #[test]
    #[ignore]
    fn real_offair_recording() {
        let lib = std::env::var("RUSTSDR_RADE_LIB").expect("RUSTSDR_RADE_LIB");
        let wav = std::fs::read(std::env::var("RUSTSDR_RADE_WAV").expect("RUSTSDR_RADE_WAV")).unwrap();
        let data = wav.windows(4).position(|w| w == b"data").expect("data chunk") + 8;
        // USB audio as complex baseband: its analytic signal, by a 64-tap Hilbert filter.
        let x: Vec<f32> = wav[data..].as_chunks::<2>().0.iter().take(8000 * 60).map(|b| i16::from_le_bytes(*b) as f32 / 16384.0).collect();
        let h: Vec<f32> = (-32i32..=32).map(|k| if k % 2 == 0 { 0.0 } else { 2.0 / (std::f32::consts::PI * k as f32) * (0.54 + 0.46 * (std::f32::consts::PI * k as f32 / 32.0).cos()) }).collect();
        let iq: Vec<Complex32> = (32..x.len() - 32).map(|i| Complex32::new(x[i], h.iter().enumerate().map(|(j, c)| c * x[i + 32 - j]).sum())).collect();
        let mut r = Rade::open(Path::new(&lib), false).unwrap();
        let (mut speech, mut synced) = (Vec::new(), 0);
        for block in iq.chunks(800) {
            r.push(block, &mut speech);
            synced += r.status().sync as usize;
        }
        let secs = speech.len() as f64 / crate::SPEECH_RATE;
        eprintln!("{secs:.1} s of speech, in sync {synced} of {} blocks, SNR {:.1} dB", iq.len() / 800, r.status().snr_db);
        assert!(secs > 50.0, "only {secs:.1} s of speech from a minute of signal");
    }
}
