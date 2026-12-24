//! `rustsdr calibrate`: measures the receiver's clock error against GSM (or LTE) base stations,
//! which hold their carrier to 0.05 ppm. Scans a band for the strongest carriers, measures each
//! with the `cellscan` channel and recommends a ppm correction. Only broadcast cell information
//! is decoded (see the sdr-ch-cellscan crate).

use crate::source::{SourceArgs, open_device};
use sdr_ch_cellscan::calibrate::{estimate, trust};
use sdr_ch_cellscan::{gsm, lte};
use serde_json::Value;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(clap::Args)]
pub struct CalibrateArgs {
    /// Device to calibrate; `--freq` measures that one channel instead of scanning the band.
    #[command(flatten)]
    pub source: SourceArgs,
    /// GSM900, EGSM, GSM850, DCS, PCS, or LTE (LTE needs --freq: the carrier's centre).
    #[arg(long, default_value = "EGSM")]
    pub band: String,
    /// Also send each decoded broadcast (BCCH) block as GSMTAP over UDP, e.g. 127.0.0.1 (port 4729).
    #[arg(long, value_name = "HOST:PORT")]
    pub gsmtap: Option<String>,
    /// Seconds to measure each channel.
    #[arg(long, default_value_t = 4.0)]
    pub seconds: f64,
    /// How many of the strongest channels to measure.
    #[arg(long, default_value_t = 5)]
    pub top: usize,
}

pub use sdr_ch_cellscan::calibrate::{band_channels, measure, scan};

/// GSMTAP v2 header (16 bytes, Um interface, BCCH) + the block, from a `gsm_block` event.
pub fn gsmtap_packet(p: &Value) -> Option<Vec<u8>> {
    let hex = p["data"].as_str()?;
    let data: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect::<Option<_>>()?;
    let pcs = if p["band"] == "PCS" { 0x8000 } else { 0 };
    let arfcn = p["arfcn"].as_u64()? as u16 | pcs;
    let mut h = vec![2, 4, 1, p["ts"].as_u64().unwrap_or(0) as u8];
    h.extend(arfcn.to_be_bytes());
    h.extend([0, 0]); // signal dBm, SNR: unknown
    h.extend((p["fn"].as_u64()? as u32).to_be_bytes());
    h.extend([1, 0, 0, 0]); // BCCH, antenna, sub-slot, reserved
    h.extend(data);
    Some(h)
}

/// `host`, `host:port`, an IPv6 literal or `[v6]:port`; the port defaults to GSMTAP's 4729.
fn gsmtap_target(t: &str) -> Result<SocketAddr, String> {
    let bare = t.strip_prefix('[').and_then(|v| v.strip_suffix(']')).unwrap_or(t);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, 4729));
    }
    let with_port = if t.contains(':') { t.to_string() } else { format!("{t}:4729") };
    with_port.to_socket_addrs().map_err(|e| format!("GSMTAP to {t}: {e}"))?.next().ok_or_else(|| format!("GSMTAP to {t}: no address"))
}

fn fmt(v: &Value, digits: usize) -> String {
    v.as_f64().map(|x| format!("{x:+.digits$}")).unwrap_or_else(|| "-".into())
}

