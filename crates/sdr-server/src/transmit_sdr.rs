//! `rustsdr transmit-sdr`: a test signal from the HackRF through the transmit gate
//! (`sdr_session::transmit`), or with `--dry-run` the exact IQ it would send written to a .cs8 file.

use crate::source::parse_hz;
use sdr_core::iq::{IqFormat, encode};
use sdr_core::{Complex32, DeviceInfo, Error, Result as CoreResult};
use sdr_dev_hackrf::hackrf;
use sdr_txmodes::{Generator, Signal};
use sdr_plugin_api::{DevicePlugin, TxDevice, TxSettings};
use sdr_session::transmit::{Mode, Plan, Refused, Transmitter};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Peak level of generated signals: 0.7 of full scale.
const LEVEL: f32 = 0.7;

#[derive(clap::Args)]
pub struct TransmitSdrArgs {
    /// The radio: hackrf, or hackrf:<serial>.
    #[arg(long)]
    pub device: String,
    /// Centre frequency, e.g. 433.92M.
    #[arg(long, value_parser = parse_hz)]
    pub freq: f64,
    /// Sample rate, 2M–20M.
    #[arg(long, value_parser = parse_hz)]
    pub rate: f64,
    /// conducted (dummy load, cable with at least 40 dB attenuation, or a shielded box), srd
    /// (licence-free short-range segments) or amateur (your licence and callsign).
    #[arg(long)]
    pub mode: String,
    /// Your callsign (amateur mode).
    #[arg(long, env = "RUSTSDR_CALL")]
    pub callsign: Option<String>,
    /// Your antenna's gain, dBi (SRD mode's power cap).
    #[arg(long, default_value_t = 0.0)]
    pub antenna_dbi: f64,
    /// carrier, tone:HZ, two-tone:HZ,HZ, sweep:FROM,TO, chirp:FROM,TO, noise; voice from a WAV
    /// (am:WAV, nfm:WAV[,DEV], wfm:WAV[,ps=NAME,pi=HEX], usb:WAV, lsb:WAV); cw:TEXT[,WPM], rtty:TEXT, psk31:TEXT,
    /// ft8:MESSAGE, ft4:MESSAGE, js8:CALL,TEXT, wspr:CALL,GRID,DBM, sstv:IMAGE[,MODE],
    /// aprs:SOURCE>DEST:TEXT, pocsag:RIC,TEXT (add ,id=CALL for a CW identification at the end);
    /// ook:pt2262,CODE[,N], ook:ev1527,ID,BUTTON[,N], ook:intertechno,HOUSE,UNIT,on|off[,N] (your
    /// own devices' fixed codes); paint:IMAGE[,SECONDS[,WIDTH]] (a picture on the waterfall);
    /// dab[:LABEL], dvbt (test signals for the receivers, conducted mode only);
    /// repeat:N,GAP_S,SIGNAL (N 0: until Ctrl-C or the timeout);
    /// file:PATH (your own recording, at its own sample rate) or flow:PATH (a flowgraph saved in
    /// the app, ending in Radio sink). Offsets in Hz from the centre.
    #[arg(long)]
    pub signal: String,
    /// TX gain, dB (0–47; each mode caps it).
    #[arg(long, default_value_t = 0)]
    pub gain: u32,
    /// How long to send, s (default: the whole voice file or message, a repeat until stopped to the
    /// timeout, else 1).
    #[arg(long)]
    pub seconds: Option<f64>,
    /// Longest transmission, s.
    #[arg(long, default_value_t = 60.0)]
    pub timeout: f64,
    /// Write the IQ to `--out` instead of transmitting (every check still applies).
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long, default_value = "transmit.cs8")]
    pub out: PathBuf,
    /// Needed to transmit (not for --dry-run).
    #[arg(long)]
    pub i_understand_this_transmits: bool,
}

type Source = Box<dyn FnMut(&mut [Complex32]) -> usize>;

