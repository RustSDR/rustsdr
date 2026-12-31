//! Transmit signals from text, for the HackRF's transmit gate: voice from WAV files (AM, NFM, WFM,
//! SSB) and the amateur digital modes built with the encoders already in the tree (CW, RTTY,
//! PSK31, FT8/FT4, JS8, WSPR, SSTV, APRS, POCSAG), fixed-code remote frames for your own
//! devices (PT2262, EV1527, Intertechno), LoRa, Meshtastic, MeshCore, BLE, ANT and nRF24 frames for
//! your own nodes and devices, a picture painted on the waterfall, and DAB and DVB-T
//! test signals for RustSDR's own receivers through a cable. [`parse`] gives an `sdr_dsp::siggen::Signal`
//! for its `Generator`, and knows the test signals too.

use num_complex::Complex32;
use sdr_dsp::modulate::{self as m, Baseband, MPX_RATE, NARROW_RATE};
pub use sdr_dsp::siggen::{Generator, Refused, Signal};

/// Where the digital modes sit on USB: the RF frequency is the dial plus this.
pub const AUDIO_HZ: f64 = 1500.0;
/// RTTY's audio centre: mark 2295 Hz, space 2125 Hz on USB (mark the higher RF frequency).
const RTTY_HZ: f64 = 2210.0;
/// Room left around a digital mode's tones by its SSB filter.
const GUARD_HZ: f64 = 200.0;
/// Speech: SSB passband, and the audio band of AM and NFM.
const SSB_LO: f64 = 300.0;
const SSB_HI: f64 = 2700.0;
const SPEECH_HZ: f64 = 3000.0;
/// Speed of CW, and of the CW identification.
const WPM: f64 = 20.0;
/// Spectrum painting: how wide and how long unless told, and the most of each (a picture is built
/// whole, so these bound its memory).
const PAINT_WIDTH_HZ: f64 = 200e3;
const PAINT_S: f64 = 10.0;
const PAINT_MAX_HZ: f64 = 500e3;
const PAINT_MAX_S: f64 = 30.0;
/// A fixed-code remote's clock (one short pulse, µs), and how many frames one press sends.
const OOK_T_US: u32 = 350;
const OOK_REPEATS: usize = 10;
/// Most messages one repeat sends, and the longest gap after each, s.
const REPEAT_MAX: u32 = 1000;
const GAP_MAX_S: f64 = 3600.0;

/// The signals [`parse`] knows, for help texts and errors (voice from the microphone is sent by
/// the Transmit tab only, through [`live`]).
pub const HELP: &str = "carrier, tone:HZ, two-tone:HZ,HZ, sweep:FROM,TO, chirp:FROM,TO, noise; \
am:WAV, nfm:WAV[,DEV], wfm:WAV[,ps=NAME,pi=HEX], usb:WAV, lsb:WAV; am:mic, nfm:mic[,DEV], wfm:mic, usb:mic, lsb:mic; cw:TEXT[,WPM], rtty:TEXT, psk31:TEXT, \
ft8:MESSAGE, ft4:MESSAGE, js8:CALL,TEXT, wspr:CALL,GRID,DBM, sstv:IMAGE[,MODE], \
aprs:SOURCE>DEST[,PATH]:TEXT, pocsag:RIC,TEXT; ook:pt2262,CODE[,N], ook:ev1527,ID,BUTTON[,N], \
ook:intertechno,HOUSE,UNIT,on|off[,N], ism:PROTOCOL,FIELD=VALUE,...; lora:PRESET,HEX, meshtastic:CHANNEL,KEY,TEXT[,preset=NAME][,from=NODE], \
meshcore:CHANNEL,KEY,TEXT[,preset=NAME][,from=NAME], ble:37|38|39,NAME[,DATA], ant:hr,DEVICE,BPM, ant:DEVICE,TYPE,PAGE, \
nrf24:250k|1M|2M,ADDRESS,PAYLOAD; paint:IMAGE[,SECONDS[,WIDTH]]; dab[:LABEL], dvbt (conducted only); \
repeat:N,GAP_S,SIGNAL; add ,id=CALL to end with a CW identification";

