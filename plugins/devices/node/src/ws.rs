//! The node protocol over a WebSocket (RFC 6455), for links that pass only HTTP: a reverse proxy
//! with HTTPS in front of the node, or a client that cannot open plain TCP. After the upgrade the
//! binary messages carry the same byte stream as the TCP port; where one message ends means nothing.
//! Spec: docs/specs/node-protocol.md § WebSocket.

use std::io::{self, Read, Write};

/// Most bytes of an upgrade request the node reads.
const MAX_REQUEST: usize = 8192;

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

/// The request or response head, up to the blank line, read a byte at a time so nothing after it
/// is taken from the stream.
fn head(s: &mut impl Read) -> io::Result<String> {
    let mut h = Vec::new();
    while !h.ends_with(b"\r\n\r\n") {
        if h.len() >= MAX_REQUEST {
            return Err(bad("upgrade request too long"));
        }
        let mut b = [0u8];
        s.read_exact(&mut b)?;
        h.push(b[0]);
    }
    String::from_utf8(h).map_err(|_| bad("upgrade request is not text"))
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// The server side of the upgrade: reads the client's request and answers 101.
pub fn accept(s: &mut (impl Read + Write)) -> io::Result<()> {
    let h = head(s)?;
    let key = header(&h, "sec-websocket-key").filter(|_| {
        h.starts_with("GET ") && header(&h, "upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
    });
    let Some(key) = key else {
        s.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")?;
        return Err(bad("not a WebSocket upgrade"));
    };
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    write!(s, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n")
}

/// The client side of the upgrade to `ws://host/`.
pub fn connect(s: &mut (impl Read + Write), host: &str) -> io::Result<()> {
    let key = "cnVzdHNkci1ub2RlLWtleQ==";
    write!(s, "GET / HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\r\n")?;
    let h = head(s)?;
    let want = tungstenite::handshake::derive_accept_key(key.as_bytes());
    if !h.starts_with("HTTP/1.1 101") || header(&h, "sec-websocket-accept") != Some(want.as_str()) {
        return Err(bad("the server did not accept the WebSocket upgrade"));
    }
    Ok(())
}

/// Writes each `write` as one binary message. Clients must mask what they send (`mask`).
pub struct Writer<W> {
    pub inner: W,
    pub mask: bool,
    key: u32,
}

impl<W: Write> Writer<W> {
    pub fn new(inner: W, mask: bool) -> Self {
        // shortcut: the masking key is a clock-seeded xorshift, not a CSPRNG; it only stops
        // proxies from reading our bytes as HTTP, and the stream is not secret anyway.
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.subsec_nanos() | 1);
        Self { inner, mask, key: seed }
    }
}

impl<W: Write> Write for Writer<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut f = vec![0x82u8];
        let m = if self.mask { 0x80 } else { 0 };
        match buf.len() {
            n if n < 126 => f.push(m | n as u8),
            n if n <= 0xffff => {
                f.push(m | 126);
                f.extend((n as u16).to_be_bytes());
            }
            n => {
                f.push(m | 127);
                f.extend((n as u64).to_be_bytes());
            }
        }
        if self.mask {
            self.key ^= self.key << 13;
            self.key ^= self.key >> 17;
            self.key ^= self.key << 5;
            let k = self.key.to_be_bytes();
            f.extend(k);
            f.extend(buf.iter().enumerate().map(|(i, b)| b ^ k[i % 4]));
        } else {
            f.extend_from_slice(buf);
        }
        self.inner.write_all(&f)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Reads the payload of the binary (and text) messages as one byte stream; ping and pong are
/// skipped, a close message ends the stream.
pub struct Reader<R> {
    pub inner: R,
    left: u64,
    mask: Option<[u8; 4]>,
    at: usize,
}

impl<R: Read> Reader<R> {
    pub fn new(inner: R) -> Self {
        Self { inner, left: 0, mask: None, at: 0 }
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.left == 0 {
            let mut h = [0u8; 2];
            match self.inner.read_exact(&mut h) {
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(0),
                r => r?,
            }
            let mut len = u64::from(h[1] & 0x7f);
            if len == 126 {
                let mut b = [0u8; 2];
                self.inner.read_exact(&mut b)?;
                len = u16::from_be_bytes(b).into();
            } else if len == 127 {
                let mut b = [0u8; 8];
                self.inner.read_exact(&mut b)?;
                len = u64::from_be_bytes(b);
            }
            self.mask = if h[1] & 0x80 != 0 {
                let mut k = [0u8; 4];
                self.inner.read_exact(&mut k)?;
                Some(k)
            } else {
                None
            };
            self.at = 0;
            match h[0] & 0x0f {
                0..=2 => self.left = len,
                8 => return Ok(0),
                // Ping, pong: skipped. shortcut: pings are not answered; our own peers send none.
                _ => _ = io::copy(&mut (&mut self.inner).take(len), &mut io::sink())?,
            }
        }
        let n = buf.len().min(self.left as usize);
        let n = self.inner.read(&mut buf[..n])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if let Some(k) = self.mask {
            for b in &mut buf[..n] {
                *b ^= k[self.at % 4];
                self.at += 1;
            }
        }
        self.left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Upgrade both ways, then masked client messages and plain server messages read back as the
    /// bytes written, across message boundaries, with a ping in between.
    #[test]
    fn upgrade_and_stream_both_ways() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            accept(&mut s).unwrap();
            let mut got = vec![0u8; 70_005];
            Reader::new(&s).read_exact(&mut got).unwrap();
            let mut w = Writer::new(&s, false);
            w.write_all(&got[..3]).unwrap();
            w.write_all(&got[3..]).unwrap();
        });
        let mut c = std::net::TcpStream::connect(addr).unwrap();
        connect(&mut c, &addr.to_string()).unwrap();
        let data: Vec<u8> = (0..70_005u32).map(|i| (i * 7) as u8).collect();
        let mut w = Writer::new(&c, true);
        w.write_all(&data[..100]).unwrap();
        // A ping from the client: skipped by the reader.
        (&c).write_all(&[0x89, 0x82, 1, 2, 3, 4, 0, 0]).unwrap();
        w.write_all(&data[100..]).unwrap();
        let mut back = vec![0u8; data.len()];
        Reader::new(&c).read_exact(&mut back).unwrap();
        assert!(back == data);
        server.join().unwrap();
    }

    #[test]
    fn refuses_a_plain_request() {
        let mut s = io::Cursor::new(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n".to_vec());
        assert!(accept(&mut s).is_err());
        assert!(String::from_utf8_lossy(s.get_ref()).ends_with("HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n"));
        let mut long = io::Cursor::new(vec![b'a'; MAX_REQUEST + 10]);
        assert!(accept(&mut long).is_err());
    }
}
