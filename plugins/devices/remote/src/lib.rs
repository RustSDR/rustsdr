//! Receivers other programs share over the network, as radios. Nothing is listed; the user types
//! the address, and nothing connects before that.
//!
//! - `kiwi://HOST[:PORT]`: a KiwiSDR (port 8073), its IQ mode over WebSocket ([`kiwi`]).
//! - `sdrpp://HOST[:PORT]`: an SDR++ Server (`sdrpp --server`, port 5259) ([`sdrpp`]).
//!
//! The protocols were read from the open-source clients (see KNOWLEDGE.md § Provenance).

#![cfg_attr(target_arch = "wasm32", allow(unused))]

use sdr_core::{Device, DeviceInfo, Error, Result};
use sdr_plugin_api::{DevicePlugin, Registry};

pub mod kiwi;
pub mod sdrpp;

/// The drivers, each also the scheme of its id, with its default port.
pub const DRIVERS: [(&str, u16); 2] = [("kiwi", kiwi::DEFAULT_PORT), ("sdrpp", sdrpp::DEFAULT_PORT)];

pub fn register(reg: &mut Registry) {
    for (d, _) in DRIVERS {
        reg.add_device(Remote(d));
    }
}

pub struct Remote(pub &'static str);

/// `scheme://host[:port][/]` or `host[:port]` → `host:port`.
pub fn address(id: &str, scheme: &str, port: u16) -> String {
    let a = id.strip_prefix(scheme).and_then(|r| r.strip_prefix("://")).unwrap_or(id).trim_end_matches('/');
    if a.rsplit_once(':').is_some_and(|(h, p)| p.parse::<u16>().is_ok() && (!h.contains(':') || h.ends_with(']'))) {
        a.to_string()
    } else {
        format!("{a}:{port}")
    }
}

impl DevicePlugin for Remote {
    fn id(&self) -> &'static str {
        self.0
    }

    fn enumerate(&self) -> Vec<DeviceInfo> {
        Vec::new()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn Device>> {
        let port = DRIVERS.iter().find(|(d, _)| *d == self.0).map_or(0, |(_, p)| *p);
        let addr = address(&info.id, self.0, port);
        Ok(match self.0 {
            "kiwi" => Box::new(kiwi::Kiwi::connect(&addr)?),
            _ => Box::new(sdrpp::SdrPp::connect(&addr)?),
        })
    }

    // shortcut: browsers cannot open raw TCP sockets; a KiwiSDR could work over the browser's own WebSocket.
    #[cfg(target_arch = "wasm32")]
    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn Device>> {
        Err(Error::Device(format!("{} is not available in the browser", self.0)))
    }
}

/// Connects with a 5 s timeout, and a 5 s read timeout so a stalled server surfaces as an error.
#[cfg(not(target_arch = "wasm32"))]
fn connect_tcp(what: &str, addr: &str) -> Result<std::net::TcpStream> {
    use std::time::Duration;
    let err = |e: &dyn std::fmt::Display| Error::Device(format!("{what} {addr}: {e}"));
    let stream = std::net::ToSocketAddrs::to_socket_addrs(addr)
        .map_err(|e| err(&e))?
        .find_map(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_secs(5)).ok())
        .ok_or_else(|| err(&"cannot connect"))?;
    stream.set_nodelay(true).map_err(|e| err(&e))?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).map_err(|e| err(&e))?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    #[test]
    fn addresses() {
        use super::address;
        assert_eq!(address("kiwi://sdr.example.org", "kiwi", 8073), "sdr.example.org:8073");
        assert_eq!(address("kiwi://10.0.0.2:8074/", "kiwi", 8073), "10.0.0.2:8074");
        assert_eq!(address("sdrpp://[::1]:5000", "sdrpp", 5259), "[::1]:5000");
        assert_eq!(address("pi.local", "sdrpp", 5259), "pi.local:5259");
    }
}