/// A signal from its text form ([`HELP`]). Files are read and the whole signal is built here.
pub fn parse(s: &str) -> Result<Signal, String> {
    if is_live(s) {
        return Err(format!("{s} is voice from the microphone: the Transmit tab sends it"));
    }
    let (kind, args) = s.split_once(':').unwrap_or((s, ""));
    if kind == "repeat" {
        return repeat(args);
    }
    // The ISM layouts have a field of that name and never take an identification.
    let (args, id) = match args.rsplit_once(",id=").filter(|_| kind != "ism") {
        Some((a, call)) => (a, Some(callsign(call)?)),
        None => (args, None),
    };
    let id = id.as_deref();
    let need = |ok: bool, what: &str| if ok { Ok(()) } else { Err(format!("{kind}: {what}")) };
    let bb = match kind {
        "am" | "nfm" | "usb" | "lsb" => {
            let (file, dev) = match (kind, args.rsplit_once(',')) {
                ("nfm", Some((f, d))) => (f, d.trim().parse::<f64>().map_err(|_| format!("nfm: not a deviation in Hz: {d}"))?),
                _ => (args, 2500.0),
            };
            need((100.0..=10e3).contains(&dev), "deviation 100–10000 Hz")?;
            let audio = with_id(wav(file, NARROW_RATE)?.0, id, 800.0, NARROW_RATE);
            match kind {
                "am" => Baseband::am(s, &audio, SPEECH_HZ),
                "nfm" => Baseband::fm(s, &audio, NARROW_RATE, dev, SPEECH_HZ, 750e-6),
                _ => Baseband::ssb(s, &audio, SSB_LO, SSB_HI, kind == "usb"),
            }
        }
        "wfm" => {
            let (file, rds) = rds_options(args)?;
            let (l, r) = wav(file, MPX_RATE)?;
            let (l, r) = (with_id(l, id, 800.0, MPX_RATE), r.map(|r| with_id(r, id, 800.0, MPX_RATE)));
            Baseband::wfm(s, &l, r.as_deref(), rds)
        }
        "cw" => {
            let (text, wpm) = match args.rsplit_once(',').map(|(t, w)| (t, w.trim().parse::<f64>())) {
                Some((t, Ok(w))) => (t, w),
                _ => (args, WPM),
            };
            need((5.0..=60.0).contains(&wpm), "speed 5–60 WPM")?;
            need(!text.trim().is_empty(), "no text")?;
            let text = id.map_or(text.to_string(), |c| format!("{text} DE {c}"));
            Baseband::cw(s, &text, wpm)
        }
        "rtty" => {
            need(!args.trim().is_empty(), "no text")?;
            let track = sdr_ch_fsk::synth::rtty(args, 45.45, 170.0, false, NARROW_RATE);
            usb(s, m::tones(track.iter().map(|f| RTTY_HZ + *f as f64), NARROW_RATE), RTTY_HZ - 85.0, RTTY_HZ + 85.0, id)
        }
        "psk31" => {
            need(!args.trim().is_empty(), "no text")?;
            let amp = sdr_ch_psk::synth::bpsk(args, 31.25, NARROW_RATE);
            let audio = amp.iter().enumerate().map(|(i, a)| a * (std::f64::consts::TAU * AUDIO_HZ * i as f64 / NARROW_RATE).cos() as f32).collect();
            usb(s, audio, AUDIO_HZ - 31.25, AUDIO_HZ + 31.25, id)
        }
        "ft8" | "ft4" => {
            let mode = if kind == "ft8" { ft8::Mode::Ft8 } else { ft8::Mode::Ft4 };
            let text = args.trim().to_uppercase();
            let bits = ft8::pack(&text).ok_or(format!("\"{text}\" is not a valid {} message", mode.name()))?;
            let wave = ft8::modem::waveform(&mode.encode(&bits), mode, AUDIO_HZ, NARROW_RATE);
            // Started on a period boundary, the tones begin where receivers expect them.
            let audio = silence(mode.start_s(), NARROW_RATE).chain(wave.iter().map(|c| c.im)).collect();
            usb(s, audio, AUDIO_HZ, AUDIO_HZ + mode.bandwidth(), id)
        }
        "js8" => {
            let (call, text) = args.split_once(',').ok_or("js8:CALL,TEXT")?;
            let call = callsign(call)?;
            let mode = js8::Submode::Normal;
            let frames = js8::build_frames(text, &call, "", None, mode);
            need(!frames.is_empty(), "nothing to send")?;
            // One frame per period, each starting where JS8Call's own would.
            let period = (mode.period_s() as f64 * NARROW_RATE) as usize;
            let mut audio = vec![0.0; period * frames.len()];
            for (i, f) in frames.iter().enumerate() {
                let start = i * period + (mode.start_s() * NARROW_RATE) as usize;
                for (o, x) in audio[start..].iter_mut().zip(js8::modem::synthesize(&f.tones(mode), mode, AUDIO_HZ, NARROW_RATE)) {
                    *o = x;
                }
            }
            usb(s, audio, AUDIO_HZ, AUDIO_HZ + mode.bandwidth(), id)
        }
        "wspr" => {
            let [call, grid, dbm] = args.split(',').map(str::trim).collect::<Vec<_>>()[..] else {
                return Err("wspr:CALL,GRID,DBM".into());
            };
            let dbm = dbm.parse().map_err(|_| format!("wspr: not a power in dBm: {dbm}"))?;
            let msg = wspr::pack(&call.to_uppercase(), &grid.to_uppercase(), dbm).ok_or("wspr: a callsign, a 4-character grid and 0–60 dBm ending in 0, 3 or 7")?;
            let wave = wspr::decode::waveform(&wspr::fec::tones(msg), AUDIO_HZ, 0.0);
            usb(s, silence(wspr::decode::START_S, NARROW_RATE).chain(wave).collect(), AUDIO_HZ - 3.0, AUDIO_HZ + 3.0, id)
        }
        "sstv" => {
            let (file, mode) = match args.rsplit_once(',') {
                Some((f, name)) if sdr_ch_sstv::mode_by_name(name.trim()).is_some() => (f, name.trim()),
                _ => (args, "Robot 36"),
            };
            let mode = sdr_ch_sstv::mode_by_name(mode).ok_or("unknown SSTV mode")?;
            let img = image::open(file).map_err(|e| format!("{file}: {e}"))?.to_rgb8();
            let (iw, ih) = (img.width() as usize, img.height() as usize);
            // Nearest pixel: the picture is stretched to the mode's size.
            let px = |x: usize, y: usize| img.get_pixel((x * iw / mode.width) as u32, (y * ih / mode.height) as u32).0;
            let tones = sdr_ch_sstv::synth::sstv(mode, mode.lines(), px);
            let freq = sdr_ch_sstv::synth::freq(&tones, NARROW_RATE);
            usb(s, m::tones(freq.iter().map(|f| *f as f64), NARROW_RATE), 1100.0, 2300.0, id)
        }
        "aprs" => {
            let (head, info) = args.split_once(':').ok_or("aprs:SOURCE>DEST:TEXT")?;
            let (from, to) = head.split_once('>').ok_or("aprs:SOURCE>DEST:TEXT")?;
            let mut to = to.split(',').map(str::trim);
            let dest = to.next().unwrap_or_default();
            let path: Vec<&str> = to.collect();
            callsign(from.split('-').next().unwrap_or_default())?;
            need(!dest.is_empty() && dest.len() <= 9, "a destination such as APRS")?;
            let frame = sdr_ch_aprs::synth::frame(&from.trim().to_uppercase(), &dest.to_uppercase(), &path, info);
            let audio = with_id(sdr_ch_aprs::synth::afsk_audio(&frame, NARROW_RATE as f32), id, 1700.0, NARROW_RATE);
            Baseband::fm(s, &audio, NARROW_RATE, 3000.0, SPEECH_HZ, 0.0)
        }
        "pocsag" => {
            let (ric, text) = args.split_once(',').ok_or("pocsag:RIC,TEXT")?;
            let ric: u32 = ric.trim().parse().ok().filter(|r| *r < 1 << 21).ok_or("pocsag: the RIC is 0–2097151")?;
            let bits = sdr_ch_pager::synth::transmission(&[(ric, sdr_ch_pager::synth::message(ric, 3, text, false))], &|_| 0);
            // 1200 Bd, a 1 the lower frequency.
            let per = NARROW_RATE / 1200.0;
            let nrz = (0..(bits.len() as f64 * per) as usize).map(|i| if bits[(i as f64 / per) as usize] { -1.0 } else { 1.0 }).collect();
            Baseband::fm(s, &with_id(nrz, id, 800.0, NARROW_RATE), NARROW_RATE, 4500.0, 1800.0, 0.0)
        }
        "dab" | "dvbt" => {
            need(id.is_none(), "a broadcast test signal carries no CW identification")?;
            let b = if kind == "dab" { dab(s, args)? } else { dvbt(s) };
            // A period that repeats seamlessly, until Stop or the transmission's length.
            return Ok(Signal::Repeat { signal: Box::new(Signal::Baseband(Baseband { refused: refused(kind), ..b })), times: 0, gap_s: 0.0 });
        }
        "lora" | "meshtastic" | "meshcore" => {
            need(id.is_none(), "frames for your own devices carry no CW identification")?;
            lora(s, kind, args)?
        }
        "ble" | "ant" | "nrf24" => {
            need(id.is_none(), "frames for your own devices carry no CW identification")?;
            gfsk(s, kind, args)?
        }
        "paint" => {
            need(id.is_none(), "a CW identification would not fit the picture; send one after it")?;
            paint(s, args)?
        }
        "ook" => {
            need(id.is_none(), "frames for your own devices carry no CW identification")?;
            let (frame, times) = ook_frame(args)?;
            Baseband::ook(s, &frame.repeat(times))
        }
        "ism" => {
            need(id.is_none(), "frames for your own devices carry no CW identification")?;
            Baseband::ook(s, &ism_frame(args)?.repeat(OOK_REPEATS))
        }
        _ => return Signal::parse(s).map_err(|_| format!("unknown signal {s}: use {HELP}")),
    };
    Ok(Signal::Baseband(Baseband { refused: refused(kind), ..bb }))
}

