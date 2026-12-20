//! AAC decoding for DAB+ (HE-AAC v2: AAC-LC 960 + SBR + PS) and DRM (faad2's DRM mode: error-robust
//! AAC 960 with the frame CRC, SBR and DRM parametric stereo) behind a small trait, so the codec can be
//! swapped later. The implementation wraps the vendored faad2 2.11.4 C library (GPL-2.0-or-later),
//! used only through its public API (`neaacdec.h`). On wasm32 there is no C build: [`open`] reports
//! that DAB+ audio needs the desktop app.

/// The audio parameters of a DAB+ super frame header (ETSI TS 102 563 §5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// DAC (output) rate: 32 000 or 48 000.
    pub dac_rate: u32,
    pub sbr: bool,
    pub ps: bool,
    /// AAC core coding is a channel pair.
    pub stereo: bool,
}

impl Config {
    pub fn core_rate(&self) -> u32 {
        if self.sbr {
            self.dac_rate / 2
        } else {
            self.dac_rate
        }
    }

    /// AudioSpecificConfig: AAC-LC with the 960-sample frame, SBR and PS signalled hierarchically
    /// (object type 5 or 29, core rate index, extension rate index, then object type 2).
    pub fn audio_specific_config(&self) -> Vec<u8> {
        let idx = |r: u32| match r {
            48_000 => 3,
            32_000 => 5,
            24_000 => 6,
            _ => 8, // 16 kHz
        };
        let mut w = Bits::default();
        let ext = self.sbr || self.ps;
        w.put(
            if self.ps {
                29
            } else if self.sbr {
                5
            } else {
                2
            },
            5,
        );
        w.put(idx(self.core_rate()), 4);
        w.put(if self.stereo { 2 } else { 1 }, 4);
        if ext {
            w.put(idx(self.dac_rate), 4);
            w.put(2, 5);
        }
        // GASpecificConfig: frameLengthFlag = 1 (960), dependsOnCoreCoder = 0, extensionFlag = 0.
        w.put(0b100, 3);
        w.bytes()
    }
}

/// One decoded access unit: interleaved samples (−1 … 1), their rate and channel count.
pub struct Pcm<'a> {
    pub samples: &'a [f32],
    pub rate: u32,
    pub channels: u8,
}

/// An AAC access-unit decoder.
pub trait AacDecoder: Send {
    /// Decodes one raw access unit (no ADTS/LATM framing).
    fn decode(&mut self, au: &[u8]) -> Result<Pcm<'_>, String>;
}

/// Opens a decoder for `cfg`.
pub fn open(cfg: &Config) -> Result<Box<dyn AacDecoder>, String> {
    imp::open(cfg)
}

/// Opens a DRM AAC decoder: `core_rate` 12 or 24 kHz, and SBR, stereo, parametric stereo. Each
/// access unit given to [`AacDecoder::decode`] starts with its DRM CRC byte.
pub fn open_drm(core_rate: u32, sbr: bool, stereo: bool, ps: bool) -> Result<Box<dyn AacDecoder>, String> {
    // faad2's DRMCH_MONO, DRMCH_STEREO, DRMCH_SBR_MONO, DRMCH_SBR_STEREO, DRMCH_SBR_PS_STEREO.
    let channels = match (sbr, stereo, ps) {
        (true, _, true) => 5,
        (true, true, false) => 4,
        (true, false, false) => 3,
        (false, true, _) => 2,
        (false, false, _) => 1,
    };
    imp::open_drm(core_rate, channels)
}

#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    n: usize,
}

