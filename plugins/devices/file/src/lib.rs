//! IQ file playback. Loops at end of file. Pacing to real time is the frontend's job.
//!
//! Device id: a path or an in-memory name (browser uploads), optionally followed by
//! `?rate=2048000&freq=100000000&fmt=cu8`. Missing values are taken from the WAV header, the
//! SigMF metadata (`.sigmf-meta` next to its `.sigmf-data`), the `.sdriq` header (SDRangel), or
//! from the file name: `..._100000000Hz_...` (SDR++) or `gqrx_<date>_<time>_<freq>_<rate>_fc.raw` (gqrx).
//!
//! Settings: `{position_s, length_s, loop_s, annotations: [{start_s, length_s, label, lo_hz, hi_hz}]}`;
//! `{"seek_s": t}` jumps to `t` seconds; `{"loop_s": [a, b]}` plays `a`..`b` seconds over and over
//! (`null`: the whole file).
//!
//! The recording viewer opens the same ids as a [`Recording`] (read anywhere, never looping);
//! its logic is in [`view`].

use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};
use std::collections::HashMap;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

pub mod view;

trait Source: Read + Seek + Send {}
impl<T: Read + Seek + Send> Source for T {}

/// Device plugin. Clone it to keep a handle for adding in-memory files after registration.
#[derive(Clone, Default)]
pub struct FileDevices {
    memory: Arc<Mutex<HashMap<String, Arc<Vec<u8>>>>>,
}

impl FileDevices {
    pub fn add_bytes(&self, name: &str, bytes: Vec<u8>) {
        self.memory.lock().unwrap().insert(name.to_string(), Arc::new(bytes));
    }

    /// The names of the in-memory files.
    pub fn names(&self) -> Vec<String> {
        self.memory.lock().unwrap().keys().cloned().collect()
    }

    /// Every in-memory file with its bytes (the browser copies them to its radio worker).
    pub fn files(&self) -> Vec<(String, Arc<Vec<u8>>)> {
        self.memory.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// Forgets an in-memory file; its bytes are freed once no open device still plays them.
    pub fn remove(&self, name: &str) {
        self.memory.lock().unwrap().remove(name);
    }
}

pub fn register(reg: &mut Registry, devices: FileDevices) {
    reg.add_device(devices);
}

struct Bytes(Arc<Vec<u8>>);
impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl DevicePlugin for FileDevices {
    fn id(&self) -> &'static str {
        "file"
    }

    fn enumerate(&self) -> Vec<DeviceInfo> {
        let mem = self.memory.lock().unwrap();
        mem.keys().map(|k| DeviceInfo { driver: "file".into(), id: k.clone(), label: k.clone() }).collect()
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        let (info, rate, freq, reader, annotations) = self.parts(&info.id)?;
        FileDevice::open(info, rate, freq, reader, annotations)
    }
}

impl FileDevices {
    /// Opens a recording for the viewer (same ids as the device): read at any position in chunks,
    /// never the whole file at once and never looping.
    pub fn recording(&self, id: &str) -> Result<Recording> {
        let (info, rate, freq, mut reader, annotations) = self.parts(id)?;
        let len = reader.len()?;
        Ok(Recording { name: info.label, rate, freq, len, annotations, reader })
    }