/// The over-the-air modes that may not send `signal` (its kind before the `:`, voice from the
/// microphone too), from TRANSMISSION.md's table: SRD takes the signal generator, narrow voice and
/// frames for your own devices; the amateur bands take everything but those frames; broadcast test
/// signals go into a cable only.
pub fn refused(signal: &str) -> Refused {
    match signal.split_once(':').map_or(signal, |(kind, _)| kind) {
        "wfm" | "cw" | "rtty" | "psk31" | "ft8" | "ft4" | "js8" | "wspr" | "sstv" | "aprs" | "pocsag" | "paint" => Refused { srd: true, amateur: false },
        "ook" | "ism" | "lora" | "meshtastic" | "meshcore" | "ble" | "ant" | "nrf24" => Refused { srd: false, amateur: true },
        "dab" | "dvbt" => Refused::CONDUCTED_ONLY,
        _ => Refused::default(),
    }
}

/// `dab[:LABEL]`: RustSDR's DAB test ensemble (the receiver tests' and the demo radio's: an MP2 and a
/// DAB+ service with labels, dynamic label text, a slideshow and a programme guide) named LABEL, 480 ms
/// at 2.048 MS/s that repeat seamlessly.
fn dab(name: &str, label: &str) -> Result<Baseband, String> {
    let label = match label.trim() {
        "" => "RustSDR DAB",
        l if l.len() <= 16 && l.bytes().all(|b| (0x20..0x7F).contains(&b)) => l,
        l => return Err(format!("dab: the ensemble label is at most 16 plain characters: {l}")),
    };
    let iq = sdr_ch_dab::synth::ensemble(0xC0DE, label, &sdr_ch_dab::synth::demo_services(), 5);
    Ok(broadcast(name, sdr_ch_dab::ofdm::RATE, iq))
}

/// `dvbt`: RustSDR's DVB-T test multiplex (the receiver tests': two services in PAT, PMT and SDT)
/// for an 8 MHz channel, 2k, QPSK, rate 1/2, guard 1/4: two super-frames at the elementary rate
/// that repeat seamlessly.
fn dvbt(name: &str) -> Baseband {
    use sdr_ch_dvbt::ofdm::{CodeRate, Constellation, Guard, Mode, elementary_rate};
    use sdr_ch_dvbt::synth::{Params, Tx, test_packet};
    let p = Params { mode: Mode::K2, guard: Guard(3), constellation: Constellation::Qpsk, rate: CodeRate::R12, cell_id: None };
    // Two super-frames of 4 × 68 symbols carry 504 whole packets (2 bits a cell at rate 1/2), a
    // multiple of the energy dispersal's 8.
    const SYMBOLS: usize = 2 * 4 * 68;
    let packets = (SYMBOLS * Mode::K2.cells() / (204 * 8)) as u64;
    let mut tx = Tx::new(p);
    let mut i = 0u64;
    let mut next = || {
        i += 1;
        test_packet((i - 1) % packets)
    };
    // Periodic packets: the second period starts with every encoder and interleaver as it ends.
    let iq = (0..2 * SYMBOLS).map(|_| tx.symbol(&mut next)).skip(SYMBOLS).flatten().collect();
    broadcast(name, elementary_rate(8e6), iq)
}

