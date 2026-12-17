//! ACARS air-ground character protocol (ARINC 618): 7-bit characters with odd parity, the block
//! from the mode character to ETX/ETB, and its block check sequence (BCS, CRC-16).

pub const SOH: u8 = 0x01;
pub const STX: u8 = 0x02;
pub const ETX: u8 = 0x03;
pub const ETB: u8 = 0x17;
pub const SYN: u8 = 0x16;
pub const DEL: u8 = 0x7F;
pub const NAK: u8 = 0x15;

/// One ACARS block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub mode: char,
    /// Aircraft registration, without the leading dots that pad it to 7 characters.
    pub reg: String,
    /// Technical acknowledgement character (NAK = none).
    pub ack: char,
    pub label: String,
    /// Block identifier: '0'–'9' from the aircraft (downlink), letters from the ground.
    pub block: char,
    /// Downlink only: message sequence number (4 characters) and flight id (6 characters).
    pub msg_no: String,
    pub flight: String,
    pub text: String,
    /// Ended with ETB: more blocks of this message follow.
    pub more: bool,
}

impl Message {
    /// A downlink (aircraft → ground) block.
    pub fn downlink(reg: &str, flight: &str, label: &str, msg_no: &str, text: &str) -> Self {
        Self {
            mode: '2',
            reg: reg.into(),
            ack: NAK as char,
            label: label.into(),
            block: '1',
            msg_no: msg_no.into(),
            flight: flight.into(),
            text: text.into(),
            more: false,
        }
    }

    pub fn is_downlink(&self) -> bool {
        self.block.is_ascii_digit()
    }
}

/// `c` with its odd-parity bit (bit 8) set as needed.
pub fn with_parity(c: u8) -> u8 {
    let c = c & 0x7F;
    if c.count_ones().is_multiple_of(2) { c | 0x80 } else { c }
}

pub fn parity_ok(c: u8) -> bool {
    c.count_ones() % 2 == 1
}

/// BCS: CRC-16 with polynomial x^16 + x^12 + x^5 + 1, bits taken lsb first (the order they are sent), initial value 0.
// shortcut: bit order and initial value follow the public description of ARINC 618, checked only against our own encoder; confirm on a real recording.
pub fn crc16(data: &[u8]) -> u16 {
    sdr_dsp::crc::crc16_lsb(data, 0x8408, 0)
}

/// The block from the mode character to ETX/ETB, with parity, followed by the two BCS octets.
pub fn encode(m: &Message) -> Vec<u8> {
    let mut s = Vec::new();
    s.push(m.mode as u8);
    s.extend(format!("{:.>7}", m.reg).bytes().take(7));
    s.push(m.ack as u8);
    s.extend(format!("{:<2}", m.label).bytes().take(2));
    s.push(m.block as u8);
    let body = if m.is_downlink() {
        format!("{:<4}{:<6}{}", m.msg_no, m.flight, m.text)
    } else {
        m.text.clone()
    };
    if !body.is_empty() {
        s.push(STX);
        s.extend(body.bytes());
    }
    s.push(if m.more { ETB } else { ETX });
    let mut out: Vec<u8> = s.into_iter().map(with_parity).collect();
    let crc = crc16(&out);
    out.extend(crc.to_le_bytes());
    out
}

/// Parses a block from the mode character through ETX/ETB and the two BCS octets. Returns the
/// message and whether the BCS matched; a single bit error in a character with bad parity is
/// repaired. `None` when the block is too short or not ACARS.
pub fn decode(block: &[u8]) -> Option<(Message, bool)> {
    let end = block.iter().position(|&c| matches!(c & 0x7F, ETX | ETB))?;
    if end < 12 || block.len() < end + 3 {
        return None;
    }
    let mut chars = block[..=end].to_vec();
    let bcs = u16::from_le_bytes([block[end + 1], block[end + 2]]);
    let mut ok = crc16(&chars) == bcs;
    if !ok {
        let bad: Vec<usize> = (0..end).filter(|&i| !parity_ok(chars[i])).collect();
        if let [i] = bad[..] {
            for bit in 0..8 {
                chars[i] ^= 1 << bit;
                if crc16(&chars) == bcs {
                    ok = true;
                    break;
                }
                chars[i] ^= 1 << bit;
            }
        }
    }
    let t: Vec<u8> = chars.iter().map(|c| c & 0x7F).collect();
    let printable = |b: &[u8]| -> String {
        b.iter().map(|&c| if (0x20..0x7F).contains(&c) || c == b'\r' || c == b'\n' { c as char } else { '.' }).collect()
    };
    let mut m = Message {
        mode: t[0] as char,
        reg: printable(&t[1..8]).trim_start_matches('.').trim().to_string(),
        ack: t[8] as char,
        // The label of a general response is "_" DEL, written "_d".
        label: t[9..11].iter().map(|&c| if c == DEL { 'd' } else { c as char }).collect(),
        block: t[11] as char,
        more: t[end] == ETB,
        ..Default::default()
    };
    if t[12] == STX {
        let body = &t[13..end];
        if m.is_downlink() && body.len() >= 10 {
            m.msg_no = printable(&body[..4]).trim().to_string();
            m.flight = printable(&body[4..10]).trim().to_string();
            m.text = printable(&body[10..]);
        } else {
            m.text = printable(body);
        }
    }
    Some((m, ok))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parity_is_odd() {
        for c in 0..128u8 {
            assert!(parity_ok(with_parity(c)), "{c}");
            assert_eq!(with_parity(c) & 0x7F, c);
        }
        assert_eq!(with_parity(SYN), 0x16);
        assert_eq!(with_parity(b'+'), 0xAB);
        assert_eq!(with_parity(ETX), 0x83);
    }

    #[test]
    fn crc_detects_and_parity_repairs() {
        // CRC-16/KERMIT check value.
        assert_eq!(crc16(b"123456789"), 0x2189);
        let m = Message::downlink("OY-RSA", "SK1234", "H1", "M01A", "HELLO FROM THE DEMO");
        let b = encode(&m);
        assert_eq!(decode(&b), Some((m.clone(), true)));
        for (i, bit) in [(3, 0), (20, 6), (12, 7)] {
            let mut bad = b.clone();
            bad[i] ^= 1 << bit;
            assert_eq!(decode(&bad), Some((m.clone(), true)), "{i} {bit}");
        }
        // Two errors: reported, not hidden.
        let mut bad = b.clone();
        bad[20] ^= 1;
        bad[21] ^= 1;
        assert!(!decode(&bad).unwrap().1);
    }

    #[test]
    fn uplink_and_empty_blocks() {
        let up = Message { mode: '2', reg: "D-ARSD".into(), ack: NAK as char, label: "_d".into(), block: 'A', ..Default::default() };
        let mut b = encode(&up);
        b[10] = with_parity(DEL);
        let crc = crc16(&b[..b.len() - 2]);
        let n = b.len();
        b[n - 2..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(decode(&b), Some((up.clone(), true)));
        let up = Message { text: "CLEARED TO EKCH".into(), label: "C1".into(), more: true, ..up };
        assert_eq!(decode(&encode(&up)), Some((up, true)));
        assert!(decode(&[b'2', ETX, 0, 0]).is_none());
    }
}
