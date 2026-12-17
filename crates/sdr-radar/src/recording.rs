//! Multi-channel recordings (`rustsdr record --coherent`): interleaved little-endian cf32 —
//! per sample instant, one I/Q pair of f32 for each channel in order — plus a JSON sidecar
//! `<file>.json` (SigMF-style fields, not the SigMF schema).

use sdr_core::Complex32;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub const FORMAT: &str = "cf32-interleaved";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sidecar {
    pub format: String,
    pub sample_rate: f64,
    /// Centre frequency of each channel, Hz (all equal in coherent mode).
    pub frequencies: Vec<f64>,
    pub channels: usize,
    /// "coherent" or "synchronised".
    pub mode: String,
    /// Recording start, Unix seconds.
    pub start_unix_s: f64,
    /// The device's calibration at the start (offsets, phases, coherence per channel).
    pub calibration: serde_json::Value,
}

/// `rec.cf32` → `rec.cf32.json`.
pub fn sidecar_path(data: &Path) -> PathBuf {
    let mut p = data.as_os_str().to_owned();
    p.push(".json");
    p.into()
}

pub fn write_block(w: &mut impl Write, bufs: &[&[Complex32]], n: usize) -> io::Result<()> {
    let mut bytes = Vec::with_capacity(n * bufs.len() * 8);
    for i in 0..n {
        for b in bufs {
            bytes.extend(b[i].re.to_le_bytes());
            bytes.extend(b[i].im.to_le_bytes());
        }
    }
    w.write_all(&bytes)
}

/// Reads up to `n` samples per channel; fewer (possibly none) at the end of the file.
pub fn read_block(r: &mut impl Read, channels: usize, n: usize) -> io::Result<Vec<Vec<Complex32>>> {
    let mut bytes = Vec::with_capacity(n * channels * 8);
    r.take((n * channels * 8) as u64).read_to_end(&mut bytes)?;
    let mut out = vec![Vec::with_capacity(n); channels];
    for (i, f) in bytes.as_chunks::<8>().0.iter().enumerate() {
        let v = |o: usize| f32::from_le_bytes([f[o], f[o + 1], f[o + 2], f[o + 3]]);
        out[i % channels].push(Complex32::new(v(0), v(4)));
    }
    let whole = out.iter().map(Vec::len).min().unwrap_or(0);
    out.iter_mut().for_each(|c| c.truncate(whole));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let a: Vec<Complex32> = (0..10)
            .map(|i| Complex32::new(i as f32, -(i as f32)))
            .collect();
        let b: Vec<Complex32> = (0..10)
            .map(|i| Complex32::new(0.5, i as f32 * 0.25))
            .collect();
        let mut file = Vec::new();
        write_block(&mut file, &[&a, &b], 10).unwrap();
        assert_eq!(file.len(), 10 * 2 * 8);
        let mut r = &file[..];
        let first = read_block(&mut r, 2, 6).unwrap();
        let rest = read_block(&mut r, 2, 6).unwrap();
        assert_eq!([&first[0][..], &rest[0][..]].concat(), a);
        assert_eq!([&first[1][..], &rest[1][..]].concat(), b);
        assert!(read_block(&mut r, 2, 6).unwrap()[0].is_empty());

        let meta = Sidecar {
            format: FORMAT.into(),
            sample_rate: 2.4e6,
            frequencies: vec![99.9e6; 2],
            channels: 2,
            mode: "coherent".into(),
            start_unix_s: 1.7e9,
            calibration: serde_json::json!([{ "offset": 3, "phase_rad": 0.5 }]),
        };
        let text = serde_json::to_string(&meta).unwrap();
        assert_eq!(serde_json::from_str::<Sidecar>(&text).unwrap(), meta);
        assert_eq!(
            sidecar_path(Path::new("x/rec.cf32")),
            Path::new("x/rec.cf32.json")
        );
    }
}