/// The samples to send, the width they occupy around the centre, the seconds to send, and the
/// over-the-air modes that may not send it.
fn source(signal: &str, rate: f64, seconds: Option<f64>, timeout: f64) -> Result<(Source, f64, f64, Refused), String> {
    if let Some(path) = signal.strip_prefix("file:") {
        let mut rec = sdr_dev_file::FileDevices::default().recording(path).map_err(|e| e.to_string())?;
        if (rec.rate - rate).abs() > 0.5 {
            return Err(format!("{path} was recorded at {} S/s: transmit it with that --rate", rec.rate));
        }
        let secs = seconds.unwrap_or(1.0).min(rec.len as f64 / rate);
        let mut pos = 0;
        // What a recording holds is not known: its whole band counts. A read error ends it.
        let src = move |b: &mut [Complex32]| {
            let n = rec.read_at(pos, b).unwrap_or(0);
            pos += n as u64;
            n
        };
        return Ok((Box::new(src), rate, secs, Refused::default()));
    }
    if let Some(path) = signal.strip_prefix("flow:") {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let graph = serde_json::from_str(&text).map_err(|e| format!("{path} is not a flowgraph: {e}"))?;
        let mut g = sdr_ch_flow::TxGraph::new(graph, rate)?;
        let (width, secs, refused) = (g.width_hz, seconds.or(g.seconds).unwrap_or(1.0), g.refused);
        return Ok((Box::new(move |b: &mut [Complex32]| g.fill(b)), width, secs, refused));
    }
    let sig = sdr_txmodes::parse(signal)?;
    let width = 2.0 * sig.half_width_hz(rate);
    let seconds = match (seconds.or(sig.duration_s()), &sig) {
        (Some(s), Signal::Repeat { times: 0, .. }) => sig.fit_s(s)?,
        (Some(s), _) => s,
        // A repeat until stopped goes on to the timeout, in whole rounds.
        (None, Signal::Repeat { .. }) => sig.fit_s(timeout)?,
        (None, _) => 1.0,
    };
    let refused = sig.refused();
    let mut g = Generator::new(sig, rate, LEVEL)?;
    Ok((Box::new(move |b: &mut [Complex32]| g.fill(b)), width, seconds, refused))
}

fn mode(a: &TransmitSdrArgs) -> Result<Mode, String> {
    Ok(match a.mode.to_ascii_lowercase().as_str() {
        "conducted" => Mode::Conducted,
        "srd" => Mode::Srd { antenna_dbi: a.antenna_dbi },
        "amateur" => Mode::Amateur { callsign: a.callsign.clone().unwrap_or_default() },
        m => return Err(format!("unknown mode {m}: use conducted, srd or amateur")),
    })
}

/// Sending for real needs the explicit flag.
fn armed(a: &TransmitSdrArgs) -> Result<(), String> {
    match a.dry_run || a.i_understand_this_transmits {
        true => Ok(()),
        false => Err("this transmits: add --i-understand-this-transmits, or --dry-run to write the IQ instead".into()),
    }
}

/// The dry run's radio: the same cs8 bytes the HackRF gets, into a file.
struct DryRun {
    info: DeviceInfo,
    out: std::io::BufWriter<std::fs::File>,
    bytes: Vec<u8>,
}

impl DryRun {
    fn create(path: &Path) -> CoreResult<Self> {
        let f = std::fs::File::create(path).map_err(|e| Error::Device(format!("{}: {e}", path.display())))?;
        Ok(Self { info: DeviceInfo { driver: "dry-run".into(), id: String::new(), label: String::new() }, out: std::io::BufWriter::new(f), bytes: Vec::new() })
    }
}

impl TxDevice for DryRun {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn start(&mut self, _: &TxSettings) -> CoreResult<()> {
        Ok(())
    }
    fn write(&mut self, iq: &[Complex32]) -> CoreResult<()> {
        self.bytes.clear();
        encode(IqFormat::Cs8, iq, &mut self.bytes);
        self.out.write_all(&self.bytes).map_err(|e| Error::Device(e.to_string()))
    }
    fn stop(&mut self) -> CoreResult<()> {
        self.out.flush().map_err(|e| Error::Device(e.to_string()))
    }
}