pub fn run(args: &CalibrateArgs, stop: &AtomicBool) -> Result<(), String> {
    let lte = args.band.eq_ignore_ascii_case("LTE");
    let mut src = args.source.clone();
    let target = src.freq.take();
    let mut dev = open_device(&src)?;
    if src.rate.is_none() {
        // The cell scanner resamples, so any rate from 1.92 MS/s up will do (a HackRF starts at 2).
        let rate = dev.sample_rates().into_iter().filter(|r| *r >= lte::RATE).reduce(f64::min).unwrap_or(lte::RATE);
        dev.set_sample_rate(rate).map_err(|e| e.to_string())?;
    }
    let udp = match &args.gsmtap {
        Some(t) => {
            let t = gsmtap_target(t)?;
            let s = UdpSocket::bind(if t.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).and_then(|s| s.connect(t).map(|_| s)).map_err(|e| format!("GSMTAP to {t}: {e}"))?;
            eprintln!("GSMTAP (BCCH blocks) → {t}");
            Some(s)
        }
        None => None,
    };
    let mut on_block = |p: &Value| {
        if let (Some(s), Some(pkt)) = (&udp, gsmtap_packet(p)) {
            let _ = s.send(&pkt);
        }
    };
    let channels: Vec<f64> = match target {
        Some(f) => vec![f],
        None if lte => return Err("LTE has no band scan: give the carrier with --freq, e.g. --band LTE --freq 806M".into()),
        None => {
            let list = band_channels(&args.band)?;
            eprintln!("Scanning {} ({} channels)…", args.band.to_ascii_uppercase(), list.len());
            scan(dev.as_mut(), &list, stop)?.into_iter().take(args.top).map(|c| c.1).collect()
        }
    };
    println!("{:>6} {:>10} {:>7} {:>9} {:>8} {:>7} {:>5}  {}", "ARFCN", "MHz", "dBFS", "offset Hz", "ppm", "±ppm", "BSIC", if lte { "PCI" } else { "MCC-MNC LAC CID" });
    // (ppm, samples, trust); see `sdr_ch_cellscan::calibrate::trust`.
    let mut found: Vec<(f64, f64, u8)> = Vec::new();
    for f in channels {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Some(c) = measure(dev.as_mut(), f, lte, args.seconds, &mut on_block, stop)? else {
            println!("{:>6} {:>10.3}  no cell found", gsm::hz_arfcn(f).map_or("-".into(), |a| a.1.to_string()), f / 1e6);
            continue;
        };
        let id = if lte {
            c["pci"].to_string()
        } else {
            let s = |k: &str| c[k].as_str().map(str::to_string).or(c[k].as_u64().map(|v| v.to_string())).unwrap_or("?".into());
            format!("{}-{} {} {}", s("mcc"), s("mnc"), s("lac"), s("cid"))
        };
        println!(
            "{:>6} {:>10.3} {:>7.1} {:>9.0} {:>8} {:>7} {:>5}  {id}",
            c["arfcn"].as_u64().map_or("-".into(), |a| a.to_string()),
            f / 1e6,
            c["power_db"].as_f64().unwrap_or(f64::NAN),
            c["offset_hz"].as_f64().unwrap_or(f64::NAN),
            fmt(&c["ppm"], 2),
            c["stddev"].as_f64().map_or("-".into(), |s| format!("{s:.2}")),
            c["bsic"].as_u64().map_or("-".into(), |b| format!("{}{}", b >> 3, b & 7)),
        );
        if let (Some(p), Some(n)) = (c["ppm"].as_f64(), c["samples"].as_f64()) {
            found.push((p, n, trust(&c, lte)));
        }
    }
    let Some((ppm, best)) = estimate(&found) else {
        return Err("no cell found; try another band, more gain (--gain 40) or --freq on a known carrier".into());
    };
    let current = dev.settings()["ppm"].as_i64();
    if found.iter().any(|c| c.2 < best) {
        println!("\n(Only the cells with {} are used.)", if best == 2 { "a decoded network identity" } else { "a decoded base station code" });
    }
    println!("\nCells appear {ppm:+.2} ppm off, so the receiver's clock error is {:+.2} ppm.", -ppm);
    match current {
        Some(cur) => println!("Recommended correction: --set ppm={} (now {cur})", cur - ppm.round() as i64),
        None => println!("This device has no ppm setting; correct frequencies by {:+.2} ppm in software.", -ppm),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdr_ch_cellscan::synth;
    use sdr_core::{Complex32, Device, DeviceInfo};

    #[test]
    fn gsmtap_targets() {
        for (t, want) in [("10.0.0.5", "10.0.0.5:4729"), ("10.0.0.5:5000", "10.0.0.5:5000"), ("::1", "[::1]:4729"), ("[::1]", "[::1]:4729"), ("[::1]:5000", "[::1]:5000")] {
            assert_eq!(gsmtap_target(t).unwrap(), want.parse::<SocketAddr>().unwrap(), "{t}");
        }
        assert!(gsmtap_target("10.0.0.5:99999").is_err());
    }

    /// One GSM carrier at `cell_hz` (as the receiver's clock sees it), looped.
    struct FakeRadio {
        info: DeviceInfo,
        base: Vec<Complex32>,
        pos: usize,
        tuned: f64,
        cell_hz: f64,
        phase: f64,
    }

    impl Device for FakeRadio {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        fn sample_rate(&self) -> f64 {
            lte::RATE
        }
        fn set_sample_rate(&mut self, _: f64) -> sdr_core::Result<()> {
            Ok(())
        }
        fn frequency(&self) -> f64 {
            self.tuned
        }
        fn set_frequency(&mut self, hz: f64) -> sdr_core::Result<()> {
            self.tuned = hz;
            Ok(())
        }
        fn read(&mut self, buf: &mut [Complex32]) -> sdr_core::Result<usize> {
            let step = std::f64::consts::TAU * (self.cell_hz - self.tuned) / lte::RATE;
            let far = (self.cell_hz - self.tuned).abs() > lte::RATE / 2.0;
            for s in buf.iter_mut() {
                *s = if far { Complex32::default() } else { self.base[self.pos] * Complex32::from_polar(1.0, self.phase as f32) };
                self.phase = (self.phase + step) % std::f64::consts::TAU;
                self.pos = (self.pos + 1) % self.base.len();
            }
            Ok(buf.len())
        }
    }

    #[test]
    fn scan_finds_the_carrier_and_measures_its_ppm() {
        let (nominal, ppm) = (937.2e6, 12.3);
        let si3 = {
            let mut m = [0x2B; 23];
            m[..10].copy_from_slice(&[0x49, 0x06, 0x1B, 0x00, 0x2A, 0x32, 0xF8, 0x10, 0x00, 0x07]);
            m
        };
        let mut dev = FakeRadio {
            info: DeviceInfo { driver: "fake".into(), id: String::new(), label: String::new() },
            base: synth::c0(0x15, &[si3], 51 * 5, lte::RATE, 0.0, 20.0, 5),
            pos: 0,
            tuned: 0.0,
            cell_hz: nominal * (1.0 + ppm / 1e6),
            phase: 0.0,
        };
        let stop = AtomicBool::new(false);
        let chans: Vec<(u16, f64)> = band_channels("GSM900").unwrap().into_iter().filter(|c| c.0 <= 24).collect();
        let found = scan(&mut dev, &chans, &stop).unwrap();
        assert_eq!(found.len(), 24);
        assert_eq!(found[0].0, 11, "{found:?}");
        let mut blocks = Vec::new();
        let c = measure(&mut dev, nominal, false, 1.5, &mut |p| blocks.push(gsmtap_packet(p).unwrap()), &stop).unwrap().expect("a cell");
        assert!((c["ppm"].as_f64().unwrap() - ppm).abs() < 0.2, "{c}");
        assert_eq!((c["arfcn"].as_u64(), c["bsic"].as_u64()), (Some(11), Some(0x15)));
        assert_eq!((c["lac"].as_u64(), c["cid"].as_u64()), (Some(7), Some(42)));
        let b = &blocks[0];
        assert_eq!((b.len(), &b[..6], &b[16..19]), (16 + 23, &[2, 4, 1, 0, 0, 11][..], &si3[..3]));
        assert_eq!(b[12], 1);
    }

    #[test]
    fn bands_list_their_channels() {
        let e = band_channels("egsm").unwrap();
        assert_eq!(e.len(), 49 + 1 + 124);
        assert_eq!((e[0], e[e.len() - 1]), ((975, 925.2e6), (124, 959.8e6)));
        assert_eq!(band_channels("DCS").unwrap().len(), 374);
        assert!(band_channels("LTE").is_err());
    }
}
