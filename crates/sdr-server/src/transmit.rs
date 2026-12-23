//! `rustsdr transmit`: send one JS8 or FT8/FT4 message through a transceiver (rigctld or VOX),
//! or with `--dry-run` write the audio to a WAV file instead of keying anything.

use crate::source::parse_hz;
use sdr_rig::{Job, Link, Mode, Operator, Status, ft8, js8};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[derive(clap::Args)]
pub struct TransmitArgs {
    /// js8, ft8 or ft4.
    #[arg(long)]
    pub mode: String,
    /// JS8 speed: normal, fast, JS8 40, slow or JS8 60.
    #[arg(long, default_value = "normal")]
    pub speed: String,
    /// The text. JS8: anything ("@ALLCALL CQ CQ CQ JO65", "HB", "K1ABC HELLO"); FT8/FT4: a standard
    /// message with your callsign ("CQ OZ1ABC JO65", "K1ABC OZ1ABC -12", "K1ABC OZ1ABC RR73").
    #[arg(long)]
    pub message: String,
    /// Rig dial frequency (USB), e.g. 7.078M.
    #[arg(long)]
    pub dial: String,
    /// Audio frequency of the signal's lowest tone (Hz).
    #[arg(long, default_value_t = 1500.0)]
    pub offset: f64,
    /// rigctld address (`rigctld -m <model> -r <port>` must be running).
    #[arg(long, default_value = sdr_rig::rigctld::DEFAULT_ADDR, conflicts_with = "vox")]
    pub rig: String,
    /// No CAT: the rig transmits on the audio (VOX); set its dial and USB/DATA mode by hand.
    #[arg(long)]
    pub vox: bool,
    /// Sound output connected to the rig (see `rustsdr devices`); default: system default.
    #[arg(long)]
    pub audio_out: Option<String>,
    /// Audio level 0–1. Start low and raise it until the rig gives the power you want with little
    /// or no ALC; overdriving splatters across the band.
    #[arg(long, default_value_t = 0.3)]
    pub level: f32,
    /// Your callsign (required).
    #[arg(long, env = "RUSTSDR_CALL")]
    pub call: String,
    /// Your grid locator, e.g. JO65.
    #[arg(long, env = "RUSTSDR_GRID", default_value = "")]
    pub grid: String,
    /// Your licence: `amateur`, or `none` (licence-free bands only, i.e. no HF).
    #[arg(long, env = "RUSTSDR_LICENCE")]
    pub licence: String,
    /// JS8: the station a directed message goes to.
    #[arg(long)]
    pub to: Option<String>,
    /// Write the audio to `--out` instead of transmitting (checks still apply).
    #[arg(long)]
    pub dry_run: bool,
    /// The WAV file `--dry-run` writes.
    #[arg(long, default_value = "transmit.wav")]
    pub out: PathBuf,
}

pub fn mode(mode: &str, speed: &str) -> Result<Mode, String> {
    Ok(match mode.to_ascii_lowercase().as_str() {
        "js8" => Mode::Js8(js8::Submode::ALL.into_iter().find(|s| s.name().eq_ignore_ascii_case(speed)).ok_or(format!("unknown JS8 speed {speed}; use {}", js8::Submode::ALL.map(|s| s.name()).join(", ")))?),
        "ft8" => Mode::Ft(ft8::Mode::Ft8),
        "ft4" => Mode::Ft(ft8::Mode::Ft4),
        _ => return Err(format!("unknown mode {mode}; use js8, ft8 or ft4")),
    })
}

pub fn run(a: &TransmitArgs, stop: &Arc<AtomicBool>) -> Result<(), String> {
    let amateur = match a.licence.to_ascii_lowercase().as_str() {
        "amateur" => true,
        "none" => false,
        _ => return Err("--licence must be amateur or none".into()),
    };
    let op = Operator { call: a.call.clone(), grid: a.grid.clone(), amateur };
    let job = Job::new(mode(&a.mode, &a.speed)?, &a.message, &op, a.to.as_deref(), parse_hz(&a.dial)?, a.offset)?;
    let band = sdr_rig::transmit::authorize(&job, &op)?;
    let secs = job.slots.len() as f64 * job.period_s;
    if a.dry_run {
        job.write_wav(a.level, &a.out)?;
        println!("{band}: {} slot(s), {secs:.0} s of audio written to {} (nothing transmitted)", job.slots.len(), a.out.display());
        return Ok(());
    }
    let link = if a.vox { Link::Vox } else { Link::Cat(a.rig.clone()) };
    if a.vox {
        eprintln!("VOX: set the rig to {:.3} kHz USB/DATA yourself.", job.dial_hz / 1e3);
    }
    let done = sdr_rig::transmit::transmit(&job, &op, &link, a.audio_out.as_deref(), a.level, stop, |s| match s {
        Status::Waiting { at, slot, of } => eprintln!("slot {}/{of}: waiting {:.1} s for the next period (Ctrl-C stops)", slot + 1, at - sdr_rig::transmit::now()),
        Status::Keyed { slot, of } => eprintln!("slot {}/{of}: TRANSMITTING", slot + 1),
    })?;
    eprintln!("done ({done}); PTT released");
    Ok(())
}
