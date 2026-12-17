//! rtl_tcp server: shares any open `Device` with rtl_tcp clients (SDR++, gqrx, SDR#, our own client).
//! One client at a time, as with the original tool. Commands map onto the device's JSON settings where
//! it has a matching one (gain_db, ppm, bias_tee, digital_agc, direct_sampling).

use crate::proto;
use sdr_core::{Complex32, Device};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// Serves `dev` on `listen` until `stop` is set.
pub fn serve(dev: &mut dyn Device, listen: SocketAddr, stop: &AtomicBool) -> Result<(), String> {
    let listener =
        TcpListener::bind(listen).map_err(|e| format!("cannot listen on {listen}: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    eprintln!(
        "rtl_tcp server on {} sharing {}. Ctrl-C to stop.",
        listener.local_addr().map_err(|e| e.to_string())?,
        dev.info().label
    );
    if !listen.ip().is_loopback() {
        eprintln!("No password: anyone who can reach this port can use the device.");
    }
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut client, peer)) => {
                eprintln!("client {peer} connected");
                let why = stream(dev, &mut client, peer, stop);
                // Also ends the command reader thread.
                let _ = client.shutdown(Shutdown::Both);
                eprintln!(
                    "client {peer} left ({})",
                    why.err().unwrap_or_else(|| "stopped".into())
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

/// Streams to one client until it leaves (Err) or `stop` (Ok).
fn stream(dev: &mut dyn Device, client: &mut TcpStream, peer: SocketAddr, stop: &AtomicBool) -> Result<(), String> {
    client.set_nonblocking(false).map_err(|e| e.to_string())?;
    // A client that stops reading is dropped instead of blocking the device (and `stop`) forever.
    client
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let settings = dev.settings();
    let tuner = settings["tuner"].as_str().map_or(0, proto::tuner_code);
    let gains = settings["gains_db"].as_array().map_or(0, Vec::len) as u32;
    client
        .write_all(&proto::header(tuner, gains))
        .map_err(|e| e.to_string())?;

    let (tx, rx) = mpsc::channel();
    let mut reader = client.try_clone().map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        let mut c = [0u8; 5];
        while reader.read_exact(&mut c).is_ok()
            && tx
                .send((c[0], u32::from_be_bytes([c[1], c[2], c[3], c[4]])))
                .is_ok()
        {}
    });

    let mut buf = Vec::new();
    let mut bytes = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        while let Ok((cmd, arg)) = rx.try_recv() {
            // Antenna power stays with this machine, as in `rustsdr serve`: rtl_tcp has no password.
            if cmd == proto::SET_BIAS_TEE && !peer.ip().to_canonical().is_loopback() {
                eprintln!("ignoring bias-tee change from {peer}");
                continue;
            }
            if let Err(e) = apply(dev, cmd, arg) {
                eprintln!("rtl_tcp command {cmd:#04x} {arg}: {e}");
            }
        }
        // ~20 ms per write keeps command latency low.
        buf.resize(
            (dev.sample_rate() / 50.0).max(512.0) as usize,
            Complex32::default(),
        );
        let n = dev.read(&mut buf).map_err(|e| e.to_string())?;
        bytes.clear();
        sdr_core::iq::encode(sdr_core::iq::IqFormat::Cu8, &buf[..n], &mut bytes);
        client.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn apply(dev: &mut dyn Device, cmd: u8, arg: u32) -> Result<(), String> {
    let mut s = dev.settings();
    let (key, v) = match cmd {
        proto::SET_FREQ => return dev.set_frequency(arg as f64).map_err(|e| e.to_string()),
        proto::SET_RATE => return dev.set_sample_rate(arg as f64).map_err(|e| e.to_string()),
        proto::SET_GAIN_MODE if arg == 0 => ("gain_db", Value::Null),
        // Manual mode alone changes nothing; the gain value follows.
        proto::SET_GAIN_MODE => return Ok(()),
        proto::SET_GAIN => ("gain_db", (arg as f64 / 10.0).into()),
        proto::SET_GAIN_INDEX => (
            "gain_db",
            s["gains_db"]
                .get(arg as usize)
                .cloned()
                .ok_or("gain index out of range")?,
        ),
        proto::SET_PPM => ("ppm", (arg as i32).into()),
        proto::SET_AGC => ("digital_agc", (arg != 0).into()),
        proto::SET_DIRECT_SAMPLING => ("direct_sampling", arg.into()),
        proto::SET_BIAS_TEE => ("bias_tee", (arg != 0).into()),
        // Test mode, offset tuning, IF gain, crystal settings: not supported; ignored like an unknown command.
        _ => return Ok(()),
    };
    if s.get(key).is_none_or(|old| *old == v) {
        return Ok(());
    }
    s[key] = v;
    dev.set_settings(s).map_err(|e| e.to_string())
}
