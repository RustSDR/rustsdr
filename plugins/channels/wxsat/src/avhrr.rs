//! AVHRR/3 lines as NOAA HRPT and MetOp AHRPT carry them: 2048 earth-view pixels with the five
//! channels interleaved pixel by pixel as 10-bit words (NOAA KLM User's Guide §4.1.3; SatDump
//! `instruments/avhrr/avhrr_reader.cpp`, GPL-3.0). Channel 3 is 3A or 3B, whichever the satellite
//! is sending.

use crate::lrpt::Row;

pub const WIDTH: usize = 2048;

/// Five 2048-px 8-bit rows (`apid` = AVHRR channel 1..5) from the earth-view words at `words[0]`.
pub fn rows(words: &[u16], line: u32, out: &mut Vec<Row>) {
    for c in 0..5 {
        out.push(Row {
            apid: c as u16 + 1,
            line,
            pixels: (0..WIDTH).map(|i| (words[i * 5 + c] >> 2) as u8).collect(),
            time: None,
        });
    }
}

/// 10-bit words, most significant bit first, from packed bytes.
pub fn words10(bytes: &[u8]) -> Vec<u16> {
    let bits = bytes.len() * 8;
    (0..bits / 10)
        .map(|w| (0..10).fold(0u16, |a, k| a << 1 | (bytes[(w * 10 + k) / 8] >> (7 - (w * 10 + k) % 8) & 1) as u16))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_bit_words_unpack() {
        // 0x3FF, 0x000, 0x155, 0x2AA → 11111111 11000000 00000101 01010110 10101010
        assert_eq!(words10(&[0xFF, 0xC0, 0x05, 0x56, 0xAA]), [0x3FF, 0x000, 0x155, 0x2AA]);
        assert!(words10(&[0xFF]).is_empty(), "a part word is dropped");
    }
}
