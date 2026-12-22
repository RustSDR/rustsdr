//! KISS TNC framing (Chepponis and Karn's KISS description): FEND-delimited frames, FESC escapes,
//! a type byte (high nibble port, low nibble command) and the parameter commands.

pub const FEND: u8 = 0xC0;
pub const FESC: u8 = 0xDB;
pub const TFEND: u8 = 0xDC;
pub const TFESC: u8 = 0xDD;

/// One KISS frame from the host.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// An AX.25 frame (without FCS) to send on `port`.
    Data { port: u8, frame: Vec<u8> },
    /// Keyup delay in 10 ms units.
    TxDelay(u8),
    /// p-persistence: send with probability (p + 1) / 256.
    Persistence(u8),
    /// Slot time in 10 ms units.
    SlotTime(u8),
    /// Hold after the frame in 10 ms units.
    TxTail(u8),
    FullDuplex(bool),
    SetHardware(Vec<u8>),
    /// Leave KISS mode (0xFF).
    Return,
}

/// A data frame for the host: FEND, type 0 (port 0, data), the escaped frame, FEND.
pub fn encode(frame: &[u8]) -> Vec<u8> {
    let mut out = vec![FEND, 0x00];
    for &b in frame {
        match b {
            FEND => out.extend([FESC, TFEND]),
            FESC => out.extend([FESC, TFESC]),
            b => out.push(b),
        }
    }
    out.push(FEND);
    out
}

/// Turns the byte stream from a host into commands.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
    esc: bool,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Command> {
        let mut out = Vec::new();
        for &b in bytes {
            match (b, self.esc) {
                (FEND, _) => {
                    self.esc = false;
                    let f = std::mem::take(&mut self.buf);
                    out.extend(parse(&f));
                }
                (FESC, false) => self.esc = true,
                (TFEND | TFESC, true) => {
                    self.esc = false;
                    self.buf.push(if b == TFEND { FEND } else { FESC });
                }
                // Bad escape: dropped, as the KISS description says.
                (_, true) => self.esc = false,
                (b, false) => {
                    // A runaway frame (no FEND) is cut off rather than grown without end.
                    if self.buf.len() < 2048 {
                        self.buf.push(b);
                    }
                }
            }
        }
        out
    }
}

fn parse(f: &[u8]) -> Option<Command> {
    let (&t, rest) = f.split_first()?;
    let arg = rest.first().copied();
    Some(match (t, t & 0x0F) {
        (0xFF, _) => Command::Return,
        (_, 0) if rest.is_empty() => return None,
        (_, 0) => Command::Data { port: t >> 4, frame: rest.to_vec() },
        (_, 1) => Command::TxDelay(arg?),
        (_, 2) => Command::Persistence(arg?),
        (_, 3) => Command::SlotTime(arg?),
        (_, 4) => Command::TxTail(arg?),
        (_, 5) => Command::FullDuplex(arg? != 0),
        (_, 6) => Command::SetHardware(rest.to_vec()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_round_trip() {
        let frame = [1, FEND, 2, FESC, 3];
        let wire = encode(&frame);
        assert_eq!(wire, [FEND, 0, 1, FESC, TFEND, 2, FESC, TFESC, 3, FEND]);
        let mut d = Decoder::default();
        // Split anywhere, with leading FENDs and back-to-back frames.
        let mut got = d.push(&[FEND, FEND]);
        got.extend(d.push(&wire[..4]));
        got.extend(d.push(&wire[4..]));
        assert_eq!(got, vec![Command::Data { port: 0, frame: frame.to_vec() }]);
    }

    #[test]
    fn parameter_commands() {
        let mut d = Decoder::default();
        let got = d.push(&[FEND, 0x01, 30, FEND, 0x12, 63, FEND, 0x03, 10, FEND, 0x04, 2, FEND, 0x05, 1, FEND, 0xFF, FEND, 0x06, 9, 8, FEND]);
        assert_eq!(
            got,
            [Command::TxDelay(30), Command::Persistence(63), Command::SlotTime(10), Command::TxTail(2), Command::FullDuplex(true), Command::Return, Command::SetHardware(vec![9, 8])]
        );
        // Unknown command, missing argument, empty data and a bad escape are dropped.
        assert!(d.push(&[FEND, 0x09, 1, FEND, 0x01, FEND, 0x00, FEND]).is_empty());
        assert_eq!(d.push(&[FEND, 0x00, FESC, 0x41, 7, FEND]), [Command::Data { port: 0, frame: vec![7] }]);
    }
}
