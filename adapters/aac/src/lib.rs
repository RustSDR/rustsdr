//! AAC decoding for DAB+ (HE-AAC v2: AAC-LC 960 + SBR + PS) and DRM (faad2's DRM mode: error-robust
//! AAC 960 with the frame CRC, SBR and DRM parametric stereo) behind a small trait, so the codec can be
//! swapped later. The implementation wraps the vendored faad2 2.11.4 C library (GPL-2.0-or-later),
//! used only through its public API (`neaacdec.h`). xHE-AAC (USAC, for DRM) goes through the vendored
//! libxaac decoder (Apache-2.0, © The Android Open Source Project), used through its one API call
//! `ixheaacd_dec_api` in raw mode: the AudioSpecificConfig first, then one access unit per call. On
//! wasm32 there is no C build: [`open`] reports that DAB+ audio needs the desktop app.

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

/// Opens an xHE-AAC (USAC) decoder for an AudioSpecificConfig of object type 42. Each access unit
/// given to [`AacDecoder::decode`] is one UsacFrame(); one that only finishes the set-up gives no
/// samples.
pub fn open_usac(asc: &[u8]) -> Result<Box<dyn AacDecoder>, String> {
    imp::open_usac(asc)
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

    pub fn open_usac(_: &[u8]) -> Result<Box<dyn super::AacDecoder>, String> {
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

    // libxaac's API (ixheaacd_apicmd_standards.h, ixheaacd_aac_config.h, ixheaacd_memory_standards.h).
    const GET_API_SIZE: i32 = 0x02;
    const INIT: i32 = 0x03;
    const SET_CONFIG_PARAM: i32 = 0x04;
    const GET_CONFIG_PARAM: i32 = 0x05;
    const GET_MEMTABS_SIZE: i32 = 0x06;
    const SET_MEMTABS_PTR: i32 = 0x07;
    const GET_N_MEMTABS: i32 = 0x08;
    const EXECUTE: i32 = 0x09;
    const SET_INPUT_BYTES: i32 = 0x0C;
    const GET_OUTPUT_BYTES: i32 = 0x0D;
    const GET_MEM_INFO_SIZE: i32 = 0x11;
    const GET_MEM_INFO_ALIGNMENT: i32 = 0x12;
    const GET_MEM_INFO_TYPE: i32 = 0x13;
    const SET_MEM_PTR: i32 = 0x16;
    const INIT_PRE_CONFIG: i32 = 0x100;
    const INIT_POST_CONFIG: i32 = 0x200;
    const INIT_PROCESS: i32 = 0x300;
    const INIT_DONE_QUERY: i32 = 0x400;
    const DO_EXECUTE: i32 = 0x100;
    const PARAM_PCM_WDSZ: i32 = 0x00;
    const PARAM_SAMP_FREQ: i32 = 0x01;
    const PARAM_NUM_CHANNELS: i32 = 0x02;
    const PARAM_MP4FLAG: i32 = 0x0C;
    const MEMTYPE_INPUT: i32 = 0x02;
    const MEMTYPE_OUTPUT: i32 = 0x03;

    unsafe extern "C" {
        fn ixheaacd_dec_api(obj: *mut c_void, cmd: i32, idx: i32, value: *mut c_void) -> i32;
    }

    struct Xaac {
        api: *mut c_void,
        /// Every block given to libxaac, freed on drop.
        mem: Vec<(*mut u8, std::alloc::Layout)>,
        input: (*mut u8, usize),
        output: *const i16,
        init_done: bool,
        pcm: Vec<f32>,
    }

    // SAFETY: the decoder's memory is owned by this value alone; libxaac keeps no global state.
    unsafe impl Send for Xaac {}

    impl Drop for Xaac {
        fn drop(&mut self) {
            for &(p, l) in &self.mem {
                // SAFETY: allocated in `alloc` with this layout, freed once.
                unsafe { std::alloc::dealloc(p, l) }
            }
        }
    }

    impl Xaac {
        fn alloc(&mut self, size: usize, align: usize) -> Result<*mut u8, String> {
            let l = std::alloc::Layout::from_size_align(size.max(1), align.max(8)).map_err(|e| e.to_string())?;
            // SAFETY: the layout has a non-zero size.
            let p = unsafe { std::alloc::alloc_zeroed(l) };
            if p.is_null() {
                return Err("libxaac: out of memory".into());
            }
            self.mem.push((p, l));
            Ok(p)
        }

        /// One API call; `Err` on a fatal error code (the top bit set).
        fn call(&self, cmd: i32, idx: i32, value: *mut c_void) -> Result<i32, String> {
            // SAFETY: `api` is the decoder's own block; `value` points to what this command takes.
            let e = unsafe { ixheaacd_dec_api(self.api, cmd, idx, value) };
            if e < 0 { Err(format!("libxaac: error 0x{:08X}", e as u32)) } else { Ok(e) }
        }

        fn get(&self, param: i32) -> i32 {
            let mut v = 0i32;
            let _ = self.call(GET_CONFIG_PARAM, param, (&mut v as *mut i32).cast());
            v
        }

        /// Hands `data` to the decoder as its next input.
        fn input(&self, data: &[u8]) -> Result<(), String> {
            if data.len() > self.input.1 {
                return Err("libxaac: access unit larger than its input buffer".into());
            }
            // SAFETY: the input block holds `input.1` bytes.
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), self.input.0, data.len()) };
            let mut n = data.len() as i32;
            self.call(SET_INPUT_BYTES, 0, (&mut n as *mut i32).cast()).map(|_| ())
        }

        /// The set-up step, with the AudioSpecificConfig or (until it is done) an access unit.
        fn init(&mut self, data: &[u8]) -> Result<(), String> {
            self.input(data)?;
            self.call(INIT, INIT_PROCESS, std::ptr::null_mut())?;
            let mut done = 0i32;
            self.call(INIT, INIT_DONE_QUERY, (&mut done as *mut i32).cast())?;
            self.init_done = done != 0;
            Ok(())
        }
    }

    pub fn open_usac(asc: &[u8]) -> Result<Box<dyn AacDecoder>, String> {
        let mut x = Xaac { api: std::ptr::null_mut(), mem: Vec::new(), input: (std::ptr::null_mut(), 0), output: std::ptr::null(), init_done: false, pcm: Vec::new() };
        let mut size = 0u32;
        // SAFETY: GET_API_SIZE takes no object and writes one u32.
        unsafe { ixheaacd_dec_api(std::ptr::null_mut(), GET_API_SIZE, 0, (&mut size as *mut u32).cast()) };
        x.api = x.alloc(size as usize, 8)?.cast();
        x.call(INIT, INIT_PRE_CONFIG, std::ptr::null_mut())?;
        for (param, mut v) in [(PARAM_PCM_WDSZ, 16i32), (PARAM_MP4FLAG, 1)] {
            x.call(SET_CONFIG_PARAM, param, (&mut v as *mut i32).cast())?;
        }
        x.call(GET_MEMTABS_SIZE, 0, (&mut size as *mut u32).cast())?;
        let tabs = x.alloc(size as usize, 8)?;
        x.call(SET_MEMTABS_PTR, 0, tabs.cast())?;
        x.call(INIT, INIT_POST_CONFIG, std::ptr::null_mut())?;
        let mut n = 0i32;
        x.call(GET_N_MEMTABS, 0, (&mut n as *mut i32).cast())?;
        for i in 0..n {
            let (mut size, mut align, mut kind) = (0i32, 0i32, 0i32);
            x.call(GET_MEM_INFO_SIZE, i, (&mut size as *mut i32).cast())?;
            x.call(GET_MEM_INFO_ALIGNMENT, i, (&mut align as *mut i32).cast())?;
            x.call(GET_MEM_INFO_TYPE, i, (&mut kind as *mut i32).cast())?;
            let p = x.alloc(size.max(0) as usize, align.max(1) as usize)?;
            x.call(SET_MEM_PTR, i, p.cast())?;
            match kind {
                MEMTYPE_INPUT => x.input = (p, size as usize),
                MEMTYPE_OUTPUT => x.output = p as *const i16,
                _ => {}
            }
        }
        if x.input.0.is_null() || x.output.is_null() {
            return Err("libxaac: no input or output buffer".into());
        }
        x.init(asc).map_err(|e| format!("{e} (xHE-AAC configuration rejected)"))?;
        Ok(Box::new(x))
    }

    impl AacDecoder for Xaac {
        fn decode(&mut self, au: &[u8]) -> Result<Pcm<'_>, String> {
            self.pcm.clear();
            if !self.init_done {
                self.init(au)?;
            } else {
                self.input(au)?;
                self.call(EXECUTE, DO_EXECUTE, std::ptr::null_mut())?;
                let mut bytes = 0i32;
                self.call(GET_OUTPUT_BYTES, 0, (&mut bytes as *mut i32).cast())?;
                // SAFETY: the output block holds the `bytes` bytes of 16-bit PCM just written.
                let pcm = unsafe { std::slice::from_raw_parts(self.output, bytes.max(0) as usize / 2) };
                self.pcm.extend(pcm.iter().map(|&s| s as f32 / 32768.0));
            }
            Ok(Pcm { samples: &self.pcm, rate: self.get(PARAM_SAMP_FREQ) as u32, channels: self.get(PARAM_NUM_CHANNELS) as u8 })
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

    /// The AudioSpecificConfig of a DRM xHE-AAC station (32 kHz, 4:1 SBR, MPS212 stereo) opens
    /// libxaac; one with 5 channels (not allowed for USAC here) does not.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn libxaac_accepts_a_drm_configuration() {
        let asc = [0xF9, 0x4A, 0x45, 0x82, 0x15, 0x19, 0x77, 0x58, 0x31, 0x60, 0x00];
        assert!(open_usac(&asc).is_ok());
        assert!(open_usac(&[0xF9, 0x4A, 0xA0, 0, 0, 0]).is_err());
    }
}