/// A broadcast test signal at `rate`, its peak at full scale; its whole band counts as its width.
fn broadcast(name: &str, rate: f64, mut iq: Vec<num_complex::Complex32>) -> Baseband {
    let peak = iq.iter().fold(1e-9f32, |p, s| p.max(s.norm()));
    iq.iter_mut().for_each(|s| *s /= peak);
    Baseband { name: name.into(), rate, samples: iq.into(), fm_deviation_hz: None, half_width_hz: rate / 2.0, refused: Refused::default() }
}

/// `IMAGE[,SECONDS[,WIDTH]]`: the picture painted on a waterfall, WIDTH Hz wide (default
/// [`PAINT_WIDTH_HZ`]) over SECONDS (default [`PAINT_S`]). Each line of it is a set of tones, one per
/// column, each as strong as its pixel on a 40 dB scale (black is off); the bottom line goes first,
/// as waterfalls put the newest line on top.
fn paint(name: &str, args: &str) -> Result<Baseband, String> {
    // Bins per line; the picture spans PAINT_FILL of the working rate, flat in the resampler's passband.
    const N: usize = 1024;
    const PAINT_FILL: f64 = 0.6;
    let (mut file, mut nums) = (args, Vec::new());
    while nums.len() < 2 {
        let Some((f, n)) = file.rsplit_once(',') else { break };
        let Ok(v) = n.trim().parse::<f64>() else { break };
        nums.insert(0, v);
        file = f;
    }
    let secs = nums.first().copied().unwrap_or(PAINT_S);
    let width = nums.get(1).copied().unwrap_or(PAINT_WIDTH_HZ);
    if !(1.0..=PAINT_MAX_S).contains(&secs) || !(1e3..=PAINT_MAX_HZ).contains(&width) {
        return Err(format!("paint: 1–{PAINT_MAX_S} s and 1000–{PAINT_MAX_HZ} Hz wide"));
    }
    let img = image::open(file.trim()).map_err(|e| format!("{file}: {e}"))?.to_luma8();
    let (iw, ih) = (img.width() as usize, img.height() as usize);
    let rate = width / PAINT_FILL;
    let used = (N as f64 * PAINT_FILL) as usize;
    let total = (secs * rate) as usize;
    let lines = total.div_ceil(N);
    let ifft = rustfft::FftPlanner::new().plan_fft_inverse(N);
    let (mut samples, mut line, mut row) = (Vec::with_capacity(lines * N), Vec::new(), usize::MAX);
    for k in 0..lines {
        let r = ih - 1 - k * ih / lines;
        if r != row {
            row = r;
            line = vec![num_complex::Complex32::default(); N];
            for j in 0..used {
                let v = img.get_pixel((j * iw / used) as u32, r as u32).0[0];
                let amp = if v == 0 { 0.0 } else { 10f32.powf(2.0 * (f32::from(v) / 255.0 - 1.0)) };
                // Newman's phases keep the many tones' sum from peaking.
                let phase = std::f64::consts::PI * (j * j) as f64 / used as f64;
                line[(j as isize - used as isize / 2).rem_euclid(N as isize) as usize] = num_complex::Complex32::from_polar(amp, phase as f32);
            }
            ifft.process(&mut line);
        }
        // The same line again and again: its tones stay single lines on the waterfall.
        samples.extend_from_slice(&line);
    }
    samples.truncate(total);
    let peak = samples.iter().fold(1e-9f32, |p, s| p.max(s.norm()));
    samples.iter_mut().for_each(|s| *s /= peak);
    Ok(Baseband { name: name.into(), rate, samples: samples.into(), fm_deviation_hz: None, half_width_hz: rate / 2.0, refused: Refused::default() })
}

/// A fixed-code remote's frame from `pt2262,CODE` (12 symbols of 0, 1 and F), `ev1527,ID,BUTTON` (5
/// hex digits and 1) or `intertechno,HOUSE,UNIT,on|off` (the code-wheel kind: A–P, 1–16), with the
/// pulse timing the ISM decoder knows them by; and how many times to send it, as a remote does
/// (N at the end, 1–100, default [`OOK_REPEATS`]).
fn ook_frame(args: &str) -> Result<(Vec<u32>, usize), String> {
    use sdr_ch_ism::decoders::synth::{bits_of, chip, trit_frame};
    let mut f: Vec<&str> = args.split(',').map(str::trim).collect();
    let fields = match f[0] {
        "pt2262" => 2,
        "ev1527" => 3,
        "intertechno" => 4,
        k => return Err(format!("ook: unknown code {k}: pt2262, ev1527 or intertechno")),
    };
    let times = match f.len().checked_sub(fields) {
        Some(0) => OOK_REPEATS,
        Some(1) => f.pop().and_then(|n| n.parse().ok()).filter(|n| (1..=100).contains(n)).ok_or("ook: the repeat count is 1–100")?,
        _ => return Err(format!("ook: {} takes {} fields", f[0], fields - 1)),
    };
    let frame = match f[..] {
        ["pt2262", code] => {
            let code = code.to_uppercase();
            if code.len() != 12 || !code.chars().all(|c| "01F".contains(c)) {
                return Err("ook: a PT2262 code is 12 symbols of 0, 1 and F".into());
            }
            trit_frame(&code, OOK_T_US)
        }
        ["ev1527", id, button] => {
            let id = u32::from_str_radix(id, 16).ok().filter(|v| *v < 1 << 20).ok_or("ook: an EV1527 ID is 5 hex digits")?;
            let button = u32::from_str_radix(button, 16).ok().filter(|v| *v < 16).ok_or("ook: an EV1527 button is one hex digit")?;
            chip(&bits_of(u64::from(id << 4 | button), 24), OOK_T_US)
        }
        ["intertechno", house, unit, cmd] => {
            let house = house.to_uppercase().bytes().next().filter(|h| house.len() == 1 && (b'A'..=b'P').contains(h)).ok_or("ook: the Intertechno house is A–P")?;
            let unit: u8 = unit.parse().ok().filter(|u| (1..=16).contains(u)).ok_or("ook: the Intertechno unit is 1–16")?;
            let on = match cmd.to_lowercase().as_str() {
                "on" => true,
                "off" => false,
                _ => return Err("ook: the Intertechno command is on or off".into()),
            };
            // Four symbols each of house and unit, the lowest bit first (F = 1), then 0FF and the command.
            let four = |v: u8| (0..4).map(move |i| if v >> i & 1 == 1 { 'F' } else { '0' });
            let code: String = four(house - b'A').chain(four(unit - 1)).chain("0FF".chars()).chain([if on { 'F' } else { '0' }]).collect();
            trit_frame(&code, OOK_T_US)
        }
        _ => unreachable!("the field count was checked"),
    };
    Ok((frame, times))
}

