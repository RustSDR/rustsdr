//! `rustsdr bits`: demodulate a recording (or a Flipper Zero `.sub` RAW / URH bit file) with the
//! 433/868 MHz front end and print each message's bits and hex, through an optional decoding chain.

use sdr_ch_ism::bench::{self, Coding, Demod, View, chain, import};
use sdr_ch_ism::frontend::FrontEnd;
use sdr_core::{Complex32, DeviceInfo};
use sdr_plugin_api::DevicePlugin;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(clap::Args)]
pub struct BitsArgs {
    /// An IQ recording (WAV, SigMF, cu8, cs8, cs16, cs32, cf32, cf64, real ru8/ri8/ri16/rf32), a
    /// Flipper Zero .sub RAW file, or a URH bit export (.proto, .proto.xml, or .txt with one message per line).
    file: String,
    /// Sample rate of a raw recording, e.g. 1M (not needed for WAV and SigMF).
    #[arg(long, value_parser = crate::source::parse_hz)]
    rate: Option<f64>,
    /// Sample format of a raw recording when the extension does not say: cu8, cs8, cs16, cs32, cf32, cf64, ru8, ri8, ri16, rf32.
    #[arg(long)]
    fmt: Option<String>,
    /// How pulse widths carry bits: nrz, pwm or ppm. Found from each burst if left out.
    #[arg(long)]
    coding: Option<String>,
    /// NRZ bit period in µs.
    #[arg(long)]
    symbol_us: Option<f64>,
    /// PWM/PPM: the width between short and long, µs.
    #[arg(long)]
    split_us: Option<u32>,
    /// A gap this long (µs) or longer ends a message.
    #[arg(long)]
    pause_us: Option<u32>,
    /// Decoding steps, comma-separated: nrzi, man1, man2, diffman, invert, lsb, repeat:N,
    /// before:<bits>, after:<bits>, sub:1000=0/1110=1, pn9[:<sync>], lfsr:<len>:<taps hex>:<seed hex>[:<sync>].
    #[arg(long, default_value = "")]
    chain: String,
}

pub fn run(a: &BitsArgs, stop: &AtomicBool) -> Result<(), String> {
    lines(a, stop, &mut |l| println!("{l}"))
}

/// Every output line, handed to `out` as it is found.
fn lines(a: &BitsArgs, stop: &AtomicBool, out: &mut dyn FnMut(String)) -> Result<(), String> {
    let steps = chain::parse(&a.chain)?;
    let lower = a.file.to_lowercase();
    let print_msgs = |out: &mut dyn FnMut(String), msgs: &[Vec<bool>]| {
        for (i, m) in msgs.iter().enumerate() {
            out(format!("  {:>2}  {:>4} bits  {}", i + 1, m.len(), line(&chain::run(&steps, m))));
        }
    };
    if lower.ends_with(".sub") || lower.ends_with(".proto") || lower.ends_with(".proto.xml") || lower.ends_with(".txt") {
        let text = std::fs::read_to_string(&a.file).map_err(|e| format!("{}: {e}", a.file))?;
        if lower.ends_with(".sub") {
            let (_, bursts) = import::flipper_sub(&text)?;
            for (i, p) in bursts.iter().enumerate() {
                let d = demod(a, p);
                out(format!("burst {} · {}", i + 1, describe(&d)));
                print_msgs(out, &d.demodulate(p).into_iter().map(|m| m.bits).collect::<Vec<_>>());
            }
        } else {
            out("URH messages".into());
            print_msgs(out, &import::urh_bits(&text)?);
        }
        return Ok(());
    }
    let mut id = a.file.clone();
    let mut q = Vec::new();
    if let Some(r) = a.rate {
        q.push(format!("rate={r}"));
    }
    if let Some(f) = &a.fmt {
        q.push(format!("fmt={f}"));
    }
    if !q.is_empty() {
        id = format!("{id}?{}", q.join("&"));
    }
    let mut dev = sdr_dev_file::FileDevices::default()
        .open(&DeviceInfo { driver: "file".into(), id, label: String::new() })
        .map_err(|e| e.to_string())?;
    let rate = dev.sample_rate();
    // The device loops; read the file once.
    let total = (dev.settings()["length_s"].as_f64().unwrap_or(0.0) * rate).round() as u64;
    let defaults = sdr_ch_ism::Settings::default();
    let mut fe = FrontEnd::new(rate, defaults.min_pulse_us, defaults.max_gap_us);
    let mut buf = vec![Complex32::default(); 65_536];
    let (mut done, mut n) = (0u64, 0);
    let mut bursts = Vec::new();
    while done < total && !stop.load(Ordering::Relaxed) {
        let want = buf.len().min((total - done) as usize);
        let got = dev.read(&mut buf[..want]).map_err(|e| e.to_string())?;
        fe.process(&buf[..got], &mut bursts);
        for b in bursts.drain(..) {
            // Noise, as the live decoder judges it: FSK without a bit clock, OOK without regular widths.
            if (b.fsk && sdr_ch_ism::fsk::analyse(&b.pulses).is_none()) || (!b.fsk && !sdr_ch_ism::fsk::regular(&b.pulses)) {
                continue;
            }
            n += 1;
            let d = demod(a, &b.pulses);
            out(format!("burst {n} near {:.3} s · {} · {:.0} dBFS · {:+.1} kHz · {}", done as f64 / rate, if b.fsk { "FSK" } else { "OOK" }, b.rssi_db, b.freq_hz / 1e3, describe(&d)));
            print_msgs(out, &d.demodulate(&b.pulses).into_iter().map(|m| m.bits).collect::<Vec<_>>());
        }
        done += got as u64;
    }
    if n == 0 {
        out("No bursts found.".into());
    }
    Ok(())
}

