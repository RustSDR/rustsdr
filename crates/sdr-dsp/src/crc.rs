//! CRC-16, CRC-24 and CRC-32 shared by the decoders. Any final inversion or XOR is left to the caller.

/// MSB-first CRC-16 over bits (`poly` unreflected, e.g. 0x1021), from `init`, no final XOR.
pub fn crc16_bits(bits: impl IntoIterator<Item = bool>, poly: u16, init: u16) -> u16 {
    bits.into_iter().fold(init, |c, b| if (c >> 15 == 1) ^ b { (c << 1) ^ poly } else { c << 1 })
}

/// MSB-first CRC-16 over bytes (each byte MSB first), from `init`, no final XOR.
pub fn crc16(data: &[u8], poly: u16, init: u16) -> u16 {
    crc16_bits(data.iter().flat_map(|&b| (0..8).rev().map(move |i| b >> i & 1 == 1)), poly, init)
}

/// Reflected (LSB-first) CRC-16 over bytes; `poly` reflected (0x8408 for x^16 + x^12 + x^5 + 1),
/// from `init`, no final XOR.
pub fn crc16_lsb(data: &[u8], poly: u16, init: u16) -> u16 {
    data.iter().fold(init, |mut c, &b| {
        c ^= b as u16;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ poly } else { c >> 1 };
        }
        c
    })
}

/// MSB-first CRC-24 over bits (`poly` without the x^24 term, e.g. 0x864CFB), from `init`, no final XOR.
pub fn crc24_bits(bits: impl IntoIterator<Item = bool>, poly: u32, init: u32) -> u32 {
    bits.into_iter().fold(init, |c, b| (if (c >> 23 & 1 == 1) ^ b { (c << 1) ^ poly } else { c << 1 }) & 0xFF_FFFF)
}

/// MSB-first CRC-32 over bytes (`poly` unreflected, e.g. 0x04C11DB7), from `init`, no final XOR.
pub fn crc32(data: &[u8], poly: u32, init: u32) -> u32 {
    data.iter().fold(init, |mut c, &b| {
        c ^= (b as u32) << 24;
        for _ in 0..8 {
            c = if c >> 31 == 1 { (c << 1) ^ poly } else { c << 1 };
        }
        c
    })
}

/// Reflected (LSB-first) CRC-32 over bytes; `poly` reflected (0xEDB88320), from `init`, no final XOR.
pub fn crc32_lsb(data: &[u8], poly: u32, init: u32) -> u32 {
    data.iter().fold(init, |mut c, &b| {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ poly } else { c >> 1 };
        }
        c
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The catalogue check values for "123456789".
    #[test]
    fn check_values() {
        let d = b"123456789";
        assert_eq!(crc16(d, 0x1021, 0xFFFF), 0x29B1); // CCITT-FALSE
        assert_eq!(crc16(d, 0x1021, 0), 0x31C3); // XMODEM
        assert_eq!(!crc16_lsb(d, 0x8408, 0xFFFF), 0x906E); // X.25
        assert_eq!(crc16_lsb(d, 0x8408, 0), 0x2189); // KERMIT
        assert_eq!(!crc32_lsb(d, 0xEDB8_8320, !0), 0xCBF4_3926); // ISO-HDLC (zip, Ethernet)
        assert_eq!(crc32(d, 0x04C1_1DB7, !0), 0x0376_E6E7); // MPEG-2
        let bits = || d.iter().flat_map(|&b| (0..8).rev().map(move |i| b >> i & 1 == 1));
        assert_eq!(crc24_bits(bits(), 0x86_4CFB, 0), 0xCD_E703); // LTE-A
        assert_eq!(crc24_bits(bits(), 0x80_0063, 0), 0x23_EF52); // LTE-B
    }
}