/// The ISM channel's layouts [`ism_frame`] builds.
const ISM_LAYOUTS: &str = "newkaku,id=HEX,unit=0-15,cmd=on|off|allon|alloff|dim[,dim=0-15]; alecto_v3,id=HEX,temp=C,hum=PCT; conrad_pool,id=HEX,temp=C";

/// `PROTOCOL,FIELD=VALUE,…`: a frame in one of the ISM channel's own layouts ([`ISM_LAYOUTS`]),
/// built with its test encoders, to test your own switches, sensors and receivers: KlikAanKlikUit
/// self-learning switches (`newkaku`, T = 275 µs) and the Alecto V3 and Conrad pool thermometers.
/// Rolling codes, car keys, gate and garage remotes, alarms, blinds and tyre sensors are never built.
fn ism_frame(args: &str) -> Result<Vec<u32>, String> {
    use sdr_ch_ism::{alarms, blinds, carkeys, decoders::synth, gates, tpms};
    let (proto, fields) = args.split_once(',').unwrap_or((args, ""));
    let proto = proto.trim().to_lowercase();
    let never = [gates::PROTOCOLS, alarms::PROTOCOLS, blinds::PROTOCOLS, tpms::PROTOCOLS];
    if carkeys::rolling(&proto) || proto == "dooya_v4" || never.iter().flat_map(|p| p.iter()).any(|p| p.name == proto) {
        return Err(format!("ism: {proto} is never sent: no rolling codes, car keys, gate or garage remotes, alarms, blinds or tyre sensors"));
    }
    let mut f = Vec::new();
    for kv in fields.split(',').map(str::trim).filter(|kv| !kv.is_empty()) {
        let (k, v) = kv.split_once('=').ok_or(format!("ism: {kv} is not FIELD=VALUE"))?;
        if f.iter().any(|x: &(&str, &str)| x.0 == k.trim()) {
            return Err(format!("ism: {} given twice", k.trim()));
        }
        f.push((k.trim(), v.trim()));
    }
    let get = |k: &str| f.iter().find(|x| x.0 == k).map(|x| x.1).ok_or(format!("ism: {proto} needs {k}=: {ISM_LAYOUTS}"));
    let hex = |k: &str, bits: u32| get(k).and_then(|v| u32::from_str_radix(v, 16).ok().filter(|n| *n < 1 << bits).ok_or(format!("ism: {k} is hex below {:X}", 1u64 << bits)));
    let num = |k: &str, max: u8| get(k).and_then(|v| v.parse::<u8>().ok().filter(|n| *n <= max).ok_or(format!("ism: {k} is 0–{max}")));
    let tenths = |lo: i32, hi: i32| get("temp").and_then(|v| v.parse::<f64>().ok().map(|t| (t * 10.0).round() as i32).filter(|t| (lo..=hi).contains(t)).ok_or(format!("ism: temp is {:.1} to {:.1} °C", lo as f64 / 10.0, hi as f64 / 10.0)));
    let (frame, known): (_, &[&str]) = match proto.as_str() {
        "newkaku" => {
            let (on, group, dim) = match get("cmd")?.to_lowercase().as_str() {
                "on" => (true, false, None),
                "off" => (false, false, None),
                "allon" => (true, true, None),
                "alloff" => (false, true, None),
                "dim" => (true, false, Some(num("dim", 15)?)),
                c => return Err(format!("ism: cmd is on, off, allon, alloff or dim, not {c}")),
            };
            (synth::newkaku_frame(hex("id", 26)?, group, on, num("unit", 15)?, dim, 275), &["id", "unit", "cmd", "dim"])
        }
        "alecto_v3" => (synth::alecto_frame(hex("id", 8)? as u8, tenths(-2047, 2047)?, num("hum", 100)?), &["id", "temp", "hum"]),
        "conrad_pool" => (synth::conrad_frame(hex("id", 16)? as u16, tenths(-500, 523)?), &["id", "temp"]),
        _ => return Err(format!("ism: no builder for {proto}: {ISM_LAYOUTS}")),
    };
    match f.iter().find(|x| !known.contains(&x.0)) {
        Some((k, _)) => Err(format!("ism: {proto} has no field {k}")),
        None => Ok(frame),
    }
}