impl Bits {
    fn put(&mut self, v: u32, bits: usize) {
        for i in (0..bits).rev() {
            if self.n.is_multiple_of(8) {
                self.out.push(0);
            }
            if (v >> i) & 1 == 1 {
                *self.out.last_mut().unwrap() |= 0x80 >> (self.n % 8);
            }
            self.n += 1;
        }
    }
    fn bytes(self) -> Vec<u8> {
        self.out
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    pub fn open(_: &super::Config) -> Result<Box<dyn super::AacDecoder>, String> {
        Err("DAB+ audio needs the desktop app".into())
    }

    pub fn open_drm(_: u32, _: u8) -> Result<Box<dyn super::AacDecoder>, String> {
        Err("DRM audio needs the desktop app".into())
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::{AacDecoder, Config, Pcm};
    use std::ffi::{c_char, c_uchar, c_ulong, c_void};

    #[repr(C)]
    struct NeAACDecConfiguration {
        def_object_type: c_uchar,
        def_sample_rate: c_ulong,
        output_format: c_uchar,
        down_matrix: c_uchar,
        use_old_adts_format: c_uchar,
        dont_up_sample_implicit_sbr: c_uchar,
    }

    #[repr(C)]
    struct NeAACDecFrameInfo {
        bytesconsumed: c_ulong,
        samples: c_ulong,
        channels: c_uchar,
        error: c_uchar,
        samplerate: c_ulong,
        sbr: c_uchar,
        object_type: c_uchar,
        header_type: c_uchar,
        num_front_channels: c_uchar,
        num_side_channels: c_uchar,
        num_back_channels: c_uchar,
        num_lfe_channels: c_uchar,
        channel_position: [c_uchar; 64],
        ps: c_uchar,
    }

    const FAAD_FMT_FLOAT: c_uchar = 4;

    unsafe extern "C" {
        fn NeAACDecOpen() -> *mut c_void;
        fn NeAACDecGetCurrentConfiguration(h: *mut c_void) -> *mut NeAACDecConfiguration;
        fn NeAACDecSetConfiguration(h: *mut c_void, c: *mut NeAACDecConfiguration) -> c_uchar;
        fn NeAACDecInit2(
            h: *mut c_void,
            buf: *mut c_uchar,
            len: c_ulong,
            rate: *mut c_ulong,
            ch: *mut c_uchar,
        ) -> c_char;
        fn NeAACDecDecode(
            h: *mut c_void,
            info: *mut NeAACDecFrameInfo,
            buf: *mut c_uchar,
            len: c_ulong,
        ) -> *mut c_void;
        fn NeAACDecInitDRM(h: *mut *mut c_void, rate: c_ulong, channels: c_uchar) -> c_char;
        fn NeAACDecGetErrorMessage(code: c_uchar) -> *mut c_char;
        fn NeAACDecClose(h: *mut c_void);
    }

    struct Faad {
        h: *mut c_void,
        buf: Vec<u8>,
    }

    // SAFETY: the handle is owned by this value alone and faad2 keeps no thread-local state.
    unsafe impl Send for Faad {}

    impl Drop for Faad {
        fn drop(&mut self) {
            // SAFETY: `h` came from NeAACDecOpen and is closed once.
            unsafe { NeAACDecClose(self.h) }
        }
    }

    pub fn open(cfg: &Config) -> Result<Box<dyn AacDecoder>, String> {
        // SAFETY: plain C calls on a handle we own; pointers are to live locals.
        unsafe {
            let h = NeAACDecOpen();
            if h.is_null() {
                return Err("faad2: out of memory".into());
            }
            let dec = Faad { h, buf: Vec::new() };
            let c = NeAACDecGetCurrentConfiguration(h);
            (*c).output_format = FAAD_FMT_FLOAT;
            (*c).down_matrix = 0;
            NeAACDecSetConfiguration(h, c);
            let mut asc = cfg.audio_specific_config();
            let (mut rate, mut ch): (c_ulong, c_uchar) = (0, 0);
            if NeAACDecInit2(
                h,
                asc.as_mut_ptr(),
                asc.len() as c_ulong,
                &mut rate,
                &mut ch,
            ) < 0
            {
                return Err("faad2 rejected the DAB+ audio configuration".into());
            }
            Ok(Box::new(dec))
        }
    }

    pub fn open_drm(rate: u32, channels: u8) -> Result<Box<dyn AacDecoder>, String> {
        // SAFETY: NeAACDecInitDRM replaces the handle it is given with a new one, which `dec` then owns.
        unsafe {
            let mut dec = Faad { h: NeAACDecOpen(), buf: Vec::new() };
            if dec.h.is_null() || NeAACDecInitDRM(&mut dec.h, rate as c_ulong, channels) != 0 || dec.h.is_null() {
                return Err("faad2 rejected the DRM audio configuration".into());
            }
            let c = NeAACDecGetCurrentConfiguration(dec.h);
            (*c).output_format = FAAD_FMT_FLOAT;
            (*c).down_matrix = 0;
            NeAACDecSetConfiguration(dec.h, c);
            Ok(Box::new(dec))
        }
    }

    impl AacDecoder for Faad {
        fn decode(&mut self, au: &[u8]) -> Result<Pcm<'_>, String> {
            // faad2 may read a little past the end of the AU: give it zeroed slack.
            self.buf.clear();
            self.buf.extend_from_slice(au);
            self.buf.resize(au.len() + 64, 0);
            // SAFETY: `buf` outlives the call; the returned samples live in the decoder until the next call.
            unsafe {
                let mut info: NeAACDecFrameInfo = std::mem::zeroed();
                let p = NeAACDecDecode(
                    self.h,
                    &mut info,
                    self.buf.as_mut_ptr(),
                    au.len() as c_ulong,
                );
                if info.error != 0 || p.is_null() {
                    let msg = std::ffi::CStr::from_ptr(NeAACDecGetErrorMessage(info.error));
                    return Err(format!("faad2: {}", msg.to_string_lossy()));
                }
                Ok(Pcm {
                    samples: std::slice::from_raw_parts(p as *const f32, info.samples as usize),
                    rate: info.samplerate as u32,
                    channels: info.channels,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asc_layouts() {
        let lc = Config {
            dac_rate: 48_000,
            sbr: false,
            ps: false,
            stereo: false,
        };
        // 00010 0011 0001 100 → 0x11 0x8C
        assert_eq!(lc.audio_specific_config(), vec![0x11, 0x8C]);
        let he = Config {
            dac_rate: 48_000,
            sbr: true,
            ps: true,
            stereo: false,
        };
        // 11101 0110 0001 0011 00010 100
        assert_eq!(
            he.audio_specific_config(),
            vec![0b1110_1011, 0b0000_1001, 0b1000_1010, 0]
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn faad_accepts_every_dab_plus_configuration() {
        for (dac_rate, sbr, ps, stereo) in [
            (48_000, false, false, false),
            (32_000, false, false, true),
            (48_000, true, false, true),
            (32_000, true, true, false),
        ] {
            assert!(
                open(&Config {
                    dac_rate,
                    sbr,
                    ps,
                    stereo
                })
                .is_ok(),
                "{dac_rate} {sbr} {ps} {stereo}"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn faad_accepts_every_drm_configuration() {
        for (rate, sbr, stereo, ps) in [(24_000, false, false, false), (24_000, false, true, false), (12_000, true, false, false), (12_000, true, true, false), (12_000, true, true, true)] {
            assert!(open_drm(rate, sbr, stereo, ps).is_ok(), "{rate} {sbr} {stereo} {ps}");
        }
    }
}