    /// What a device id opens: its info, sample rate, frequency, reader and SigMF annotations.
    fn parts(&self, id: &str) -> Result<(DeviceInfo, f64, f64, Reader, Vec<Annotation>)> {
        let info = DeviceInfo { driver: "file".into(), id: id.into(), label: String::new() };
        let (name, query) = info.id.split_once('?').unwrap_or((&info.id, ""));
        let param = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')).map(str::to_string);
        let mem = self.memory.lock().unwrap().get(name).cloned();
        let mut src: Box<dyn Source> = match mem {
            Some(b) => Box::new(Cursor::new(Bytes(b))),
            None => Box::new(BufReader::new(std::fs::File::open(name).map_err(|e| Error::Device(format!("{name}: {e}")))?)),
        };
        let (name_freq, name_rate) = from_file_name(name);
        let freq_given = param("freq").and_then(|v| v.parse().ok()).or(name_freq);
        let mut freq = freq_given.unwrap_or(0.0);
        let rate_param = param("rate").and_then(|v| v.parse().ok()).or(name_rate);
        let lower = name.to_lowercase();

        // SigMF: the metadata names the format, rate and frequency; the samples are in .sigmf-data.
        if let Some(base) = lower.strip_suffix(".sigmf-meta").or(lower.strip_suffix(".sigmf-data")).map(|_| &name[..name.len() - ".sigmf-meta".len()]) {
            let read = |path: String| -> Result<Vec<u8>> {
                match self.memory.lock().unwrap().get(&path) {
                    Some(b) => Ok(b.to_vec()),
                    None => std::fs::read(&path).map_err(|e| Error::Device(format!("{path}: {e}"))),
                }
            };
            let meta = sigmf_meta(&read(format!("{base}.sigmf-meta"))?).map_err(|e| Error::Device(format!("{base}.sigmf-meta: {e}")))?;
            let data_name = format!("{base}.sigmf-data");
            let mem = self.memory.lock().unwrap().get(&data_name).cloned();
            let src: Box<dyn Source> = match mem {
                Some(b) => Box::new(Cursor::new(Bytes(b))),
                None => Box::new(BufReader::new(std::fs::File::open(&data_name).map_err(|e| Error::Device(format!("{data_name}: {e}")))?)),
            };
            let rate = rate_param.or(meta.rate).ok_or_else(|| Error::Device(format!("{name}: sample rate unknown, add ?rate=<Hz>")))?;
            let freq = param("freq").and_then(|v| v.parse().ok()).or(meta.freq).unwrap_or(0.0);
            let info = DeviceInfo { driver: "file".into(), id: info.id.clone(), label: data_name.rsplit(['/', '\\']).next().unwrap_or(name).to_string() };
            return Ok((info, rate, freq, Reader::raw(src, meta.fmt)?, meta.annotations));
        }

        if lower.ends_with(".sdriq") {
            let mut src = src;
            let (rate, freq, fmt) = sdriq_header(&mut src).map_err(|e| Error::Device(format!("{name}: {e}")))?;
            let info = DeviceInfo { driver: "file".into(), id: info.id.clone(), label: name.rsplit(['/', '\\']).next().unwrap_or(name).to_string() };
            return Ok((info, rate, freq, Reader::Raw(src, fmt, Vec::new(), SDRIQ_HEADER), Vec::new()));
        }

        let (reader, rate) = if lower.ends_with(".wav") {
            if freq_given.is_none() {
                freq = wav_auxi_freq(&mut src).unwrap_or(freq);
            }
            let wav = hound::WavReader::new(src).map_err(|e| Error::Device(format!("{name}: {e}")))?;
            let spec = wav.spec();
            if spec.channels != 2 {
                return Err(Error::Device(format!("{name}: IQ WAV needs 2 channels, has {}", spec.channels)));
            }
            (Reader::Wav(wav), spec.sample_rate as f64)
        } else {
            let fmt = param("fmt").or_else(|| lower.rsplit('.').next().map(str::to_string)).unwrap_or_default();
            let fmt = match fmt.as_str() {
                // u8, s8 and s16le are welle.io's names for its raw files.
                // URH counts the bits of a whole sample: complex16u/s are 8-bit I and Q, complex32s 16-bit.
                "cu8" | "u8" | "uc8" | "complex16u" => RawFmt::Cu8,
                "cs8" | "s8" | "sc8" | "c8" | "complex16s" => RawFmt::Cs8,
                "cs16" | "s16le" | "sc16" | "c16" | "complex32s" => RawFmt::Cs16,
                // gqrx writes complex float32 with a .raw extension.
                "cf32" | "fc32" | "raw" | "cfile" | "complex" => RawFmt::Cf32,
                other => RawFmt::sigmf(other).ok_or_else(|| Error::Device(format!("{name}: unknown IQ format '{other}', add ?fmt=cu8|cs8|cs16|cs32|cf32|cf64 (or real-only ru8|ri8|ri16|rf32)")))?,
            };
            let rate = rate_param.ok_or_else(|| Error::Device(format!("{name}: sample rate unknown, add ?rate=<Hz>")))?;
            (Reader::raw(src, fmt)?, rate)
        };
        let info = DeviceInfo { driver: "file".into(), id: info.id.clone(), label: name.rsplit(['/', '\\']).next().unwrap_or(name).to_string() };
        Ok((info, rate, freq, reader, Vec::new()))
    }
}

/// A recording opened for the viewer: [`FileDevices::recording`].
pub struct Recording {
    /// The file name, without its folder.
    pub name: String,
    pub rate: f64,
    pub freq: f64,
    /// Samples in the file.
    pub len: u64,
    pub annotations: Vec<Annotation>,
    reader: Reader,
}

impl Recording {
    /// Reads up to `buf.len()` samples from sample `start`; fewer at the end of the file.
    pub fn read_at(&mut self, start: u64, buf: &mut [Complex32]) -> Result<usize> {
        if start >= self.len {
            return Ok(0);
        }
        self.reader.seek(start)?;
        let mut n = 0;
        while n < buf.len() {
            match self.reader.read_once(&mut buf[n..])? {
                0 => break,
                k => n += k,
            }
        }
        Ok(n)
    }
}