/// A Meshtastic sender's node number unless `from=` names one.
const MESHTASTIC_FROM: u32 = 0x5253_4452;

/// `lora:PRESET,HEX` (a raw frame), `meshtastic:CHANNEL,KEY,TEXT` and `meshcore:CHANNEL,KEY,TEXT`
/// (text on a channel you hold the base64 key of, encrypted with it; `preset=` picks another modem
/// preset than LongFast or MeshCore EU/UK Narrow, `from=` the sender: a Meshtastic node number in
/// hex, a MeshCore name): one frame at the preset's spreading factor and bandwidth, the network's
/// sync word, coding rate 4/5, a 16-symbol preamble and a CRC, band-limited to the LoRa bandwidth.
fn lora(name: &str, kind: &str, args: &str) -> Result<Baseband, String> {
    use sdr_ch_lora::{PRESETS, SYNC_MESHCORE, SYNC_MESHTASTIC, meshcore, meshtastic, phy::synth::Tx};
    let (args, opts) = options(args, &["preset", "from"]);
    let opt = |k: &str| opts.iter().find(|o| o.0 == k).map(|o| o.1.trim());
    let preset = |p: &str| {
        let names = PRESETS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ");
        PRESETS.iter().find(|x| x.0.eq_ignore_ascii_case(p.trim())).ok_or(format!("{kind}: unknown LoRa preset {p}: {names}"))
    };
    let ((_, sf, bw, sync), payload) = match kind {
        "lora" => {
            let (p, hex) = args.split_once(',').ok_or("lora:PRESET,HEX")?;
            (*preset(p)?, hex_bytes(hex).ok_or("lora: the frame is hex bytes")?)
        }
        _ => {
            let mut f = args.splitn(3, ',');
            let (Some(channel), Some(key), Some(text)) = (f.next(), f.next(), f.next()) else {
                return Err(format!("{kind}:CHANNEL,KEY,TEXT"));
            };
            if text.trim().is_empty() {
                return Err(format!("{kind}: no text"));
            }
            let clock = unix_time();
            if kind == "meshtastic" {
                let key = meshtastic::Key::parse(channel.trim(), key)?;
                let from = match opt("from") {
                    Some(n) => u32::from_str_radix(n.trim_start_matches('!'), 16).map_err(|_| "meshtastic: from= is a node number in hex, such as !a1b2c3d4")?,
                    None => MESHTASTIC_FROM,
                };
                // A new packet ID each time: nodes drop an ID they have already seen from the sender.
                let p = *preset(opt("preset").unwrap_or("LongFast"))?;
                ((p.0, p.1, p.2, SYNC_MESHTASTIC), meshtastic::synth::packet_on(&key, from, clock.as_nanos() as u32 | 1, 1, text.as_bytes()))
            } else {
                let key = meshcore::Key::parse(channel.trim(), key)?;
                let text = format!("{}: {text}", opt("from").unwrap_or("RustSDR"));
                let p = *preset(opt("preset").unwrap_or("MeshCore EU/UK Narrow"))?;
                ((p.0, p.1, p.2, SYNC_MESHCORE), meshcore::synth::group_text(&key.key, clock.as_secs() as u32, &text))
            }
        }
    };
    if payload.is_empty() || payload.len() > 255 {
        return Err(format!("{kind}: a LoRa frame carries 1–255 bytes, this one {}", payload.len()));
    }
    let tx = Tx { sf, cr: 1, bw, sync_word: sync, preamble: 16, crc: true };
    let rate = 2.0 * bw;
    // The chirps' corners leak past ±bw/2: a filter just inside keeps the signal to the LoRa
    // bandwidth, with silence either side for its ringing.
    const TAPS: usize = 1023;
    let pad = TAPS as f64 / rate;
    let iq = tx.iq(&payload, rate, 0.0, pad, pad, f64::INFINITY, 1);
    let corner = (bw / 2.0 - 5.5 * rate / TAPS as f64) / rate;
    let taps: Vec<Complex32> = sdr_dsp::lowpass_taps(TAPS, corner).into_iter().map(|t| Complex32::new(t, 0.0)).collect();
    let mut f = sdr_dsp::filter::FftFilter::new(&taps);
    let mut out = Vec::new();
    f.process(&iq, &mut out);
    f.process(&vec![Complex32::default(); 4 * TAPS + 64], &mut out);
    out.drain(..(TAPS - 1) / 2);
    out.truncate(iq.len());
    Ok(Baseband { half_width_hz: bw / 2.0, ..broadcast(name, rate, out) })
}

