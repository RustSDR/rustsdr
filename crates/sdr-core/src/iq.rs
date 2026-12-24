//! Raw interleaved IQ as written to files and sent over rtl_tcp: cu8, cs8, cs16 (little-endian), cf32.

use crate::Complex32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IqFormat {
    Cu8,
    Cs8,
    Cs16,
    Cf32,
}

impl IqFormat {
    /// From a file extension or `fmt=` value ("cu8", "cs8", "cs16", "cf32"), any case.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "cu8" => Self::Cu8,
            "cs8" => Self::Cs8,
            "cs16" => Self::Cs16,
            "cf32" => Self::Cf32,
            _ => return None,
        })
    }

    /// Bytes per complex sample.
    pub fn bytes_per_sample(self) -> usize {
        match self {
            Self::Cu8 | Self::Cs8 => 2,
            Self::Cs16 => 4,
            Self::Cf32 => 8,
        }
    }
}

/// Appends `samples` to `out` in `fmt`.
pub fn encode(fmt: IqFormat, samples: &[Complex32], out: &mut Vec<u8>) {
    out.reserve(samples.len() * fmt.bytes_per_sample());
    for s in samples {
        match fmt {
            IqFormat::Cu8 => out.extend([
                (s.re * 127.5 + 127.5).clamp(0.0, 255.0) as u8,
                (s.im * 127.5 + 127.5).clamp(0.0, 255.0) as u8,
            ]),
            // Rounded, not truncated: truncation moved every HackRF level one step towards zero
            // (±1 became 0), and a weak DAB block recorded that way no longer synchronised.
            IqFormat::Cs8 => out.extend([
                (s.re * 127.0).round().clamp(-128.0, 127.0) as i8 as u8,
                (s.im * 127.0).round().clamp(-128.0, 127.0) as i8 as u8,
            ]),
            IqFormat::Cs16 => out.extend(
                ((s.re * 32767.0).round() as i16)
                    .to_le_bytes()
                    .into_iter()
                    .chain(((s.im * 32767.0).round() as i16).to_le_bytes()),
            ),
            IqFormat::Cf32 => out.extend(s.re.to_le_bytes().into_iter().chain(s.im.to_le_bytes())),
        }
    }
}

/// One cu8 sample: zero at 127.5, so 0 and 255 map to -1 and +1 (the inverse of `encode`).
pub fn decode_cu8(iq: [u8; 2]) -> Complex32 {
    Complex32::new((iq[0] as f32 - 127.5) / 127.5, (iq[1] as f32 - 127.5) / 127.5)
}

/// One sample in `fmt` from its first `fmt.bytes_per_sample()` bytes (the inverse of `encode`).
pub fn decode(fmt: IqFormat, b: &[u8]) -> Complex32 {
    match fmt {
        IqFormat::Cu8 => decode_cu8([b[0], b[1]]),
        IqFormat::Cs8 => Complex32::new(b[0] as i8 as f32 / 127.0, b[1] as i8 as f32 / 127.0),
        IqFormat::Cs16 => Complex32::new(i16::from_le_bytes([b[0], b[1]]) as f32 / 32767.0, i16::from_le_bytes([b[2], b[3]]) as f32 / 32767.0),
        IqFormat::Cf32 => Complex32::new(f32::from_le_bytes([b[0], b[1], b[2], b[3]]), f32::from_le_bytes([b[4], b[5], b[6], b[7]])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_each_format() {
        let s = [Complex32::new(1.0, -1.0), Complex32::new(0.0, 0.5), Complex32::new(2.0, -2.0)];
        let enc = |f| {
            let mut v = vec![9];
            encode(f, &s, &mut v);
            v
        };
        assert_eq!(enc(IqFormat::Cu8), [9, 255, 0, 127, 191, 255, 0]);
        assert_eq!(enc(IqFormat::Cs8), [9, 127, 129, 0, 64, 127, 128]);
        assert_eq!(enc(IqFormat::Cs16), [9, 0xff, 0x7f, 0x01, 0x80, 0, 0, 0x00, 0x40, 0xff, 0x7f, 0x00, 0x80]);
        assert_eq!(&enc(IqFormat::Cf32)[1..9], [1.0f32.to_le_bytes(), (-1.0f32).to_le_bytes()].concat());
        assert_eq!(IqFormat::parse("CS16"), Some(IqFormat::Cs16));
        assert_eq!(IqFormat::parse("raw"), None);
        for f in [IqFormat::Cs8, IqFormat::Cs16, IqFormat::Cf32] {
            let b = enc(f);
            let n = f.bytes_per_sample();
            assert!((decode(f, &b[1 + n..]) - s[1]).norm() < 0.01, "{f:?}");
        }
    }

    /// A HackRF's levels (n/128) survive a .cs8 recording up to ±64.
    #[test]
    fn hackrf_levels_survive_cs8() {
        for n in -64..=64i8 {
            let mut v = Vec::new();
            encode(IqFormat::Cs8, &[Complex32::new(n as f32 / 128.0, -(n as f32) / 128.0)], &mut v);
            assert_eq!(v, [n as u8, (-n) as u8], "{n}");
        }
    }

    #[test]
    fn cu8_round_trips_exactly() {
        for b in 0..=255u8 {
            let mut v = Vec::new();
            encode(IqFormat::Cu8, &[decode_cu8([b, 255 - b])], &mut v);
            assert_eq!(v, [b, 255 - b]);
        }
    }
}