/// Starts a SigMF recording of complex float samples (`cf32_le`): creates `<base>.sigmf-data` and
/// returns its path and the file to append samples to; [`write_sigmf_meta`] then adds the metadata
/// once the rate is known. Never over an earlier recording: `<base>-2`, `-3` … when the name is taken.
#[cfg(not(target_arch = "wasm32"))]
pub fn create_sigmf(base: &std::path::Path) -> std::io::Result<(std::path::PathBuf, std::io::BufWriter<std::fs::File>)> {
    let name = base.file_name().unwrap_or_default().to_string_lossy().into_owned();
    for n in 1..1000 {
        let stem = if n == 1 { name.clone() } else { format!("{name}-{n}") };
        let data = base.with_file_name(format!("{stem}.sigmf-data"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&data) {
            Ok(f) => return Ok((data, std::io::BufWriter::new(f))),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// Writes the `.sigmf-meta` next to the `.sigmf-data` at `data`: cf32_le at `rate`, centred on `freq`.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_sigmf_meta(data: &std::path::Path, rate: f64, freq: f64, description: &str) -> std::io::Result<()> {
    std::fs::write(data.with_extension("sigmf-meta"), sigmf_meta_bytes(rate, freq, description))
}

/// The `.sigmf-meta` of a cf32_le recording at `rate`, centred on `freq` (the browser downloads it).
pub fn sigmf_meta_bytes(rate: f64, freq: f64, description: &str) -> Vec<u8> {
    let meta = serde_json::json!({
        "global": { "core:datatype": "cf32_le", "core:sample_rate": rate, "core:version": "1.0.0", "core:description": description, "core:recorder": "RustSDR" },
        "captures": [{ "core:sample_start": 0, "core:frequency": freq }],
        "annotations": [],
    });
    serde_json::to_vec_pretty(&meta).unwrap_or_default()
}

/// Bytes before the samples of an `.sdriq` file.
pub const SDRIQ_HEADER: u64 = 32;

/// The `.sdriq` header (SDRangel's file format, all little-endian): sample rate u32, centre
/// frequency u64 (Hz), start time u64 (ms since 1970), sample size u32 (16 or 24 bits), 4 zero
/// bytes, then the CRC-32 of the 28 bytes before it. 24-bit samples are kept in 32 bits.
/// Returns (rate, frequency, format).
fn sdriq_header(src: &mut Box<dyn Source>) -> std::result::Result<(f64, f64, RawFmt), String> {
    let mut h = [0u8; SDRIQ_HEADER as usize];
    src.read_exact(&mut h).map_err(|_| "shorter than an .sdriq header".to_string())?;
    let u32_at = |i: usize| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
    if !sdr_dsp::crc::crc32_lsb(&h[..28], 0xEDB8_8320, !0) != u32_at(28) {
        return Err("not an .sdriq file (its header check fails)".into());
    }
    let fmt = match u32_at(20) {
        16 => RawFmt::Cs16,
        24 => RawFmt::Cs24,
        b => return Err(format!("{b}-bit samples are not supported (16 and 24 are)")),
    };
    Ok((u32_at(0) as f64, u64::from_le_bytes(h[4..12].try_into().unwrap()) as f64, fmt))
}

/// What a `.sigmf-meta` file says.
struct Meta {
    fmt: RawFmt,
    rate: Option<f64>,
    freq: Option<f64>,
    annotations: Vec<Annotation>,
}

/// A SigMF annotation: a stretch of the recording (samples) and the band it covers (absolute Hz).
#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub start: u64,
    pub count: u64,
    pub label: String,
    pub lo_hz: Option<f64>,
    pub hi_hz: Option<f64>,
}

fn sigmf_meta(bytes: &[u8]) -> std::result::Result<Meta, String> {
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let g = &v["global"];
    let dt = g["core:datatype"].as_str().ok_or("no core:datatype")?;
    let fmt = RawFmt::sigmf(dt).ok_or_else(|| format!("data type '{dt}' is not supported (little-endian ci8/ci16/ci32/cu8/cf32/cf64 and real ri8/ri16/ru8/rf32 are)"))?;
    if g["core:num_channels"].as_u64().is_some_and(|n| n > 1) {
        return Err("only one channel per file is supported".into());
    }
    let annotations = v["annotations"].as_array().map_or_else(Vec::new, |a| {
        a.iter()
            .filter_map(|x| {
                Some(Annotation {
                    start: x["core:sample_start"].as_u64()?,
                    count: x["core:sample_count"].as_u64().unwrap_or(0),
                    label: x["core:label"].as_str().or(x["core:comment"].as_str()).unwrap_or("").to_string(),
                    lo_hz: x["core:freq_lower_edge"].as_f64(),
                    hi_hz: x["core:freq_upper_edge"].as_f64(),
                })
            })
            .collect()
    });
    Ok(Meta { fmt, rate: g["core:sample_rate"].as_f64(), freq: v["captures"][0]["core:frequency"].as_f64(), annotations })
}

/// (center frequency, sample rate) from SDR++, gqrx or HDSDR recording names.
fn from_file_name(path: &str) -> (Option<f64>, Option<f64>) {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let parts: Vec<&str> = name.split(['_', '.']).collect();
    if parts.first() == Some(&"gqrx") && parts.len() >= 6 {
        return (parts[3].parse().ok(), parts[4].parse().ok());
    }
    // HDSDR writes e.g. `HDSDR_20240101_120000Z_7075kHz_RF.wav`; SDR++ `..._145500000Hz_...`.
    let freq = parts.iter().find_map(|p| parse_hz(p));
    (freq, None)
}

/// A number with a frequency unit, e.g. `7075kHz` or `145500000Hz`, as Hz. `MHz` and `kHz` end in
/// `Hz`, so the larger units are tried first.
fn parse_hz(p: &str) -> Option<f64> {
    for (suffix, scale) in [("MHz", 1e6), ("kHz", 1e3), ("Hz", 1.0)] {
        if let Some(n) = p.strip_suffix(suffix) {
            return Some(n.parse::<f64>().ok()? * scale);
        }
    }
    None
}

/// The centre frequency (Hz) from a WAV `auxi` chunk, as HDSDR, SDR-Radio and SpectraVue write it.
/// After the 12-byte RIFF/WAVE header, each chunk is a 4-byte id, a little-endian u32 size and that
/// many data bytes (padded to even). The `auxi` data is two 16-byte SYSTEMTIMEs then CenterFreq, a
/// u32 at offset 32. Leaves `src` back at the start for the WAV reader.
/// shortcut: CenterFreq is a u32, so this caps at ~4.29 GHz; widen if a writer stores it as u64.
fn wav_auxi_freq(src: &mut Box<dyn Source>) -> Option<f64> {
    fn scan(src: &mut Box<dyn Source>) -> Option<f64> {
        let mut head = [0u8; 12];
        src.read_exact(&mut head).ok()?;
        if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
            return None;
        }
        loop {
            let mut ch = [0u8; 8];
            src.read_exact(&mut ch).ok()?;
            let size = u32::from_le_bytes(ch[4..8].try_into().unwrap()) as u64;
            if &ch[0..4] == b"auxi" {
                let mut data = [0u8; 36];
                src.read_exact(&mut data).ok()?;
                let f = u32::from_le_bytes(data[32..36].try_into().unwrap());
                return (f > 0).then_some(f as f64);
            }
            src.seek(SeekFrom::Current((size + (size & 1)) as i64)).ok()?;
        }
    }
    let freq = scan(src);
    let _ = src.seek(SeekFrom::Start(0));
    freq
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RawFmt {
    Cu8,
    Cs8,
    Cs16,
    Cs32,
    /// 24-bit samples in 32-bit words (SDRangel).
    Cs24,
    Cf32,
    Cf64,
    /// Real samples only (Q = 0).
    Ru8,
    Rs8,
    Rs16,
    Rf32,
}

impl RawFmt {
    /// SigMF data type names (little-endian), also accepted as `fmt=` and file extensions.
    fn sigmf(name: &str) -> Option<Self> {
        Some(match name.strip_suffix("_le").unwrap_or(name) {
            "cu8" => RawFmt::Cu8,
            "ci8" => RawFmt::Cs8,
            "ci16" => RawFmt::Cs16,
            "ci32" | "cs32" | "sc32" => RawFmt::Cs32,
            "cf32" => RawFmt::Cf32,
            "cf64" | "fc64" => RawFmt::Cf64,
            "ru8" => RawFmt::Ru8,
            "ri8" => RawFmt::Rs8,
            "ri16" => RawFmt::Rs16,
            "rf32" | "f32" => RawFmt::Rf32,
            _ => return None,
        })
    }

    fn bytes_per_sample(self) -> usize {
        match self {
            RawFmt::Ru8 | RawFmt::Rs8 => 1,
            RawFmt::Cu8 | RawFmt::Cs8 | RawFmt::Rs16 => 2,
            RawFmt::Cs16 | RawFmt::Rf32 => 4,
            RawFmt::Cs32 | RawFmt::Cs24 | RawFmt::Cf32 => 8,
            RawFmt::Cf64 => 16,
        }
    }

    fn decode(self, b: &[u8]) -> Complex32 {
        match self {
            RawFmt::Cu8 => sdr_core::iq::decode_cu8([b[0], b[1]]),
            RawFmt::Cs8 => Complex32::new(b[0] as i8 as f32 / 128.0, b[1] as i8 as f32 / 128.0),
            RawFmt::Cs16 => {
                let v = |i: usize| i16::from_le_bytes([b[i], b[i + 1]]) as f32 / 32768.0;
                Complex32::new(v(0), v(2))
            }
            RawFmt::Cs32 | RawFmt::Cs24 => {
                let full = if self == RawFmt::Cs24 { 8_388_608.0 } else { 2_147_483_648.0 };
                let v = |i: usize| i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as f32 / full;
                Complex32::new(v(0), v(4))
            }
            RawFmt::Cf32 => {
                let v = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
                Complex32::new(v(0), v(4))
            }
            RawFmt::Cf64 => {
                let v = |i: usize| f64::from_le_bytes(b[i..i + 8].try_into().unwrap()) as f32;
                Complex32::new(v(0), v(8))
            }
            RawFmt::Ru8 => Complex32::new((b[0] as f32 - 127.5) / 128.0, 0.0),
            RawFmt::Rs8 => Complex32::new(b[0] as i8 as f32 / 128.0, 0.0),
            RawFmt::Rs16 => Complex32::new(i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0, 0.0),
            RawFmt::Rf32 => Complex32::new(f32::from_le_bytes([b[0], b[1], b[2], b[3]]), 0.0),
        }
    }
}

enum Reader {
    Wav(hound::WavReader<Box<dyn Source>>),
    /// Samples after a header of this many bytes.
    Raw(Box<dyn Source>, RawFmt, Vec<u8>, u64),
}

impl Reader {
    fn raw(src: Box<dyn Source>, fmt: RawFmt) -> Result<Self> {
        Ok(Reader::Raw(src, fmt, Vec::new(), 0))
    }

    /// Samples in the file.
    fn len(&mut self) -> Result<u64> {
        match self {
            Reader::Wav(w) => Ok(w.duration() as u64),
            Reader::Raw(r, fmt, _, head) => {
                let n = r.seek(SeekFrom::End(0)).map_err(|e| Error::Device(e.to_string()))?;
                r.seek(SeekFrom::Start(*head)).map_err(|e| Error::Device(e.to_string()))?;
                Ok(n.saturating_sub(*head) / fmt.bytes_per_sample() as u64)
            }
        }
    }

    /// Goes to sample `n`.
    fn seek(&mut self, n: u64) -> Result<()> {
        match self {
            Reader::Wav(w) => w.seek(n.min(u32::MAX as u64) as u32),
            Reader::Raw(r, fmt, _, head) => r.seek(SeekFrom::Start(*head + n * fmt.bytes_per_sample() as u64)).map(drop),
        }
        .map_err(|e| Error::Device(e.to_string()))
    }

    /// Reads up to `buf.len()` samples without looping; 0 means end of file.
    fn read_once(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        let err = |e: &dyn std::fmt::Display| Error::Device(e.to_string());
        match self {
            Reader::Wav(w) => {
                let spec = w.spec();
                let mut n = 0;
                if spec.sample_format == hound::SampleFormat::Float {
                    let mut it = w.samples::<f32>();
                    while n < buf.len() {
                        let (Some(i), Some(q)) = (it.next(), it.next()) else { break };
                        buf[n] = Complex32::new(i.map_err(|e| err(&e))?, q.map_err(|e| err(&e))?);
                        n += 1;
                    }
                } else {
                    let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
                    let mut it = w.samples::<i32>();
                    while n < buf.len() {
                        let (Some(i), Some(q)) = (it.next(), it.next()) else { break };
                        buf[n] = Complex32::new(i.map_err(|e| err(&e))? as f32 * scale, q.map_err(|e| err(&e))? as f32 * scale);
                        n += 1;
                    }
                }
                Ok(n)
            }
            Reader::Raw(r, fmt, bytes, _) => {
                let bps = fmt.bytes_per_sample();
                bytes.resize(buf.len() * bps, 0);
                // Fill as many whole samples as the stream gives us.
                let mut got = 0;
                while got < bytes.len() {
                    match r.read(&mut bytes[got..]).map_err(|e| err(&e))? {
                        0 => break,
                        k => got += k,
                    }
                }
                let n = got / bps;
                for (s, b) in buf.iter_mut().zip(bytes.chunks_exact(bps)).take(n) {
                    *s = fmt.decode(b);
                }
                Ok(n)
            }
        }
    }

}

struct FileDevice {
    info: DeviceInfo,
    rate: f64,
    freq: f64,
    reader: Reader,
    /// Samples in the file, and the next one to play.
    len: u64,
    pos: u64,
    /// Plays this stretch (samples) over and over instead of the whole file.
    looped: Option<(u64, u64)>,
    annotations: Vec<Annotation>,
}

impl FileDevice {
    fn open(info: DeviceInfo, rate: f64, freq: f64, mut reader: Reader, annotations: Vec<Annotation>) -> Result<Box<dyn Device>> {
        let len = reader.len()?;
        Ok(Box::new(FileDevice { info, rate, freq, reader, len, pos: 0, looped: None, annotations }))
    }
}

impl Device for FileDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn sample_rate(&self) -> f64 {
        self.rate
    }
    fn set_sample_rate(&mut self, hz: f64) -> Result<()> {
        if hz != self.rate {
            return Err(Error::InvalidArgument("a recording's sample rate is fixed".into()));
        }
        Ok(())
    }
    fn frequency(&self) -> f64 {
        self.freq
    }
    fn set_frequency(&mut self, hz: f64) -> Result<()> {
        if hz != self.freq {
            return Err(Error::InvalidArgument("a recording cannot be retuned; move the channel instead".into()));
        }
        Ok(())
    }
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        let (start, end) = self.looped.unwrap_or((0, self.len));
        if self.pos >= end {
            self.reader.seek(start)?;
            self.pos = start;
        }
        let first = buf.len().min((end - self.pos) as usize);
        let mut n = self.reader.read_once(&mut buf[..first])?;
        self.pos += n as u64;
        if n < buf.len() {
            self.reader.seek(start)?;
            let more = (buf.len() - n).min((end - start) as usize);
            let k = self.reader.read_once(&mut buf[n..n + more])?;
            (n, self.pos) = (n + k, start + k as u64);
            if n == 0 {
                return Err(Error::Device(format!("{}: file has no samples", self.info.label)));
            }
        }
        Ok(n)
    }
    fn settings(&self) -> serde_json::Value {
        let s = |n: u64| n as f64 / self.rate;
        let notes: Vec<serde_json::Value> = self
            .annotations
            .iter()
            .map(|a| serde_json::json!({ "start_s": s(a.start), "length_s": s(a.count), "label": a.label, "lo_hz": a.lo_hz, "hi_hz": a.hi_hz }))
            .collect();
        let looped = self.looped.map(|(a, b)| serde_json::json!([s(a), s(b)]));
        serde_json::json!({ "position_s": s(self.pos), "length_s": s(self.len), "loop_s": looped, "annotations": notes })
    }
    fn set_settings(&mut self, v: serde_json::Value) -> Result<()> {
        // Other keys (a radio's gain or correction) mean nothing to a recording.
        if let Some(t) = v["seek_s"].as_f64() {
            let n = ((t.max(0.0) * self.rate) as u64).min(self.len.saturating_sub(1));
            self.reader.seek(n)?;
            self.pos = n;
        }
        if let Some(l) = v.get("loop_s") {
            let at = |t: &serde_json::Value| t.as_f64().map(|t| ((t.max(0.0) * self.rate) as u64).min(self.len));
            self.looped = match l.as_array().map(|a| a.iter().map(at).collect::<Vec<_>>()).as_deref() {
                Some([Some(a), Some(b)]) if a < b => Some((*a, *b)),
                None => None,
                _ => return Err(Error::InvalidArgument("loop_s is [start, end] in seconds with start before end, or null".into())),
            };
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(dev: &FileDevices, id: &str) -> Result<Box<dyn Device>> {
        dev.open(&DeviceInfo { driver: "file".into(), id: id.into(), label: String::new() })
    }

    #[test]
    fn raw_cu8_with_query_and_looping() {
        let dev = FileDevices::default();
        dev.add_bytes("a.cu8", vec![255, 0, 0, 255, 128, 128]);
        let mut d = open(&dev, "a.cu8?rate=2048000&freq=1e8").unwrap();
        assert_eq!((d.sample_rate(), d.frequency()), (2_048_000.0, 1e8));
        let mut buf = [Complex32::default(); 5];
        assert_eq!(d.read(&mut buf).unwrap(), 5);
        assert!((buf[0].re - 0.996).abs() < 0.01 && (buf[0].im + 0.996).abs() < 0.01);
        assert_eq!(buf[3], buf[0], "loops back to the start");
    }

    #[test]
    fn sdriq_header_rate_frequency_and_24_bits() {
        let head = |rate: u32, freq: u64, bits: u32| {
            let mut h: Vec<u8> = [&rate.to_le_bytes()[..], &freq.to_le_bytes(), &1_700_000_000_000u64.to_le_bytes(), &bits.to_le_bytes(), &[0; 4]].concat();
            h.extend((!sdr_dsp::crc::crc32_lsb(&h, 0xEDB8_8320, !0)).to_le_bytes());
            h
        };
        let dev = FileDevices::default();
        let mut f = head(48_000, 433_920_000, 16);
        f.extend([16384i16, -16384, 0, 8192].iter().flat_map(|v| v.to_le_bytes()));
        dev.add_bytes("cap.sdriq", f);
        let mut d = open(&dev, "cap.sdriq").unwrap();
        assert_eq!((d.sample_rate(), d.frequency()), (48_000.0, 433_920_000.0));
        let mut buf = [Complex32::default(); 3];
        assert_eq!(d.read(&mut buf).unwrap(), 3);
        assert_eq!((buf[0], buf[1], buf[2]), (Complex32::new(0.5, -0.5), Complex32::new(0.0, 0.25), Complex32::new(0.5, -0.5)));
        let mut f = head(1000, 1, 24);
        f.extend([4_194_304i32, -4_194_304].iter().flat_map(|v| v.to_le_bytes()));
        dev.add_bytes("deep.sdriq", f);
        let mut buf = [Complex32::default(); 1];
        open(&dev, "deep.sdriq").unwrap().read(&mut buf).unwrap();
        assert_eq!(buf[0], Complex32::new(0.5, -0.5));
        // A damaged header is refused.
        let mut f = head(1000, 1, 16);
        f[0] ^= 1;
        dev.add_bytes("bad.sdriq", f);
        assert!(open(&dev, "bad.sdriq").is_err());
    }

    #[test]
    fn loop_plays_one_stretch_over_and_over() {
        let dev = FileDevices::default();
        // Ten samples whose I counts 0..9, at 10 S/s.
        dev.add_bytes("n.cs8", (0..10u8).flat_map(|i| [i * 10, 0]).collect());
        let mut d = open(&dev, "n.cs8?rate=10").unwrap();
        d.set_settings(serde_json::json!({ "loop_s": [0.3, 0.6] })).unwrap();
        assert_eq!(d.settings()["loop_s"], serde_json::json!([0.3, 0.6]));
        let mut buf = [Complex32::default(); 8];
        // From the start to the loop's end, then back to its start.
        assert_eq!(d.read(&mut buf).unwrap(), 8);
        let i = |b: &[Complex32]| b.iter().map(|s| (s.re * 128.0 / 10.0).round() as u8).collect::<Vec<_>>();
        assert_eq!(i(&buf), [0, 1, 2, 3, 4, 5, 3, 4]);
        d.read(&mut buf[..3]).unwrap();
        assert_eq!(i(&buf[..3]), [5, 3, 4]);
        assert!(d.set_settings(serde_json::json!({ "loop_s": [0.6, 0.3] })).is_err());
        d.set_settings(serde_json::json!({ "loop_s": null })).unwrap();
        assert!(d.settings()["loop_s"].is_null());
    }

    #[test]
    fn wav_header_and_sdrpp_name() {
        let mut bytes = Cursor::new(Vec::new());
        let spec = hound::WavSpec { channels: 2, sample_rate: 250_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::new(&mut bytes, spec).unwrap();
        for v in [16384i16, -16384, 0, 32767] {
            w.write_sample(v).unwrap();
        }
        w.finalize().unwrap();
        let dev = FileDevices::default();
        dev.add_bytes("baseband_145500000Hz_12-00-00.wav", bytes.into_inner());
        let mut d = open(&dev, "baseband_145500000Hz_12-00-00.wav").unwrap();
        assert_eq!((d.sample_rate(), d.frequency()), (250_000.0, 145_500_000.0));
        let mut buf = [Complex32::default(); 2];
        d.read(&mut buf).unwrap();
        assert_eq!(buf[0], Complex32::new(0.5, -0.5));
    }

    #[test]
    fn wav_auxi_and_hdsdr_name() {
        // A 2-channel WAV with an `auxi` chunk (HDSDR-style) carrying CenterFreq = 100 MHz.
        let mut auxi = [0u8; 36];
        auxi[32..36].copy_from_slice(&100_000_000u32.to_le_bytes());
        let mut fmt = Vec::new();
        for v in [1u16, 2] {
            fmt.extend_from_slice(&v.to_le_bytes()); // PCM, 2 channels
        }
        fmt.extend_from_slice(&48_000u32.to_le_bytes()); // sample rate
        fmt.extend_from_slice(&(48_000u32 * 4).to_le_bytes()); // byte rate
        for v in [4u16, 16] {
            fmt.extend_from_slice(&v.to_le_bytes()); // block align, bits per sample
        }
        let data: Vec<u8> = [16384i16, -16384, 0, 32767].iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut body = Vec::new();
        for (id, chunk) in [(b"auxi", &auxi[..]), (b"fmt ", &fmt[..]), (b"data", &data[..])] {
            body.extend_from_slice(id);
            body.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            body.extend_from_slice(chunk);
        }
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&((4 + body.len()) as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(&body);

        let dev = FileDevices::default();
        // The name says 7075 kHz, so it wins over the auxi chunk's 100 MHz.
        dev.add_bytes("HDSDR_20240101_120000Z_7075kHz_RF.wav", wav.clone());
        let d = open(&dev, "HDSDR_20240101_120000Z_7075kHz_RF.wav").unwrap();
        assert_eq!((d.sample_rate(), d.frequency()), (48_000.0, 7_075_000.0));
        // With no frequency in the name, the auxi chunk gives it.
        dev.add_bytes("capture.wav", wav);
        assert_eq!(open(&dev, "capture.wav").unwrap().frequency(), 100_000_000.0);
    }

    #[test]
    fn urh_names_count_bits_per_sample() {
        // URH's complex16s is 8-bit signed I and Q (HackRF's cs8), not 16-bit.
        let dev = FileDevices::default();
        dev.add_bytes("b.complex16s", vec![64, 0xC0]);
        let mut buf = [Complex32::default(); 1];
        open(&dev, "b.complex16s?rate=1000").unwrap().read(&mut buf).unwrap();
        assert!((buf[0].re - 0.5).abs() < 0.01 && (buf[0].im + 0.5).abs() < 0.01, "{:?}", buf[0]);
    }

    #[test]
    fn gqrx_name_and_errors() {
        assert_eq!(from_file_name("/x/gqrx_20240101_120000_433920000_2000000_fc.raw"), (Some(433_920_000.0), Some(2_000_000.0)));
        let dev = FileDevices::default();
        dev.add_bytes("x.cu8", vec![]);
        assert!(open(&dev, "x.cu8").is_err(), "no rate");
        let mut d = open(&dev, "x.cu8?rate=1000").unwrap();
        assert!(d.read(&mut [Complex32::default(); 4]).is_err(), "empty file");
        assert!(open(&dev, "/does/not/exist.cu8?rate=1").is_err());
    }

    #[test]
    fn sigmf_pair_with_annotations() {
        let dev = FileDevices::default();
        let meta = r#"{"global": {"core:datatype": "ci16_le", "core:sample_rate": 4, "core:version": "1.0.0"},
            "captures": [{"core:sample_start": 0, "core:frequency": 433920000}],
            "annotations": [{"core:sample_start": 2, "core:sample_count": 2, "core:label": "remote", "core:freq_lower_edge": 433.9e6, "core:freq_upper_edge": 433.94e6}]}"#;
        dev.add_bytes("cap.sigmf-meta", meta.as_bytes().to_vec());
        let samples: Vec<u8> = [16384i16, 0, 0, -16384, 1, 1, 2, 2].iter().flat_map(|v| v.to_le_bytes()).collect();
        dev.add_bytes("cap.sigmf-data", samples);
        let mut d = open(&dev, "cap.sigmf-meta").unwrap();
        assert_eq!((d.sample_rate(), d.frequency()), (4.0, 433_920_000.0));
        let mut buf = [Complex32::default(); 1];
        d.read(&mut buf).unwrap();
        assert_eq!(buf[0], Complex32::new(0.5, 0.0));
        let s = d.settings();
        assert_eq!((s["position_s"].as_f64(), s["length_s"].as_f64()), (Some(0.25), Some(1.0)));
        assert_eq!(s["annotations"][0]["label"], "remote");
        assert_eq!(s["annotations"][0]["start_s"], 0.5);
        // Seeking: to sample 1, and ignoring a radio's settings.
        d.set_settings(serde_json::json!({ "seek_s": 0.25, "gain_db": 20 })).unwrap();
        d.read(&mut buf).unwrap();
        assert_eq!(buf[0], Complex32::new(0.0, -0.5));
        assert!(sigmf_meta(br#"{"global": {"core:datatype": "ci16_be"}}"#).is_err());
        assert!(sigmf_meta(b"not json").is_err());
        dev.add_bytes("lone.sigmf-meta", meta.as_bytes().to_vec());
        assert!(open(&dev, "lone.sigmf-meta").is_err(), "no data file");
    }

    #[test]
    fn sigmf_written_plays_back() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("rustsdr-sigmf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("rx");
        let (data, mut f) = create_sigmf(&base).unwrap();
        write_sigmf_meta(&data, 48_000.0, 145.8e6, "receiver 1").unwrap();
        let mut b = Vec::new();
        sdr_core::iq::encode(sdr_core::iq::IqFormat::Cf32, &[Complex32::new(0.25, -0.5)], &mut b);
        f.write_all(&b).unwrap();
        drop(f);
        let (again, _) = create_sigmf(&base).unwrap();
        assert!(again.ends_with("rx-2.sigmf-data"), "{again:?}");
        let mut d = open(&FileDevices::default(), data.with_extension("sigmf-meta").to_str().unwrap()).unwrap();
        assert_eq!((d.sample_rate(), d.frequency()), (48_000.0, 145.8e6));
        let mut buf = [Complex32::default(); 1];
        d.read(&mut buf).unwrap();
        assert_eq!(buf[0], Complex32::new(0.25, -0.5));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wide_and_real_formats() {
        let dev = FileDevices::default();
        dev.add_bytes("a.cs32", [1i32 << 30, -(1 << 30)].iter().flat_map(|v| v.to_le_bytes()).collect());
        dev.add_bytes("a.cf64", [0.25f64, -0.75].iter().flat_map(|v| v.to_le_bytes()).collect());
        dev.add_bytes("a.ri16", [16384i16, -16384].iter().flat_map(|v| v.to_le_bytes()).collect());
        dev.add_bytes("a.f32", 0.125f32.to_le_bytes().to_vec());
        dev.add_bytes("a.bin", vec![0, 255]);
        let first = |id: &str| {
            let mut buf = [Complex32::default(); 1];
            open(&dev, id).unwrap().read(&mut buf).unwrap();
            buf[0]
        };
        assert_eq!(first("a.cs32?rate=1"), Complex32::new(0.5, -0.5));
        assert_eq!(first("a.cf64?rate=1"), Complex32::new(0.25, -0.75));
        assert_eq!(first("a.ri16?rate=1"), Complex32::new(0.5, 0.0));
        assert_eq!(first("a.f32?rate=1"), Complex32::new(0.125, 0.0));
        assert!((first("a.bin?rate=1&fmt=ru8").re + 0.996).abs() < 0.01);
        assert!(open(&dev, "a.bin?rate=1").is_err(), "unknown format");
        assert_eq!(open(&dev, "a.ri16?rate=2").unwrap().settings()["length_s"], 1.0);
    }
}