/// `ble:CHANNEL,NAME[,DATA]`: a non-connectable advert (ADV_NONCONN_IND) on advertising channel 37
/// (2402 MHz), 38 (2426 MHz) or 39 (2480 MHz) with the flags, NAME and, when given, DATA (hex,
/// manufacturer data: the company ID first, low byte first), from a random static address made
/// from the name. `ant:hr,DEVICE,BPM`: an ANT+ heart-rate monitor's page 4; `ant:DEVICE,TYPE,PAGE`:
/// any ANT+ page of 8 hex bytes from a device type. `nrf24:RATE,ADDRESS,PAYLOAD`: an Enhanced
/// ShockBurst frame (no acknowledgement asked, CRC-16) to a 3–5 byte address. Each is GFSK at the
/// protocol's bit rate and deviation, built at four samples a bit; that rate is its width.
fn gfsk(name: &str, kind: &str, args: &str) -> Result<Baseband, String> {
    use sdr_ch_packets::{ant, ble, nrf24};
    let f: Vec<&str> = args.split(',').map(str::trim).collect();
    let num = |v: &str, max: u32, what: &str| v.parse::<u32>().ok().filter(|n| (1..=max).contains(n)).ok_or(format!("{kind}: {what} is 1–{max}"));
    let (freq, baud) = match (kind, &f[..]) {
        ("ble", [ch, name, data @ ..]) if data.len() <= 1 => {
            let ch: u8 = ch.parse().ok().filter(|c| (37..=39).contains(c)).ok_or("ble: the advertising channel is 37, 38 or 39")?;
            let data = match data {
                [d] => hex_bytes(d).ok_or("ble: the data is hex bytes")?,
                _ => Vec::new(),
            };
            let mut ad = vec![2, 0x01, 0x06, name.len() as u8 + 1, 0x09];
            ad.extend(name.as_bytes());
            if !data.is_empty() {
                ad.extend([data.len() as u8 + 1, 0xFF]);
                ad.extend(&data);
            }
            if name.is_empty() || ad.len() > 31 {
                return Err("ble: a name, and with the data at most 31 bytes of advert (about 26 for the name alone)".into());
            }
            // FNV-1a of the name; the top two bits set make it a random static address.
            let h = name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
            let mut addr: [u8; 6] = h.to_le_bytes()[..6].try_into().expect("six bytes");
            addr[5] |= 0xC0;
            (ble::synth::freq(&ble::synth::bits(&ble::synth::adv(2, addr, true, &ad), ch), ble::BIT_RATE * 4.0), ble::BIT_RATE)
        }
        ("ant", ["hr", dev, bpm]) => {
            let bpm = num(bpm, 255, "the heart rate")? as u8;
            let frame = ant::synth::heart_rate(num(dev, 65535, "the device number")? as u16, 1, bpm);
            (ant::synth::freq(&ant::synth::bits(&frame), ant::BIT_RATE * 4.0), ant::BIT_RATE)
        }
        ("ant", [dev, ty, page]) => {
            let page: [u8; 8] = hex_bytes(page).and_then(|p| p.try_into().ok()).ok_or("ant: the page is 8 hex bytes")?;
            let frame = ant::synth::frame(ant::ANT_PLUS_KEY, num(dev, 65535, "the device number")? as u16, num(ty, 255, "the device type")? as u8, 1, page);
            (ant::synth::freq(&ant::synth::bits(&frame), ant::BIT_RATE * 4.0), ant::BIT_RATE)
        }
        ("nrf24", [preset, addr, payload]) => {
            let &(preset, baud, _) = nrf24::RATES.iter().find(|r| r.0.eq_ignore_ascii_case(preset)).ok_or("nrf24: the rate is 250k, 1M or 2M")?;
            let addr = hex_bytes(addr).filter(|a| (3..=5).contains(&a.len())).ok_or("nrf24: the address is 3–5 hex bytes")?;
            let payload = hex_bytes(payload).filter(|p| p.len() <= 32).ok_or("nrf24: the payload is 0–32 hex bytes")?;
            (nrf24::synth::freq(&nrf24::synth::bits(&addr, Some((0, true)), &payload, true), preset, 4.0 * baud), baud)
        }
        _ => return Err(format!("{kind}: use {}", HELP.split(", ").filter(|h| h.starts_with(kind)).collect::<Vec<_>>().join(" or "))),
    };
    let rate = 4.0 * baud;
    Ok(broadcast(name, rate, sdr_ch_packets::phy::synth::iq(&freq, rate, 0.0)))
}

/// `KEY=VALUE` options among `keys` at the end of `args`, and what comes before them.
fn options<'a>(mut args: &'a str, keys: &[&str]) -> (&'a str, Vec<(&'a str, &'a str)>) {
    let mut opts = Vec::new();
    while let Some((rest, opt)) = args.rsplit_once(',') {
        match opt.trim().split_once('=') {
            Some((k, v)) if keys.contains(&k) => opts.push((k, v)),
            _ => break,
        }
        args = rest;
    }
    (args, opts)
}

/// Hex bytes, spaces allowed between them.
fn hex_bytes(s: &str) -> Option<Vec<u8>> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    // An odd digit at the end has no pair: `get` gives None.
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// Time since 1970 (zero in the browser, which has no clock here and never transmits).
fn unix_time() -> std::time::Duration {
    #[cfg(not(target_arch = "wasm32"))]
    return std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    #[cfg(target_arch = "wasm32")]
    std::time::Duration::ZERO
}

/// RDS's PI code and station name.
type Rds = (u16, [u8; 8]);

/// `FILE[,ps=NAME,pi=HEX]`: the file, and the RDS PI code and station name (8 characters, padded
/// with spaces) when both are given.
fn rds_options(args: &str) -> Result<(&str, Option<Rds>), String> {
    let (mut file, mut ps, mut pi) = (args, None, None);
    while let Some((rest, opt)) = file.rsplit_once(',') {
        match opt.trim().split_once('=') {
            Some(("ps", v)) => ps = Some(v),
            Some(("pi", v)) => pi = Some(v),
            _ => break,
        }
        file = rest;
    }
    let rds = match (ps, pi) {
        (None, None) => None,
        (Some(ps), Some(pi)) => {
            let pi = u16::from_str_radix(pi.trim().trim_start_matches("0x"), 16).map_err(|_| format!("wfm: the PI code is 4 hex digits: {pi}"))?;
            if ps.len() > 8 || !ps.bytes().all(|b| (0x20..0x7F).contains(&b)) {
                return Err(format!("wfm: the station name is at most 8 plain characters: {ps}"));
            }
            let mut name = [b' '; 8];
            name[..ps.len()].copy_from_slice(ps.as_bytes());
            Some((pi, name))
        }
        _ => return Err("wfm: RDS needs both ps=NAME and pi=HEX".into()),
    };
    Ok((file, rds))
}

