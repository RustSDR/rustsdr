//! Runs the ISM front end and decoders over a raw IQ recording and prints every burst.
//!
//! cargo run --release -p sdr-ch-ism --example bursts -- FILE.cs16 RATE CENTRE_HZ [CHANNEL_HZ]
//! (cs16 = interleaved little-endian i16 I/Q, as `rustsdr record --out x.cs16` writes.)

use sdr_ch_ism::{decoders, frontend::FrontEnd, fsk};
use sdr_core::Complex32;
use std::io::Read;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (path, rate, centre) = (&a[1], a[2].parse::<f64>().unwrap(), a[3].parse::<f64>().unwrap());
    let chan = a.get(4).map_or(433.92e6, |s| s.parse().unwrap());
    let factor = (rate / 250e3).floor() as usize;
    let mut nco = sdr_dsp::Nco::new(chan - centre, rate);
    let mut dec = sdr_dsp::Decimator::new(factor);
    let r = rate / factor as f64;
    let mut fe = FrontEnd::new(r, 25, 7000);
    let key = sdr_ch_ism::tpms::Key::new();
    let mut f = std::io::BufReader::new(std::fs::File::open(path).unwrap());
    let mut buf = vec![0u8; 4 * 65536];
    let (mut t, mut bursts, mut narrow) = (0.0, Vec::new(), Vec::new());
    loop {
        let n = f.read(&mut buf).unwrap() / 4 * 4;
        if n == 0 {
            break;
        }
        let mut iq: Vec<Complex32> = buf[..n]
            .as_chunks::<4>().0.iter()
            .map(|b| Complex32::new(i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0, i16::from_le_bytes([b[2], b[3]]) as f32 / 32768.0))
            .collect();
        nco.mix(&mut iq);
        narrow.clear();
        dec.process(&iq, &mut narrow);
        fe.process(&narrow, &mut bursts);
        t += iq.len() as f64 / rate;
        for b in bursts.drain(..) {
            let d = decoders::route(&b.pulses, &[], &key).map(|d| vec![d]).unwrap_or_else(|| decoders::route_frames(&b.pulses, &[], &key));
            let frame = if b.fsk { fsk::analyse(&b.pulses) } else { None };
            println!(
                "{t:7.2}s {} n={:4} rssi={:6.1} f={:+8.0} regular={} decoded={:?} frame={:?}\n   {:?}",
                if b.fsk { "FSK" } else { "OOK" },
                b.pulses.len(),
                b.rssi_db,
                b.freq_hz,
                fsk::regular(&b.pulses),
                d.iter().map(|d| (d.protocol, d.id.clone(), serde_json::Value::Object(d.values.clone()).to_string())).collect::<Vec<_>>().first(),
                frame.map(|f| f.hex),
                // A tyre sensor's ID can be rebuilt from its pulses.
                &b.pulses[..if d.iter().any(|d| d.protocol.starts_with("tpms_")) { 0 } else { b.pulses.len().min(80) }]
            );
        }
    }
}
