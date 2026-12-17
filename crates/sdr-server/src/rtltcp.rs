//! `rustsdr rtl-tcp`: shares a device over the rtl_tcp protocol (server in `sdr_dev_rtltcp::server`).

use crate::source::{self, SourceArgs};
use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;

pub fn serve(src: &SourceArgs, listen: SocketAddr, stop: &AtomicBool) -> Result<(), String> {
    let mut dev = source::open_device(src)?;
    sdr_dev_rtltcp::server::serve(&mut *dev, listen, stop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_core::{Complex32, DeviceInfo};
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use sdr_plugin_api::DevicePlugin;

    /// Our own client against our own server, sharing the demo recording.
    #[test]
    fn serves_demo_to_rtltcp_client() {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let flag = stop.clone();
        let server = std::thread::spawn(move || {
            let src = SourceArgs {
                device: "demo".into(),
                freq: None,
                rate: None,
                gain: None,
                sets: vec![],
            };
            serve(&src, addr, &flag)
        });
        let mut dev = (0..50)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(50));
                sdr_dev_rtltcp::RtlTcpPlugin
                    .open(&DeviceInfo {
                        driver: "rtltcp".into(),
                        id: format!("rtltcp://{addr}"),
                        label: String::new(),
                    })
                    .ok()
            })
            .expect("connect");
        let mut buf = vec![Complex32::default(); 100_000];
        dev.read(&mut buf).unwrap();
        let power = buf.iter().map(|s| s.norm_sqr()).sum::<f32>() / buf.len() as f32;
        assert!(power > 1e-4, "silent stream: {power}");
        drop(dev);
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap().unwrap();
    }
}