/// Voice from the microphone: `am:mic`, `nfm:mic[,DEV]`, `wfm:mic` (mono), `usb:mic` or `lsb:mic`.
pub fn is_live(signal: &str) -> bool {
    live_parts(signal).is_some()
}

fn live_parts(signal: &str) -> Option<(&str, &str)> {
    let (kind, args) = signal.split_once(':')?;
    let (mic, rest) = args.split_once(',').unwrap_or((args, ""));
    (["am", "nfm", "wfm", "usb", "lsb"].contains(&kind) && mic.trim() == "mic").then_some((kind, rest))
}

/// The modulator for a microphone signal ([`is_live`]) whose sound comes at `audio_rate`, sent at
/// `iq_rate`: the same audio band, deviation and pre-emphasis as the mode from a file.
pub fn live(signal: &str, audio_rate: f64, iq_rate: f64) -> Result<m::Live, String> {
    let (kind, rest) = live_parts(signal).ok_or(format!("{signal} is not voice from the microphone"))?;
    let dev = match rest.trim() {
        "" => 2500.0,
        d if kind == "nfm" => d.parse::<f64>().ok().filter(|d| (100.0..=10e3).contains(d)).ok_or("nfm: deviation 100–10000 Hz")?,
        _ => return Err(format!("{kind}:mic takes no options")),
    };
    Ok(match kind {
        "am" => m::Live::am(audio_rate, iq_rate, SPEECH_HZ),
        "nfm" => m::Live::fm(audio_rate, iq_rate, NARROW_RATE, dev, SPEECH_HZ, 750e-6),
        "wfm" => m::Live::fm(audio_rate, iq_rate, MPX_RATE, 75e3, 15e3, 50e-6),
        _ => m::Live::ssb(audio_rate, iq_rate, SSB_LO, SSB_HI, kind == "usb"),
    })
}

/// `N,GAP_S,SIGNAL`: a message (its own `,id=` included) N times, GAP_S of silence after each; N 0
/// repeats it until Stop or the transmission's length (at most the gate's timeout).
fn repeat(args: &str) -> Result<Signal, String> {
    let mut a = args.splitn(3, ',');
    let (Some(n), Some(gap), Some(inner)) = (a.next(), a.next(), a.next()) else {
        return Err("repeat:N,GAP_S,SIGNAL".into());
    };
    let times = n.trim().parse().ok().filter(|n| (0..=REPEAT_MAX).contains(n)).ok_or(format!("repeat: N is 1–{REPEAT_MAX}, or 0 for until stopped"))?;
    let gap_s = gap.trim().parse().ok().filter(|g| (0.0..=GAP_MAX_S).contains(g)).ok_or(format!("repeat: the gap is 0–{GAP_MAX_S} s"))?;
    let signal = parse(inner.trim())?;
    if signal.duration_s().is_none() {
        return Err(format!("repeat: {} never ends; repeat a message (cw, aprs, pocsag…)", inner.trim()));
    }
    Ok(Signal::Repeat { signal: Box::new(signal), times, gap_s })
}

/// A digital mode's audio (tones between `lo` and `hi` Hz) on USB, with room around it.
fn usb(name: &str, audio: Vec<f32>, lo: f64, hi: f64, id: Option<&str>) -> Baseband {
    let audio = with_id(audio, id, (lo + hi) / 2.0, NARROW_RATE);
    Baseband::ssb(name, &audio, lo - GUARD_HZ, hi + GUARD_HZ, true)
}

/// `audio` followed by `call` in CW on a `tone_hz` tone at half the audio's peak.
fn with_id(mut audio: Vec<f32>, call: Option<&str>, tone_hz: f64, rate: f64) -> Vec<f32> {
    if let Some(call) = call {
        let peak = audio.iter().fold(0.0f32, |p, s| p.max(s.abs())).max(0.1);
        audio.extend(silence(0.5, rate));
        audio.extend(m::cw_audio(call, WPM, tone_hz, rate, 0.5 * peak));
    }
    audio
}

fn silence(s: f64, rate: f64) -> impl Iterator<Item = f32> {
    std::iter::repeat_n(0.0, (s * rate) as usize)
}

/// A WAV file at `rate`: mono (stereo mixed), or the left channel and the right one.
fn wav(path: &str, rate: f64) -> Result<(Vec<f32>, Option<Vec<f32>>), String> {
    let mut r = hound::WavReader::open(path.trim()).map_err(|e| format!("{path}: {e}"))?;
    let spec = r.spec();
    let x: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let full = (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.map(|s| s as f32 / full)).collect()
        }
    }
    .map_err(|e| format!("{path}: {e}"))?;
    let ch = spec.channels as usize;
    if x.len() < ch {
        return Err(format!("{path}: no sound"));
    }
    let chan = |c: usize| m::resample(&x.iter().skip(c).step_by(ch).copied().collect::<Vec<_>>(), spec.sample_rate as f64, rate);
    Ok(match ch {
        1 => (chan(0), None),
        2 if rate == MPX_RATE => (chan(0), Some(chan(1))),
        _ => {
            let mono: Vec<f32> = x.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
            (m::resample(&mono, spec.sample_rate as f64, rate), None)
        }
    })
}

/// An amateur callsign: 3–11 letters, digits and `/`, with a letter and a digit.
fn callsign(c: &str) -> Result<String, String> {
    let c = c.trim().to_uppercase();
    let ok = (3..=11).contains(&c.len()) && c.chars().all(|c| c.is_ascii_alphanumeric() || c == '/') && c.chars().any(|c| c.is_ascii_digit()) && c.chars().any(|c| c.is_ascii_alphabetic());
    if ok { Ok(c) } else { Err(format!("not a callsign: {c}")) }
}

#[cfg(test)]
mod tests;