/// The burst's own settings, with what was given on the command line instead.
fn demod(a: &BitsArgs, p: &[u32]) -> Demod {
    let mut d = Demod::auto(p);
    match a.coding.as_deref().map(str::to_ascii_lowercase).as_deref() {
        Some("nrz") => d.coding = Coding::Nrz,
        Some("pwm") => d.coding = Coding::Pwm,
        Some("ppm") => d.coding = Coding::Ppm,
        _ => {}
    }
    d.symbol_us = a.symbol_us.unwrap_or(d.symbol_us);
    d.split_us = a.split_us.unwrap_or(d.split_us);
    d.pause_us = a.pause_us.unwrap_or(d.pause_us);
    d
}

fn describe(d: &Demod) -> String {
    match d.coding {
        Coding::Nrz => format!("NRZ {:.1} µs/bit, pause {} µs", d.symbol_us, d.pause_us),
        c => format!("{} split {} µs, pause {} µs", if c == Coding::Pwm { "PWM" } else { "PPM" }, d.split_us, d.pause_us),
    }
}

/// `0101…  hex 5…`: the bits, then the whole nibbles as hex.
fn line(bits: &[bool]) -> String {
    let row: Vec<Option<bool>> = bits.iter().map(|&b| Some(b)).collect();
    format!("{}  hex {}", bench::show(&row, View::Bits), bench::show(&row, View::Hex).trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_and_prints() {
        let d = Demod { coding: Coding::Pwm, split_us: 600, pause_us: 9000, ..Default::default() };
        assert_eq!(describe(&d), "PWM split 600 µs, pause 9000 µs");
        assert_eq!(line(&[true, false, true, false, true]), "10101  hex A");
        let a = BitsArgs { file: String::new(), rate: None, fmt: None, coding: Some("PPM".into()), symbol_us: None, split_us: Some(1500), pause_us: None, chain: String::new() };
        let p: Vec<u32> = (0..24).flat_map(|i| [500, if i % 3 == 0 { 2000 } else { 1000 }]).chain([500, 10_000]).collect();
        let got = demod(&a, &p);
        assert_eq!((got.coding, got.split_us), (Coding::Ppm, 1500));
        assert_eq!(got.demodulate(&p)[0].bits.len(), 24);
    }

    #[test]
    fn a_recording_and_a_flipper_file() {
        // A temporary folder only: tests never touch the user's files.
        let dir = std::env::temp_dir().join(format!("rustsdr-bits-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // OOK PWM at 1 MS/s: short mark (300 µs) 1, long (900 µs) 0, 1200 µs per bit.
        let bits = "1100101011110000110011001010";
        let mut iq: Vec<u8> = vec![128; 20_000];
        // The carrier 50 kHz off centre, clear of the radio's DC blocker.
        let mut t = 0usize;
        for b in bits.chars() {
            let (on, off) = if b == '1' { (300, 900) } else { (900, 300) };
            for k in 0..on + off {
                let a = if k < on { 100.0 } else { 0.0 };
                let ph = std::f64::consts::TAU * 50e3 * (t + k) as f64 / 1e6;
                iq.extend([(128.0 + a * ph.cos()) as u8, (128.0 + a * ph.sin()) as u8]);
            }
            t += on + off;
        }
        iq.extend(std::iter::repeat_n(128u8, 60_000));
        let cu8 = dir.join("burst.cu8");
        std::fs::write(&cu8, &iq).unwrap();
        let args = |file: &std::path::Path| BitsArgs { file: file.display().to_string(), rate: Some(1e6), fmt: None, coding: None, symbol_us: None, split_us: None, pause_us: None, chain: String::new() };
        let mut got = Vec::new();
        lines(&args(&cu8), &AtomicBool::new(false), &mut |l| got.push(l)).unwrap();
        assert!(got[0].starts_with("burst 1") && got[0].contains("OOK") && got[0].contains("PWM"), "{got:?}");
        assert!(got[1].contains(&format!("{bits}  hex CAF0CCA")), "{got:?}");

        let sub = dir.join("remote.sub");
        let raw: String = bits.chars().map(|b| if b == '1' { "300 -900 " } else { "900 -300 " }).collect();
        std::fs::write(&sub, format!("Filetype: Flipper SubGhz RAW File\nProtocol: RAW\nRAW_Data: {raw}-20000\n")).unwrap();
        let mut got = Vec::new();
        lines(&BitsArgs { chain: "invert".into(), ..args(&sub) }, &AtomicBool::new(false), &mut |l| got.push(l)).unwrap();
        let inverted: String = bits.chars().map(|b| if b == '1' { '0' } else { '1' }).collect();
        assert!(got[1].contains(&inverted), "{got:?}");
        assert!(lines(&BitsArgs { chain: "bogus".into(), ..args(&sub) }, &AtomicBool::new(false), &mut |_| {}).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
