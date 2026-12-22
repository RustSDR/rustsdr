//! IQ file playback. Loops at end of file. Pacing to real time is the frontend's job.
//!
//! Device id: a path or an in-memory name (browser uploads), optionally followed by
//! `?rate=2048000&freq=100000000&fmt=cu8`. Missing values are taken from the WAV header or from
//! the file name: `..._100000000Hz_...` (SDR++) or `gqrx_<date>_<time>_<freq>_<rate>_fc.raw` (gqrx).

use sdr_core::{Complex32, Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};
use std::collections::HashMap;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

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
        let (name, query) = info.id.split_once('?').unwrap_or((&info.id, ""));
        let param = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')).map(str::to_string);
        let mem = self.memory.lock().unwrap().get(name).cloned();
        let src: Box<dyn Source> = match mem {
            Some(b) => Box::new(Cursor::new(Bytes(b))),
            None => Box::new(BufReader::new(std::fs::File::open(name).map_err(|e| Error::Device(format!("{name}: {e}")))?)),
        };
        let (name_freq, name_rate) = from_file_name(name);
        let freq = param("freq").and_then(|v| v.parse().ok()).or(name_freq).unwrap_or(0.0);
        let rate_param = param("rate").and_then(|v| v.parse().ok()).or(name_rate);
        let lower = name.to_lowercase();

        let (reader, rate) = if lower.ends_with(".wav") {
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
                other => return Err(Error::Device(format!("{name}: unknown IQ format '{other}', add ?fmt=cu8|cs8|cs16|cf32"))),
            };
            let rate = rate_param.ok_or_else(|| Error::Device(format!("{name}: sample rate unknown, add ?rate=<Hz>")))?;
            (Reader::Raw(src, fmt, Vec::new()), rate)
        };
        let info = DeviceInfo { driver: "file".into(), id: info.id.clone(), label: name.rsplit(['/', '\\']).next().unwrap_or(name).to_string() };
        Ok(Box::new(FileDevice { info, rate, freq, reader }))
    }
}

/// (center frequency, sample rate) from SDR++ or gqrx recording names.
fn from_file_name(path: &str) -> (Option<f64>, Option<f64>) {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let parts: Vec<&str> = name.split(['_', '.']).collect();
    if parts.first() == Some(&"gqrx") && parts.len() >= 6 {
        return (parts[3].parse().ok(), parts[4].parse().ok());
    }
    let freq = parts.iter().find_map(|p| p.strip_suffix("Hz")?.parse().ok());
    (freq, None)
}

#[derive(Clone, Copy)]
enum RawFmt {
    Cu8,
    Cs8,
    Cs16,
    Cf32,
}

impl RawFmt {
    fn bytes_per_sample(self) -> usize {
        match self {
            RawFmt::Cu8 | RawFmt::Cs8 => 2,
            RawFmt::Cs16 => 4,
            RawFmt::Cf32 => 8,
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
            RawFmt::Cf32 => {
                let v = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
                Complex32::new(v(0), v(4))
            }
        }
    }
}

enum Reader {
    Wav(hound::WavReader<Box<dyn Source>>),
    Raw(Box<dyn Source>, RawFmt, Vec<u8>),
}

impl Reader {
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
            Reader::Raw(r, fmt, bytes) => {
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

    fn rewind(&mut self) -> Result<()> {
        match self {
            Reader::Wav(w) => w.seek(0),
            Reader::Raw(r, ..) => r.seek(SeekFrom::Start(0)).map(drop),
        }
        .map_err(|e| Error::Device(e.to_string()))
    }
}

struct FileDevice {
    info: DeviceInfo,
    rate: f64,
    freq: f64,
    reader: Reader,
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
        let mut n = self.reader.read_once(buf)?;
        if n < buf.len() {
            self.reader.rewind()?;
            n += self.reader.read_once(&mut buf[n..])?;
            if n == 0 {
                return Err(Error::Device(format!("{}: file has no samples", self.info.label)));
            }
        }
        Ok(n)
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
}
