//! The BBS side of a gateway session: a telnet client that refuses every option (RFC 854/855:
//! DO is answered WONT, WILL is answered DONT), strips commands and subnegotiations, unescapes
//! IAC IAC, and turns line ends into packet radio's CR. The optional plain-text filter drops ANSI
//! escape sequences and other control codes and maps CP437 to ASCII, because radio is slow.

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const ESC: u8 = 0x1B;

/// CP437 0x80–0xFF as the nearest ASCII: letters without accents, box drawing as + - | =, blocks as #.
const CP437: &[u8; 128] = b"CueaaaaceeeiiiAAEaAooouuyOUcLYPfaiounNao?--%%!<>###|+++++|++++++++++-++++++++=+++++++++++++#####aBGpSsmtFTOd8fen=+><()/~o..vn2# ";

#[derive(Clone, Copy, PartialEq)]
enum State {
    Data,
    Iac,
    Option(u8),
    Sub,
    SubIac,
    /// After ESC: `[` starts a control sequence; anything else ends a two-byte escape.
    Esc,
    Csi,
}

pub struct Telnet {
    pub plain: bool,
    state: State,
    /// The last byte to the radio was a CR (so a following LF or NUL is part of the line end).
    cr: bool,
    /// The same for the radio's bytes towards the BBS.
    radio_cr: bool,
}

impl Telnet {
    pub fn new(plain: bool) -> Self {
        Self { plain, state: State::Data, cr: false, radio_cr: false }
    }

    /// Bytes from the BBS: returns (text for the radio, replies for the BBS).
    pub fn from_bbs(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut text, mut reply) = (Vec::new(), Vec::new());
        for &b in bytes {
            self.state = match (self.state, b) {
                (State::Data | State::Esc | State::Csi, IAC) => State::Iac,
                (State::Iac, IAC) => {
                    self.text(IAC, &mut text);
                    State::Data
                }
                (State::Iac, DO | DONT | WILL | WONT) => State::Option(b),
                (State::Iac, SB) => State::Sub,
                (State::Iac, _) => State::Data,
                (State::Option(verb), opt) => {
                    match verb {
                        DO => reply.extend([IAC, WONT, opt]),
                        WILL => reply.extend([IAC, DONT, opt]),
                        _ => {}
                    }
                    State::Data
                }
                (State::Sub, IAC) => State::SubIac,
                (State::Sub, _) => State::Sub,
                (State::SubIac, SE) => State::Data,
                (State::SubIac, _) => State::Sub,
                (State::Esc, b'[') => State::Csi,
                // Intermediate bytes (as in ESC ( B), then the final byte.
                (State::Esc, 0x20..=0x2F) => State::Esc,
                (State::Esc, _) => State::Data,
                (State::Csi, 0x40..=0x7E) => State::Data,
                (State::Csi, _) => State::Csi,
                (State::Data, ESC) if self.plain => State::Esc,
                (State::Data, b) => {
                    self.text(b, &mut text);
                    State::Data
                }
            };
        }
        (text, reply)
    }

    fn text(&mut self, b: u8, out: &mut Vec<u8>) {
        let cr = std::mem::replace(&mut self.cr, b == b'\r');
        match b {
            b'\r' => out.push(b'\r'),
            b'\n' | 0 if cr => self.cr = true,
            b'\n' => out.push(b'\r'),
            b'\t' => out.push(b),
            0x00..=0x1F | 0x7F if self.plain => {}
            0x80.. if self.plain => out.push(CP437[b as usize - 0x80]),
            b => out.push(b),
        }
    }

    /// Bytes from the radio: CR (or CR LF, or LF) becomes the telnet line end CR LF; 0xFF is escaped.
    pub fn to_bbs(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len() + 4);
        for &b in bytes {
            let cr = std::mem::replace(&mut self.radio_cr, b == b'\r');
            match b {
                b'\n' if cr => {}
                b'\r' | b'\n' => out.extend(b"\r\n"),
                IAC => out.extend([IAC, IAC]),
                b => out.push(b),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_options_and_strips_commands() {
        let mut t = Telnet::new(false);
        // WILL ECHO, DO NAWS, a subnegotiation (with an escaped 255 inside), NOP, then text.
        let bbs = [&[IAC, WILL, 1, IAC, DO, 31, IAC, SB, 24, 1, IAC, IAC, 9, IAC, SE, IAC, 241][..], b"Hi\xFF\xFF!\r\n"].concat();
        // Split mid-command: state carries over.
        let (mut text, mut reply) = t.from_bbs(&bbs[..4]);
        let (t2, r2) = t.from_bbs(&bbs[4..]);
        text.extend(t2);
        reply.extend(r2);
        assert_eq!(reply, [IAC, DONT, 1, IAC, WONT, 31]);
        assert_eq!(text, b"Hi\xFF!\r");
        // DONT/WONT get no answer (no loops).
        assert_eq!(t.from_bbs(&[IAC, DONT, 1, IAC, WONT, 3]), (vec![], vec![]));
    }

    #[test]
    fn line_ends() {
        let mut t = Telnet::new(false);
        assert_eq!(t.from_bbs(b"a\r\nb\nc\r\0d\r").0, b"a\rb\rc\rd\r");
        assert_eq!(t.to_bbs(b"menu\rbye\r\nx\n\xFF"), b"menu\r\nbye\r\nx\r\n\xFF\xFF");
    }

    #[test]
    fn plain_text_filter() {
        let raw = b"\x1b[1;33mWelcome\x1b[0m to \x1b(B\xC9\xCD\xBB \x84rger \x07\x0c\xDB\r\n";
        assert_eq!(Telnet::new(true).from_bbs(raw).0, b"Welcome to +=+ arger #\r");
        // Off: only telnet and line ends are touched.
        let (text, _) = Telnet::new(false).from_bbs(b"\x1b[0m\xC9\r\n");
        assert_eq!(text, b"\x1b[0m\xC9\r");
    }
}
