//! `rustsdr`: the headless frontend. Every subcommand drives the same `Session` the desktop app uses.

mod power;
mod radar;
mod activity;
mod analyse;
mod bits;
mod calibrate;
mod flyover;
mod licences;
mod mcp;
mod packet_bbs;
mod position;
mod radioid;
mod remote;
mod reverse;
mod rtltcp;
mod satfix;
mod sigid;
mod freedv;
mod interference;
mod source;
mod survey;
mod tls;
mod transmit;
mod transmit_sdr;
mod web;
mod wifi_fix;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Parser)]
#[command(
    name = "rustsdr",
    version,
    about = "RustSDR from the command line: list devices, listen, record IQ, serve a web receiver, control it remotely.",
    after_help = "Examples:\n  rustsdr devices                              radios and sound outputs\n  rustsdr listen -d rtlsdr -f 100.8M -m wfm    play a station\n  rustsdr serve -d rtlsdr -f 100M              web receiver on http://127.0.0.1:8073\n  rustsdr record -d rtlsdr -f 433.92M --seconds 10 --out keyfob.cu8\n\nFrequencies take k, M or G (100.8M); `rustsdr <command> --help` shows each command's options.\nThe demo radio needs no hardware: -d demo."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List connected SDR devices and sound outputs.
    Devices,
    /// Demodulate a station and play it (or save it as WAV).
    ///
    /// Example: rustsdr listen --device rtlsdr --freq 100.8M --mode wfm
    Listen {
        #[command(flatten)]
        source: source::SourceArgs,
        #[command(flatten)]
        radio: source::RadioArgs,
        #[command(flatten)]
        interop: source::InteropArgs,
        /// Write audio to this WAV file instead of playing it.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Stop after this many seconds.
        #[arg(long)]
        seconds: Option<f64>,
        /// Sound output name (see `rustsdr devices`); default: system default.
        #[arg(long)]
        output: Option<String>,
        /// Scan these frequencies (comma-separated, e.g. 446.00625M,446.01875M) with --squelch:
        /// it stays on one while the squelch is open and 3 s after, and moves on when it is quiet.
        #[arg(long, value_delimiter = ',', value_parser = source::parse_hz, requires = "squelch")]
        scan: Vec<f64>,
    },
    /// Record raw IQ samples to a file (.cu8, .cs8, .cs16, .cf32 or .wav).
    ///
    /// Example: rustsdr record --device rtlsdr --freq 433.92M --rate 2.048M --seconds 10 --out keyfob.cu8
    ///
    /// Several coherent RTL-SDRs (interleaved cf32 + a .json sidecar): rustsdr record --coherent kraken --freq 99.9M --gain 30 --seconds 20 --out fm.cf32
    Record {
        #[command(flatten)]
        source: source::SourceArgs,
        #[command(flatten)]
        coherent: radar::CoherentArgs,
        /// The IQ file to write; its extension sets the format.
        #[arg(long)]
        out: PathBuf,
        /// How long to record.
        #[arg(long, default_value_t = 10.0)]
        seconds: f64,
    },
    /// Passive radar on a `record --coherent` file: prints detections and tracks as JSON lines, saves delay-Doppler images.
    ///
    /// Example: rustsdr radar fm.cf32 --illuminator fm --cpi 1 --out radar-png --adsb adsb.jsonl --tx 55.68,12.52,250 --rx 55.70,12.40
    Radar(radar::RadarArgs),
    /// Run a web receiver: spectrum, waterfall, tuning and live audio in any browser.
    ///
    /// Local only by default. To listen from elsewhere, bind to all interfaces
    /// (--listen 0.0.0.0:8073); a password token is then required and printed at start.
    ///
    /// Example: rustsdr serve --device rtlsdr --freq 100M --presets my.jsonl
    Serve {
        #[command(flatten)]
        source: source::SourceArgs,
        #[command(flatten)]
        radio: source::RadioArgs,
        #[command(flatten)]
        interop: source::InteropArgs,
        #[command(flatten)]
        web: web::WebArgs,
    },
    /// Share a device with other programs (SDR++, gqrx, SDR#, …) as an rtl_tcp server.
    ///
    /// Example: rustsdr rtl-tcp --device rtlsdr --listen 0.0.0.0:1234
    RtlTcp {
        #[command(flatten)]
        source: source::SourceArgs,
        /// Address to listen on. Anyone who can reach it can use the device; 0.0.0.0 opens it to the network.
        #[arg(long, default_value = "127.0.0.1:1234")]
        listen: std::net::SocketAddr,
    },
    /// Control a running `rustsdr serve` (tune, change mode, gain, …).
    ///
    /// Example: rustsdr remote --server http://host:8073 tune 101.2M
    Remote(remote::RemoteArgs),
    /// Sweep a frequency range and log its power spectrum (text, rtl_power CSV or a matrix file).
    ///
    /// Example: rustsdr power --device rtlsdr --freq 88M:108M --bins 256 --time 1 --format csv --out fm.csv
    Power(power::PowerArgs),
    /// Watch a range and log each signal once: when it started, where, how wide, how strong, how long.
    ///
    /// Example: rustsdr activity --device rtlsdr --freq 430M:440M --threshold 10 --gap 3 --format csv --out uhf.csv
    Activity(activity::ActivityArgs),
    /// Find digital-voice carriers in a band and name their protocol, colour code, NAC or RAN.
    ///
    /// Example: rustsdr survey 438M 439M --device rtlsdr --passes 5
    Survey(survey::SurveyArgs),
    /// Stream from a device and check it delivers its nominal sample rate without losing samples.
    ///
    /// Example: rustsdr test --device rtlsdr --rate 2.4M --seconds 30
    ///
    /// Coherent sync accuracy and drift: rustsdr test --coherent 1000,1001 --freq 99.9M --seconds 600
    Test(power::TestArgs),
    /// Measure the receiver's clock error (ppm) against GSM or LTE base stations.
    ///
    /// Example: rustsdr calibrate --device rtlsdr --band EGSM   (or --freq 935.2M for one channel)
    Calibrate(calibrate::CalibrateArgs),
    /// Send a JS8 or FT8/FT4 message through your transceiver (Hamlib rigctld or VOX).
    ///
    /// Example: rustsdr transmit --rig 127.0.0.1:4532 --audio-out "USB Audio CODEC" --mode js8 --dial 7.078M --offset 1500 --message "@ALLCALL CQ CQ CQ JO65" --call OZ1ABC --licence amateur
    /// Add --dry-run to write transmit.wav instead of keying the rig.
    Transmit(transmit::TransmitArgs),
    /// Send a test signal from a HackRF (carrier, tones, sweep, chirp, noise or your own recording),
    /// conducted, in the licence-free SRD segments or on the amateur bands, through the transmit gate.
    ///
    /// Example: rustsdr transmit-sdr --device hackrf --freq 433.92M --rate 2M --mode srd --signal carrier --seconds 1 --dry-run --out carrier.cs8
    /// Without --dry-run it needs --i-understand-this-transmits.
    TransmitSdr(transmit_sdr::TransmitSdrArgs),
    /// A radio BBS: packet callers connect over the air (AX.25, 1200 baud) and are bridged to a
    /// telnet BBS such as OxideBBS; a KISS TNC on 127.0.0.1:8001. Transmits only through your own
    /// rig, only with --arm.
    ///
    /// Example: rustsdr packet-bbs --bbs 127.0.0.1:2323 --call OZ1ABC-1 --licence amateur --dial 144.6625M --rig rigctld://127.0.0.1:4532 --audio-in "USB Audio CODEC" --audio-out "USB Audio CODEC" --arm
    /// Add --dry-run to write packet-bbs.wav instead of keying the rig.
    PacketBbs(packet_bbs::PacketBbsArgs),
    /// Who holds a licence for a frequency (open government registers), or download one.
    ///
    /// Example: rustsdr licences download ca   (then: rustsdr licences 156.8M --near 44.65,-63.57)
    Licences(licences::LicencesArgs),
    /// Let AI assistants (Claude, ChatGPT, Cursor, VS Code…) use the radio: an MCP server on stdio.
    ///
    /// Example (own session): rustsdr mcp --device demo
    /// Example (control the running app): rustsdr mcp --connect http://127.0.0.1:7357/mcp
    Mcp(mcp::McpArgs),
    /// Estimate your own position from known transmitters: VOR bearings, DAB single-frequency
    /// network delays, cell timing (calibrated at a known place) and signal strength.
    ///
    /// Example: rustsdr position --device rtlsdr --freq 114.5M --decode vor --seconds 30 --db navaids.csv
    /// Calibrate cells where you know you are: rustsdr position --device rtlsdr --freq 935.2M --decode cellscan --calibrate 55.676,12.568
    /// From nearby Wi-Fi: rustsdr position --wifi --wifi-list my-aps.csv   (or --beacondb, which sends the networks' addresses to BeaconDB)
    Position(position::PositionArgs),
    /// Download RadioID.net's amateur DMR/NXDN ID and repeater lists (only changed ones), or look up an ID.
    ///
    /// Example: rustsdr radioid download   then   rustsdr radioid 2620001
    Radioid(radioid::RadioidArgs),
    /// Identify a signal with the Signal Identification Wiki database (downloaded once on request).
    ///
    /// Example: rustsdr sigid download   then   rustsdr sigid 4625k --bandwidth 3k   or   rustsdr sigid --search buzzer
    Sigid(sigid::SigidArgs),
    /// FreeDV digital voice: build its decoder (librade, from the FreeDV project) on this computer, or show whether it is there.
    ///
    /// Example: rustsdr freedv install   then   rustsdr listen --device rtlsdr --freq 14.236M --decode freedv
    Freedv(freedv::FreedvArgs),
    /// Demodulate a recording, a Flipper Zero .sub RAW file or a URH bit export with the 433/868 MHz
    /// front end and print each message's bits and hex (settings found per burst unless given).
    ///
    /// Example: rustsdr bits capture.cu8 --rate 1M --chain man1   or   rustsdr bits remote.sub --coding pwm
    Bits(bits::BitsArgs),
    /// Find the receiver's position from the Doppler curves of low-orbit satellites (NOAA, Meteor,
    /// Orbcomm, cubesats), from `sat_doppler` events or an IQ recording of a pass, with element sets.
    ///
    /// Example: rustsdr satfix track.jsonl --tle weather.txt   or   rustsdr satfix pass.wav --tle weather.txt --norad 57166 --mode qpsk
    Satfix(satfix::SatfixArgs),
    /// Find every emission in a recording, name its modulation (with the evidence, symbol rate,
    /// shift, bits) and group emissions that look like one sender. Receive only.
    ///
    /// Example: rustsdr analyse capture_868000000Hz_2048000sps.wav   or   rustsdr analyse band.cs8 --rate 4M --freq 868M --json
    Analyse(analyse::AnalyseArgs),
    /// Where a recording was made, from the Doppler curves of propeller aircraft and helicopters it
    /// caught, matched against aircraft tracks. Use on your own recordings.
    ///
    /// Example: rustsdr flyover spectrogram rec.wav rec.spec   then detect, fit, fetch, search and refine
    Flyover(flyover::FlyoverArgs),
    /// What is this antenna for? Measures everything a NanoVNA on USB covers and says in plain words
    /// where the antenna on its port 1 is tuned, how well, which common bands that covers and what
    /// kind of antenna it looks like. The analyser sends a weak test signal (a few µW) while it measures.
    ///
    /// Example: rustsdr antenna   or   rustsdr antenna --json
    Antenna {
        /// The report as JSON (ranges, SWR, kind, text) instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Report on connected USB radios RustSDR cannot use yet, as Markdown to send to the developers
    /// (or to an AI assistant) so a driver can be written. Close other programs using the radio first.
    ///
    /// Example: rustsdr diagnose --out radio-report.md
    Diagnose {
        /// Also list USB devices that do not look like radios.
        #[arg(long)]
        all: bool,
        /// Write the report to this file instead of the screen.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    // Ctrl-C stops long-running commands cleanly (WAV files get finalized, devices closed).
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        flag.store(true, Ordering::Relaxed);
    });
    let result = match cli.cmd {
        Cmd::Devices => source::list_devices(),
        Cmd::Listen { source, radio, interop, out, seconds, output, scan } => tokio::task::spawn_blocking(move || source::listen(&source, &radio, &interop, out, seconds, output, &scan, &stop)).await.expect("listen task"),
        Cmd::Record { source, coherent, out, seconds } => tokio::task::spawn_blocking(move || match coherent.coherent {
            Some(_) => radar::open(&source, &coherent).and_then(|mut dev| radar::record(&mut dev, &out, seconds, &stop)),
            None => source::record(&source, &out, seconds, &stop),
        }).await.expect("record task"),
        Cmd::Radar(args) => tokio::task::spawn_blocking(move || radar::radar(&args, &stop)).await.expect("radar task"),
        Cmd::Serve { source, radio, interop, web } => web::serve(source, radio, interop, web, stop).await,
        Cmd::RtlTcp { source, listen } => tokio::task::spawn_blocking(move || rtltcp::serve(&source, listen, &stop)).await.expect("rtl_tcp task"),
        Cmd::Remote(args) => remote::run(args),
        Cmd::Power(args) => tokio::task::spawn_blocking(move || power::power(&args, &stop)).await.expect("power task"),
        Cmd::Activity(args) => tokio::task::spawn_blocking(move || activity::run(&args, &stop)).await.expect("activity task"),
        Cmd::Survey(args) => tokio::task::spawn_blocking(move || survey::run(&args, &stop)).await.expect("survey task"),
        Cmd::Test(args) => tokio::task::spawn_blocking(move || power::test(&args, &stop)).await.expect("test task"),
        Cmd::Calibrate(args) => tokio::task::spawn_blocking(move || calibrate::run(&args, &stop)).await.expect("calibrate task"),
        Cmd::Transmit(args) => tokio::task::spawn_blocking(move || transmit::run(&args, &stop)).await.expect("transmit task"),
        Cmd::TransmitSdr(args) => tokio::task::spawn_blocking(move || transmit_sdr::run(&args, &stop)).await.expect("transmit-sdr task"),
        Cmd::PacketBbs(args) => tokio::task::spawn_blocking(move || packet_bbs::run(&args, &stop)).await.expect("packet-bbs task"),
        Cmd::Licences(args) => tokio::task::spawn_blocking(move || licences::run(&args, &stop)).await.expect("licences task"),
        Cmd::Mcp(args) => tokio::task::spawn_blocking(move || mcp::run(args, &stop)).await.expect("mcp task"),
        Cmd::Position(args) => tokio::task::spawn_blocking(move || position::run(&args, &stop)).await.expect("position task"),
        Cmd::Radioid(args) => tokio::task::spawn_blocking(move || radioid::run(&args)).await.expect("radioid task"),
        Cmd::Sigid(args) => tokio::task::spawn_blocking(move || sigid::run(&args, &stop)).await.expect("sigid task"),
        Cmd::Freedv(args) => tokio::task::spawn_blocking(move || freedv::run(&args, &stop)).await.expect("freedv task"),
        Cmd::Bits(args) => tokio::task::spawn_blocking(move || bits::run(&args, &stop)).await.expect("bits task"),
        Cmd::Satfix(args) => tokio::task::spawn_blocking(move || satfix::run(&args, &stop)).await.expect("satfix task"),
        Cmd::Analyse(args) => tokio::task::spawn_blocking(move || analyse::run(&args, &stop)).await.expect("analyse task"),
        Cmd::Flyover(args) => tokio::task::spawn_blocking(move || flyover::run(&args, &stop)).await.expect("flyover task"),
        Cmd::Antenna { json } => tokio::task::spawn_blocking(move || {
            let (about, r) = sdr_vna::serial::analyse_antenna()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "analyser": about, "report": r })).map_err(|e| e.to_string())?);
            } else {
                println!("{about}\n\n{}", r.text.join("\n\n"));
            }
            Ok(())
        })
        .await
        .expect("antenna task"),
        Cmd::Diagnose { all, out } => {
            let report = tokio::task::spawn_blocking(move || sdr_diagnose::report(all)).await.expect("diagnose task");
            match out {
                Some(path) => std::fs::write(&path, report).map(|_| eprintln!("Report written to {}", path.display())).map_err(|e| format!("{}: {e}", path.display())),
                None => {
                    print!("{report}");
                    Ok(())
                }
            }
        }
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