pub fn run(a: &TransmitSdrArgs, stop: &Arc<AtomicBool>) -> Result<(), String> {
    let (driver, id) = a.device.split_once(':').unwrap_or((&a.device, ""));
    if driver != "hackrf" {
        return Err("only the HackRF transmits: --device hackrf".into());
    }
    hackrf::actual_rate(a.rate)?;
    hackrf::check_frequency(a.freq)?;
    let mode = mode(a)?;
    let mut tx = Transmitter::new();
    tx.timeout_s = a.timeout;
    tx.enable(Some(mode.clone()));
    let (mut src, width_hz, seconds, refused) = source(&a.signal, a.rate, a.seconds, a.timeout)?;
    let plan = Plan { freq_hz: a.freq, rate: a.rate, width_hz, gain_db: a.gain, amp: false, seconds, refused };
    match tx.check(&plan) {
        Ok(v) => println!("gate: allowed ({} mode): {v}", mode.name()),
        Err(e) => {
            println!("gate: refused: {e}");
            return Err(e);
        }
    }
    armed(a)?;
    if let Mode::Amateur { callsign } = &mode {
        eprintln!("Amateur: a low-pass or band-pass filter for the band must be on the HackRF's output; identify as {callsign} as your licence requires.");
    }
    let tx_stop = tx.stop_flag();
    let mut feed = |b: &mut [Complex32]| {
        if stop.load(Ordering::Relaxed) {
            tx_stop.store(true, Ordering::Relaxed);
        }
        src(b)
    };
    if a.dry_run {
        let log = tx.transmit(&plan, || Ok(Box::new(DryRun::create(&a.out)?) as Box<dyn TxDevice>), &mut feed)?;
        println!("{log}");
        println!("wrote {} (cs8, {} S/s; nothing transmitted)", a.out.display(), a.rate);
        return Ok(());
    }
    let info = DeviceInfo { driver: "hackrf".into(), id: id.into(), label: String::new() };
    eprintln!("ON AIR: {:.6} MHz for {seconds:.1} s (Ctrl-C stops)", a.freq / 1e6);
    let r = tx.transmit(&plan, || sdr_dev_hackrf::HackRfPlugin.open_tx(&info), &mut feed);
    eprintln!("off air");
    for l in tx.log() {
        println!("{l}");
    }
    r.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    #[command(args_override_self = true)]
    struct Cli {
        #[command(flatten)]
        a: TransmitSdrArgs,
    }

    fn args(extra: &str) -> TransmitSdrArgs {
        let base = "x --device hackrf --freq 433.92M --rate 2M --mode srd --signal tone:100000 --seconds 0.1 --dry-run";
        Cli::parse_from(format!("{base} {extra}").split_whitespace()).a
    }

    #[test]
    fn dry_run_writes_the_iq_and_refusals_write_nothing() {
        let out = std::env::temp_dir().join(format!("rustsdr_transmit_sdr_{}.cs8", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let a = args(&format!("--out {}", out.display()));
        let stop = Arc::default();
        run(&a, &stop).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        // 0.1 s with the gate's 5 ms fade on each side.
        assert_eq!(bytes.len(), 2 * 220_000);
        // A tone at 0.7 of full scale: every sample's magnitude between the fades is about 0.7 · 127
        // (rounding and the dither each move I and Q by under a step).
        assert!(bytes[20_000..bytes.len() - 20_000].chunks(2).all(|c| ((c[0] as i8 as f32).hypot(c[1] as i8 as f32) - 88.9).abs() < 2.5));
        std::fs::remove_file(&out).unwrap();
        // Protected band, outside the SRD segment, over the timeout, no callsign: refused, no file.
        // A broadcast test signal over the air, in SRD or amateur mode: refused, conducted only.
        for bad in ["--freq 1090M --mode conducted", "--freq 440M", "--seconds 61", "--mode amateur --freq 144.3M", "--signal dab --rate 4M", "--signal dab --rate 4M --mode amateur --callsign OZ1ABC --freq 435M"] {
            let a = args(&format!("--out {} {bad}", out.display()));
            assert!(run(&a, &stop).is_err(), "{bad}");
            assert!(!out.exists(), "{bad}");
        }
        assert!(run(&args("--signal file:/nonexistent.cs8"), &stop).is_err());
        // The gate's own words for the broadcast test signal, and conducted mode lets it through.
        let a = args(&format!("--out {} --signal dvbt --rate 10M --freq 474M", out.display()));
        let e = run(&a, &stop).unwrap_err();
        assert!(e.contains("conducted mode"), "{e}");
        run(&args(&format!("--out {} --signal dab --rate 4M --mode conducted --seconds 0.1", out.display())), &stop).unwrap();
        assert_eq!(std::fs::read(&out).unwrap().len(), 2 * 440_000);
        std::fs::remove_file(&out).unwrap();
    }

    /// A saved flowgraph ending in Radio sink feeds the transmission, as in the Transmit tab.
    #[test]
    fn dry_run_sends_a_flowgraph() {
        let dir = std::env::temp_dir();
        let (graph, out) = (dir.join(format!("rustsdr_transmit_sdr_{}.json", std::process::id())), dir.join(format!("rustsdr_transmit_sdr_flow_{}.cs8", std::process::id())));
        let g = r#"{"blocks": [{"id": "sig", "kind": "tx_signal", "params": {"signal": "tone:100000"}}, {"id": "tx", "kind": "radio_sink"}], "edges": [["sig", 0, "tx", 0]]}"#;
        std::fs::write(&graph, g).unwrap();
        run(&args(&format!("--out {} --signal flow:{}", out.display(), graph.display())), &Arc::default()).unwrap();
        assert_eq!(std::fs::read(&out).unwrap().len(), 2 * 220_000);
        assert!(run(&args("--signal flow:/nonexistent.json"), &Arc::default()).is_err());
        _ = std::fs::remove_file(graph);
        _ = std::fs::remove_file(out);
    }

    /// A message mode sends the whole message without --seconds, then stops.
    #[test]
    fn dry_run_sends_a_whole_message() {
        let out = std::env::temp_dir().join(format!("rustsdr_transmit_sdr_cw_{}.cs8", std::process::id()));
        let mut a = args(&format!("--out {} --mode amateur --callsign OZ1ABC --freq 144.05M --signal cw:TEST", out.display()));
        a.seconds = None;
        run(&a, &Arc::default()).unwrap();
        let want = sdr_txmodes::parse("cw:TEST").unwrap().duration_s().unwrap() * 2e6;
        let got = std::fs::read(&out).unwrap().len() as f64 / 2.0;
        std::fs::remove_file(&out).unwrap();
        assert!((got - want).abs() < 0.01 * want, "{got} samples, {want} expected");
    }

    /// A repeat until stopped runs to the timeout in whole rounds; the gate counts all of it, so
    /// in the 1 % segment at 868 MHz (36 s an hour) a 60 s run is refused.
    #[test]
    fn dry_run_repeats_until_the_timeout() {
        let out = std::env::temp_dir().join(format!("rustsdr_transmit_sdr_rep_{}.cs8", std::process::id()));
        let mut a = args(&format!("--out {} --timeout 5 --signal repeat:0,0.5,ook:pt2262,01F10FF0110F", out.display()));
        a.seconds = None;
        run(&a, &Arc::default()).unwrap();
        let round = sdr_txmodes::parse("ook:pt2262,01F10FF0110F").unwrap().duration_s().unwrap() + 0.5;
        // Whole rounds, and the gate's two 5 ms fades.
        let want = (5.0 / round).floor() * round * 2e6 + 20_000.0;
        let got = std::fs::read(&out).unwrap().len() as f64 / 2.0;
        std::fs::remove_file(&out).unwrap();
        assert!((got - want).abs() < 1.0, "{got} samples, {want} expected");
        let mut a = args(&format!("--out {} --freq 868.3M --timeout 60 --signal repeat:0,0.5,ook:pt2262,01F10FF0110F", out.display()));
        a.seconds = None;
        assert!(run(&a, &Arc::default()).unwrap_err().contains("duty cycle"));
        assert!(!out.exists());
    }

    #[test]
    fn sending_needs_the_flag() {
        let mut a = args("");
        assert!(armed(&a).is_ok());
        a.dry_run = false;
        assert!(armed(&a).unwrap_err().contains("--i-understand-this-transmits"));
        a.i_understand_this_transmits = true;
        assert!(armed(&a).is_ok());
    }

    /// TRANSMITS. Run it by hand only, with a HackRF and an RTL-SDR plugged in, both with antennas
    /// a metre or so apart (or a cable with at least 40 dB attenuation between them):
    /// `cargo test --release -p sdr-server on_air_carrier -- --ignored --nocapture`.
    /// The HackRF sends a carrier at 433.92 MHz in SRD mode at gain 0 (amplifier off) for 1 s;
    /// the RTL-SDR, tuned 250 kHz below, must see a peak 250 kHz up, within 40 kHz for both
    /// radios' crystal errors.
    #[test]
    #[ignore = "transmits: needs a HackRF and an RTL-SDR, run by hand"]
    fn on_air_carrier_received_by_rtlsdr() {
        const F: f64 = 433.92e6;
        const OFF: f64 = 250e3;
        const RATE: f64 = 2.048e6;
        const N: usize = 4096;
        let mut reg = sdr_plugin_api::Registry::default();
        sdr_dev_rtlsdr::register(&mut reg);
        let mut rx = reg.device("rtlsdr").unwrap().open(&DeviceInfo { driver: "rtlsdr".into(), id: String::new(), label: String::new() }).unwrap();
        rx.set_sample_rate(RATE).unwrap();
        rx.set_frequency(F - OFF).unwrap();
        let mut buf = vec![Complex32::default(); 1 << 16];
        let mut listen = |rx: &mut Box<dyn sdr_core::Device>, secs: f64| {
            let mut spec = sdr_dsp::Spectrum::new(N, N);
            let (mut sum, mut frames) = (vec![0.0f32; N], 0.0f32);
            let t = std::time::Instant::now();
            while t.elapsed().as_secs_f64() < secs {
                let n = rx.read(&mut buf).unwrap();
                for c in buf[..n].chunks(N) {
                    if let Some(db) = spec.push(c) {
                        sum.iter_mut().zip(db).for_each(|(s, d)| *s += d);
                        frames += 1.0;
                    }
                }
            }
            // Mean dB per bin.
            sum.iter().map(|s| s / frames).collect::<Vec<f32>>()
        };
        listen(&mut rx, 0.3);
        let quiet = listen(&mut rx, 0.4);
        let sender = std::thread::spawn(|| {
            let mut tx = Transmitter::new();
            tx.enable(Some(Mode::Srd { antenna_dbi: 0.0 }));
            let plan = Plan { freq_hz: F, rate: 2e6, width_hz: 0.0, gain_db: 0, amp: false, seconds: 1.0, refused: Refused::default() };
            let mut g = Generator::new(Signal::Carrier, 2e6, LEVEL).unwrap();
            let info = DeviceInfo { driver: "hackrf".into(), id: String::new(), label: String::new() };
            tx.transmit(&plan, || sdr_dev_hackrf::HackRfPlugin.open_tx(&info), &mut |b: &mut [Complex32]| {
                g.fill(b);
                b.len()
            })
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        let on = listen(&mut rx, 0.4);
        sender.join().unwrap().unwrap();
        let hz = |k: usize| (k as f64 - (N / 2) as f64) * RATE / N as f64;
        // Away from the RTL-SDR's own DC spike.
        let k = (0..N).filter(|&k| hz(k).abs() > 20e3).max_by(|a, b| on[*a].total_cmp(&on[*b])).unwrap();
        println!("peak {:+.1} kHz, {:.1} dB above the same bin before", hz(k) / 1e3, on[k] - quiet[k]);
        assert!((hz(k) - OFF).abs() < 40e3, "peak at {:+.1} kHz", hz(k) / 1e3);
        assert!(on[k] - quiet[k] > 10.0, "the HackRF's carrier is not 10 dB above what was there before");
    }
}
